//! One durable Safe-scoped list of configuration changes. Staging is neither
//! transaction approval nor execution; the shared owner planner freezes it.
use super::{Service, json_pretty};
use crate::owner::checkout_drafts::{self as drafts, Intent, Scope};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Add { intent: Intent },
    Remove { item_id: String },
    Replace { item_id: String, intent: Intent },
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateArgs {
    pub scope: Scope,
    pub expected_revision: u64,
    pub change: Change,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RereviewSubscriptionArgs {
    pub scope: Scope,
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub id: alloy::primitives::B256,
    pub expected_revision: u64,
}
/// Whether preparing this draft would be refused for want of a mandate: it
/// names a paid package (the same predicate compose uses) and no mandate has
/// been drafted yet.
fn draft_needs_mandate(
    draft: &drafts::Draft,
    mandate_drafted: bool,
    venue: impl Fn(Vec<String>) -> bool,
) -> bool {
    !mandate_drafted
        && venue(
            draft
                .items
                .iter()
                .flat_map(|item| match &item.intent {
                    Intent::PermissionRoot { package_ids, .. } => package_ids.clone(),
                    _ => Vec::new(),
                })
                .collect(),
        )
}
/// Whether preparing this draft composes a permissions root. A permissions
/// change does, and so does a plan payment whose instruction isn't on the Safe
/// yet (`needs_root`). `prepare_checkout` branches on this and
/// `get_change_plan` reads it; neither decides it twice.
pub(crate) fn checkout_root_needed(
    draft: &drafts::Draft,
    subscription: Option<&crate::owner::subscription_checkout::Status>,
) -> bool {
    draft.items.iter().any(|item| match &item.intent {
        Intent::PermissionRoot { .. } => true,
        Intent::Subscription { .. } => {
            subscription == Some(&crate::owner::subscription_checkout::Status::NeedsRoot)
        }
        Intent::ModuleControl { .. } => false,
    })
}
/// A removal that takes nothing out of the root (`takes_out_positions`
/// is false: `check_package_removals` found no position) and changes
/// nothing else: no added package (a plan payment's `needs_root` package
/// counts as one), no gas top-up, transfer, market list or wait change.
/// `prepare_checkout` refuses it (`removal_needs_no_signature`) and
/// `get_change_plan` reads the same predicate.
pub(crate) fn removal_is_no_op(
    draft: &drafts::Draft,
    subscription: Option<&crate::owner::subscription_checkout::Status>,
    takes_out_positions: bool,
) -> bool {
    if !checkout_root_needed(draft, subscription) || takes_out_positions {
        return false;
    }
    let mut removed = false;
    let mut other = false;
    for item in &draft.items {
        match &item.intent {
            Intent::PermissionRoot {
                gas_top_up_revision,
                erc20_allowlist_revision,
                package_ids,
                perp_market_revision,
                module_cooldown_seconds,
                remove_package_ids,
                ..
            } => {
                removed |= remove_package_ids.as_ref().is_some_and(|r| !r.is_empty());
                other |= !package_ids.is_empty()
                    || gas_top_up_revision.is_some()
                    || erc20_allowlist_revision.is_some()
                    || perp_market_revision.is_some()
                    || module_cooldown_seconds.is_some();
            }
            Intent::Subscription { .. } => {
                other |=
                    subscription == Some(&crate::owner::subscription_checkout::Status::NeedsRoot);
            }
            Intent::ModuleControl { .. } => {}
        }
    }
    removed && !other
}
/// `existing_checkout`'s refusal while an earlier review of a changed draft
/// is current. It carries the typed code
/// `crate::owner::change_plan::REVIEW_MUST_BE_REPLACED`, which
/// `get_change_plan` keys on.
pub(crate) const REVIEW_MUST_BE_REPLACED_MESSAGE: &str = "An existing owner review must be completed or explicitly replaced before preparing these changed intents. Complete it, or call replace_checkout_review with its id and the current draft revision, then prepare again";
/// The typed code of a `subscription_refusal`, if it has one.
pub(crate) fn subscription_refusal_code(e: &McpError) -> Option<&'static str> {
    let code = e.data.as_ref()?.get("code")?.as_str()?;
    ["package_update_required", "permissions_update_required"]
        .into_iter()
        .find(|c| *c == code)
}
/// For a draft: (a mandate must be drafted before Prepare, drafted limits
/// still await the owners' signature). Both only for a draft naming a paid
/// package.
fn mandate_state(paid: bool, drafted: bool, active: bool) -> (bool, bool) {
    (paid && !drafted, paid && drafted && !active)
}
/// A subscription preparation refusal, with a typed code for the one the owner
/// can act on only by waiting for the package's publisher:
/// `permissions_update_required` when the Safe's active permissions predate the
/// installed package.
fn subscription_refusal(e: String) -> McpError {
    if e == crate::owner::subscription_checkout::PACKAGE_UPDATE_REQUIRED {
        McpError::invalid_params(
            crate::redact::url(&e),
            Some(serde_json::json!({"code":"package_update_required"})),
        )
    } else if e == crate::owner::subscription_checkout::PERMISSIONS_UPDATE_REQUIRED {
        McpError::invalid_params(
            crate::redact::url(&e),
            Some(serde_json::json!({"code":"permissions_update_required"})),
        )
    } else if e == crate::owner::subscription_checkout::ISSUER_UNAVAILABLE {
        McpError::invalid_params(
            crate::redact::url(&e),
            Some(serde_json::json!({"code":"issuer_unavailable","retry":true})),
        )
    } else if e == crate::owner::subscription_checkout::BINDING_MISMATCH {
        McpError::invalid_params(
            crate::redact::url(&e),
            Some(
                serde_json::json!({"code":"issuer_binding_mismatch","retry":false,
                "next":super::subscription_checkout_tools::BINDING_MISMATCH_NEXT}),
            ),
        )
    } else if e == crate::owner::subscription_checkout::DUPLICATE_ISSUERS {
        McpError::invalid_params(
            crate::redact::url(&e),
            Some(serde_json::json!({"code":"issuer_duplicate","retry":false,
                "next":super::subscription_checkout_tools::DUPLICATE_ISSUERS_NEXT})),
        )
    } else if e == crate::owner::subscription_checkout::INSTALLED_PACKAGE_STALE {
        // A stale install; reinstalling brings the signed version in.
        McpError::invalid_params(
            crate::redact::url(&e),
            Some(
                serde_json::json!({"code":"package_reinstall_required","retry":false,
                "package_id": crate::onboard::corridor::BASIC_OPS,
                "next":super::subscription_checkout_tools::PACKAGE_REINSTALL_NEXT}),
            ),
        )
    } else {
        err(e)
    }
}
/// A module settings refusal, with its agent data (`network_busy` / `retry`,
/// detail) on every read path.
fn module_err(e: crate::owner::module_settings::Refusal) -> McpError {
    let mut m = err(&e);
    m.data = e.agent_data();
    m
}
fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::url(&e.to_string()), None)
}
/// The compose a staged permissions change re-runs at checkout, carrying
/// everything it was staged with (the market list's revision and the module
/// wait choice included).
pub(crate) fn checkout_compose_args(
    safe: &str,
    gas: Option<String>,
    erc20: Option<String>,
    perp: Option<String>,
    cooldown: Option<u64>,
    packages: Vec<String>,
    // Positions the removed packages take out of the root.
    remove_position_ids: Vec<String>,
    // Only after the owner confirmed every changed position.
    accept_changed_existing: bool,
) -> std::result::Result<super::ComposeRootArgs, String> {
    serde_json::from_value(serde_json::json!({"safe":safe,"gas_top_up_revision":gas,"erc20_allowlist_revision":erc20,"perp_market_revision":perp,"module_cooldown_seconds":cooldown,"add_packages":packages.into_iter().map(|id|serde_json::json!({"package_id":id})).collect::<Vec<_>>(),"remove_position_ids":(!remove_position_ids.is_empty()).then_some(remove_position_ids),"accept_changed_existing":accept_changed_existing.then_some(true),"keep_existing":true,"probe":true,"include_requirements":true}))
        .map_err(|e| e.to_string())
}

#[tool_router(router=checkout_tool_router,vis="pub(crate)")]
impl Service {
    #[tool(
        description = "READ ONLY. Load the exact Pending changes draft of the named Safe, including stale references for recovery or removal. Does not compose, sign, approve or send. Revision and digest identify the durable list, not an executable transaction. Name the Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn get_checkout_draft(
        &self,
        Parameters(scope): Parameters<Scope>,
    ) -> Result<CallToolResult, McpError> {
        let draft = drafts::load(&self.pipeline(), &scope).map_err(err)?;
        // Say before Prepare that a paid package needs a mandate, with the
        // predicate compose itself refuses with. The onboarding read runs only
        // for a draft that names a paid package.
        let drafted = !draft_needs_mandate(&draft, false, |ids| {
            self.mandate_required_for_ids(&scope.safe, ids)
        }) || {
            let status = self.onboarding_status_with(&scope.safe, false).await;
            crate::onboarding::require(
                &status,
                crate::onboarding::Stage::MandateDrafted,
                "compose_root",
            )
            .is_ok()
        };
        let paid = draft_needs_mandate(&draft, false, |ids| {
            self.mandate_required_for_ids(&scope.safe, ids)
        });
        let active = self.pipeline().mandates.active_global().is_some();
        let (required, pending_signature) = mandate_state(paid, drafted, active);
        let mut value = serde_json::to_value(&draft).map_err(err)?;
        value["mandate_required"] = required.into();
        // Drafted limits still need the owner's own signature (from their
        // wallets), separately from this batch.
        value["mandate_pending_signature"] = pending_signature.into();
        // The configured wallets, so Pending changes can say "your agent wallet"
        // exactly where the setup page does.
        let settings = self.settings();
        if let Some(cfg) = settings.machines.get(&scope.safe) {
            value["operator"] = serde_json::json!(cfg.read_operator(self.signer_operator()));
            value["guardian"] = serde_json::json!(
                crate::settings::guardian_address_for(cfg, &settings.state_dir())
                    .map(|g| g.address)
            );
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "LOCAL DRAFT WRITE. Add, explicitly replace or remove one stored configuration intent for the exact Safe/module/chain and current draft revision. Resolves real module reviews, permission drafts and confirmed subscription references; cannot change on-chain authority or collect payment. A changed draft needs a new combined simulation and owner review. Removing an intent does not revoke previously exported or signed transactions. Name the Safe with safe and pass the current expected_revision to prevent stale changes; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn update_checkout_draft(
        &self,
        Parameters(args): Parameters<UpdateArgs>,
    ) -> Result<CallToolResult, McpError> {
        let before = self.pipeline();
        let _guard = before.send_lock.lock().await;
        let ctx = self.pipeline();
        // A permission change is checked against the whole draft as it would
        // stand (pooled across items): a package added and removed, and removed
        // positions still holding value. Again at prepare.
        if let Change::Add { intent } | Change::Replace { intent, .. } = &args.change
            && matches!(intent, Intent::PermissionRoot { .. })
        {
            let current = drafts::load(&ctx, &args.scope).map_err(err)?;
            let replaced = match &args.change {
                Change::Replace { item_id, .. } => Some(item_id.as_str()),
                _ => None,
            };
            let pooled = || {
                current
                    .items
                    .iter()
                    .filter(|i| Some(i.id.as_str()) != replaced)
                    .map(|i| &i.intent)
                    .chain(std::iter::once(intent))
            };
            self.read_for_removal_check(&args.scope, pooled()).await;
            self.check_package_removals(&args.scope, pooled())?;
        }
        let result = match args.change {
            Change::Add { intent } => {
                drafts::add(&ctx, &args.scope, args.expected_revision, intent)
            }
            Change::Remove { item_id } => {
                drafts::remove(&ctx, &args.scope, args.expected_revision, &item_id)
            }
            Change::Replace { item_id, intent } => {
                drafts::replace(&ctx, &args.scope, args.expected_revision, &item_id, intent)
            }
        }
        .map_err(|e| {
            if e == drafts::PACKAGE_IN_BOTH_LISTS {
                super::checkout_package_change::package_in_both_lists()
            } else {
                err(e)
            }
        })?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::to_value(result).map_err(err)?,
        ))]))
    }
    #[tool(
        description = "READ ONLY. Recover the original immutable checkout by exact ID, or discover its latest saved reference. Never regenerates or executes a batch. A missing reference is distinct from a failed read. Name the reviewed Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn get_checkout_review(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::owner::checkout_review as review;
        let lock = self.pipeline();
        let _guard = lock.send_lock.lock().await;
        let ctx = self.pipeline();
        let frozen = match args.id {
            Some(id) => Some(review::load(&ctx, &args.scope, id).map_err(err)?),
            None => review::latest(&ctx, &args.scope).map_err(err)?,
        };
        // The name reads (5 s each, in parallel, cached) need not hold the
        // send lock: the frozen review is already loaded.
        drop(_guard);
        let review_value = match &frozen {
            Some(f) => Some(self.public_review(f).await.map_err(err)?),
            None => None,
        };
        output(
            serde_json::json!({"review":review_value,"recovery":if frozen.is_some(){"found"}else{"empty"}}),
        )
    }
    #[tool(
        description = "READ ONLY. Check registered Safe proposer availability and recover the original immutable checkout proposal by exact digest. Unknown or submitted attempts are never resent. Does not access signer secrets, write journals, or infer execution from proposal acceptance. Name the reviewed Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn get_checkout_proposal(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        let lock = self.pipeline();
        let _guard = lock.send_lock.lock().await;
        output(
            self.checkout_proposal_capability(
                &args.scope,
                args.id.ok_or_else(|| err("Exact checkout ID required"))?,
            )
            .await?,
        )
    }
    #[tool(
        description = "EXPLICIT OPERATOR DELEGATE SIGNATURE + SAFE SERVICE PROPOSAL. Submit only the original frozen reviewed Safe transaction after full fresh draft, nonce, source, module-baseline and registered-delegate checks. Persist unknown before signing/POST. Unknown/submitted retries only recover the original digest; definitive refusal may explicitly retry the same original ID. the user still approves and executes in the Safe app; this sends no on-chain transaction. Name the reviewed Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn propose_checkout(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        let lock = self.pipeline();
        let _guard = lock.send_lock.lock().await;
        output(
            self.propose_checkout_exact(
                &args.scope,
                args.id.ok_or_else(|| err("Exact checkout ID required"))?,
            )
            .await?,
        )
    }
    #[tool(
        description = "READ ONLY. Freshly validate an unexpired immutable checkout and its unchanged nonce, package sources, draft and module baseline before returning its original export bytes. No regeneration, proposal or signature. Name the reviewed Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn get_checkout_export(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        let lock = self.pipeline();
        let _guard = lock.send_lock.lock().await;
        let frozen = self
            .validated_checkout_export(
                &args.scope,
                args.id.ok_or_else(|| err("Exact checkout ID required"))?,
            )
            .await?;
        output(serde_json::json!({"review":self.public_review(&frozen).await.map_err(err)?}))
    }
    #[tool(
        description = "EXPLICIT LOCAL REPLACEMENT. Retire only this current review pointer so changed intents can receive a new simulation. Requires current draft CAS, unchanged Safe nonce and explicit acknowledgment that previously exported, proposed or signed transactions remain valid. Preserves original bytes/history. Never revokes, signs, executes, or silently replaces a transaction. Name the Safe with safe and pass the original id and current expected_revision (expected_safe, expected_chain_id and expected_module are optional checks); acknowledge_prior_transaction_remains_valid must explicitly confirm the prior transaction remains valid."
    )]
    pub(crate) async fn replace_checkout_review(
        &self,
        Parameters(args): Parameters<ReplaceReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        if !args.acknowledge_prior_transaction_remains_valid {
            return Err(err(
                "Explicit acknowledgment of prior transaction authority is required",
            ));
        }
        let lock = self.pipeline();
        let _guard = lock.send_lock.lock().await;
        let ctx = self.pipeline();
        let frozen =
            crate::owner::checkout_review::load(&ctx, &args.scope, args.id).map_err(err)?;
        let draft = drafts::load(&ctx, &args.scope).map_err(err)?;
        if draft.revision != args.expected_revision {
            return Err(err(
                "Pending changes changed; refresh before replacing the review",
            ));
        }
        let current = crate::owner::checkout_review::capture(&ctx, &args.scope)
            .await
            .map_err(err)?;
        if current.nonce != frozen.preimage.nonce {
            // A moved nonce may mean the reviewed batch executed, and replacing a
            // review of a transaction that ran would hide what the Safe did, so
            // the guard stays wherever Orbit cannot prove otherwise. It does not
            // refuse when Orbit has read the chain and knows this transaction can
            // never run again. `Unknown` keeps the refusal: not knowing is not
            // proof.
            if self.review_unusable(&frozen).await?.is_none() {
                return Err(err(format!(
                    "The Safe's nonce moved and this review ({:#x}) may have executed; check that transaction in your Safe's history, then call close_checkout for it if it ran or replace_checkout_review again once its outcome is readable",
                    args.id
                )));
            }
        }
        if drafts::load(&self.pipeline(), &args.scope).map_err(err)? != draft {
            return Err(err("Pending changes changed during review replacement"));
        }
        crate::owner::checkout_review::retire_latest(&self.pipeline(), &args.scope, args.id)
            .map_err(err)?;
        output(
            serde_json::json!({"replaced":true,"previous_id":args.id,"draft":draft,"prior_transaction_remains_valid":true}),
        )
    }
    #[tool(
        description = "LOCAL CHECKOUT WRITE. After exact completion, archive this checkout reference and remove only its consumed intent IDs using current draft CAS. Preserves newer edits and every historical frozen artifact. Does not revoke any exported or signed transaction or send anything. Name the Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn close_checkout(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        let lock = self.pipeline();
        let _guard = lock.send_lock.lock().await;
        let id = args.id.ok_or_else(|| err("Exact checkout ID required"))?;
        let state = self.checkout_state(&args.scope, id).await?;
        if state["completion_confirmed"] != true {
            return Err(err(
                "This checkout is not fully confirmed; its reference was preserved",
            ));
        }
        let ctx = self.pipeline();
        let frozen = crate::owner::checkout_review::load(&ctx, &args.scope, id).map_err(err)?;
        let latest = crate::owner::checkout_review::latest(&ctx, &args.scope).map_err(err)?;
        if latest.as_ref().is_some_and(|f| f.id != id) {
            return Err(err("A newer checkout is current"));
        }
        let mut draft = drafts::load(&ctx, &args.scope).map_err(err)?;
        if latest.is_some() {
            for item in &frozen.draft.items {
                if draft.items.iter().any(|i| i == item) {
                    draft =
                        drafts::remove(&ctx, &args.scope, draft.revision, &item.id).map_err(err)?;
                }
            }
            crate::owner::checkout_review::retire_latest(&ctx, &args.scope, id).map_err(err)?;
        }
        output(serde_json::json!({"closed":true,"id":id,"draft":draft}))
    }
    #[tool(
        description = "EXPLICIT LOCAL REREVIEW. After exact owner execution and root activation, retire the current owner checkout to review new subscription terms. Refuses unresolved approval, policy or collection operations. Keeps the old payment intent and every frozen artifact; consumes only applied nonpayment intent IDs with current draft CAS. Does not approve, collect or claim subscription completion. Name the Safe with safe and pass the original id and current expected_revision; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn rereview_checkout_subscription(
        &self,
        Parameters(args): Parameters<RereviewSubscriptionArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::onboard::subscription_consent as consent;
        use crate::owner::checkout_review as review;
        let lock = self.pipeline();
        let _send_guard = lock.send_lock.lock().await;
        let ctx = self.pipeline();
        let consent_guard = consent::lock(&ctx.settings.state_dir())?;
        let frozen = review::load(&ctx, &args.scope, args.id).map_err(err)?;
        let payment = frozen
            .draft
            .items
            .iter()
            .find_map(|item| match &item.intent {
                Intent::Subscription { payment, .. } => Some(payment),
                _ => None,
            })
            .ok_or_else(|| err("This checkout has no subscription terms"))?;
        let state = self.checkout_state(&args.scope, args.id).await?;
        if state["owner_prerequisite_confirmed"] != true {
            return Err(err(
                "The exact owner changes and root activation must complete first",
            ));
        }
        self.subscription_rereview_guard_locked(&args.scope, payment, &consent_guard)
            .await?;
        let fresh = self.pipeline();
        if fresh.settings.state_dir() != ctx.settings.state_dir() {
            return Err(err("Subscription checkout context changed"));
        }
        if review::latest(&fresh, &args.scope)
            .map_err(err)?
            .as_ref()
            .map(|f| f.id)
            != Some(args.id)
        {
            return Err(err("Only the current owner checkout can be retired"));
        }
        let mut draft = drafts::load(&fresh, &args.scope).map_err(err)?;
        if draft.revision != args.expected_revision {
            return Err(err(
                "Pending changes changed; refresh before reviewing payment terms",
            ));
        }
        for item in &frozen.draft.items {
            if !matches!(item.intent, Intent::Subscription { .. })
                && draft.items.iter().any(|i| i == item)
            {
                draft =
                    drafts::remove(&fresh, &args.scope, draft.revision, &item.id).map_err(err)?;
            }
        }
        review::retire_latest(&fresh, &args.scope, args.id).map_err(err)?;
        output(
            serde_json::json!({"id":args.id,"owner_changes_applied":true,"subscription_complete":false,"review_current_terms":true,"draft":draft}),
        )
    }
    #[tool(
        description = "READ ONLY. Check the exact saved Safe transaction digest and current combined postconditions. Matching state without an exact successful Safe execution never confirms completion. Does not sign, submit, activate a root, or collect payment. Name the reviewed Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn get_checkout_status(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        output(
            self.checkout_state_with(
                &args.scope,
                args.id
                    .ok_or_else(|| err("An exact checkout ID is required"))?,
                true,
            )
            .await?,
        )
    }
    #[tool(
        description = "LOCAL ARTIFACT WRITE + fork simulation. Prepare the exact current Pending changes revision and digest as one owner batch through the existing owner transaction pipeline. Revalidates all source reviews, nonce and package provenance; refuses unavailable or unsuccessful combined simulation. No live signature or transaction is sent. Name the Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn prepare_checkout(
        &self,
        Parameters(args): Parameters<PrepareArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::owner::checkout_review as review;
        let ctx = self.pipeline();
        let draft = drafts::load(&ctx, &args.scope).map_err(err)?;
        if draft.revision != args.revision || draft.digest != args.digest {
            return Err(err("Pending changes changed; refresh before preparing"));
        }
        drafts::validate(&ctx, &draft).map_err(err)?;
        if draft.items.is_empty() {
            return Err(err("There are no pending changes"));
        }
        let mut packages = std::collections::BTreeSet::new();
        let mut gas = None;
        let mut erc20 = None;
        let mut perp: Option<String> = None;
        let mut cooldown: Option<u64> = None;
        let mut ids = Vec::new();
        // Positions removed packages take out of the root, the packages being
        // updated, and the changed positions the owner confirmed.
        let mut removals = std::collections::BTreeSet::new();
        let mut updates = std::collections::BTreeSet::new();
        let mut confirmed_changed: Vec<String> = Vec::new();
        let subscription = self.checkout_subscription_plan(&draft).await?;
        // Values move between staging and prepare, so the removal check runs
        // again here, once, pooled over every item.
        self.read_for_removal_check(&args.scope, draft.items.iter().map(|i| &i.intent))
            .await;
        removals.extend(
            self.check_package_removals(&args.scope, draft.items.iter().map(|i| &i.intent))?,
        );
        for item in &draft.items {
            match &item.intent {
                Intent::ModuleControl { review_id } => ids.push(review_id.clone()),
                Intent::PermissionRoot {
                    gas_top_up_revision,
                    erc20_allowlist_revision,
                    package_ids,
                    perp_market_revision,
                    module_cooldown_seconds,
                    remove_package_ids: _, // read by removal_is_no_op
                    update,
                    confirm_positions_with_value: _, // checked just above
                    confirm_changed_positions,
                } => {
                    if *update == Some(true) {
                        updates.extend(package_ids.iter().cloned());
                    }
                    confirmed_changed.extend(confirm_changed_positions.iter().flatten().cloned());
                    // The market list and wait choice the change was staged with go
                    // back to compose; without them a perps Safe could never pass
                    // checkout.
                    if let Some(v) = perp_market_revision {
                        perp = Some(v.clone());
                    }
                    if let Some(v) = module_cooldown_seconds {
                        cooldown = Some(*v);
                    }
                    packages.extend(package_ids.iter().cloned());
                    if let Some(v) = gas_top_up_revision {
                        gas = Some(v.clone());
                    }
                    if let Some(v) = erc20_allowlist_revision {
                        erc20 = Some(v.clone());
                    }
                }
                Intent::Subscription { .. } => {
                    if let Some(plan) = &subscription
                        && plan.status == crate::owner::subscription_checkout::Status::NeedsRoot
                    {
                        packages.insert(plan.package.package_id.clone());
                    }
                }
            }
        }
        // The one predicate, shared with get_change_plan.
        if checkout_root_needed(&draft, subscription.as_ref().map(|p| &p.status)) {
            // A removal that takes nothing out of the root and changes nothing
            // else has nothing to sign; never compose it as a no-op.
            if removal_is_no_op(
                &draft,
                subscription.as_ref().map(|p| &p.status),
                !removals.is_empty(),
            ) {
                return Err(super::checkout_package_change::removal_needs_no_signature());
            }
            // Composed once, under composition's own lock. Changed positions are
            // accepted only for an update whose confirm lists every one;
            // composition checks that at the proof itself.
            let accept_changed = !updates.is_empty() && !confirmed_changed.is_empty();
            let staged = draft.items.clone();
            let compose = checkout_compose_args(
                &args.scope.safe,
                gas,
                erc20,
                perp,
                cooldown,
                packages.into_iter().collect(),
                removals.into_iter().collect(),
                accept_changed,
            )
            .map_err(err)?;
            let result = match self
                .compose_root_inner(compose, Some(draft), Vec::new(), false)
                .await
            {
                // An update: the plain refusal, with the list to confirm. A
                // plain add keeps composition's outright refusal.
                Err(e) if !updates.is_empty() => {
                    match super::checkout_package_change::changed_in(&e) {
                        Some(changed) => {
                            return Err(super::checkout_package_change::positions_changed(
                                &changed,
                            ));
                        }
                        None => return Err(e),
                    }
                }
                other => other?,
            };
            // Nothing to sign. Composition already recorded the settings that are
            // live as approved; the change is applied, so its items leave Pending
            // changes here and now.
            if let Some(answer) = nothing_to_sign(&result) {
                // Only a composition that checked every setting and passed none
                // over is "nothing to sign". Anything it could not check or plan
                // keeps the items and is refused.
                if let Some(refusal) = unchecked_requirements(&answer) {
                    return Err(refusal);
                }
                return self
                    .apply_without_signature(&args.scope, &staged, answer)
                    .await;
            }
            return self.with_package_update_diff(&args.scope.safe, &updates, result);
        }
        let _guard = ctx.send_lock.lock().await;
        let current = self.pipeline();
        drafts::validate(&current, &draft).map_err(err)?;
        if let Some(existing) = self.existing_checkout(&draft).await? {
            return output(
                serde_json::json!({"checkout_review":self.public_review(&existing).await.map_err(err)?}),
            );
        }
        if ids.is_empty()
            && let Some(plan) = &subscription
        {
            let fresh = crate::owner::subscription_checkout::revalidate(self, plan)
                .await
                .map_err(err)?;
            return output(serde_json::json!({"subscription_only":fresh,"checkout_review":null}));
        }
        let capture = review::capture(&current, &args.scope).await.map_err(err)?;
        self.freeze_module_checkout(draft, capture, &ids, &[], subscription)
            .await
    }

    /// A change with nothing to sign is applied: the items prepare was given
    /// leave the draft (current-draft CAS; newer edits stay). Signs and sends
    /// nothing.
    async fn apply_without_signature(
        &self,
        scope: &Scope,
        staged: &[drafts::Item],
        mut answer: serde_json::Value,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let _guard = ctx.send_lock.lock().await;
        let mut draft = drafts::load(&ctx, scope).map_err(err)?;
        for item in staged {
            if draft.items.iter().any(|i| i == item) {
                draft = drafts::remove(&ctx, scope, draft.revision, &item.id).map_err(err)?;
            }
        }
        let others = waiting_on_others(&answer);
        answer["applied"] = serde_json::json!(true);
        answer["checkout_review"] = serde_json::Value::Null;
        answer["draft"] = serde_json::to_value(&draft).map_err(err)?;
        if others.is_empty() {
            answer["message"] = serde_json::json!(NOTHING_TO_SIGN_APPLIED);
            answer["next"] = serde_json::json!("Nothing to sign; the change is applied.");
        } else {
            answer["message"] = serde_json::json!(done_on_your_side(&others));
            answer["next"] = serde_json::json!(
                "Nothing for the owner to sign; their side is applied. The settings in waiting_on_others are declared for another party (owned_by): tell the owner they wait on that party, never that everything is done."
            );
        }
        answer["waiting_on_others"] = serde_json::to_value(&others).map_err(err)?;
        output(answer)
    }

    /// A Pending-changes review that changes module settings only: module
    /// control reviews plus requirement calls, fork-simulated as the Safe and
    /// frozen with NO root. Shared by module-only checkouts and the
    /// unchanged-root settings route. The caller holds the send lock.
    pub(crate) async fn freeze_module_checkout(
        &self,
        draft: drafts::Draft,
        capture: crate::owner::checkout_review::Capture,
        review_ids: &[String],
        requirements: &[crate::owner_tx::OwnerCall],
        subscription: Option<crate::owner::subscription_checkout::Plan>,
    ) -> Result<CallToolResult, McpError> {
        use crate::owner::{checkout_review as review, module_settings::checkout};
        use alloy::providers::Provider;
        super::compose_tools::refuse_root_setter(requirements)?;
        let scope = draft.scope.clone();
        let current = self.pipeline();
        let plan = checkout::prepare(&current, &scope.safe, review_ids, requirements)
            .await
            .map_err(module_err)?;
        // The guard also covers the exact calls that are frozen.
        super::compose_tools::refuse_root_setter(&plan.calls)?;
        let (batch, calls) = crate::owner_tx::build_batch(
            "makina-pending-changes",
            "Reviewed module configuration changes",
            scope.expected_chain_id,
            scope.expected_safe,
            chrono::Utc::now().timestamp_millis() as u64,
            &plan.calls,
        )
        .map_err(err)?;
        let cfg = &current.settings.machines[&scope.safe];
        let session = crate::owner_tx::sim::SafeForkSession::acquire(
            &current.settings,
            &current.forks,
            &cfg.chain,
            cfg.safe,
        )
        .await
        .map_err(err)?;
        let result = async {
            let provider = alloy::providers::ProviderBuilder::new()
                .connect_client(crate::chain::pacing::client(
                    session.url().parse().map_err(err)?,
                ))
                .erased();
            checkout::assert_baseline_on_provider(&provider, &plan)
                .await
                .map_err(module_err)?;
            session
                .apply(&batch, 0)
                .await
                .map_err(|e| err(format!("Combined simulation failed: {e:?}")))?;
            review::prove_applied(&provider, &plan, &batch, None)
                .await
                .map_err(err)
        }
        .await;
        session.teardown().await;
        let proof = result?;
        let current = self.pipeline();
        review::revalidate(&current, &draft, &capture)
            .await
            .map_err(err)?;
        checkout::revalidate(&current, &scope.safe, &plan)
            .await
            .map_err(module_err)?;
        if let Some(plan) = &subscription {
            crate::owner::subscription_checkout::revalidate(self, plan)
                .await
                .map_err(err)?;
        }
        let frozen = review::freeze(
            &current,
            draft,
            capture,
            &batch,
            calls,
            plan.calls.clone(),
            plan.assertions,
            proof,
            None,
            subscription
                .map(serde_json::to_value)
                .transpose()
                .map_err(err)?,
            None,
            None,
        )
        .map_err(err)?;
        output(
            serde_json::json!({"checkout_review":self.public_review(&frozen).await.map_err(err)?}),
        )
    }
    #[tool(
        description = "LOCAL ROOT ACTIVATION ONLY. Recheck the exact immutable checkout execution and every combined module postcondition, then activate its existing bound rootfile locally. Module-only batches need no activation. Does not sign, send, fund guardians or collect subscription payment. Name the reviewed Safe with safe; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn finalize_checkout(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.finalize_checkout_with(args, Activation::Start).await
    }
}

