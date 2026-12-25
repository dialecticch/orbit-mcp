//! Onboarding setup-batch generation: the planner that maps verify_setup's (requirement, status)
//! pairs to sourced owner calls, its ordering and dedupe, and the fork verdict over the resulting batch.
//!
//! Batches are routed through `owner_tx` like every other producer. Only what the chain says is
//! missing is emitted. Values are never invented: missing arguments become explicit notes, not
//! guessed calldata.

use makinax::ext::OwnerCall;

use crate::{
    settings::MachineConfig,
    setup::{
        CheckStatus,
        requirements::{Requirement, label},
    },
};

/// What a refusal owes an owner when Orbit is the reason a position does not work.
///
/// Joins the requirements the planner dropped to the positions that then failed, on the
/// feed-route target address. Returns `None` when no dropped requirement touches any failing
/// position, in which case the refusal is about the position and is not softened.
pub fn dropped_requirement_annex(
    dropped: &[DroppedRequirement],
    position_tokens: &std::collections::BTreeMap<
        String,
        std::collections::BTreeSet<alloy::primitives::Address>,
    >,
    failing: impl IntoIterator<Item = String>,
) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for pid in failing {
        let Some(tokens) = position_tokens.get(&pid) else {
            continue;
        };
        for d in dropped
            .iter()
            .filter(|d| d.feed_route_target.is_some_and(|t| tokens.contains(&t)))
        {
            let token = d.feed_route_target.expect("filtered on Some");
            lines.push(format!(
                "position `{pid}` needs the price route for {} — Orbit did NOT put it in the \
                 setup batch. Reason: {}{}",
                token.to_checksum(None),
                d.detail,
                match d.remedy {
                    Some(r) => format!(". Remedy: {r}"),
                    None => String::new(),
                }
            ));
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.sort();
    lines.dedup();
    Some(format!(
        "THIS MAY NOT BE A DEFECT IN THE POSITION — the setup batch this composition built \
         omitted {} declared requirement(s) that the failing position(s) depend on, so the fork \
         tested a machine Orbit itself chose not to finish configuring. That omission is \
         deliberate, so re-running will not change it. {}",
        lines.len(),
        lines.join(" | ")
    ))
}

/// Why a declared requirement did not become a call.
///
/// A code, not a sentence: `notes` carries the prose, and a program cannot join on prose. The join
/// between a drop and a refused position is on this and on an address, never on text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DropReason {
    /// Declared as somebody else's call (`who != safe_owner`).
    NotTheSafeOwners,
    /// Retired: a declared route is never dropped for what its target token is. Kept so a stored
    /// drop still deserializes; nothing produces it, and
    /// `no_declared_requirement_is_dropped_for_what_its_token_is` asserts that.
    SuspectFeedRoute,
    /// The manifest declares the requirement with no `set` call, so there is
    /// nothing to render without inventing values.
    NoSetCall,
    /// A `bridge_loss_cap` declared outside any `bridges[]` entry — no
    /// bridgeId identifies it.
    LossCapWithoutBridgeId,
    /// A loss cap with a bridgeId that still could not be planned.
    LossCapUnplannable,
    /// The declared feed-route arguments are unemittable as written.
    RouteArgumentsRefused,
    /// The chain did not answer the check, so neither emitting nor skipping
    /// is defensible.
    ChainDidNotAnswer,
    /// The batch needs a value that has no config source, so the requirement could not even be
    /// constructed. Without it the missing requirement is invisible: with no `guardian_address`
    /// the guardian requirement is never built and the batch comes out short a call the guardian
    /// cannot function without; the guardian is not deferrable.
    NotConfigured,
}

impl DropReason {
    /// What the owner can actually do, or `None` when the answer is not theirs.
    pub fn remedy(self) -> Option<&'static str> {
        match self {
            // Retired: nothing produces this variant; a stored record gets an honest answer.
            Self::SuspectFeedRoute => Some(
                "nothing — this drop reason is retired; declared routes are emitted as given \
                 and preventing double-counting is the curator's job at publish time",
            ),
            Self::NotTheSafeOwners => {
                Some("coordinate with the declared owner; this is not a Safe-owner call")
            }
            Self::ChainDidNotAnswer => Some("re-run verify_setup once the chain answers"),
            // The one drop whose remedy is a config edit the owner can make now, so it names the exact key and command.
            Self::NotConfigured => Some(
                "create the key with `create_operator_keystore` (role guardian), or the owner runs \
                 `orbit-mcp keystore-create --role guardian` in their own terminal; put its public \
                 address in `[safes.<name>].guardian_address`, and re-run \
                 generate_onboarding_batch — the guardian is NOT deferrable, and adding it later \
                 costs a second owner signature",
            ),
            Self::NoSetCall
            | Self::LossCapWithoutBridgeId
            | Self::LossCapUnplannable
            | Self::RouteArgumentsRefused => None,
        }
    }
}

/// A declared requirement the planner did not turn into a call, and why.
///
/// Structured beside `notes`, never instead of it: the prose keeps its audience and gains a
/// machine-readable twin, so "never silently dropped" is enforceable.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DroppedRequirement {
    pub label: String,
    pub reason: DropReason,
    /// The typed code the owner page words, from [`drop_code`]; the prose in `detail` stays with the agent.
    pub code: &'static str,
    /// The same sentence the note carries, for a reader who has only this.
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remedy: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    /// The join key. For a `setFeedRoute` requirement, the token whose price route was not
    /// registered, so a position that later fails on a fork can be matched to this drop by address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_route_target: Option<alloy::primitives::Address>,
    /// For a `NotTheSafeOwners` drop, the party the manifest declares it for (`who`), so a surface
    /// can say what waits on whom.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
}

/// The typed code of a drop. The guardian has its own (the owner must know nothing can pause the
/// module); every other drop carries its reason. `guardian` says the dropped requirement is the
/// guardian, decided on the requirement, never on its label.
pub fn drop_code(guardian: bool, reason: DropReason) -> &'static str {
    match reason {
        DropReason::NotConfigured if guardian => "guardian_not_configured",
        DropReason::NotConfigured => "value_not_configured",
        DropReason::NotTheSafeOwners => "not_the_safe_owners",
        DropReason::SuspectFeedRoute => "suspect_feed_route",
        DropReason::NoSetCall => "no_set_call",
        DropReason::LossCapWithoutBridgeId => "loss_cap_without_bridge_id",
        DropReason::LossCapUnplannable => "loss_cap_unplannable",
        DropReason::RouteArgumentsRefused => "route_arguments_refused",
        DropReason::ChainDidNotAnswer => "chain_did_not_answer",
    }
}

/// What the agent and the owner are told when a package's bridge lanes for this module could not
/// be established: plain, and the same at the execute gate, the owner batch and a migration batch.
pub const BRIDGE_LANES_UNCHECKED: &str =
    "couldn't check this wallet's bridge settings right now; try again shortly";

/// The permanent counterpart of [`BRIDGE_LANES_UNCHECKED`]: the package's
/// bridge settings do not cover this wallet's module, and retrying will not
/// change that.
pub const BRIDGE_LANES_NOT_COVERED: &str = "This package's bridge settings don't cover this \
    wallet's module, so no bridges are offered for it.";

/// The words that mark a note as a deliberate leave-alone: the setting is registered on the module
/// and belongs to whoever governs the position, so this batch does not touch it. A disclosure,
/// never a requirement left unchecked.
pub const LEFT_ALONE: &str = "left alone deliberately, not overlooked: its aggregator and staleness tolerance belong to whoever governs the position, not to this batch.";

/// `what` followed by [`LEFT_ALONE`].
pub fn left_alone_note(what: &str) -> String {
    format!("{what} — {LEFT_ALONE}")
}

/// Whether a planner note is only a [`LEFT_ALONE`] disclosure.
pub fn is_left_alone(note: &str) -> bool {
    note.contains(LEFT_ALONE)
}

/// The planned onboarding calls plus full disclosure of what was not emitted and why.
#[derive(Debug)]
pub struct PlannedCalls {
    /// Why no batch may be delivered at all: the module this Safe needs can't be created and
    /// enabled exactly as predicted, or a package's bridge lanes for this module could not be
    /// established ([`PlannedCalls::refusal_code`] tells which). Set: `calls` is empty and the caller refuses.
    pub module_refusal: Option<String>,
    pub calls: Vec<OwnerCall>,
    /// Which requirement each call addresses (parallel to `calls`); the post-batch fork re-check
    /// asserts exactly these flip to Ok.
    pub covered: Vec<Requirement>,
    /// Missing/unverified requirements that could NOT be turned into calls,
    /// each with the honest reason (no source, wrong fixer, deliberate
    /// state) — never silently dropped.
    pub notes: Vec<String>,
    /// The same drops, structured; see [`DroppedRequirement`]. Every declared requirement the
    /// planner passed over appears here exactly once, which is what
    /// `every_declared_requirement_is_emitted_or_dropped` asserts.
    ///
    /// Two populations: declared requirements the planner deliberately passed over carry a reason
    /// the owner can act on (`feed_route` ones carry the join key that reaches a refusal);
    /// `ChainDidNotAnswer` entries cover requirements of every kind, carry no join key, and are
    /// for disclosure only.
    pub dropped: Vec<DroppedRequirement>,
    /// Different staleness limits declared for one price source. Composition refuses on any entry; Orbit never picks one.
    pub aggregator_conflicts: Vec<AggregatorConflict>,
    pub nothing_to_do: bool,
    /// The module waits are not set and the owner has not chosen one yet. A tool that would hand
    /// this batch to the owner stops and asks (`setup::cooldowns::QUESTION`) instead.
    pub cooldown_choice_needed: bool,
    /// A wait on a live module could not be read. A tool that would hand this batch to the owner
    /// refuses plainly; it never plans a value over an unread one.
    pub cooldown_unreadable: bool,
}

impl PlannedCalls {
    /// A plan that delivers no batch, for `refusal`.
    fn refused(refusal: String) -> Self {
        PlannedCalls {
            module_refusal: Some(refusal.clone()),
            calls: Vec::new(),
            covered: Vec::new(),
            notes: vec![refusal],
            dropped: Vec::new(),
            aggregator_conflicts: Vec::new(),
            nothing_to_do: false,
            cooldown_choice_needed: false,
            cooldown_unreadable: false,
        }
    }

    /// The machine-readable code of [`Self::module_refusal`].
    pub fn refusal_code(&self) -> &'static str {
        match self.module_refusal.as_deref() {
            Some(BRIDGE_LANES_UNCHECKED) => "bridge_lanes_unverified",
            Some(BRIDGE_LANES_NOT_COVERED) => "bridge_lanes_not_covered",
            Some(why) if why.starts_with(MODULE_ROUTE_UNCHECKED) => "module_route_unchecked",
            Some(why)
                if why.ends_with(MODULE_PROVIDER_CLOSED_UPDATE)
                    || why.ends_with(MODULE_PROVIDER_CLOSED_LATER) =>
            {
                "module_provider_closed"
            }
            _ => "module_not_as_predicted",
        }
    }

    /// The error data of [`Self::module_refusal`]: its code, plus `"retry": true` when the
    /// refusal is temporary (bridge lanes not checked yet, or the connection failed while the
    /// module's address or creation route was read), so the owner page offers a retry.
    /// `connection_failed` says whether a failed read's text means that the connection failed.
    pub fn refusal_data(&self, connection_failed: fn(&str) -> bool) -> serde_json::Value {
        match &self.module_refusal {
            Some(why)
                if (why.starts_with(MODULE_ADDRESS_UNREAD)
                    || why.starts_with(MODULE_ROUTE_UNCHECKED))
                    && connection_failed(why) =>
            {
                module_unverified_data(true)
            }
            _ => refusal_data(self.refusal_code()),
        }
    }
}

/// The error data when Orbit couldn't check the module's creation before the setup approval:
/// `"retry": true` when the connection failed. That check only reads, so the owner page may ask
/// again by itself. Any other cause carries no retry.
pub fn module_unverified_data(connection_failed: bool) -> serde_json::Value {
    let mut data = serde_json::json!({"code": "module_creation_unverified"});
    if connection_failed {
        data["retry"] = serde_json::json!(true);
    }
    data
}

/// The error data for a refusal code: `{"code": …}`, plus `"retry": true` for
/// `bridge_lanes_unverified`, the one that clears on its own once the lanes are checked.
pub fn refusal_data(code: &str) -> serde_json::Value {
    if code == "bridge_lanes_unverified" {
        serde_json::json!({"code": code, "retry": true})
    } else {
        serde_json::json!({"code": code})
    }
}

/// The accounting currency the module Orbit's setup creates counts value in once the owner's setup
/// batch has run: the oracle's US-dollar reference. The module is created with no currency
/// (`module_factory::walled_init` has none) and no planned batch sets one (an address(0) currency
/// satisfies `Requirement::AccountingCurrencySet`). Bound into the one-signature setup approval
/// as the planned currency of a Safe not created yet.
pub const PLANNED_ACCOUNTING_CURRENCY: alloy::primitives::Address =
    alloy::primitives::Address::ZERO;

/// The declared dependency order for an onboarding batch.
///
/// Each constraint is a real revert if violated:
/// - `enableModule` first: every module setter reverts until the Safe has enabled it.
/// - feed routes before `setAccountingCurrency`: setting a currency whose feed route is not registered reverts.
/// - `setAllowedInstrRoot` last: it is computed from a composition run against everything above it.
/// - operating mode after the root, when present: entering WALLED before the permissions are in
///   place locks the Safe out of its own setup.
///
/// A call whose signature is not listed sorts into `UNKNOWN_STAGE`, between the module setters
/// and the root.
fn stage_of(sig: &str) -> u8 {
    match sig.split('(').next().unwrap_or("") {
        // The module is created by this batch before anything can enable or configure it.
        "createModuleFree" => 0,
        "enableModule" => 1,
        // Routes before the currency that depends on one.
        "setFeedRoute" => 2,
        "setAccountingCurrency" => 3,
        "addOperator" => 4,
        "addGuardian" => 5,
        "setSwapperTargets" | "setSwapper" => 6,
        "setMaxPositionIncreaseLossBps" | "setMaxPositionDecreaseLossBps" | "setMaxSwapLossBps" => {
            7
        }
        "setInstrCooldownDuration" | "setSwapCooldownDuration" => 8,
        "addRecipient" => 9,
        "setMaxBridgeLossBps" => 10,
        "setAllowedInstrRoot" => 12,
        "setOperatingMode" | "setLockdownMode" => 13,
        _ => UNKNOWN_STAGE,
    }
}

/// Where an unrecognized call sorts: after everything with a known dependency, before the root.
/// Not first and not 255: an unknown call must not preempt the module's creation or
/// `enableModule`, nor displace the root from last.
const UNKNOWN_STAGE: u8 = 11;

/// What the caller read about this Safe's module before planning. Only a live read lets the batch create a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModulePrediction {
    /// Not read. The batch never creates a module (the compose paths, which only plan settings on a module that exists).
    NotRead,
    /// The address the Safe's own `createModuleFree` creates, read live from
    /// the factory and registry, and whether any code is at it.
    Read {
        predicted: alloy::primitives::Address,
        code_empty: bool,
        /// The source and salt `predicted` was computed for, which the creation call must use.
        creation: ModuleCreation,
    },
    /// The prediction couldn't be read.
    Unreadable(String),
    /// Composition's first-composition proof only: the module doesn't exist yet and is created on
    /// the disposable proof fork (verified against the live prediction there). Plan as for a fresh
    /// module, but never create or enable it: only `Read` (onboarding) may plan a creation.
    FreshForProof,
}

/// How this Safe's module is created: the source (the call target and the CREATE2 deployer) and
/// the salt before the per-Safe namespacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleCreation {
    pub source: crate::chain::module_factory::ModuleSource,
    pub salt: alloy::primitives::B256,
}

impl ModuleCreation {
    /// Today's creation on a measured chain: the Makina factory, salt 0.
    pub fn makina(chain_id: u64) -> Option<Self> {
        crate::chain::module_factory::ModuleSource::makina_for_chain(chain_id).map(|source| Self {
            source,
            salt: crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
        })
    }
}

/// Why a batch for a Safe whose module is missing may not be delivered, or
/// `None` when it may (creating it exactly as predicted, or not asked).
pub fn module_refusal(
    cfg: &MachineConfig,
    module_missing: bool,
    route_free: bool,
    prediction: &ModulePrediction,
) -> Option<String> {
    if !module_missing {
        return None;
    }
    match prediction {
        ModulePrediction::NotRead | ModulePrediction::FreshForProof => None,
        ModulePrediction::Unreadable(why) => Some(format!(
            "{MODULE_ADDRESS_UNREAD}, so this batch can't create or enable \
             it ({why}); nothing was prepared — try again in a moment"
        )),
        ModulePrediction::Read { predicted, .. } if *predicted != cfg.module => Some(format!(
            "the configured module ({:?}) isn't the module this Safe creates ({predicted:?}); \
             nothing was prepared. Check this Safe's configuration before setting it up",
            cfg.module
        )),
        ModulePrediction::Read {
            predicted,
            code_empty: false,
            ..
        } => Some(format!(
            "there is already a contract at this Safe's module address ({predicted:?}) that \
             isn't a module this Safe created; nothing was prepared and nothing will be enabled"
        )),
        ModulePrediction::Read { .. } if !route_free => Some(MODULE_ROUTE_CLOSED.into()),
        ModulePrediction::Read { .. } => None,
    }
}

/// The start of [`module_refusal`]'s answer when the module's address couldn't be read.
const MODULE_ADDRESS_UNREAD: &str = "this Safe's module address couldn't be read";

/// [`module_refusal`]'s answer for a creation route that isn't open.
pub const MODULE_ROUTE_CLOSED: &str = "this Safe's module can't be created right now (the module factory isn't open for it); nothing was prepared";

/// The refusal when the creation route couldn't be read: a wait.
pub const MODULE_ROUTE_UNCHECKED: &str = "Orbit couldn't check whether this wallet's module can be created just now, so nothing was prepared. Nothing is wrong with your wallet; try again in a moment.";

