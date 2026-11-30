//! Explicit package scope and owner-submission route for one chain's setup.
//!
//! Recording is immutable; explicit pre-review amendment preserves receipts and requires
//! independent live-root and review guards. Package signatures, chain sections and on-chain
//! execution remain the callers' checks.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
};

/// How the owner receives the transaction; neither variant means execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProposalTransport {
    /// Submit to a verified Safe Transaction Service.
    SafeService,
    /// Export the owner batch and verify its execution directly on-chain.
    #[serde(alias = "manual")]
    OwnerExport,
}

/// The explicit, persisted scope of this setup sitting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupPlan {
    pub package_ids: Vec<String>,
    pub proposal_transport: ProposalTransport,
}

impl SetupPlan {
    /// Validate identifiers and the chain's independently verified transport.
    /// This deliberately does not assert catalog availability or chain support
    /// of any manifest: installation must establish those facts.
    pub fn validate(&self, chain: &str) -> Result<(), String> {
        let network = network(chain)?;
        if !(1..=16).contains(&self.package_ids.len()) {
            return Err("setup plan must name 1 to 16 packages".into());
        }
        let mut seen = BTreeSet::new();
        for id in &self.package_ids {
            let mut parts = id.split('/');
            let valid_part = |part: &str| {
                !part.is_empty()
                    && part.len() <= 128
                    && part.as_bytes()[0].is_ascii_alphanumeric()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            };
            if !matches!((parts.next(), parts.next(), parts.next()),
                (Some(curator), Some(package), None) if valid_part(curator) && valid_part(package))
            {
                return Err(format!(
                    "invalid setup package id `{id}`: expected curator/package with alphanumeric, hyphen or underscore components"
                ));
            }
            if !seen.insert(id) {
                return Err(format!("setup package `{id}` is listed more than once"));
            }
        }
        if self.proposal_transport == ProposalTransport::SafeService
            && network.tx_service_slug.is_none()
        {
            return Err(format!(
                "chain `{}` has no verified Safe Transaction Service; explicitly choose owner_export for owner submission",
                network.key
            ));
        }
        Ok(())
    }

    /// Presence only. Pass only records whose manifest has the observed chain
    /// section; this helper cannot infer chain compatibility from an ID.
    pub fn all_installed<S: AsRef<str>>(&self, installed: impl IntoIterator<Item = S>) -> bool {
        if self.package_ids.is_empty() {
            return false;
        }
        let have: BTreeSet<String> = installed
            .into_iter()
            .map(|id| id.as_ref().to_owned())
            .collect();
        self.package_ids.iter().all(|id| have.contains(id))
    }
}

fn network(chain: &str) -> Result<&'static crate::kit_chain::KitChain, String> {
    crate::kit_chain::network_by_key(chain)
        .ok_or_else(|| format!("unknown setup-plan chain `{chain}`"))
}

/// Known canonical chain keys only: arbitrary strings never become paths.
pub fn path(state_dir: &Path, chain: &str) -> Result<PathBuf, String> {
    let chain = network(chain)?.key;
    Ok(state_dir.join("setup-plans").join(format!("{chain}.json")))
}

/// Execution-chain requirements. The subscription approval rail belongs only to the supported
/// billing hub; paid-package installation verifies the billing identity independently.
pub fn required_package_ids(chain_id: u64) -> Vec<String> {
    let mut ids = match chain_id {
        1 | 8453 => vec![super::corridor::STARTER_KIT.to_owned()],
        _ => Vec::new(),
    };
    if chain_id == super::subscribe::HUB_CHAIN_ID {
        ids.push(super::corridor::BASIC_OPS.to_owned());
    }
    ids
}

#[derive(Debug, Clone, Serialize)]
pub struct PackageReadiness {
    pub required_package_ids: Vec<String>,
    pub missing_packages: Vec<String>,
    pub unsupported_packages: Vec<String>,
    pub unselected_required_packages: Vec<String>,
    pub selection_confirmed: bool,
    pub ready: bool,
    pub error: Option<String>,
    /// Only uninstalled packages keep the selection from being ready: that is preparation
    /// (the setup run installs them), so the owner page offers to continue.
    #[serde(default)]
    pub only_needs_install: bool,
}

/// One source of package readiness for status, generation and proposal. No
/// fallback may rewrite a recorded plan or turn an unsupported chain section
/// into a missing-install claim. The registry contains install-verified signed
/// manifests; this check does not replace install/payment/permission gates.
pub fn package_readiness(
    plan: Option<&SetupPlan>,
    chain_id: u64,
    installed: &[crate::packages::registry::InstalledPackage],
    selection_confirmed: bool,
    require_confirmation: bool,
) -> PackageReadiness {
    let required = required_package_ids(chain_id);
    let selected = plan.map(|p| p.package_ids.as_slice()).unwrap_or_default();
    let mut result = PackageReadiness {
        unselected_required_packages: required
            .iter()
            .filter(|id| !selected.contains(id))
            .cloned()
            .collect(),
        required_package_ids: required,
        missing_packages: Vec::new(),
        unsupported_packages: Vec::new(),
        selection_confirmed,
        ready: false,
        only_needs_install: false,
        error: None,
    };
    for id in selected {
        match installed.iter().find(|p| p.package_id == *id) {
            None => result.missing_packages.push(id.clone()),
            Some(p) if p.manifest.chain_section(chain_id).is_none() => {
                result.unsupported_packages.push(id.clone())
            }
            Some(_) => {}
        }
    }
    result.error = if plan.is_none() || selected.is_empty() {
        Some("No setup package selection is recorded. Select signed packages for this chain before generating an owner batch.".into())
    } else if !result.unselected_required_packages.is_empty() {
        Some(format!(
            "Required execution-chain packages are not selected: {}. Review the package selection.",
            result.unselected_required_packages.join(", ")
        ))
    } else if require_confirmation && !selection_confirmed {
        Some("Setup package selection is not confirmed. Use select_setup_packages with the complete intended package list before generating an owner batch.".into())
    } else if !result.unsupported_packages.is_empty() {
        Some(format!(
            "Installed packages have no supported section for chain {chain_id}: {}. Explicitly select compatible packages; the subscription payment rail belongs on its billing hub.",
            result.unsupported_packages.join(", ")
        ))
    } else if !result.missing_packages.is_empty() {
        result.only_needs_install = true;
        Some(format!(
            "Selected packages are not installed on this Safe: {}. Install these signed packages with this Safe's actual authenticated entitlement before generating the owner batch.",
            result.missing_packages.join(", ")
        ))
    } else {
        None
    };
    result.ready = result.error.is_none();
    result
}

/// The owner submission route a chain gets when nobody chose one: Safe's app queue where its
/// Transaction Service is verified, otherwise the downloaded file (also the fallback when
/// registration is refused or the service is down).
pub fn default_transport(chain: &str) -> ProposalTransport {
    match crate::kit_chain::network_by_key(chain) {
        Some(network) if network.tx_service_slug.is_some() => ProposalTransport::SafeService,
        _ => ProposalTransport::OwnerExport,
    }
}

/// A setup plan as a caller writes it: the route may be left out, and then
/// [`default_transport`] decides it for the chain. Persisted plans always
/// carry the route ([`SetupPlan`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupPlanInput {
    pub package_ids: Vec<String>,
    /// Optional. Omitted: Safe's app queue where the chain's Safe Transaction
    /// Service is verified, else owner_export.
    #[serde(default)]
    pub proposal_transport: Option<ProposalTransport>,
}

