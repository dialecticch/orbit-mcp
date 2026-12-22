//! Chain probing: map each Requirement to ok | missing | unverified.
//! Every read error is `unverified` with the reason, never `missing`.

// Needed by this file's `#[cfg(test)]` submodules (`use super::*`); the unused-import lint does not see through an anonymous trait import.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use alloy::primitives::{Address, B256, U256};

use crate::{
    chain::{
        Providers, RootProvider,
        module::{IBridgeEncoder, IBridgeEncoderRegistry, IMakinaXModule, IOracleRegistry, ISafe},
    },
    instructions::InstructionLibrary,
    portfolio::RootMatch,
    settings::{MachineConfig, Settings},
    setup::{
        Check, CheckStatus, Fix, Fixer,
        requirements::{Requirement, label},
    },
};

fn ok(req: &Requirement, detail: impl Into<String>) -> Check {
    Check {
        requirement: label(req),
        status: CheckStatus::Ok,
        detail: detail.into(),
        fix: None,
        out_of_scope: None,
    }
}
fn missing(req: &Requirement, detail: impl Into<String>, fix: Fix) -> Check {
    Check {
        requirement: label(req),
        status: CheckStatus::Missing,
        detail: detail.into(),
        fix: Some(fix),
        out_of_scope: None,
    }
}
fn unverified(req: &Requirement, reason: impl Into<String>) -> Check {
    Check {
        requirement: label(req),
        status: CheckStatus::Unverified,
        detail: format!("could not verify: {}", reason.into()),
        fix: None,
        out_of_scope: None,
    }
}
/// Resolve the encoder registry, then the encoder for a bridgeId.
///
/// Two hops: `getBridgeEncoder` is on the core registry the module points at, not on the module.
/// `Ok(None)` is a registry that answers `address(0)` (genuinely unset); `Err` is "could not establish", including a revert.
/// The two states stay apart: "the contract says nothing is there" and "we could not ask" must remain distinguishable.
async fn resolve_bridge_encoder(
    provider: &RootProvider,
    module: Address,
    bridge_id: u16,
) -> std::result::Result<Option<Address>, String> {
    let registry = IMakinaXModule::new(module, provider)
        .registry()
        .call()
        .await
        .map_err(|e| format!("module.registry(): {e}"))?;
    if registry == Address::ZERO {
        return Err("module.registry() is address(0) — no registry to ask".into());
    }
    let enc = IBridgeEncoderRegistry::new(registry, provider)
        .getBridgeEncoder(bridge_id)
        .call()
        .await
        .map_err(|e| format!("registry {registry:?} getBridgeEncoder({bridge_id}): {e}"))?;
    Ok((enc != Address::ZERO).then_some(enc))
}

/// Safe health: the Safe's fallback handler. Any non-zero handler counts as set; an empty slot is `missing`,
/// with the Safe self-call that sets the standard handler. Advisory: listed in `setup::ADVISORY_REQUIREMENTS`, never scored.
pub(crate) async fn fallback_handler_check<P: alloy::providers::Provider>(
    req: &Requirement,
    provider: &P,
    cfg: &MachineConfig,
) -> Check {
    let handler = crate::onboard::deploy::SAFE_FALLBACK_HANDLER;
    match crate::safe_fallback::fallback_handler(provider, cfg.safe).await {
        Ok(h) if h != Address::ZERO => ok(req, format!("fallback handler {h:?}")),
        Ok(_) => missing(
            req,
            crate::safe_fallback::MISSING_FOR_THE_USER,
            safe_owner_fix(
                format!("setFallbackHandler({handler:?}) — the Safe calls itself"),
                serde_json::json!({
                    "safe": format!("{:?}", cfg.safe),
                    "handler": format!("{handler:?}"),
                    "detail": crate::safe_fallback::MISSING_DETAIL,
                }),
            ),
        ),
        // The provider's error may name its endpoint.
        Err(e) => unverified(req, crate::redact::no_urls(&e)),
    }
}

fn safe_owner_fix(action: String, params: serde_json::Value) -> Fix {
    Fix {
        owner: Fixer::SafeOwner,
        action,
        params,
        where_: "Makina Safe app".into(),
    }
}

/// The root check when the loaded rootfile and the on-chain root differ. When the on-chain root
/// is the one a reviewed root update installs while it waits for finalize_root_update, the owner
/// already ran the update and Orbit only has to finish it: rotating back would undo the owner's
/// signed change, so that advice is never given then.
fn root_mismatch(
    req: &Requirement,
    loaded: B256,
    onchain: &str,
    module: Address,
    waiting_update: Option<B256>,
) -> Check {
    let params = serde_json::json!({ "local_root": format!("{loaded:?}"), "onchain_root": onchain, "module": format!("{module:?}") });
    if waiting_update.is_some_and(|w| onchain.parse::<B256>().ok() == Some(w)) {
        return missing(
            req,
            format!(
                "the Safe already runs the reviewed permission update ({onchain}); Orbit still has \
                 the previous rootfile ({loaded:?}) loaded until finalize_root_update finishes it"
            ),
            Fix {
                owner: Fixer::HostAgent,
                action: super::FINALIZE_PENDING_ACTION.into(),
                params,
                where_: "host agent".into(),
            },
        );
    }
    missing(
        req,
        format!("loaded rootfile root {loaded:?} != on-chain {onchain}"),
        safe_owner_fix(
            format!(
                "rotate the root: setAllowedInstrRoot({loaded:?}) — or update the local rootfile to the curator's current one and refresh_state"
            ),
            params,
        ),
    )
}

/// Probe one package-declared requirement. The check is the manifest's generic eth_call; a failed expectation renders the manifest's exact `set` call
/// (Tx-Builder calldata for `who:"safe_owner"`, a coordination note for `who:"makina"`/`"provider"`/`"curator"`).
/// The package's own declared position tokens are reported as informational only: they never drop a call or gate.
fn vault_share_suspicion(
    declared: &crate::packages::RuntimeRequirement,
    belt: bool,
) -> Option<String> {
    let token = crate::setup::requirements::feed_route_target(declared)?;
    belt.then(|| {
        format!(
            "NOTE (informational, not blocking): the declared feed_route target {token:?} is also one of this package's own position tokens. That MAY be a curator modelling error — a token the root already values through an instruction does not usually need a direct oracle route as well — or it may be deliberate. Orbit does not judge: the route is emitted as declared, and preventing double-counting is the curator's responsibility at publish time."
        )
    })
}

/// Does this declared requirement concern a price-feed route? Either it is typed `feed_route` or its set-call is a `setFeedRoute`,
/// so the manifest's own `check` cannot decide a route through either.
pub(super) fn is_feed_route(declared: &crate::packages::RuntimeRequirement) -> bool {
    declared.req_type == "feed_route"
        || declared
            .set
            .as_ref()
            .is_some_and(|s| s.fn_sig.starts_with("setFeedRoute("))
}

/// Is there a local `[safes.<m>.swappers]` line reaching this router?
///
/// The property is the router, not the declared id: the module accepts any id whose targets match.
/// The remedy is a config line, never a transaction, and the id in it is read off the chain.
fn swapper_mapping_check(
    req: &Requirement,
    machine: &str,
    cfg: &MachineConfig,
    declared_id: u16,
    declared_router: Option<Address>,
    scan: &crate::chain::swappers::Scan,
) -> Check {
    use crate::chain::swappers;

    let onchain = scan.by_id();
    // Which router this requirement is about: the manifest's, else whatever the
    // declared id actually holds.
    let want = declared_router.or_else(|| onchain.get(&declared_id).copied());
    let Some(want) = want.filter(|w| *w != Address::ZERO) else {
        // No router from the manifest and nothing registered at the declared id: unknown if the scan could not read that id,
        // otherwise nothing to map yet (the on-chain `swapper` check comes first).
        if scan.unreadable.iter().any(|(id, _)| *id == declared_id) {
            return unverified(
                req,
                format!(
                    "getSwapperTargets({declared_id}) could not be read, and the manifest declares no router — the local mapping is unknowable from here"
                ),
            );
        }
        return missing(
            req,
            format!(
                "swapper id {declared_id} is registered to nothing on-chain and the manifest names no router, so there is no id to map in [safes.{machine}.swappers] yet — the on-chain registration comes first ({})",
                swappers::range_note(scan)
            ),
            Fix {
                owner: Fixer::SafeOwner,
                action: format!(
                    "register the swapper first (see the swapper check for id {declared_id}), then add\n[safes.{machine}.swappers]\n<adapter> = <the id you registered>\nand run refresh_state"
                ),
                params: serde_json::json!({
                    "swapper_id": declared_id,
                    "module": format!("{:?}", cfg.module),
                    "scanned": scan.scanned,
                    "order": "on-chain registration, then the config line",
                }),
                where_: "config.toml".into(),
            },
        );
    };

    // Any locally-mapped adapter whose id carries this router satisfies it.
    let satisfied: Vec<String> = cfg
        .swappers
        .iter()
        .filter(|(_, id)| onchain.get(id) == Some(&want))
        .map(|(adapter, id)| format!("{adapter} = {id}"))
        .collect();
    if !satisfied.is_empty() {
        let same = satisfied
            .iter()
            .any(|s| s.ends_with(&format!("= {declared_id}")));
        return ok(
            req,
            format!(
                "[safes.{machine}.swappers] {} → router {want:?}{}",
                satisfied.join(", "),
                if same {
                    String::new()
                } else {
                    format!(
                        " (declared id was {declared_id}; a different id with the same registered router is what the module accepts)"
                    )
                }
            ),
        );
    }

    // A mapping whose own id could not be read may be the right one, so the local half is unknown, not missing.
    let unreadable_mapped: Vec<String> = cfg
        .swappers
        .iter()
        .filter(|(_, id)| scan.unreadable.iter().any(|(u, _)| u == *id))
        .map(|(a, id)| format!("{a} = {id}"))
        .collect();
    if !unreadable_mapped.is_empty() {
        return unverified(
            req,
            format!(
                "the configured mapping(s) {} point at swapperId(s) that could not be read, so whether they reach router {want:?} is unknown ({})",
                unreadable_mapped.join(", "),
                swappers::range_note(scan)
            ),
        );
    }

    // Nothing local reaches it; where it is registered decides the remedy.
    let mapped: Vec<String> = cfg
        .swappers
        .iter()
        .map(|(a, id)| match onchain.get(id) {
            Some(r) => format!("{a} = {id} → {r:?}"),
            None => format!("{a} = {id} → nothing registered"),
        })
        .collect();
    let present = if mapped.is_empty() {
        "no [safes.<machine>.swappers] section at all".to_string()
    } else {
        format!("present mappings: {}", mapped.join(", "))
    };
    match scan.lookup(want) {
        // One config line, no transaction, using the id the chain has.
        swappers::RouterLookup::Registered(id) => {
            let adapter = swappers::adapter_for_router(want);
            let name = adapter.unwrap_or("<adapter>");
            let line = format!("[safes.{machine}.swappers]\n{name} = {id}");
            let naming = match adapter {
                Some(_) => String::new(),
                // An aggregator may deploy a router per chain, so there may be no table entry to recognise it by; the adapter name is not guessed.
                None => format!(
                    " Replace <adapter> with the get_swap_quote adapter whose router is {want:?} (Orbit does not recognise this router, and will not guess a name)."
                ),
            };
            missing(
                req,
                format!(
                    "swapper id {id} on-chain is router {want:?}, but no local mapping reaches it ({present}) — a swap through it refuses with swapper_not_configured. This is a CONFIG gap, not an on-chain one ({})",
                    swappers::range_note(scan)
                ),
                Fix {
                    // The agent writes that one local line with its own tool.
                    owner: Fixer::HostAgent,
                    action: format!(
                        "Call add_swapper_mapping with safe={machine}, adapter={name} and swapper_id={id}, then refresh_state. Nothing for the owner to approve.{naming}"
                    ),
                    params: serde_json::json!({
                        "config_snippet": line,
                        "swapper_id": id,
                        "router": format!("{want:?}"),
                        "adapter": adapter,
                        "router_registration": swappers::REG_FOUND,
                        "safe_transaction_needed": false,
                        "declared_swapper_id": declared_id,
                        "scanned": scan.scanned,
                    }),
                    where_: "config.toml".into(),
                },
            )
        }
        swappers::RouterLookup::Absent { .. } => missing(
            req,
            format!(
                "router {want:?} (declared for swapper id {declared_id}) is registered under NO swapperId on this module, and no local mapping reaches it ({present}) — both halves are missing ({})",
                swappers::range_note(scan)
            ),
            Fix {
                owner: Fixer::SafeOwner,
                action: format!(
                    "register the router first (setSwapperTargets({declared_id}, {want:?}, {want:?}) — see the swapper check), then add\n[safes.{machine}.swappers]\n{} = {declared_id}\nand run refresh_state",
                    swappers::adapter_for_router(want).unwrap_or("<adapter>")
                ),
                params: serde_json::json!({
                    "swapper_id": declared_id,
                    "router": format!("{want:?}"),
                    "router_registration": swappers::REG_ABSENT,
                    "order": "on-chain registration, then the config line",
                    "scanned": scan.scanned,
                }),
                where_: "config.toml".into(),
            },
        ),
        // A failed read is not a missing mapping: the id may simply be unreadable.
        swappers::RouterLookup::NoFreeSlot => unverified(
            req,
            format!(
                "No verified empty swapper ID; inspect an additional explicit candidate before registration ({})",
                swappers::range_note(scan)
            ),
        ),
        swappers::RouterLookup::Unknown { unreadable } => unverified(
            req,
            format!(
                "cannot tell whether a local mapping reaches router {want:?}: swapperIds {unreadable:?} could not be read ({present}; {})",
                swappers::range_note(scan)
            ),
        ),
    }
}

