//! North Star corridor decisions: one producer for tier packages, when a
//! root is owed, when a deployed Safe is written into config, and when the
//! 13-stage cursor must follow the 9-step rail.
//!
//! First sitting always installs starter-kit + basic-ops and composes that
//! corridor root (no mandate). The owner batch includes `setAllowedInstrRoot`.
//! Swaps use the starter-kit feeds and the declared Kyber swapper. Paid
//! yield/borrow is a later sitting after the signed USDC approval + `check_now`.

use alloy::primitives::Address;

use crate::onboard::quick_setup::QuickSetupState;
use crate::safe_config::{SafeBlock, write_safe_blocks};

/// Catalog id the free tier records. Content-only on Base: feeds + swapper,
/// no positions, no compose.
pub const STARTER_KIT: &str = "dialectic/starter-kit";
/// Catalog id that composes a root so the Safe can subscribe to paid packages.
pub const BASIC_OPS: &str = "dialectic/basic-ops-subscribe";

/// Adapter key written from the starter-kit's declared `setSwapperTargets`.
/// The id is the manifest's, never invented here.
pub const STARTER_KIT_SWAPPER_ADAPTER: &str = "kyber";
pub const STARTER_KIT_SWAPPER_ID: u16 = 1;

/// `[safes.<chain>-safe]` — the same name `configure_safe` would have written.
pub fn machine_name(chain: &str) -> String {
    format!("{chain}-safe")
}

/// Packages the first sitting records. Always starter-kit + basic-ops —
/// operator credential funding comes from the returned quote. Paid
/// yield/borrow is a later sitting. `tier` still decides compose, not install.
pub fn packages_for_tier(_tier: Option<&str>) -> &'static [&'static str] {
    &[STARTER_KIT, BASIC_OPS]
}

/// Both first-sitting packages are on this machine.
pub fn corridor_packages_installed<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> bool {
    let have: std::collections::BTreeSet<String> =
        ids.into_iter().map(|s| s.as_ref().to_string()).collect();
    packages_for_tier(None).iter().all(|id| have.contains(*id))
}

/// The starter-kit must be installed before an owner batch can emit feeds.
pub fn starter_kit_installed<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> bool {
    ids.into_iter().any(|s| s.as_ref() == STARTER_KIT)
}

/// Billing only: whether paid access must be confirmed for this package, the one test
/// `install_package` and `select_setup_packages` share, so selection never lets through what
/// install then refuses. Never used to decide whether a mandate is needed (that is
/// [`package_requires_mandate`]).
///
/// The package's own signed `min_tier` decides, never its id, so a curator who moves a package
/// to `free` (or a new layer to `pro`) is believed without an Orbit release. A manifest whose
/// tier cannot be read needs the check: unknown access never becomes unpaid.
/// `basic-ops-subscribe` is exempt because it is how a Safe subscribes in the first place.
pub fn needs_paid_access(id: &str, manifest: &crate::packages::PackageManifest) -> bool {
    id != BASIC_OPS && crate::packages::requires_paid_entitlement(manifest) != Some(false)
}

/// The bridge lanes a package declares, as (from, to) chain ids — both the
/// v4 `bridges` list and enabled v5 CCTP paths.
///
/// The package as published: a fleet's mandate need names no one module.
/// Further registries' entries carry the same lanes (Starter Kit enforces it).
fn declared_lanes(m: &crate::packages::PackageManifest) -> Vec<(u64, u64)> {
    let sections =
        crate::bridges::selection::select(m, &crate::bridges::selection::BridgeScope::Published);
    let mut lanes: Vec<(u64, u64)> = sections
        .bridges
        .iter()
        .map(|b| (b.from_chain, b.to_chain))
        .collect();
    if let Some(cfg) = sections.configuration {
        lanes.extend(
            cfg.paths
                .iter()
                .filter(|p| p.enabled)
                .map(|p| (p.from_chain, p.to_chain)),
        );
    }
    lanes
}

/// How much a selection needs a signed mandate before setup ends.
/// Ordered: `None < Offered < Required`, so a selection's need is its
/// packages' maximum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MandateNeed {
    /// Nothing in the selection is governed by a mandate.
    None,
    /// The only trigger is a bridge lane between two chains the fleet runs.
    /// Setup offers the mandate and does not stop for it; a bridge still
    /// needs one at execution, so the owner can also set it then.
    Offered,
    /// A venue position or HyperCore perps: the mandate is signed in the
    /// same owner session as the setup batch.
    Required,
}

/// A bridge lane alone offers the mandate in setup rather than requiring it: zero added
/// friction for a swap-only fleet.
pub const LANE_ONLY_NEED: MandateNeed = MandateNeed::Offered;

/// Does this package need a signed mandate before its actions
/// run? Read from the curator-signed manifest — never from a package id:
/// - it declares the HyperCore perps template → required; or
/// - it declares positions, and either declares no directions at all (an
///   undeclared venue fails closed, as execution does) or declares an
///   exposure-INCREASING verb that is not a corridor op (the same producer
///   execution uses: `is_corridor_ops_action`) → required; else
/// - it declares a bridge lane whose two ends are BOTH chains this fleet
///   runs (a lane to a chain the user does not run is not a bridge anyone
///   can use, so the free swap-only kit is not asked) → [`LANE_ONLY_NEED`].
pub fn package_mandate_need(
    m: &crate::packages::PackageManifest,
    fleet_chain_ids: &std::collections::BTreeSet<u64>,
) -> MandateNeed {
    if matches!(
        m.metadata.permission_template.as_ref().map(|t| &t.kind),
        Some(crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1)
    ) {
        return MandateNeed::Required;
    }
    let venue = m.chains.values().any(|c| !c.positions.is_empty())
        && (m.directions.is_empty()
            || m.directions.iter().any(|(verb, d)| {
                d.trim().eq_ignore_ascii_case("increase") && !is_corridor_ops_action(verb)
            }));
    if venue {
        return MandateNeed::Required;
    }
    if declared_lanes(m).iter().any(|(from, to)| {
        from != to && fleet_chain_ids.contains(from) && fleet_chain_ids.contains(to)
    }) {
        return LANE_ONLY_NEED;
    }
    MandateNeed::None
}

