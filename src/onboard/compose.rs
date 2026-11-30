//! Compose the wizard rail from facts the machine already decided.
//! Invents nothing: verdicts, progress, and stage names are carried, not
//! re-derived. `failed` and `waiting` are never emitted from here.

use super::driver::{NextAction, next_action};
use super::driver_api::{Authority, Provenance, Rail, Receipt, Stage, Status};
use super::progress;
use super::quick_setup::{QuickSetupState, StepVerdict};

/// Build the rail for one chain.
///
/// `verdicts` come from [`super::evidence::gather`] and `running` from [`progress::read`], the
/// same two facts the runner and the status surface work from. `operator` must be the value
/// the verdicts were computed from, so the address the rail names and the address the funding
/// wait was decided about cannot differ.
pub fn compose(
    verdicts: &[(QuickSetupState, StepVerdict)],
    running: &progress::Running,
    operator: Option<alloy::primitives::Address>,
    safe: Option<alloy::primitives::Address>,
    tier: Option<String>,
    first_swap: Option<crate::onboard::driver_api::FirstSwap>,
) -> Rail {
    // `Complete` is the machine's terminal sentinel, not a step: nothing performs it, `gather`
    // and `next_action` skip it, and no sample carries a `complete` stage. It reports as the
    // rail's `complete` flag below.
    let stages: Vec<Stage> = QuickSetupState::ORDER
        .into_iter()
        .filter(|s| *s != QuickSetupState::Complete)
        .map(|state| {
            let verdict = verdicts.iter().find(|(s, _)| *s == state).map(|(_, v)| v);
            Stage {
                id: state.label().to_string(),
                label: state.title().to_string(),
                status: status_for(state, verdict, running),
                authority: authority_for(state),
                receipt: receipt_for(state, verdict),
            }
        })
        .collect();

    let action = next_action(verdicts);
    Rail {
        stages,
        // Asked, not asserted: the payment module answers this.
        payment_modes: crate::curator_mint::payment_modes().to_vec(),
        // The machine's `complete`, never `stages.every(done)`: a rail is complete with a
        // skipped stage, and deriving it from the rows would let the surface least able to
        // judge a skip decide whether it counts.
        complete: action == NextAction::Complete,
        current_stage_id: cursor_for(&action),
        // Carried, never re-read: the funding stop names where money goes, and this is the
        // only place the address comes from. Checksummed (EIP-55) because a user compares
        // this string against their wallet.
        operator: operator.map(|a| a.to_checksum(None)),
        // The deposit address is a completion fact: mid-run the Safe may exist and not yet be
        // the user's (the operator can still be its sole owner), so it is gated here beside
        // `complete`, and `Rail::validate` refuses the pair disagreeing. Checksummed like
        // `operator`.
        safe: (action == NextAction::Complete)
            .then(|| safe.map(|a| a.to_checksum(None)))
            .flatten(),
        tier,
        first_swap,
    }
}

