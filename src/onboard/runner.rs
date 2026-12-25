//! Shared quick-setup loop: gather → next_action → may_perform → perform → put.
//! Prints the driver's own sentence verbatim. Re-judges before every step.
//! Never registers a proposer for a Safe the tx-service cannot see.

use alloy::primitives::Address;

use super::driver::{NextAction, next_action};
use super::evidence::gather;
use super::executor::{may_perform, perform_safe_deployment};
use super::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};

tokio::task_local! {
    /// The verdict the status gives the limits step when no proposal exists yet
    /// (`mandate_wait_needs_a_proposal`), set by the caller for the run it starts. Absent: the gathered verdict stands.
    pub static MANDATE_WAIT: Option<super::quick_setup::StepVerdict>;
}

/// Replaces the runner's own limits-step verdict with the status's, so both give the same instruction.
/// Only a limits step waiting on the owner is replaced.
pub fn apply_mandate_wait(
    verdicts: &mut [(QuickSetupState, super::quick_setup::StepVerdict)],
    replacement: &Option<super::quick_setup::StepVerdict>,
) {
    let Some(replacement) = replacement else {
        return;
    };
    for (state, verdict) in verdicts.iter_mut() {
        if *state == QuickSetupState::MandateSigned
            && matches!(
                verdict,
                super::quick_setup::StepVerdict::Waiting {
                    actor: super::driver_api::Actor::User,
                    ..
                }
            )
        {
            *verdict = replacement.clone();
        }
    }
}

/// How a run ended, and everything it said on the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub chain: String,
    /// The furthest state reached, by the machine's own reckoning.
    pub reached: QuickSetupState,
    /// Every line the run produced, in order. These ARE the user-facing words.
    pub lines: Vec<String>,
    /// Set when the run stopped short. Carries the verdict's own sentence.
    pub stopped: Option<String>,
    /// The step a person is next on, when that is why the run stopped; `Some` only from the
    /// needs-person arm. Halt / Wait / a failed perform leave this `None` and name the step on the last-run log.
    pub stopped_state: Option<QuickSetupState>,
    /// Which kind of stop this is, so a surface can tell a refusal from a wait or a person's next step.
    pub stop_kind: Option<StopKind>,
    /// True only when every step is done.
    pub complete: bool,
    /// The Safe this run confirmed, once there is one, so the caller can tell the user what to put in their config.
    pub safe: Option<Address>,
    /// The module, likewise.
    pub module: Option<Address>,
    /// Module-deploy receipt block, when the broadcast receipt named one.
    /// Written into `[safes.*].deploy_block` so public RPCs skip archive
    /// auto-discovery.
    pub deploy_block: Option<u64>,
}

/// Why a run stopped short, decided from the verdict or the broadcast's typed outcome, never from the sentence.
/// Only `Halt`, `Refused`, `FactoryClosed` and `Failed` are refusals; `Wait` and `NeedsPerson` are the run pausing on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    Wait,
    NeedsPerson,
    Halt,
    Refused,
    /// The network's module factory is closed to new Safes; refused before any Safe was deployed.
    FactoryClosed,
    Failed,
}

/// The run's own prefix for a closed module factory.
pub const MODULE_DEPLOYMENT_DISABLED: &str = "permissionless module deployment is disabled";

/// The read that got no answer, when that is why the run waits. It never rides in the stop itself.
pub fn failed_read(report: &RunReport) -> Option<&str> {
    if report.stopped.as_deref() != Some(super::executor::NETWORK_UNCHECKED) {
        return None;
    }
    report
        .lines
        .iter()
        .rev()
        .find_map(|line| super::executor::read_in_line(line))
}

/// The typed code for a run that stopped short. A Safe-service fault keeps its own code;
/// otherwise the stop kind decides, and a wait or a person's next step has no code.
pub fn stop_code(report: &RunReport) -> Option<&'static str> {
    let stopped = report.stopped.as_deref()?;
    if let Some(code) = super::service_reads::service_fault_code(stopped) {
        return Some(code);
    }
    match report.stop_kind? {
        StopKind::Wait | StopKind::NeedsPerson => None,
        StopKind::FactoryClosed => Some("module_deployment_disabled"),
        StopKind::Halt | StopKind::Refused | StopKind::Failed => Some("setup_stopped"),
    }
}

/// The step a stopped run could not do, as the last-run record names it.
/// `None` for a complete run, or a stop that names no step.
pub fn stopped_step(store: &Store, report: &RunReport) -> Option<String> {
    report.stopped.as_ref()?;
    super::last_run::read(store, &report.chain)?.stopped_state
}

impl RunReport {
    /// The whole transcript, for a surface that just wants to print it.
    pub fn transcript(&self) -> String {
        self.lines.join("\n")
    }
}

/// What the runner needs to do a run. Grouped so the CLI, the console and a
/// tool all hand over the same thing.
pub struct RunRequest<'a> {
    pub chain_id: u64,
    pub chain_name: &'a str,
    /// Every configured RPC for this chain. A receipt read the run's own endpoint fails or
    /// refuses is read again on these before the send is reported as unknown.
    pub receipt_rpcs: Vec<String>,
    pub operator: Address,
    pub inputs: QuickSetupInputs,
    /// The operator's key as a HASH signer, for `PROPOSER_SET`.
    ///
    /// Separate from the provider's wallet: the wallet signs transactions, this signs one off-chain EIP-712 message.
    /// Boxed because `alloy::signers::Signer` is implemented for `Box<S>` and not for `&S`.
    pub proposer: Box<dyn alloy::signers::Signer + Send + Sync>,
    /// A signed global mandate, when one exists — used only to decide whether
    /// the mandate ceremony is already covered.
    #[cfg(feature = "write")]
    pub mandate: Option<&'a crate::policy::global::GlobalMandate>,
    /// How much this chain's recorded selection needs a signed mandate, decided by the caller before the
    /// run. `Required` stops the run at the mandate step; `Offered` and `None` skip it.
    #[cfg(feature = "write")]
    pub mandate_need: crate::onboard::corridor::MandateNeed,
    /// The name this chain's Safe is configured under, when Orbit knows it. A mandate naming it
    /// covers the ceremony even when it is not `<chain>-safe`.
    #[cfg(feature = "write")]
    pub configured_safe: Option<String>,
}

/// Run (or resume) a quick setup on one chain.
///
/// Resumption needs no extra state: the receipts on disk plus the chain are the whole memory.
/// What a completed run tells the operator.
// Read-only builds do not have `add_chain`, so both addresses go unused there.
// The signature stays identical across variants so the call site does not fork.
#[cfg_attr(not(feature = "write"), allow(unused_variables))]
fn completion_lines(
    safe: Option<alloy::primitives::Address>,
    module: Option<alloy::primitives::Address>,
) -> Vec<String> {
    #[cfg_attr(not(feature = "write"), allow(unused_mut))]
    let mut lines = vec!["quick setup is complete on this chain".to_string()];
    // `add_chain` is write-gated, so the promise is emitted only in builds that can deploy a Safe.
    #[cfg(feature = "write")]
    if let (Some(safe), Some(module)) = (safe, module) {
        lines.push(super::add_chain::cross_chain_promise(safe, module));
    }
    lines
}

