//! Adversarial cases for the typed perp leverage cap against the redacted v6
//! baseline. Basis: precompile USD fields are 6-decimal USDC.
#![allow(clippy::doc_lazy_continuation)]
use super::global::{
    GlobalMandate, parse_global, perp_consequence_line, perp_leverage_cap, validate_global,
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
fn facts<'a>(
    is_increase: bool,
    is_core_order: bool,
    perp: Option<Result<PerpFacts, String>>,
) -> GlobalFacts<'a> {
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
        is_increase,
        is_core_order,
        core_spot: false,
        perp,
    }
}
fn perp(gross_usdc: u64, equity_usdc: i128, isolated: bool) -> PerpFacts {
    PerpFacts {
        gross_after: U256::from(gross_usdc) * U256::from(1_000_000u64),
        equity: equity_usdc * 1_000_000,
        block: 100,
        isolated,
        isolation_requested_at: 0,
        per_dex: vec![],
    }
}
fn mandate(extra: &str) -> GlobalMandate {
    parse_global(&v6_with(extra)).unwrap()
}

/// 1. The v6 baseline carries no lending and no perp cap; no perp rule runs.
#[test]
fn v6_baseline_has_no_caps_and_no_perp_rule_runs() {
    let m = parse_global(V6).unwrap();
    assert!(m.global.caps.max_group_leverage.is_none());
    assert!(m.global.caps.max_perp_leverage.is_none());
    assert_eq!(m.mandate.version, 6);
    assert!(
        perp_leverage(&m, &facts(true, true, Some(Ok(perp(15840, 1, false))))).is_none(),
        "cap absent: no perp gate, even at 15840x"
    );
}