const MODULE_PROVIDER_CLOSED_UPDATE: &str = "nothing was prepared. Update Orbit, then try again.";
const MODULE_PROVIDER_CLOSED_LATER: &str =
    "nothing was prepared. There is nothing to change on your side; try again later.";

/// Why a missing module can't be created on `route`, in the person's words: a route that couldn't
/// be read is a wait, a closed provider route names what the person can do. `None` when open.
/// The module is never created another way instead.
pub fn route_refusal(route: &crate::chain::module_factory::CreationRoute) -> Option<String> {
    use crate::chain::module_factory::{CreationRoute, PROVIDER_NOT_AUTHORISED};
    match route {
        CreationRoute::Free => None,
        CreationRoute::Restricted => Some(MODULE_ROUTE_CLOSED.into()),
        CreationRoute::Unasked(why) => Some(format!("{MODULE_ROUTE_UNCHECKED} ({why})")),
        CreationRoute::ProviderClosed(why) => Some(format!(
            "{why}, so this wallet's module can't be created yet; {}",
            if why == PROVIDER_NOT_AUTHORISED {
                MODULE_PROVIDER_CLOSED_LATER
            } else {
                MODULE_PROVIDER_CLOSED_UPDATE
            }
        )),
    }
}

/// On a Safe whose module comes from Orbit's provider, a batch may switch on (`enableModule`)
/// only the module it creates in the same batch. Anything else at that address could be a
/// forged module (isOrbitModule and safe() match, but the Safe never switched it on), so the
/// batch is refused. `orbit_source`: the Safe's recorded module source is Orbit's provider (or,
/// with no record, the chain's current one). A Makina-factory module never asks.
pub fn orphan_enable_refusal(
    orbit_source: bool,
    calls: &[OwnerCall],
    prediction: &ModulePrediction,
) -> Option<String> {
    if !orbit_source {
        return None;
    }
    // The address switched on must be the one this batch creates (the live prediction the creation call was built for).
    let created = match prediction {
        ModulePrediction::Read { predicted, .. }
            if calls.iter().any(|c| is_module_creation(&c.sig)) =>
        {
            Some(*predicted)
        }
        _ => None,
    };
    let orphan = calls
        .iter()
        .filter(|c| c.sig == "enableModule(address)")
        .any(|c| {
            let enabled = c
                .args
                .first()
                .and_then(|a| a.parse::<alloy::primitives::Address>().ok());
            enabled.is_none() || enabled != created
        });
    orphan.then(|| ORPHAN_ENABLE_REFUSAL.to_string())
}

/// The creation whose landing is re-checked right before a batch is handed over: only a batch that
/// creates the module through Orbit's provider. `None` for a Makina-factory creation (no extra reads).
pub fn handover_landing_check(
    calls: &[OwnerCall],
    prediction: &ModulePrediction,
) -> Option<ModuleCreation> {
    match prediction {
        ModulePrediction::Read { creation, .. }
            if calls.iter().any(|c| is_module_creation(&c.sig))
                && matches!(
                    creation.source,
                    crate::chain::module_factory::ModuleSource::OrbitProvider { .. }
                ) =>
        {
            Some(*creation)
        }
        _ => None,
    }
}

/// [`orphan_enable_refusal`]'s answer.
pub const ORPHAN_ENABLE_REFUSAL: &str = "this wallet's planned module address holds a contract that this setup approval doesn't create, so Orbit won't switch it on; nothing was prepared. Prepare setup again; Orbit will use the next address";

/// The `createModuleFree` signature the owner's batch calls on the Makina factory.
pub const CREATE_MODULE_FREE_SIG: &str =
    crate::chain::module_factory::MAKINA_CREATE_MODULE_FREE_SIG;

/// The `createModuleFree` signature the owner's batch calls on Orbit's
/// module provider: no `referralKey`.
pub const ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG: &str =
    crate::chain::module_factory::ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG;

/// Whether a batch call creates the module, from either source.
pub fn is_module_creation(sig: &str) -> bool {
    crate::chain::module_factory::is_create_module_free_sig(sig)
}

/// The owner-batch call that creates this Safe's module, from the Safe (so the module is keyed to
/// it), with production's walled init. Sent to the source's call target with the creation's salt.
/// The Makina factory's call also carries Orbit's referral key; Orbit's module provider takes only
/// the init and the salt (it supplies the key itself), under its own selector. Refused when the
/// network has no measured factory.
pub fn module_creation_call(
    machine: &str,
    cfg: &MachineConfig,
    predicted: alloy::primitives::Address,
    creation: &ModuleCreation,
) -> Result<OwnerCall, String> {
    use crate::chain::module_factory as mf;
    let chain_id = crate::chain::chain_id_for(&cfg.chain)
        .ok_or_else(|| format!("{} is not a known network", cfg.chain))?;
    mf::measured_factory_for_chain(chain_id).ok_or_else(|| {
        format!(
            "this Safe has no module yet and no module factory has been measured on chain \
             {chain_id}, so this batch can't create one; nothing about it is emitted"
        )
    })?;
    let p = mf::walled_init(cfg.safe);
    let init = format!(
        "({:?},{},{:?},{},{},{},{},{})",
        p.safe,
        p.initialOperatingMode,
        p.initialAllowedInstrRoot,
        p.initialMaxPositionIncreaseLossBps,
        p.initialMaxPositionDecreaseLossBps,
        p.initialInstrCooldownDuration,
        p.initialMaxSwapLossBps,
        p.initialSwapCooldownDuration
    );
    let (contract, args) = match creation.source {
        mf::ModuleSource::MakinaFactory { .. } => (
            "ModuleFactory",
            vec![
                init,
                format!("{:?}", creation.salt),
                format!("{:?}", crate::onboard::deploy::ORBIT_REFERRAL_KEY),
            ],
        ),
        mf::ModuleSource::OrbitProvider { .. } => {
            ("OrbitProvider", vec![init, format!("{:?}", creation.salt)])
        }
    };
    Ok(OwnerCall {
        to: creation.source.call_target(),
        sig: mf::create_module_free_sig(&creation.source).into(),
        args,
        summary: format!(
            "{contract}.createModuleFree — create this Safe's module at {predicted:?}, walled, \
             owned by the Safe — source: machines.{machine}.safe"
        ),
    })
}

/// The manifest `type` whose value is suggested rather than declared.
const LOSS_CAP_TYPE: &str = "bridge_loss_cap";

/// Add a call to the batch unless the identical call is already in it, and say which position it
/// collapsed into.
///
/// The one dedupe, at the single point where calls enter the batch: per-producer dedupes do not
/// compose, and a duplicate `addRecipient` reverts on the fork. A batch is a set of calls, so
/// this is enforced here and nowhere else.
fn emit(calls: &mut Vec<OwnerCall>, call: OwnerCall) -> Option<usize> {
    // Hex case is not a difference: the same address in different capitalisation encodes to
    // identical calldata. The signature is compared exactly, since a function name is case-sensitive.
    let same = |c: &OwnerCall| {
        c.to == call.to
            && c.sig == call.sig
            && c.args.len() == call.args.len()
            && std::iter::zip(&c.args, &call.args).all(|(a, b)| a.eq_ignore_ascii_case(b))
    };
    if let Some(i) = calls.iter().position(same) {
        return Some(i);
    }
    calls.push(call);
    None
}

/// `emit`, with the collapse disclosed against the requirement that caused it. Every producer goes
/// through this one door.
/// Record a requirement the planner passed over: the prose note plus the structured twin, in one
/// function so a drop path cannot add the note and forget the record.
fn drop_requirement(
    notes: &mut Vec<String>,
    dropped: &mut Vec<DroppedRequirement>,
    req: &Requirement,
    reason: DropReason,
    detail: String,
) {
    notes.push(detail.clone());
    let (package_id, feed_route_target) = match req {
        Requirement::Declared {
            package_id,
            req: declared,
            ..
        } => (
            Some(package_id.clone()),
            crate::setup::requirements::feed_route_target(declared),
        ),
        _ => (None, None),
    };
    dropped.push(DroppedRequirement {
        code: drop_code(
            matches!(req, Requirement::GuardianAuthorized { .. }),
            reason,
        ),
        label: label(req),
        reason,
        detail,
        remedy: reason.remedy(),
        package_id,
        feed_route_target,
        owned_by: None,
    });
}

struct FoldedCall {
    note_index: usize,
    call_index: usize,
    context: String,
}

fn emit_or_note(
    calls: &mut Vec<OwnerCall>,
    notes: &mut Vec<String>,
    folded: &mut Vec<FoldedCall>,
    context: &str,
    call: OwnerCall,
) {
    if let Some(prior) = emit(calls, call) {
        folded.push(FoldedCall {
            note_index: notes.len(),
            call_index: prior,
            context: context.to_owned(),
        });
        // Filled after dependency sorting, using the final call position.
        notes.push(String::new());
    }
}

/// The `setMaxBridgeLossBps` call for one bridgeId, or the reason there is none.
///
/// One implementation, because a loss cap reaches the planner by two routes and they must answer
/// identically: a `[machines.*.bridge_intents]` lane (`Requirement::BridgeLossCap`) and a
/// package's declared requirement (`Requirement::Declared` with `type = "bridge_loss_cap"`).
fn plan_loss_cap(
    bridge_id: u16,
    cfg: &MachineConfig,
    suggested_caps: &[crate::packages::ReconciledCap],
    owner_cap_overrides: &std::collections::BTreeMap<u16, u32>,
) -> std::result::Result<OwnerCall, String> {
    let suggested = suggested_caps.iter().find(|c| c.bridge_id == bridge_id);
    let (bps, source, disclosure) = match (owner_cap_overrides.get(&bridge_id), suggested) {
        // An explicit owner instruction outranks the curator, and is recorded as such so the batch
        // never presents an owner instruction as a curator suggestion.
        (Some(bps), s) => (
            *bps,
            "owner_override",
            match s {
                Some(c) => format!(
                    "OWNER OVERRIDE to {bps}bps, replacing the curator suggestion of {}bps. {}",
                    c.bps,
                    c.note()
                ),
                None => format!("OWNER OVERRIDE to {bps}bps (no curator suggestion present)"),
            },
        ),
        (None, Some(c)) => (c.bps, "curator_suggested", c.note()),
        // No source at all: the reason is the absence of a source rather than a policy about caps.
        (None, None) => {
            return Err(format!(
                "no curator-suggested cap for bridgeId {bridge_id} in any installed manifest \
                 (older schema) — the bps value is a risk decision with NO source, and is NOT \
                 invented. Ask the curator to publish a suggestion, or set it deliberately in the \
                 Safe app."
            ));
        }
    };
    Ok(OwnerCall {
        to: cfg.module,
        sig: "setMaxBridgeLossBps(uint16,uint256)".into(),
        args: vec![bridge_id.to_string(), bps.to_string()],
        summary: format!(
            "setMaxBridgeLossBps({bridge_id}, {bps}) — {} — source: {source}. {disclosure}",
            makinax::ext::BridgeKind::describe_id(bridge_id),
        ),
    })
}

/// The newest composed rootfile for `machine` under `state/calibers`, with its root recomputed on load.
///
/// compose_root writes `{machine}-{ts}.rootfile.toml` (a refused composition stays
/// `.rejected.toml`, which this never matches), and the root comes from rebuilding the merkle tree
/// over the file's own leaves, never from a header a tampered artifact could inject.
///
/// A newer (or same-second) `{machine}-{ts}.no-root.toml` supersedes every older rootfile: a
/// configuration-only composition on an unrooted Safe means the current selection has nothing to
/// root, and an older rootfile composed for other packages must never become its first root.
pub async fn latest_composed_root(
    state_dir: &std::path::Path,
    machine: &str,
) -> Option<(std::path::PathBuf, alloy::primitives::B256)> {
    // Same path as `setup_plan::pending_marker_path`, spelled out because this module may not
    // import product paths (tests/import_boundary.rs).
    if state_dir
        .join("setup-selection-pending")
        .join(hex::encode(machine))
        .try_exists()
        .unwrap_or(true)
    {
        return None;
    }
    let dir = state_dir.join("calibers");
    let prefix = format!("{machine}-");
    let mut newest: Option<std::path::PathBuf> = None;
    let mut newest_ts = 0i64;
    let mut no_root_ts: Option<i64> = None;
    for e in std::fs::read_dir(&dir).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        if let Some(ts) = rest
            .strip_suffix(NO_ROOT_SUFFIX)
            .and_then(|s| s.parse::<i64>().ok())
        {
            no_root_ts = no_root_ts.max(Some(ts));
            continue;
        }
        let Some(stem) = rest.strip_suffix(".rootfile.toml") else {
            continue;
        };
        let Ok(ts) = stem.parse::<i64>() else {
            continue;
        };
        if ts >= newest_ts {
            newest_ts = ts;
            newest = Some(e.path());
        }
    }
    if no_root_ts.is_some_and(|t| t >= newest_ts) {
        return None;
    }
    let path = newest?;
    let lib = crate::instructions::library::InstructionLibrary::load(
        &makinax::ext::RootfileSource::Local(path.clone()),
    )
    .await
    .ok()?;
    Some((path, lib.root()))
}

/// How the last composition attempt for `machine` ended, from the artifacts compose_root leaves
/// behind: a delivered run writes `.rootfile.toml`, a refused one `.rejected.toml`. "Never run" and
/// "run and blocked" call for opposite responses (deliver with disclosure vs refuse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeAttempt {
    /// No composition artifact of either kind exists for this safe.
    NeverRun,
    /// The newest artifact is a `.rejected.toml`: the last attempt was blocked.
    Blocked,
    /// The newest artifact is a delivered `.rootfile.toml`.
    Composed,
    /// The newest artifact is a `.no-root.toml`: the last composition was configuration-only on an
    /// unrooted Safe, so there is no root to install and every older rootfile is superseded.
    ConfigurationOnly,
}

/// Suffix of the record a configuration-only composition on an unrooted Safe leaves in
/// `calibers/`: `{machine}-{ts}.no-root.toml`.
pub const NO_ROOT_SUFFIX: &str = ".no-root.toml";

/// Record that the newest composition for `machine` delivered no root, so
/// older rootfiles stop being candidates for the first owner batch.
pub fn record_no_root_composition(
    state_dir: &std::path::Path,
    machine: &str,
    ts: i64,
    package_ids: &[String],
) -> std::io::Result<()> {
    let dir = state_dir.join("calibers");
    std::fs::create_dir_all(&dir)?;
    let body = format!(
        "# Configuration-only composition: no instruction root.\npackages = {}\n",
        serde_json::to_string(package_ids).unwrap_or_else(|_| "[]".into())
    );
    std::fs::write(dir.join(format!("{machine}-{ts}{NO_ROOT_SUFFIX}")), body)
}

pub fn latest_compose_attempt(state_dir: &std::path::Path, machine: &str) -> ComposeAttempt {
    compose_attempt_in(&state_dir.join("calibers"), machine)
}

fn compose_attempt_in(dir: &std::path::Path, machine: &str) -> ComposeAttempt {
    let prefix = format!("{machine}-");
    let mut newest_ts = i64::MIN;
    let mut newest = ComposeAttempt::NeverRun;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return ComposeAttempt::NeverRun;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_prefix(&prefix) else {
            continue;
        };
        let (stem, kind) = if let Some(s) = stem.strip_suffix(".rootfile.toml") {
            (s, ComposeAttempt::Composed)
        } else if let Some(s) = stem.strip_suffix(".rejected.toml") {
            (s, ComposeAttempt::Blocked)
        } else if let Some(s) = stem.strip_suffix(NO_ROOT_SUFFIX) {
            (s, ComposeAttempt::ConfigurationOnly)
        } else {
            continue;
        };
        let Ok(ts) = stem.parse::<i64>() else {
            continue;
        };
        // Same second: the no-root record wins, as in `latest_composed_root`.
        if ts > newest_ts
            || (ts == newest_ts
                && (kind == ComposeAttempt::ConfigurationOnly
                    || newest != ComposeAttempt::ConfigurationOnly))
        {
            newest_ts = ts;
            newest = kind;
        }
    }
    newest
}

/// Feed-route reads fail while the module is not enabled. If this batch is about to `enableModule`,
/// the declared set-calls are emitted anyway, so one owner sitting covers them.
/// A declared requirement whose part belongs to someone other than the Safe's owners.
fn owned_by_another(req: &Requirement) -> bool {
    matches!(req, Requirement::Declared { req: declared, .. } if declared.who != "safe_owner")
}

pub fn emit_unverified_declared_while_enabling(module_enabled_on_safe: Option<bool>) -> bool {
    module_enabled_on_safe == Some(false)
}