/// Render the manifest's `set` call as the fix, with `evidence` (extra keys: what the chain said, and how) merged in.
/// Shared by the generic declared check and the route-conformance check.
async fn declared_fix(
    _provider: &RootProvider,
    cfg: &MachineConfig,
    package_id: &str,
    declared: &crate::packages::RuntimeRequirement,
    suspect_vault_share: bool,
    desc: &str,
    evidence: serde_json::Value,
) -> Fix {
    let (owner, where_) = match declared.who.as_str() {
        "makina" => (Fixer::Makina, "Makina governance"),
        "provider" => (Fixer::Provider, "provider"),
        "curator" => (Fixer::Curator, "curator"),
        _ => (Fixer::SafeOwner, "Makina Safe app"),
    };
    let mut params = serde_json::json!({
        "package_id": package_id,
        "type": declared.req_type,
        "who": declared.who,
        "description": declared.description,
    });
    if let (Some(dst), Some(src)) = (params.as_object_mut(), evidence.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let action = match &declared.set {
        Some(set) => {
            let set_target = set.target.unwrap_or(cfg.module);
            params["set"] = serde_json::json!({
                "target": format!("{set_target:?}"),
                "fn": set.fn_sig,
                "args": set.args,
            });
            if owner == Fixer::SafeOwner
                && let Ok(artifact) =
                    crate::owner_tx::single_call(set_target, &set.fn_sig, &set.args)
            {
                params["tx_builder"] = artifact;
            }
            // Reported, never blocking; the key survives so the note reaches the user.
            if let Some(note) = vault_share_suspicion(declared, suspect_vault_share) {
                params[crate::setup::SUSPECT_ROUTE_KEY] = serde_json::json!(note);
            }
            format!(
                "{}({}) on {set_target:?} — {desc} (declared by {package_id})",
                set.fn_sig.split('(').next().unwrap_or(""),
                set.args.join(", ")
            )
        }
        // No `set` is not automatically "no source": a `suggested` block is the source, and the remediation is the signature on the onboarding batch,
        // stated with the value, the sizing floor and the ways to override it.
        None => match (&declared.suggested, owner) {
            // Only the safe owner's batch prefills a suggestion.
            (Some(s), Fixer::SafeOwner) => {
                params["suggested"] = serde_json::json!({
                    "bps": s.bps,
                    "min_amount": s.min_amount,
                    "rationale": s.rationale,
                });
                params["ratification"] = serde_json::json!(
                    "prefilled by generate_onboarding_batch; the owner ratifies by signing, edits in \
                     the Tx Builder, or overrides with bridge_loss_cap_bps"
                );
                // The direct route, so a single value can be set without the batch. Both arguments come from the signed manifest.
                if let Some(bridge_id) = declared.check.args.first()
                    && let Ok(artifact) = crate::owner_tx::single_call(
                        cfg.module,
                        "setMaxBridgeLossBps(uint16,uint256)",
                        &[bridge_id.clone(), s.bps.to_string()],
                    )
                {
                    params["tx_builder"] = artifact;
                }
                format!(
                    "{desc} — {} (declared by {package_id})",
                    // The bridgeId is the check's own first argument (getMaxBridgeLossBps(uint16)).
                    s.ratification_note(
                        declared
                            .check
                            .args
                            .first()
                            .and_then(|a| a.parse().ok())
                            .unwrap_or(0)
                    )
                )
            }
            (Some(s), _) => format!(
                "{desc} (declared by {package_id} with no set-call; the curator suggests {}bps but this requirement is owned by `{}` — coordinate with them, it is not a Safe-owner call)",
                s.bps, declared.who
            ),
            (None, _) => format!(
                "{desc} (declared by {package_id}; the manifest supplies no set-call — coordinate with the {})",
                declared.who
            ),
        },
    };
    Fix {
        owner,
        action,
        params,
        where_: where_.into(),
    }
}

/// A declared feed route, decided by what the module actually carries.
///
/// The manifest's own `check` never runs here: `isFeedRouteRegistered(token)` is satisfied by any route on the token, whatever aggregator or tolerance.
/// Only conformance concludes anything about a route.
async fn declared_route_check(
    provider: &RootProvider,
    cfg: &MachineConfig,
    req: &Requirement,
    package_id: &str,
    declared: &crate::packages::RuntimeRequirement,
    suspect_vault_share: bool,
) -> Check {
    use crate::setup::conformance::RouteConformance;

    let desc = declared
        .description
        .as_deref()
        .unwrap_or(&declared.req_type);

    // No parseable declaration means no derivable question and no verdict; the manifest's check is not a fallback.
    let Some(parsed) = crate::packages::FeedRouteArgs::parse(declared) else {
        // A requirement with no set-call is a coordination fact (the curator left the values to `who`), not a malformed manifest.
        // Read the module and split: an absent route means the need is real and unmet (the coordination note is the fix);
        // a present route means conformance is undecidable.
        if declared.set.is_none()
            && let Some(token) = declared
                .check
                .args
                .first()
                .and_then(|a| a.parse::<Address>().ok())
        {
            let now_unix = chrono::Utc::now().timestamp().max(0) as u64;
            let obs = crate::setup::conformance::observe_route(
                provider, cfg.module, cfg.safe, token, now_unix,
            )
            .await;
            if obs.legs.is_empty() && obs.unreadable.is_empty() {
                let fix = declared_fix(
                    provider,
                    cfg,
                    package_id,
                    declared,
                    suspect_vault_share,
                    desc,
                    serde_json::json!({ "decided_by": "getFeedRoute — the module carries no route for this token" }),
                )
                .await;
                return missing(
                    req,
                    format!(
                        "declared by {package_id}: {desc} — the module carries no route for \
                         {token:?}, and the manifest supplies no set-call, so the values must come \
                         from the {}",
                        declared.who
                    ),
                    fix,
                );
            }
            return unverified(
                req,
                format!(
                    "{package_id} declares this route but supplies no set-call, so there is nothing \
                     to compare the module against. What it currently carries: {}. Coordinate with \
                     the {} — conformance cannot be decided here, and a registered route is not \
                     evidence that it is the right one",
                    obs.summary(),
                    declared.who
                ),
            );
        }
        return unverified(
            req,
            format!(
                "conformance underivable — {package_id} declares this feed_route with no parseable \
                 setFeedRoute(token, feed1, staleness1, feed2, staleness2) set-call, so there is no \
                 declared route to compare against the module. The manifest's own check answers \
                 only \"is ANY route registered?\", which is not the question and cannot settle it"
            ),
        );
    };
    let route = crate::packages::FeedRoute::from(&parsed);
    let declared_legs: Vec<String> = route
        .legs
        .iter()
        .map(|l| format!("{} @ {}s", l.aggregator.to_checksum(None), l.max_age_s))
        .collect();

    match crate::setup::conformance::check_route(provider, cfg.module, cfg.safe, &route).await {
        RouteConformance::Satisfied => ok(
            req,
            format!(
                "declared by {package_id}: {desc} — getFeedRoute({:?}) and getFeedStaleThreshold \
                 per aggregator both agree with the declaration ({})",
                route.token,
                declared_legs.join(", ")
            ),
        ),
        RouteConformance::Unverified { reason } => unverified(req, reason),
        verdict @ RouteConformance::Differs { .. } => {
            // One rendering for every kind of difference: the verdict carries both sides in full.
            let detail = format!(
                "declared by {package_id}: {desc} — {:?}: {}",
                route.token,
                verdict.describe()
            );
            let fix = declared_fix(
                provider,
                cfg,
                package_id,
                declared,
                suspect_vault_share,
                desc,
                serde_json::json!({
                    "decided_by": "getFeedRoute + getFeedStaleThreshold — the manifest `check` is not consulted for routes",
                    "declared_route": declared_legs,
                    "conformance": verdict,
                }),
            )
            .await;
            missing(req, detail, fix)
        }
    }
}

async fn declared_check(
    provider: &RootProvider,
    cfg: &MachineConfig,
    req: &Requirement,
    package_id: &str,
    declared: &crate::packages::RuntimeRequirement,
    suspect_vault_share: bool,
) -> Check {
    if is_feed_route(declared) {
        return declared_route_check(
            provider,
            cfg,
            req,
            package_id,
            declared,
            suspect_vault_share,
        )
        .await;
    }
    let target = declared.check.target.unwrap_or(cfg.module);
    let outcome = crate::setup::dyn_call::run_check(
        provider,
        target,
        &declared.check.fn_sig,
        &declared.check.args,
        declared.check.expect.as_deref(),
    )
    .await;
    let desc = declared
        .description
        .as_deref()
        .unwrap_or(&declared.req_type);
    match outcome {
        Ok(crate::setup::dyn_call::CheckOutcome::Pass) => ok(
            req,
            format!(
                "declared by {package_id}: {desc} — {}({}) on {target:?} returned the expected value",
                declared.check.fn_sig.split('(').next().unwrap_or(""),
                declared.check.args.join(", ")
            ),
        ),
        Ok(crate::setup::dyn_call::CheckOutcome::Fail { got }) => {
            let fix = declared_fix(
                provider,
                cfg,
                package_id,
                declared,
                suspect_vault_share,
                desc,
                serde_json::json!({
                    "check": { "target": format!("{target:?}"), "fn": declared.check.fn_sig,
                               "args": declared.check.args,
                               "expect": declared.check.expect.as_deref().unwrap_or("true"),
                               "got": got },
                }),
            )
            .await;
            missing(
                req,
                format!("declared by {package_id}: {desc} — expectation failed"),
                fix,
            )
        }
        Err(e) => unverified(req, e.to_string()),
    }
}

/// Capabilities an installed package advertises that the module cannot currently perform.
///
/// Bridge checks derive from `bridge_intents` and `bridges[].requirements[]`, both of which can be empty while a lane is advertised.
/// This reports a warning (not a readiness failure) naming the lane, protocol and missing prerequisite.
/// Only lane-level prerequisites (encoder and loss cap, per bridgeId) are checkable without an intent.
pub async fn dormant_bridge_capabilities(
    provider: &RootProvider,
    cfg: &MachineConfig,
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<String> {
    let module = IMakinaXModule::new(cfg.module, provider);
    let mut seen: std::collections::BTreeMap<u16, Vec<String>> = Default::default();
    for pkg in installed {
        for b in crate::bridges::selection::select(&pkg.manifest, registry)
            .bridges
            .iter()
            .filter(|b| b.from_chain == chain_id)
        {
            let Ok(id) = u16::try_from(b.bridge_id) else {
                continue;
            };
            seen.entry(id).or_default().push(format!(
                "{} ({} -> chain {})",
                pkg.package_id,
                b.protocol
                    .clone()
                    .unwrap_or_else(|| crate::bridges::BridgeKind::describe_id(id)),
                b.to_chain
            ));
        }
    }

    let mut out = Vec::new();
    for (bridge_id, advertisers) in seen {
        let mut gaps: Vec<String> = Vec::new();
        // Via the registry, not the module; see `resolve_bridge_encoder`.
        match resolve_bridge_encoder(provider, cfg.module, bridge_id).await {
            Ok(Some(_)) => {}
            Ok(None) => gaps.push("the registry has no encoder for this bridgeId".into()),
            // Unreadable is not missing: say which it was, and conclude nothing from it.
            Err(e) => gaps.push(format!("the encoder could not be established: {e}")),
        }
        match module.getMaxBridgeLossBps(bridge_id).call().await {
            Ok(v) if v > U256::ZERO => {}
            Ok(_) => gaps.push(
                "the max bridge loss cap is 0, so a send would revert without one (setMaxBridgeLossBps)"
                    .into(),
            ),
            Err(e) => gaps.push(format!("the loss cap could not be read: {e}")),
        }
        if gaps.is_empty() {
            continue;
        }
        out.push(format!(
            "DORMANT CAPABILITY — {} is advertised by {} but is not usable: {}. Nothing is broken \
             today (no bridge_intent is configured, so nothing tries to use it) and this does NOT \
             count against readiness — but the lane is offered and does not work, which is worth \
             knowing before someone plans a transfer around it.",
            crate::bridges::BridgeKind::describe_id(bridge_id),
            advertisers.join(", "),
            gaps.join("; ")
        ));
    }
    out
}

/// The on-chain root read plus tri-state match, shared with health_check.
pub async fn root_check(
    provider: &RootProvider,
    module: Address,
    lib_root: B256,
) -> (Option<String>, RootMatch) {
    match crate::instructions::verify::fetch_onchain_root(provider, module).await {
        Ok(r) => {
            let m = RootMatch::Known(crate::instructions::verify::matches(lib_root, r));
            (Some(format!("{r:?}")), m)
        }
        Err(e) => (Some(format!("ERR: {e}")), RootMatch::unverifiable()),
    }
}

/// Classifies an `operatingMode()` call failure so the `lockdownMode()` fallback only fires for on-chain execution outcomes
/// (a revert, or the decode/zero-data shape of an older deployment), never for a transport-class failure that would read as a confident answer.
fn is_execution_error(e: &alloy::contract::Error) -> bool {
    match e {
        // A genuine JSON-RPC error response is how an EVM revert surfaces over `.call()`; anything else on `TransportError` is transport-class.
        alloy::contract::Error::TransportError(te) => te.as_error_resp().is_some(),
        // No return data ("0x") or malformed return data: on-chain execution outcomes, not transport failures.
        alloy::contract::Error::ZeroData(_, _) | alloy::contract::Error::AbiError(_) => true,
        _ => false,
    }
}

/// operatingMode() with the lockdownMode() fallback. None = neither getter callable, or the operatingMode() failure was transport-class,
/// in which case the fallback is skipped and this reports upstream as unverified.
pub async fn operating_mode_label(provider: &RootProvider, module: Address) -> Option<String> {
    let m = IMakinaXModule::new(module, provider);
    match m.operatingMode().call().await {
        Ok(v) => Some(crate::portfolio::mode_label(v)),
        Err(e) if is_execution_error(&e) => match m.lockdownMode().call().await {
            Ok(true) => Some("WALLED".into()),
            Ok(false) => Some("OPEN".into()),
            Err(_) => None,
        },
        Err(_) => None,
    }
}

/// What verifying cost, so a latency claim can be read off the tool instead of a
/// stopwatch.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ProbeStats {
    /// Requirements checked.
    pub requirements: usize,
    /// Probes actually performed — lower than `requirements` when identical
    /// declared probes were shared.
    pub probes: usize,
    /// Probes avoided by sharing an identical declared check across packages.
    pub shared: usize,
    /// Concurrent waves the probes ran in.
    pub waves: usize,
    pub concurrency: usize,
    pub duration_ms: u64,
}

pub async fn run_checks(
    providers: &Providers,
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    reqs: &[Requirement],
) -> Vec<Check> {
    run_checks_with_stats(providers, settings, machine, cfg, lib, reqs)
        .await
        .0
}

/// `run_checks`, consulting a satisfied-only cache. `cache: None` bypasses it (what `verify_setup` passes).
/// The short pause before the one re-read of the requirements the chain did not answer.
pub const REREAD_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);

/// [`run_checks`], then, after [`REREAD_PAUSE`], one more read of only the requirements the chain
/// did not answer, so one busy moment of the endpoint doesn't decide a setup batch. Never more than
/// one retry, so a busy endpoint isn't hit harder.
///
/// A module the owner's approval has not created yet is not asked at all, and its checks are not
/// read again: they come out exactly as an address without code answers them
/// (see [`crate::setup::absent_module`]).
pub async fn run_checks_rereading_unread(
    providers: &Providers,
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    reqs: &[Requirement],
) -> Vec<Check> {
    use crate::setup::absent_module as absent;
    let without = absent::providers_without_module(providers, settings, cfg).await;
    let asked = without.as_ref().unwrap_or(providers);
    let mut checks = run_checks(asked, settings, machine, cfg, lib, reqs).await;
    // Looked at again after the round: a module that has appeared meanwhile is read as usual.
    let still_absent = without.is_some() && absent::module_has_no_code(providers, cfg).await;
    let again: Vec<usize> = (0..checks.len().min(reqs.len()))
        .filter(|&i| !(still_absent && absent::asks_the_module_first(&reqs[i], cfg)))
        .collect();
    let reread = reread_unread(
        again.iter().map(|&i| checks[i].clone()).collect(),
        &again.iter().map(|&i| reqs[i].clone()).collect::<Vec<_>>(),
        REREAD_PAUSE,
        |unread: Vec<Requirement>| async move {
            run_checks(providers, settings, machine, cfg, lib, &unread).await
        },
    )
    .await;
    for (i, check) in again.into_iter().zip(reread) {
        checks[i] = check;
    }
    checks
}

/// Reads the unread requirements of `checks` (parallel to `reqs`) once more after `pause`, and
/// keeps each new answer that the chain did give.
pub(crate) async fn reread_unread<F, Fut>(
    mut checks: Vec<Check>,
    reqs: &[Requirement],
    pause: std::time::Duration,
    read: F,
) -> Vec<Check>
where
    F: FnOnce(Vec<Requirement>) -> Fut,
    Fut: std::future::Future<Output = Vec<Check>>,
{
    let unread: Vec<usize> = (0..checks.len().min(reqs.len()))
        .filter(|&i| checks[i].status == CheckStatus::Unverified)
        .collect();
    if unread.is_empty() {
        return checks;
    }
    tokio::time::sleep(pause).await;
    let again = read(unread.iter().map(|&i| reqs[i].clone()).collect()).await;
    for (&i, check) in unread.iter().zip(again) {
        if check.status != CheckStatus::Unverified {
            checks[i] = check;
        }
    }
    checks
}

pub async fn run_checks_cached(
    cache: Option<&crate::setup::cache::VerificationCache>,
    providers: &Providers,
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    reqs: &[Requirement],
) -> Vec<Check> {
    let Some(cache) = cache else {
        return run_checks(providers, settings, machine, cfg, lib, reqs).await;
    };
    let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
        return run_checks(providers, settings, machine, cfg, lib, reqs).await;
    };
    // Split: what the cache already knows is satisfied, and what must be read.
    let mut hits: std::collections::BTreeMap<usize, Check> = Default::default();
    let mut to_read: Vec<Requirement> = Vec::new();
    let mut read_index: Vec<usize> = Vec::new();
    for (i, r) in reqs.iter().enumerate() {
        match cache.get(chain_id, &crate::setup::requirements::label(r)) {
            Some(c) => {
                hits.insert(i, c);
            }
            None => {
                to_read.push(r.clone());
                read_index.push(i);
            }
        }
    }
    if to_read.is_empty() {
        return (0..reqs.len())
            .map(|i| hits.remove(&i).expect("all cached"))
            .collect();
    }
    let fresh = run_checks(providers, settings, machine, cfg, lib, &to_read).await;
    for c in &fresh {
        // Only Ok survives: the filter is inside `put`, so a miss cannot be cached.
        cache.put(chain_id, c);
    }
    let mut by_index: std::collections::BTreeMap<usize, Check> = hits;
    for (i, c) in read_index.into_iter().zip(fresh) {
        by_index.insert(i, c);
    }
    (0..reqs.len())
        .map(|i| {
            by_index
                .remove(&i)
                .unwrap_or_else(|| unverified(&reqs[i], "check not produced"))
        })
        .collect()
}

/// `run_checks` plus what it cost.
pub async fn run_checks_with_stats(
    providers: &Providers,
    // Threaded to `check_one` for the CCTP route probe, which needs the installed signed bridge configuration to map a destination chain to its Circle domain.
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    reqs: &[Requirement],
) -> (Vec<Check>, ProbeStats) {
    let started = std::time::Instant::now();
    let mut stats = ProbeStats {
        requirements: reqs.len(),
        concurrency: PROBE_CONCURRENCY,
        ..Default::default()
    };
    let provider = match providers.get(&cfg.chain) {
        Ok(p) => p,
        Err(e) => {
            // No provider at all: everything chain-read is unverified.
            return (
                reqs.iter()
                    .map(|r| unverified(r, format!("no provider for chain {}: {e}", cfg.chain)))
                    .collect(),
                stats,
            );
        }
    };
    let module = IMakinaXModule::new(cfg.module, provider);
    let oracle = IOracleRegistry::new(cfg.module, provider);
    // Read once so every leg's reported answer-age shares one reference point.
    let now_unix = chrono::Utc::now().timestamp().max(0) as u64;
    // One swapper scan for the whole report, computed before the probes fan out.
    let swapper_scan = if reqs
        .iter()
        .any(|r| matches!(r, Requirement::SwapperMapping { .. }))
    {
        let configured: Vec<u16> = cfg.swappers.values().copied().collect();
        Some(crate::chain::swappers::scan(provider, cfg.module, &configured).await)
    } else {
        None
    };

    // Bounded concurrency: the probes are independent reads, run in waves.
    // `buffered`, not `buffer_unordered`: output order is the requirement order, which callers render.
    // Chunked `join_all` rather than a closure-fed stream (which needs a higher-ranked bound the compiler cannot infer); it preserves order by construction.
    // An identical declared probe runs once. Keyed on everything that affects the rendered check
    // (target, fn, args, type, who, description, set, suspicion), so a shared result never renders a different fix.
    let mut representative: std::collections::BTreeMap<String, usize> = Default::default();
    // For each requirement: which requirement index actually gets probed.
    let mut resolve: Vec<usize> = Vec::with_capacity(reqs.len());
    for (i, r) in reqs.iter().enumerate() {
        match dedup_key(cfg, r) {
            Some(k) => {
                let first = *representative.entry(k).or_insert(i);
                if first != i {
                    stats.shared += 1;
                }
                resolve.push(first);
            }
            None => resolve.push(i),
        }
    }
    let to_probe: Vec<usize> = {
        let mut seen = vec![false; reqs.len()];
        for &i in &resolve {
            seen[i] = true;
        }
        (0..reqs.len()).filter(|i| seen[*i]).collect()
    };
    stats.probes = to_probe.len();

    // Chunked `join_all` (no closure-fed stream) preserves order by construction.
    // Every route and tolerance these probes read, asked once for the whole report (one Multicall3 batch at one block where it answers) and shared by every probe.
    let probed = crate::setup::conformance::RouteReads::scope(async {
        let (tokens, feeds) = route_reads_of(to_probe.iter().map(|&i| &reqs[i]));
        crate::setup::conformance::RouteReads::prefetch(provider, cfg.module, &tokens, &feeds)
            .await;
        let mut probed: std::collections::BTreeMap<usize, Check> = Default::default();
        for wave in to_probe.chunks(PROBE_CONCURRENCY) {
            stats.waves += 1;
            let mut probes = Vec::with_capacity(wave.len());
            for &i in wave {
                probes.push(check_one(
                    &reqs[i],
                    provider,
                    providers,
                    &module,
                    &oracle,
                    machine,
                    settings,
                    cfg,
                    lib,
                    now_unix,
                    swapper_scan.as_ref(),
                ));
            }
            for (&i, c) in wave.iter().zip(futures::future::join_all(probes).await) {
                probed.insert(i, c);
            }
        }
        probed
    })
    .await;

    let checks: Vec<Check> = reqs
        .iter()
        .enumerate()
        .map(|(i, req)| {
            let source = resolve[i];
            let mut c = probed
                .get(&source)
                .cloned()
                .unwrap_or_else(|| unverified(req, "probe did not run"));
            if source != i {
                // Same fact, this requirement's own identity: the check and its fix's `package_id` name the right package.
                c.requirement = crate::setup::requirements::label(req);
                if let Requirement::Declared { package_id, .. } = req
                    && let Some(f) = c.fix.as_mut()
                    && let Some(obj) = f.params.as_object_mut()
                {
                    obj.insert("package_id".into(), serde_json::json!(package_id));
                    obj.insert(
                        "probe_shared_with_other_packages".into(),
                        serde_json::json!(true),
                    );
                }
            }
            c
        })
        .collect();
    stats.duration_ms = started.elapsed().as_millis() as u64;
    (checks, stats)
}

