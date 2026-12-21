//! The quick-setup section of `get_onboarding_status`.
//!
//! Quick Setup is keyed by CHAIN, not by safe (the safe does not exist yet while it runs), so
//! this is the per-chain view: the receipt store's state, the evidence gatherer's verdicts, how
//! far [`reached`] counts the run, and what the driver does next. Every string shown is produced
//! by the quick-setup machine itself or is one of two documented constants below; nothing is
//! reworded on the way out, so the console, the agent and the CLI show the same words.
//!
//! The verdicts come from `onboard::evidence::gather` and the next step from
//! `onboard::driver::next_action`; [`quick_setup_status`] is PURE over the gatherer's verdict
//! list. When the gatherer cannot be called (no operator configured, [`NO_OPERATOR`]; or no RPC
//! provider could be built for the chain) the situation is named rather than defaulted, and a
//! receipt alone never advances a step that touches the chain. Input collection needs no
//! operator and is judged on its receipt.

use alloy::primitives::Address;
use serde::Serialize;

use crate::onboard::driver::NextAction;
use crate::onboard::quick_setup::{
    ChainSays, QuickSetupState, Receipt, StepVerdict, Store, reached, step_verdict,
};

/// The verbatim reason every chain-touching step reports when no operator is
/// configured. Shown as-is on every surface; tested as a full string. (No
/// prompt numbers in shipped strings — `tests/stale_copy_guard.rs`.)
pub const NO_OPERATOR: &str = "no operator address is configured (no [signer] keystore), so the \
     Safe this run would deploy cannot be predicted and the chain cannot be asked about this \
     step — it is unknown, not undone";

/// One state's row.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct QuickSetupStep {
    /// `QuickSetupState::label()`.
    pub state: &'static str,
    /// `QuickSetupState::is_irreversible()` — whether repeating it deploys twice.
    pub irreversible: bool,
    /// `done` | `not_done` | `unknown` | `contradicted` | `not_evaluated`.
    pub verdict: &'static str,
    /// The verdict's own words (absent for `done`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The receipt on disk, when one loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    /// `Store::get`'s refusal, verbatim, when a file exists but could not be
    /// taken as this step's receipt (unreadable, or keyed to another
    /// `(chain, state)`). Never collapsed into "no receipt".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_error: Option<String>,
}

/// What the driver would do next — `onboard::driver::next_action`'s answer,
/// in its own words.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct QuickSetupNext {
    /// `run` | `wait` | `halt` | `complete`.
    pub kind: &'static str,
    /// The state the action concerns (absent for `complete`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<&'static str>,
    /// The driver's own sentence, verbatim (absent for `run` and `complete`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// WHO acts — the same shape every other onboarding stage carries:
    /// `you` (a command to run or a fact to fix), `nobody` (a third party or
    /// the chain must move; re-run to check), or `nobody — done`.
    pub actor: &'static str,
    /// How to start or resume the run. Names both verbs and the lock — agents
    /// copy this field, so a bare CLI line here is the deadlock. Absent when
    /// no command applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// One sentence a person can act on: actor + command (or the driver's
    /// remedy), in the same shape as a stage's `next_action`.
    pub next_action: String,
}

/// One chain's quick-setup picture.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct QuickSetupChain {
    pub chain: String,
    /// The operator the picture was asked for, when one is configured — the
    /// Safe/module addresses the chain was asked about derive from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator: Option<Address>,
    /// The furthest state `reached` allows — `QuickSetupState::label()`.
    pub reached: &'static str,
    /// Why `reached` stopped where it did — `reached`'s own sentence, verbatim.
    /// `None` when every step is done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_because: Option<String>,
    /// The driver's answer.
    pub next: QuickSetupNext,
    /// Every state in `QuickSetupState::ORDER`, in order.
    pub steps: Vec<QuickSetupStep>,
    /// Whether Orbit has a measured module factory for the chain.
    /// `None` if the chain name has no EIP-155 id. `Some(false)` means not
    /// measured — the run will not deploy a Safe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub factory_measured: Option<bool>,
}