pub async fn run_quick_setup<P>(
    signer: &P,
    reader: &crate::chain::provider::RootProvider,
    http: &reqwest::Client,
    store: &Store,
    req: &RunRequest<'_>,
) -> RunReport
where
    P: alloy::providers::Provider + Clone,
{
    // Every entry point (MCP/HTTP and the standalone CLI) shares this runner.
    // Hold the cross-process gate before reading evidence and through receipt
    // persistence: a queued run must re-read what the previous sender did.
    // The tool caller takes its process-local send_lock first, matching execute.
    #[cfg(feature = "write")]
    let _send_guard = match crate::writes::send_gate::SendGate::in_state_dir(store.state_dir())
        .lock()
        .await
    {
        Ok(guard) => guard,
        Err(error) => {
            let why = error.to_string();
            // Do not overwrite the receipts, progress or last-run record of
            // the sender that may still hold the gate. No evidence was read.
            return RunReport {
                chain: req.chain_name.to_string(),
                reached: QuickSetupState::CollectInputs,
                lines: vec![why.clone()],
                stopped: Some(why),
                stopped_state: None,
                stop_kind: Some(StopKind::Wait),
                complete: false,
                safe: None,
                module: None,
                deploy_block: None,
            };
        }
    };
    let mut lines = Vec::new();
    // Set from the evidence on every iteration, before anything is decided.
    let mut reached;
    let mut safe: Option<Address> = None;
    let mut module: Option<Address> = None;
    let mut deploy_block: Option<u64> = None;

    // The mandate skip is a verdict, so every surface reports a covered ceremony as covered.
    #[cfg(feature = "write")]
    let skip = super::quick_setup::SkipDecision::from_mandate_for(
        req.mandate,
        req.chain_name,
        req.configured_safe.as_deref(),
        req.mandate_need,
        Some((store.state_dir(), req.operator)),
    );
    #[cfg(not(feature = "write"))]
    let skip = super::quick_setup::SkipDecision::undecidable_without_policy();

    // The recorded inputs are the memory; the request is this invocation's claim about them.
    // Different recorded signers refuse the run, so the Safe is never handed to someone the receipts do not name.
    // The recorded inputs decide the Safe's address, so an unreadable record also refuses.
    let recorded_inputs = match store.get(req.chain_name, QuickSetupState::CollectInputs) {
        Ok(receipt) => Ok(receipt.and_then(|r| r.inputs)),
        Err(e) => Err(e),
    };
    let differs = match &recorded_inputs {
        Ok(Some(recorded)) => recorded != &req.inputs,
        Ok(None) => false,
        Err(_) => true,
    };
    if differs {
        let why = match &recorded_inputs {
            Err(e) => format!(
                "The recorded setup answers for `{}` couldn't be read ({e}), and the Safe's \
                 address depends on them, so setup stops here. Nothing was sent.",
                req.chain_name
            ),
            Ok(recorded) => format!(
                "Setup inputs differ from the recorded answers on this chain. \
             Recorded: {:?}. Requested: {:?}. Resume with all recorded answers for `{}`. \
             Existing receipts have been preserved; changing owner wallets or policy requires an explicit review.",
                recorded, req.inputs, req.chain_name
            ),
        };
        return persist(
            store,
            RunReport {
                chain: req.chain_name.to_string(),
                reached: QuickSetupState::CollectInputs,
                lines: vec![why.clone()],
                stopped: Some(why),
                stopped_state: None,
                stop_kind: Some(StopKind::Refused),
                complete: false,
                safe: None,
                module: None,
                deploy_block: None,
            },
            // The step whose recorded answers differ.
            Some(QuickSetupState::CollectInputs),
        );
    }

    // What this run is doing, published as each step begins (see `onboard::progress`).
    // Held for the whole call so the marker is cleared on every exit, including a panic.
    let mut progress = super::progress::Publisher::new(store, req.chain_name);

    loop {
        // Recover the Safe from its own receipt, so a resumed run knows where to look.
        if safe.is_none()
            && let Ok(Some(r)) = store.get(req.chain_name, QuickSetupState::SafeDeployed)
        {
            safe = r.actual;
        }
        if module.is_none()
            && let Ok(Some(r)) = store.get(req.chain_name, QuickSetupState::ModuleDeployed)
        {
            module = r.actual;
            if deploy_block.is_none() {
                deploy_block = r.detail.get("deploy_block").and_then(|s| s.parse().ok());
            }
        }

        let mut verdicts = gather(
            reader,
            http,
            store,
            req.chain_id,
            req.chain_name,
            req.operator,
            safe,
            &skip,
        )
        .await;
        let _ = MANDATE_WAIT.try_with(|r| apply_mandate_wait(&mut verdicts, r));
        // Reading the chain can adopt a Safe already at its address (a deploy whose
        // receipt could not be read), so the module step of this same call finds it.
        if safe.is_none()
            && let Ok(Some(r)) = store.get(req.chain_name, QuickSetupState::SafeDeployed)
        {
            safe = r.actual;
        }
        if module.is_none()
            && let Ok(Some(r)) = store.get(req.chain_name, QuickSetupState::ModuleDeployed)
        {
            module = r.actual;
            if deploy_block.is_none() {
                deploy_block = r.detail.get("deploy_block").and_then(|s| s.parse().ok());
            }
        }

        // The furthest state reached according to the evidence, not the furthest this invocation performed.
        reached = super::quick_setup::reached(&verdicts).0;

        match next_action(&verdicts) {
            NextAction::Complete => {
                reached = QuickSetupState::Complete;
                lines.extend(completion_lines(safe, module));
                return persist(
                    store,
                    RunReport {
                        chain: req.chain_name.to_string(),
                        reached,
                        lines,
                        stopped: None,
                        stopped_state: None,
                        stop_kind: None,
                        complete: true,
                        safe,
                        module,
                        deploy_block,
                    },
                    None,
                );
            }

            // The verdict's own sentence, verbatim.
            NextAction::Wait { state, why } => {
                lines.push(why.clone());
                return persist(
                    store,
                    RunReport {
                        chain: req.chain_name.to_string(),
                        reached,
                        lines,
                        stopped: Some(why),
                        stopped_state: None,
                        stop_kind: Some(StopKind::Wait),
                        complete: false,
                        safe,
                        module,
                        deploy_block,
                    },
                    Some(state),
                );
            }
            // A person is next, so the run stops and carries the verdict's instruction verbatim.
            NextAction::NeedsPerson {
                state,
                on,
                actor: _,
            } => {
                lines.push(on.clone());
                return persist(
                    store,
                    RunReport {
                        chain: req.chain_name.to_string(),
                        reached,
                        lines,
                        stopped: Some(on),
                        stopped_state: Some(state),
                        stop_kind: Some(StopKind::NeedsPerson),
                        complete: false,
                        safe,
                        module,
                        deploy_block,
                    },
                    None,
                );
            }
            NextAction::Halt { state, why } => {
                lines.push(why.clone());
                return persist(
                    store,
                    RunReport {
                        chain: req.chain_name.to_string(),
                        reached,
                        lines,
                        stopped: Some(why),
                        stopped_state: None,
                        stop_kind: Some(StopKind::Halt),
                        complete: false,
                        safe,
                        module,
                        deploy_block,
                    },
                    Some(state),
                );
            }

            NextAction::Run(state) => {
                // Re-judged this iteration, not carried from the last one.
                let fresh = verdicts
                    .iter()
                    .find(|(s, _)| *s == state)
                    .map(|(_, v)| v.clone())
                    .expect("next_action named a state it read a verdict for");
                if let Err(why) = may_perform(state, &fresh) {
                    let kind = super::executor::may_perform_kind(&fresh);
                    lines.push(why.clone());
                    return persist(
                        store,
                        RunReport {
                            chain: req.chain_name.to_string(),
                            reached,
                            lines,
                            stopped: Some(why),
                            stopped_state: None,
                            stop_kind: Some(kind),
                            complete: false,
                            safe,
                            module,
                            deploy_block,
                        },
                        Some(state),
                    );
                }

                // Published when the step begins, after `may_perform`, since a step the executor refuses never began.
                progress.begin(state);

                let performed =
                    perform(signer, reader, http, store, req, state, safe, &mut lines).await;
                match performed.clone() {
                    Ok(Some(r)) => {
                        if state == QuickSetupState::SafeDeployed {
                            safe = r.actual;
                        }
                        if state == QuickSetupState::ModuleDeployed {
                            module = r.actual;
                            deploy_block = r
                                .detail
                                .get("deploy_block")
                                .and_then(|s| s.parse().ok())
                                .or(deploy_block);
                        }
                        if let Err(e) = store.put(&r) {
                            let why = format!(
                                "{} was confirmed on chain but its receipt could not be written, \
                                 so a resumed run would repeat the check: {e}",
                                state.label()
                            );
                            lines.push(why.clone());
                            return persist(
                                store,
                                RunReport {
                                    chain: req.chain_name.to_string(),
                                    reached,
                                    lines,
                                    stopped: Some(why),
                                    stopped_state: None,
                                    stop_kind: Some(StopKind::Failed),
                                    complete: false,
                                    safe,
                                    module,
                                    deploy_block,
                                },
                                Some(state),
                            );
                        }
                    }
                    Ok(None) | Err(_) => {
                        let kind = match &performed {
                            Err(kind) => *kind,
                            Ok(_) => StopKind::Failed,
                        };
                        let why = lines
                            .last()
                            .cloned()
                            .unwrap_or_else(|| format!("{} did not complete", state.label()));
                        return persist(
                            store,
                            RunReport {
                                chain: req.chain_name.to_string(),
                                reached,
                                lines,
                                stopped: Some(why),
                                stopped_state: None,
                                stop_kind: Some(kind),
                                complete: false,
                                safe,
                                module,
                                deploy_block,
                            },
                            Some(state),
                        );
                    }
                }
            }
        }
    }
}

