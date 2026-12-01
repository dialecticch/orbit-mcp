//! Fork simulation of a migration plan: execute the generated batch against a warm anvil fork
//! as the Safe (impersonated), as the Tx-Builder multisend would, then prove the post-state
//! (verify_setup's module checks against the forked chain plus valuation probes per known
//! position).
//!
//! A fork infra failure yields "could not simulate, NOT verified": never a block and never a
//! verified claim. A genuine revert is a hard failure naming the offending call with the
//! decoded reason.

use crate::chain::ProvidersExt as _;
use alloy::primitives::{Address, B256};
use alloy::providers::Provider;
use makinax::ext::{ApplyFailure, Endpoints};
use serde::Serialize;

use crate::{
    chain::module::{IMakinaXModule, ISafe},
    instructions::InstructionLibrary,
    owner_tx::sim::SafeForkSession,
    settings::{MachineConfig, Settings},
    writes::{ForkManager, taxonomy},
};

use super::{ModuleSnapshot, batch::MigrationPlan};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum SimVerdict {
    /// Every call succeeded AND the post-state is proven functional.
    Verified {
        calls_executed: usize,
        checks_passed: usize,
        valuation_probes: Vec<ProbeResult>,
        detail: String,
    },
    /// Calls succeeded but the post-state still has gaps (verify_setup or
    /// probes would not be green after signing).
    Incomplete {
        calls_executed: usize,
        missing: Vec<String>,
        valuation_probes: Vec<ProbeResult>,
    },
    /// A call genuinely REVERTED on the fork — the batch must not ship.
    Failed {
        call_index: usize,
        call: String,
        decoded: String,
    },
    /// Fork infra failure — could not simulate. NOT a verification.
    NotVerified { reason: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub position_id: String,
    pub ok: bool,
    pub detail: String,
}

impl SimVerdict {
    /// One-line verdict for the tool summary.
    pub fn summary_line(&self) -> String {
        match self {
            SimVerdict::Verified {
                calls_executed,
                checks_passed,
                valuation_probes,
                ..
            } => {
                // "GREEN (0 checks)" reads as reassurance; with no library there is no
                // post-state to check, so say that.
                let post_state = if *checks_passed == 0 {
                    "NO post-state check ran (no instruction library loaded), so nothing beyond the calls executing was exercised".to_string()
                } else {
                    format!("post-state verify_setup GREEN ({checks_passed} checks)")
                };
                let probes = valuation_probes.iter().filter(|p| p.ok).count();
                let probe_line = if valuation_probes.is_empty() {
                    "no valuation probe was available to run".to_string()
                } else {
                    format!(
                        "{probes} of {} valuation probe(s) pass",
                        valuation_probes.len()
                    )
                };
                format!(
                    "simulated on fork: all {calls_executed} call(s) succeed; {post_state}; {probe_line}"
                )
            }
            SimVerdict::Incomplete {
                calls_executed,
                missing,
                ..
            } => format!(
                "simulated on fork: all {calls_executed} call(s) succeed, but the post-state would STILL be missing {}: {}",
                missing.len(),
                missing.join("; ")
            ),
            SimVerdict::Failed {
                call_index,
                call,
                decoded,
            } => format!(
                "SIMULATION FAILED: call #{call_index} ({call}) reverts on a fork of current state — {decoded}. The batch must not be signed as-is"
            ),
            SimVerdict::NotVerified { reason } => format!(
                "NOT verified: could not simulate on a fork ({reason}) — this is an infra failure, not a batch problem; the batch is NOT proven either way"
            ),
        }
    }
}

impl SimVerdict {
    /// The verdict as an entry for the tool result's `warnings`, for every verdict that is
    /// not a verification: the batch ran but the post-state has gaps, or nothing could be
    /// simulated. `None` for a verified batch (and for a failed one, which is refused).
    pub fn warning(&self) -> Option<String> {
        match self {
            SimVerdict::Incomplete { .. } => Some(format!(
                "NOT verified (post-state incomplete): {}",
                self.summary_line()
            )),
            SimVerdict::NotVerified { .. } => Some(self.summary_line()),
            SimVerdict::Verified { .. } | SimVerdict::Failed { .. } => None,
        }
    }
}

fn infra(reason: impl Into<String>) -> SimVerdict {
    SimVerdict::NotVerified {
        reason: reason.into(),
    }
}

/// An `Incomplete` post-state disproves root portability only when the sole failures concern
/// the root itself (mismatch / unreadable) or the valuation probes, with the rest of the
/// post-state green. Any other gap leaves portability unproven.
pub fn carry_root_incomplete_refusal(missing: &[String]) -> String {
    let is_root_evidence = |m: &str| m.starts_with("valuation probe") || m.starts_with("root ");
    if !missing.is_empty() && missing.iter().all(|m| is_root_evidence(m)) {
        format!(
            "carry_root REFUSED: root is not portable to this module version (post-state complete, but root/probe verification fails) — re-transpile against the new module and pass new_root. Failing: {}",
            missing.join("; ")
        )
    } else {
        format!(
            "carry_root BLOCKED: the simulated post-state is INCOMPLETE, so root portability is UNPROVEN — not disproven; do NOT re-transpile yet. Fix these migration/config gaps and re-run generate_migration: {}",
            missing.join("; ")
        )
    }
}

/// Post-state proof on the fork: verify_setup's module checks with the
/// machine config pointed at the NEW module, plus valuation probes for every
/// param-less accounting action, plus a root check when a root is expected.
/// Public for the live-fork E2E.
///
/// `advisory` names the requirement labels reported but never scored
/// (`setup::ADVISORY_REQUIREMENTS`), passed in so this file depends only on makinax.
pub async fn post_state(
    fork_url: &str,
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    lib: Option<&InstructionLibrary>,
    installed: &[crate::packages::registry::InstalledPackage],
    advisory: &[&str],
    new_module: Address,
    operator: Option<Address>,
    expect_root: Option<B256>,
) -> std::result::Result<(Vec<String>, usize, Vec<ProbeResult>), String> {
    // Providers bundle whose chain endpoint IS the fork.
    let mut forked = settings.clone();
    forked
        .rpc_urls
        .insert(cfg.chain.clone(), Endpoints::One(fork_url.to_string()));
    let providers = crate::chain::Providers::from_settings(&forked)
        .await
        .map_err(|e| format!("fork provider bundle: {e}"))?;
    let mut cfg_new = cfg.clone();
    cfg_new.module = new_module;

    let mut missing: Vec<String> = Vec::new();
    let mut passed = 0usize;
    if let Some(lib) = lib {
        let mut reqs =
            crate::setup::requirements::derive(machine, &cfg_new, lib, &forked, operator);
        if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
            // Unscoped: a migration verifies the NEW module carries what the old one did, a
            // question about module state rather than the current root's token set.
            // The NEW module's registry picks the bridge sections.
            let registry = crate::bridges::selection::BridgeScope::for_machine(
                &providers, &cfg_new, installed,
            )
            .await;
            reqs.extend(crate::setup::requirements::derive_declared(
                chain_id, installed, None, &registry,
            ));
        }
        let checks =
            crate::setup::probe::run_checks(&providers, &forked, machine, &cfg_new, lib, &reqs)
                .await;
        // Advisory checks (Safe health) never score a post-state: a migration does not touch
        // the Safe's own settings.
        for c in checks
            .iter()
            .filter(|c| !advisory.contains(&c.requirement.as_str()))
        {
            match c.status {
                crate::setup::CheckStatus::Ok => passed += 1,
                crate::setup::CheckStatus::Missing => {
                    missing.push(format!("{}: {}", c.requirement, c.detail))
                }
                // On a local fork an unverified check IS an infra signal —
                // report it as such rather than guessing either way.
                crate::setup::CheckStatus::Unverified => {
                    return Err(format!(
                        "post-state check `{}` unverifiable on the fork: {}",
                        c.requirement, c.detail
                    ));
                }
            }
        }
        // Root expectation: known-absent is fine when no new_root was given;
        // when one was, the forked module must now carry it.
        if let Some(root) = expect_root {
            let provider = providers.get(&cfg.chain).map_err(|e| e.to_string())?;
            let (onchain, _) = crate::setup::probe::root_check(provider, new_module, root).await;
            match onchain {
                Some(r) if r.eq_ignore_ascii_case(&format!("{root:?}")) => passed += 1,
                Some(r) => missing.push(format!(
                    "root on the forked new module is {r}, expected {root:?}"
                )),
                None => missing.push("root unreadable on the forked new module".into()),
            }
        }
    }

    // Functional valuation probes: an accountForPosition eth_call per
    // param-less accounting action — sent from the operator (onlyOperator).
    let mut probes = Vec::new();
    if let Some(lib) = lib {
        let provider = providers.get(&cfg.chain).map_err(|e| e.to_string())?;
        let module = IMakinaXModule::new(new_module, provider);
        for action in lib
            .iter()
            .filter(|a| a.kind == makinax::ext::ActionKind::Accounting && a.params.is_empty())
        {
            let Ok(inst) =
                crate::instructions::builder::build_instruction(action, &Default::default())
            else {
                continue;
            };
            let pid = action.instruction.position_id.to_string();
            let call = super::types::apply_read_operator(module.accountForPosition(inst), operator);
            match call.call().await {
                Ok(v) => probes.push(ProbeResult {
                    position_id: pid,
                    ok: true,
                    detail: format!("accountForPosition = {v} (valuation works)"),
                }),
                Err(e) => {
                    let d = taxonomy::decode_contract_error(&e);
                    probes.push(ProbeResult {
                        position_id: pid.clone(),
                        ok: false,
                        detail: format!("[{}] {}", d.code, d.explanation),
                    });
                    missing.push(format!(
                        "valuation probe for position {pid} fails: [{}] {}",
                        d.code, d.explanation
                    ));
                }
            }
        }
    }
    Ok((missing, passed, probes))
}