/// Whether a finalize may start the packages' own activation steps, which can
/// send operator transactions. Only an explicit call (the agent's tool or the
/// owner page) does; Orbit's background finish never sends anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Activation {
    Start,
    Never,
}

#[cfg(test)]
pub(crate) static ACTIVATION_REQUESTS: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

impl Service {
    pub(crate) async fn finalize_checkout_with(
        &self,
        args: ReviewArgs,
        activation: Activation,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let _guard = ctx.send_lock.lock().await;
        let id = args
            .id
            .ok_or_else(|| err("An exact checkout ID is required"))?;
        let frozen =
            crate::owner::checkout_review::load(&self.pipeline(), &args.scope, id).map_err(err)?;
        let status = self.checkout_state(&args.scope, id).await?;
        // Finalize on the reviewed outcome, not on the identity of the
        // transaction that delivered it: calldata executed from the owner's own
        // wallet produces exactly the reviewed end state at a nonce Orbit never
        // observed. The postconditions must hold (the live root equals the
        // reviewed artifact, the module assertions match, and the rootfile still
        // recomposes to that root, checked in `finalize_bound_root_at`), and the
        // nonce must have moved, so a review that can still run is never
        // finalized.
        let outcome_live =
            status["postconditions_met"] == true && status["execution_status"] != "pending";
        if !(status["execution_status"] == "confirmed" && status["postconditions_met"] == true
            || outcome_live)
        {
            return Err(err(FINALIZE_GATE_REFUSAL));
        }
        if frozen.root.is_some() && status["local_root_active"] != true {
            let answer = self.finalize_checkout_root(&frozen).await?;
            // As finalize_root_update: the packages' own steps, off this path,
            // and only on an explicit call.
            if activation == Activation::Start {
                #[cfg(test)]
                ACTIVATION_REQUESTS
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(self.settings().state_dir());
                self.spawn_activation(&args.scope.safe, &answer);
            } else {
                // Orbit's own finish owes them; the status names the agent's
                // finalize_checkout for it.
                let _ = crate::owner::pending_changes::mark_activation_owed(
                    &self.settings().state_dir(),
                    &args.scope,
                    id,
                );
            }
        } else if activation == Activation::Start
            && crate::owner::pending_changes::activation_owed_ids(
                &self.settings().state_dir(),
                &args.scope,
            )
            .contains(&id)
        {
            // The root is already active (Orbit finished the change by itself),
            // so this explicit call starts the steps that finish never started.
            // They run off this path; the step ledger never sends a step twice.
            #[cfg(test)]
            ACTIVATION_REQUESTS
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(self.settings().state_dir());
            self.spawn_owed_activation(&args.scope.safe);
            crate::owner::pending_changes::clear_activation_owed(
                &self.settings().state_dir(),
                &args.scope,
                id,
            );
        }
        // Packages this change removed leave this Orbit now that the root
        // without them is active (local only, no signature).
        let packages_removed = if frozen.root.is_some() {
            self.finish_package_removals(
                &args.scope.safe,
                &frozen.draft,
                &frozen.capture.sources.packages,
            )
            .await
        } else {
            Vec::new()
        };
        // It ran, so it is no longer waiting; once complete it is no longer
        // finishing either. The "ran" mark is written by `checkout_state` once
        // the chain's own safe block covers the execution; "done" only on top
        // of it.
        let state_dir = self.settings().state_dir();
        use crate::owner::pending_changes as pc;
        if pc::run_mark(&state_dir, &args.scope, id) == pc::RunMark::None {
            // Passed its gate, not yet settled: the evidence is recorded and
            // finalize is due again once it is (the background check runs it, no
            // owner action). The evidence (no event for this exact transaction)
            // is pinned to the head read after the check.
            let confirmed = status["execution_status"] == "confirmed";
            let block = if confirmed {
                status["execution"]["block_number"].as_u64()
            } else {
                use alloy::providers::Provider;
                let cfg = &ctx.settings.machines[&args.scope.safe];
                match ctx.providers.get(&cfg.chain) {
                    Ok(p) => p.get_block_number().await.ok(),
                    Err(_) => None,
                }
            };
            if let Some(block) = block {
                let _ = pc::mark_settling(
                    &state_dir,
                    &args.scope,
                    id,
                    pc::Settling {
                        block,
                        live_outcome: !confirmed,
                        finalize_due: true,
                    },
                );
            }
        }
        let final_state = self.checkout_state(&args.scope, id).await?;
        if pc::run_mark(&state_dir, &args.scope, id) != pc::RunMark::None {
            if final_state["completion_confirmed"] == true {
                let _ = pc::mark_done(&state_dir, &args.scope, id);
            }
            pc::clear_settling(&state_dir, &args.scope, id);
        }
        let mut final_state = final_state;
        if !packages_removed.is_empty() {
            final_state["packages_removed"] = serde_json::json!(packages_removed);
        }
        output(final_state)
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareArgs {
    pub scope: Scope,
    pub revision: u64,
    pub digest: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceReviewArgs {
    pub scope: Scope,
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub id: alloy::primitives::B256,
    pub expected_revision: u64,
    pub acknowledge_prior_transaction_remains_valid: bool,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewArgs {
    pub scope: Scope,
    #[schemars(with = "Option<crate::tools::arg_schema::Bytes32>")]
    pub id: Option<alloy::primitives::B256>,
}
/// What the owner is told when a change needed no approval.
pub(crate) const NOTHING_TO_SIGN_APPLIED: &str =
    "Done. Your wallet already allows this, so there was nothing to approve.";

/// Composition's answer for a change that leaves the root and every setting
/// as they are (`root_unchanged`, not settings-only, no review): there is
/// nothing for the owner to sign.
pub(crate) fn nothing_to_sign(result: &CallToolResult) -> Option<serde_json::Value> {
    let value: serde_json::Value = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .and_then(|t| serde_json::from_str(&t.text).ok())?;
    (value["root_unchanged"] == true
        && value["settings_only"] == false
        && value["checkout_review"].is_null()
        && value["subscription_only"].is_null())
    .then_some(value)
}

/// A setting this change needs that is somebody else's to set (`owned_by`),
/// from composition's deliberate drops.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct WaitingOnOther {
    pub package_id: Option<String>,
    pub owned_by: String,
}

/// The deliberate drops that wait on another party, one row per package and
/// party.
pub(crate) fn waiting_on_others(answer: &serde_json::Value) -> Vec<WaitingOnOther> {
    let mut rows: Vec<WaitingOnOther> = Vec::new();
    for d in answer["dropped_requirements"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if d["reason"] != "not_the_safe_owners" {
            continue;
        }
        let row = WaitingOnOther {
            package_id: d["package_id"].as_str().map(str::to_string),
            owned_by: d["owned_by"]
                .as_str()
                .unwrap_or("another party")
                .to_string(),
        };
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    rows
}

/// The party's name in the owner's words.
fn party_name(who: &str) -> String {
    match who {
        "makina" => "Makina".into(),
        "curator" => "the curator".into(),
        other => other.replace('_', " "),
    }
}

/// Never a bare "Done" when part of the change waits on someone else.
pub(crate) fn done_on_your_side(others: &[WaitingOnOther]) -> String {
    let mut parties: Vec<String> = others.iter().map(|o| party_name(&o.owned_by)).collect();
    parties.dedup();
    format!(
        "Done on your side. A setting this change needs is set by {}, so it waits on them; there is nothing for you to approve.",
        parties.join(" and ")
    )
}

/// The agent's next step when Orbit finished a change by itself and a package
/// step it owes has not started: an explicit finalize_checkout for that
/// change, which starts them. No owner step.
pub(crate) fn activation_owed_next(
    safe: &str,
    id: alloy::primitives::B256,
    steps: &serde_json::Value,
) -> Option<serde_json::Value> {
    let not_started = steps
        .as_array()?
        .iter()
        .any(|r| r["state"] == "not_started");
    not_started.then(|| {
        serde_json::json!({
            "tool": "finalize_checkout",
            "args": {"safe": safe, "id": id},
            "why": "Orbit finished this package change by itself; its packages' own steps have not started. finalize_checkout starts them from the agent's wallet. Nothing is asked of the owner.",
        })
    })
}

/// What the owner is told when composition planned no call but could not
/// check, or passed over, a setting the change needs.
pub(crate) const REQUIREMENTS_UNCHECKED: &str = "Orbit couldn't confirm every setting this change needs, so nothing was changed and your change is still waiting.";

/// A "nothing to sign" answer is applied only when composition passed over
/// nothing (`dropped_requirements` and `omitted_or_coordination` both present
/// and empty). A drop because the chain did not answer is a retry; any other
/// drop needs someone to look at it.
///
/// A drop that is somebody else's setting (declared for another party,
/// `not_the_safe_owners`) is deliberate, so the owner's side is applied when
/// every drop is one and every note is one of theirs; [`waiting_on_others`]
/// says what waits on whom.
pub(crate) fn unchecked_requirements(answer: &serde_json::Value) -> Option<McpError> {
    // A setting left alone on purpose (it belongs to whoever governs the
    // position) is said, not unchecked.
    let notes: Option<Vec<&serde_json::Value>> =
        answer["omitted_or_coordination"].as_array().map(|n| {
            n.iter()
                .filter(|n| {
                    !n.as_str()
                        .is_some_and(crate::onboard::setup_batch::is_left_alone)
                })
                .collect()
        });
    let drops_empty = answer["dropped_requirements"]
        .as_array()
        .is_some_and(Vec::is_empty);
    if drops_empty && notes.as_ref().is_some_and(Vec::is_empty) {
        return None;
    }
    if let (Some(drops), Some(notes)) = (answer["dropped_requirements"].as_array(), notes.as_ref())
        && !drops.is_empty()
        && drops.iter().all(|d| d["reason"] == "not_the_safe_owners")
        && notes
            .iter()
            .all(|n| drops.iter().any(|d| d["detail"] == **n))
    {
        return None;
    }
    let retry = answer["dropped_requirements"]
        .as_array()
        .is_some_and(|d| d.iter().any(|r| r["reason"] == "chain_did_not_answer"));
    Some(McpError::invalid_params(
        if retry {
            format!("{REQUIREMENTS_UNCHECKED} Try again in a moment.")
        } else {
            format!("{REQUIREMENTS_UNCHECKED} Your agent can see the details.")
        },
        Some(serde_json::json!({
            "code": "requirements_unchecked",
            "retry": retry,
            "dropped_requirements": answer["dropped_requirements"],
            "omitted_or_coordination": answer["omitted_or_coordination"],
        })),
    ))
}

/// finalize_checkout's own gate refusal (the outcome is not confirmed), told
/// apart from a read error by the background check.
pub(crate) const FINALIZE_GATE_REFUSAL: &str = "The exact checkout execution and current postconditions are not confirmed. Check this review's status; if you executed it from your own wallet, the reviewed state must be live on the Safe before it can be finished here";

/// How often Orbit reads the Safe's nonce for a prepared review nothing has
/// seen run yet (one read per Safe with an open review).
const UNSEEN_RECHECK: std::time::Duration = std::time::Duration::from_secs(300);

/// The longest Orbit's background finish waits between reads of one change.
/// Waits double from [`UNSEEN_RECHECK`] up to this, so a change waiting days
/// for a plan payment costs at most 48 status reads a day.
const FINISH_RECHECK_MAX: std::time::Duration = std::time::Duration::from_secs(1800);

/// Why the background finish waits before reading a change again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishWait {
    /// Nothing to do yet (not live, a payment still open).
    Slow,
    /// A read or step failed (a busy endpoint, say).
    Error,
}

#[derive(Default)]
struct FinishState {
    /// When each change may be read again, and the wait that set it.
    next: std::collections::HashMap<
        alloy::primitives::B256,
        (std::time::Instant, std::time::Duration),
    >,
    /// Changes whose root this process already activated.
    activated: std::collections::HashSet<alloy::primitives::B256>,
}

fn finish_state<T>(f: impl FnOnce(&mut FinishState) -> T) -> T {
    static STATE: std::sync::Mutex<Option<FinishState>> = std::sync::Mutex::new(None);
    let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(Default::default))
}

fn finish_due(id: alloy::primitives::B256) -> bool {
    finish_state(|s| {
        s.next
            .get(&id)
            .is_none_or(|(at, _)| std::time::Instant::now() >= *at)
    })
}

/// Wait before the next read of this change, doubling each time from
/// [`UNSEEN_RECHECK`] up to [`FINISH_RECHECK_MAX`].
fn finish_later(id: alloy::primitives::B256, why: FinishWait) {
    finish_state(|s| {
        let wait = s
            .next
            .get(&id)
            .map_or(UNSEEN_RECHECK, |(_, w)| (*w * 2).min(FINISH_RECHECK_MAX));
        tracing::debug!(?why, wait_s = wait.as_secs(), "background finish waits");
        s.next.insert(id, (std::time::Instant::now() + wait, wait));
    });
}

fn finish_clear(id: alloy::primitives::B256) {
    finish_state(|s| {
        s.next.remove(&id);
    });
}

fn mark_activated(id: alloy::primitives::B256) {
    finish_state(|s| {
        s.activated.insert(id);
    });
}

fn activated(id: alloy::primitives::B256) -> bool {
    finish_state(|s| s.activated.contains(&id))
}

/// What a prepared change nothing saw run is, once its Safe's nonce moved.
#[derive(Debug, PartialEq, Eq)]
enum UnseenOutcome {
    /// The reviewed state is live and settled: finalize's gate decides.
    Live,
    /// Its turn went to another transaction; the reviewed state isn't live.
    Dead,
    /// Not settled or not readable yet.
    Wait,
}

fn unseen_outcome(status: &serde_json::Value) -> UnseenOutcome {
    let execution = status["execution_status"].as_str().unwrap_or("unknown");
    if status["postconditions_met"] == true && execution != "pending" && execution != "unknown" {
        UnseenOutcome::Live
    } else if status["postconditions_met"] == false
        && matches!(execution, "not_observed" | "reverted")
    {
        UnseenOutcome::Dead
    } else {
        UnseenOutcome::Wait
    }
}

alloy::sol! {
    #[allow(missing_docs)]
    #[sol(rpc)]
    interface SafeNonce {
        function nonce() external view returns (uint256);
    }
}

/// What the owner is told while a change that ran waits for the network to
/// settle it.
pub(crate) const SETTLING_NOTE: &str =
    "Your change ran; Orbit is waiting a minute or two for the network to settle it.";

fn output(value: serde_json::Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(json_pretty(
        &value,
    ))]))
}
/// What a review says when the compositions behind it cannot be read.
const APPROVAL_SCOPE_UNAVAILABLE: &str = "What this approval covers couldn't be summarised. Review the details below before you approve.";

