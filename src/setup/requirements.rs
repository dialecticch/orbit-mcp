//! Derives the precondition graph from the live rootfile and machine config.
//! Pure: no chain access here; probing happens in probe.rs.

// Needed by this file's `#[cfg(test)]` submodules (`use super::*`); the unused-import lint does not see through an anonymous trait import.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use std::collections::BTreeSet;

use alloy::primitives::Address;

use crate::{
    instructions::InstructionLibrary,
    settings::{MachineConfig, Settings},
};

/// The lane a package's declared bridge requirement belongs to, taken from the manifest's `BridgeSection`, not parsed back out of a requirement's `check.args`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BridgeLane {
    pub bridge_id: u64,
    pub from_chain: u64,
    pub to_chain: u64,
    /// The lane's input token, when the manifest names one as an address.
    /// `None` means the lane cannot be identified; the requirement then fails closed and keeps blocking.
    pub token: Option<Address>,
}

impl BridgeLane {
    /// Whether a concrete order runs on this lane. Identity is `(input token, destination chain)`.
    /// The output token is not matched: it is the encoder's business (`isRouteRegistered`).
    pub fn matches(&self, bridge_id: u64, input_token: Address, dest_chain_id: u64) -> bool {
        self.bridge_id == bridge_id
            && self.to_chain == dest_chain_id
            && self.token == Some(input_token)
    }

    /// A lane whose identity the manifest did not supply — see `token`.
    pub fn is_identifiable(&self) -> bool {
        self.token.is_some()
    }

    pub fn label(&self) -> String {
        match self.token {
            Some(t) => format!("bridge{}:{t:?}->{}", self.bridge_id, self.to_chain),
            None => format!(
                "bridge{}:<unknown token>->{}",
                self.bridge_id, self.to_chain
            ),
        }
    }

    /// Human-readable description of the lane, for a refusal or a dormant note.
    pub fn describe(&self) -> String {
        let token = match self.token {
            Some(t) => format!("{t:?}"),
            None => "an unnamed token".to_string(),
        };
        format!(
            "{} lane {token} from chain {} to chain {}",
            crate::bridges::BridgeKind::describe_id(self.bridge_id as u16),
            self.from_chain,
            self.to_chain
        )
    }
}

/// The label prefix of a temporary [`Requirement::BridgeLanesUnverified`]
/// (the module's registry could not be read).
pub const BRIDGE_LANES_LABEL: &str = "bridge_lanes:";

/// The label prefix of a permanent [`Requirement::BridgeLanesUnverified`]
/// (the package's settings do not cover this module).
pub const BRIDGE_LANES_NOT_COVERED_LABEL: &str = "bridge_lanes_not_covered:";

/// Messages shown when a package's lanes for this module could not be established, temporary and permanent.
pub use crate::onboard::setup_batch::{BRIDGE_LANES_NOT_COVERED, BRIDGE_LANES_UNCHECKED};

#[derive(Debug, Clone, PartialEq)]
pub enum Requirement {
    /// Whether a module exists at the Safe's configured address. Code that is not one of this factory's modules gets its own outcome, distinct from no code.
    /// Carries no fields: the subject is `machines.<m>.module`.
    ModuleExists,
    RootMatches,
    OperatingMode {
        expected: Option<String>,
    },
    NotPaused,
    NotSuspended,
    AccountingCurrencySet,
    /// The Safe has a fallback handler, so it can receive receipt tokens.
    /// Safe-level and advisory: listed in `setup::ADVISORY_REQUIREMENTS`, never scored.
    FallbackHandlerSet,
    OperatorAuthorized {
        operator: Address,
    },
    GuardianAuthorized {
        guardian: Address,
        /// Where the address came from, so the batch summary can name its source (see `settings::GuardianSource`).
        /// Not part of the requirement's identity (see `label`).
        source: crate::settings::GuardianSource,
    },
    FeedRoute {
        token: Address,
    },
    SwapperTargets {
        adapter: String,
        swapper_id: u16,
    },
    /// The local half of a swapper: `[safes.<m>.swappers]` must map some quote adapter to an id whose on-chain targets are this router.
    /// Identity is the declared id, the property is the router: the module accepts any id whose targets match.
    SwapperMapping {
        swapper_id: u16,
        /// The router the declaring manifest names, when it names one (its
        /// `set` call's execution target). `None` ⇒ the router can only come
        /// from what the chain has registered under `swapper_id`.
        router: Option<Address>,
    },
    BridgeEncoder {
        bridge_id: u16,
    },
    BridgeRoute {
        bridge_id: u16,
        input_token: Address,
        dest_chain_id: u64,
        output_token: Address,
    },
    BridgeRecipient {
        /// Provenance only: which lane asked for this whitelisting. Not part of the identity, since two bridges to the same destination are one requirement.
        bridge_id: u16,
        dest_chain_id: u64,
        recipient: Address,
    },
    BridgeLossCap {
        bridge_id: u16,
    },
    /// One of the module's three module-level loss caps, which a fresh module ships at 0 bps (no loss tolerated, so everything reverts).
    /// Being a `Requirement` lets `verify_setup` see the gap and `plan_calls` plan the setter.
    PositionLossCap {
        kind: LossCapKind,
    },
    /// The module's wait between actions of the same kind. `chosen_seconds` is the recorded choice for this network;
    /// `None` means not chosen yet, and a batch then stops and asks (`setup::cooldowns`).
    ModuleCooldown {
        kind: crate::setup::cooldowns::CooldownKind,
        chosen_seconds: Option<u64>,
    },
    /// Cross-chain: the destination Safe exists with matching owners/threshold and has the module enabled.
    /// An undeployed destination answers with a call error that looks like an RPC flake, so it is reported `unverified`, never `missing`.
    DestSafeConsistent {
        dest_chain: String,
        dest_safe: Address,
        dest_module: Address,
    },
    /// `machines.<machine>.bridge_intents[].dest_chain` does not resolve via `chain::chain_id_for`.
    /// A pure config fact, so the probe reports it `missing` even with no RPC.
    BridgeIntentInvalid {
        bridge_id: u16,
        dest_chain: String,
    },
    /// An installed package declares bridge settings per module registry, and the set for this module could not be established.
    /// No lane of that package is derived; this stands in their place, always `unverified`.
    /// `temporary`: the module's registry could not be read. Otherwise the package's settings do not cover this module.
    BridgeLanesUnverified {
        package_id: String,
        reason: String,
        temporary: bool,
    },
    /// A runtime requirement declared by an installed package's manifest (`runtime_requirements[]` / `bridges[].requirements[]`).
    /// The check is a generic eth_call (`setup::dyn_call`); a `missing` renders the package-supplied `set` call verbatim as the fix.
    /// `bridge` carries the declaring bridge id when it came from a bridge section.
    Declared {
        package_id: String,
        index: usize,
        /// The lane that declared this, when a bridge section did, so the execute-time gate matches the lane rather than every lane sharing the bridgeId.
        lane: Option<BridgeLane>,
        req: crate::packages::RuntimeRequirement,
        /// The requirement's `setFeedRoute` target is one of the package's own vault addresses or position tokens
        /// (an instruction-valued share, not an oracle-priced underlying); a direct route risks double-counting.
        suspect_vault_share: bool,
    },
}

/// The three module-level loss caps as one closed set, so a planner cannot omit one.
/// They share a probe, a planner and a default; only the getter and setter differ.
/// cap would be a silent omission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LossCapKind {
    PositionIncrease,
    PositionDecrease,
    Swap,
}

impl LossCapKind {
    /// Every kind, so a planner iterating this cannot omit one.
    pub const ALL: [LossCapKind; 3] = [
        LossCapKind::PositionIncrease,
        LossCapKind::PositionDecrease,
        LossCapKind::Swap,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            LossCapKind::PositionIncrease => "position_increase",
            LossCapKind::PositionDecrease => "position_decrease",
            LossCapKind::Swap => "swap",
        }
    }

    pub fn setter(&self) -> &'static str {
        match self {
            LossCapKind::PositionIncrease => "setMaxPositionIncreaseLossBps(uint256)",
            LossCapKind::PositionDecrease => "setMaxPositionDecreaseLossBps(uint256)",
            LossCapKind::Swap => "setMaxSwapLossBps(uint256)",
        }
    }

    /// The value a fresh install sets this cap to: 50 bps (0.5%) for all three.
    /// A visible starting value shown in the batch summary before signing, not per-package policy.
    pub const DEFAULT_BPS: u64 = 50;
}