/// 2. Interview and activation: below 1.00 refused naming the field; "no perps" disallows
/// perps; "none" is refused as ambiguous; "no cap" is not a mandate value.
#[test]
fn cap_values_below_one_refused_and_none_means_disallowed() {
    for bad in ["0.99", "0", "-1", "abc", "1.005", "no cap"] {
        assert!(perp_leverage_cap(bad).is_err(), "{bad}");
    }
    assert!(
        perp_leverage_cap("0.99")
            .unwrap_err()
            .contains("below 1.00")
    );
    for ok in ["1.00", "1", "3", "2.50", " 3 "] {
        assert!(perp_leverage_cap(ok).unwrap().is_some(), "{ok}");
    }
    assert!(perp_leverage_cap("no perps").unwrap().is_none());
    assert!(perp_leverage_cap("NO PERPS").unwrap().is_none());
    assert!(perp_leverage_cap("none").unwrap_err().contains("ambiguous"));
    let err = validate_global(&mandate("max_perp_leverage = \"0.99\"\n"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("global.caps.max_perp_leverage") && err.contains("below 1.00"),
        "{err}"
    );
    assert!(validate_global(&mandate("max_perp_leverage = \"none\"\n")).is_err());
    assert!(validate_global(&mandate("max_perp_leverage = \"no perps\"\n")).is_ok());
    assert!(validate_global(&mandate("max_perp_leverage = \"3.00\"\n")).is_ok());
    assert_eq!(
        mandate("max_perp_leverage = \"2.50\"\n")
            .global
            .caps
            .max_perp_leverage
            .as_deref(),
        Some("2.50"),
        "stored verbatim"
    );
}

/// 3. "no perps" refuses every risk-increasing Core order, never exits, never lending.
#[test]
fn none_disallows_perp_increases_and_only_those() {
    let m = mandate("max_perp_leverage = \"no perps\"\n");
    let d = perp_leverage(&m, &facts(true, true, Some(Ok(perp(1, 100, false))))).expect("denied");
    assert_eq!(d.rule, format!("{PERP_RULE}.disallowed"));
    assert!(
        d.explanation.contains("don't allow perp positions"),
        "{}",
        d.explanation
    );
    assert!(
        perp_leverage(&m, &facts(false, true, Some(Ok(perp(1, 100, false))))).is_none(),
        "exit exempt"
    );
    assert!(
        perp_leverage(&m, &facts(true, false, None)).is_none(),
        "lending increase never runs the perp rule"
    );
    assert!(
        m.global.caps.max_group_leverage.is_none(),
        "lending row stays none"
    );
}

/// 4. Refusals before any ratio: unverifiable (missing or errored), equity ≤ 0.
/// An isolated position is not one of them: it is judged by the ratio (#158).
#[test]
fn unverifiable_and_nonpositive_equity_refuse_before_any_ratio_isolated_is_measured() {
    let m = mandate("max_perp_leverage = \"3.00\"\n");
    let d = perp_leverage(&m, &facts(true, true, None)).unwrap();
    assert_eq!(d.rule, format!("{PERP_RULE}.unverifiable"));
    let d = perp_leverage(
        &m,
        &facts(
            true,
            true,
            Some(Err("margin and account reads disagree by block".into())),
        ),
    )
    .unwrap();
    assert_eq!(d.rule, format!("{PERP_RULE}.unverifiable"));
    // The measured reason goes to the log, never to the user.
    assert!(!d.explanation.contains("disagree by block"));
    assert!(perp_leverage(&m, &facts(true, true, Some(Ok(perp(1, 100, true))))).is_none());
    let d = perp_leverage(&m, &facts(true, true, Some(Ok(perp(301, 100, true))))).unwrap();
    assert_eq!(d.rule, PERP_RULE);
    for equity in [0i128, -1, i128::MIN / 1_000_000] {
        let d = perp_leverage(&m, &facts(true, true, Some(Ok(perp(1, equity, false))))).unwrap();
        assert_eq!(
            d.rule,
            format!("{PERP_RULE}.equity_non_positive"),
            "{equity}"
        );
        assert!(
            !d.explanation.contains('x'),
            "no ratio is printed: {}",
            d.explanation
        );
    }
}

/// 5. The ratio at the 6-decimal basis: 15840 gross over 1.00 equity is 15840x.
#[test]
fn ratio_uses_six_decimal_usdc_and_denies_only_above_the_cap() {
    let m3 = mandate("max_perp_leverage = \"3.00\"\n");
    let d = perp_leverage(&m3, &facts(true, true, Some(Ok(perp(15840, 1, false)))))
        .expect("15840x over 3.00 is denied");
    assert_eq!(d.rule, PERP_RULE);
    assert!(
        perp_leverage(&m3, &facts(true, true, Some(Ok(perp(3, 1, false))))).is_none(),
        "exactly 3.00x passes"
    );
    assert!(
        perp_leverage(
            &m3,
            &facts(true, true, Some(Ok(perp(3_000_001, 1_000_000, false))))
        )
        .is_some(),
        "3.000001x is above 3.00"
    );
    // At the 6dp basis 1.00 USDC is not misread as 0.01, so a 1x order is not denied.
    assert!(perp_leverage(&m3, &facts(true, true, Some(Ok(perp(1, 1, false))))).is_none());
    // Exits are never gated even far above the cap.
    assert!(perp_leverage(&m3, &facts(false, true, Some(Ok(perp(15840, 1, false))))).is_none());
}

/// 7. The one-line consequence for a v7 that adds the cap against v6.
#[test]
fn consequence_line_names_the_added_perp_cap_and_untouched_lending_state() {
    let active = parse_global(V6).unwrap();
    let proposed = mandate("max_perp_leverage = \"3.00\"\n");
    let line =
        perp_consequence_line(Some(&active), &proposed).expect("added cap has a consequence line");
    assert!(
        line.contains("no leverage cap")
            && line.contains("no concentration cap")
            && line.contains("3.00"),
        "{line}"
    );
    assert!(
        perp_consequence_line(Some(&proposed), &proposed).is_none(),
        "unchanged cap has no line"
    );
    assert!(perp_consequence_line(Some(&active), &active).is_none());
}