/// What a stage is doing.
///
/// Mapping:
///
/// | verdict | kind |
/// |---|---|
/// | `Done` | `done` |
/// | `NotDone` | `pending` |
/// | `Unknown { why, actor }` | `could_not_observe { why, actor }` |
/// | `Skipped { reason }` | `skipped { reason }` |
/// | `Contradicted {.. }` | `contradicted { receipt_says, chain_says }` |
/// | `Waiting { on, actor }` | `waiting { on, actor }` |
/// | *(no verdict)* | `could_not_observe` — the caller did not ask |
/// | `progress::Running::Live` | `active`, overlaid |
///
/// `failed` has no producer: the machine has no terminal per-stage failure (a step that did
/// not work leaves `NotDone` or `Unknown` and is retried).
///
/// `waiting` is not derived from [`NextAction::Wait`]: its only producer is
/// `StepVerdict::Unknown`, already mapped to `could_not_observe`, so deriving it would
/// overwrite that kind. The fact is carried from the sites that find it
/// ([`StepVerdict::Waiting`], produced in `evidence::gather`) and this arm only copies it.
fn status_for(
    state: QuickSetupState,
    verdict: Option<&StepVerdict>,
    running: &progress::Running,
) -> Status {
    // A live marker upgrades a stage to `active`, but only a stage the evidence has not
    // already settled: the chain outranks any marker.
    //
    // `Running::Abandoned` contributes nothing: a crashed run's marker must not render as
    // `active`, and it cannot become `failed` since the marker carries no reason or actor.
    if let progress::Running::Live(m) = running
        && m.state == state
        && !verdict.is_some_and(StepVerdict::may_advance)
    {
        return Status::Active;
    }
    // On this route the module is created in the owner's setup approval and the module step
    // sends nothing, so the stage reads skipped, with that reason, from the start. Display
    // only: the verdict and the receipt-writing run are unchanged.
    if state == QuickSetupState::ModuleDeployed {
        match verdict {
            Some(StepVerdict::NotDone(_)) => {
                return Status::Skipped {
                    reason: super::quick_setup::MODULE_IN_YOUR_APPROVAL.into(),
                };
            }
            Some(StepVerdict::Skipped { reason })
                if reason == super::quick_setup::MODULE_IN_OWNER_BATCH =>
            {
                return Status::Skipped {
                    reason: super::quick_setup::MODULE_IN_YOUR_APPROVAL.into(),
                };
            }
            _ => {}
        }
    }

    let Some(verdict) = verdict else {
        // The caller did not ask about this step; `pending` would say "not started" on no
        // evidence, so it reports as what it is. `Orbit` because a gatherer that skipped a
        // step is our bug.
        return Status::CouldNotObserve {
            why: format!(
                "{} was never evaluated, so nothing is known about it — this is a gap in \
                 Orbit's own gathering, not a statement about your setup",
                state.label()
            ),
            actor: super::driver_api::Actor::Orbit,
            code: None,
        };
    };

    match verdict {
        StepVerdict::Done => Status::Done,
        StepVerdict::NotDone(_) => Status::Pending,
        // Both fields carried, never re-decided. Only the site that failed to
        // read knows whose move it is, and it said so.
        StepVerdict::Unknown { why, actor } => Status::CouldNotObserve {
            why: why.clone(),
            actor: *actor,
            code: super::service_reads::service_fault_code(why).map(str::to_string),
        },
        StepVerdict::Skipped { reason } => Status::Skipped {
            reason: reason.clone(),
        },
        // Carried, not derived: the instruction was phrased by the site that found the block,
        // and the contract renders `on` verbatim.
        StepVerdict::Waiting { on, actor } => Status::Waiting {
            on: on.clone(),
            actor: *actor,
        },
        StepVerdict::Contradicted {
            receipt_says,
            chain_says,
        } => Status::Contradicted {
            receipt_says: receipt_says.clone(),
            chain_says: chain_says.clone(),
        },
    }
}

/// Whether the step can proceed unattended.
///
/// Scoped to this route: on quick setup the operator is the Safe's sole owner from deployment
/// until handover, so everything it performs is unattended except the two steps the runner
/// refuses outright, which need a new owner's signature after the operator is gone. Not a
/// property of the stage id: the discover route (an adopted Safe whose operator is not an
/// owner) derives this differently and must not copy this function.
fn authority_for(state: QuickSetupState) -> Authority {
    match state {
        QuickSetupState::MandateSigned | QuickSetupState::BatchProposed => {
            Authority::NeedsOwnerSignature
        }
        _ => Authority::Auto,
    }
}