/// The tokens whose route, and the aggregators whose tolerance, these requirements' probes read from the module.
fn route_reads_of<'a>(
    reqs: impl Iterator<Item = &'a Requirement>,
) -> (
    std::collections::BTreeSet<Address>,
    std::collections::BTreeSet<Address>,
) {
    let (mut tokens, mut feeds) = (
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
    );
    for r in reqs {
        match r {
            Requirement::FeedRoute { token } => {
                tokens.insert(*token);
            }
            Requirement::Declared { req: declared, .. } if is_feed_route(declared) => {
                if let Some(a) = crate::packages::FeedRouteArgs::parse(declared) {
                    tokens.insert(a.token);
                    feeds.extend([a.feed1, a.feed2]);
                } else if declared.set.is_none()
                    && let Some(token) = declared
                        .check
                        .args
                        .first()
                        .and_then(|a| a.parse::<Address>().ok())
                {
                    tokens.insert(token);
                }
            }
            _ => {}
        }
    }
    (tokens, feeds)
}

/// The identity of a declared probe, for dedup; `None` for requirement kinds whose check is unique by construction.
/// Includes everything that shapes the rendered check, so two packages declaring the same call with a different `who` or `set` do not share a remedy.
fn dedup_key(cfg: &MachineConfig, r: &Requirement) -> Option<String> {
    let Requirement::Declared {
        req,
        suspect_vault_share,
        ..
    } = r
    else {
        return None;
    };
    let target = req.check.target.unwrap_or(cfg.module);
    Some(format!(
        "{target:?}|{}|{}|{}|{}|{}|{:?}|{}|{}",
        req.check.fn_sig,
        req.check.args.join(","),
        req.check.expect.as_deref().unwrap_or("true"),
        req.req_type,
        req.who,
        req.set,
        req.description.as_deref().unwrap_or(""),
        suspect_vault_share,
    ))
}

/// The number of setup probes in flight at once. Eight turns ~200 sequential round-trips into ~25 waves while keeping a rate-limited endpoint from refusing.
pub const PROBE_CONCURRENCY: usize = 8;

/// Is there a module at `machines.<m>.module`, and is it one of ours?
///
/// Four outcomes: no address declared (a pure config fact, `missing` even with no RPC); no code (the Safe has no module yet);
/// code this factory did not create (`isMakinaXModule` is the factory's own record; the remedy is to create nothing); could not read (`unverified`).
/// Where no factory address has been measured for the chain, the shape question is reported as unasked (see `module_factory::measured_factory_for_chain`).
pub(crate) async fn module_exists_check(
    req: &Requirement,
    provider: &RootProvider,
    cfg: &MachineConfig,
    state_dir: &std::path::Path,
) -> Check {
    use crate::chain::module_factory::{IModuleFactory, measured_factory_for_chain};
    use alloy::providers::Provider;

    let factory = crate::chain::chain_id_for(&cfg.chain).and_then(measured_factory_for_chain);
    let absent = || {
        if crate::onboard::quick_setup::module_in_owner_batch(state_dir, &cfg.chain, cfg.module) {
            ModulePresence::CreatedByApproval
        } else {
            ModulePresence::NoContract
        }
    };
    // A module this install recorded as created through Orbit's provider is judged by that recorded source (isOrbitModule and safe()); every other module by the legacy factory.
    let recorded = crate::onboard::quick_setup::recorded_module_creation_for(
        state_dir,
        &cfg.chain,
        cfg.module,
    )
    .filter(|r| {
        !matches!(
            r,
            Ok(c) if matches!(c.source, crate::chain::module_factory::ModuleSource::MakinaFactory { .. })
        )
    });
    if let Some(recorded) = recorded {
        let verdict = match recorded {
            Err(why) => ModulePresence::Unreadable(why),
            Ok(_) if cfg.module == Address::ZERO => ModulePresence::NoAddressConfigured,
            Ok(creation) => match provider.get_code_at(cfg.module).await {
                Err(e) => {
                    ModulePresence::Unreadable(format!("could not read code at that address: {e}"))
                }
                Ok(c) if c.is_empty() => absent(),
                // isOrbitModule and safe() can be forged by any role-2 holder; only the Safe can switch a module on, so the module exists for this Safe only when it is enabled too.
                Ok(_) => {
                    let genuine = crate::chain::module_factory::module_is_genuine(
                        provider,
                        cfg.module,
                        cfg.safe,
                        &creation.source,
                    )
                    .await;
                    let enabled = crate::chain::module::ISafe::new(cfg.safe, provider)
                        .isModuleEnabled(cfg.module)
                        .call()
                        .await
                        .map_err(|e| e.to_string());
                    recorded_orbit_module_presence(genuine, enabled)
                }
            },
        };
        return module_presence_check(
            req,
            &verdict,
            cfg,
            Some(crate::chain::module_factory::MAKINA_FACTORY_V2),
        );
    }
    let verdict = if cfg.module == Address::ZERO {
        ModulePresence::NoAddressConfigured
    } else {
        match provider.get_code_at(cfg.module).await {
            Err(e) => {
                ModulePresence::Unreadable(format!("could not read code at that address: {e}"))
            }
            Ok(c) if c.is_empty() => absent(),
            Ok(_) => match factory {
                None => ModulePresence::ShapeUnasked,
                Some(f) => match IModuleFactory::new(f, provider)
                    .isMakinaXModule(cfg.module)
                    .call()
                    .await
                {
                    Ok(true) => ModulePresence::MakinaModule,
                    // Not the legacy factory's: a module this install has no record of may still be one
                    // created through Orbit's provider (a wallet set up by another install).
                    Ok(false) => match unrecorded_orbit_module_presence(provider, cfg).await {
                        Some(verdict) => {
                            return module_presence_check(
                                req,
                                &verdict,
                                cfg,
                                Some(crate::chain::module_factory::MAKINA_FACTORY_V2),
                            );
                        }
                        None => ModulePresence::ForeignContract,
                    },
                    Err(e) => ModulePresence::Unreadable(format!(
                        "code exists there but isMakinaXModule did not answer: {e}"
                    )),
                },
            },
        }
    };
    module_presence_check(req, &verdict, cfg, factory)
}

/// A configured module with no record in this install, judged against the provider recorded for its
/// chain, by the same rule as a recorded one (genuine and switched on by the Safe). `None` when the
/// chain has no recorded provider or the provider answers that the module isn't its own.
async fn unrecorded_orbit_module_presence(
    provider: &RootProvider,
    cfg: &MachineConfig,
) -> Option<ModulePresence> {
    use crate::chain::module_factory::{MAKINA_FACTORY_V2, ModuleSource, orbit_provider_for_chain};
    let orbit = crate::chain::chain_id_for(&cfg.chain).and_then(orbit_provider_for_chain)?;
    let source = ModuleSource::OrbitProvider {
        provider: orbit,
        factory: MAKINA_FACTORY_V2,
    };
    let genuine =
        crate::chain::module_factory::module_is_genuine(provider, cfg.module, cfg.safe, &source)
            .await;
    if genuine == Ok(false) {
        return None;
    }
    let enabled = crate::chain::module::ISafe::new(cfg.safe, provider)
        .isModuleEnabled(cfg.module)
        .call()
        .await
        .map_err(|e| e.to_string());
    Some(recorded_orbit_module_presence(genuine, enabled))
}

/// What a module this install recorded as created through Orbit's provider is, from code being there plus two reads.
/// It exists for this Safe only when genuine (isOrbitModule and safe()) and enabled; code the Safe has not enabled is [`ModulePresence::Occupied`].
/// Either read unanswered is unread, never a no.
pub fn recorded_orbit_module_presence(
    genuine: Result<bool, String>,
    enabled: Result<bool, String>,
) -> ModulePresence {
    match (genuine, enabled) {
        (Err(e), _) => ModulePresence::Unreadable(format!(
            "code exists there but whether it is this Safe's module could not be read: {e}"
        )),
        (_, Err(e)) => ModulePresence::Unreadable(format!(
            "code exists there but whether this Safe has it switched on could not be read: {e}"
        )),
        (Ok(true), Ok(true)) => ModulePresence::MakinaModule,
        (_, Ok(false)) => ModulePresence::Occupied,
        (Ok(false), Ok(true)) => ModulePresence::ForeignContract,
    }
}

/// What the chain said about `machines.<m>.module`, split out from the reads so the classification is testable without an RPC.
#[derive(Debug, Clone, PartialEq)]
pub enum ModulePresence {
    /// Pure config fact: no address to check. No chain read can improve it.
    NoAddressConfigured,
    /// Asked, and there is nothing there.
    NoContract,
    /// Nothing there yet, and this install recorded that the owner's setup approval creates it.
    CreatedByApproval,
    /// Asked, and this factory created it.
    MakinaModule,
    /// Asked, and this factory did not create it; the remedy is the opposite of `NoContract`.
    ForeignContract,
    /// This Safe's planned module address (an OrbitProvider receipt) holds code the Safe has not switched on.
    /// Not this Safe's module: setup is prepared again at the next salt.
    Occupied,
    /// Code is there and no factory address has been measured for the chain,
    /// so whose it is went UNASKED. Not an answer in either direction.
    ShapeUnasked,
    /// A read failed. Never a confident negative.
    Unreadable(String),
}

/// Render a [`ModulePresence`] as a check. `NoContract` and `ForeignContract` are both `missing` with different fixes:
/// one says a module has to be created, the other says not to create a second one until the configured address is explained.
fn module_presence_check(
    req: &Requirement,
    verdict: &ModulePresence,
    cfg: &MachineConfig,
    factory: Option<Address>,
) -> Check {
    let module = format!("{:?}", cfg.module);
    match verdict {
        ModulePresence::MakinaModule => ok(
            req,
            match factory {
                Some(f) => format!("{module} is a module created by the factory at {f:?}"),
                None => format!("{module} is a MakinaX module"),
            },
        ),
        ModulePresence::NoAddressConfigured => missing(
            req,
            format!(
                "machines.{}.module is unset — this machine names no module at all",
                cfg.chain
            ),
            Fix {
                owner: Fixer::SafeOwner,
                action: "this Safe has no MakinaX module. Creating one is not a call Orbit \
                         can make today — see the onboarding plan's note for who must act"
                    .into(),
                params: serde_json::json!({ "safe": format!("{:?}", cfg.safe) }),
                where_: "config.toml".into(),
            },
        ),
        // The actor is a structured field and must agree with the action text: Makina must act, so `third_party_blockers` can produce a blocker from it.
        ModulePresence::NoContract => missing(
            req,
            format!("no contract at {module} — this Safe has no module yet"),
            Fix {
                owner: Fixer::Makina,
                action: "this Safe has no MakinaX module, and Orbit CANNOT create one: the \
                         factory's permissionless entry point is switched off (`freeDeployment` \
                         = false) and its other entry point is restricted to callers Makina \
                         authorises. Enabling either is a MAKINA decision — nothing you sign, \
                         and nothing in this machine's config, can change it. Ask Makina to \
                         enable free deployment on the ModuleFactory, or to authorise this \
                         machine's caller"
                    .into(),
                params: serde_json::json!({
                    "safe": format!("{:?}", cfg.safe),
                    "configured_module": module,
                }),
                where_: "Makina governance".into(),
            },
        ),
        ModulePresence::CreatedByApproval => missing(
            req,
            format!("no contract at {module} yet: the owner's setup approval creates it"),
            Fix {
                owner: Fixer::SafeOwner,
                action: crate::setup::MODULE_CREATED_BY_APPROVAL.into(),
                params: serde_json::json!({ "configured_module": module }),
                where_: "setup approval".into(),
            },
        ),
        ModulePresence::ForeignContract => missing(
            req,
            format!(
                "a contract exists at {module}, but the factory {} did not create it — this is \
                 NOT an uncreated module, it is a wrong address or a foreign contract",
                factory.map(|f| format!("{f:?}")).unwrap_or_default()
            ),
            Fix {
                owner: Fixer::SafeOwner,
                action:
                    "check this machine's `module` — it points at a contract the ModuleFactory \
                         has no record of. Do NOT create a second module until that address is \
                         explained"
                        .into(),
                params: serde_json::json!({
                    "configured_module": module,
                    "factory": factory.map(|f| format!("{f:?}")),
                }),
                where_: "config.toml".into(),
            },
        ),
        ModulePresence::Occupied => missing(
            req,
            format!(
                "a contract exists at {module}, but this Safe hasn't switched it on, so it is \
                 not this Safe's module"
            ),
            Fix {
                owner: Fixer::SafeOwner,
                action: crate::onboard::quick_setup::MODULE_OCCUPIED.into(),
                params: serde_json::json!({ "configured_module": module }),
                where_: "Orbit".into(),
            },
        ),
        // Neither `ok` (the label would outrun the measurement) nor `missing` (a working module would be told to create another).
        ModulePresence::ShapeUnasked => unverified(
            req,
            format!(
                "a contract exists at {module}, but no ModuleFactory address has been measured \
                 for chain `{}` — so whether it is a MakinaX module was NOT checked",
                cfg.chain
            ),
        ),
        ModulePresence::Unreadable(why) => unverified(req, format!("{module}: {why}")),
    }
}

/// CCTP's route registration, asked in CCTP's own terms.
///
/// The CCTP encoder has no route table: it maps a destination chain id to the Circle domain it sends to (`getCctpDomain(chain)`), and that mapping is the registration.
/// Compared for equality against the signed deployment's domain, never for non-zero: mainnet's Circle domain is 0.
///
/// A genuinely absent domain reverts with the name `CctpDomainNotRegistered` and only that is `missing`;
/// a bare revert (a selector the encoder lacks) or a transport error is `unverified`, with the reason kept.
async fn cctp_domain_check(
    req: &Requirement,
    provider: &RootProvider,
    enc: Address,
    dest_chain_id: u64,
    expected: u32,
) -> Check {
    let fix = |observed: Option<u32>| Fix {
        owner: Fixer::Makina,
        action: format!(
            "setCctpDomain({dest_chain_id}, {expected}) on encoder {enc:?} — restricted to \
             Makina; the signed bridge configuration declares Circle domain {expected} for \
             chain {dest_chain_id}"
        ),
        params: serde_json::json!({
            "encoder": format!("{enc:?}"),
            "bridge_id": crate::bridges::BridgeKind::CctpV2.id(),
            "dest_chain_id": dest_chain_id,
            "expected_domain": expected,
            "observed_domain": observed,
        }),
        where_: "Makina governance".into(),
    };
    match IBridgeEncoder::new(enc, provider)
        .getCctpDomain(U256::from(dest_chain_id))
        .call()
        .await
    {
        Ok(domain) if domain == expected => ok(
            req,
            format!(
                "encoder {enc:?} sends chain {dest_chain_id} to CCTP domain {domain}, as the \
                 signed bridge configuration declares"
            ),
        ),
        Ok(domain) => missing(
            req,
            format!(
                "encoder {enc:?} sends chain {dest_chain_id} to CCTP domain {domain}, but the \
                 signed bridge configuration declares domain {expected} — a send would reach the \
                 wrong Circle domain"
            ),
            fix(Some(domain)),
        ),
        Err(e) => {
            let decoded = crate::chain::taxonomy::decode_contract_error(&e);
            if decoded.code == "cctp_domain_not_registered" {
                missing(
                    req,
                    format!(
                        "chain {dest_chain_id} has no CCTP domain registered on encoder {enc:?} \
                         (CctpDomainNotRegistered) — sendOutBridgeTransfer would revert"
                    ),
                    fix(None),
                )
            } else {
                unverified(
                    req,
                    format!(
                        "getCctpDomain({dest_chain_id}) on encoder {enc:?} could not be read: {}",
                        decoded.explanation
                    ),
                )
            }
        }
    }
}

