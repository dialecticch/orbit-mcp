//! When Orbit's own reference connections could not confirm the facts, every
//! action is decided on the connection's own facts and says so; only a difference
//! refuses.
use super::*;
use crate::policy::engine::Verdict;
use crate::policy::sources::{Severity, StalenessTier};

fn draft(classification: &'static str, verdict: Verdict) -> PolicyDraft {
    PolicyDraft {
        spend_notional_raw: None,
        spend_recipient: None,
        core_order_notional_raw: None,
        verdict,
        rules_evaluated: vec!["caps.per_tx".into()],
        mandate_version: 1,
        remaining_daily_budget: None,
        staleness_tier: StalenessTier::None,
        severity: Severity::Normal,
        policy_is_primary: true,
        matrix: None,
        classification,
        declared_exit_evidenced: false,
        warnings: vec![],
        facts_unconfirmed: None,
        limit_in_words: None,
    }
}

const WHY: &str = "Orbit could not confirm what it read about your Safe for this action: none \
                   of Orbit's own reference connections could be reached";

/// What the policy already calls an exit: a repay, a withdrawal, a redeem.
#[test]
fn a_repay_is_an_exit_by_the_existing_classification() {
    use crate::instructions::direction::{Direction, declared_direction};
    for action in [
        "morpho.repay_asset.Morpho USDC/cbETH 77%",
        "yearn.redeem_vault.Yearn OG",
        "aave.withdraw_collateral.Aave",
    ] {
        assert_eq!(
            declared_direction(action),
            Some(Direction::Decrease),
            "{action}"
        );
    }
}

#[test]
fn an_exit_goes_ahead_and_is_marked_unconfirmed() {
    let mut d = draft("exit", Verdict::Allow);
    apply(&mut d, Some(WHY));
    assert!(matches!(d.verdict, Verdict::Allow));
    assert_eq!(d.facts_unconfirmed.as_deref(), Some(UNCONFIRMED_NOTE));
    assert!(d.warnings.iter().any(|w| w.contains("double-check")));
    assert!(d.rules_evaluated.iter().any(|r| r == RULE));
    // The tool result carries it.
    let v = serde_json::to_value(&d).unwrap();
    assert_eq!(v["facts_unconfirmed"], UNCONFIRMED_NOTE);
    assert_eq!(v["verdict"], "allow");
}

/// The note says what was not double-checked, that it can still be sent, and
/// when to try again for a double-check (#78).
#[test]
fn the_unconfirmed_note_says_what_to_do_next() {
    for words in [
        "weren't double-checked",
        "You can still send",
        "checks everything again",
        "try again in a few minutes",
    ] {
        assert!(UNCONFIRMED_NOTE.contains(words), "{words}");
    }
    let mut d = draft("increase", Verdict::Allow);
    apply(&mut d, Some(WHY));
    assert!(
        d.warnings
            .iter()
            .any(|w| w.starts_with(UNCONFIRMED_NOTE) && w.contains(WHY))
    );
}

/// A refused or needs-review result is still marked unconfirmed, but never
/// says it can be sent: its own `next` says what to do (#78).
#[test]
fn a_refused_or_held_result_never_says_it_can_be_sent() {
    assert!(UNCONFIRMED_NOTE.starts_with(UNCONFIRMED_FACT));
    let held = [
        Verdict::Deny {
            rule: "circuit_breaker".into(),
            explanation: "losses in the last window reached the brake".into(),
            remediation: None,
        },
        Verdict::NeedsReview {
            mode: crate::policy::mandate::ReviewMode::ExplicitApproval,
            reason: "above the review threshold".into(),
        },
    ];
    for verdict in held {
        let mut d = draft("increase", verdict);
        apply(&mut d, Some(WHY));
        assert_eq!(d.facts_unconfirmed.as_deref(), Some(UNCONFIRMED_FACT));
        assert!(d.rules_evaluated.iter().any(|r| r == RULE));
        assert!(d.warnings.iter().any(|w| w.contains(WHY)));
        let v = serde_json::to_string(&d).unwrap();
        assert!(!v.contains("still send"), "{v}");
        assert!(!v.contains("checks everything again"), "{v}");
    }
}