fn persist(
    store: &Store,
    report: RunReport,
    log_stopped_state: Option<QuickSetupState>,
) -> RunReport {
    // Last-run names the step for Halt / Wait / a failed perform even when
    // `RunReport.stopped_state` is None (that field is set only by the needs-person arm).
    let stopped_state = log_stopped_state
        .or(report.stopped_state)
        .map(|s| s.label().to_string());
    let mut rec = crate::onboard::last_run::LastRun::now(
        report.chain.clone(),
        report.reached.label(),
        report.complete,
        report.stopped.clone(),
        stopped_state,
        report.lines.clone(),
    );
    // The typed outcome rides with the log only for the step the run stopped on.
    rec.stopped_code = stop_code(&report).map(str::to_string);
    rec.broadcast = crate::onboard::last_run::read_broadcast(store, &report.chain)
        .filter(|b| rec.stopped_state.as_deref() == Some(b.step.as_str()));
    crate::onboard::last_run::record(store, &rec);
    report
}

/// Perform one step. `Ok(None)` means "stopped for a stated reason", with the
/// reason already pushed onto `lines`.
#[allow(clippy::too_many_arguments)]
async fn perform<P>(
    signer: &P,
    reader: &crate::chain::provider::RootProvider,
    _http: &reqwest::Client,
    store: &Store,
    req: &RunRequest<'_>,
    state: QuickSetupState,
    safe: Option<Address>,
    lines: &mut Vec<String>,
) -> Result<Option<Receipt>, StopKind>
where
    P: alloy::providers::Provider + Clone,
{
    match state {
        QuickSetupState::CollectInputs => {
            lines.push(format!(
                "recorded {} signer(s) at threshold {}",
                req.inputs.signers.len(),
                req.inputs.threshold
            ));
            Ok(Some(Receipt {
                state,
                chain: req.chain_name.to_string(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(req.inputs.clone()),
            }))
        }

        QuickSetupState::OperatorReady => {
            match super::quick_setup::operator_funding(reader, req.operator).await {
                super::quick_setup::OperatorFunding::Unfunded => {
                    lines.push(super::quick_setup::fund_the_operator(req.chain_name));
                    Err(StopKind::NeedsPerson)
                }
                super::quick_setup::OperatorFunding::Funded(b) => {
                    lines.push(format!("operator {} covers the current action reserve ({b} wei); remaining setup and protection costs are estimated separately", req.operator));
                    Ok(Some(Receipt {
                        state,
                        chain: req.chain_name.to_string(),
                        predicted: None,
                        actual: None,
                        detail: Default::default(),
                        expected_owners: None,
                        inputs: None,
                    }))
                }
                super::quick_setup::OperatorFunding::Unreadable(reason) => {
                    lines.push(super::executor::unanswered_read(&reason));
                    lines.push(super::executor::NETWORK_UNCHECKED.to_string());
                    Err(StopKind::Wait)
                }
            }
        }

        QuickSetupState::SafeDeployed => {
            // Created owned by the owner's wallets from the start. A Safe an earlier release created keeps
            // its address on this network too (`continues_earlier_release`).
            let seed = match super::deploy::SafeSeed::new(
                req.inputs.signers.clone(),
                req.inputs.threshold,
                req.operator,
            )
            .and_then(|seed| Ok(seed.with_earlier_safes(store.safes_created()?)))
            {
                Ok(seed) => seed,
                Err(why) => {
                    lines.push(format!("{why} No Safe was created."));
                    return Err(StopKind::Failed);
                }
            };
            // One creation at a time: another one that may still arrive, or that has arrived, stops here.
            #[cfg(feature = "write")]
            if let Some((kind, words)) = super::creation_sent::stop_before_creating(
                store,
                req.chain_name,
                req.chain_id,
                reader,
                &seed,
            )
            .await
            {
                lines.extend(words);
                return Err(kind);
            }
            match perform_safe_deployment(signer, reader, req.chain_name, &seed, &req.receipt_rpcs)
                .await
            {
                Ok(r) => {
                    crate::onboard::last_run::record_broadcast(store, req.chain_name, None);
                    lines.push(format!(
                        "safe deployed and confirmed at {}",
                        r.actual.map(|a| a.to_string()).unwrap_or_default()
                    ));
                    Ok(Some(r))
                }
                Err(e) => {
                    lines.extend(super::executor::failure_lines(e.message));
                    crate::onboard::last_run::record_broadcast(
                        store,
                        req.chain_name,
                        e.broadcast.as_ref(),
                    );
                    Err(e.kind)
                }
            }
        }

        QuickSetupState::ModuleDeployed => {
            // The agent key is not an owner, so it never sends through the Safe. The module is created
            // by the owner's setup approval, first in the same batch; this records where.
            let Some(safe) = safe else {
                lines.push("the module's address follows from the Safe, and this run has no confirmed Safe yet".into());
                return Err(StopKind::Failed);
            };
            // The Makina factory's step uses salt 0 and a receipt with no source keys. Only an OrbitProvider
            // chain reads this Safe's earlier receipt (for salt reuse) and records the source and salt;
            // an unreadable receipt refuses and is never re-planned over.
            let orbit = matches!(
                crate::chain::module_factory::module_source_for_chain(req.chain_id),
                Some(crate::chain::module_factory::ModuleSource::OrbitProvider { .. })
            );
            // A re-plan's marker and history on the existing receipt are carried into the one written here,
            // so a half-done re-plan still finishes and every old address stays watched.
            let mut carried = std::collections::BTreeMap::new();
            let recorded = if orbit {
                match store.get(req.chain_name, QuickSetupState::ModuleDeployed) {
                    Err(e) => {
                        lines.push(format!(
                            "this wallet's module record couldn't be read ({e}); nothing was planned"
                        ));
                        return Err(StopKind::Failed);
                    }
                    Ok(None) => None,
                    Ok(Some(r)) => {
                        // Only this Safe's own markers; the network's slot may hold another wallet's.
                        carried = super::quick_setup::carried_replan_keys(&r, safe);
                        match (
                            r.actual,
                            super::quick_setup::recorded_module_creation(&r, req.chain_id),
                        ) {
                            (Some(module), Ok(c)) => Some((module, c)),
                            (None, Ok(_)) => None,
                            (_, Err(why)) => {
                                lines.push(format!(
                                "this wallet's module record couldn't be read ({why}); nothing was planned"
                            ));
                                return Err(StopKind::Failed);
                            }
                        }
                    }
                }
            } else {
                None
            };
            match super::quick_setup::planned_module_creation(reader, safe, recorded).await {
                Ok((module, creation)) => {
                    let safe_block = store
                        .get(req.chain_name, QuickSetupState::SafeDeployed)
                        .ok()
                        .flatten()
                        .and_then(|r| r.detail.get("deploy_block").and_then(|b| b.parse().ok()));
                    lines.push(format!(
                        "the module will be created at {module} by your setup approval, with the rest of setup"
                    ));
                    Ok(Some(if orbit {
                        let mut receipt = super::quick_setup::module_in_owner_batch_receipt_for(
                            req.chain_name,
                            module,
                            safe_block,
                            &creation,
                        );
                        receipt.detail.extend(carried);
                        receipt.detail.insert(
                            super::quick_setup::MODULE_SAFE_KEY.to_string(),
                            format!("{safe:?}"),
                        );
                        receipt
                    } else {
                        super::quick_setup::module_in_owner_batch_receipt(
                            req.chain_name,
                            module,
                            safe_block,
                        )
                    }))
                }
                Err(why) => {
                    lines.push(why);
                    Err(StopKind::Failed)
                }
            }
        }

        QuickSetupState::ProposerSet => {
            let Some(safe) = safe else {
                lines.push("no confirmed Safe to register a proposer for".into());
                return Err(StopKind::Failed);
            };
            // Indexing is checked first, with an unauthenticated read: registration needs an owner
            // signature, which is wasted on a Safe the service cannot see.
            match super::propose::safe_is_indexed(
                &super::service_reads::Client::for_state(store.state_dir()),
                req.chain_id,
                safe,
            )
            .await
            {
                super::propose::SafeIndexing::NotYet => {
                    lines.push(format!(
                        "{}{safe} yet, so the operator cannot be \
                         registered as a proposer for it — this is a WAIT, not a refusal; the \
                         Safe exists on chain and the service will catch up",
                        super::service_reads::NOT_INDEXED_PREFIX
                    ));
                    Err(StopKind::Wait)
                }
                super::propose::SafeIndexing::Unasked(why) => {
                    lines.push(format!(
                        "whether the tx-service knows about {safe} could not be determined, so \
                         proposer registration is NOT being attempted: {why}"
                    ));
                    Err(StopKind::Failed)
                }
                // Indexed. The signing handle is reached only from here; see
                // `executor::perform_proposer_registration` for the boundaries on this signature class.
                super::propose::SafeIndexing::Indexed => {
                    let now =
                        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                            Ok(d) => d.as_secs(),
                            Err(e) => {
                                lines.push(format!(
                                    "this machine's clock is before the unix epoch, so the \
                                     registration's TOTP cannot be computed and nothing was \
                                     signed: {e}"
                                ));
                                return Err(StopKind::Failed);
                            }
                        };
                    match super::executor::perform_proposer_registration(
                        signer,
                        &super::service_reads::Client::for_state(store.state_dir()),
                        store.state_dir(),
                        req.chain_name,
                        req.chain_id,
                        req.operator,
                        safe,
                        &req.proposer,
                        now,
                    )
                    .await
                    {
                        Ok(r) => {
                            lines.push(format!(
                                "Orbit's proposal key {} is registered as a proposer (Safe \
                                 service delegate, approved by the operator {}) for {safe}, and \
                                 the service lists it",
                                r.actual.map(|a| a.to_string()).unwrap_or_default(),
                                req.operator
                            ));
                            Ok(Some(r))
                        }
                        Err(e) => {
                            lines.push(e.message);
                            Err(e.kind)
                        }
                    }
                }
            }
        }

        // Not wired to the curator: the run states that it did not attempt a mint, and does not claim
        // the curator has registration switched off, because it never asked.
        // It advances rather than stops: a feed credential is not a precondition for a working Safe.
        QuickSetupState::CuratorKeyMinted => {
            let register = crate::key_scope::register_command(
                "<name>",
                safe.map(|s| format!("{s:?}")).as_deref(),
            );
            lines.push(format!(
                "no curator feed credential was minted for this safe during setup — this run \
                 did not attempt it. Register one with `{register}`, in your own terminal, \
                 whenever you install a package that needs a paid feed. Nothing about the Safe \
                 is affected."
            ));
            // The skip is recorded in the receipt, so a resume or status read does not show the step as a
            // completed mint. The reason says only that this run did not attempt one.
            let mut detail = std::collections::BTreeMap::new();
            detail.insert(
                crate::onboard::quick_setup::SKIPPED_DETAIL_KEY.to_string(),
                format!(
                    "this run did not attempt a mint — no curator feed credential was requested \
                     for this safe during setup. Nothing about the Safe is affected; register one \
                     with `{register}` whenever you install a package that needs a paid feed."
                ),
            );
            Ok(Some(Receipt {
                state,
                chain: req.chain_name.to_string(),
                predicted: None,
                actual: None,
                detail,
                expected_owners: None,
                inputs: None,
            }))
        }

        QuickSetupState::OwnershipTransferred => {
            // There is no handover step: the Safe is created owned by the owner's wallets, and the gather
            // adopts this step when the chain shows exactly them; reaching here means it does not.
            lines.push(
                "the wallets that control the Safe on chain aren't the ones and the threshold recorded for this setup, so setup stops here; nothing was sent"
                    .into(),
            );
            Err(StopKind::Failed)
        }

        // Backstop: `gather` returns `Waiting` for these, so the loop normally stops earlier. The
        // instruction comes from the one producer, so a direct caller gets the same wording.
        QuickSetupState::MandateSigned | QuickSetupState::BatchProposed => {
            lines.push(super::quick_setup::owner_ceremony_instruction(state));
            Err(StopKind::NeedsPerson)
        }

        QuickSetupState::Complete => Ok(None),
    }
}