impl SetupPlanInput {
    pub fn for_chain(&self, chain: &str) -> SetupPlan {
        SetupPlan {
            package_ids: self.package_ids.clone(),
            proposal_transport: self
                .proposal_transport
                .unwrap_or_else(|| default_transport(chain)),
        }
    }
}

/// Compatibility default for the two established full working-kit networks.
/// Extended networks require an explicit package choice; none inherits Base
/// packages. The route is [`default_transport`].
pub fn default_for_chain(chain: &str) -> Option<SetupPlan> {
    let chain = crate::kit_chain::network_by_key(chain)?;
    matches!(chain.chain_id, 1 | 8453).then(|| SetupPlan {
        package_ids: required_package_ids(chain.chain_id),
        proposal_transport: default_transport(chain.key),
    })
}

/// The plan an add-network setup gets when its inputs are recorded without a `setup_plan`:
/// the network's required packages, then the source Safe's installed packages whose signed manifest
/// has a section for the new network, in the source's order (what the owner
/// page copies, `copiedForChain`). Transport stays [`default_transport`].
/// With no source packages this is [`default_for_chain`]; `None` where the
/// network has no default (HyperEVM keeps needing an explicit plan).
pub fn add_network_default(
    chain: &str,
    source_packages: &[crate::packages::registry::InstalledPackage],
) -> Option<SetupPlan> {
    let network = crate::kit_chain::network_by_key(chain)?;
    // A network with no default (HyperEVM) still needs an explicit plan.
    let default = default_for_chain(network.key)?;
    if source_packages.is_empty() {
        return Some(default);
    }
    let mut ids = default.package_ids;
    for p in source_packages {
        if p.manifest.chain_section(network.chain_id).is_some() && !ids.contains(&p.package_id) {
            ids.push(p.package_id.clone());
        }
    }
    Some(SetupPlan {
        package_ids: ids,
        proposal_transport: default.proposal_transport,
    })
}

/// Packages a first setup leaves off unless turned on. The owner page's `OPT_IN_PACKAGES`
/// (`src/owner/web/src/wizard/PackageSelection.tsx`) must name the same ids; a test checks it.
pub const OPT_IN_PACKAGE_IDS: &[&str] = &["dialectic/erc20-transfers"];

/// One `list_packages` row, as the owner page reads it.
#[derive(Debug, Clone, Copy)]
pub struct OfferedPackage<'a> {
    pub package_id: &'a str,
    pub chains: &'a [u64],
    /// The manifest's declared tier (`access_min_tier`); `None` when silent.
    pub min_tier: Option<&'a str>,
}

/// A first setup's default packages, by the owner page's rule, so a chat setup recorded with
/// "the defaults" installs what a page setup does.
/// The page (`PackageSelection`, first visit) selects: the required packages,
/// then every package `list_packages` offers on this chain from a pinned
/// curator whose declared tier is free or one the access code's perk
/// includes (`onboardingOffer`), except [`OPT_IN_PACKAGE_IDS`]. Catalog
/// order is kept. `unpinned` is `list_packages.unpinned_curators`.
pub fn first_setup_defaults(
    chain_id: u64,
    offered: &[OfferedPackage<'_>],
    unpinned: &[String],
    included_tier: Option<&str>,
) -> Vec<String> {
    const TIERS: [&str; 3] = ["free", "basic", "pro"];
    let rank = |t: &str| TIERS.iter().position(|x| *x == t);
    let top = included_tier.and_then(rank).unwrap_or(0);
    let mut ids = required_package_ids(chain_id);
    for p in offered {
        let here = p.chains.contains(&chain_id)
            && !unpinned
                .iter()
                .any(|u| u.starts_with(&format!("{} ", p.package_id)));
        let tier_ok = p.min_tier.and_then(rank).is_some_and(|r| r <= top);
        if here
            && tier_ok
            && !OPT_IN_PACKAGE_IDS.contains(&p.package_id)
            && !ids.iter().any(|id| id == p.package_id)
        {
            ids.push(p.package_id.to_owned());
        }
    }
    ids
}

/// What the caller read before a recorded plan may be replaced: a Safe on
/// this network in the config (deployed), or an owner batch generated for it
/// (`onboarding-finalization`). Facts it could not read must be `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplaceFacts {
    pub safe_deployed: bool,
    pub batch_generated: bool,
}

/// [`record`], except that a DIFFERENT plan replaces the recorded one while
/// nothing is deployed and no batch was generated, sent or signed: the
/// caller's facts are both false and the only receipts are `collect_inputs`
/// and `operator_ready`. Otherwise the refusal stays. Receipts are kept; a
/// selection marker of the old plan stops counting by itself
/// ([`selection_recorded`] compares it with the plan). The caller holds the
/// setup mutation lock.
pub fn record_before_deploy(
    state_dir: &Path,
    chain: &str,
    plan: &SetupPlan,
    facts: ReplaceFacts,
) -> Result<(), String> {
    plan.validate(chain)?;
    let canonical = network(chain)?.key;
    let Some(existing) = load(state_dir, canonical)? else {
        return record(state_dir, canonical, plan);
    };
    if existing == *plan {
        return Ok(());
    }
    if facts.safe_deployed || facts.batch_generated {
        return same_plan(&existing, plan);
    }
    let receipts = super::quick_setup::Store::new(state_dir.join("quick-setup"));
    for step in super::quick_setup::QuickSetupState::ORDER {
        if matches!(
            step,
            super::quick_setup::QuickSetupState::CollectInputs
                | super::quick_setup::QuickSetupState::OperatorReady
        ) {
            continue;
        }
        if receipts
            .get(canonical, step)
            .map_err(|e| format!("could not verify prior setup receipts: {e}"))?
            .is_some()
        {
            return same_plan(&existing, plan);
        }
    }
    let file = path(state_dir, canonical)?;
    let bytes = serde_json::to_vec_pretty(plan).map_err(|e| e.to_string())?;
    crate::perms::write_private(&file, &bytes).map_err(|e| e.to_string())
}

/// Missing is distinct from unreadable, malformed, or semantically invalid.
pub fn load(state_dir: &Path, chain: &str) -> Result<Option<SetupPlan>, String> {
    let file = path(state_dir, chain)?;
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read setup plan {}: {e}", file.display())),
    };
    let plan: SetupPlan = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid setup plan {}: {e}", file.display()))?;
    plan.validate(chain)?;
    Ok(Some(plan))
}

/// Resolve recorded scope first; a corrupt record never falls back to defaults.
pub fn resolve(state_dir: &Path, chain: &str) -> Result<Option<SetupPlan>, String> {
    Ok(load(state_dir, chain)?.or_else(|| default_for_chain(chain)))
}

/// Persist before recording inputs or performing any setup step. Re-recording
/// the same plan is idempotent. A different plan cannot reinterpret receipts.
/// Concurrent writers use no-clobber persistence, so only one scope wins.
pub fn record(state_dir: &Path, chain: &str, plan: &SetupPlan) -> Result<(), String> {
    plan.validate(chain)?;
    if let Some(existing) = load(state_dir, chain)? {
        return same_plan(&existing, plan);
    }
    let canonical = network(chain)?.key;
    let receipts = super::quick_setup::Store::new(state_dir.join("quick-setup"));
    for step in super::quick_setup::QuickSetupState::ORDER {
        if receipts
            .get(canonical, step)
            .map_err(|e| format!("could not verify prior setup receipts: {e}"))?
            .is_some()
            && default_for_chain(canonical).as_ref() != Some(plan)
        {
            return Err(format!(
                "setup on `{canonical}` already has receipts without an explicit plan; refusing to change the scope of existing work"
            ));
        }
    }
    let file = path(state_dir, canonical)?;
    let directory = file.parent().expect("setup plan path has a directory");
    std::fs::create_dir_all(directory)
        .map_err(|e| format!("could not create setup plan directory: {e}"))?;
    let bytes = serde_json::to_vec_pretty(plan).map_err(|e| e.to_string())?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|e| format!("could not stage setup plan: {e}"))?;
    temporary
        .write_all(&bytes)
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(|e| format!("could not write setup plan: {e}"))?;
    match temporary.persist_noclobber(&file) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = load(state_dir, canonical)?.ok_or_else(|| {
                "setup plan changed concurrently; retry after inspecting its state".to_string()
            })?;
            same_plan(&existing, plan)
        }
        Err(e) => Err(format!("could not persist setup plan: {}", e.error)),
    }
}