pub fn label(r: &Requirement) -> String {
    match r {
        Requirement::ModuleExists => "module_exists".into(),
        Requirement::RootMatches => "root_matches".into(),
        Requirement::OperatingMode { .. } => "operating_mode".into(),
        Requirement::NotPaused => "not_paused".into(),
        Requirement::NotSuspended => "not_suspended".into(),
        Requirement::AccountingCurrencySet => "accounting_currency".into(),
        Requirement::FallbackHandlerSet => "safe_fallback_handler".into(),
        Requirement::BridgeLanesUnverified {
            package_id,
            temporary: true,
            ..
        } => format!("{BRIDGE_LANES_LABEL}{package_id}"),
        Requirement::BridgeLanesUnverified { package_id, .. } => {
            format!("{BRIDGE_LANES_NOT_COVERED_LABEL}{package_id}")
        }
        Requirement::OperatorAuthorized { operator } => format!("operator_authorized:{operator:?}"),
        Requirement::GuardianAuthorized { guardian, .. } => {
            format!("guardian_authorized:{guardian:?}")
        }
        Requirement::FeedRoute { token } => format!("feed_route:{token:?}"),
        Requirement::SwapperTargets {
            adapter,
            swapper_id,
        } => format!("swapper_targets:{adapter}:{swapper_id}"),
        Requirement::SwapperMapping { swapper_id, .. } => format!("swapper_mapping:{swapper_id}"),
        Requirement::BridgeEncoder { bridge_id } => format!("bridge_encoder:{bridge_id}"),
        Requirement::BridgeRoute {
            bridge_id,
            input_token,
            dest_chain_id,
            output_token,
        } => format!("bridge_route:{bridge_id}:{input_token:?}->{dest_chain_id}:{output_token:?}"),
        Requirement::BridgeRecipient {
            bridge_id,
            dest_chain_id,
            recipient,
        } => format!("bridge_recipient:{bridge_id}:{dest_chain_id}:{recipient:?}"),
        Requirement::BridgeLossCap { bridge_id } => format!("bridge_loss_cap:{bridge_id}"),
        Requirement::PositionLossCap { kind } => format!("position_loss_cap:{}", kind.label()),
        Requirement::ModuleCooldown { kind, .. } => format!("module_cooldown:{}", kind.label()),
        Requirement::DestSafeConsistent { dest_chain, .. } => {
            format!("dest_safe_consistent:{dest_chain}")
        }
        Requirement::BridgeIntentInvalid {
            bridge_id,
            dest_chain,
        } => format!("bridge_intent_invalid:{bridge_id}:{dest_chain}"),
        // The lane is part of the identity: two lanes of one package on the same bridgeId declare the same requirement types at the same indices.
        Requirement::Declared {
            package_id,
            index,
            lane,
            req,
            ..
        } => match lane {
            Some(l) => format!(
                "declared:{package_id}:{}:{}:{index}",
                l.label(),
                req.req_type
            ),
            None => format!("declared:{package_id}:{}:{index}", req.req_type),
        },
    }
}

/// The token a declared requirement's `setFeedRoute` set-call targets.
pub fn feed_route_target(r: &crate::packages::RuntimeRequirement) -> Option<Address> {
    let set = r.set.as_ref()?;
    if !set.fn_sig.starts_with("setFeedRoute(") {
        return None;
    }
    set.args.first()?.parse().ok()
}

/// The (swapperId, router) a declared `swapper` requirement is about; decoding lives in `packages::SwapperArgs`.
pub fn declared_swapper(r: &crate::packages::RuntimeRequirement) -> Option<(u16, Option<Address>)> {
    let a = crate::packages::SwapperArgs::parse(r)?;
    Some((a.swapper_id, a.router()))
}

/// Whether the installed packages give this chain's Safe a swapper and at least two price-fed
/// tokens, from the manifests already on disk (no chain read): what makes a token swap worth
/// naming to the agent. Whether a given pair can run is still `get_swap_quote`'s `executable`.
pub fn swaps_declared(
    chain_id: u64,
    installed: &[crate::packages::registry::InstalledPackage],
) -> bool {
    let mut swapper = false;
    let mut fed = std::collections::BTreeSet::new();
    for pkg in installed {
        let Some(section) = pkg.manifest.chain_section(chain_id) else {
            continue;
        };
        for r in &section.runtime_requirements {
            swapper |= declared_swapper(r).is_some();
            if let Some(token) = feed_route_target(r) {
                fed.insert(token);
            }
        }
    }
    swapper && fed.len() >= 2
}

/// Declared requirements for a chain: every `runtime_requirements[]` entry of the chain section plus `bridges[].requirements[]` for bridges departing it. Pure, like `derive`.
///
/// `root_tokens` scopes feed routes to what the composed root needs (`Some(feed_required_tokens(..))`); `None` means do not scope.
/// Declared swap-asset routes and content-only chain sections are module-wide and always stay.
///
/// `registry` is this module's: lane requirements come only from the bridge sections [`crate::bridges::selection::select`] picks for it.
/// A package whose sections cannot be established adds one unverified requirement instead of any lane.
pub fn derive_declared(
    chain_id: u64,
    installed: &[crate::packages::registry::InstalledPackage],
    root_tokens: Option<&std::collections::BTreeSet<Address>>,
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<Requirement> {
    let mut reqs = Vec::new();
    // One local-mapping requirement per declared swapperId, deduped across packages.
    let mut swapper_ids: std::collections::BTreeMap<u16, Option<Address>> = Default::default();
    for pkg in installed {
        if let Some(section) = pkg.manifest.chain_section(chain_id) {
            // The package's own instruction-valued tokens; a declared feed_route targeting one is a suspect requirement.
            let own_shares: std::collections::BTreeSet<Address> = section
                .positions
                .iter()
                .flat_map(|p| {
                    p.position_tokens
                        .iter()
                        .filter_map(|t| t.parse::<Address>().ok())
                        .chain(
                            p.vars
                                .get("vault_address")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse::<Address>().ok()),
                        )
                })
                .collect();
            // The installed, verified Starter feeds package declares module swap infrastructure, so its assets need not appear in an instruction leaf.
            // Applies only to that package identity; other packages use root scoping.
            let starter_swap_routes = pkg.package_id == crate::onboard::corridor::STARTER_KIT
                && pkg.manifest.package_id == crate::onboard::corridor::STARTER_KIT
                && pkg.manifest.metadata.strategy_type.as_deref() == Some("feeds")
                && section
                    .runtime_requirements
                    .iter()
                    .any(|r| declared_swapper(r).is_some());
            let content_only =
                section.positions.is_empty() && pkg.package_id == pkg.manifest.package_id;
            for (index, r) in section.runtime_requirements.iter().enumerate() {
                // Scope: a feed route for a token the root never touches is
                // not this Safe's requirement. Non-feed requirements (swapper
                // targets, bridge config) are module-wide and stay.
                if let (Some(want), Some(token)) = (root_tokens, feed_route_target(r))
                    && !want.contains(&token)
                    && !starter_swap_routes
                    && !content_only
                {
                    continue;
                }
                if let Some((id, router)) = declared_swapper(r) {
                    // A router from the manifest wins over none; otherwise first
                    // declaration holds. Never overwrite Some with None.
                    let slot = swapper_ids.entry(id).or_insert(router);
                    if slot.is_none() {
                        *slot = router;
                    }
                }
                let suspect_vault_share =
                    feed_route_target(r).is_some_and(|t| own_shares.contains(&t));
                reqs.push(Requirement::Declared {
                    package_id: pkg.package_id.clone(),
                    index,
                    lane: None,
                    req: r.clone(),
                    suspect_vault_share,
                });
            }
        }
        let sections = crate::bridges::selection::select(&pkg.manifest, registry);
        if let Some(reason) = sections.unverified()
            && crate::bridges::selection::declares_lane_from(&pkg.manifest, chain_id)
        {
            reqs.push(Requirement::BridgeLanesUnverified {
                package_id: pkg.package_id.clone(),
                reason: reason.to_string(),
                temporary: sections.temporary(),
            });
        }
        for b in sections.bridges.iter().filter(|b| b.from_chain == chain_id) {
            // Carry the declared lane so the gate can match on it.
            let lane = BridgeLane {
                bridge_id: b.bridge_id,
                from_chain: b.from_chain,
                to_chain: b.to_chain,
                token: b.token.as_deref().and_then(|t| t.parse().ok()),
            };
            for (index, r) in b.requirements.iter().enumerate() {
                reqs.push(Requirement::Declared {
                    package_id: pkg.package_id.clone(),
                    index,
                    lane: Some(lane.clone()),
                    req: r.clone(),
                    suspect_vault_share: false,
                });
            }
        }
    }
    reqs.extend(
        swapper_ids
            .into_iter()
            .map(|(swapper_id, router)| Requirement::SwapperMapping { swapper_id, router }),
    );
    reqs
}