/// Every verdict for one chain, however little can be asked.
///
/// The MCP status surface and the wizard's rail endpoint share this one producer, so what gets
/// asked and what an unanswerable question reports as cannot differ between them.
///
/// `provider` is the resolution ATTEMPT, not a provider: a chain with no endpoint configured is
/// the canonical `could_not_observe` rail, and taking a `Result` keeps that case inside this
/// function.
/// Returns the Safe the verdicts were computed from alongside them, so the rail names THE SAME
/// address the evidence was gathered about. `None` in the degraded branches, which did not read
/// it.
pub async fn verdicts_for_chain(
    store: &crate::onboard::quick_setup::Store,
    http: &reqwest::Client,
    chain: &str,
    operator: Option<alloy::primitives::Address>,
    provider: crate::Result<&crate::chain::provider::RootProvider>,
    skip: &crate::onboard::quick_setup::SkipDecision,
) -> (
    Option<alloy::primitives::Address>,
    Vec<(
        crate::onboard::quick_setup::QuickSetupState,
        crate::onboard::quick_setup::StepVerdict,
    )>,
) {
    match (operator, provider) {
        (None, _) => (None, verdicts_without_operator(store, chain)),
        (Some(_), Err(e)) => (
            None,
            verdicts_without_provider(store, chain, &e.to_string()),
        ),
        (Some(op), Ok(provider)) => {
            // The Safe this run is building, from its own receipt once it has
            // been deployed — the gatherer says why the tx-service cannot be
            // asked before that.
            let safe = store
                .get(
                    chain,
                    crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                )
                .ok()
                .flatten()
                .and_then(|r| r.actual);
            match crate::chain::chain_id_for(chain) {
                Some(chain_id) => (
                    safe,
                    crate::onboard::evidence::gather(
                        provider, http, store, chain_id, chain, op, safe, skip,
                    )
                    .await,
                ),
                None => (
                    None,
                    verdicts_without_provider(
                        store,
                        chain,
                        &format!("chain `{chain}` has no known chain id, so nothing can be asked"),
                    ),
                ),
            }
        }
    }
}

/// Verdicts when there is NO operator to ask about: input collection is judged
/// on its receipt (its own definition — signers, threshold, answers, package
/// choices: nothing on chain and nothing derived from an operator), every
/// other state is `Unknown` with [`NO_OPERATOR`], through `step_verdict`.
pub fn verdicts_without_operator(
    store: &Store,
    chain: &str,
) -> Vec<(QuickSetupState, StepVerdict)> {
    verdicts_with_reason(store, chain, NO_OPERATOR)
}

/// Verdicts when the operator is known but no provider could be built for the
/// chain: the provider error, verbatim, on every state but input collection.
pub fn verdicts_without_provider(
    store: &Store,
    chain: &str,
    why: &str,
) -> Vec<(QuickSetupState, StepVerdict)> {
    verdicts_with_reason(
        store,
        chain,
        &format!(
            "no RPC provider for this chain, so the chain cannot be asked about this step: {why}"
        ),
    )
}

fn verdicts_with_reason(
    store: &Store,
    chain: &str,
    why: &str,
) -> Vec<(QuickSetupState, StepVerdict)> {
    QuickSetupState::ORDER
        .iter()
        .filter(|s| **s != QuickSetupState::Complete)
        .map(|s| {
            let says = match s {
                QuickSetupState::CollectInputs => ChainSays::NotAddressable,
                _ => ChainSays::unreadable_by_user(why.to_string()),
            };
            let receipt = store.get(chain, *s).ok().flatten();
            (*s, step_verdict((*s, chain), receipt.as_ref(), &says))
        })
        .collect()
}

/// The verdict's label and its own words. ONE mapping, so every surface
/// spells a verdict the same way.
fn verdict_label(v: &StepVerdict) -> (&'static str, Option<String>) {
    match v {
        StepVerdict::Done => ("done", None),
        StepVerdict::NotDone(w) => ("not_done", Some(w.clone())),
        StepVerdict::Unknown { why: w, .. } => ("unknown", Some(w.clone())),
        // Its own label, and NOT `not_done`: only this one means somebody has to go and do
        // something.
        StepVerdict::Waiting { on, .. } => ("waiting", Some(on.clone())),
        StepVerdict::Contradicted {
            receipt_says,
            chain_says,
        } => (
            "contradicted",
            Some(format!("Receipt: {receipt_says}. Chain: {chain_says}.")),
        ),
        // Its OWN label, never folded into `done`: "done" for a step that never ran would tell
        // the user they have something they do not, so the reason must ride along.
        StepVerdict::Skipped { reason } => ("skipped", Some(reason.clone())),
    }
}

/// The CLI verb for a shell with **no** acting process.
fn run_command(
    chain: &str,
    inputs: Option<&crate::onboard::quick_setup::QuickSetupInputs>,
) -> String {
    match inputs {
        Some(i) => format!(
            "orbit-mcp quick-setup --chain {chain} --signers {} --threshold {}",
            i.signers
                .iter()
                .map(|a| a.to_checksum(None))
                .collect::<Vec<_>>()
                .join(","),
            i.threshold
        ),
        None => format!(
            "orbit-mcp quick-setup --chain {chain} --signers <owner addresses, comma-separated> \
             --threshold <how many must sign>"
        ),
    }
}

/// Keep concurrency guidance beside the shell alternative. Serving the portal
/// is supported; simultaneous signing actions share the transaction lock.
pub const QUICK_SETUP_LOCK_CAVEAT: &str = "The owner page (owner-serve) and CLI share a transaction lock; use one active setup action at a time. Check the current status before resuming an interrupted action.";

/// One producer for chat, CLI `next`, and `command`. Acting session first;
/// CLI is an alternative surface, not an additional simultaneous action.
/// The `next` after inputs are recorded names the one tool to call
/// now; the shell form and the lock caveat ride as `command_alternative`.
pub fn inputs_recorded_next() -> &'static str {
    "The owner's answers are recorded. If they changed a package, record that with select_setup_packages first. Then run_quick_setup on this chain: it answers with any gas to send. Once the gas is there, ask the owner \"Start?\" and only then call it with owner_started: true. It creates the Safe; the owner's setup approval creates the module."
}