/// A selection marker binds the explicit choice to the exact current scope;
/// deployment/credential receipts alone never imply package confirmation.
fn selection_path(state_dir: &Path, chain: &str) -> Result<PathBuf, String> {
    Ok(state_dir
        .join("setup-package-selections")
        .join(format!("{}.json", network(chain)?.key)))
}
pub fn selection_recorded(state_dir: &Path, chain: &str) -> Result<bool, String> {
    let bytes = match std::fs::read(selection_path(state_dir, chain)?) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Could not read package selection: {e}")),
    };
    let selected: SetupPlan =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid package selection: {e}"))?;
    selected.validate(chain)?;
    Ok(load(state_dir, chain)?.as_ref() == Some(&selected))
}
pub fn mark_selection_recorded(state_dir: &Path, chain: &str) -> Result<(), String> {
    let plan = load(state_dir, chain)?
        .ok_or("Record a setup plan before confirming package selection.")?;
    let bytes = serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?;
    crate::perms::write_private(&selection_path(state_dir, chain)?, &bytes)
        .map_err(|e| e.to_string())
}

/// Chain and binding facts a selection boundary needs. The caller reads them
/// while holding `setup_scope::MUTATION` and the send lock; receipts are read
/// here. Facts the caller could not read must never be guessed into `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveSetupFacts {
    /// The module's live `allowedInstrRoot()` is zero.
    pub live_root_zero: bool,
    /// `onboarding-finalization/<hex(machine)>.json` exists: a reviewed owner
    /// batch was generated and bound.
    pub initial_binding: bool,
    /// The Safe's config names a rootfile.
    pub rootfile: bool,
}

/// Where a Safe's first package selection stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStage {
    /// No owner batch has landed: the selection may still change.
    BeforeReview,
    /// The owner batch landed (module enabled, operator authorized), no root
    /// is live, no reviewed batch awaits the owners and no rootfile is
    /// configured: the swap-only finish. The explicit first selection is open
    /// again and is reviewed exactly like the first one.
    CompleteWithoutRoot,
    /// An initial owner batch is generated and bound; the owners have not
    /// executed it yet.
    BoundInitialBatch,
    /// A root is live (or a rootfile is configured).
    Rooted,
}

/// One reading of [`SetupStage`]. `BatchProposed` is only ever written once
/// the module and operator are on chain (`evidence.rs`), so with a zero root
/// and no binding it means "finished with no root", never "awaiting owners".
pub fn setup_stage(
    state_dir: &Path,
    chain: &str,
    facts: &LiveSetupFacts,
) -> Result<SetupStage, String> {
    if !facts.live_root_zero || facts.rootfile {
        return Ok(SetupStage::Rooted);
    }
    if facts.initial_binding {
        return Ok(SetupStage::BoundInitialBatch);
    }
    let canonical = network(chain)?.key;
    let receipts = super::quick_setup::Store::new(state_dir.join("quick-setup"));
    for step in [
        super::quick_setup::QuickSetupState::BatchProposed,
        super::quick_setup::QuickSetupState::Complete,
    ] {
        if receipts
            .get(canonical, step)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Ok(SetupStage::CompleteWithoutRoot);
        }
    }
    Ok(SetupStage::BeforeReview)
}

/// The step that works at a stage, said once so the refusal sites cannot
/// drift. `message` is read by a person; tool names live in `next_action`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Remedy {
    pub message: &'static str,
    pub next_action: serde_json::Value,
}

/// Who a remedy is for, so its `next_action.args` can be followed literally:
/// the Safe name for `compose_root`, the canonical setup identity for
/// the setup tools.
#[derive(Debug, Clone, Default)]
pub struct StageWho {
    pub safe: Option<String>,
    /// `safe`, and for a Safe added from another Safe its `source_safe` and
    /// current `context_revision`.
    pub identity: Option<serde_json::Map<String, serde_json::Value>>,
}

/// The identity of a configured Safe for a remedy. An unreadable binding is
/// left out rather than guessed.
pub fn stage_who(settings: &crate::settings::Settings, chain: &str, machine: &str) -> StageWho {
    let identity = super::setup_scope::for_configured(settings, chain, machine)
        .ok()
        .map(|scope| {
            let mut identity = serde_json::Map::new();
            identity.insert("safe".into(), machine.into());
            if let (Some(source), Some(revision)) = (scope.source_safe, scope.context_revision) {
                identity.insert("source_safe".into(), source.into());
                identity.insert("context_revision".into(), revision.into());
            }
            identity
        });
    StageWho {
        safe: Some(machine.to_owned()),
        identity,
    }
}

pub fn stage_remedy(stage: SetupStage, chain: &str) -> Remedy {
    stage_remedy_for(stage, chain, None)
}

pub fn stage_remedy_for(stage: SetupStage, chain: &str, who: Option<&StageWho>) -> Remedy {
    use serde_json::json;
    let mut remedy = match stage {
        SetupStage::BeforeReview => Remedy {
            message: "Choose this network's packages again, then prepare the setup.",
            next_action: json!({"tool": "select_setup_packages", "args": {"chain": chain},
                "fill_in": ["package_ids"]}),
        },
        SetupStage::CompleteWithoutRoot => Remedy {
            message: "Setup finished with swaps only. Choose the packages to add; you'll approve the permissions once.",
            next_action: json!({"tool": "select_setup_packages", "args": {"chain": chain},
                "fill_in": ["package_ids"],
                // Setup already ran; the first permissions are an
                // update you approve, never a second setup batch.
                "then": ["compose_root", "finalize_root_update"]}),
        },
        SetupStage::BoundInitialBatch => Remedy {
            message: "A setup batch is already waiting for your approval. To change its packages first, discard it and choose again; you'll still approve setup once. Otherwise approve it, and change packages later as an update you approve.",
            next_action: json!({"tool": "run_quick_setup", "args": {"chain": chain},
                "when": "after the waiting owner batch is executed",
                "or": {"tool": "discard_setup_batch", "args": {"chain": chain},
                    "when": "the owner wants to change the waiting, unexecuted setup batch",
                    "then": ["select_setup_packages", "compose_root", "generate_onboarding_batch"]}}),
        },
        SetupStage::Rooted => Remedy {
            message: "This Safe already has package permissions. Change packages as an update you approve.",
            next_action: json!({"tool": "compose_root", "args": {"keep_existing": true},
                "then": ["finalize_root_update"]}),
        },
    };
    if let Some(who) = who
        && let Some(args) = remedy.next_action["args"].as_object_mut()
    {
        match stage {
            SetupStage::Rooted => {
                if let Some(safe) = &who.safe {
                    args.insert("safe".into(), json!(safe));
                }
            }
            _ => {
                if let Some(identity) = &who.identity {
                    args.extend(identity.clone());
                }
            }
        }
    }
    // The discard alternative is followed with the same identity.
    if let Some(who) = who
        && let Some(identity) = &who.identity
        && let Some(args) = remedy
            .next_action
            .get_mut("or")
            .and_then(|or| or.get_mut("args"))
            .and_then(serde_json::Value::as_object_mut)
    {
        args.extend(identity.clone());
    }
    remedy
}