/// Map verify_setup's (requirement, status) pairs to sourced owner calls.
/// `module_enabled_on_safe`: `Some(false)` prepends `Safe.enableModule`;
/// `None` (unreadable) becomes a note.
pub fn plan_calls(
    machine: &str,
    cfg: &MachineConfig,
    module_enabled_on_safe: Option<bool>,
    // The on-chain root as read (None = unreadable), and the locally composed root when a
    // composition exists for this safe (None = none yet).
    onchain_root: Option<alloy::primitives::B256>,
    composed_root: Option<alloy::primitives::B256>,
    pairs: &[(Requirement, CheckStatus)],
    // Labels of declared feed routes whose target is also one of the package's own position
    // tokens; annotated on the emitted call, never omitted.
    suspect_labels: &std::collections::BTreeSet<String>,
    // Deprecated and ignored: nothing suspends a route, so there is nothing to accept.
    _accept_suspect_routes: bool,
    // Curator-suggested loss caps, reconciled to one value per bridgeId
    // (`packages::reconcile_loss_caps`). Empty for an older manifest, which keeps the omit-with-a-note behaviour.
    suggested_caps: &[crate::packages::ReconciledCap],
    // bridgeId -> bps the owner explicitly asked for, which outranks any suggestion.
    owner_cap_overrides: &std::collections::BTreeMap<u16, u32>,
    // What the module currently holds for each overridden bridgeId, read on chain (`None` = the
    // read failed). An override is a request about a value, and only the chain already holding
    // that value makes it a no-op.
    current_caps: &std::collections::BTreeMap<u16, Option<u32>>,
    // Which module-creation route the chain says is open, measured by the caller like every other
    // chain fact here, because this planner is sync.
    creation_route: &crate::chain::module_factory::CreationRoute,
    // The module this Safe creates, read live by the caller. Only `Read` with the configured
    // address and no code lets this batch create it; `NotRead` never creates.
    module_prediction: &ModulePrediction,
) -> PlannedCalls {
    use alloy::primitives::Address;

    let mut calls: Vec<OwnerCall> = Vec::new();
    let mut covered: Vec<Requirement> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut folded = Vec::new();
    let mut dropped: Vec<DroppedRequirement> = Vec::new();

    // The Safe is owned by the owner's wallets from creation, so the module is created by this
    // batch, first, with the walled init and salt (and, on the Makina factory, its referral key).
    // Only the module this Safe's own `createModuleFree` creates (read live by the caller) may be
    // created and enabled, only when the configured module is that address and nothing is there
    // yet; anything else (unreadable, another address, a contract already there, a closed route)
    // refuses the whole batch, so nothing is enabled at an address this batch didn't create. A
    // module that doesn't exist yet holds nothing, so what couldn't be read on it is missing, its
    // root is zero and its loss caps are unset.
    let module_missing = pairs
        .iter()
        .any(|(r, s)| matches!(r, Requirement::ModuleExists) && *s == CheckStatus::Missing);
    let route_free = matches!(
        creation_route,
        crate::chain::module_factory::CreationRoute::Free
    );
    if let Some(refusal) = module_refusal(cfg, module_missing, route_free, module_prediction) {
        let refusal = match route_refusal(creation_route) {
            Some(route) if refusal == MODULE_ROUTE_CLOSED => route,
            _ => refusal,
        };
        return PlannedCalls::refused(refusal);
    }
    // A package whose lanes for this module could not be established contributed none of its lane
    // requirements; a batch without them would look complete, so the whole batch is refused.
    // A permanent cause outranks a temporary one: retrying would not help.
    let unverified_lanes = pairs.iter().filter_map(|(r, _)| match r {
        Requirement::BridgeLanesUnverified { temporary, .. } => Some(*temporary),
        _ => None,
    });
    if let Some(all_temporary) = unverified_lanes.reduce(|a, b| a && b) {
        return PlannedCalls::refused(
            if all_temporary {
                BRIDGE_LANES_UNCHECKED
            } else {
                BRIDGE_LANES_NOT_COVERED
            }
            .to_string(),
        );
    }
    let creating_module = module_missing
        && route_free
        && matches!(
            module_prediction,
            ModulePrediction::Read { predicted, code_empty: true, .. } if *predicted == cfg.module
        );
    // A module that doesn't exist yet holds nothing: planned as fresh when this batch creates it,
    // or when it is created on a proof fork only.
    let fresh_module = creating_module
        || (module_missing && matches!(module_prediction, ModulePrediction::FreshForProof));
    let fresh_pairs: Vec<(Requirement, CheckStatus)>;
    let fresh_caps: std::collections::BTreeMap<u16, Option<u32>>;
    let (pairs, onchain_root, current_caps) = if fresh_module {
        fresh_pairs = pairs
            .iter()
            .map(|(r, s)| {
                // A fresh module holds nothing, but another party's part is not the module's to hold:
                // an unanswered read of it stays unanswered.
                let s = if *s == CheckStatus::Unverified && !owned_by_another(r) {
                    CheckStatus::Missing
                } else {
                    *s
                };
                (r.clone(), s)
            })
            .collect();
        fresh_caps = current_caps.keys().map(|k| (*k, Some(0))).collect();
        (
            &fresh_pairs[..],
            Some(alloy::primitives::B256::ZERO),
            &fresh_caps,
        )
    } else {
        (pairs, onchain_root, current_caps)
    };
    let creation = match module_prediction {
        ModulePrediction::Read { creation, .. } => Some(*creation),
        _ => None,
    };
    if creating_module && let Some(creation) = creation {
        match module_creation_call(machine, cfg, cfg.module, &creation) {
            Ok(call) => {
                calls.push(call);
                covered.push(Requirement::ModuleExists);
            }
            Err(why) => notes.push(why),
        }
    }
    // This batch is about to enable the module: declared set-calls whose chain read came back
    // Unverified (module not live) must still emit, so the owner does not sign a second batch just for feeds.
    let enabling_module = emit_unverified_declared_while_enabling(module_enabled_on_safe);

    // 1. enableModule: the first onboarding step, Safe-targeted.
    match module_enabled_on_safe {
        Some(false) => emit_or_note(
            &mut calls,
            &mut notes, &mut folded,
            "enableModule",
            OwnerCall {
                to: cfg.safe,
                sig: "enableModule(address)".into(),
                args: vec![format!("{:?}", cfg.module)],
                summary: format!(
                    "Safe.enableModule({:?}) — activate the module — source: machines.{machine}.module",
                    cfg.module
                ),
            },
        ),
        Some(true) => {}
        None => notes.push(
            "isModuleEnabled unreadable on the Safe — enableModule neither emitted nor proven unnecessary; re-run when the chain answers".into(),
        ),
    }
    // (enableModule has no Requirement variant; the tool verifies it on the fork via ISafe::isModuleEnabled.)

    // 2..5: category-ordered mapping of the missing requirements. Declared package sets go before
    // operator/guardian (feed routes and module config first).
    let missing = |s: &CheckStatus| *s == CheckStatus::Missing;
    for (req, status) in pairs {
        if *status == CheckStatus::Unverified {
            if enabling_module && matches!(req, Requirement::Declared { .. }) {
                continue;
            }
            // Planned or refused below, never dropped.
            if matches!(req, Requirement::ModuleCooldown { .. }) {
                continue;
            }
            let detail = format!(
                "unverified (chain did not answer): {} — cannot decide, nothing emitted; re-run verify_setup",
                label(req)
            );
            drop_requirement(
                &mut notes,
                &mut dropped,
                req,
                DropReason::ChainDidNotAnswer,
                detail,
            );
        }
    }
    for (req, status) in pairs.iter().filter(|(r, s)| {
        matches!(r, Requirement::Declared { .. })
            && (missing(s) || (enabling_module && *s == CheckStatus::Unverified))
    }) {
        let Requirement::Declared {
            package_id,
            req: declared,
            lane,
            ..
        } = req
        else {
            unreachable!()
        };
        if declared.who != "safe_owner" && *status == CheckStatus::Unverified {
            // Somebody else's requirement the chain did not answer: whether it is set is unknown, so
            // it is never reported as theirs to fix. Preparing again reads it again.
            let detail = format!(
                "unverified (chain did not answer): {} — cannot decide, nothing emitted; re-run verify_setup",
                label(req)
            );
            drop_requirement(
                &mut notes,
                &mut dropped,
                req,
                DropReason::ChainDidNotAnswer,
                detail,
            );
            continue;
        }
        if declared.who != "safe_owner" {
            let detail = format!(
                "{}: declared by {package_id} but owned by `{}` — coordinate with them, not a Safe-owner call",
                label(req),
                declared.who
            );
            drop_requirement(
                &mut notes,
                &mut dropped,
                req,
                DropReason::NotTheSafeOwners,
                detail,
            );
            if let Some(d) = dropped.last_mut() {
                d.owned_by = Some(declared.who.clone());
            }
            continue;
        }
        // A declared, safe-owner-fixable requirement is never dropped on the basis of what its
        // target token is. The note survives on the call summary below.
        let suspect_included = suspect_labels.contains(&label(req));
        // The live route for a curator-suggested cap. `bridge_loss_cap` carries no `set`: a risk
        // number is suggested and ratified, never declared as fact.
        if declared.req_type == LOSS_CAP_TYPE {
            // A loss cap is per bridgeId, not per lane, so only the lane's bridgeId is read here.
            match lane.as_ref().and_then(|l| u16::try_from(l.bridge_id).ok()) {
                Some(bridge_id) => {
                    match plan_loss_cap(bridge_id, cfg, suggested_caps, owner_cap_overrides) {
                        Ok(call) => {
                            emit_or_note(&mut calls, &mut notes, &mut folded, &label(req), call);
                            covered.push(req.clone());
                        }
                        Err(why) => drop_requirement(
                            &mut notes,
                            &mut dropped,
                            req,
                            DropReason::LossCapUnplannable,
                            format!("{}: {why}", label(req)),
                        ),
                    }
                }
                // A cap with no bridge id is not addressable: the module keys one cap per bridgeId.
                None => drop_requirement(
                    &mut notes,
                    &mut dropped,
                    req,
                    DropReason::LossCapWithoutBridgeId,
                    format!(
                        "{}: declared by {package_id} as a {LOSS_CAP_TYPE} outside any `bridges[]` \
                         entry, so no bridgeId identifies it — nothing emitted. The requirement \
                         belongs in a bridge section.",
                        label(req)
                    ),
                ),
            }
            continue;
        }
        let Some(set) = &declared.set else {
            let detail = format!(
                "{}: declared by {package_id} with NO set-call in the manifest — cannot render a call without inventing values",
                label(req)
            );
            drop_requirement(&mut notes, &mut dropped, req, DropReason::NoSetCall, detail);
            continue;
        };
        // Emission boundary: a tolerance nobody declared must be impossible to put in front of an
        // owner. The args are copied verbatim from a signed manifest and nothing here derives a
        // number; this is the last point before a human signs.
        let route = crate::packages::FeedRouteArgs::parse(declared);
        if let Some(route) = &route {
            let fatal = route.unemittable_legs();
            if !fatal.is_empty() {
                let detail = format!(
                    "REFUSED {}: declared by {package_id}, but {}",
                    label(req),
                    fatal.join("; ")
                );
                drop_requirement(
                    &mut notes,
                    &mut dropped,
                    req,
                    DropReason::RouteArgumentsRefused,
                    detail,
                );
                continue;
            }
            for warn in route.implausible_legs() {
                notes.push(format!("{}: {warn}", label(req)));
            }
        }
        // Three packages declaring the identical USDC route is one call, not three (handled by `emit_or_note`).
        let target = set.target.unwrap_or(cfg.module);
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: target,
                sig: set.fn_sig.clone(),
                args: set.args.clone(),
                summary: format!(
                    "{}{}({}) on {target:?} — source: package {package_id} manifest set-call (declared runtime requirement)",
                    if suspect_included {
                        "NOTE — this route's target is also one of the package's own position tokens (informational; the curator owns double-counting): "
                    } else {
                        ""
                    },
                    set.fn_sig.split('(').next().unwrap_or(""),
                    set.args.join(", ")
                ),
            },
        );
        covered.push(req.clone());
    }
    // The loss cap has a source: the curator's suggestion in the signed manifest, ratified by the
    // owner's signature on this batch. This arm serves `[bridge_intents]`-derived caps; the
    // package-declared ones came through the branch above. Both call `plan_loss_cap`, and a safe
    // with both loses the duplicate to `emit_or_note`.
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::BridgeLossCap { .. }))
    {
        let Requirement::BridgeLossCap { bridge_id } = req else {
            unreachable!()
        };
        match plan_loss_cap(*bridge_id, cfg, suggested_caps, owner_cap_overrides) {
            Ok(call) => {
                emit_or_note(&mut calls, &mut notes, &mut folded, &label(req), call);
                covered.push(req.clone());
            }
            Err(why) => notes.push(format!("{}: {why}", label(req))),
        }
    }

    // The three module-level loss caps. Any owner-authority call the product needs, the product
    // generates; there is no hand-entry path for these.
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::PositionLossCap { .. }))
    {
        let Requirement::PositionLossCap { kind } = req else {
            unreachable!()
        };
        let bps = crate::setup::requirements::LossCapKind::DEFAULT_BPS;
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: cfg.module,
                sig: kind.setter().into(),
                args: vec![bps.to_string()],
                summary: format!(
                    "{} — {} loss cap → {bps} bps ({}%). A fresh module ships this at 0, which \
                     tolerates no loss and reverts every affected action; compose_root reads it \
                     from chain, so it must be set for composition to succeed. REVIEW THIS VALUE \
                     before signing — it bounds how much slippage the agent may realize per \
                     action.",
                    kind.setter(),
                    kind.label(),
                    bps as f64 / 100.0
                ),
            },
        );
        covered.push(req.clone());
    }

    // The module waits. Not set on chain (or unreadable on a module this batch enables) means the
    // batch sets them to the owner's choice. No choice: nothing is invented; the caller stops and asks.
    let mut cooldown_choice_needed = false;
    // An unread wait on a module this batch does not enable stops the batch (the caller refuses
    // plainly). A module this batch enables starts with no wait, so its unread wait is planned like a 0.
    let cooldown_unreadable = !enabling_module
        && pairs.iter().any(|(r, s)| {
            *s == CheckStatus::Unverified && matches!(r, Requirement::ModuleCooldown { .. })
        });
    for (req, _) in pairs.iter().filter(|(r, s)| {
        matches!(r, Requirement::ModuleCooldown { .. })
            && (*s == CheckStatus::Missing || (*s == CheckStatus::Unverified && enabling_module))
    }) {
        let Requirement::ModuleCooldown {
            kind,
            chosen_seconds,
        } = req
        else {
            unreachable!()
        };
        let Some(seconds) = chosen_seconds else {
            cooldown_choice_needed = true;
            continue;
        };
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: cfg.module,
                sig: kind.setter().into(),
                args: vec![seconds.to_string()],
                summary: format!("{} — {} wait → {seconds} s", kind.setter(), kind.label()),
            },
        );
        covered.push(req.clone());
    }

    // An explicit override is a request, not a conformance fix. Everything above is diff-driven
    // (calls for requirements the chain says are unmet); `bridge_loss_cap_bps` is an instruction,
    // and a cap already at another value still passes its `nonzero` check, so it is handled here.
    // The request is a no-op only when the chain already holds the requested value.
    for (bridge_id, requested) in owner_cap_overrides {
        let ctx = format!("bridge_loss_cap_bps[{bridge_id}]");
        match current_caps.get(bridge_id) {
            Some(Some(current)) if current == requested => {
                notes.push(format!(
                    "{ctx}: the module already holds {requested}bps for {} — nothing to do, and no \
                     call emitted rather than one that would change nothing.",
                    makinax::ext::BridgeKind::describe_id(*bridge_id)
                ));
                continue;
            }
            // An unreadable current value must not veto an explicit instruction: `setMaxBridgeLossBps`
            // is idempotent, so a redundant call costs a line in the batch, while refusing would stop
            // the owner setting their own cap. The note says which of the two happened.
            Some(None) | None => notes.push(format!(
                "{ctx}: could not read the module's current cap, so whether this call changes \
                 anything is UNKNOWN — emitting it anyway because it is an explicit instruction and \
                 the write is idempotent."
            )),
            Some(Some(current)) => notes.push(format!(
                "{ctx}: OWNER REQUEST — {current}bps on-chain → {requested}bps. Emitted because you \
                 asked for it, not because a check failed."
            )),
        }
        match plan_loss_cap(*bridge_id, cfg, suggested_caps, owner_cap_overrides) {
            Ok(call) => emit_or_note(&mut calls, &mut notes, &mut folded, &ctx, call),
            // Unreachable in practice, since an override is itself a source; never drop silently.
            Err(why) => notes.push(format!("{ctx}: {why}")),
        }
    }

    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::OperatorAuthorized { .. }))
    {
        let Requirement::OperatorAuthorized { operator } = req else {
            unreachable!()
        };
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: cfg.module,
                sig: "addOperator(address)".into(),
                args: vec![format!("{operator:?}")],
                summary: format!(
                    "addOperator({operator:?}) — source: machines.{machine} operator config / signer keystore"
                ),
            },
        );
        covered.push(req.clone());
    }
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::GuardianAuthorized { .. }))
    {
        let Requirement::GuardianAuthorized { guardian, source } = req else {
            unreachable!()
        };
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: cfg.module,
                sig: "addGuardian(address)".into(),
                args: vec![format!("{guardian:?}")],
                // The source is named, not assumed: the address can come from config or from the guardian keystore Orbit holds.
                summary: format!(
                    "addGuardian({guardian:?}) — source: {}",
                    source.describe(machine)
                ),
            },
        );
        covered.push(req.clone());
    }
    // Safe-level: the Safe calls itself (FallbackManager is `authorized`, i.e. self-only), not the
    // module. The standard handler every Orbit-created Safe carries. Advisory: offered, never scored.
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::FallbackHandlerSet))
    {
        let handler = crate::onboard::deploy::SAFE_FALLBACK_HANDLER;
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: cfg.safe,
                sig: "setFallbackHandler(address)".into(),
                args: vec![format!("{handler:?}")],
                summary: format!(
                    "setFallbackHandler({handler:?}) — Safe's standard CompatibilityFallbackHandler 1.4.1, \
                     so the Safe can receive receipt tokens (Orbit-created Safes have it from the start)"
                ),
            },
        );
        covered.push(req.clone());
    }
    // A value with no config source must appear under `omitted` with its reason. With no
    // `guardian_address`, `derive` never constructs the `GuardianAuthorized` requirement, so the
    // absence is checked on the requirement list: it is empty only when nothing is declared and no
    // guardian keystore is nameable, the one state in which omitting the call is honest.
    if cfg.guardian_address.is_none()
        && !pairs
            .iter()
            .any(|(r, _)| matches!(r, Requirement::GuardianAuthorized { .. }))
    {
        // Both surfaces carry it: `notes` is the human sentence every other unsourced value produces
        // (`unsourced_values_are_omitted_with_note_never_invented` asserts on this vector), and
        // `dropped` carries the machine-readable reason and remedy.
        notes.push(
            "guardian_authorized: guardian_address not configured — addGuardian OMITTED. The \
             batch installs no guardian, so nothing can pause this module. The guardian is not \
             deferrable: adding it after the owner signs this batch costs a second owner signature. See `requirements_dropped` for the remedy."
                .to_string(),
        );
        dropped.push(DroppedRequirement {
            label: "guardian_authorized".into(),
            reason: DropReason::NotConfigured,
            code: drop_code(true, DropReason::NotConfigured),
            detail: format!(
                "guardian_address not configured — addGuardian omitted. `[safes.{machine}]` has \
                 no `guardian_address`, so the batch installs NO guardian and the circuit \
                 breaker cannot pause this module. The guardian is not deferrable: adding it \
                 after the owner signs this batch costs a second owner signature."
            ),
            remedy: DropReason::NotConfigured.remedy(),
            package_id: None,
            feed_route_target: None,
            owned_by: None,
        });
    }
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::BridgeRecipient { .. }))
    {
        let Requirement::BridgeRecipient {
            dest_chain_id,
            recipient,
            ..
        } = req
        else {
            unreachable!()
        };
        emit_or_note(
            &mut calls,
            &mut notes,
            &mut folded,
            &label(req),
            OwnerCall {
                to: cfg.module,
                sig: "addRecipient(uint256,address)".into(),
                args: vec![dest_chain_id.to_string(), format!("{recipient:?}")],
                summary: format!(
                    "addRecipient({dest_chain_id}, {recipient:?}) — source: machines.{machine}.bridge_intents or a package bridge lane (recipient resolution: explicit > dest machine safe > own safe). Whitelisting is per DESTINATION, not per bridge — one call serves every bridge to this chain"
                ),
            },
        );
        covered.push(req.clone());
    }

    // Root installation is onboarding; root rotation is not. A zero on-chain root means the Safe
    // has never been operable, so its first root rides this batch (last call, after enableModule
    // and the caps). A non-zero differing root means rotation, which is refused.
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && matches!(r, Requirement::RootMatches))
    {
        match (onchain_root, composed_root) {
            (Some(chain_root), Some(local)) if chain_root == alloy::primitives::B256::ZERO => {
                emit_or_note(
                    &mut calls,
                    &mut notes,
                    &mut folded,
                    &label(req),
                    OwnerCall {
                        to: cfg.module,
                        sig: "setAllowedInstrRoot(bytes32)".into(),
                        args: vec![format!("{local:?}")],
                        summary: format!(
                            "setAllowedInstrRoot({local:?}) — INSTALL the first instruction \
                             root (the on-chain root is zero, so this is installation, not \
                             rotation) — source: the composed rootfile. Deliberately the LAST \
                             call: everything it authorizes is configured by the calls before \
                             it"
                        ),
                    },
                );
                covered.push(req.clone());
            }
            (Some(chain_root), None) if chain_root == alloy::primitives::B256::ZERO => {
                notes.push(
                    "allowedInstrRoot is ZERO on-chain (installation pending) but no composed \
                     rootfile exists for this safe — run compose_root first; its root becomes \
                     this batch's final call on the next generation"
                        .into(),
                );
            }
            (None, _) => {
                notes.push(
                    "allowedInstrRoot unreadable on-chain — neither installation nor rotation \
                     is provable, so nothing is emitted; re-run when the chain answers"
                        .into(),
                );
            }
            _ => {
                notes.push(
                    "allowedInstrRoot mismatch with a NON-ZERO on-chain root: root ROTATION is \
                     never part of onboarding — resolve via rootfile sync or a deliberate \
                     setAllowedInstrRoot"
                        .into(),
                );
            }
        }
    }

    // Derived swapper checks can be satisfied by a package's emitted setter.
    // Include them in the fork denominator, even though their pre-state is missing.
    let planned_targets = |id: u16| {
        calls
            .iter()
            .rev()
            .find(|call| {
                call.to == cfg.module
                    && call.sig == "setSwapperTargets(uint16,address,address)"
                    && call.args.first().and_then(|arg| arg.parse::<u16>().ok()) == Some(id)
            })
            .and_then(|call| {
                let targets = crate::packages::SwapperArgs::parse_set(&call.sig, &call.args)?;
                let approval = targets.approval?;
                let execution = targets.execution?;
                (approval != Address::ZERO && execution != Address::ZERO).then_some(execution)
            })
    };
    for (req, _) in pairs.iter().filter(|(_, status)| missing(status)) {
        let satisfied_by_batch = match req {
            Requirement::SwapperTargets { swapper_id, .. } => {
                planned_targets(*swapper_id).is_some()
            }
            Requirement::SwapperMapping { swapper_id, router } => {
                let want = router.or_else(|| planned_targets(*swapper_id));
                want.is_some_and(|router| {
                    router != Address::ZERO
                        && cfg
                            .swappers
                            .values()
                            .any(|id| planned_targets(*id) == Some(router))
                })
            }
            _ => false,
        };
        if satisfied_by_batch && !covered.contains(req) {
            covered.push(req.clone());
        }
    }

    // Everything else that is missing has no derivable source; say so.
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| missing(s) && !covered.contains(r))
    {
        let note = match req {
            Requirement::Declared { .. }
            | Requirement::OperatorAuthorized { .. }
            | Requirement::GuardianAuthorized { .. }
            | Requirement::FallbackHandlerSet
            | Requirement::BridgeRecipient { .. }
            | Requirement::BridgeLanesUnverified { .. }
            | Requirement::RootMatches => continue, // handled above
            Requirement::FeedRoute { token } => format!(
                "feed route for {token:?}: feeds/staleness have NO config or package source — NOT invented; install the governing package (its manifest carries the exact set-call) or set it deliberately in the Safe app"
            ),
            Requirement::SwapperTargets { adapter, swapper_id } => format!(
                "swapper {swapper_id} ({adapter}): router targets have NO config or package source — NOT invented; get_swap_quote reports the adapter's current router, set deliberately"
            ),
            // Local, not signable: a signer scanning this batch would otherwise look for a transaction
            // that does not exist, and the id belongs in the check that read the chain.
            Requirement::SwapperMapping { swapper_id, .. } => format!(
                "swapper id {swapper_id}: no matching local mapping and registered router is proven by this batch. Check [safes.{machine}.swappers] against the on-chain router after execution. The mapping is LOCAL CONFIG; verify_setup identifies the remaining gap and `add_swapper_mapping` writes a needed mapping with a backup, then refresh_state"
            ),
            // Handled above: emitted from the curator suggestion, or
            // noted there when no suggestion exists.
            Requirement::BridgeLossCap { .. } => continue,
            // Handled above, unconditionally: every one of these is planned.
            Requirement::PositionLossCap { .. } => continue,
            // Planned above from the owner's choice, or asked for.
            Requirement::ModuleCooldown { .. } => continue,
            // This emits no creation call: the route is read, never assumed, and when it is closed no
            // call Orbit could put in an owner batch would succeed. A green onboarding whose batch
            // reverts after signing is the failure to avoid, so the note names the actor and the
            // decision. When a route is enabled this note becomes a call.
            Requirement::ModuleExists => {
                use crate::chain::module_factory::CreationRoute;
                match creation_route {
                    CreationRoute::Restricted => format!(
                        "this Safe has no MakinaX module, and Orbit CANNOT create one today — \
                         so no creation call is in this batch, deliberately. The factory's \
                         permissionless entry point is switched off (`freeDeployment` = false) \
                         and its other entry point is restricted to callers Makina authorises. \
                         Enabling either is a MAKINA decision, not a Safe-owner action and not a \
                         config change: nothing you sign here, and nothing in {machine}'s config, \
                         can change it. Ask Makina to enable free deployment on the ModuleFactory, \
                         or to authorise this machine's caller — then re-run onboarding. Every \
                         other requirement below assumes a module exists, so expect them to stay \
                         unverified until this is resolved"
                    ),
                    // The route is open and Orbit still emits nothing, so this says why. With the route
                    // open the module is created at the top of this batch (`module_creation_call`) and
                    // ModuleExists is covered there; reaching this arm means that call could not be
                    // planned, and its reason is already in the notes.
                    CreationRoute::Free => "this Safe has no MakinaX module and the factory's \
                         permissionless entry point IS open, but this batch could not plan its \
                         creation (see the note above). Every other requirement below assumes a \
                         module exists, so expect them to stay unverified until it does"
                        .to_string(),
                    CreationRoute::ProviderClosed(why) => format!(
                        "this Safe has no MakinaX module, and Orbit can't create one yet: \
                         {why}. Every other requirement below assumes a module exists, so \
                         expect them to stay unverified until it does"
                    ),
                    CreationRoute::Unasked(why) => format!(
                        "this Safe has no MakinaX module, and Orbit could not determine whether \
                         one can be created: {why}. That is NOT the same as being unable to \
                         create one — it means the question went unanswered, so treat this as \
                         unknown rather than blocked, and re-run when the chain is reachable. \
                         Every other requirement below assumes a module exists, so expect them to \
                         stay unverified"
                    ),
                }
            }
            Requirement::NotPaused => "module is paused — a deliberate state, not an onboarding call; investigate why before unpausing".into(),
            Requirement::OperatingMode { .. } => "operating mode differs from expected — mode changes are deliberate, not onboarding".into(),
            other => format!(
                "{}: not a Safe-owner onboarding call (governance/provider/config-owned) — see verify_setup for the exact fix",
                label(other)
            ),
        };
        notes.push(note);
    }

    // Category three, disclosed: a route that is registered and that no package declares generates
    // nothing, since it is not Orbit's to change, but the note says "left alone deliberately" instead of staying silent.
    for (req, _) in pairs
        .iter()
        .filter(|(r, s)| *s == CheckStatus::Ok && matches!(r, Requirement::FeedRoute { .. }))
    {
        let Requirement::FeedRoute { token } = req else {
            unreachable!()
        };
        notes.push(
            left_alone_note(&format!(
                "feed route for {token:?} is registered and NO installed package declares it"
            )) + &format!(
                " verify_setup's `{}` line carries what the module currently holds.",
                label(req)
            ),
        );
    }

    // Keep identities through the stable dependency sort; every report call reference points into this final order.
    let mut ordered: Vec<_> = calls.into_iter().enumerate().collect();
    ordered.sort_by_key(|(_, call)| stage_of(&call.sig));
    let mut final_positions = vec![0; ordered.len()];
    for (position, (original, _)) in ordered.iter().enumerate() {
        final_positions[*original] = position;
    }
    let calls: Vec<_> = ordered.into_iter().map(|(_, call)| call).collect();
    for fold in folded {
        let position = final_positions[fold.call_index];
        notes[fold.note_index] = format!(
            "{}: folded into call #{} — the batch already holds the identical `{}`, so it is emitted ONCE. Every requirement it satisfies is still re-checked on the fork.",
            fold.context,
            position + 1,
            calls[position].sig
        );
    }
    let aggregator_conflicts = shared_aggregator_conflicts(&calls);

    // `nothing_to_do` is a positive claim ("fully onboarded"), not just "no calls": unverified
    // checks or unsourced gaps mean no such claim.
    let nothing_to_do = calls.is_empty()
        && module_enabled_on_safe == Some(true)
        && pairs.iter().all(|(_, s)| *s == CheckStatus::Ok);
    PlannedCalls {
        module_refusal: None,
        calls,
        covered,
        notes,
        dropped,
        aggregator_conflicts,
        nothing_to_do,
        cooldown_choice_needed,
        cooldown_unreadable,
    }
}

