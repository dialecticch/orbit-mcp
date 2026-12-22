//! What the quick-setup machine does next, as a pure function of verdicts.
//! `Run` / `Wait` / `Halt` are not the same: collapsing `Wait` into `Run`
//! deploys a second Safe over a live one.

use super::quick_setup::{QuickSetupState, StepVerdict};

/// What the machine should do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextAction {
    /// Perform this step.
    Run(QuickSetupState),
    /// Poll and re-evaluate. Never a reason to perform the step.
    ///
    /// Unobservability only: its sole producer is [`StepVerdict::Unknown`]. A step
    /// stopped on a person is [`NextAction::NeedsPerson`].
    Wait { state: QuickSetupState, why: String },
    /// A **person** must do a named thing before the run can go on.
    ///
    /// Polling never ends this one, and it is not a contradiction ([`NextAction::Halt`]).
    /// Carries the instruction and whose it is, both from the verdict.
    NeedsPerson {
        state: QuickSetupState,
        on: String,
        actor: super::driver_api::Actor,
    },
    /// Stop and involve a human.
    Halt { state: QuickSetupState, why: String },
    /// Every step is done.
    Complete,
}

impl NextAction {
    /// Whether this action performs the step.
    ///
    /// An emitter gates on THIS rather than on `!= Halt`, or `Wait` becomes "go ahead".
    pub fn runs_the_step(&self) -> bool {
        matches!(self, NextAction::Run(_))
    }
}

/// Decide the next action from the verdicts for every step.
///
/// Walks [`QuickSetupState::ORDER`] and stops at the first step that is not
/// `Done`. It does NOT skip a stalled step to reach a later one that happens to
/// look complete: a module deployed for a Safe whose deployment we cannot
/// confirm is not progress.
///
/// There is no skip parameter: a step that does not apply arrives as
/// [`StepVerdict::Skipped`], carrying its cause, through the same gatherer as every
/// other verdict.
pub fn next_action(verdicts: &[(QuickSetupState, StepVerdict)]) -> NextAction {
    for state in QuickSetupState::ORDER {
        if state == QuickSetupState::Complete {
            continue;
        }
        let Some((_, verdict)) = verdicts.iter().find(|(s, _)| *s == state) else {
            // The caller did not ask: halting is the only honest answer, since an
            // unevaluated irreversible step must not be runnable.
            return NextAction::Halt {
                state,
                why: format!(
                    "{} was never evaluated, so whether it has happened is unknown — the driver \
                     will not run an irreversible step it did not ask about",
                    state.label()
                ),
            };
        };
        match verdict {
            StepVerdict::Done => continue,
            // A skip advances like `Done`; the reason travels on the verdict.
            StepVerdict::Skipped { .. } => continue,
            StepVerdict::NotDone(_) => return NextAction::Run(state),
            // Carried whole: the verdict already phrased the instruction.
            StepVerdict::Waiting { on, actor } => {
                return NextAction::NeedsPerson {
                    state,
                    on: on.clone(),
                    actor: *actor,
                };
            }
            StepVerdict::Unknown { why, .. } => {
                return NextAction::Wait {
                    state,
                    why: format!(
                        "{} could not be determined, so it is NOT being run: {why}",
                        state.label()
                    ),
                };
            }
            StepVerdict::Contradicted {
                receipt_says,
                chain_says,
            } => {
                return NextAction::Halt {
                    state,
                    why: format!(
                        "Setup is paused: your wallet doesn't match what was recorded. \
                         Recorded: {}. Found: {}. Nothing more was sent. Ask your agent to check \
                         it before continuing.",
                        receipt_says.trim_end_matches('.'),
                        chain_says.trim_end_matches('.'),
                    ),
                };
            }
        }
    }
    NextAction::Complete
}

#[cfg(test)]
mod waiting_tests {
    use super::*;
    use crate::onboard::driver_api::Actor;

