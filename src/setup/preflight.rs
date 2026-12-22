//! Execute-time hard gate: run the relevant subset of setup checks for the
//! call and refuse typed (`setup_incomplete`, instruction-bearing) on any
//! `missing`. `unverified` (RPC flake) proceeds with a warning: the on-chain
//! revert and taxonomy decoding remain the backstop.

use alloy::{primitives::Address, sol_types::SolCall};

use crate::{
    chain::module::IMakinaXModule,
    error::{Error, Result},
    instructions::InstructionLibrary,
    pipeline::PipelineCtx,
    settings::MachineConfig,
    setup::{CheckStatus, probe, requirements::Requirement},
    writes::CallSpec,
};

/// If this call is a raw `sendOutBridgeTransfer` to the machine's module,
/// decode the BridgeOrder. Bridges have no dedicated CallSpec on this path.
pub fn decode_bridge_order(
    cfg: &MachineConfig,
    call: &CallSpec,
) -> Option<IMakinaXModule::BridgeOrder> {
    let CallSpec::Raw { to, data, .. } = call else {
        return None;
    };
    let to: Address = to.parse().ok()?;
    if to != cfg.module {
        return None;
    }
    let bytes = alloy::primitives::hex::decode(data.trim_start_matches("0x")).ok()?;
    if bytes.len() < 4 || bytes[..4] != IMakinaXModule::sendOutBridgeTransferCall::SELECTOR {
        return None;
    }
    IMakinaXModule::sendOutBridgeTransferCall::abi_decode(&bytes)
        .ok()
        .map(|c| c.order)
}

/// Requirements relevant to THIS call. On-chain-checkable ones only.
fn relevant_requirements(
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
) -> Vec<Requirement> {
    use std::collections::BTreeSet;
    let mut reqs = Vec::new();
    let mut tokens: BTreeSet<Address> = BTreeSet::new();
    match call {
        // The feed-route predicate, not a local copy: only affected/underlying
        // tokens require a direct route. Instruction-valued position tokens are
        // valued through their accounting instruction.
        CallSpec::ManagePosition {
            mgmt_action,
            acct_action,
            ..
        } => {
            let actions: Vec<&crate::instructions::Action> =
                [Some(mgmt_action), acct_action.as_ref()]
                    .into_iter()
                    .flatten()
                    .filter_map(|name| lib.get(name).ok())
                    .collect();
            tokens.extend(crate::instructions::feed_required_tokens(actions));
        }
        CallSpec::Harvest { action, .. } => {
            if let Ok(a) = lib.get(action) {
                tokens.extend(crate::instructions::feed_required_tokens([a]));
            }
        }
        CallSpec::Swap { order: Some(o), .. } => {
            tokens.extend(o.input_token.parse::<Address>().ok());
            tokens.extend(o.output_token.parse::<Address>().ok());
        }
        CallSpec::Bridge { order } => {
            // Unlike the raw sendOutBridgeTransfer path (decode_bridge_order,
            // below), the output token is IN the call here — no bridge_intents
            // lookup needed to derive BridgeRoute.
            if let (Ok(input), Ok(output)) = (
                order.input_token.parse::<Address>(),
                order.output_token.parse::<Address>(),
            ) {
                tokens.insert(input);
                if let Some(dest_chain_id) = crate::chain::chain_id_for(&order.dest_chain) {
                    reqs.push(Requirement::BridgeEncoder {
                        bridge_id: order.bridge_id,
                    });
                    reqs.push(Requirement::BridgeRoute {
                        bridge_id: order.bridge_id,
                        input_token: input,
                        dest_chain_id,
                        output_token: output,
                    });
                    if let Some(Ok(recipient)) =
                        order.recipient.as_deref().map(str::parse::<Address>)
                    {
                        reqs.push(Requirement::BridgeRecipient {
                            bridge_id: order.bridge_id,
                            dest_chain_id,
                            recipient,
                        });
                    }
                    reqs.push(Requirement::BridgeLossCap {
                        bridge_id: order.bridge_id,
                    });
                }
            }
        }
        _ => {}
    }
    tokens.remove(&Address::ZERO);
    reqs.extend(
        tokens
            .into_iter()
            .map(|token| Requirement::FeedRoute { token }),
    );

    if let Some(order) = decode_bridge_order(cfg, call) {
        // A destinationChainId that doesn't fit in u64 is not a real chain: emit no
        // bridge requirements rather than probing bogus ones.
        if let Ok(dest_chain_id) = u64::try_from(order.destinationChainId) {
            let bridge_id = order.bridgeId;
            reqs.push(Requirement::BridgeEncoder { bridge_id });
            // Route needs the OUTPUT token, which BridgeOrder does not carry:
            // take it from the matching configured intent when there is one.
            if let Some(bi) = cfg.bridge_intents.iter().find(|bi| {
                bi.bridge_id == bridge_id
                    && bi.input_token == order.inputToken
                    && crate::chain::chain_id_for(&bi.dest_chain) == Some(dest_chain_id)
            }) {
                reqs.push(Requirement::BridgeRoute {
                    bridge_id,
                    input_token: order.inputToken,
                    dest_chain_id,
                    output_token: bi.output_token,
                });
            }
            reqs.push(Requirement::BridgeRecipient {
                bridge_id,
                dest_chain_id,
                recipient: order.recipient,
            });
            reqs.push(Requirement::BridgeLossCap { bridge_id });
        }
    }
    reqs
}

/// The action's token set, lowercased hex — for matching against DECLARED
/// requirements' string args. Deliberately WIDER than the inferred set above:
/// position tokens stay in, so a package that declares a route for its own
/// vault share is still MATCHED and surfaced as suspect, rather than
/// silently unmatched. `gate` then declines to hard-refuse on it. Matching and
/// blocking are separate decisions — do not "align" this with the inference.
fn call_tokens(lib: &InstructionLibrary, call: &CallSpec) -> Vec<String> {
    use std::collections::BTreeSet;
    let mut tokens: BTreeSet<Address> = BTreeSet::new();
    match call {
        CallSpec::ManagePosition {
            mgmt_action,
            acct_action,
            ..
        } => {
            for name in [Some(mgmt_action), acct_action.as_ref()]
                .into_iter()
                .flatten()
            {
                if let Ok(a) = lib.get(name) {
                    tokens.extend(a.instruction.affected_tokens.iter().copied());
                    tokens.extend(a.instruction.position_tokens.iter().copied());
                }
            }
        }
        CallSpec::Harvest { action, .. } => {
            if let Ok(a) = lib.get(action) {
                tokens.extend(a.instruction.affected_tokens.iter().copied());
            }
        }
        CallSpec::Swap { order: Some(o), .. } => {
            tokens.extend(o.input_token.parse::<Address>().ok());
            tokens.extend(o.output_token.parse::<Address>().ok());
        }
        CallSpec::Bridge { order } => {
            tokens.extend(order.input_token.parse::<Address>().ok());
        }
        _ => {}
    }
    tokens.remove(&Address::ZERO);
    tokens
        .iter()
        .map(|t| format!("{t:?}").to_ascii_lowercase())
        .collect()
}

