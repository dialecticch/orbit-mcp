//! compose_root: persist a caliber, transpile, and emit the owner setAllowedInstrRoot batch.
//!
//! Beside the tool Service because composition reads this Service's packages,
//! libraries, providers, and owner-targets. Compose types stay in `crate::compose`.

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

use super::{ComposeRootArgs, Service, compose_selection, empty_caliber_refusal};

/// The rootfile THIS ORBIT wrote whose computed root is the one the module is
/// actually running, if it has one. Local only: every candidate is parsed and
/// its tree rebuilt here, with no chain read and no network.
async fn rootfile_with_root(
    state_dir: &std::path::Path,
    machine: &str,
    want: alloy::primitives::B256,
) -> Option<std::path::PathBuf> {
    let prefix = format!("{machine}-");
    let mut candidates: Vec<std::path::PathBuf> = std::fs::read_dir(state_dir.join("calibers"))
        .ok()?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".rootfile.toml"))
        })
        .collect();
    // Newest first — the file that matches a live root is almost always a
    // recent compose — and bounded, because this runs inside a refusal.
    candidates.sort();
    candidates.reverse();
    candidates.truncate(50);
    for path in candidates {
        if let Ok(lib) = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(path.clone()),
        )
        .await
            && lib.root() == want
        {
            return Some(path);
        }
    }
    None
}

/// Local installation is not checkout intent. Only selected package versions
/// may contribute new declared setters or cap suggestions. Existing root
/// permissions and their live generic requirements are preserved separately.
fn composition_effect_packages(
    installed: &[crate::packages::registry::InstalledPackage],
    requested: &[super::ComposeAddPackage],
    checkout: bool,
) -> Vec<crate::packages::registry::InstalledPackage> {
    installed
        .iter()
        .filter(|pkg| {
            !checkout
                || requested
                    .iter()
                    .any(|selection| selection.package_id == pkg.package_id)
        })
        .cloned()
        .collect()
}

/// Every declared requirement a composition brings: what the selected packages declare
/// on this chain. Feed routes are scoped to what the new root prices PLUS every route
/// those packages declare (spec §8), so none is left "missing" after adoption. This is
/// the scope onboarding and finalize use (`requirements::intended_tokens`), so this
/// batch, theirs and `verify_setup` agree.
fn composition_declared(
    chain_id: u64,
    effect_packages: &[crate::packages::registry::InstalledPackage],
    root_tokens: std::collections::BTreeSet<alloy::primitives::Address>,
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<crate::setup::requirements::Requirement> {
    let scope = crate::setup::requirements::intended_tokens(
        root_tokens,
        effect_packages,
        chain_id,
        registry,
    );
    crate::setup::requirements::derive_declared(chain_id, effect_packages, Some(&scope), registry)
}

/// Kept permissions retain their recorded source pins. A newer locally
/// installed manifest is not evidence of the source that produced a live root.
fn composition_sources(
    effects: &[crate::packages::registry::InstalledPackage],
    default_source: &str,
    default_ref: &str,
    retained_ref: Option<&str>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut sources = crate::packages::composition_sources(
        effects.iter().map(|p| &p.manifest),
        default_source,
        default_ref,
    )?;
    if let Some(retained) = retained_ref {
        let (old_name, new_name) = crate::perp_markets::MOVED_SOURCE;
        // What the selected packages bring, before any kept pin joins it.
        let selected_old = sources.contains_key(old_name);
        let selected_new = sources.get(new_name).cloned();
        // A stored field without `@` is a bare SHA from a single-source composition.
        let legacy;
        let retained = if retained.contains('@') {
            retained
        } else {
            legacy = format!("{default_source}@{retained}");
            &legacy
        };
        for raw in retained.split('+') {
            let pin = crate::packages::IntegrationsRef::parse(raw)?;
            let source = pin.source();
            if !crate::compose::source_is_allowlisted(&source) {
                return Err(format!(
                    "Retained root source `{source}` is not allowlisted"
                ));
            }
            // The Hyperliquid repository has a new name, so its two names are one source. A live
            // root composed under the old name moves to the selected package's pin under the new
            // one. That direction only, and only between two reviewed refs: keeping both would put
            // the same instructions in the new root twice.
            if source == old_name
                && let Some(selected) = &selected_new
            {
                if selected_old
                    || !crate::perp_markets::is_reviewed_source(&format!("{source}@{}", pin.sha))
                    || !crate::perp_markets::is_reviewed_source(&format!("{new_name}@{selected}"))
                {
                    return Err(format!(
                        "Retained root source `{source}` at {} cannot move to `{new_name}` at {selected}; review an explicit source migration",
                        pin.sha
                    ));
                }
                continue;
            }
            if source == new_name && selected_old {
                return Err(format!(
                    "Retained root source `{source}` cannot move back to `{old_name}`; select a package published from `{source}`"
                ));
            }
            if let Some(selected) = sources.get(&source) {
                // The Hyperliquid cash transition (HIP3-DESIGN §4): a live root composed at an
                // earlier reviewed Hyperliquid template ref moves to the selected reviewed ref in
                // the one new root the owner approves (the cash actions change bytes, nothing
                // else does). Only between two reviewed refs of that one source.
                let reviewed_move = selected != &pin.sha
                    && crate::perp_markets::is_reviewed_source(&format!("{source}@{}", pin.sha))
                    && crate::perp_markets::is_reviewed_source(&format!("{source}@{selected}"));
                if selected != &pin.sha && !reviewed_move {
                    return Err(format!(
                        "Retained root source `{source}` at {} conflicts with selected source at {selected}; review an explicit source migration",
                        pin.sha
                    ));
                }
            } else {
                sources.insert(source, pin.sha);
            }
        }
    }
    Ok(sources)
}

fn composition_package_config(
    existing: &crate::compose::CaliberDoc,
    effects: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    checkout: bool,
) -> crate::Result<std::collections::BTreeMap<String, String>> {
    let selected = crate::packages::merged_chain_config(effects, chain_id)?;
    if !checkout {
        return Ok(selected);
    }
    // This config belongs to the verified live-root preimage, not the newest
    // installed version of an unselected package. Kept-byte preservation still
    // checks any selected override before an owner batch can be produced.
    let mut preserved = existing.package_config.clone();
    preserved.extend(selected);
    Ok(preserved)
}

pub(super) fn validate_setup_composition_scope(
    current: &crate::onboard::setup_plan::SetupPlan,
    pending: Option<&[u8]>,
    requested: &[super::ComposeAddPackage],
) -> Result<(), String> {
    if let Some(bytes) = pending {
        let marked: crate::onboard::setup_plan::SetupPlan = serde_json::from_slice(bytes)
            .map_err(|e| format!("Invalid pending package selection: {e}"))?;
        if marked != *current {
            return Err("Pending package selection differs from the current setup plan; select packages again.".into());
        }
    }
    let expected: std::collections::BTreeSet<_> =
        current.package_ids.iter().map(String::as_str).collect();
    let actual: std::collections::BTreeSet<_> =
        requested.iter().map(|p| p.package_id.as_str()).collect();
    if actual != expected
        || actual.len() != requested.len()
        || requested.iter().any(|p| p.position_ids.is_some())
    {
        return Err("Composition must use every explicitly selected setup package without position subsets; reload the current selection.".into());
    }
    Ok(())
}
/// A COMPOSE batch carries the Safe-health `setFallbackHandler` fix (advisory) only when
/// a selected package declares request-then-collect exits on this chain; otherwise the
/// requirement is dropped before planning. The onboarding batch offers it unconditionally.
fn scope_safe_health_to_async_exits(
    reqs: &mut Vec<crate::setup::requirements::Requirement>,
    effect_packages: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
) {
    if !crate::packages::async_actions::declares_async_exits(effect_packages, chain_id) {
        reqs.retain(|r| {
            !matches!(
                r,
                crate::setup::requirements::Requirement::FallbackHandlerSet
            )
        });
    }
}
/// The runtime-only composition plans from package-declared requirements alone, so
/// `plan_calls` would report "guardian_address not configured — addGuardian omitted" on a
/// Safe whose guardian the shared resolver knows. Only that false note is dropped; the
/// guardian is NOT added to this batch, so a guardian the owner removed is never re-added
/// by a configuration change.
fn drop_false_guardian_note(
    plan: &mut crate::onboard::setup_batch::PlannedCalls,
    cfg: &crate::settings::MachineConfig,
    settings: &crate::settings::Settings,
) {
    if crate::settings::guardian_address_for(cfg, &settings.state_dir()).is_none() {
        return;
    }
    plan.notes
        .retain(|n| !n.starts_with("guardian_authorized: guardian_address not configured"));
    plan.dropped.retain(|d| d.label != "guardian_authorized");
}
/// The changed positions as `compose_root`'s refusal states them: each with the
/// hint that names its `accept_changed_existing` parameter. Only a refusal gets
/// the hint; an accepted answer shows what differs and nothing more.
fn with_changed_hint(changed: &[(String, String)]) -> Vec<(String, String)> {
    changed
        .iter()
        .map(|(id, what)| {
            (
                id.clone(),
                format!("{what}{}", crate::compose::CHANGED_HINT),
            )
        })
        .collect()
}

/// A removal is applied or refused, never ignored. A position an installed package
/// still provides is added back by the merge, and an id the composition does not hold
/// is reported.
fn unapplied_removal(
    requested: &std::collections::BTreeSet<String>,
    existing: &crate::compose::CaliberDoc,
    composed: &crate::compose::CaliberDoc,
) -> Option<String> {
    for id in requested {
        if let Some(p) = composed.positions.iter().find(|p| &p.position_id == id) {
            return Some(format!(
                "Position {id} was not removed: {} still provides it, so it is added back and \
                 nothing would change. Remove that package, or choose its positions with \
                 position_ids. Nothing was composed.",
                p.source
            ));
        }
        if !existing.positions.iter().any(|p| &p.position_id == id) {
            return Some(format!(
                "Position {id} is not part of this Safe's permissions, so there is nothing to \
                 remove. Check the id with list_known_positions. Nothing was composed."
            ));
        }
    }
    None
}
/// What composition does with the pending marker it captured.
#[derive(Debug, PartialEq, Eq)]
enum CapturedMarker {
    Keep(Option<Vec<u8>>),
    /// A root is live: the initial selection can never apply again.
    RetireRootLive,
}

fn captured_marker_disposition(unrooted: bool, captured: Option<Vec<u8>>) -> CapturedMarker {
    match captured {
        Some(_) if !unrooted => CapturedMarker::RetireRootLive,
        other => CapturedMarker::Keep(other),
    }
}

/// Pending changes on a Safe with no live root. On the swap-only
/// finish, first packages go through the reopened setup selection; before
/// that, setup itself is unfinished.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(super) fn checkout_zero_root_refusal(
    stage: crate::onboard::setup_plan::SetupStage,
    chain: &str,
    who: Option<&crate::onboard::setup_plan::StageWho>,
) -> McpError {
    let next_action = crate::onboard::setup_plan::stage_remedy_for(stage, chain, who).next_action;
    if stage == crate::onboard::setup_plan::SetupStage::CompleteWithoutRoot {
        McpError::invalid_params(
            "This Safe has no package permissions yet. Its first packages are added through setup; you'll approve the permissions once.",
            Some(serde_json::json!({
                "code": "first_selection_through_setup",
                "next_action": next_action,
            })),
        )
    } else {
        McpError::invalid_params(
            "Complete the initial setup review before using Pending changes",
            Some(serde_json::json!({"code": "initial_setup_unfinished",
                "next_action": next_action})),
        )
    }
}

/// The check behind [`checkout_zero_root_refusal`]: the setup stage of a
/// Safe whose live root is zero, read from receipts and the binding file. An
/// unreadable binding counts as present (fail closed), never as absent.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
fn zero_root_checkout_refusal(
    state_dir: &std::path::Path,
    machine: &str,
    chain: &str,
    rootfile: bool,
    who: Option<&crate::onboard::setup_plan::StageWho>,
) -> McpError {
    // A waiting update from zero is not a first setup batch.
    let bound = crate::onboard::zero_root_update::initial_binding_present(state_dir, machine);
    match crate::onboard::setup_plan::setup_stage(
        state_dir,
        chain,
        &crate::onboard::setup_plan::LiveSetupFacts {
            live_root_zero: true,
            initial_binding: bound,
            rootfile,
        },
    ) {
        Ok(stage) => checkout_zero_root_refusal(stage, chain, who),
        Err(e) => McpError::invalid_params(crate::redact::scrub(&e), None),
    }
}

fn read_selection_marker(path: &std::path::Path) -> Result<Option<Vec<u8>>, McpError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(McpError::internal_error(
            crate::redact::scrub(&format!("Read pending package selection: {e}")),
            None,
        )),
    }
}

/// A rooted Safe whose recomposed root equals its live root has no
/// permission change to sign. Zero is installation, never "unchanged".
pub(super) fn root_unchanged(
    live: alloy::primitives::B256,
    fresh: alloy::primitives::B256,
) -> bool {
    live != alloy::primitives::B256::ZERO && live == fresh
}

/// A settings-only review changes module settings and never the root: a
/// root setter in its calls is refused, whatever produced them.
pub(super) fn refuse_root_setter(calls: &[crate::owner_tx::OwnerCall]) -> Result<(), McpError> {
    if calls
        .iter()
        .any(|c| c.sig.starts_with("setAllowedInstrRoot"))
    {
        return Err(McpError::internal_error(
            "A settings-only change cannot change permissions. Nothing was prepared.",
            Some(serde_json::json!({"code": "settings_only_root_call"})),
        ));
    }
    Ok(())
}

/// The calls proven not to widen what the agent may do: where a price comes
/// from and how old it may be. Matched on the FULL signature AND on the target
/// being this Safe's own module: a package can declare
/// a setter with one of these signatures on any contract. Only a batch made
/// entirely of these is "Settings only. Your permissions stay the same."
const SETTINGS_ONLY_ALLOWLIST: &[&str] = &[
    "setFeedRoute(address,address,uint256,address,uint256)",
    "setFeedRoute(address,address,uint256)",
    "setFeedStaleThreshold(address,uint256)",
];

/// What any call not named below says. Failing closed: a setter nobody has
/// classified (a package-declared one, a new module function) is a change the
/// owner reviews, never "settings only".
pub(super) const OTHER_CHANGE: &str =
    "Changes another setting on your Safe. Review the details before you approve.";

/// The plain sentence for one call, or `None` when it is on the allowlist.
fn authority_change_sentence(
    call: &crate::owner_tx::OwnerCall,
    module: alloy::primitives::Address,
) -> Option<&'static str> {
    let sig = call.sig.trim();
    if SETTINGS_ONLY_ALLOWLIST.contains(&sig) {
        return (call.to != module).then_some(OTHER_CHANGE);
    }
    let name = sig.split('(').next().unwrap_or(sig);
    Some(match name {
        "addOperator" => "Adds a helper role on this Safe.",
        "removeOperator" => "Removes a helper role from this Safe.",
        "addGuardian" => "Adds a guardian role on this Safe.",
        "removeGuardian" => "Removes a guardian role from this Safe.",
        "addRecipient" => "Adds an address your agent may send funds to.",
        "removeRecipient" => "Removes an address your agent could send funds to.",
        "setSwapperTargets" => "Changes which swap services your agent may use.",
        "enableModule" => "Connects the module your agent works through to your Safe.",
        "setFallbackHandler" => "Changes how your Safe handles some signature checks.",
        "setMaxSwapLossBps"
        | "setMaxBridgeLossBps"
        | "setMaxPositionIncreaseLossBps"
        | "setMaxPositionDecreaseLossBps"
        | "setSwapCooldownDuration"
        | "setBridgeCooldownDuration"
        | "setInstrCooldownDuration" => "Changes a risk limit for your agent.",
        "setOperatingMode" => "Changes how your agent is allowed to operate.",
        "pause" | "unpause" | "unpauseFor" | "pausePrefix" | "unpausePrefix" | "pauseFirstByte" => {
            "Pauses or resumes your agent."
        }
        "setAccountingCurrency" => "Changes the currency your Safe's value is measured in.",
        "clearFeedRoute" => "Removes a price source your limits rely on.",
        "setAllowedInstrRoot" => "Changes your permissions.",
        _ => OTHER_CHANGE,
    })
}

/// Plain sentences for every call in a settings batch that is NOT on the allowlist, each
/// said once. Empty means every call is a price route or its staleness, and only then may
/// the batch be called "settings only". A sentence that stands for several calls says how
/// many, so the list never reads as fewer changes than the batch makes.
pub(super) fn authority_change_sentences(
    calls: &[crate::owner_tx::OwnerCall],
    module: alloy::primitives::Address,
) -> Vec<String> {
    let mut counted: Vec<(&'static str, usize)> = Vec::new();
    for c in calls {
        if let Some(sentence) = authority_change_sentence(c, module) {
            match counted.iter_mut().find(|(s, _)| *s == sentence) {
                Some((_, n)) => *n += 1,
                None => counted.push((sentence, 1)),
            }
        }
    }
    counted
        .into_iter()
        .map(|(sentence, n)| match n {
            1 => sentence.to_string(),
            n => format!("{} ({n} changes).", sentence.trim_end_matches('.')),
        })
        .collect()
}

/// Pre-fills the settings-only next step with the draft change it names, so
/// it parses as `update_checkout_draft`'s own arguments. Only the draft's
/// current revision is left for the caller to read (`fill_in`).
pub(super) fn with_settings_only_draft_args(
    mut answer: serde_json::Value,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    chain_id: u64,
    package_ids: Vec<String>,
    gas_top_up_revision: Option<String>,
    erc20_allowlist_revision: Option<String>,
    perp_market_revision: Option<String>,
    module_cooldown_seconds: Option<u64>,
) -> serde_json::Value {
    if answer["settings_only"] == true {
        answer["next_action"]["args"] = serde_json::json!({
            // The canonical identity; every check stays stated.
            "safe": machine, "expected_safe": cfg.safe,
            "expected_chain_id": chain_id, "expected_module": cfg.module,
            "change": {"kind": "add", "intent": {"kind": "permission_root",
                "gas_top_up_revision": gas_top_up_revision,
                "erc20_allowlist_revision": erc20_allowlist_revision,
                "package_ids": package_ids}},
        });
        // What this compose was given travels with the change, so
        // checkout composes the same thing (absent fields stay absent).
        let intent = &mut answer["next_action"]["args"]["change"]["intent"];
        if let Some(r) = perp_market_revision {
            intent["perp_market_revision"] = serde_json::json!(r);
        }
        if let Some(s) = module_cooldown_seconds {
            intent["module_cooldown_seconds"] = serde_json::json!(s);
        }
        answer["next_action"]["fill_in"] = serde_json::json!(["expected_revision"]);
    }
    answer
}

/// For a compose that names no package (a settings-only change), the saved draft's
/// revision when the approval ledger says the owner approved exactly that revision (a
/// signed batch, or values already active; a chat confirmation only saves them) and the
/// draft hasn't moved on since. Which root recorded it does not matter: a root change
/// that didn't touch these settings doesn't refresh their row. A draft changed since its
/// approval is never carried; the caller must name the revision it reviewed.
pub(super) fn approved_unchanged(
    defaulted_to_installed: bool,
    state: &std::path::Path,
    safe: alloy::primitives::Address,
    kind: crate::settings_consent::Kind,
    chain: &str,
    revision: &str,
) -> Option<String> {
    if !defaulted_to_installed {
        return None;
    }
    crate::settings_consent::read_ledger(state, safe, kind, chain)
        .ok()
        .flatten()
        .filter(|row| {
            row.revision == revision
                && !row.draft_moved_on
                // A chat confirmation saves values; only a signed batch or values
                // already active count as approved (`settings_consent::approval_state`).
                && matches!(
                    row.how,
                    crate::settings_consent::How::SignedBatch
                        | crate::settings_consent::How::SignerRegistered
                        | crate::settings_consent::How::AlreadyActive
                )
        })
        .map(|row| row.revision)
}

/// The setting-draft revisions a settings-only change carries.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct SettingRevisions {
    pub gas_top_up: Option<String>,
    pub erc20_allowlist: Option<String>,
    pub perp_markets: Option<String>,
}

/// The saved revision of every installed setting draft (gas top-up,
/// token transfers, perp markets) that is unchanged since the owner last
/// approved it ([`approved_unchanged`]). A draft that changed since is left
/// `None`, so checkout asks for its review instead of binding it unseen.
pub(super) fn current_setting_revisions(
    state: &std::path::Path,
    cfg: &crate::settings::MachineConfig,
    packages: &[crate::packages::registry::InstalledPackage],
) -> SettingRevisions {
    use crate::settings_consent::Kind;
    let has = |id: &str| packages.iter().any(|p| p.package_id == id);
    let has_perps = packages
        .iter()
        .any(|p| crate::perp_markets::is_template_package(&p.package_id));
    let approved = |kind: Kind, chain: &str, revision: String| {
        approved_unchanged(true, state, cfg.safe, kind, chain, &revision)
    };
    SettingRevisions {
        gas_top_up: has("dialectic/gas-top-up")
            .then(|| crate::gas_top_up::load_scoped(state, &cfg.chain, Some(cfg.safe)).ok())
            .flatten()
            .filter(|d| !d.skipped)
            .and_then(|d| approved(Kind::GasTopUp, &cfg.chain, d.revision)),
        erc20_allowlist: has("dialectic/erc20-transfers")
            .then(|| crate::erc20_allowlist::load_scoped(state, &cfg.chain, Some(cfg.safe)).ok())
            .flatten()
            .filter(|d| !d.skipped)
            .and_then(|d| approved(Kind::TokenTransfers, &cfg.chain, d.revision)),
        // The same ledger rule for the market list.
        perp_markets: has_perps
            .then(|| crate::perp_markets::load(state, cfg.safe).ok().flatten())
            .flatten()
            .filter(|d| !d.skipped)
            .and_then(|d| approved(Kind::PerpMarkets, crate::perp_markets::CHAIN, d.revision)),
    }
}

/// The settings-only next step as the exact `update_checkout_draft`
/// call: the draft's current `expected_revision`, and `replace` of the
/// pending permissions item when the draft has one (an `add` would conflict
/// with it). Without a readable draft it stays an `add` with
/// `expected_revision` to fill in.
#[cfg(feature = "write")]
pub(super) fn with_checkout_position(
    mut answer: serde_json::Value,
    draft: Option<&crate::owner::checkout_drafts::Draft>,
) -> serde_json::Value {
    let Some(draft) = draft else {
        return answer;
    };
    if answer["settings_only"] != true || answer["next_action"]["args"].is_null() {
        return answer;
    }
    let args = &mut answer["next_action"]["args"];
    args["expected_revision"] = serde_json::json!(draft.revision);
    if let Some(item) = draft.items.iter().find(|i| {
        matches!(
            i.intent,
            crate::owner::checkout_drafts::Intent::PermissionRoot { .. }
        )
    }) {
        let intent = args["change"]["intent"].take();
        args["change"] =
            serde_json::json!({"kind": "replace", "item_id": item.id, "intent": intent});
        // Say what a replace does to the pending item.
        answer["next_action"]["note"] = serde_json::json!(
            "This replaces the permissions change already in Pending changes with this one; anything only that change carried is dropped."
        );
    }
    answer["next_action"]["fill_in"] = serde_json::json!([]);
    answer
}

/// The unchanged-root answer while this Safe's module doesn't
/// exist yet. Its missing settings come with the setup approval (the
/// onboarding batch), not Pending changes, which refuses them until then.
pub(super) fn settings_with_setup_approval(mut answer: serde_json::Value) -> serde_json::Value {
    if answer["settings_only"] != true {
        return answer;
    }
    let n = answer["settings"].as_array().map_or(0, Vec::len);
    answer["message"] = format!(
        "Your permissions stay the same. {n} setting(s) these packages need are not in place yet; they come with your setup approval."
    )
    .into();
    answer["next_action"] = serde_json::json!({"tool": "generate_onboarding_batch",
        "note": "These settings are part of the setup approval; nothing goes to Pending changes."});
    answer
}