impl Service {
    /// The review the owner page and the agent read: the frozen review plus
    /// `labels`, plain names for the addresses its price rows are keyed by.
    /// Names are read at serve time; nothing frozen changes.
    pub(crate) async fn public_review(
        &self,
        f: &crate::owner::checkout_review::Frozen,
    ) -> Result<serde_json::Value, String> {
        use crate::owner::checkout_review as review;
        let mut value = review::public(f)?;
        let (tokens, feeds) = review::priced_addresses(
            &f.module_assertions.before.state,
            &f.module_assertions.after,
        );
        let names = self
            .token_display_names(&f.module_assertions.before.chain, tokens)
            .await;
        value["labels"] = serde_json::json!(review::address_labels(&names, &feeds));
        // What this review changes beyond price routes. Empty only when every
        // call is on the settings-only allowlist.
        value["authority_changes"] = serde_json::json!(
            super::compose_tools::authority_change_sentences(&f.typed_calls, f.scope.module)
        );
        if let Some(root) = f.root {
            let state = self.settings().state_dir();
            let before_snapshot = &f.module_assertions.before;
            let machine = &before_snapshot.machine;
            // No active root yet: everything in the new root is gained. An
            // active root whose composition is missing is NOT "nothing before":
            // listing every package as new would over-claim.
            let before = if before_snapshot.state.root.is_zero() {
                Some(Vec::new())
            } else {
                crate::compose::load_caliber_for_root(
                    &state,
                    machine,
                    &format!("{:?}", before_snapshot.state.root),
                )
                .map(|b| b.doc.positions)
            };
            let after =
                crate::compose::load_caliber_for_root(&state, machine, &format!("{root:?}"));
            match (before, after) {
                (Some(before), Some(after)) => {
                    let installed = self.inner.packages.list(machine).unwrap_or_default();
                    // Names from pinned manifests only.
                    let package_names = super::perp_tools::perp_leverage::pinned_names(
                        &installed,
                        &self.settings().packages.trusted_curators,
                    );
                    // A summary that cannot cover every change is not shown as if it
                    // were complete.
                    match crate::compose::approval_scope(
                        &before,
                        &after.doc.positions,
                        &package_names,
                    ) {
                        Ok(mut scope) => {
                            self.note_perp_leverage(&mut scope, &installed, machine);
                            value["approval_scope"] = serde_json::json!(scope);
                        }
                        Err(note) => {
                            value["approval_scope"] = serde_json::json!([]);
                            value["approval_scope_note"] = serde_json::json!(note);
                        }
                    }
                }
                // Say so rather than stay silent or guess.
                _ => {
                    value["approval_scope"] = serde_json::json!([]);
                    value["approval_scope_note"] = serde_json::json!(APPROVAL_SCOPE_UNAVAILABLE);
                }
            }
        }
        Ok(value)
    }
    /// Compose's mandate gate for this draft, as a fact: the same paid-package
    /// predicate and the same onboarding `require` compose refuses with.
    /// `plan_package` is the plan payment's package that `prepare_checkout` adds
    /// to compose when its instruction isn't on the Safe yet (`needs_root`), so
    /// the input is compose's own. Unknown when the stage's evidence is a failed
    /// read (`require` lets that pass).
    pub(crate) async fn checkout_mandate_gate(
        &self,
        draft: &drafts::Draft,
        plan_package: Option<String>,
    ) -> crate::owner::change_plan::MandateGate {
        use crate::owner::change_plan::MandateGate;
        let safe = &draft.scope.safe;
        if !draft_needs_mandate(draft, false, |mut ids| {
            ids.extend(plan_package.clone());
            self.mandate_required_for_ids(safe, ids)
        }) {
            return MandateGate::NotNeeded;
        }
        let status = self.onboarding_status_with(safe, false).await;
        let stage = crate::onboarding::Stage::MandateDrafted;
        if crate::onboarding::require(&status, stage, "compose_root").is_err() {
            MandateGate::Required
        } else if status
            .stages
            .iter()
            .any(|s| s.stage == stage && s.state == crate::onboarding::StageState::Unknown)
        {
            MandateGate::Unknown
        } else {
            MandateGate::Satisfied
        }
    }
    pub(crate) async fn checkout_subscription_plan(
        &self,
        draft: &drafts::Draft,
    ) -> Result<Option<crate::owner::subscription_checkout::Plan>, McpError> {
        let intents = draft
            .items
            .iter()
            .filter_map(|i| match &i.intent {
                Intent::Subscription { tier, payment } => Some((tier, payment)),
                _ => None,
            })
            .collect::<Vec<_>>();
        if intents.len() > 1 {
            return Err(err(
                "A checkout can contain only one exact subscription review",
            ));
        }
        if let Some((tier, payment)) = intents.first() {
            crate::owner::subscription_checkout::prepare(self, payment, tier)
                .await
                .map(Some)
                .map_err(subscription_refusal)
        } else {
            Ok(None)
        }
    }
    pub(crate) async fn checkout_subscription_prerequisite(
        &self,
        scope: &Scope,
        id: alloy::primitives::B256,
        payment: &crate::onboard::subscription_consent::Reference,
        tier: &str,
    ) -> Result<serde_json::Value, McpError> {
        let frozen =
            crate::owner::checkout_review::load(&self.pipeline(), scope, id).map_err(err)?;
        let matches=frozen.draft.items.iter().filter(|i|matches!(&i.intent,Intent::Subscription{tier:t,payment:p} if t==tier&&p==payment)).count();
        if matches != 1 {
            return Err(err(
                "Subscription continuation does not match the frozen checkout consent",
            ));
        }
        let state = self.checkout_state(scope, id).await?;
        if state["owner_prerequisite_confirmed"] != true {
            return Err(err(
                "The exact owner checkout and root activation must be confirmed before subscription approval",
            ));
        }
        Ok(state)
    }
    /// Why a frozen review can never become a transaction.
    ///
    /// Both reasons are final: a review that can still be sent keeps blocking a
    /// changed draft, because replacing it silently would leave the owners
    /// holding a transaction Orbit has stopped expecting. A review that cannot
    /// run may be replaced. An observation that did not answer is not a reason:
    /// with the outcome unknown the guard stays.
    pub(crate) async fn review_unusable(
        &self,
        frozen: &crate::owner::checkout_review::Frozen,
    ) -> Result<Option<&'static str>, McpError> {
        use crate::tools::finalize_setup::Observed;
        if chrono::Utc::now().timestamp() >= frozen.expires_at {
            // Expiry is not revocation — the artifact and its bytes are kept —
            // but Orbit will not export or complete it, so it cannot become
            // a transaction through this product any more.
            return Ok(Some("expired"));
        }
        let ctx = self.pipeline();
        let cfg = ctx
            .settings
            .machines
            .get(&frozen.scope.safe)
            .ok_or_else(|| err("Checkout Safe is not configured"))?;
        let provider = ctx.providers.get(&cfg.chain).map_err(err)?;
        // A run already found is re-proven from its receipt.
        let observed = super::finalize_setup::observe_owner_outcome_kept(
            Some(&ctx.settings.state_dir()),
            provider,
            ctx.providers.endpoints(&cfg.chain).unwrap_or_default(),
            &frozen.preimage,
            frozen.capture.from_block,
        )
        .await?;
        Ok(match observed {
            // It ran and an inner call reverted: the nonce is spent, so this
            // exact transaction can never run again.
            Observed::Reverted(_) => Some("reverted"),
            // The nonce moved and neither of the Safe's own outcomes exists
            // for this digest, over a span read end to end: something else
            // took the nonce and this transaction can no longer be sent.
            Observed::NeverRan => Some("never_ran"),
            // Pending (still sendable), Executed (done), or Unknown (the read
            // did not answer) all keep the guard.
            _ => None,
        })
    }
    pub(crate) async fn existing_checkout(
        &self,
        draft: &drafts::Draft,
    ) -> Result<Option<crate::owner::checkout_review::Frozen>, McpError> {
        let latest =
            crate::owner::checkout_review::latest(&self.pipeline(), &draft.scope).map_err(err)?;
        if let Some(f) = &latest {
            // A review that can no longer become a transaction is not the
            // current checkout: handing it back would send the user to an
            // artifact nobody can execute.
            if self.review_unusable(f).await?.is_some() {
                return Ok(None);
            }
            if f.draft_revision != draft.revision || f.draft_digest != draft.digest {
                return Err(McpError::invalid_params(
                    REVIEW_MUST_BE_REPLACED_MESSAGE,
                    Some(serde_json::json!({
                        "code": crate::owner::change_plan::REVIEW_MUST_BE_REPLACED
                    })),
                ));
            }
        }
        Ok(latest)
    }
    pub(crate) async fn validated_checkout_export(
        &self,
        scope: &Scope,
        id: alloy::primitives::B256,
    ) -> Result<crate::owner::checkout_review::Frozen, McpError> {
        use crate::owner::{checkout_review as review, module_settings::checkout};
        let ctx = self.pipeline();
        let frozen = review::load(&ctx, scope, id).map_err(err)?;
        if chrono::Utc::now().timestamp() >= frozen.expires_at {
            return Err(err(
                "This review expired. Its original transaction is preserved; do not treat expiration as revocation",
            ));
        }
        review::revalidate(&ctx, &frozen.draft, &frozen.capture)
            .await
            .map_err(err)?;
        checkout::revalidate_baseline_snapshot(&ctx, &scope.safe, &frozen.module_assertions)
            .await
            .map_err(module_err)?;
        review::revalidate(&self.pipeline(), &frozen.draft, &frozen.capture)
            .await
            .map_err(err)?;
        Ok(frozen)
    }
    /// Orbit's own background check. Every poll interval
    /// (`mcp.poll_interval_s`), in the acting process, each checkout seen to
    /// run but not yet settled is read again; once the network settles it it is
    /// marked "ran", and when finalize already passed its gate, the second
    /// finalize (root, subscription) runs too. No owner action.
    pub(crate) fn spawn_checkout_settle_watch(&self) {
        static SPAWNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if SPAWNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let svc = self.clone();
        handle.spawn(async move {
            loop {
                let wait = svc.settings().mcp.poll_interval_s.max(1);
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                if svc.renewal_check_may_act() {
                    svc.settle_checkouts_once().await;
                    for machine in svc.finish_executed_checkouts_once().await {
                        svc.verify_after_finish(&machine).await;
                    }
                }
            }
        });
    }

    /// One pass of [`Self::spawn_checkout_settle_watch`]. Returns how many
    /// checkouts it marked "ran".
    pub(crate) async fn settle_checkouts_once(&self) -> usize {
        use crate::owner::pending_changes as pc;
        let ctx = self.pipeline();
        let state_dir = ctx.settings.state_dir();
        let mut marked = 0;
        for machine in ctx.settings.machines.keys() {
            let Some(scope) = pc::scope_of(&ctx, machine) else {
                continue;
            };
            for id in pc::settling_ids(&state_dir, &scope) {
                if pc::run_mark(&state_dir, &scope, id) == pc::RunMark::None {
                    if let Err(e) = self.checkout_state(&scope, id).await {
                        tracing::debug!(safe = %machine, reason = %crate::redact::scrub(&format!("{e:?}")), "a settling checkout could not be read yet");
                        continue;
                    }
                    if pc::run_mark(&state_dir, &scope, id) == pc::RunMark::None {
                        continue;
                    }
                    marked += 1;
                }
                if pc::settling(&state_dir, &scope, id).is_some_and(|s| s.finalize_due) {
                    let finished = self
                        .finalize_checkout_with(
                            ReviewArgs {
                                scope: scope.clone(),
                                id: Some(id),
                            },
                            Activation::Never,
                        )
                        .await;
                    match finished {
                        Ok(_) => {}
                        // Its own gate refused (the reviewed state no longer
                        // holds, e.g. a later checkout changed it first): it is
                        // not retried; the item stays "ran".
                        Err(e) if e.message == FINALIZE_GATE_REFUSAL => {
                            tracing::info!(safe = %machine, "a settled checkout's second finalize was refused by its own check; it stays marked as ran");
                        }
                        Err(_) => {
                            tracing::debug!(safe = %machine, "the second finalize of a settled checkout could not be read yet");
                            continue;
                        }
                    }
                }
                pc::clear_settling(&state_dir, &scope, id);
            }
        }
        marked
    }

    /// Finish a package change the owner executed, with no owner or agent
    /// action. The change plan calls this "Finishing" and says Orbit does it by
    /// itself.
    ///
    /// For each Safe's current prepared review, not waiting on the network
    /// to settle (that is the pass above):
    /// - seen to run ("ran"): `finalize_checkout` (local root activation);
    /// - finished ("done"): `close_checkout`. The caller then runs
    ///   [`Self::verify_after_finish`] so the status carries a verdict for
    ///   the new root.
    /// - not seen to run yet: at most every [`UNSEEN_RECHECK`], one Safe
    ///   nonce read; only once the nonce moved past the review is its status
    ///   read (which marks it ran once the network settled it).
    ///
    /// A finalize its own check refuses is not retried. Signs and sends
    /// nothing. Returns the Safes whose change it finished.
    pub(crate) async fn finish_executed_checkouts_once(&self) -> Vec<String> {
        use crate::owner::pending_changes as pc;
        let ctx = self.pipeline();
        let state_dir = ctx.settings.state_dir();
        let mut finished = Vec::new();
        for machine in ctx.settings.machines.keys() {
            let Some(scope) = pc::scope_of(&ctx, machine) else {
                continue;
            };
            let Ok(Some(latest)) = crate::owner::checkout_review::latest(&ctx, &scope) else {
                continue;
            };
            let id = latest.id;
            if pc::settling(&state_dir, &scope, id).is_some()
                || pc::finish_refused(&state_dir, &scope, id)
                || !finish_due(id)
            {
                continue;
            }
            let review = || ReviewArgs {
                scope: scope.clone(),
                id: Some(id),
            };
            if pc::run_mark(&state_dir, &scope, id) == pc::RunMark::None {
                if !self.unseen_review_may_have_run(&scope, &latest).await {
                    continue;
                }
                let Ok(status) = self.checkout_state(&scope, id).await else {
                    finish_later(id, FinishWait::Error);
                    continue;
                };
                if pc::run_mark(&state_dir, &scope, id) == pc::RunMark::None {
                    match unseen_outcome(&status) {
                        // The reviewed state is live with the nonce moved but no
                        // exact event (an owner run from the file).
                        // finalize_checkout's own gate decides; on a pass it records
                        // the evidence and the settle pass finishes it once the
                        // network has settled it.
                        UnseenOutcome::Live => {
                            match self
                                .finalize_checkout_with(review(), Activation::Never)
                                .await
                            {
                                Ok(_) => finish_clear(id),
                                Err(e) if e.message == FINALIZE_GATE_REFUSAL => {
                                    finish_later(id, FinishWait::Slow)
                                }
                                Err(_) => finish_later(id, FinishWait::Error),
                            }
                        }
                        // Its nonce went to another transaction (rejected in the
                        // Safe app, or replaced) and the reviewed state is not live:
                        // it can never run. It is not read again.
                        UnseenOutcome::Dead => {
                            tracing::info!(safe = %machine, "a prepared change's turn went to another transaction; Orbit stops checking it");
                            let _ = pc::mark_finish_refused(&state_dir, &scope, id);
                        }
                        UnseenOutcome::Wait => finish_later(id, FinishWait::Slow),
                    }
                    continue;
                }
            }
            if pc::run_mark(&state_dir, &scope, id) == pc::RunMark::Ran {
                if activated(id) {
                    // Activated already; only whether the whole change completed
                    // (a plan payment, say) is read again, at the slow cadence.
                    // finalize is not run again.
                    match self.checkout_state(&scope, id).await {
                        Ok(status) if status["completion_confirmed"] == true => {
                            let _ = pc::mark_done(&state_dir, &scope, id);
                        }
                        Ok(_) => {
                            finish_later(id, FinishWait::Slow);
                            continue;
                        }
                        Err(_) => {
                            finish_later(id, FinishWait::Error);
                            continue;
                        }
                    }
                } else {
                    match self
                        .finalize_checkout_with(review(), Activation::Never)
                        .await
                    {
                        Ok(_) => mark_activated(id),
                        Err(e) if e.message == FINALIZE_GATE_REFUSAL => {
                            tracing::info!(safe = %machine, "an executed change's finalize was refused by its own check; not retried");
                            let _ = pc::mark_finish_refused(&state_dir, &scope, id);
                            continue;
                        }
                        Err(_) => {
                            tracing::debug!(safe = %machine, "an executed change could not be finished yet");
                            finish_later(id, FinishWait::Error);
                            continue;
                        }
                    }
                    if pc::run_mark(&state_dir, &scope, id) != pc::RunMark::Done {
                        // A later step (a plan payment) is pending.
                        finish_later(id, FinishWait::Slow);
                        continue;
                    }
                }
            }
            match self.close_checkout(Parameters(review())).await {
                Ok(_) => finish_clear(id),
                Err(_) => {
                    tracing::debug!(safe = %machine, "a finished change could not be closed yet");
                    finish_later(id, FinishWait::Error);
                    continue;
                }
            }
            finished.push(machine.clone());
        }
        finished
    }

    /// `verify_setup` for a Safe whose change Orbit just finished. A read; it
    /// records the setup verdict for the now-active root, which is what the
    /// status reads as ready.
    pub(crate) async fn verify_after_finish(&self, machine: &str) {
        if let Err(e) = self
            .verify_setup(Parameters(super::VerifySetupArgs {
                machine: Some(machine.to_string()),
            }))
            .await
        {
            tracing::debug!(safe = %machine, reason = %crate::redact::scrub(&e.message), "verify_setup after a finished change could not run");
        }
    }

    /// A prepared review no read has seen run: has the Safe's nonce moved
    /// past it? One read, at most every [`UNSEEN_RECHECK`] per review.
    async fn unseen_review_may_have_run(
        &self,
        scope: &Scope,
        frozen: &crate::owner::checkout_review::Frozen,
    ) -> bool {
        static LAST: std::sync::Mutex<
            Option<std::collections::HashMap<alloy::primitives::B256, std::time::Instant>>,
        > = std::sync::Mutex::new(None);
        {
            let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
            let map = last.get_or_insert_with(Default::default);
            let now = std::time::Instant::now();
            if map
                .get(&frozen.id)
                .is_some_and(|at| now.duration_since(*at) < UNSEEN_RECHECK)
            {
                return false;
            }
            map.insert(frozen.id, now);
        }
        let Ok(cfg) = self.machine_cfg(&scope.safe) else {
            return false;
        };
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return false;
        };
        match SafeNonce::new(scope.expected_safe, provider)
            .nonce()
            .call()
            .await
        {
            Ok(n) => n > alloy::primitives::U256::from(frozen.preimage.nonce),
            Err(_) => false,
        }
    }

    /// The checkout's state from the chain and local records only. Used by the
    /// paths that hold the send lock (close, finalize, rereview, subscription
    /// continuation): they never wait on the Safe app, so the approval fields
    /// are `null` here.
    pub(crate) async fn checkout_state(
        &self,
        scope: &Scope,
        id: alloy::primitives::B256,
    ) -> Result<serde_json::Value, McpError> {
        self.checkout_state_with(scope, id, false).await
    }
    /// `with_approvals` (only `get_checkout_status`, never under the send
    /// lock): also read your wallets' approvals from the Safe app.
    pub(crate) async fn checkout_state_with(
        &self,
        scope: &Scope,
        id: alloy::primitives::B256,
        with_approvals: bool,
    ) -> Result<serde_json::Value, McpError> {
        // One settled-block read per endpoint for the whole status.
        super::finalize_setup::with_settled_memo(self.checkout_state_batch(
            scope,
            id,
            with_approvals,
        ))
        .await
    }

    async fn checkout_state_batch(
        &self,
        scope: &Scope,
        id: alloy::primitives::B256,
        with_approvals: bool,
    ) -> Result<serde_json::Value, McpError> {
        use crate::owner::{checkout_review as review, module_settings::checkout};
        use alloy::providers::Provider;
        let ctx = self.pipeline();
        let frozen = review::load(&ctx, scope, id).map_err(err)?;
        let cfg = &ctx.settings.machines[&scope.safe];
        let provider = ctx.providers.get(&cfg.chain).map_err(err)?;
        if provider.get_chain_id().await.map_err(err)? != scope.expected_chain_id {
            return Err(err("Checkout RPC chain mismatch"));
        }
        // A run already found is re-proven from its receipt.
        let observed = super::finalize_setup::observe_owner_outcome_kept(
            Some(&ctx.settings.state_dir()),
            provider,
            ctx.providers.endpoints(&cfg.chain).unwrap_or_default(),
            &frozen.preimage,
            frozen.capture.from_block,
        )
        .await?;
        let code = provider
            .get_code_at(scope.expected_safe)
            .await
            .map_err(err)?;
        let postconditions = alloy::primitives::keccak256(code) == frozen.capture.safe_code_hash
            && checkout::revalidate_post_snapshot(
                &ctx,
                &scope.safe,
                &frozen.module_assertions,
                frozen.root,
            )
            .await
            .is_ok();
        let current = self.pipeline();
        drafts::load(&current, scope).map_err(err)?;
        if current.settings.state_dir() != ctx.settings.state_dir()
            || current.settings.rpc_urls.get(&cfg.chain).map(|e| e.list())
                != ctx.settings.rpc_urls.get(&cfg.chain).map(|e| e.list())
        {
            return Err(err("Checkout context changed during execution check"));
        }
        let mut execution = serde_json::to_value(observed.execution()).map_err(err)?;
        let confirmed = observed.confirmed();
        if let Some(object) = execution.as_object_mut() {
            object.insert(
                "safe_tx_hash".into(),
                serde_json::json!(frozen.safe_tx_hash),
            );
        }
        let local_active = self.checkout_root_active(&frozen)?;
        let owner_confirmed =
            confirmed && postconditions && (frozen.root.is_none() || local_active);
        // Your wallets' approvals, from the Safe app, beside the subscription
        // read. Asked only by get_checkout_status and only while the batch can
        // still run; bounded by the per-read budget (the service's own short
        // cache answers repeat polls).
        // A confirmed execution is no longer waiting, wherever it was seen. A
        // local mark only, and only once the chain's own safe block covers it (a
        // reorg could undo it). The reviewed outcome live with the nonce moved
        // counts as ran, as finalize accepts it; settled once the ceiling covers
        // it.
        let outcome_live = postconditions && observed.nonce_advanced();
        let state_dir = ctx.settings.state_dir();
        let live_pending = crate::owner::pending_changes::settling(&state_dir, scope, frozen.id)
            .is_some_and(|s| s.live_outcome)
            && crate::owner::pending_changes::run_mark(&state_dir, scope, frozen.id)
                == crate::owner::pending_changes::RunMark::None;
        let settled_nonce = if live_pending && outcome_live {
            super::finalize_setup::settled_nonce_moved(
                provider,
                ctx.providers.endpoints(&cfg.chain).unwrap_or_default(),
                &frozen.preimage,
            )
            .await
        } else {
            None
        };
        let ran = super::finalize_setup::mark_ran_if_settled(
            &state_dir,
            scope,
            frozen.id,
            &observed,
            outcome_live,
            settled_nonce,
        );
        // Seen to run, not yet settled: said plainly, and Orbit reads it again in
        // the background until it is marked.
        let settling =
            !ran && crate::owner::pending_changes::settling(&state_dir, scope, frozen.id).is_some();
        // While it settles, say why when the network connections are the reason
        // (one public one answered, or they disagree). Shared with the read
        // above: no extra reads.
        let settling_reason = if settling {
            super::finalize_setup::settled_why(
                provider,
                ctx.providers.endpoints(&cfg.chain).unwrap_or_default(),
            )
            .await
        } else {
            None
        };
        let run_state = if ran {
            serde_json::json!("ran")
        } else if settling {
            serde_json::json!("settling")
        } else {
            serde_json::Value::Null
        };
        let approvals_needed =
            with_approvals && !matches!(observed.wire(), "confirmed" | "reverted");
        let approvals_read = async {
            if !approvals_needed {
                return super::proposal_journal::Approvals::NotApplicable;
            }
            tokio::time::timeout(
                super::proposal_journal::APPROVALS_READ_BUDGET,
                super::proposal_journal::Transport::new(&ctx.settings.state_dir())
                    .approvals(&frozen.preimage, frozen.safe_tx_hash),
            )
            .await
            .unwrap_or(super::proposal_journal::Approvals::Unreadable(
                super::proposal_journal::APPROVALS_UNREACHABLE,
            ))
        };
        let (subscription, approvals_read) = futures::join!(
            self.checkout_subscription_plan(&frozen.draft),
            approvals_read
        );
        let (approvals, ready_to_run, approvals_unreadable) = approvals_read.wire();
        let subscription_complete = match &subscription {
            Ok(Some(p)) => matches!(
                p.status,
                crate::owner::subscription_checkout::Status::AlreadyApproved
                    | crate::owner::subscription_checkout::Status::AlreadyActive
            ),
            Ok(None) => true,
            Err(_) => false,
        };
        let subscription_status = match subscription {
            Ok(Some(p)) => serde_json::to_value(p).map_err(err)?,
            Ok(None) => serde_json::Value::Null,
            Err(_) => serde_json::json!({"status":"unavailable"}),
        };

        Ok(
            serde_json::json!({"review":self.public_review(&frozen).await.map_err(err)?,
            // Four outcomes, because "the nonce moved" is not one fact. `reverted`
            // ran and failed, `not_observed` never ran, and `unknown` is a read
            // that did not answer; only the first two may be told to a user as
            // something that will not run again.
            "execution_status":observed.wire(),"execution":execution,
            "execution_unreadable":observed.why(),
            // The numbers behind the sentence, for the disclosure.
            "execution_unreadable_detail":observed.unreadable_detail(),
            "review_expired":chrono::Utc::now().timestamp()>=frozen.expires_at,
            "review_expires_at":frozen.expires_at,
            "postconditions_met":postconditions,"local_root_active":local_active,"owner_prerequisite_confirmed":owner_confirmed,"subscription_approval":subscription_status,"completion_confirmed":owner_confirmed&&subscription_complete,
            "approvals":approvals,"ready_to_run":ready_to_run,"approvals_unreadable":approvals_unreadable,
            // "ran" once the network settled it; "settling" while Orbit waits for
            // that (it keeps checking on its own).
            "run_state":run_state,
            "settling_note":settling.then_some(SETTLING_NOTE),
            "settling_reason":settling_reason}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A carried market list is reviewed when its signer choice changes the
    /// root, and is then bound into the batch.
    #[test]
    fn a_carried_market_list_that_changes_the_signer_is_reviewed_and_bound() {
        const SRC: &str = include_str!("compose_tools.rs");
        let at = SRC.find("carried_draft_changes_root(d,").unwrap();
        let body = &SRC[at..at + 1200];
        let review = body
            .find("require_reviewable(d, args.perp_market_revision")
            .unwrap();
        let bound = body.find("perp_draft = Some(d.clone());").unwrap();
        assert!(review < bound);
    }
    /// A cooldown-only update on a perps Safe. compose's next step stages the
    /// change with the market list's revision and the wait choice; Pending
    /// changes stages it as is, and checkout re-composes with both, so it never
    /// stops on "pass its exact perp_market_revision" (an argument
    /// prepare_checkout doesn't take).
    #[test]
    fn a_cooldown_only_change_carries_its_market_revision_and_wait_through_checkout() {
        let settings: crate::settings::Settings = toml::from_str(
            r#"
[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
"#,
        )
        .unwrap();
        let answer = super::super::compose_tools::with_settings_only_draft_args(
            serde_json::json!({"settings_only": true, "next_action": {"tool": "update_checkout_draft"}}),
            "demo",
            &settings.machines["demo"],
            8453,
            vec![],
            None,
            None,
            Some("market-rev".into()),
            Some(86_400),
        );
        let change: Change =
            serde_json::from_value(answer["next_action"]["args"]["change"].clone()).unwrap();
        let Change::Add { intent } = change else {
            panic!("an add")
        };
        let Intent::PermissionRoot {
            perp_market_revision,
            module_cooldown_seconds,
            package_ids,
            ..
        } = intent
        else {
            panic!("a permissions change")
        };
        assert_eq!(perp_market_revision.as_deref(), Some("market-rev"));
        assert_eq!(module_cooldown_seconds, Some(86_400));
        let compose = checkout_compose_args(
            "demo",
            None,
            None,
            perp_market_revision,
            module_cooldown_seconds,
            package_ids,
            Vec::new(),
            false,
        )
        .unwrap();
        assert!(compose.remove_position_ids.is_none());
        assert!(compose.accept_changed_existing.is_none());
        assert_eq!(compose.perp_market_revision.as_deref(), Some("market-rev"));
        assert_eq!(compose.module_cooldown_seconds, Some(86_400));
        assert_eq!(compose.keep_existing, Some(true));
        // Absent stays absent.
        let none = super::super::compose_tools::with_settings_only_draft_args(
            serde_json::json!({"settings_only": true, "next_action": {}}),
            "demo",
            &settings.machines["demo"],
            8453,
            vec!["dialectic/x".into()],
            None,
            None,
            None,
            None,
        );
        let intent = &none["next_action"]["args"]["change"]["intent"];
        assert!(intent.get("perp_market_revision").is_none());
        assert!(intent.get("module_cooldown_seconds").is_none());
    }
    /// The refusal an owner can act on only by waiting for the package's
    /// publisher carries a typed code; every other refusal keeps its words and
    /// no code.
    #[test]
    fn a_package_that_cannot_pay_as_published_is_refused_with_a_code() {
        let typed = subscription_refusal(
            crate::owner::subscription_checkout::PACKAGE_UPDATE_REQUIRED.to_string(),
        );
        assert_eq!(
            typed.data,
            Some(serde_json::json!({"code":"package_update_required"}))
        );
        let other = subscription_refusal("Subscription payer changed".into());
        assert_eq!(other.data, None);
        assert_eq!(other.message, "Subscription payer changed");
    }
    /// Pending changes knows before Prepare that a paid package needs a
    /// mandate, from the same predicate compose refuses with.
    #[test]
    fn a_draft_with_a_paid_package_needs_a_mandate_until_one_is_drafted() {
        let draft = |ids: &[&str]| -> drafts::Draft {
            serde_json::from_value(serde_json::json!({
                "schema_version": 1,
                "scope": {"safe":"demo","expected_safe":format!("0x{}", "1".repeat(40)),"expected_chain_id":1,"module":format!("0x{}", "2".repeat(40))},
                "revision": 1,
                "items": [{"id":"a","intent":{"kind":"permission_root","gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":ids}}],
                "digest": "d",
            }))
            .unwrap()
        };
        let venue = |ids: Vec<String>| ids.iter().any(|id| id == "dialectic/usd-yield");
        assert!(draft_needs_mandate(
            &draft(&["dialectic/usd-yield"]),
            false,
            venue
        ));
        assert!(!draft_needs_mandate(
            &draft(&["dialectic/usd-yield"]),
            true,
            venue
        ));
        assert!(!draft_needs_mandate(
            &draft(&["dialectic/starter-kit"]),
            false,
            venue
        ));
    }
    /// Once the limits are drafted but not yet signed, the draft says so, so
    /// Pending changes can tell the owner the limits are signed separately.
    #[test]
    fn a_drafted_but_unsigned_mandate_is_reported_for_paid_drafts_only() {
        assert_eq!(mandate_state(true, false, false), (true, false));
        assert_eq!(mandate_state(true, true, false), (false, true));
        assert_eq!(mandate_state(true, true, true), (false, false));
        assert_eq!(mandate_state(false, true, false), (false, false));
        assert_eq!(mandate_state(false, false, false), (false, false));
    }
    /// compose's mandate refusal carries a typed code, so the owner page never
    /// has to read its words.
    #[test]
    fn the_compose_mandate_refusal_is_typed() {
        let e = crate::tools::compose_tools::mandate_required("draft one first".into());
        assert_eq!(
            e.data,
            Some(serde_json::json!({"code":"mandate_required",
                "use_instead": {"tool": "propose_global_mandate"}}))
        );
        assert_eq!(e.message, "draft one first");
    }
    #[tokio::test]
    async fn the_draft_read_says_whether_a_mandate_is_required() {
        let dir = tempfile::tempdir().unwrap();
        let service =
            crate::tools::tests::offline_service(&dir.path().canonicalize().unwrap()).await;
        let cfg = service.pipeline_snapshot().settings.machines["demo"].clone();
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            module: cfg.module,
        };
        let v: serde_json::Value = serde_json::from_str(
            &service
                .get_checkout_draft(Parameters(scope))
                .await
                .unwrap()
                .content[0]
                .as_text()
                .unwrap()
                .text,
        )
        .unwrap();
        assert_eq!(v["mandate_required"], false, "{v}");
        assert!(v["items"].is_array(), "{v}");
    }
    /// Pending changes labels `addOperator`/`addGuardian` like the setup page,
    /// so the draft read names the configured wallets.
    #[tokio::test]
    async fn the_draft_read_names_the_configured_operator_and_guardian() {
        let dir = tempfile::tempdir().unwrap();
        let service =
            crate::tools::tests::offline_service(&dir.path().canonicalize().unwrap()).await;
        let (op, guardian) = (
            alloy::primitives::Address::repeat_byte(0x11),
            alloy::primitives::Address::repeat_byte(0x22),
        );
        {
            let mut settings = service.inner.settings.write().unwrap();
            let cfg = settings.machines.get_mut("demo").unwrap();
            cfg.operator_address = Some(op);
            cfg.guardian_address = Some(guardian);
        }
        let cfg = service.settings().machines["demo"].clone();
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            module: cfg.module,
        };
        let v: serde_json::Value = serde_json::from_str(
            &service
                .get_checkout_draft(Parameters(scope))
                .await
                .unwrap()
                .content[0]
                .as_text()
                .unwrap()
                .text,
        )
        .unwrap();
        assert_eq!(v["operator"], serde_json::json!(op), "{v}");
        assert_eq!(v["guardian"], serde_json::json!(guardian), "{v}");
    }
    #[tokio::test]
    async fn checkout_unknown_references_cannot_export_finalize_close_or_authorize_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let service =
            crate::tools::tests::offline_service(&dir.path().canonicalize().unwrap()).await;
        let ctx = service.pipeline_snapshot();
        let cfg = &ctx.settings.machines["demo"];
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            module: cfg.module,
        };
        let id = alloy::primitives::B256::repeat_byte(8);
        assert!(service.validated_checkout_export(&scope, id).await.is_err());
        assert!(
            service
                .get_checkout_status(Parameters(ReviewArgs {
                    scope: scope.clone(),
                    id: Some(id)
                }))
                .await
                .is_err()
        );
        assert!(
            service
                .finalize_checkout(Parameters(ReviewArgs {
                    scope: scope.clone(),
                    id: Some(id)
                }))
                .await
                .is_err()
        );
        assert!(
            service
                .close_checkout(Parameters(ReviewArgs {
                    scope: scope.clone(),
                    id: Some(id)
                }))
                .await
                .is_err()
        );
        let payment = crate::onboard::subscription_consent::Reference {
            payer: crate::onboard::subscription_consent::Payer {
                safe: "demo".into(),
                chain: "mainnet".into(),
                chain_id: 1,
                safe_address: cfg.safe,
                module_address: cfg.module,
            },
            quote_digest: "a".repeat(64),
        };
        assert!(
            service
                .checkout_subscription_prerequisite(&scope, id, &payment, "basic")
                .await
                .is_err()
        );
        assert!(
            crate::owner::checkout_review::latest(&ctx, &scope)
                .unwrap()
                .is_none()
        );
    }
}