/// An increase, a neutral action and a swap go ahead too, marked unconfirmed.
#[test]
fn every_action_goes_ahead_on_unconfirmed_facts_and_is_marked() {
    for classification in ["increase", "neutral", "exit"] {
        let mut d = draft(classification, Verdict::Allow);
        apply(&mut d, Some(WHY));
        assert!(matches!(d.verdict, Verdict::Allow), "{classification}");
        assert_eq!(d.facts_unconfirmed.as_deref(), Some(UNCONFIRMED_NOTE));
        assert!(!UNCONFIRMED_NOTE.contains("exit"));
    }
}

/// The action's own other refusals stand, unchanged.
#[test]
fn an_actions_own_other_refusals_stand() {
    let other = Verdict::Deny {
        rule: "circuit_breaker".into(),
        explanation: "losses in the last window reached the brake".into(),
        remediation: None,
    };
    let mut d = draft("increase", other);
    apply(&mut d, Some(WHY));
    let Verdict::Deny {
        rule, explanation, ..
    } = &d.verdict
    else {
        panic!()
    };
    assert_eq!(rule, "circuit_breaker");
    assert_eq!(explanation, "losses in the last window reached the brake");
    assert!(d.rules_evaluated.iter().any(|r| r == "caps.per_tx"));
}

#[test]
fn confirmed_facts_change_nothing() {
    let mut d = draft("increase", Verdict::Allow);
    apply(&mut d, None);
    assert!(matches!(d.verdict, Verdict::Allow));
    assert!(d.facts_unconfirmed.is_none());
    assert!(
        serde_json::to_value(&d)
            .unwrap()
            .get("facts_unconfirmed")
            .is_none()
    );
}

/// A difference refuses an exit too.
#[test]
fn a_difference_refuses_everything() {
    let refused = confirmed_or_unconfirmed(Err(FactsRefusal::Refused(
        "the price of x differs from Orbit's reference connection".into(),
    )));
    let Err(Error::PolicyDenied { rule, .. }) = refused else {
        panic!("a difference must refuse before any classification");
    };
    assert_eq!(rule, MISMATCH_RULE);
    let unavailable = confirmed_or_unconfirmed(Err(FactsRefusal::Unavailable {
        why: WHY.into(),
        configured: Box::default(),
    }))
    .unwrap();
    assert_eq!(unavailable.1.as_deref(), Some(WHY));
}

#[test]
fn readiness_and_words_name_the_network_not_the_limits() {
    use crate::writes::in_words::{Gate, gate};
    let unavailable = serde_json::json!({"verdict": "deny", "rule": RULE});
    let (ready, next) = super::super::readiness(true, Some(&unavailable), None);
    assert!(!ready);
    assert_eq!(next, UNAVAILABLE_NEXT);
    assert_eq!(gate(true, Some(false), Some(&next)), Gate::NetworkUnchecked);
    let mismatch = serde_json::json!({"verdict": "deny", "rule": MISMATCH_RULE});
    let (_, next) = super::super::readiness(true, Some(&mismatch), None);
    assert_eq!(gate(true, Some(false), Some(&next)), Gate::NetworkMismatch);
    let limits = serde_json::json!({"verdict": "deny", "rule": "caps.per_tx"});
    let (_, next) = super::super::readiness(true, Some(&limits), None);
    assert_eq!(gate(true, Some(false), Some(&next)), Gate::LimitsDeny);
    for words in [UNAVAILABLE_NEXT, MISMATCH_NEXT, UNCONFIRMED_NOTE, REMEDY] {
        assert!(!words.contains("your limits"), "{words}");
    }
    assert!(!UNAVAILABLE_NEXT.contains("connection from"));
    // An outage never blames the user's connection (#149).
    assert!(UNAVAILABLE_NEXT.contains("couldn't reach this network"));
    assert!(!UNAVAILABLE_NEXT.contains("your network connection"));
}