    /// A stage blocked on a person answers `NeedsPerson`, carrying the
    /// instruction whole, and not `Run`.
    #[test]
    fn a_person_blocking_is_its_own_answer_and_never_run() {
        let verdicts: Vec<_> = QuickSetupState::ORDER
            .into_iter()
            .filter(|s| *s != QuickSetupState::Complete)
            .map(|s| {
                if s == QuickSetupState::OperatorReady {
                    (
                        s,
                        StepVerdict::Waiting {
                            on: "fund 0xabc on base".into(),
                            actor: Actor::User,
                        },
                    )
                } else {
                    (s, StepVerdict::Done)
                }
            })
            .collect();

        match next_action(&verdicts) {
            NextAction::NeedsPerson { state, on, actor } => {
                assert_eq!(state, QuickSetupState::OperatorReady);
                assert_eq!(on, "fund 0xabc on base", "the instruction was re-worded");
                assert_eq!(actor, Actor::User);
            }
            other => panic!("a person-blocked stage answered {other:?}"),
        }
    }

    /// It does not run the step, which is the property every emitter gates on.
    #[test]
    fn needs_person_does_not_run_the_step() {
        assert!(
            !NextAction::NeedsPerson {
                state: QuickSetupState::OperatorReady,
                on: "fund it".into(),
                actor: Actor::User,
            }
            .runs_the_step()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_done_through(last: QuickSetupState) -> Vec<(QuickSetupState, StepVerdict)> {
        QuickSetupState::ORDER
            .iter()
            .take_while(|s| **s <= last)
            .map(|s| (*s, StepVerdict::Done))
            .collect()
    }

    #[test]
    fn the_first_step_that_is_not_done_is_the_one_that_runs() {
        let mut v = all_done_through(QuickSetupState::SafeDeployed);
        v.push((
            QuickSetupState::ModuleDeployed,
            StepVerdict::NotDone("no module".into()),
        ));
        assert_eq!(
            next_action(&v),
            NextAction::Run(QuickSetupState::ModuleDeployed)
        );
    }

    /// The one that matters. `Unknown` must NOT run the step — an RPC that
    /// timed out is not permission to deploy a second Safe.
    #[test]
    fn an_unknown_step_waits_and_never_runs() {
        let mut v = all_done_through(QuickSetupState::OperatorReady);
        v.push((
            QuickSetupState::SafeDeployed,
            StepVerdict::Unknown {
                why: "rpc timed out".into(),
                actor: crate::onboard::driver_api::Actor::User,
            },
        ));
        let action = next_action(&v);
        assert!(
            !action.runs_the_step(),
            "an unreadable chain caused an irreversible deploy: {action:?}"
        );
        match action {
            NextAction::Wait { state, why } => {
                assert_eq!(state, QuickSetupState::SafeDeployed);
                assert!(why.contains("NOT being run"), "{why}");
            }
            other => panic!("expected Wait, got {other:?}"),
        }
    }

    #[test]
    fn a_contradiction_halts_rather_than_guessing() {
        let mut v = all_done_through(QuickSetupState::OperatorReady);
        v.push((
            QuickSetupState::SafeDeployed,
            StepVerdict::Contradicted {
                receipt_says: "receipt records 0xAAA".into(),
                chain_says: "nothing is deployed there".into(),
            },
        ));
        let action = next_action(&v);
        assert!(!action.runs_the_step());
        let NextAction::Halt { state, why } = action else {
            panic!("expected Halt, got {action:?}")
        };
        assert_eq!(state, QuickSetupState::SafeDeployed);
        assert_eq!(
            why,
            "Setup is paused: your wallet doesn't match what was recorded. Recorded: receipt \
             records 0xAAA. Found: nothing is deployed there. Nothing more was sent. Ask your \
             agent to check it before continuing."
        );
    }

    /// A step nobody asked about is not a step that may run.
    #[test]
    fn an_unevaluated_step_halts_rather_than_running() {
        let v = all_done_through(QuickSetupState::OperatorReady);
        // SafeDeployed has no verdict at all.
        let action = next_action(&v);
        assert!(
            !action.runs_the_step(),
            "the driver ran an irreversible step it never evaluated: {action:?}"
        );
        match action {
            NextAction::Halt { state, why } => {
                assert_eq!(state, QuickSetupState::SafeDeployed);
                assert!(why.contains("never evaluated"), "{why}");
            }
            other => panic!("expected Halt, got {other:?}"),
        }
    }

    /// The machine does not jump a stalled step to reach a later one that
    /// looks complete.
    #[test]
    fn a_later_done_step_does_not_rescue_an_earlier_stalled_one() {
        let mut v = all_done_through(QuickSetupState::SafeDeployed);
        v.push((
            QuickSetupState::ModuleDeployed,
            StepVerdict::Unknown {
                why: "registry unreachable".into(),
                actor: crate::onboard::driver_api::Actor::User,
            },
        ));
        v.push((QuickSetupState::ProposerSet, StepVerdict::Done));
        v.push((QuickSetupState::OwnershipTransferred, StepVerdict::Done));
        match next_action(&v) {
            NextAction::Wait { state, .. } => assert_eq!(state, QuickSetupState::ModuleDeployed),
            other => panic!("the driver walked past a stalled step: {other:?}"),
        }
    }

    #[test]
    fn everything_done_is_complete() {
        let v: Vec<_> = QuickSetupState::ORDER
            .iter()
            .map(|s| (*s, StepVerdict::Done))
            .collect();
        assert_eq!(next_action(&v), NextAction::Complete);
    }

    /// A skip is a verdict: it advances, while a state with no verdict still halts.
    #[test]
    fn a_skipped_verdict_advances_and_a_missing_one_still_halts() {
        // Through the PROPOSER, which sits between the handover and the mandate;
        // everything before `MandateSigned` has to be Done.
        let mut v = all_done_through(QuickSetupState::ProposerSet);
        v.push((
            QuickSetupState::MandateSigned,
            StepVerdict::Skipped {
                reason: "a signed global mandate already covers this Safe, so signing again is \
                         not needed on this run"
                    .into(),
            },
        ));
        v.push((QuickSetupState::BatchProposed, StepVerdict::Done));
        assert_eq!(next_action(&v), NextAction::Complete);

        // A state with NO verdict is not the same as one that was skipped: the
        // driver must halt rather than walk past.
        let missing: Vec<_> = v
            .iter()
            .filter(|(s, _)| *s != QuickSetupState::MandateSigned)
            .cloned()
            .collect();
        assert!(
            matches!(
                next_action(&missing),
                NextAction::Halt {
                    state: QuickSetupState::MandateSigned,
                    ..
                }
            ),
            "an unevaluated step was walked past — the driver must not treat silence as a skip"
        );
    }

    /// A contradiction is not skippable: a skip and a contradiction are both
    /// verdicts for the same state, so whichever the gatherer produces is the
    /// answer, and a contradiction stops the run.
    #[test]
    fn a_contradicted_step_can_no_longer_be_skipped_past() {
        // Through the PROPOSER, which sits between the handover and the mandate;
        // everything before `MandateSigned` has to be Done.
        let mut v = all_done_through(QuickSetupState::ProposerSet);
        v.push((
            QuickSetupState::MandateSigned,
            StepVerdict::Contradicted {
                receipt_says: "signed".into(),
                chain_says: "no mandate on disk".into(),
            },
        ));
        v.push((QuickSetupState::BatchProposed, StepVerdict::Done));
        assert!(
            matches!(
                next_action(&v),
                NextAction::Halt {
                    state: QuickSetupState::MandateSigned,
                    ..
                }
            ),
            "a contradiction was walked past — with the side channel gone there is no longer any \
             route by which a caller can request that"
        );
    }
}