/// Whether this package REQUIRES a mandate before setup or compose
/// proceeds (see [`package_mandate_need`]). An offer is not a requirement.
pub fn package_requires_mandate(
    m: &crate::packages::PackageManifest,
    fleet_chain_ids: &std::collections::BTreeSet<u64>,
) -> bool {
    package_mandate_need(m, fleet_chain_ids) == MandateNeed::Required
}

/// The need of a whole selection: the most any of its packages needs.
pub fn selection_mandate_need<'a>(
    manifests: impl IntoIterator<Item = &'a crate::packages::PackageManifest>,
    fleet_chain_ids: &std::collections::BTreeSet<u64>,
) -> MandateNeed {
    manifests
        .into_iter()
        .map(|m| package_mandate_need(m, fleet_chain_ids))
        .max()
        .unwrap_or(MandateNeed::None)
}

/// Any of these packages requires a mandate (see [`package_mandate_need`]).
pub fn selection_requires_mandate<'a>(
    manifests: impl IntoIterator<Item = &'a crate::packages::PackageManifest>,
    fleet_chain_ids: &std::collections::BTreeSet<u64>,
) -> bool {
    selection_mandate_need(manifests, fleet_chain_ids) == MandateNeed::Required
}

/// The offer when a selection's only trigger is a bridge lane. Quiet, no jargon, nothing to
/// click.
pub fn mandate_offer_line() -> &'static str {
    "You can set your limits now, or the first time you move money between networks."
}

/// The next step when a setup run drafted the mandate beside the
/// owner batch — one owner session, two signatures, nothing runs before both.
pub fn mandate_and_batch_next(machine: &str) -> String {
    format!(
        "The owner signs two things in one sitting for `{machine}`: the mandate \
         (present_mandate_for_signing, then submit_mandate_signature) and the setup batch. \
         Present both now. Nothing the mandate governs runs until both are signed."
    )
}

/// The stop when the run reached the mandate step and no proposal
/// exists. There is nothing to sign yet, so nobody is asked to sign.
pub fn mandate_not_drafted_stop() -> &'static str {
    "No mandate is drafted yet, so there is nothing for the owner to sign."
}

/// The real next step when no mandate proposal exists: the four
/// profile questions, then `propose_global_mandate`, then present it.
pub fn mandate_not_drafted_next() -> &'static str {
    "No mandate is drafted yet, so there is nothing for the owner to sign. Ask the owner the \
     four profile questions in one message: what the agent should do (`intent`), whether it may \
     borrow (`allow_debt`), how much it will manage (`intended_deposit`) and how much risk to \
     take (`risk`). Call propose_global_mandate with that `profile`, then \
     present_mandate_for_signing and submit_mandate_signature with what the owner signs. Then \
     run run_quick_setup again."
}

/// The next step when the recorded answers were there and drafting the limits failed.
pub fn limits_draft_failed_next(why: &str) -> String {
    format!(
        "Orbit couldn't draft the limits: {}. Fix that, then run run_quick_setup again. Don't ask \
         the owner again for answers already recorded.",
        why.trim_end_matches('.')
    )
}

/// `next` when a mandate proposal is already pending: present it.
pub fn mandate_pending_next() -> &'static str {
    "A mandate proposal is pending. Call present_mandate_for_signing, relay its signing link to \
     the owner, then submit_mandate_signature with what they sign. Then run run_quick_setup \
     again."
}

/// Spoken when a free / corridor-only fleet has no mandate. basic-ops
/// positions are ops (approve/transfer), not venue yield/borrow.
pub fn no_mandate_reason() -> &'static str {
    "the free working kit does not require a mandate — corridor ops are \
     approve/transfer/swap — until limits are first signed; after that every \
     Safe needs them. Draft one with propose_global_mandate when composing \
     paid yield/borrow positions."
}

/// 9-step rail: the wizard never collects a mandate. Paid yield/borrow
/// uses `propose_global_mandate`, not this ceremony.
pub fn skip_mandate_first_sitting_reason() -> &'static str {
    "the 9-step rail does not collect a mandate — corridor ops (starter-kit \
     swap + basic-ops approve/transfer) need none until limits are first \
     signed; after that every Safe needs them. Propose one when you install \
     paid yield/borrow."
}

/// Swap and basic-ops harvest/dust execute without a mandate. Paid
/// `ManagePosition` (yield/borrow) does not. `fund_guardian` builds a
/// ManagePosition around `transfer_to_address` — that action is still ops.
pub fn corridor_executes_without_mandate_label(label: &str) -> bool {
    matches!(label, "swap" | "harvest")
}

/// Qualified action names that are corridor ops, not venue positions.
pub fn is_corridor_ops_action(action: &str) -> bool {
    let a = action.to_ascii_lowercase();
    a.contains("transfer_to_address")
        || a.contains("approve_spender")
        || a.contains("cancel_approval")
        || a.contains("unwrap_and_transfer")
}

/// Label (`swap`/`harvest`) **or** a corridor ops action (approve/transfer).
pub fn corridor_executes_without_mandate(label: &str, action: Option<&str>) -> bool {
    corridor_executes_without_mandate_label(label) || action.is_some_and(is_corridor_ops_action)
}

/// The qualified action a built call names in its summary (`mgmt_action` / `action`).
pub fn action_from_summary(summary_json: &str) -> Option<String> {
    let v = serde_json::from_str::<serde_json::Value>(summary_json).ok()?;
    v.get("mgmt_action")
        .or_else(|| v.get("action"))
        .and_then(|a| a.as_str())
        .map(str::to_owned)
}

/// `BuiltCall` has no CallSpec — read `mgmt_action` / `action` from summary.
pub fn corridor_executes_without_mandate_from_summary(label: &str, summary_json: &str) -> bool {
    corridor_executes_without_mandate_label(label)
        || corridor_executes_without_mandate(label, action_from_summary(summary_json).as_deref())
}

/// A transfer verb: value leaves the Safe to the recipient its leaf fixes.
pub fn is_transfer_action(action: &str) -> bool {
    let a = action.to_ascii_lowercase();
    a.contains("transfer_to_address") || a.contains("unwrap_and_transfer")
}

/// This install's own operator and guardian keys for one Safe: the two wallets Gas Top Up
/// pays by default. `signer` is the running signer's address (write build).
pub fn own_keys(
    cfg: &crate::settings::MachineConfig,
    state_dir: &std::path::Path,
    signer: Option<Address>,
) -> Vec<Address> {
    cfg.read_operator(signer)
        .into_iter()
        .chain(crate::settings::guardian_address_for(cfg, state_dir).map(|g| g.address))
        .filter(|a| !a.is_zero())
        .collect()
}