/// Probe one requirement. Split out of `run_checks`'s loop so the probes can run concurrently.
async fn check_one(
    req: &Requirement,
    provider: &RootProvider,
    providers: &Providers,
    module: &IMakinaXModule::IMakinaXModuleInstance<&RootProvider>,
    oracle: &IOracleRegistry::IOracleRegistryInstance<&RootProvider>,
    machine: &str,
    settings: &Settings,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    now_unix: u64,
    swapper_scan: Option<&crate::chain::swappers::Scan>,
) -> Check {
    match req {
        Requirement::ModuleExists => {
            module_exists_check(req, provider, cfg, &settings.state_dir()).await
        }
        // A Safe with no rootfile is a legal end state (the free tier's swaps execute through the module without consulting allowedInstrRoot),
        // so the root check is deliberately not this Safe's to satisfy: `out_of_scope` is reported, never counted against ready, and names what a root would add.
        // Scoped to the placeholder library and an unconfigured rootfile together: a configured rootfile that failed to load reports through the ordinary arms.
        Requirement::RootMatches if lib.is_placeholder() && cfg.rootfile.is_none() => Check {
            requirement: label(req),
            // `missing`, because the root genuinely is; `out_of_scope` says the absence is deliberate and unscored. `Ok` would claim a match that `verify::matches` refuses for zero roots.
            status: CheckStatus::Missing,
            detail: "this safe deliberately has no instruction root. swaps are module-native \
                     (no root is consulted). Corridor packages compose without a mandate: \
                     install_package starter-kit + basic-ops → compose_root (no mandate) → \
                     the owner signs setAllowedInstrRoot. A paid yield root is \
                     install_package the paid package after check_now, then \
                     propose_global_mandate, then compose_root (venue compose refuses before \
                     a mandate is drafted)"
                .into(),
            fix: None,
            out_of_scope: Some(
                "unrooted by configuration: no [safes.*].rootfile is set, and the FREE tier's \
                 swap-only operation never reads allowedInstrRoot"
                    .into(),
            ),
        },
        Requirement::RootMatches => match root_check(provider, cfg.module, lib.root()).await {
            // An ok must disclose the limit of what it proves: the rootfile loaded here is the whitelist the module enforces,
            // but nothing says the whitelisted instructions would succeed. `compose_root` proves executability on a fork at composition time, and that proof does not travel.
            (_, RootMatch::Known(true)) => ok(req, format!(
                "on-chain allowedInstrRoot matches loaded rootfile ({:?}), so the whitelist \
                 Orbit loaded is the one the module enforces. NOTE: this proves the root is \
                 AUTHORIZED, not that any instruction under it would EXECUTE — a root matches \
                 just as exactly when the vault it points at is dead or the protocol changed \
                 underneath it, and every instruction reverts. Executability is proven on a fork \
                 by compose_root, at composition time; nothing re-proves it as the world moves",
                lib.root()
            )),
            (Some(onchain), RootMatch::Known(false)) => root_mismatch(
                req,
                lib.root(),
                &onchain,
                cfg.module,
                crate::onboard::zero_root_update::waiting_update_root(
                    &settings.state_dir(),
                    machine,
                    cfg.safe,
                    cfg.module,
                ),
            ),
            (onchain, _) => unverified(req, onchain.unwrap_or_else(|| "root read failed".into())),
        },
        Requirement::OperatingMode { expected } => match operating_mode_label(provider, cfg.module).await {
            Some(mode) => match expected {
                Some(exp) if !exp.eq_ignore_ascii_case(&mode) => missing(
                    req,
                    format!("operatingMode is {mode}, expected {exp} (machines.{machine}.expected_operating_mode)"),
                    safe_owner_fix(
                        format!("switch the operating mode to {exp} (module {:?})", cfg.module),
                        serde_json::json!({ "current": mode, "expected": exp }),
                    ),
                ),
                _ => ok(req, format!("operatingMode = {mode}")),
            },
            None => unverified(req, "neither operatingMode() nor lockdownMode() callable"),
        },
        Requirement::NotPaused => match module.paused().call().await {
            Ok(false) => ok(req, "not paused"),
            Ok(true) => missing(
                req,
                "module is paused",
                safe_owner_fix("unpause() — Safe-only; a guardian may have paused deliberately, check why first".into(),
                    serde_json::json!({ "module": format!("{:?}", cfg.module) })),
            ),
            Err(e) => unverified(req, e.to_string()),
        },
        Requirement::NotSuspended => match module.suspendedByProvider().call().await {
            Ok(false) => ok(req, "not suspended by provider"),
            Ok(true) => missing(
                req,
                "suspendedByProvider is set",
                Fix { owner: Fixer::Provider, action: "contact the provider to lift the suspension".into(), params: serde_json::json!({}), where_: "provider".into() },
            ),
            Err(e) => unverified(req, e.to_string()),
        },
        Requirement::AccountingCurrencySet => match module.accountingCurrency().call().await {
            Ok(a) if a == Address::ZERO => ok(req, "accountingCurrency = oracle USD reference (address(0))"),
            Ok(a) => ok(req, format!("accountingCurrency = {a:?}")),
            Err(e) => unverified(req, e.to_string()),
        },
        Requirement::FallbackHandlerSet => fallback_handler_check(req, provider, cfg).await,
        Requirement::BridgeLanesUnverified { reason, .. } => unverified(req, reason.clone()),
        Requirement::OperatorAuthorized { operator } => match module.isOperator(*operator).call().await {
            Ok(true) => ok(req, format!("{operator:?} is an operator")),
            Ok(false) => missing(
                req,
                format!("{operator:?} is NOT an operator"),
                safe_owner_fix(format!("addOperator({operator:?})"), serde_json::json!({ "operator": format!("{operator:?}"), "module": format!("{:?}", cfg.module) })),
            ),
            Err(e) => unverified(req, e.to_string()),
        },
        Requirement::GuardianAuthorized { guardian, .. } => match module.isGuardian(*guardian).call().await {
            Ok(true) => ok(req, format!("{guardian:?} is a guardian")),
            Ok(false) => missing(
                req,
                format!("{guardian:?} is NOT a guardian — the watchdog can detect but not pause"),
                safe_owner_fix(format!("addGuardian({guardian:?})"), serde_json::json!({ "guardian": format!("{guardian:?}"), "module": format!("{:?}", cfg.module) })),
            ),
            Err(e) => unverified(req, e.to_string()),
        },
        // A route the root needs for which no package declaration reached this probe: nothing to compare against,
        // so this reports what the module carries and reaches no verdict. `requirements::package_quality_warnings` supplies the attribution; this supplies the on-chain facts.
        Requirement::FeedRoute { token } => match oracle.isFeedRouteRegistered(*token).call().await {
            Ok(true) => {
                let obs = crate::setup::conformance::observe_route(provider, cfg.module, cfg.safe, *token, now_unix).await;
                // Registered is not answering: compare the aggregator's answer age against the module's own declared staleness threshold (see `stale_against_declared`).
                let stale = crate::setup::conformance::stale_against_declared(&obs);
                if stale.is_empty() {
                    ok(req, format!("feed route registered for {token:?}: {}", obs.summary()))
                } else {
                    missing(
                        req,
                        format!(
                            "feed route registered for {token:?}, and it is NOT ANSWERING within the module's own terms — {}. Full observation: {}",
                            stale.join("; "),
                            obs.summary()
                        ),
                        // Orbit names the breach and the decision, never a replacement aggregator: that is the governor's call.
                        safe_owner_fix(
                            format!(
                                "the route for {token:?} does not satisfy the staleness threshold this module declares for it. Either the aggregator has stopped publishing (check it, and whether it is deprecated) or the declared threshold is tighter than its real cadence — both are resolved with setFeedRoute, and which one is right is the position governor's call, not Orbit's"
                            ),
                            // STALE_ROUTE_KEY: reported and counted against `ready`, never a hard refusal: the execute gate has no notion of direction,
                            // so blocking would block exits during oracle lag. Claims fail closed; exits fail open.
                            serde_json::json!({
                                "token": format!("{token:?}"),
                                "module": format!("{:?}", cfg.module),
                                "stale_legs": stale,
                                crate::setup::STALE_ROUTE_KEY:
                                    "the aggregator is behind the module's own staleness threshold — reported, and deliberately NOT gating execution: refusing would block exits on a data condition",
                            }),
                        ),
                    )
                }
            }
            // Decode, then decide: a typed PriceFeedRouteNotRegistered is the module answering "nothing registered", the same as `Ok(false)`.
            Ok(false) => missing(
                req,
                format!("no price feed route for {token:?} — valuation (and any action touching it) will revert PriceFeedRouteNotRegistered"),
                safe_owner_fix(
                    format!("setFeedRoute({token:?}, <feed1>, <staleness1>, <feed2>, <staleness2>)"),
                    serde_json::json!({ "token": format!("{token:?}"), "module": format!("{:?}", cfg.module) }),
                ),
            ),
            Err(e) if crate::setup::conformance::route_not_registered(&e) => missing(
                req,
                format!("no price feed route for {token:?} — the module reverted PriceFeedRouteNotRegistered, which is a decisive answer, not a failed read"),
                safe_owner_fix(
                    format!("setFeedRoute({token:?}, <feed1>, <staleness1>, <feed2>, <staleness2>)"),
                    serde_json::json!({ "token": format!("{token:?}"), "module": format!("{:?}", cfg.module) }),
                ),
            ),
            Err(e) => unverified(req, e.to_string()),
        },
        Requirement::SwapperTargets { adapter, swapper_id } => match module.getSwapperTargets(*swapper_id).call().await {
            Ok(t) if t.approvalTarget != Address::ZERO && t.executionTarget != Address::ZERO =>
                ok(req, format!("swapper {swapper_id} ({adapter}): approval={:?} execution={:?}", t.approvalTarget, t.executionTarget)),
            Ok(_) => missing(
                req,
                format!("swapper id {swapper_id} (config adapter `{adapter}`) has zero targets on-chain"),
                safe_owner_fix(
                    format!("setSwapperTargets({swapper_id}, <router>, <router>) — get_swap_quote reports the adapter's current router"),
                    serde_json::json!({ "swapper_id": swapper_id, "adapter": adapter, "module": format!("{:?}", cfg.module) }),
                ),
            ),
            Err(e) => unverified(req, e.to_string()),
        },
        // The local half, scanned once per report: the requirement list holds one per declared swapperId, all asking the same question of the same module.
        Requirement::SwapperMapping { swapper_id, router } => match swapper_scan {
            Some(scan) => swapper_mapping_check(req, machine, cfg, *swapper_id, *router, scan),
            // Unreachable in practice (`run_checks` scans whenever a SwapperMapping is present); `unverified` rather than a panic, since a missing scan is "we did not look".
            None => unverified(req, "the swapperId scan was not performed for this report"),
        },
        // Resolved through `module.registry()`; the module itself has no getBridgeEncoder.
        Requirement::BridgeEncoder { bridge_id } => match resolve_bridge_encoder(provider, cfg.module, *bridge_id).await {
            Ok(Some(enc)) => ok(req, format!("{}: encoder {enc:?} (via module.registry())", crate::bridges::BridgeKind::describe_id(*bridge_id))),
            Ok(None) => missing(
                req,
                format!("the registry has no encoder for {} — sendOutBridgeTransfer on this lane cannot work until Makina registers one", crate::bridges::BridgeKind::describe_id(*bridge_id)),
                Fix { owner: Fixer::Makina, action: format!("register an encoder for {} on the registry this module points at", crate::bridges::BridgeKind::describe_id(*bridge_id)), params: serde_json::json!({ "bridge_id": bridge_id, "module": format!("{:?}", cfg.module) }), where_: "Makina governance".into() },
            ),
            Err(e) => unverified(req, e),
        },
        Requirement::BridgeRoute { bridge_id, input_token, dest_chain_id, output_token } => {
            match resolve_bridge_encoder(provider, cfg.module, *bridge_id).await {
                // CCTP has no route table (see `cctp_domain_check`). The expected domain is the installed signed bridge configuration's;
                // without one there is nothing to compare against, and that is reported as such rather than as a verdict.
                Ok(Some(enc)) if *bridge_id == crate::bridges::BridgeKind::CctpV2.id() => {
                    let installed = crate::packages::registry::PackageRegistry::new(settings.registry_dir()).list(machine).unwrap_or_default();
                    let scope = crate::bridges::selection::BridgeScope::read(provider, &cfg.chain, cfg.module, &installed).await;
                    match crate::bridges::metadata::route_for_machine(settings, machine, &scope, *dest_chain_id) {
                        Ok(route) => cctp_domain_check(req, provider, enc, *dest_chain_id, route.destination.domain).await,
                        Err(e) => unverified(
                            req,
                            format!("the CCTP domain chain {dest_chain_id} should map to is not known — no installed signed bridge configuration declares this path ({e}) — so encoder {enc:?} cannot be checked against anything"),
                        ),
                    }
                }
                Ok(Some(enc)) => {
                    match IBridgeEncoder::new(enc, provider).isRouteRegistered(*input_token, U256::from(*dest_chain_id), *output_token).call().await {
                        Ok(true) => ok(req, format!("route registered on encoder {enc:?}: {input_token:?} -> chain {dest_chain_id} {output_token:?}")),
                        Ok(false) => missing(
                            req,
                            format!("route NOT registered on encoder {enc:?}: {input_token:?} -> chain {dest_chain_id} {output_token:?} — sendOutBridgeTransfer would revert RouteNotRegistered"),
                            Fix { owner: Fixer::Makina, action: format!("register the route on encoder {enc:?} ({}): addRoute({input_token:?}, {dest_chain_id}, {output_token:?}) — addRoute is `restricted`", crate::bridges::BridgeKind::describe_id(*bridge_id)), params: serde_json::json!({ "encoder": format!("{enc:?}"), "bridge_id": bridge_id, "input_token": format!("{input_token:?}"), "dest_chain_id": dest_chain_id, "output_token": format!("{output_token:?}") }), where_: "Makina governance".into() },
                        ),
                        Err(e) => unverified(req, format!("isRouteRegistered on {enc:?}: {e}")),
                    }
                }
                Ok(None) => unverified(req, "no encoder registered for this bridgeId — the route is unverifiable until there is one"),
                Err(e) => unverified(req, e),
            }
        }
        Requirement::BridgeRecipient { bridge_id: _, dest_chain_id, recipient } => {
            match module.isWhitelistedRecipient(U256::from(*dest_chain_id), *recipient).call().await {
                Ok(true) => ok(req, format!("recipient {recipient:?} whitelisted for chain {dest_chain_id}")),
                Ok(false) => {
                    // Never offer to allow one of Orbit's own wallets, and offer nothing when the wallet list can't be read.
                    if let Err(why) = crate::held_addresses::refuse_static(settings, None, *recipient) {
                        return missing(
                            req,
                            format!("recipient {recipient:?} NOT whitelisted for destination chain {dest_chain_id}"),
                            safe_owner_fix(
                                why.to_string(),
                                serde_json::json!({ "dest_chain_id": dest_chain_id, "recipient": format!("{recipient:?}"), "refused": true }),
                            ),
                        );
                    }
                    use alloy::sol_types::SolCall;
                    let calldata = IMakinaXModule::addRecipientCall { destinationChainId: U256::from(*dest_chain_id), recipient: *recipient }.abi_encode();
                    missing(
                        req,
                        format!("recipient {recipient:?} NOT whitelisted for destination chain {dest_chain_id}"),
                        safe_owner_fix(
                            format!("addRecipient({dest_chain_id}, {recipient:?}); Tx Builder: to={:?}, data=0x{}", cfg.module, alloy::primitives::hex::encode(&calldata)),
                            serde_json::json!({ "dest_chain_id": dest_chain_id, "recipient": format!("{recipient:?}"), "module": format!("{:?}", cfg.module), "calldata": format!("0x{}", alloy::primitives::hex::encode(&calldata)) }),
                        ),
                    )
                }
                Err(e) => unverified(req, e.to_string()),
            }
        }
        Requirement::BridgeLossCap { bridge_id } => match module.getMaxBridgeLossBps(*bridge_id).call().await {
            Ok(v) if v > U256::ZERO => ok(req, format!("maxBridgeLossBps({bridge_id}) = {v}")),
            Ok(_) => {
                use alloy::sol_types::SolCall;
                let calldata = IMakinaXModule::setMaxBridgeLossBpsCall { bridgeId: *bridge_id, maxLossBps: U256::from(50u64) }.abi_encode();
                missing(
                    req,
                    format!("maxBridgeLossBps({bridge_id}) = 0 — WALLED/FENCED bridge sends revert without a loss cap"),
                    safe_owner_fix(
                        format!("setMaxBridgeLossBps({bridge_id}, <bps, e.g. 50>); Tx Builder: to={:?}, data=0x{} (encodes 50 bps — adjust deliberately)", cfg.module, alloy::primitives::hex::encode(&calldata)),
                        serde_json::json!({ "bridge_id": bridge_id, "suggested_bps": 50, "module": format!("{:?}", cfg.module), "calldata_50bps": format!("0x{}", alloy::primitives::hex::encode(&calldata)) }),
                    ),
                )
            }
            Err(e) => unverified(req, e.to_string()),
        },
        // A fresh module ships all three loss caps at 0 bps (tolerate no loss), which reverts every position change and swap with `max_value_loss_exceeded`.
        // A cooldown of 0 lets a guarded action repeat every block; the value is the recorded choice, and with none the fix is the question.
        Requirement::ModuleCooldown {
            kind,
            chosen_seconds,
        } => {
            use crate::setup::cooldowns::CooldownKind;
            let read = match kind {
                CooldownKind::Swap => module.swapCooldownDuration().call().await,
                CooldownKind::Instruction => module.instrCooldownDuration().call().await,
            };
            match read {
                Ok(v) if v > U256::ZERO => ok(req, format!("{} wait = {v} s", kind.label())),
                Ok(_) => missing(
                    req,
                    kind.not_set(),
                    crate::setup::cooldowns::verify_fix(*kind, *chosen_seconds, cfg.module),
                ),
                Err(e) => unverified(req, e.to_string()),
            }
        }
        Requirement::PositionLossCap { kind } => {
            use crate::setup::requirements::LossCapKind;
            let read = match kind {
                LossCapKind::PositionIncrease => module.maxPositionIncreaseLossBps().call().await,
                LossCapKind::PositionDecrease => module.maxPositionDecreaseLossBps().call().await,
                LossCapKind::Swap => module.maxSwapLossBps().call().await,
            };
            match read {
                Ok(v) if v > U256::ZERO => ok(req, format!("{}() = {v} bps", kind.label())),
                Ok(_) => missing(
                    req,
                    format!(
                        "{} loss cap = 0 bps — a fresh module ships this at zero, which tolerates \
                         NO loss and therefore reverts every affected action with \
                         max_value_loss_exceeded. compose_root reads these caps from chain, so \
                         this also blocks composition.",
                        kind.label()
                    ),
                    safe_owner_fix(
                        format!(
                            "{} with a bps value (Orbit's onboarding batch plans {} bps by \
                             default — review it before signing)",
                            kind.setter(),
                            LossCapKind::DEFAULT_BPS
                        ),
                        serde_json::json!({
                            "cap": kind.label(),
                            "setter": kind.setter(),
                            "suggested_bps": LossCapKind::DEFAULT_BPS,
                            "module": format!("{:?}", cfg.module),
                        }),
                    ),
                ),
                Err(e) => unverified(req, e.to_string()),
            }
        }
        Requirement::DestSafeConsistent { dest_chain, dest_safe, dest_module } => {
            match providers.get(dest_chain) {
                Err(e) => unverified(req, format!("no provider for destination chain {dest_chain}: {e}")),
                Ok(dest_provider) => {
                    let src = ISafe::new(cfg.safe, provider);
                    let dst = ISafe::new(*dest_safe, dest_provider);
                    let reads = async {
                        let so = src.getOwners().call().await.map_err(|e| e.to_string())?;
                        let st = src.getThreshold().call().await.map_err(|e| e.to_string())?;
                        let dof = dst.getOwners().call().await.map_err(|e| e.to_string())?;
                        let dt = dst.getThreshold().call().await.map_err(|e| e.to_string())?;
                        let enabled = dst.isModuleEnabled(*dest_module).call().await.map_err(|e| e.to_string())?;
                        Ok::<_, String>((so, st, dof, dt, enabled))
                    };
                    match reads.await {
                        Err(e) => unverified(req, e),
                        Ok((mut so, st, mut dof, dt, enabled)) => {
                            so.sort(); dof.sort();
                            let mut problems = Vec::new();
                            if so != dof { problems.push(format!("owner wallets differ (src {so:?} vs dest {dof:?})")); }
                            if st != dt { problems.push(format!("threshold differs (src {st} vs dest {dt})")); }
                            if !enabled { problems.push(format!("module {dest_module:?} NOT enabled on destination Safe")); }
                            if problems.is_empty() {
                                ok(req, format!("destination Safe {dest_safe:?} on {dest_chain}: owner wallets and threshold match, module enabled"))
                            } else {
                                missing(
                                    req,
                                    format!("destination Safe {dest_safe:?} on {dest_chain}: {}", problems.join("; ")),
                                    safe_owner_fix(
                                        format!("align the destination Safe on {dest_chain}: {}", problems.join("; ")),
                                        serde_json::json!({ "dest_chain": dest_chain, "dest_safe": format!("{dest_safe:?}"), "problems": problems }),
                                    ),
                                )
                            }
                        }
                    }
                }
            }
        }
        // A pure config fact (chain::chain_id_for could not resolve dest_chain): `missing` unconditionally, the Safe owner's config.toml to fix.
        Requirement::BridgeIntentInvalid { bridge_id, dest_chain } => missing(
            req,
            format!("machines.{machine}.bridge_intents: dest_chain \"{dest_chain}\" is not a known chain name (chain_id_for returned none)"),
            Fix {
                owner: Fixer::SafeOwner,
                action: format!("fix machines.{machine}.bridge_intents: dest_chain \"{dest_chain}\" is not a known chain name (chain_id_for returned none)"),
                params: serde_json::json!({ "bridge_id": bridge_id, "dest_chain": dest_chain }),
                where_: "config.toml".into(),
            },
        ),
        // Package-declared requirement: generic eth_call check; a failed expectation renders the manifest's exact `set` call as the fix. Transport failure stays `unverified`.
        Requirement::Declared { package_id, req: declared, suspect_vault_share, .. } => {
            declared_check(provider, cfg, req, package_id, declared, *suspect_vault_share).await
        }
    }
}