/// The fork verdict for an onboarding batch, with its denominator.
///
/// "all 1 call(s) succeed and every covered check passes (1 checks)" is true of a batch that
/// leaves three misconfigured routes untouched, so the verdict states coverage.
/// `covered_total` is how many verify_setup requirements this batch claims to address;
/// `unresolved` is how many are outstanding and not addressed by it. The verdict is about the
/// batch, never about the safe.
pub fn batch_sim_verdict(
    calls_executed: usize,
    passed: usize,
    covered_total: usize,
    unresolved: usize,
) -> String {
    let scope = if covered_total == 0 {
        "this batch covers NO verify_setup requirement, so nothing beyond the calls themselves was \
         exercised"
            .to_string()
    } else {
        format!(
            "{passed} of {covered_total} covered verify_setup check(s) pass on the forked post-state"
        )
    };
    let rest = if unresolved == 0 {
        "no other requirement is outstanding".to_string()
    } else {
        format!(
            "{unresolved} other requirement(s) are NOT addressed by this batch (see `omitted`) and \
             this verdict says nothing about them"
        )
    };
    format!(
        "verified: all {calls_executed} call(s) succeed on a fork as the Safe; {scope}; {rest}. \
         This verdict covers the batch, not the safe — run verify_setup for that"
    )
}

#[cfg(test)]
mod verdict_tests {
    use super::batch_sim_verdict;

    /// One swapper call, one covered check, and three misconfigured routes the batch never touched
    /// must not read as an all-clear.
    #[test]
    fn the_verdict_names_what_it_did_not_cover() {
        let line = batch_sim_verdict(1, 1, 1, 3);
        assert!(
            line.contains("1 of 1 covered"),
            "denominator stated: {line}"
        );
        assert!(
            line.contains("3 other requirement(s) are NOT addressed"),
            "the gap is the point: {line}"
        );
        assert!(line.contains("not the safe"), "{line}");
    }

    /// A batch that covers nothing says so, rather than scoring 0/0 as a pass.
    #[test]
    fn covering_nothing_is_said_plainly() {
        let line = batch_sim_verdict(2, 0, 0, 0);
        assert!(
            line.contains("covers NO verify_setup requirement"),
            "{line}"
        );
        assert!(
            !line.contains("0 of 0"),
            "a 0/0 score reads as a pass: {line}"
        );
    }