#[cfg(all(test, feature = "write"))]
mod completion_tests {
    use super::*;
    use alloy::primitives::address;

    #[tokio::test]
    async fn quick_setup_waits_for_shared_send_gate_then_rechecks_recorded_inputs() {
        use crate::writes::send_gate::SendGate;
        use alloy::providers::{Provider, ProviderBuilder};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        let proposer = alloy::signers::local::PrivateKeySigner::random();
        let req = RunRequest {
            chain_id: 8453,
            chain_name: "base",
            receipt_rpcs: Vec::new(),
            operator: proposer.address(),
            inputs: QuickSetupInputs::d3_only(vec![SAFE], 1),
            proposer: Box::new(proposer),
            mandate: None,
            mandate_need: crate::onboard::corridor::MandateNeed::None,
            configured_safe: None,
        };
        // Independent gate/mutex: only the file lock coordinates this sender with the real runner.
        let gate = SendGate::in_state_dir(dir.path());
        let held = gate.lock().await.unwrap();
        let reader = ProviderBuilder::new()
            .connect_mocked_client(alloy::transports::mock::Asserter::new())
            .erased();
        let http = reqwest::Client::new();
        let run = run_quick_setup(&reader, &reader, &http, &store, &req);
        tokio::pin!(run);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut run)
                .await
                .is_err(),
            "setup must wait rather than read or send beside another sender"
        );
        assert!(!store.last_run_path("base").exists());
        // Inputs change while queued; they are checked after acquisition.
        store
            .put(&Receipt {
                state: QuickSetupState::CollectInputs,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(QuickSetupInputs::d3_only(vec![MODULE], 1)),
            })
            .unwrap();
        drop(held);
        let report = tokio::time::timeout(std::time::Duration::from_secs(5), &mut run)
            .await
            .unwrap();
        assert!(
            report
                .stopped
                .as_deref()
                .unwrap()
                .contains("differ from the recorded answers")
        );
        assert!(!report.complete);
        assert!(report.safe.is_none());
        // The refusal names the step whose answers differ.
        assert_eq!(
            stopped_step(&store, &report).as_deref(),
            Some("collect_inputs")
        );
        let _released = gate
            .with_wait(std::time::Duration::ZERO)
            .lock()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn quick_setup_refuses_unusable_send_gate_without_touching_progress() {
        use alloy::providers::{Provider, ProviderBuilder};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        std::fs::create_dir(dir.path().join("send.lock")).unwrap();
        let proposer = alloy::signers::local::PrivateKeySigner::random();
        let req = RunRequest {
            chain_id: 8453,
            chain_name: "base",
            receipt_rpcs: Vec::new(),
            operator: proposer.address(),
            inputs: QuickSetupInputs::d3_only(vec![SAFE], 1),
            proposer: Box::new(proposer),
            mandate: None,
            mandate_need: crate::onboard::corridor::MandateNeed::None,
            configured_safe: None,
        };
        let reader = ProviderBuilder::new()
            .connect_mocked_client(alloy::transports::mock::Asserter::new())
            .erased();
        let report = run_quick_setup(&reader, &reader, &reqwest::Client::new(), &store, &req).await;
        assert!(report.stopped.unwrap().contains("Nothing was signed"));
        assert!(!report.complete);
        assert!(!store.last_run_path("base").exists());
        assert!(!store.running_path("base").exists());
        assert!(
            store
                .get("base", QuickSetupState::CollectInputs)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn funded_operator_records_readiness_and_unreadable_balance_does_not() {
        use alloy::providers::{Provider, ProviderBuilder};
        for (balance, success) in [
            (serde_json::json!("0x100000000000000000"), true),
            (serde_json::json!("0x1c6bf52634000"), false),
            (serde_json::json!("0x1"), false),
            (serde_json::json!("0x0"), false),
            (serde_json::json!(false), false),
        ] {
            let responses = alloy::transports::mock::Asserter::new();
            responses.push_success(&balance);
            responses.push_success(&serde_json::json!("0x3b9aca00"));
            let reader = ProviderBuilder::new()
                .connect_mocked_client(responses)
                .erased();
            let proposer = alloy::signers::local::PrivateKeySigner::random();
            let req = RunRequest {
                chain_id: 8453,
                chain_name: "base",
                receipt_rpcs: Vec::new(),
                operator: proposer.address(),
                inputs: QuickSetupInputs::d3_only(vec![SAFE], 1),
                proposer: Box::new(proposer),
                #[cfg(feature = "write")]
                mandate: None,
                #[cfg(feature = "write")]
                mandate_need: crate::onboard::corridor::MandateNeed::None,
                #[cfg(feature = "write")]
                configured_safe: None,
            };
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path().to_path_buf());
            let mut lines = vec![];
            let result = perform(
                &reader,
                &reader,
                &reqwest::Client::new(),
                &store,
                &req,
                QuickSetupState::OperatorReady,
                None,
                &mut lines,
            )
            .await;
            assert_eq!(result.is_ok(), success, "{lines:?}");
            if success {
                let receipt = result.unwrap().unwrap();
                store.put(&receipt).unwrap();
                assert_eq!(
                    store
                        .get("base", QuickSetupState::OperatorReady)
                        .unwrap()
                        .unwrap()
                        .state,
                    QuickSetupState::OperatorReady
                );
                assert!(lines[0].contains("current action reserve"));
            } else {
                assert!(
                    store
                        .get("base", QuickSetupState::OperatorReady)
                        .unwrap()
                        .is_none()
                );
                assert!(lines[0].contains(if balance == serde_json::json!(false) {
                    "unavailable"
                } else {
                    "get_onboarding_status"
                }));
            }
        }
    }

    const SAFE: alloy::primitives::Address = address!("e599729C1Ac4c6B6B34c6693Ad0Cc9Bc1a9d8E44");
    const MODULE: alloy::primitives::Address = address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");

    /// The completion output carries the cross-chain promise with the Safe's address.
    #[test]
    fn a_completed_run_tells_the_operator_what_reproduces_across_chains() {
        let lines = completion_lines(Some(SAFE), Some(MODULE));
        assert!(
            lines.iter().any(|l| l.contains("quick setup is complete")),
            "{lines:?}"
        );
        let promise = lines
            .iter()
            .find(|l| l.contains("same address"))
            .expect("the completion output must carry the cross-chain promise");
        // The one rule, with its precondition.
        assert!(
            promise.contains(crate::onboard::add_chain_context::SAME_ADDRESS_RULE),
            "{promise}"
        );
        assert!(
            promise.contains(&SAFE.to_string()),
            "names the safe: {promise}"
        );
    }

    /// A run that completed without producing both addresses makes no promise.
    #[test]
    fn no_promise_is_made_when_there_are_no_addresses_to_make_it_about() {
        for (safe, module) in [(None, None), (Some(SAFE), None), (None, Some(MODULE))] {
            let lines = completion_lines(safe, module);
            assert_eq!(lines.len(), 1, "only the completion line: {lines:?}");
        }
    }
}