/// The module-presence classification, offline: "could not look" must never read as "looked and it is not there".
#[cfg(test)]
mod cctp_domain_probe {
    use super::*;
    use alloy::{
        providers::{Provider, ProviderBuilder, mock::Asserter},
        sol_types::{SolError, SolValue},
    };

    /// The encoder both Base's and mainnet's registries return for bridgeId 3.
    const ENC: Address = alloy::primitives::address!("97430094dA8C0e37830834cf77e5D29baBb2347f");

    fn req() -> Requirement {
        Requirement::BridgeRoute {
            bridge_id: 3,
            input_token: Address::ZERO,
            dest_chain_id: 999,
            output_token: Address::ZERO,
        }
    }
    /// A revert with data (`push_failure_msg` carries only a string, so `as_revert_data()` sees nothing and the named path would go unexercised).
    fn revert_payload(encoded: &[u8]) -> alloy::rpc::json_rpc::ErrorPayload {
        alloy::rpc::json_rpc::ErrorPayload {
            code: 3,
            message: "execution reverted".into(),
            data: Some(
                serde_json::value::to_raw_value(&format!("0x{}", alloy::hex::encode(encoded)))
                    .unwrap(),
            ),
        }
    }
    fn answering(domain: u32) -> RootProvider {
        let a = Asserter::new();
        a.push_success(&alloy::hex::encode_prefixed(
            U256::from(domain).abi_encode(),
        ));
        ProviderBuilder::new().connect_mocked_client(a).erased()
    }
    fn failing(payload: alloy::rpc::json_rpc::ErrorPayload) -> RootProvider {
        let a = Asserter::new();
        a.push_failure(payload);
        ProviderBuilder::new().connect_mocked_client(a).erased()
    }
    fn failing_transport(msg: &'static str) -> RootProvider {
        let a = Asserter::new();
        a.push_failure_msg(msg);
        ProviderBuilder::new().connect_mocked_client(a).erased()
    }

    /// The live answer for HyperEVM on both chains, against the signed value.
    #[tokio::test]
    async fn the_declared_domain_is_ok() {
        let c = cctp_domain_check(&req(), &answering(19), ENC, 999, 19).await;
        assert_eq!(c.status, CheckStatus::Ok, "{c:?}");
        assert!(c.fix.is_none(), "{c:?}");
    }

    /// Mainnet's Circle domain is 0: an encoder answering 0 for a mainnet destination is registered, so a non-zero test would refuse every route into mainnet.
    #[tokio::test]
    async fn mainnet_domain_zero_is_registered_not_absent() {
        let mainnet = Requirement::BridgeRoute {
            bridge_id: 3,
            input_token: Address::ZERO,
            dest_chain_id: 1,
            output_token: Address::ZERO,
        };
        let c = cctp_domain_check(&mainnet, &answering(0), ENC, 1, 0).await;
        assert_eq!(c.status, CheckStatus::Ok, "zero is mainnet's domain: {c:?}");
    }

    /// A disagreement between chain and signed configuration is `missing`,
    /// owned by Makina, and names BOTH domains so the reader can tell which
    /// side to doubt.
    #[tokio::test]
    async fn a_different_domain_is_missing_and_names_both() {
        let c = cctp_domain_check(&req(), &answering(6), ENC, 999, 19).await;
        assert_eq!(c.status, CheckStatus::Missing, "{c:?}");
        let fix = c
            .fix
            .as_ref()
            .expect("a verified disagreement carries a fix");
        assert_eq!(fix.owner, Fixer::Makina, "{fix:?}");
        assert!(
            fix.action.contains("setCctpDomain(999, 19)"),
            "{}",
            fix.action
        );
        assert_eq!(fix.params["expected_domain"], 19);
        assert_eq!(fix.params["observed_domain"], 6);
        let rendered = format!("{c:?}");
        assert!(
            rendered.contains("domain 6") && rendered.contains("domain 19"),
            "{rendered}"
        );
    }

    /// The named revert is the ONE failure that is a fact about the route.
    #[tokio::test]
    async fn a_named_revert_is_missing_with_a_makina_fix() {
        let named = crate::chain::taxonomy::IMakinaXErrors::CctpDomainNotRegistered {}.abi_encode();
        let c = cctp_domain_check(&req(), &failing(revert_payload(&named)), ENC, 999, 19).await;
        assert_eq!(c.status, CheckStatus::Missing, "{c:?}");
        let fix = c.fix.as_ref().expect("fix");
        assert_eq!(fix.owner, Fixer::Makina);
        assert!(
            fix.action.contains("setCctpDomain(999, 19)"),
            "{}",
            fix.action
        );
        assert!(fix.params["observed_domain"].is_null(), "{:?}", fix.params);
        assert!(
            format!("{c:?}").contains("CctpDomainNotRegistered"),
            "{c:?}"
        );
    }

    /// A bare revert is the encoder saying "no such function", and a transport error is the RPC; neither is a verdict about the route.
    #[tokio::test]
    async fn a_bare_revert_and_a_transport_error_are_unverified_not_verdicts() {
        for (label, provider) in [
            ("bare revert, empty data", failing(revert_payload(&[]))),
            ("transport failure", failing_transport("connection refused")),
        ] {
            let c = cctp_domain_check(&req(), &provider, ENC, 999, 19).await;
            assert_eq!(c.status, CheckStatus::Unverified, "{label}: {c:?}");
            assert!(
                c.fix.is_none(),
                "{label}: an unread state has no fix: {c:?}"
            );
            let rendered = format!("{c:?}");
            assert!(
                rendered.contains("could not be read") && !rendered.contains("not registered"),
                "{label} must not read as a registration verdict: {rendered}"
            );
        }
    }
}

#[cfg(test)]
mod u2_module_presence {
    use super::*;
    use crate::setup::CheckStatus;

    fn cfg_with(module: Address, chain: &str) -> MachineConfig {
        let mut c =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        c.module = module;
        c.chain = chain.into();
        c
    }

    fn check(v: ModulePresence, module: Address) -> Check {
        let cfg = cfg_with(module, "base");
        let factory = crate::chain::module_factory::measured_factory_for_chain(8453);
        module_presence_check(&Requirement::ModuleExists, &v, &cfg, factory)
    }

    const SOMEWHERE: Address =
        alloy::primitives::address!("00000000000000000000000000000000000000aa");

    /// A failed read and an empty address are opposite in meaning: "there is no module" sends an operator to create one, so one is never reported as the other.
    #[test]
    fn unreadable_is_never_reported_as_absent() {
        let unreadable = check(ModulePresence::Unreadable("rpc timeout".into()), SOMEWHERE);
        assert_eq!(
            unreadable.status,
            CheckStatus::Unverified,
            "a read that failed is UNVERIFIED — a confident negative here would tell an operator \
             with a working module that they have none"
        );
        assert!(
            unreadable.fix.is_none(),
            "there is nothing to fix until we can look"
        );

        let absent = check(ModulePresence::NoContract, SOMEWHERE);
        assert_eq!(absent.status, CheckStatus::Missing);
        assert_ne!(
            unreadable.status, absent.status,
            "asked-and-empty and could-not-ask must not collapse"
        );
    }

    /// `NoContract` and `ForeignContract` are both `missing` with opposite fixes; collapsing them would turn a typo'd config into an instruction to deploy a second module.
    #[test]
    fn a_foreign_contract_is_not_an_uncreated_module() {
        let foreign = check(ModulePresence::ForeignContract, SOMEWHERE);
        assert_eq!(foreign.status, CheckStatus::Missing);
        let fix = foreign.fix.expect("a wrong address is fixable");
        assert!(
            fix.action.contains("Do NOT create a second module"),
            "the remedy is the opposite of the uncreated case: {}",
            fix.action
        );

        let absent = check(ModulePresence::NoContract, SOMEWHERE).fix.unwrap();
        assert!(
            !absent.action.contains("Do NOT create"),
            "and the uncreated case must not inherit that warning: {}",
            absent.action
        );
        assert_ne!(
            fix.action, absent.action,
            "two states that share a status must not share a remedy"
        );
    }

    /// Code existing is not the module existing. Where the shape question cannot be asked it is reported unasked:
    /// `ok` would overstate, `missing` would send a working machine to redeploy.
    #[test]
    fn an_unasked_shape_question_is_not_an_answer_in_either_direction() {
        let unasked = check(ModulePresence::ShapeUnasked, SOMEWHERE);
        assert_eq!(unasked.status, CheckStatus::Unverified);
        assert!(
            unasked.detail.contains("NOT checked"),
            "it has to SAY the question went unasked, or an operator reads unverified as a flake: {}",
            unasked.detail
        );

        // Non-vacuity: the question is asked and answered on a chain we have measured, so the test cannot pass against a probe that asks nothing.
        assert!(
            crate::chain::module_factory::measured_factory_for_chain(8453).is_some(),
            "Base has a measured factory"
        );
        assert_eq!(
            check(ModulePresence::MakinaModule, SOMEWHERE).status,
            CheckStatus::Ok
        );
    }

    /// No address at all is a pure config fact: `missing` unconditionally rather than `unverified`, like `BridgeIntentInvalid`.
    #[test]
    fn an_unset_module_is_a_config_fact_not_a_chain_question() {
        let c = check(ModulePresence::NoAddressConfigured, Address::ZERO);
        assert_eq!(c.status, CheckStatus::Missing);
        assert_eq!(
            c.fix.expect("nameable").where_,
            "config.toml",
            "nothing on chain can answer this one"
        );
    }

