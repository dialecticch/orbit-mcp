//! A G1 document with `no_review`. Policy never queues a review, while the hard
//! caps, the loss brake and the staleness rules still refuse. The default review
//! mode stays `veto_window`.

use super::*;
use crate::policy::global::{parse_global, validate_global};
use crate::policy::mandate::ReviewMode;

const NO_REVIEW_DOC: &str = r#"
[mandate]
schema = "g1"
version = 3
safes = ["m"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 12

[global.caps]
per_tx = "500"
daily_deployment = "2000"

[global.review]
mode = "no_review"

[global.scope]
allow_debt_positions = false
"#;

fn projected() -> Mandate {
    let g = parse_global(NO_REVIEW_DOC).expect("parses");
    validate_global(&g).expect("a no_review document needs no thresholds");
    assert_eq!(g.global.review.as_ref().unwrap().mode, ReviewMode::None);
    crate::policy::g1_runtime::project_for_action(&g, "mainnet", "m")
}

fn tripped() -> Counters {
    let mut c = zero_counters();
    c.breaker = Some(crate::policy::bleed::BleedState::Tripped {
        evidence: crate::policy::bleed::TripEvidence {
            reason: "loss window".into(),
            trigger: "strikes".into(),
            window_s: 600,
            actions: vec![],
            total_window_loss_raw: "300".into(),
        },
    });
    c
}

#[test]
fn no_review_never_queues_a_review() {
    let m = projected();
    let h = f(100);
    // Single actions up to the cap, and a 24h total right up to the daily
    // cap: every one is allowed outright, none waits for a person.
    for amount in [1u64, 250, 499, 500] {
        let r = evaluate(
            &m,
            &facts(&h, Some(amount)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Allow),
            "{amount}: {:?}",
            r.verdict
        );
    }
    let mut busy = zero_counters();
    busy.spent_24h_raw = U256::from(1_500u64) * U256::from(1_000_000u64);
    let r = evaluate(
        &m,
        &facts(&h, Some(400)),
        &busy,
        StalenessTier::None,
        Severity::Normal,
        "OPEN",
    );
    assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
    assert!(
        !r.rules_evaluated.iter().any(|x| x.starts_with("review.")),
        "no review rule is even evaluated: {:?}",
        r.rules_evaluated
    );
}

#[test]
fn no_review_still_refuses_at_the_caps_the_brake_and_on_stale_data() {
    let m = projected();
    let h = f(100);
    let run = |amount: u64, counters: &Counters, tier: StalenessTier| {
        evaluate(
            &m,
            &facts(&h, Some(amount)),
            counters,
            tier,
            Severity::Normal,
            "OPEN",
        )
    };
    assert_eq!(
        verdict_rule(&run(501, &zero_counters(), StalenessTier::None)),
        Some("caps.per_tx")
    );
    let mut spent = zero_counters();
    spent.spent_24h_raw = U256::from(1_900u64) * U256::from(1_000_000u64);
    assert!(
        matches!(
            run(200, &spent, StalenessTier::None).verdict,
            Verdict::Deny { .. }
        ),
        "the daily cap still refuses"
    );
    assert_eq!(
        verdict_rule(&run(100, &tripped(), StalenessTier::None)),
        Some("circuit_breaker")
    );
    assert!(
        matches!(
            run(100, &zero_counters(), StalenessTier::L2).verdict,
            Verdict::Deny { .. }
        ),
        "stale data still holds increases"
    );
}

#[test]
fn no_review_validation_still_refuses_incoherent_documents() {
    // A threshold left behind would read as if something waited.
    let leftover = NO_REVIEW_DOC.replace(
        "mode = \"no_review\"",
        "mode = \"no_review\"\nabove_per_tx = \"100\"",
    );
    let err = validate_global(&parse_global(&leftover).unwrap())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("above_per_tx") && err.contains("no_review"),
        "{err}"
    );
    // The caps are still checked.
    let bad_exit = format!("{NO_REVIEW_DOC}\n").replace(
        "daily_deployment = \"2000\"",
        "daily_deployment = \"2000\"\nexit_capacity_pct = 0",
    );
    assert!(validate_global(&parse_global(&bad_exit).unwrap()).is_err());
    let bad_staleness =
        format!("{NO_REVIEW_DOC}\n[global.staleness]\nl1_after_s = 600\nl2_after_s = 300\n");
    assert!(validate_global(&parse_global(&bad_staleness).unwrap()).is_err());
    // And the other modes still need their thresholds.
    let veto = NO_REVIEW_DOC.replace("mode = \"no_review\"", "mode = \"veto_window\"");
    let err = validate_global(&parse_global(&veto).unwrap())
        .unwrap_err()
        .to_string();
    assert!(err.contains("above_per_tx"), "{err}");
}