/// The same for a network added to a running Orbit, whose run doesn't wait for "Start?".
pub const INPUTS_RECORDED_ADD_NETWORK_NEXT: &str = "The owner's answers are recorded. If they changed a package, record that with select_setup_packages first. Then run_quick_setup on this chain: it answers with any gas that is missing, and creates the Safe once it is there. The owner's setup approval creates the module.";

pub fn run_instruction(
    chain: &str,
    inputs: Option<&crate::onboard::quick_setup::QuickSetupInputs>,
) -> String {
    let cli = run_command(chain, inputs);
    format!(
        "call `run_quick_setup` on the acting session, or choose Continue setup in the \
         owner-page wizard after inputs and the operator key exist. \
         Shell alternative: `{cli}`. {QUICK_SETUP_LOCK_CAVEAT}"
    )
}

/// Actor + command per driver answer. The driver's `why` is carried
/// verbatim; only WHO and WHICH COMMAND are added. `inputs` = the recorded
/// answers, when the `collect_inputs` receipt has them.
fn next_view(
    n: &NextAction,
    chain: &str,
    inputs: Option<&crate::onboard::quick_setup::QuickSetupInputs>,
) -> QuickSetupNext {
    let instr = run_instruction(chain, inputs);
    match n {
        NextAction::Run(QuickSetupState::CollectInputs) => QuickSetupNext {
            kind: "run",
            state: Some(QuickSetupState::CollectInputs.label()),
            why: None,
            actor: "you",
            next_action: format!(
                "you: record the signers and threshold, then run — {instr} (the console's Quick \
                 Setup form or `record_quick_setup_inputs` records them; the run records them too)"
            ),
            command: Some(instr),
        },
        NextAction::Run(s) => QuickSetupNext {
            kind: "run",
            state: Some(s.label()),
            why: None,
            actor: "you",
            next_action: format!(
                "you: start (or resume) the run — {instr}; it performs {} next",
                s.label()
            ),
            command: Some(instr),
        },
        // A person is blocking, and the driver says WHO and ON WHAT rather than this surface
        // working it out. (The `Wait` arm below still infers its actor by matching the prose
        // for keywords.)
        NextAction::NeedsPerson { state, on, actor } => {
            // One producer for every place the product names the actor; the line below reads
            // as prose.
            let who = actor.said_aloud();
            QuickSetupNext {
                kind: "needs_person",
                state: Some(state.label()),
                why: Some(on.clone()),
                actor: who,
                // The instruction verbatim, and NO command: offering one would tell the reader
                // to resume a run that then declines the step.
                next_action: format!("{who}: {on}"),
                command: None,
            }
        }
        NextAction::Wait { state, why } => {
            // A wait the OWNER can end (no operator, no provider) is theirs;
            // a wait on the chain or a third party (tx-service indexing, an
            // unreadable step) is nobody's — re-run to check.
            let yours = why.contains(NO_OPERATOR) || why.contains("no RPC provider for this chain");
            QuickSetupNext {
                kind: "wait",
                state: Some(state.label()),
                why: Some(why.clone()),
                actor: if yours { "you" } else { "nobody" },
                next_action: if yours {
                    format!("you: {why}")
                } else {
                    format!(
                        "nobody: {why} — re-run to check ({instr} resumes from the receipts; \
                         nothing is redone)"
                    )
                },
                command: (!yours).then_some(instr),
            }
        }
        NextAction::Halt { state, why } => QuickSetupNext {
            kind: "halt",
            state: Some(state.label()),
            why: Some(why.clone()),
            actor: "you",
            next_action: format!("you: {why} — no command applies until that is resolved"),
            command: None,
        },
        NextAction::Complete => QuickSetupNext {
            kind: "complete",
            state: None,
            why: None,
            actor: "nobody",
            // The batch landed; activating its reviewed root comes
            // before verify_setup (the status says so once it is active).
            next_action: COMPLETE_NEXT_ACTIVATE.into(),
            command: None,
        },
    }
}

/// `complete` while the reviewed root may not be active yet.
pub const COMPLETE_NEXT_ACTIVATE: &str = "nobody: every step is done — run_quick_setup for this \
     chain with `safe` activates the reviewed setup (no owner transaction), then verify_setup(<safe>)";

/// `complete` once the reviewed root is active (or none is owed).
pub const COMPLETE_NEXT_ACTIVE: &str =
    "nobody: every step is done — verify_setup(<safe>) is the next surface";