/// Where a stage's evidence came from.
///
/// Only a settled stage has evidence: `pending`, `skipped` and `contradicted`
/// render `receipt: null`, matching the samples. A skip is the notable one —
/// nothing happened, so there is nothing to have evidence OF, and its cause
/// travels on the status where the contract puts it.
fn receipt_for(state: QuickSetupState, verdict: Option<&StepVerdict>) -> Option<Receipt> {
    let source = match verdict? {
        // `PROPOSER_SET` flows through `ChainSays::Present`/`Absent` like a contract
        // deployment, but its evidence is the Safe transaction service, not the chain: it is
        // `unverified`, matching the contract's `every_status_class` sample. A state that
        // flows through `ChainSays` while meaning something else needs its own arm here.
        StepVerdict::Done if state == QuickSetupState::ProposerSet => Provenance::Unverified {
            why: "the tx-service lists the operator as a delegate of this Safe — that is the \
                  Safe transaction service's answer, not the chain's and not a receipt on disk"
                .into(),
        },
        StepVerdict::Done if state.is_chain_addressable() => Provenance::VerifiedOnChain,
        // Nothing addressable to check, so the receipt is the only evidence; `step_verdict`
        // trusts it here and only here.
        StepVerdict::Done => Provenance::FromDiskReceipt,
        StepVerdict::Unknown { why, .. } => Provenance::Unverified { why: why.clone() },
        // `Waiting` joins them: a step blocked on a person has no evidence, and its
        // instruction travels on the status.
        StepVerdict::NotDone(_)
        | StepVerdict::Skipped { .. }
        | StepVerdict::Contradicted { .. }
        | StepVerdict::Waiting { .. } => {
            return None;
        }
    };
    Some(Receipt {
        source,
        detail: Default::default(),
    })
}