/// Does this action send value out of the Safe to anyone but `own_keys`? Read from the leaf
/// itself (the recipient its root fixes), never from a package id. A transfer whose
/// recipient cannot be read counts as paying outside (fail closed). Such a transfer is not
/// part of the no-mandate corridor: it runs only within limits the owner signed.
pub fn pays_outside(
    action: &str,
    leaf: Option<&crate::instructions::Action>,
    own_keys: &[Address],
) -> bool {
    use crate::instructions::operational::{decode_erc20, decode_fixed};
    let recipient = leaf.and_then(|l| {
        decode_fixed(l)
            .map(|t| t.recipient)
            .or_else(|_| decode_erc20(l).map(|t| t.recipient))
            .ok()
    });
    match recipient {
        Some(to) => !own_keys.contains(&to),
        None => {
            is_transfer_action(action)
                || leaf.is_some_and(|l| is_transfer_action(&l.action) || calls_native_forwarder(l))
        }
    }
}

/// Does this leaf call the native forwarder's `unwrapAndSend` anywhere? A leaf that does and
/// is not one of the exact fixed top-up shapes sends native value to a recipient that cannot
/// be read, whatever it is named.
fn calls_native_forwarder(leaf: &crate::instructions::Action) -> bool {
    let selector = alloy::primitives::keccak256("unwrapAndSend(address,uint256)");
    leaf.instruction
        .commands
        .iter()
        .any(|c| c[..4] == selector[..4])
}

pub const GAS_TOP_UP: &str = "dialectic/gas-top-up";
pub const TOKEN_TRANSFERS: &str = "dialectic/erc20-transfers";

/// Do the saved Token Transfers or Gas Top Up settings of this selection pay anyone but
/// `own_keys`? Those transfers run only within signed limits (see [`pays_outside`]), so a
/// selection that carries one needs a mandate before its root is composed. The default Gas
/// Top Up (operator and guardian) never does. A draft that cannot be read is left to
/// compose, which refuses it in its own words.
pub fn settings_pay_outside<S: AsRef<str>>(
    state_dir: &std::path::Path,
    cfg: &crate::settings::MachineConfig,
    ids: &[S],
    own_keys: &[Address],
) -> bool {
    let has = |id: &str| ids.iter().any(|i| i.as_ref() == id);
    let outside = |recipient: &str| {
        recipient
            .parse::<Address>()
            .map_or(true, |to| !own_keys.contains(&to))
    };
    let transfers = has(TOKEN_TRANSFERS)
        && crate::erc20_allowlist::load_scoped(state_dir, &cfg.chain, Some(cfg.safe))
            .is_ok_and(|d| !d.skipped && d.entries.iter().any(|e| outside(&e.recipient)));
    let gas = has(GAS_TOP_UP)
        && crate::gas_top_up::load_scoped(state_dir, &cfg.chain, Some(cfg.safe)).is_ok_and(|d| {
            !d.skipped
                && d.values
                    .recipients
                    .as_ref()
                    .is_some_and(|rows| rows.iter().any(|r| outside(&r.recipient)))
        });
    transfers || gas
}

/// Free / unset never compose. basic/pro compose so paid packages can attach.
pub fn tier_composes_root(tier: Option<&str>) -> bool {
    matches!(tier.map(str::trim), Some("basic") | Some("pro"))
}

/// A 9-step `reached` that means a Safe already exists on chain. The 13-stage
/// `current` must not send the host back to Option 1 / `configure_safe`.
pub fn quick_setup_owns_cursor(reached: &str) -> bool {
    matches!(
        reached,
        "safe_deployed"
            | "module_deployed"
            | "proposer_set"
            | "ownership_transferred"
            | "mandate_signed"
            | "batch_proposed"
            | "complete"
    )
}

/// Lives with the setup-batch planner, its only producer-side caller;
/// re-exported so `corridor::` paths keep working.
pub use super::setup_batch::emit_unverified_declared_while_enabling;

/// `next` when the onboarding batch installs no root AND compose never ran.
/// First sitting still owes a corridor root (no mandate).
pub fn rootless_starter_next() -> &'static str {
    "this batch installed no instruction root. compose_root the corridor packages \
     (dialectic/starter-kit + dialectic/basic-ops-subscribe) with no mandate, then \
     generate_onboarding_batch so setAllowedInstrRoot rides that batch. A later paid \
     package is check_now with tier=basic|pro (if the approval is already on-chain, \
     do not re-approve), then get_billing_status, then install_package the paid package, \
     then propose_global_mandate, then compose_root"
}

/// A configured machine the corridor inspects before writing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingMachine {
    pub name: String,
    pub chain: String,
    pub safe: Address,
    pub module: Address,
    pub default: bool,
    /// Whether it [`counts_as_set_up`](super::setup_scope::counts_as_set_up).
    pub set_up: bool,
}

impl ExistingMachine {
    pub fn from_settings(settings: &crate::settings::Settings) -> Vec<Self> {
        settings
            .machines
            .iter()
            .map(|(name, m)| Self {
                name: name.clone(),
                chain: m.chain.clone(),
                safe: m.safe,
                module: m.module,
                default: m.default_context,
                set_up: super::setup_scope::counts_as_set_up(settings, m),
            })
            .collect()
    }
}

/// What recording a deployed Safe into config produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordOutcome {
    /// This Safe+chain is already a `[safes.*]` block.
    Already { machine: String },
    /// Written (placeholder replaced in place, or a new block appended).
    Written {
        machine: String,
        replaced_placeholder: Option<String>,
    },
}

impl RecordOutcome {
    pub fn machine(&self) -> &str {
        match self {
            Self::Already { machine } | Self::Written { machine, .. } => machine,
        }
    }
}