    /// Full coverage still refuses to claim the safe is done; that is verify_setup's to say, on the real chain, after signing.
    #[test]
    fn full_coverage_still_scopes_itself_to_the_batch() {
        let line = batch_sim_verdict(4, 4, 4, 0);
        assert!(line.contains("4 of 4 covered"), "{line}");
        assert!(
            line.contains("no other requirement is outstanding"),
            "{line}"
        );
        assert!(line.contains("run verify_setup"), "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{ReqCall, RuntimeRequirement};
    use crate::setup::requirements::tests_support::demo_settings;
    use alloy::primitives::Address;

    fn cfg() -> MachineConfig {
        demo_settings(false).machines["demo"].clone()
    }

    /// A package whose lanes for this module are unverified refuses the whole batch with the plain
    /// reason: "try again" only when the registry could not be read, the permanent sentence when
    /// the package's settings do not cover the module (which outranks a temporary cause).
    #[test]
    fn unverified_bridge_lanes_refuse_the_batch() {
        let c = cfg();
        let lanes = |temporary: bool| {
            (
                Requirement::BridgeLanesUnverified {
                    package_id: format!("dialectic/kit-{temporary}"),
                    reason: "why".into(),
                    temporary,
                },
                CheckStatus::Unverified,
            )
        };
        let plan_with = |extra: &[(Requirement, CheckStatus)]| {
            let mut pairs = vec![
                (Requirement::ModuleExists, CheckStatus::Ok),
                (Requirement::FallbackHandlerSet, CheckStatus::Missing),
            ];
            pairs.extend_from_slice(extra);
            plan_calls(
                "demo",
                &c,
                Some(true),
                None,
                None,
                &pairs,
                &Default::default(),
                false,
                &[],
                &Default::default(),
                &Default::default(),
                &crate::chain::module_factory::CreationRoute::Restricted,
                &ModulePrediction::NotRead,
            )
        };
        let plan = plan_with(&[lanes(true)]);
        assert!(plan.calls.is_empty(), "{plan:?}");
        assert_eq!(plan.module_refusal.as_deref(), Some(BRIDGE_LANES_UNCHECKED));
        assert_eq!(plan.refusal_code(), "bridge_lanes_unverified");
        assert_eq!(
            plan.refusal_data(|_| false),
            serde_json::json!({"code": "bridge_lanes_unverified", "retry": true})
        );
        for extra in [vec![lanes(false)], vec![lanes(true), lanes(false)]] {
            let plan = plan_with(&extra);
            assert!(plan.calls.is_empty(), "{plan:?}");
            assert_eq!(
                plan.module_refusal.as_deref(),
                Some(BRIDGE_LANES_NOT_COVERED)
            );
            assert_eq!(plan.refusal_code(), "bridge_lanes_not_covered");
            assert_eq!(
                plan.refusal_data(|_| false),
                serde_json::json!({"code": "bridge_lanes_not_covered"})
            );
        }
    }

    /// A missing fallback handler becomes one Safe self-call setting the standard
    /// CompatibilityFallbackHandler 1.4.1, covered by the requirement.
    #[test]
    fn a_missing_fallback_handler_is_fixed_by_a_safe_self_call() {
        let c = cfg();
        let plan = plan_calls(
            "demo",
            &c,
            Some(true),
            None,
            None,
            &[
                (Requirement::ModuleExists, CheckStatus::Ok),
                (Requirement::FallbackHandlerSet, CheckStatus::Missing),
            ],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let call = plan
            .calls
            .iter()
            .find(|c| c.sig == "setFallbackHandler(address)")
            .expect("emitted");
        assert_eq!(call.to, c.safe);
        assert_eq!(
            call.args,
            vec![format!(
                "{:?}",
                crate::onboard::deploy::SAFE_FALLBACK_HANDLER
            )]
        );
        assert!(plan.covered.contains(&Requirement::FallbackHandlerSet));
        assert!(
            !plan
                .notes
                .iter()
                .any(|n| n.contains("safe_fallback_handler")),
            "{:?}",
            plan.notes
        );
    }

    /// The three compose-attempt states the onboarding batch keys its rootless-batch behavior on:
    /// never-run (deliver, disclosed), blocked (refuse), composed. The newest artifact decides.
    #[test]
    fn compose_attempt_is_classified_by_the_newest_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let touch = |name: &str| std::fs::write(dir.path().join(name), "x").unwrap();

        assert_eq!(
            compose_attempt_in(dir.path(), "demo"),
            ComposeAttempt::NeverRun
        );
        touch("demo-100.rejected.toml");
        assert_eq!(
            compose_attempt_in(dir.path(), "demo"),
            ComposeAttempt::Blocked,
            "a lone rejected artifact = the last attempt was BLOCKED"
        );
        touch("demo-200.rootfile.toml");
        assert_eq!(
            compose_attempt_in(dir.path(), "demo"),
            ComposeAttempt::Composed,
            "a delivered run after the rejection clears the block"
        );
        touch("demo-300.rejected.toml");
        assert_eq!(
            compose_attempt_in(dir.path(), "demo"),
            ComposeAttempt::Blocked,
            "a rejection NEWER than the delivered rootfile means the last attempt was blocked"
        );
        // Another safe's artifacts are invisible to this one.
        assert_eq!(
            compose_attempt_in(dir.path(), "other"),
            ComposeAttempt::NeverRun
        );
        // A configuration-only composition is newest, and wins a same-second tie with a rootfile.
        touch("demo-400.rootfile.toml");
        touch("demo-400.no-root.toml");
        assert_eq!(
            compose_attempt_in(dir.path(), "demo"),
            ComposeAttempt::ConfigurationOnly
        );
        touch("demo-500.rootfile.toml");
        assert_eq!(
            compose_attempt_in(dir.path(), "demo"),
            ComposeAttempt::Composed,
            "a rooted composition after it is the latest again"
        );
    }

    /// A missing module produces a note that names the actor and no creation call, because no
    /// creation call Orbit can make would succeed. The note never asserts a route state the chain
    /// did not confirm; each route has its own note.
    #[test]
    fn the_note_never_claims_a_route_state_the_chain_did_not_give_it() {
        use crate::chain::module_factory::CreationRoute;

        let note_for = |route: &CreationRoute| {
            let plan = plan_calls(
                "demo",
                &cfg(),
                Some(false),
                None,
                None,
                &[(Requirement::ModuleExists, CheckStatus::Missing)],
                &Default::default(),
                false,
                &[],
                &Default::default(),
                &Default::default(),
                route,
                &ModulePrediction::NotRead,
            );
            plan.notes.join(" ")
        };

        let open = note_for(&CreationRoute::Free);
        assert!(
            !open.contains("switched off") && !open.contains("= false"),
            "an OPEN route was described as closed — the exact regression this \
             test exists for:\n{open}"
        );
        // With a live prediction the batch creates the module (setup_batch_module_tests); without
        // one (`NotRead`, the compose paths) the open route is still named as open.
        assert!(
            open.contains("IS open"),
            "an open route must say so:\n{open}"
        );

        let closed = note_for(&CreationRoute::Restricted);
        assert!(
            closed.contains("switched off"),
            "a closed route must still say so:\n{closed}"
        );

        // An Orbit that could not ask has not earned the claim that creation is impossible.
        let unknown = note_for(&CreationRoute::Unasked("rpc exploded".into()));
        assert!(
            unknown.contains("could not determine") && unknown.contains("rpc exploded"),
            "an unanswered question must be reported as unknown, carrying why:\n{unknown}"
        );
        assert!(
            !unknown.contains("switched off") && !unknown.contains("CANNOT create"),
            "unknown was reported as blocked:\n{unknown}"
        );
    }

    /// With the route closed (`Restricted`), emitting a creation call anyway would produce a green
    /// onboarding whose batch reverts after the owner signed it. The open-route case is
    /// `the_note_never_claims_a_route_state_the_chain_did_not_give_it`.
    #[test]
    fn a_missing_module_is_named_with_its_actor_and_emits_no_creation_call() {
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false),
            None,
            None,
            &[(Requirement::ModuleExists, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );

        let sigs: Vec<&str> = plan.calls.iter().map(|c| c.sig.as_str()).collect();
        for forbidden in ["createModule", "createModuleFree"] {
            assert!(
                !sigs.iter().any(|s| s.contains(forbidden)),
                "Orbit has no route that would succeed, so it must emit nothing rather than a \
                 call that reverts after signing: {sigs:?}"
            );
        }
        assert!(
            !plan.covered.contains(&Requirement::ModuleExists),
            "nothing was emitted for it, so the post-batch re-check must not expect it to flip"
        );

        let notes = plan.notes.join("\n");
        // The actor: a refusal that knows the remedy must name it.
        assert!(
            notes.contains("MAKINA"),
            "the note must name WHO can act — this is not a Safe-owner action: {notes}"
        );
        // And what they must do, specifically enough to be asked for.
        assert!(
            notes.contains("freeDeployment"),
            "the switch has a name and the owner will have to quote it: {notes}"
        );
        // The reason the rest of the report looks broken.
        assert!(
            notes.contains("unverified"),
            "every other requirement presupposes a module; not saying so leaves the operator \
             debugging a wall of failures with one cause: {notes}"
        );
    }

    /// Non-vacuity for the test above: a `plan_calls` that emitted no calls, or attached that note to everything, would fail.
    #[test]
    fn the_module_note_is_not_attached_to_a_machine_that_has_a_module() {
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false),
            None,
            None,
            // ModuleExists is satisfied; something else is missing.
            &[
                (Requirement::ModuleExists, CheckStatus::Ok),
                (
                    Requirement::OperatorAuthorized {
                        operator: "0x00000000000000000000000000000000000000ab"
                            .parse()
                            .unwrap(),
                    },
                    CheckStatus::Missing,
                ),
            ],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let notes = plan.notes.join("\n");
        assert!(
            !notes.contains("freeDeployment"),
            "a machine WITH a module must not be told its module is missing: {notes}"
        );
        assert!(
            plan.calls.iter().any(|c| c.sig.contains("addOperator")),
            "and the ordinary planning still happens, or this test proves nothing: {:?}",
            plan.calls.iter().map(|c| &c.sig).collect::<Vec<_>>()
        );
    }

    #[test]
    fn zero_root_with_composition_installs_the_root_last() {
        use alloy::primitives::B256;
        let local = B256::repeat_byte(0xab);
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false), // module not enabled either — the full blank-Safe case
            Some(B256::ZERO),
            Some(local),
            &[(Requirement::RootMatches, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let sigs: Vec<&str> = plan.calls.iter().map(|c| c.sig.as_str()).collect();
        assert!(
            sigs.contains(&"setAllowedInstrRoot(bytes32)"),
            "installation must ride the onboarding batch: {sigs:?}"
        );
        assert_eq!(
            plan.calls.last().unwrap().sig,
            "setAllowedInstrRoot(bytes32)",
            "the root is the FINAL call: {sigs:?}"
        );
        assert_eq!(
            plan.calls.first().unwrap().sig,
            "enableModule(address)",
            "enableModule stays first: {sigs:?}"
        );
        assert!(
            plan.calls.last().unwrap().args[0].contains("abab"),
            "the composed root is the value installed: {:?}",
            plan.calls.last().unwrap().args
        );
        assert!(
            plan.calls
                .last()
                .unwrap()
                .summary
                .contains("installation, not rotation"),
            "{}",
            plan.calls.last().unwrap().summary
        );
    }

    #[test]
    fn nonzero_differing_root_still_refuses_rotation() {
        use alloy::primitives::B256;
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            Some(B256::repeat_byte(0x11)), // non-zero on-chain
            Some(B256::repeat_byte(0xab)), // differing composition exists
            &[(Requirement::RootMatches, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls
                .iter()
                .all(|c| c.sig != "setAllowedInstrRoot(bytes32)"),
            "rotation must never ride the onboarding batch"
        );
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("ROTATION is never part of onboarding")),
            "{:?}",
            plan.notes
        );
    }

    #[test]
    fn zero_root_without_composition_notes_compose_first() {
        use alloy::primitives::B256;
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            Some(B256::ZERO),
            None,
            &[(Requirement::RootMatches, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls
                .iter()
                .all(|c| c.sig != "setAllowedInstrRoot(bytes32)")
        );
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("run compose_root first")),
            "{:?}",
            plan.notes
        );
    }