/// The tokens this Safe is configured for, used as the scope predicate: what the root prices now plus what every installed package declares it needs.
/// Onboarding, finalize and `compose_root` all scope their declared feed routes through this one function.
pub fn intended_tokens(
    root_tokens: BTreeSet<Address>,
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> BTreeSet<Address> {
    let mut out = root_tokens;
    for pkg in installed {
        if let Some(section) = pkg.manifest.chain_section(chain_id) {
            out.extend(
                section
                    .runtime_requirements
                    .iter()
                    .filter_map(feed_route_target),
            );
        }
        for b in crate::bridges::selection::select(&pkg.manifest, registry)
            .bridges
            .iter()
            .filter(|b| b.from_chain == chain_id)
        {
            out.extend(b.requirements.iter().filter_map(feed_route_target));
        }
    }
    out
}

/// Why a requirement is not this Safe's to satisfy, if it is not.
/// The batch and the readiness verdict must answer this the same way: deliberately excluded is not the same as missing.
pub fn out_of_scope_reason(req: &Requirement, intended: &BTreeSet<Address>) -> Option<String> {
    let Requirement::Declared { req: declared, .. } = req else {
        return None;
    };
    let token = feed_route_target(declared)?;
    if intended.contains(&token) {
        return None;
    }
    Some(format!(
        "declares a feed route for {token:?}, which neither the composed root nor any installed \
         package needs on this Safe — reported, but NOT counted against readiness, because this \
         Safe is not being configured for it"
    ))
}

/// The installed packages that have positions on `chain_id` but none in the loaded root (`rooted_ids`, from `rooted_position_ids`), so they still wait for `compose_root`.
/// A package with no positions on the chain has no leaves by design and is never waiting.
pub fn packages_awaiting_compose(
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    rooted_ids: &BTreeSet<String>,
) -> BTreeSet<String> {
    installed
        .iter()
        .filter(|pkg| {
            pkg.manifest.chain_section(chain_id).is_some_and(|section| {
                !section.positions.is_empty()
                    && !section
                        .positions
                        .iter()
                        .any(|p| rooted_ids.contains(&p.position_id))
            })
        })
        .map(|pkg| pkg.package_id.clone())
        .collect()
}

/// Why a declared feed route is not counted against readiness yet: the only reason it is wanted is a package installed but not in the root.
/// A route the composed root prices (`root_tokens`) always counts.
pub fn awaiting_compose_reason(
    req: &Requirement,
    root_tokens: &BTreeSet<Address>,
    awaiting: &BTreeSet<String>,
) -> Option<String> {
    let Requirement::Declared {
        package_id,
        req: declared,
        ..
    } = req
    else {
        return None;
    };
    let token = feed_route_target(declared)?;
    if root_tokens.contains(&token) || !awaiting.contains(package_id) {
        return None;
    }
    Some(format!(
        "declared by {package_id}, which is installed but not in the active root yet — pending,          not missing: compose_root puts the package in the root and the owner's root update then          sets this route for {token:?}. Not counted against readiness until then"
    ))
}

/// The tokens whose declared feed route the last `verify_setup` found unsatisfied (`unsatisfied`, the verdict's requirement labels), each with the packages that declare it.
/// Read through the same derivation `verify_setup` labels its checks with.
pub fn unsatisfied_declared_feed_routes(
    unsatisfied: &[String],
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> std::collections::BTreeMap<Address, BTreeSet<String>> {
    let wanted: BTreeSet<&str> = unsatisfied.iter().map(String::as_str).collect();
    let mut out: std::collections::BTreeMap<Address, BTreeSet<String>> = Default::default();
    for r in derive_declared(chain_id, installed, None, registry) {
        let Requirement::Declared {
            package_id,
            req: declared,
            ..
        } = &r
        else {
            continue;
        };
        let Some(token) = feed_route_target(declared) else {
            continue;
        };
        if wanted.contains(label(&r).as_str()) {
            out.entry(token).or_default().insert(package_id.clone());
        }
    }
    out
}

/// Recipient requirements derived from the lanes a package declares: the configured lane recipient, else a configured destination Safe, else the source Safe.
/// Lanes already covered by `bridge_intents` (via `derive`) are skipped.
pub fn derive_bridge_recipients(
    cfg: &MachineConfig,
    settings: &Settings,
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    already: &[Requirement],
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<Requirement> {
    let covered: BTreeSet<(u64, Address)> = already
        .iter()
        .filter_map(|r| match r {
            Requirement::BridgeRecipient {
                dest_chain_id,
                recipient,
                ..
            } => Some((*dest_chain_id, *recipient)),
            _ => None,
        })
        .collect();

    let mut out = Vec::new();
    // Keyed without the bridge id: `isWhitelistedRecipient(destChain, addr)` takes no bridge, so one whitelisting serves every bridge to that destination.
    let mut seen: BTreeSet<(u64, Address)> = BTreeSet::new();
    for pkg in installed {
        for b in crate::bridges::selection::select(&pkg.manifest, registry)
            .bridges
            .iter()
            .filter(|b| b.from_chain == chain_id)
        {
            let Ok(bridge_id) = u16::try_from(b.bridge_id) else {
                continue;
            };
            let recipient = crate::bridges::configured_recipient(
                settings,
                cfg,
                bridge_id,
                b.token.as_deref().and_then(|token| token.parse().ok()),
                b.to_chain,
            );
            if covered.contains(&(b.to_chain, recipient)) || !seen.insert((b.to_chain, recipient)) {
                continue;
            }
            out.push(Requirement::BridgeRecipient {
                bridge_id,
                dest_chain_id: b.to_chain,
                recipient,
            });
        }
    }
    out
}

/// Drop inferred feed-route requirements that a package declares, so one token gets one verdict, the declaration's.
/// Call only where declared requirements have been derived; in a package-blind path every route looks undeclared.
pub fn drop_inferred_routes_that_are_declared(reqs: &mut Vec<Requirement>) {
    let declared: BTreeSet<Address> = reqs
        .iter()
        .filter_map(|r| match r {
            Requirement::Declared { req, .. } => feed_route_target(req),
            _ => None,
        })
        .collect();
    reqs.retain(|r| !matches!(r, Requirement::FeedRoute { token } if declared.contains(token)));
}

/// Inferred feed routes that no installed package declares, attributed to the package that governs positions in that token when there is one (a manifest gap).
/// Otherwise such routes are legitimate and load-bearing: they are reported, not proposed. On-chain facts come from the `feed_route:<token>` check.
pub fn package_quality_warnings(
    inferred: &[Requirement],
    declared: &[Requirement],
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    lib: &InstructionLibrary,
) -> Vec<String> {
    if installed.is_empty() {
        return Vec::new();
    }
    // Tokens each package's positions touch (vars + positionTokens), so a
    // feed-route gap can be attributed to the package that needs it.
    let mut pkg_tokens: Vec<(String, BTreeSet<String>)> = Vec::new();
    for pkg in installed {
        let Some(section) = pkg.manifest.chain_section(chain_id) else {
            continue;
        };
        let mut tokens: BTreeSet<String> = BTreeSet::new();
        for pos in &section.positions {
            for t in &pos.position_tokens {
                tokens.insert(t.to_ascii_lowercase());
            }
            for v in pos.vars.values() {
                if let Some(s) = v.as_str()
                    && s.starts_with("0x")
                    && s.len() == 42
                {
                    tokens.insert(s.to_ascii_lowercase());
                }
            }
        }
        if !tokens.is_empty() {
            pkg_tokens.push((pkg.package_id.clone(), tokens));
        }
    }
    let declared_mentions = |needle: &str| -> bool {
        declared.iter().any(|d| match d {
            Requirement::Declared { req, .. } => {
                req.check
                    .args
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(needle))
                    || req
                        .set
                        .as_ref()
                        .is_some_and(|s| s.args.iter().any(|a| a.eq_ignore_ascii_case(needle)))
            }
            _ => false,
        })
    };
    // Which root actions price through this token.
    let dependents = |token: &Address| -> Vec<String> {
        let mut names: Vec<String> = lib
            .iter()
            .filter(|a| a.instruction.affected_tokens.contains(token))
            .map(|a| a.qualified_name.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    };

    let mut warnings = Vec::new();
    for r in inferred {
        let Requirement::FeedRoute { token } = r else {
            continue;
        };
        let hex = format!("{token:?}").to_ascii_lowercase();
        if declared_mentions(&hex) {
            continue;
        }
        let needed_by = dependents(token);
        let why = if needed_by.is_empty() {
            // The requirement came from the root, so something needs it even when the action lookup is empty.
            "the composed root requires it".to_string()
        } else {
            format!(
                "the composed root prices {} through it",
                needed_by.join(", ")
            )
        };
        // A package governs positions in this token but declared no route:
        // that part IS a manifest gap, and the curator is the one who can fix
        // it. Everything else here is reported, not requested.
        let gap: Vec<&str> = pkg_tokens
            .iter()
            .filter(|(_, tokens)| tokens.contains(&hex))
            .map(|(pkg_id, _)| pkg_id.as_str())
            .collect();
        let attribution = if gap.is_empty() {
            "no installed package declares it".to_string()
        } else {
            format!(
                "no installed package declares it, though {} governs positions in this token — a manifest gap worth reporting to the curator",
                gap.join(", ")
            )
        };
        warnings.push(format!(
            "feed route for {token}: {why}, and {attribution}. Orbit REPORTS this route and \
             proposes no change to it — an undeclared route is not stale config, and its \
             aggregator and staleness tolerance belong to whoever governs the position, the same \
             way oracle choice belongs to the curator. The `feed_route:{token:?}` check carries \
             what the module currently holds."
        ));
    }
    warnings
}

pub fn derive(
    _machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    settings: &Settings,
    operator: Option<Address>,
) -> Vec<Requirement> {
    let mut reqs = vec![
        // First and unconditional: with no module, this one check explains all the others, so it must be derivable before any chain read.
        Requirement::ModuleExists,
        Requirement::RootMatches,
        Requirement::OperatingMode {
            expected: cfg.expected_operating_mode.clone(),
        },
        Requirement::NotPaused,
        Requirement::NotSuspended,
        Requirement::AccountingCurrencySet,
    ];
    // Safe health: only a configured Safe has a slot to read.
    if cfg.safe != Address::ZERO {
        reqs.push(Requirement::FallbackHandlerSet);
    }
    // The three module-level loss caps, unconditional: a fresh module ships all three at 0 bps. Derived from `LossCapKind::ALL` so none can be omitted.
    reqs.extend(
        LossCapKind::ALL
            .into_iter()
            .map(|kind| Requirement::PositionLossCap { kind }),
    );
    // The module waits, with the recorded choice when there is one.
    let chosen_seconds = crate::setup::cooldowns::chosen_seconds(&settings.state_dir(), &cfg.chain);
    reqs.extend(
        crate::setup::cooldowns::CooldownKind::ALL
            .into_iter()
            .map(|kind| Requirement::ModuleCooldown {
                kind,
                chosen_seconds,
            }),
    );
    if let Some(op) = cfg.read_operator(operator) {
        reqs.push(Requirement::OperatorAuthorized { operator: op });
    }
    // Resolved through the shared resolver, not from config alone.
    if let Some(g) = crate::settings::guardian_address_for(cfg, &settings.state_dir()) {
        reqs.push(Requirement::GuardianAuthorized {
            guardian: g.address,
            source: g.source,
        });
    }
    // Direct feed routes only for the affected/underlying tokens the rootfile prices directly.
    // Instruction-valued position tokens are exempt (valued through their accounting instruction).
    // Package-declared feed_route requirements arrive via `derive_declared`.
    reqs.extend(
        crate::instructions::feed_required_tokens(lib.iter())
            .into_iter()
            .map(|token| Requirement::FeedRoute { token }),
    );

    for (adapter, id) in &cfg.swappers {
        reqs.push(Requirement::SwapperTargets {
            adapter: adapter.clone(),
            swapper_id: *id,
        });
    }

    for bi in &cfg.bridge_intents {
        let Some(dest_chain_id) = crate::chain::chain_id_for(&bi.dest_chain) else {
            // Unresolvable chain name: a pure config fact, surfaced as `missing` rather than dropping the lane.
            reqs.push(Requirement::BridgeIntentInvalid {
                bridge_id: bi.bridge_id,
                dest_chain: bi.dest_chain.clone(),
            });
            continue;
        };
        // Recipient: explicit > Safe of a machine on the dest chain > own Safe.
        let recipient = bi.recipient.unwrap_or_else(|| {
            crate::bridges::configured_recipient(
                settings,
                cfg,
                bi.bridge_id,
                Some(bi.input_token),
                dest_chain_id,
            )
        });
        // An explicitly chosen external address is not the configured Safe.
        let dest_machine = settings.machines.values().find(|m| {
            crate::chain::chain_id_for(&m.chain) == Some(dest_chain_id)
                && m.safe == recipient
                && !m.safe.is_zero()
        });
        reqs.push(Requirement::BridgeEncoder {
            bridge_id: bi.bridge_id,
        });
        reqs.push(Requirement::BridgeRoute {
            bridge_id: bi.bridge_id,
            input_token: bi.input_token,
            dest_chain_id,
            output_token: bi.output_token,
        });
        reqs.push(Requirement::BridgeRecipient {
            bridge_id: bi.bridge_id,
            dest_chain_id,
            recipient,
        });
        reqs.push(Requirement::BridgeLossCap {
            bridge_id: bi.bridge_id,
        });
        if let Some(dm) = dest_machine {
            reqs.push(Requirement::DestSafeConsistent {
                dest_chain: bi.dest_chain.clone(),
                dest_safe: recipient,
                dest_module: dm.module,
            });
        }
    }
    reqs
}

/// Test-only fixtures shared between `requirements.rs` and `probe.rs` tests.
#[cfg(test)]
pub(crate) mod tests_support {
    // write-only call site below; unused in the read-only build.
    #[allow(unused_imports)]
    use crate::chain::ProvidersExt as _;
    use crate::{
        instructions::InstructionLibrary,
        settings::{RootfileSource, Settings},
    };

    pub async fn base_lib() -> InstructionLibrary {
        let p = format!(
            "{}/tests/fixtures/base_rootfile.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        InstructionLibrary::load(&RootfileSource::Local(p.into()))
            .await
            .unwrap()
    }

    /// `bridge = true` appends a `[[safes.demo.bridge_intents]]` block.
    /// RPC endpoints are the dead `127.0.0.1:1` address; tests using it are pure or exercise the RPC-failure path.
    pub fn demo_settings(bridge: bool) -> Settings {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
mainnet = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[safes.demo.swappers]
kyber = 1
{bridge_block}
"#,
            root = env!("CARGO_MANIFEST_DIR"),
            bridge_block = if bridge {
                r#"[[safes.demo.bridge_intents]]
bridge_id = 1
dest_chain = "mainnet"
input_token = "0x4200000000000000000000000000000000000006"
output_token = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2""#
            } else {
                ""
            },
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    /// The scope of a package as published (its top-level bridge sections), for tests that name no module.
    pub fn published_scope() -> crate::bridges::selection::BridgeScope {
        crate::bridges::selection::BridgeScope::Published
    }

    /// Bridge intents on plus a dead RPC, for probe.rs's reliability test.
    pub fn demo_settings_dead_rpc() -> Settings {
        demo_settings(true)
    }

    /// A fully-formed but otherwise idle `PipelineCtx` for offline preflight tests, with the global mandate document at a temp path so tests never write to the real state directory.
    #[cfg(feature = "write")]
    pub async fn offline_pipeline_ctx_with_global(
        settings: &Settings,
        global_path: std::path::PathBuf,
    ) -> crate::pipeline::PipelineCtx {
        let mut ctx = offline_pipeline_ctx(settings).await;
        ctx.mandates = std::sync::Arc::new(crate::policy::MandateRegistry::with_global_path(
            settings,
            global_path,
        ));
        ctx
    }

    #[cfg(feature = "write")]
    pub async fn offline_pipeline_ctx(settings: &Settings) -> crate::pipeline::PipelineCtx {
        let providers = crate::chain::Providers::from_settings(settings)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap().keep();
        crate::pipeline::PipelineCtx {
            setup_cache: std::sync::Arc::new(crate::setup::cache::VerificationCache::new()),
            send_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            send_gate: crate::writes::send_gate::SendGate::at(dir.join("send.lock")),
            orbit_hook: std::sync::Arc::new(crate::orbit_hook::OrbitHook::default()),
            settings: settings.clone(),
            providers,
            libraries: std::sync::Arc::new(std::collections::BTreeMap::new()),
            indexer: std::sync::Arc::new(std::sync::Mutex::new(
                crate::indexer::IndexerStore::open(&dir.join("index.sqlite3")).unwrap(),
            )),
            rehearsal: crate::pipeline::RehearsalLedger::lazy(dir.join("rehearsals.sqlite3")),
            wallet: None,
            operator: None,
            receipts: std::sync::Arc::new(crate::writes::SimReceiptStore::new(
                settings.mcp.sim_receipt_ttl_blocks,
            )),
            forks: std::sync::Arc::new(crate::writes::ForkManager::new()),
            audit: std::sync::Arc::new(
                crate::safety::audit_log::AuditLog::open(&dir.join("audit.jsonl")).unwrap(),
            ),
            tenderly: None,
            mandates: std::sync::Arc::new(crate::policy::MandateRegistry::new(settings)),
            staleness: std::sync::Arc::new(crate::policy::FileStaleness { path: None }),
            feed: crate::feed::FeedCache::new(),
            provenance: std::sync::Arc::default(),
            severity: std::sync::Arc::new(crate::policy::StaticSeverity::from_env(true)),
            quotes: std::sync::Arc::new(crate::quotes::QuoteStore::new(settings.mcp.quote_ttl_s)),
            adapters: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::Address;
    use tests_support::{base_lib, demo_settings};

    /// A configured Safe gets the fallback-handler check; the zero-address placeholder does not.
    #[tokio::test]
    async fn a_configured_safe_gets_the_fallback_handler_check_and_a_placeholder_does_not() {
        let lib = base_lib().await;
        let s = demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let labels: Vec<String> = derive("demo", &cfg, &lib, &s, None)
            .iter()
            .map(label)
            .collect();
        assert!(
            labels.contains(&"safe_fallback_handler".to_string()),
            "{labels:?}"
        );
        let mut zero = cfg.clone();
        zero.safe = Address::ZERO;
        let labels: Vec<String> = derive("demo", &zero, &lib, &s, None)
            .iter()
            .map(label)
            .collect();
        assert!(!labels.contains(&"safe_fallback_handler".to_string()));
    }

    #[tokio::test]
    async fn derives_base_requirements_from_rootfile() {
        let lib = base_lib().await;
        let s = demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let op: Address = "0x28C6c06298d514Db089934071355E5743bf21d60"
            .parse()
            .unwrap();
        let reqs = derive("demo", &cfg, &lib, &s, Some(op));
        let labels: Vec<String> = reqs.iter().map(label).collect();
        // The module-existence requirement is derived first; a requirement that is never constructed leaves no trace, so the derivation is asserted.
        assert_eq!(
            labels.first().map(String::as_str),
            Some("module_exists"),
            "everything below presupposes a module, so its check must be derived and must come \
             first: {labels:?}"
        );
        assert!(labels.contains(&"root_matches".to_string()));
        assert!(labels.contains(&"not_paused".to_string()));
        assert!(labels.contains(&"not_suspended".to_string()));
        assert!(labels.contains(&"operating_mode".to_string()));
        assert!(labels.contains(&"accounting_currency".to_string()));
        assert!(labels.iter().any(|l| l.starts_with("operator_authorized")));
        assert!(labels.iter().any(|l| l.starts_with("guardian_authorized")));
        // base_rootfile affected tokens: WETH 0x4200…0006, USDC 0x8335…2913.
        // (The vault receipt position_tokens are exempt by inference — see
        // position_tokens_never_infer_feed_route_requirements.)
        assert!(
            labels.contains(&"feed_route:0x4200000000000000000000000000000000000006".to_string())
        );
        assert!(
            labels.contains(&"feed_route:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string())
        );
        assert!(labels.contains(&"swapper_targets:kyber:1".to_string()));
        // no bridge intents → no bridge requirements
        assert!(!labels.iter().any(|l| l.starts_with("bridge_")));
    }

    /// `derive()` must never require a direct feed route for an instruction-valued position token.
    /// base_rootfile's two vault positions: WETH/USDC are the affected underlyings, 0xfefe…/0xbeef… the receipt tokens.
    #[tokio::test]
    async fn position_tokens_never_infer_feed_route_requirements() {
        let lib = base_lib().await;
        let s = demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let reqs = derive("demo", &cfg, &lib, &s, None);
        let labels: Vec<String> = reqs.iter().map(label).collect();
        assert!(
            labels.contains(&"feed_route:0x4200000000000000000000000000000000000006".to_string()),
            "{labels:?}"
        );
        assert!(
            labels.contains(&"feed_route:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string()),
            "{labels:?}"
        );
        for receipt in [
            "feed_route:0xfefec33668e22677c4762d0853d56245a800ff08",
            "feed_route:0xbeeff7ae5e00aae3db302e4b0d8c883810a58100",
        ] {
            assert!(
                !labels.contains(&receipt.to_string()),
                "position token must not infer a direct feed route: {receipt} in {labels:?}"
            );
        }
    }

    #[tokio::test]
    async fn derives_bridge_requirements_from_intent() {
        let lib = base_lib().await;
        let s = demo_settings(true);
        let cfg = s.machines["demo"].clone();
        let reqs = derive("demo", &cfg, &lib, &s, None);
        let labels: Vec<String> = reqs.iter().map(label).collect();
        assert!(labels.contains(&"bridge_encoder:1".to_string()));
        assert!(labels.iter().any(|l| l.starts_with("bridge_route:1:")));
        assert!(
            labels.iter().any(|l| l.starts_with("bridge_recipient:1:")),
            "{labels:?}"
        );
        assert!(labels.contains(&"bridge_loss_cap:1".to_string()));
        // recipient defaulted to this machine's safe (no mainnet machine configured)
        let rec = reqs
            .iter()
            .find_map(|r| match r {
                Requirement::BridgeRecipient { recipient, .. } => Some(*recipient),
                _ => None,
            })
            .unwrap();
        assert_eq!(rec, cfg.safe);
    }

    /// A leftover `odos = N` line never becomes a setup requirement. Goes through the `config` loader and the real derivation.
    #[tokio::test]
    async fn a_retired_adapter_creates_no_setup_requirement() {
        let lib = base_lib().await;
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[safes.demo.swappers]
odos = 1
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let s: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let cfg = s.machines["demo"].clone();
        let labels: Vec<String> = derive("demo", &cfg, &lib, &s, None)
            .iter()
            .map(label)
            .collect();
        assert!(!labels.is_empty(), "the derivation produced nothing at all");
        assert!(
            !labels.iter().any(|l| l.starts_with("swapper_targets:")),
            "{labels:?}"
        );
    }

    /// An unresolvable `dest_chain` surfaces as `bridge_intent_invalid` and contributes none of the on-chain bridge requirements for that lane.
    #[tokio::test]
    async fn unresolvable_dest_chain_yields_bridge_intent_invalid_only() {
        use crate::setup::{CheckStatus, Fixer};

        let lib = base_lib().await;
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[safes.demo.swappers]
kyber = 1
[[safes.demo.bridge_intents]]
bridge_id = 1
dest_chain = "not-a-chain"
input_token = "0x4200000000000000000000000000000000000006"
output_token = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let s: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let cfg = s.machines["demo"].clone();
        let reqs = derive("demo", &cfg, &lib, &s, None);
        let labels: Vec<String> = reqs.iter().map(label).collect();
        assert!(
            labels.contains(&"bridge_intent_invalid:1:not-a-chain".to_string()),
            "{labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.starts_with("bridge_encoder:")),
            "{labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.starts_with("bridge_route:")),
            "{labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.starts_with("bridge_recipient:")),
            "{labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.starts_with("bridge_loss_cap:")),
            "{labels:?}"
        );
        assert!(
            !labels
                .iter()
                .any(|l| l.starts_with("dest_safe_consistent:")),
            "{labels:?}"
        );

        // Probe side: a pure config fact, reported `missing` unconditionally, even with the RPC dead, never `unverified`.
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();
        let checks =
            crate::setup::probe::run_checks(&providers, &s, "demo", &cfg, &lib, &reqs).await;
        let c = checks
            .iter()
            .find(|c| c.requirement == "bridge_intent_invalid:1:not-a-chain")
            .expect("check present");
        assert_eq!(c.status, CheckStatus::Missing);
        let fix = c.fix.as_ref().expect("fix present");
        assert_eq!(fix.owner, Fixer::SafeOwner);
        assert_eq!(fix.where_, "config.toml");
    }

    // ── Package-declared requirements ───────────────────────────────────────

    /// Against the shipped bytes rather than a hand-built fixture: the starter kit's declared swapper produces exactly one local-mapping requirement per chain, carrying the signed router.
    #[test]
    fn the_shipped_manifest_yields_one_local_mapping_requirement_per_chain() {
        const SHIPPED: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/dialectic-starter-kit-0.7.1.manifest.json"
        ));
        let v: serde_json::Value = serde_json::from_str(SHIPPED).unwrap();
        let manifest = crate::packages::verify_manifest(&v).expect("shipped manifest verifies");
        let installed = crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        };
        for chain_id in [1u64, 8453] {
            let reqs = derive_declared(
                chain_id,
                std::slice::from_ref(&installed),
                None,
                &crate::bridges::selection::BridgeScope::Published,
            );
            let mappings: Vec<&Requirement> = reqs
                .iter()
                .filter(|r| matches!(r, Requirement::SwapperMapping { .. }))
                .collect();
            println!("chain {chain_id}: {mappings:?}");
            assert_eq!(mappings.len(), 1, "one declared swapper, one config line");
            assert_eq!(
                mappings[0],
                &Requirement::SwapperMapping {
                    swapper_id: 1,
                    router: Some(crate::chain::swappers::KYBER_ROUTER),
                },
                "the id and the router both come from the signed manifest"
            );
            assert_eq!(label(mappings[0]), "swapper_mapping:1");
        }
    }

    /// The parser reads the manifest's own shape, and refuses to invent an id.
    #[test]
    fn declared_swapper_parses_what_the_curator_wrote() {
        let r: crate::packages::RuntimeRequirement = serde_json::from_value(serde_json::json!({
            "type": "swapper", "who": "safe_owner",
            "check": { "fn": "getSwapperTargets(uint16)", "args": ["1"], "expect": "nonzero" },
            "set": { "fn": "setSwapperTargets(uint16,address,address)",
                     "args": ["1", "0x6131b5fae19ea4f9d964eac0408e4408b66337b5",
                              "0x6131b5fae19ea4f9d964eac0408e4408b66337b5"] },
        }))
        .unwrap();
        assert_eq!(
            declared_swapper(&r),
            Some((1, Some(crate::chain::swappers::KYBER_ROUTER)))
        );

        // Typed by shape alone (no `type`) — both doors, like is_feed_route.
        let mut untyped = r.clone();
        untyped.req_type = "something_else".into();
        assert_eq!(declared_swapper(&untyped).map(|(id, _)| id), Some(1));

        // No `set` ⇒ the id still yields a requirement; the router comes from the chain.
        let mut no_set = r.clone();
        no_set.set = None;
        assert_eq!(declared_swapper(&no_set), Some((1, None)));

        // A feed route is not a swapper.
        let feed: crate::packages::RuntimeRequirement = serde_json::from_value(serde_json::json!({
            "type": "feed_route", "who": "safe_owner",
            "check": { "fn": "isFeedRouteRegistered(address)",
                       "args": ["0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"], "expect": "true" },
        }))
        .unwrap();
        assert_eq!(declared_swapper(&feed), None);
    }

    fn installed_pkg(v: &serde_json::Value) -> crate::packages::registry::InstalledPackage {
        // Parse without signature verification (tested in packages::); give it
        // an empty sig so the required field deserializes.
        let mut v = v.clone();
        v["verification"]["manifest_sig"] = serde_json::json!("");
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        }
    }

    /// Bench S2 item 5: a swapper and two price-fed tokens, from the installed manifests alone,
    /// make swaps worth naming in list_actions; a swapper alone, or another chain, does not.
    #[test]
    fn swaps_are_declared_by_a_swapper_and_two_fed_tokens() {
        let mut pkg = installed_pkg(&crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            None,
        ));
        let req = |v: serde_json::Value| -> crate::packages::RuntimeRequirement {
            serde_json::from_value(v).unwrap()
        };
        let swapper = req(serde_json::json!({
            "type": "swapper", "who": "safe_owner",
            "check": { "fn": "getSwapperTargets(uint16)", "args": ["1"], "expect": "nonzero" },
        }));
        let feed = |token: &str| {
            req(serde_json::json!({
                "type": "feed_route", "who": "safe_owner",
                "check": { "fn": "isFeedRouteRegistered(address)", "args": [token], "expect": "true" },
                "set": { "fn": "setFeedRoute(address,address)", "args": [token, token] },
            }))
        };
        let section = pkg.manifest.chains.get_mut("8453").unwrap();
        section.runtime_requirements = vec![swapper.clone()];
        assert!(
            !swaps_declared(8453, std::slice::from_ref(&pkg)),
            "no fed tokens"
        );
        let section = pkg.manifest.chains.get_mut("8453").unwrap();
        section.runtime_requirements = vec![
            swapper,
            feed("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"),
            feed("0x4200000000000000000000000000000000000006"),
        ];
        assert!(swaps_declared(8453, std::slice::from_ref(&pkg)));
        assert!(
            !swaps_declared(1, std::slice::from_ref(&pkg)),
            "another chain"
        );
        let section = pkg.manifest.chains.get_mut("8453").unwrap();
        section.runtime_requirements.remove(0);
        assert!(
            !swaps_declared(8453, std::slice::from_ref(&pkg)),
            "no swapper"
        );
    }

    /// A package installed with no position in the root has its declared routes marked pending, not counted;
    /// a route the root prices, and a package with no positions by design, still count.
    #[test]
    fn routes_of_a_package_not_in_the_root_yet_are_pending_not_missing() {
        let pkg = installed_pkg(&crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            None,
        ));
        let section = pkg.manifest.chain_section(8453).unwrap();
        let first_position = section.positions[0].position_id.clone();
        let installed = std::slice::from_ref(&pkg);

        let awaiting = packages_awaiting_compose(installed, 8453, &BTreeSet::new());
        assert_eq!(
            awaiting,
            BTreeSet::from(["dialectic/usd-yield".to_string()])
        );
        assert!(
            packages_awaiting_compose(installed, 8453, &BTreeSet::from([first_position]))
                .is_empty()
        );
        // Not on this chain: nothing to wait for here.
        assert!(packages_awaiting_compose(installed, 1, &BTreeSet::new()).is_empty());
        let mut content_only = pkg.clone();
        content_only
            .manifest
            .chains
            .get_mut("8453")
            .unwrap()
            .positions
            .clear();
        assert!(
            packages_awaiting_compose(std::slice::from_ref(&content_only), 8453, &BTreeSet::new())
                .is_empty()
        );

        let routes: Vec<Requirement> = derive_declared(
            8453,
            installed,
            None,
            &crate::bridges::selection::BridgeScope::Published,
        )
        .into_iter()
        .filter(
            |r| matches!(r, Requirement::Declared { req, .. } if feed_route_target(req).is_some()),
        )
        .collect();
        assert!(!routes.is_empty());
        for r in &routes {
            let Requirement::Declared { req, .. } = r else {
                unreachable!()
            };
            let token = feed_route_target(req).unwrap();
            let why = awaiting_compose_reason(r, &BTreeSet::new(), &awaiting).unwrap();
            assert!(why.contains("dialectic/usd-yield"), "{why}");
            assert!(why.contains("not in the active root yet"), "{why}");
            assert!(why.contains("compose_root"), "{why}");
            assert_eq!(
                awaiting_compose_reason(r, &BTreeSet::from([token]), &awaiting),
                None
            );
            assert_eq!(
                awaiting_compose_reason(r, &BTreeSet::new(), &BTreeSet::new()),
                None
            );
        }
        assert_eq!(
            awaiting_compose_reason(&Requirement::NotPaused, &BTreeSet::new(), &awaiting),
            None
        );
    }

    /// The last verdict's unsatisfied labels map back to the tokens whose declared route is not set, with their packages.
    #[test]
    fn unsatisfied_declared_routes_name_their_tokens_and_packages() {
        let pkg = installed_pkg(&crate::packages::test_support::demo_manifest(
            "dialectic/tokenized-stocks",
            None,
        ));
        let installed = std::slice::from_ref(&pkg);
        let routes: Vec<(String, Address)> = derive_declared(
            8453,
            installed,
            None,
            &crate::bridges::selection::BridgeScope::Published,
        )
        .iter()
        .filter_map(|r| match r {
            Requirement::Declared { req, .. } => feed_route_target(req).map(|t| (label(r), t)),
            _ => None,
        })
        .collect();
        let (first_label, first_token) = routes.first().cloned().unwrap();
        let found = unsatisfied_declared_feed_routes(
            &[first_label, "not_paused".to_string()],
            installed,
            8453,
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[&first_token],
            BTreeSet::from(["dialectic/tokenized-stocks".to_string()])
        );
        assert!(
            unsatisfied_declared_feed_routes(
                &["not_paused".into()],
                installed,
                8453,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
        assert!(
            unsatisfied_declared_feed_routes(
                &[],
                installed,
                8453,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
    }

    #[test]
    fn content_only_routes_survive_root_scoping_on_the_declared_chain() {
        let mut value =
            crate::packages::test_support::demo_manifest("dialectic/tokenized-stocks", None);
        value["chains"]["8453"]["positions"] = serde_json::json!([]);
        let pkg = installed_pkg(&value);
        let declared = &pkg
            .manifest
            .chain_section(8453)
            .unwrap()
            .runtime_requirements;
        assert!(!declared.is_empty());
        let requirements = derive_declared(
            8453,
            std::slice::from_ref(&pkg),
            Some(&BTreeSet::new()),
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert_eq!(
            requirements
                .iter()
                .filter(|r| matches!(r, Requirement::Declared { .. }))
                .count(),
            declared.len()
        );
        assert!(
            derive_declared(
                1,
                &[pkg],
                Some(&BTreeSet::new()),
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
    }

    #[test]
    fn starter_swap_routes_survive_payment_only_root_without_inventing_weth() {
        let value: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/dialectic-starter-kit-0.9.0.manifest.json"
        ))
        .unwrap();
        let pkg = installed_pkg(&value);
        let payment_only = BTreeSet::from(["0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
            .parse::<Address>()
            .unwrap()]);
        let routes = |pkg: &crate::packages::registry::InstalledPackage| {
            derive_declared(
                8453,
                std::slice::from_ref(pkg),
                Some(&payment_only),
                &crate::bridges::selection::BridgeScope::Published,
            )
            .into_iter()
            .filter_map(|r| match r {
                Requirement::Declared { req, .. } => feed_route_target(&req),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
        };
        let expected = pkg
            .manifest
            .chain_section(8453)
            .unwrap()
            .runtime_requirements
            .iter()
            .filter_map(feed_route_target)
            .collect::<BTreeSet<_>>();
        assert_eq!(expected.len(), 3);
        assert_eq!(routes(&pkg), expected);
        assert!(
            !routes(&pkg).contains(
                &"0x4200000000000000000000000000000000000006"
                    .parse::<Address>()
                    .unwrap()
            )
        );
        // Naming a normal position package differently never broadens its scope.
        let mut normal = pkg.clone();
        normal.package_id = "dialectic/other".into();
        normal.manifest.package_id = normal.package_id.clone();
        normal.manifest.chains.get_mut("8453").unwrap().positions = installed_pkg(
            &crate::packages::test_support::demo_manifest("dialectic/other", None),
        )
        .manifest
        .chain_section(8453)
        .unwrap()
        .positions
        .clone();
        assert!(routes(&normal).is_empty());
        let mut mismatched = pkg.clone();
        mismatched.manifest.package_id = "dialectic/other".into();
        assert!(routes(&mismatched).is_empty());
        let mut nonfeeds = pkg.clone();
        nonfeeds.manifest.metadata.strategy_type = Some("yield".into());
        nonfeeds.manifest.chains.get_mut("8453").unwrap().positions = normal
            .manifest
            .chain_section(8453)
            .unwrap()
            .positions
            .clone();
        assert!(routes(&nonfeeds).is_empty());
        let mut no_swapper = pkg.clone();
        no_swapper
            .manifest
            .chains
            .get_mut("8453")
            .unwrap()
            .runtime_requirements
            .retain(|r| declared_swapper(r).is_none());
        // Content-only routes remain required even without swap infrastructure.
        assert_eq!(routes(&no_swapper), expected);
    }
    #[test]
    fn retained_starter_route_still_marks_position_token_suspicion() {
        let mut value: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/dialectic-starter-kit-0.9.0.manifest.json"
        ))
        .unwrap();
        let target = value["chains"]["8453"]["runtime_requirements"][0]["set"]["args"][0].clone();
        value["chains"]["8453"]["positions"] = serde_json::json!([{"instructionKey":"fixture","positionId":"1","positionTokens":[target]}]);
        let pkg = installed_pkg(&value);
        let reqs = derive_declared(
            8453,
            &[pkg],
            Some(&BTreeSet::new()),
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert!(reqs.iter().any(|r| matches!(
            r,
            Requirement::Declared {
                suspect_vault_share: true,
                ..
            }
        )));
    }

    /// Populating `positionTokens` on positions must neither demand a new route nor drop a required one.
    /// Prints the requirement diff under --nocapture.
    #[test]
    fn populating_position_tokens_changes_no_requirement_only_its_suspicion() {
        let build = |position_tokens: serde_json::Value| {
            let mut v = crate::packages::test_support::demo_manifest("dialectic/usd-yield", None);
            v["chains"]["8453"]["positions"][0]["positionTokens"] = position_tokens;
            crate::packages::test_support::sign_manifest(
                &mut v,
                crate::packages::test_support::VECTORS_KEY,
            );
            installed_pkg(&v)
        };
        let describe = |pkg: &crate::packages::registry::InstalledPackage| {
            let reqs = derive_declared(
                8453,
                std::slice::from_ref(pkg),
                None,
                &crate::bridges::selection::BridgeScope::Published,
            );
            let labels: Vec<String> = reqs.iter().map(label).collect();
            let suspect: Vec<String> = reqs
                .iter()
                .filter_map(|r| match r {
                    Requirement::Declared {
                        suspect_vault_share: true,
                        ..
                    } => Some(label(r)),
                    _ => None,
                })
                .collect();
            (labels, suspect)
        };

        // positionTokens empty.
        let (before, before_suspect) = describe(&build(serde_json::json!([])));
        // Receipt token populated, using the token the demo manifest's own feed_route targets.
        let target = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
        let (after, after_suspect) = describe(&build(serde_json::json!([target])));

        println!(
            "BEFORE (0.5.0, positionTokens empty):\n  reqs: {before:?}\n  suspect: {before_suspect:?}"
        );
        println!(
            "AFTER  (0.5.1, positionTokens populated):\n  reqs: {after:?}\n  suspect: {after_suspect:?}"
        );

        // The requirement set is identical: populating positionTokens adds or removes none.
        assert_eq!(
            before, after,
            "populating positionTokens must not change WHICH requirements exist"
        );

        // A declared feed_route targeting the package's own share token is flagged suspect (advisory, not blocking).
        assert!(
            before_suspect.is_empty(),
            "nothing suspect while positionTokens is empty"
        );
        assert_eq!(
            after_suspect.len(),
            1,
            "the route targeting the now-declared share is suspect"
        );
    }

    /// Two bridges to the same destination are one recipient requirement: `isWhitelistedRecipient` and `addRecipient` take no bridge id.
    #[tokio::test]
    async fn package_lane_recipient_uses_exact_intent_without_extra_fallback() {
        let mut s = demo_settings(true);
        let explicit = Address::repeat_byte(0x33);
        let destination = Address::repeat_byte(0x22);
        s.machines.get_mut("demo").unwrap().bridge_intents[0].recipient = Some(explicit);
        let mut dest = s.machines["demo"].clone();
        dest.chain = "mainnet".into();
        dest.safe = destination;
        s.machines.insert("destination".into(), dest);
        let cfg = &s.machines["demo"];
        let lib = base_lib().await;
        let already = derive("demo", cfg, &lib, &s, None);
        assert!(already.iter().any(
            |r| matches!(r, Requirement::BridgeRecipient { recipient, .. } if *recipient==explicit)
        ));
        assert!(
            !already
                .iter()
                .any(|r| matches!(r, Requirement::DestSafeConsistent { .. })),
            "an explicit external address is not a configured Safe"
        );
        let mut manifest =
            crate::packages::test_support::demo_manifest("dialectic/starter-kit", None);
        let lane = serde_json::json!({"bridgeId":1,"protocol":"across-v4","from_chain":8453,"to_chain":1,"token":"0x4200000000000000000000000000000000000006","requirements":[]});
        manifest["bridges"] = serde_json::json!([lane.clone()]);
        let extra = derive_bridge_recipients(
            cfg,
            &s,
            &[installed_pkg(&manifest)],
            8453,
            &already,
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert!(
            extra.is_empty(),
            "explicit lane already covered; no extra destination Safe: {extra:?}"
        );
        let only = derive_bridge_recipients(
            cfg,
            &s,
            &[installed_pkg(&manifest)],
            8453,
            &[],
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert!(
            matches!(only.as_slice(), [Requirement::BridgeRecipient { recipient, .. }] if *recipient==explicit)
        );
        for (key, value) in [
            ("bridgeId", serde_json::json!(3)),
            (
                "token",
                serde_json::json!("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"),
            ),
            ("to_chain", serde_json::json!(42161)),
        ] {
            let mut other = lane.clone();
            other[key] = value;
            manifest["bridges"] = serde_json::json!([lane.clone(), other]);
            let extra = derive_bridge_recipients(
                cfg,
                &s,
                &[installed_pkg(&manifest)],
                8453,
                &already,
                &crate::bridges::selection::BridgeScope::Published,
            );
            let expected = if key == "to_chain" {
                cfg.safe
            } else {
                destination
            };
            assert!(
                matches!(extra.as_slice(), [Requirement::BridgeRecipient { recipient, .. }] if *recipient==expected),
                "unrelated lane must retain its own fallback: {key} {extra:?}"
            );
        }
        s.machines.get_mut("demo").unwrap().bridge_intents[0].recipient = None;
        assert!(derive("demo", &s.machines["demo"], &lib, &s, None).iter().any(|r| matches!(r, Requirement::DestSafeConsistent { dest_safe, .. } if *dest_safe==destination)));
    }

    #[test]
    fn two_bridges_to_one_destination_derive_one_recipient() {
        let mut v = crate::packages::test_support::demo_manifest("dialectic/starter-kit", None);
        v["bridges"] = serde_json::json!([
            { "bridgeId": 1, "protocol": "across-v4", "from_chain": 8453, "to_chain": 1,
              "token": "WETH", "requirements": [] },
            { "bridgeId": 3, "protocol": "cctp-v2", "from_chain": 8453, "to_chain": 1,
              "token": "USDC", "requirements": [] },
        ]);
        let pkg = installed_pkg(&v);
        let s = demo_settings(false);
        let cfg = s.machines["demo"].clone();

        let recips = derive_bridge_recipients(
            &cfg,
            &s,
            std::slice::from_ref(&pkg),
            8453,
            &[],
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert_eq!(
            recips.len(),
            1,
            "one destination, one whitelisting: {:?}",
            recips.iter().map(label).collect::<Vec<_>>()
        );

        // Not over-broad: a genuinely different destination is its own
        // requirement, whatever bridge carries it there.
        let mut v2 = v.clone();
        v2["bridges"] = serde_json::json!([
            { "bridgeId": 1, "protocol": "across-v4", "from_chain": 8453, "to_chain": 1,
              "token": "WETH", "requirements": [] },
            { "bridgeId": 1, "protocol": "across-v4", "from_chain": 8453, "to_chain": 42161,
              "token": "WETH", "requirements": [] },
        ]);
        let two = derive_bridge_recipients(
            &cfg,
            &s,
            std::slice::from_ref(&installed_pkg(&v2)),
            8453,
            &[],
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert_eq!(two.len(), 2, "two destinations: {two:?}");
    }

    #[test]
    fn declared_reqs_derived_per_chain_and_bridge() {
        let mut v = crate::packages::test_support::demo_manifest("dialectic/usd-yield", None);
        v["bridges"] = serde_json::json!([{
            "bridgeId": 1, "protocol": "across-v4", "from_chain": 8453, "to_chain": 1, "token": "WETH",
            "requirements": [
                { "type": "bridge_recipient", "who": "safe_owner",
                  "check": { "fn": "isRecipient(uint16,address)",
                             "args": ["1", "0x5aFE00000000000000000000000000000000A001"], "expect": "true" },
                  "set": { "fn": "addRecipient(uint16,address)",
                           "args": ["1", "0x5aFE00000000000000000000000000000000A001"] } }
            ]
        }]);
        let pkg = installed_pkg(&v);
        let labels: Vec<String> = derive_declared(
            8453,
            std::slice::from_ref(&pkg),
            None,
            &crate::bridges::selection::BridgeScope::Published,
        )
        .iter()
        .map(label)
        .collect();
        assert!(
            labels.contains(&"declared:dialectic/usd-yield:feed_route:0".to_string()),
            "{labels:?}"
        );
        // The label carries the lane; this fixture's bridge section names no `token`, so the lane is unidentifiable and the gate fails closed.
        assert!(
            labels.contains(
                &"declared:dialectic/usd-yield:bridge1:<unknown token>->1:bridge_recipient:0"
                    .to_string()
            ),
            "{labels:?}"
        );
        // Another chain: neither the chain section nor the bridge applies.
        assert!(
            derive_declared(
                1,
                &[pkg],
                None,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
    }

    #[tokio::test]
    async fn package_quality_warning_for_undeclared_feed_route() {
        let lib = base_lib().await;
        let s = demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let inferred = derive("demo", &cfg, &lib, &s, None);
        // The package touches USDC but declares no runtime requirements: the rootfile-needed USDC feed route is a package-quality gap.
        // WETH, which no package touches or declares, is reported the same way without curator attribution.
        let mut v = crate::packages::test_support::demo_manifest("dialectic/usd-yield", None);
        v["chains"]["8453"]["runtime_requirements"] = serde_json::json!([]);
        let bare = installed_pkg(&v);
        let declared = derive_declared(
            8453,
            std::slice::from_ref(&bare),
            None,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let warnings = package_quality_warnings(
            &inferred,
            &declared,
            std::slice::from_ref(&bare),
            8453,
            &lib,
        );
        assert_eq!(warnings.len(), 2, "both undeclared routes: {warnings:?}");
        let usdc = warnings
            .iter()
            .find(|w| w.contains("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"))
            .expect("USDC route reported");
        // Attribution: a package governs positions in this token and did not
        // declare the route — that part IS the curator's to fix.
        assert!(usdc.contains("dialectic/usd-yield"), "{usdc}");
        assert!(usdc.contains("manifest gap"), "{usdc}");
        // The route is load-bearing, and the evidence for that is named.
        assert!(usdc.contains("the composed root prices"), "{usdc}");
        // …and Orbit still proposes nothing.
        assert!(usdc.contains("proposes no change"), "{usdc}");

        let weth = warnings
            .iter()
            .find(|w| w.contains("0x4200000000000000000000000000000000000006"))
            .expect("WETH route reported");
        assert!(
            !weth.contains("manifest gap"),
            "no package governs this token, so there is no gap to report to anyone: {weth}"
        );
        assert!(weth.contains("no installed package declares it"), "{weth}");

        // With the declaration present USDC drops out; WETH is still nobody's declaration.
        let full = installed_pkg(&crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            None,
        ));
        let declared = derive_declared(
            8453,
            std::slice::from_ref(&full),
            None,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let warnings = package_quality_warnings(
            &inferred,
            &declared,
            std::slice::from_ref(&full),
            8453,
            &lib,
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("0x4200000000000000000000000000000000000006"),
            "{warnings:?}"
        );
    }

    /// One token, one verdict: a token a package declares must not also carry the weaker inferred "is anything registered?" line.
    #[tokio::test]
    async fn an_inferred_route_a_package_declares_is_dropped() {
        let lib = base_lib().await;
        let s = demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let mut reqs = derive("demo", &cfg, &lib, &s, None);
        let full = installed_pkg(&crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            None,
        ));
        reqs.extend(derive_declared(
            8453,
            std::slice::from_ref(&full),
            None,
            &crate::bridges::selection::BridgeScope::Published,
        ));

        let before: Vec<String> = reqs.iter().map(label).collect();
        assert!(
            before.contains(&"feed_route:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string()),
            "{before:?}"
        );
        drop_inferred_routes_that_are_declared(&mut reqs);
        let after: Vec<String> = reqs.iter().map(label).collect();

        assert!(
            !after.contains(&"feed_route:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_string()),
            "the declared USDC route is the authority: {after:?}"
        );
        assert!(
            after.contains(&"declared:dialectic/usd-yield:feed_route:0".to_string()),
            "and it is still there to decide it: {after:?}"
        );
        // WETH is declared by nobody — dropping it would delete the only line
        // that reports a load-bearing route.
        assert!(
            after.contains(&"feed_route:0x4200000000000000000000000000000000000006".to_string()),
            "{after:?}"
        );
        // Nothing else moved.
        assert_eq!(
            before.len() - after.len(),
            1,
            "exactly one requirement dropped: {before:?} -> {after:?}"
        );
    }
}
