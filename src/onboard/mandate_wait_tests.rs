//! The mandate step's owner wait and the proposal list.

/// Only a proposal list that was read and holds none changes the owner wait; a pending proposal, an
/// unread list, or any other step keeps its verdict.
#[test]
fn the_mandate_waits_on_an_owner_only_while_a_proposal_exists() {
    use super::{Actor, QuickSetupState, StepVerdict, mandate_wait_without_proposal};
    let waiting = || StepVerdict::Waiting {
        on: super::owner_ceremony_instruction(QuickSetupState::MandateSigned),
        actor: Actor::User,
    };
    let rail = || {
        vec![
            (QuickSetupState::MandateSigned, waiting()),
            (
                QuickSetupState::BatchProposed,
                StepVerdict::Waiting {
                    on: "approve".into(),
                    actor: Actor::User,
                },
            ),
        ]
    };
    let mut none = rail();
    mandate_wait_without_proposal(&mut none, Some(false), None);
    assert_eq!(
        none[0].1,
        StepVerdict::NotDone(super::MANDATE_NOT_DRAFTED.to_string())
    );
    assert!(matches!(none[1].1, StepVerdict::Waiting { .. }));
    for pending in [Some(true), None] {
        let mut kept = rail();
        mandate_wait_without_proposal(&mut kept, pending, Some("limits".into()));
        assert_eq!(kept, rail(), "{pending:?}");
    }

    // No proposal and the run cannot draft one (the limits were never answered): the owner is the
    // one to act, so the step keeps waiting on them, with the limits instruction.
    let mut unanswered = rail();
    mandate_wait_without_proposal(&mut unanswered, Some(false), Some("set limits".into()));
    assert_eq!(
        unanswered[0].1,
        StepVerdict::Waiting {
            on: "set limits".into(),
            actor: Actor::User,
        }
    );
    assert!(matches!(unanswered[1].1, StepVerdict::Waiting { .. }));
}