    /// A chain we have not measured must answer `None` rather than reusing a measured chain's address;
    /// chain-identical encoders are an observation recorded in `bridges/mod.rs`, not a rule that transfers.
    #[test]
    fn no_factory_address_is_assumed_for_an_unmeasured_chain() {
        use crate::chain::module_factory::{MEASURED_FACTORIES, measured_factory_for_chain};
        // Driven off the one table, so a chain added there cannot silently
        // fail to be covered by either half of this test.
        for (id, _) in MEASURED_FACTORIES {
            assert!(
                measured_factory_for_chain(*id).is_some(),
                "chain {id} is in MEASURED_FACTORIES and must resolve"
            );
        }
        for unmeasured in [10u64, 42161, 137, 8_453_000] {
            assert!(
                !MEASURED_FACTORIES.iter().any(|(id, _)| id == &unmeasured),
                "test bug: chain {unmeasured} IS measured, so it cannot stand for an \
                 unmeasured one"
            );
            assert!(
                measured_factory_for_chain(unmeasured).is_none(),
                "chain {unmeasured} was never measured, so the honest answer is `we do not know`"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{CheckStatus, requirements};

    fn answered(req: &Requirement) -> Check {
        Check {
            requirement: label(req),
            status: CheckStatus::Ok,
            detail: String::new(),
            fix: None,
            out_of_scope: None,
        }
    }

    /// One busy moment of the endpoint recovers by itself: only the unread requirement is read again,
    /// once, and its answer replaces the unread one.
    #[tokio::test]
    async fn one_unread_check_is_read_again_once_and_recovers() {
        let reqs = vec![
            Requirement::RootMatches,
            Requirement::FeedRoute {
                token: Address::ZERO,
            },
        ];
        let first = vec![answered(&reqs[0]), unverified(&reqs[1], "rate limited")];
        let asked = std::cell::RefCell::new(Vec::new());
        let checks = reread_unread(
            first,
            &reqs,
            std::time::Duration::ZERO,
            |again: Vec<Requirement>| {
                asked.borrow_mut().push(again.clone());
                async move { again.iter().map(answered).collect() }
            },
        )
        .await;
        assert_eq!(*asked.borrow(), vec![vec![reqs[1].clone()]]);
        assert!(
            checks.iter().all(|c| c.status == CheckStatus::Ok),
            "{checks:?}"
        );
    }

    /// Reads that keep failing stay unread after the one retry (no loop), and nothing is read again
    /// when everything answered the first time.
    #[tokio::test]
    async fn reads_that_keep_failing_stay_unread_after_one_retry() {
        let reqs = vec![Requirement::FeedRoute {
            token: Address::ZERO,
        }];
        let calls = std::cell::Cell::new(0);
        let checks = reread_unread(
            vec![unverified(&reqs[0], "rate limited")],
            &reqs,
            std::time::Duration::ZERO,
            |again: Vec<Requirement>| {
                calls.set(calls.get() + 1);
                async move {
                    again
                        .iter()
                        .map(|r| unverified(r, "rate limited"))
                        .collect()
                }
            },
        )
        .await;
        assert_eq!(calls.get(), 1);
        assert_eq!(checks[0].status, CheckStatus::Unverified);

        let untouched = reread_unread(
            vec![answered(&reqs[0])],
            &reqs,
            std::time::Duration::ZERO,
            |again: Vec<Requirement>| {
                calls.set(calls.get() + 1);
                async move { again.iter().map(answered).collect() }
            },
        )
        .await;
        assert_eq!(
            calls.get(),
            1,
            "nothing was unread, so nothing is read again"
        );
        assert_eq!(untouched[0].status, CheckStatus::Ok);
    }

    /// #75: a mismatch where the chain already runs the waiting reviewed update tells the host
    /// agent to finalize it, never the owner to rotate back to the loaded (old) root. Any other
    /// mismatch keeps the rotate advice.
    #[test]
    fn a_root_update_awaiting_finalize_is_never_rotated_back() {
        let req = Requirement::RootMatches;
        let old = B256::repeat_byte(0x11);
        let new = B256::repeat_byte(0x22);
        let onchain = format!("{new:?}");

        let c = root_mismatch(&req, old, &onchain, Address::ZERO, Some(new));
        assert_eq!(c.status, CheckStatus::Missing);
        let fix = c.fix.expect("a fix");
        assert_eq!(fix.owner, Fixer::HostAgent);
        assert!(fix.action.contains("finalize_root_update"));
        assert!(!fix.action.contains("setAllowedInstrRoot"));

        for waiting in [None, Some(B256::repeat_byte(0x33))] {
            let c = root_mismatch(&req, old, &onchain, Address::ZERO, waiting);
            let fix = c.fix.expect("a fix");
            assert_eq!(fix.owner, Fixer::SafeOwner);
            assert!(fix.action.contains("setAllowedInstrRoot"));
        }
    }

    /// The `FallbackHandlerSet` probe arm. An empty slot is `missing` with the Safe self-call fix in plain words;
    /// a set handler (any) is `ok`; a failed read is `unverified`, never `missing`.
    #[tokio::test]
    async fn the_fallback_handler_arm_reads_the_slot_and_offers_the_owner_fix() {
        use alloy::providers::{Provider, ProviderBuilder, mock::Asserter};
        let cfg = requirements::tests_support::demo_settings(false).machines["demo"].clone();
        let req = Requirement::FallbackHandlerSet;
        let word = |a: Address| U256::from_be_slice(a.into_word().as_slice());

        let a = Asserter::new();
        a.push_success(&word(Address::ZERO));
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        let c = fallback_handler_check(&req, &p, &cfg).await;
        assert_eq!(c.requirement, "safe_fallback_handler");
        assert_eq!(c.status, CheckStatus::Missing);
        assert_eq!(c.detail, crate::safe_fallback::MISSING_FOR_THE_USER);
        let fix = c.fix.expect("the owner fix is offered");
        assert_eq!(fix.owner, Fixer::SafeOwner);
        let handler = format!("{:?}", crate::onboard::deploy::SAFE_FALLBACK_HANDLER);
        assert!(fix.action.contains("setFallbackHandler"), "{}", fix.action);
        assert!(fix.action.contains(&handler), "{}", fix.action);
        assert_eq!(fix.params["handler"], handler);
        assert_eq!(fix.params["safe"], format!("{:?}", cfg.safe));
        assert_eq!(fix.params["detail"], crate::safe_fallback::MISSING_DETAIL);

        let a = Asserter::new();
        a.push_success(&word(Address::repeat_byte(7)));
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        let c = fallback_handler_check(&req, &p, &cfg).await;
        assert_eq!(c.status, CheckStatus::Ok, "any handler counts as set");

        let a = Asserter::new();
        a.push_failure_msg("unreachable");
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        let c = fallback_handler_check(&req, &p, &cfg).await;
        assert_eq!(c.status, CheckStatus::Unverified);
    }

    /// A failed fallback-handler read never carries the provider's endpoint (or its key) into the check's detail.
    #[tokio::test]
    async fn the_fallback_handler_arm_never_names_the_endpoint() {
        use alloy::providers::{Provider, ProviderBuilder, mock::Asserter};
        let cfg = requirements::tests_support::demo_settings(false).machines["demo"].clone();
        let a = Asserter::new();
        a.push_failure_msg("error sending request for url (https://example.invalid/v2/FAKEKEY123)");
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        let c = fallback_handler_check(&Requirement::FallbackHandlerSet, &p, &cfg).await;
        assert_eq!(c.status, CheckStatus::Unverified);
        assert!(
            !c.detail.contains("example.invalid") && !c.detail.contains("FAKEKEY123"),
            "{}",
            c.detail
        );
    }

    // ── The LOCAL swapper mapping ───────────────────────────────────────────

    mod swapper_mapping {
        use super::*;
        use crate::chain::swappers::{self, KYBER_ROUTER};
        use alloy::{
            primitives::address,
            providers::{Provider, ProviderBuilder, mock::Asserter},
        };

        fn targets(a: Address) -> alloy::primitives::Bytes {
            let mut b = vec![0u8; 64];
            b[12..32].copy_from_slice(a.as_slice());
            b[44..64].copy_from_slice(a.as_slice());
            alloy::primitives::Bytes::from(b)
        }

        /// A module where `at` holds `router` and every other id is unset.
        async fn scan_with(router: Option<(u16, Address)>, extra: &[u16]) -> swappers::Scan {
            let a = Asserter::new();
            let mut ids: std::collections::BTreeSet<u16> = (0..=swappers::SCAN_MAX_ID).collect();
            ids.extend(extra.iter().copied());
            for id in ids {
                match router {
                    Some((at, r)) if at == id => a.push_success(&targets(r)),
                    _ => a.push_success(&alloy::primitives::Bytes::from(vec![0u8; 64])),
                }
            }
            let provider = ProviderBuilder::new().connect_mocked_client(a).erased();
            swappers::scan(
                &provider,
                address!("0x5AFe00000000000000000000000000000000B003"),
                extra,
            )
            .await
        }

        fn req(swapper_id: u16, router: Option<Address>) -> Requirement {
            Requirement::SwapperMapping { swapper_id, router }
        }

        /// The starter kit declares swapper id 1 with Kyber's router, the module has it at id 1, and the machine has no local mapping.
        /// The fix is the config line, verbatim, naming the id the chain has, with no Safe transaction.
        #[tokio::test]
        async fn an_unmapped_registered_router_is_a_config_gap_with_no_transaction() {
            let s = requirements::tests_support::demo_settings(false);
            let mut cfg = s.machines["demo"].clone();
            cfg.swappers.clear();
            let scan = scan_with(Some((1, KYBER_ROUTER)), &[]).await;
            let c = swapper_mapping_check(
                &req(1, Some(KYBER_ROUTER)),
                "mainnet_safe",
                &cfg,
                1,
                Some(KYBER_ROUTER),
                &scan,
            );
            println!(
                "\n─── verify_setup: swapper_mapping, registered but unmapped ───\n{}",
                serde_json::to_string_pretty(&c).unwrap()
            );
            assert_eq!(c.status, CheckStatus::Missing);
            let fix = c.fix.as_ref().expect("fix present");
            assert_eq!(fix.where_, "config.toml");
            assert_eq!(fix.owner, Fixer::HostAgent);
            assert!(
                fix.action.starts_with(
                    "Call add_swapper_mapping with safe=mainnet_safe, adapter=kyber and swapper_id=1, then refresh_state."
                ),
                "{}",
                fix.action
            );
            assert_eq!(
                fix.params["config_snippet"],
                "[safes.mainnet_safe.swappers]\nkyber = 1"
            );
            assert_eq!(fix.params["safe_transaction_needed"], false);
            assert_eq!(fix.params["swapper_id"], 1);
            assert!(
                !serde_json::to_string(&fix)
                    .unwrap()
                    .contains("setSwapperTargets"),
                "a remedy that creates a duplicate registration is worse than none: {fix:?}"
            );
            // And the rendered step is the agent's, not a signature.
            let line = crate::setup::instruction_line(fix);
            println!("─── instruction ───\n{line}");
            assert!(
                line.starts_with("Host agent: Call add_swapper_mapping"),
                "{line}"
            );
        }

        /// False-positive guard: Base registers Kyber under swapperId 0 while the manifest declares 1; `kyber = 0` is correct there,
        /// so a check keyed on the declared id would report a working machine as broken.
        #[tokio::test]
        async fn a_different_id_with_the_same_router_is_satisfied() {
            let s = requirements::tests_support::demo_settings(false);
            let mut cfg = s.machines["demo"].clone();
            cfg.swappers.clear();
            cfg.swappers.insert("kyber".into(), 0); // the live Base shape
            let scan = scan_with(Some((0, KYBER_ROUTER)), &[0]).await;
            let c = swapper_mapping_check(
                &req(1, Some(KYBER_ROUTER)),
                "base_safe",
                &cfg,
                1,
                Some(KYBER_ROUTER),
                &scan,
            );
            println!("\n─── verify_setup: swapper_mapping, id 0 vs declared 1 ───\n{c:?}");
            assert_eq!(c.status, CheckStatus::Ok, "{c:?}");
            assert!(c.detail.contains("kyber = 0"), "{}", c.detail);
            assert!(c.detail.contains("declared id was 1"), "{}", c.detail);
        }

        /// Both halves missing: the registration comes first, and the note says so.
        #[tokio::test]
        async fn nothing_registered_orders_the_registration_before_the_config_line() {
            let s = requirements::tests_support::demo_settings(false);
            let mut cfg = s.machines["demo"].clone();
            cfg.swappers.clear();
            let scan = scan_with(None, &[]).await;
            let c = swapper_mapping_check(
                &req(1, Some(KYBER_ROUTER)),
                "demo",
                &cfg,
                1,
                Some(KYBER_ROUTER),
                &scan,
            );
            assert_eq!(c.status, CheckStatus::Missing);
            let fix = c.fix.as_ref().expect("fix");
            println!("\n─── verify_setup: swapper_mapping, registered nowhere ───\n{fix:?}");
            assert_eq!(fix.params["router_registration"], swappers::REG_ABSENT);
            assert_eq!(
                fix.params["order"],
                "on-chain registration, then the config line"
            );
            assert!(
                fix.action.contains("register the router first"),
                "{}",
                fix.action
            );
        }

        /// An unrecognised router (an aggregator may deploy one per chain) is not given a guessed adapter name:
        /// the line carries `<adapter>` and says which fact is missing.
        #[tokio::test]
        async fn an_unrecognised_router_is_not_given_a_name() {
            let router = address!("0x19cEeAd7105607Cd444F5ad10dd51356436095a1");
            let s = requirements::tests_support::demo_settings(false);
            let mut cfg = s.machines["demo"].clone();
            cfg.swappers.clear();
            let scan = scan_with(Some((2, router)), &[]).await;
            let c =
                swapper_mapping_check(&req(2, Some(router)), "demo", &cfg, 2, Some(router), &scan);
            let fix = c.fix.as_ref().expect("fix");
            assert_eq!(c.status, CheckStatus::Missing);
            assert!(
                fix.action.contains("adapter=<adapter> and swapper_id=2")
                    && fix.action.contains("will not guess"),
                "{}",
                fix.action
            );
            assert!(fix.params["adapter"].is_null(), "{:?}", fix.params);
        }

        /// A mapping whose own id could not be read is unknown, not missing, even though the router turned up at another id and `lookup` answers `Registered`.
        #[tokio::test]
        async fn an_unreadable_mapped_id_is_unknown_not_missing() {
            let s = requirements::tests_support::demo_settings(false);
            let mut cfg = s.machines["demo"].clone();
            cfg.swappers.clear();
            cfg.swappers.insert("kyber".into(), 1);
            let a = Asserter::new();
            for id in 0..=swappers::SCAN_MAX_ID {
                match id {
                    1 => a.push_failure_msg("execution reverted"), // the mapped id
                    3 => a.push_success(&targets(KYBER_ROUTER)),   // the router, elsewhere
                    _ => a.push_success(&alloy::primitives::Bytes::from(vec![0u8; 64])),
                }
            }
            let provider = ProviderBuilder::new().connect_mocked_client(a).erased();
            let scan = swappers::scan(&provider, cfg.module, &[1]).await;
            assert_eq!(
                scan.lookup(KYBER_ROUTER),
                swappers::RouterLookup::Registered(3)
            );
            let c = swapper_mapping_check(
                &req(1, Some(KYBER_ROUTER)),
                "demo",
                &cfg,
                1,
                Some(KYBER_ROUTER),
                &scan,
            );
            assert_eq!(c.status, CheckStatus::Unverified, "{c:?}");
            assert!(c.fix.is_none(), "{c:?}");
            assert!(c.detail.contains("kyber = 1"), "{}", c.detail);
        }

        /// One unreadable id gives `unverified`, not a config edit derived from a read that did not happen.
        /// Runs through `run_checks` so the wiring (routing and the hoisted scan) is covered.
        #[tokio::test]
        async fn a_dead_rpc_is_unverified_not_a_missing_mapping() {
            let s = requirements::tests_support::demo_settings_dead_rpc();
            let cfg = s.machines["demo"].clone();
            let lib = requirements::tests_support::base_lib().await;
            let providers = crate::chain::Providers::from_settings(&s).await.unwrap();
            let checks = run_checks(
                &providers,
                &s,
                "demo",
                &cfg,
                &lib,
                &[req(1, Some(KYBER_ROUTER))],
            )
            .await;
            assert_eq!(checks.len(), 1);
            assert_eq!(checks[0].requirement, "swapper_mapping:1");
            assert_eq!(checks[0].status, CheckStatus::Unverified, "{:?}", checks[0]);
            assert!(checks[0].fix.is_none(), "{:?}", checks[0]);
        }
    }

    /// A chain read that fails yields "unverified", never "missing".
    #[tokio::test]
    async fn dead_rpc_yields_unverified_never_missing() {
        // Reuse the requirements-test settings builder shape: dead RPC on 127.0.0.1:1.
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();
        let reqs = requirements::derive("demo", &cfg, &lib, &s, None);
        let checks = run_checks(&providers, &s, "demo", &cfg, &lib, &reqs).await;
        assert!(!checks.is_empty());
        for c in &checks {
            // every CHAIN-read check must be unverified on dead RPC
            assert_eq!(
                c.status,
                CheckStatus::Unverified,
                "{} must be unverified on RPC failure, got {:?}",
                c.requirement,
                c.status
            );
        }
        let report = crate::setup::assemble("demo", &cfg.chain, checks);
        assert!(!report.ready);
        assert!(report.note.as_deref().unwrap().contains("could not verify"));
        // No RPC-dependent check may contribute a fix instruction while the
        // RPC is down. All remaining checks are chain-reads → unverified,
        // so no fixes are generated.
        assert!(
            report.instructions.is_empty(),
            "no fixes may be generated while the RPC is down; got {:?}",
            report.instructions
        );
    }

    /// operating_mode_label must return None (not a guessed lockdownMode
    /// fallback) when the RPC itself is unreachable — the failure is
    /// transport-class, never execution-class, so the fallback must not fire.
    #[tokio::test]
    async fn operating_mode_label_none_on_dead_rpc() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();
        let provider = providers.get(&cfg.chain).unwrap();
        assert_eq!(operating_mode_label(provider, cfg.module).await, None);
    }

    // ── declared-requirement probing ────────────────────────────────────

    fn word(hex: &str) -> String {
        format!("0x{:0>64}", hex.trim_start_matches("0x"))
    }
    fn two_words(a: &str, b: &str) -> String {
        format!(
            "0x{}{}",
            word(a).trim_start_matches("0x"),
            word(b).trim_start_matches("0x")
        )
    }
    fn mocked_provider(a: &alloy::providers::mock::Asserter) -> RootProvider {
        use alloy::providers::{Provider, ProviderBuilder};
        ProviderBuilder::new()
            .connect_mocked_client(a.clone())
            .erased()
    }
    /// The aggregator `demo_declared`'s set-call routes through, at 3600s.
    const FED: &str = "0x0000000000000000000000000000000000000fed";
    /// Any other aggregator — routing through it is a routing difference.
    const OTHER: &str = "0x00000000000000000000000000000000000000ee";

    fn demo_declared() -> crate::packages::RuntimeRequirement {
        serde_json::from_value(serde_json::json!({
            "type": "feed_route", "who": "safe_owner",
            "check": { "fn": "isFeedRouteRegistered(address)",
                       "args": ["0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"], "expect": "true" },
            "set": { "fn": "setFeedRoute(address,address,uint256,address,uint256)",
                     "args": ["0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                              "0x0000000000000000000000000000000000000fed", "3600",
                              "0x0000000000000000000000000000000000000000", "0"] },
            "description": "USDC oracle route for valuation"
        }))
        .unwrap()
    }

    fn declared_req(r: &crate::packages::RuntimeRequirement) -> requirements::Requirement {
        requirements::Requirement::Declared {
            package_id: "dialectic/usd-yield".into(),
            index: 0,
            lane: None,
            suspect_vault_share: false,
            req: r.clone(),
        }
    }

    /// Registered is not answering, through `check_one` rather than the pure comparator: drives the real decode path
    /// (`isFeedRouteRegistered`, `getFeedRoute`, `getFeedStaleThreshold`, `latestRoundData`) rather than hand-built structs.
    async fn feed_route_check_with(tolerance_s: u64, answer_age_s: u64) -> Check {
        const NOW: u64 = 1_700_000_000;
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();

        let asserter = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&asserter);
        // 1. isFeedRouteRegistered(token) -> true
        asserter.push_success(&word("0x1"));
        // 2. getFeedRoute(token) -> (FED, 0)
        asserter.push_success(&two_words(FED, "0x0"));
        // 3. getFeedStaleThreshold(FED) -> the module's OWN declared number
        asserter.push_success(&word(&format!("{tolerance_s:x}")));
        // 4. latestRoundData() -> (roundId, answer, startedAt, updatedAt, answeredInRound)
        let updated_at = NOW - answer_age_s;
        asserter.push_success(&format!(
            "0x{}{}{}{}{}",
            word("0x1").trim_start_matches("0x"),
            word("0x1").trim_start_matches("0x"),
            word("0x1").trim_start_matches("0x"),
            word(&format!("{updated_at:x}")).trim_start_matches("0x"),
            word("0x1").trim_start_matches("0x"),
        ));

        let module = IMakinaXModule::new(cfg.module, &provider);
        let oracle = IOracleRegistry::new(cfg.module, &provider);
        let req = requirements::Requirement::FeedRoute {
            token: FED.parse().unwrap(),
        };
        check_one(
            &req,
            &provider,
            &providers,
            &module,
            &oracle,
            "demo",
            &requirements::tests_support::demo_settings(false),
            &cfg,
            &lib,
            NOW,
            None,
        )
        .await
    }

    /// A 10-hour-old answer against the module's own 1-hour threshold.
    #[tokio::test]
    async fn a_registered_route_that_is_not_answering_is_a_finding() {
        let c = feed_route_check_with(3600, 36_000).await;
        assert_eq!(
            c.status,
            CheckStatus::Missing,
            "the route is registered, and the price it would return is one the module itself \
             rejects: {c:?}"
        );
        assert!(
            c.detail.contains("NOT ANSWERING"),
            "registered-but-not-answering is the finding: {}",
            c.detail
        );
        assert!(
            c.detail.contains("THIS MODULE DECLARES"),
            "it must read as the module's own terms, not as a standard Orbit invented: {}",
            c.detail
        );
        let fix = c.fix.as_ref().expect("a named breach carries its decision");
        assert!(
            fix.action.contains("setFeedRoute"),
            "and names how it is resolved: {}",
            fix.action
        );
    }

    /// Non-vacuity: the same route answering inside the same threshold still reports `ok`.
    #[tokio::test]
    async fn a_registered_route_answering_within_its_threshold_stays_ok() {
        let c = feed_route_check_with(3600, 60).await;
        assert_eq!(c.status, CheckStatus::Ok, "{c:?}");
        assert!(c.fix.is_none(), "nothing to decide: {c:?}");
        // It still reports the observation.
        assert!(c.detail.contains("registered"), "{}", c.detail);
    }

    /// A deliberately unrooted Safe is not a broken one: the free tier operates a rootless Safe legally (swaps never consult `allowedInstrRoot`).
    /// `root_matches` is still reported (status Missing, because the root genuinely is) but not scored, and its detail names when a root becomes necessary.
    /// Checks both directions, because either alone is satisfiable by a constant.
    #[tokio::test]
    async fn an_unconfigured_root_is_reported_out_of_scope_not_held_against_ready() {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.machines.get_mut("demo").unwrap().rootfile = None;
        let cfg = s.machines["demo"].clone();
        let lib = crate::instructions::InstructionLibrary::empty("none (unrooted)");
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();

        let asserter = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&asserter);
        let module = IMakinaXModule::new(cfg.module, &provider);
        let oracle = IOracleRegistry::new(cfg.module, &provider);
        let c = check_one(
            &requirements::Requirement::RootMatches,
            &provider,
            &providers,
            &module,
            &oracle,
            "demo",
            &requirements::tests_support::demo_settings(false),
            &cfg,
            &lib,
            0,
            None,
        )
        .await;

        let scope = c
            .out_of_scope
            .as_deref()
            .expect("deliberately unrooted is OUT OF SCOPE");
        assert!(
            scope.contains("unrooted by configuration"),
            "the scope names the deliberateness: {scope}"
        );
        assert_eq!(
            c.status,
            CheckStatus::Missing,
            "the root genuinely is absent: {c:?}"
        );
        assert!(
            c.detail.contains("swaps are module-native") && c.detail.contains("mandate"),
            "the detail says what still works and what still governs: {}",
            c.detail
        );
        // And `assemble` does not hold it against readiness.
        let report = crate::setup::assemble("demo", "mainnet", vec![c]);
        assert!(
            !report.ready,
            "one out-of-scope check alone is NOT ready — readiness still requires having \
             actually checked something in scope"
        );
    }

