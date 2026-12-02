//! Acceptance cases for the perp leverage cap.
use super::global::{
    NO_PERPS, parse_global, perp_consequence_line, perp_leverage_cap, validate_global,
};
use super::global_eval::{GlobalFacts, NavBasis, PERP_RULE, PerpFacts, perp_leverage};
use alloy::primitives::U256;

const V6: &str = include_str!("g1-v6-baseline.redacted.toml");
fn v6_with(extra: &str) -> String {
    V6.replacen(
        "exit_capacity_pct = 20\n",
        &format!("exit_capacity_pct = 20\n{extra}"),
        1,
    )
}
fn facts<'a>(perp: Option<Result<PerpFacts, String>>) -> GlobalFacts<'a> {
    GlobalFacts {
        global_nav: None,
        basis: NavBasis::Conservative,
        deployments: &[],
        chain: "hyperevm",
        chain_nav: None,
        protocol: None,
        position_id: None,
        is_debt_position: false,
        position_after: None,
        is_increase: true,
        is_core_order: true,
        core_spot: false,
        perp,
    }
}
fn ok_facts(isolated: bool) -> Option<Result<PerpFacts, String>> {
    Some(Ok(PerpFacts {
        gross_after: U256::from(1_000_000u64),
        equity: 1_000_000,
        block: 100,
        isolated,
        isolation_requested_at: 0,
        per_dex: vec![],
    }))
}

/// "none" is ambiguous on this row and refused everywhere; "no perps" is the sentinel.
#[test]
fn none_is_refused_as_ambiguous_and_no_perps_is_the_distinct_sentinel() {
    let err = perp_leverage_cap("none").unwrap_err();
    assert!(
        err.contains("ambiguous") && err.contains("no perps") && err.contains("no cap"),
        "{err}"
    );
    assert!(perp_leverage_cap("NONE").is_err());
    assert!(perp_leverage_cap(NO_PERPS).unwrap().is_none());
    assert!(perp_leverage_cap("No Perps").unwrap().is_none());
    assert!(
        perp_leverage_cap("no cap").is_err(),
        "\"no cap\" is an interview convenience, not a mandate value"
    );
    let signed_none = v6_with("max_perp_leverage = \"none\"\n");
    let err = validate_global(&parse_global(&signed_none).unwrap())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("global.caps.max_perp_leverage") && err.contains("ambiguous"),
        "{err}"
    );
    assert!(
        validate_global(&parse_global(&v6_with("max_perp_leverage = \"no perps\"\n")).unwrap())
            .is_ok()
    );
}

/// "no perps" disallows increases with its own rule token; exits and lending untouched.
#[test]
fn no_perps_disallows_with_the_disallowed_token() {
    let m = parse_global(&v6_with("max_perp_leverage = \"no perps\"\n")).unwrap();
    let d = perp_leverage(&m, &facts(ok_facts(false))).expect("denied");
    assert_eq!(d.rule, format!("{PERP_RULE}.disallowed"));
    assert!(
        d.explanation.contains("don't allow perp positions"),
        "{}",
        d.explanation
    );
    let mut exit = facts(ok_facts(false));
    exit.is_increase = false;
    assert!(perp_leverage(&m, &exit).is_none());
    let mut lending = facts(None);
    lending.is_core_order = false;
    assert!(perp_leverage(&m, &lending).is_none());
}

/// Removing the cap in a later proposal shows a consequence line; keeping it shows none.
#[test]
fn removing_the_cap_shows_a_consequence_line() {
    let with_cap = parse_global(&v6_with("max_perp_leverage = \"3.00\"\n")).unwrap();
    let without = parse_global(V6).unwrap();
    let line = perp_consequence_line(Some(&with_cap), &without).expect("removal has a line");
    assert!(
        line.contains("removes the perpetuals leverage limit"),
        "{line}"
    );
    assert!(perp_consequence_line(Some(&with_cap), &with_cap).is_none());
    let disallow = parse_global(&v6_with("max_perp_leverage = \"no perps\"\n")).unwrap();
    assert!(
        perp_consequence_line(Some(&without), &disallow).is_some(),
        "adding a disallow is a change the owner reads"
    );
}

/// An isolated position anywhere on the account refuses the mode; the rule reads the
/// account-wide flag, so a non-ordered isolated market refuses exactly like the ordered one.
#[test]
fn isolated_anywhere_refuses_mode_and_unverifiable_isolation_refuses_unverifiable() {
    let m = parse_global(&v6_with("max_perp_leverage = \"3.00\"\n")).unwrap();
    assert_eq!(
        perp_leverage(&m, &facts(ok_facts(true))).unwrap().rule,
        format!("{PERP_RULE}.mode_unsupported")
    );
    assert!(perp_leverage(&m, &facts(ok_facts(false))).is_none());
    let d = perp_leverage(
        &m,
        &facts(Some(Err(
            "isolation mode unverifiable: Core positions unavailable for the isolation check"
                .into(),
        ))),
    )
    .unwrap();
    assert_eq!(d.rule, format!("{PERP_RULE}.unverifiable"));
    // The measured reason goes to the log, never to the user.
    assert!(!d.explanation.contains("isolation mode unverifiable"));
    let d = perp_leverage(
        &m,
        &facts(Some(Err(
            "resting-order read is not fresh against the pinned block".into(),
        ))),
    )
    .unwrap();
    assert_eq!(d.rule, format!("{PERP_RULE}.unverifiable"));
    assert!(!d.explanation.contains("not fresh"));
}