/// A declared bridge requirement this call does NOT depend on, and why.
///
/// Reported, never probed and never blocking: an unmet requirement on a lane
/// this transfer does not use is a fact about the install, not a reason to
/// refuse.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DormantLane {
    pub requirement: String,
    pub package_id: String,
    pub lane: String,
    /// The manifest's `who` — whose requirement it is.
    pub who: String,
    pub reason: String,
}

/// The declared requirements THIS CALL depends on, plus the lanes it does not.
#[derive(Debug, Clone, Default)]
pub struct ScopedDeclared {
    pub requirements: Vec<Requirement>,
    pub dormant: Vec<DormantLane>,
}

/// Scope a package's declared requirements to the call at hand: swaps take
/// `type:"swapper"` declarations, bridge sends take the declaring bridge's
/// requirements, token-touching actions take `feed_route` declarations naming
/// one of the action's tokens.
///
/// A declared bridge requirement is in scope only when the concrete order runs
/// on the declaring lane (`BridgeLane::matches`: bridgeId, input token,
/// destination chain). A lane whose identity the manifest did not supply stays
/// blocking, because scope-unknown must fail closed.
fn relevant_declared(
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
    chain_id: u64,
    installed: &[crate::packages::registry::InstalledPackage],
    registry: &crate::bridges::selection::BridgeScope,
) -> ScopedDeclared {
    // Unscoped here: this gate filters by the tokens THIS CALL touches
    // (call_tokens below), which is a narrower and more specific scope than the
    // whole root. Applying both would be redundant, and the call-scoped filter
    // is the one that must govern an execute-time refusal.
    let declared = crate::setup::requirements::derive_declared(chain_id, installed, None, registry);
    if declared.is_empty() {
        return ScopedDeclared::default();
    }
    let tokens = call_tokens(lib, call);
    // The concrete order's identity: bridgeId, input token, destination chain.
    let order = match call {
        CallSpec::Bridge { order } => Some((
            u64::from(order.bridge_id),
            order.input_token.parse::<Address>().ok(),
            crate::chain::chain_id_for(&order.dest_chain),
        )),
        _ => decode_bridge_order(cfg, call).map(|o| {
            (
                u64::from(o.bridgeId),
                Some(o.inputToken),
                u64::try_from(o.destinationChainId).ok(),
            )
        }),
    };
    let is_swap = matches!(call, CallSpec::Swap { .. });
    let mut out = ScopedDeclared::default();
    for r in declared {
        // A package whose lanes for this module are unknown: every bridge
        // send is in scope, since none of its lanes can be ruled out.
        if matches!(r, Requirement::BridgeLanesUnverified { .. }) {
            if order.is_some() {
                out.requirements.push(r);
            }
            continue;
        }
        let Requirement::Declared {
            lane,
            req,
            package_id,
            ..
        } = &r
        else {
            continue;
        };
        let keep = match lane {
            Some(l) => {
                match (l.is_identifiable(), order) {
                    // The lane is named and the order is a bridge: exact match.
                    (true, Some((bid, Some(input), Some(dest)))) => l.matches(bid, input, dest),
                    // The lane is named and this call is not a bridge (or its
                    // order could not be read): no bridge requirement applies.
                    (true, _) => false,
                    // FAIL CLOSED: the manifest did not name the lane's token,
                    // so nothing can prove this requirement is irrelevant. It
                    // keeps blocking, and the check's detail says why (probe.rs
                    // renders the inability).
                    (false, _) => true,
                }
            }
            None => match req.req_type.as_str() {
                "swapper" => is_swap,
                "feed_route" => req
                    .check
                    .args
                    .iter()
                    .any(|a| tokens.iter().any(|t| t.eq_ignore_ascii_case(a))),
                _ => false,
            },
        };
        if keep {
            out.requirements.push(r);
        } else if let Some(l) = lane {
            // Only BRIDGE lanes become dormant notes. A filtered-out feed_route
            // or swapper is scoped by the tokens the call touches, which is
            // already the narrowest possible statement and needs no disclosure.
            out.dormant.push(DormantLane {
                requirement: crate::setup::requirements::label(&r),
                package_id: package_id.clone(),
                lane: l.describe(),
                who: req.who.clone(),
                reason: format!(
                    "declared for a lane this transfer does not use — not checked and not \
                     blocking. It is dormant capability: run verify_setup to see whether it is \
                     satisfied, and note that a `{}` requirement is not the operator's to fix.",
                    req.who
                ),
            });
        }
    }
    out
}

/// Run the relevant subset of setup checks for this call (empty when no
/// requirement applies, with no RPC reads since `relevant_requirements` is
/// pure). Shared by the hard gate (`gate`, below) and the simulate-time
/// advisory (`simulate_with_policy`'s `setup_gaps`), so both see the same
/// checks. Package-declared requirements join the inferred set through the
/// same probe.
pub async fn relevant_checks(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
) -> Vec<crate::setup::Check> {
    scoped_checks(ctx, machine, cfg, lib, call).await.0
}

