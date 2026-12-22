//! Read-only subscription approval prerequisites and operator continuation.
//! The actual model is signed-package root -> module management approval ->
//! separately requested issuer collection. This module produces NO owner
//! IERC20.approve call and never simulates, signs, sends, collects or persists.
use crate::{
    chain::module::{IMakinaXModule, ISafe},
    instructions::{ActionKind, InstructionLibrary},
    onboard::{corridor::BASIC_OPS, subscription_consent as consent},
    packages::{
        catalog::Catalog,
        registry::{InstalledPackage, PackageRegistry},
    },
    pipeline::PipelineCtx,
    tools::{BillingStatusArgs, Service},
    writes::{CallSpec, build::build_call},
};
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    providers::Provider,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
type Result<T> = std::result::Result<T, String>;
/// The plan's issuer (the curator) did not give a reported answer.
/// Transient: the renewal check asks again on its next run.
pub const ISSUER_UNAVAILABLE: &str =
    "The plan's issuer didn't answer just now; Orbit will try again.";
/// The curator answered, and its key is not tied to the paying Safe.
pub const BINDING_MISMATCH: &str = "This plan's key isn't tied to the paying Safe.";
/// The same issuer is registered for this Safe more than once.
pub const DUPLICATE_ISSUERS: &str =
    "This plan's issuer is registered more than once for the paying Safe.";
/// The signed package cannot pay as published; only its publisher's
/// corrected release can. The owner page names this refusal by its typed code
/// (`package_update_required`), never by these words.
pub const PACKAGE_UPDATE_REQUIRED: &str = "Signed subscription accounting is empty or not fixed; the corrected publisher-signed package is required (no unsigned substitute)";
/// The same refusal when the INSTALLED package is fine and the Safe's
/// active signed instructions were composed from an older version of it.
/// The next permissions update brings the installed version in. Named by
/// its typed code (`permissions_update_required`), never by these words.
pub const PERMISSIONS_UPDATE_REQUIRED: &str = "The Safe's active signed subscription accounting predates the installed signed package; the next permissions update (compose_root, then Pending changes) brings it in";
/// The installed subscription package is not the version the
/// curator signed now (a stale install). Reinstalling it brings the signed
/// version in. Named by its typed code (`package_reinstall_required`).
pub const INSTALLED_PACKAGE_STALE: &str = "Installed subscription package does not match the current signed version; install/review the verified update before composing";