pub fn stage_refusal_data(stage: SetupStage, chain: &str) -> serde_json::Value {
    stage_refusal_data_for(stage, chain, None)
}

pub fn stage_refusal_data_for(
    stage: SetupStage,
    chain: &str,
    who: Option<&StageWho>,
) -> serde_json::Value {
    serde_json::json!({"code": "setup_stage", "stage": stage,
        "next_action": stage_remedy_for(stage, chain, who).next_action})
}

/// Every refusal [`select_before_composition`] can give, and no write. Callers
/// run it BEFORE writing the pending marker, so a refused selection leaves no
/// trace.
pub fn check_selection_boundary(
    state_dir: &Path,
    chain: &str,
    plan: &SetupPlan,
    facts: &LiveSetupFacts,
) -> Result<SetupStage, String> {
    plan.validate(chain)?;
    let canonical = network(chain)?.key;
    let existing =
        load(state_dir, canonical)?.ok_or("Record owner inputs before selecting packages.")?;
    if existing.proposal_transport != plan.proposal_transport {
        return Err("Package selection cannot change the owner submission route.".into());
    }
    let receipts = super::quick_setup::Store::new(state_dir.join("quick-setup"));
    if receipts
        .get(
            canonical,
            super::quick_setup::QuickSetupState::CollectInputs,
        )
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Err("Record owner inputs before selecting packages.".into());
    }
    match setup_stage(state_dir, canonical, facts)? {
        stage @ (SetupStage::BeforeReview | SetupStage::CompleteWithoutRoot) => Ok(stage),
        stage @ (SetupStage::BoundInitialBatch | SetupStage::Rooted) => {
            Err(stage_remedy(stage, canonical).message.into())
        }
    }
}

/// The per-Safe pending-selection marker. One path, so writers, readers and
/// retirement cannot disagree about where it lives.
pub fn pending_marker_path(state_dir: &Path, machine: &str) -> PathBuf {
    state_dir
        .join("setup-selection-pending")
        .join(hex::encode(machine))
}

/// Why a marker was retired; recorded in the audit entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerRetirement {
    /// A root is live: an initial selection can never apply again.
    RootLive,
    /// The initial root was just activated.
    InitialRootActivated,
    /// A refused selection found a marker that no longer matches the plan.
    StaleAfterRefusal,
}

impl MarkerRetirement {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RootLive => "root_live",
            Self::InitialRootActivated => "initial_root_activated",
            Self::StaleAfterRefusal => "stale_after_refusal",
        }
    }
}

/// Delete the machine's marker. `Ok(true)` when one existed. Callers hold the
/// setup mutation lock or the send lock, so no concurrent selection can be
/// between its marker write and its plan write.
pub fn retire_pending_marker(state_dir: &Path, machine: &str) -> Result<bool, String> {
    match std::fs::remove_file(pending_marker_path(state_dir, machine)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!(
            "could not clear the pending package selection: {e}"
        )),
    }
}

/// Retire the marker only when it differs from the recorded plan or cannot be
/// read. A marker equal to the plan is a live selection and is kept.
pub fn retire_marker_if_stale(
    state_dir: &Path,
    chain: &str,
    machine: &str,
) -> Result<bool, String> {
    let bytes = match std::fs::read(pending_marker_path(state_dir, machine)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Pending package selection is unreadable: {e}")),
    };
    let marked = serde_json::from_slice::<SetupPlan>(&bytes).ok();
    if marked.is_some() && marked == load(state_dir, chain)? {
        return Ok(false);
    }
    retire_pending_marker(state_dir, machine)
}

/// Explicit selection before composition: before any owner batch, or the
/// reopened first selection of a Safe that finished with no root. The
/// caller holds the setup mutation and send locks and supplies the live facts.
/// Ordinary `record` stays immutable; existing receipts are never rewritten.
pub fn select_before_composition(
    state_dir: &Path,
    chain: &str,
    plan: &SetupPlan,
    facts: &LiveSetupFacts,
) -> Result<SetupStage, String> {
    let stage = check_selection_boundary(state_dir, chain, plan, facts)?;
    let canonical = network(chain)?.key;
    let existing =
        load(state_dir, canonical)?.ok_or("Record owner inputs before selecting packages.")?;
    if existing == *plan {
        mark_selection_recorded(state_dir, canonical)?;
        return Ok(stage);
    }
    let file = path(state_dir, canonical)?;
    let original = std::fs::read(&file).map_err(|e| e.to_string())?;
    if serde_json::from_slice::<SetupPlan>(&original).map_err(|e| e.to_string())? != existing {
        return Err("Setup package selection changed concurrently; reload and retry.".into());
    }
    let bytes = serde_json::to_vec_pretty(plan).map_err(|e| e.to_string())?;
    crate::perms::write_private(&file, &bytes).map_err(|e| e.to_string())?;
    mark_selection_recorded(state_dir, canonical)?;
    Ok(stage)
}

/// Explicit transport-only transition before any owner artifact exists. Caller
/// holds the send lock, checks the live root and generated binding. Scope,
/// selected values and all existing receipts are preserved.
pub fn use_owner_export_before_review(state_dir: &Path, chain: &str) -> Result<SetupPlan, String> {
    let mut plan =
        load(state_dir, chain)?.ok_or("Record setup inputs before choosing owner export")?;
    let receipts = super::quick_setup::Store::new(state_dir.join("quick-setup"));
    for step in [
        super::quick_setup::QuickSetupState::BatchProposed,
        super::quick_setup::QuickSetupState::Complete,
    ] {
        if receipts
            .get(chain, step)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err("An owner proposal or execution already exists. Preserve that exact reviewed batch and its submission route; do not rewrite the setup plan.".into());
        }
    }
    let selected = selection_recorded(state_dir, chain)?;
    plan.proposal_transport = ProposalTransport::OwnerExport;
    plan.validate(chain)?;
    crate::perms::write_private(
        &path(state_dir, chain)?,
        &serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if selected {
        mark_selection_recorded(state_dir, chain)?;
    }
    Ok(plan)
}