#[cfg(test)]
mod stop_code_tests {
    use super::*;

    fn report(stopped: &str, kind: StopKind) -> RunReport {
        RunReport {
            chain: "mainnet".into(),
            reached: QuickSetupState::OperatorReady,
            lines: vec![stopped.into()],
            stopped: Some(stopped.into()),
            stopped_state: None,
            stop_kind: Some(kind),
            complete: false,
            safe: None,
            module: None,
            deploy_block: None,
        }
    }

    /// The code comes from the stop kind, never from the words. Every kind is listed: a refusal always has a code, a wait never does.
    #[test]
    fn the_code_follows_the_kind_not_the_words() {
        for kind in [
            StopKind::Wait,
            StopKind::NeedsPerson,
            StopKind::Halt,
            StopKind::Refused,
            StopKind::FactoryClosed,
            StopKind::Failed,
        ] {
            let expected = match kind {
                StopKind::Wait | StopKind::NeedsPerson => None,
                StopKind::FactoryClosed => Some("module_deployment_disabled"),
                StopKind::Halt | StopKind::Refused | StopKind::Failed => Some("setup_stopped"),
            };
            // The same sentence, whatever it says, maps by kind.
            for words in [
                "This is a WAIT",
                "permissionless module deployment is disabled",
                "x",
            ] {
                assert_eq!(
                    stop_code(&report(words, kind)),
                    expected,
                    "{kind:?} / {words}"
                );
            }
        }
        // A Safe-service fault keeps its own code.
        assert_eq!(
            stop_code(&report(
                crate::onboard::service_reads::RATE_LIMIT_REASON,
                StopKind::Failed
            )),
            Some("rate_limited")
        );
        // The runner does not read the sentence to decide.
        let src = include_str!("runner.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap();
        assert!(
            !prod.contains("stopped.contains("),
            "a stop is classified by its words"
        );
        // Every executor step (deploy, proposer) carries its own kind through the runner.
        assert_eq!(
            prod.matches("Err(e.kind)").count(),
            2,
            "an executor kind is dropped"
        );

        // A 5xx on registration or proposal reaches the Safe-service card.
        use crate::onboard::{propose, proposer};
        let reg = match proposer::classify_registration(503, "down") {
            proposer::ProposerRegistration::Unreachable(why) => why,
            other => panic!("{other:?}"),
        };
        let prop = match propose::classify_proposal(502, "bad gateway") {
            propose::ProposalOutcome::Unreachable(why) => why,
            other => panic!("{other:?}"),
        };
        for why in [reg, prop] {
            assert_eq!(
                stop_code(&report(&why, StopKind::Failed)),
                Some("service_error"),
                "{why}"
            );
        }
        // A transport failure on registration or proposal carries the Safe-service "unreachable" code.
        for src in [include_str!("proposer.rs"), include_str!("propose.rs")] {
            assert!(
                !src.contains("Unreachable(e)"),
                "a transport failure goes untyped"
            );
        }
        assert_eq!(
            stop_code(&report(
                &format!(
                    "{}Could not reach Safe's service",
                    crate::onboard::service_reads::UNREACHABLE_PREFIX
                ),
                StopKind::Failed
            )),
            Some("unreachable")
        );
    }

    /// The step a stop concerns, as the run's last-run record names it. A stop with no named step and a complete run name none.
    #[test]
    fn the_stopped_step_comes_from_this_runs_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let closed = persist(
            &store,
            report("factory closed", StopKind::FactoryClosed),
            Some(QuickSetupState::SafeDeployed),
        );
        assert_eq!(
            stopped_step(&store, &closed).as_deref(),
            Some("safe_deployed")
        );
        let named_none = persist(&store, report("x", StopKind::Refused), None);
        assert_eq!(stopped_step(&store, &named_none), None);
        let mut done = report("x", StopKind::Wait);
        done.stopped = None;
        done.complete = true;
        assert_eq!(stopped_step(&store, &persist(&store, done, None)), None);
    }