    /// The mirror: a configured rootfile that merely failed to load keeps the ordinary scored verdict, since that Safe meant to have a root.
    #[tokio::test]
    async fn a_configured_root_that_is_empty_is_still_scored() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        assert!(
            cfg.rootfile.is_some(),
            "precondition: demo configures a rootfile"
        );
        // The placeholder library with a configured rootfile is the load-failure shape; `unrooted_reason` carries the real error elsewhere.
        let lib = crate::instructions::InstructionLibrary::empty("load failed");
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();

        let asserter = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&asserter);
        asserter.push_success(&format!(
            "0x{}",
            alloy::hex::encode(alloy::primitives::B256::ZERO)
        ));

        let module = IMakinaXModule::new(cfg.module, &provider);
        let oracle = IOracleRegistry::new(cfg.module, &provider);
        let c = check_one(
            &requirements::Requirement::RootMatches,
            &provider,
            &providers,
            &module,
            &oracle,
            "demo",
            &requirements::tests_support::demo_settings(false),
            &cfg,
            &lib,
            0,
            None,
        )
        .await;
        assert!(
            c.out_of_scope.is_none(),
            "a configured root is IN scope: {c:?}"
        );
        assert_ne!(
            c.status,
            CheckStatus::Ok,
            "and an empty library cannot pass it: {c:?}"
        );
    }

    /// A matching root is not an executable one: `root_matches` ok says only that two roots are equal, so its detail discloses what it does not prove.
    /// The disclosure is the whole unit; executability is covered by the fork test.
    #[tokio::test]
    async fn a_matching_root_discloses_that_it_does_not_prove_executability() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();

        let asserter = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&asserter);
        // allowedInstrRoot() answers with exactly the loaded rootfile's root: the green path.
        asserter.push_success(&format!("0x{}", alloy::hex::encode(lib.root())));

        let module = IMakinaXModule::new(cfg.module, &provider);
        let oracle = IOracleRegistry::new(cfg.module, &provider);
        let c = check_one(
            &requirements::Requirement::RootMatches,
            &provider,
            &providers,
            &module,
            &oracle,
            "demo",
            &requirements::tests_support::demo_settings(false),
            &cfg,
            &lib,
            0,
            None,
        )
        .await;

        assert_eq!(c.status, CheckStatus::Ok, "precondition: {c:?}");
        // What is proven.
        assert!(
            c.detail.contains("matches"),
            "it must still say the roots are equal: {}",
            c.detail
        );
        // What is not proven.
        let d = c.detail.to_ascii_lowercase();
        assert!(
            d.contains("not that"),
            "an OK must disclose the limit of what it proves — the same convention the gas floor \
             follows twice in this crate: {}",
            c.detail
        );
        assert!(
            d.contains("revert") || d.contains("execut"),
            "and the limit is EXECUTABILITY specifically — a root can match while every \
             instruction in it reverts: {}",
            c.detail
        );
    }

    /// A declared route's fix is never marked suspect from an `asset()` probe: what a token is produces no marking,
    /// and the mock queues no `asset()` response because nothing asks for one.
    #[tokio::test]
    async fn what_a_token_is_no_longer_marks_its_route() {
        use alloy::providers::{Provider, ProviderBuilder};
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let r = demo_declared();
        let req = declared_req(&r);

        // A target that is a real ERC-4626 share while the module routes elsewhere (so the fix renders).
        // Only two responses are queued: a third would be an `asset()` probe, and the test would hang or misread the routing reply.
        let asserter = alloy::providers::mock::Asserter::new();
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        asserter.push_success(&two_words(OTHER, "0x0"));
        asserter.push_success(&word("0x1068")); // OTHER's on-chain tolerance
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        let fix = check.fix.as_ref().expect("fix rendered");
        assert!(
            fix.params.get("suspect_route").is_none(),
            "a token's on-chain shape must not mark its route: {:?}",
            fix.params
        );
        assert!(
            fix.params.get("fix_status").is_none(),
            "and it must not downgrade the fix status either: {:?}",
            fix.params
        );
        assert!(
            fix.params.get("tx_builder").is_some(),
            "the call still renders"
        );

        // The package's own position tokens still produce a note (the curator's data disagreeing with itself), not an inference about the chain.
        let asserter = alloy::providers::mock::Asserter::new();
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        asserter.push_success(&two_words(OTHER, "0x0"));
        asserter.push_success(&word("0x1068"));
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, true).await;
        let fix = check.fix.as_ref().expect("fix rendered");
        let note = fix.params["suspect_route"]
            .as_str()
            .expect("the belt still reports");
        assert!(note.contains("informational, not blocking"), "{note}");
        assert!(
            note.contains("curator's responsibility"),
            "the note must say whose problem double-counting is: {note}"
        );
        assert!(
            !note.contains("do NOT sign"),
            "the belt no longer tells an owner to refuse a declared route: {note}"
        );
        assert!(
            fix.params.get("fix_status").is_none(),
            "informational means the fix is not downgraded: {:?}",
            fix.params
        );
    }

    /// A curator-suggested value renders the ratification path: a suggestion is a source and the remediation is a signature, so the user-facing text is asserted.
    #[tokio::test]
    async fn a_suggested_cap_renders_the_ratification_path_not_coordinate_with_yourself() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        // The shipped shape: check-only, no `set`, a `suggested` block.
        let r: crate::packages::RuntimeRequirement = serde_json::from_value(serde_json::json!({
            "type": "bridge_loss_cap", "who": "safe_owner",
            "check": { "fn": "getMaxBridgeLossBps(uint16)", "args": ["3"], "expect": "nonzero" },
            "suggested": { "bps": 1, "min_amount": "1000",
                           "rationale": "forwarding is flat, so 1bps forces self-claim on the \
                                         expensive lane" }
        }))
        .unwrap();
        let req = requirements::Requirement::Declared {
            package_id: "dialectic/starter-kit".into(),
            index: 2,
            lane: Some(crate::setup::requirements::BridgeLane {
                bridge_id: 3,
                from_chain: 1,
                to_chain: 8453,
                token: Some(
                    "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
                        .parse()
                        .unwrap(),
                ),
            }),
            suspect_vault_share: false,
            req: r.clone(),
        };
        let asserter = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&asserter);
        asserter.push_success(&word("0x0")); // the cap really is 0 on-chain
        let check = declared_check(&provider, &cfg, &req, "dialectic/starter-kit", &r, false).await;
        assert_eq!(check.status, CheckStatus::Missing);
        let fix = check.fix.as_ref().expect("a fix is rendered");

        let action = &fix.action;
        assert!(
            !action.contains("coordinate with"),
            "there is nobody else to coordinate with: {action}"
        );
        assert!(action.contains("1bps"), "the value: {action}");
        assert!(action.contains("1000"), "the sizing floor: {action}");
        // This is a CCTP lane (bridgeId 3): below the floor a CCTP transfer is not refused (it settles 1:1 and is claimed on the destination).
        // The Across wording is asserted in onboard's cap-note tests.
        assert!(
            !action.contains("REFUSED") && action.contains("NOT refused") && action.contains("1:1"),
            "what the floor costs on CCTP — nothing, it self-claims: {action}"
        );
        assert!(action.contains("RATIFY"), "how it gets fixed: {action}");
        assert!(action.contains("Tx Builder"), "how to change it: {action}");
        // Machine-readable too, so a host agent does not have to parse prose.
        assert_eq!(fix.params["suggested"]["bps"], 1);
        assert_eq!(fix.params["suggested"]["min_amount"], "1000");
        assert!(fix.params["ratification"].is_string(), "{:?}", fix.params);
        // And a standalone remedy, so acting on one cap does not require the whole batch.
        // Compared against the ABI binding, not the renderer's bytes: the claim is "this is a setMaxBridgeLossBps(3, 1) to the module".
        let artifact = fix.params.get("tx_builder").expect("calldata for the fix");
        let want = {
            use alloy::sol_types::SolCall;
            format!(
                "0x{}",
                alloy::primitives::hex::encode(
                    IMakinaXModule::setMaxBridgeLossBpsCall {
                        bridgeId: 3,
                        maxLossBps: U256::from(1u64),
                    }
                    .abi_encode()
                )
            )
        };
        let blob = serde_json::to_string(artifact).unwrap();
        assert!(blob.contains(&want), "want {want} in {blob}");

        // The same requirement owned by someone else must not claim the batch will prefill it.
        let mut theirs = r.clone();
        theirs.who = "makina".into();
        let req = requirements::Requirement::Declared {
            package_id: "dialectic/starter-kit".into(),
            index: 2,
            lane: Some(crate::setup::requirements::BridgeLane {
                bridge_id: 3,
                from_chain: 1,
                to_chain: 8453,
                token: Some(
                    "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
                        .parse()
                        .unwrap(),
                ),
            }),
            suspect_vault_share: false,
            req: theirs.clone(),
        };
        let asserter = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&asserter);
        asserter.push_success(&word("0x0"));
        let check = declared_check(
            &provider,
            &cfg,
            &req,
            "dialectic/starter-kit",
            &theirs,
            false,
        )
        .await;
        let action = &check.fix.as_ref().unwrap().action;
        assert!(
            !action.contains("RATIFY"),
            "not the owner's to ratify: {action}"
        );
        assert!(action.contains("coordinate with them"), "{action}");
    }

    /// A declared feed_route targeting one of the package's own vault/position tokens carries suspect_vault_share.
    #[test]
    fn derive_declared_flags_own_vault_targets() {
        use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
        let mut v = demo_manifest("dialectic/usd-yield", None);
        // Point the declared feed_route at the package's OWN vault 0x…aaa.
        v["chains"]["8453"]["runtime_requirements"][0]["set"]["args"][0] =
            serde_json::json!("0x0000000000000000000000000000000000000aaa");
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        let pkg = crate::packages::registry::InstalledPackage {
            package_id: "dialectic/usd-yield".into(),
            version: "1.0.0".into(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        };
        let reqs = requirements::derive_declared(
            8453,
            std::slice::from_ref(&pkg),
            None,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let flags: Vec<bool> = reqs
            .iter()
            .filter_map(|r| match r {
                requirements::Requirement::Declared {
                    suspect_vault_share,
                    ..
                } => Some(*suspect_vault_share),
                _ => None,
            })
            .collect();
        assert!(
            flags.contains(&true),
            "own-vault target must be flagged: {flags:?}"
        );

        // The unmodified demo manifest (target = USDC underlying) is clean.
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        let pkg2 = crate::packages::registry::InstalledPackage { manifest, ..pkg };
        let reqs = requirements::derive_declared(
            8453,
            std::slice::from_ref(&pkg2),
            None,
            &crate::bridges::selection::BridgeScope::Published,
        );
        assert!(reqs.iter().all(|r| !matches!(
            r,
            requirements::Requirement::Declared {
                suspect_vault_share: true,
                ..
            }
        )));
    }

    /// The reliability rule extends to declared checks: dead RPC ⇒ unverified,
    /// never missing (and therefore never a paste-ready fix from a flake).
    #[tokio::test]
    async fn declared_check_dead_rpc_unverified_never_missing() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let providers = crate::chain::Providers::from_settings(&s).await.unwrap();
        let r = demo_declared();
        let reqs = vec![declared_req(&r)];
        let checks = run_checks(&providers, &s, "demo", &cfg, &lib, &reqs).await;
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].status, CheckStatus::Unverified, "{:?}", checks[0]);
        assert!(checks[0].fix.is_none());
    }

    /// A failed expectation renders the manifest's EXACT set-call as the fix —
    /// target/fn/args verbatim plus ready-to-paste Tx-Builder calldata.
    #[tokio::test]
    async fn declared_missing_renders_manifest_exact_set_call() {
        use alloy::providers::{Provider, ProviderBuilder};
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let r = demo_declared();
        let req = declared_req(&r);

        let asserter = alloy::providers::mock::Asserter::new();
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        // The module routes this token through a different aggregator.
        asserter.push_success(&two_words(OTHER, "0x0"));
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Missing, "{check:?}");
        assert_eq!(
            check.requirement,
            "declared:dialectic/usd-yield:feed_route:0"
        );
        let fix = check.fix.as_ref().expect("fix rendered");
        assert_eq!(fix.owner, Fixer::SafeOwner);
        assert_eq!(fix.where_, "Makina Safe app");
        // Manifest-exact set call:
        assert_eq!(
            fix.params["set"]["fn"],
            "setFeedRoute(address,address,uint256,address,uint256)"
        );
        assert_eq!(
            fix.params["set"]["args"][0],
            "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
        );
        assert_eq!(fix.params["set"]["args"][2], "3600");
        // No target in the manifest ⇒ the machine's module.
        assert_eq!(fix.params["set"]["target"], format!("{:?}", cfg.module));
        // Tx-Builder calldata matches the dynamic encoder byte-for-byte.
        let want = crate::setup::dyn_call::encode_call(
            "setFeedRoute(address,address,uint256,address,uint256)",
            &r.set.as_ref().unwrap().args,
        )
        .unwrap();
        assert_eq!(
            fix.params["tx_builder"]["data"],
            format!("0x{}", alloy::hex::encode(&want))
        );
        assert!(fix.action.contains("declared by dialectic/usd-yield"));

        // And a conformant route is Ok with no fix. The first read is getFeedRoute; nothing answers isFeedRouteRegistered, because it is never asked.
        asserter.push_success(&two_words(FED, "0x0"));
        asserter.push_success(&word("0xe10")); // getFeedStaleThreshold -> 3600
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Ok, "{check:?}");
    }

    // ── conformance is the only thing that decides a declared route ─────────
    //
    // These tests pin both halves: conformance decides, and the manifest's check is not consulted at all (hence every test queues getFeedRoute first).

    /// A route is registered (so the manifest's check would pass), but the aggregator carries a 1s threshold against a declared 108000s:
    /// missing, with the manifest's set-call as the fix and both numbers named.
    #[tokio::test]
    async fn a_registered_route_with_a_diverging_tolerance_is_missing() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut r = demo_declared();
        r.set.as_mut().unwrap().args[2] = "108000".into();
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&two_words(FED, "0x0")); // getFeedRoute -> (FED, 0)
        a.push_success(&word("0x1")); // getFeedStaleThreshold(FED) -> 1s
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Missing, "{check:?}");
        assert!(
            check.detail.contains("108000") && check.detail.contains("1s"),
            "the divergence must carry the numbers: {}",
            check.detail
        );
        let fix = check
            .fix
            .as_ref()
            .expect("the manifest set-call is the fix");
        assert_eq!(
            fix.params["set"]["fn"],
            "setFeedRoute(address,address,uint256,address,uint256)"
        );
        assert!(
            fix.params.get("tx_builder").is_some(),
            "same fix rendering as the failed-check branch: {:?}",
            fix.params
        );
        assert_eq!(fix.params["conformance"]["status"], "differs");
        assert_eq!(fix.params["conformance"]["tolerance"], true);
        assert_eq!(fix.params["conformance"]["routing"], false);
    }

    /// A route that conforms is ok, and the evidence names the reads that decided it, never `isFeedRouteRegistered`.
    #[tokio::test]
    async fn a_conformant_route_is_ok_on_the_authoritative_reads() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let r = demo_declared(); // declared: FED @ 3600s
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&two_words(FED, "0x0")); // getFeedRoute -> (FED, 0)
        a.push_success(&word("0xe10")); // getFeedStaleThreshold -> 3600
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Ok, "{check:?}");
        assert!(
            check.detail.contains("getFeedRoute") && check.detail.contains("getFeedStaleThreshold"),
            "evidence must name the real reads: {}",
            check.detail
        );
        assert!(
            !check.detail.contains("returned the expected value"),
            "the weak check must never be the evidence: {}",
            check.detail
        );
        assert!(check.detail.contains("3600s"), "{}", check.detail);
    }

    /// The manifest's `check` is not run for a route at all: the first queued response is consumed by the first call,
    /// so if `isFeedRouteRegistered` ran it would eat the getFeedRoute answer.
    #[tokio::test]
    async fn the_manifest_check_is_never_consulted_for_a_route() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        // A check that would pass (expect "true") over a route that does not conform.
        let mut r = demo_declared();
        r.set.as_mut().unwrap().args[2] = "108000".into();
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&two_words(FED, "0x0"));
        a.push_success(&word("0x1")); // 1s on-chain vs 108000s declared
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(
            check.status,
            CheckStatus::Missing,
            "a passing manifest check must not rescue a non-conformant route: {check:?}"
        );
        // Exactly two reads were needed: an extra call would have handed getFeedRoute's answer to isFeedRouteRegistered.
        assert!(
            check.detail.contains("routing matches"),
            "conformance read the route it was given: {}",
            check.detail
        );
    }

    /// A conformance read failure is unverified: an RPC flake is never satisfied or missing.
    #[tokio::test]
    async fn an_unreadable_route_is_unverified_never_missing() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let r = demo_declared();
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_failure_msg("connection refused"); // getFeedRoute fails
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Unverified, "{check:?}");
        assert!(check.fix.is_none(), "no fix from a flake: {check:?}");
    }

    /// A feed_route whose set-call cannot be parsed has no derivable question, so it gets no answer and does not fall back to the manifest's check.
    #[tokio::test]
    async fn feed_route_with_unparseable_set_never_concludes_satisfied() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut r = demo_declared();
        r.set.as_mut().unwrap().args[2] = "not-a-number".into();
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        // A bool(true) sits in the queue: if the manifest check ran, it would
        // find it and pass.
        a.push_success(&word("0x1"));
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Unverified, "{check:?}");
        assert!(
            check.detail.contains("conformance underivable"),
            "{}",
            check.detail
        );
    }

    /// A requirement typed something else but whose set-call IS a setFeedRoute
    /// still goes through conformance. The type field is the curator's label;
    /// the set-call is what would actually be signed.
    #[tokio::test]
    async fn a_setfeedroute_set_call_routes_through_conformance_whatever_its_type() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut r = demo_declared();
        r.req_type = "oracle_config".into();
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&two_words(OTHER, "0x0")); // routing differs
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Missing, "{check:?}");
        assert!(
            !check.detail.contains("expectation failed"),
            "the generic branch must not have handled this: {}",
            check.detail
        );
    }

    /// Non-route declared requirements keep today's behavior exactly: a
    /// passing check is ok on the declared check's own evidence.
    #[tokio::test]
    async fn non_route_declared_requirements_keep_the_declared_check_verdict() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut r = demo_declared();
        r.req_type = "bridge_recipient".into();
        r.set.as_mut().unwrap().fn_sig = "addRecipient(uint256,address)".into();
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&word("0x1")); // the declared check alone
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Ok, "{check:?}");
        assert!(
            check.detail.contains("returned the expected value"),
            "{}",
            check.detail
        );
    }

    /// `who:"makina"` renders a coordination fix, not a Safe-app action. The route is absent from the module, so the need is real and unmet;
    /// see `a_registered_route_nobody_declared_values_for_is_unverified` for the other half.
    #[tokio::test]
    async fn declared_makina_requirement_renders_coordination_note() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut r = demo_declared();
        r.who = "makina".into();
        r.set = None;
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&two_words("0x0", "0x0")); // getFeedRoute -> no route
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Missing, "{check:?}");
        let fix = check.fix.as_ref().unwrap();
        assert_eq!(fix.owner, Fixer::Makina);
        assert!(
            fix.action.contains("coordinate with the makina"),
            "{}",
            fix.action
        );
    }

    /// The other half: a route is registered and the manifest supplies no values for it.
    /// Nothing to compare, so nothing is concluded, and specifically not "satisfied".
    #[tokio::test]
    async fn a_registered_route_nobody_declared_values_for_is_unverified() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut r = demo_declared();
        r.who = "makina".into();
        r.set = None;
        let req = declared_req(&r);
        let a = alloy::providers::mock::Asserter::new();
        let provider = mocked_provider(&a);
        a.push_success(&two_words(FED, "0x0")); // a route IS registered
        a.push_success(&word("0x1194")); // its tolerance: 4500s
        a.push_failure_msg("not an aggregator"); // latestRoundData — advisory
        let check = declared_check(&provider, &cfg, &req, "dialectic/usd-yield", &r, false).await;
        assert_eq!(check.status, CheckStatus::Unverified, "{check:?}");
        assert!(
            check.detail.contains("4500s"),
            "the facts are still reported: {}",
            check.detail
        );
        assert!(
            check.detail.contains("Coordinate with the makina"),
            "{}",
            check.detail
        );
    }
}