/// The stage the machine is on: the first that has not advanced, or `None` when the setup is
/// complete.
///
/// Taken from [`next_action`] rather than re-walked. It may name a stage of any kind
/// (`pending`, `could_not_observe`, `contradicted`), not only `active`.
fn cursor_for(action: &NextAction) -> Option<String> {
    match action {
        NextAction::Run(state) => Some(state.label().to_string()),
        NextAction::Wait { state, .. }
        | NextAction::Halt { state, .. }
        | NextAction::NeedsPerson { state, .. } => Some(state.label().to_string()),
        NextAction::Complete => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::driver_api::Actor;
    use crate::single_instance::ProcessStamp;

    /// The contract head these assertions were written against.
    const CONTRACT_HEAD: &str = "430adc3";

    fn samples() -> serde_json::Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/wizard-driver-contract/samples.json");
        let raw = std::fs::read_to_string(&p).unwrap_or_else(|e| {
            panic!("the contract artifact must be vendored (head {CONTRACT_HEAD}): {e}")
        });
        serde_json::from_str(&raw).expect("the contract artifact is JSON")
    }

    /// Collect every `kind` in a JSON tree, recursively.
    fn kinds(v: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(serde_json::Value::String(k)) = m.get("kind") {
                    out.insert(k.clone());
                }
                m.values().for_each(|x| kinds(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| kinds(x, out)),
            _ => {}
        }
    }

    /// Every step `Done` — the only way to reach `complete`.
    /// One address for every test, so an assertion about "the operator the
    /// rail names" has a single obvious expected value.
    fn some_operator() -> Option<alloy::primitives::Address> {
        Some(
            "0x4444444444444444444444444444444444444444"
                .parse()
                .unwrap(),
        )
    }

    /// The rail carries the operator it was handed, and an absent key serializes as an explicit
    /// `null` so "no key" is distinguishable from "field does not exist".
    #[test]
    fn the_rail_names_the_operator_it_was_composed_from() {
        let rail = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        assert_eq!(
            rail.operator.as_deref(),
            Some("0x4444444444444444444444444444444444444444")
        );

        let v = serde_json::to_value(compose(
            &all_done(),
            &progress::Running::None,
            None,
            None,
            None,
            None,
        ))
        .expect("serializes");
        assert!(
            v.get("operator").is_some_and(serde_json::Value::is_null),
            "a keyless Orbit must serialize `operator: null`, not omit the key: {v}"
        );
    }

    /// Absence is stated, never omitted: `first_swap`'s `None` means this build does not probe
    /// swaps (quote adapters are write-gated), which a vanished key would make
    /// indistinguishable from an old server. The field is unconditional; only its population
    /// is gated.
    #[test]
    fn the_working_kit_facts_are_serialized_as_explicit_nulls() {
        let v = serde_json::to_value(compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        ))
        .expect("serializes");
        for key in ["safe", "tier", "first_swap"] {
            assert!(
                v.get(key).is_some_and(serde_json::Value::is_null),
                "`{key}` must serialize as an explicit null rather than vanish: {v}"
            );
        }
    }

    /// On this route the module is created in the owner's setup approval, so its stage reads
    /// skipped, with the reason, from the start rather than pending until the run writes its
    /// receipt.
    #[test]
    fn the_module_stage_reads_skipped_while_it_waits_for_the_owners_approval() {
        let module = |v: StepVerdict| {
            let rail = compose(
                &with(QuickSetupState::ModuleDeployed, v),
                &progress::Running::None,
                some_operator(),
                None,
                None,
                None,
            );
            stage(&rail, "module_deployed").status.clone()
        };
        let marker = |state| progress::Marker {
            state,
            chain: "base".into(),
            since_unix: 0,
            by: ProcessStamp::for_this_process(),
        };
        let words = crate::onboard::quick_setup::MODULE_IN_YOUR_APPROVAL;
        assert_eq!(words, "It's created in the setup you approve.");
        for v in [
            StepVerdict::NotDone("no receipt yet".into()),
            StepVerdict::Skipped {
                reason: crate::onboard::quick_setup::MODULE_IN_OWNER_BATCH.into(),
            },
        ] {
            assert!(
                matches!(module(v), Status::Skipped { ref reason } if reason == words),
                "module stage must read skipped with the plain reason"
            );
        }
        // Done stays done; a live marker on the step still reads active.
        assert!(matches!(module(StepVerdict::Done), Status::Done));
        let rail = compose(
            &with(
                QuickSetupState::ModuleDeployed,
                StepVerdict::NotDone("x".into()),
            ),
            &progress::Running::Live(marker(QuickSetupState::ModuleDeployed)),
            some_operator(),
            None,
            None,
            None,
        );
        assert!(matches!(
            stage(&rail, "module_deployed").status,
            Status::Active
        ));
    }

    fn all_done() -> Vec<(QuickSetupState, StepVerdict)> {
        QuickSetupState::ORDER
            .into_iter()
            .filter(|s| *s != QuickSetupState::Complete)
            .map(|s| (s, StepVerdict::Done))
            .collect()
    }

    fn with(state: QuickSetupState, v: StepVerdict) -> Vec<(QuickSetupState, StepVerdict)> {
        let mut out = all_done();
        for e in out.iter_mut() {
            if e.0 == state {
                e.1 = v.clone();
            }
        }
        out
    }

    fn stage<'a>(rail: &'a Rail, id: &str) -> &'a Stage {
        rail.stages
            .iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("no stage `{id}` in the rail"))
    }

    /// The rail carries every step the machine runs, and not the sentinel; the count comes from
    /// `ORDER`.
    #[test]
    fn the_rail_is_every_step_except_the_terminal_sentinel() {
        let rail = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        assert_eq!(rail.stages.len(), QuickSetupState::ORDER.len() - 1);
        assert!(
            !rail.stages.iter().any(|s| s.id == "complete"),
            "`complete` is the terminal sentinel and the rail's boolean, not a row"
        );
        assert!(
            !rail.stages.iter().any(|s| s.id == "curator_key_minted"),
            "the mint left this route at mint-at-install; a step that never runs here is absent, \
             not eternally skipped"
        );
        rail.validate()
            .expect("a composed rail must satisfy the contract");
    }

    /// Every kind this composer can emit is declared by the ratified contract, with the
    /// declared set derived from the file rather than listed here.
    #[test]
    fn every_kind_the_composer_emits_is_declared_by_the_contract() {
        let mut declared = std::collections::BTreeSet::new();
        kinds(&samples(), &mut declared);
        assert!(
            declared.len() >= 7,
            "only {} kinds found in the contract — the derivation collected nothing and this \
             test would pass against anything",
            declared.len()
        );

        let cases: Vec<(&str, Vec<(QuickSetupState, StepVerdict)>)> = vec![
            ("done", all_done()),
            (
                "pending",
                with(
                    QuickSetupState::SafeDeployed,
                    StepVerdict::NotDone("x".into()),
                ),
            ),
            (
                "could_not_observe",
                with(
                    QuickSetupState::SafeDeployed,
                    StepVerdict::Unknown {
                        why: "x".into(),
                        actor: Actor::User,
                    },
                ),
            ),
            (
                "skipped",
                with(
                    QuickSetupState::MandateSigned,
                    StepVerdict::Skipped { reason: "x".into() },
                ),
            ),
            (
                "contradicted",
                with(
                    QuickSetupState::SafeDeployed,
                    StepVerdict::Contradicted {
                        receipt_says: "a".into(),
                        chain_says: "b".into(),
                    },
                ),
            ),
            (
                "waiting",
                with(
                    QuickSetupState::OperatorReady,
                    StepVerdict::Waiting {
                        on: "x".into(),
                        actor: Actor::User,
                    },
                ),
            ),
        ];
        for (kind, verdicts) in &cases {
            let emitted = serde_json::to_value(compose(
                verdicts,
                &progress::Running::None,
                some_operator(),
                None,
                None,
                None,
            ))
            .expect("serializes");
            let mut seen = std::collections::BTreeSet::new();
            kinds(&emitted, &mut seen);
            assert!(
                seen.contains(*kind),
                "the case built for `{kind}` did not emit it — it emitted {seen:?}, so this row \
                 is checking nothing"
            );
            for k in &seen {
                assert!(
                    declared.contains(k),
                    "the composer emitted `{k}`, which the contract at {CONTRACT_HEAD} does not \
                     declare"
                );
            }
        }
    }

    /// Deriving `waiting` from `NextAction::Wait` would render an unobservable stage as
    /// `waiting`, leaving this rail with no `could_not_observe` at all.
    #[test]
    fn an_unobservable_stage_is_could_not_observe_and_never_waiting() {
        let rail = compose(
            &with(
                QuickSetupState::SafeDeployed,
                StepVerdict::Unknown {
                    why: "chain `base` has no RPC provider configured".into(),
                    actor: Actor::User,
                },
            ),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        assert!(
            matches!(
                stage(&rail, "safe_deployed").status,
                Status::CouldNotObserve { .. }
            ),
            "an unreadable stage must render could_not_observe; got {:?}",
            stage(&rail, "safe_deployed").status
        );
        assert!(
            !rail
                .stages
                .iter()
                .any(|s| matches!(s.status, Status::Waiting { .. })),
            "nothing on an unobservable rail is waiting on a person — that collapse is what the \
             eighth kind exists to prevent"
        );
        assert_eq!(rail.current_stage_id.as_deref(), Some("safe_deployed"));
    }

    /// A live marker upgrades a stage to `active` and NEVER outranks evidence.
    #[test]
    fn a_live_marker_makes_a_stage_active_but_never_outranks_a_settled_verdict() {
        let marker = |state| progress::Marker {
            state,
            chain: "base".into(),
            since_unix: 0,
            by: ProcessStamp::for_this_process(),
        };

        let rail = compose(
            &with(
                QuickSetupState::SafeDeployed,
                StepVerdict::NotDone("x".into()),
            ),
            &progress::Running::Live(marker(QuickSetupState::SafeDeployed)),
            some_operator(),
            None,
            None,
            None,
        );
        assert!(matches!(
            stage(&rail, "safe_deployed").status,
            Status::Active
        ));

        // The same marker over a settled verdict must not announce work on a finished step.
        let rail = compose(
            &all_done(),
            &progress::Running::Live(marker(QuickSetupState::SafeDeployed)),
            some_operator(),
            None,
            None,
            None,
        );
        assert!(
            matches!(stage(&rail, "safe_deployed").status, Status::Done),
            "the chain outranks any marker — progress.rs says so, and a marker that won would be \
             a claim outliving its subject"
        );

        // An abandoned marker contributes nothing: a crashed run reading as
        // work-in-progress is the defect that variant was split out to prevent.
        let rail = compose(
            &with(
                QuickSetupState::SafeDeployed,
                StepVerdict::NotDone("x".into()),
            ),
            &progress::Running::Abandoned(marker(QuickSetupState::SafeDeployed)),
            some_operator(),
            None,
            None,
            None,
        );
        assert!(
            matches!(stage(&rail, "safe_deployed").status, Status::Pending),
            "an abandoned marker rendering as active is the crashed-run-looks-alive defect"
        );
    }

    /// `verified_on_chain` is claimed for exactly the steps a chain read
    /// decided — and `proposer_set` is the exception that must not be inferred.
    #[test]
    fn provenance_names_where_the_evidence_actually_came_from() {
        let rail = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        let src = |id: &str| match &stage(&rail, id).receipt {
            Some(r) => r.source.clone(),
            None => panic!("stage `{id}` is done and must carry a receipt"),
        };

        assert_eq!(src("safe_deployed"), Provenance::VerifiedOnChain);
        assert_eq!(src("module_deployed"), Provenance::VerifiedOnChain);
        assert_eq!(src("ownership_transferred"), Provenance::VerifiedOnChain);
        assert_eq!(src("collect_inputs"), Provenance::FromDiskReceipt);
        assert_eq!(src("mandate_signed"), Provenance::FromDiskReceipt);

        match src("proposer_set") {
            Provenance::Unverified { why } => assert!(
                why.contains("transaction service") || why.contains("tx-service"),
                "the why must name the tx-service as the authority; got {why:?}"
            ),
            other => panic!(
                "proposer_set claimed {other:?} — its evidence is neither the chain nor a disk \
                 receipt, and claiming either is the adjacent-measurement failure"
            ),
        }

        // Non-vacuity: the classes are genuinely different values.
        assert_ne!(src("safe_deployed"), src("collect_inputs"));
        assert_ne!(src("safe_deployed"), src("proposer_set"));
    }

    /// An unsettled stage carries `receipt: null` as an explicit key.
    #[test]
    fn an_unsettled_stage_serializes_receipt_as_an_explicit_null() {
        let v = serde_json::to_value(compose(
            &with(
                QuickSetupState::SafeDeployed,
                StepVerdict::NotDone("x".into()),
            ),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        ))
        .expect("serializes");
        let s = v["stages"]
            .as_array()
            .expect("stages")
            .iter()
            .find(|s| s["id"] == "safe_deployed")
            .expect("the stage");
        assert!(
            s.get("receipt").is_some() && s["receipt"].is_null(),
            "`receipt` must be present and null — an absent key makes 'no evidence yet' \
             indistinguishable from 'this field does not exist'"
        );
    }

    /// The cursor rule, checked against every ratified sample's own stage list: the rule
    /// reproduces the cursor each sample declares. The samples are other rails, so this does
    /// not assert that this composer produces them.
    #[test]
    fn the_cursor_rule_reproduces_every_ratified_samples_own_cursor() {
        let s = samples();
        let cases = s["samples"].as_object().expect("samples object");
        let (mut checked, mut with_a_cursor) = (0usize, 0usize);
        for (name, case) in cases {
            let p = &case["payload"];
            // Advanced = the machine has nothing left to do here: done, or
            // deliberately skipped. Exactly `StepVerdict::may_advance`.
            let expected = p["stages"]
                .as_array()
                .expect("stages")
                .iter()
                .find(|st| {
                    !matches!(
                        st["status"]["kind"].as_str(),
                        Some("done") | Some("skipped")
                    )
                })
                .map(|st| st["id"].as_str().expect("stage id").to_string());
            let declared = p["current_stage_id"].as_str().map(str::to_string);
            assert_eq!(
                expected, declared,
                "sample `{name}`: the first stage that has not advanced is {expected:?}, but the \
                 sample declares its cursor as {declared:?}"
            );
            checked += 1;
            with_a_cursor += usize::from(declared.is_some());
        }
        assert!(
            checked >= 4 && with_a_cursor >= 3,
            "only {checked} samples ({with_a_cursor} with a cursor) — too few for this to have \
             tested the rule at more than one position"
        );
    }

    /// Completeness is the machine's answer, and a skip does not prevent it.
    #[test]
    fn a_rail_is_complete_with_a_skipped_stage_and_has_no_cursor() {
        let rail = compose(
            &with(
                QuickSetupState::MandateSigned,
                StepVerdict::Skipped {
                    reason: "a signed global mandate already covers this Safe".into(),
                },
            ),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        assert!(rail.complete, "a skip advances, so the setup is complete");
        assert_eq!(rail.current_stage_id, None);
        assert!(matches!(
            stage(&rail, "mandate_signed").status,
            Status::Skipped { .. }
        ));
        rail.validate().expect("must satisfy the contract");

        // Negative control: the same stage merely not done is neither complete nor cursorless.
        let rail = compose(
            &with(
                QuickSetupState::MandateSigned,
                StepVerdict::NotDone("x".into()),
            ),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        assert!(!rail.complete);
        assert_eq!(rail.current_stage_id.as_deref(), Some("mandate_signed"));
    }

    /// The deposit address is a completion fact, gated beside `complete`. Asserted in both
    /// directions on the same address, since either half alone passes for something other than
    /// the gate.
    #[test]
    fn the_deposit_address_is_composed_only_onto_a_complete_rail() {
        let safe: alloy::primitives::Address = "0x5afe000000000000000000000000000000005afe"
            .parse()
            .unwrap();

        // COMPLETE: stated, and checksummed like `operator`.
        let rail = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            Some(safe),
            None,
            None,
        );
        assert!(rail.complete);
        assert_eq!(
            rail.safe.as_deref(),
            Some("0x5Afe000000000000000000000000000000005afe")
        );
        rail.validate().expect("must satisfy the contract");

        // NOT COMPLETE, same address handed in: the rail must not carry it, since mid-run the
        // Safe can exist without being the user's yet.
        let rail = compose(
            &with(
                QuickSetupState::MandateSigned,
                StepVerdict::NotDone("x".into()),
            ),
            &progress::Running::None,
            some_operator(),
            Some(safe),
            None,
            None,
        );
        assert!(!rail.complete);
        assert_eq!(
            rail.safe, None,
            "an unfinished rail must not name a deposit address"
        );
        rail.validate().expect("must satisfy the contract");
    }

    /// The recorded tier and the first-swap measurement ride through unchanged, and absence
    /// stays absence rather than becoming a verdict.
    #[test]
    fn the_recorded_tier_and_the_first_swap_measurement_ride_through_unchanged() {
        use crate::onboard::driver_api::FirstSwap;
        let rail = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            Some("pro".to_string()),
            Some(FirstSwap::Unavailable {
                why: "the router returned no route for this pair right now".into(),
            }),
        );
        assert_eq!(rail.tier.as_deref(), Some("pro"));
        assert!(
            matches!(&rail.first_swap, Some(FirstSwap::Unavailable { why }) if why.contains("no route")),
            "the prober's own reason must survive verbatim: {:?}",
            rail.first_swap
        );
        rail.validate().expect("must satisfy the contract");

        let bare = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        assert_eq!(bare.tier, None);
        assert_eq!(bare.first_swap, None);
        bare.validate().expect("must satisfy the contract");
    }

    /// A step the gatherer never evaluated is reported as unobserved, never as
    /// `pending` — the could-not-observe/not-started collapse, one layer in.
    #[test]
    fn a_step_that_was_never_evaluated_is_not_reported_as_not_started() {
        let verdicts: Vec<_> = all_done()
            .into_iter()
            .filter(|(s, _)| *s != QuickSetupState::ModuleDeployed)
            .collect();
        let rail = compose(
            &verdicts,
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        match &stage(&rail, "module_deployed").status {
            Status::CouldNotObserve { actor, .. } => assert_eq!(
                *actor,
                Actor::Orbit,
                "a gatherer that skipped a step is Orbit's bug, and telling the reader to fix \
                 something they cannot see is worse than telling them nothing"
            ),
            other => panic!("a never-evaluated step reported {other:?}"),
        }
        rail.validate().expect("must satisfy the contract");
    }

    /// Authority is scoped to THIS route: the two ceremonies and nothing else.
    #[test]
    fn only_the_two_owner_ceremonies_need_a_signature_on_this_route() {
        let rail = compose(
            &all_done(),
            &progress::Running::None,
            some_operator(),
            None,
            None,
            None,
        );
        let needs: Vec<&str> = rail
            .stages
            .iter()
            .filter(|s| s.authority == Authority::NeedsOwnerSignature)
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(needs, vec!["mandate_signed", "batch_proposed"]);
    }
}