/// The `deploy_block` a newly recorded Safe's block gets.
///
/// The setup receipt's block when it has one (the Safe's own, a floor below
/// the module's). Otherwise, for a Safe not yet in the config, the block the
/// module was created at, established on one endpoint at a time
/// ([`crate::onboard::discover::find_deploy_block_each`]) within `budget`.
/// `None` when the module has no code yet (the owner's setup approval creates
/// it) or no endpoint can establish it: the indexer establishes it on its
/// first read instead. Never a guessed block.
pub async fn deploy_block_to_record(
    receipt_block: Option<u64>,
    already_recorded: bool,
    provider: Option<&crate::chain::RootProvider>,
    endpoints: &[String],
    module: Address,
    budget: std::time::Duration,
) -> Option<u64> {
    if receipt_block.is_some() || already_recorded {
        return receipt_block;
    }
    let provider = provider?;
    tokio::time::timeout(
        budget,
        crate::onboard::discover::find_deploy_block_each(provider, endpoints, module),
    )
    .await
    .ok()?
    .ok()
}

/// The time recording a new Safe may spend establishing its module's deploy
/// block.
pub const RECORD_DEPLOY_BLOCK_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// Write `[safes.<chain>-safe]` from addresses the runner already confirmed.
/// Replaces `orbit-mcp init`'s 0x0 placeholder in place. Does not re-probe.
pub fn record_deployed_safe(
    config_path: &std::path::Path,
    chain: &str,
    safe: Address,
    module: Address,
    existing: &[ExistingMachine],
    now_unix: i64,
    deploy_block: Option<u64>,
) -> std::io::Result<RecordOutcome> {
    let matching: Vec<_> = existing
        .iter()
        .filter(|m| m.safe == safe && m.chain == chain && m.safe != Address::ZERO)
        .collect();
    if matching.len() > 1 || matching.first().is_some_and(|m| m.module != module) {
        return Err(std::io::Error::other(
            "Confirmed deployment conflicts with configured Safe scope",
        ));
    }
    if let Some(m) = matching.first() {
        return Ok(RecordOutcome::Already {
            machine: m.name.clone(),
        });
    }
    let name = machine_name(chain);
    let placeholders: Vec<_> = existing
        .iter()
        .filter(|m| m.safe == Address::ZERO)
        .collect();
    if placeholders.len() > 1 {
        return Err(std::io::Error::other(
            "Multiple placeholder Safes; select an unambiguous configuration before resuming",
        ));
    }
    let placeholder = placeholders.first().map(|m| m.name.clone());
    // A default Safe that was never set up, or that Orbit can't confirm as the user's, hands the
    // default to the Safe setup made; it stays listed under its name.
    let yields = existing
        .iter()
        .find(|m| m.default && !m.safe.is_zero() && !m.set_up);
    let set_default = match yields {
        Some(m) => {
            crate::safe_config::clear_default(config_path, &m.name)?;
            true
        }
        None => {
            !existing.iter().any(|m| m.default)
                && existing.iter().all(|m| m.safe.is_zero() || !m.set_up)
                && (placeholder.is_none() || existing.len() > 1)
        }
    };
    write_safe_blocks(
        config_path,
        &safe.to_checksum(None),
        &[SafeBlock {
            name: name.clone(),
            chain: chain.to_string(),
            rpc: None,
            module: Some(module.to_checksum(None)),
            deploy_block,
        }],
        set_default,
        placeholder.as_deref(),
        now_unix,
    )?;
    Ok(RecordOutcome::Written {
        machine: name,
        replaced_placeholder: placeholder,
    })
}

/// Write the starter-kit's declared Kyber mapping so first-swap can probe.
pub fn write_starter_swapper(
    config_path: &std::path::Path,
    machine: &str,
    now_unix: i64,
) -> crate::Result<std::path::PathBuf> {
    crate::migrate::add_swapper_mapping_in_config(
        config_path,
        machine,
        STARTER_KIT_SWAPPER_ADAPTER,
        STARTER_KIT_SWAPPER_ID,
        now_unix,
    )
}

/// `next` once the run has a machine in config. Never names `configure_safe`.
/// The free Working Kit is deposit + `get_swap_quote` on starter-kit assets,
/// not a composed yield root and not a leftover rail resume.
pub fn complete_next(machine: &str) -> String {
    format!(
        "Safe and module are live on `{machine}`. Now `install_package` for every selected package, then `compose_root`, then `generate_onboarding_batch`. Follow `get_onboarding_status.next` if a step reports a stop. Deposits and swaps come later and only where existing routes permit it; do not assume WETH/USDC. verify_setup({machine}) shows readiness."
    )
}

/// `next` when this run already installed the packages, composed and
/// prepared the owner batch. What is left is the owner's approval.
pub fn batch_ready_next(machine: &str) -> String {
    format!(
        "The setup batch for `{machine}` is prepared and waits for the owner. Next, the owner \
         reviews and approves it in their Safe app, through the route in `stopped` (or \
         get_onboarding_status.next). Do not install, compose or generate it again."
    )
}

/// `next` when this run installed and composed, and the batch had nothing
/// left for the owner to sign. Readiness is what is left to check.
pub fn nothing_to_sign_next(machine: &str) -> String {
    format!(
        "Setup on `{machine}` has nothing waiting for the owner. Run verify_setup({machine}) for \
         readiness and follow get_onboarding_status.next if it names a step. Deposits and \
         swaps come later and only where existing routes permit it."
    )
}

/// `next` as soon as Safe+module are written — even if the 9-step rail is
/// still at a WAIT (tx-service indexing). The Working Kit does not wait for
/// `complete`.
pub fn working_kit_next(machine: &str, complete: bool) -> String {
    if complete {
        return complete_next(machine);
    }
    format!(
        "Safe and module are live on `{machine}`. Now `install_package` for every selected package, then `compose_root` (no mandate), then `generate_onboarding_batch` so setAllowedInstrRoot rides the owner batch. Follow `get_onboarding_status.next` if a step reports a stop. Do not assume WETH/USDC"
    )
}

/// Generate the owner batch only once the Safe and module are live AND the starter-kit is
/// installed, otherwise the batch is the thin 6-tx leftover.
///
/// The milestone is `ModuleDeployed`, not `ProposerSet`: composing and batching must happen
/// before the handover, because the handover batch carries setAllowedInstrRoot.
pub fn should_prepare_owner_batch(reached: QuickSetupState, starter_kit_installed: bool) -> bool {
    starter_kit_installed && reached >= QuickSetupState::ModuleDeployed
}

/// Propose when the rail is at the sitting, or the Safe and module are live.
/// `ModuleDeployed` for the same reason as [`should_prepare_owner_batch`].
pub fn should_propose_owner_batch(
    reached: QuickSetupState,
    stopped: Option<QuickSetupState>,
    complete: bool,
    starter_kit_installed: bool,
) -> bool {
    starter_kit_installed
        && (complete
            || stopped == Some(QuickSetupState::BatchProposed)
            || reached >= QuickSetupState::ModuleDeployed)
}