#[cfg(test)]
#[path = "probe_held_recipient_tests.rs"]
mod held_recipient_tests;

#[cfg(test)]
#[path = "probe_route_reads_tests.rs"]
mod route_reads_tests;

/// A role-2 holder can call 0xDB29.createModule directly with `safe = victim` and `initialProvider = OrbitProvider`, so isOrbitModule and safe() both match at the planned address.
/// Only the Safe can switch a module on: such a forged module is never "this Safe's module", and no batch switches it on.
#[cfg(test)]
mod round4_forged_orbit_module {
    use super::*;
    use crate::chain::module_factory::{
        IOrbitProvider, MAKINA_FACTORY_V2, ModuleSource, ORBIT_PROVIDER,
    };
    use crate::onboard::rpc_stub_tests_support as rpc;
    use crate::onboard::setup_batch::{ModuleCreation, ModulePrediction};
    use crate::setup::CheckStatus;
    use alloy::primitives::{B256, address};
    use alloy::sol_types::{SolCall as _, SolValue as _};

    const SAFE: Address = address!("00000000000000000000000000000000000A11CE");
    const FORGED: Address = address!("805198C3a40c1DBA0521297c0fdffb25afBF8fbd");

    fn creation() -> ModuleCreation {
        ModuleCreation {
            source: ModuleSource::OrbitProvider {
                provider: ORBIT_PROVIDER,
                factory: MAKINA_FACTORY_V2,
            },
            salt: B256::ZERO,
        }
    }

    /// The forged state on chain: code at the planned address, isOrbitModule
    /// true, safe() == the Safe, and the Safe has it NOT enabled (`enabled`).
    async fn chain(enabled: bool) -> RootProvider {
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.code_from = Some((FORGED, 0));
            st.calls.insert(
                (
                    ORBIT_PROVIDER,
                    IOrbitProvider::isOrbitModuleCall::new((FORGED,)).abi_encode(),
                ),
                true.abi_encode(),
            );
            st.calls.insert(
                (
                    FORGED,
                    crate::chain::module::IMakinaXModule::safeCall::new(()).abi_encode(),
                ),
                SAFE.abi_encode(),
            );
            st.calls.insert(
                (
                    SAFE,
                    crate::chain::module::ISafe::isModuleEnabledCall::new((FORGED,)).abi_encode(),
                ),
                enabled.abi_encode(),
            );
        }
        crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap()
    }

    fn setup(dir: &std::path::Path) -> MachineConfig {
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.chain = "base".into();
        cfg.safe = SAFE;
        cfg.module = FORGED;
        crate::onboard::quick_setup::Store::new(dir.join("quick-setup"))
            .put(
                &crate::onboard::quick_setup::module_in_owner_batch_receipt_for(
                    "base",
                    FORGED,
                    None,
                    &creation(),
                ),
            )
            .unwrap();
        cfg
    }

    /// A module the owner's setup approval creates is not there before it: that names the
    /// approval, and nobody is told to ask Makina. Without that record it stays Makina's.
    #[tokio::test]
    async fn a_module_the_setup_approval_creates_is_not_blocked_on_makina() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = setup(dir.path());
        let stub = rpc::state(100, 0x11);
        {
            // The network has code elsewhere, none at this address.
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.code_from = Some((SAFE, 0));
        }
        let provider =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap();
        let check = || module_exists_check(&Requirement::ModuleExists, &provider, &cfg, dir.path());

        let c = check().await;
        assert_eq!(c.status, CheckStatus::Missing, "{c:?}");
        assert_eq!(
            c.fix.as_ref().unwrap().action,
            crate::setup::MODULE_CREATED_BY_APPROVAL
        );
        assert!(crate::setup::third_party_blockers(std::slice::from_ref(&c)).is_empty());
        let mut report = crate::setup::assemble("demo", "base", vec![c]);
        crate::setup::name_the_approval_first(&mut report);
        assert!(!report.ready);
        assert_eq!(
            report.instructions,
            vec![crate::setup::MODULE_CREATED_BY_APPROVAL.to_string()]
        );
        assert_eq!(
            report.note.as_deref(),
            Some(crate::setup::MODULE_CREATED_BY_APPROVAL)
        );

        std::fs::remove_dir_all(dir.path().join("quick-setup")).unwrap();
        let c = check().await;
        assert_eq!(c.fix.as_ref().unwrap().owner, Fixer::Makina, "{c:?}");
        let blockers = crate::setup::third_party_blockers(std::slice::from_ref(&c));
        assert_eq!(blockers.len(), 1);
        let mut report = crate::setup::assemble("demo", "base", vec![c]);
        let before = report.instructions.clone();
        crate::setup::name_the_approval_first(&mut report);
        assert_eq!(report.instructions, before);
    }

    #[tokio::test]
    async fn a_forged_module_that_is_not_enabled_is_never_this_safes_module() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = setup(dir.path());
        let c = module_exists_check(
            &Requirement::ModuleExists,
            &chain(false).await,
            &cfg,
            dir.path(),
        )
        .await;
        assert_eq!(c.status, CheckStatus::Missing, "{c:?}");
        assert_eq!(
            c.fix.as_ref().unwrap().action,
            crate::onboard::quick_setup::MODULE_OCCUPIED,
            "{c:?}"
        );
        // Non-vacuity: the same module, switched on by the Safe, is its module.
        let c = module_exists_check(
            &Requirement::ModuleExists,
            &chain(true).await,
            &cfg,
            dir.path(),
        )
        .await;
        assert_eq!(c.status, CheckStatus::Ok, "{c:?}");
    }

    /// A provider module this install has no record of (a wallet set up elsewhere, then
    /// configured here) is this Safe's module by the same rule: genuine and switched on. Not
    /// switched on, it is never the Safe's module; a contract that is neither factory's nor the
    /// provider's stays foreign.
    #[tokio::test]
    async fn a_provider_module_without_a_record_is_judged_by_the_provider() {
        use crate::chain::module_factory::{BASE_MODULE_FACTORY, IModuleFactory};
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = setup(dir.path());
        std::fs::remove_dir_all(dir.path().join("quick-setup")).unwrap();
        let unrecorded = |enabled: bool, orbit_module: bool| async move {
            let stub = rpc::state(100, 0x11);
            {
                let mut st = stub.lock().unwrap();
                st.chain_id = 8453;
                st.code_from = Some((FORGED, 0));
                st.calls.insert(
                    (
                        BASE_MODULE_FACTORY,
                        IModuleFactory::isMakinaXModuleCall::new((FORGED,)).abi_encode(),
                    ),
                    false.abi_encode(),
                );
                st.calls.insert(
                    (
                        ORBIT_PROVIDER,
                        IOrbitProvider::isOrbitModuleCall::new((FORGED,)).abi_encode(),
                    ),
                    orbit_module.abi_encode(),
                );
                st.calls.insert(
                    (
                        FORGED,
                        crate::chain::module::IMakinaXModule::safeCall::new(()).abi_encode(),
                    ),
                    SAFE.abi_encode(),
                );
                st.calls.insert(
                    (
                        SAFE,
                        crate::chain::module::ISafe::isModuleEnabledCall::new((FORGED,))
                            .abi_encode(),
                    ),
                    enabled.abi_encode(),
                );
            }
            crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap()
        };
        cfg.module = FORGED;
        let check = |p: RootProvider| {
            let cfg = cfg.clone();
            let dir = dir.path().to_path_buf();
            async move { module_exists_check(&Requirement::ModuleExists, &p, &cfg, &dir).await }
        };
        let c = check(unrecorded(true, true).await).await;
        assert_eq!(c.status, CheckStatus::Ok, "{c:?}");
        let c = check(unrecorded(false, true).await).await;
        assert_eq!(c.status, CheckStatus::Missing, "{c:?}");
        let foreign = check(unrecorded(true, false).await).await;
        assert_ne!(foreign.status, CheckStatus::Ok, "{foreign:?}");
        assert_ne!(
            foreign.fix.as_ref().map(|f| f.action.as_str()),
            Some(crate::onboard::quick_setup::MODULE_OCCUPIED),
            "{foreign:?}"
        );
    }

    #[test]
    fn the_presence_rule_needs_enabled_and_never_reads_a_shrug_as_a_no() {
        let p = recorded_orbit_module_presence;
        assert_eq!(p(Ok(true), Ok(true)), ModulePresence::MakinaModule);
        assert_eq!(p(Ok(true), Ok(false)), ModulePresence::Occupied);
        assert_eq!(p(Ok(false), Ok(false)), ModulePresence::Occupied);
        assert_eq!(p(Ok(false), Ok(true)), ModulePresence::ForeignContract);
        assert!(matches!(
            p(Err("x".into()), Ok(true)),
            ModulePresence::Unreadable(_)
        ));
        assert!(matches!(
            p(Ok(true), Err("x".into())),
            ModulePresence::Unreadable(_)
        ));
    }

    /// The batch side: with the probe's answer (missing) and the live
    /// prediction (code at the planned address), the planner refuses and
    /// emits no enableModule; and the post-plan guard refuses any batch that
    /// would switch an OrbitProvider Safe's module on without creating it.
    #[test]
    fn no_batch_switches_a_forged_module_on() {
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.chain = "base".into();
        cfg.safe = SAFE;
        cfg.module = FORGED;
        let plan = crate::onboard::plan_calls(
            "demo",
            &cfg,
            Some(false),
            None,
            None,
            &[(Requirement::ModuleExists, CheckStatus::Missing)],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Free,
            &ModulePrediction::Read {
                predicted: FORGED,
                code_empty: false,
                creation: creation(),
            },
        );
        assert!(plan.module_refusal.is_some(), "{plan:?}");
        assert!(
            plan.calls.iter().all(|c| c.sig != "enableModule(address)"),
            "{plan:?}"
        );

        let enable = makinax::ext::OwnerCall {
            to: SAFE,
            sig: "enableModule(address)".into(),
            args: vec![format!("{FORGED:?}")],
            summary: String::new(),
        };
        let create =
            crate::onboard::setup_batch::module_creation_call("demo", &cfg, FORGED, &creation())
                .unwrap();
        use crate::onboard::setup_batch::orphan_enable_refusal as guard;
        let creating = |predicted| ModulePrediction::Read {
            predicted,
            code_empty: true,
            creation: creation(),
        };
        let not_read = ModulePrediction::NotRead;
        assert!(guard(true, std::slice::from_ref(&enable), &not_read).is_some());
        assert!(guard(true, std::slice::from_ref(&enable), &creating(FORGED)).is_some());
        assert!(guard(true, &[create.clone(), enable.clone()], &creating(FORGED)).is_none());
        // Created at one address, another switched on.
        let elsewhere = Address::repeat_byte(0x0e);
        assert!(
            guard(
                true,
                &[create.clone(), enable.clone()],
                &creating(elsewhere)
            )
            .is_some()
        );
        // A Makina-factory module is never asked.
        assert!(guard(false, std::slice::from_ref(&enable), &not_read).is_none());
    }
}