/// The per-chain view over the gatherer's `verdicts` and the driver's `next`.
/// Pure. Receipts are re-read from `store` for DISPLAY only — the verdicts
/// already took them into account.
///
/// `Complete` has no verdict of its own by the gatherer's design (it is the
/// state AFTER the last step), so `reached` is computed over the evaluated
/// states and lifted to `complete` exactly when the driver says `Complete`.
pub fn quick_setup_status(
    store: &Store,
    chain: &str,
    operator: Option<Address>,
    verdicts: &[(QuickSetupState, StepVerdict)],
    next: &NextAction,
) -> QuickSetupChain {
    let mut steps = Vec::with_capacity(QuickSetupState::ORDER.len());
    for state in QuickSetupState::ORDER {
        let (receipt, receipt_error) = match store.get(chain, state) {
            Ok(r) => (r, None),
            Err(e) => (None, Some(e.to_string())),
        };
        let (label, detail) = match verdicts.iter().find(|(s, _)| *s == state) {
            Some((_, v)) => verdict_label(v),
            None if state == QuickSetupState::Complete => match next {
                NextAction::Complete => ("done", None),
                _ => (
                    "not_evaluated",
                    Some(
                        "the state after the last step; it is done when the driver says complete"
                            .into(),
                    ),
                ),
            },
            None => (
                "not_evaluated",
                Some(format!(
                    "{} was never evaluated by the gatherer, so nothing is known about it",
                    state.label()
                )),
            ),
        };
        steps.push(QuickSetupStep {
            state: state.label(),
            irreversible: state.is_irreversible(),
            verdict: label,
            detail,
            receipt,
            receipt_error,
        });
    }
    let (mut reached_state, mut stopped_because) = reached(verdicts);
    if matches!(next, NextAction::Complete) {
        reached_state = QuickSetupState::Complete;
        stopped_because = None;
    }
    let inputs = steps
        .iter()
        .find(|s| s.state == QuickSetupState::CollectInputs.label())
        .and_then(|s| s.receipt.as_ref())
        .and_then(|r| r.inputs.as_ref());
    let factory_measured = crate::chain::chain_id_for(chain)
        .map(|id| crate::chain::module_factory::measured_factory_for_chain(id).is_some());
    let next = if factory_measured == Some(false)
        && matches!(
            next,
            NextAction::Run(
                QuickSetupState::SafeDeployed
                    | QuickSetupState::ModuleDeployed
                    | QuickSetupState::ProposerSet
                    | QuickSetupState::OwnershipTransferred
                    | QuickSetupState::MandateSigned
                    | QuickSetupState::BatchProposed
            )
        ) {
        let why = crate::chain::chain_id_for(chain)
            .and_then(|id| crate::chain::module_factory::refuse_unmeasured_factory(id).err())
            .unwrap_or_else(|| "no module factory has been measured on this chain".into());
        next_view(
            &NextAction::Halt {
                state: match next {
                    NextAction::Run(s) => *s,
                    _ => QuickSetupState::SafeDeployed,
                },
                why,
            },
            chain,
            inputs,
        )
    } else {
        next_view(next, chain, inputs)
    };
    QuickSetupChain {
        chain: chain.to_string(),
        operator,
        reached: reached_state.label(),
        stopped_because,
        next,
        steps,
        factory_measured,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::driver::next_action;
    use alloy::primitives::address;

    const A: Address = address!("0118c2E5F6091Ea7C37AEf12da15a48625B2aac6");
    const B: Address = address!("253aDf2dcBA86fFfdfcfC6f03C447640Efaf4aEa");

    fn receipt(chain: &str, state: QuickSetupState) -> Receipt {
        Receipt {
            state,
            chain: chain.into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        }
    }

    /// The `Unknown` sentence `step_verdict` builds around an `Unreadable`.
    fn unknown(why: &str) -> String {
        format!(
            "the chain could not be read, so whether this step already happened is unknown \
             (NOT 'it did not'): {why}"
        )
    }

    fn view(
        store: &Store,
        chain: &str,
        op: Option<Address>,
        v: &[(QuickSetupState, StepVerdict)],
    ) -> QuickSetupChain {
        quick_setup_status(store, chain, op, v, &next_action(v))
    }

    /// Agents copy `command`; keep acting-tool and shell alternatives together
    /// without the obsolete claim that serving the portal blocks the CLI.
    fn assert_run_instruction(cmd: &str, chain: &str) {
        assert!(cmd.contains("run_quick_setup"), "acting verb: {cmd}");
        assert!(cmd.contains("owner-page wizard"), "{cmd}");
        assert!(
            cmd.contains(&format!("orbit-mcp quick-setup --chain {chain}")),
            "no-lock CLI: {cmd}"
        );
        assert!(
            cmd.contains("share a transaction lock") && !cmd.contains("the lock is one process"),
            "{cmd}"
        );
        assert!(
            !cmd.contains(crate::host_ops::OWNER_PAGE_GUIDANCE),
            "must not sequence owner-serve then CLI: {cmd}"
        );
    }

    #[test]
    fn without_an_operator_inputs_are_judged_on_the_receipt_and_the_rest_are_unknown_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let vs = verdicts_without_operator(&store, "base");
        assert_eq!(
            vs.len(),
            QuickSetupState::ORDER.len() - 1,
            "every state but Complete, like the gatherer — derived from ORDER rather than \
             counted, so removing a state moves this with it"
        );
        let v = view(&store, "base", None, &vs);
        assert_eq!(v.chain, "base");
        assert_eq!(v.operator, None);
        assert_eq!(v.steps.len(), QuickSetupState::ORDER.len());
        assert_eq!(v.steps[0].state, "collect_inputs");
        assert_eq!(v.steps[0].verdict, "not_done");
        assert_eq!(
            v.steps[0].detail.as_deref(),
            Some("no receipt for this step")
        );
        // Everything BETWEEN the first step and `complete`, expressed as that rather than as
        // indices, so an unrelated state insertion does not fail here.
        let last = v.steps.len() - 1;
        for s in &v.steps[1..last] {
            assert_eq!(s.verdict, "unknown", "{}", s.state);
            assert_eq!(
                s.detail.as_deref(),
                Some(&*unknown(NO_OPERATOR)),
                "{}",
                s.state
            );
        }
        assert_eq!(v.steps[last].state, "complete");
        assert_eq!(v.steps[last].verdict, "not_evaluated");
        assert_eq!(v.reached, "collect_inputs");
        assert_eq!(
            v.stopped_because.as_deref(),
            Some("collect_inputs is not done: no receipt for this step")
        );
        // The driver's answer, in its own words, plus WHO and WHICH command: no recorded
        // inputs yet, so the command carries placeholders, never a made-up address.
        assert_eq!(v.next.kind, "run");
        assert_eq!(v.next.state, Some("collect_inputs"));
        assert_eq!(v.next.actor, "you");
        assert_run_instruction(v.next.command.as_deref().unwrap(), "base");
        assert!(
            v.next.next_action.starts_with("you: record the signers"),
            "{}",
            v.next.next_action
        );
        assert_run_instruction(&v.next.next_action, "base");
        let irreversible: Vec<&str> = v
            .steps
            .iter()
            .filter(|s| s.irreversible)
            .map(|s| s.state)
            .collect();
        assert_eq!(
            irreversible,
            ["safe_deployed", "module_deployed", "ownership_transferred"]
        );
        // A step that by design never runs here is ABSENT from the rail rather than eternally
        // `skipped`.
        assert!(
            !v.steps.iter().any(|s| s.state == "curator_key_minted"),
            "the mint is back in the rail — it is earned by `install_package` now, and a row for \
             a step this route never performs tells the user a credential step is owed here when \
             it is not"
        );
    }

    #[test]
    fn a_collect_inputs_receipt_advances_and_the_driver_says_wait_with_the_full_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store
            .put(&receipt("base", QuickSetupState::CollectInputs))
            .unwrap();
        let vs = verdicts_without_operator(&store, "base");
        let v = view(&store, "base", None, &vs);
        assert_eq!(v.steps[0].verdict, "done");
        assert!(v.steps[0].receipt.is_some());
        assert_eq!(v.reached, "collect_inputs");
        assert_eq!(
            v.stopped_because.as_deref(),
            Some(&*format!(
                "operator_ready is unknown: {}",
                unknown(NO_OPERATOR)
            ))
        );
        assert_eq!(v.next.kind, "wait");
        assert_eq!(v.next.state, Some("operator_ready"));
        // A wait the OWNER can end (no operator configured) is theirs — and
        // no command is invented for it.
        assert_eq!(v.next.actor, "you");
        assert!(v.next.command.is_none());
        assert!(
            v.next
                .next_action
                .starts_with("you: operator_ready could not be determined")
        );
        assert_eq!(
            v.next.why.as_deref(),
            Some(&*format!(
                "operator_ready could not be determined, so it is NOT being run: {}",
                unknown(NO_OPERATOR)
            ))
        );
        // A receipt for a chain-touching step does NOT advance it without evidence.
        store
            .put(&receipt("base", QuickSetupState::OperatorReady))
            .unwrap();
        let vs = verdicts_without_operator(&store, "base");
        let v = view(&store, "base", None, &vs);
        assert_eq!(v.steps[1].verdict, "unknown");
        assert!(v.steps[1].receipt.is_some(), "the receipt is still shown");
        assert_eq!(v.reached, "collect_inputs");
    }

    /// Verdicts as the gatherer would produce them (hand-built here — the
    /// gatherer's own tests cover its transport): the chain wins, the driver
    /// halts on a contradiction, and a complete run lifts `reached`.
    #[test]
    fn with_gathered_verdicts_the_chain_wins_and_the_driver_speaks() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        for s in [
            QuickSetupState::CollectInputs,
            QuickSetupState::OperatorReady,
        ] {
            store.put(&receipt("base", s)).unwrap();
        }
        let mut deployed = receipt("base", QuickSetupState::SafeDeployed);
        deployed.predicted = Some(A);
        deployed.actual = Some(A);
        store.put(&deployed).unwrap();
        let judge = |state: QuickSetupState, says: ChainSays| {
            let r = store.get("base", state).unwrap();
            (state, step_verdict((state, "base"), r.as_ref(), &says))
        };
        let vs = vec![
            judge(QuickSetupState::CollectInputs, ChainSays::NotAddressable),
            judge(QuickSetupState::OperatorReady, ChainSays::NotAddressable),
            judge(QuickSetupState::SafeDeployed, ChainSays::Present(A)),
            judge(QuickSetupState::ModuleDeployed, ChainSays::Absent),
        ];
        let v = view(&store, "base", Some(A), &vs);
        assert_eq!(v.operator, Some(A));
        assert_eq!(v.steps[2].verdict, "done");
        assert_eq!(v.steps[3].verdict, "not_done");
        assert_eq!(
            v.steps[3].detail.as_deref(),
            Some("no receipt, and nothing on chain")
        );
        assert_eq!(v.reached, "safe_deployed");
        assert_eq!(v.next.kind, "run");
        assert_eq!(v.next.state, Some("module_deployed"));
        // A state the gatherer did not evaluate is reported, not defaulted. Which state sits
        // at index 4 is incidental.
        assert_eq!(v.steps[4].verdict, "not_evaluated");
        assert_eq!(
            v.steps[4].detail.as_deref(),
            Some(
                "ownership_transferred was never evaluated by the gatherer, so nothing is known about it"
            )
        );

        // The chain says B where the receipt says A: contradicted, and the
        // driver HALTS with its own sentence.
        let vs = vec![
            judge(QuickSetupState::CollectInputs, ChainSays::NotAddressable),
            judge(QuickSetupState::OperatorReady, ChainSays::NotAddressable),
            judge(QuickSetupState::SafeDeployed, ChainSays::Present(B)),
        ];
        let v = view(&store, "base", Some(A), &vs);
        assert_eq!(v.steps[2].verdict, "contradicted");
        assert_eq!(
            v.steps[2].detail.as_deref(),
            Some(&*format!(
                "Receipt: receipt records {A}. Chain: {B} is what exists — the salt or factory moved."
            ))
        );
        assert_eq!(v.reached, "operator_ready");
        assert_eq!(v.next.kind, "halt");
        assert_eq!(v.next.state, Some("safe_deployed"));
        // A halt is the owner's, in the driver's words, with NO command —
        // said so rather than invented.
        assert_eq!(v.next.actor, "you");
        assert!(v.next.command.is_none());
        assert!(
            v.next
                .next_action
                .ends_with("no command applies until that is resolved")
        );
        assert!(
            v.next
                .why
                .as_deref()
                .unwrap()
                .starts_with("Setup is paused: your wallet doesn't match what was recorded."),
            "{:?}",
            v.next.why
        );

        // Every step done: the driver says complete and `reached` lifts to it.
        let all_done: Vec<_> = QuickSetupState::ORDER
            .iter()
            .filter(|s| **s != QuickSetupState::Complete)
            .map(|s| (*s, StepVerdict::Done))
            .collect();
        let v = quick_setup_status(&store, "base", Some(A), &all_done, &NextAction::Complete);
        assert_eq!(v.reached, "complete");
        assert_eq!(v.stopped_because, None);
        assert_eq!(v.next.kind, "complete");
        assert_eq!(v.next.actor, "nobody");
        assert!(v.next.command.is_none());
        assert_eq!(v.steps[8].verdict, "done");
    }

    /// With recorded inputs, the run/resume command carries THEM (checksum
    /// addresses, the threshold), on every state the runner performs; a wait
    /// on the chain or a third party is nobody's, and re-running is how to
    /// check — so that wait DOES carry the command.
    #[test]
    fn the_command_carries_the_recorded_inputs_and_a_third_party_wait_is_nobodys() {
        use crate::onboard::quick_setup::QuickSetupInputs;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let mut r = receipt("base", QuickSetupState::CollectInputs);
        r.inputs = Some(QuickSetupInputs::d3_only(
            vec![A, address!("0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266")],
            2,
        ));
        store.put(&r).unwrap();
        let mut vs: Vec<(QuickSetupState, StepVerdict)> = vec![
            (QuickSetupState::CollectInputs, StepVerdict::Done),
            (QuickSetupState::OperatorReady, StepVerdict::Done),
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (
                QuickSetupState::ModuleDeployed,
                StepVerdict::NotDone("no receipt".into()),
            ),
        ];
        let expected_cmd = format!(
            "orbit-mcp quick-setup --chain base --signers {},0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266 --threshold 2",
            A.to_checksum(None)
        );
        let v = quick_setup_status(
            &store,
            "base",
            Some(A),
            &vs,
            &NextAction::Run(QuickSetupState::ModuleDeployed),
        );
        assert_eq!(v.next.actor, "you");
        let cmd = v.next.command.as_deref().unwrap();
        assert_run_instruction(cmd, "base");
        assert!(cmd.contains(&expected_cmd), "{cmd}");
        assert!(v.next.next_action.contains("performs module_deployed next"));
        assert_run_instruction(&v.next.next_action, "base");

        // The tx-service has not indexed the safe: nobody's wait, re-run checks. The handover
        // precedes the proposer, so it has to be Done first.
        vs[3] = (QuickSetupState::ModuleDeployed, StepVerdict::Done);
        vs.push((QuickSetupState::OwnershipTransferred, StepVerdict::Done));
        vs.push((
            QuickSetupState::ProposerSet,
            StepVerdict::Unknown {
                why: "the transaction service has not indexed the safe yet".into(),
                actor: crate::onboard::driver_api::Actor::Curator,
            },
        ));
        let next = next_action(&vs);
        let v = quick_setup_status(&store, "base", Some(A), &vs, &next);
        assert_eq!(v.next.kind, "wait");
        assert_eq!(v.next.actor, "nobody");
        let cmd = v.next.command.as_deref().unwrap();
        assert_run_instruction(cmd, "base");
        assert!(cmd.contains(&expected_cmd), "{cmd}");
        assert!(
            v.next
                .next_action
                .starts_with("nobody: proposer_set could not be determined")
        );
        assert!(v.next.next_action.contains("re-run to check"));
    }

    /// For a Safe a signed global mandate already covers, the mandate step is skipped and the
    /// three surfaces agree: the row says `skipped` with the cause, `reached` counts the
    /// finished setup, and `next` does not instruct the reader to perform a ceremony the
    /// runner would decline. Asserted together because they share one cause.
    #[test]
    fn a_mandate_covered_ceremony_is_skipped_not_owed_and_nobody_is_told_to_run_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());

        let reason = "a signed global mandate already covers this Safe, so signing again is not \
                      needed on this run";
        let skip = crate::onboard::quick_setup::SkipDecision::Decided(vec![(
            QuickSetupState::MandateSigned,
            reason.to_string(),
        )]);

        let mut vs: Vec<(QuickSetupState, StepVerdict)> = QuickSetupState::ORDER
            .iter()
            .take_while(|s| **s < QuickSetupState::MandateSigned)
            .map(|s| (*s, StepVerdict::Done))
            .collect();
        vs.push((
            QuickSetupState::MandateSigned,
            skip.verdict_for(QuickSetupState::MandateSigned)
                .expect("a covered ceremony must produce a verdict"),
        ));
        vs.push((QuickSetupState::BatchProposed, StepVerdict::Done));

        let next = next_action(&vs);
        let v = quick_setup_status(&store, "base", None, &vs, &next);
        let row = v
            .steps
            .iter()
            .find(|s| s.state == "mandate_signed")
            .expect("the ceremony still has a row — it is skipped, not absent");

        // (1) the row says skipped, and carries the CAUSE rather than the status
        assert_eq!(row.verdict, "skipped", "the row still reads as owed");
        assert_eq!(row.detail.as_deref(), Some(reason));
        assert!(
            !reason.to_lowercase().contains("skip"),
            "a reason states WHY, never restates the status"
        );

        // (2) `reached` no longer under-reports a finished setup
        assert_eq!(v.reached, "complete", "reached: {}", v.reached);
        assert!(v.stopped_because.is_none(), "{:?}", v.stopped_because);

        // (3) nobody is told to run it
        assert_eq!(v.next.kind, "complete");
        assert!(
            !v.next.next_action.contains("mandate_signed"),
            "the surface is still instructing the reader to perform the ceremony: {}",
            v.next.next_action
        );
    }

    /// A receipt for the removed mint step changes nothing: `curator_key_minted.json` still
    /// parses (the variant stays on the enum), nothing iterates it, and the rail is identical
    /// with and without it.
    #[test]
    fn an_orphaned_mint_receipt_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let vs = verdicts_without_operator(&store, "base");
        let before = view(&store, "base", None, &vs);

        store
            .put(&Receipt {
                state: QuickSetupState::CuratorKeyMinted,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .expect("an orphaned receipt still writes — the variant is still on the enum");

        // It is READABLE (so an old file is not a parse error) …
        assert!(
            store
                .get("base", QuickSetupState::CuratorKeyMinted)
                .expect("still parses")
                .is_some()
        );
        // … and INERT: the rail does not change, because nothing iterates it.
        let after = view(
            &store,
            "base",
            None,
            &verdicts_without_operator(&store, "base"),
        );
        assert_eq!(
            before.steps, after.steps,
            "an orphaned mint receipt changed the rail — it must be inert, not resurrect a step \
             this route no longer performs"
        );
    }

    #[test]
    fn without_a_provider_the_providers_own_error_is_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let vs = verdicts_without_provider(&store, "base", "no rpc_urls.base configured");
        assert_eq!(vs.len(), QuickSetupState::ORDER.len() - 1);
        assert!(matches!(vs[0].1, StepVerdict::NotDone(_)));
        assert_eq!(
            vs[2].1,
            StepVerdict::Unknown {
                why: unknown(
                    "no RPC provider for this chain, so the chain cannot be asked about this \
                     step: no rpc_urls.base configured"
                ),
                actor: crate::onboard::driver_api::Actor::User,
            }
        );
    }

    #[test]
    fn an_unreadable_receipt_is_reported_verbatim_never_as_absent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store
            .put(&receipt("base", QuickSetupState::CollectInputs))
            .unwrap();
        // Garbage where the batch_proposed receipt would be.
        std::fs::write(dir.path().join("base/batch_proposed.json"), "{not json").unwrap();
        let vs = verdicts_without_operator(&store, "base");
        let v = view(&store, "base", None, &vs);
        // BY NAME, not by position: which index `batch_proposed` sits at is not this test's
        // subject.
        let step = v
            .steps
            .iter()
            .find(|s| s.state == "batch_proposed")
            .expect("batch_proposed must be one of the steps");
        let err = step
            .receipt_error
            .as_deref()
            .expect("the store's refusal, verbatim");
        assert!(err.contains("is unreadable"), "{err}");
        assert!(err.contains("It is NOT treated as absent"), "{err}");
        assert!(step.receipt.is_none());
    }

    #[test]
    fn a_receipt_keyed_to_another_chain_is_the_stores_refusal_not_a_verdict_of_ours() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store
            .put(&receipt("base", QuickSetupState::CollectInputs))
            .unwrap();
        std::fs::create_dir_all(dir.path().join("ethereum")).unwrap();
        std::fs::copy(
            dir.path().join("base/collect_inputs.json"),
            dir.path().join("ethereum/collect_inputs.json"),
        )
        .unwrap();
        let vs = verdicts_without_operator(&store, "ethereum");
        let v = view(&store, "ethereum", None, &vs);
        let err = v.steps[0].receipt_error.as_deref().unwrap();
        assert!(err.contains("records collect_inputs on `base`"), "{err}");
        assert!(
            err.contains("loaded as collect_inputs on `ethereum`"),
            "{err}"
        );
    }

    #[test]
    fn the_json_shape_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let vs = verdicts_without_operator(&store, "base");
        let v = serde_json::to_value(view(&store, "base", None, &vs)).unwrap();
        assert_eq!(v["chain"], "base");
        assert!(v.get("operator").is_none(), "absent, not null: {v}");
        assert_eq!(v["reached"], "collect_inputs");
        assert!(v["stopped_because"].is_string());
        assert_eq!(v["next"]["kind"], "run");
        assert_eq!(v["next"]["state"], "collect_inputs");
        assert!(v["next"].get("why").is_none());
        assert_eq!(v["next"]["actor"], "you");
        assert!(v["next"]["command"].is_string());
        assert!(v["next"]["next_action"].is_string());
        assert_eq!(v["factory_measured"], true);
        assert_eq!(
            v["steps"].as_array().unwrap().len(),
            QuickSetupState::ORDER.len()
        );
        let s0 = &v["steps"][0];
        assert_eq!(s0["state"], "collect_inputs");
        assert_eq!(s0["irreversible"], false);
        assert_eq!(s0["verdict"], "not_done");
        assert!(s0.get("receipt").is_none(), "absent, not null: {s0}");
        assert!(s0.get("receipt_error").is_none(), "absent, not null: {s0}");
    }

    #[test]
    fn owner_serve_by_the_agent_is_not_a_prelude_to_cli_quick_setup() {
        assert!(
            !crate::host_ops::OWNER_PAGE_GUIDANCE.contains("quick-setup"),
            "concatenating this constant with a CLI quick-setup line is the deadlock"
        );
    }

    #[test]
    fn an_unmeasured_factory_halts_before_the_safe_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let vs = vec![(QuickSetupState::CollectInputs, StepVerdict::Done)];
        // Force the driver toward SafeDeployed: inputs done, nothing else evaluated
        // — use Run(SafeDeployed) the way a picture would after collect_inputs.
        let v = quick_setup_status(
            &store,
            "arbitrum",
            Some(A),
            &vs,
            &NextAction::Run(QuickSetupState::SafeDeployed),
        );
        assert_eq!(v.factory_measured, Some(false));
        assert_eq!(v.next.kind, "halt");
        assert!(v.next.command.is_none(), "{:?}", v.next.command);
        let why = v.next.why.as_deref().unwrap_or(&v.next.next_action);
        assert!(why.contains("not measured") || v.next.next_action.contains("not measured"));
        assert!(v.next.next_action.contains("42161") || why.contains("42161"));
    }

    #[test]
    fn a_measured_chain_still_offers_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let v = quick_setup_status(
            &store,
            "base",
            Some(A),
            &[(QuickSetupState::CollectInputs, StepVerdict::Done)],
            &NextAction::Run(QuickSetupState::SafeDeployed),
        );
        assert_eq!(v.factory_measured, Some(true));
        assert_eq!(v.next.kind, "run");
        assert_run_instruction(v.next.command.as_deref().unwrap(), "base");
    }
}

/// The batch landing is not the reviewed root being active.
#[cfg(test)]
#[test]
fn complete_names_the_activation_before_verify_setup() {
    let v = next_view(&NextAction::Complete, "base", None);
    assert_eq!(v.kind, "complete");
    let activate = v
        .next_action
        .find("run_quick_setup")
        .expect("names the activation");
    let verify = v
        .next_action
        .find("verify_setup")
        .expect("then verify_setup");
    assert!(activate < verify, "{}", v.next_action);
}