    /// The last-run record keeps the typed stop code; a wait keeps none.
    #[test]
    fn the_last_run_record_keeps_the_typed_stop_code() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        persist(
            &store,
            report("factory closed", StopKind::FactoryClosed),
            Some(QuickSetupState::SafeDeployed),
        );
        let rec = super::super::last_run::read(&store, "mainnet").unwrap();
        assert_eq!(
            rec.stopped_code.as_deref(),
            Some("module_deployment_disabled")
        );
        persist(&store, report("waiting", StopKind::Wait), None);
        let rec = super::super::last_run::read(&store, "mainnet").unwrap();
        assert_eq!(rec.stopped_code, None);
    }
}

/// The default (Makina) path through the real wiring: the runner's module step, the probe's module
/// check and the handover gate, on one stub chain, with no Orbit-provider reads.
#[cfg(test)]
mod default_path_wiring_tests {
    use super::*;
    use crate::chain::module_factory::{
        BASE_MODULE_FACTORY, IModuleFactory, IModuleImplementationRegistry, MAKINA_FACTORY_V2,
        ModuleSource, ORBIT_PROVIDER,
    };
    use crate::onboard::rpc_stub_tests_support as rpc;
    use alloy::primitives::address;
    use alloy::sol_types::{SolCall as _, SolValue as _};

    const SAFE: Address = address!("00000000000000000000000000000000000A11CE");
    const REGISTRY: Address = address!("d91567000000000000000000000000000000d915");
    const IMPL: Address = address!("9A9438E0000000000000000000000000000000B5");

    #[tokio::test]
    async fn the_makina_path_is_v018_through_runner_probe_and_handover() {
        // Under `source = "makina"`, Base uses Makina's factory.
        crate::chain::module_factory::use_makina_sources_on_this_thread();
        assert_eq!(
            crate::chain::module_factory::module_source_for_chain(8453),
            ModuleSource::makina_for_chain(8453)
        );
        // The predicted module: the Makina factory, the Safe's free-deployment salt over salt 0.
        let v018_module = crate::chain::module_factory::predict_module_address(
            IMPL,
            crate::chain::module_factory::free_deployment_salt(
                SAFE,
                crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
            ),
            BASE_MODULE_FACTORY,
        );
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.calls.insert(
                (
                    BASE_MODULE_FACTORY,
                    IModuleFactory::registryCall::new(()).abi_encode(),
                ),
                REGISTRY.abi_encode(),
            );
            st.calls.insert(
                (
                    REGISTRY,
                    IModuleImplementationRegistry::moduleImplementationCall::new(()).abi_encode(),
                ),
                IMPL.abi_encode(),
            );
            st.calls.insert(
                (
                    BASE_MODULE_FACTORY,
                    IModuleFactory::isMakinaXModuleCall::new((v018_module,)).abi_encode(),
                ),
                true.abi_encode(),
            );
            st.code_from = Some((v018_module, 0));
        }
        let url = rpc::serve(stub.clone()).await;
        let reader = crate::chain::provider_from_endpoints(&[url], "configured").unwrap();

        // 1. The runner's module step.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        let mut safe_receipt =
            crate::onboard::quick_setup::module_in_owner_batch_receipt("base", SAFE, None);
        safe_receipt.state = QuickSetupState::SafeDeployed;
        safe_receipt.detail = [("deploy_block".to_string(), "7".to_string())].into();
        store.put(&safe_receipt).unwrap();
        let proposer = alloy::signers::local::PrivateKeySigner::random();
        let req = RunRequest {
            chain_id: 8453,
            chain_name: "base",
            receipt_rpcs: Vec::new(),
            operator: proposer.address(),
            inputs: QuickSetupInputs::d3_only(vec![SAFE], 1),
            proposer: Box::new(proposer),
            #[cfg(feature = "write")]
            mandate: None,
            #[cfg(feature = "write")]
            mandate_need: crate::onboard::corridor::MandateNeed::None,
            #[cfg(feature = "write")]
            configured_safe: None,
        };
        let mut lines = vec![];
        let receipt = perform(
            &reader,
            &reader,
            &reqwest::Client::new(),
            &store,
            &req,
            QuickSetupState::ModuleDeployed,
            Some(SAFE),
            &mut lines,
        )
        .await
        .unwrap()
        .unwrap();
        // The receipt has no source, salt or re-plan keys.
        let v018 = serde_json::json!({
            "state": serde_json::to_value(QuickSetupState::ModuleDeployed).unwrap(),
            "chain": "base",
            "predicted": v018_module,
            "actual": v018_module,
            "detail": {
                "deploy_block": "7",
                "in_owner_batch": "true",
                "skipped": "Created by your setup approval, together with the rest of setup.",
            },
        });
        let mut got = serde_json::to_value(&receipt).unwrap();
        got.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        assert_eq!(got, v018, "{lines:?}");
        assert_eq!(
            lines,
            vec![format!(
                "the module will be created at {v018_module} by your setup approval, with the rest of setup"
            )]
        );
        store.put(&receipt).unwrap();

        // 2. The probe's module check, on the same chain and state.
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.chain = "base".into();
        cfg.safe = SAFE;
        cfg.module = v018_module;
        let check = crate::setup::probe::module_exists_check(
            &crate::setup::requirements::Requirement::ModuleExists,
            &reader,
            &cfg,
            dir.path(),
        )
        .await;
        assert_eq!(check.status, crate::setup::CheckStatus::Ok, "{check:?}");
        assert_eq!(
            check.detail,
            format!(
                "{v018_module:?} is a module created by the factory at {BASE_MODULE_FACTORY:?}"
            )
        );

        // 3. The handover gate: a Makina creation is handed over with no landing re-read;
        // the evidence landing gate is closed too.
        let creation = crate::onboard::setup_batch::ModuleCreation::makina(8453).unwrap();
        let call =
            crate::onboard::setup_batch::module_creation_call("demo", &cfg, v018_module, &creation)
                .unwrap();
        assert_eq!(call.to, BASE_MODULE_FACTORY);
        assert_eq!(
            crate::onboard::setup_batch::handover_landing_check(
                &[call],
                &crate::onboard::setup_batch::ModulePrediction::Read {
                    predicted: v018_module,
                    code_empty: true,
                    creation,
                },
            ),
            None
        );
        assert!(!crate::onboard::quick_setup::is_orbit_provider_receipt(
            &receipt
        ));
        assert_eq!(
            crate::onboard::quick_setup::recorded_module_creation(&receipt, 8453),
            Ok(creation)
        );

        // No Orbit-provider read was asked anywhere above.
        let log = stub.lock().unwrap().call_log.clone();
        assert!(!log.is_empty());
        for (to, data) in &log {
            assert!(
                *to != ORBIT_PROVIDER && *to != MAKINA_FACTORY_V2 && *to != SAFE,
                "a provider read on the Makina path: {to} {}",
                alloy::hex::encode(data)
            );
        }
    }
}

#[cfg(test)]
mod provider_default_tests {
    use super::*;
    use crate::chain::module_factory::{
        BASE_MODULE_FACTORY, IModuleFactory, IModuleImplementationRegistry, IOrbitProvider,
        MAKINA_FACTORY_V2, ModuleSource, ORBIT_PROVIDER, SOURCE_ORBIT_PROVIDER,
    };
    use crate::onboard::quick_setup as qs;
    use crate::onboard::rpc_stub_tests_support as rpc;
    use crate::onboard::setup_batch::ModuleCreation;
    use alloy::primitives::address;
    use alloy::sol_types::{SolCall as _, SolValue as _};