/// A package change with no call to sign is applied
/// straight away (`prepare_checkout`'s `applied: true`), so "nothing to
/// sign" must be a fact, not a read that failed. When a requirement's check
/// went unanswered (a `ChainDidNotAnswer` drop), or nothing was planned and
/// nothing is proven in place with no deliberate drop to explain it, the
/// change is refused instead: nothing is changed, it stays in Pending
/// changes, and the owner tries again. Deliberate drops (somebody else's
/// call, nothing declared to set) keep their disclosed answer.
// Used by the checkout path, which write builds only have.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(super) fn unchecked_requirements_refusal(
    planned: &crate::onboard::PlannedCalls,
) -> Option<McpError> {
    let unanswered = planned
        .dropped
        .iter()
        .any(|d| d.reason == crate::onboard::setup_batch::DropReason::ChainDidNotAnswer);
    let unexplained = !planned.nothing_to_do && planned.dropped.is_empty();
    if !planned.calls.is_empty() || !(unanswered || unexplained) {
        return None;
    }
    Some(McpError::invalid_params(
        REQUIREMENTS_UNCHECKED,
        Some(serde_json::json!({
            "code": "requirements_unchecked",
            "retry": true,
            "dropped_requirements": planned.dropped,
            "omitted_or_coordination": planned.notes,
            "next": "Nothing was changed and the change stays in Pending changes. Prepare it again in a moment; do not tell the owner it is done.",
        })),
    ))
}

/// What the owner hears for [`unchecked_requirements_refusal`].
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) const REQUIREMENTS_UNCHECKED: &str = "Orbit couldn't check every setting this change needs on your Safe just now, so nothing was changed. Your change is still waiting under Pending changes; try again in a moment.";

/// The answer for an unchanged root outside Pending changes.
pub(super) fn settings_only_answer(
    root: &str,
    module: alloy::primitives::Address,
    planned: &crate::onboard::PlannedCalls,
) -> serde_json::Value {
    if planned.calls.is_empty() {
        serde_json::json!({
            "root_unchanged": true, "settings_only": false, "root": root,
            "message": "These packages are already part of this Safe's permissions and every setting they need is in place. There is nothing for you to sign.",
            "omitted_or_coordination": planned.notes, "dropped_requirements": planned.dropped,
            "next": "Nothing to sign.",
        })
    } else {
        let changes = authority_change_sentences(&planned.calls, module);
        serde_json::json!({
            "root_unchanged": true, "settings_only": true, "root": root,
            "message": if changes.is_empty() {
                format!("Your permissions stay the same. {} setting(s) these packages need are not in place yet; you approve them as a settings-only change under Pending changes.", planned.calls.len())
            } else {
                format!("{} setting(s) these packages need are not in place yet. {} You approve them under Pending changes.", planned.calls.len(), changes.join(" "))
            },
            "authority_changes": changes,
            "settings": planned.calls.iter().map(|c| c.summary.clone()).collect::<Vec<_>>(),
            "omitted_or_coordination": planned.notes, "dropped_requirements": planned.dropped,
            "next_action": {"tool": "update_checkout_draft", "then": ["prepare_checkout"],
                "note": "Add these packages to Pending changes; preparing it produces a settings-only review."},
        })
    }
}

#[tool_router(router = compose_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ + local-files + live chain checks and fork verification. LOCAL composition (Orbit can re-derive any root): load the safe's PERSISTED caliber — the composed position set a root is built from (a root with no persisted caliber refuses with a re-compose message; there is no reconstruction path), merge installed-package positions (dedupe by position id; subset via position_ids; remove_position_ids drops), render caliber.yaml and TRANSPILE LOCALLY against the PINNED makina-integrations ref ([compose] config; ref + transpiler rev shown in every result — they are part of root reproducibility). LIVE-ROOT CONTINUITY GUARD: before merging, the loaded local rootfile root MUST equal the module's live allowedInstrRoot(); a mismatch BLOCKS composition, because the preservation proof below is vacuous when the local baseline is not the live root's preimage (an unrooted safe preserves 0 of 0 while the Safe may govern real positions), and a merkle root cannot be reversed to recover what would be dropped. It fails closed without a reachable network connection: local files alone cannot establish continuity. PRESERVATION PROOF: every kept position's instruction entries must be byte-identical to the current root's, else BLOCKED naming the position (accept_changed_existing=true only for deliberate migrations, with a per-position diff). Write builds then prove on a fork as the Safe: setAllowedInstrRoot(new_root) applied + accountForPosition for EVERY position — any failure means NO artifact. Delivers ONE setAllowedInstrRoot call as Tx-Builder JSON through owner_tx plus a plain-language root diff (added/removed/kept-unchanged, old/new root). No on-chain writes — the OWNER signs. For later permission edits, pass only the edited package in add_packages and keep_existing=true. After owner execution call finalize_root_update to verify and activate the exact reviewed batch; verify_setup must go green (root_matches). Never treat settings confirmation, download or pending execution as activation."
    )]
    pub(crate) async fn compose_root(
        &self,
        Parameters(args): Parameters<ComposeRootArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.compose_root_inner(
            args,
            #[cfg(feature = "write")]
            None,
            #[cfg(feature = "write")]
            Vec::new(),
            #[cfg(feature = "write")]
            false,
        )
        .await
    }
}
impl Service {
    /// The owner calls a composition's runtime requirements still need, scoped to the
    /// composition being built (`fresh_lib`).
    /// A configuration-only sitting's requirements: what the selected
    /// packages declare on this chain (no root tokens: there is no root),
    /// plus the bridge recipients only this Safe can supply, over EVERY
    /// installed package. One registry scope serves both, built from both
    /// package sets: a scope built from the selection alone reads nothing
    /// when the selection leaves Starter Kit out, and Starter Kit's recipients
    /// would silently drop from the batch.
    pub(crate) async fn configuration_only_requirements(
        &self,
        cfg: &crate::settings::MachineConfig,
        settings: &crate::settings::Settings,
        chain_id: u64,
        effect_packages: &[crate::packages::registry::InstalledPackage],
        installed: &[crate::packages::registry::InstalledPackage],
        explicit_empty: bool,
    ) -> Vec<crate::setup::requirements::Requirement> {
        if explicit_empty {
            return Vec::new();
        }
        let registry = crate::bridges::selection::BridgeScope::for_machine_if(
            &self.providers(),
            cfg,
            crate::bridges::selection::needs_registry(effect_packages)
                || crate::bridges::selection::needs_registry(installed),
        )
        .await;
        let mut reqs = crate::setup::requirements::derive_declared(
            chain_id,
            effect_packages,
            Some(&Default::default()),
            &registry,
        );
        let recipients = crate::setup::requirements::derive_bridge_recipients(
            cfg, settings, installed, chain_id, &reqs, &registry,
        );
        reqs.extend(recipients);
        reqs
    }