/// First sitting composes the corridor (starter-kit + basic-ops) at the
/// owner-batch sitting. No mandate. Tier does not gate this — first sitting
/// always composes those two packages. Paid venue compose is a later
/// `compose_root` and still waits for `MandateDrafted`.
///
/// `tier` and `has_mandate` stay on the signature so call sites do not churn;
/// they are not consulted.
pub fn should_compose(
    _tier: Option<&str>,
    reached: QuickSetupState,
    stopped: Option<QuickSetupState>,
    complete: bool,
    _has_mandate: bool,
) -> bool {
    complete
        || stopped == Some(QuickSetupState::BatchProposed)
        || reached >= QuickSetupState::ModuleDeployed
}

/// A receipt whose `actual` is a real address — Orbit already deployed.
fn receipt_proves_safe_on_chain(chain_pic: &serde_json::Value) -> bool {
    chain_pic
        .get("steps")
        .and_then(|s| s.as_array())
        .is_some_and(|steps| {
            steps.iter().any(|s| {
                let state = s.get("state").and_then(|x| x.as_str()).unwrap_or("");
                if state != "safe_deployed" && state != "module_deployed" {
                    return false;
                }
                s.pointer("/receipt/actual")
                    .and_then(|a| a.as_str())
                    .is_some_and(|a| {
                        let h = a.trim_start_matches("0x");
                        h.len() == 40 && !h.chars().all(|c| c == '0')
                    })
            })
        })
}

/// First `reached` / `next.state` on a `quick_setup` object that owns the
/// 13-stage cursor. A finished rail (`next.kind = complete`) returns `None`
/// so `verify_setup`'s stages keep `current`.
pub fn cursor_from_quick_setup(quick_setup: &serde_json::Value) -> Option<String> {
    let obj = quick_setup.as_object()?;
    for (_chain, v) in obj {
        if !v.is_object() {
            continue;
        }
        let next_kind = v.pointer("/next/kind").and_then(|s| s.as_str());
        if next_kind == Some("complete") {
            continue;
        }
        let next_state = v
            .pointer("/next/state")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty());
        let reached = v.get("reached").and_then(|r| r.as_str()).unwrap_or("");
        if reached == "complete" && next_state.is_none() {
            continue;
        }
        if quick_setup_owns_cursor(reached) {
            return Some(next_state.unwrap_or(reached).to_string());
        }
        if receipt_proves_safe_on_chain(v) {
            return Some(next_state.unwrap_or("safe_deployed").to_string());
        }
    }
    None
}

/// Point `get_onboarding_status.current` at the 9-step rail when a Safe is
/// already on chain. Returns whether it overrode.
///
/// Only `chain`'s quick-setup entry is read, the network the status is about, never another
/// network's setup. When `chain` is the Safe's own network (`own_chain`) and the Safe's own
/// stages report its owner batch as executed, the Safe is past every quick-setup step, so
/// nothing overrides.
pub fn apply_cursor_to_status(body: &mut serde_json::Value, chain: &str, own_chain: bool) -> bool {
    if own_chain && crate::onboard::linear::stages_report_batch_executed(body) {
        return false;
    }
    let wanted = crate::kit_chain::canonicalize(chain);
    let scoped: serde_json::Map<String, serde_json::Value> = body["quick_setup"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| crate::kit_chain::canonicalize(key) == wanted)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let Some(mut cursor) = cursor_from_quick_setup(&serde_json::Value::Object(scoped)) else {
        return false;
    };
    // G1 already active: do not pin `current` on the 9-step mandate wait.
    if cursor == "mandate_signed" && thirteen_stage_is_done(body, "mandate_signed") {
        cursor = "batch_proposed".into();
    }
    // 13-stage `batch_executed` is a ROOT. Free Working Kit never sets one —
    // do not use it here. The 9-step receipt (written when module+operator
    // land) is what takes `current` off `batch_proposed`.
    body["current"] = serde_json::json!(cursor);
    body["current_stage_id"] = serde_json::json!(cursor);
    // Relayed as it stands, so in owner words; the cursor is in `current` and the agent's step
    // in `next`.
    body["summary"] = serde_json::json!(
        "Your Safe is already on the network, so setup continues from its next step."
    );
    true
}