    #[test]
    fn unreadable_root_notes_and_emits_nothing() {
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            Some(alloy::primitives::B256::repeat_byte(0xab)),
            &[(Requirement::RootMatches, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls
                .iter()
                .all(|c| c.sig != "setAllowedInstrRoot(bytes32)")
        );
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("neither installation nor rotation")),
            "{:?}",
            plan.notes
        );
    }

    fn op_req() -> Requirement {
        Requirement::OperatorAuthorized {
            operator: "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
        }
    }
    fn guard_req() -> Requirement {
        Requirement::GuardianAuthorized {
            guardian: "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
            source: crate::settings::GuardianSource::Declared,
        }
    }
    fn declared_route_req() -> Requirement {
        Requirement::Declared {
            package_id: "dialectic/usd-yield".into(),
            index: 0,
            lane: None,
            suspect_vault_share: false,
            req: RuntimeRequirement {
                req_type: "feed_route".into(),
                who: "safe_owner".into(),
                description: Some("USDC feed".into()),
                check: ReqCall {
                    target: None,
                    fn_sig: "isFeedRouteRegistered(address)".into(),
                    args: vec!["0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into()],
                    expect: Some("true".into()),
                },
                set: Some(ReqCall {
                    target: None,
                    fn_sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
                    args: vec![
                        "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
                        "0x7e860098F58bBFC8648a4311b374B1D669a2bc6B".into(),
                        "86400".into(),
                        "0x0000000000000000000000000000000000000000".into(),
                        "0".into(),
                    ],
                    expect: None,
                }),
                suggested: None,
            },
        }
    }

    // -- a declared requirement is emitted or dropped, never neither --

    /// A `feed_route` requirement pointing at an arbitrary token, so a test can drive the drop paths without a real deployment.
    fn declared_route_for(index: usize, token: &str, who: &str, with_set: bool) -> Requirement {
        let Requirement::Declared { req: base, .. } = declared_route_req() else {
            unreachable!()
        };
        Requirement::Declared {
            package_id: "dialectic/usd-yield".into(),
            index,
            lane: None,
            suspect_vault_share: false,
            req: RuntimeRequirement {
                who: who.into(),
                check: ReqCall {
                    args: vec![token.into()],
                    ..base.check.clone()
                },
                set: with_set.then(|| {
                    let s = base.set.clone().unwrap();
                    ReqCall {
                        args: {
                            let mut a = s.args.clone();
                            a[0] = token.into();
                            a
                        },
                        ..s
                    }
                }),
                ..base
            },
        }
    }

    /// The invariant: every declared requirement the chain reported `Missing` ends up in exactly
    /// one of `covered` or `dropped`. A drop path that adds a note and forgets the record fails here.
    #[test]
    fn every_declared_requirement_is_emitted_or_dropped() {
        // One requirement per drop path, plus one that must be emitted.
        let emitted = declared_route_for(
            0,
            "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            "safe_owner",
            true,
        );
        let not_ours = declared_route_for(
            1,
            "0x4200000000000000000000000000000000000006",
            "curator",
            true,
        );
        let no_set = declared_route_for(
            2,
            "0xdAC17F958D2ee523a2206206994597C13D831ec7",
            "safe_owner",
            false,
        );
        let suspect = declared_route_for(
            3,
            "0x9D39A5DE30e57443BfF2A8307A4256c8797A3497",
            "safe_owner",
            true,
        );

        let pairs = vec![
            (emitted.clone(), CheckStatus::Missing),
            (not_ours.clone(), CheckStatus::Missing),
            (no_set.clone(), CheckStatus::Missing),
            (suspect.clone(), CheckStatus::Missing),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &[label(&suspect)].into_iter().collect(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );

        let covered: std::collections::BTreeSet<String> = plan.covered.iter().map(label).collect();
        let dropped: std::collections::BTreeSet<String> =
            plan.dropped.iter().map(|d| d.label.clone()).collect();
        for (req, _) in &pairs {
            let l = label(req);
            assert!(
                covered.contains(&l) ^ dropped.contains(&l),
                "`{l}` is in neither covered nor dropped (or in both) — covered={covered:?} \
                 dropped={dropped:?}. A requirement that vanishes between the manifest and the \
                 batch is the sUSDe defect."
            );
        }
        assert!(covered.contains(&label(&emitted)));
        // The `suspect` fixture is emitted, not dropped: a declared route is never withheld for what
        // its target token is. Two drops survive, both about the requirement rather than the token.
        assert!(covered.contains(&label(&suspect)), "{:?}", plan.dropped);
        assert_eq!(plan.dropped.len(), 2, "{:?}", plan.dropped);

        // Each drop carries its own reason, not a generic one.
        let by_label: std::collections::BTreeMap<&str, &DroppedRequirement> =
            plan.dropped.iter().map(|d| (d.label.as_str(), d)).collect();
        assert_eq!(
            by_label[label(&not_ours).as_str()].reason,
            DropReason::NotTheSafeOwners
        );
        // The party it waits on is carried.
        assert!(by_label[label(&not_ours).as_str()].owned_by.is_some());
        assert!(by_label[label(&no_set).as_str()].owned_by.is_none());
        assert_eq!(
            by_label[label(&no_set).as_str()].reason,
            DropReason::NoSetCall
        );
        assert!(
            !by_label.contains_key(label(&suspect).as_str()),
            "a token-suspicious route is emitted, never dropped: {:?}",
            plan.dropped
        );

        // And the prose is not reduced: every structured drop still has its note.
        for d in &plan.dropped {
            assert!(
                plan.notes.contains(&d.detail),
                "the structured drop replaced its note instead of joining it: {d:?}"
            );
        }
    }

    /// The join, on the address rather than on the message.
    #[test]
    fn a_failing_position_is_matched_to_the_route_the_kit_withheld() {
        let susde: alloy::primitives::Address = "0x9D39A5DE30e57443BfF2A8307A4256c8797A3497"
            .parse()
            .unwrap();
        // A route the curator owns, which the Safe owner cannot fix: a failing position is matched
        // to a withheld requirement by address.
        let suspect = declared_route_for(
            0,
            "0x9D39A5DE30e57443BfF2A8307A4256c8797A3497",
            "curator",
            true,
        );
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &[(suspect.clone(), CheckStatus::Missing)],
            &[label(&suspect)].into_iter().collect(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls.is_empty(),
            "precondition: the route was withheld"
        );

        let tokens: std::collections::BTreeMap<
            String,
            std::collections::BTreeSet<alloy::primitives::Address>,
        > = [
            ("p-susde".to_string(), [susde].into_iter().collect()),
            (
                "p-usdc".to_string(),
                ["0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap()]
                .into_iter()
                .collect(),
            ),
        ]
        .into();

        let annex = dropped_requirement_annex(&plan.dropped, &tokens, ["p-susde".to_string()])
            .expect("the failing position's token IS the withheld route's target");
        assert!(annex.contains("p-susde"));
        assert!(
            annex.contains(&susde.to_checksum(None)),
            "the token must be named in checksummed form so it greps: {annex}"
        );
        assert!(
            annex.contains("coordinate with the declared owner"),
            "an escape that exists and is never named does not exist for a \
             non-technical owner: {annex}"
        );
        assert!(
            annex.contains("re-running will not change it"),
            "the omission is deliberate; a refusal that invites a retry wastes \
             the owner's time: {annex}"
        );

        // A position that does not touch the withheld token gets no annex; the refusal stays about the position.
        assert!(
            dropped_requirement_annex(&plan.dropped, &tokens, ["p-usdc".to_string()]).is_none(),
            "an unrelated position must not be excused by an unrelated drop"
        );
    }

    // -- the emitted batch is byte-identical to the golden --

    /// The fixture the golden batch is taken over: one of every shape the planner treats
    /// differently, so a change to any emission path moves the golden.
    fn golden_fixture_pairs() -> Vec<(Requirement, CheckStatus)> {
        let route = |index: usize, token: &str, who: &str, with_set: bool| -> Requirement {
            let Requirement::Declared { req: base, .. } = declared_route_req() else {
                unreachable!()
            };
            Requirement::Declared {
                package_id: "dialectic/usd-yield".into(),
                index,
                lane: None,
                suspect_vault_share: false,
                req: RuntimeRequirement {
                    who: who.into(),
                    check: ReqCall {
                        args: vec![token.into()],
                        ..base.check.clone()
                    },
                    set: with_set.then(|| {
                        let s = base.set.clone().unwrap();
                        ReqCall {
                            args: {
                                let mut a = s.args.clone();
                                a[0] = token.into();
                                a
                            },
                            ..s
                        }
                    }),
                    ..base
                },
            }
        };
        vec![
            // Emitted.
            (
                route(
                    0,
                    "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                    "safe_owner",
                    true,
                ),
                CheckStatus::Missing,
            ),
            (
                route(
                    1,
                    "0xdAC17F958D2ee523a2206206994597C13D831ec7",
                    "safe_owner",
                    true,
                ),
                CheckStatus::Missing,
            ),
            // Dropped: not the Safe owner's call.
            (
                route(
                    2,
                    "0x4200000000000000000000000000000000000006",
                    "curator",
                    true,
                ),
                CheckStatus::Missing,
            ),
            // Dropped: no set-call to render.
            (
                route(
                    3,
                    "0x6c3ea9036406852006290770BEdFcAbA0e23A0e8",
                    "safe_owner",
                    false,
                ),
                CheckStatus::Missing,
            ),
            // Dropped: suspect shape, labelled below.
            (
                route(
                    4,
                    "0x9D39A5DE30e57443BfF2A8307A4256c8797A3497",
                    "safe_owner",
                    true,
                ),
                CheckStatus::Missing,
            ),
            // Present so the golden covers the non-Declared emission paths too.
            (op_req(), CheckStatus::Missing),
            (guard_req(), CheckStatus::Missing),
            // Unverified while this batch enables the module: the declared set-call still emits (one owner sitting).
            (
                route(
                    5,
                    "0x8292Bb45bf1Ee4d140127049757C2E0fF06317eD",
                    "safe_owner",
                    true,
                ),
                CheckStatus::Unverified,
            ),
        ]
    }

    /// The emitted batch, canonicalised: only what an owner signs (target, signature, arguments) plus the summary they read.
    fn golden_batch_json() -> String {
        let pairs = golden_fixture_pairs();
        let suspect = label(&pairs[4].0);
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false),
            None,
            None,
            &pairs,
            &[suspect].into_iter().collect(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let rows: Vec<serde_json::Value> = plan
            .calls
            .iter()
            .map(|c| {
                serde_json::json!({
                    "to": format!("{:?}", c.to),
                    "sig": c.sig,
                    "args": c.args,
                    "summary": c.summary,
                })
            })
            .collect();
        serde_json::to_string_pretty(&rows).unwrap()
    }

    /// Over the real signed manifest: `dialectic/usd-yield` declares seven `feed_route`
    /// requirements on mainnet, and all seven must be emitted.
    #[test]
    fn all_seven_of_usd_yields_mainnet_routes_reach_the_batch() {
        const SUSDE: &str = "0x9d39a5de30e57443bff2a8307a4256c8797a3497";
        let manifest: crate::packages::PackageManifest = serde_json::from_str(
            &std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/manifest-usd-yield-0.8.0.json"),
            )
            .unwrap(),
        )
        .expect("the signed 0.8.0 manifest parses");
        let installed = crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        };
        // Every declared requirement, unfiltered by root tokens, every one reported missing by the
        // chain: the blank-Safe case.
        let reqs = crate::setup::requirements::derive_declared(
            1,
            &[installed],
            None,
            &crate::setup::requirements::tests_support::published_scope(),
        );
        let routes: Vec<&Requirement> = reqs
            .iter()
            .filter(|r| match r {
                Requirement::Declared { req, .. } => {
                    crate::setup::requirements::feed_route_target(req).is_some()
                }
                _ => false,
            })
            .collect();
        assert_eq!(
            routes.len(),
            7,
            "the manifest declares seven mainnet routes"
        );

        // Flag every route as token-suspicious and refuse to "accept" any of them.
        let all_labels: std::collections::BTreeSet<String> =
            routes.iter().map(|r| label(r)).collect();
        let pairs: Vec<(Requirement, CheckStatus)> = reqs
            .iter()
            .cloned()
            .map(|r| (r, CheckStatus::Missing))
            .collect();
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &all_labels,
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );

        let emitted: Vec<&OwnerCall> = plan
            .calls
            .iter()
            .filter(|c| c.sig.starts_with("setFeedRoute("))
            .collect();
        assert_eq!(
            emitted.len(),
            7,
            "all seven declared routes must reach the batch — the live module has 6: {:?}",
            plan.notes
        );
        assert!(
            emitted
                .iter()
                .any(|c| c.args[0].eq_ignore_ascii_case(SUSDE)),
            "sUSDe {SUSDE} is the one the heuristic dropped and the one that blocked \
             compose: {:?}",
            emitted.iter().map(|c| &c.args[0]).collect::<Vec<_>>()
        );
        assert!(
            plan.dropped.is_empty(),
            "nothing is dropped from a blank-Safe batch of declared routes: {:?}",
            plan.dropped
        );
    }

    /// The guardrail: planner changes alter what Orbit says and nothing about what it emits.
    /// `tests/fixtures/onboard_golden_batch.json` holds the bytes `golden_batch_json` produces
    /// (target, signature, arguments and summary: everything an owner reads and signs), and any
    /// change to an emission path moves them and must update the fixture.
    #[test]
    fn the_emitted_batch_is_byte_identical_to_the_pre_change_planner() {
        let golden = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/onboard_golden_batch.json"),
        )
        .expect("the golden batch fixture must exist");
        assert_eq!(
            golden_batch_json().trim(),
            golden.trim(),
            "the emitted batch CHANGED. If this is deliberate, regenerate \
             tests/fixtures/onboard_golden_batch.json (`cargo test --lib \
             regenerate_golden_batch_fixture -- --ignored`) and say why in the commit."
        );
    }

    #[test]
    #[ignore = "writes tests/fixtures/onboard_golden_batch.json after a deliberate emission change"]
    fn regenerate_golden_batch_fixture() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/onboard_golden_batch.json");
        std::fs::write(&path, format!("{}\n", golden_batch_json())).expect("write golden");
    }

    /// Fresh machine: nothing registered → enableModule + declared set +
    /// addOperator + addGuardian, in that order, each naming its source.
    #[test]
    fn fresh_machine_emits_full_sourced_batch_in_order() {
        let pairs = vec![
            (op_req(), CheckStatus::Missing),
            (guard_req(), CheckStatus::Missing),
            (declared_route_req(), CheckStatus::Missing),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let sigs: Vec<&str> = plan.calls.iter().map(|c| c.sig.as_str()).collect();
        assert_eq!(
            sigs,
            vec![
                "enableModule(address)",
                "setFeedRoute(address,address,uint256,address,uint256)",
                "addOperator(address)",
                "addGuardian(address)",
            ],
            "order: enable → declared config → operator → guardian"
        );
        assert!(!plan.nothing_to_do);
        assert!(
            plan.calls[0].summary.contains("machines.demo.module"),
            "{}",
            plan.calls[0].summary
        );
        assert!(
            plan.calls[1]
                .summary
                .contains("package dialectic/usd-yield"),
            "{}",
            plan.calls[1].summary
        );
        assert!(
            plan.calls[2]
                .summary
                .contains("machines.demo operator config"),
            "{}",
            plan.calls[2].summary
        );
        assert!(
            plan.calls[3].summary.contains("guardian_address"),
            "{}",
            plan.calls[3].summary
        );
        // covered tracks the three requirement-backed calls (enable is tracked separately by the tool).
        assert_eq!(plan.covered.len(), 3);
    }

    /// A first setup where a requirement owned by someone else (the curator's bridge route) could not
    /// be read: the chain did not answer, so it is never reported as "not the Safe owner's", which
    /// the owner page can't get past. Read and missing, it still is.
    #[test]
    fn an_unread_requirement_of_someone_else_is_unanswered_not_theirs() {
        let mut theirs = declared_route_req();
        if let Requirement::Declared { req, .. } = &mut theirs {
            req.req_type = "encoder_route".into();
            req.who = "makina".into();
        }
        let plan_for = |status| {
            plan_calls(
                "demo",
                &cfg(),
                Some(false),
                None,
                None,
                &[(theirs.clone(), status)],
                &Default::default(),
                false,
                &[],
                &Default::default(),
                &Default::default(),
                &crate::chain::module_factory::CreationRoute::Restricted,
                &ModulePrediction::NotRead,
            )
        };
        let unread = plan_for(CheckStatus::Unverified);
        assert_eq!(unread.dropped.len(), 1, "{:?}", unread.dropped);
        assert_eq!(unread.dropped[0].reason, DropReason::ChainDidNotAnswer);
        assert!(
            unread
                .calls
                .iter()
                .all(|c| !c.sig.starts_with("setFeedRoute"))
        );
        let missing = plan_for(CheckStatus::Missing);
        assert_eq!(missing.dropped.len(), 1, "{:?}", missing.dropped);
        assert_eq!(missing.dropped[0].reason, DropReason::NotTheSafeOwners);
        assert_eq!(missing.dropped[0].owned_by.as_deref(), Some("makina"));
        // Prepared again once the chain answers and the route is set: nothing is dropped.
        assert!(plan_for(CheckStatus::Ok).dropped.is_empty());
    }

    /// The same unanswered read while the module does not exist yet: a fresh module holds nothing,
    /// but someone else's part is not the module's, so it stays unanswered.
    #[test]
    fn a_fresh_module_does_not_make_an_unread_requirement_of_someone_else_theirs() {
        let mut theirs = declared_route_req();
        if let Requirement::Declared { req, .. } = &mut theirs {
            req.req_type = "encoder_route".into();
            req.who = "makina".into();
        }
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false),
            None,
            None,
            &[
                (Requirement::ModuleExists, CheckStatus::Missing),
                (theirs, CheckStatus::Unverified),
            ],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::FreshForProof,
        );
        assert!(
            plan.dropped
                .iter()
                .all(|d| d.reason != DropReason::NotTheSafeOwners),
            "{:?}",
            plan.dropped
        );
        assert!(
            plan.dropped
                .iter()
                .any(|d| d.reason == DropReason::ChainDidNotAnswer),
            "{:?}",
            plan.dropped
        );
    }

    /// Module not yet enabled: `isFeedRouteRegistered` is Unverified (`chain_did_not_answer`). This
    /// batch enables the module, so the declared set-call still emits.
    #[test]
    fn unverified_declared_routes_emit_when_this_batch_enables_the_module() {
        let pairs = vec![(declared_route_req(), CheckStatus::Unverified)];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(false),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls.iter().any(|c| c.sig.starts_with("setFeedRoute")),
            "declared feed must ride the enableModule batch: {:?}",
            plan.calls
        );
        assert!(
            !plan
                .dropped
                .iter()
                .any(|d| d.reason == DropReason::ChainDidNotAnswer),
            "must not drop as chain_did_not_answer: {:?}",
            plan.dropped
        );

        let after = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            after
                .dropped
                .iter()
                .any(|d| d.reason == DropReason::ChainDidNotAnswer),
            "once the module is live, Unverified stays a drop: {:?}",
            after.dropped
        );
    }

    /// Partially onboarded: operator already registered → only the missing
    /// calls (diff), never a redundant addOperator.
    #[test]
    fn partial_onboarding_diffs_to_missing_calls_only() {
        let pairs = vec![
            (op_req(), CheckStatus::Ok),
            (guard_req(), CheckStatus::Missing),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let sigs: Vec<&str> = plan.calls.iter().map(|c| c.sig.as_str()).collect();
        assert_eq!(sigs, vec!["addGuardian(address)"]);
    }

    /// The disclosure and the artefact cannot disagree: `build_batch` derives both from one slice
    /// in one loop, and the encoded payload is pinned too (selector, address, target).
    #[test]
    fn the_batch_artifact_carries_every_call_the_summary_claims() {
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &[
                (op_req(), CheckStatus::Missing),
                (guard_req(), CheckStatus::Missing),
            ],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let (batch, summary) =
            makinax::ext::build_batch("t", "d", 8453, cfg().safe, 1_000, &plan.calls)
                .expect("batch builds");

        // One transaction per disclosed call, in the same order; the disclosure is a rendering of the artefact.
        assert_eq!(
            batch.transactions().len(),
            plan.calls.len(),
            "the artefact must carry exactly the calls the plan holds"
        );
        assert_eq!(summary.len(), plan.calls.len());

        // And the guardian call specifically: present, correctly targeted, and carrying the
        // configured address in its calldata (`addGuardian(address)` is `0xa526d83b`, the argument
        // the address left-padded to 32 bytes).
        let guardian = cfg().guardian_address.expect("fixture configures one");
        let want_arg = format!("{guardian:x}");
        let found = batch
            .transactions()
            .iter()
            .find(|t| t.data.starts_with("0xa526d83b"))
            .expect(
                "the batch artefact must contain addGuardian — the summary claiming it is not \
                 the same as the bytes carrying it",
            );
        assert_eq!(
            found.to.to_lowercase(),
            format!("{:?}", cfg().module).to_lowercase(),
            "addGuardian goes to the MODULE"
        );
        assert!(
            found
                .data
                .to_lowercase()
                .ends_with(&want_arg.to_lowercase()),
            "the encoded argument must be the configured guardian ({want_arg}), not some other \
             address: {}",
            found.data
        );
    }

    /// A state dir holding a guardian keystore whose public address is recorded in it, as
    /// `keystore-create --role guardian` produces.
    fn state_dir_with_guardian_keystore(addr: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let ks = dir.path().join("keystore");
        std::fs::create_dir_all(&ks).unwrap();
        std::fs::write(
            ks.join("guardian.json"),
            format!(
                r#"{{"version":3,"address":"{}"}}"#,
                addr.trim_start_matches("0x")
            ),
        )
        .unwrap();
        dir
    }

    fn settings_rooted_at(dir: &std::path::Path) -> crate::settings::Settings {
        let mut s = demo_settings(false);
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    /// End to end: a guardian key exists and nobody typed its address anywhere, so config carries
    /// no `guardian_address`. The batch an owner signs must still contain `addGuardian`, because the
    /// batch builder and the onboarding status machine both resolve config-or-keystore.
    #[test]
    fn the_onboarding_batch_installs_a_guardian_without_a_human_supplying_the_address() {
        const GUARDIAN: &str = "0x28C6c06298d514Db089934071355E5743bf21d60";
        let dir = state_dir_with_guardian_keystore(GUARDIAN);
        let settings = settings_rooted_at(dir.path());
        let mut no_declaration = cfg();
        no_declaration.guardian_address = None;

        // Derived exactly as the tool derives it.
        let reqs = crate::setup::requirements::derive(
            "demo",
            &no_declaration,
            &crate::instructions::InstructionLibrary::empty("test"),
            &settings,
            None,
        );
        let guardian_req = reqs
            .iter()
            .find(|r| matches!(r, Requirement::GuardianAuthorized { .. }))
            .expect(
                "with a guardian keystore on disk the requirement must be CONSTRUCTED — an \
                 absent requirement is invisible, which is how the call went missing",
            )
            .clone();
        assert!(
            matches!(
                guardian_req,
                Requirement::GuardianAuthorized {
                    source: crate::settings::GuardianSource::Keystore,
                    ..
                }
            ),
            "the source must be named as the keystore, not asserted to be config: {guardian_req:?}"
        );

        let pairs = vec![(guardian_req, CheckStatus::Missing)];
        let plan = plan_calls(
            "demo",
            &no_declaration,
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );

        let call = plan
            .calls
            .iter()
            .find(|c| c.sig.starts_with("addGuardian"))
            .expect("the owner batch must install the guardian");
        assert!(
            call.args.iter().any(|a| a.eq_ignore_ascii_case(GUARDIAN)),
            "it must install THAT guardian: {:?}",
            call.args
        );
        // The summary an owner reads must not claim a config source it does not have.
        assert!(
            call.summary.contains("guardian keystore"),
            "the summary must name the real source: {}",
            call.summary
        );
        assert!(
            !plan.notes.iter().any(|n| n.contains("OMITTED")),
            "nothing may be reported as omitted when the guardian was installed: {:?}",
            plan.notes
        );
    }

    /// The omission branch is reachable only for the case it was meant for: no declaration and no
    /// nameable guardian key.
    #[test]
    fn add_guardian_is_omitted_only_when_no_guardian_key_exists() {
        let mut no_declaration = cfg();
        no_declaration.guardian_address = None;
        let lib = crate::instructions::InstructionLibrary::empty("test");

        // (a) Nothing declared, no keystore: the requirement cannot exist.
        let empty = tempfile::tempdir().unwrap();
        let reqs = crate::setup::requirements::derive(
            "demo",
            &no_declaration,
            &lib,
            &settings_rooted_at(empty.path()),
            None,
        );
        assert!(
            !reqs
                .iter()
                .any(|r| matches!(r, Requirement::GuardianAuthorized { .. })),
            "with no key and no declaration there is genuinely nothing to install"
        );

        // (b) A keystore with no recorded address is not a nameable guardian either
        // (`keystore_recorded_address` returns None, which reads as "cannot tell", never a zero address).
        let unnamed = tempfile::tempdir().unwrap();
        let ks = unnamed.path().join("keystore");
        std::fs::create_dir_all(&ks).unwrap();
        std::fs::write(ks.join("guardian.json"), r#"{"version":3}"#).unwrap();
        let reqs = crate::setup::requirements::derive(
            "demo",
            &no_declaration,
            &lib,
            &settings_rooted_at(unnamed.path()),
            None,
        );
        assert!(
            !reqs
                .iter()
                .any(|r| matches!(r, Requirement::GuardianAuthorized { .. })),
            "a keystore that cannot name its address must not produce a guardian requirement"
        );

        // (c) The complement, so this test cannot pass by never finding one.
        let named = state_dir_with_guardian_keystore("0x28C6c06298d514Db089934071355E5743bf21d60");
        let reqs = crate::setup::requirements::derive(
            "demo",
            &no_declaration,
            &lib,
            &settings_rooted_at(named.path()),
            None,
        );
        assert!(
            reqs.iter()
                .any(|r| matches!(r, Requirement::GuardianAuthorized { .. })),
            "a nameable guardian keystore MUST produce the requirement"
        );
    }

    /// A config declaration still wins, and still says so; the keystore is only a fallback.
    #[test]
    fn a_declared_guardian_address_wins_over_the_keystore() {
        const DECLARED: &str = "0x1111111111111111111111111111111111111111";
        let dir = state_dir_with_guardian_keystore("0x28C6c06298d514Db089934071355E5743bf21d60");
        let mut declared = cfg();
        declared.guardian_address = Some(DECLARED.parse().unwrap());
        let reqs = crate::setup::requirements::derive(
            "demo",
            &declared,
            &crate::instructions::InstructionLibrary::empty("test"),
            &settings_rooted_at(dir.path()),
            None,
        );
        let req = reqs
            .iter()
            .find(|r| matches!(r, Requirement::GuardianAuthorized { .. }))
            .expect("declared guardian produces the requirement");
        let Requirement::GuardianAuthorized { guardian, source } = req else {
            unreachable!()
        };
        assert_eq!(
            format!("{guardian:?}").to_lowercase(),
            DECLARED.to_lowercase()
        );
        assert_eq!(*source, crate::settings::GuardianSource::Declared);
    }

    /// `an_unsourced_value_always_appears_under_omitted_with_its_reason`: with no `guardian_address`
    /// the `GuardianAuthorized` requirement is never constructed, so the omission is checked
    /// against the config and must appear under `omitted` with its reason.
    #[test]
    fn an_unsourced_value_always_appears_under_omitted_with_its_reason() {
        let mut no_guardian = cfg();
        no_guardian.guardian_address = None;
        // The requirement cannot exist: the pairs list looks like a safe with no guardian to authorize.
        let pairs = vec![(op_req(), CheckStatus::Missing)];
        let plan = plan_calls(
            "demo",
            &no_guardian,
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );

        // Non-vacuous: the batch really came out with no addGuardian.
        assert!(
            !plan.calls.iter().any(|c| c.sig.starts_with("addGuardian")),
            "fixture must reproduce the silent omission, or the assertion below proves nothing"
        );
        // The contract field first: `notes` is what the response renders as `omitted`.
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("guardian_address") && n.contains("OMITTED")),
            "the omission must appear under `omitted` (plan.notes), which is where every other \
             unsourced value appears and what the contract names: {:?}",
            plan.notes
        );
        let drop = plan
            .dropped
            .iter()
            .find(|d| d.label == "guardian_authorized")
            .expect(
                "an unsourced value MUST appear under `omitted` — the batch's own contract, and \
                 the guardian was the one value that did not",
            );
        assert_eq!(drop.reason, DropReason::NotConfigured);
        // Typed, so the owner page words it.
        assert_eq!(drop.code, "guardian_not_configured");
        assert_eq!(
            serde_json::to_value(drop).unwrap()["code"],
            "guardian_not_configured"
        );
        assert!(
            drop.detail.contains("guardian_address"),
            "name the config key: {}",
            drop.detail
        );
        assert!(
            drop.detail.contains("not deferrable") || drop.detail.contains("second signing"),
            "say what it COSTS to defer — that is why silence was expensive: {}",
            drop.detail
        );
        assert!(
            drop.remedy
                .unwrap_or_default()
                .contains("keystore-create --role guardian"),
            "an escape that is never named does not exist: {:?}",
            drop.remedy
        );

        // And the other half: a configured guardian emits the call and files no drop.
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &[(guard_req(), CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls.iter().any(|c| c.sig.starts_with("addGuardian")),
            "a configured guardian must still be emitted"
        );
        assert!(
            !plan
                .dropped
                .iter()
                .any(|d| d.label == "guardian_authorized"),
            "and must NOT be reported as omitted"
        );
    }

    /// Fully onboarded → nothing_to_do, no calls.
    #[test]
    fn fully_onboarded_is_nothing_to_do() {
        let pairs = vec![(op_req(), CheckStatus::Ok), (guard_req(), CheckStatus::Ok)];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(plan.nothing_to_do);
        assert!(plan.calls.is_empty());
    }

    #[test]
    fn package_targets_cover_pending_router_and_existing_local_mapping() {
        let mut config = cfg();
        config.swappers.clear();
        config.swappers.insert("kyber".into(), 1);
        let router = crate::chain::swappers::KYBER_ROUTER;
        let mut declared = declared_route_req();
        if let Requirement::Declared { req, .. } = &mut declared {
            req.req_type = "swapper".into();
            req.set = Some(ReqCall {
                target: None,
                fn_sig: "setSwapperTargets(uint16,address,address)".into(),
                args: vec!["1".into(), format!("{router:?}"), format!("{router:?}")],
                expect: None,
            });
        }
        let targets = Requirement::SwapperTargets {
            adapter: "kyber".into(),
            swapper_id: 1,
        };
        let mapping = Requirement::SwapperMapping {
            swapper_id: 1,
            router: Some(router),
        };
        let pairs = vec![
            (declared, CheckStatus::Missing),
            (targets.clone(), CheckStatus::Missing),
            (mapping.clone(), CheckStatus::Missing),
        ];
        let plan_for = |config: &MachineConfig, pairs: &[(Requirement, CheckStatus)]| {
            plan_calls(
                "demo",
                config,
                Some(true),
                None,
                None,
                pairs,
                &Default::default(),
                false,
                &[],
                &Default::default(),
                &Default::default(),
                &crate::chain::module_factory::CreationRoute::Restricted,
                &ModulePrediction::NotRead,
            )
        };
        let plan = plan_for(&config, &pairs);
        assert_eq!(plan.calls.len(), 1);
        assert!(plan.covered.contains(&targets), "{:?}", plan.notes);
        assert!(plan.covered.contains(&mapping), "{:?}", plan.notes);
        assert!(
            !plan
                .notes
                .iter()
                .any(|n| n.contains("router targets have NO") || n.contains("LOCAL CONFIG")),
            "{:?}",
            plan.notes
        );
        for mode in ["wrong_module", "zero_target", "wrong_router", "wrong_id"] {
            let mut mismatched = pairs.clone();
            if let Requirement::Declared { req, .. } = &mut mismatched[0].0 {
                let set = req.set.as_mut().unwrap();
                match mode {
                    "wrong_module" => set.target = Some(Address::ZERO),
                    "zero_target" => set.args[1] = format!("{:?}", Address::ZERO),
                    "wrong_router" => set.args[2] = format!("{:?}", config.safe),
                    "wrong_id" => set.args[0] = "2".into(),
                    _ => unreachable!(),
                }
            }
            let plan = plan_for(&config, &mismatched);
            assert!(
                !plan.covered.contains(&mapping),
                "{mode}: {:?}",
                plan.covered
            );
            if mode != "wrong_router" {
                assert!(!plan.covered.contains(&targets), "{mode}");
            }
        }
        config.swappers.clear();
        let plan = plan_for(&config, &pairs);
        assert!(!plan.covered.contains(&mapping));
        assert!(plan.notes.iter().any(|n| n.contains("LOCAL CONFIG")));
    }

    #[test]
    fn folded_call_reference_uses_final_dependency_order() {
        let mut late = declared_route_req();
        if let Requirement::Declared { req, .. } = &mut late {
            req.set = Some(ReqCall {
                target: None,
                fn_sig: "setMaxBridgeLossBps(uint16,uint256)".into(),
                args: vec!["3".into(), "1".into()],
                expect: None,
            });
        }
        let mut shared_route = declared_route_req();
        if let Requirement::Declared { req, .. } = &mut shared_route {
            req.set.as_mut().unwrap().args[0] = format!("{:?}", cfg().safe);
        }
        let pairs = vec![
            (late.clone(), CheckStatus::Missing),
            (late, CheckStatus::Missing),
            (declared_route_req(), CheckStatus::Missing),
            (shared_route, CheckStatus::Missing),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(plan.calls.len(), 3);
        assert!(plan.calls[2].sig.starts_with("setMaxBridgeLossBps"));
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("folded into call #3") && n.contains("setMaxBridgeLossBps")),
            "{:?}",
            plan.notes
        );
    }

    /// No-source values are never invented: an INFERRED missing feed route
    /// (no package set-call) is omitted WITH a note, not guessed.
    #[test]
    fn unsourced_values_are_omitted_with_note_never_invented() {
        let usdc: Address = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
            .parse()
            .unwrap();
        let pairs = vec![
            (Requirement::FeedRoute { token: usdc }, CheckStatus::Missing),
            (
                Requirement::SwapperTargets {
                    adapter: "kyber".into(),
                    swapper_id: 1,
                },
                CheckStatus::Missing,
            ),
            (
                Requirement::BridgeLossCap { bridge_id: 1 },
                CheckStatus::Missing,
            ),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls.is_empty(),
            "no sourced values → no calls: {:?}",
            plan.calls
        );
        assert!(
            !plan.nothing_to_do,
            "unsourced gaps forbid the fully-onboarded claim"
        );
        assert_eq!(plan.notes.len(), 3, "{:?}", plan.notes);
        assert!(plan.notes[0].contains("NOT invented"), "{}", plan.notes[0]);
        // A declared requirement owned by governance is a note, not a call.
        let mut gov = declared_route_req();
        if let Requirement::Declared { req, .. } = &mut gov {
            req.who = "makina".into();
        }
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &[(gov, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(plan.calls.is_empty());
        assert!(plan.notes[0].contains("coordinate"), "{}", plan.notes[0]);
    }

    /// A declared feed route whose target is also one of the package's own position tokens is
    /// emitted and annotated, with `accept_suspect_routes` irrelevant in both directions.
    /// Preventing double-counting is the curator's job at publish time; Orbit takes declared routes as given.
    #[test]
    fn an_annotated_route_is_emitted_regardless_of_the_deprecated_flag() {
        let pairs = vec![(declared_route_req(), CheckStatus::Missing)];
        let suspect: std::collections::BTreeSet<String> =
            [crate::setup::requirements::label(&pairs[0].0)]
                .into_iter()
                .collect();

        // Both values of the deprecated flag must produce the same batch ("accepted and ignored").
        for deprecated_flag in [false, true] {
            let plan = plan_calls(
                "demo",
                &cfg(),
                Some(true),
                None,
                None,
                &pairs,
                &suspect,
                deprecated_flag,
                &[],
                &Default::default(),
                &Default::default(),
                &crate::chain::module_factory::CreationRoute::Restricted,
                &ModulePrediction::NotRead,
            );
            assert_eq!(
                plan.calls.len(),
                1,
                "flag={deprecated_flag}: a declared route is emitted, not withheld: {:?}",
                plan.notes
            );
            assert!(
                plan.calls[0].summary.contains("position tokens"),
                "flag={deprecated_flag}: the annotation must survive — fewer gates, same \
                 visibility: {}",
                plan.calls[0].summary
            );
            assert!(
                plan.dropped.is_empty(),
                "flag={deprecated_flag}: nothing is dropped: {:?}",
                plan.dropped
            );
            assert!(
                !plan.calls[0].summary.contains("accepted deliberately"),
                "there is nothing to accept any more: {}",
                plan.calls[0].summary
            );
        }
    }

    /// No code path may drop a declared, safe-owner-fixable requirement on the basis of what its
    /// target token is. Asserted over the drop reasons the planner can produce: the surviving
    /// reasons are all about the requirement (who owns it, whether it renders, whether the chain answered).
    #[test]
    fn no_declared_requirement_is_dropped_for_what_its_token_is() {
        let pairs = vec![(declared_route_req(), CheckStatus::Missing)];
        let every_label: std::collections::BTreeSet<String> = pairs
            .iter()
            .map(|(r, _)| crate::setup::requirements::label(r))
            .collect();
        // Flag every requirement as token-suspicious, refuse to "accept" any, and demand the batch is unchanged.
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &every_label,
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(plan.calls.len(), 1, "{:?}", plan.notes);
        assert!(
            !plan
                .dropped
                .iter()
                .any(|d| d.reason == DropReason::SuspectFeedRoute),
            "the retired reason must never be produced again: {:?}",
            plan.dropped
        );
    }

    /// A route no package declares never becomes a call, whatever status it carries: which
    /// aggregator prices a position, and how stale an answer it accepts, belongs to whoever
    /// governs it. The emit loops key on `Requirement::Declared`; this guard keeps that a property.
    #[test]
    fn an_undeclared_route_is_never_a_call_in_any_state() {
        let weth: Address = "0x4200000000000000000000000000000000000006"
            .parse()
            .unwrap();
        for status in [
            CheckStatus::Missing,
            CheckStatus::Ok,
            CheckStatus::Unverified,
        ] {
            let plan = plan_calls(
                "demo",
                &cfg(),
                Some(true),
                None,
                None,
                &[(Requirement::FeedRoute { token: weth }, status)],
                &Default::default(),
                false,
                &[],
                &Default::default(),
                &Default::default(),
                &crate::chain::module_factory::CreationRoute::Restricted,
                &ModulePrediction::NotRead,
            );
            assert!(
                plan.calls.is_empty(),
                "an undeclared route produced a call at {status:?}: {:?}",
                plan.calls
            );
            assert!(
                !plan
                    .covered
                    .iter()
                    .any(|r| matches!(r, Requirement::FeedRoute { token } if *token == weth)),
                "and must never be claimed as covered at {status:?}"
            );
            assert!(
                plan.notes.iter().any(|n| n.contains(&format!("{weth:?}"))),
                "but it must be DISCLOSED at {status:?} — silence is what let a tidy batch read \
                 as an all-clear: {:?}",
                plan.notes
            );
        }
        // The registered-and-undeclared case says it was left alone on purpose.
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &[(Requirement::FeedRoute { token: weth }, CheckStatus::Ok)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.notes[0].contains("left alone deliberately, not overlooked"),
            "{:?}",
            plan.notes
        );
    }

    // -- the loss cap has a source --

    fn cap(bridge_id: u16, pairs: &[(&str, u32, &str)]) -> crate::packages::ReconciledCap {
        crate::packages::ReconciledCap {
            bridge_id,
            bps: pairs.iter().map(|(_, b, _)| *b).max().unwrap_or(0),
            inputs: pairs
                .iter()
                .map(|(t, b, m)| crate::packages::CapInput {
                    token: (*t).to_string(),
                    bps: *b,
                    min_amount: (*m).to_string(),
                })
                .collect(),
        }
    }

    /// Completeness at the plan layer: with a curator suggestion present, no `who=safe_owner`
    /// requirement is left without a call. Asserted as "nothing owner-fixable is unaddressed", not
    /// as "the batch contains setMaxBridgeLossBps".
    #[test]
    fn a_suggested_cap_leaves_no_owner_requirement_unaddressed() {
        let pairs = vec![
            (op_req(), CheckStatus::Missing),
            (guard_req(), CheckStatus::Missing),
            (
                Requirement::BridgeLossCap { bridge_id: 1 },
                CheckStatus::Missing,
            ),
        ];
        let caps = vec![cap(1, &[("WETH", 3, "2"), ("WBTC", 3, "0.05")])];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &caps,
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let addressed: std::collections::BTreeSet<String> =
            plan.covered.iter().map(label).collect();
        let unaddressed: Vec<String> = pairs
            .iter()
            .filter(|(_, st)| *st == CheckStatus::Missing)
            .map(|(r, _)| label(r))
            .filter(|l| !addressed.contains(l))
            .collect();
        assert!(
            unaddressed.is_empty(),
            "one signature must complete setup; these were left for the owner to do by hand: \
             {unaddressed:?}"
        );
    }

    /// The same property must fail when the source is absent, or the test above would pass on an Orbit that invented the value.
    #[test]
    fn without_a_suggestion_the_cap_is_left_unaddressed_and_says_why() {
        let pairs = vec![(
            Requirement::BridgeLossCap { bridge_id: 1 },
            CheckStatus::Missing,
        )];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[], // no suggestion: older manifest
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(
            plan.calls.is_empty(),
            "with no source Orbit must invent nothing: {:?}",
            plan.calls
        );
        assert!(plan.covered.is_empty(), "and must claim nothing covered");
        let note = plan.notes.first().expect("a note saying why");
        assert!(note.contains("NOT invented"), "{note}");
        assert!(note.contains("curator"), "{note}");
    }

    /// The owner's explicit instruction outranks the curator, and the batch says so.
    #[test]
    fn an_owner_override_wins_and_is_labelled_as_the_owners() {
        let pairs = vec![(
            Requirement::BridgeLossCap { bridge_id: 1 },
            CheckStatus::Missing,
        )];
        let overrides: std::collections::BTreeMap<u16, u32> =
            [(1u16, 500u32)].into_iter().collect();
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[cap(1, &[("WETH", 3, "2")])],
            &overrides,
            // Current cap unknown: the requirement is missing anyway, so the override rides the
            // normal arm and the dedupe keeps it to one call.
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(plan.calls.len(), 1);
        let c = &plan.calls[0];
        assert_eq!(c.args, vec!["1".to_string(), "500".to_string()]);
        assert!(c.summary.contains("owner_override"), "{}", c.summary);
        assert!(
            c.summary
                .contains("replacing the curator suggestion of 3bps"),
            "the replaced suggestion must be visible: {}",
            c.summary
        );
    }

    /// The `min_amount` floor reaches the owner where they will read it: the note carries the size
    /// the cap was sized for and what to do about it.
    #[test]
    fn the_note_discloses_the_floor_and_the_remedy() {
        let pairs = vec![(
            Requirement::BridgeLossCap { bridge_id: 1 },
            CheckStatus::Missing,
        )];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[cap(1, &[("WETH", 3, "2"), ("WBTC", 3, "0.05")])],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let sum = &plan.calls[0].summary;
        // The reconciled value and both per-pair inputs that produced it.
        assert!(sum.contains("setMaxBridgeLossBps(1, 3)"), "{sum}");
        assert!(
            sum.contains("3bps (WETH≥2)") && sum.contains("3bps (WBTC≥0.05)"),
            "{sum}"
        );
        // The floor, the consequence, and the remedy.
        assert!(sum.contains("REFUSED"), "the consequence: {sum}");
        assert!(sum.contains("Override wider"), "the remedy: {sum}");
        assert!(sum.contains("curator_suggested"), "the source: {sum}");
    }

    /// The consequence is per bridge: a CCTP transfer below the floor is not refused, it settles
    /// 1:1 and is claimed on the destination, while Across refuses. Both notes come from one function.
    #[test]
    fn a_cctp_cap_note_says_small_transfers_self_claim_not_refused() {
        let pairs = vec![(
            Requirement::BridgeLossCap { bridge_id: 3 },
            CheckStatus::Missing,
        )];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[cap(3, &[("USDC", 1, "1000")])],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        let sum = &plan.calls[0].summary;
        assert!(sum.contains("setMaxBridgeLossBps(3, 1)"), "{sum}");
        assert!(
            sum.contains("1bps (USDC≥1000)"),
            "the floor is still disclosed: {sum}"
        );
        assert!(
            !sum.contains("REFUSED"),
            "a CCTP transfer below the floor is not refused, and the note must not say it is: {sum}"
        );
        assert!(
            sum.contains("NOT refused") && sum.contains("1:1") && sum.contains("claimed"),
            "it must say what happens instead: {sum}"
        );
        assert!(sum.contains("Override wider"), "the remedy stays: {sum}");
    }

    /// Max across pairs, not min: the module holds one cap per bridgeId, and the tightest would
    /// refuse a lane the curator called workable.
    #[test]
    fn reconciliation_takes_the_widest_suggested_bps() {
        let c = cap(1, &[("WETH", 3, "2"), ("USDC", 9, "5000")]);
        assert_eq!(c.bps, 9, "max, so every declared pair stays usable");
        assert!(c.note().contains("3bps (WETH≥2)"));
        assert!(c.note().contains("9bps (USDC≥5000)"));
    }

    // -- the batch is a set of calls, and the caps come from the wire --

    fn recipient(bridge_id: u16, dest_chain_id: u64, addr: &str) -> Requirement {
        Requirement::BridgeRecipient {
            bridge_id,
            dest_chain_id,
            recipient: addr.parse().unwrap(),
        }
    }

    /// Two bridges to the same destination are one `addRecipient`: derivation collapses these into
    /// one requirement, and the batch holds one call even when handed both.
    #[test]
    fn one_addrecipient_per_destination_not_per_bridge() {
        let safe = "0xe599729C2ef323b5758211ee4908cF384EB18E44";
        let pairs = vec![
            (recipient(1, 8453, safe), CheckStatus::Missing),
            (recipient(3, 8453, safe), CheckStatus::Missing),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(
            plan.calls.len(),
            1,
            "whitelisting is per destination: {:?}",
            plan.calls
        );
        // Both requirements are still covered: one call satisfying two requirements does not stop
        // the fork re-check asserting each.
        assert_eq!(plan.covered.len(), 2, "{:?}", plan.covered);
        let note = plan
            .notes
            .iter()
            .find(|n| n.contains("folded into call #1"))
            .expect("the collapse is disclosed, not silent");
        assert!(note.contains("addRecipient"), "{note}");

        // Different destinations stay two calls.
        let pairs = vec![
            (recipient(1, 8453, safe), CheckStatus::Missing),
            (recipient(1, 1, safe), CheckStatus::Missing),
        ];
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(plan.calls.len(), 2, "{:?}", plan.calls);
    }

    /// Shipped bytes in, cap call out: the `bridge_loss_cap` requirement carries no `set` (a risk
    /// number is suggested and ratified, never declared as fact), so on the live path it arrives
    /// as `Requirement::Declared`. Hand-built fixtures prove only that the code agrees with itself;
    /// the signed artifact proves it agrees with the curator.
    #[test]
    fn the_shipped_manifest_yields_cap_calls_on_both_chains() {
        use sha2::{Digest, Sha256};
        const SHIPPED: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/dialectic-starter-kit-0.7.1.manifest.json"
        ));
        // The published bytes. A fixture that has drifted from the artifact is worth less than none,
        // so the hash is asserted rather than trusted.
        assert_eq!(
            format!("{:x}", Sha256::digest(SHIPPED.as_bytes())),
            "bb388b366f734fd9549837c210b969c92af40b8425f22d31158c9c64eee97156",
            "vendored manifest is no longer what the catalog serves — re-vendor it from \
             the published catalog (tests/fixtures/signed-manifests/SOURCE.md)"
        );
        let v: serde_json::Value = serde_json::from_str(SHIPPED).unwrap();
        // Verified, not merely parsed: the curator's signature over these exact bytes is what makes
        // the suggestion a source at all.
        let manifest = crate::packages::verify_manifest(&v).expect("shipped manifest verifies");
        let installed = crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest: manifest.clone(),
            content_hash: None,
            signed_manifest: None,
        };

        for chain_id in [1u64, 8453] {
            let caps = crate::packages::reconcile_loss_caps(
                &manifest,
                chain_id,
                &crate::setup::requirements::tests_support::published_scope(),
            );
            let reqs = crate::setup::requirements::derive_declared(
                chain_id,
                std::slice::from_ref(&installed),
                None,
                &crate::setup::requirements::tests_support::published_scope(),
            );
            let pairs: Vec<(Requirement, CheckStatus)> = reqs
                .into_iter()
                .map(|r| (r, CheckStatus::Missing))
                .collect();
            let plan = plan_calls(
                "demo",
                &cfg(),
                Some(true),
                None,
                None,
                &pairs,
                &Default::default(),
                false,
                &caps,
                &Default::default(),
                &Default::default(),
                &crate::chain::module_factory::CreationRoute::Restricted,
                &ModulePrediction::NotRead,
            );
            let cap_calls: Vec<&OwnerCall> = plan
                .calls
                .iter()
                .filter(|c| c.sig.starts_with("setMaxBridgeLossBps"))
                .collect();
            // Across 3bps and CCTP 1bps: the ratified values, reaching the owner from the signed
            // bytes with no code in between inventing one.
            for (bridge_id, bps) in [(1u16, 3u32), (3, 1)] {
                assert!(
                    cap_calls
                        .iter()
                        .any(|c| c.args == vec![bridge_id.to_string(), bps.to_string()]),
                    "chain {chain_id}: no setMaxBridgeLossBps({bridge_id}, {bps}) — got {:?}, \
                     notes {:?}",
                    cap_calls.iter().map(|c| &c.args).collect::<Vec<_>>(),
                    plan.notes
                );
            }
            assert_eq!(
                cap_calls.len(),
                2,
                "chain {chain_id}: one cap per bridgeId — the two Across lanes (WETH, WBTC) \
                 reconcile to one call: {:?}",
                cap_calls.iter().map(|c| &c.summary).collect::<Vec<_>>()
            );
            // And the sentence saying there was nothing to be done is gone for these requirements.
            for n in &plan.notes {
                assert!(
                    !(n.contains("bridge_loss_cap") && n.contains("NO set-call")),
                    "chain {chain_id}: {n}"
                );
            }
            // Every owner-fixable requirement the manifest declares is addressed by the batch.
            let addressed: std::collections::BTreeSet<String> =
                plan.covered.iter().map(label).collect();
            let unaddressed: Vec<String> = pairs
                .iter()
                .filter(|(r, _)| match r {
                    Requirement::Declared { req, .. } => req.who == "safe_owner",
                    _ => false,
                })
                .map(|(r, _)| label(r))
                .filter(|l| !addressed.contains(l))
                .collect();
            assert!(
                unaddressed.is_empty(),
                "chain {chain_id}: one signature must complete setup; left by hand: {unaddressed:?}"
            );
        }
    }

    // -- an explicit override is a request, not a conformance fix --

    /// A satisfied cap plus an override that differs: the call is still emitted, because
    /// `plan_loss_cap` would otherwise run only for unmet requirements and a cap at 3bps passes its `nonzero` check.
    #[test]
    fn an_override_against_a_satisfied_cap_is_still_emitted() {
        let pairs = vec![(
            Requirement::BridgeLossCap { bridge_id: 1 },
            CheckStatus::Ok, // already nonzero on-chain: the check passes
        )];
        let overrides: std::collections::BTreeMap<u16, u32> =
            [(1u16, 500u32)].into_iter().collect();
        let current: std::collections::BTreeMap<u16, Option<u32>> =
            [(1u16, Some(3u32))].into_iter().collect();
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[cap(1, &[("WETH", 3, "2")])],
            &overrides,
            &current,
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(
            plan.calls.len(),
            1,
            "the owner asked for 500bps: {:?} / notes {:?}",
            plan.calls,
            plan.notes
        );
        assert_eq!(plan.calls[0].sig, "setMaxBridgeLossBps(uint16,uint256)");
        assert_eq!(plan.calls[0].args, vec!["1".to_string(), "500".to_string()]);
        // Still disclosed as the owner's number, never as the curator's.
        assert!(
            plan.calls[0].summary.contains("owner_override"),
            "{}",
            plan.calls[0].summary
        );
        let note = plan
            .notes
            .iter()
            .find(|n| n.contains("OWNER REQUEST"))
            .expect("the reason it was emitted is stated");
        assert!(note.contains("3bps on-chain → 500bps"), "{note}");
        assert!(
            note.contains("not because a check failed"),
            "the distinction IS the fix: {note}"
        );
    }

    /// Asking for the value already on-chain is a no-op, said plainly.
    #[test]
    fn an_override_equal_to_the_current_value_emits_nothing() {
        let pairs = vec![(Requirement::BridgeLossCap { bridge_id: 1 }, CheckStatus::Ok)];
        let overrides: std::collections::BTreeMap<u16, u32> = [(1u16, 3u32)].into_iter().collect();
        let current: std::collections::BTreeMap<u16, Option<u32>> =
            [(1u16, Some(3u32))].into_iter().collect();
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[cap(1, &[("WETH", 3, "2")])],
            &overrides,
            &current,
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(plan.calls.is_empty(), "nothing to change: {:?}", plan.calls);
        let note = plan
            .notes
            .iter()
            .find(|n| n.contains("already holds 3bps"))
            .expect("silence would be indistinguishable from the bug being fixed");
        assert!(note.contains("nothing to do"), "{note}");
    }

    /// An unreadable current value must not veto an explicit instruction, but the note says it
    /// could not tell whether the call changes anything.
    #[test]
    fn an_unreadable_current_cap_still_honours_the_instruction_and_says_so() {
        let pairs = vec![(Requirement::BridgeLossCap { bridge_id: 1 }, CheckStatus::Ok)];
        let overrides: std::collections::BTreeMap<u16, u32> =
            [(1u16, 500u32)].into_iter().collect();
        let current: std::collections::BTreeMap<u16, Option<u32>> =
            [(1u16, None)].into_iter().collect();
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &overrides,
            &current,
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert_eq!(plan.calls.len(), 1, "{:?}", plan.notes);
        let note = plan
            .notes
            .iter()
            .find(|n| n.contains("UNKNOWN"))
            .expect("the uncertainty is disclosed");
        assert!(note.contains("idempotent"), "why it is safe anyway: {note}");
    }

    /// Unverified checks are disclosed, never guessed into calls.
    #[test]
    fn unverified_checks_become_notes() {
        let plan = plan_calls(
            "demo",
            &cfg(),
            Some(true),
            None,
            None,
            &[(op_req(), CheckStatus::Unverified)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &ModulePrediction::NotRead,
        );
        assert!(plan.calls.is_empty());
        assert!(plan.notes[0].contains("unverified"), "{}", plan.notes[0]);
        assert!(
            !plan.nothing_to_do,
            "an unverified check forbids the fully-onboarded claim"
        );
    }
}

/// Two calls in one batch writing different tolerances for one aggregator. Orbit never picks one
/// (no invented thresholds); composition refuses and the curator publishes a fix.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AggregatorConflict {
    pub aggregator: alloy::primitives::Address,
    /// (token the call routes, declared max age in seconds), in call order.
    pub writers: Vec<(String, u64)>,
}