    const SAFE: Address = address!("00000000000000000000000000000000000A11CE");
    const LEGACY_REGISTRY: Address = address!("d91567000000000000000000000000000000d915");
    const LEGACY_IMPL: Address = address!("9A9438E0000000000000000000000000000000B5");
    const V2_REGISTRY: Address = address!("2967EF24C780e22FD794c0f6dBA91f4643Fbb447");
    const V2_IMPL: Address = address!("c49a0000000000000000000000000000000007Ad");

    fn orbit() -> ModuleSource {
        ModuleSource::OrbitProvider {
            provider: ORBIT_PROVIDER,
            factory: MAKINA_FACTORY_V2,
        }
    }

    fn request(chain_id: u64, chain_name: &'static str) -> RunRequest<'static> {
        let proposer = alloy::signers::local::PrivateKeySigner::random();
        RunRequest {
            chain_id,
            chain_name,
            receipt_rpcs: Vec::new(),
            operator: proposer.address(),
            inputs: QuickSetupInputs::d3_only(vec![SAFE], 1),
            proposer: Box::new(proposer),
            #[cfg(feature = "write")]
            mandate: None,
            #[cfg(feature = "write")]
            mandate_need: crate::onboard::corridor::MandateNeed::None,
            #[cfg(feature = "write")]
            configured_safe: None,
        }
    }

    fn safe_receipt(chain: &str) -> qs::Receipt {
        let mut r = qs::module_in_owner_batch_receipt(chain, SAFE, None);
        r.state = QuickSetupState::SafeDeployed;
        r.detail = [("deploy_block".to_string(), "7".to_string())].into();
        r
    }

    /// With no `[modules]` setting, a new wallet's module step plans the module through Orbit's
    /// provider and records that source, salt and wallet in its receipt.
    #[tokio::test]
    async fn a_new_wallets_module_is_planned_through_the_provider_by_default() {
        assert_eq!(
            crate::chain::module_factory::module_source_for_chain(8453),
            Some(orbit())
        );
        let salt = crate::chain::module_factory::module_salt(0);
        let planned =
            crate::chain::module_factory::predict_module_for(&orbit(), V2_IMPL, SAFE, salt);
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.calls.insert(
                (
                    MAKINA_FACTORY_V2,
                    IModuleFactory::registryCall::new(()).abi_encode(),
                ),
                V2_REGISTRY.abi_encode(),
            );
            st.calls.insert(
                (
                    V2_REGISTRY,
                    IModuleImplementationRegistry::moduleImplementationCall::new(()).abi_encode(),
                ),
                V2_IMPL.abi_encode(),
            );
            st.calls.insert(
                (
                    ORBIT_PROVIDER,
                    IOrbitProvider::predictCall::new((SAFE, salt)).abi_encode(),
                ),
                planned.abi_encode(),
            );
        }
        let reader =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub.clone()).await], "configured")
                .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        store.put(&safe_receipt("base")).unwrap();
        let mut lines = vec![];
        let receipt = perform(
            &reader,
            &reader,
            &reqwest::Client::new(),
            &store,
            &request(8453, "base"),
            QuickSetupState::ModuleDeployed,
            Some(SAFE),
            &mut lines,
        )
        .await
        .unwrap_or_else(|_| panic!("{lines:?}"))
        .unwrap();
        assert_eq!(receipt.actual, Some(planned), "{lines:?}");
        assert_eq!(
            receipt
                .detail
                .get(qs::MODULE_SOURCE_KEY)
                .map(String::as_str),
            Some(SOURCE_ORBIT_PROVIDER)
        );
        assert_eq!(
            receipt.detail.get(qs::MODULE_SAFE_KEY),
            Some(&format!("{SAFE:?}"))
        );
        assert_eq!(
            qs::recorded_module_creation(&receipt, 8453),
            Ok(ModuleCreation {
                source: orbit(),
                salt
            })
        );
        // Nothing was asked of Makina's legacy factory.
        let log = stub.lock().unwrap().call_log.clone();
        assert!(
            log.iter().all(|(to, _)| *to != BASE_MODULE_FACTORY),
            "{log:?}"
        );
    }

    /// A setup that planned its module on Makina's factory before the default changed (a
    /// module receipt with no source keys, the module not created yet) finishes there: every
    /// read of that module uses the recorded source, the creation call goes to Makina's factory,
    /// and the provider is never asked.
    #[tokio::test]
    async fn a_setup_that_planned_a_makina_module_finishes_on_makinas_factory() {
        assert_eq!(
            crate::chain::module_factory::module_source_for_chain(8453),
            Some(orbit())
        );
        let planned = crate::chain::module_factory::predict_module_address(
            LEGACY_IMPL,
            crate::chain::module_factory::free_deployment_salt(
                SAFE,
                crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
            ),
            BASE_MODULE_FACTORY,
        );
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.calls.insert(
                (
                    BASE_MODULE_FACTORY,
                    IModuleFactory::registryCall::new(()).abi_encode(),
                ),
                LEGACY_REGISTRY.abi_encode(),
            );
            st.calls.insert(
                (
                    LEGACY_REGISTRY,
                    IModuleImplementationRegistry::moduleImplementationCall::new(()).abi_encode(),
                ),
                LEGACY_IMPL.abi_encode(),
            );
        }
        let reader =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub.clone()).await], "configured")
                .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        store.put(&safe_receipt("base")).unwrap();
        // The half-done setup's module receipt, as the earlier release wrote it.
        let half_done = qs::module_in_owner_batch_receipt("base", planned, Some(7));
        assert!(!half_done.detail.contains_key(qs::MODULE_SOURCE_KEY));
        store.put(&half_done).unwrap();

        let creation = ModuleCreation::makina(8453).unwrap();
        assert_eq!(qs::recorded_module_creation(&half_done, 8453), Ok(creation));
        assert_eq!(
            qs::recorded_module_creation_for(dir.path(), "base", planned),
            Some(Ok(creation))
        );
        // The module step's chain read predicts from the recorded source, not the chain's.
        assert_eq!(
            qs::module_read_plan(
                Some(Ok((creation, Some(planned)))),
                crate::chain::module_factory::module_source_for_chain(8453),
            ),
            qs::ModuleRead::Recorded(creation)
        );
        assert_eq!(
            qs::predicted_module_with(&reader, creation.source, SAFE, creation.salt).await,
            Ok(planned)
        );
        assert_eq!(
            qs::module_creation_still_lands(&reader, &creation, SAFE, planned).await,
            Ok(())
        );
        // The owner's batch creates it on Makina's factory, with no provider landing re-read.
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.chain = "base".into();
        cfg.safe = SAFE;
        cfg.module = planned;
        let call =
            crate::onboard::setup_batch::module_creation_call("demo", &cfg, planned, &creation)
                .unwrap();
        assert_eq!(call.to, BASE_MODULE_FACTORY);
        assert_eq!(
            call.sig,
            crate::onboard::setup_batch::CREATE_MODULE_FREE_SIG
        );
        assert_eq!(
            crate::onboard::setup_batch::handover_landing_check(
                &[call],
                &crate::onboard::setup_batch::ModulePrediction::Read {
                    predicted: planned,
                    code_empty: true,
                    creation,
                },
            ),
            None
        );
        assert!(!qs::is_orbit_provider_receipt(&half_done));
        let log = stub.lock().unwrap().call_log.clone();
        assert!(!log.is_empty());
        for (to, data) in &log {
            assert!(
                *to != ORBIT_PROVIDER && *to != MAKINA_FACTORY_V2,
                "a provider read for a module planned on Makina's factory: {to} {}",
                alloy::hex::encode(data)
            );
        }
    }

    /// A network added to a wallet whose first network has a Makina-factory module: the new
    /// network's module is planned through the provider, and the first network's record and
    /// source are untouched. Each network's module is read by its own record.
    #[tokio::test]
    async fn an_added_network_uses_the_provider_beside_an_earlier_makina_module() {
        let first = Address::repeat_byte(0x5a);
        let salt = crate::chain::module_factory::module_salt(0);
        let planned =
            crate::chain::module_factory::predict_module_for(&orbit(), V2_IMPL, SAFE, salt);
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 1;
            st.calls.insert(
                (
                    MAKINA_FACTORY_V2,
                    IModuleFactory::registryCall::new(()).abi_encode(),
                ),
                V2_REGISTRY.abi_encode(),
            );
            st.calls.insert(
                (
                    V2_REGISTRY,
                    IModuleImplementationRegistry::moduleImplementationCall::new(()).abi_encode(),
                ),
                V2_IMPL.abi_encode(),
            );
            st.calls.insert(
                (
                    ORBIT_PROVIDER,
                    IOrbitProvider::predictCall::new((SAFE, salt)).abi_encode(),
                ),
                planned.abi_encode(),
            );
        }
        let reader =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        // The first network, set up by an earlier release.
        store.put(&safe_receipt("base")).unwrap();
        let base_module = qs::module_in_owner_batch_receipt("base", first, Some(7));
        store.put(&base_module).unwrap();
        let before = serde_json::to_value(&base_module).unwrap();
        // The added network.
        store.put(&safe_receipt("mainnet")).unwrap();
        let mut lines = vec![];
        let receipt = perform(
            &reader,
            &reader,
            &reqwest::Client::new(),
            &store,
            &request(1, "mainnet"),
            QuickSetupState::ModuleDeployed,
            Some(SAFE),
            &mut lines,
        )
        .await
        .unwrap_or_else(|_| panic!("{lines:?}"))
        .unwrap();
        store.put(&receipt).unwrap();
        assert_eq!(receipt.chain, "mainnet");
        assert!(qs::is_orbit_provider_receipt(&receipt));
        assert_eq!(
            qs::recorded_module_creation_for(dir.path(), "mainnet", planned),
            Some(Ok(ModuleCreation {
                source: orbit(),
                salt
            }))
        );
        let base_now = store
            .get("base", QuickSetupState::ModuleDeployed)
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::to_value(&base_now).unwrap(), before);
        assert_eq!(
            qs::recorded_module_creation_for(dir.path(), "base", first),
            Some(Ok(ModuleCreation::makina(8453).unwrap()))
        );
    }
}