/// `relevant_checks` plus the out-of-lane requirements it deliberately did not
/// check. One function computes both, so the gate and the simulate-time
/// advisory see the same set.
pub async fn scoped_checks(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
) -> (Vec<crate::setup::Check>, Vec<DormantLane>) {
    let mut reqs = relevant_requirements(cfg, lib, call);
    let mut dormant = Vec::new();
    if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
        let installed =
            crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
                .list(machine)
                .unwrap_or_default();
        if !installed.is_empty() {
            let registry = crate::bridges::selection::BridgeScope::for_machine(
                &ctx.providers,
                cfg,
                &installed,
            )
            .await;
            let scoped = relevant_declared(cfg, lib, call, chain_id, &installed, &registry);
            reqs.extend(scoped.requirements);
            dormant = scoped.dormant;
        }
    }
    if reqs.is_empty() {
        return (Vec::new(), dormant);
    }
    // The gate consults the SATISFIED-only cache. A missing
    // requirement is never cached, so a gap fixed in the Safe UI clears on the
    // very next attempt; a satisfied one is re-read at most every 90s.
    (
        probe::run_checks_cached(
            Some(&ctx.setup_cache),
            &ctx.providers,
            &ctx.settings,
            machine,
            cfg,
            lib,
            &reqs,
        )
        .await,
        dormant,
    )
}

/// A raw `sendOutBridgeTransfer` for a bridge id this build has no
/// tracker/claim support for (CCTP, LayerZero, or an unrecognized id). Pure: no
/// chain read. `gate` refuses these before any probing, since `unverified`
/// checks would otherwise wave the send through.
fn deferred_bridge_name(bridge_id: u16) -> Option<&'static str> {
    match crate::bridges::BridgeKind::from_id(bridge_id) {
        // `pipeline::resolve_call` refuses a new Across send before this gate.
        Some(crate::bridges::BridgeKind::AcrossV4) => None,
        // Names come from `BridgeKind::protocol`, never restated here.
        Some(other) => Some(other.protocol()),
        None => Some("an unrecognized bridge"),
    }
}

/// The bridge a raw send names when Orbit cannot track it: the gate's first
/// refusal, and what `ready_to_execute` reports for it. Pure: no chain read.
pub fn unsupported_bridge(cfg: &MachineConfig, call: &CallSpec) -> Option<(u16, &'static str)> {
    let order = decode_bridge_order(cfg, call)?;
    deferred_bridge_name(order.bridgeId).map(|name| (order.bridgeId, name))
}

/// Split the MISSING checks into (blocking, suspect-vault-share).
///
/// A declared `feed_route` whose target the probe judged an instruction-valued
/// vault share is reported `missing` but never hard-refuses execution: that
/// would demand the route the same check says not to sign. The on-chain revert
/// stays the backstop.
pub(crate) fn blocking_and_suspect(
    checks: &[crate::setup::Check],
) -> (Vec<&crate::setup::Check>, Vec<&crate::setup::Check>) {
    checks
        .iter()
        .filter(|c| c.status == CheckStatus::Missing)
        .partition(|c| !crate::setup::is_loud_but_not_blocking(c))
}