/// A simulation whose own mode read failed is an outage, not a difference.
#[test]
fn an_unknown_simulated_mode_is_not_a_difference() {
    let Err(Error::PolicyDenied { rule, .. }) =
        mode_agrees(&VerifiedFacts::default(), Address::ZERO, "UNKNOWN")
    else {
        panic!()
    };
    assert_eq!(rule, RULE);
    let Err(Error::PolicyDenied { rule, .. }) =
        mode_agrees(&VerifiedFacts::default(), Address::ZERO, "OPEN")
    else {
        panic!()
    };
    assert_eq!(rule, MISMATCH_RULE);
}

/// The live send path is held back only by a pause (a divergence), never by a
/// check that is missing or old.
#[test]
fn only_a_pause_holds_back_a_send_never_a_missing_or_old_check() {
    use crate::onboard::reference_rpc::{SpotOutcome, record_outcome, refuse_if_paused_among};
    let dir = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(0x5a);
    // Never checked: goes ahead.
    assert!(refuse_if_paused_among(dir.path(), "base", None).is_ok());
    // Checked once (long ago does not matter).
    record_outcome(dir.path(), "base", safe, &SpotOutcome::Agreed);
    assert!(refuse_if_paused_among(dir.path(), "base", None).is_ok());
    // A divergence refuses everything.
    record_outcome(dir.path(), "base", safe, &SpotOutcome::Diverged("x".into()));
    assert!(matches!(
        refuse_if_paused_among(dir.path(), "base", None),
        Err(crate::Error::NetworkPaused { .. })
    ));
    // Another network is not paused.
    assert!(refuse_if_paused_among(dir.path(), "hyperevm", None).is_ok());
}

/// A HyperCore order whose reads no reference confirmed is marked in the result
/// and the audit row like the main facts path: `facts_unconfirmed` with the same
/// words.
#[test]
fn a_hypercore_order_without_confirmed_reads_is_marked_like_any_action() {
    let mut d = draft("increase", Verdict::Allow);
    apply(&mut d, Some(super::super::CORE_UNCONFIRMED));
    assert!(matches!(d.verdict, Verdict::Allow));
    assert_eq!(d.facts_unconfirmed.as_deref(), Some(UNCONFIRMED_NOTE));
    assert!(d.warnings.iter().any(|w| w.contains("HyperCore reads")));
    // The gather sets it, and the audit row and the ledger record carry the field.
    const SRC: &str = include_str!("mod.rs");
    let at = SRC.find("let (core, core_noted) =").expect("core mark");
    let tail = &SRC[at..at + 2000];
    assert!(tail.contains("facts_unconfirmed = Some(CORE_UNCONFIRMED.to_string())"));
    assert!(SRC.contains("a.insert(\"facts_unconfirmed\".into(), note.clone().into());"));
}

/// A reading that didn't come back (the margin token's decimals on HyperEVM)
/// refuses as "couldn't check right now, try again", retryable, never as a
/// limits refusal.
#[test]
fn a_missed_reading_is_retryable_and_never_the_limits() {
    let rule = "core_quote.quote_unpriced";
    assert!(is_read_miss_rule(rule));
    assert!(is_read_miss_rule("core_quote.unreadable"));
    assert!(!is_read_miss_rule("core_quote.quote_invalid"));
    assert!(!is_read_miss_rule("cadence.hourly"));
    let policy = serde_json::json!({"verdict": "deny", "rule": rule});
    let (ready, next) = crate::pipeline::readiness(true, Some(&policy), None);
    assert!(!ready);
    assert_eq!(next, READ_MISS_NEXT);
    let gate = crate::writes::in_words::gate(true, Some(false), Some(&next));
    assert_eq!(gate, crate::writes::in_words::Gate::ReadMissed);

    let gap = crate::pipeline::core_perp::ExposureGap::new(
        crate::pipeline::core_perp::Gap::QuoteUnpriced,
        "the connection Orbit uses for this network did not give a usable answer for the margin token's decimals",
    );
    let err = crate::pipeline::core_perp::quote_refusal(&gap, "US dollars");
    let data = crate::tools::write_tools::map_exec_error_payload(err)
        .data
        .unwrap();
    assert_eq!(data["code"], "check_unavailable");
    assert_eq!(data["retry"], true);
    assert_eq!(data["next"], READ_MISS_NEXT);
}