/// Keep the pending composition selection bound to an explicitly selected
/// transport. Caller holds both setup mutation and send locks and verifies
/// there is no active root or reviewed artifact before invoking this helper.
/// A failed marker write leaves composition refused; repeating the explicit
/// transport action can repair that interrupted write without changing IDs.
pub fn use_owner_export_with_selection(
    state_dir: &Path,
    chain: &str,
    machine: &str,
) -> Result<SetupPlan, String> {
    let pending = pending_marker_path(state_dir, machine);
    let marked = match std::fs::read(&pending) {
        Ok(bytes) => Some(
            serde_json::from_slice::<SetupPlan>(&bytes)
                .map_err(|e| format!("Invalid pending package selection: {e}"))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Pending package selection is unreadable: {e}")),
    };
    let current =
        load(state_dir, chain)?.ok_or("Record setup inputs before choosing owner export")?;
    if let Some(marked) = &marked {
        marked.validate(chain)?;
        if marked.package_ids != current.package_ids {
            return Err("Pending packages differ from the selected setup plan; confirm the intended package selection before changing transport".into());
        }
    }
    let plan = use_owner_export_before_review(state_dir, chain)?;
    if marked.is_some() {
        crate::perms::write_private(
            &pending,
            &serde_json::to_vec(&plan).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(plan)
}

/// The explicit switch to the Safe app route. The transport is not
/// part of the reviewed digest, so this is allowed after review; the caller
/// holds the setup and send locks and has confirmed a delegate registered by
/// a CURRENT owner. Package scope and receipts are never changed. Both
/// selection markers are rewritten, or composition would refuse afterwards.
pub fn use_safe_service_with_selection(
    state_dir: &Path,
    chain: &str,
    machine: &str,
) -> Result<SetupPlan, String> {
    let canonical = network(chain)?.key;
    let existing = match load(state_dir, canonical)? {
        Some(plan) => plan,
        None => default_for_chain(canonical)
            .ok_or("Record setup inputs before choosing the Safe app route")?,
    };
    let pending = state_dir
        .join("setup-selection-pending")
        .join(hex::encode(machine));
    let marked = match std::fs::read(&pending) {
        Ok(bytes) => Some(
            serde_json::from_slice::<SetupPlan>(&bytes)
                .map_err(|e| format!("Invalid pending package selection: {e}"))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Pending package selection is unreadable: {e}")),
    };
    if marked
        .as_ref()
        .is_some_and(|m| m.package_ids != existing.package_ids)
    {
        return Err("Pending packages differ from the selected setup plan; confirm the intended package selection before changing the route".into());
    }
    let was_selected = selection_recorded(state_dir, canonical)?;
    let mut plan = existing;
    plan.proposal_transport = ProposalTransport::SafeService;
    plan.validate(canonical)?;
    let file = path(state_dir, canonical)?;
    std::fs::create_dir_all(file.parent().expect("setup plan path has a directory"))
        .map_err(|e| e.to_string())?;
    crate::perms::write_private(
        &file,
        &serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if was_selected {
        mark_selection_recorded(state_dir, canonical)?;
    }
    if marked.is_some() {
        crate::perms::write_private(
            &pending,
            &serde_json::to_vec(&plan).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(plan)
}

/// Alias for callers that use save/load terminology. Save is never overwrite.
pub fn save(state_dir: &Path, chain: &str, plan: &SetupPlan) -> Result<(), String> {
    record(state_dir, chain, plan)
}

fn same_plan(existing: &SetupPlan, proposed: &SetupPlan) -> Result<(), String> {
    if existing == proposed {
        Ok(())
    } else {
        Err("a different setup plan is already recorded; refusing to change the scope of existing work".into())
    }
}

/// Recognition and a selected plan never bypass the executor's live factory check.
pub fn require_deployment_plan(state_dir: &Path, chain: &str) -> Result<SetupPlan, String> {
    let plan = resolve(state_dir, chain)?.ok_or_else(|| {
        format!(
            "No setup package plan is recorded. {}",
            crate::kit_chain::explicit_setup_next(chain)
        )
    })?;
    let network = network(chain)?;
    crate::chain::module_factory::refuse_unmeasured_factory(network.chain_id)?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The owner page's first-visit package selection, read from its source, so this test
    /// fails when either side changes alone. Orbit's rule is [`first_setup_defaults`].
    const PAGE: &str = include_str!("../owner/web/src/wizard/PackageSelection.tsx");

    fn page_opt_in() -> Vec<String> {
        let line = PAGE
            .lines()
            .find(|l| l.starts_with("export const OPT_IN_PACKAGES = ["))
            .expect("the page names its opt-in packages");
        let inner = line.split('[').nth(1).unwrap().split(']').next().unwrap();
        inner
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    #[test]
    fn chat_and_page_first_setup_defaults_are_the_same_set() {
        // One opt-in list: the page's constant is Orbit's.
        assert_eq!(page_opt_in(), OPT_IN_PACKAGE_IDS);
        // The page's rule, word for word, as first_setup_defaults ports it.
        for rule in [
            ":offered.filter(id=>!required.includes(id)&&availableIds.includes(id)&&!OPT_IN_PACKAGES.includes(id));",
            "return available.filter(p => p.minTier !== null && TIERS.includes(p.minTier) && TIERS.indexOf(p.minTier) <= top).map(p => p.id);",
            "const top = Math.max(0, TIERS.indexOf(includedTier ?? \"free\"));",
            "const TIERS = [\"free\", \"basic\", \"pro\"];",
            "!r.unpinned_curators?.some(w=>w.startsWith(p.package_id+\" \"))",
            "p.chains.includes(chainId[chain])",
        ] {
            assert!(
                PAGE.contains(rule),
                "the page's default rule changed: {rule}"
            );
        }
        // The Base catalog a page setup reads (starter-kit, basic-ops-subscribe, gas-top-up,
        // tokenized-stocks).
        let base = [8453u64];
        let both = [1u64, 8453];
        let catalog = [
            OfferedPackage {
                package_id: "dialectic/starter-kit",
                chains: &both,
                min_tier: Some("free"),
            },
            OfferedPackage {
                package_id: "dialectic/basic-ops-subscribe",
                chains: &base,
                min_tier: Some("free"),
            },
            OfferedPackage {
                package_id: "dialectic/gas-top-up",
                chains: &both,
                min_tier: Some("free"),
            },
            OfferedPackage {
                package_id: "dialectic/erc20-transfers",
                chains: &both,
                min_tier: Some("free"),
            },
            OfferedPackage {
                package_id: "dialectic/tokenized-stocks",
                chains: &base,
                min_tier: Some("free"),
            },
            OfferedPackage {
                package_id: "dialectic/usd-yield",
                chains: &base,
                min_tier: Some("basic"),
            },
            OfferedPackage {
                package_id: "dialectic/hyperliquid-perps",
                chains: &[999],
                min_tier: Some("free"),
            },
            OfferedPackage {
                package_id: "dialectic/silent",
                chains: &base,
                min_tier: None,
            },
            OfferedPackage {
                package_id: "stranger/unpinned",
                chains: &base,
                min_tier: Some("free"),
            },
        ];
        let unpinned = vec!["stranger/unpinned 0x1234 (no pin)".to_string()];
        let page_base = [
            "dialectic/starter-kit",
            "dialectic/basic-ops-subscribe",
            "dialectic/gas-top-up",
            "dialectic/tokenized-stocks",
        ];
        assert_eq!(
            first_setup_defaults(8453, &catalog, &unpinned, None),
            page_base
        );
        assert_eq!(
            first_setup_defaults(8453, &catalog, &unpinned, Some("free")),
            page_base
        );
        // An access code whose perk includes Basic: the page offers and
        // selects Basic packages too.
        let with_basic = first_setup_defaults(8453, &catalog, &unpinned, Some("basic"));
        assert!(
            with_basic.contains(&"dialectic/usd-yield".to_string()),
            "{with_basic:?}"
        );
        // Ethereum: no billing rail; Gas Top Up still on, Token Transfers off.
        assert_eq!(
            first_setup_defaults(1, &catalog, &unpinned, None),
            ["dialectic/starter-kit", "dialectic/gas-top-up"]
        );
        // No catalog: only what the chain requires (what the page records
        // when the catalog lists nothing).
        assert_eq!(
            first_setup_defaults(8453, &[], &[], None),
            required_package_ids(8453)
        );
    }

    fn selected() -> SetupPlan {
        SetupPlan {
            package_ids: vec!["curator/strategy-one".into()],
            proposal_transport: ProposalTransport::OwnerExport,
        }
    }

    #[test]
    fn execution_requirements_keep_the_subscription_rail_on_its_hub() {
        assert_eq!(
            required_package_ids(1),
            vec![super::super::corridor::STARTER_KIT]
        );
        assert_eq!(
            required_package_ids(8453),
            vec![
                super::super::corridor::STARTER_KIT,
                super::super::corridor::BASIC_OPS
            ]
        );
        assert_eq!(
            default_for_chain("mainnet").unwrap().package_ids,
            required_package_ids(1)
        );
        assert!(required_package_ids(999).is_empty());
    }

    #[test]
    fn package_readiness_distinguishes_missing_selection_install_and_chain() {
        fn installed(id: &str, chain: u64) -> crate::packages::registry::InstalledPackage {
            let mut v = crate::packages::test_support::demo_manifest(id, None);
            let section = v["chains"]["8453"].take();
            v["chains"] = serde_json::json!({chain.to_string():section});
            crate::packages::test_support::sign_manifest(
                &mut v,
                crate::packages::test_support::VECTORS_KEY,
            );
            crate::packages::registry::InstalledPackage {
                package_id: id.into(),
                version: "test".into(),
                installed_at_unix: 0,
                api_key: None,
                content_hash: None,
                signed_manifest: None,
                manifest: serde_json::from_value(v).unwrap(),
            }
        }
        let mut plan = default_for_chain("mainnet").unwrap();
        plan.package_ids.extend(
            [
                "dialectic/eth-yield",
                "dialectic/gas-top-up",
                "dialectic/erc20-transfers",
            ]
            .map(str::to_owned),
        );
        let packages: Vec<_> = plan.package_ids.iter().map(|id| installed(id, 1)).collect();
        assert!(package_readiness(Some(&plan), 1, &packages, true, true).ready);
        let no_selection = package_readiness(Some(&plan), 1, &packages, false, true);
        assert!(no_selection.error.unwrap().contains("not confirmed"));
        let absent = package_readiness(Some(&plan), 1, &packages[..1], true, true);
        assert_eq!(absent.missing_packages.len(), 3);
        assert!(
            !absent
                .missing_packages
                .contains(&super::super::corridor::STARTER_KIT.to_owned())
        );
        let mut old = plan.clone();
        old.package_ids
            .push(super::super::corridor::BASIC_OPS.into());
        let mut old_installs = packages.clone();
        old_installs.push(installed(super::super::corridor::BASIC_OPS, 8453));
        let unsupported = package_readiness(Some(&old), 1, &old_installs, true, true);
        assert_eq!(
            unsupported.unsupported_packages,
            vec![super::super::corridor::BASIC_OPS]
        );
        assert!(unsupported.missing_packages.is_empty());
        assert!(unsupported.error.unwrap().contains("no supported section"));
        assert_eq!(
            old.package_ids.last().unwrap(),
            super::super::corridor::BASIC_OPS
        ); // never rewrite it
        let base = default_for_chain("base").unwrap();
        assert!(
            !package_readiness(
                Some(&base),
                8453,
                &[installed(super::super::corridor::STARTER_KIT, 8453)],
                true,
                true
            )
            .ready
        );
        assert!(!package_readiness(None, 1, &packages, true, true).ready);
    }

    #[test]
    fn qualified_unique_bounded_package_ids_and_transport_are_required() {
        let mut plan = selected();
        assert!(plan.validate("hyperevm").is_ok());
        // HyperEVM's Safe Transaction Service is verified, so safe_service is valid there;
        // the refusal still stands for a chain with no service.
        plan.proposal_transport = ProposalTransport::SafeService;
        assert!(
            plan.validate("hyperevm").is_ok(),
            "safe_service must be accepted on a chain whose service is verified"
        );
        assert!(
            plan.validate("optimism")
                .unwrap_err()
                .contains("owner_export"),
            "and still refused where there is no service to propose to"
        );
        plan.proposal_transport = ProposalTransport::OwnerExport;
        for bad in [
            "plain",
            "/name",
            "curator/",
            "../name",
            "a/b/c",
            "a/../b",
            "a/name.json",
            "a/name space",
        ] {
            plan.package_ids = vec![bad.into()];
            assert!(plan.validate("base").is_err(), "{bad}");
        }
        plan.package_ids = vec![];
        assert!(plan.validate("base").is_err());
        plan.package_ids = vec!["a/b".into(), "a/b".into()];
        assert!(plan.validate("base").is_err());
        plan.package_ids = (0..17).map(|n| format!("a/p{n}")).collect();
        assert!(plan.validate("base").is_err());
    }

    #[test]
    fn extended_networks_never_inherit_working_kit_packages() {
        assert_eq!(default_for_chain("ethereum"), default_for_chain("mainnet"));
        assert_eq!(default_for_chain("base").unwrap().package_ids.len(), 2);
        for chain in ["hyperevm", "optimism", "robinhood", "unknown"] {
            assert!(default_for_chain(chain).is_none(), "{chain}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve(dir.path(), "hyperevm").unwrap().is_none());
        assert!(path(dir.path(), "../../base").is_err());
        assert_eq!(
            path(dir.path(), "ethereum").unwrap(),
            path(dir.path(), "mainnet").unwrap()
        );
    }

    #[test]
    fn persisted_plan_is_atomic_idempotent_and_cannot_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let original = selected();
        record(dir.path(), "hyperevm", &original).unwrap();
        record(dir.path(), "hypeevm", &original).unwrap();
        let mut different = original.clone();
        different.package_ids.push("curator/second".into());
        assert!(save(dir.path(), "hyperevm", &different).is_err());
        assert_eq!(load(dir.path(), "hyperevm").unwrap(), Some(original));
        assert_eq!(
            std::fs::read_dir(dir.path().join("setup-plans"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn malformed_or_unreadable_state_never_resolves_to_standard_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path(), "base").unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for bytes in [
            "{",
            r#"{"package_ids":[],"proposal_transport":"safe_service"}"#,
            r#"{"package_ids":["a/b"],"proposal_transport":"safe_service","ignored":true}"#,
        ] {
            std::fs::write(&file, bytes).unwrap();
            assert!(resolve(dir.path(), "base").is_err());
            assert!(record(dir.path(), "base", &default_for_chain("base").unwrap()).is_err());
        }
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(load(dir.path(), "base").is_err());
    }

    #[test]
    fn legacy_receipts_allow_only_the_existing_standard_scope() {
        use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        for chain in ["base", "hyperevm"] {
            store
                .put(&Receipt {
                    state: QuickSetupState::CollectInputs,
                    chain: chain.into(),
                    predicted: None,
                    actual: None,
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: None,
                })
                .unwrap();
            assert!(
                record(dir.path(), chain, &selected())
                    .unwrap_err()
                    .contains("receipts")
            );
        }
        record(dir.path(), "base", &default_for_chain("base").unwrap()).unwrap();
    }

    #[test]
    fn concurrent_different_plans_never_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for id in ["a/first", "a/second"] {
            let state = dir.path().to_owned();
            let start = start.clone();
            handles.push(std::thread::spawn(move || {
                let plan = SetupPlan {
                    package_ids: vec![id.into()],
                    proposal_transport: ProposalTransport::OwnerExport,
                };
                start.wait();
                record(&state, "hyperevm", &plan)
            }));
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let recorded = load(dir.path(), "hyperevm").unwrap().unwrap();
        assert!(matches!(
            recorded.package_ids[0].as_str(),
            "a/first" | "a/second"
        ));
    }

    #[test]
    fn selection_marker_binds_exact_scope_and_never_infers_default_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let plan = default_for_chain("base").unwrap();
        record(dir.path(), "base", &plan).unwrap();
        assert!(!selection_recorded(dir.path(), "base").unwrap());
        mark_selection_recorded(dir.path(), "base").unwrap();
        assert!(selection_recorded(dir.path(), "base").unwrap());
        let mut different = plan.clone();
        different.package_ids.push("dialectic/gas-top-up".into());
        std::fs::write(
            path(dir.path(), "base").unwrap(),
            serde_json::to_vec(&different).unwrap(),
        )
        .unwrap();
        assert!(!selection_recorded(dir.path(), "base").unwrap());
        std::fs::write(selection_path(dir.path(), "base").unwrap(), b"corrupt").unwrap();
        assert!(selection_recorded(dir.path(), "base").is_err());
    }

    #[test]
    fn explicit_amendment_preserves_receipts_and_refuses_after_proposal() {
        use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
        let dir = tempfile::tempdir().unwrap();
        let original = default_for_chain("base").unwrap();
        record(dir.path(), "base", &original).unwrap();
        let mut changed = original.clone();
        changed.package_ids.push("dialectic/gas-top-up".into());
        assert!(select_before_composition(dir.path(), "base", &changed, &PRE_REVIEW).is_err());
        let store = Store::new(dir.path().join("quick-setup"));
        for step in [
            QuickSetupState::CollectInputs,
            QuickSetupState::CuratorKeyMinted,
        ] {
            store
                .put(&Receipt {
                    state: step,
                    chain: "base".into(),
                    predicted: None,
                    actual: None,
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: None,
                })
                .unwrap();
        }
        let before = std::fs::read_dir(dir.path().join("quick-setup"))
            .unwrap()
            .count();
        select_before_composition(dir.path(), "base", &changed, &PRE_REVIEW).unwrap();
        assert_eq!(load(dir.path(), "base").unwrap(), Some(changed.clone()));
        assert!(
            store
                .get("base", QuickSetupState::CollectInputs)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .get("base", QuickSetupState::CuratorKeyMinted)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            std::fs::read_dir(dir.path().join("quick-setup"))
                .unwrap()
                .count(),
            before
        );
        assert!(record(dir.path(), "base", &original).is_err());
        let mut route_change = changed.clone();
        // Flip away from the default (the Safe app queue) so this is a real route change.
        route_change.proposal_transport = ProposalTransport::OwnerExport;
        assert!(select_before_composition(dir.path(), "base", &route_change, &PRE_REVIEW).is_err());
        store
            .put(&Receipt {
                state: QuickSetupState::BatchProposed,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        assert!(
            select_before_composition(
                dir.path(),
                "base",
                &original,
                &LiveSetupFacts {
                    initial_binding: true,
                    ..PRE_REVIEW
                }
            )
            .is_err()
        );
        assert_eq!(load(dir.path(), "base").unwrap(), Some(changed));
    }

    #[test]
    fn transport_switch_preserves_scope_selection_and_existing_receipts() {
        use super::super::quick_setup::{QuickSetupState, Receipt, Store};
        let dir = tempfile::tempdir().unwrap();
        let original = default_for_chain("base").unwrap();
        record(dir.path(), "base", &original).unwrap();
        mark_selection_recorded(dir.path(), "base").unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        let receipt = Receipt {
            state: QuickSetupState::ProposerSet,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        store.put(&receipt).unwrap();
        let switched = use_owner_export_before_review(dir.path(), "base").unwrap();
        assert_eq!(switched.package_ids, original.package_ids);
        assert_eq!(switched.proposal_transport, ProposalTransport::OwnerExport);
        assert!(selection_recorded(dir.path(), "base").unwrap());
        assert_eq!(
            store
                .get("base", QuickSetupState::ProposerSet)
                .unwrap()
                .unwrap(),
            receipt
        );
        store
            .put(&Receipt {
                state: QuickSetupState::BatchProposed,
                ..receipt
            })
            .unwrap();
        assert!(use_owner_export_before_review(dir.path(), "base").is_err());
    }

    const PRE_REVIEW: LiveSetupFacts = LiveSetupFacts {
        live_root_zero: true,
        initial_binding: false,
        rootfile: false,
    };

    fn put(dir: &std::path::Path, chain: &str, state: super::super::quick_setup::QuickSetupState) {
        super::super::quick_setup::Store::new(dir.join("quick-setup"))
            .put(&super::super::quick_setup::Receipt {
                state,
                chain: chain.into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }

    #[test]
    fn the_stage_is_read_from_receipts_and_live_facts() {
        use super::super::quick_setup::QuickSetupState;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            setup_stage(dir.path(), "base", &PRE_REVIEW).unwrap(),
            SetupStage::BeforeReview
        );
        put(dir.path(), "base", QuickSetupState::BatchProposed);
        assert_eq!(
            setup_stage(dir.path(), "base", &PRE_REVIEW).unwrap(),
            SetupStage::CompleteWithoutRoot,
            "module and operator landed, nothing rooted, nothing awaiting owners"
        );
        let bound = LiveSetupFacts {
            initial_binding: true,
            ..PRE_REVIEW
        };
        assert_eq!(
            setup_stage(dir.path(), "base", &bound).unwrap(),
            SetupStage::BoundInitialBatch
        );
        for rooted in [
            LiveSetupFacts {
                live_root_zero: false,
                ..PRE_REVIEW
            },
            LiveSetupFacts {
                rootfile: true,
                ..PRE_REVIEW
            },
        ] {
            assert_eq!(
                setup_stage(dir.path(), "base", &rooted).unwrap(),
                SetupStage::Rooted
            );
        }
    }

    #[test]
    fn a_boundary_check_writes_nothing() {
        use super::super::quick_setup::QuickSetupState;
        let dir = tempfile::tempdir().unwrap();
        let original = default_for_chain("base").unwrap();
        record(dir.path(), "base", &original).unwrap();
        put(dir.path(), "base", QuickSetupState::CollectInputs);
        let mut changed = original.clone();
        changed.package_ids.push("dialectic/gas-top-up".into());
        let before = std::fs::read(path(dir.path(), "base").unwrap()).unwrap();
        assert_eq!(
            check_selection_boundary(dir.path(), "base", &changed, &PRE_REVIEW).unwrap(),
            SetupStage::BeforeReview
        );
        let bound = LiveSetupFacts {
            initial_binding: true,
            ..PRE_REVIEW
        };
        let refused = check_selection_boundary(dir.path(), "base", &changed, &bound).unwrap_err();
        assert!(
            !refused.contains("owner-approved root update flow"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read(path(dir.path(), "base").unwrap()).unwrap(),
            before
        );
        assert!(!selection_recorded(dir.path(), "base").unwrap());
    }

    #[test]
    fn setup_that_finished_without_a_root_reopens_the_explicit_selection() {
        use super::super::quick_setup::QuickSetupState;
        let dir = tempfile::tempdir().unwrap();
        let original = default_for_chain("mainnet").unwrap();
        record(dir.path(), "mainnet", &original).unwrap();
        put(dir.path(), "mainnet", QuickSetupState::CollectInputs);
        put(dir.path(), "mainnet", QuickSetupState::BatchProposed);
        let mut first_packages = original.clone();
        first_packages
            .package_ids
            .push("dialectic/usd-yield".into());
        assert_eq!(
            select_before_composition(dir.path(), "mainnet", &first_packages, &PRE_REVIEW).unwrap(),
            SetupStage::CompleteWithoutRoot
        );
        assert_eq!(
            load(dir.path(), "mainnet").unwrap(),
            Some(first_packages.clone())
        );
        assert!(selection_recorded(dir.path(), "mainnet").unwrap());
        // Still the same owner submission route; never a transport change.
        let mut other_route = first_packages.clone();
        // Away from the default (the Safe app queue).
        other_route.proposal_transport = ProposalTransport::OwnerExport;
        assert!(
            select_before_composition(dir.path(), "mainnet", &other_route, &PRE_REVIEW).is_err()
        );
        // Once a reviewed batch is bound or a root is live, it is closed again.
        for closed in [
            LiveSetupFacts {
                initial_binding: true,
                ..PRE_REVIEW
            },
            LiveSetupFacts {
                live_root_zero: false,
                ..PRE_REVIEW
            },
        ] {
            assert!(select_before_composition(dir.path(), "mainnet", &original, &closed).is_err());
        }
        assert_eq!(load(dir.path(), "mainnet").unwrap(), Some(first_packages));
    }

    #[test]
    fn marker_retirement_keeps_a_matching_marker_and_removes_a_stale_one() {
        let dir = tempfile::tempdir().unwrap();
        let plan = default_for_chain("base").unwrap();
        record(dir.path(), "base", &plan).unwrap();
        let marker = pending_marker_path(dir.path(), "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        assert!(
            !retire_marker_if_stale(dir.path(), "base", "demo").unwrap(),
            "no marker"
        );
        std::fs::write(&marker, serde_json::to_vec(&plan).unwrap()).unwrap();
        assert!(!retire_marker_if_stale(dir.path(), "base", "demo").unwrap());
        assert!(
            marker.exists(),
            "a marker equal to the plan is a live selection"
        );
        let mut stale = plan.clone();
        stale.package_ids.push("dialectic/gas-top-up".into());
        std::fs::write(&marker, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(retire_marker_if_stale(dir.path(), "base", "demo").unwrap());
        assert!(!marker.exists());
        std::fs::write(&marker, b"corrupt").unwrap();
        assert!(
            retire_marker_if_stale(dir.path(), "base", "demo").unwrap(),
            "unreadable is stale"
        );
        assert!(
            !retire_pending_marker(dir.path(), "demo").unwrap(),
            "already gone"
        );
    }

    #[test]
    fn installed_presence_checks_entire_explicit_scope() {
        let plan = SetupPlan {
            package_ids: vec!["a/b".into(), "a/c".into()],
            proposal_transport: ProposalTransport::OwnerExport,
        };
        assert!(!plan.all_installed(["a/b", "unrelated/package"]));
        assert!(plan.all_installed(["a/c", "a/b", "unrelated/package"]));
        assert!(
            !SetupPlan {
                package_ids: vec![],
                ..plan
            }
            .all_installed(Vec::<String>::new())
        );
    }

    #[test]
    fn every_stage_names_a_step_that_works_there() {
        for (stage, tool) in [
            (SetupStage::BeforeReview, "select_setup_packages"),
            (SetupStage::CompleteWithoutRoot, "select_setup_packages"),
            (SetupStage::BoundInitialBatch, "run_quick_setup"),
            (SetupStage::Rooted, "compose_root"),
        ] {
            let remedy = stage_remedy(stage, "mainnet");
            assert_eq!(remedy.next_action["tool"], tool, "{stage:?}");
            assert!(
                !remedy.message.contains("root update flow"),
                "{stage:?}: {}",
                remedy.message
            );
            assert!(
                !remedy.message.contains('_'),
                "no tool names in the sentence: {}",
                remedy.message
            );
            assert!(
                !remedy.message.contains("Safe owners"),
                "speak to the user, never imply co-owners: {}",
                remedy.message
            );
            let data = stage_refusal_data(stage, "mainnet");
            assert_eq!(data["code"], "setup_stage");
            assert_eq!(data["next_action"], remedy.next_action);
        }
    }

    #[test]
    fn switching_to_the_safe_app_rewrites_plan_and_both_selection_markers() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        // The default is the queue; start from an explicit file route.
        let mut plan = default_for_chain("base").unwrap();
        assert_eq!(plan.proposal_transport, ProposalTransport::SafeService);
        plan.proposal_transport = ProposalTransport::OwnerExport;
        record(state, "base", &plan).unwrap();
        mark_selection_recorded(state, "base").unwrap();
        let pending = state
            .join("setup-selection-pending")
            .join(hex::encode("base-safe"));
        std::fs::create_dir_all(pending.parent().unwrap()).unwrap();
        std::fs::write(&pending, serde_json::to_vec(&plan).unwrap()).unwrap();

        let switched = use_safe_service_with_selection(state, "base", "base-safe").unwrap();
        assert_eq!(switched.proposal_transport, ProposalTransport::SafeService);
        assert_eq!(
            switched.package_ids, plan.package_ids,
            "the reviewed scope is unchanged"
        );
        assert_eq!(load(state, "base").unwrap(), Some(switched.clone()));
        assert!(
            selection_recorded(state, "base").unwrap(),
            "compose must not refuse after the switch"
        );
        let marked: SetupPlan = serde_json::from_slice(&std::fs::read(&pending).unwrap()).unwrap();
        assert_eq!(marked, switched);
        // Idempotent.
        assert_eq!(
            use_safe_service_with_selection(state, "base", "base-safe").unwrap(),
            switched
        );
    }

    #[test]
    fn switching_without_a_recorded_plan_writes_the_default_with_the_safe_app_route() {
        let dir = tempfile::tempdir().unwrap();
        let switched = use_safe_service_with_selection(dir.path(), "mainnet", "main-safe").unwrap();
        assert_eq!(switched.proposal_transport, ProposalTransport::SafeService);
        assert_eq!(
            switched.package_ids,
            default_for_chain("mainnet").unwrap().package_ids
        );
        assert!(
            !selection_recorded(dir.path(), "mainnet").unwrap(),
            "no marker is invented"
        );
    }

    #[test]
    fn switching_refuses_a_pending_selection_with_other_packages() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let plan = default_for_chain("base").unwrap();
        record(state, "base", &plan).unwrap();
        let mut other = plan.clone();
        other.package_ids.push("dialectic/gas-top-up".into());
        let pending = state
            .join("setup-selection-pending")
            .join(hex::encode("base-safe"));
        std::fs::create_dir_all(pending.parent().unwrap()).unwrap();
        std::fs::write(&pending, serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(use_safe_service_with_selection(state, "base", "base-safe").is_err());
        assert_eq!(
            load(state, "base").unwrap(),
            Some(plan),
            "nothing was written"
        );
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "setup_plan_identity_tests.rs"]
mod identity_tests;

#[cfg(test)]
mod v18ab_only_needs_install_tests {
    use super::*;

    fn plan(ids: &[&str]) -> SetupPlan {
        SetupPlan {
            package_ids: ids.iter().map(|s| s.to_string()).collect(),
            proposal_transport: ProposalTransport::SafeService,
        }
    }

    /// A selection whose only gap is packages not installed yet is preparation (the run
    /// installs them), flagged so the owner page offers to continue. Still not ready.
    #[test]
    fn missing_packages_alone_are_preparation_not_a_selection_error() {
        let p = plan(&["dialectic/starter-kit", "dialectic/erc20-transfers"]);
        let r = package_readiness(Some(&p), 1, &[], true, false);
        assert!(!r.ready);
        assert!(r.only_needs_install, "{r:?}");
        assert_eq!(r.missing_packages.len(), 2, "{r:?}");
    }

    /// A real selection problem is never hidden behind "only needs install".
    #[test]
    fn a_real_selection_problem_is_not_flagged_as_install_only() {
        let p = plan(&["dialectic/erc20-transfers"]); // starter-kit required on chain 1
        let r = package_readiness(Some(&p), 1, &[], true, false);
        assert!(!r.ready);
        assert!(!r.only_needs_install, "{r:?}");
        let unconfirmed =
            package_readiness(Some(&plan(&["dialectic/starter-kit"])), 1, &[], false, true);
        assert!(!unconfirmed.only_needs_install, "{unconfirmed:?}");
    }
}

#[cfg(test)]
#[path = "setup_plan_add_network_tests.rs"]
mod add_network_tests;