/// The hard gate. Err(SetupIncomplete) iff any relevant check is MISSING.
pub async fn gate(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
) -> Result<()> {
    // A raw `sendOutBridgeTransfer` to CCTP/LayerZero/an unknown bridge id has no
    // tracker/claim support, and its requirements would probe as `unverified`.
    // Refuse typed, with no chain probing.
    if let Some((bridge_id, name)) = unsupported_bridge(cfg, call) {
        return Err(Error::SetupIncomplete {
            machine: machine.to_string(),
            summary: format!(
                "{name} bridge sends (bridgeId {bridge_id}) have no tracker/claim support yet"
            ),
            instructions:
                "send USDC with kind \"bridge\" and bridge_id 3 instead of a raw call; no other \
                 bridge is available"
                    .to_string(),
            owners: "kit".to_string(),
            checks_json: "[]".to_string(),
        });
    }
    let (checks, dormant) = scoped_checks(ctx, machine, cfg, lib, call).await;
    // Out-of-lane requirements are dormant capability, not a gap: logged rather
    // than dropped.
    for d in &dormant {
        tracing::debug!(
            machine,
            requirement = %d.requirement,
            lane = %d.lane,
            who = %d.who,
            "declared requirement is out of this call's lane — not checked, not blocking"
        );
    }
    if checks.is_empty() {
        return Ok(());
    }
    // A package whose lanes for this module could not be established
    // contributed no lane checks. A bridge send is never made without them:
    // refuse, plainly. A package whose settings do not cover this module
    // says so (retrying will not help); a registry that could not be read
    // says to try again. Only a bridge call carries these requirements
    // (`relevant_declared`).
    use crate::setup::requirements::{
        BRIDGE_LANES_LABEL, BRIDGE_LANES_NOT_COVERED, BRIDGE_LANES_NOT_COVERED_LABEL,
        BRIDGE_LANES_UNCHECKED,
    };
    let not_covered = checks
        .iter()
        .find(|c| c.requirement.starts_with(BRIDGE_LANES_NOT_COVERED_LABEL));
    let unread = checks
        .iter()
        .find(|c| c.requirement.starts_with(BRIDGE_LANES_LABEL));
    if let Some(unchecked) = not_covered.or(unread) {
        tracing::warn!(
            machine,
            check = %unchecked.requirement,
            detail = %unchecked.detail,
            "bridge send refused: this package's lanes for the module are unverified"
        );
        let (summary, instructions, owners) = if not_covered.is_some() {
            (BRIDGE_LANES_NOT_COVERED, "", "curator")
        } else {
            (
                BRIDGE_LANES_UNCHECKED,
                "try the transfer again in a minute",
                "unknown",
            )
        };
        return Err(Error::SetupIncomplete {
            machine: machine.to_string(),
            summary: summary.to_string(),
            instructions: instructions.to_string(),
            owners: owners.to_string(),
            checks_json: serde_json::to_string(&[unchecked]).unwrap_or_else(|_| "[]".into()),
        });
    }
    let unverified: Vec<&crate::setup::Check> = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Unverified)
        .collect();
    if !unverified.is_empty() {
        tracing::warn!(
            machine,
            checks = %unverified.iter().map(|c| c.requirement.as_str()).collect::<Vec<_>>().join(", "),
            "preflight could not verify some setup checks (RPC failure) — proceeding; the on-chain revert is the backstop"
        );
    }
    let (missing, suspect) = blocking_and_suspect(&checks);
    for c in &suspect {
        // The check's own detail, not a hardcoded sentence: this family has two
        // members (the suspect vault-share route and the stale route) and each must be
        // described correctly.
        tracing::warn!(
            machine,
            check = %c.requirement,
            detail = %c.detail,
            "an UNSATISFIED setup check that must not gate execution — reported by verify_setup and counted against `ready`, but not refused here"
        );
    }
    if missing.is_empty() {
        return Ok(());
    }
    // Each blocking gap names ITSELF, its lane (the requirement label carries it
    // per lane) and WHOSE it is. A reader must not have to infer from prose
    // whether they can act on this.
    let summary = missing
        .iter()
        .map(|c| {
            let who = c
                .fix
                .as_ref()
                .map(|f| format!("{:?}", f.owner).to_lowercase())
                .unwrap_or_else(|| "unknown".into());
            format!("`{}` [{}] — {}", c.requirement, who, c.detail)
        })
        .collect::<Vec<_>>()
        .join("; ");
    let mut owner_set: std::collections::BTreeSet<String> = missing
        .iter()
        .filter_map(|c| c.fix.as_ref())
        .map(|f| format!("{:?}", f.owner).to_lowercase())
        .collect();
    if owner_set.is_empty() {
        owner_set.insert("unknown".into());
    }
    let instructions = missing
        .iter()
        .filter_map(|c| c.fix.as_ref().map(crate::setup::instruction_line))
        .collect::<Vec<_>>()
        .join("; ");
    let failing: Vec<&crate::setup::Check> = missing;
    Err(Error::SetupIncomplete {
        machine: machine.to_string(),
        summary,
        instructions,
        owners: owner_set.into_iter().collect::<Vec<_>>().join(", "),
        checks_json: serde_json::to_string(&failing).unwrap_or_else(|_| "[]".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writes::CallSpec;
    use alloy::{
        primitives::{Address, U256},
        sol_types::SolCall,
    };

    fn bridge_raw(module: Address) -> CallSpec {
        bridge_raw_id(module, 1)
    }

    fn bridge_raw_id(module: Address, bridge_id: u16) -> CallSpec {
        let order = crate::chain::module::IMakinaXModule::BridgeOrder {
            bridgeId: bridge_id,
            destinationChainId: U256::from(1u64),
            recipient: "0x5aFE00000000000000000000000000000000A001"
                .parse()
                .unwrap(),
            inputToken: "0x4200000000000000000000000000000000000006"
                .parse()
                .unwrap(),
            inputAmount: U256::from(1u64),
            minOutputAmount: U256::from(1u64),
            extraData: Default::default(),
        };
        let data =
            crate::chain::module::IMakinaXModule::sendOutBridgeTransferCall { order }.abi_encode();
        CallSpec::Raw {
            to: format!("{module:?}"),
            data: format!("0x{}", alloy::primitives::hex::encode(&data)),
            value: None,
        }
    }

    #[test]
    fn decodes_bridge_order_from_raw_calldata() {
        let module: Address = "0x5AfE00000000000000000000000000000000b001"
            .parse()
            .unwrap();
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let order = decode_bridge_order(&cfg, &bridge_raw(module)).expect("decoded");
        assert_eq!(order.bridgeId, 1);
        assert_eq!(order.destinationChainId, U256::from(1u64));
        // Raw to a DIFFERENT address is not a module bridge call.
        let other: Address = Address::ZERO;
        assert!(decode_bridge_order(&cfg, &bridge_raw(other)).is_none());
        // Non-bridge raw calldata → None.
        let not_bridge = CallSpec::Raw {
            to: format!("{module:?}"),
            data: "0xdeadbeef".into(),
            value: None,
        };
        assert!(decode_bridge_order(&cfg, &not_bridge).is_none());
    }

    /// `unverified` (RPC down) does not refuse: the on-chain revert + taxonomy
    /// stay the backstop. Only `missing` refuses.
    #[tokio::test]
    async fn dead_rpc_gate_proceeds() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let call = bridge_raw(cfg.module);
        assert!(gate(&ctx, "demo", &cfg, &lib, &call).await.is_ok());
    }

    /// The published Starter Kit 0.10.0 (it has `additional_registries`).
    fn kit_0_10_0() -> crate::packages::registry::InstalledPackage {
        let raw = include_str!("../../tests/fixtures/dialectic-starter-kit-0.10.0.manifest.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let manifest = crate::packages::verify_manifest(&v).unwrap();
        crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: Some(raw.to_string()),
        }
    }

    /// Unverified lanes are in scope for a bridge call, not for another call.
    #[tokio::test]
    async fn unverified_lanes_are_in_scope_for_a_bridge_only() {
        let s = crate::setup::requirements::tests_support::demo_settings(true);
        let mut cfg = s.machines["demo"].clone();
        cfg.chain = "mainnet".into();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let installed = [kit_0_10_0()];
        let unread = crate::bridges::selection::BridgeScope::Unread("rpc down".into());
        let is_unverified =
            |r: &Requirement| matches!(r, Requirement::BridgeLanesUnverified { .. });
        let bridge = relevant_declared(&cfg, &lib, &tests_support_weth(), 1, &installed, &unread);
        assert!(
            bridge.requirements.iter().any(is_unverified),
            "{:?}",
            bridge.requirements
        );
        let other = CallSpec::Raw {
            to: format!("{:?}", cfg.module),
            data: "0xdeadbeef".into(),
            value: None,
        };
        let not_bridge = relevant_declared(&cfg, &lib, &other, 1, &installed, &unread);
        assert!(!not_bridge.requirements.iter().any(is_unverified));
    }

    fn tests_support_weth() -> CallSpec {
        super::lane_scope_tests::weth_bridge_order()
    }

    /// An Across send whose package lanes could not be established is refused at
    /// the gate, plainly, even though every probe is merely unverified (dead RPC).
    #[tokio::test]
    async fn the_gate_refuses_a_bridge_send_with_unverified_lanes() {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let dir = tempfile::tempdir().unwrap();
        s.packages.dir = Some(dir.path().join("packages"));
        crate::packages::registry::PackageRegistry::new(s.registry_dir())
            .install("demo", kit_0_10_0())
            .unwrap();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = gate(&ctx, "demo", &cfg, &lib, &bridge_raw(cfg.module))
            .await
            .unwrap_err();
        match err {
            Error::SetupIncomplete { summary, .. } => {
                assert_eq!(summary, crate::setup::requirements::BRIDGE_LANES_UNCHECKED)
            }
            other => panic!("expected the plain refusal, got {other:?}"),
        }
    }

    /// A module the package's settings do not cover is refused with the permanent
    /// sentence, never "try again".
    #[tokio::test]
    async fn the_gate_says_when_the_package_does_not_cover_the_module() {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let dir = tempfile::tempdir().unwrap();
        s.packages.dir = Some(dir.path().join("packages"));
        crate::packages::registry::PackageRegistry::new(s.registry_dir())
            .install("demo", kit_0_10_0())
            .unwrap();
        let mut cfg = s.machines["demo"].clone();
        // Its own module, on a registry Starter Kit 0.10.0 does not name.
        cfg.module = "0x00000000000000000000000000000000000ca5e2"
            .parse()
            .unwrap();
        crate::bridges::selection::BridgeScope::remember(
            &cfg.chain,
            cfg.module,
            "0x00000000000000000000000000000000000000c7"
                .parse()
                .unwrap(),
        );
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = gate(&ctx, "demo", &cfg, &lib, &bridge_raw(cfg.module))
            .await
            .unwrap_err();
        match err {
            Error::SetupIncomplete {
                summary, owners, ..
            } => {
                assert_eq!(
                    summary,
                    crate::setup::requirements::BRIDGE_LANES_NOT_COVERED
                );
                assert_eq!(owners, "curator");
            }
            other => panic!("expected the permanent refusal, got {other:?}"),
        }
    }

    /// A raw `sendOutBridgeTransfer` for a bridge id this build cannot track
    /// refuses typed before any chain probing, even against a dead RPC ctx.
    #[tokio::test]
    async fn raw_bridge_order_for_deferred_bridge_refuses_before_probing() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        // Both deferred ids refuse before any probing and are each named correctly
        // (id 2 = LayerZero, id 3 = CCTP), via `BridgeKind` rather than a literal.
        for kind in [
            crate::bridges::BridgeKind::LzV2,
            crate::bridges::BridgeKind::CctpV2,
        ] {
            let call = bridge_raw_id(cfg.module, kind.id());
            let err = gate(&ctx, "demo", &cfg, &lib, &call).await.unwrap_err();
            match err {
                Error::SetupIncomplete {
                    summary,
                    instructions,
                    ..
                } => {
                    assert!(
                        summary.contains(kind.protocol()),
                        "id {} must be named {}: {summary}",
                        kind.id(),
                        kind.protocol()
                    );
                    assert!(instructions.contains("bridge_id 3"), "{instructions}");
                    assert!(!instructions.contains("Across"), "{instructions}");
                }
                other => panic!("expected SetupIncomplete for {kind:?}, got {other:?}"),
            }
        }
    }

    /// The native `CallSpec::Bridge` path: unlike raw sendOutBridgeTransfer,
    /// the output token is IN the call, so BridgeRoute is always derivable —
    /// no bridge_intents lookup needed.
    #[tokio::test]
    async fn relevant_requirements_for_native_bridge_call() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let call = CallSpec::Bridge {
            order: crate::writes::BridgeOrderArgs {
                bridge_id: 1,
                dest_chain: "mainnet".into(),
                recipient: Some("0x5aFE00000000000000000000000000000000A001".into()),
                input_token: "0x4200000000000000000000000000000000000006".into(),
                output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
                input_amount: "1".into(),
                min_output_amount: "1".into(),
                amounts: Default::default(),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        };
        // `lib` is unused by the Bridge arm; load the base rootfile like the
        // other tests in this module do (`dead_rpc_gate_proceeds`, below).
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let reqs = relevant_requirements(&cfg, &lib, &call);
        let labels: Vec<String> = reqs.iter().map(crate::setup::requirements::label).collect();
        assert!(
            labels.contains(&"feed_route:0x4200000000000000000000000000000000000006".to_string()),
            "{labels:?}"
        );
        assert!(
            labels.contains(&"bridge_encoder:1".to_string()),
            "{labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.starts_with("bridge_route:1:")),
            "{labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.starts_with("bridge_recipient:1:")),
            "{labels:?}"
        );
        assert!(
            labels.contains(&"bridge_loss_cap:1".to_string()),
            "{labels:?}"
        );
    }

    /// The execute-time gate derives feed-route requirements through the shared
    /// predicate (`instructions::feed_required_tokens`), not a local copy: a vault
    /// deposit and its paired accounting instruction need a direct route for the
    /// underlying only, since the vault share is valued through the accounting
    /// instruction.
    #[tokio::test]
    async fn position_tokens_never_gate_execution() {
        let s = crate::setup::requirements::tests_support::demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;

        // The fixture's accounting instruction carrying a receipt token, plus a
        // management instruction for the same underlying.
        let acct = lib
            .iter()
            .find(|a| !a.instruction.position_tokens.is_empty())
            .expect("fixture has an accounting action carrying a position token");
        let share = acct.instruction.position_tokens[0];
        let underlying = acct.instruction.affected_tokens[0];
        let mgmt = lib
            .iter()
            .find(|a| {
                a.instruction.position_tokens.is_empty()
                    && a.instruction.affected_tokens.contains(&underlying)
            })
            .expect("fixture has a management action for the same underlying");

        let call = CallSpec::ManagePosition {
            mgmt_action: mgmt.qualified_name.clone(),
            acct_action: Some(acct.qualified_name.clone()),
            mgmt_params: Default::default(),
            acct_params: Default::default(),
        };
        let labels: Vec<String> = relevant_requirements(&cfg, &lib, &call)
            .iter()
            .map(crate::setup::requirements::label)
            .collect();
        assert!(
            labels.contains(&format!("feed_route:{underlying:?}")),
            "{labels:?}"
        );
        assert!(
            !labels.contains(&format!("feed_route:{share:?}")),
            "the vault share must never be gated on a direct oracle route: {labels:?}"
        );
    }

    /// An unsatisfied declared feed_route for an instruction-valued vault share is
    /// surfaced but never blocks. A genuine gap alongside it still blocks.
    #[test]
    fn suspect_vault_share_route_is_loud_but_never_blocking() {
        use crate::setup::{Check, CheckStatus, Fix, Fixer, SUSPECT_ROUTE_KEY};
        let check = |requirement: &str, suspect: bool| Check {
            requirement: requirement.to_string(),
            status: CheckStatus::Missing,
            detail: "expectation failed".into(),
            fix: Some(Fix {
                owner: Fixer::SafeOwner,
                action: "setFeedRoute(0xVaultShare, …)".into(),
                params: if suspect {
                    serde_json::json!({ SUSPECT_ROUTE_KEY: "risks DOUBLE-COUNTING — do NOT sign" })
                } else {
                    serde_json::json!({})
                },
                where_: "Makina Safe app".into(),
            }),
            out_of_scope: None,
        };
        let checks = vec![
            check("declared:dialectic/usd-yield:feed_route:0", true),
            check("operator_authorized:0x28C6…1d60", false),
        ];
        let (blocking, suspect) = blocking_and_suspect(&checks);
        assert_eq!(suspect.len(), 1, "{suspect:?}");
        assert!(
            suspect[0].requirement.starts_with("declared:"),
            "{suspect:?}"
        );
        assert_eq!(
            blocking.len(),
            1,
            "a real gap must still refuse: {blocking:?}"
        );
        assert!(
            blocking[0].requirement.starts_with("operator_authorized"),
            "{blocking:?}"
        );

        // An `ok` check is never in either bucket.
        let passing = vec![Check {
            status: CheckStatus::Ok,
            ..check("declared:dialectic/usd-yield:feed_route:0", true)
        }];
        let (blocking, suspect) = blocking_and_suspect(&passing);
        assert!(blocking.is_empty() && suspect.is_empty());
    }

    /// A stale feed route does not block an exit.
    ///
    /// `verify_setup` counts a stale route against `ready`, but this gate keys on
    /// `feed_route` for any token-touching action and has no notion of direction.
    /// Exits, repays and de-risking are never blocked by a data or staleness
    /// degradation: claims fail closed, exits fail open.
    #[test]
    fn a_stale_feed_route_is_loud_but_never_blocks_an_exit() {
        use crate::setup::{Check, CheckStatus, Fix, Fixer, STALE_ROUTE_KEY};
        let stale = Check {
            requirement: "feed_route:0x4200000000000000000000000000000000000006".into(),
            status: CheckStatus::Missing,
            detail: "registered, and NOT ANSWERING within the module's own terms".into(),
            fix: Some(Fix {
                owner: Fixer::SafeOwner,
                action: "the route does not satisfy the module's declared threshold".into(),
                params: serde_json::json!({ STALE_ROUTE_KEY: "reported, not gating" }),
                where_: "Makina Safe app".into(),
            }),
            out_of_scope: None,
        };
        let real_gap = Check {
            requirement: "operator_authorized:0x28C6…1d60".into(),
            status: CheckStatus::Missing,
            detail: "not an operator".into(),
            fix: None,
            out_of_scope: None,
        };

        let both = [stale.clone(), real_gap];
        let (blocking, loud) = blocking_and_suspect(&both);
        assert_eq!(
            loud.len(),
            1,
            "the stale route is reported, not refused: {loud:?}"
        );
        assert!(loud[0].requirement.starts_with("feed_route:"), "{loud:?}");
        // NON-VACUITY: a genuine configuration gap alongside it still refuses,
        // so this is not a gate that stopped gating.
        assert_eq!(blocking.len(), 1, "{blocking:?}");
        assert!(
            blocking[0].requirement.starts_with("operator_authorized"),
            "{blocking:?}"
        );

        // And the SAME check without the marker blocks — so the exemption is
        // the marker's doing and not something about feed routes in general.
        let unmarked = Check {
            fix: stale.fix.clone().map(|f| Fix {
                params: serde_json::json!({}),
                ..f
            }),
            ..stale
        };
        let (blocking, loud) = blocking_and_suspect(std::slice::from_ref(&unmarked));
        assert!(loud.is_empty(), "{loud:?}");
        assert_eq!(blocking.len(), 1, "{blocking:?}");
    }

    /// `relevant_checks` must early-out with NO RPC dependence when the call
    /// carries no relevant requirement at all (a raw call to some address
    /// that is not the machine's module — not a bridge call, no feed-route
    /// tokens either). This runs against the DEAD-RPC ctx and must still
    /// return empty rather than hang or error, proving the pure early-out
    /// (`relevant_requirements` empty => `run_checks` never invoked).
    #[tokio::test]
    async fn relevant_checks_empty_for_non_bridge_raw_call() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let not_bridge = CallSpec::Raw {
            to: format!("{:?}", Address::ZERO),
            data: "0xdeadbeef".into(),
            value: None,
        };
        let checks = relevant_checks(&ctx, "demo", &cfg, &lib, &not_bridge).await;
        assert!(checks.is_empty(), "{:?}", checks);
    }
}