alloy::sol! {
    #[sol(rpc)]
    interface ISubscriptionAllowance {
        function allowance(address owner, address spender) external view returns (uint256);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    NeedsRoot,
    Ready,
    AlreadyApproved,
    AlreadyActive,
    ReconcileRequired,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PackageSnapshot {
    pub package_id: String,
    pub version: String,
    pub content_hash: String,
    pub curator: String,
    pub signer: Address,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Allowance {
    pub token: Address,
    pub owner: Address,
    pub spender: Address,
    pub current_raw: String,
    pub expected_raw: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Continuation {
    pub call: CallSpec,
    pub management_leaf: B256,
    pub accounting_leaf: B256,
    pub calldata_hash: B256,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema_version: u32,
    pub payment: consent::Reference,
    pub tier: String,
    pub confirmed_quote: consent::Quote,
    pub package: PackageSnapshot,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewal_period: Option<crate::onboard::paid_progress::PaymentPeriod>,
    pub observed_block: u64,
    pub module_code_hash: B256,
    pub module_enabled: bool,
    pub operator: Option<Address>,
    pub operator_enabled: bool,
    pub installed_root: B256,
    pub required_root: Option<B256>,
    /// Whether this Safe has a real (non-placeholder) instruction library
    /// loaded at all.
    ///
    /// `required_root` is absent when Orbit could not read its copy (updating
    /// it is the answer) or when the copy is current and holds no leaf that
    /// can approve these exact terms (updating would change nothing).
    #[serde(default)]
    pub library_present: bool,
    pub allowance: Allowance,
    pub continuation: Option<Continuation>,
    pub expires_at: i64,
    pub digest: String,
}
struct Observation {
    block: u64,
    module_code_hash: B256,
    module_enabled: bool,
    operator_enabled: bool,
    installed_root: B256,
    allowance: U256,
    issuer_active: bool,
    renewal_period: Option<crate::onboard::paid_progress::PaymentPeriod>,
    unresolved_payment: bool,
}

fn recovery_required(
    ctx: &PipelineCtx,
    reviewed: &consent::Review,
    tier: &str,
    issuer_active: bool,
    renewal_period: Option<&crate::onboard::paid_progress::PaymentPeriod>,
) -> Result<bool> {
    let mut required = false;
    for previous_tier in ["basic", "pro"] {
        if let Some(p) = crate::onboard::paid_progress::load(
            &ctx.settings.state_dir(),
            reviewed.quote.payer.safe_address,
            &reviewed.quote.curator,
            &reviewed.quote.endpoint,
            previous_tier,
        )? {
            if p.safe != reviewed.quote.payer.safe_address
                || p.curator != reviewed.quote.curator
                || p.endpoint != reviewed.quote.endpoint
                || p.tier != previous_tier
            {
                return Err(
                    "Prior subscription payment scope is inconsistent; reconcile local state"
                        .into(),
                );
            }
            if !matches!(
                p.state.as_str(),
                "sending"
                    | "pending"
                    | "awaiting_index"
                    | "unknown"
                    | "active"
                    | "expired"
                    | "not_collected"
            ) {
                return Err(
                    "Prior subscription payment status is unknown; reconcile before approval"
                        .into(),
                );
            }
            required |= matches!(
                p.state.as_str(),
                "sending" | "pending" | "awaiting_index" | "unknown"
            ) || (!issuer_active
                && previous_tier == tier
                && !crate::onboard::paid_progress::renewal_allowed(
                    &p,
                    reviewed
                        .confirmed_at
                        .ok_or("Subscription consent missing")?,
                    renewal_period,
                )
                && crate::onboard::paid_progress::blocks(
                    &p,
                    reviewed
                        .confirmed_at
                        .ok_or("Subscription consent missing")?,
                ));
        }
    }
    Ok(required)
}

/// Fields that DESCRIBE Orbit rather than the approval, and are re-read
/// live every time the plan is shown. They are excluded from the digest by
/// name, because a field that is not part of what the owners authorise must
/// not be able to invalidate what they authorised.
///
/// The digest is taken over the whole struct, so a presentational field added
/// to `Plan` is added to this list, not to the authority.
const DERIVED_FIELDS: &[&str] = &["library_present"];

/// THE digest. Public because the validator must compute the SAME one:
/// `subscription_checkout_tools::valid` recomputes it through this function.
pub fn digest(plan: &Plan) -> Result<String> {
    let mut payload = plan.clone();
    payload.digest.clear();
    // Advancing the observation block alone is not a changed approval effect.
    payload.observed_block = 0;
    let mut value = serde_json::to_value(&payload).map_err(|_| "Invalid subscription plan")?;
    if let Some(object) = value.as_object_mut() {
        for field in DERIVED_FIELDS {
            object.remove(*field);
        }
    }
    Ok(format!(
        "{:x}",
        keccak256(
            [
                b"makinax-subscription-approval/1\n".as_slice(),
                &serde_jcs::to_vec(&value).map_err(|_| "Invalid subscription plan")?
            ]
            .concat()
        )
    ))
}
fn payer(ctx: &PipelineCtx, expected: &consent::Reference) -> Result<()> {
    expected.payer.validate()?;
    let cfg = ctx
        .settings
        .machines
        .get(&expected.payer.safe)
        .ok_or("Select the exact configured Base payer")?;
    if cfg.safe != expected.payer.safe_address
        || cfg.module != expected.payer.module_address
        || cfg.chain != expected.payer.chain
        || crate::chain::chain_id_for(&cfg.chain) != Some(expected.payer.chain_id)
    {
        return Err("Subscription payer configuration changed".into());
    }
    Ok(())
}
fn installed(ctx: &PipelineCtx, payment: &consent::Reference) -> Result<InstalledPackage> {
    // Registry filenames predate exact Safe storage. Refuse a configured name
    // collision instead of attributing a different Safe's package authority.
    let normalize = |name: &str| {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    if ctx
        .settings
        .machines
        .keys()
        .filter(|name| normalize(name) == normalize(&payment.payer.safe))
        .count()
        != 1
    {
        return Err(
            "Package registry Safe-name collision; resolve configuration before checkout".into(),
        );
    }
    let packages = PackageRegistry::new(ctx.settings.registry_dir())
        .list(&payment.payer.safe)
        .map_err(|_| "Installed subscription package registry unavailable")?;
    let mut candidates = packages.into_iter().filter(|p| p.package_id == BASIC_OPS);
    let package = candidates.next().ok_or("Install the verified signed basic-ops-subscribe package on this Base Safe before preparing its root")?;
    if candidates.next().is_some() {
        return Err("Duplicate subscription package registry entries".into());
    }
    Ok(with_verified_manifest(
        package,
        &ctx.settings.packages.trusted_curators,
    ))
}

/// Every later read (the compose pin, positions, the curator re-check) uses
/// the manifest read from the record's pin-verified signed bytes, not the
/// typed copy saved at install, which an older Orbit may have written.
/// Records without verifiable bytes are left as they are: `package_snapshot`
/// refuses an untrusted one and keeps the saved-copy compare for the rest.
fn with_verified_manifest(
    mut package: InstalledPackage,
    trusted: &std::collections::BTreeMap<String, Address>,
) -> InstalledPackage {
    if let crate::packages::registry::InstallTrust::Pinned(m) = package.pinned_trust(trusted) {
        package.manifest = *m;
    }
    package
}
fn package_snapshot(
    ctx: &PipelineCtx,
    current: &Catalog,
    installed: &InstalledPackage,
    quote: &consent::Quote,
) -> Result<PackageSnapshot> {
    let manifest = current.find(BASIC_OPS).map_err(|_| "Current signed subscription package unavailable; finish publisher signing before checkout")?;
    // The one shared pin rule, not a copy of it.
    if !crate::packages::catalog::is_pinned(&ctx.settings.packages.trusted_curators, manifest)
        || manifest.curator.id != quote.curator
    {
        return Err("Subscription package issuer is not the reviewed pinned curator".into());
    }
    let content_hash = current
        .content_hashes
        .get(BASIC_OPS)
        .filter(|h| h.parse::<B256>().is_ok())
        .ok_or("Signed subscription package content hash unavailable")?;
    // Compare what the installed record's SIGNED bytes say, read by this
    // Orbit, not the typed copy saved at install: that copy drops any field
    // the Orbit of that day did not know, so after an upgrade it differs from
    // an identical signed package and would ask for a needless reinstall.
    // Older records without signed bytes keep the saved-copy compare.
    let installed_manifest = match installed.pinned_trust(&ctx.settings.packages.trusted_curators) {
        crate::packages::registry::InstallTrust::Pinned(m) => *m,
        crate::packages::registry::InstallTrust::NeedsReverification => installed.manifest.clone(),
        crate::packages::registry::InstallTrust::Untrusted(_) => {
            return Err(INSTALLED_PACKAGE_STALE.into());
        }
    };
    if installed.package_id != manifest.package_id
        || installed.version != manifest.version
        || installed_manifest.version != manifest.version
        || installed.content_hash.as_ref() != Some(content_hash)
        || serde_json::to_value(&installed_manifest).ok() != serde_json::to_value(manifest).ok()
    {
        return Err(INSTALLED_PACKAGE_STALE.into());
    }
    if manifest.chain_section(8453).is_none() {
        return Err("Signed subscription package has no Base approval authority".into());
    }
    Ok(PackageSnapshot {
        package_id: manifest.package_id.clone(),
        version: manifest.version.clone(),
        content_hash: content_hash.clone(),
        curator: manifest.curator.id.clone(),
        signer: manifest.curator.pubkey,
    })
}

fn continuation(
    ctx: &PipelineCtx,
    reference: &consent::Reference,
    package: &InstalledPackage,
    lib: &InstructionLibrary,
    now: i64,
) -> Result<Option<Continuation>> {
    let provenance = ctx
        .provenance
        .read()
        .map_err(|_| "Package provenance unavailable")?
        .get(&reference.payer.safe)
        .cloned()
        .unwrap_or_default();
    continuation_with_provenance(ctx, reference, package, lib, &provenance, now).map_err(|e| {
        if e == PACKAGE_UPDATE_REQUIRED && active_predates_installed(ctx, reference, package, lib) {
            PERMISSIONS_UPDATE_REQUIRED.into()
        } else {
            e
        }
    })
}

/// Whether the payment records leave this plan's payment still to be made: none for the plan, or
/// one that collected nothing, and no payment of the other plan under way. A record that can't be
/// read is `false`.
fn nothing_paid_yet(state: &std::path::Path, quote: &consent::Quote, tier: &str) -> bool {
    ["basic", "pro"].into_iter().all(|t| {
        match crate::onboard::paid_progress::load(
            state,
            quote.payer.safe_address,
            &quote.curator,
            &quote.endpoint,
            t,
        ) {
            Ok(None) => true,
            Ok(Some(p)) if t == tier => p.state == "not_collected",
            Ok(Some(p)) => matches!(p.state.as_str(), "not_collected" | "active" | "expired"),
            Err(_) => false,
        }
    })
}

/// Whether this plan payment waits only for the agent: the approval instruction for the exact
/// confirmed terms is in the Safe's active permissions, no refusal of its collection stands, and
/// no payment is under way or done. Local records only; anything unread or not confirmed is
/// `false`.
pub(crate) fn waits_for_agent(ctx: &PipelineCtx, payment: &consent::Reference, tier: &str) -> bool {
    let state = ctx.settings.state_dir();
    let now = chrono::Utc::now().timestamp();
    let Ok(reviewed) = consent::authorize(&state, payment, tier, now) else {
        return false;
    };
    if payer(ctx, payment).is_err()
        || consent::standing_refusal(&state, payment, tier).is_some()
        || !nothing_paid_yet(&state, &reviewed.quote, tier)
    {
        return false;
    }
    let Ok(package) = installed(ctx, payment) else {
        return false;
    };
    ctx.libraries
        .get(&payment.payer.safe)
        .filter(|l| !l.is_placeholder())
        .is_some_and(|lib| matches!(continuation(ctx, payment, &package, lib, now), Ok(Some(_))))
}

/// Which case an empty active accounting is. The ACTIVE root's
/// persisted composition, compared with what the INSTALLED package composes
/// from (its positions and its integrations pin).
fn active_predates_installed(
    ctx: &PipelineCtx,
    reference: &consent::Reference,
    package: &InstalledPackage,
    lib: &InstructionLibrary,
) -> bool {
    let stored = crate::compose::load_caliber_for_root(
        &ctx.settings.state_dir(),
        &reference.payer.safe,
        &format!("{:?}", lib.root()),
    );
    let default_source = crate::compose::configured_source(&ctx.settings);
    let default_ref = ctx
        .settings
        .compose
        .as_ref()
        .map(|c| c.integrations_ref.clone())
        .unwrap_or_else(|| crate::compose::REVIEWED_INTEGRATIONS_REF.to_string());
    let pin = package
        .manifest
        .metadata
        .integrations_ref
        .clone()
        .unwrap_or_else(|| format!("{default_source}@{default_ref}"));
    composed_from_other_version(stored.as_ref(), &package.manifest, &pin, &default_source)
}

/// Whether the active composition (`stored`) differs from what the
/// installed `manifest` composes at `installed_pin`. When nothing differs,
/// composing again gives the same empty accounting: only the publisher's
/// update helps. With no stored composition there is nothing to compare,
/// and the refusal keeps the publisher's case.
pub(crate) fn composed_from_other_version(
    stored: Option<&crate::compose::StoredCaliber>,
    manifest: &crate::packages::PackageManifest,
    installed_pin: &str,
    default_source: &str,
) -> bool {
    let Some(stored) = stored else {
        return false;
    };
    let same_pin = stored.integrations_ref.split('+').any(|raw| {
        let pin = if raw.contains('@') {
            raw.to_string()
        } else {
            format!("{default_source}@{raw}")
        };
        pin.eq_ignore_ascii_case(installed_pin)
    });
    if !same_pin {
        return true;
    }
    let Some(section) = manifest.chain_section(8453) else {
        return false;
    };
    section.positions.iter().any(|p| {
        let vars: std::collections::BTreeMap<String, String> = p
            .vars
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
            .collect();
        let group = p.group_id.clone().unwrap_or_else(|| "0".into());
        !stored.doc.positions.iter().any(|c| {
            c.position_id == p.position_id
                && c.instruction_key == p.instruction_key
                && c.group_id == group
                && c.vars == vars
                && c.position_tokens == p.position_tokens
                && c.tags == p.tags
        })
    })
}
fn continuation_with_provenance(
    ctx: &PipelineCtx,
    reference: &consent::Reference,
    package: &InstalledPackage,
    lib: &InstructionLibrary,
    provenance: &crate::packages::provenance::MachineProvenance,
    now: i64,
) -> Result<Option<Continuation>> {
    let cfg = &ctx.settings.machines[&reference.payer.safe];
    let positions: BTreeSet<_> = package
        .manifest
        .chain_section(8453)
        .ok_or("No Base package positions")?
        .positions
        .iter()
        .map(|p| p.position_id.clone())
        .collect();
    let mut candidates = Vec::new();
    for action in lib.iter().filter(|a| {
        a.kind == ActionKind::Management
            && positions.contains(&a.instruction.position_id.to_string())
    }) {
        // Same exact pinned instruction gate used at the actual send seam;
        // other tiers/revocations are not the reviewed approval.
        if consent::approval_reference(&ctx.settings.state_dir(), &reference.payer, action, now)
            .ok()
            .flatten()
            .as_ref()
            != Some(reference)
        {
            continue;
        }
        let accounting = lib.paired_accounting(&action.instruction.position_id.to_string()).map_err(|_| "Signed subscription accounting missing; install the corrected signed package and recompose")?;
        if accounting.instruction.commands.is_empty()
            || !accounting.params.is_empty()
            || !accounting.instruction.inputs_slots.is_empty()
            || accounting.instruction.position_id != action.instruction.position_id
        {
            return Err(PACKAGE_UPDATE_REQUIRED.into());
        }
        let call = CallSpec::ManagePosition {
            mgmt_action: action.qualified_name.clone(),
            mgmt_params: Default::default(),
            acct_action: Some(accounting.qualified_name.clone()),
            acct_params: Default::default(),
        };
        let built = build_call(cfg, lib, &call)
            .map_err(|_| "Signed subscription instruction could not be built")?;
        let actual = consent::approval_action(lib, &built, cfg, provenance)?
            .ok_or("Subscription instruction has no signed package provenance")?;
        if actual.leaf_hash != action.leaf_hash
            || consent::approval_reference(
                &ctx.settings.state_dir(),
                &reference.payer,
                actual,
                now,
            )?
            .as_ref()
                != Some(reference)
        {
            return Err("Subscription action authority changed during preparation".into());
        }
        candidates.push(Continuation {
            call,
            management_leaf: action.leaf_hash,
            accounting_leaf: accounting.leaf_hash,
            calldata_hash: keccak256(&built.data),
        });
    }
    if candidates.len() > 1 {
        return Err(
            "Ambiguous signed subscription approval actions; choose an unambiguous package/root"
                .into(),
        );
    }
    Ok(candidates.pop())
}

/// Validate the actual newly composed library BEFORE owner root review. The
/// caller supplies its real verified installed-package provenance, not the old
/// context's map. Does not compose, install, activate or invent a root.
pub fn validate_candidate(
    ctx: &PipelineCtx,
    reviewed: &Plan,
    fresh_library: &InstructionLibrary,
    composed_provenance: &crate::packages::provenance::MachineProvenance,
) -> Result<Continuation> {
    let now = chrono::Utc::now().timestamp();
    if reviewed.schema_version != 1
        || reviewed.digest != digest(reviewed)?
        || reviewed.expires_at <= now
        || fresh_library.is_placeholder()
    {
        return Err("Subscription candidate review expired or was modified".into());
    }
    payer(ctx, &reviewed.payment)?;
    let current = consent::authorize(
        &ctx.settings.state_dir(),
        &reviewed.payment,
        &reviewed.tier,
        now,
    )?;
    if !current.quote.matches_current(&reviewed.confirmed_quote) {
        return Err("Subscription candidate consent changed".into());
    }
    let package = installed(ctx, &reviewed.payment)?;
    if package.package_id != reviewed.package.package_id
        || package.version != reviewed.package.version
        || package.content_hash.as_ref() != Some(&reviewed.package.content_hash)
        || package.manifest.curator.id != reviewed.package.curator
        || package.manifest.curator.pubkey != reviewed.package.signer
    {
        return Err(
            "Subscription candidate signed package changed; review the verified update".into(),
        );
    }
    continuation_with_provenance(ctx, &reviewed.payment, &package, fresh_library, composed_provenance, now)?
        .ok_or_else(|| "The composed signed package cannot approve the exact reviewed subscription terms; do not submit this root, obtain a compatible signed package and review again".into())
}

fn assemble(
    ctx: &PipelineCtx,
    payment: &consent::Reference,
    tier: &str,
    current_quote: &consent::Quote,
    catalog: &Catalog,
    package: &InstalledPackage,
    observation: Observation,
) -> Result<Plan> {
    payer(ctx, payment)?;
    let now = chrono::Utc::now().timestamp();
    let reviewed = consent::authorize(&ctx.settings.state_dir(), payment, tier, now)?;
    if !reviewed.quote.matches_current(current_quote) {
        return Err("Subscription quote/catalog terms changed; review the new quote first".into());
    }
    let snapshot = package_snapshot(ctx, catalog, package, &reviewed.quote)?;
    let expected_raw = reviewed
        .quote
        .terms
        .amount_raw
        .parse::<U256>()
        .map_err(|_| "Invalid reviewed subscription amount")?;
    let spender = reviewed
        .quote
        .terms
        .spender
        .parse::<Address>()
        .map_err(|_| "Invalid reviewed subscription spender")?;
    let mut required_root = None;
    let mut library_present = false;
    let mut next = None;
    let status = if observation.unresolved_payment {
        Status::ReconcileRequired
    } else if observation.issuer_active {
        Status::AlreadyActive
    } else if observation.allowance == expected_raw {
        Status::AlreadyApproved
    } else {
        library_present = ctx
            .libraries
            .get(&payment.payer.safe)
            .is_some_and(|l| !l.is_placeholder());
        if let Some(lib) = ctx
            .libraries
            .get(&payment.payer.safe)
            .filter(|l| !l.is_placeholder())
        {
            next = continuation(ctx, payment, package, lib, now)?;
            if next.is_some() {
                required_root = Some(lib.root());
            }
        }
        if next.is_none()
            || required_root != Some(observation.installed_root)
            || !observation.module_enabled
        {
            Status::NeedsRoot
        } else {
            if ctx.operator.is_none() || !observation.operator_enabled {
                return Err("Configured operator is not authorized on this module; complete operator setup before approval".into());
            }
            Status::Ready
        }
    };
    let mut plan = Plan {
        schema_version: 1,
        payment: payment.clone(),
        tier: tier.into(),
        confirmed_quote: reviewed.quote.clone(),
        package: snapshot,
        status,
        renewal_period: observation.renewal_period,
        observed_block: observation.block,
        module_code_hash: observation.module_code_hash,
        module_enabled: observation.module_enabled,
        operator: ctx.operator,
        operator_enabled: observation.operator_enabled,
        installed_root: observation.installed_root,
        required_root,
        library_present,
        allowance: Allowance {
            token: crate::onboard::subscribe::USDC,
            owner: payment.payer.safe_address,
            spender,
            current_raw: observation.allowance.to_string(),
            expected_raw: expected_raw.to_string(),
        },
        continuation: next,
        expires_at: reviewed.quote.expires_at,
        digest: String::new(),
    };
    plan.digest = digest(&plan)?;
    Ok(plan)
}

/// The one curator entry for the reviewed issuer, or why not. Three
/// different causes, three different answers. A missing entry is a setup step;
/// duplicates are a fact about the list; an answer that is not "reported" says
/// nothing about the binding (the curator did not answer); and only a reported
/// answer naming another Safe is a real mismatch.
fn reported_issuer<'a>(
    picture: &'a serde_json::Value,
    curator: &str,
    endpoint: &str,
    safe: Address,
) -> Result<&'a serde_json::Value> {
    let mut issuers = picture["curators"]
        .as_array()
        .ok_or("Subscription issuer status missing")?
        .iter()
        .filter(|c| {
            c["curator"].as_str() == Some(curator) && c["endpoint"].as_str() == Some(endpoint)
        });
    let issuer = issuers
        .next()
        .ok_or("Register the reviewed subscription issuer for this Safe first")?;
    if issuers.next().is_some() {
        return Err(DUPLICATE_ISSUERS.into());
    }
    if issuer["read"] != "reported" {
        return Err(ISSUER_UNAVAILABLE.into());
    }
    if !crate::onboard::paid_progress::bound(&issuer["billing"], safe) {
        return Err(BINDING_MISMATCH.into());
    }
    Ok(issuer)
}

/// Explicit preparation is read-only: current signed quote/catalog, issuer GET,
/// exact local consent, package and same-block module/allowance observations.
pub async fn prepare(service: &Service, payment: &consent::Reference, tier: &str) -> Result<Plan> {
    let ctx = service.pipeline_snapshot();
    payer(&ctx, payment)?;
    let old = consent::authorize(
        &ctx.settings.state_dir(),
        payment,
        tier,
        chrono::Utc::now().timestamp(),
    )?;
    let current = service
        .current_subscription_quote(&payment.payer.safe, tier)
        .await
        .map_err(|e| e.message.to_string())?;
    if !old.quote.matches_current(&current) {
        return Err("Subscription quote changed; review again".into());
    }
    let configured = ctx
        .settings
        .packages
        .catalog_url
        .as_deref()
        .ok_or("No subscription catalog configured")?;
    let (url, bearer) = service
        .effective_catalog_fetch(configured, None)
        .map_err(|e| e.message.to_string())?;
    if crate::packages::catalog::feed_origin(&url) != old.quote.endpoint {
        return Err("Subscription issuer changed".into());
    }
    let catalog = crate::packages::catalog::fetch_catalog_auth(
        &url,
        &ctx.settings.packages.trusted_curators,
        bearer.as_deref(),
    )
    .await
    .map_err(|_| "Verified subscription catalog unavailable")?;
    let package = installed(&ctx, payment)?;
    package_snapshot(&ctx, &catalog, &package, &old.quote)?;
    let result = service
        .billing_status(
            BillingStatusArgs {
                machine: Some(payment.payer.safe.clone()),
                refresh_index: Some(false),
            },
            false,
        )
        .await
        .map_err(|_| "Subscription issuer status unavailable")?;
    let picture = result
        .content
        .iter()
        .filter_map(|c| c.as_text())
        .find_map(|c| serde_json::from_str::<serde_json::Value>(&c.text).ok())
        .ok_or("Subscription issuer response invalid")?;
    if picture["safe"].as_str() != Some(payment.payer.safe.as_str())
        || picture["safe_address"]
            .as_str()
            .and_then(|s| s.parse::<Address>().ok())
            != Some(payment.payer.safe_address)
    {
        return Err("Subscription issuer response has the wrong payer".into());
    }
    let issuer = reported_issuer(
        &picture,
        &old.quote.curator,
        &old.quote.endpoint,
        payment.payer.safe_address,
    )?;
    let renewal_period = crate::onboard::paid_progress::due_period(
        &issuer["billing"],
        payment.payer.safe_address,
        tier,
    );
    // A higher paid tier (including grace), or a verified covering grant,
    // makes this lower/same-tier renewal allowance unnecessary.
    let required_rank = crate::packages::tier_rank(tier).ok_or("Unknown subscription tier")?;
    let grant_covers =
        crate::feed::billing::verified_access_rank(&issuer["billing"], payment.payer.safe_address)
            .is_some_and(|rank| rank >= required_rank)
            && issuer["billing"]["effective_tier"]["granted_rank"]
                .as_u64()
                .is_some_and(|rank| rank >= required_rank as u64);
    let higher_paid_covers = tier == "basic"
        && crate::onboard::paid_progress::active(
            &issuer["billing"],
            payment.payer.safe_address,
            "pro",
        );
    let issuer_active = grant_covers
        || higher_paid_covers
        // Paid and its renewal window not yet open.
        || crate::onboard::paid_progress::renewal_window_closed(
            &issuer["billing"],
            payment.payer.safe_address,
            tier,
        )
        || (renewal_period.is_none()
            && crate::onboard::paid_progress::active(
                &issuer["billing"],
                payment.payer.safe_address,
                tier,
            ));
    let unresolved = recovery_required(&ctx, &old, tier, issuer_active, renewal_period.as_ref())?;
    let provider = ctx
        .providers
        .get("base")
        .map_err(|_| "Base RPC unavailable")?;
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Base chain identity unavailable")?
        != 8453
    {
        return Err("Billing RPC is not Base".into());
    }
    let block = provider
        .get_block_number()
        .await
        .map_err(|_| "Base block unavailable")?;
    let code = provider
        .get_code_at(payment.payer.module_address)
        .block_id(block.into())
        .await
        .map_err(|_| "Module code unavailable")?;
    if code.is_empty() {
        return Err("Configured module is not deployed".into());
    }
    let module = IMakinaXModule::new(payment.payer.module_address, provider);
    let root = module
        .allowedInstrRoot()
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Module root unavailable")?;
    let module_enabled = ISafe::new(payment.payer.safe_address, provider)
        .isModuleEnabled(payment.payer.module_address)
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Safe module binding unavailable")?;
    let operator_enabled = if let Some(operator) = ctx.operator {
        module
            .isOperator(operator)
            .block(block.into())
            .call()
            .await
            .map_err(|_| "Module operator status unavailable")?
    } else {
        false
    };
    let spender = old
        .quote
        .terms
        .spender
        .parse::<Address>()
        .map_err(|_| "Invalid reviewed spender")?;
    let allowance = ISubscriptionAllowance::new(crate::onboard::subscribe::USDC, provider)
        .allowance(payment.payer.safe_address, spender)
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Current subscription allowance unavailable")?;
    let latest = service.pipeline_snapshot();
    payer(&latest, payment)?;
    let current_review = consent::authorize(
        &latest.settings.state_dir(),
        payment,
        tier,
        chrono::Utc::now().timestamp(),
    )?;
    if recovery_required(
        &latest,
        &current_review,
        tier,
        issuer_active,
        renewal_period.as_ref(),
    )? != unresolved
    {
        return Err("Subscription payment state changed during approval preparation; reconcile before continuing".into());
    }
    let latest_package = installed(&latest, payment)?;
    if package_snapshot(&latest, &catalog, &latest_package, &old.quote)?
        != package_snapshot(&ctx, &catalog, &package, &old.quote)?
    {
        return Err("Subscription package changed during preparation".into());
    }
    if latest.settings.packages.catalog_url != ctx.settings.packages.catalog_url
        || latest.settings.packages.trusted_curators != ctx.settings.packages.trusted_curators
        || latest.operator != ctx.operator
        || latest.settings.state_dir() != ctx.settings.state_dir()
        || latest.settings.registry_dir() != ctx.settings.registry_dir()
        || serde_json::to_value(&latest.settings.rpc_urls).ok()
            != serde_json::to_value(&ctx.settings.rpc_urls).ok()
    {
        return Err("Subscription configuration/package changed during preparation".into());
    }
    let latest_lib = latest.libraries.get(&payment.payer.safe).map(|l| l.root());
    if latest_lib != ctx.libraries.get(&payment.payer.safe).map(|l| l.root()) {
        return Err("Subscription rootfile changed during preparation".into());
    }
    assemble(
        &latest,
        payment,
        tier,
        &current,
        &catalog,
        &latest_package,
        Observation {
            block,
            module_code_hash: keccak256(code),
            module_enabled,
            operator_enabled,
            installed_root: root,
            allowance,
            issuer_active,
            renewal_period,
            unresolved_payment: unresolved,
        },
    )
}

/// Re-read before downstream simulation/execution. A root prerequisite that
/// became active requires a NEW preparation/review, not silent plan mutation.
pub async fn revalidate(service: &Service, reviewed: &Plan) -> Result<Plan> {
    if reviewed.schema_version != 1
        || reviewed.digest != digest(reviewed)?
        || reviewed.expires_at <= chrono::Utc::now().timestamp()
    {
        return Err("Subscription approval review expired or was modified".into());
    }
    let fresh = prepare(service, &reviewed.payment, &reviewed.tier).await?;
    if fresh.digest != reviewed.digest {
        return Err("Subscription approval facts changed; prepare and review again".into());
    }
    Ok(fresh)
}

#[cfg(test)]
#[path = "subscription_accounting_case_tests.rs"]
mod accounting_case_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::{Bytes, FixedBytes, U128};
    use std::{collections::BTreeMap, sync::Arc};
    struct Fixture {
        ctx: PipelineCtx,
        quote: consent::Quote,
        package: InstalledPackage,
        catalog: Catalog,
        reference: consent::Reference,
        raw_manifest: serde_json::Value,
        pricing: serde_json::Value,
    }
    fn temp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("subscription-checkout-test-")
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap()
    }
    async fn fixture(dir: &std::path::Path, accounting: bool) -> Fixture {
        let mut ctx = crate::tools::tests::offline_service(dir)
            .await
            .pipeline_snapshot();
        ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
        ctx.operator = Some(Address::repeat_byte(5));
        let cfg = &ctx.settings.machines["demo"];
        let payer = consent::Payer {
            safe: "demo".into(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: cfg.safe,
            module_address: cfg.module,
        };
        let mut manifest = crate::packages::test_support::demo_manifest(BASIC_OPS, None);
        manifest["chains"]["8453"]["positions"] =
            serde_json::json!([{"instructionKey":"approve","positionId":"1001","vars":{}}]);
        manifest["metadata"]["tier"] = serde_json::json!("free");
        crate::packages::test_support::sign_manifest(
            &mut manifest,
            crate::packages::test_support::VECTORS_KEY,
        );
        let verified = crate::packages::verify_manifest(&manifest).unwrap();
        ctx.settings
            .packages
            .trusted_curators
            .insert("dialectic".into(), verified.curator.pubkey);
        let content_hash = crate::packages::raw_manifest_content_hash(&manifest).unwrap();
        let catalog = Catalog {
            packages: vec![verified.clone()],
            rejected: vec![],
            no_longer_offered: vec![],
            unpinned: vec![],
            content_hashes: BTreeMap::from([(BASIC_OPS.into(), content_hash.clone())]),
            generated_at: None,
            raw_manifests: Default::default(),
        };
        let package = InstalledPackage {
            package_id: BASIC_OPS.into(),
            version: verified.version.clone(),
            installed_at_unix: 1,
            api_key: None,
            manifest: verified,
            content_hash: Some(content_hash),
            signed_manifest: None,
        };
        let index = serde_json::json!({"curator":{"id":"dialectic"},"tiers":[{"id":"free","rank":0},
            {"id":"basic","rank":1,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(3),"amount":"1","period_s":60,"grace_s":0}]},
            {"id":"pro","rank":2,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(4),"amount":"2","period_s":60,"grace_s":0}]}]});
        let now = chrono::Utc::now().timestamp();
        let quote = consent::from_verified_catalog(
            payer,
            "https://issuer.example".into(),
            &index,
            "basic",
            now,
        )
        .unwrap();
        let _lock = consent::lock(dir).unwrap();
        let quote = consent::stage_locked(dir, quote, now).unwrap().quote;
        let reference = quote.reference();
        consent::confirm_locked(dir, &reference, &quote, now).unwrap();
        let mut command = [0u8; 32];
        command[..4].copy_from_slice(&keccak256("approve(address,uint256)")[..4]);
        command[4..12].copy_from_slice(&[1, 0, 1, 255, 0, 0, 0, 255]);
        command[12..].copy_from_slice(crate::onboard::subscribe::USDC.as_slice());
        let mut receiver = [0u8; 32];
        receiver[12..].fill(3);
        let management = transpiler::types::MakinaInstruction {
            position_id: U256::from(1001),
            description: None,
            tags: vec![],
            is_debt: false,
            group_id: U256::ZERO,
            instruction_type: transpiler::types::InstructionType::Management,
            affected_tokens: vec![],
            position_tokens: vec![],
            commands: vec![FixedBytes::from(command)],
            state: vec![
                Bytes::copy_from_slice(&receiver),
                Bytes::copy_from_slice(&U256::from(1_000_000).to_be_bytes::<32>()),
            ],
            bitmap: U128::from(3u128 << 126),
            inputs_slots: vec![],
        };
        let mut acct = management.clone();
        acct.instruction_type = transpiler::types::InstructionType::Accounting;
        if accounting {
            let mut read = [0u8; 32];
            read[..4].copy_from_slice(&keccak256("decimals()")[..4]);
            read[4] = 1;
            read[5] = 255;
            read[11] = 255;
            read[12..].copy_from_slice(crate::onboard::subscribe::USDC.as_slice());
            acct.commands = vec![FixedBytes::from(read)];
            acct.state = vec![
                Bytes::copy_from_slice(&[0u8; 32]),
                Bytes::copy_from_slice(&[255u8; 32]),
            ];
        } else {
            acct.commands.clear();
        }
        let root = transpiler::types::Rootfile::from(vec![
            transpiler::types::NamedMakinaInstruction {
                protocol_name: "approve".into(),
                instruction_name: "approve_spender".into(),
                token_name: "basic".into(),
                inner: management,
            },
            transpiler::types::NamedMakinaInstruction {
                protocol_name: "approve".into(),
                instruction_name: "account_approval".into(),
                token_name: "basic".into(),
                inner: acct,
            },
        ]);
        let rootpath = dir.join("synthetic-root.toml");
        std::fs::write(&rootpath, toml::to_string(&root).unwrap()).unwrap();
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(rootpath))
            .await
            .unwrap();
        ctx.libraries = Arc::new(BTreeMap::from([("demo".into(), lib)]));
        let mut provenance = crate::packages::provenance::MachineProvenance::default();
        provenance.governors.insert(
            "1001".into(),
            vec![crate::packages::provenance::PackageRef {
                package_id: BASIC_OPS.into(),
                has_feed: false,
                directions: Default::default(),
                egress: vec![],
            }],
        );
        ctx.provenance
            .write()
            .unwrap()
            .insert("demo".into(), provenance);
        Fixture {
            ctx,
            quote,
            package,
            catalog,
            reference,
            raw_manifest: manifest,
            pricing: index,
        }
    }
    fn observation(f: &Fixture) -> Observation {
        Observation {
            block: 1,
            module_code_hash: B256::repeat_byte(1),
            module_enabled: true,
            operator_enabled: true,
            installed_root: f.ctx.libraries["demo"].root(),
            allowance: U256::ZERO,
            issuer_active: false,
            renewal_period: None,
            unresolved_payment: false,
        }
    }
    fn plan(f: &Fixture, o: Observation) -> Result<Plan> {
        assemble(
            &f.ctx,
            &f.reference,
            "basic",
            &f.quote,
            &f.catalog,
            &f.package,
            o,
        )
    }
    #[tokio::test]
    async fn real_signed_position_and_builder_produce_module_continuation_not_owner_approve() {
        use alloy::sol_types::SolCall;
        let t = temp();
        let f = fixture(t.path(), true).await;
        let p = plan(&f, observation(&f)).unwrap();
        assert_eq!(p.status, Status::Ready);
        assert_eq!(p.required_root, Some(p.installed_root));
        assert_eq!(p.allowance.expected_raw, "1000000");
        assert_eq!(p.allowance.owner, f.reference.payer.safe_address);
        let call = &p.continuation.as_ref().unwrap().call;
        let built = build_call(
            &f.ctx.settings.machines["demo"],
            &f.ctx.libraries["demo"],
            call,
        )
        .unwrap();
        assert_eq!(built.to, f.reference.payer.module_address);
        assert!(
            built
                .data
                .starts_with(&IMakinaXModule::managePositionCall::SELECTOR)
        );
        assert_eq!(
            keccak256(&built.data),
            p.continuation.as_ref().unwrap().calldata_hash
        );
        let CallSpec::ManagePosition { acct_action, .. } = call else {
            panic!("not module management")
        };
        assert_eq!(
            acct_action.as_deref(),
            Some("approve.account_approval.basic")
        );
        assert_eq!(p.digest, digest(&p).unwrap());

        // `library_present` describes THIS ORBIT, not the approval, and
        // is re-read live every time the plan is shown, so it stays out of
        // the digest.
        let mut flipped = p.clone();
        flipped.library_present = !p.library_present;
        assert_eq!(
            digest(&flipped).unwrap(),
            digest(&p).unwrap(),
            "a field the owners did not authorise must not move the digest"
        );

        // A record saved before the field existed.
        let mut earlier = serde_json::to_value(&p).unwrap();
        assert!(
            earlier
                .as_object_mut()
                .unwrap()
                .remove("library_present")
                .is_some(),
            "the field is still serialised for the card that reads it"
        );
        let earlier: Plan = serde_json::from_value(earlier).unwrap();
        assert_eq!(
            digest(&earlier).unwrap(),
            p.digest,
            "a plan from an earlier build validates again"
        );

        // The digest a plan CARRIES must be the digest anyone recomputing it
        // gets (producer and validator are different functions in different
        // files): a round trip, not two separate checks.
        assert_eq!(
            digest(&p).unwrap(),
            p.digest,
            "a freshly produced plan must validate against its own recomputed digest"
        );
    }
    #[tokio::test]
    async fn missing_library_needs_root_without_hypothetical_calls_and_activation_requires_reprepare()
     {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        let mut o = observation(&f);
        o.installed_root = B256::ZERO;
        let before = plan(&f, o).unwrap();
        assert_eq!(before.status, Status::NeedsRoot);
        assert!(before.continuation.is_some());
        let after = plan(&f, observation(&f)).unwrap();
        assert_ne!(before.digest, after.digest);
        assert_eq!(after.status, Status::Ready);
        let o = observation(&f);
        f.ctx.libraries = Arc::new(BTreeMap::new());
        let missing = plan(&f, o).unwrap();
        assert_eq!(missing.status, Status::NeedsRoot);
        assert!(missing.required_root.is_none());
        assert!(missing.continuation.is_none());
    }
    /// #378: a confirmed plan payment the agent can make now shows in Needs you with what to
    /// tell the agent. Without the approval in the active permissions the owner's own approval
    /// comes first, and the notice says that instead.
    #[tokio::test]
    async fn a_plan_payment_that_waits_for_the_agent_says_what_to_tell_it() {
        use crate::owner::{checkout_drafts, pending_changes as pc};
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        PackageRegistry::new(f.ctx.settings.registry_dir())
            .install("demo", f.package.clone())
            .unwrap();
        let scope = pc::scope_of(&f.ctx, "demo").unwrap();
        let intent = checkout_drafts::Intent::Subscription {
            tier: "basic".into(),
            payment: f.reference.clone(),
        };
        checkout_drafts::add(&f.ctx, &scope, 0, intent).unwrap();
        let now = chrono::Utc::now().timestamp();
        let items = pc::needs_items(&f.ctx, now);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "checkout_pending:demo");
        assert_eq!(items[0].title, "Your plan isn’t active yet");
        assert!(
            items[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("Tell your agent: “Finish my plan payment.”")
        );
        assert_eq!(items[0].open, Some("changes"));
        // A payment that is under way or done is not still to be made by the agent.
        let mut progress = crate::onboard::paid_progress::Progress {
            safe: f.reference.payer.safe_address,
            curator: f.quote.curator.clone(),
            endpoint: f.quote.endpoint.clone(),
            tier: "basic".into(),
            confirmation_unix: 1,
            started_unix: 1,
            state: String::new(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 1,
            renewal_period: None,
            paid_at: None,
        };
        for (tier, state, waits) in [
            ("basic", "sending", false),
            ("basic", "pending", false),
            ("basic", "awaiting_index", false),
            ("basic", "unknown", false),
            ("basic", "active", false),
            ("basic", "expired", false),
            ("basic", "a-later-state", false),
            ("basic", "not_collected", true),
            ("pro", "sending", false),
            ("pro", "pending", false),
            ("pro", "awaiting_index", false),
            ("pro", "unknown", false),
            ("pro", "a-later-state", false),
            ("pro", "expired", true),
            ("pro", "active", true),
        ] {
            progress.tier = tier.into();
            progress.state = state.into();
            crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
            let items = pc::needs_items(&f.ctx, now);
            let title = if waits {
                "Your plan isn’t active yet"
            } else {
                "Finish approving your changes"
            };
            assert_eq!(items[0].title, title, "{tier} {state}");
        }
        // A record that can't be read says nothing about the payment.
        let records = t.path().join("subscription-progress");
        for entry in std::fs::read_dir(&records).unwrap() {
            std::fs::write(entry.unwrap().path(), b"not a record").unwrap();
        }
        assert_eq!(
            pc::needs_items(&f.ctx, now)[0].title,
            "Finish approving your changes"
        );
        std::fs::remove_dir_all(&records).unwrap();
        assert_eq!(
            pc::needs_items(&f.ctx, now)[0].title,
            "Your plan isn’t active yet"
        );
        f.ctx.libraries = Arc::new(BTreeMap::new());
        let items = pc::needs_items(&f.ctx, now);
        assert_eq!(items[0].title, "Finish approving your changes");
        assert!(
            items[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("your approval keys")
        );
    }
    #[tokio::test]
    async fn actual_fresh_candidate_uses_composed_provenance_before_owner_review() {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        PackageRegistry::new(f.ctx.settings.registry_dir())
            .install("demo", f.package.clone())
            .unwrap();
        let o = observation(&f);
        let fresh = f.ctx.libraries.clone();
        let actual = f.ctx.provenance.read().unwrap()["demo"].clone();
        f.ctx.libraries = Arc::new(BTreeMap::new());
        f.ctx.provenance.write().unwrap().clear();
        let missing = plan(&f, o).unwrap();
        assert!(missing.continuation.is_none());
        let candidate = validate_candidate(&f.ctx, &missing, &fresh["demo"], &actual).unwrap();
        assert_eq!(
            candidate.management_leaf,
            fresh["demo"]
                .get("approve.approve_spender.basic")
                .unwrap()
                .leaf_hash
        );
        assert!(validate_candidate(&f.ctx, &missing, &fresh["demo"], &Default::default()).is_err());
        let mut mismatched = missing.clone();
        mismatched.payment.quote_digest = "0".repeat(64);
        assert!(validate_candidate(&f.ctx, &mismatched, &fresh["demo"], &actual).is_err());
        let mut expired = missing;
        expired.expires_at = 1;
        expired.digest = digest(&expired).unwrap();
        assert!(validate_candidate(&f.ctx, &expired, &fresh["demo"], &actual).is_err());
    }
    #[tokio::test]
    async fn old_empty_accounting_requires_correct_signed_package_no_bypass() {
        let t = temp();
        let f = fixture(t.path(), false).await;
        assert!(
            plan(&f, observation(&f))
                .unwrap_err()
                .contains("corrected publisher-signed package")
        );
        let mut o = observation(&f);
        o.allowance = U256::from(1_000_000);
        let already = plan(&f, o).unwrap();
        assert_eq!(already.status, Status::AlreadyApproved);
        assert!(already.continuation.is_none());
        // The active root was composed at another integrations pin
        // than the installed package composes at: the Safe's permissions
        // predate the package, and the next permissions update brings it in.
        crate::compose::store_caliber(
            &f.ctx.settings.state_dir(),
            "demo",
            &crate::compose::StoredCaliber {
                produced_root: format!("{:?}", f.ctx.libraries["demo"].root()),
                integrations_ref: format!(
                    "{}@{}",
                    crate::compose::default_source(),
                    "e".repeat(40)
                ),
                doc: crate::compose::CaliberDoc {
                    chain_id: 8453,
                    caliber_address: String::new(),
                    positions: vec![],
                    package_config: Default::default(),
                },
            },
        )
        .unwrap();
        assert_eq!(
            plan(&f, observation(&f)).unwrap_err(),
            PERMISSIONS_UPDATE_REQUIRED
        );
    }
    #[tokio::test]
    async fn wrong_tier_payer_or_changed_terms_never_produce_approval() {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        assert!(
            assemble(
                &f.ctx,
                &f.reference,
                "pro",
                &f.quote,
                &f.catalog,
                &f.package,
                observation(&f)
            )
            .is_err()
        );
        let mut current = f.quote.clone();
        current.terms.amount_raw = "2000000".into();
        assert!(
            assemble(
                &f.ctx,
                &f.reference,
                "basic",
                &current,
                &f.catalog,
                &f.package,
                observation(&f)
            )
            .unwrap_err()
            .contains("terms changed")
        );
        let mut bad = f.reference.clone();
        bad.payer.chain_id = 1;
        assert!(
            assemble(
                &f.ctx,
                &bad,
                "basic",
                &f.quote,
                &f.catalog,
                &f.package,
                observation(&f)
            )
            .is_err()
        );
        // A different current signed quote cannot reuse old explicit consent.
        f.quote.terms.amount_raw = "3000000".into();
        assert!(plan(&f, observation(&f)).is_err());
    }
    #[tokio::test]
    async fn current_signed_install_is_not_stale_when_its_saved_copy_is_older() {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        assert!(plan(&f, observation(&f)).is_ok());
        // The typed copy saved at install lacks a field this Orbit reads from
        // the same signed bytes (as after an upgrade).
        f.package.manifest.subscription = Some(serde_json::json!({"saved_by":"older orbit"}));
        // Without signed bytes, the saved copy is all there is: unchanged.
        assert_eq!(
            plan(&f, observation(&f)).unwrap_err().to_string(),
            INSTALLED_PACKAGE_STALE
        );
        // With the signed bytes, they decide: identical package, no reinstall.
        f.package.signed_manifest = Some(f.raw_manifest.to_string());
        assert!(plan(&f, observation(&f)).is_ok());
        // Later reads use the manifest from those bytes, not the saved copy.
        let trusted = f.ctx.settings.packages.trusted_curators.clone();
        let verified = with_verified_manifest(f.package.clone(), &trusted);
        assert_eq!(
            serde_json::to_value(&verified.manifest).ok(),
            serde_json::to_value(crate::packages::verify_manifest(&f.raw_manifest).unwrap()).ok()
        );
        // Stored bytes that no longer verify against the pin are stale.
        let mut tampered = f.raw_manifest.clone();
        tampered["metadata"]["tier"] = serde_json::json!("pro");
        f.package.signed_manifest = Some(tampered.to_string());
        assert_eq!(
            plan(&f, observation(&f)).unwrap_err().to_string(),
            INSTALLED_PACKAGE_STALE
        );
        // ...and they never replace the saved copy.
        let kept = with_verified_manifest(f.package.clone(), &trusted);
        assert_eq!(
            serde_json::to_value(&kept.manifest).ok(),
            serde_json::to_value(&f.package.manifest).ok()
        );
    }
    #[tokio::test]
    async fn package_version_hash_pin_and_governance_are_not_inferred() {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        f.package.content_hash = None;
        assert!(
            plan(&f, observation(&f))
                .unwrap_err()
                .contains("signed version")
        );
        f.package.content_hash = f.catalog.content_hashes.get(BASIC_OPS).cloned();
        f.package.version = "unsigned-next".into();
        assert!(plan(&f, observation(&f)).is_err());
        f.package.version = f.package.manifest.version.clone();
        f.ctx
            .settings
            .packages
            .trusted_curators
            .insert("dialectic".into(), Address::repeat_byte(9));
        assert!(
            plan(&f, observation(&f))
                .unwrap_err()
                .contains("pinned curator")
        );
        f.ctx
            .settings
            .packages
            .trusted_curators
            .insert("dialectic".into(), f.package.manifest.curator.pubkey);
        f.ctx.provenance.write().unwrap().clear();
        assert!(
            plan(&f, observation(&f))
                .unwrap_err()
                .contains("signed package provenance")
        );
    }
    #[tokio::test]
    async fn uncertain_prior_payment_active_subscription_and_exact_allowance_have_no_send_continuation()
     {
        let t = temp();
        let f = fixture(t.path(), true).await;
        let mut o = observation(&f);
        o.unresolved_payment = true;
        o.issuer_active = true;
        let uncertain = plan(&f, o).unwrap();
        assert_eq!(uncertain.status, Status::ReconcileRequired);
        assert!(uncertain.continuation.is_none());
        let mut o = observation(&f);
        o.issuer_active = true;
        let active = plan(&f, o).unwrap();
        assert_eq!(active.status, Status::AlreadyActive);
        assert!(active.continuation.is_none());
        let mut o = observation(&f);
        o.allowance = U256::from(1_000_000);
        let exact = plan(&f, o).unwrap();
        assert_eq!(exact.status, Status::AlreadyApproved);
        assert!(exact.continuation.is_none());
        let mut o = observation(&f);
        o.allowance = U256::MAX;
        let oversized = plan(&f, o).unwrap();
        assert_eq!(oversized.status, Status::Ready);
        assert_eq!(oversized.allowance.expected_raw, "1000000");
    }
    #[tokio::test]
    async fn changing_block_alone_preserves_effect_digest_but_scope_root_allowance_or_operator_does_not()
     {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        let initial = plan(&f, observation(&f)).unwrap();
        let mut o = observation(&f);
        o.block = 2;
        assert_eq!(initial.digest, plan(&f, o).unwrap().digest);
        let mut o = observation(&f);
        o.module_enabled = false;
        assert_eq!(plan(&f, o).unwrap().status, Status::NeedsRoot);
        let mut o = observation(&f);
        o.allowance = U256::from(1);
        assert_ne!(initial.digest, plan(&f, o).unwrap().digest);
        let mut o = observation(&f);
        o.operator_enabled = false;
        assert!(plan(&f, o).is_err());
        f.ctx.settings.machines.get_mut("demo").unwrap().safe = Address::repeat_byte(9);
        assert!(plan(&f, observation(&f)).is_err());
    }
    #[tokio::test]
    async fn modified_expired_plan_refused_before_any_network_call() {
        let t = temp();
        let f = fixture(t.path(), true).await;
        let svc = crate::tools::tests::offline_service(t.path()).await;
        let mut p = plan(&f, observation(&f)).unwrap();
        p.expires_at = 0;
        assert!(
            revalidate(&svc, &p)
                .await
                .unwrap_err()
                .contains("expired or was modified")
        );
        let mut p = plan(&f, observation(&f)).unwrap();
        p.allowance.expected_raw = "1000000000".into();
        assert!(
            revalidate(&svc, &p)
                .await
                .unwrap_err()
                .contains("expired or was modified")
        );
    }

    #[tokio::test]
    async fn unconfirmed_and_expired_current_consent_are_refused() {
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        let clean = temp();
        f.ctx.settings.state_dir = Some(clean.path().into());
        let now = chrono::Utc::now().timestamp();
        let _guard = consent::lock(clean.path()).unwrap();
        consent::stage_locked(clean.path(), f.quote.clone(), now).unwrap();
        assert!(
            plan(&f, observation(&f))
                .unwrap_err()
                .contains("not confirmed")
        );
        let old = consent::from_verified_catalog(
            f.reference.payer.clone(),
            "https://issuer.example".into(),
            &f.pricing,
            "basic",
            now - consent::QUOTE_TTL - 100,
        )
        .unwrap();
        let old = consent::stage_locked(clean.path(), old, now - consent::QUOTE_TTL - 100)
            .unwrap()
            .quote;
        consent::confirm_locked(
            clean.path(),
            &old.reference(),
            &old,
            now - consent::QUOTE_TTL - 100,
        )
        .unwrap();
        f.reference = old.reference();
        f.quote = old;
        assert!(plan(&f, observation(&f)).unwrap_err().contains("expired"));
    }

    #[tokio::test]
    async fn actual_durable_payment_recovery_blocks_approval_without_rewriting_progress() {
        let t = temp();
        let f = fixture(t.path(), true).await;
        let reviewed = consent::load(t.path(), &f.reference.payer)
            .unwrap()
            .unwrap();
        let mut progress = crate::onboard::paid_progress::Progress {
            safe: f.reference.payer.safe_address,
            curator: f.quote.curator.clone(),
            endpoint: f.quote.endpoint.clone(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: 1,
            state: "pending".into(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 1,
            renewal_period: None,
            paid_at: None,
        };
        crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
        assert!(recovery_required(&f.ctx, &reviewed, "basic", true, None).unwrap());
        let loaded = crate::onboard::paid_progress::load(
            t.path(),
            progress.safe,
            &progress.curator,
            &progress.endpoint,
            "pro",
        )
        .unwrap()
        .unwrap();
        assert_eq!(loaded.state, "pending");
        assert_eq!(loaded.observed_unix, 1);
        progress.state = "active".into();
        crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
        assert!(!recovery_required(&f.ctx, &reviewed, "basic", false, None).unwrap()); // other-tier active does not ban an upgrade
        progress.tier = "basic".into();
        crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
        assert!(recovery_required(&f.ctx, &reviewed, "basic", false, None).unwrap());
        assert!(!recovery_required(&f.ctx, &reviewed, "basic", true, None).unwrap());
        let now = chrono::Utc::now().timestamp();
        let period = crate::onboard::paid_progress::PaymentPeriod {
            last_payment_at: now - 240,
            next_payment_due: now - 120,
            paid_until: now + 600,
        };
        progress.entitled_until = Some(now + 600);
        crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
        assert!(!recovery_required(&f.ctx, &reviewed, "basic", false, Some(&period)).unwrap());
        progress.confirmation_unix = reviewed.confirmed_at.unwrap();
        crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
        assert!(recovery_required(&f.ctx, &reviewed, "basic", false, Some(&period)).unwrap());
        progress.confirmation_unix = 1;
        for state in ["sending", "pending", "awaiting_index", "unknown"] {
            progress.state = state.into();
            crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
            assert!(recovery_required(&f.ctx, &reviewed, "basic", false, Some(&period)).unwrap());
        }
        progress.state = "invalid-status".into();
        crate::onboard::paid_progress::save(t.path(), &progress).unwrap();
        assert!(recovery_required(&f.ctx, &reviewed, "basic", false, None).is_err());
    }

    #[tokio::test]
    async fn actual_prepare_reuses_signed_catalog_issuer_get_and_readonly_rpc_without_staging_or_send()
     {
        actual_prepare_fixture(false, "none").await;
    }
    #[tokio::test]
    async fn actual_prepare_grace_renewal_with_consumed_allowance_and_prior_active_payment() {
        actual_prepare_fixture(true, "none").await;
    }
    #[tokio::test]
    async fn actual_prepare_covered_basic_due_period_needs_no_allowance() {
        for coverage in ["pro_grace", "pro_current", "pro_grant", "basic_grant"] {
            actual_prepare_fixture(true, coverage).await;
        }
    }
    async fn actual_prepare_fixture(renewal: bool, coverage: &'static str) {
        use axum::{
            Json, Router, body::Bytes as HttpBytes, extract::State, http::Method, routing::any,
        };
        #[derive(Clone)]
        struct Server {
            catalog: serde_json::Value,
            safe: Address,
            renewal: bool,
            coverage: &'static str,
            now: i64,
            period_shift: Arc<std::sync::atomic::AtomicI64>,
            requests: Arc<std::sync::Mutex<Vec<String>>>,
        }
        async fn handler(
            State(state): State<Server>,
            method: Method,
            uri: axum::http::Uri,
            body: HttpBytes,
        ) -> Json<serde_json::Value> {
            let path = uri.path();
            if method == Method::GET && path == "/v1/catalog" {
                state.requests.lock().unwrap().push("catalog_get".into());
                return Json(state.catalog);
            }
            if method == Method::GET && path == "/v1/billing_status" {
                state.requests.lock().unwrap().push("issuer_get".into());
                let stamp = |n| chrono::DateTime::from_timestamp(n, 0).unwrap().to_rfc3339();
                let mut picture = if state.renewal {
                    serde_json::json!({"safe":state.safe,"indexed_as_of":stamp(state.now-180),"layers":[{"tier":"basic","state":"grace","entitled":true,"last_payment_at":stamp(state.now-240),"next_payment_due":stamp(state.now-120+state.period_shift.load(std::sync::atomic::Ordering::SeqCst)),"paid_until":stamp(state.now+600)}]})
                } else {
                    serde_json::json!({"safe":state.safe,"layers":[]})
                };
                if state.coverage != "none" {
                    picture["layers"][0]["rank"] = serde_json::json!(1);
                    if state.coverage.starts_with("pro_") && !state.coverage.ends_with("grant") {
                        picture["layers"].as_array_mut().unwrap().push(serde_json::json!({"tier":"pro","rank":2,"state":if state.coverage=="pro_current" {"current"} else {"grace"},"entitled":true,"paid_until":stamp(state.now+600),"next_payment_due":stamp(state.now+if state.coverage=="pro_current" {120} else {-120})}));
                        picture["effective_tier"] =
                            serde_json::json!({"id":"pro","rank":2,"paid_rank":2,"granted_rank":0});
                    } else {
                        let rank = if state.coverage == "pro_grant" { 2 } else { 1 };
                        picture["effective_tier"] = serde_json::json!({"id":if rank==2 {"pro"} else {"basic"},"rank":rank,"paid_rank":1,"granted_rank":rank});
                    }
                }
                return Json(picture);
            }
            assert_eq!(
                path, "/rpc",
                "no collection, signing, simulation or other endpoint is allowed"
            );
            let rpc: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let name = rpc["method"].as_str().unwrap();
            state.requests.lock().unwrap().push(name.into());
            let result = match name {
                "eth_chainId" => "0x2105".into(),
                "eth_blockNumber" => "0x10".into(),
                "eth_getCode" => "0x60006000".into(),
                "eth_call" => {
                    let data = rpc["params"][0]["input"]
                        .as_str()
                        .or_else(|| rpc["params"][0]["data"].as_str())
                        .unwrap();
                    let selector = &data[..10];
                    let sig =
                        |name: &str| format!("0x{}", alloy::hex::encode(&keccak256(name)[..4]));
                    let value = if selector == sig("decimals()") {
                        6
                    } else if selector == sig("isModuleEnabled(address)")
                        || selector == sig("isOperator(address)")
                    {
                        1
                    } else {
                        assert!(
                            selector == sig("allowance(address,address)")
                                || selector == sig("allowedInstrRoot()")
                        );
                        0
                    };
                    format!("0x{value:064x}")
                }
                _ => panic!("unexpected non-read RPC {name}"),
            };
            Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
        }
        let t = temp();
        let mut f = fixture(t.path(), true).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        f.raw_manifest["chains"]["8453"]["feed"] = serde_json::json!({"kind":"full","endpoint":origin,"signer_pubkey":crate::packages::test_support::VECTORS_ADDR});
        crate::packages::test_support::sign_manifest(
            &mut f.raw_manifest,
            crate::packages::test_support::VECTORS_KEY,
        );
        f.package.manifest = crate::packages::verify_manifest(&f.raw_manifest).unwrap();
        f.package.content_hash = crate::packages::raw_manifest_content_hash(&f.raw_manifest);
        f.package.api_key = Some("synthetic-local-fixture-not-a-real-credential".into());
        f.pricing["schema_version"] = serde_json::json!("1");
        f.pricing["curator"]["pubkey"] =
            serde_json::json!(crate::packages::test_support::VECTORS_ADDR);
        f.pricing["packages"] = serde_json::json!([f.raw_manifest]);
        crate::packages::test_support::signed_catalog_fixture(
            &mut f.pricing,
            "makina-package-catalog/1/catalog",
        );
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let period_shift = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let app = Router::new().fallback(any(handler)).with_state(Server {
            catalog: f.pricing.clone(),
            safe: f.reference.payer.safe_address,
            renewal,
            coverage,
            now: chrono::Utc::now().timestamp(),
            period_shift: period_shift.clone(),
            requests: requests.clone(),
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let now = chrono::Utc::now().timestamp();
        let quote = consent::from_verified_catalog(
            f.reference.payer.clone(),
            origin.clone(),
            &f.pricing,
            "basic",
            now,
        )
        .unwrap();
        let quote = consent::stage_locked(t.path(), quote, now).unwrap().quote;
        consent::confirm_locked(t.path(), &quote.reference(), &quote, now).unwrap();
        let before = serde_json::to_value(consent::load(t.path(), &quote.payer).unwrap()).unwrap();
        let mut settings = f.ctx.settings.clone();
        settings.packages.catalog_url = Some(format!("{origin}/v1/catalog"));
        settings.rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::One(format!("{origin}/rpc")),
        );
        settings.machines.get_mut("demo").unwrap().rootfile = Some(
            crate::settings::RootfileSource::Local(t.path().join("synthetic-root.toml")),
        );
        PackageRegistry::new(settings.registry_dir())
            .install("demo", f.package)
            .unwrap();
        let service = Service::new(settings).await.unwrap();
        if renewal {
            crate::onboard::paid_progress::save(
                t.path(),
                &crate::onboard::paid_progress::Progress {
                    safe: quote.payer.safe_address,
                    curator: quote.curator.clone(),
                    endpoint: quote.endpoint.clone(),
                    tier: "basic".into(),
                    confirmation_unix: 1,
                    started_unix: 1,
                    state: "active".into(),
                    tx_hash: Some("0xprior".into()),
                    indexed_as_of: None,
                    entitled_until: Some(now + 599),
                    observed_unix: now,
                    renewal_period: None,
                    paid_at: None,
                },
            )
            .unwrap();
        }
        let prepared = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            prepare(&service, &quote.reference(), "basic"),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            prepared.status,
            if coverage == "none" {
                Status::NeedsRoot
            } else {
                Status::AlreadyActive
            },
            "coverage={coverage}"
        );
        assert_eq!(prepared.continuation.is_some(), coverage == "none");
        assert_eq!(prepared.renewal_period.is_some(), renewal);
        let checked = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            revalidate(&service, &prepared),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(checked.digest, prepared.digest);
        if renewal {
            let mut changed = prepared.clone();
            changed.renewal_period.as_mut().unwrap().next_payment_due += 1;
            assert_ne!(digest(&changed).unwrap(), prepared.digest);
            assert!(
                revalidate(&service, &changed)
                    .await
                    .unwrap_err()
                    .contains("modified")
            );
        }

        assert_eq!(
            before,
            serde_json::to_value(consent::load(t.path(), &quote.payer).unwrap()).unwrap()
        );
        assert_eq!(t.path().join("subscription-progress").exists(), renewal);
        let seen = requests.lock().unwrap().clone();
        assert_eq!(
            seen.iter().filter(|s| s.as_str() == "catalog_get").count(),
            4
        );
        assert_eq!(
            seen.iter().filter(|s| s.as_str() == "issuer_get").count(),
            2
        );
        assert!(seen.iter().all(|s| {
            [
                "catalog_get",
                "issuer_get",
                "eth_chainId",
                "eth_blockNumber",
                "eth_getCode",
                "eth_call",
            ]
            .contains(&s.as_str())
        }));
        if renewal {
            period_shift.store(1, std::sync::atomic::Ordering::SeqCst);
            assert!(
                revalidate(&service, &prepared)
                    .await
                    .unwrap_err()
                    .contains("facts changed")
            );
        }
        server.abort();
    }

    /// Three causes, three answers; only a reported answer naming
    /// another Safe is a mismatch.
    #[test]
    fn the_issuer_judgment_tells_three_causes_apart() {
        let safe = Address::repeat_byte(0x11);
        let entry = |read: &str, billing_safe: Option<Address>| {
            serde_json::json!({"curator":"c","endpoint":"e","read":read,
                "billing": billing_safe.map(|a| serde_json::json!({"safe": format!("{a:?}")}))})
        };
        let pick = |entries: Vec<serde_json::Value>| {
            let picture = serde_json::json!({"curators": entries});
            reported_issuer(&picture, "c", "e", safe).map(|_| ())
        };
        assert_eq!(pick(vec![entry("reported", Some(safe))]), Ok(()));
        // The curator did not answer: nothing is known about the binding.
        assert_eq!(
            pick(vec![entry("unreachable", None)]),
            Err(ISSUER_UNAVAILABLE.into())
        );
        assert_eq!(
            pick(vec![entry("unreachable", Some(Address::repeat_byte(0x22)))]),
            Err(ISSUER_UNAVAILABLE.into())
        );
        // A reported answer for another Safe is a real mismatch; so is one
        // that names none.
        assert_eq!(
            pick(vec![entry("reported", Some(Address::repeat_byte(0x22)))]),
            Err(BINDING_MISMATCH.into())
        );
        assert_eq!(
            pick(vec![entry("reported", None)]),
            Err(BINDING_MISMATCH.into())
        );
        // Duplicates, whatever each says.
        assert_eq!(
            pick(vec![
                entry("reported", Some(safe)),
                entry("reported", Some(safe))
            ]),
            Err(DUPLICATE_ISSUERS.into())
        );
        assert!(pick(vec![]).unwrap_err().contains("Register the reviewed"));
    }
}