/// Simulate the full plan: batch A alone, then (staged) batch B on top —
/// after B the OLD module must be disabled and the new one still functional.
/// `advisory`: the requirement labels never scored (see [`post_state`]).
pub async fn simulate_plan(
    settings: &Settings,
    forks: &ForkManager,
    machine: &str,
    cfg: &MachineConfig,
    lib: Option<&InstructionLibrary>,
    installed: &[crate::packages::registry::InstalledPackage],
    advisory: &[&str],
    snap: &ModuleSnapshot,
    new_module: Address,
    plan: &MigrationPlan,
    operator: Option<Address>,
    expect_root: Option<B256>,
) -> SimVerdict {
    // Shared owner_tx fork session: fork endpoint + snapshot + impersonate the SAFE. Infra
    // failure → honest NOT-verified.
    let session = match SafeForkSession::acquire(settings, forks, &cfg.chain, snap.safe).await {
        Ok(s) => s,
        Err(reason) => return infra(reason),
    };

    let run = async {
        let mut calls_executed = 0usize;
        match session.apply(&plan.batch_a, 0).await {
            Ok(n) => calls_executed += n,
            Err(ApplyFailure::Reverted {
                call_index,
                call,
                decoded,
            }) => {
                return Ok(SimVerdict::Failed {
                    call_index,
                    call,
                    decoded,
                });
            }
            Err(ApplyFailure::Infra(e)) => return Err(e),
        }
        let (mut missing, mut passed, probes) = post_state(
            session.url(),
            settings,
            machine,
            cfg,
            lib,
            installed,
            advisory,
            new_module,
            operator,
            expect_root,
        )
        .await?;

        // Staged: apply B on top — old module disabled, new one still works.
        if let Some(b) = &plan.batch_b {
            match session.apply(b, calls_executed).await {
                Ok(n) => calls_executed += n,
                Err(ApplyFailure::Reverted {
                    call_index,
                    call,
                    decoded,
                }) => {
                    return Ok(SimVerdict::Failed {
                        call_index,
                        call,
                        decoded,
                    });
                }
                Err(ApplyFailure::Infra(e)) => return Err(e),
            }
            let parsed = session
                .url()
                .parse()
                .map_err(|e| format!("fork url: {e}"))?;
            let provider = alloy::providers::ProviderBuilder::new()
                .connect_client(crate::chain::pacing::client(parsed))
                .erased();
            let safe_c = ISafe::new(snap.safe, &provider);
            match safe_c.isModuleEnabled(snap.module).call().await {
                Ok(false) => passed += 1,
                Ok(true) => missing.push(format!(
                    "after batch B the OLD module {:?} is still enabled",
                    snap.module
                )),
                Err(e) => return Err(format!("isModuleEnabled(old) after B: {e}")),
            }
            match safe_c.isModuleEnabled(new_module).call().await {
                Ok(true) => passed += 1,
                Ok(false) => missing.push("after batch B the NEW module is not enabled".into()),
                Err(e) => return Err(format!("isModuleEnabled(new) after B: {e}")),
            }
        }

        if missing.is_empty() {
            Ok(SimVerdict::Verified {
                calls_executed,
                checks_passed: passed,
                valuation_probes: probes,
                detail: "after signing, verify_setup would be GREEN against the new module".into(),
            })
        } else {
            Ok(SimVerdict::Incomplete {
                calls_executed,
                missing,
                valuation_probes: probes,
            })
        }
    }
    .await;

    session.teardown().await;

    match run {
        Ok(v) => v,
        Err(reason) => infra(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_lines_are_honest() {
        let v = SimVerdict::NotVerified {
            reason: "fork endpoint: rpc: 429".into(),
        };
        let line = v.summary_line();
        assert!(line.contains("NOT verified"), "{line}");
        assert!(
            line.contains("NOT proven either way"),
            "no false claim: {line}"
        );

        let v = SimVerdict::Failed {
            call_index: 3,
            call: "to=0xmod data=0x01…".into(),
            decoded: "[price_feed_route_not_registered] …".into(),
        };
        let line = v.summary_line();
        assert!(line.contains("call #3"), "{line}");
        assert!(line.contains("must not be signed"), "{line}");

        let v = SimVerdict::Verified {
            calls_executed: 12,
            checks_passed: 9,
            valuation_probes: vec![ProbeResult {
                position_id: "p".into(),
                ok: true,
                detail: "1".into(),
            }],
            detail: String::new(),
        };
        let line = v.summary_line();
        assert!(line.contains("all 12 call(s) succeed"), "{line}");
        assert!(line.contains("GREEN (9 checks)"), "{line}");
        assert!(line.contains("1 of 1 valuation probe(s) pass"), "{line}");

        // A Verified verdict that checked nothing must say so: `lib` is optional, so
        // `checks_passed: 0` is reachable.
        let v = SimVerdict::Verified {
            calls_executed: 12,
            checks_passed: 0,
            valuation_probes: vec![],
            detail: String::new(),
        };
        let line = v.summary_line();
        assert!(
            !line.contains("GREEN"),
            "nothing was checked, so nothing is green: {line}"
        );
        assert!(line.contains("NO post-state check ran"), "{line}");
        assert!(line.contains("no valuation probe"), "{line}");

        let v = SimVerdict::Incomplete {
            calls_executed: 5,
            missing: vec!["feed_route:0xdead: missing".into()],
            valuation_probes: vec![],
        };
        assert!(
            v.summary_line().contains("STILL be missing 1"),
            "{}",
            v.summary_line()
        );
    }

    /// Anything short of a verification is a warning, so the agent cannot read past it in the
    /// summary; a verified batch adds none, and an unavailable fork keeps its sentence.
    #[test]
    fn a_verdict_that_is_not_verified_is_a_warning() {
        let incomplete = SimVerdict::Incomplete {
            calls_executed: 5,
            missing: vec!["module_exists: not created by the factory".into()],
            valuation_probes: vec![],
        };
        let w = incomplete
            .warning()
            .expect("an incomplete post-state warns");
        assert!(
            w.starts_with("NOT verified (post-state incomplete): "),
            "{w}"
        );
        assert!(w.contains("STILL be missing 1"), "{w}");
        assert!(w.contains("module_exists"), "{w}");

        let not_verified = SimVerdict::NotVerified {
            reason: "fork endpoint: rpc: 429".into(),
        };
        assert_eq!(not_verified.warning(), Some(not_verified.summary_line()));

        let verified = SimVerdict::Verified {
            calls_executed: 12,
            checks_passed: 9,
            valuation_probes: vec![],
            detail: String::new(),
        };
        assert_eq!(verified.warning(), None);
        let failed = SimVerdict::Failed {
            call_index: 3,
            call: "c".into(),
            decoded: "d".into(),
        };
        assert_eq!(failed.warning(), None);
    }

    /// An Incomplete verdict whose only finding is a generic verify_setup gap must not claim
    /// the root is non-portable or tell the owner to re-transpile.
    #[test]
    fn carry_root_incomplete_distinguishes_gaps_from_root_evidence() {
        // Generic post-state gap → portability UNPROVEN, no re-transpile.
        let msg = carry_root_incomplete_refusal(&[
            "operator_authorized: 0xD84e…6d7 is NOT an operator".into(),
        ]);
        assert!(msg.contains("UNPROVEN"), "{msg}");
        assert!(msg.contains("do NOT re-transpile"), "{msg}");
        assert!(!msg.contains("not portable"), "{msg}");

        // Mixed gaps: probe failures CAUSED by the missing operator must not
        // flip the verdict to non-portable either.
        let msg = carry_root_incomplete_refusal(&[
            "operator_authorized: 0xD84e…6d7 is NOT an operator".into(),
            "valuation probe for position 8 fails: [unauthorized_caller] …".into(),
        ]);
        assert!(msg.contains("UNPROVEN"), "{msg}");
        assert!(!msg.contains("not portable"), "{msg}");

        // ONLY root/probe evidence, post-state otherwise green → genuinely
        // not portable: re-transpile is the right instruction.
        let msg = carry_root_incomplete_refusal(&[
            "valuation probe for position 8 fails: [invalid_instruction_proof] …".into(),
            "root on the forked new module is 0xaa…, expected 0xce…".into(),
        ]);
        assert!(msg.contains("not portable"), "{msg}");
        assert!(msg.contains("re-transpile"), "{msg}");
        assert!(!msg.contains("UNPROVEN"), "{msg}");
    }
}