/// `getFeedStaleThreshold` is keyed by FEED, so `setFeedRoute(WETH, ..)` and
/// `setFeedRoute(weETH, ..)` can write one aggregator's tolerance. Equal values
/// cannot be order-dependent and say nothing (the shipped Starter Kit does
/// this); a difference is a conflict.
pub fn shared_aggregator_conflicts(calls: &[OwnerCall]) -> Vec<AggregatorConflict> {
    use crate::migrate::types::{FeedRoute, FeedRouteArgs};
    let mut writers: std::collections::BTreeMap<alloy::primitives::Address, Vec<(usize, u64)>> =
        Default::default();
    for (i, c) in calls.iter().enumerate() {
        if !c.sig.starts_with("setFeedRoute(") {
            continue;
        }
        let Some(route) = FeedRouteArgs::parse_args(&c.args) else {
            continue;
        };
        for leg in FeedRoute::from(&route).legs {
            writers
                .entry(leg.aggregator)
                .or_default()
                .push((i, leg.max_age_s));
        }
    }
    writers
        .into_iter()
        .filter(|(_, w)| {
            let touching: std::collections::BTreeSet<usize> = w.iter().map(|(i, _)| *i).collect();
            let ages: std::collections::BTreeSet<u64> = w.iter().map(|(_, a)| *a).collect();
            touching.len() > 1 && ages.len() > 1
        })
        .map(|(aggregator, w)| AggregatorConflict {
            aggregator,
            writers: w
                .into_iter()
                .map(|(i, age)| (calls[i].args.first().cloned().unwrap_or_default(), age))
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod ordering_tests {
    use super::*;

    /// The planned accounting currency holds only while no batch Orbit plans sets one. Production code never builds the setter.
    #[test]
    fn no_planned_batch_sets_an_accounting_currency() {
        const SRC: &str = include_str!("setup_batch.rs");
        let prod = SRC.split("#[cfg(test)]").next().unwrap();
        assert!(!prod.contains("sig: \"setAccountingCurrency"));
        assert!(!prod.contains("fn_sig: \"setAccountingCurrency"));
        assert!(PLANNED_ACCOUNTING_CURRENCY.is_zero());
    }

    /// Dependencies are explicit: module enabled before module setters, root last.
    #[test]
    fn the_declared_order_puts_module_first_and_root_last() {
        // Deliberately scrambled, as loops in an unlucky order would produce.
        let mut sigs = [
            "setAllowedInstrRoot(bytes32)",
            "setMaxSwapLossBps(uint256)",
            "setAccountingCurrency(address)",
            "addOperator(address)",
            "enableModule(address)",
            "setFeedRoute(address,address,uint256)",
            "addRecipient(uint256,address)",
        ];
        sigs.sort_by_key(|s| stage_of(s));

        assert_eq!(
            sigs.first().copied(),
            Some("enableModule(address)"),
            "every module setter reverts until the Safe has enabled the module"
        );
        assert_eq!(
            sigs.last().copied(),
            Some("setAllowedInstrRoot(bytes32)"),
            "the root is computed FROM everything above it, so it cannot precede it"
        );

        let pos = |needle: &str| sigs.iter().position(|s| *s == needle).unwrap();
        assert!(
            pos("setFeedRoute(address,address,uint256)") < pos("setAccountingCurrency(address)"),
            "setAccountingCurrency reverts when the currency's feed route is not \
             yet registered"
        );
        assert!(
            pos("setMaxSwapLossBps(uint256)") < pos("setAllowedInstrRoot(bytes32)"),
            "the loss caps must be mined before the root that was composed against them"
        );
    }

    /// An unrecognized call must be visible and ordered: never silently first (preempting
    /// enableModule) nor silently last (displacing the root).
    #[test]
    fn an_unknown_call_sorts_between_the_setters_and_the_root() {
        assert!(stage_of("someFutureSetter(uint256)") > stage_of("enableModule(address)"));
        assert!(stage_of("someFutureSetter(uint256)") < stage_of("setAllowedInstrRoot(bytes32)"));
    }

    /// The caps are ordered before the root, because `compose_root` reads them from chain.
    #[test]
    fn every_loss_cap_precedes_the_root() {
        for kind in crate::setup::requirements::LossCapKind::ALL {
            assert!(
                stage_of(kind.setter()) < stage_of("setAllowedInstrRoot(bytes32)"),
                "{} must be mined before the root composed against it",
                kind.setter()
            );
        }
    }
}

#[cfg(test)]
mod batch_wiring_tests {
    use super::*;
    use makinax::ext::OwnerCall;

    const WETH: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";
    const WEETH: &str = "0xCd5fE23C85820F7B72D0926FC9b05b43E359b7ee";
    const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
    const SHARED: &str = "0x5f4eC3Df9cbd43714FE2740f5E3616155c5b8419";
    const WEETH_F1: &str = "0x5c9c449BbC9a6075A2c061dF312a35fd1E05fF22";
    const USDC_F1: &str = "0x8fFfFfd4AfB6115b954Bd326cbe7B4BA576818f6";
    const ZERO: &str = "0x0000000000000000000000000000000000000000";

    fn route_call(token: &str, f1: &str, s1: &str, f2: &str, s2: &str) -> OwnerCall {
        OwnerCall {
            to: "0x00000000000000000000000000000000000000aa"
                .parse()
                .unwrap(),
            sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
            args: vec![token.into(), f1.into(), s1.into(), f2.into(), s2.into()],
            summary: format!("setFeedRoute({token}, …)"),
        }
    }

    /// Two routes writing the same tolerance to one aggregator cannot be order-dependent, so
    /// there is nothing for an owner to decide.
    #[test]
    fn equal_tolerances_on_a_shared_aggregator_stay_silent() {
        let calls = vec![
            route_call(WETH, SHARED, "4500", ZERO, "0"),
            route_call(WEETH, WEETH_F1, "108000", SHARED, "4500"),
        ];
        let before: Vec<String> = calls.iter().map(|c| c.summary.clone()).collect();
        assert!(shared_aggregator_conflicts(&calls).is_empty());
        assert_eq!(
            calls.iter().map(|c| c.summary.clone()).collect::<Vec<_>>(),
            before
        );
    }

    /// Different tolerances for one aggregator are a conflict Orbit reports and never resolves by picking one.
    #[test]
    fn different_tolerances_on_a_shared_aggregator_are_a_conflict() {
        let calls = vec![
            route_call(WETH, SHARED, "3600", ZERO, "0"),
            route_call(WEETH, WEETH_F1, "108000", SHARED, "4500"),
        ];
        let conflicts = shared_aggregator_conflicts(&calls);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(
            conflicts[0].aggregator,
            SHARED.parse::<alloy::primitives::Address>().unwrap()
        );
        assert_eq!(
            conflicts[0].writers,
            vec![(WETH.to_string(), 3600), (WEETH.to_string(), 4500)]
        );
    }

    /// Routes on unrelated aggregators are independent and stay quiet.
    #[test]
    fn independent_routes_are_not_a_conflict() {
        let calls = vec![
            route_call(USDC, USDC_F1, "108000", ZERO, "0"),
            route_call(WETH, SHARED, "4500", ZERO, "0"),
        ];
        assert!(shared_aggregator_conflicts(&calls).is_empty());
    }

    /// Non-route calls in the batch are left alone.
    #[test]
    fn other_calls_are_untouched() {
        let calls = vec![OwnerCall {
            to: "0x00000000000000000000000000000000000000aa"
                .parse()
                .unwrap(),
            sig: "addOperator(address)".into(),
            args: vec![WETH.into()],
            summary: "addOperator".into(),
        }];
        assert!(shared_aggregator_conflicts(&calls).is_empty());
        assert_eq!(calls[0].summary, "addOperator");
    }
}

#[cfg(test)]
mod drop_code_tests {
    use super::*;

    /// A real guardian requirement dropped through the common path keeps the guardian's own code;
    /// it is recognised by the requirement itself, never by its rendered label.
    #[test]
    fn a_guardian_dropped_through_the_common_path_keeps_its_code() {
        let req = Requirement::GuardianAuthorized {
            guardian: alloy::primitives::Address::repeat_byte(0x44),
            source: crate::settings::GuardianSource::Declared,
        };
        let (mut notes, mut dropped) = (Vec::new(), Vec::new());
        drop_requirement(
            &mut notes,
            &mut dropped,
            &req,
            DropReason::NotConfigured,
            "x".into(),
        );
        assert!(dropped[0].label.starts_with("guardian_authorized:"));
        assert_eq!(dropped[0].code, "guardian_not_configured");
    }

    /// Every drop has a typed code the owner page can word; the guardian has its own.
    #[test]
    fn every_drop_has_a_typed_code() {
        assert_eq!(
            drop_code(true, DropReason::NotConfigured),
            "guardian_not_configured"
        );
        assert_eq!(
            drop_code(false, DropReason::NotConfigured),
            "value_not_configured"
        );
        for (reason, code) in [
            (DropReason::NotTheSafeOwners, "not_the_safe_owners"),
            (DropReason::SuspectFeedRoute, "suspect_feed_route"),
            (DropReason::NoSetCall, "no_set_call"),
            (
                DropReason::LossCapWithoutBridgeId,
                "loss_cap_without_bridge_id",
            ),
            (DropReason::LossCapUnplannable, "loss_cap_unplannable"),
            (DropReason::RouteArgumentsRefused, "route_arguments_refused"),
            (DropReason::ChainDidNotAnswer, "chain_did_not_answer"),
        ] {
            assert_eq!(drop_code(false, reason), code);
        }
    }
}

#[cfg(test)]
#[path = "setup_batch_module_tests.rs"]
mod module_creation_tests;
