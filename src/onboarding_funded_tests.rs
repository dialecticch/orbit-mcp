//! A `funded` stage whose facts could not be read says "couldn't check" and asks nobody to
//! fund anything.
use super::*;

/// Every stage satisfied: a finished Safe.
pub(crate) fn all_done() -> StageFacts {
    super::tests::facts_through(Stage::Funded)
}

fn funded_of(st: &OnboardingStatus) -> &StageReport {
    st.stages.iter().find(|s| s.stage == Stage::Funded).unwrap()
}

#[test]
fn a_finished_safe_has_no_current_stage() {
    let st = status("hyperevm-safe", &all_done());
    assert_eq!(st.current, None);
    assert_eq!(funded_of(&st).state, StageState::Done);
}

/// Each unreadable fact of the stage: plain "couldn't check", no request to
/// deposit or to send gas, in the stage and in the summary.
#[test]
fn an_unreadable_funding_fact_asks_for_nothing() {
    let cases: [(&str, fn(&mut StageFacts)); 3] = [
        ("the Safe's balance", |f| {
            f.funded = Tri::unknown("This is a saved reading from 26 Oct 2026, 15:50 UTC.")
        }),
        ("the latest portfolio reading", |f| {
            f.portfolio_agrees = Tri::unknown("the portfolio snapshot is 9743s old")
        }),
        ("the operator's gas balance", |f| {
            f.operator_gas = crate::setup::GasSufficiency::unknown("operator balance: timeout")
        }),
    ];
    for (name, break_it) in cases {
        let mut f = all_done();
        break_it(&mut f);
        let st = status("hyperevm-safe", &f);
        let funded = funded_of(&st);
        assert_eq!(funded.state, StageState::Unknown, "{name}");
        assert_eq!(st.current, Some(Stage::Funded), "{name}");
        assert_eq!(funded.next_action, FUNDED_UNCHECKED_NEXT, "{name}");
        let why = funded.blocking_reason.as_deref().unwrap();
        assert!(why.starts_with(&format!("couldn't check {name}")), "{why}");
        assert!(
            st.summary.starts_with("couldn't check: funded"),
            "{}",
            st.summary
        );
        for text in [&funded.next_action, why, &st.summary] {
            let lower = text.to_lowercase();
            for asked in ["deposit", "fund the safe", "send gas", "top up"] {
                assert!(!lower.contains(asked), "{name}: {text}");
            }
        }
    }
}

/// A known shortfall still says what to fund: only the unread case changed.
#[test]
fn a_known_empty_safe_is_still_asked_to_fund() {
    let mut f = all_done();
    f.funded = Tri::Known(false);
    let st = status("hyperevm-safe", &f);
    let funded = funded_of(&st);
    assert_eq!(funded.state, StageState::Active);
    assert!(funded.next_action.starts_with("deposit into the Safe"));
    assert!(st.summary.starts_with("next: funded"), "{}", st.summary);
}

/// Any stage that could not be read says so in `next_action` as
/// well as in the summary; its own step is kept as how to look into it.
#[test]
fn any_unread_stage_agrees_with_the_summary() {
    let mut f = all_done();
    f.identity_verified = Tri::unknown("getCode timed out");
    let st = status("base-safe", &f);
    assert_eq!(st.current, Some(Stage::IdentityOk));
    assert!(
        st.summary.starts_with("couldn't check: identity_ok"),
        "{}",
        st.summary
    );
    let identity = st
        .stages
        .iter()
        .find(|s| s.stage == Stage::IdentityOk)
        .unwrap();
    assert_eq!(identity.state, StageState::Unknown);
    assert!(
        identity.next_action.starts_with(UNCHECKED_NEXT),
        "{}",
        identity.next_action
    );
    assert!(
        identity.next_action.contains("To look into it:"),
        "{}",
        identity.next_action
    );
}