#[cfg(test)]
mod lifecycle_tests {
    //! Endpoint/storage lifecycle tests only. The synthetic Proof below does
    //! not exercise or certify prepare_checkout's fork simulation path.
    use super::*;
    use crate::owner::{
        checkout_review as review,
        module_settings::{self, checkout, controls::Control},
    };
    use alloy::{
        primitives::{Address, B256, Bytes, U256, keccak256},
        sol_types::SolValue,
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    struct Chain {
        chain_id: u64,
        nonce: u64,
        /// The block at which `nonce` became current. A pinned `nonce()` read
        /// below this answers the old value, as a real Safe does; without it every
        /// pinned read answers the latest nonce.
        nonce_moved_at: Option<u64>,
        block: u64,
        /// The block the endpoint calls settled (`safe` tag); `None` answers the
        /// head.
        safe: Option<u64>,
        controls: BTreeMap<Control, String>,
        root: B256,
        logs: Vec<Value>,
        /// The endpoint cannot answer the log read. An empty answer would be
        /// proven absence; this is the other thing.
        logs_unanswerable: bool,
        receipts: BTreeMap<String, Value>,
        reorg: bool,
        reads: Vec<Value>,
        /// Token contracts answering `(symbol(), name())`.
        tokens: BTreeMap<Address, (&'static str, &'static str)>,
        /// The module has code only from this block (a real deployment boundary,
        /// so the feed inventory reads its history), and log reads answer only
        /// the filtered address. `None`: code at every block.
        deployed_at: Option<u64>,
        /// Each `eth_getLogs` answer takes this long (a slow public endpoint), so
        /// a read can hit its time limit partway.
        logs_delay_ms: u64,
        /// Requests the stub has accepted and not yet answered (or dropped). A
        /// read cut off at its time limit leaves its last log read in flight;
        /// [`answered_all`] waits for it so each read's requests are its own.
        in_flight: usize,
    }
    /// Counts one request in [`Chain::in_flight`] until it is answered or dropped.
    struct InFlight(Arc<Mutex<Chain>>);
    impl Drop for InFlight {
        fn drop(&mut self) {
            let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
            c.in_flight -= 1;
        }
    }
    /// Wait (bounded, generously) until the stub has answered every request it
    /// accepted.
    async fn answered_all(f: &Fixture) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while f.chain.lock().unwrap().in_flight > 0 {
            assert!(
                std::time::Instant::now() < until,
                "a request to the stub never finished"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    fn fields() -> [(Control, &'static str); 6] {
        [
            (
                Control::PositionIncreaseLossBps,
                "maxPositionIncreaseLossBps()",
            ),
            (
                Control::PositionDecreaseLossBps,
                "maxPositionDecreaseLossBps()",
            ),
            (Control::SwapLossBps, "maxSwapLossBps()"),
            (
                Control::InstructionCooldownSeconds,
                "instrCooldownDuration()",
            ),
            (Control::SwapCooldownSeconds, "swapCooldownDuration()"),
            (Control::BridgeCooldownSeconds, "bridgeCooldownDuration()"),
        ]
    }
    fn safe() -> Address {
        Address::from_word(B256::from(U256::from(1)))
    }
    fn block_hash(block: u64) -> B256 {
        B256::from(U256::from(block + 1000))
    }
    async fn rpc(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<Chain>>>,
        axum::Json(req): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let delay = {
            let mut s = state.lock().unwrap();
            s.in_flight += 1;
            if req["method"] == "eth_getLogs" {
                s.logs_delay_ms
            } else {
                0
            }
        };
        let _in_flight = InFlight(state.clone());
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        let mut s = state.lock().unwrap();
        s.reads.push(req.clone());
        let result = match req["method"].as_str().unwrap() {
            "eth_chainId" => json!(format!("0x{:x}", s.chain_id)),
            "eth_blockNumber" => json!(format!("0x{:x}", s.block)),
            "eth_getCode" => match (s.deployed_at, req["params"][1].as_str()) {
                (Some(at), Some(b))
                    if u64::from_str_radix(b.trim_start_matches("0x"), 16)
                        .is_ok_and(|b| b < at) =>
                {
                    json!("0x")
                }
                _ => json!("0x6000"), // Historical deployment proof intentionally unavailable.
            },
            "eth_getBalance" => json!("0x0"),
            "eth_getLogs" if s.logs_unanswerable => {
                return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],
                    "error":{"code":-32000,"message":"query returned more than 10000 results"}}));
            }
            "eth_getLogs" if s.deployed_at.is_some() => {
                let address = req["params"][0]["address"].clone();
                json!(
                    s.logs
                        .iter()
                        .filter(|l| l["address"].as_str().map(str::to_ascii_lowercase)
                            == address.as_str().map(str::to_ascii_lowercase))
                        .collect::<Vec<_>>()
                )
            }
            "eth_getLogs" => json!(s.logs),
            "eth_getTransactionReceipt" => s
                .receipts
                .get(req["params"][0].as_str().unwrap())
                .cloned()
                .unwrap_or(Value::Null),
            "eth_getBlockByNumber" => {
                let n = match req["params"][0].as_str() {
                    Some("safe") | Some("finalized") => s.safe.unwrap_or(s.block),
                    p => p
                        .and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok())
                        .unwrap_or(s.block),
                };
                let mut b = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                b.header.inner.number = n;
                // A mock chain whose head is stamped 1970 is not standing in for
                // anything: the head's age is judged before pinning postcondition
                // reads to it, so this fixture dates its blocks the way a live
                // chain does: the head now, earlier blocks two seconds apart.
                b.header.inner.timestamp = crate::chain::clock_now_s()
                    .saturating_sub(s.block.saturating_sub(n).saturating_mul(2));
                b.header.hash = if s.reorg {
                    B256::repeat_byte(99)
                } else {
                    block_hash(n)
                };
                serde_json::to_value(b).unwrap()
            }
            "eth_call" => {
                let input: Bytes = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .unwrap()
                    .parse()
                    .unwrap();
                let is = |sig: &str| input[..4] == keccak256(sig)[..4];
                let pinned = req["params"]
                    .get(1)
                    .and_then(|b| b.as_str())
                    .and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                let token = req["params"][0]["to"]
                    .as_str()
                    .and_then(|a| a.parse::<Address>().ok())
                    .and_then(|a| s.tokens.get(&a).copied());
                let data = if let (Some((symbol, _)), true) = (token, is("symbol()")) {
                    symbol.to_string().abi_encode()
                } else if let (Some((_, name)), true) = (token, is("name()")) {
                    name.to_string().abi_encode()
                } else if is("nonce()") {
                    let moved = match (s.nonce_moved_at, pinned) {
                        (Some(at), Some(block)) if block < at => s.nonce.saturating_sub(1),
                        _ => s.nonce,
                    };
                    U256::from(moved).abi_encode()
                } else if is("getOwners()") {
                    vec![Address::repeat_byte(3)].abi_encode()
                } else if is("getThreshold()") {
                    U256::from(1).abi_encode()
                } else if is("isModuleEnabled(address)") || is("isOperator(address)") {
                    true.abi_encode()
                } else if is("allowedInstrRoot()") {
                    s.root.abi_encode()
                } else if is("operatingMode()") {
                    U256::from(2).abi_encode()
                } else if is("accountingCurrency()") {
                    Address::repeat_byte(4).abi_encode()
                } else if is("isFeedRouteRegistered(address)")
                    || is("isWhitelistedRecipient(uint256,address)")
                {
                    false.abi_encode()
                } else if is("getSwapperTargets(uint16)") {
                    (Address::ZERO, Address::ZERO).abi_encode()
                } else if is("getMaxBridgeLossBps(uint16)") || is("getFeedStaleThreshold(address)")
                {
                    U256::ZERO.abi_encode()
                } else if let Some((field, _)) = fields().iter().find(|(_, sig)| is(sig)) {
                    s.controls[field].parse::<U256>().unwrap().abi_encode()
                } else {
                    return axum::Json(
                        json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"unsupported isolated read"}}),
                    );
                };
                json!(format!("0x{}", alloy::hex::encode(data)))
            }
            other => panic!("unexpected RPC request {other}; lifecycle fixture permits reads only"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }
    struct Fixture {
        dir: tempfile::TempDir,
        svc: Service,
        scope: Scope,
        chain: Arc<Mutex<Chain>>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    async fn fixture() -> Fixture {
        fixture_with(Vec::new()).await
    }
    /// An endpoint that answers every request with HTTP 429, as a keyless
    /// public endpoint does.
    async fn always_busy() -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    "Too Many Requests",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        (
            url,
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
        )
    }
    /// The fixture with `extra` endpoints configured after the stub's own.
    async fn fixture_with(extra: Vec<String>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::tools::tests::offline_service(&dir.path().canonicalize().unwrap()).await;
        let root = base.libraries()["demo"].root();
        let chain = Arc::new(Mutex::new(Chain {
            chain_id: 1,
            nonce: 7,
            nonce_moved_at: None,
            block: 100,
            safe: None,
            controls: fields()
                .into_iter()
                .map(|(f, _)| (f, if f.is_bps() { "50" } else { "0" }.into()))
                .collect(),
            root,
            logs: vec![],
            logs_unanswerable: false,
            receipts: BTreeMap::new(),
            reorg: false,
            reads: vec![],
            tokens: BTreeMap::new(),
            deployed_at: None,
            logs_delay_ms: 0,
            in_flight: 0,
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&endpoint);
        let router = crate::onboard::rpc_stub_tests_support::answering_batches(
            axum::Router::new()
                .route("/", axum::routing::post(rpc))
                .with_state(chain.clone()),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut settings = base.settings();
        let endpoints = if extra.is_empty() {
            crate::settings::Endpoints::One(endpoint)
        } else {
            crate::settings::Endpoints::Many(std::iter::once(endpoint).chain(extra).collect())
        };
        settings.rpc_urls.insert("mainnet".into(), endpoints);
        settings.machines.get_mut("demo").unwrap().deploy_block = Some(1);
        settings.machines.get_mut("demo").unwrap().operator_address = Some(Address::repeat_byte(3));
        crate::perms::write_private(
            &settings.config_path(),
            toml::to_string(&settings).unwrap().as_bytes(),
        )
        .unwrap();
        let svc = Service::new(settings).await.unwrap();
        let cfg = svc.machine_cfg("demo").unwrap();
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            module: cfg.module,
        };
        Fixture {
            dir,
            svc,
            scope,
            chain,
            server,
        }
    }
    fn value(out: CallToolResult) -> Value {
        let rmcp::model::RawContent::Text(t) = &out.content[0].raw else {
            panic!("expected JSON text")
        };
        serde_json::from_str(&t.text).unwrap()
    }
    fn args(f: &Fixture, id: B256) -> Parameters<ReviewArgs> {
        Parameters(ReviewArgs {
            scope: f.scope.clone(),
            id: Some(id),
        })
    }
    fn draft(f: &Fixture) -> drafts::Draft {
        drafts::load(&f.svc.pipeline(), &f.scope).unwrap()
    }
    async fn make_review(f: &Fixture, field: Control, amount: &str) -> module_settings::Review {
        let ctx = f.svc.pipeline();
        let before = module_settings::inspect(&ctx, "demo", Default::default())
            .await
            .unwrap();
        module_settings::prepare(
            &ctx,
            "demo",
            module_settings::Edit::SetControl {
                field,
                value: amount.into(),
            },
            Default::default(),
            Some(before),
        )
        .await
        .unwrap()
    }
    async fn add(f: &Fixture, field: Control, amount: &str) -> drafts::Draft {
        let r = make_review(f, field, amount).await;
        serde_json::from_value(value(
            f.svc
                .update_checkout_draft(Parameters(UpdateArgs {
                    scope: f.scope.clone(),
                    expected_revision: draft(f).revision,
                    change: Change::Add {
                        intent: Intent::ModuleControl { review_id: r.id },
                    },
                }))
                .await
                .unwrap(),
        ))
        .unwrap()
    }
    async fn freeze(f: &Fixture) -> review::Frozen {
        let ctx = f.svc.pipeline();
        let draft = draft(f);
        let ids = draft
            .items
            .iter()
            .filter_map(|i| {
                if let Intent::ModuleControl { review_id } = &i.intent {
                    Some(review_id.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let plan = checkout::prepare(&ctx, "demo", &ids, &[]).await.unwrap();
        let capture = review::capture(&ctx, &f.scope).await.unwrap();
        let (batch, summaries) = crate::owner_tx::build_batch(
            "lifecycle-storage-only",
            "Synthetic proof; not a fork simulation test",
            f.scope.expected_chain_id,
            f.scope.expected_safe,
            chrono::Utc::now().timestamp_millis() as u64,
            &plan.calls,
        )
        .unwrap();
        // Only storage/API lifecycle is under test; this synthetic proof is
        // never returned by prepare_checkout and cannot certify fork execution.
        let proof:review::Proof=serde_json::from_value(json!({"batch_hash":keccak256(serde_jcs::to_vec(&batch).unwrap()),"postconditions_hash":keccak256(serde_jcs::to_vec(&plan.assertions).unwrap()),"root":null})).unwrap();
        review::freeze(
            &ctx,
            draft,
            capture,
            &batch,
            summaries,
            plan.calls,
            plan.assertions,
            proof,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    }
    fn match_state(f: &Fixture, frozen: &review::Frozen) {
        let mut c = f.chain.lock().unwrap();
        c.controls = frozen
            .module_assertions
            .after
            .controls
            .as_ref()
            .unwrap()
            .values
            .iter()
            .map(|(k, v)| (*k, v.clone().unwrap()))
            .collect();
        c.root = frozen.root.unwrap_or(frozen.module_assertions.after.root);
    }
    fn execute(f: &Fixture, frozen: &review::Frozen) -> String {
        match_state(f, frozen);
        let mut c = f.chain.lock().unwrap();
        c.nonce = frozen.preimage.nonce + 1;
        c.block += 1;
        let tx = B256::from(U256::from(c.block + 5000));
        let txs = format!("{tx:?}");
        let hash = block_hash(c.block);
        let log = json!({"address":f.scope.expected_safe,"topics":[keccak256("ExecutionSuccess(bytes32,uint256)")],"data":format!("{:?}{}",frozen.safe_tx_hash,"00".repeat(32)),"blockHash":hash,"blockNumber":format!("0x{:x}",c.block),"transactionHash":tx,"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        let receipt = json!({"type":"0x0","status":"0x1","cumulativeGasUsed":"0x5208","logs":[log.clone()],"logsBloom":format!("0x{}","00".repeat(256)),"transactionHash":tx,"transactionIndex":"0x0","blockHash":hash,"blockNumber":format!("0x{:x}",c.block),"gasUsed":"0x5208","effectiveGasPrice":"0x1","from":Address::repeat_byte(3),"to":safe(),"contractAddress":null});
        c.logs.push(log);
        c.receipts.insert(txs.clone(), receipt);
        txs
    }
    async fn freeze_root(f: &Fixture, position: u64) -> review::Frozen {
        let ctx = f.svc.pipeline();
        let draft = draft(f);
        let ids = draft
            .items
            .iter()
            .filter_map(|i| {
                if let Intent::ModuleControl { review_id } = &i.intent {
                    Some(review_id.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let plan = checkout::prepare(&ctx, "demo", &ids, &[]).await.unwrap();
        let capture = review::capture(&ctx, &f.scope).await.unwrap();
        let path = f
            .dir
            .path()
            .join("calibers")
            .join(format!("fixture-{position}.rootfile.toml"));
        let raw = format!(
            r#"[instructions.example.action."position-{position}"]
position_id = "{position}"
description = "Isolated root recovery fixture"
is_debt = false
group_id = "0"
instruction_type = 0
affected_tokens = []
position_tokens = []
commands = ["0xeacf9ba6010100ff00000081694b33ec7ae7f9f402f2b5fc17063c03222f5809"]
state = ["0x0000000000000000000000000000000000000000000000000000000000000000"]
bitmap = "0"
inputs_slots = []
"#
        );
        crate::perms::write_private(&path, raw.as_bytes()).unwrap();
        let path = path.canonicalize().unwrap();
        let lib = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(path.clone()),
        )
        .await
        .unwrap();
        let root = lib.root();
        let mut typed = plan.calls;
        typed.push(crate::owner_tx::OwnerCall {
            to: f.scope.module,
            sig: "setAllowedInstrRoot(bytes32)".into(),
            args: vec![format!("{root:?}")],
            summary: "Isolated root fixture".into(),
        });
        let (batch, summaries) = crate::owner_tx::build_batch(
            "root-lifecycle-storage-only",
            "Synthetic proof, not fork acceptance",
            1,
            f.scope.expected_safe,
            position,
            &typed,
        )
        .unwrap();
        let preimage = review::preimage(&f.scope, capture.nonce, &batch).unwrap();
        let cfg = &ctx.settings.machines["demo"];
        let previous_path = match cfg.rootfile.as_ref().unwrap() {
            crate::settings::RootfileSource::Local(p) => p,
            _ => panic!("local fixture"),
        };
        let binding = json!({"machine":"demo","chain":"mainnet","chain_id":1,"safe":f.scope.expected_safe,"module":f.scope.module,"rootfile":path,"file_hash":keccak256(raw.as_bytes()),"root":root,"from_block":capture.from_block,"preimage":preimage,"previous":{"source":cfg.rootfile.as_ref().unwrap().to_string(),"root":plan.before.state.root,"file_hash":keccak256(std::fs::read(previous_path).unwrap())},"finalized":false});
        let proof:review::Proof=serde_json::from_value(json!({"batch_hash":keccak256(serde_jcs::to_vec(&batch).unwrap()),"postconditions_hash":keccak256(serde_jcs::to_vec(&plan.assertions).unwrap()),"root":root})).unwrap();
        review::freeze(
            &ctx,
            draft,
            capture,
            &batch,
            summaries,
            typed,
            plan.assertions,
            proof,
            Some(root),
            None,
            Some(binding),
            None,
        )
        .unwrap()
    }
    fn assert_no_send(f: &Fixture) {
        assert!(
            f.chain
                .lock()
                .unwrap()
                .reads
                .iter()
                .all(|r| !r["method"].as_str().unwrap().starts_with("eth_send"))
        );
    }
    #[tokio::test]
    async fn checkout_lifecycle_two_runs_close_exact_ids_and_preserve_newer_edits_history() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        let exported = value(f.svc.get_checkout_export(args(&f, first.id)).await.unwrap());
        assert_eq!(exported["review"]["json"], first.json);
        execute(&f, &first);
        assert_eq!(
            value(f.svc.finalize_checkout(args(&f, first.id)).await.unwrap())["completion_confirmed"],
            true
        );
        let newer = add(&f, Control::PositionIncreaseLossBps, "80").await;
        let new_item = newer
            .items
            .iter()
            .find(|i| !first.draft.items.contains(i))
            .unwrap()
            .clone();
        let closed = value(f.svc.close_checkout(args(&f, first.id)).await.unwrap());
        assert_eq!(closed["closed"], true);
        assert_eq!(draft(&f).items, vec![new_item]);
        assert!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            value(f.svc.get_checkout_review(args(&f, first.id)).await.unwrap())["review"]["json"],
            first.json
        );
        let second = freeze(&f).await;
        assert_ne!(first.id, second.id);
        assert_eq!(second.preimage.nonce, first.preimage.nonce + 1);
        let before = draft(&f);
        assert!(
            f.svc.close_checkout(args(&f, first.id)).await.is_err(),
            "old close cannot retire a newer reference"
        );
        assert_eq!(draft(&f), before);
        execute(&f, &second);
        assert_eq!(
            value(f.svc.close_checkout(args(&f, second.id)).await.unwrap())["closed"],
            true
        );
        assert!(draft(&f).items.is_empty());
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, first.id)
                .unwrap()
                .json,
            first.json
        );
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, second.id)
                .unwrap()
                .json,
            second.json
        );
        assert_no_send(&f);
    }

    // ==================== Review-unusable predicate ====================
    // One predicate, keyed on what the chain says about the reviewed batch,
    // never on the bare nonce. Four outcomes:
    //   1 ExecutionSuccess(reviewed digest) -> executed        -> no replacement
    //   2 ExecutionFailure(reviewed digest) -> ran and reverted -> replacement OK, copy says it reverted
    //   3 neither event, query answered over a bounded range -> never ran -> fresh review
    //   4 query failed, or an empty array for an oversized range -> unknown -> inspect refusal stays

    fn replace_args(f: &Fixture, id: B256, rev: u64) -> Parameters<ReplaceReviewArgs> {
        Parameters(ReplaceReviewArgs {
            scope: f.scope.clone(),
            id,
            expected_revision: rev,
            acknowledge_prior_transaction_remains_valid: true,
        })
    }

    /// Emit ExecutionFailure for the reviewed digest: the batch ran and
    /// reverted. The Safe's own transaction succeeded (`ExecutionFailure` is how
    /// a Safe reports that an inner call reverted), so the receipt carries status
    /// 1 and the failure log, exactly as `execute` does for the success case. A
    /// log with no receipt is an unreadable chain rather than a reverted batch.
    fn execute_reverted(f: &Fixture, frozen: &review::Frozen) {
        let mut c = f.chain.lock().unwrap();
        c.nonce = frozen.preimage.nonce + 1;
        c.block += 1;
        let tx = B256::from(U256::from(c.block + 9000));
        let txs = format!("{tx:?}");
        let hash = block_hash(c.block);
        let log = json!({"address":f.scope.expected_safe,"topics":[keccak256("ExecutionFailure(bytes32,uint256)")],"data":format!("{:?}{}",frozen.safe_tx_hash,"00".repeat(32)),"blockHash":hash,"blockNumber":format!("0x{:x}",c.block),"transactionHash":tx,"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        let receipt = json!({"type":"0x0","status":"0x1","cumulativeGasUsed":"0x5208","logs":[log.clone()],"logsBloom":format!("0x{}","00".repeat(256)),"transactionHash":tx,"transactionIndex":"0x0","blockHash":hash,"blockNumber":format!("0x{:x}",c.block),"gasUsed":"0x5208","effectiveGasPrice":"0x1","from":Address::repeat_byte(3),"to":safe(),"contractAddress":null});
        c.logs.push(log);
        c.receipts.insert(txs, receipt);
    }

    /// Case 1: the guard's real purpose.
    #[tokio::test]
    async fn e40_case1_executed_batch_still_refuses_replacement() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        execute(&f, &first);
        let rev = draft(&f).revision;
        assert!(
            f.svc
                .replace_checkout_review(replace_args(&f, first.id, rev))
                .await
                .is_err(),
            "the reviewed batch executed: replacement must still be refused"
        );
        assert_no_send(&f);
    }

    /// Case 2: ran and reverted. Replacement is allowed, and the state must say
    /// it ran and reverted, never that it was not sent.
    #[tokio::test]
    async fn e40_case2_reverted_batch_is_replaceable_and_never_reads_as_unsent() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        execute_reverted(&f, &first);
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_ne!(
            status["execution_status"], "not_observed",
            "a reverted batch RAN; it must never be classified as never-sent"
        );
        let rev = draft(&f).revision;
        assert!(
            f.svc
                .replace_checkout_review(replace_args(&f, first.id, rev))
                .await
                .is_ok(),
            "a reverted batch is finished: replacement must be allowed"
        );
        assert_no_send(&f);
    }

    /// Case 3: neither event, query answered: the batch never ran, so a fresh
    /// review must be preparable and the dead one replaceable.
    #[tokio::test]
    async fn e40_case3_never_ran_reprepares_and_is_replaceable() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        f.chain.lock().unwrap().nonce = first.preimage.nonce + 1; // someone else's tx
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["execution_status"], "not_observed", "precondition");
        let existing = f.svc.existing_checkout(&draft(&f)).await;
        assert!(
            !matches!(&existing, Ok(Some(seen)) if seen.id == first.id),
            "a review that never ran and cannot run must not be returned as current"
        );
        let rev = draft(&f).revision;
        assert!(
            f.svc
                .replace_checkout_review(replace_args(&f, first.id, rev))
                .await
                .is_ok(),
            "never ran: replacement must be allowed"
        );
        assert_no_send(&f);
    }

    /// Case 4: the query could not answer (failure, or an empty array for an
    /// oversized range). That is unknown, not proven absence: the inspect
    /// refusal must stay.
    #[tokio::test]
    async fn e40_case4_unanswerable_log_query_is_unknown_not_absence() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        f.chain.lock().unwrap().nonce = first.preimage.nonce + 1;
        // The endpoint does not answer the log read.
        f.chain.lock().unwrap().logs_unanswerable = true;
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_ne!(
            status["execution_status"], "not_observed",
            "an unanswerable query is UNKNOWN; it must never read as proven absence"
        );
        let rev = draft(&f).revision;
        assert!(
            f.svc
                .replace_checkout_review(replace_args(&f, first.id, rev))
                .await
                .is_err(),
            "unknown: the inspect refusal must stay"
        );
        assert_no_send(&f);
    }

    /// The live root equals the reviewed artifact's root, but it arrived at a
    /// different Safe nonce (the owner executed the identical calldata
    /// themselves). The outcome is what was reviewed, so it must finalise.
    #[tokio::test]
    async fn e40b_live_root_equal_to_the_artifact_finalises_at_any_nonce() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze(&f).await;
        // The reviewed outcome is live on chain...
        match_state(&f, &frozen);
        // ...but it was delivered by someone else's transaction: the nonce moved
        // and there is no ExecutionSuccess for OUR safe_tx_hash.
        f.chain.lock().unwrap().nonce = frozen.preimage.nonce + 1;
        let status = value(
            f.svc
                .get_checkout_status(args(&f, frozen.id))
                .await
                .unwrap(),
        );
        assert_eq!(
            status["postconditions_met"], true,
            "the reviewed end state IS live"
        );
        assert!(
            f.svc.finalize_checkout(args(&f, frozen.id)).await.is_ok(),
            "the reviewed outcome is live: it must finalise regardless of which nonce delivered it"
        );
        assert_no_send(&f);
    }

    /// Absence is earned from a nonce pinned to a confirmed ceiling. If the
    /// nonce advance is visible only above the ceiling, the move happened in
    /// blocks Orbit treats as unsettled, and the answer must be unknown rather
    /// than never-ran. Written as a differential so neither direction can pass
    /// by accident.
    #[tokio::test]
    async fn c1_a_nonce_advance_only_above_the_ceiling_is_unknown_not_never_ran() {
        // The ceiling is the endpoint's own settled (`safe`) block, here 12 below
        // the head (floored at from_block).
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        let from = first.capture.from_block;
        let head = from + 100;
        let ceiling = head - 12;
        f.chain.lock().unwrap().safe = Some(ceiling);

        // CONTROL: the advance is visible AT the ceiling, so whatever consumed
        // the nonce did so inside the span the scan covered. never-ran is
        // earned here, and must still be given.
        {
            let mut c = f.chain.lock().unwrap();
            c.nonce = first.preimage.nonce + 1;
            c.block = head;
            c.nonce_moved_at = Some(ceiling);
        }
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(
            status["execution_status"], "not_observed",
            "an advance visible at the confirmed ceiling is inside the scanned \
             span, so absence is earned: {status}"
        );

        // THE CASE: the advance is visible only ONE block above the ceiling.
        // Nothing else changes.
        {
            let mut c = f.chain.lock().unwrap();
            c.nonce_moved_at = Some(ceiling + 1);
        }
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_ne!(
            status["execution_status"], "not_observed",
            "the nonce moved only in blocks Orbit treats as unsettled, so \
             'something else took the nonce' does not follow: {status}"
        );
        assert_eq!(status["execution_status"], "unknown", "{status}");
        let why = status["execution_unreadable"].as_str().unwrap_or_default();
        assert!(
            why.contains("too recent to be settled"),
            "the sentence must say WHY it cannot answer yet: {status}"
        );
        assert!(
            why.contains("Read this review again"),
            "and what to do about it: {status}"
        );
        // Guards hold while unknown.
        let rev = draft(&f).revision;
        assert!(
            f.svc
                .replace_checkout_review(replace_args(&f, first.id, rev))
                .await
                .is_err(),
            "unknown: replacement must stay refused"
        );
        assert_no_send(&f);
    }

    /// A later status read of a change that ran pages no history at all; the
    /// run is re-proven from its receipt.
    #[tokio::test]
    async fn a_later_status_read_of_a_change_that_ran_makes_no_log_reads() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        // The module's history is readable from its deployment block, so
        // the postcondition check reads its feed history as on a live chain.
        f.chain.lock().unwrap().deployed_at = Some(1);
        let first = freeze(&f).await;
        execute(&f, &first);
        let count = |f: &Fixture, method: &str| -> usize {
            f.chain
                .lock()
                .unwrap()
                .reads
                .iter()
                .filter(|r| r["method"] == method)
                .count()
        };
        let finalized = value(f.svc.finalize_checkout(args(&f, first.id)).await.unwrap());
        assert_eq!(finalized["run_state"], "ran", "{finalized}");
        for read in 1..=2 {
            let (logs, receipts) = (
                count(&f, "eth_getLogs"),
                count(&f, "eth_getTransactionReceipt"),
            );
            let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
            assert_eq!(status["execution_status"], "confirmed", "{status}");
            assert_eq!(status["run_state"], "ran", "{status}");
            let (logs, receipts) = (
                count(&f, "eth_getLogs") - logs,
                count(&f, "eth_getTransactionReceipt") - receipts,
            );
            eprintln!("#313 status read {read}: {logs} getLogs, {receipts} receipts");
            assert_eq!(logs, 0, "status read {read}");
            assert!(receipts >= 1, "re-proven from the receipt");
            if read == 1 {
                // The second read is a new process: only the kept files.
                let ctx = f.svc.pipeline();
                let cfg = &ctx.settings.machines[&f.scope.safe];
                crate::owner::module_settings::feed_inventory::forget_history_in_memory(cfg.module);
                crate::tools::finalize_setup::forget_pointer_in_memory(
                    &first.preimage,
                    first.capture.from_block,
                );
            }
        }
    }

    /// The module log pages (`fromBlock`, `toBlock`) the stub was asked for,
    /// from its `since`-th request on.
    fn module_pages(f: &Fixture, since: usize) -> Vec<(u64, u64)> {
        let block = |v: &Value| {
            v.as_str()
                .and_then(|b| u64::from_str_radix(b.trim_start_matches("0x"), 16).ok())
                .expect("a numbered log range")
        };
        f.chain.lock().unwrap().reads[since..]
            .iter()
            .filter(|r| {
                r["method"] == "eth_getLogs"
                    && r["params"][0]["address"]
                        .as_str()
                        .is_some_and(|a| a.parse::<Address>().ok() == Some(f.scope.module))
            })
            .map(|r| {
                (
                    block(&r["params"][0]["fromBlock"]),
                    block(&r["params"][0]["toBlock"]),
                )
            })
            .collect()
    }

    /// One status read, with the module log pages it asked for and how long it
    /// took. Waits until the stub has answered all of them first, so a page
    /// left in flight by a read cut off at its time limit is counted with that
    /// read and not the next.
    async fn status_read(f: &Fixture, id: B256) -> (Vec<(u64, u64)>, std::time::Duration) {
        let before = f.chain.lock().unwrap().reads.len();
        let started = std::time::Instant::now();
        let status = value(f.svc.get_checkout_status(args(f, id)).await.unwrap());
        let took = started.elapsed();
        assert_eq!(status["execution_status"], "confirmed", "{status}");
        answered_all(f).await;
        (module_pages(f, before), took)
    }

    /// Each read that stopped partway left off where the one before it did: it
    /// asks no page below the last page the read before it asked (that page,
    /// cut off at the time limit, may be asked again), so nothing is started
    /// over. Reads that asked nothing are skipped.
    fn assert_each_read_continues(rows: &[(Vec<(u64, u64)>, std::time::Duration)]) {
        let asked: Vec<_> = rows.iter().filter(|(p, _)| !p.is_empty()).collect();
        for pair in asked.windows(2) {
            let last = pair[0].0.iter().map(|p| p.0).max().unwrap();
            let first = pair[1].0.iter().map(|p| p.0).min().unwrap();
            assert!(
                first >= last,
                "a later read asked block {first} again, below where the read before \
                 it stopped ({last}): {rows:?}"
            );
        }
    }

    /// Three endpoints, one answering everything with 429; a module history
    /// long and slow enough that a status read stops at its 15 s limit partway.
    /// The settled pages read before the limit are kept (in memory and on disk),
    /// each next read continues from there, and once caught up a later read,
    /// also in a new process, pages no history and takes well under 5 s.
    ///
    /// How many reads the catch-up takes depends on the machine's speed (each
    /// page takes 1 s here, plus whatever the machine adds), so the test reads
    /// until the history is filled and checks what each read asked for.
    #[tokio::test]
    async fn a_busy_endpoint_and_a_slow_history_still_fill_the_feed_history() {
        let (busy, busy_server) = always_busy().await;
        let (busy2, busy_server2) = always_busy().await;
        let f = fixture_with(vec![busy, busy2]).await;
        let head = 200_000;
        {
            let mut c = f.chain.lock().unwrap();
            c.deployed_at = Some(1);
            c.block = head;
        }
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        execute(&f, &first);
        // The busy endpoints don't vote; the stub (the owner's own connection
        // here) settles it alone.
        value(f.svc.finalize_checkout(args(&f, first.id)).await.unwrap());
        // Start the feed history over, as on an upgraded install.
        let state = f.svc.settings().state_dir();
        crate::owner::module_settings::feed_inventory::forget_history_in_memory(f.scope.module);
        let _ = std::fs::remove_dir_all(state.join("feed-history"));
        f.chain.lock().unwrap().logs_delay_ms = 1_000;
        // Read until a read finds nothing left to page, once the last page has
        // been asked for. Twenty 1 s pages: at least two reads, and far fewer
        // than this bound on any machine that can run the suite.
        let mut rows = Vec::new();
        let mut last_page_asked = false;
        loop {
            assert!(rows.len() < 20, "the feed history never filled: {rows:?}");
            let (pages, took) = status_read(&f, first.id).await;
            eprintln!(
                "#313 live-shaped status read {}: {} module getLogs, {took:?}",
                rows.len() + 1,
                pages.len()
            );
            if rows.is_empty() {
                assert!(
                    state.join("feed-history").is_dir(),
                    "pages kept before the time limit are written"
                );
            }
            let caught_up = pages.is_empty() && last_page_asked;
            last_page_asked |= pages.iter().any(|p| p.1 >= head);
            rows.push((pages, took));
            if caught_up {
                break;
            }
        }
        let scanning = &rows[..rows.len() - 1];
        assert!(
            scanning.len() >= 2,
            "the first read stops at its time limit partway: {rows:?}"
        );
        assert_eq!(
            scanning[0].0.iter().map(|p| p.0).min(),
            Some(1),
            "the first read starts at the deployment block: {rows:?}"
        );
        assert_each_read_continues(scanning);
        // A new process: the kept files only.
        crate::owner::module_settings::feed_inventory::forget_history_in_memory(f.scope.module);
        crate::tools::finalize_setup::forget_pointer_in_memory(
            &first.preimage,
            first.capture.from_block,
        );
        rows.push(status_read(&f, first.id).await);
        eprintln!("#313 live-shaped status reads: {rows:?}");
        for (pages, took) in &rows[rows.len() - 2..] {
            assert!(pages.is_empty(), "{rows:?}");
            assert!(*took < std::time::Duration::from_secs(5), "{rows:?}");
        }
        busy_server.abort();
        busy_server2.abort();
    }

    /// One long-lived process. Later reads in the same process resume from the
    /// newest kept page: with the head moving and the safe block trailing it, as
    /// on Base, the reads after the catch-up read only the unsettled tail.
    ///
    /// As above, the number of reads the catch-up takes depends on the
    /// machine's speed, so the test reads until it is done.
    #[tokio::test]
    async fn later_reads_in_the_same_process_resume_the_feed_history() {
        let (busy, busy_server) = always_busy().await;
        let f = fixture_with(vec![busy]).await;
        {
            let mut c = f.chain.lock().unwrap();
            c.deployed_at = Some(1);
            c.block = 200_000;
        }
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        execute(&f, &first);
        value(f.svc.finalize_checkout(args(&f, first.id)).await.unwrap());
        let state = f.svc.settings().state_dir();
        crate::owner::module_settings::feed_inventory::forget_history_in_memory(f.scope.module);
        let _ = std::fs::remove_dir_all(state.join("feed-history"));
        f.chain.lock().unwrap().logs_delay_ms = 1_000;
        // Read until two reads in a row ask only the unsettled tail: pages that
        // start above the block the read before called settled.
        let mut rows = Vec::new();
        let mut tails = 0;
        let mut settled_before = None;
        while tails < 2 {
            assert!(
                rows.len() < 20,
                "the feed history never caught up: {rows:?}"
            );
            let settled = {
                // The chain moves on between reads; its safe block trails.
                let mut c = f.chain.lock().unwrap();
                c.block += 5;
                c.safe = Some(c.block - 300);
                c.safe.unwrap()
            };
            let (pages, took) = status_read(&f, first.id).await;
            let tail =
                !pages.is_empty() && settled_before.is_some_and(|s| pages.iter().all(|p| p.0 > s));
            if tail {
                tails += 1;
            } else {
                assert_eq!(tails, 0, "a tail read is followed by tail reads: {rows:?}");
            }
            rows.push((pages, took));
            settled_before = Some(settled);
        }
        eprintln!("#313 same-process reads: {rows:?}");
        let scanning = &rows[..rows.len() - 2];
        assert!(
            scanning.len() >= 2,
            "the first read stops at its time limit partway: {rows:?}"
        );
        assert_each_read_continues(scanning);
        for (pages, took) in &rows[rows.len() - 2..] {
            assert_eq!(pages.len(), 1, "only the unsettled tail: {rows:?}");
            assert!(*took < std::time::Duration::from_secs(5), "{rows:?}");
        }
        busy_server.abort();
    }

    /// Feed history the network has not settled is never kept: with the safe
    /// block below the page, every status read reads it again.
    #[tokio::test]
    async fn unsettled_feed_history_is_read_again_every_time() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        f.chain.lock().unwrap().deployed_at = Some(1);
        let first = freeze(&f).await;
        execute(&f, &first);
        f.chain.lock().unwrap().safe = Some(1);
        let module_logs = |f: &Fixture| -> usize {
            f.chain
                .lock()
                .unwrap()
                .reads
                .iter()
                .filter(|r| {
                    r["method"] == "eth_getLogs"
                        && r["params"][0]["address"]
                            .as_str()
                            .is_some_and(|a| a.parse::<Address>().ok() == Some(f.scope.module))
                })
                .count()
        };
        for _ in 0..2 {
            let before = module_logs(&f);
            value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
            assert!(module_logs(&f) > before, "unsettled pages are read again");
        }
    }

    /// The zero-pages differential, with its control arm and its read count: it
    /// pins both directions, so a fix that simply stopped saying never-ran
    /// cannot pass, and counts the pages actually read to prove the control is
    /// not vacuous.
    #[tokio::test]
    async fn c1_zero_pages_differential_with_control_and_read_count() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        let getlogs = |f: &Fixture| -> usize {
            f.chain
                .lock()
                .unwrap()
                .reads
                .iter()
                .filter(|r| r["method"] == "eth_getLogs")
                .count()
        };

        // CONTROL: head well above the review, span really read, nothing found.
        {
            let mut c = f.chain.lock().unwrap();
            c.nonce = first.preimage.nonce + 1;
            c.block = first.capture.from_block + 100;
            c.nonce_moved_at = Some(first.capture.from_block);
        }
        let before = getlogs(&f);
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        let covered = getlogs(&f) - before;
        assert_eq!(status["execution_status"], "not_observed", "{status}");
        assert!(
            covered > 0,
            "control is vacuous unless the span was read: {covered}"
        );

        // THE CASE: head below the review's start. Nothing is asked at all.
        {
            let mut c = f.chain.lock().unwrap();
            c.block = first.capture.from_block.saturating_sub(1);
        }
        let before = getlogs(&f);
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(
            getlogs(&f) - before,
            0,
            "a head below from_block reads no pages"
        );
        assert_ne!(status["execution_status"], "not_observed", "{status}");
        assert_no_send(&f);
    }

    /// A head below the review's own starting block asks for nothing, and an
    /// empty result must not read as proven absence (our hedged transport can
    /// answer the nonce and the head from different endpoints): the answer is
    /// unknown and the inspect refusal must stay.
    #[tokio::test]
    async fn e40_a_head_below_the_reviews_start_is_unknown_not_absence() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        {
            let mut c = f.chain.lock().unwrap();
            c.nonce = first.preimage.nonce + 1;
            // A lagging endpoint answers with a head before this review began.
            c.block = first.capture.from_block.saturating_sub(1);
        }
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["execution_status"], "unknown", "{status}");
        // The sentence says what to do; the two block numbers are in the
        // technical field beside it, not in the words a person reads.
        let unreadable = status["execution_unreadable"].as_str().unwrap_or_default();
        assert!(
            unreadable.contains("behind the point the review was taken from"),
            "{status}"
        );
        assert!(unreadable.contains("Read this review again"), "{status}");
        for number in [
            first.capture.from_block.to_string(),
            first.capture.from_block.saturating_sub(1).to_string(),
        ] {
            assert!(!unreadable.contains(&number), "{unreadable}");
        }
        let detail = status["execution_unreadable_detail"]
            .as_str()
            .unwrap_or_default();
        assert!(
            detail.contains(&first.capture.from_block.to_string()),
            "{status}"
        );
        let rev = draft(&f).revision;
        assert!(
            f.svc
                .replace_checkout_review(replace_args(&f, first.id, rev))
                .await
                .is_err(),
            "unknown: the inspect refusal must stay"
        );
        assert_no_send(&f);
    }

    /// The current review id must be readable from the tool surface, not only
    /// from the state directory.
    #[tokio::test]
    async fn e33b_read_surface_returns_the_id_replacement_accepts() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        assert_eq!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .map(|l| l.id),
            Some(first.id),
            "the current review id must be readable, not only present on disk"
        );
        assert_no_send(&f);
    }
    /// A token whose contract names itself reaches the served review's `labels`,
    /// and so does the price source that prices it.
    #[tokio::test]
    async fn a_served_review_names_a_price_row_by_its_token() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let mut frozen = freeze(&f).await;
        let (token, feed) = (Address::repeat_byte(0xa7), Address::repeat_byte(0x7a));
        f.chain
            .lock()
            .unwrap()
            .tokens
            .insert(token, ("XYZ", "Example Holdings Inc."));
        let after = &mut frozen.module_assertions.after;
        after.feeds.insert(
            token,
            module_settings::FeedRoute {
                registered: true,
                first: feed,
                second: Address::ZERO,
            },
        );
        after.feed_thresholds_seconds.insert(feed, "432000".into());
        let served = f.svc.public_review(&frozen).await.unwrap();
        assert_eq!(
            served["labels"],
            json!({format!("0x{token:x}"): "Example Holdings Inc.", format!("0x{feed:x}"): "Example Holdings Inc."}),
            "{}",
            served["labels"]
        );
        assert!(
            served["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["field"]
                    .as_str()
                    .is_some_and(|f| f.to_lowercase().starts_with(&format!("feeds.0x{token:x}")))),
            "{}",
            served["changes"]
        );
        assert_no_send(&f);
    }
    /// A risk-limit change is not "settings only"; price routes alone are.
    #[tokio::test]
    async fn a_served_review_lists_authority_changes_and_fails_closed() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let mut frozen = freeze(&f).await;
        let served = f.svc.public_review(&frozen).await.unwrap();
        assert_eq!(
            served["authority_changes"],
            json!(["Changes a risk limit for your agent."]),
            "{}",
            served["authority_changes"]
        );
        frozen.typed_calls = vec![crate::owner_tx::OwnerCall {
            to: frozen.scope.module,
            sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
            args: vec![],
            summary: String::new(),
        }];
        let served = f.svc.public_review(&frozen).await.unwrap();
        assert_eq!(served["authority_changes"], json!([]));
        // The same signature on another contract is not a price setting of this
        // Safe.
        frozen.typed_calls[0].to = Address::repeat_byte(3);
        let served = f.svc.public_review(&frozen).await.unwrap();
        assert_eq!(
            served["authority_changes"],
            json!([super::super::compose_tools::OTHER_CHANGE])
        );
        assert_no_send(&f);
    }

    /// The served review's approval scope comes from the stored compositions; a
    /// kept position with new values shows, and a missing composition says so
    /// instead of guessing.
    #[tokio::test]
    async fn a_served_review_summarises_scope_or_says_it_could_not() {
        use alloy::primitives::B256;
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let mut frozen = freeze(&f).await;
        let (old_root, new_root) = (B256::repeat_byte(0x11), B256::repeat_byte(0x22));
        frozen.module_assertions.before.state.root = old_root;
        frozen.root = Some(new_root);

        let served = f.svc.public_review(&frozen).await.unwrap();
        assert_eq!(served["approval_scope"], json!([]), "{served}");
        assert!(
            served["approval_scope_note"]
                .as_str()
                .is_some_and(|n| n.contains("couldn't be summarised")),
            "{}",
            served["approval_scope_note"]
        );

        let machine = frozen.module_assertions.before.machine.clone();
        let state = f.svc.settings().state_dir();
        let caliber = |root: B256, amount: &str| crate::compose::StoredCaliber {
            produced_root: format!("{root:?}"),
            integrations_ref: "r".into(),
            doc: crate::compose::CaliberDoc {
                chain_id: 1,
                caliber_address: format!("{:?}", Address::repeat_byte(1)),
                positions: vec![crate::compose::CaliberPosition {
                    position_id: "1".into(),
                    group_id: "1".into(),
                    description: "Vault A".into(),
                    instruction_key: "k".into(),
                    vars: std::collections::BTreeMap::from([("amount".into(), amount.into())]),
                    position_tokens: vec![],
                    tags: vec![],
                    source: "package:dialectic/usd-yield".into(),
                    also_from: Vec::new(),
                }],
                package_config: Default::default(),
            },
        };
        crate::compose::store_caliber(&state, &machine, &caliber(old_root, "10")).unwrap();
        crate::compose::store_caliber(&state, &machine, &caliber(new_root, "20")).unwrap();
        let served = f.svc.public_review(&frozen).await.unwrap();
        assert!(served["approval_scope_note"].is_null(), "{served}");
        let scope = served["approval_scope"].as_array().unwrap();
        assert_eq!(scope.len(), 1, "{served}");
        assert_eq!(scope[0]["positions"], json!(["Vault A"]));
        assert_no_send(&f);
    }
    #[tokio::test]
    async fn checkout_lifecycle_recovery_reads_stale_draft_and_nonce_but_export_refuses() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        f.chain.lock().unwrap().nonce += 1;
        assert!(f.svc.get_checkout_export(args(&f, first.id)).await.is_err());
        let recovered = value(f.svc.get_checkout_review(args(&f, first.id)).await.unwrap());
        assert_eq!(recovered["review"]["json"], first.json);
        // The served review carries `labels`; a control-only change names no
        // address.
        assert_eq!(recovered["review"]["labels"], serde_json::json!({}));
        f.chain.lock().unwrap().nonce = first.preimage.nonce;
        add(&f, Control::PositionIncreaseLossBps, "80").await;
        assert!(f.svc.get_checkout_export(args(&f, first.id)).await.is_err());
        let refused = f.svc.existing_checkout(&draft(&f)).await.unwrap_err();
        // Typed, so get_change_plan names the same reason.
        assert_eq!(
            refused.data.unwrap()["code"],
            crate::owner::change_plan::REVIEW_MUST_BE_REPLACED
        );
        let reloaded = Service::new(f.svc.settings()).await.unwrap();
        assert_eq!(
            value(
                reloaded
                    .get_checkout_review(args(&f, first.id))
                    .await
                    .unwrap()
            )["review"]["json"],
            first.json
        );
        assert_no_send(&f);
    }
    #[tokio::test]
    async fn checkout_lifecycle_matching_state_is_not_execution_and_receipt_must_be_canonical() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze(&f).await;
        match_state(&f, &frozen);
        let status = value(
            f.svc
                .get_checkout_status(args(&f, frozen.id))
                .await
                .unwrap(),
        );
        assert_eq!(status["postconditions_met"], true);
        assert_eq!(status["completion_confirmed"], false);
        assert!(f.svc.finalize_checkout(args(&f, frozen.id)).await.is_err());
        assert!(f.svc.close_checkout(args(&f, frozen.id)).await.is_err());
        f.chain.lock().unwrap().nonce += 1;
        let status = value(
            f.svc
                .get_checkout_status(args(&f, frozen.id))
                .await
                .unwrap(),
        );
        assert_eq!(status["execution_status"], "not_observed");
        assert_eq!(status["completion_confirmed"], false);
        let tx = execute(&f, &frozen);
        let good = f.chain.lock().unwrap().receipts[&tx].clone();
        for altered in [
            "failed",
            "wrong_digest",
            "missing_receipt",
            "canonical_reorg",
        ] {
            {
                let mut c = f.chain.lock().unwrap();
                c.receipts.insert(tx.clone(), good.clone());
                c.reorg = false;
                match altered {
                    "failed" => c.receipts.get_mut(&tx).unwrap()["status"] = "0x0".into(),
                    "wrong_digest" => {
                        c.receipts.get_mut(&tx).unwrap()["logs"][0]["data"] =
                            format!("0x{}", "00".repeat(64)).into()
                    }
                    "missing_receipt" => {
                        c.receipts.remove(&tx);
                    }
                    _ => c.reorg = true,
                }
            }
            assert!(
                f.svc
                    .get_checkout_status(args(&f, frozen.id))
                    .await
                    .is_err(),
                "{altered}"
            );
        }
        {
            let mut c = f.chain.lock().unwrap();
            c.receipts.insert(tx.clone(), good);
            c.reorg = false;
        }
        let status = value(
            f.svc
                .get_checkout_status(args(&f, frozen.id))
                .await
                .unwrap(),
        );
        assert_eq!(status["completion_confirmed"], true);
        assert_eq!(status["execution"]["transaction_hash"], tx);
        assert_no_send(&f);
    }
    #[tokio::test]
    async fn checkout_lifecycle_replacement_requires_ack_cas_nonce_and_preserves_prior_bytes() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze(&f).await;
        let changed = add(&f, Control::PositionIncreaseLossBps, "80").await;
        let args = |ack, rev| {
            Parameters(ReplaceReviewArgs {
                scope: f.scope.clone(),
                id: frozen.id,
                expected_revision: rev,
                acknowledge_prior_transaction_remains_valid: ack,
            })
        };
        assert!(
            f.svc
                .replace_checkout_review(args(false, changed.revision))
                .await
                .is_err()
        );
        assert!(
            f.svc
                .replace_checkout_review(args(true, changed.revision - 1))
                .await
                .is_err()
        );
        // A moved nonce alone does not refuse. What refuses is a moved nonce
        // Orbit cannot explain: with the Safe's history unreadable, the reviewed
        // batch may have run, so the guard stays. (The readable cases are
        // `e40_case1` … `e40_case3`.)
        f.chain.lock().unwrap().nonce += 1;
        f.chain.lock().unwrap().logs_unanswerable = true;
        assert!(
            f.svc
                .replace_checkout_review(args(true, changed.revision))
                .await
                .is_err()
        );
        f.chain.lock().unwrap().logs_unanswerable = false;
        f.chain.lock().unwrap().nonce = frozen.preimage.nonce;
        assert_eq!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .unwrap()
                .id,
            frozen.id
        );
        assert_eq!(
            value(
                f.svc
                    .replace_checkout_review(args(true, changed.revision))
                    .await
                    .unwrap()
            )["prior_transaction_remains_valid"],
            true
        );
        assert!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .is_none()
        );
        assert_eq!(draft(&f), changed);
        let next = freeze(&f).await;
        assert_ne!(next.id, frozen.id);
        assert!(
            f.svc
                .replace_checkout_review(args(true, changed.revision))
                .await
                .is_err(),
            "cannot retire a different latest ID"
        );
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, frozen.id)
                .unwrap()
                .json,
            frozen.json
        );
        assert_no_send(&f);
    }
    #[tokio::test]
    async fn checkout_lifecycle_old_root_activates_original_binding_after_newer_review() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1001).await;
        let changed = add(&f, Control::PositionIncreaseLossBps, "80").await;
        f.svc
            .replace_checkout_review(Parameters(ReplaceReviewArgs {
                scope: f.scope.clone(),
                id: first.id,
                expected_revision: changed.revision,
                acknowledge_prior_transaction_remains_valid: true,
            }))
            .await
            .unwrap();
        let newer = freeze_root(&f, 1002).await;
        let singleton = f
            .dir
            .path()
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode("demo")));
        let singleton_bytes = serde_json::to_vec(newer.root_binding.as_ref().unwrap()).unwrap();
        crate::perms::write_private(&singleton, &singleton_bytes).unwrap();
        execute(&f, &first);
        let result = value(f.svc.finalize_checkout(args(&f, first.id)).await.unwrap());
        assert_eq!(result["local_root_active"], true);
        assert_eq!(result["completion_confirmed"], true);
        assert_eq!(f.svc.libraries()["demo"].root(), first.root.unwrap());
        assert_ne!(first.root, newer.root);
        assert_eq!(
            std::fs::read(singleton).unwrap(),
            singleton_bytes,
            "old recovery does not overwrite newer binding"
        );
        assert_eq!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .unwrap()
                .id,
            newer.id
        );
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, first.id)
                .unwrap()
                .json,
            first.json
        );
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, newer.id)
                .unwrap()
                .json,
            newer.json
        );
        assert_no_send(&f);
    }
    /// A checkout confirmed before the chain's safe block covers it is not
    /// marked by the status read or by finalize; both say it is settling.
    /// Orbit's background check marks it once the safe block covers it, and runs
    /// the second finalize (done) with no owner action.
    #[tokio::test]
    async fn a_checkout_confirmed_before_the_safe_block_is_marked_later_on_its_own() {
        use crate::owner::pending_changes::{RunMark, run_mark, settling};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1003).await;
        let state = f.svc.settings().state_dir();
        {
            let mut c = f.chain.lock().unwrap();
            c.safe = Some(c.block);
        }
        execute(&f, &first);
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["execution_status"], "confirmed");
        assert_eq!(status["run_state"], "settling", "{status}");
        assert_eq!(status["settling_note"], SETTLING_NOTE);
        assert_eq!(
            run_mark(&state, &f.scope, first.id),
            RunMark::None,
            "status read"
        );
        let finalized = value(f.svc.finalize_checkout(args(&f, first.id)).await.unwrap());
        assert_eq!(finalized["local_root_active"], true);
        assert_eq!(finalized["run_state"], "settling");
        assert_eq!(
            run_mark(&state, &f.scope, first.id),
            RunMark::None,
            "finalize"
        );
        assert!(settling(&state, &f.scope, first.id).unwrap().finalize_due);
        // Still not covered: the background check leaves it.
        assert_eq!(f.svc.settle_checkouts_once().await, 0);
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::None);
        // The safe block reaches the execution: marked, finalized, done.
        f.chain.lock().unwrap().safe = None;
        assert_eq!(f.svc.settle_checkouts_once().await, 1);
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::Done);
        assert!(settling(&state, &f.scope, first.id).is_none());
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["run_state"], "ran");
        assert!(status["settling_note"].is_null());
        assert_no_send(&f);
    }

    /// Composition's "nothing for you to sign" is recognised, and only it: a
    /// settings-only answer or a review is not.
    #[test]
    fn nothing_to_sign_is_recognised() {
        let wrap = |v: Value| CallToolResult::success(vec![Content::text(v.to_string())]);
        let planned = crate::onboard::PlannedCalls {
            module_refusal: None,
            calls: vec![],
            covered: vec![],
            notes: vec![],
            dropped: vec![],
            nothing_to_do: true,
            aggregator_conflicts: vec![],
            cooldown_choice_needed: false,
            cooldown_unreadable: false,
        };
        let answer = super::super::compose_tools::settings_only_answer(
            "0x01",
            Address::repeat_byte(2),
            &planned,
        );
        assert!(nothing_to_sign(&wrap(answer.clone())).is_some());
        let mut settings = answer.clone();
        settings["settings_only"] = json!(true);
        assert!(nothing_to_sign(&wrap(settings)).is_none());
        assert!(nothing_to_sign(&wrap(json!({"checkout_review": {"id": "0x1"}}))).is_none());
        let mut sub = answer;
        sub["subscription_only"] = json!({"tier": "pro"});
        assert!(nothing_to_sign(&wrap(sub)).is_none());
    }

    /// Composition that planned no call because the chain did not answer (or
    /// passed a setting over) is not "nothing to sign".
    #[test]
    fn a_dropped_or_unchecked_setting_is_not_applied() {
        let clean = json!({"root_unchanged": true, "settings_only": false,
            "dropped_requirements": [], "omitted_or_coordination": []});
        assert!(unchecked_requirements(&clean).is_none());
        let mut unanswered = clean.clone();
        unanswered["dropped_requirements"] =
            json!([{"label": "feed route", "reason": "chain_did_not_answer"}]);
        unanswered["omitted_or_coordination"] = json!(["the chain did not answer"]);
        let e = unchecked_requirements(&unanswered).unwrap();
        let data = e.data.unwrap();
        assert_eq!(data["code"], "requirements_unchecked");
        assert_eq!(data["retry"], true);
        assert!(!e.message.contains("Done"));
        let mut passed_over = clean.clone();
        passed_over["dropped_requirements"] =
            json!([{"label": "loss cap", "reason": "loss_cap_unplannable"}]);
        assert_eq!(
            unchecked_requirements(&passed_over).unwrap().data.unwrap()["retry"],
            false
        );
        let mut noted = clean.clone();
        noted["omitted_or_coordination"] = json!(["coordinate with the owners"]);
        assert!(unchecked_requirements(&noted).is_some());
        // An answer that does not say what it checked is not applied either.
        assert!(unchecked_requirements(&json!({"root_unchanged": true})).is_some());
        // A setting that belongs to someone else (declared for another party) is
        // a deliberate drop: the owner's side is applied, and what waits on whom
        // is said.
        let mut theirs = clean.clone();
        theirs["dropped_requirements"] = json!([{"label": "feed_route:0x01",
            "reason": "not_the_safe_owners", "detail": "x owned by makina",
            "package_id": "dialectic/usd-yield", "owned_by": "makina"}]);
        theirs["omitted_or_coordination"] = json!(["x owned by makina"]);
        assert!(unchecked_requirements(&theirs).is_none());
        // ...but not beside another note or another kind of drop.
        let mut extra = theirs.clone();
        extra["omitted_or_coordination"] = json!(["x owned by makina", "something else"]);
        assert!(unchecked_requirements(&extra).is_some());
        let mut mixed = theirs.clone();
        mixed["dropped_requirements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"label": "loss cap", "reason": "loss_cap_unplannable", "detail": "x owned by makina"}));
        assert!(unchecked_requirements(&mixed).is_some());
        // A price source that is registered and that no package declares is left
        // alone on purpose. That note is a disclosure, not an unchecked setting:
        // the change applies.
        let mut left_alone = clean.clone();
        left_alone["omitted_or_coordination"] =
            json!([crate::onboard::setup_batch::left_alone_note(
                "feed route for 0x42"
            )]);
        assert!(unchecked_requirements(&left_alone).is_none());
        // ...but never beside another note.
        let mut both = left_alone.clone();
        both["omitted_or_coordination"]
            .as_array_mut()
            .unwrap()
            .push(json!("coordinate with the owners"));
        assert!(unchecked_requirements(&both).is_some());
    }

    /// Applied with a setting that belongs to someone else reads "Done on your
    /// side" and names who it waits on, never a bare "Done".
    #[tokio::test]
    async fn applied_with_someone_elses_setting_says_done_on_your_side() {
        let f = fixture().await;
        let staged = add(&f, Control::SwapLossBps, "75").await.items;
        let answer = json!({"root_unchanged": true, "settings_only": false,
            "dropped_requirements": [{"label": "feed_route:0x01", "reason": "not_the_safe_owners",
                "detail": "d", "package_id": "dialectic/usd-yield", "owned_by": "makina"}],
            "omitted_or_coordination": ["d"]});
        let out = value(
            f.svc
                .apply_without_signature(&f.scope, &staged, answer)
                .await
                .unwrap(),
        );
        assert_eq!(out["applied"], true);
        let message = out["message"].as_str().unwrap();
        assert!(message.starts_with("Done on your side."), "{message}");
        assert!(message.contains("Makina"), "{message}");
        assert!(
            !message.contains('_') && !message.contains("0x"),
            "{message}"
        );
        assert_eq!(
            out["waiting_on_others"],
            json!([{"package_id": "dialectic/usd-yield", "owned_by": "makina"}])
        );
        assert_no_send(&f);
    }

    /// A change with nothing to sign is applied: the staged items leave Pending
    /// changes (newer edits stay), the answer says so in plain words, and
    /// nothing is prepared or sent.
    #[tokio::test]
    async fn a_change_with_nothing_to_sign_is_applied() {
        let f = fixture().await;
        let staged = add(&f, Control::SwapLossBps, "75").await.items;
        add(&f, Control::PositionIncreaseLossBps, "80").await;
        assert_eq!(draft(&f).items.len(), 2);
        let answer = json!({"root_unchanged": true, "settings_only": false});
        let out = value(
            f.svc
                .apply_without_signature(&f.scope, &staged, answer)
                .await
                .unwrap(),
        );
        assert_eq!(out["applied"], true);
        assert!(out["checkout_review"].is_null());
        assert_eq!(out["message"], NOTHING_TO_SIGN_APPLIED);
        let left = draft(&f);
        assert_eq!(left.items.len(), 1, "the newer edit stays");
        assert!(!staged.iter().any(|i| left.items.contains(i)));
        assert_eq!(out["draft"]["revision"], left.revision);
        assert!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .is_none()
        );
        assert_no_send(&f);
    }

    /// A package change the owner executed is finished by Orbit's own
    /// background pass, with nothing called by the page or the agent: finalized
    /// (root active), marked done and closed.
    #[tokio::test]
    async fn an_executed_change_is_finished_and_closed_by_orbit_itself() {
        use crate::owner::pending_changes::{RunMark, run_mark};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1011).await;
        let state = f.svc.settings().state_dir();
        execute(&f, &first);
        // The page's poll sees it ran; nothing else is called.
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["execution_status"], "confirmed", "{status}");
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::Ran);
        assert_eq!(status["local_root_active"], false);
        assert_eq!(
            f.svc.finish_executed_checkouts_once().await,
            vec!["demo".to_string()]
        );
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::Done);
        let after = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(after["local_root_active"], true, "{after}");
        assert!(draft(&f).items.is_empty(), "closed: the draft is empty");
        assert!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .is_none(),
            "closed: the review is archived"
        );
        // Nothing left to do on the next pass.
        assert!(f.svc.finish_executed_checkouts_once().await.is_empty());
        assert_no_send(&f);
    }

    /// Orbit's background finish never starts the packages' activation steps
    /// (which can send); an explicit finalize does.
    #[tokio::test]
    async fn the_background_finish_never_starts_activation_but_an_explicit_finalize_does() {
        let requested = |state: &std::path::Path| {
            ACTIVATION_REQUESTS
                .lock()
                .unwrap()
                .iter()
                .any(|p| p == state)
        };
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1021).await;
        let state = f.svc.settings().state_dir();
        execute(&f, &first);
        assert_eq!(f.svc.finish_executed_checkouts_once().await.len(), 1);
        let after = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(after["local_root_active"], true, "{after}");
        assert!(!requested(&state), "the loop path asked for no activation");
        assert_no_send(&f);

        let g = fixture().await;
        add(&g, Control::SwapLossBps, "75").await;
        let second = freeze_root(&g, 1022).await;
        execute(&g, &second);
        g.svc.finalize_checkout(args(&g, second.id)).await.unwrap();
        assert!(
            requested(&g.svc.settings().state_dir()),
            "an explicit call does"
        );
    }

    /// A root change Orbit finished by itself owes the packages' activation
    /// steps (the loop never starts them). The agent's explicit
    /// finalize_checkout then starts them, even though the root is already
    /// active, and the debt is cleared. The status names that call for the agent
    /// while a step has not started.
    #[tokio::test]
    async fn activation_owed_after_a_background_finish_is_started_by_finalize_checkout() {
        use crate::owner::pending_changes as pc;
        let requested = |state: &std::path::Path| {
            ACTIVATION_REQUESTS
                .lock()
                .unwrap()
                .iter()
                .any(|p| p == state)
        };
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze_root(&f, 1031).await;
        let state = f.svc.settings().state_dir();
        execute(&f, &frozen);
        assert_eq!(f.svc.finish_executed_checkouts_once().await.len(), 1);
        assert_eq!(pc::activation_owed_ids(&state, &f.scope), vec![frozen.id]);
        assert!(!requested(&state));
        let next = activation_owed_next(
            &f.scope.safe,
            frozen.id,
            &json!([{"package_id": "p", "state": "not_started"}]),
        )
        .unwrap();
        assert_eq!(next["tool"], "finalize_checkout");
        assert_eq!(next["args"]["safe"], f.scope.safe.as_str());
        assert_eq!(next["args"]["id"], json!(frozen.id));
        assert!(
            activation_owed_next(&f.scope.safe, frozen.id, &json!([{"state": "sent"}])).is_none(),
            "nothing owed once every step started"
        );
        // Wired into get_onboarding_status's `next` / `next_action`.
        const STATUS: &str = include_str!("onboard_tools.rs");
        assert!(STATUS.contains("activation_owed_next(&machine, id, &steps)"));
        assert!(STATUS.contains("v[\"next_action\"] = next;"));
        f.svc.finalize_checkout(args(&f, frozen.id)).await.unwrap();
        assert!(requested(&state), "the explicit call starts the steps");
        assert!(pc::activation_owed_ids(&state, &f.scope).is_empty());
        assert_no_send(&f);
    }

    /// An owner run from the file (no event for this exact transaction; the
    /// reviewed state is live and the nonce moved) is finished by Orbit too:
    /// finalize's own gate decides, then the settle pass activates the root.
    #[tokio::test]
    async fn an_owner_run_from_the_file_is_finished_by_orbit() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze_root(&f, 1023).await;
        match_state(&f, &frozen);
        f.chain.lock().unwrap().nonce = frozen.preimage.nonce + 1;
        // No exact event: nothing saw it run.
        let state = f.svc.settings().state_dir();
        assert_eq!(
            crate::owner::pending_changes::run_mark(&state, &f.scope, frozen.id),
            crate::owner::pending_changes::RunMark::None
        );
        f.svc.finish_executed_checkouts_once().await;
        assert_ne!(
            crate::owner::pending_changes::run_mark(&state, &f.scope, frozen.id),
            crate::owner::pending_changes::RunMark::None,
            "finalize passed its gate on the live outcome"
        );
        f.svc.settle_checkouts_once().await;
        let after = value(
            f.svc
                .get_checkout_status(args(&f, frozen.id))
                .await
                .unwrap(),
        );
        assert_eq!(after["local_root_active"], true, "{after}");
        assert_no_send(&f);
    }

    /// A review whose turn went to another transaction (the owner rejected it in
    /// the Safe app) is not read again and again.
    #[tokio::test]
    async fn a_rejected_review_is_not_read_again() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze_root(&f, 1024).await;
        f.chain.lock().unwrap().nonce = frozen.preimage.nonce + 1;
        assert!(f.svc.finish_executed_checkouts_once().await.is_empty());
        let state = f.svc.settings().state_dir();
        assert!(crate::owner::pending_changes::finish_refused(
            &state, &f.scope, frozen.id
        ));
        // Even past the nonce throttle, nothing is read for it again.
        finish_clear(frozen.id);
        let reads = f.chain.lock().unwrap().reads.len();
        assert!(f.svc.finish_executed_checkouts_once().await.is_empty());
        assert_eq!(f.chain.lock().unwrap().reads.len(), reads);
        assert!(!draft(&f).items.is_empty(), "the owner's change stays");
        assert_no_send(&f);
    }

    /// Waits between reads double from the nonce recheck up to the cap, so a
    /// change waiting days costs a bounded number of reads.
    #[test]
    fn background_finish_waits_double_up_to_the_cap() {
        let id = B256::repeat_byte(0xa7);
        assert!(finish_due(id));
        let mut last = std::time::Duration::ZERO;
        for _ in 0..12 {
            finish_later(id, FinishWait::Error);
            assert!(!finish_due(id));
            let wait = finish_state(|s| s.next[&id].1);
            assert!(wait >= last && wait <= FINISH_RECHECK_MAX);
            last = wait;
        }
        assert_eq!(last, FINISH_RECHECK_MAX);
        assert_eq!(
            86_400 / FINISH_RECHECK_MAX.as_secs(),
            48,
            "at most 48 reads a day for a waiting change"
        );
        finish_clear(id);
        assert!(finish_due(id));
        // Activated once, never finalized again (re-checked only).
        mark_activated(id);
        assert!(activated(id));
    }

    /// With no page open, Orbit sees the run itself (the Safe's nonce moved past
    /// the review) and finishes it.
    #[tokio::test]
    async fn an_executed_change_no_read_saw_is_found_and_finished() {
        use crate::owner::pending_changes::{RunMark, run_mark};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1012).await;
        let state = f.svc.settings().state_dir();
        execute(&f, &first);
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::None);
        assert_eq!(f.svc.finish_executed_checkouts_once().await.len(), 1);
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::Done);
        assert!(draft(&f).items.is_empty());
        assert_no_send(&f);
    }

    /// A review that has not run is left alone (and its nonce is not read again
    /// within the recheck window).
    #[tokio::test]
    async fn a_review_that_has_not_run_is_left_waiting() {
        use crate::owner::pending_changes::{RunMark, run_mark};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1013).await;
        let state = f.svc.settings().state_dir();
        assert!(f.svc.finish_executed_checkouts_once().await.is_empty());
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::None);
        assert!(!draft(&f).items.is_empty());
        let reads = f.chain.lock().unwrap().reads.len();
        assert!(f.svc.finish_executed_checkouts_once().await.is_empty());
        assert_eq!(f.chain.lock().unwrap().reads.len(), reads, "throttled");
        assert_no_send(&f);
    }

    /// The owner ran the reviewed change themselves (no event for this exact
    /// transaction; the outcome is live and the nonce moved). That counts as
    /// ran, once the safe block covers the block finalize saw it at; before that
    /// it is settling.
    #[tokio::test]
    async fn an_owner_run_change_is_marked_once_settled_as_in_015() {
        use crate::owner::pending_changes::{RunMark, run_mark};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze(&f).await;
        let state = f.svc.settings().state_dir();
        match_state(&f, &frozen);
        {
            let mut c = f.chain.lock().unwrap();
            c.nonce = frozen.preimage.nonce + 1;
            c.block += 1;
            c.safe = Some(c.block - 1);
        }
        let finalized = value(f.svc.finalize_checkout(args(&f, frozen.id)).await.unwrap());
        assert_eq!(finalized["run_state"], "settling", "{finalized}");
        assert_eq!(run_mark(&state, &f.scope, frozen.id), RunMark::None);
        assert_eq!(f.svc.settle_checkouts_once().await, 0);
        f.chain.lock().unwrap().safe = None;
        assert_eq!(f.svc.settle_checkouts_once().await, 1);
        // Ran (its completion needs this transaction's own execution,
        // unchanged); no longer waiting.
        assert_eq!(run_mark(&state, &f.scope, frozen.id), RunMark::Ran);
        assert!(crate::owner::pending_changes::settling(&state, &f.scope, frozen.id).is_none());
        assert_no_send(&f);
    }

    /// Once marked, a second finalize its own check refuses (a later change
    /// moved the root first) is not retried every interval; the item stays
    /// "ran".
    #[tokio::test]
    async fn a_refused_second_finalize_is_not_retried() {
        use crate::owner::pending_changes::{RunMark, run_mark, settling, settling_ids};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze_root(&f, 1004).await;
        let state = f.svc.settings().state_dir();
        {
            let mut c = f.chain.lock().unwrap();
            c.safe = Some(c.block);
        }
        execute(&f, &first);
        f.svc.finalize_checkout(args(&f, first.id)).await.unwrap();
        assert!(settling(&state, &f.scope, first.id).unwrap().finalize_due);
        // Before it settles, another change moves the root.
        {
            let mut c = f.chain.lock().unwrap();
            c.root = B256::repeat_byte(0x42);
            c.safe = None;
        }
        assert_eq!(f.svc.settle_checkouts_once().await, 1);
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::Ran);
        assert!(
            settling(&state, &f.scope, first.id).is_none(),
            "not retried"
        );
        assert!(settling_ids(&state, &f.scope).is_empty());
        assert_eq!(f.svc.settle_checkouts_once().await, 0);
        assert_no_send(&f);
    }

    /// A run seen above the safe block, then reorganised away while another
    /// transaction took the Safe's nonce on settled blocks (never ran), is no
    /// longer re-read; it is never marked.
    #[tokio::test]
    async fn a_run_reorganised_away_stops_being_reread() {
        use crate::owner::pending_changes::{RunMark, run_mark, settling};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let first = freeze(&f).await;
        let state = f.svc.settings().state_dir();
        {
            let mut c = f.chain.lock().unwrap();
            c.safe = Some(c.block);
        }
        execute(&f, &first);
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["run_state"], "settling");
        assert!(settling(&state, &f.scope, first.id).is_some());
        // Reorganised away; another transaction took the nonce, settled.
        {
            let mut c = f.chain.lock().unwrap();
            c.logs.clear();
            c.receipts.clear();
            c.controls.insert(Control::SwapLossBps, "1".into());
            c.block += 2;
            c.safe = None;
        }
        let status = value(f.svc.get_checkout_status(args(&f, first.id)).await.unwrap());
        assert_eq!(status["execution_status"], "not_observed", "{status}");
        assert!(status["run_state"].is_null());
        assert!(settling(&state, &f.scope, first.id).is_none());
        assert_eq!(run_mark(&state, &f.scope, first.id), RunMark::None);
        assert_eq!(f.svc.settle_checkouts_once().await, 0);
        assert_no_send(&f);
    }

    /// One status read asks the endpoint for its settled block once, though the
    /// execution check and the nonce-at-the-ceiling check both need the
    /// ceiling. Without the read-once wrapper it asks twice.
    #[tokio::test]
    async fn a_status_read_asks_for_the_settled_block_once() {
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze(&f).await;
        match_state(&f, &frozen);
        {
            let mut c = f.chain.lock().unwrap();
            c.nonce = frozen.preimage.nonce + 1;
            c.block += 1;
            c.nonce_moved_at = Some(c.block + 5);
            c.safe = Some(c.block - 1);
        }
        let finalized = value(f.svc.finalize_checkout(args(&f, frozen.id)).await.unwrap());
        assert_eq!(finalized["run_state"], "settling", "{finalized}");
        f.chain.lock().unwrap().reads.clear();
        let status = value(
            f.svc
                .get_checkout_status(args(&f, frozen.id))
                .await
                .unwrap(),
        );
        assert_eq!(status["run_state"], "settling", "{status}");
        let settled_reads = f
            .chain
            .lock()
            .unwrap()
            .reads
            .iter()
            .filter(|r| r["method"] == "eth_getBlockByNumber" && r["params"][0] == "safe")
            .count();
        assert_eq!(settled_reads, 1, "one settled-block read per status call");
    }
    /// The nonce check on its own, for an owner-run change: while the Safe's
    /// nonce has not moved at the settled block it is not marked, even with the
    /// ceiling past the block finalize saw it at; a record whose outcome is no
    /// longer live is dropped.
    #[tokio::test]
    async fn an_owner_run_change_needs_the_nonce_moved_at_the_settled_block() {
        use crate::owner::pending_changes::{RunMark, run_mark, settling};
        let f = fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let frozen = freeze(&f).await;
        let state = f.svc.settings().state_dir();
        match_state(&f, &frozen);
        let seen_at = {
            let mut c = f.chain.lock().unwrap();
            c.nonce = frozen.preimage.nonce + 1;
            c.block += 1;
            // The nonce moves at a block above every settled one so far.
            c.nonce_moved_at = Some(c.block + 5);
            c.safe = Some(c.block - 1);
            c.block
        };
        let finalized = value(f.svc.finalize_checkout(args(&f, frozen.id)).await.unwrap());
        assert_eq!(finalized["run_state"], "settling", "{finalized}");
        // The ceiling passes the block finalize saw it at, but the nonce has
        // not moved there yet: not marked, and the record is kept.
        {
            let mut c = f.chain.lock().unwrap();
            c.block = seen_at + 3;
            c.safe = None;
        }
        assert_eq!(f.svc.settle_checkouts_once().await, 0);
        assert_eq!(run_mark(&state, &f.scope, frozen.id), RunMark::None);
        assert!(settling(&state, &f.scope, frozen.id).is_some());
        // Then the reviewed outcome is undone before anything settles: the
        // nonce moved on settled blocks with no run, and the outcome is no
        // longer live, so the record is dropped, never marked.
        {
            let mut c = f.chain.lock().unwrap();
            c.block = seen_at + 10;
            c.controls.insert(Control::SwapLossBps, "1".into());
        }
        assert_eq!(f.svc.settle_checkouts_once().await, 0);
        assert!(settling(&state, &f.scope, frozen.id).is_none());
        assert_eq!(run_mark(&state, &f.scope, frozen.id), RunMark::None);
        assert_no_send(&f);
    }

    async fn subscription_fixture() -> Fixture {
        let mut f = fixture().await;
        let mut settings = f.svc.settings();
        let endpoint = settings.rpc_urls.remove("mainnet").unwrap();
        settings.rpc_urls.insert("base".into(), endpoint);
        settings.machines.get_mut("demo").unwrap().chain = "base".into();
        settings.packages.catalog_url = None; // No external issuer/catalog in these tests.
        f.chain.lock().unwrap().chain_id = 8453;
        f.scope.expected_chain_id = 8453;
        f.svc = Service::new(settings).await.unwrap();
        f
    }
    async fn add_subscription(
        f: &Fixture,
        expires_in: i64,
    ) -> crate::onboard::subscription_consent::Quote {
        use crate::onboard::subscription_consent as consent;
        let settings = f.svc.settings();
        let issued = chrono::Utc::now().timestamp() - (consent::QUOTE_TTL - expires_in);
        let payer = consent::Payer {
            safe: f.scope.safe.clone(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: f.scope.expected_safe,
            module_address: f.scope.module,
        };
        let index = json!({"curator":{"id":"isolated"},"tiers":[{"id":"free","rank":0},{"id":"basic","rank":1,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(30),"amount":"1","period_s":60,"grace_s":0}]},{"id":"pro","rank":2,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(31),"amount":"2","period_s":60,"grace_s":0}]}]});
        // Synthetic catalog input is confined to this test-only consent fixture.
        let quote = consent::from_verified_catalog(
            payer,
            settings.rpc_urls["base"].primary().unwrap().to_string(),
            &index,
            "basic",
            issued,
        )
        .unwrap();
        let quote = {
            let _guard = consent::lock(&settings.state_dir()).unwrap();
            let quote = consent::stage_locked(&settings.state_dir(), quote, issued)
                .unwrap()
                .quote;
            consent::confirm_locked(&settings.state_dir(), &quote.reference(), &quote, issued)
                .unwrap();
            quote
        };
        f.svc
            .update_checkout_draft(Parameters(UpdateArgs {
                scope: f.scope.clone(),
                expected_revision: draft(f).revision,
                change: Change::Add {
                    intent: Intent::Subscription {
                        tier: "basic".into(),
                        payment: quote.reference(),
                    },
                },
            }))
            .await
            .unwrap();
        quote
    }
    async fn rereview(
        f: &Fixture,
        id: B256,
        expected_revision: u64,
    ) -> Result<CallToolResult, McpError> {
        // A call that waits on a lock it already holds never finishes, so a
        // generous ceiling catches it as surely as a short one; 3 s was shorter
        // than the call's own chain reads take on a loaded runner.
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            f.svc
                .rereview_checkout_subscription(Parameters(RereviewSubscriptionArgs {
                    scope: f.scope.clone(),
                    id,
                    expected_revision,
                })),
        )
        .await
        .expect("endpoint must not reacquire its held subscription lock")
    }
    fn preserved(f: &Fixture, frozen: &review::Frozen, before: &drafts::Draft) {
        assert_eq!(&draft(f), before);
        assert_eq!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .unwrap()
                .id,
            frozen.id
        );
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, frozen.id)
                .unwrap()
                .json,
            frozen.json
        );
    }
    #[tokio::test]
    async fn checkout_subscription_rereview_requires_exact_owner_cas_and_current_pointer() {
        let f = subscription_fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        add_subscription(&f, 60).await;
        let frozen = freeze(&f).await;
        let before = draft(&f);
        match_state(&f, &frozen);
        let e = rereview(&f, frozen.id, before.revision).await.unwrap_err();
        assert!(e.message.contains("exact owner"), "{e:?}");
        preserved(&f, &frozen, &before);
        execute(&f, &frozen);
        let e = rereview(&f, frozen.id, before.revision + 1)
            .await
            .unwrap_err();
        assert!(e.message.contains("Pending changes changed"), "{e:?}");
        preserved(&f, &frozen, &before);
        assert_no_send(&f);
        let g = subscription_fixture().await;
        add(&g, Control::SwapLossBps, "75").await;
        add_subscription(&g, 60).await;
        let old = freeze(&g).await;
        add(&g, Control::PositionIncreaseLossBps, "80").await;
        let newer = freeze(&g).await;
        let before = draft(&g);
        execute(&g, &old);
        let e = rereview(&g, old.id, before.revision).await.unwrap_err();
        assert!(e.message.contains("current owner checkout"), "{e:?}");
        preserved(&g, &newer, &before);
        assert_eq!(
            review::load(&g.svc.pipeline(), &g.scope, old.id)
                .unwrap()
                .json,
            old.json
        );
        assert_no_send(&g);
    }
    #[tokio::test]
    async fn checkout_subscription_rereview_expired_terms_preserve_payment_newer_edits_and_frozen_history()
     {
        use crate::onboard::subscription_consent as consent;
        let f = subscription_fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let quote = add_subscription(&f, 5).await;
        let frozen = freeze(&f).await;
        execute(&f, &frozen);
        let current = add(&f, Control::PositionIncreaseLossBps, "80").await;
        let payment = current
            .items
            .iter()
            .find(|i| matches!(i.intent, Intent::Subscription { .. }))
            .unwrap()
            .clone();
        let newer = current
            .items
            .iter()
            .find(|i| !frozen.draft.items.contains(i))
            .unwrap()
            .clone();
        let consent_before =
            serde_json::to_value(consent::load(f.dir.path(), &quote.payer).unwrap()).unwrap();
        let wait = (quote.expires_at - chrono::Utc::now().timestamp()).max(0) as u64;
        tokio::time::sleep(std::time::Duration::from_secs(wait + 1)).await;
        assert!(
            consent::authorize(
                f.dir.path(),
                &quote.reference(),
                "basic",
                chrono::Utc::now().timestamp()
            )
            .unwrap_err()
            .contains("expired")
        );
        let out = value(rereview(&f, frozen.id, current.revision).await.unwrap());
        assert_eq!(out["owner_changes_applied"], true);
        assert_eq!(out["subscription_complete"], false);
        assert_eq!(out["review_current_terms"], true);
        assert_eq!(draft(&f).items, vec![payment, newer]);
        assert!(
            review::latest(&f.svc.pipeline(), &f.scope)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            review::load(&f.svc.pipeline(), &f.scope, frozen.id)
                .unwrap()
                .json,
            frozen.json
        );
        assert_eq!(
            serde_json::to_value(consent::load(f.dir.path(), &quote.payer).unwrap()).unwrap(),
            consent_before,
            "retirement cannot change consent or authorize new terms"
        );
        assert_no_send(&f);
    }
    #[tokio::test]
    async fn checkout_subscription_rereview_unresolved_collection_preserves_all_records() {
        use crate::onboard::paid_progress;
        let f = subscription_fixture().await;
        add(&f, Control::SwapLossBps, "75").await;
        let quote = add_subscription(&f, 60).await;
        let frozen = freeze(&f).await;
        execute(&f, &frozen);
        let before = draft(&f);
        for status in [
            "sending",
            "pending",
            "unknown",
            "awaiting_index",
            "unexpected",
        ] {
            let progress = paid_progress::Progress {
                safe: f.scope.expected_safe,
                curator: quote.curator.clone(),
                endpoint: quote.endpoint.clone(),
                tier: "basic".into(),
                confirmation_unix: 0,
                started_unix: 0,
                state: status.into(),
                tx_hash: None,
                indexed_as_of: None,
                entitled_until: None,
                observed_unix: 0,
                paid_at: None,
                renewal_period: None,
            };
            paid_progress::save(f.dir.path(), &progress).unwrap();
            let e = rereview(&f, frozen.id, before.revision).await.unwrap_err();
            // Typed, naming the step.
            assert_eq!(
                e.data.as_ref().map(|d| d["code"].clone()),
                Some(serde_json::json!("earlier_payment_unconfirmed")),
                "{status}: {e:?}"
            );
            preserved(&f, &frozen, &before);
            assert_eq!(
                serde_json::to_value(
                    paid_progress::load(
                        f.dir.path(),
                        f.scope.expected_safe,
                        &quote.curator,
                        &quote.endpoint,
                        "basic"
                    )
                    .unwrap()
                    .unwrap()
                )
                .unwrap(),
                serde_json::to_value(progress).unwrap()
            );
        }
        let mut progress = paid_progress::load(
            f.dir.path(),
            f.scope.expected_safe,
            &quote.curator,
            &quote.endpoint,
            "basic",
        )
        .unwrap()
        .unwrap();
        progress.state = "not_collected".into();
        paid_progress::save(f.dir.path(), &progress).unwrap();
        assert_eq!(
            value(rereview(&f, frozen.id, before.revision).await.unwrap())["review_current_terms"],
            true
        );
        assert_eq!(draft(&f).items.len(), 1);
        assert!(matches!(
            draft(&f).items[0].intent,
            Intent::Subscription { .. }
        ));
        assert_no_send(&f);
    }
}