    #[allow(clippy::too_many_arguments)]
    async fn plan_composition_requirements(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        settings: &crate::settings::Settings,
        chain_id: u64,
        current_lib: &crate::instructions::InstructionLibrary,
        fresh_lib: &crate::instructions::InstructionLibrary,
        effect_packages: &[crate::packages::registry::InstalledPackage],
        overrides: &std::collections::BTreeMap<u16, u32>,
        accept_suspect_routes: bool,
        // The module doesn't exist yet and the proof creates it on
        // the fork only (a first composition, nothing signable delivered).
        fresh_module_for_proof: bool,
    ) -> crate::onboard::PlannedCalls {
        let mut reqs = crate::setup::requirements::derive(
            machine,
            cfg,
            current_lib,
            settings,
            self.signer_operator(),
        );
        // Which of each package's bridge sections this module uses.
        let listed = self.inner.packages.list(machine).unwrap_or_default();
        let registry = crate::bridges::selection::BridgeScope::for_machine_if(
            &self.providers(),
            cfg,
            crate::bridges::selection::needs_registry(effect_packages)
                || crate::bridges::selection::needs_registry(&listed),
        )
        .await;
        // Scoped to the composition being built (`fresh_lib`, not `current_lib`): what
        // the new root prices (kept plus added positions) PLUS every route the composed
        // packages declare (spec §8; see `composition_declared`).
        reqs.extend(composition_declared(
            chain_id,
            effect_packages,
            crate::instructions::feed_required_tokens(fresh_lib.iter()),
            &registry,
        ));
        // The bridge recipient only THIS Safe can supply: no manifest declares it, since a
        // curator cannot know a subscriber's destination Safe and must not sign one in.
        // Explicit lane recipient, else the configured destination-chain Safe, else our
        // own; deduped against what is already required.
        let recipients = crate::setup::requirements::derive_bridge_recipients(
            cfg, settings, &listed, chain_id, &reqs, &registry,
        );
        reqs.extend(recipients);
        scope_safe_health_to_async_exits(&mut reqs, effect_packages, chain_id);
        let checks = crate::setup::probe::run_checks_rereading_unread(
            &self.providers(),
            settings,
            machine,
            cfg,
            current_lib,
            &reqs,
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
        let overrides = overrides.clone();
        // Read from the chain, never assumed: the note this feeds reports whether the
        // permissionless creation route is open.
        let creation_route = match self.providers().get(&cfg.chain) {
            Ok(p) => match crate::chain::chain_id_for(&cfg.chain) {
                Some(id) => crate::chain::module_factory::read_creation_route(p, id).await,
                None => crate::chain::module_factory::CreationRoute::Unasked(format!(
                    "unknown chain `{}`",
                    cfg.chain
                )),
            },
            Err(e) => crate::chain::module_factory::CreationRoute::Unasked(format!(
                "no provider for {}: {e}",
                cfg.chain
            )),
        };
        crate::onboard::plan_calls(
            machine,
            cfg,
            Some(true), // enablement is onboarding's business, not composition's
            None,       // root install/rotation is decided by compose itself here
            None,
            &pairs,
            &suspect_labels,
            accept_suspect_routes,
            &crate::packages::suggested_loss_caps(effect_packages, chain_id, &registry),
            &overrides,
            &Self::current_bridge_caps(&self.providers(), cfg, overrides.keys().copied()).await,
            &creation_route,
            // Composition never creates a module (only the onboarding batch may); the
            // install proof creates it on the disposable fork only
            // (`fork_only_module_creation`) and plans the rest as for a fresh module.
            &if fresh_module_for_proof {
                crate::onboard::setup_batch::ModulePrediction::FreshForProof
            } else {
                crate::onboard::setup_batch::ModulePrediction::NotRead
            },
        )
    }
    /// A composition with nothing to root and something to configure.
    ///
    /// No transpile, no rootfile, no provenance record, no `setAllowedInstrRoot`, no fork
    /// root proof: none has a subject when there are no positions. It does the runtime half
    /// of the ordinary composition (probe the declared requirements, plan the owner calls
    /// that fix the missing ones) and says plainly that the agent is authorised for nothing
    /// by it.
    ///
    /// On a Safe whose on-chain root is zero the one owner batch comes from
    /// `generate_onboarding_batch`, as the ordinary path defers there under `installing`;
    /// with a live root the configuration batch is emitted here directly.
    #[allow(clippy::too_many_arguments)]
    async fn compose_runtime_only(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        chain_id: u64,
        settings: &crate::settings::Settings,
        current_lib: &crate::instructions::InstructionLibrary,
        old_root: &str,
        live_root: alloy::primitives::B256,
        effect_packages: &[crate::packages::registry::InstalledPackage],
        mut reqs: Vec<crate::setup::requirements::Requirement>,
        // The two caller inputs this path uses, passed as values: `args` is
        // partially moved by the time the ordinary path reaches the branch.
        overrides: std::collections::BTreeMap<u16, u32>,
        accept_suspect_routes: bool,
        selection_source: super::SelectionSource,
        // The same missing-module rule as the ordinary path.
        module_missing: bool,
    ) -> Result<CallToolResult, McpError> {
        let providers = self.providers();
        let registry =
            crate::bridges::selection::BridgeScope::for_machine(&providers, cfg, effect_packages)
                .await;
        // Today these come from `derive_declared` only, which never derives
        // the Safe-health check; scoped anyway so the rule holds for both
        // compose paths by construction.
        scope_safe_health_to_async_exits(&mut reqs, effect_packages, chain_id);
        let checks = crate::setup::probe::run_checks_rereading_unread(
            &providers,
            settings,
            machine,
            cfg,
            current_lib,
            &reqs,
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
        let creation_route = match providers.get(&cfg.chain) {
            Ok(p) => match crate::chain::chain_id_for(&cfg.chain) {
                Some(id) => crate::chain::module_factory::read_creation_route(p, id).await,
                None => crate::chain::module_factory::CreationRoute::Unasked(format!(
                    "unknown chain `{}`",
                    cfg.chain
                )),
            },
            Err(e) => crate::chain::module_factory::CreationRoute::Unasked(format!(
                "no provider for {}: {e}",
                cfg.chain
            )),
        };
        let mut plan = crate::onboard::plan_calls(
            machine,
            cfg,
            Some(true), // enablement is onboarding's business
            None,       // no root to install or rotate
            None,
            &pairs,
            &suspect_labels,
            accept_suspect_routes,
            &crate::packages::suggested_loss_caps(effect_packages, chain_id, &registry),
            &overrides,
            &Self::current_bridge_caps(&providers, cfg, overrides.keys().copied()).await,
            &creation_route,
            &crate::onboard::setup_batch::ModulePrediction::NotRead,
        );
        drop_false_guardian_note(&mut plan, cfg, settings);
        // A missing module that can't be created exactly as predicted refuses here too.
        if let Some(refusal) = &plan.module_refusal {
            return Err(McpError::invalid_params(
                refusal.clone(),
                Some(plan.refusal_data()),
            ));
        }
        if let Some(e) = super::aggregator_conflict_refusal(&plan.aggregator_conflicts) {
            return Err(e);
        }
        // The invariant this whole branch exists for, stated where it holds.
        debug_assert!(
            plan.calls
                .iter()
                .all(|c| c.sig != "setAllowedInstrRoot(bytes32)"),
            "a configuration-only composition planned a root call"
        );
        let packages: Vec<&str> = effect_packages
            .iter()
            .map(|p| p.package_id.as_str())
            .collect();
        // Setup that finished with no permissions gets its
        // configuration here directly, never a second setup batch.
        #[cfg(feature = "write")]
        let from_zero = self
            .composes_update_from_zero(machine, cfg, live_root)
            .await?;
        #[cfg(not(feature = "write"))]
        let from_zero = false;
        let installing = live_root == alloy::primitives::B256::ZERO && !from_zero;
        // A configuration batch delivered here for a Safe whose module doesn't
        // exist yet is refused, as on the ordinary path.
        if module_missing && !installing {
            return Err(module_not_created_yet());
        }
        let message = format!(
            "NO permission root was set by this composition, and the agent is authorised for \
             NOTHING by it. {} declare{} runtime configuration only — feed routes, swapper \
             targets, bridge settings — and no positions on {}. There is nothing to root, so \
             nothing was transpiled, no rootfile was written, and setAllowedInstrRoot is not in \
             any batch produced here.",
            if packages.len() == 1 {
                format!("`{}`", packages[0])
            } else {
                packages
                    .iter()
                    .map(|p| format!("`{p}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
            if packages.len() == 1 { "s" } else { "" },
            crate::kit_chain::canonicalize(&cfg.chain),
        );
        let requirements: Vec<serde_json::Value> = checks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "requirement": c.requirement,
                    "status": format!("{:?}", c.status).to_lowercase(),
                })
            })
            .collect();
        let (tx_builder_json, calls, next) = if installing {
            (
                serde_json::Value::Null,
                serde_json::Value::Null,
                "INSTALLATION (on-chain root is zero): nothing to sign HERE — run \
                 generate_onboarding_batch, which carries this configuration and, with nothing \
                 composed, installs NO root. After execution the module is enabled and \
                 configured and governs nothing, which is complete for these packages, not a \
                 gap; a root arrives when a package with positions on this chain is composed."
                    .to_string(),
            )
        } else if plan.calls.is_empty() {
            (
                serde_json::Value::Null,
                serde_json::json!([]),
                "nothing to sign: every declared runtime requirement is already satisfied on \
                 chain, and there is no root to set."
                    .to_string(),
            )
        } else {
            let now_ms = chrono::Utc::now().timestamp_millis() as u64;
            let (batch, call_summary) = crate::owner_tx::build_batch(
                &format!("makina-runtime-config-{machine}"),
                &format!(
                    "Runtime configuration for safe `{machine}` from package(s) that declare no \
                     positions on this chain — NO setAllowedInstrRoot in this batch. {}",
                    crate::compose::FUNDS_NEVER_MOVE_COMPOSE
                ),
                chain_id,
                cfg.safe,
                now_ms,
                &plan.calls,
            )
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
            (
                serde_json::json!(batch),
                serde_json::json!(call_summary),
                "ATTACH the tx_builder_json for the OWNER to sign; it configures the module and \
                 installs no root. NOT fork-simulated: a skipped check, not a passed one."
                    .to_string(),
            )
        };
        let v = serde_json::json!({
            "runtime_only": true,
            "root_set": false,
            "installation": installing,
            "message": message,
            "old_root": old_root,
            "new_root": serde_json::Value::Null,
            "packages": packages,
            "package_selection": super::package_selection_text(selection_source),
            "requirements": requirements,
            "calls": calls,
            "tx_builder_json": tx_builder_json,
            "sim": "NOT simulated — configuration-only composition; a skipped check, not a passed one",
            "omitted_or_coordination": plan.notes,
            "dropped_requirements": plan.dropped,
            "next": next,
        });
        Ok(CallToolResult::success(vec![Content::text(
            super::json_pretty(&v),
        )]))
    }

    pub(crate) async fn compose_root_inner(
        &self,
        mut args: ComposeRootArgs,
        #[cfg(feature = "write")] checkout: Option<crate::owner::checkout_drafts::Draft>,
        // Owner calls that ride first in this update's batch (the
        // Hyperliquid signer removal). Empty for every other caller.
        #[cfg(feature = "write")] first_calls: Vec<crate::owner_tx::OwnerCall>,
        // Set only by the Hyperliquid signer removal flow. A removal-only update (no
        // package added, positions only removed) never waits on the module-wait
        // question: revoking authority must not. The waits still ride it when a choice
        // is already recorded.
        #[cfg(feature = "write")] removal_flow: bool,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(feature = "write")]
        let removal_only = super::cooldown_tools::removal_only(removal_flow, &args);
        #[cfg(not(feature = "write"))]
        let removal_only = false;
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        #[cfg(feature = "write")]
        let _selection_guard = pipeline.send_lock.lock().await;
        // If another Orbit process activated a root and rewrote the config, load it
        // now instead of refusing until a restart. Before the default Safe is resolved,
        // so both read the same config.
        let auto_refresh = self.refresh_if_config_changed_on_disk().await;
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        // An unrooted Safe with a confirmed selection composes that
        // selection when `add_packages` is omitted. Rooted Safes keep the
        // installed default.
        let selection_source = {
            let state_dir = self.settings().state_dir();
            let cfg = self.machine_cfg(&machine)?;
            let confirmed = crate::onboard::setup_plan::pending_marker_path(&state_dir, &machine)
                .exists()
                || crate::onboard::setup_plan::selection_recorded(&state_dir, &cfg.chain)
                    .unwrap_or(false);
            let unrooted_plan = if cfg.rootfile.is_none() && confirmed {
                crate::onboard::setup_plan::load(&state_dir, &cfg.chain)
                    .ok()
                    .flatten()
            } else {
                None
            };
            let (packages, source) =
                super::resolve_compose_selection(args.add_packages.take(), unrooted_plan.as_ref());
            args.add_packages = packages;
            source
        };
        #[cfg(feature = "write")]
        let checkout_capture = if let Some(draft) = &checkout {
            if let Some(existing) = self.existing_checkout(draft).await? {
                return Ok(CallToolResult::success(vec![Content::text(
                    super::json_pretty(
                        &serde_json::json!({"checkout_review":self.public_review(&existing).await.map_err(|e|McpError::invalid_params(crate::redact::scrub(&e),None))?}),
                    ),
                )]));
            }

            if draft.scope.safe != machine
                || args.probe == Some(false)
                || args.probe_positions.is_some()
                || args.accept_inoperable == Some(true)
            {
                return Err(McpError::invalid_params(
                    "Checkout requires the exact Safe and complete successful simulation",
                    None,
                ));
            }
            crate::owner::checkout_drafts::validate(&self.pipeline(), draft)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            Some(
                crate::owner::checkout_review::capture(&self.pipeline(), &draft.scope)
                    .await
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?,
            )
        } else {
            None
        };

        #[cfg(feature = "write")]
        let checkout_subscription = if let Some(draft) = &checkout {
            self.checkout_subscription_plan(draft).await?
        } else {
            None
        };

        // An `async_actions` declaration whose collect verb is not declared `decrease`
        // is refused here as well as by the audit. The audit's refusal blocks
        // install_package but can be accepted (`accept_issues`); composing is where the
        // root would authorize it, so the shared validator runs again, unconditionally.
        {
            let installed = self.inner.packages.list(&machine).unwrap_or_default();
            let selected: Vec<String> = match &args.add_packages {
                Some(pkgs) => pkgs.iter().map(|p| p.package_id.clone()).collect(),
                None => installed.iter().map(|p| p.package_id.clone()).collect(),
            };
            if let Some(refusal) =
                crate::packages::async_actions::compose_refusal(&installed, &selected)
            {
                return Err(McpError::invalid_params(refusal, None));
            }
            // The same for package steps.
            if let Some(refusal) =
                crate::packages::activation_steps::compose_refusal(&installed, &selected)
            {
                return Err(McpError::invalid_params(refusal, None));
            }
        }

        // MandateDrafted is required only when the selection includes paid venue
        // positions. Corridor-only (starter-kit + basic-ops) composes with no mandate.
        // Runs BEFORE continuity so a paid compose without a mandate still fails by
        // stage name, not RPC. Pending changes on a Safe still in its first setup
        // hold the mandate refusal back until the live root is read: there the
        // unfinished setup is the step to name first, not the mandate.
        #[cfg(feature = "write")]
        let mut held_mandate: Option<McpError> = None;
        {
            let installed = self.inner.packages.list(&machine).unwrap_or_default();
            let ids: Vec<String> = match &args.add_packages {
                Some(pkgs) => pkgs.iter().map(|p| p.package_id.clone()).collect(),
                None => installed.iter().map(|p| p.package_id.clone()).collect(),
            };
            // A package that is not installed gets the install remedy first, never
            // `mandate_required` (the predicate fails closed on what it cannot read,
            // which is the wrong remedy).
            if let Some(missing) = ids
                .iter()
                .find(|id| !installed.iter().any(|p| &&p.package_id == id))
            {
                return Err(McpError::invalid_params(
                    format!(
                        "package `{missing}` is not installed on `{machine}` — install_package first"
                    ),
                    None,
                ));
            }
            if self.mandate_required_for_ids(&machine, ids) {
                let status = self.onboarding_status_with(&machine, false).await;
                if let Err(refusal) = crate::onboarding::require(
                    &status,
                    crate::onboarding::Stage::MandateDrafted,
                    "compose_root",
                ) {
                    // This gate runs first, so it is the one that must carry the typed code.
                    #[cfg(feature = "write")]
                    if checkout.is_some() {
                        held_mandate = Some(mandate_required(refusal));
                    } else {
                        return Err(mandate_required(refusal));
                    }
                    #[cfg(not(feature = "write"))]
                    return Err(mandate_required(refusal));
                }
            }
        }

        // Composition without the fork probe. Two consumers: the packages publish gate
        // (no Safe exists at publish time, so operability is unaskable) and the
        // onboarding e2e's fast deterministic compose.
        let probe_enabled = args.probe.unwrap_or(true);
        if !probe_enabled && args.probe_positions.is_some() {
            return Err(McpError::invalid_params(
                String::from(
                    "`probe=false` and `probe_positions` are mutually exclusive — one disables \
                     the probe, the other scopes it",
                ),
                None,
            ));
        }

        let settings = self.settings();
        let cfg = self.machine_cfg(&machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| {
            McpError::invalid_params(format!("unknown chain `{}`", cfg.chain), None)
        })?;
        let libs = self.library_map(&machine)?;
        let current_lib = libs.get(machine.as_str()).ok_or_else(|| {
            McpError::invalid_params(format!("no rootfile loaded for `{machine}`"), None)
        })?;
        let old_root = format!("{:?}", current_lib.root());

        // Continuity guard: the preservation proof is meaningful only when its local
        // preimage is proven to be the one committed on-chain. An unrooted safe carries an
        // EMPTY placeholder library, so the check that every KEPT position is byte-identical
        // to the current root's is satisfied vacuously ("preserved 0 of 0") while the Safe
        // may already have a live root governing real positions; composing from that
        // baseline would drop the existing whitelist, and a merkle root cannot be reversed
        // into its preimage. Requires a reachable RPC and fails closed without one.
        let providers = self.providers();
        // A held mandate refusal is the answer unless the live root reads zero
        // and the Safe is still in its first setup; a read that fails keeps it.
        #[cfg(feature = "write")]
        if let Some(mandate) = held_mandate {
            let Ok(provider) = providers.get(&cfg.chain) else {
                return Err(mandate);
            };
            let first_setup =
                match crate::instructions::verify::fetch_onchain_root(provider, cfg.module).await {
                    Ok(root) if root == alloy::primitives::B256::ZERO => !self
                        .composes_update_from_zero(&machine, &cfg, root)
                        .await
                        .unwrap_or(true),
                    _ => false,
                };
            if first_setup {
                return Err(zero_root_checkout_refusal(
                    &settings.state_dir(),
                    &machine,
                    &cfg.chain,
                    cfg.rootfile.is_some(),
                    Some(&crate::onboard::setup_plan::stage_who(
                        &settings,
                        &crate::kit_chain::canonicalize(&cfg.chain),
                        &machine,
                    )),
                ));
            }
            return Err(mandate);
        }
        let provider = providers.get(&cfg.chain).map_err(|e| {
            McpError::invalid_params(
                crate::redact::scrub(&format!(
                    "BLOCKED: cannot verify the live allowedInstrRoot() before composition for `{machine}`: {e}. Composition fails closed because the local root preimage cannot be proven current."
                )),
                None,
            )
        })?;
        let live_root = crate::instructions::verify::fetch_onchain_root(provider, cfg.module)
            .await
            .map_err(|e| {
                McpError::invalid_params(
                    crate::redact::scrub(&format!(
                        "BLOCKED: cannot read the live allowedInstrRoot() for `{machine}` (Safe {:?}, module {:?}): {e}. Composition fails closed because the local root preimage cannot be proven current — continuity cannot be established from local files alone.",
                        cfg.safe, cfg.module
                    )),
                    None,
                )
            })?;
        // Before the owner's setup approval creates it, this Safe's module has no code.
        // Composition NEVER creates a module (only the onboarding batch may); a first
        // composition, which delivers nothing signable, proves its root on a fork where
        // the module is created as predicted, fork only. Anything that would deliver a
        // signable batch for a Safe without its module refuses.
        let module_missing = alloy::providers::Provider::get_code_at(provider, cfg.module)
            .await
            .map_err(|e| {
                McpError::invalid_params(
                    crate::redact::scrub(&format!(
                        "BLOCKED: cannot read whether `{machine}`'s module exists: {e}. Nothing was composed."
                    )),
                    None,
                )
            })?
            .is_empty();
        #[cfg(feature = "write")]
        if module_missing && (checkout.is_some() || live_root != alloy::primitives::B256::ZERO) {
            return Err(module_not_created_yet());
        }
        if live_root != current_lib.root() {
            // The refusal says where the active rootfile is when this Orbit wrote it.
            let where_it_is = match rootfile_with_root(
                &self.settings().state_dir(),
                &machine,
                live_root,
            )
            .await
            {
                Some(path) => format!(
                    " ORBIT ALREADY WROTE THAT FILE: {}. Point the Safe's rootfile setting at `local:{}`, run refresh_state, and compose again.",
                    path.display(),
                    path.display()
                ),
                None => format!(
                    " Orbit has no rootfile of its own whose computed root is {live_root:?}, so the file has to come from whoever composed the root the module is running."
                ),
            };
            let where_it_is = if auto_refresh
                .as_ref()
                .is_some_and(|r| r["config"] == "invalid_kept_previous")
            {
                format!(
                    "{where_it_is} The settings file changed but could not be loaded, so this Orbit kept its current settings."
                )
            } else {
                where_it_is
            };
            return Err(McpError::invalid_params(
                format!(
                    "BLOCKED: local root {old_root} does not match live allowedInstrRoot() {live_root:?} for `{machine}` (Safe {:?}, module {:?}). The preservation proof cannot run: a Merkle root cannot be reversed into its position preimage, so preserving the loaded local positions would be guesswork.{where_it_is} For a deliberate replacement, first supply that active rootfile, then explicitly select removals or keep_existing=false.",
                    cfg.safe, cfg.module
                ),
                None,
            ));
        }
        // A permissions update that would need the owner's wait choice, or whose wait
        // cannot be read, stops here, before anything is written. A choice this call
        // carries is recorded only after.
        if !removal_only {
            super::cooldown_tools::preflight(
                &settings,
                &cfg,
                provider,
                live_root,
                args.module_cooldown_seconds,
            )
            .await?;
        }
        super::cooldown_tools::record_choice(
            &settings.state_dir(),
            &cfg.chain,
            args.module_cooldown_seconds,
        )?;

        // A Safe whose setup finished with no permissions drafts its first permissions
        // from the owner page too, the same update from zero the agent composes: pick
        // packages, compose, Pending changes, one signature. A Safe still in its first
        // setup keeps the refusal.
        #[cfg(feature = "write")]
        if checkout.is_some()
            && live_root == alloy::primitives::B256::ZERO
            && !self
                .composes_update_from_zero(&machine, &cfg, live_root)
                .await?
        {
            return Err(zero_root_checkout_refusal(
                &self.settings().state_dir(),
                &machine,
                &cfg.chain,
                cfg.rootfile.is_some(),
                Some(&crate::onboard::setup_plan::stage_who(
                    &self.settings(),
                    &crate::kit_chain::canonicalize(&cfg.chain),
                    &machine,
                )),
            ));
        }

        // Asset readiness is checked only after continuity: a stale local
        // baseline must always get the safety refusal, not be masked by an
        // unrelated missing-transpiler-assets error.
        // Orbit stages the integrations checkout ITSELF at the reviewed ref (public repo,
        // no token) when [compose] is absent or its dir is not populated. An explicit
        // [compose] with present assets is honoured as an override.
        let (mut integrations_dir, mut integrations_ref) =
            self.staged_integrations().map_err(compose_unavailable)?;
        // Same seam as `staged_integrations` above. This one READS (`load_caliber`), so a
        // Service built on a scratch dir must not load the developer's persisted caliber.
        let state_dir = self.settings().state_dir();

        // Caliber source of truth: the PERSISTED caliber. There is no reconstruction
        // path: a root whose caliber was never persisted refuses with the fix.
        let unrooted = old_root == format!("{:?}", alloy::primitives::B256::ZERO);
        let (existing_doc, retained_integrations_ref) = if unrooted {
            // Fresh installation (on-chain root is zero): nothing to carry, regardless of
            // any stale stored caliber. This must win over the persisted-caliber match
            // below, or a re-provisioned Safe with a leftover caliber file would refuse
            // its own first compose.
            (
                crate::compose::CaliberDoc {
                    chain_id,
                    caliber_address: format!("{:?}", cfg.safe),
                    positions: vec![],
                    // Filled from the installed manifests after the merge below.
                    package_config: Default::default(),
                },
                None,
            )
        } else {
            match crate::compose::load_caliber_for_root(&state_dir, &machine, &old_root) {
                Some(sc) if sc.produced_root.eq_ignore_ascii_case(&old_root) => {
                    (sc.doc, Some(sc.integrations_ref))
                }
                Some(_) => {
                    return Err(McpError::invalid_params(
                        format!(
                            "the persisted caliber for `{machine}` does not match the safe's live root ({old_root}) — re-compose to proceed (its caliber will be persisted beside the rootfile)"
                        ),
                        None,
                    ));
                }
                None => {
                    return Err(McpError::invalid_params(
                        format!(
                            "this root predates caliber persistence — no caliber is stored for `{machine}`, and there is no reconstruction path (a root cannot be reversed into the position set that produced it). Re-compose to proceed; the composition will persist its caliber."
                        ),
                        None,
                    ));
                }
            }
        };

        // The removal set checkout checked must still be the one this proven-live root's
        // record implies.
        #[cfg(feature = "write")]
        if let Some(draft) = &checkout {
            self.removal_set_is_current(
                &machine,
                draft,
                &existing_doc,
                retained_integrations_ref.as_deref(),
                args.remove_position_ids.as_ref(),
            )?;
        }

        // Package positions to add.
        let installed = self.inner.packages.list(&machine).unwrap_or_default();
        let mut add: Vec<crate::compose::CaliberPosition> = Vec::new();
        // (position_id, source) for every position deliberately left out of this root,
        // folded into `omitted_or_coordination`.
        let mut omitted_positions: Vec<(String, String)> = Vec::new();
        // The owner's style narrows a layer package to its classes; a position left out
        // that way says so, and an unknown class is named (it is composed for every style).
        let style = crate::onboard::layers::recorded_style(&settings.state_dir());
        let mut style_reasons: std::collections::BTreeMap<String, String> = Default::default();
        let mut unknown_classes: Vec<String> = Vec::new();
        // "Installed" and "composed" are separate states. Omitting `add_packages` is a
        // request to be helped, so it defaults to everything installed; `add_packages: []`
        // is a caller who said what they wanted and gets it (and is still refused below if
        // the result is empty, so the default is never a way to avoid refusing).
        #[cfg(feature = "write")]
        let is_checkout = checkout.is_some();
        #[cfg(not(feature = "write"))]
        let is_checkout = false;
        if is_checkout && args.add_packages.is_none() {
            return Err(McpError::invalid_params(
                "Checkout requires explicit package selection",
                None,
            ));
        }
        let defaulted_to_installed = selection_source == super::SelectionSource::Installed;
        let requested = compose_selection(
            args.add_packages,
            &installed
                .iter()
                .map(|p| p.package_id.clone())
                .collect::<Vec<_>>(),
        );
        let effect_packages = composition_effect_packages(&installed, &requested, is_checkout);
        let source_pins = composition_sources(
            &effect_packages,
            &crate::compose::configured_source(&settings),
            &integrations_ref,
            if is_checkout
                && args.keep_existing.unwrap_or(true)
                && existing_doc.positions.iter().any(|p| {
                    !args
                        .remove_position_ids
                        .as_ref()
                        .is_some_and(|ids| ids.contains(&p.position_id))
                })
            {
                retained_integrations_ref.as_deref()
            } else {
                None
            },
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let _source_lifetime =
            match self.union_integrations_for(&source_pins, &integrations_dir, &integrations_ref) {
                Ok((dir, revision, lifetime)) => {
                    integrations_dir = dir;
                    integrations_ref = revision;
                    lifetime
                }
                Err(e) => return Err(compose_unavailable(e)),
            };
        // Bind initial composition to the current explicit scope while holding
        // the same lock as package selection. A corridor may have captured an
        // older plan before awaiting this lock.
        let selection_pending_path =
            crate::onboard::setup_plan::pending_marker_path(&state_dir, &machine);
        let captured_selection_marker = read_selection_marker(&selection_pending_path)?;
        let captured_setup_plan = if unrooted
            && (captured_selection_marker.is_some()
                || crate::onboard::setup_plan::selection_recorded(&state_dir, &cfg.chain)
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?)
        {
            let plan = crate::onboard::setup_plan::load(&state_dir, &cfg.chain)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
                .ok_or_else(|| McpError::invalid_params("Explicit setup plan is absent", None))?;
            validate_setup_composition_scope(
                &plan,
                captured_selection_marker.as_deref(),
                &requested,
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            Some(plan)
        } else {
            None
        };
        let captured_selection_marker = match captured_marker_disposition(
            unrooted,
            captured_selection_marker,
        ) {
            CapturedMarker::Keep(marker) => marker,
            CapturedMarker::RetireRootLive => {
                // A marker left behind on a refused selection has no tool repair, so it is
                // retired here.
                crate::onboard::setup_plan::retire_pending_marker(&state_dir, &machine)
                    .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                // The read-only build keeps no audit log (as for RootComposed).
                #[cfg(feature = "write")]
                self.pipeline().audit.record(
                        "compose_root",
                        &machine,
                        "local",
                        crate::safety::audit_log::AuditOutcome::SelectionMarkerRetired,
                        &serde_json::json!({"reason": crate::onboard::setup_plan::MarkerRetirement::RootLive.as_str()})
                            .to_string(),
                        None,
                        None,
                        None,
                        None,
                    );
                None
            }
        };
        // A first setup composes a paid package only once its access is confirmed live
        // for this Safe (a code holder's choice may have been recorded while the curator
        // had not shown the code's grant yet).
        if captured_setup_plan.is_some() {
            let paid: Vec<(&str, &crate::packages::PackageManifest)> = requested
                .iter()
                .filter_map(|ap| {
                    installed
                        .iter()
                        .find(|p| p.package_id == ap.package_id)
                        .map(|p| (p.package_id.as_str(), &p.manifest))
                })
                .collect();
            self.confirm_paid_setup_access(&machine, &cfg, &paid)
                .await?;
        }
        // The mandate gate runs once, before continuity (above): its
        // selection is the same `add_packages` or installed set as
        // `requested`, so a second copy here could never refuse. Whether
        // the selection needs one still shapes the response below.
        let requires_mandate =
            self.mandate_required_for_ids(&machine, requested.iter().map(|a| a.package_id.clone()));
        let mut erc20_requested = false;
        let mut perp_package_hash = None;
        for ap in requested {
            let pkg = installed
                .iter()
                .find(|p| p.package_id == ap.package_id)
                .ok_or_else(|| {
                    McpError::invalid_params(
                        format!(
                            "package `{}` is not installed on `{machine}` — install_package first",
                            ap.package_id
                        ),
                        None,
                    )
                })?;
            let section = pkg.manifest.chain_section(chain_id).ok_or_else(|| {
                McpError::invalid_params(
                    format!(
                        "package `{}` has no chain-{chain_id} section",
                        ap.package_id
                    ),
                    None,
                )
            })?;
            erc20_requested |= crate::packages::erc20_binding_selected(
                &pkg.manifest,
                chain_id,
                ap.position_ids.as_deref(),
                !defaulted_to_installed,
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            if matches!(
                pkg.manifest
                    .metadata
                    .permission_template
                    .as_ref()
                    .map(|t| &t.kind),
                Some(crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1)
            ) {
                crate::packages::validate_permission_template(&pkg.manifest)
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                if let Some(why) =
                    native_template_selection_refusal(ap.position_ids.is_some(), args.keep_existing)
                {
                    return Err(McpError::invalid_params(why, None));
                }
                perp_package_hash = Some(pkg.content_hash.clone().ok_or_else(|| {
                    McpError::invalid_params("Installed market package hash is absent", None)
                })?);
            }
            for p in &section.positions {
                if let Some(only) = &ap.position_ids
                    && !only.contains(&p.position_id)
                {
                    // Excluded positions are recorded, never dropped silently.
                    omitted_positions.push((p.position_id.clone(), ap.package_id.clone()));
                    continue;
                }
                if let Some(class) = crate::onboard::layers::unknown_class(p) {
                    let note = format!(
                        "position {} (from {}) has asset class `{class}`, which Orbit doesn't know; it is composed for every style",
                        p.position_id, ap.package_id
                    );
                    if !unknown_classes.contains(&note) {
                        unknown_classes.push(note);
                    }
                }
                if ap.position_ids.is_none()
                    && !crate::onboard::layers::composed_for_style(&ap.package_id, p, style)
                {
                    style_reasons.insert(
                        p.position_id.clone(),
                        format!(
                            "not part of the owner's {} style",
                            style.map(|s| s.words()).unwrap_or_default()
                        ),
                    );
                    omitted_positions.push((p.position_id.clone(), ap.package_id.clone()));
                    continue;
                }
                add.push(crate::compose::package_leaf(&pkg.package_id, p));
            }
        }
        // The third source: owner-added transfer targets, composed by Orbit
        // itself from the -x transfer templates with the owner's own address
        // (`owner:<label>`). Read from the store only when the flag is on;
        // every leaf's verb is locked to Orbit's closed egress set at this
        // point (policy is the second lock), and a collision with a package
        // position id is refused rather than merged over.
        let owner_targets: Vec<crate::owner_targets::OwnerTarget> =
            if settings.owner_targets.enabled {
                self.owner_targets().list(&machine).map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?
            } else {
                Vec::new()
            };
        if !owner_targets.is_empty() {
            // A target recorded before the rule refuses here.
            let held =
                crate::held_addresses::HeldAddresses::collect(&settings, self.signer_operator())
                    .map_err(|e| {
                        McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                    })?;
            for target in &owner_targets {
                held.refuse(target.recipient).map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;
            }
            let leaves = crate::compose::owner_leaf_positions(&integrations_dir, &owner_targets)
                .map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;
            for leaf in &leaves {
                if let Some(clash) = add
                    .iter()
                    .chain(existing_doc.positions.iter())
                    .find(|p| p.position_id == leaf.position_id && p.source != leaf.source)
                {
                    return Err(McpError::invalid_params(
                        format!(
                            "owner target leaf `{}` (position id {}) collides with an existing \
                             position from {} — refusing to compose over it",
                            leaf.source, leaf.position_id, clash.source
                        ),
                        None,
                    ));
                }
            }
            add.extend(leaves);
        }
        let mut remove: std::collections::BTreeSet<String> = args
            .remove_position_ids
            .unwrap_or_default()
            .into_iter()
            .collect();
        // What the caller asked to remove, before Orbit's own replacements
        // (gas, transfers) extend the set.
        let requested_removals = remove.clone();
        // Optional top-up authority is a user choice, not a package default.
        // Skip excludes new leaves while keeping an already active permission intact.
        let has_gas = add.iter().any(|p| {
            p.instruction_key == "gas-top-up" && p.source == "package:dialectic/gas-top-up"
        });
        let gas_draft = if has_gas {
            Some(
                crate::gas_top_up::load_scoped(&state_dir, &cfg.chain, Some(cfg.safe)).map_err(
                    |e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None),
                )?,
            )
        } else {
            None
        };
        if gas_draft.as_ref().is_some_and(|d| d.skipped) {
            add.retain(|p| {
                p.instruction_key != "gas-top-up" || p.source != "package:dialectic/gas-top-up"
            });
        }
        if let Some(draft) = &gas_draft
            && !draft.skipped
        {
            // Package defaults never ride without a saved draft.
            super::settings_review::require_saved(
                crate::settings_consent::Kind::GasTopUp,
                crate::gas_top_up::scoped_exists(&state_dir, &cfg.chain, cfg.safe),
            )?;
            // A compose that names no package carries values already
            // signed in the live root without asking for their revision.
            let given = args.gas_top_up_revision.clone().or_else(|| {
                approved_unchanged(
                    defaulted_to_installed,
                    &state_dir,
                    cfg.safe,
                    crate::settings_consent::Kind::GasTopUp,
                    &cfg.chain,
                    &draft.revision,
                )
            });
            if given.as_deref() != Some(draft.revision.as_str()) {
                return Err(McpError::invalid_params(
                    "Gas Top Up revision differs from the reviewed draft; refresh and review before composing",
                    None,
                ));
            }
            if draft.values.recipients.is_some() {
                let package = installed
                    .iter()
                    .find(|p| p.package_id == "dialectic/gas-top-up")
                    .ok_or_else(|| {
                        McpError::invalid_params("Gas Top Up package is absent", None)
                    })?;
                if !matches!(
                    package
                        .manifest
                        .metadata
                        .permission_template
                        .as_ref()
                        .map(|t| &t.kind),
                    Some(crate::packages::PermissionTemplateKind::GasFixedRecipientsV1)
                ) {
                    return Err(McpError::invalid_params(
                        "Multiple or edited gas recipient sets require a signed gas_fixed_recipients_v1 package. Existing signed role-pair packages are unchanged.",
                        None,
                    ));
                }
                crate::packages::validate_permission_template(&package.manifest)
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            }
            let operator = cfg
                .read_operator(self.signer_operator())
                .ok_or_else(|| McpError::invalid_params("Gas Top Up operator unavailable", None))?
                .to_checksum(None);
            let guardian = crate::settings::guardian_address_for(&cfg, &state_dir)
                .ok_or_else(|| McpError::invalid_params("Gas Top Up guardian unavailable", None))?
                .address
                .to_checksum(None);
            let (confirmed, _) =
                crate::gas_top_up::bind_for_batch(draft, &cfg.chain, &operator, &guardian)
                    .map_err(|e| {
                        McpError::invalid_params(
                            crate::redact::scrub(&format!(
                                "{e}. Review get_gas_top_up, save the values, or skip_gas_top_up."
                            )),
                            None,
                        )
                    })?;
            // Checked again at compose; a draft saved before the rule refuses.
            let held =
                crate::held_addresses::HeldAddresses::collect(&settings, self.signer_operator())
                    .map_err(super::gas_tools::gas_error)?;
            let roles: Vec<alloy::primitives::Address> = [&operator, &guardian]
                .iter()
                .filter_map(|a| a.parse().ok())
                .collect();
            crate::gas_top_up::refuse_held_recipients(
                confirmed.recipients.as_deref(),
                &held,
                &roles,
            )
            .map_err(super::gas_tools::gas_error)?;
            crate::gas_top_up::apply_confirmed(
                &mut add, &cfg.chain, &operator, &guardian, &confirmed,
            )
            .map_err(super::gas_tools::gas_error)?;
            remove.extend(
                existing_doc
                    .positions
                    .iter()
                    .filter(|p| {
                        p.instruction_key == "gas-top-up"
                            && p.source == "package:dialectic/gas-top-up"
                    })
                    .map(|p| p.position_id.clone()),
            );
        }
        let erc20_draft = if erc20_requested {
            if add.iter().any(|p| {
                p.source == "package:dialectic/erc20-transfers" && p.instruction_key != "transfer"
            }) {
                return Err(McpError::invalid_params(
                    "Token Transfers package contains an unexpected instruction",
                    None,
                ));
            }
            let draft = crate::erc20_allowlist::load_scoped(&state_dir, &cfg.chain, Some(cfg.safe))
                .map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;
            // Signed package verification precedes this explicitly reviewed local binding.
            // Never compose the catalog fixture's example recipient as user authority.
            add.retain(|p| p.source != "package:dialectic/erc20-transfers");
            if !draft.skipped {
                // Package defaults never ride without a saved draft.
                super::settings_review::require_saved(
                    crate::settings_consent::Kind::TokenTransfers,
                    crate::erc20_allowlist::scoped_exists(&state_dir, &cfg.chain, cfg.safe),
                )?;
                // As for Gas Top Up above.
                let given = args.erc20_allowlist_revision.clone().or_else(|| {
                    approved_unchanged(
                        defaulted_to_installed,
                        &state_dir,
                        cfg.safe,
                        crate::settings_consent::Kind::TokenTransfers,
                        &cfg.chain,
                        &draft.revision,
                    )
                });
                if given.as_deref() != Some(draft.revision.as_str()) {
                    return Err(McpError::invalid_params(
                        "Token Transfers revision differs from the reviewed draft; refresh and review before composing",
                        None,
                    ));
                }
                // Checked again here; a draft saved before the rule refuses.
                let held = crate::held_addresses::HeldAddresses::collect(
                    &settings,
                    self.signer_operator(),
                )
                .map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;
                let entries = crate::erc20_allowlist::compose_positions(&draft, &cfg.chain, &machine, cfg.safe, cfg.module, &integrations_dir, &held).map_err(|e| McpError::invalid_params(crate::redact::scrub(&format!("{e}. Review get_erc20_allowlist, save the destinations, or skip_erc20_allowlist.")), None))?;
                remove.extend(
                    existing_doc
                        .positions
                        .iter()
                        .filter(|p| p.source == "package:dialectic/erc20-transfers")
                        .map(|p| p.position_id.clone()),
                );
                add.extend(entries);
            }
            Some(draft)
        } else {
            None
        };
        let perp_draft = if let Some(hash) = &perp_package_hash {
            let draft = crate::perp_markets::load(&state_dir, cfg.safe).map_err(|e| {
                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
            })?;
            if existing_doc.positions.iter().any(|p| {
                crate::perp_markets::is_template_source(&p.source)
                    && remove.contains(&p.position_id)
            }) {
                return Err(McpError::invalid_params(
                    "Use the complete confirmed market list for removals, not remove_position_ids",
                    None,
                ));
            }
            let prototypes = add.clone();
            // First use adds the signed cash prototype even when unrelated
            // permissions already exist. Later edits preserve the package's
            // existing cash scope (including deliberate absence).
            let initialize_cash = crate::perp_markets::initialize_cash(&existing_doc.positions)
                && draft.as_ref().is_some_and(|d| !d.skipped);
            // The signed spot-sale prototype comes only with perp markets (chosen now or
            // already active) and only on a compose that names the perps package, never a
            // settings-only one.
            let markets_in_play = draft.as_ref().is_some_and(|d| !d.skipped)
                || crate::perp_markets::has_active_markets(&existing_doc.positions);
            // A HIP-3 dex's margin position comes with the first market chosen on it.
            let margin_dexes =
                crate::perp_markets::margin_dexes_to_add(draft.as_ref(), &existing_doc.positions);
            add.retain(|p| {
                crate::perp_markets::keep_template_prototype(
                    p,
                    initialize_cash,
                    markets_in_play,
                    !defaulted_to_installed,
                ) || crate::perp_markets::keep_dex_margin_prototype(
                    p,
                    &margin_dexes,
                    !defaulted_to_installed,
                )
            });
            // A compose that leaves the active market list exactly as it is (a
            // cooldown-only or unrelated update) carries those markets forward: nothing to
            // re-save or re-review, and the batch neither changes nor re-approves them.
            let carried = match &draft {
                Some(d) if !d.skipped => {
                    crate::perp_markets::markets_unchanged(d, &prototypes, &existing_doc.positions)
                }
                Some(_) => false,
                None => crate::perp_markets::has_active_markets(&existing_doc.positions),
            };
            if carried {
                // Kept by the merge (keep_existing); the cash prototype is
                // already filtered above for a Safe with active markets.
            } else if let Some(why) = defaulted_market_change_refusal(
                defaulted_to_installed && draft.as_ref().is_some_and(|d| !d.skipped),
                &installed,
            ) {
                // A compose that names no package changes settings
                // only; it never binds a market list on its own.
                return Err(McpError::invalid_params(why, None));
            } else if let Some(d) = &draft {
                if !d.skipped {
                    #[cfg(feature = "write")]
                    let from_checkout = checkout.is_some();
                    #[cfg(not(feature = "write"))]
                    let from_checkout = false;
                    crate::perp_markets::require_reviewable(
                        d,
                        args.perp_market_revision.as_deref(),
                    )
                    .map_err(|e| {
                        // Pending changes takes no market revision, so it never asks for
                        // one: the change is staged again.
                        let e = if from_checkout {
                            crate::perp_markets::CHECKOUT_MARKETS_CHANGED.to_string()
                        } else {
                            e.to_string()
                        };
                        McpError::invalid_params(crate::redact::scrub(&e), None)
                    })?;
                    crate::perp_markets::validate_baseline_on(
                        d,
                        current_lib.root(),
                        &existing_doc.positions,
                    )
                    .map_err(|e| {
                        McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                    })?;
                    let declared = crate::packages::declared_hyperliquid(
                        installed.iter().map(|p| &p.manifest),
                        999,
                    )
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(e), None))?;
                    let snapshot = crate::perp_markets::fetch_declared(declared.as_ref())
                        .await
                        .map_err(|e| {
                            McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                        })?;
                    crate::perp_markets::validate_current(d, hash, &snapshot).map_err(|e| {
                        McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                    })?;
                    let (bound, removed) =
                        crate::perp_markets::plan_binding(d, &prototypes, &existing_doc.positions)
                            .map_err(|e| {
                                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                            })?;
                    remove.extend(removed);
                    add.extend(bound);
                }
            } else {
                return Err(McpError::invalid_params(
                    "Save a complete market list, or skip_perp_markets before composition",
                    Some(serde_json::json!({"code": crate::perp_markets::LIST_NEEDED})),
                ));
            }
            (draft, carried)
        } else {
            (None, false)
        };
        // The draft as the market list this batch binds: none when carried.
        let (perp_choice, mut perp_draft, perp_carried) = match perp_draft {
            (d, true) => (d, None, true),
            (d, false) => (d.clone(), d, false),
        };
        // Venues the package offers markets on that this wallet has neither
        // saved nor already active: this update adds nothing there (#74).
        let unsaved_dexes = if perp_package_hash.is_some() {
            let declared =
                crate::packages::declared_hyperliquid(installed.iter().map(|p| &p.manifest), 999)
                    .ok()
                    .flatten();
            crate::perp_markets::unsaved_dexes(
                declared.as_ref(),
                perp_choice.as_ref(),
                &existing_doc.positions,
            )
        } else {
            Default::default()
        };
        // The feature that uses a step records what it read first.
        #[cfg(feature = "write")]
        self.settle_signer_route(&machine, &cfg).await;
        // Steps the owner declined (perps "without signer") or whose
        // effect is confirmed stay out of this root.
        let step_changes = crate::activation::compose_changes(
            &state_dir,
            cfg.safe,
            chain_id,
            &installed,
            &existing_doc.positions,
            current_lib,
            &crate::perp_markets::declined_step_packages(perp_choice.as_ref()),
        );
        // A carried market list stays carried only while nothing from the draft changes
        // this root. Its signer choice does when it removes a live signer step: then the
        // draft is part of this review, bound to its exact displayed revision like any
        // market change, and kept for the batch's settings and the pre-promote check.
        if perp_carried
            && let Some(d) = perp_choice.as_ref()
            && crate::perp_markets::carried_draft_changes_root(d, !step_changes.remove.is_empty())
        {
            #[cfg(feature = "write")]
            let from_checkout = checkout.is_some();
            #[cfg(not(feature = "write"))]
            let from_checkout = false;
            crate::perp_markets::require_reviewable(d, args.perp_market_revision.as_deref())
                .map_err(|e| {
                    let e = if from_checkout {
                        crate::perp_markets::CHECKOUT_MARKETS_CHANGED.to_string()
                    } else {
                        e.to_string()
                    };
                    McpError::invalid_params(crate::redact::scrub(&e), None)
                })?;
            perp_draft = Some(d.clone());
        }
        add.retain(|p| !step_changes.excludes(p));
        // Nothing to approve where no market stays, where a key of Orbit's already works, or where
        // the owner stopped, declined or removed the signer: the step is neither offered again nor
        // brought back by an update. A read-only build can't tell, so it never adds the step.
        let step = |p: &crate::compose::CaliberPosition| {
            p.instruction_key == crate::perp_markets::SIGNER_KEY
                && crate::perp_markets::is_template_source(&p.source)
        };
        if add.iter().any(step) {
            #[cfg(feature = "write")]
            let offer =
                crate::perp_markets::markets_stay(perp_choice.as_ref(), &existing_doc.positions)
                    && !self.signer_step_not_needed(&machine, cfg.safe).await;
            #[cfg(not(feature = "write"))]
            let offer = false;
            if !offer {
                add.retain(|p| !step(p));
            }
        }
        remove.extend(step_changes.remove.iter().cloned());
        // Declining a live signer step is a removal: the same batch
        // also removes Orbit's signer under every name Hyperliquid lists for it.
        #[cfg(feature = "write")]
        let declined_removal = self
            .declined_signer_removal(
                &machine,
                &cfg,
                !step_changes.remove.is_empty(),
                perp_choice.as_ref(),
            )
            .await?;
        #[cfg(feature = "write")]
        let mut first_calls = first_calls;
        #[cfg(feature = "write")]
        if let Some((calls, _, _)) = &declined_removal {
            first_calls.splice(0..0, calls.iter().cloned());
        }
        let (mut doc, summary) = crate::compose::merge(
            &existing_doc,
            add,
            &remove,
            args.keep_existing.unwrap_or(true),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        // A relabel stands only where the template keeps the label out
        // of the leaf.
        crate::compose::refuse_relabel_reaching_leaf(&summary.relabeled, &integrations_dir)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        unapplied_removal(&requested_removals, &existing_doc, &doc).map_or(Ok(()), |e| {
            Err(McpError::invalid_params(crate::redact::scrub(&e), None))
        })?;
        for pid in &summary.removed {
            omitted_positions.push((pid.clone(), "existing caliber".into()));
        }
        // A target the owner recorded that would not be in this root is refused, naming
        // it (the preservation proof for owner positions). The remedy is explicit
        // removal, never a compose that quietly forgets a recipient.
        for t in &owner_targets {
            let id = crate::owner_targets::owner_leaf_position_id(&t.label);
            if !doc.positions.iter().any(|p| p.position_id == id) {
                return Err(McpError::invalid_params(
                    format!(
                        "BLOCKED: owner target `{}` ({}) would be DROPPED from the root — remove it \
                         with remove_owner_target if that is intended; a compose never silently \
                         forgets a recipient the owner recorded",
                        t.label,
                        t.recipient.to_checksum(None)
                    ),
                    None,
                ));
            }
        }
        if doc.positions.is_empty() {
            let installed_ids: Vec<String> =
                installed.iter().map(|p| p.package_id.clone()).collect();
            // A package can declare runtime configuration (feed routes, swapper targets,
            // bridge settings) and NO positions on a chain, as `dialectic/starter-kit`
            // does. A composition with nothing to root and something to configure is a
            // configuration-only sitting, not an error, and it never reaches the
            // setAllowedInstrRoot push below: an empty root written over a live one would
            // ungovern every position at once. An explicit empty selection is honoured as
            // one; dropping every kept position is retiring a root, which this tool does
            // not do.
            let explicit_empty = !defaulted_to_installed && effect_packages.is_empty();
            if !explicit_empty && !existing_doc.positions.is_empty() {
                return Err(McpError::invalid_params(
                    format!(
                        "BLOCKED: this composition would drop every one of the {} position(s) the \
                         current root governs and leave an EMPTY root. compose_root never writes \
                         an empty root over a live one — that is retiring the module's \
                         permissions, not composing them, and it is not something this tool does \
                         by omission. Keep at least one position, or add the packages whose \
                         positions should replace these.",
                        existing_doc.positions.len()
                    ),
                    None,
                ));
            }
            // What the selected packages declare on THIS chain, with no root tokens because
            // there is no root, plus the recipients only this Safe can supply, which no
            // manifest declares.
            let runtime_reqs = self
                .configuration_only_requirements(
                    &cfg,
                    &settings,
                    chain_id,
                    &effect_packages,
                    &installed,
                    explicit_empty,
                )
                .await;
            if runtime_reqs.is_empty() {
                // The refusal names the remedy: the caliber is empty, the safe has installed
                // packages, and the exact argument that bridges them.
                let data = (selection_source == super::SelectionSource::SetupPlan).then(|| {
                    let chain = crate::kit_chain::canonicalize(&cfg.chain);
                    let who = crate::onboard::setup_plan::stage_who(&settings, &chain, &machine);
                    serde_json::json!({"code": "empty_setup_selection", "next_action":
                        crate::onboard::setup_plan::stage_remedy_for(
                            crate::onboard::setup_plan::SetupStage::BeforeReview, &chain, Some(&who))
                            .next_action})
                });
                return Err(McpError::invalid_params(
                    empty_caliber_refusal(selection_source, &installed_ids),
                    data,
                ));
            }
            let result = self
                .compose_runtime_only(
                    &machine,
                    &cfg,
                    chain_id,
                    &settings,
                    current_lib,
                    &old_root,
                    live_root,
                    &effect_packages,
                    runtime_reqs,
                    args.bridge_loss_cap_bps.clone().unwrap_or_default(),
                    args.accept_suspect_routes.unwrap_or(false),
                    selection_source,
                    module_missing,
                )
                .await?;
            // On an unrooted Safe this composition is now the newest, and it has no root.
            // Record that BEFORE the marker goes, so an older rootfile (composed for other
            // packages) can never resurface as the first root of this selection.
            if unrooted {
                let ids: Vec<String> = effect_packages
                    .iter()
                    .map(|p| p.package_id.clone())
                    .collect();
                crate::onboard::record_no_root_composition(
                    &state_dir,
                    &machine,
                    chrono::Utc::now().timestamp(),
                    &ids,
                )
                .map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
            }
            // A configuration-only first selection is a successful composition too, and
            // consumes its marker exactly like the rooted path below. Only the exact
            // captured marker is removed.
            if captured_selection_marker.is_some()
                && read_selection_marker(&selection_pending_path)? == captured_selection_marker
                && crate::onboard::setup_plan::retire_pending_marker(&state_dir, &machine)
                    .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?
            {
                // Leave a record of why.
                #[cfg(feature = "write")]
                self.pipeline().audit.record(
                    "compose_root",
                    &machine,
                    "local",
                    crate::safety::audit_log::AuditOutcome::SelectionMarkerRetired,
                    &serde_json::json!({"reason": "configuration_only_composed"}).to_string(),
                    None,
                    None,
                    None,
                    None,
                );
            }
            return Ok(result);
        }
        // Deployment data comes from the installed packages' curator-signed manifests
        // (per-chain `config` block), consulted FIRST by collect_config; the compiled-in
        // seed table is the deprecated fallback. A cross-package conflict on one key
        // refuses here rather than composing with a silent winner.
        doc.package_config =
            composition_package_config(&existing_doc, &effect_packages, chain_id, is_checkout)
                .map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;

        // Every config address this composition will call must be a contract on this
        // chain. Checked before transpiling and before the valuation proof, so a codeless
        // helper is reported by key and chain rather than as a weiroll error. The closed
        // vocabulary resolves from THIS machine: the operator and guardian Orbit already
        // knows, through the same resolvers every other surface uses. Both are pinned into
        // the root the owner signs, so a rotation needs a new root.
        let subscriber_identity = crate::compose::SubscriberIdentity {
            operator_address: cfg
                .read_operator(self.signer_operator())
                .map(|a| a.to_checksum(None)),
            guardian_address: crate::settings::guardian_address_for(&cfg, &state_dir)
                .map(|g| g.address.to_checksum(None)),
            // DIA-3417: Orbit's separate Hyperliquid key. Made here, with no owner step, when the
            // composition carries the Hyperliquid signer step (the owner signs the root that names
            // it); otherwise only an existing key is named.
            #[cfg(feature = "write")]
            hyperliquid_signer_address: if doc
                .positions
                .iter()
                .any(|p| p.instruction_key == crate::perp_markets::SIGNER_KEY)
            {
                Some(
                    self.step_hl_key(&machine, cfg.safe)
                        .await
                        .map_err(|why| {
                            McpError::invalid_params(
                                super::hyperliquid_signer_tools::key_not_made(&why),
                                None,
                            )
                        })?
                        .to_checksum(None),
                )
            } else {
                crate::hl_key::current(&state_dir, cfg.safe).map(|a| a.to_checksum(None))
            },
            // A read-only build makes no key: it names one only when one exists.
            #[cfg(not(feature = "write"))]
            hyperliquid_signer_address: crate::hl_key::current(&state_dir, cfg.safe)
                .map(|a| a.to_checksum(None)),
        };
        let gas_confirmation = if let Some(draft) = &gas_draft {
            if draft.skipped {
                None
            } else {
                let operator =
                    subscriber_identity
                        .operator_address
                        .as_deref()
                        .ok_or_else(|| {
                            McpError::invalid_params("Gas Top Up operator is unavailable", None)
                        })?;
                let guardian =
                    subscriber_identity
                        .guardian_address
                        .as_deref()
                        .ok_or_else(|| {
                            McpError::invalid_params("Gas Top Up guardian is unavailable", None)
                        })?;
                let bound = crate::gas_top_up::bind_for_batch(
                    draft, &cfg.chain, operator, guardian,
                )
                .map_err(|e| {
                    McpError::invalid_params(
                        crate::redact::scrub(&format!(
                            "{e}. Review get_gas_top_up, save the values, or skip_gas_top_up."
                        )),
                        None,
                    )
                })?;
                Some(bound)
            }
        } else {
            None
        };
        if let Some(plan) = &captured_setup_plan {
            crate::onboard::initial_permissions::validate(
                &state_dir,
                &cfg.chain,
                plan,
                &doc,
                cfg.safe,
                subscriber_identity
                    .operator_address
                    .as_deref()
                    .and_then(|s| s.parse().ok()),
                subscriber_identity
                    .guardian_address
                    .as_deref()
                    .and_then(|s| s.parse().ok()),
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        }
        crate::compose::helper_addresses_have_code(
            provider,
            &doc,
            &integrations_dir,
            &subscriber_identity,
        )
        .await
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        // A Gas Top Up with a minimum interval: the values and the on-chain code that
        // enforce the wait are checked before any root is made.
        crate::gas_top_up::verify_cooldown_contracts(provider, doc.chain_id, &doc.positions)
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;

        // Preflight: transpiler-invalid tags fail HERE, attributed to
        // the curator — never as raw context-free transpiler noise.
        crate::compose::preflight_tags(&doc)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        // Two positions sharing an action-catalog name collapse to one entry and the
        // second is dropped. Checked BEFORE the transpiler runs, so the message can name
        // both ids and the shared key.
        crate::compose::preflight_catalog_keys(&doc)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        // Render + transpile locally (errors verbatim, never a fabricated root).
        let yaml =
            crate::compose::render_caliber_yaml(&doc, &integrations_dir, &subscriber_identity)
                .map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;
        let work = state_dir
            .join("calibers")
            .join(format!(".work-{machine}-{}", std::process::id()));
        std::fs::create_dir_all(&work)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let transpiled =
            crate::compose::transpile::transpile(&integrations_dir, &yaml, &work).await;
        let (fresh_lib, rootfile_tmp) = match transpiled {
            Ok(v) => v,
            Err(e) => {
                // Preserve the work dir and name it: the rendered caliber.yaml (with every
                // pass-through var) is in there for diagnosis.
                return Err(McpError::invalid_params(
                    crate::redact::scrub(&format!(
                        "{e}\n\ntranspiler inputs preserved for diagnosis at: {} (the rendered caliber.yaml is under calibers/chain/safe/)",
                        work.display()
                    )),
                    None,
                ));
            }
        };
        // The artifact must contain what was composed: `root_diff.added` and the
        // artifact must agree. Read back from what was actually produced, so this
        // catches every cause of a drop and not only the label collision above.
        crate::compose::assert_artifact_contains_composed_actions(&doc, &fresh_lib)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        // A step is fully fixed in the root the owner signs.
        let step_declared =
            crate::packages::activation_steps::declarations_for(&installed, chain_id);
        if let Some(refusal) = crate::packages::activation_steps::fully_bound_refusal(
            &step_declared,
            &doc.positions,
            &fresh_lib,
        ) {
            return Err(McpError::invalid_params(refusal, None));
        }
        // The settings this batch carries, in the owner's words, from
        // the composed positions.
        let settings_snapshot = self.compose_settings_snapshot(
            &machine,
            &cfg,
            chain_id,
            &existing_doc.positions,
            &doc.positions,
            &fresh_lib,
            gas_draft.as_ref(),
            gas_confirmation.as_ref(),
            erc20_draft.as_ref(),
            perp_draft.as_ref(),
            &subscriber_identity,
            {
                #[allow(unused_mut)]
                let mut rows = crate::packages::activation_steps::settings_rows(
                    &step_declared,
                    &existing_doc.positions,
                    &doc.positions,
                );
                // The signer step a replacement left behind, removed now that the new key works.
                #[cfg(feature = "write")]
                if let Some(title) = step_declared
                    .iter()
                    .find(|d| d.instruction_key == crate::perp_markets::SIGNER_KEY)
                    .and_then(|d| d.text())
                    .map(|t| t.title.clone())
                    && rows.iter().any(|r| {
                        r.status == crate::settings_consent::RowStatus::Removed && r.text == title
                    })
                    && self.replaced_key_registered(&machine, &cfg).await
                {
                    for r in rows.iter_mut().filter(|r| {
                        r.status == crate::settings_consent::RowStatus::Removed && r.text == title
                    }) {
                        r.detail = Some(crate::hl_key_life::REPLACED_STEP_REMOVED.to_owned());
                    }
                }
                rows
            },
        )?;

        let new_root = format!("{:?}", fresh_lib.root());
        #[cfg(feature = "write")]
        if let Some(plan) = &checkout_subscription {
            let provenance = crate::packages::provenance::build(chain_id, &[], &installed);
            crate::owner::subscription_checkout::validate_candidate(
                &self.pipeline(),
                plan,
                &fresh_lib,
                &provenance,
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        }

        // Nothing about the root changes, so nothing is bound, stored as composed, or
        // audited as a root. Missing settings go to the owner as a settings-only review
        // under Pending changes.
        if root_unchanged(live_root, fresh_lib.root()) {
            let _ = std::fs::remove_dir_all(&work);
            // These settings already equal the live root's.
            let settings_adoption = super::settings_review::adopt_already_active(
                &state_dir,
                settings_snapshot.as_ref(),
                current_lib,
            );
            self.audit_unadopted_settings("compose_root", &machine, &settings_adoption, live_root);
            let planned = self
                .plan_composition_requirements(
                    &machine,
                    &cfg,
                    &settings,
                    chain_id,
                    current_lib,
                    &fresh_lib,
                    &effect_packages,
                    &args.bridge_loss_cap_bps.clone().unwrap_or_default(),
                    args.accept_suspect_routes.unwrap_or(false),
                    module_missing,
                )
                .await;
            // A missing module that can't be created exactly as predicted refuses the
            // composition too.
            if let Some(refusal) = &planned.module_refusal {
                return Err(McpError::invalid_params(
                    refusal.clone(),
                    Some(planned.refusal_data()),
                ));
            }
            if let Some(e) = super::aggregator_conflict_refusal(&planned.aggregator_conflicts) {
                return Err(e);
            }
            refuse_root_setter(&planned.calls)?;
            // A settings-only update asks for the module wait too, and
            // refuses plainly when it cannot be read.
            if let Some(e) =
                super::cooldown_tools::stop(&planned, &cfg.chain).filter(|_| !removal_only)
            {
                return Err(e);
            }
            super::cooldown_tools::refuse_held_bridge_calls(
                &settings,
                self.signer_operator(),
                &planned.calls,
                cfg.module,
            )?;
            #[cfg(feature = "write")]
            if let (Some(draft), Some(capture)) = (checkout, checkout_capture) {
                let ids: Vec<String> = draft
                    .items
                    .iter()
                    .filter_map(|i| match &i.intent {
                        crate::owner::checkout_drafts::Intent::ModuleControl { review_id } => {
                            Some(review_id.clone())
                        }
                        _ => None,
                    })
                    .collect();
                if planned.calls.is_empty() && ids.is_empty() {
                    if let Some(plan) = &checkout_subscription {
                        let fresh = crate::owner::subscription_checkout::revalidate(self, plan)
                            .await
                            .map_err(|e| {
                                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                            })?;
                        return Ok(CallToolResult::success(vec![Content::text(
                            super::json_pretty(
                                &serde_json::json!({"subscription_only": fresh, "checkout_review": null}),
                            ),
                        )]));
                    }
                    // "Nothing to sign" is applied at once, so it is answered only when
                    // it is known.
                    if let Some(e) = unchecked_requirements_refusal(&planned) {
                        return Err(e);
                    }
                    return Ok(CallToolResult::success(vec![Content::text(
                        super::json_pretty(&settings_only_answer(&old_root, cfg.module, &planned)),
                    )]));
                }
                return self
                    .freeze_module_checkout(
                        draft,
                        capture,
                        &ids,
                        &planned.calls,
                        checkout_subscription,
                    )
                    .await;
            }
            let unchanged = settings_only_answer(&old_root, cfg.module, &planned);
            // Before the module exists, these settings ride the
            // setup approval (Pending changes would refuse them).
            let mut answer = if module_missing {
                settings_with_setup_approval(unchanged)
            } else {
                // Checkout composes every package this intent names, so the intent carries
                // the current revision of every installed setting draft, not only the ones
                // this compose was given.
                let current = current_setting_revisions(&state_dir, &cfg, &effect_packages);
                let answer = with_settings_only_draft_args(
                    unchanged,
                    &machine,
                    &cfg,
                    chain_id,
                    effect_packages
                        .iter()
                        .map(|p| p.package_id.clone())
                        .collect(),
                    args.gas_top_up_revision.clone().or(current.gas_top_up),
                    args.erc20_allowlist_revision
                        .clone()
                        .or(current.erc20_allowlist),
                    args.perp_market_revision.clone().or(current.perp_markets),
                    args.module_cooldown_seconds,
                );
                // The exact change: replace the pending permissions
                // item when there is one, at the draft's current revision.
                #[cfg(feature = "write")]
                let answer = with_checkout_position(
                    answer,
                    crate::owner::checkout_drafts::load(
                        &self.pipeline(),
                        &crate::owner::checkout_drafts::Scope {
                            safe: machine.clone(),
                            expected_safe: cfg.safe,
                            expected_chain_id: chain_id,
                            module: cfg.module,
                        },
                    )
                    .ok()
                    .as_ref(),
                );
                answer
            };
            super::settings_review::with_adoption(&mut answer, &settings_adoption);
            return Ok(CallToolResult::success(vec![Content::text(
                super::json_pretty(&answer),
            )]));
        }

        // Exit coverage is mandatory for the composed set: every managed position must
        // carry a close/withdraw/repay instruction in THIS root, or composition refuses
        // naming the position and what is missing, before any fork spins up. The exit
        // predicate resolves through the position's governing packages first (their
        // curator-signed `directions`), then the compiled table, then the name rule, the
        // same order the policy engine uses.
        let undeclared_exits = {
            let prov = crate::packages::provenance::build(chain_id, &[], &installed);
            let cov = crate::compose::exit_coverage::exit_gaps(&fresh_lib, &prov);
            let gaps = cov.gaps;
            if !gaps.is_empty() {
                let _ = std::fs::remove_dir_all(&work);
                return Err(McpError::invalid_params(
                    format!(
                        "REFUSED — {} position(s) in this composition have NO EXIT PATH under \
                         the root being built. Composing them would authorize entries the agent \
                         cannot reverse. Include each position's close/withdraw/repay \
                         instructions (compose with its full instruction set), or exclude the \
                         position entirely — exclusion leaves it fully owner-operated and \
                         untouched. {}",
                        gaps.len(),
                        serde_json::to_string(&gaps).unwrap_or_default()
                    ),
                    None,
                ));
            }
            cov.undeclared_exits
        };

        // Record candidate provenance, keyed by root, not as active state.
        // Only a later independent live-root observation can select it.
        // Record WHICH package versions produced this root, by CONTENT HASH, not
        // version: a same-version republish changes the root just as surely as a bump,
        // and without it nothing can later tell whether the on-chain root still
        // corresponds to the installed packages.
        {
            // Use the exact package snapshot compiled above, not a second
            // registry read that another installer may already have changed.
            let mut prov = crate::packages::root_provenance::snapshot(
                &machine,
                &new_root,
                &installed,
                chrono::Utc::now().timestamp(),
            );
            prov.owner_targets = owner_targets
                .iter()
                .map(|t| crate::packages::root_provenance::ComposedOwnerTarget {
                    label: t.label.clone(),
                    recipient: t.recipient.to_checksum(None),
                    kind: format!("{:?}", t.kind).to_lowercase(),
                    token: t.token.map(|a| a.to_checksum(None)),
                })
                .collect();
            if let Err(e) =
                crate::packages::root_provenance::record(&settings.registry_dir(), &prov)
            {
                // Never fail composition over bookkeeping, but say so: without
                // this record the next verify_setup reports the root as
                // unverifiable rather than clean.
                tracing::warn!(machine = %machine, error = %e, "could not record root provenance");
            }
        }

        // Preservation proof.
        let proof = crate::compose::preservation_proof(current_lib, &fresh_lib, &summary.kept);
        // A checkout accepts changed positions only when the owner confirmed each one on
        // an update item of that checkout.
        let accept_changed = args.accept_changed_existing.unwrap_or(false);
        #[cfg(feature = "write")]
        let accept_changed = accept_changed
            && checkout.as_ref().is_none_or(|draft| {
                super::checkout_package_change::changes_confirmed(draft, &proof.changed)
            });
        if !proof.changed.is_empty() && !accept_changed {
            let changed = with_changed_hint(&proof.changed);
            return Err(McpError::invalid_params(
                changed_positions_refusal(&changed, &existing_doc.positions),
                // Typed, so checkout can show each change and ask.
                Some(changed_positions_data(&changed, &existing_doc.positions)),
            ));
        }

        // Persist versioned artifacts + the caliber source of truth.
        let ts = chrono::Utc::now().timestamp();
        let cal_dir = state_dir.join("calibers");
        std::fs::create_dir_all(&cal_dir).ok();
        // Written under the REJECTED name first and promoted only once the proof passes,
        // so every refusal path below leaves an artifact the rootfile loader refuses,
        // rather than a loadable file holding a rejected root.
        let rootfile_path = cal_dir.join(format!("{machine}-{ts}.rootfile.toml"));
        let rejected_path = cal_dir.join(format!("{machine}-{ts}.rejected.toml"));
        std::fs::copy(&rootfile_tmp, &rejected_path)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let _ = std::fs::remove_dir_all(&work);
        // Every refusal from here on leaves a `.rejected.toml` artifact; this audit row
        // makes it traceable to why.
        let refuse = |reason: String| -> McpError {
            #[cfg(feature = "write")]
            self.pipeline().audit.record(
                "compose_root",
                &machine,
                "local",
                crate::safety::audit_log::AuditOutcome::Refused,
                &serde_json::json!({
                    "rejected_artifact": rejected_path.display().to_string(),
                })
                .to_string(),
                None,
                None,
                None,
                Some(&reason),
            );
            McpError::invalid_params(reason, None)
        };
        let audit_error = |error: McpError| {
            let _ = refuse(error.message.to_string());
            error
        };

        crate::compose::store_caliber(
            &state_dir,
            &machine,
            &crate::compose::StoredCaliber {
                produced_root: new_root.clone(),
                integrations_ref: integrations_ref.clone(),
                doc: doc.clone(),
            },
        )
        .map_err(|e| {
            audit_error(McpError::internal_error(
                crate::redact::scrub(&e.to_string()),
                None,
            ))
        })?;

        // One combined owner batch per chain: missing runtime-requirement set-calls
        // FIRST (suspect vault-share routes gated by the audit; who:"makina" asks
        // surfaced separately, never in the owner batch), setAllowedInstrRoot LAST so the
        // config the new root needs is live before the root is.
        let mut combined_calls: Vec<crate::owner_tx::OwnerCall> = Vec::new();
        let mut setup_notes: Vec<String> = Vec::new();
        // The structured twin of `setup_notes`, carried all the way to the fork verdict.
        let mut dropped_reqs: Vec<crate::onboard::DroppedRequirement> = Vec::new();
        // The field is named for omissions; the omissions go in it.
        {
            let reasons = args.exclusion_reasons.clone().unwrap_or_default();
            setup_notes.extend(unknown_classes.iter().cloned());
            for (pid, source) in &omitted_positions {
                let why = reasons
                    .get(pid)
                    .or(style_reasons.get(pid))
                    .cloned()
                    .unwrap_or_else(|| {
                        "no reason stated — excluded by the caller's selection (pass \
                     exclusion_reasons to record why)"
                            .to_string()
                    });
                setup_notes.push(format!(
                    "position {pid} (from {source}) EXCLUDED from this root: {why}"
                ));
            }
        }
        // Whether the owner still has to choose the module wait, or it could not be
        // read. The waits are planned even when the caller leaves the other
        // requirements out.
        let include_requirements = args.include_requirements.unwrap_or(true);
        let (cooldown_choice_needed, cooldown_unreadable) = {
            let plan = self
                .plan_composition_requirements(
                    &machine,
                    &cfg,
                    &settings,
                    chain_id,
                    current_lib,
                    &fresh_lib,
                    &effect_packages,
                    &args.bridge_loss_cap_bps.clone().unwrap_or_default(),
                    args.accept_suspect_routes.unwrap_or(false),
                    module_missing,
                )
                .await;
            // A missing module that can't be created exactly as predicted refuses the
            // composition too.
            if let Some(refusal) = &plan.module_refusal {
                return Err(audit_error(McpError::invalid_params(
                    refusal.clone(),
                    Some(plan.refusal_data()),
                )));
            }
            if let Some(e) = super::aggregator_conflict_refusal(&plan.aggregator_conflicts) {
                return Err(audit_error(e));
            }
            let flags = (plan.cooldown_choice_needed, plan.cooldown_unreadable);
            if include_requirements {
                combined_calls.extend(plan.calls);
                setup_notes.extend(plan.notes);
                dropped_reqs.extend(plan.dropped);
            } else {
                combined_calls.extend(plan.calls.into_iter().filter(|c| {
                    c.to == cfg.module && crate::setup::cooldowns::CooldownKind::is_setter(&c.sig)
                }));
            }
            // No bridge recipient the batch allows is one of
            // Orbit's own wallets.
            super::cooldown_tools::refuse_held_bridge_calls(
                &settings,
                self.signer_operator(),
                &combined_calls,
                cfg.module,
            )
            .map_err(audit_error)?;
            flags
        };
        #[cfg(feature = "write")]
        let checkout_plan = if let Some(draft) = &checkout {
            let ids = draft
                .items
                .iter()
                .filter_map(|i| match &i.intent {
                    crate::owner::checkout_drafts::Intent::ModuleControl { review_id } => {
                        Some(review_id.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let plan = crate::owner::module_settings::checkout::prepare(
                &self.pipeline(),
                &machine,
                &ids,
                &combined_calls,
            )
            .await
            .map_err(|e| {
                // A transient read is retryable; what was read and
                // the redacted error go to the agent, not the sentence.
                let mut refused = refuse(e.to_string());
                refused.data = e.agent_data();
                refused
            })?;
            combined_calls = plan.calls.clone();
            Some(plan)
        } else {
            None
        };
        #[cfg(feature = "write")]
        let mut checkout_proof = None;
        #[cfg(feature = "write")]
        combined_calls.splice(0..0, first_calls);
        combined_calls.push(crate::owner_tx::OwnerCall {
            to: cfg.module,
            sig: "setAllowedInstrRoot(bytes32)".into(),
            args: vec![new_root.clone()],
            summary: format!(
                "setAllowedInstrRoot({new_root}) — LAST, after the config it needs; locally transpiled at integrations ref {} / transpiler rev {}",
                integrations_ref,
                crate::compose::transpile::TRANSPILER_REV
            ),
        });
        let now_ms = chrono::Utc::now().timestamp_millis() as u64;
        let (batch, call_summary) = crate::owner_tx::build_batch(
            &format!("makina-compose-root-{machine}"),
            &format!("Package setup for safe `{machine}`: missing runtime config + setAllowedInstrRoot. {}", crate::compose::FUNDS_NEVER_MOVE_COMPOSE),
            chain_id,
            cfg.safe,
            now_ms,
            &combined_calls,
        )
        .map_err(|e| audit_error(McpError::internal_error(crate::redact::scrub(&e.to_string()), None)))?;
        // The read-only sentence exists only in the read-only build, so a
        // write build can never emit it.
        #[cfg(not(feature = "write"))]
        let operability = serde_json::json!(
            "NOT TESTED — this is the READ-ONLY build, whose fork probe is compiled out, so no \
             position's operability was checked. This is a skipped check, not a passed one. To \
             prove positions enter, account and exit before you sign, install the read-write \
             build (`brew install orbit-mcp`) and compose again."
        );
        #[cfg(feature = "write")]
        #[cfg_attr(not(feature = "write"), allow(unused_assignments))]
        let mut operability = serde_json::json!(crate::fork_diagnosis::NOT_PROBED_WRITE);

        // Fork proof (write builds): setAllowedInstrRoot as the Safe, then
        // EVERY position must value.
        #[cfg(feature = "write")]
        let sim: serde_json::Value = if !probe_enabled {
            // No anvil is spawned at all. Every position reports
            // `unverified`/`probe_disabled`, never `operable`, so a composition that skipped
            // its probe is never indistinguishable from one that passed it. The sim verdict
            // says the same for the batch half.
            operability = serde_json::json!(crate::compose::fork_test::disabled_probe_results(
                fresh_lib.position_ids().iter().map(|s| s.as_str()),
                "probe=false",
            ));
            serde_json::json!(
                "NOT verified — probe=false: the batch was not fork-simulated and no position's \
                 operability was tested. This is a skipped check, not a passed one; compose with \
                 the probe enabled before signing."
            )
        } else {
            use crate::owner_tx::sim::{ApplyFailure, SafeForkSession};
            let pipeline = self.pipeline();
            match SafeForkSession::acquire(&settings, &pipeline.forks, &cfg.chain, cfg.safe).await {
                Err(reason) => {
                    let found = crate::writes::fork::backend_path(
                        &cfg.chain,
                        &settings.makinax_config().fork,
                    )
                    .is_ok();
                    operability =
                        serde_json::json!(crate::fork_diagnosis::operability_unavailable(
                            &reason.to_string(),
                            &cfg.chain,
                            found,
                        ));
                    serde_json::json!(format!(
                        "NOT verified (simulation unavailable: {}) — the root was not proven; \
                         verify after signing",
                        crate::fork_diagnosis::plain_cause(
                            crate::fork_diagnosis::classify(&reason.to_string(), found),
                            &cfg.chain,
                        )
                    ))
                }
                Ok(session) => {
                    if let Some(plan) = &checkout_plan {
                        use alloy::providers::Provider as _;
                        let fp = alloy::providers::ProviderBuilder::new()
                            .connect_client(crate::chain::pacing::client(
                                session.url().parse().map_err(|_| {
                                    audit_error(McpError::internal_error(
                                        "Fork endpoint invalid",
                                        None,
                                    ))
                                })?,
                            ))
                            .erased();
                        if let Err(e) =
                            crate::owner::module_settings::checkout::assert_baseline_on_provider(
                                &fp, plan,
                            )
                            .await
                        {
                            session.teardown().await;
                            // The same agent data on every read path.
                            let mut refused = refuse(e.to_string());
                            refused.data = e.agent_data();
                            return Err(refused);
                        }
                    }
                    // A first composition for a Safe whose module the owner's batch will
                    // create proves its root where that module exists: it is created here,
                    // ON THE DISPOSABLE FORK ONLY, as the Safe, exactly as predicted (never as
                    // a call anything delivers).
                    if module_missing
                        && let Err(why) = self
                            .fork_only_module_creation(&session, &machine, &cfg)
                            .await
                    {
                        session.teardown().await;
                        return Err(refuse(why));
                    }
                    let applied = session.apply(&batch, 0).await;
                    match applied {
                        Err(ApplyFailure::Reverted {
                            call_index,
                            decoded,
                            ..
                        }) => {
                            session.teardown().await;
                            return Err(refuse(format!(
                                "combined setup batch call #{call_index} REVERTS on a fork as the Safe: {decoded} — no artifact"
                            )));
                        }
                        Err(ApplyFailure::Infra(reason)) => {
                            session.teardown().await;
                            operability =
                                serde_json::json!(crate::fork_diagnosis::operability_unavailable(
                                    &reason.to_string(),
                                    &cfg.chain,
                                    true,
                                ));
                            serde_json::json!(crate::fork_diagnosis::infra_verdict(
                                &reason.to_string(),
                                &cfg.chain,
                                true,
                            ))
                        }
                        Ok(_) => {
                            if let Some(plan) = &checkout_plan {
                                use alloy::providers::Provider as _;
                                let fp = alloy::providers::ProviderBuilder::new()
                                    .connect_client(crate::chain::pacing::client(
                                        session.url().parse().map_err(|_| {
                                            audit_error(McpError::internal_error(
                                                "Fork endpoint invalid",
                                                None,
                                            ))
                                        })?,
                                    ))
                                    .erased();
                                match crate::owner::checkout_review::prove_applied(
                                    &fp,
                                    plan,
                                    &batch,
                                    Some(new_root.parse().map_err(|_| {
                                        audit_error(McpError::internal_error("Root invalid", None))
                                    })?),
                                )
                                .await
                                {
                                    Ok(proof) => checkout_proof = Some(proof),
                                    Err(e) => {
                                        session.teardown().await;
                                        return Err(refuse(e.to_string()));
                                    }
                                }
                            }
                            let mut failed: Vec<String> = Vec::new();
                            let mut failed_pids: Vec<String> = Vec::new();
                            let mut passed = 0usize;
                            if let Ok(u) = session.url().parse::<reqwest::Url>() {
                                use alloy::providers::Provider as _;
                                let fp = alloy::providers::ProviderBuilder::new()
                                    .connect_client(crate::chain::pacing::client(u))
                                    .erased();
                                // The root proof values positions THROUGH the module, so the
                                // fork must model the post-batch world (enableModule is the
                                // real batch's first call). Failing to model it is an infra
                                // refusal, not an inoperable verdict, and not overridable.
                                if let Err(e) =
                                    crate::compose::fork_test::ensure_module_enabled_on_fork(
                                        &fp, cfg.safe, cfg.module,
                                    )
                                    .await
                                {
                                    session.teardown().await;
                                    return Err(audit_error(McpError::internal_error(
                                        crate::redact::scrub(&format!(
                                            "COMPOSITION NOT ATTEMPTED — the fork could not \
                                             model the post-batch world (module enabled on the \
                                             Safe): {e}. This is an infrastructure outcome, not \
                                             a statement about the composition; re-run \
                                             compose_root."
                                        )),
                                        None,
                                    )));
                                }
                                let module =
                                    crate::chain::module::IMakinaXModule::new(cfg.module, &fp);
                                let operator = cfg.read_operator(self.signer_operator());
                                for action in fresh_lib.iter().filter(|a| {
                                    a.kind == crate::instructions::library::ActionKind::Accounting
                                        && a.params.is_empty()
                                }) {
                                    let Ok(inst) = crate::instructions::builder::build_instruction(
                                        action,
                                        &Default::default(),
                                    ) else {
                                        continue;
                                    };
                                    let pid = action.instruction.position_id.to_string();
                                    let call = crate::portfolio::apply_read_operator(
                                        module.accountForPosition(inst),
                                        operator,
                                    );
                                    match call.call().await {
                                        Ok(_) => passed += 1,
                                        Err(e) => {
                                            let d =
                                                crate::chain::taxonomy::decode_contract_error(&e);
                                            failed.push(format!(
                                                "{pid}: [{}] {}",
                                                d.code, d.explanation
                                            ));
                                            failed_pids.push(pid.clone());
                                        }
                                    }
                                }
                            }
                            // Deep operability: open+close every NEW
                            // position, nominal close on EXISTING ones.
                            let existing_ids: std::collections::BTreeSet<String> =
                                summary.kept.iter().cloned().collect();
                            let tests = crate::compose::fork_test::fork_test_positions(
                                session.url(),
                                cfg.module,
                                cfg.safe,
                                cfg.read_operator(self.signer_operator()),
                                &fresh_lib,
                                &existing_ids,
                                args.probe_positions
                                    .as_ref()
                                    .map(|v| {
                                        v.iter().cloned().collect::<std::collections::BTreeSet<_>>()
                                    })
                                    .as_ref(),
                            )
                            .await;
                            // Infrastructure is not a position defect: an unstable probe is its
                            // own outcome, refused as INTERNAL (not -32602 invalid_params) and
                            // explicitly not overridable, because the right response is to re-run,
                            // not to consent.
                            let unstable: Vec<&crate::compose::fork_test::PositionTest> = tests
                                .iter()
                                .filter(|t| {
                                    t.status == crate::compose::fork_test::STATUS_INSTABILITY
                                })
                                .collect();
                            if !unstable.is_empty() {
                                session.teardown().await;
                                // Audited like every refusal, but kept INTERNAL-class: infra, not a
                                // finding.
                                let reason = format!(
                                    "COMPOSITION NOT ATTEMPTED — the operability harness was unstable for {} position(s) after {} isolated attempts each. This is an infrastructure outcome, NOT a finding about these positions, and it is deliberately not overridable: recording a verdict we could not reproduce into a signed root is the failure this refusal exists to prevent. Re-run compose_root; if it persists, the fork RPC provider is the suspect. Evidence: {}",
                                    unstable.len(),
                                    crate::compose::fork_test::PROBE_ATTEMPTS,
                                    serde_json::to_string(&unstable).unwrap_or_default()
                                );
                                let _ = refuse(reason.clone());
                                return Err(McpError::internal_error(reason, None));
                            }
                            // Join key: a fork failure and a requirement the setup planner passed
                            // over are the same story whenever the dropped requirement's feed-route
                            // target is one of the failing position's tokens. Matched on the
                            // ADDRESS, because a note's wording can change and an address cannot.
                            let position_tokens: std::collections::BTreeMap<
                                String,
                                std::collections::BTreeSet<alloy::primitives::Address>,
                            > = {
                                let mut m: std::collections::BTreeMap<
                                    String,
                                    std::collections::BTreeSet<alloy::primitives::Address>,
                                > = Default::default();
                                for a in fresh_lib.iter() {
                                    m.entry(a.instruction.position_id.to_string())
                                        .or_default()
                                        .extend(a.instruction.affected_tokens.iter().copied());
                                }
                                m
                            };
                            let annex = |pids: Vec<String>| {
                                crate::onboard::dropped_requirement_annex(
                                    &dropped_reqs,
                                    &position_tokens,
                                    pids,
                                )
                                .map(|s| format!("\n\n{s}"))
                                .unwrap_or_default()
                            };
                            let refusal = crate::compose::fork_test::blocked_refusal(
                                &tests,
                                args.accept_inoperable.unwrap_or(false),
                            );
                            if let Some(refusal) = refusal {
                                use crate::compose::fork_test::BlockedRefusal;
                                session.teardown().await;
                                match refusal {
                                    BlockedRefusal::CannotExit(trapped) => {
                                        return Err(refuse(format!(
                                            "REFUSED, and accept_inoperable CANNOT override this: {} position(s) can be ENTERED but not EXITED on a fork. Authorizing an entry you cannot reverse is a fund trap; the override exists for positions that will not open, never for positions that will not close. {}{}",
                                            trapped.len(),
                                            serde_json::to_string(&trapped).unwrap_or_default(),
                                            annex(
                                                trapped
                                                    .iter()
                                                    .map(|t| t.position_id.clone())
                                                    .collect()
                                            )
                                        )));
                                    }
                                    BlockedRefusal::Inoperable(blocked) => {
                                        return Err(refuse(format!(
                                            "REFUSED: {} NEW position(s) are INOPERABLE on a fork, reproduced on all {} isolated attempts — don't authorize a position you can't operate; pass accept_inoperable=true only if you understand why. {}{}",
                                            blocked.len(),
                                            crate::compose::fork_test::PROBE_ATTEMPTS,
                                            serde_json::to_string(&blocked).unwrap_or_default(),
                                            annex(
                                                blocked
                                                    .iter()
                                                    .map(|t| t.position_id.clone())
                                                    .collect()
                                            )
                                        )));
                                    }
                                }
                            }
                            operability = serde_json::json!(tests);
                            session.teardown().await;
                            if failed.is_empty() {
                                serde_json::json!(format!(
                                    "verified: the combined batch ({} call(s)) executes as the Safe, all {passed} accountForPosition probe(s) pass under the new root, and per-position operability was tested (see operability)",
                                    batch.len()
                                ))
                            } else {
                                return Err(refuse(format!(
                                    "root proof FAILED — position(s) do not value under the new root (no artifact): {}{}",
                                    failed.join("; "),
                                    annex(failed_pids.clone())
                                )));
                            }
                        }
                    }
                }
            }
        };
        #[cfg(not(feature = "write"))]
        let sim: serde_json::Value = serde_json::json!(crate::owner_tx::NOT_SIMULATED_READONLY);

        #[cfg(feature = "write")]
        if let (Some(draft), Some(capture), Some(plan)) =
            (&checkout, &checkout_capture, &checkout_plan)
        {
            if checkout_proof.is_none() {
                return Err(refuse(
                    "Combined checkout simulation was unavailable; no review was created".into(),
                ));
            }
            let current = self.pipeline();
            if let Some(plan) = &checkout_subscription {
                crate::owner::subscription_checkout::revalidate(self, plan)
                    .await
                    .map_err(|e| refuse(e.to_string()))?;
            }
            crate::owner::checkout_review::revalidate(&current, draft, capture)
                .await
                .map_err(|e| refuse(e.to_string()))?;
            crate::owner::module_settings::checkout::revalidate(&current, &machine, plan)
                .await
                .map_err(|e| {
                    let mut refused = refuse(e.to_string());
                    refused.data = e.agent_data();
                    refused
                })?;
        }

        if let Some(draft) = &gas_draft
            && crate::gas_top_up::load_scoped(&state_dir, &cfg.chain, Some(cfg.safe))
                .map_err(|e| refuse(e.to_string()))?
                != *draft
        {
            return Err(refuse(
                "Gas Top Up draft changed during composition; review again".into(),
            ));
        }
        if let Some(draft) = &erc20_draft
            && crate::erc20_allowlist::load_scoped(&state_dir, &cfg.chain, Some(cfg.safe))
                .map_err(|e| refuse(e.to_string()))?
                != *draft
        {
            return Err(refuse(
                "Token Transfers allowlist changed during composition; review again".into(),
            ));
        }
        if let Some(draft) = &perp_draft
            && crate::perp_markets::load(&state_dir, cfg.safe)
                .map_err(|e| refuse(e.to_string()))?
                .as_ref()
                != Some(draft)
        {
            return Err(refuse(
                "Market draft changed during composition; review again".into(),
            ));
        }
        if read_selection_marker(&selection_pending_path).map_err(audit_error)?
            != captured_selection_marker
            || (captured_setup_plan.is_some()
                && crate::onboard::setup_plan::load(&state_dir, &cfg.chain)
                    .map_err(|e| refuse(e.to_string()))?
                    != captured_setup_plan)
        {
            return Err(refuse(
                "Package selection changed during composition; reload and compose again".into(),
            ));
        }
        // PROMOTE. Everything that could refuse has now returned, so this composition is
        // proven and the artifact may carry a loadable name. Up to this line the file on
        // disk is `.rejected.toml`, which the rootfile loader refuses outright.
        std::fs::rename(&rejected_path, &rootfile_path).map_err(|e| {
            McpError::internal_error(
                crate::redact::scrub(&format!("promote composed rootfile: {e}")),
                None,
            )
        })?;

        // Only clear the exact marker captured and validated above. No marker
        // from a newer selection may be retired by this composition.
        if captured_selection_marker.is_some() {
            crate::onboard::setup_plan::retire_pending_marker(&state_dir, &machine)
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
        }

        // Every state-changing tool writes an audit entry; this one defines the agent's
        // entire permission boundary.
        #[cfg(feature = "write")]
        self.pipeline().audit.record(
            "compose_root",
            &machine,
            // `execution_target`, not the overloaded `mode`: composing a root
            // is a local artifact, never a chain write.
            "local",
            crate::safety::audit_log::AuditOutcome::RootComposed,
            &serde_json::json!({
                "root": new_root,
                "rootfile": rootfile_path.display().to_string(),
                "operability": operability,
                "accept_inoperable": args.accept_inoperable.unwrap_or(false),
            })
            .to_string(),
            None,
            None,
            None,
            None,
        );

        if let Some(snapshot) = &settings_snapshot {
            crate::settings_consent::record_for_root(&state_dir, &machine, snapshot).map_err(
                |e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None),
            )?;
        }
        if let Some((confirmed, _)) = &gas_confirmation {
            let path = state_dir
                .join("gas-top-up-roots")
                .join(format!("{}.json", new_root.trim_start_matches("0x")));
            std::fs::create_dir_all(path.parent().expect("root parent")).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
            crate::perms::write_private(&path, &serde_json::to_vec(&serde_json::json!({"root":new_root,"values":confirmed,"provenance":"Amounts from this Safe's gas top-up settings, approved with the owner batch that sets this root"})).map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?).map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        }

        // INSTALLATION (live on-chain root is zero) has exactly ONE signable artifact:
        // the onboarding batch, which carries setAllowedInstrRoot as its final call.
        // Emitting a second signable batch here would make "one batch" two. Rotation
        // (non-zero live root) keeps this batch, and so does a Safe whose setup finished
        // with no permissions; its first root is an update.
        #[cfg(feature = "write")]
        let from_zero = self
            .composes_update_from_zero(&machine, &cfg, live_root)
            .await?;
        #[cfg(not(feature = "write"))]
        let from_zero = false;
        let installing = live_root == alloy::primitives::B256::ZERO && !from_zero;
        // A batch this composition would deliver (an update) for a
        // Safe whose module doesn't exist yet is refused.
        if module_missing && !installing {
            return Err(audit_error(module_not_created_yet()));
        }
        // A permissions update carries the owner's chosen module wait, and shows it with
        // the settings its signature approves. First setup asks in
        // generate_onboarding_batch instead.
        if !installing && !removal_only && cooldown_unreadable {
            return Err(super::cooldown_tools::unreadable_refusal(&cfg.chain));
        }
        if !installing && !removal_only && cooldown_choice_needed {
            return Err(super::cooldown_tools::choice_refusal(&cfg.chain));
        }
        let settings_snapshot = if installing {
            settings_snapshot
        } else {
            super::cooldown_tools::with_settings(
                &state_dir,
                &machine,
                settings_snapshot,
                &combined_calls,
                cfg.module,
                Some(fresh_lib.root()),
            )?
        };
        #[cfg(feature = "write")]
        let reviewed_batch = if !installing {
            self.bind_initial_setup_batch(
                &machine,
                &rootfile_path,
                new_root.parse().map_err(|e| {
                    McpError::internal_error(
                        crate::redact::scrub(&format!("composed root: {e}")),
                        None,
                    )
                })?,
                &serde_json::to_value(&batch).map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?,
                from_zero,
            )
            .await?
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
        #[cfg(feature = "write")]
        let checkout_review = match (checkout, checkout_capture, checkout_plan, checkout_proof) {
            (Some(draft), Some(capture), Some(plan), Some(proof)) => {
                let current = self.pipeline();
                crate::owner::checkout_review::revalidate(&current, &draft, &capture)
                    .await
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                let preimage =
                    crate::owner::checkout_review::preimage(&draft.scope, capture.nonce, &batch)
                        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                let binding = self.checkout_root_binding(&draft.scope, &preimage)?;
                let frozen = crate::owner::checkout_review::freeze(
                    &current,
                    draft,
                    capture,
                    &batch,
                    call_summary.clone(),
                    combined_calls.clone(),
                    plan.assertions,
                    proof,
                    Some(
                        new_root
                            .parse()
                            .map_err(|_| McpError::internal_error("Root invalid", None))?,
                    ),
                    checkout_subscription
                        .as_ref()
                        .map(serde_json::to_value)
                        .transpose()
                        .map_err(|e| {
                            McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                        })?,
                    Some(binding),
                    Some(crate::owner::permission_review::Review::capture(
                        current_lib,
                        &fresh_lib,
                        chain_id,
                        subscriber_identity
                            .operator_address
                            .as_deref()
                            .and_then(|a| a.parse().ok()),
                        subscriber_identity
                            .guardian_address
                            .as_deref()
                            .and_then(|a| a.parse().ok()),
                        gas_draft
                            .as_ref()
                            .filter(|d| !d.skipped)
                            .map(|d| d.revision.clone()),
                        erc20_draft
                            .as_ref()
                            .filter(|d| !d.skipped)
                            .map(|d| d.revision.clone()),
                    )),
                )
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                self.public_review(&frozen)
                    .await
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
            }
            _ => serde_json::Value::Null,
        };
        #[cfg(not(feature = "write"))]
        let checkout_review = serde_json::Value::Null;
        // What the mandate step can actually be. Only a
        // proposal that exists can be presented for signing.
        #[cfg(feature = "write")]
        let mandate_state = {
            use crate::onboard::root_update::Mandate;
            let ctx = self.pipeline();
            if ctx.mandates.active_global().is_some() {
                Mandate::Active
            } else if ctx
                .indexer
                .lock()
                .unwrap()
                .list_proposals(chrono::Utc::now().timestamp())
                .is_ok_and(|ps| {
                    ps.iter()
                        .any(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
                })
            {
                Mandate::Proposed
            } else {
                Mandate::Missing
            }
        };
        #[cfg(not(feature = "write"))]
        let mandate_state = crate::onboard::root_update::Mandate::Active;
        // Where the owner's approval of a permission update goes: the Safe app queue
        // (propose_reviewed_batch, which also hands out the one-time approval link when
        // Orbit is not approved to send changes yet) on every chain with one, also for a
        // Safe whose first setup went out as a file (#150); the file on other chains.
        let queue = crate::onboard::root_update::update_goes_to_queue(
            crate::kit_chain::tx_service_slug(chain_id).is_some(),
        );
        let (tx_builder_json, next_note) = if installing {
            (
                serde_json::json!(null),
                "INSTALLATION (on-chain root is zero): nothing to sign HERE — run \
                 generate_onboarding_batch, which now carries setAllowedInstrRoot as its \
                 final call; sign that ONE batch. After execution resume run_quick_setup \
                 to verify and activate its exact reviewed local rootfile, then verify_setup \
                 must go green (root_matches)"
                    .to_string(),
            )
        } else {
            (
                serde_json::json!(batch),
                crate::onboard::root_update::update_mandate_note(queue).to_string(),
            )
        };
        // Which ops came from the makinaX-only family. Computed
        // before the payload because `json!` takes values, not blocks.
        let unsaved_next = if unsaved_dexes.is_empty() {
            String::new()
        } else {
            let names = crate::perp_markets::dex_names(&unsaved_dexes).await;
            crate::perp_markets::unsaved_dexes_next(names.as_deref())
        };
        let makinax_only = {
            let x = crate::compose::makinax_only_keys(&doc, &integrations_dir);
            if x.is_empty() {
                serde_json::json!(null)
            } else {
                serde_json::json!(x)
            }
        };
        // The owner-target consent section: the leaves THIS composition
        // carries (from the caliber just stored — the same record policy
        // reads), each with the governing cap beside it. Null when none.
        let review = self.owner_target_review(&machine);
        let mut approval = crate::compose::approval_scope(
            &existing_doc.positions,
            &doc.positions,
            // Names from pinned manifests only.
            &super::perp_tools::perp_leverage::pinned_names(
                &installed,
                &settings.packages.trusted_curators,
            ),
        );
        if let Ok(scope) = approval.as_mut() {
            self.note_perp_leverage(scope, &installed, &machine);
            crate::packages::activation_steps::annotate_scope(
                scope,
                &step_declared,
                &existing_doc.positions,
                &doc.positions,
            );
        }
        let response = Self::stamped(
            &serde_json::json!({
                "checkout_review": checkout_review,
                "tx_builder_json": tx_builder_json,
                "reviewed_batch": reviewed_batch,
                "safe_nonce": safe_nonce,
                "review": review,
                // What approving this root allows, from the composition
                // itself; never a partial list shown as complete.
                "approval_scope": approval.as_ref().map_or_else(|_| serde_json::json!([]), |s| serde_json::json!(s)),
                "approval_scope_note": approval.as_ref().err(),
                // The package steps this root carries, in their signed words.
                "activation_steps": crate::packages::activation_steps::composed_steps(&step_declared, &existing_doc.positions, &doc.positions),
                // What was composed and why that set: defaulting to every installed package
                // is reported, never silent.
                "package_selection": super::package_selection_text(selection_source),
                "installation": installing,
                "calls": call_summary,
                "sim": sim,
                "operability": operability,
                "omitted_or_coordination": setup_notes,
                // The same omissions, structured, so a consumer can act on them.
                // `omitted_or_coordination` is prose for a person; this is the joinable
                // record the fork refusals correlate against by address.
                "requirements_dropped": dropped_reqs,
                "mandate": {
                    "recommended": installed
                        .iter()
                        .filter(|p| doc.positions.iter().any(|pos| pos.source == format!("package:{}", p.package_id)))
                        .filter_map(|p| p.manifest.recommended_mandate.as_ref().map(|rm| serde_json::json!({
                            "package_id": p.package_id, "basis": rm.basis, "values": rm.values,
                        })))
                        .collect::<Vec<_>>(),
                    "note": if requires_mandate {
                        "the mandate is the risk boundary and is ALWAYS human-reviewed — propose_global_mandate (five-question `profile`, or full `answers` to customize); the owner signs deliberately, never auto-adopted. A fleet with NO active mandate needs one before these paid venue positions can operate."
                    } else {
                        "corridor ops (approve/transfer/swap) do not require a mandate. propose_global_mandate only when composing paid yield/borrow positions."
                    },
                },
                "root_diff": {
                    "added": summary.added,
                    "removed": summary.removed,
                    "deduped": summary.deduped,
                    "shared_sources": summary.shared_sources,
                    // Positions declared with only a different label.
                    "relabeled": summary.relabeled,
                    "kept_unchanged": if proof.changed.is_empty() {
                        format!("your {} existing position(s) are UNCHANGED under the new root (byte-identical instruction entries)", proof.unchanged.len())
                    } else {
                        format!("{} kept position(s) CHANGED (accepted deliberately): {:?}", proof.changed.len(), proof.changed)
                    },
                    "old_root": old_root,
                    "new_root": new_root,
                    // The per-position lists a package update's
                    // diff is built from.
                    "kept": summary.kept,
                    "changed": proof.changed.iter().map(|(position_id, what)| {
                        serde_json::json!({"position_id": position_id, "what": what})
                    }).collect::<Vec<_>>(),
                    "previous_sources": existing_doc
                        .positions
                        .iter()
                        .map(|p| (p.position_id.clone(), p.sources().map(str::to_owned).collect::<Vec<_>>()))
                        .collect::<std::collections::BTreeMap<_, _>>(),
                },
                // Which ops came from the makinaX-only family: a fact about the op that a
                // subscriber must be able to see without opening the source repo. Null when
                // there are none, so a field that appears means something.
                "makinax_only_instructions": makinax_only,
                "reproducibility": {
                    // The source belongs here beside the ref: two reviewed catalogs are two
                    // different trees, so a sha alone does not identify what was composed.
                    "integrations_source": crate::compose::configured_source(&settings),
                    "integrations_ref": integrations_ref,
                    "transpiler_rev": crate::compose::transpile::TRANSPILER_REV,
                    // The values bound into this batch.
                    "gas_top_up_user_confirmation": gas_confirmation.as_ref().map(|(v, _)| v),
                "perp_market_user_confirmation": perp_draft,
                "erc20_user_confirmation": settings_snapshot.as_ref().and_then(|s| s.entries.iter().find(|e| e.kind == crate::settings_consent::Kind::TokenTransfers)).map(|e| &e.values),
                "rootfile_file": rootfile_path.display().to_string(),
                    "caliber_file": crate::compose::caliber_path(&state_dir, &machine).display().to_string(),
                },
                // Exits this composition accepted by READING the verb's name, because no
                // governing manifest declared a direction for it. Reported, not hidden: the
                // name rule is a bridge to curator-declared `directions`.
                "exits_recognized_by_name": if undeclared_exits.is_empty() {
                    serde_json::json!(null)
                } else {
                    serde_json::json!({
                        "positions": undeclared_exits,
                        "note": "these positions compose because their exit instruction NAMES an exit (withdraw/redeem/repay), not because a curator declared it. Ask the named curator to publish a `directions` map — a declaration outranks the name and is the only thing that survives a verb being renamed.",
                    })
                },
                "funds_note": crate::compose::FUNDS_NEVER_MOVE_COMPOSE,
                // The settings the owner approves by signing this batch.
                "settings_review": self.settings_review_for(&machine, &reviewed_batch, settings_snapshot.as_ref()),
                // An update to a Safe that already has permissions goes through THIS reviewed
                // batch and finalize_root_update, never the first-setup path.
                "next": super::settings_review::next_with_relay(crate::onboard::root_update::compose_next(installing, requires_mandate, mandate_state, queue), settings_snapshot.as_ref()) + &unsaved_next,
                "mandate_note": next_note,
            }),
            &machine,
            machine_source,
        );
        #[cfg(feature = "write")]
        if let Some((_, operator, names)) = declined_removal {
            self.record_signer_removal(
                &machine,
                &cfg,
                operator,
                names,
                new_root
                    .parse()
                    .map_err(|_| McpError::internal_error("composed root unreadable", None))?,
            )?;
        }
        #[cfg(feature = "write")]
        self.save_reviewed_setup_artifact(&machine, &response)?;
        Ok(CallToolResult::success(vec![Content::text(response)]))
    }
}

/// Plain-words name of a kept position: its description and the package it comes
/// from, or its id when the caliber has no description for it.
fn changed_position_name(
    position_id: &str,
    positions: &[crate::compose::CaliberPosition],
) -> String {
    let package = |p: &crate::compose::CaliberPosition| {
        p.source
            .trim()
            .strip_prefix("package:")
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    };
    match positions.iter().find(|p| p.position_id == position_id) {
        Some(p) if !p.description.trim().is_empty() && package(p).is_some() => {
            format!(
                "{} ({})",
                p.description.trim(),
                package(p).unwrap_or_default()
            )
        }
        Some(p) if !p.description.trim().is_empty() => p.description.trim().to_string(),
        _ => position_id.to_string(),
    }
}

/// compose_root's refusal when an update would change positions the Safe already has:
/// names each one in plain words and the exact argument that accepts the change.
fn changed_position_names(
    changed: &[(String, String)],
    positions: &[crate::compose::CaliberPosition],
) -> String {
    changed
        .iter()
        .map(|(id, _)| changed_position_name(id, positions))
        .collect::<Vec<_>>()
        .join(", ")
}

fn changed_positions_refusal(
    changed: &[(String, String)],
    positions: &[crate::compose::CaliberPosition],
) -> String {
    let names = changed_position_names(changed, positions);
    format!(
        "BLOCKED: This update changes {} position(s) you already have: {names}. Existing positions never change without a deliberate choice. Ask the user whether to apply these changes. If they choose Apply, call compose_root again with the same arguments plus accept_changed_existing=true; the owner still reviews and signs the update. If they choose to keep their positions, leave the update out. Details: {}",
        changed.len(),
        serde_json::to_string(changed).unwrap_or_default()
    )
}

/// The refusal's typed data: the changed positions (checkout parses these) and the
/// owner's question as a real choice, with the argument each option passes.
fn changed_positions_data(
    changed: &[(String, String)],
    positions: &[crate::compose::CaliberPosition],
) -> serde_json::Value {
    let names = changed_position_names(changed, positions);
    serde_json::json!({
        "code": "positions_changed",
        "changed": changed.iter().map(|(position_id, what)| {
            serde_json::json!({"position_id": position_id, "what": what})
        }).collect::<Vec<_>>(),
        "question": format!("This update changes positions you already have: {names}. Apply the changes?"),
        "options": [
            {"label": "Apply the changes", "pass": {"accept_changed_existing": true}},
            {"label": "Keep my positions as they are", "effect": "leave this update out; nothing changes"},
        ],
    })
}

#[cfg(test)]
mod changed_positions_refusal_tests {
    use super::*;

    fn position(id: &str, description: &str, source: &str) -> crate::compose::CaliberPosition {
        crate::compose::CaliberPosition {
            position_id: id.into(),
            group_id: String::new(),
            description: description.into(),
            instruction_key: String::new(),
            vars: Default::default(),
            position_tokens: vec![],
            tags: vec![],
            source: source.into(),
            also_from: vec![],
        }
    }

    #[test]
    fn refusal_names_changed_positions_and_the_argument() {
        let positions = vec![
            position(
                "7",
                "Supply USDC to the lending market",
                "package:lending-pkg",
            ),
            position("8", "Swap on the DEX", "existing"),
            position("9", "", ""),
        ];
        let changed = vec![
            ("7".to_string(), "instruction differs".to_string()),
            ("8".to_string(), "instruction differs".to_string()),
            ("9".to_string(), "instruction differs".to_string()),
        ];
        let msg = changed_positions_refusal(&changed, &positions);
        assert!(msg.contains("changes 3 position(s) you already have: Supply USDC to the lending market (lending-pkg), Swap on the DEX, 9."), "{msg}");
        assert!(msg.contains("accept_changed_existing=true"), "{msg}");
        assert!(
            msg.contains("Ask the user whether to apply these changes. If they choose Apply"),
            "{msg}"
        );
        assert!(
            msg.contains("the owner still reviews and signs the update"),
            "{msg}"
        );
        assert!(msg.contains("instruction differs"), "{msg}");
    }

    #[test]
    fn refusal_data_asks_a_real_choice_and_keeps_the_changed_list() {
        let positions = vec![position(
            "7",
            "Supply USDC to the lending market",
            "package:lending-pkg",
        )];
        let changed = vec![("7".to_string(), "instruction differs".to_string())];
        let data = changed_positions_data(&changed, &positions);
        assert_eq!(data["code"], "positions_changed");
        assert_eq!(data["changed"][0]["position_id"], "7");
        assert_eq!(
            data["question"],
            "This update changes positions you already have: Supply USDC to the lending market (lending-pkg). Apply the changes?"
        );
        assert_eq!(data["options"][0]["pass"]["accept_changed_existing"], true);
        assert_eq!(data["options"][1]["label"], "Keep my positions as they are");
        assert!(data["options"][1].get("pass").is_none());
        // Checkout still reads the changed list from it.
        #[cfg(feature = "write")]
        {
            let e = McpError::invalid_params("x", Some(data));
            assert_eq!(
                super::super::checkout_package_change::changed_in(&e),
                Some(changed)
            );
        }
    }
}

#[cfg(test)]
mod rootfile_lookup_tests {
    use super::*;

    /// The refusal names the active rootfile when Orbit wrote it. Naming it is only
    /// useful if the name is the RIGHT one, so this pins the match, the miss, and the one
    /// file that must never be named however well its root matches.
    #[tokio::test]
    async fn the_named_file_is_the_one_whose_root_matches_and_never_a_rejected_draft() {
        let dir = tempfile::tempdir().unwrap();
        let calibers = dir.path().join("calibers");
        std::fs::create_dir_all(&calibers).unwrap();
        let body = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/base_rootfile.toml"
        ))
        .unwrap();
        let mine = calibers.join("demo-100.rootfile.toml");
        std::fs::write(&mine, &body).unwrap();
        // Another Safe's file, byte-identical, so only the name distinguishes it.
        std::fs::write(calibers.join("other-100.rootfile.toml"), &body).unwrap();

        let root = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(mine.clone()),
        )
        .await
        .expect("the fixture loads")
        .root();

        assert_eq!(
            rootfile_with_root(dir.path(), "demo", root)
                .await
                .as_deref(),
            Some(mine.as_path()),
            "the file whose computed root matches is the one named"
        );
        assert_eq!(
            rootfile_with_root(dir.path(), "demo", alloy::primitives::B256::repeat_byte(7)).await,
            None,
            "a root Orbit never composed must name no file at all"
        );
        assert_eq!(
            rootfile_with_root(dir.path(), "absent", root).await,
            None,
            "another Safe's rootfile is not this Safe's"
        );

        // A REJECTED draft carries the root of a composition that failed its proof. The
        // loader refuses that name, and this must never route someone to it.
        std::fs::remove_file(&mine).unwrap();
        std::fs::write(calibers.join("demo-101.rejected.toml"), &body).unwrap();
        assert_eq!(
            rootfile_with_root(dir.path(), "demo", root).await,
            None,
            "a rejected draft is never the file to point at"
        );
    }
}

#[cfg(test)]
mod selection_scope_tests {
    use super::*;
    use crate::onboard::setup_plan::{ProposalTransport, SetupPlan};
    fn plan(ids: &[&str]) -> SetupPlan {
        SetupPlan {
            package_ids: ids.iter().map(|s| (*s).into()).collect(),
            proposal_transport: ProposalTransport::OwnerExport,
        }
    }
    fn requested(ids: &[&str]) -> Vec<super::super::ComposeAddPackage> {
        ids.iter()
            .map(|id| super::super::ComposeAddPackage {
                package_id: (*id).into(),
                position_ids: None,
            })
            .collect()
    }
    #[test]
    fn owner_export_selection_survives_handoff_and_reaches_composition() {
        use crate::onboard::{
            quick_setup::{QuickSetupState, Receipt, Store},
            setup_plan,
        };
        let dir = tempfile::tempdir().unwrap();
        let ids = ["dialectic/starter-kit", "dialectic/gas-top-up"];
        let mut original = plan(&ids);
        original.proposal_transport = ProposalTransport::SafeService;
        setup_plan::record(dir.path(), "mainnet", &original).unwrap();
        setup_plan::mark_selection_recorded(dir.path(), "mainnet").unwrap();
        let pending = crate::onboard::setup_plan::pending_marker_path(dir.path(), "mainnet-safe");
        crate::perms::write_private(&pending, &serde_json::to_vec(&original).unwrap()).unwrap();
        let switched =
            setup_plan::use_owner_export_with_selection(dir.path(), "mainnet", "mainnet-safe")
                .unwrap();
        validate_setup_composition_scope(
            &switched,
            Some(&std::fs::read(&pending).unwrap()),
            &requested(&ids),
        )
        .unwrap();
        crate::perms::write_private(&pending, &serde_json::to_vec(&original).unwrap()).unwrap();
        // Reproduce a transport-only stale marker, then repair through the same
        // explicit transport action, without package reselection.
        setup_plan::use_owner_export_before_review(dir.path(), "mainnet").unwrap();
        let receipt = Receipt {
            state: QuickSetupState::OwnershipTransferred,
            chain: "mainnet".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        let store = Store::new(dir.path().join("quick-setup"));
        store.put(&receipt).unwrap();
        let fixed =
            setup_plan::use_owner_export_with_selection(dir.path(), "mainnet", "mainnet-safe")
                .unwrap();
        assert_eq!(fixed.package_ids, original.package_ids);
        let bytes = std::fs::read(&pending).unwrap();
        validate_setup_composition_scope(&fixed, Some(&bytes), &requested(&ids)).unwrap();
        assert_eq!(
            store
                .get("mainnet", QuickSetupState::OwnershipTransferred)
                .unwrap(),
            Some(receipt)
        );
        assert_eq!(
            setup_plan::use_owner_export_with_selection(dir.path(), "mainnet", "mainnet-safe")
                .unwrap(),
            fixed
        );
        assert_eq!(std::fs::read(&pending).unwrap(), bytes);
        assert!(
            validate_setup_composition_scope(&fixed, Some(&bytes), &requested(&[ids[0]])).is_err()
        );
        // A genuinely different selection must neither be overwritten nor
        // treated as a transport-only transition.
        let different = serde_json::to_vec(&plan(&[ids[0]])).unwrap();
        crate::perms::write_private(&pending, &different).unwrap();
        assert!(
            setup_plan::use_owner_export_with_selection(dir.path(), "mainnet", "mainnet-safe")
                .is_err()
        );
        assert_eq!(std::fs::read(&pending).unwrap(), different);
        assert_eq!(
            setup_plan::load(dir.path(), "mainnet").unwrap(),
            Some(fixed)
        );
        crate::perms::write_private(&pending, b"invalid").unwrap();
        assert!(
            setup_plan::use_owner_export_with_selection(dir.path(), "mainnet", "mainnet-safe")
                .is_err()
        );
        assert_eq!(std::fs::read(&pending).unwrap(), b"invalid");
    }

    #[test]
    fn pending_scope_must_match_plan_and_full_composition() {
        let a = plan(&["starter", "payment", "gas"]);
        let b = plan(&["starter", "payment"]);
        let marker_a = serde_json::to_vec(&a).unwrap();
        let marker_b = serde_json::to_vec(&b).unwrap();
        assert!(
            validate_setup_composition_scope(
                &b,
                Some(&marker_a),
                &requested(&["starter", "payment"])
            )
            .is_err()
        );
        assert!(
            validate_setup_composition_scope(
                &b,
                Some(&marker_b),
                &requested(&["starter", "payment", "gas"])
            )
            .is_err()
        );
        assert!(
            validate_setup_composition_scope(
                &a,
                Some(&marker_a),
                &requested(&["payment", "gas", "starter"])
            )
            .is_ok()
        );
        assert!(
            validate_setup_composition_scope(&a, None, &requested(&["starter", "payment"]))
                .is_err()
        );
        let mut subset = requested(&["starter", "payment", "gas"]);
        subset[2].position_ids = Some(vec!["1".into()]);
        assert!(validate_setup_composition_scope(&a, Some(&marker_a), &subset).is_err());
        assert!(
            validate_setup_composition_scope(
                &a,
                Some(b"broken"),
                &requested(&["starter", "payment", "gas"])
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod removal_tests {
    use super::unapplied_removal;
    use crate::compose::{CaliberDoc, CaliberPosition};

    fn doc(ids: &[(&str, &str)]) -> CaliberDoc {
        CaliberDoc {
            chain_id: 8453,
            caliber_address: "0x01".into(),
            positions: ids
                .iter()
                .map(|(id, source)| CaliberPosition {
                    position_id: (*id).into(),
                    group_id: String::new(),
                    description: String::new(),
                    instruction_key: String::new(),
                    vars: Default::default(),
                    position_tokens: vec![],
                    tags: vec![],
                    source: (*source).into(),
                    also_from: Vec::new(),
                })
                .collect(),
            package_config: Default::default(),
        }
    }

    /// A removal is applied or refused, never silently ignored.
    #[test]
    fn a_removal_is_applied_or_refused() {
        let existing = doc(&[("1001", "existing"), ("1002", "package:dialectic/core")]);
        let ask = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect();
        // Applied: gone from the composition.
        assert_eq!(
            unapplied_removal(&ask(&["1002"]), &existing, &doc(&[("1001", "existing")])),
            None
        );
        // Re-added by an installed package: refused, naming it.
        let e = unapplied_removal(&ask(&["1002"]), &existing, &existing).unwrap();
        assert!(
            e.contains("1002") && e.contains("package:dialectic/core"),
            "{e}"
        );
        // Unknown id: refused.
        let e = unapplied_removal(&ask(&["9999"]), &existing, &existing).unwrap();
        assert!(e.contains("9999"), "{e}");
        assert_eq!(unapplied_removal(&ask(&[]), &existing, &existing), None);
    }
}

#[cfg(test)]
mod guardian_note_tests {
    use super::drop_false_guardian_note;
    use crate::setup::{
        CheckStatus,
        requirements::{Requirement, tests_support::demo_settings},
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn plan(
        reqs: Vec<Requirement>,
        cfg: &crate::settings::MachineConfig,
    ) -> crate::onboard::setup_batch::PlannedCalls {
        let pairs: Vec<_> = reqs.into_iter().map(|r| (r, CheckStatus::Ok)).collect();
        crate::onboard::plan_calls(
            "demo",
            cfg,
            Some(true),
            None,
            None,
            &pairs,
            &BTreeSet::new(),
            false,
            &[],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &crate::chain::module_factory::CreationRoute::Free,
            &crate::onboard::setup_batch::ModulePrediction::NotRead,
        )
    }

    /// A guardian the resolver knows (a guardian keystore) is never reported
    /// as unconfigured, and is never added either (a guardian the owner
    /// removed stays removed); an unresolvable one is still noted.
    #[test]
    fn a_known_guardian_is_not_reported_missing_nor_re_added() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = demo_settings(false);
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.machines.get_mut("demo").unwrap().guardian_address = None;
        let cfg = settings.machines["demo"].clone();

        let mut unknown = plan(Vec::new(), &cfg);
        drop_false_guardian_note(&mut unknown, &cfg, &settings);
        assert!(
            unknown
                .notes
                .iter()
                .any(|n| n.contains("addGuardian OMITTED"))
        );

        std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
        std::fs::write(
            dir.path().join("keystore/guardian.json"),
            r#"{"address":"28c6c06298d514db089934071355e5743bf21d60"}"#,
        )
        .unwrap();
        let mut known = plan(Vec::new(), &cfg);
        drop_false_guardian_note(&mut known, &cfg, &settings);
        assert!(
            !known
                .notes
                .iter()
                .any(|n| n.contains("addGuardian OMITTED")),
            "false guardian warning"
        );
        assert!(
            known
                .dropped
                .iter()
                .all(|d| d.label != "guardian_authorized")
        );
        assert!(
            known
                .calls
                .iter()
                .all(|c| !format!("{c:?}").contains("addGuardian")),
            "a configuration batch never adds a guardian"
        );
    }
}

#[cfg(test)]
mod checkout_effect_tests {
    use super::*;
    use crate::{
        owner_tx::OwnerCall,
        packages::registry::InstalledPackage,
        setup::{
            CheckStatus,
            requirements::{self, Requirement},
        },
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn starter() -> InstalledPackage {
        // New exact18 public get_package capture, already verified by its
        // producer. This tests its actual requirements, not re-signing the
        // normalized public response as an original raw manifest.
        let response: serde_json::Value = serde_json::from_str(include_str!(
            "../owner/web/src/console/fixtures/starter-kit-details18.json"
        ))
        .unwrap();
        let manifest: crate::packages::PackageManifest =
            serde_json::from_value(response["manifest"].clone()).unwrap();
        assert!(manifest.chain_section(8453).unwrap().positions.is_empty());
        InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 1,
            api_key: None,
            content_hash: None,
            signed_manifest: None,
            manifest,
        }
    }
    fn selection(selected: bool) -> Vec<super::super::ComposeAddPackage> {
        if selected {
            vec![super::super::ComposeAddPackage {
                package_id: crate::onboard::corridor::STARTER_KIT.into(),
                position_ids: None,
            }]
        } else {
            vec![]
        }
    }
    fn final_calls(
        cfg: &crate::settings::MachineConfig,
        generic: &[Requirement],
        effects: &[InstalledPackage],
        tokens: &BTreeSet<alloy::primitives::Address>,
        installed_state: bool,
    ) -> Vec<OwnerCall> {
        let mut pairs: Vec<_> = generic
            .iter()
            .cloned()
            .map(|r| (r, CheckStatus::Ok))
            .collect();
        pairs.extend(
            requirements::derive_declared(
                8453,
                effects,
                Some(tokens),
                &crate::bridges::selection::BridgeScope::Published,
            )
            .into_iter()
            .map(|r| {
                (
                    r,
                    if installed_state {
                        CheckStatus::Ok
                    } else {
                        CheckStatus::Missing
                    },
                )
            }),
        );
        crate::onboard::plan_calls(
            "demo",
            cfg,
            Some(true),
            None,
            None,
            &pairs,
            &BTreeSet::new(),
            false,
            &crate::packages::suggested_loss_caps(
                effects,
                8453,
                &crate::bridges::selection::BridgeScope::Published,
            ),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &crate::chain::module_factory::CreationRoute::Free,
            &crate::onboard::setup_batch::ModulePrediction::NotRead,
        )
        .calls
    }
    /// A COMPOSE batch carries the Safe-health `setFallbackHandler` fix only when a
    /// selected package declares `async_actions` on this chain (and passes its
    /// consistency rule); the onboarding batch offers it unconditionally.
    #[tokio::test]
    async fn compose_offers_the_fallback_handler_fix_only_for_declared_async_exits() {
        use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
        let settings = requirements::tests_support::demo_settings(false);
        let cfg = &settings.machines["demo"];
        let lib = requirements::tests_support::base_lib().await;
        let plan_with = |effects: &[InstalledPackage]| {
            let mut reqs = requirements::derive("demo", cfg, &lib, &settings, None);
            assert!(reqs.contains(&Requirement::FallbackHandlerSet));
            scope_safe_health_to_async_exits(&mut reqs, effects, 8453);
            let pairs: Vec<_> = reqs
                .into_iter()
                .map(|r| {
                    let s = if matches!(r, Requirement::FallbackHandlerSet) {
                        CheckStatus::Missing
                    } else {
                        CheckStatus::Ok
                    };
                    (r, s)
                })
                .collect();
            crate::onboard::plan_calls(
                "demo",
                cfg,
                Some(true),
                None,
                None,
                &pairs,
                &BTreeSet::new(),
                false,
                &[],
                &BTreeMap::new(),
                &BTreeMap::new(),
                &crate::chain::module_factory::CreationRoute::Free,
                &crate::onboard::setup_batch::ModulePrediction::NotRead,
            )
            .calls
            .iter()
            .any(|c| c.sig == "setFallbackHandler(address)")
        };
        let declaring = |consistent: bool| {
            let mut v = demo_manifest("dialectic/made-up", None);
            v["chains"]["8453"]["positions"][0]["instructionKey"] =
                serde_json::json!("made-up-key");
            v["async_actions"] = serde_json::json!({ "made-up-key": [{
                "request": ["ask_out"], "collect": "take_out" }] });
            if consistent {
                v["directions"] = serde_json::json!({ "take_out": "decrease" });
            }
            sign_manifest(&mut v, VECTORS_KEY);
            InstalledPackage {
                package_id: "dialectic/made-up".into(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: serde_json::from_value(v).unwrap(),
                content_hash: None,
                signed_manifest: None,
            }
        };
        assert!(!plan_with(&[]), "no package selected: no Safe-health call");
        assert!(
            !plan_with(&[starter()]),
            "no selected package declares async exits: no Safe-health call"
        );
        assert!(
            !plan_with(&[declaring(false)]),
            "a self-inconsistent declaration does not count"
        );
        assert!(
            plan_with(&[starter(), declaring(true)]),
            "a selected package declares async exits on this chain: the fix is offered"
        );
        assert!(
            !crate::packages::async_actions::declares_async_exits(&[declaring(true)], 1),
            "declared on Base, not on Ethereum"
        );
    }

    #[tokio::test]
    async fn removing_real_content_only_starter_removes_its_new_final_plan_effects() {
        let installed = vec![starter()];
        let settings = requirements::tests_support::demo_settings(false);
        let cfg = &settings.machines["demo"];
        let lib = requirements::tests_support::base_lib().await;
        let generic = requirements::derive("demo", cfg, &lib, &settings, None);
        let tokens = crate::instructions::feed_required_tokens(lib.iter());
        assert!(
            generic
                .iter()
                .any(|r| matches!(r, Requirement::FeedRoute { .. })),
            "kept live-root dependencies remain checked"
        );
        let selected = composition_effect_packages(&installed, &selection(true), true);
        let calls = final_calls(cfg, &generic, &selected, &tokens, false);
        assert!(
            calls
                .iter()
                .any(|call| call.sig.starts_with("setFeedRoute(")),
            "real Starter feed setters are planned when selected"
        );
        assert!(
            calls
                .iter()
                .any(|call| call.sig.starts_with("setSwapperTargets("))
        );
        assert!(
            !crate::packages::suggested_loss_caps(
                &selected,
                8453,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
        let removed = composition_effect_packages(&installed, &selection(false), true);
        assert!(removed.is_empty());
        assert!(
            crate::packages::suggested_loss_caps(
                &removed,
                8453,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
        assert!(
            final_calls(cfg, &generic, &removed, &tokens, false).is_empty(),
            "removed package cannot leak setters into another root checkout"
        );
        assert_eq!(installed.len(), 1, "removal is not uninstall");
        let readded = composition_effect_packages(&installed, &selection(true), true);
        assert_eq!(
            serde_json::to_value(final_calls(cfg, &generic, &readded, &tokens, false)).unwrap(),
            serde_json::to_value(&calls).unwrap()
        );
        assert!(
            final_calls(cfg, &generic, &readded, &tokens, true).is_empty(),
            "already-applied shared configuration is idempotent"
        );
        assert_eq!(
            composition_effect_packages(&installed, &[], false).len(),
            1,
            "ordinary non-checkout composition keeps its existing contract"
        );
    }
    /// HIP3-DESIGN §4: an owner who takes the HIP-3 package moves the live root's reviewed
    /// Hyperliquid ref (helper-built cash) to the new reviewed ref (encoder-built cash) in one
    /// approved root. Any other move of a retained source still refuses.
    #[test]
    fn a_retained_reviewed_hyperliquid_ref_may_move_to_the_selected_reviewed_ref() {
        let default = crate::compose::default_source();
        let revision = crate::compose::REVIEWED_INTEGRATIONS_REF;
        let old = crate::perp_markets::SPOT_BUY_SOURCES[0];
        let new = crate::perp_markets::DEX_MARGIN_SOURCES[0];
        let mut perps = starter();
        perps.package_id = crate::perp_markets::PACKAGE.into();
        perps.manifest.package_id = crate::perp_markets::PACKAGE.into();
        perps.manifest.metadata.integrations_ref = Some(new.into());
        let installed = vec![perps];
        let pick = vec![super::super::ComposeAddPackage {
            package_id: crate::perp_markets::PACKAGE.into(),
            position_ids: None,
        }];
        let selected = composition_effect_packages(&installed, &pick, true);
        assert_eq!(selected.len(), 1);
        let retained = format!("{default}@{revision}+{old}");
        let sources = composition_sources(&selected, &default, revision, Some(&retained)).unwrap();
        let (source, sha) = new.split_once('@').unwrap();
        assert_eq!(sources[source], sha, "the selected reviewed ref wins");
        // An unreviewed retained ref of the same source still refuses.
        let unreviewed = format!(
            "{default}@{revision}+Meph1587/hypercore-integrations@{}",
            "c".repeat(40)
        );
        assert!(composition_sources(&selected, &default, revision, Some(&unreviewed)).is_err());
    }

    /// The reviewed Hyperliquid repository has a new name. Every reviewed ref under the old name
    /// moves to a package published under the new one, and the new root records only the new name.
    /// Nothing moves back, and an unreviewed ref on either side refuses.
    #[test]
    fn a_retained_hyperliquid_source_moves_to_its_new_name_and_never_back() {
        let default = crate::compose::default_source();
        let revision = crate::compose::REVIEWED_INTEGRATIONS_REF;
        let (old_name, new_name) = crate::perp_markets::MOVED_SOURCE;
        let new = crate::perp_markets::SIGNER_STEP_SOURCES[0];
        let new_sha = new
            .strip_prefix(new_name)
            .unwrap()
            .strip_prefix('@')
            .unwrap();
        let with_source = |source: String| {
            let mut perps = starter();
            perps.package_id = crate::perp_markets::PACKAGE.into();
            perps.manifest.package_id = crate::perp_markets::PACKAGE.into();
            perps.manifest.metadata.integrations_ref = Some(source);
            vec![perps]
        };
        let retained = |source: &str| format!("{default}@{revision}+{source}");
        let moved = with_source(new.into());
        let old_refs: Vec<&str> = crate::perp_markets::REVIEWED_SOURCES
            .into_iter()
            .chain(crate::perp_markets::SPOT_SALE_SOURCES)
            .chain(crate::perp_markets::DEX_MARGIN_SOURCES)
            .filter(|s| s.starts_with(old_name))
            .collect();
        assert_eq!(old_refs.len(), 6);
        for old in old_refs {
            let sources =
                composition_sources(&moved, &default, revision, Some(&retained(old))).unwrap();
            assert_eq!(
                sources,
                BTreeMap::from([
                    (default.clone(), revision.to_string()),
                    (new_name.to_string(), new_sha.to_string()),
                ]),
                "{old}"
            );
        }
        // An unreviewed ref, kept or selected.
        let unreviewed = "c".repeat(40);
        for (selected, kept) in [
            (moved.clone(), format!("{old_name}@{unreviewed}")),
            (
                with_source(format!("{new_name}@{unreviewed}")),
                crate::perp_markets::DEX_MARGIN_SOURCES[0].to_string(),
            ),
        ] {
            assert!(
                composition_sources(&selected, &default, revision, Some(&retained(&kept))).is_err(),
                "{kept}"
            );
        }
        // Back to the old name.
        let back = with_source(crate::perp_markets::DEX_MARGIN_SOURCES[0].into());
        let err = composition_sources(&back, &default, revision, Some(&retained(new))).unwrap_err();
        assert!(err.contains("cannot move back"), "{err}");
        // With nothing selected, a kept root stays on the name it was composed under.
        let kept = composition_sources(
            &[],
            &default,
            revision,
            Some(&retained(crate::perp_markets::DEX_MARGIN_SOURCES[0])),
        )
        .unwrap();
        assert!(kept.contains_key(old_name) && !kept.contains_key(new_name));
    }

    #[test]
    fn removed_incompatible_source_does_not_block_selected_or_retained_sources() {
        let default = crate::compose::default_source();
        let revision = crate::compose::REVIEWED_INTEGRATIONS_REF;
        let mut removed_update = starter();
        removed_update.manifest.metadata.integrations_ref =
            Some(format!("{default}@{}", "f".repeat(40)));
        let installed = vec![removed_update];
        let retained = format!(
            "{default}@{revision}+MakinaHQ/makina-test-integrations@{}",
            "a".repeat(40)
        );
        let effects = composition_effect_packages(&installed, &[], true);
        let sources = composition_sources(&effects, &default, revision, Some(&retained)).unwrap();
        assert_eq!(sources[&default], revision);
        assert_eq!(sources["MakinaHQ/makina-test-integrations"], "a".repeat(40));
        assert_eq!(sources.len(), 2, "shared retained dependency stays pinned");
        let selected = composition_effect_packages(&installed, &selection(true), true);
        assert!(
            composition_sources(&selected, &default, revision, Some(&retained)).is_err(),
            "selected incompatible version must still refuse"
        );
        assert!(
            composition_sources(
                &effects,
                &default,
                revision,
                Some(&format!("{default}@{}", "b".repeat(40)))
            )
            .is_err(),
            "kept root source migration cannot happen silently"
        );
        assert!(composition_sources(&effects, &default, revision, Some("unknown")).is_err());
        assert!(
            composition_sources(
                &effects,
                &default,
                revision,
                Some(&format!("Unreviewed/repo@{}", "a".repeat(40)))
            )
            .is_err()
        );
        assert_eq!(
            composition_sources(&effects, &default, revision, Some(revision)).unwrap()[&default],
            revision,
            "legacy bare immutable pin remains supported"
        );
    }

    #[test]
    fn removed_update_cannot_replace_the_preserved_live_root_package_config() {
        let mut updated = starter();
        updated.version = "unselected-update-fixture".into();
        updated
            .manifest
            .chains
            .get_mut("8453")
            .unwrap()
            .config
            .insert(
                "shared_helper".into(),
                "0x2222222222222222222222222222222222222222".into(),
            );
        let existing = crate::compose::CaliberDoc {
            chain_id: 8453,
            caliber_address: "0x1111111111111111111111111111111111111111".into(),
            positions: vec![],
            package_config: BTreeMap::from([(
                "shared_helper".into(),
                "0x1111111111111111111111111111111111111111".into(),
            )]),
        };
        let removed = composition_effect_packages(&[updated.clone()], &[], true);
        assert_eq!(
            composition_package_config(&existing, &removed, 8453, true).unwrap(),
            existing.package_config
        );
        let selected = composition_effect_packages(&[updated], &selection(true), true);
        assert_eq!(
            composition_package_config(&existing, &selected, 8453, true).unwrap()["shared_helper"],
            "0x2222222222222222222222222222222222222222"
        );
        // A selected override still has to pass the production kept-byte proof;
        // this config assembly is not an authorization or successful compile.
    }

    /// Spec §8: a package whose positions price one token,
    /// and which declares routes for others, brings ALL its routes into the
    /// approval that composes it. None is left "missing" after adoption, and
    /// the batch agrees with verify_setup. A made-up package, no protocol.
    #[test]
    fn a_composed_package_brings_every_route_it_declares() {
        let mut v = crate::packages::test_support::demo_manifest("dialectic/made-up", None);
        let unpriced = "0x00000000000000000000000000000000000000c0";
        let mut extra = v["chains"]["8453"]["runtime_requirements"][0].clone();
        extra["check"]["args"][0] = serde_json::json!(unpriced);
        extra["set"]["args"][0] = serde_json::json!(unpriced);
        v["chains"]["8453"]["runtime_requirements"]
            .as_array_mut()
            .unwrap()
            .push(extra);
        v["verification"]["manifest_sig"] = serde_json::json!("");
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        let pkg = InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 1,
            api_key: None,
            content_hash: None,
            signed_manifest: None,
            manifest,
        };
        let usdc: alloy::primitives::Address = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
            .parse()
            .unwrap();
        let routes = |chain_id| -> BTreeSet<alloy::primitives::Address> {
            composition_declared(
                chain_id,
                std::slice::from_ref(&pkg),
                BTreeSet::from([usdc]),
                &crate::bridges::selection::BridgeScope::Published,
            )
            .iter()
            .filter_map(|r| match r {
                Requirement::Declared { req, .. } => requirements::feed_route_target(req),
                _ => None,
            })
            .collect()
        };
        assert_eq!(
            routes(8453),
            BTreeSet::from([usdc, unpriced.parse().unwrap()]),
            "every route the package declares, not only the ones the root prices"
        );
        assert!(routes(1).is_empty(), "another chain's routes never enter");
    }

    /// One shared scope rule. Onboarding (`onboard_tools.rs`) and finalize
    /// (`finalize_setup/simulation.rs`) both compute their declared-requirement scope as
    /// `intended_tokens(root_tokens, installed, chain_id)` fed straight into
    /// `derive_declared`. `composition_declared` must derive exactly that same set for
    /// the same inputs.
    #[test]
    fn compose_scope_matches_the_onboarding_and_finalize_scope_rule() {
        let mut v = crate::packages::test_support::demo_manifest("dialectic/made-up", None);
        let unpriced = "0x00000000000000000000000000000000000000c0";
        let mut extra = v["chains"]["8453"]["runtime_requirements"][0].clone();
        extra["check"]["args"][0] = serde_json::json!(unpriced);
        extra["set"]["args"][0] = serde_json::json!(unpriced);
        v["chains"]["8453"]["runtime_requirements"]
            .as_array_mut()
            .unwrap()
            .push(extra);
        v["verification"]["manifest_sig"] = serde_json::json!("");
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        let pkg = InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 1,
            api_key: None,
            content_hash: None,
            signed_manifest: None,
            manifest,
        };
        let usdc: alloy::primitives::Address = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
            .parse()
            .unwrap();
        let root_tokens = BTreeSet::from([usdc]);
        let pkgs = std::slice::from_ref(&pkg);
        // Onboarding's and finalize's own two-call pattern, replicated exactly
        // (not re-derived): `intended_tokens` to get the scope, then
        // `derive_declared` with that scope.
        let onboarding_scope = requirements::intended_tokens(
            root_tokens.clone(),
            pkgs,
            8453,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let onboarding_reqs = requirements::derive_declared(
            8453,
            pkgs,
            Some(&onboarding_scope),
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert_eq!(
            composition_declared(
                8453,
                pkgs,
                root_tokens,
                &crate::bridges::selection::BridgeScope::Published
            ),
            onboarding_reqs,
            "compose must derive the identical requirement set onboarding and finalize derive \
             for the same root tokens and packages"
        );
    }

    /// The starter-kit's content-only exception is unchanged: `derive_declared`'s
    /// `content_only` bypass is scope-blind by construction, so this holds for any scope
    /// `composition_declared` computes, proven through the new call path itself.
    #[test]
    fn composing_the_starter_kit_still_brings_every_content_only_route() {
        let pkg = starter();
        let expected: BTreeSet<alloy::primitives::Address> = pkg
            .manifest
            .chain_section(8453)
            .unwrap()
            .runtime_requirements
            .iter()
            .filter_map(requirements::feed_route_target)
            .collect();
        assert!(!expected.is_empty());
        let actual: BTreeSet<alloy::primitives::Address> = composition_declared(
            8453,
            std::slice::from_ref(&pkg),
            BTreeSet::new(),
            &crate::bridges::selection::BridgeScope::Published,
        )
        .iter()
        .filter_map(|r| match r {
            Requirement::Declared { req, .. } => requirements::feed_route_target(req),
            _ => None,
        })
        .collect();
        assert_eq!(
            actual, expected,
            "every content-only feed route survives composition even with an empty root scope"
        );
    }
}

/// A refused integrations union, with a typed cause when two sources
/// define one instruction key differently: the owner page words it from the
/// code, and the agent reads the file and both sources from `collision`.
pub(crate) fn compose_unavailable(e: crate::Error) -> McpError {
    let data = match &e {
        crate::Error::InstructionKeyCollision {
            file,
            first,
            second,
        } => Some(serde_json::json!({
            "code": "instruction_key_collision",
            "collision": { "file": file, "sources": [first, second] },
        })),
        crate::Error::SourceDownload { .. } => Some(serde_json::json!({
            "code": SOURCE_UNREACHABLE,
            "retry": true,
            "owner_words": SOURCE_UNREACHABLE_WORDS,
        })),
        _ => None,
    };
    McpError::invalid_params(
        crate::redact::scrub(&format!("compose unavailable: {e}")),
        data,
    )
}

/// The code of a setup preparation that stopped because a package source couldn't be downloaded.
pub(crate) const SOURCE_UNREACHABLE: &str = "package_source_unreachable";
/// What the person is told then. It names no host and no tool.
pub(crate) const SOURCE_UNREACHABLE_WORDS: &str = "Orbit couldn't download what it needs to \
     prepare your setup. Check your internet connection, then try again. Nothing was changed.";

#[cfg(test)]
mod unchecked_requirements_tests {
    use crate::onboard::PlannedCalls;
    use crate::onboard::setup_batch::{DropReason, DroppedRequirement};

    fn planned(nothing_to_do: bool, dropped: Vec<DroppedRequirement>) -> PlannedCalls {
        PlannedCalls {
            module_refusal: None,
            calls: vec![],
            covered: vec![],
            notes: vec![],
            dropped,
            nothing_to_do,
            aggregator_conflicts: vec![],
            cooldown_choice_needed: false,
            cooldown_unreadable: false,
        }
    }

    fn drop(reason: DropReason) -> DroppedRequirement {
        DroppedRequirement {
            label: "Price route".into(),
            reason,
            code: crate::onboard::setup_batch::drop_code(false, reason),
            detail: "detail".into(),
            remedy: None,
            package_id: None,
            feed_route_target: None,
            owned_by: None,
        }
    }

    /// A requirement whose check the chain didn't
    /// answer, or no proof with nothing to explain it, is never "nothing to
    /// sign" (which the change applies at once): a typed, retryable refusal.
    #[test]
    fn nothing_to_sign_is_only_said_when_it_is_known() {
        assert!(super::unchecked_requirements_refusal(&planned(true, vec![])).is_none());
        assert!(
            super::unchecked_requirements_refusal(&planned(
                false,
                vec![drop(DropReason::NotTheSafeOwners)]
            ))
            .is_none(),
            "a deliberate, disclosed drop keeps its answer"
        );
        for p in [
            planned(false, vec![drop(DropReason::ChainDidNotAnswer)]),
            planned(true, vec![drop(DropReason::ChainDidNotAnswer)]),
            planned(false, vec![]),
        ] {
            let e = super::unchecked_requirements_refusal(&p).expect("refused");
            let data = e.data.unwrap();
            assert_eq!(data["code"], "requirements_unchecked");
            assert_eq!(data["retry"], true);
            assert_eq!(e.message, super::REQUIREMENTS_UNCHECKED);
            assert!(!e.message.contains('_'), "owner words: {}", e.message);
        }
    }
}

#[cfg(test)]
mod compose_unavailable_tests {
    #[test]
    fn an_instruction_key_collision_is_a_typed_cause_naming_the_file_and_both_sources() {
        let e = super::compose_unavailable(crate::Error::InstructionKeyCollision {
            file: "instructions/morpho-market-collateral.yaml".into(),
            first: "MakinaHQ/makina-integrations".into(),
            second: "MakinaHQ/makina-test-integrations".into(),
        });
        let data = e.data.expect("typed cause");
        assert_eq!(data["code"], "instruction_key_collision");
        assert_eq!(
            data["collision"]["file"],
            "instructions/morpho-market-collateral.yaml"
        );
        assert_eq!(
            data["collision"]["sources"],
            serde_json::json!([
                "MakinaHQ/makina-integrations",
                "MakinaHQ/makina-test-integrations"
            ])
        );
        // The agent-facing message is unchanged in substance.
        assert!(
            e.message.contains(
                "instruction key collision: `instructions/morpho-market-collateral.yaml`"
            ),
            "{}",
            e.message
        );
        // Any other refusal carries no cause.
        assert!(
            super::compose_unavailable(crate::Error::Config("x".into()))
                .data
                .is_none()
        );
    }
}

/// Composition for a Safe whose module doesn't exist yet, where
/// it would deliver a signable batch.
pub(crate) fn module_not_created_yet() -> McpError {
    McpError::invalid_params(
        "This Safe's module doesn't exist yet. It's created by your setup approval, so finish \
         setting up this Safe first (the setup batch). Nothing was composed.",
        Some(serde_json::json!({"code": "module_not_created_yet"})),
    )
}

/// Compose refused because a paid package needs a mandate first.
/// Typed so the owner page offers "Set limits", never parses the words.
pub(crate) fn mandate_required(refusal: String) -> McpError {
    McpError::invalid_params(
        refusal,
        Some(serde_json::json!({"code": "mandate_required",
            "use_instead": {"tool": "propose_global_mandate"}})),
    )
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    #[test]
    fn pending_changes_on_a_swap_only_safe_names_the_first_selection() {
        let e = checkout_zero_root_refusal(
            crate::onboard::setup_plan::SetupStage::CompleteWithoutRoot,
            "mainnet",
            None,
        );
        let data = e.data.clone().unwrap();
        assert_eq!(data["code"], "first_selection_through_setup");
        assert_eq!(data["next_action"]["tool"], "select_setup_packages");
        assert_eq!(data["next_action"]["args"]["chain"], "mainnet");
        assert!(
            !e.message.contains("select_setup_packages"),
            "tool names stay out of the sentence"
        );
        let before = checkout_zero_root_refusal(
            crate::onboard::setup_plan::SetupStage::BeforeReview,
            "mainnet",
            None,
        );
        assert_eq!(before.data.unwrap()["code"], "initial_setup_unfinished");
    }

    /// The sentence speaks to the user and never implies
    /// co-owners.
    #[test]
    fn the_first_selection_refusal_speaks_to_the_user() {
        let e = checkout_zero_root_refusal(
            crate::onboard::setup_plan::SetupStage::CompleteWithoutRoot,
            "mainnet",
            None,
        );
        assert!(
            e.message.contains("you'll approve the permissions once"),
            "{}",
            e.message
        );
        assert!(!e.message.contains("owners"), "{}", e.message);
    }

    /// The check itself, read from receipts and the
    /// binding file, before the refusal is built. An unreadable binding is
    /// never "absent".
    #[test]
    fn pending_changes_reads_the_stage_before_refusing() {
        use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
        let code = |dir: &std::path::Path| {
            zero_root_checkout_refusal(dir, "demo", "mainnet", false, None)
                .data
                .unwrap()["code"]
                .clone()
        };
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            code(dir.path()),
            "initial_setup_unfinished",
            "setup not finished"
        );
        Store::new(dir.path().join("quick-setup"))
            .put(&Receipt {
                state: QuickSetupState::BatchProposed,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        assert_eq!(
            code(dir.path()),
            "first_selection_through_setup",
            "the swap-only finish"
        );
        let binding_dir = dir.path().join("onboarding-finalization");
        std::fs::write(&binding_dir, b"not a directory").unwrap();
        assert_eq!(
            code(dir.path()),
            "initial_setup_unfinished",
            "an unreadable binding is treated as present, never guessed absent"
        );
        std::fs::remove_file(&binding_dir).unwrap();
        std::fs::create_dir_all(&binding_dir).unwrap();
        std::fs::write(
            binding_dir.join(format!("{}.json", hex::encode("demo"))),
            b"{}",
        )
        .unwrap();
        assert_eq!(
            code(dir.path()),
            "initial_setup_unfinished",
            "an owner batch awaits the owners"
        );
    }

    /// A marker captured on a rooted Safe is retired, not a
    /// permanent "cannot replace active permissions".
    #[test]
    fn a_marker_on_a_rooted_safe_is_retired_not_a_permanent_refusal() {
        assert_eq!(
            captured_marker_disposition(false, Some(b"{}".to_vec())),
            CapturedMarker::RetireRootLive
        );
        assert_eq!(
            captured_marker_disposition(true, Some(b"{}".to_vec())),
            CapturedMarker::Keep(Some(b"{}".to_vec()))
        );
        assert_eq!(
            captured_marker_disposition(false, None),
            CapturedMarker::Keep(None)
        );
        let src = include_str!("compose_tools.rs");
        assert!(!src.contains(concat!(
            "Pending initial package selection cannot ",
            "replace active permissions"
        )));
    }
}

#[cfg(test)]
mod read_only_text_gate {
    /// The read-only sentence is compiled only into the read-only build.
    #[test]
    fn the_read_only_operability_sentence_is_cfg_gated() {
        let src = include_str!("compose_tools.rs");
        let at = src
            .find("NOT TESTED — this is the READ-ONLY build")
            .expect("the read-only sentence still exists for the read-only build");
        let before = &src[..at];
        let gate = before
            .rfind("#[cfg(not(feature = \"write\"))]")
            .expect("gate present");
        let last_stmt = before.rfind(';').unwrap_or(0);
        assert!(
            gate > last_stmt,
            "the gate must sit directly on the read-only statement"
        );
    }

    /// The infra verdict states the plain cause, never the raw reason.
    #[test]
    fn the_infra_arm_never_prints_the_raw_reason() {
        let src = include_str!("compose_tools.rs");
        let raw_form = ["NOT verified (infra", ": {reason})"].concat();
        assert!(!src.contains(&raw_form));
    }
}

#[cfg(test)]
#[path = "compose_setup_approval_tests.rs"]
mod compose_setup_approval_tests;

/// The native perps template's selection rule. Omitting
/// `add_packages` composes every installed package whole, which is the
/// whole perps package too, so it is accepted. Only a position subset or
/// `keep_existing: false` (which would drop the bound markets) is refused.
fn native_template_selection_refusal(
    position_subset: bool,
    keep_existing: Option<bool>,
) -> Option<&'static str> {
    (position_subset || keep_existing == Some(false)).then_some(
        "Native market templates need the whole package, without position subsets, and keep_existing left on.",
    )
}

/// A compose that names no package (a settings-only change such as
/// the module cooldown) carries the Safe's perps markets exactly as they
/// are. When the saved market list would change them, it is refused: the
/// market change is made by naming the perps package, with its review.
/// The retry names the perps layer id this Safe has installed (either layer);
/// with none found, the original id.
pub(crate) fn defaulted_market_change_refusal(
    defaulted_with_saved_list: bool,
    installed: &[crate::packages::registry::InstalledPackage],
) -> Option<String> {
    defaulted_with_saved_list.then(|| {
        let installed_perps = super::perp_tools::installed_template(installed)
            .ok()
            .flatten()
            .map(|p| p.package_id.as_str());
        format!(
            "Your saved Hyperliquid market list differs from your Safe's current markets, so a settings-only change can't carry them as they are. Nothing was prepared. To apply the saved list, compose again naming {} in add_packages; to keep the current markets, save them again first.",
            installed_perps.unwrap_or(crate::perp_markets::PACKAGE)
        )
    })
}

#[cfg(test)]
mod native_template_selection_tests {
    use super::*;

    /// A cooldown-only compose names no
    /// package, so it defaults to every installed one. That is the whole
    /// perps package, and it is accepted.
    #[test]
    fn a_settings_only_compose_selects_the_perps_package_whole() {
        assert_eq!(native_template_selection_refusal(false, None), None);
        assert_eq!(native_template_selection_refusal(false, Some(true)), None);
        assert!(native_template_selection_refusal(true, None).is_some());
        assert!(native_template_selection_refusal(false, Some(false)).is_some());
        // Named explicitly, or by default: the market list is carried when
        // unchanged; a change needs the package named (and its review).
        assert!(defaulted_market_change_refusal(true, &[]).is_some());
        assert_eq!(defaulted_market_change_refusal(false, &[]), None);
    }

    /// A settings-only compose carries a setting draft's
    /// revision only when the ledger says the live root already holds
    /// exactly it; anything else still needs the reviewed revision.
    #[test]
    fn only_values_unchanged_since_approval_are_carried_without_a_revision() {
        use crate::settings_consent::{How, Kind, LedgerRow, write_ledger};
        let dir = tempfile::tempdir().unwrap();
        let safe = alloy::primitives::Address::repeat_byte(5);
        let row = |revision: &str, root: u8, moved| LedgerRow {
            revision: revision.into(),
            how: How::SignedBatch,
            safe_tx_hash: None,
            root: Some(alloy::primitives::B256::repeat_byte(root)),
            at: 1,
            draft_moved_on: moved,
        };
        let carried = |defaulted, revision: &str| {
            approved_unchanged(
                defaulted,
                dir.path(),
                safe,
                Kind::GasTopUp,
                "base",
                revision,
            )
        };
        assert_eq!(carried(true, "r1"), None, "never approved: nothing carried");
        // Approved under root R0; a perps-only root change (R1) since then
        // didn't refresh the row: still carried.
        write_ledger(
            dir.path(),
            safe,
            Kind::GasTopUp,
            "base",
            &row("r1", 0x10, false),
        )
        .unwrap();
        assert_eq!(carried(true, "r1"), Some("r1".into()));
        assert_eq!(carried(false, "r1"), None, "a named package is reviewed");
        assert_eq!(
            carried(true, "r2"),
            None,
            "the draft changed since its approval"
        );
        write_ledger(
            dir.path(),
            safe,
            Kind::GasTopUp,
            "base",
            &row("r1", 0x10, true),
        )
        .unwrap();
        assert_eq!(
            carried(true, "r1"),
            None,
            "adopted while the draft moved on"
        );
        // Confirmed in chat only is saved, not approved.
        let mut chat = row("r1", 0x10, false);
        chat.how = How::ConfirmedInChat;
        write_ledger(dir.path(), safe, Kind::GasTopUp, "base", &chat).unwrap();
        assert_eq!(
            carried(true, "r1"),
            None,
            "a chat confirmation isn't approval"
        );
        let mut active = row("r1", 0x11, false);
        active.how = How::AlreadyActive;
        write_ledger(dir.path(), safe, Kind::GasTopUp, "base", &active).unwrap();
        assert_eq!(
            carried(true, "r1"),
            Some("r1".into()),
            "already active counts"
        );
        // Another kind's ledger never answers for this one.
        write_ledger(
            dir.path(),
            safe,
            Kind::GasTopUp,
            "base",
            &row("r1", 0x10, false),
        )
        .unwrap();
        assert_eq!(
            approved_unchanged(true, dir.path(), safe, Kind::TokenTransfers, "base", "r1"),
            None
        );
    }

    /// The settings-only next step is the exact
    /// update_checkout_draft call: every carried revision, the draft's
    /// revision, and `replace` of the pending permissions item.
    #[cfg(feature = "write")]
    #[test]
    fn the_settings_only_next_step_is_the_exact_checkout_change() {
        use crate::owner::checkout_drafts::{Draft, Intent, Item, Scope};
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.safe = alloy::primitives::Address::repeat_byte(5);
        cfg.module = alloy::primitives::Address::repeat_byte(6);
        let base = || {
            with_settings_only_draft_args(
                serde_json::json!({"settings_only": true, "next_action": {"tool": "update_checkout_draft"}}),
                "demo",
                &cfg,
                999,
                vec![
                    "dialectic/hyperliquid-perps".into(),
                    "dialectic/gas-top-up".into(),
                ],
                Some("gas-r".into()),
                Some("erc-r".into()),
                Some("perp-r".into()),
                Some(30),
            )
        };
        let intent = base()["next_action"]["args"]["change"]["intent"].clone();
        assert_eq!(intent["gas_top_up_revision"], "gas-r");
        assert_eq!(intent["erc20_allowlist_revision"], "erc-r");
        assert_eq!(intent["perp_market_revision"], "perp-r");
        assert_eq!(intent["module_cooldown_seconds"], 30);
        // The intent parses as the checkout's own.
        let _: Intent = serde_json::from_value(intent.clone()).unwrap();
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 999,
            module: cfg.module,
        };
        let draft = |items| Draft {
            schema_version: 1,
            scope: scope.clone(),
            revision: 4,
            items,
            digest: String::new(),
        };
        // An empty draft: add, at its revision, nothing left to fill in.
        let out = with_checkout_position(base(), Some(&draft(vec![])));
        assert_eq!(out["next_action"]["args"]["expected_revision"], 4);
        assert_eq!(out["next_action"]["args"]["change"]["kind"], "add");
        assert_eq!(out["next_action"]["fill_in"], serde_json::json!([]));
        // A pending permissions item: replace exactly that item.
        let pending = Item {
            id: "item-1".into(),
            intent: serde_json::from_value(serde_json::json!({
                "kind": "permission_root", "gas_top_up_revision": null,
                "erc20_allowlist_revision": null, "package_ids": ["dialectic/hyperliquid-perps"]
            }))
            .unwrap(),
        };
        let out = with_checkout_position(base(), Some(&draft(vec![pending])));
        let change = &out["next_action"]["args"]["change"];
        assert_eq!(change["kind"], "replace");
        assert_eq!(change["item_id"], "item-1");
        assert_eq!(change["intent"], intent);
        // No readable draft: an add, with its revision to fill in.
        let out = with_checkout_position(base(), None);
        assert_eq!(
            out["next_action"]["fill_in"],
            serde_json::json!(["expected_revision"])
        );
    }
}

#[cfg(test)]
mod changed_hint_tests {
    use super::*;

    /// The refusal names the parameter, and checkout's rewrite still finds the
    /// hint to strip, so its own refusal keeps naming confirm_changed_positions.
    #[test]
    fn the_hint_is_added_for_the_refusal_and_strips_back_to_what_differs() {
        let changed = vec![("1100".to_string(), "`a`: commands differ".to_string())];
        let refused = with_changed_hint(&changed);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].0, "1100");
        assert!(
            refused[0].1.contains("accept_changed_existing=true"),
            "{refused:?}"
        );
        assert_eq!(
            refused[0].1.strip_suffix(crate::compose::CHANGED_HINT),
            Some("`a`: commands differ")
        );
        // The input, which accepted answers print, is left as it was.
        assert!(!changed[0].1.contains("accept_changed_existing"));
    }
}