#[cfg(test)]
mod mandate_wait_run_tests {
    use super::*;
    use crate::onboard::driver_api::Actor;
    use crate::onboard::quick_setup::StepVerdict;

    /// The runner's limits step takes the status's verdict; nothing else is touched, and with no verdict given nothing changes.
    #[test]
    fn the_runner_takes_the_status_verdict_for_the_limits_step() {
        let waiting = StepVerdict::Waiting {
            on: "sign the limits".into(),
            actor: Actor::User,
        };
        let mut verdicts = vec![
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (QuickSetupState::MandateSigned, waiting.clone()),
        ];
        apply_mandate_wait(&mut verdicts, &None);
        assert_eq!(verdicts[1].1, waiting);
        let drafted = StepVerdict::NotDone("draft the limits first".into());
        apply_mandate_wait(&mut verdicts, &Some(drafted.clone()));
        assert_eq!(verdicts[1].1, drafted);
        assert_eq!(verdicts[0].1, StepVerdict::Done);
        // A limits step that is not waiting on the owner is left alone.
        let mut done = vec![(QuickSetupState::MandateSigned, StepVerdict::Done)];
        apply_mandate_wait(&mut done, &Some(drafted));
        assert_eq!(done[0].1, StepVerdict::Done);
    }
}

#[cfg(all(test, feature = "write"))]
mod safe_on_chain_without_receipt_tests {
    use super::*;
    use crate::chain::module_factory::{
        BASE_MODULE_FACTORY, IModuleFactory, IModuleImplementationRegistry,
    };
    use crate::onboard::rpc_stub_tests_support as rpc;
    use alloy::primitives::address;
    use alloy::sol_types::{SolCall as _, SolValue as _};

    const OWNER: Address = address!("0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e");
    const REGISTRY: Address = address!("d91567000000000000000000000000000000d915");
    const IMPL: Address = address!("9A9438E0000000000000000000000000000000B5");

    /// #252: the deploy's receipt was never written (the send's answer was lost), but the
    /// chain shows the Safe at the predicted address. One run adopts it, goes on to the
    /// module step with the Safe known, and sends nothing.
    #[tokio::test]
    async fn a_safe_on_chain_without_its_receipt_is_adopted_and_nothing_is_sent() {
        crate::chain::module_factory::use_makina_sources_on_this_thread();
        let code: alloy::primitives::Bytes =
            include_str!("../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex")
                .trim()
                .parse()
                .unwrap();
        let proposer = alloy::signers::local::PrivateKeySigner::random();
        let operator = proposer.address();
        let safe = crate::onboard::deploy::SafeSeed::new(vec![OWNER], 1, operator)
            .unwrap()
            .predict_pinned(&code)
            .unwrap();
        let module = crate::chain::module_factory::predict_module_address(
            IMPL,
            crate::chain::module_factory::free_deployment_salt(
                safe,
                crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
            ),
            BASE_MODULE_FACTORY,
        );
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.eth_balance = alloy::primitives::U256::from(10u128.pow(18));
            st.gas_price = Some(1_000_000_000);
            st.calls.insert(
                (
                    crate::onboard::deploy::SAFE_PROXY_FACTORY,
                    alloy::primitives::keccak256("proxyCreationCode()")[..4].to_vec(),
                ),
                code.abi_encode(),
            );
            st.calls.insert(
                (
                    BASE_MODULE_FACTORY,
                    IModuleFactory::registryCall::new(()).abi_encode(),
                ),
                REGISTRY.abi_encode(),
            );
            st.calls.insert(
                (
                    REGISTRY,
                    IModuleImplementationRegistry::moduleImplementationCall::new(()).abi_encode(),
                ),
                IMPL.abi_encode(),
            );
            st.calls.insert(
                (
                    BASE_MODULE_FACTORY,
                    IModuleFactory::isMakinaXModuleCall::new((module,)).abi_encode(),
                ),
                true.abi_encode(),
            );
            st.code_also.push(safe);
        }
        let url = rpc::serve(stub.clone()).await;
        let reader = crate::chain::provider_from_endpoints(&[url], "configured").unwrap();

        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        let inputs = QuickSetupInputs::d3_only(vec![OWNER], 1);
        store
            .put(&Receipt {
                state: QuickSetupState::CollectInputs,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(inputs.clone()),
            })
            .unwrap();
        assert!(
            store
                .get("base", QuickSetupState::SafeDeployed)
                .unwrap()
                .is_none()
        );
        let req = RunRequest {
            chain_id: 8453,
            chain_name: "base",
            receipt_rpcs: Vec::new(),
            operator,
            inputs,
            proposer: Box::new(proposer),
            mandate: None,
            mandate_need: crate::onboard::corridor::MandateNeed::None,
            configured_safe: None,
        };
        let report = run_quick_setup(&reader, &reader, &reqwest::Client::new(), &store, &req).await;
        let shown = format!("{:?} / {:?}", report.stopped, report.lines);

        // The Safe is adopted from the chain: predicted = actual.
        let adopted = store
            .get("base", QuickSetupState::SafeDeployed)
            .unwrap()
            .expect(&shown);
        assert_eq!(
            (adopted.predicted, adopted.actual),
            (Some(safe), Some(safe)),
            "{shown}"
        );
        assert_eq!(report.safe, Some(safe), "{shown}");
        // The same call reaches the module step with the Safe known.
        let module_step = store
            .get("base", QuickSetupState::ModuleDeployed)
            .unwrap()
            .expect(&shown);
        assert_eq!(module_step.actual, Some(module), "{shown}");
        assert!(
            !report
                .lines
                .iter()
                .chain(report.stopped.iter())
                .any(|l| l.contains("no confirmed Safe yet")),
            "{shown}"
        );
        // Nothing was sent: no deploy, nothing else.
        assert_eq!(stub.lock().unwrap().sends, 0, "{shown}");
    }
}