#[test]
fn the_default_review_mode_stays_veto_window() {
    use crate::policy::profile::{Intent, Profile, RiskTier, answers};
    // The served default preset reviews with a veto window, and a profile
    // that says nothing about review never derives no_review.
    let profile = |no_review| Profile {
        intent: Intent::Yield,
        assets: vec![],
        intended_deposit: "1000".into(),
        risk: RiskTier::Balanced,
        allow_debt: Some(false),
        no_review,
    };
    let silent: Profile = serde_json::from_value(
        serde_json::json!({"intent":"yield","intended_deposit":"1000",
            "risk":"balanced","allow_debt":false}),
    )
    .unwrap();
    assert!(!silent.no_review);
    let a = answers(&silent, &["m".into()]).unwrap();
    assert_eq!(a["global.review.mode"], "veto_window");
    for tier in [RiskTier::Cautious, RiskTier::Balanced, RiskTier::Active] {
        let mut p = profile(false);
        p.risk = tier;
        assert_ne!(
            answers(&p, &["m".into()]).unwrap()["global.review.mode"],
            "no_review",
            "{tier:?}: no preset is no review"
        );
    }
    let chosen = answers(&profile(true), &["m".into()]).unwrap();
    assert_eq!(chosen["global.review.mode"], "no_review");
    // `none` — the "not set" answer — is never read as no review.
    let mut typed = a.clone();
    typed.insert("global.review.mode".into(), "none".into());
    assert!(crate::policy::g1_interview::global_from_answers(&["m".into()], &typed, 0).is_err());
}

/// Moving a preset document to no review shows one review row (the mode) and
/// nothing that reads as a window or an amount still applying.
#[test]
fn a_change_to_no_review_lists_only_the_mode_and_never_a_tightening() {
    use crate::policy::global::diff_global;
    use crate::policy::profile::{Profile, RiskTier, derive};
    let preset = |risk, no_review| {
        derive(
            &Profile {
                intent: crate::policy::profile::Intent::Yield,
                assets: vec![],
                intended_deposit: "1000".into(),
                risk,
                allow_debt: Some(false),
                no_review,
            },
            vec!["m".into()],
            1,
        )
        .unwrap()
    };
    for risk in [RiskTier::Cautious, RiskTier::Balanced, RiskTier::Active] {
        let before = preset(risk, false);
        let mut after = preset(risk, true);
        after.mandate.version = before.mandate.version + 1;
        let diff = diff_global(Some(&before), &after);
        let review: Vec<_> = diff
            .changes
            .iter()
            .filter(|c| c.field.starts_with("review."))
            .collect();
        assert_eq!(review.len(), 1, "{risk:?}: {review:?}");
        assert_eq!(review[0].field, "review.mode");
        assert!(review[0].loosening && review[0].to == "no_review");
        assert!(
            !diff.tightenings.iter().any(|t| t.starts_with("review.")),
            "{risk:?}: {:?}",
            diff.tightenings
        );
    }
    // A first document with no review lists no review settings either.
    let first = diff_global(None, &preset(RiskTier::Balanced, true));
    let review: Vec<_> = first
        .changes
        .iter()
        .filter(|c| c.field.starts_with("review."))
        .map(|c| c.field.as_str())
        .collect();
    assert_eq!(review, ["review.mode"]);
}

/// Under no review, a value given for a review setting is refused, not dropped.
#[test]
fn no_review_refuses_a_review_setting_instead_of_dropping_it() {
    use crate::policy::g1_interview::global_from_answers;
    use crate::policy::profile::{Intent, Profile, RiskTier, answers};
    let p = Profile {
        intent: Intent::Yield,
        assets: vec![],
        intended_deposit: "1000".into(),
        risk: RiskTier::Balanced,
        allow_debt: Some(false),
        no_review: true,
    };
    let safes = ["m".to_string()];
    let ok = answers(&p, &safes).unwrap();
    global_from_answers(&safes, &ok, 0).expect("all other review answers are none");
    for k in [
        "global.review.above_per_tx",
        "global.review.window_s",
        "global.review.expiry_multiplier",
    ] {
        let mut a = ok.clone();
        a.insert(k.into(), "100".into());
        let err = global_from_answers(&safes, &a, 0).unwrap_err().to_string();
        assert!(err.contains(k) && err.contains("no_review"), "{err}");
    }
}