#[cfg(test)]
pub mod lane_scope_tests {
    //! Lane-scoping acceptance, driven by the vendored, sha-asserted starter-kit
    //! manifest rather than a hand-built fixture.
    use super::*;
    use crate::writes::{BridgeOrderArgs, CallSpec};

    const SHIPPED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/dialectic-starter-kit-0.7.1.manifest.json"
    ));

    /// WETH on mainnet, and cbBTC's sibling — the two `bridgeId: 1` lanes that
    /// depart chain 1 in the shipped manifest.
    const WETH_MAINNET: &str = "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2";
    const WETH_BASE: &str = "0x4200000000000000000000000000000000000006";
    const WBTC_MAINNET: &str = "0x2260fac5e5542a773aa44fbcfedf7c193bc2c599";
    const CBBTC_BASE: &str = "0x0555e30da8f98308edb960aa94c0db47230d2b9c";

    pub fn shipped_install() -> crate::packages::registry::InstalledPackage {
        let v: serde_json::Value = serde_json::from_str(SHIPPED).unwrap();
        let manifest = crate::packages::verify_manifest(&v).expect("shipped manifest verifies");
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

    pub fn weth_bridge_order() -> CallSpec {
        CallSpec::Bridge {
            order: BridgeOrderArgs {
                bridge_id: 1,
                dest_chain: "base".into(),
                input_token: WETH_MAINNET.into(),
                output_token: WETH_BASE.into(),
                input_amount: "1000000000000000".into(),
                min_output_amount: "999000000000000".into(),
                amounts: Default::default(),
                recipient: Some("0xe599729C2EF323B5758211ee4908CF384Eb18E44".into()),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        }
    }

    async fn lib() -> crate::instructions::InstructionLibrary {
        crate::setup::requirements::tests_support::base_lib().await
    }

    /// A WETH mainnet→Base Across order pulls in only the WETH lane's declared
    /// requirements, not every `bridgeId: 1` lane on chain 1 (WBTC→cbBTC's
    /// `encoder_route` is `"who": "makina"` and unmet).
    #[tokio::test]
    async fn a_weth_order_does_not_inherit_the_wbtc_lanes_requirements() {
        let s = crate::setup::requirements::tests_support::demo_settings(true);
        let mut cfg = s.machines["demo"].clone();
        cfg.chain = "mainnet".into();
        let lib = lib().await;
        let installed = [shipped_install()];
        let scoped = relevant_declared(
            &cfg,
            &lib,
            &weth_bridge_order(),
            1,
            &installed,
            &crate::bridges::selection::BridgeScope::Published,
        );

        let labels: Vec<&str> = scoped
            .requirements
            .iter()
            .map(|r| match r {
                Requirement::Declared { req, .. } => req.req_type.as_str(),
                _ => "?",
            })
            .collect();
        println!("\n─── in scope for the WETH mainnet→Base order ───");
        for r in &scoped.requirements {
            println!("  {}", crate::setup::requirements::label(r));
        }
        println!("─── dormant (declared, other lanes) ───");
        for d in &scoped.dormant {
            println!("  {} [{}] {}", d.requirement, d.who, d.lane);
        }

        // Every in-scope requirement that belongs to a lane belongs to the WETH lane.
        // Lane-less declared requirements (a `feed_route` for a token this call
        // touches) are scoped by token and are correctly present.
        assert!(
            !scoped.requirements.is_empty(),
            "the WETH lane's own requirements must still be checked"
        );
        let in_scope_lanes: Vec<String> = scoped
            .requirements
            .iter()
            .filter(|r| matches!(r, Requirement::Declared { lane: Some(_), .. }))
            .map(crate::setup::requirements::label)
            .collect();
        assert!(
            !in_scope_lanes.is_empty(),
            "the WETH lane's bridge requirements must be checked, not scoped away"
        );
        for l in &in_scope_lanes {
            assert!(
                l.contains(&WETH_MAINNET.to_lowercase()),
                "an out-of-lane requirement is in scope: {l}"
            );
            assert!(
                !l.to_lowercase().contains(WBTC_MAINNET),
                "the WBTC lane must not be in scope: {l}"
            );
        }
        assert!(
            labels.contains(&"encoder_route"),
            "the WETH lane's OWN encoder_route is still checked: {labels:?}"
        );

        // And the other lanes are reported, not vanished — including whose they
        // are, so nobody is told to fix a Makina requirement.
        let wbtc_dormant: Vec<&DormantLane> = scoped
            .dormant
            .iter()
            .filter(|d| d.requirement.to_lowercase().contains(WBTC_MAINNET))
            .collect();
        assert!(
            !wbtc_dormant.is_empty(),
            "the WBTC lane must surface as dormant capability: {:?}",
            scoped.dormant
        );
        assert!(
            wbtc_dormant.iter().any(|d| d.who == "makina"),
            "and it must carry `who`, because a makina requirement is not the operator's to fix"
        );
        assert!(
            scoped
                .dormant
                .iter()
                .all(|d| d.reason.contains("not blocking")),
            "{:?}",
            scoped.dormant
        );
    }

    /// The other half of the same property: the WBTC order sees the WBTC lane,
    /// and WETH becomes the dormant one. A filter that simply dropped everything
    /// would pass the test above and fail this one.
    #[tokio::test]
    async fn the_scope_follows_the_order_not_a_hardcoded_lane() {
        let s = crate::setup::requirements::tests_support::demo_settings(true);
        let mut cfg = s.machines["demo"].clone();
        cfg.chain = "mainnet".into();
        let lib = lib().await;
        let installed = [shipped_install()];
        let wbtc = CallSpec::Bridge {
            order: BridgeOrderArgs {
                bridge_id: 1,
                dest_chain: "base".into(),
                input_token: WBTC_MAINNET.into(),
                output_token: CBBTC_BASE.into(),
                input_amount: "100000".into(),
                min_output_amount: "99000".into(),
                amounts: Default::default(),
                recipient: Some("0xe599729C2EF323B5758211ee4908CF384Eb18E44".into()),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        };
        let scoped = relevant_declared(
            &cfg,
            &lib,
            &wbtc,
            1,
            &installed,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let lanes: Vec<String> = scoped
            .requirements
            .iter()
            .filter(|r| matches!(r, Requirement::Declared { lane: Some(_), .. }))
            .map(crate::setup::requirements::label)
            .collect();
        assert!(!lanes.is_empty(), "the WBTC lane must be checked");
        for l in &lanes {
            assert!(l.contains(WBTC_MAINNET), "{l}");
        }
        assert!(
            scoped
                .dormant
                .iter()
                .any(|d| d.requirement.contains(&WETH_MAINNET.to_lowercase())),
            "WETH is the dormant lane for a WBTC order: {:?}",
            scoped.dormant
        );
    }

    /// A DESTINATION the order does not use is out of scope too — the lane
    /// identity is (bridgeId, input token, destination), not just the token.
    /// The shipped manifest's Base→mainnet WETH lane must not gate a
    /// mainnet→Base WETH send.
    #[tokio::test]
    async fn the_reverse_direction_of_the_same_token_is_a_different_lane() {
        let s = crate::setup::requirements::tests_support::demo_settings(true);
        let mut cfg = s.machines["demo"].clone();
        cfg.chain = "base".into();
        let lib = lib().await;
        let installed = [shipped_install()];
        // Departing BASE: only the 8453→1 lanes are derived at all.
        let base_to_mainnet = CallSpec::Bridge {
            order: BridgeOrderArgs {
                bridge_id: 1,
                dest_chain: "mainnet".into(),
                input_token: WETH_BASE.into(),
                output_token: WETH_MAINNET.into(),
                input_amount: "1000000000000000".into(),
                min_output_amount: "999000000000000".into(),
                amounts: Default::default(),
                recipient: Some("0xe599729C2EF323B5758211ee4908CF384Eb18E44".into()),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        };
        let scoped = relevant_declared(
            &cfg,
            &lib,
            &base_to_mainnet,
            8453,
            &installed,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let lanes: Vec<String> = scoped
            .requirements
            .iter()
            .filter(|r| matches!(r, Requirement::Declared { lane: Some(_), .. }))
            .map(crate::setup::requirements::label)
            .collect();
        assert!(!lanes.is_empty(), "the departing lane must be checked");
        for l in &lanes {
            assert!(
                l.contains(&WETH_BASE.to_lowercase()) && l.contains("->1"),
                "only the Base→mainnet WETH lane is in scope: {l}"
            );
        }
    }

    /// SCOPE-UNKNOWN FAILS CLOSED. A manifest bridge section with no `token`
    /// cannot be proven irrelevant, so its requirements keep blocking — and the
    /// check says so rather than silently keeping them.
    #[tokio::test]
    async fn a_lane_with_no_token_keeps_blocking() {
        let s = crate::setup::requirements::tests_support::demo_settings(true);
        let mut cfg = s.machines["demo"].clone();
        cfg.chain = "mainnet".into();
        let lib = lib().await;
        let mut pkg = shipped_install();
        // Strip the token from the WBTC lane: now nothing can tell whether its
        // requirements apply to a WETH order.
        for b in pkg.manifest.bridges.iter_mut() {
            if b.token.as_deref() == Some(WBTC_MAINNET) {
                b.token = None;
            }
        }
        let scoped = relevant_declared(
            &cfg,
            &lib,
            &weth_bridge_order(),
            1,
            &[pkg],
            &crate::bridges::selection::BridgeScope::Published,
        );
        let unknown: Vec<String> = scoped
            .requirements
            .iter()
            .map(crate::setup::requirements::label)
            .filter(|l| l.contains("<unknown token>"))
            .collect();
        println!("\n─── unidentifiable lane, kept blocking ───\n{unknown:?}");
        assert!(
            !unknown.is_empty(),
            "a lane whose identity the manifest did not supply must NOT be scoped out — \
             scope-unknown fails closed: {:?}",
            scoped
                .requirements
                .iter()
                .map(crate::setup::requirements::label)
                .collect::<Vec<_>>()
        );
        assert!(
            !scoped.dormant.iter().any(|d| d.lane.contains("unnamed")),
            "and it must not be reported as dormant: it is blocking"
        );
    }

    /// Simulate's advisory and execute's gate compute the same scoped set for the
    /// same call, asserted over the source: `scoped_checks` is the single door,
    /// `relevant_checks` is its success-half wrapper, and `setup_gaps` calls
    /// `scoped_checks` directly for the dormant list.
    #[test]
    fn the_gate_and_the_simulate_advisory_share_one_computation() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut callers: Vec<String> = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).expect("src readable").flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().is_some_and(|x| x == "rs") {
                    let body = std::fs::read_to_string(&p).expect("readable");
                    let rel = p
                        .strip_prefix(&root)
                        .expect("under src")
                        .to_string_lossy()
                        .replace('\\', "/");
                    // `relevant_declared` is the scoping itself; only
                    // `scoped_checks` may call it, and only preflight.rs holds
                    // both.
                    if rel != "setup/preflight.rs" && body.contains("relevant_declared(") {
                        callers.push(format!("{rel}: derives its own declared scope"));
                    }
                }
            }
        }
        assert!(
            callers.is_empty(),
            "a second scoping of declared requirements appeared — route it through \
             preflight::scoped_checks so the gate and the advisory cannot disagree:\n  {}",
            callers.join("\n  ")
        );
    }

    /// Lane identity is part of the requirement's label: two lanes of one package
    /// on the same bridgeId declare the same types at the same indices, so
    /// `bridge{id}:{type}:{index}` alone would give two requirements one name.
    #[test]
    fn two_lanes_on_one_bridge_id_do_not_share_a_label() {
        let installed = [shipped_install()];
        let reqs = crate::setup::requirements::derive_declared(
            1,
            &installed,
            None,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let labels: Vec<String> = reqs.iter().map(crate::setup::requirements::label).collect();
        let unique: std::collections::BTreeSet<&String> = labels.iter().collect();
        assert_eq!(
            labels.len(),
            unique.len(),
            "duplicate requirement labels: {:?}",
            labels
        );
        assert!(
            labels.iter().any(|l| l.contains(WETH_MAINNET))
                && labels.iter().any(|l| l.contains(WBTC_MAINNET)),
            "both chain-1 lanes are present and distinguishable: {labels:?}"
        );
    }
}

#[cfg(test)]
mod cost_tests {
    //! Gate-cache acceptance: the gate's requirement count, before and after
    //! scoping, on the shipped manifest. Each declared requirement is one
    //! `eth_call` (`dyn_call::run_check`), so the requirement count is the read
    //! count for the declared half.
    use super::{lane_scope_tests::*, *};

    #[tokio::test]
    async fn the_weth_bridge_gate_reads_less_after_scoping() {
        let s = crate::setup::requirements::tests_support::demo_settings(true);
        let mut cfg = s.machines["demo"].clone();
        cfg.chain = "mainnet".into();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let installed = [shipped_install()];
        let call = weth_bridge_order();

        // BEFORE: every declared requirement of every lane on this bridgeId.
        let all = crate::setup::requirements::derive_declared(
            1,
            &installed,
            None,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let before_declared = all
            .iter()
            .filter(|r| match r {
                Requirement::Declared { lane: Some(l), .. } => l.bridge_id == 1,
                _ => false,
            })
            .count();

        // AFTER: only this lane's.
        let scoped = relevant_declared(
            &cfg,
            &lib,
            &call,
            1,
            &installed,
            &crate::bridges::selection::BridgeScope::Published,
        );
        let after_declared = scoped
            .requirements
            .iter()
            .filter(|r| matches!(r, Requirement::Declared { lane: Some(_), .. }))
            .count();

        let inferred = relevant_requirements(&cfg, &lib, &call).len();
        println!(
            "\n─── gate reads for the WETH mainnet→Base Across order ───\n\
             inferred requirements (unchanged):      {inferred}\n\
             declared, bridgeId-matched (BEFORE):    {before_declared}\n\
             declared, lane-matched (AFTER):         {after_declared}\n\
             dormant, reported not probed:           {}\n\
             gate total: {} → {}",
            scoped.dormant.len(),
            inferred + before_declared,
            inferred + after_declared,
        );
        assert!(
            after_declared < before_declared,
            "scoping must reduce the declared read set: {after_declared} vs {before_declared}"
        );
        assert!(
            after_declared > 0,
            "and must not reduce it to nothing — the lane's own requirements are still checked"
        );
    }
}