fn thirteen_stage_is_done(body: &serde_json::Value, label: &str) -> bool {
    body["stages"].as_array().is_some_and(|stages| {
        stages.iter().any(|s| {
            s.get("stage").and_then(|v| v.as_str()) == Some(label)
                && s.get("state").and_then(|v| v.as_str()) == Some("done")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_sitting_always_installs_starter_kit_and_basic_ops() {
        assert_eq!(packages_for_tier(None), &[STARTER_KIT, BASIC_OPS]);
        assert_eq!(packages_for_tier(Some("free")), &[STARTER_KIT, BASIC_OPS]);
        assert_eq!(packages_for_tier(Some(" free ")), &[STARTER_KIT, BASIC_OPS]);
        assert_eq!(packages_for_tier(Some("basic")), &[STARTER_KIT, BASIC_OPS]);
        assert_eq!(packages_for_tier(Some("pro")), &[STARTER_KIT, BASIC_OPS]);
        assert!(!tier_composes_root(None));
        assert!(!tier_composes_root(Some("free")));
        assert!(tier_composes_root(Some("basic")));
        assert!(tier_composes_root(Some("pro")));
        assert!(corridor_packages_installed([STARTER_KIT, BASIC_OPS]));
        assert!(!corridor_packages_installed([STARTER_KIT]));
        assert!(starter_kit_installed([STARTER_KIT]));
        assert!(!starter_kit_installed(["dialectic/usd-yield"]));
    }

    #[test]
    fn machine_name_matches_configure_safe() {
        assert_eq!(machine_name("base"), "base-safe");
        assert_eq!(machine_name("mainnet"), "mainnet-safe");
    }

    #[test]
    fn cursor_ownership_starts_at_safe_deployed() {
        assert!(!quick_setup_owns_cursor("collect_inputs"));
        assert!(!quick_setup_owns_cursor("operator_ready"));
        assert!(quick_setup_owns_cursor("safe_deployed"));
        assert!(quick_setup_owns_cursor("proposer_set"));
        assert!(quick_setup_owns_cursor("complete"));
        assert!(!quick_setup_owns_cursor("identity_ok"));
    }

    #[test]
    fn unverified_feeds_emit_only_when_this_batch_enables() {
        assert!(emit_unverified_declared_while_enabling(Some(false)));
        assert!(!emit_unverified_declared_while_enabling(Some(true)));
        assert!(!emit_unverified_declared_while_enabling(None));
    }

    #[test]
    fn records_over_the_init_placeholder_and_writes_the_swapper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            crate::host_ops::starter_config().replace("[safes.my-safe]", "[safes.\"my-safe\"]"),
        )
        .unwrap();
        let safe: Address = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
            .parse()
            .unwrap();
        let module: Address = "0x000000000000000000000000000000000000dEaD"
            .parse()
            .unwrap();
        let existing = [ExistingMachine {
            name: "my-safe".into(),
            chain: "base".into(),
            safe: Address::ZERO,
            module: Address::ZERO,
            default: true,
            set_up: false,
        }];
        let out = record_deployed_safe(&path, "base", safe, module, &existing, 1_700_000_000, None)
            .expect("write");
        match &out {
            RecordOutcome::Written {
                machine,
                replaced_placeholder,
            } => {
                assert_eq!(machine, "base-safe");
                assert_eq!(replaced_placeholder.as_deref(), Some("my-safe"));
            }
            other => panic!("expected Written, got {other:?}"),
        }
        write_starter_swapper(&path, out.machine(), 1_700_000_001).expect("swapper");
        let s = crate::settings::Settings::load_from(&path).expect("loads");
        assert_eq!(s.machines.len(), 1);
        let m = &s.machines["base-safe"];
        assert_eq!(m.safe, safe);
        assert_eq!(m.module, module);
        assert_eq!(m.chain, "base");
        assert_eq!(m.swappers.get("kyber"), Some(&1));
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("[safes.my-safe]")
        );

        let again = record_deployed_safe(
            &path,
            "base",
            safe,
            module,
            &[ExistingMachine {
                name: "base-safe".into(),
                chain: "base".into(),
                safe,
                module,
                default: true,
                set_up: true,
            }],
            1_700_000_002,
            None,
        )
        .expect("idempotent");
        assert_eq!(
            again,
            RecordOutcome::Already {
                machine: "base-safe".into()
            }
        );
    }

    /// A default Safe that was never set up hands the default to the one setup made and stays
    /// listed as it is; one that is set up keeps it.
    #[test]
    fn a_safe_never_set_up_hands_over_the_default() {
        for set_up in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            let starter = crate::host_ops::starter_config();
            let old = Address::repeat_byte(0x31);
            std::fs::write(
                &path,
                starter.replace(
                    "0x0000000000000000000000000000000000000000",
                    &old.to_checksum(None),
                ),
            )
            .unwrap();
            let s = crate::settings::Settings::load_from(&path).unwrap();
            let (name, was) = s.machines.first_key_value().unwrap();
            assert!(was.default_context);
            let existing = [ExistingMachine {
                name: name.clone(),
                chain: was.chain.clone(),
                safe: old,
                module: was.module,
                default: true,
                set_up,
            }];
            let made = Address::repeat_byte(0x77);
            let module = Address::repeat_byte(0x78);
            record_deployed_safe(&path, "base", made, module, &existing, 1, Some(7)).unwrap();
            let s = crate::settings::Settings::load_from(&path).unwrap();
            assert_eq!(s.machines["base-safe"].safe, made);
            assert_eq!(s.machines[name].safe, old);
            let default = if set_up { name.as_str() } else { "base-safe" };
            assert_eq!(s.default_machine(), Some(default));
        }
    }

    /// #256: a new setup's Safe is recorded with the block from its own creation
    /// receipt, with no provider asked, so the activity scan never has to search
    /// old blocks for it.
    #[tokio::test]
    async fn a_new_setup_records_its_safes_creation_block() {
        let module: Address = "0x000000000000000000000000000000000000dEaD"
            .parse()
            .unwrap();
        let block = deploy_block_to_record(
            Some(7),
            false,
            None,
            &[],
            module,
            RECORD_DEPLOY_BLOCK_BUDGET,
        )
        .await;
        assert_eq!(block, Some(7), "taken from the receipt, no provider needed");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, crate::host_ops::starter_config()).unwrap();
        let safe: Address = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
            .parse()
            .unwrap();
        let existing = ExistingMachine::from_settings(
            &crate::settings::Settings::load_from(&path).expect("starter loads"),
        );
        let out =
            record_deployed_safe(&path, "base", safe, module, &existing, 1_700_000_000, block)
                .expect("write");
        let s = crate::settings::Settings::load_from(&path).expect("loads");
        assert_eq!(s.machines[out.machine()].deploy_block, Some(7));
    }

    #[test]
    fn cursor_from_quick_setup_prefers_next_state() {
        let v = serde_json::json!({
            "base": {
                "reached": "module_deployed",
                "next": { "state": "proposer_set", "kind": "wait" }
            }
        });
        assert_eq!(cursor_from_quick_setup(&v).as_deref(), Some("proposer_set"));
    }

    #[test]
    fn rootless_next_names_corridor_compose_then_the_paid_sitting() {
        let n = rootless_starter_next();
        assert!(n.contains("starter-kit"));
        assert!(n.contains("compose_root"));
        assert!(n.contains("setAllowedInstrRoot"));
        assert!(n.contains("check_now"));
        assert!(n.contains("install_package"));
        assert!(n.contains("propose_global_mandate"));
        let corridor = n.find("no mandate").unwrap();
        let collect = n.find("check_now").unwrap();
        let install = n.find("install_package").unwrap();
        let mandate = n.find("propose_global_mandate").unwrap();
        assert!(
            corridor < collect && collect < install && install < mandate,
            "{n}"
        );
    }

    #[test]
    fn complete_next_never_names_configure_safe() {
        let n = complete_next("base-safe");
        assert!(n.contains("base-safe"));
        assert!(n.contains("verify_setup"));
        assert!(n.contains("get_onboarding_status"));
        assert!(
            n.contains("Now `install_package`"),
            "Spec 5: the next tool is named: {n}"
        );
        assert!(n.contains("then `generate_onboarding_batch`"), "{n}");
        assert!(
            !n.contains("configure_safe"),
            "the leftover the corridor exists to delete: {n}"
        );
        assert!(
            n.contains("existing routes permit it"),
            "a quoted pair is not an executable pair: {n}"
        );
    }

    #[test]
    fn working_kit_next_does_not_look_done_before_the_corridor() {
        let n = working_kit_next("base-safe", false);
        assert!(n.contains("get_onboarding_status.next"), "{n}");
        assert!(n.contains("base-safe"), "{n}");
        assert!(!n.contains("configure_safe"), "{n}");
        assert!(
            n.contains("Do not assume WETH/USDC"),
            "working-kit leftover must not prescribe a pair the package may not price: {n}"
        );
        assert_eq!(
            working_kit_next("base-safe", true),
            complete_next("base-safe")
        );
    }

    fn fixture(name: &str) -> crate::packages::PackageManifest {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }
    fn fleet(ids: &[u64]) -> std::collections::BTreeSet<u64> {
        ids.iter().copied().collect()
    }

    /// The free Starter Kit declares bridge lanes, but a lane needs a mandate only when this
    /// fleet runs BOTH of its chains.
    #[test]
    fn starter_kit_on_one_chain_needs_no_mandate() {
        let kit = fixture("dialectic-starter-kit-0.9.0.manifest.json");
        assert!(
            !kit.bridges.is_empty(),
            "the fixture must declare lanes, or this proves nothing"
        );
        assert!(!package_requires_mandate(&kit, &fleet(&[8453])));
        assert_eq!(
            package_mandate_need(&kit, &fleet(&[8453])),
            MandateNeed::None
        );
        // A lane between two chains this fleet runs is a bridge the agent can use: a lane
        // alone offers the mandate; it never requires one in setup.
        assert_eq!(
            package_mandate_need(&kit, &fleet(&[1, 8453])),
            MandateNeed::Offered
        );
        assert!(!package_requires_mandate(&kit, &fleet(&[1, 8453])));
    }

    /// A selection whose only trigger is a bridge lane offers the mandate; a venue anywhere in
    /// it requires one.
    #[test]
    fn a_lane_only_selection_offers_and_a_venue_requires() {
        let kit = fixture("dialectic-starter-kit-0.9.0.manifest.json");
        let ops = fixture("dialectic-basic-ops-subscribe-0.2.0.manifest.json");
        let yield_ = fixture("signed-manifests/dialectic-usd-yield.manifest.json");
        let both = fleet(&[1, 8453]);
        assert_eq!(
            selection_mandate_need([&kit, &ops], &both),
            MandateNeed::Offered
        );
        assert_eq!(
            selection_mandate_need([&kit, &ops, &yield_], &both),
            MandateNeed::Required
        );
        assert_eq!(
            selection_mandate_need([&kit, &ops], &fleet(&[8453])),
            MandateNeed::None
        );
        assert_eq!(
            selection_mandate_need(std::iter::empty(), &both),
            MandateNeed::None
        );
        let offer = mandate_offer_line();
        assert!(offer.contains("set your limits now"), "{offer}");
        assert!(offer.contains("move money between networks"), "{offer}");
        assert!(
            !offer.contains("mandate") && !offer.contains("http"),
            "{offer}"
        );
    }

    #[test]
    fn the_one_session_next_names_both_signatures() {
        let n = mandate_and_batch_next("hyperevm-safe");
        assert!(
            n.contains("present_mandate_for_signing") && n.contains("setup batch"),
            "{n}"
        );
        assert!(n.contains("one sitting"), "{n}");
        assert!(!n.contains("http") && !n.contains("localhost"), "{n}");
    }

    #[test]
    fn corridor_ops_need_no_mandate() {
        let ops = fixture("dialectic-basic-ops-subscribe-0.2.0.manifest.json");
        assert!(!package_requires_mandate(&ops, &fleet(&[8453])));
        let kit = fixture("dialectic-starter-kit-0.9.0.manifest.json");
        assert!(!selection_requires_mandate([&kit, &ops], &fleet(&[8453])));
    }

    #[test]
    fn venue_packages_need_a_mandate_from_their_signed_data() {
        for name in [
            "signed-manifests/dialectic-usd-yield.manifest.json",
            "signed-manifests/dialectic-borrow.manifest.json",
            // No `directions` at all, but positions: an undeclared venue
            // fails closed, as execution does.
            "manifest-usd-yield-0.8.0.json",
        ] {
            assert!(
                package_requires_mandate(&fixture(name), &fleet(&[1, 8453])),
                "{name}"
            );
            assert_eq!(
                package_mandate_need(&fixture(name), &fleet(&[8453])),
                MandateNeed::Required,
                "{name}"
            );
        }
        let mut perps =
            serde_json::to_value(fixture("dialectic-basic-ops-subscribe-0.2.0.manifest.json"))
                .unwrap();
        perps["metadata"]["permission_template"] =
            serde_json::json!({"kind": "hyperliquid_native_perps_v1"});
        let perps: crate::packages::PackageManifest = serde_json::from_value(perps).unwrap();
        assert!(
            package_requires_mandate(&perps, &fleet(&[999])),
            "HyperCore perps"
        );
    }

    #[test]
    fn corridor_selection_does_not_require_a_mandate() {
        assert!(corridor_executes_without_mandate_label("swap"));
        assert!(corridor_executes_without_mandate_label("harvest"));
        assert!(!corridor_executes_without_mandate_label("manage_position"));
        assert!(is_corridor_ops_action("ops.transfer_to_address.USDC"));
        assert!(is_corridor_ops_action("ops.approve_spender.USDC"));
        assert!(is_corridor_ops_action("cancel_approval"));
        assert!(!is_corridor_ops_action("aavev3.add_collateral.USDC"));
        assert!(corridor_executes_without_mandate(
            "manage_position",
            Some("ops.transfer_to_address.WETH")
        ));
        assert!(!corridor_executes_without_mandate(
            "manage_position",
            Some("aavev3.supply.USDC")
        ));
        assert!(corridor_executes_without_mandate_from_summary(
            "manage_position",
            r#"{"kind":"manage_position","mgmt_action":"ops.transfer_to_address.USDC"}"#
        ));
        assert!(
            !skip_mandate_first_sitting_reason()
                .to_ascii_lowercase()
                .contains("skip")
        );
        assert!(no_mandate_reason().contains("approve/transfer"));
    }

    #[cfg(feature = "write")]
    #[test]
    fn first_sitting_skips_the_nine_step_mandate_ceremony() {
        use crate::onboard::quick_setup::{QuickSetupState, SkipDecision, StepVerdict};
        let d = SkipDecision::from_mandate(None, "base", MandateNeed::None);
        match d.verdict_for(QuickSetupState::MandateSigned) {
            Some(StepVerdict::Skipped { reason }) => {
                assert!(
                    reason.contains("does not collect a mandate") || reason.contains("need none"),
                    "{reason}"
                );
                assert!(!reason.to_ascii_lowercase().contains("skip"), "{reason}");
            }
            other => panic!("expected Skipped, got {other:?}"),
        }
    }

    /// The gates open at `ModuleDeployed`: composing and batching must finish before the
    /// handover, because the handover batch carries setAllowedInstrRoot.
    #[test]
    fn sitting_gates_match_the_rail() {
        // Still closed before the module exists, whatever else is true.
        assert!(!should_prepare_owner_batch(
            QuickSetupState::SafeDeployed,
            true
        ));
        assert!(!should_compose(
            Some("free"),
            QuickSetupState::SafeDeployed,
            None,
            false,
            false
        ));

        // Open from the module onward.
        assert!(should_prepare_owner_batch(
            QuickSetupState::ModuleDeployed,
            true
        ));
        assert!(should_propose_owner_batch(
            QuickSetupState::ModuleDeployed,
            None,
            false,
            true
        ));
        assert!(should_compose(
            Some("free"),
            QuickSetupState::ModuleDeployed,
            None,
            false,
            false
        ));

        // ...and still open at later states.
        assert!(should_prepare_owner_batch(
            QuickSetupState::OwnershipTransferred,
            true
        ));
        assert!(should_prepare_owner_batch(
            QuickSetupState::ProposerSet,
            true
        ));

        // The starter kit remains an independent requirement for the two that
        // take it; the state alone does not open them.
        assert!(!should_prepare_owner_batch(
            QuickSetupState::ProposerSet,
            false
        ));
        assert!(!should_propose_owner_batch(
            QuickSetupState::ProposerSet,
            None,
            false,
            false
        ));

        // A recorded stop at the batch still opens them from any state.
        assert!(should_propose_owner_batch(
            QuickSetupState::CollectInputs,
            Some(QuickSetupState::BatchProposed),
            false,
            true
        ));
        assert!(should_compose(
            Some("basic"),
            QuickSetupState::CollectInputs,
            Some(QuickSetupState::BatchProposed),
            false,
            false
        ));
        assert!(should_compose(
            Some("basic"),
            QuickSetupState::MandateSigned,
            None,
            false,
            true
        ));
    }

    /// A finished Safe's `current` is never another network's quick-setup step, nor a stale
    /// step of its own network's receipts.
    #[test]
    fn a_finished_safe_is_not_pointed_at_another_networks_setup() {
        let mid_setup = serde_json::json!({
            "reached": "safe_deployed",
            "next": { "kind": "wait", "state": "proposer_set" }
        });
        let finished = serde_json::json!({
            "reached": "complete",
            "next": { "kind": "complete" }
        });
        let body_with = |qs: serde_json::Value, batch: &str| {
            serde_json::json!({
                "current": "feed_live",
                "summary": "Next: confirm the feed.",
                "stages": [{"stage": "batch_executed", "state": batch}],
                "quick_setup": qs,
            })
        };
        // Base is finished; mainnet's setup is mid-way.
        let qs = serde_json::json!({ "base": finished, "mainnet": mid_setup });
        let mut body = body_with(qs.clone(), "done");
        assert!(!apply_cursor_to_status(&mut body, "base", true));
        assert_eq!(body["current"], "feed_live");
        assert!(body.get("current_stage_id").is_none());
        // Even before Base's batch, mainnet's entry is not Base's cursor.
        let mut body = body_with(qs.clone(), "active");
        assert!(!apply_cursor_to_status(&mut body, "base", true));
        assert_eq!(body["current"], "feed_live");
        // Asked about mainnet (adding that network), its own entry leads.
        let mut body = body_with(qs, "done");
        assert!(apply_cursor_to_status(&mut body, "mainnet", false));
        assert_eq!(body["current"], "proposer_set");

        // The Safe's own stale receipts stop at proposer_set, but its owner
        // batch executed: the stages win.
        let qs = serde_json::json!({ "base": mid_setup });
        let mut body = body_with(qs.clone(), "done");
        assert!(!apply_cursor_to_status(&mut body, "base", true));
        assert_eq!(body["current"], "feed_live");
        // Before the batch, the Safe's own receipts still lead.
        let mut body = body_with(qs, "active");
        assert!(apply_cursor_to_status(&mut body, "base", true));
        assert_eq!(body["current"], "proposer_set");
    }

    #[test]
    fn finished_rail_does_not_steal_the_13_stage_cursor() {
        let v = serde_json::json!({
            "base": {
                "reached": "complete",
                "next": { "kind": "complete" }
            }
        });
        assert_eq!(cursor_from_quick_setup(&v), None);
    }

    #[test]
    fn a_deploy_receipt_owns_the_cursor_even_when_reached_has_not_advanced() {
        let v = serde_json::json!({
            "base": {
                "reached": "collect_inputs",
                "next": { "kind": "wait", "state": "proposer_set" },
                "steps": [{
                    "state": "safe_deployed",
                    "receipt": {
                        "actual": "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
                    }
                }]
            }
        });
        assert_eq!(cursor_from_quick_setup(&v).as_deref(), Some("proposer_set"));
        let mut body = serde_json::json!({
            "current": "identity_ok",
            "summary": "next: identity_ok",
            "quick_setup": v
        });
        assert!(apply_cursor_to_status(&mut body, "base", true));
        assert_eq!(body["current"], "proposer_set");
        assert_eq!(body["current_stage_id"], "proposer_set");
        // The summary is relayed, so it is in owner words; the cursor it moved to is `current`.
        let summary = body["summary"].as_str().unwrap();
        assert!(
            summary.contains("already on the network"),
            "the override must say setup moved on: {summary}"
        );
        assert!(
            !summary.starts_with("next: identity_ok"),
            "agents copy summary: {summary}"
        );
    }
}

#[cfg(test)]
#[path = "corridor_paid_access_tests.rs"]
mod paid_access_tests;
