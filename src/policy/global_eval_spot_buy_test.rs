//! A `buy_spot` order is judged with the Safe's Core spot counted, for that
//! order only. Its HYPE holding after the purchase is the position; it is
//! unleveraged, so the perp leverage limit is not its rule. A cap refusal
//! names the cap, in plain words.
use super::*;
use crate::portfolio::Signed;

fn mandate(caps: &str) -> GlobalMandate {
    crate::policy::global::parse_global(&format!(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"1000\"\ndaily_deployment = \"5000\"\n{caps}\
         [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"200\"\n"
    ))
    .expect("test mandate parses")
}

/// Whole units at the 18-decimal global basis.
fn units(n: u64) -> U256 {
    U256::from(n) * U256::from(10u64).pow(U256::from(18u64))
}

/// A spot buy whose HYPE holding after the order is `after` of a total `nav`
/// (Hyperliquid spot included), as the pipeline builds it from the order's
/// Core spot read.
fn spot_buy<'a>(deployments: &'a [ExposureGroup], nav: u64, after: u64) -> GlobalFacts<'a> {
    GlobalFacts {
        global_nav: Some(Signed::credit(units(nav))),
        basis: NavBasis::Conservative,
        deployments,
        chain: "hyperevm",
        chain_nav: None,
        protocol: Some("hyperliquid"),
        position_id: Some("1105"),
        is_debt_position: false,
        position_after: GlobalScaled::from_units(units(after), 18),
        is_increase: true,
        is_core_order: true,
        core_spot: true,
        perp: None,
    }
}

fn group(net: u64) -> Vec<ExposureGroup> {
    let amount = crate::portfolio::humanize_u256(units(net), GLOBAL_SCALE);
    vec![ExposureGroup {
        protocol: "hyperliquid".into(),
        chain: "hyperevm".into(),
        gross_credit: amount.clone(),
        gross_debt: crate::portfolio::humanize_u256(U256::ZERO, GLOBAL_SCALE),
        net: amount.clone(),
        net_floored: amount,
        leverage: None,
        members: 1,
        unvalued_members: vec![],
    }]
}

#[test]
fn a_spot_buy_within_a_fifty_percent_position_cap_is_allowed() {
    let m = mandate("max_position_concentration_pct = 50\n");
    let g = group(40);
    let (denial, rules) = evaluate_global(&m, &spot_buy(&g, 100, 40));
    assert_eq!(denial, None, "{rules:?}");
    assert!(rules.iter().any(|r| r == "global.caps.concentration"));
}

#[test]
fn a_spot_buy_over_the_cap_is_refused_naming_the_cap() {
    let m = mandate("max_position_concentration_pct = 50\n");
    let g = group(60);
    let (denial, _) = evaluate_global(&m, &spot_buy(&g, 100, 60));
    let d = denial.expect("60% must breach a 50% cap");
    assert_eq!(d.rule, "global.caps.concentration");
    let s = &d.explanation;
    assert!(s.contains("position concentration limit is 50%"), "{s}");
    assert!(s.contains("HYPE") && s.contains("60%"), "{s}");
    for wrong in ["margin", "couldn't read", "global NAV", "§"] {
        assert!(!s.contains(wrong), "{wrong:?}: {s}");
    }
    // The protocol cap names itself the same way.
    let m = mandate("max_protocol_concentration_pct = 50\n");
    let (denial, _) = evaluate_global(&m, &spot_buy(&g, 100, 60));
    let d = denial.expect("60% must breach a 50% protocol cap");
    assert_eq!(d.rule, "global.caps.protocol_concentration");
    assert!(
        d.explanation
            .contains("protocol concentration limit is 50%"),
        "{}",
        d.explanation
    );
    assert!(!d.explanation.contains("margin"), "{}", d.explanation);
}

#[test]
fn a_spot_buy_is_not_judged_as_perp_leverage() {
    // Perps disallowed, or a perp leverage limit with no perp facts: the
    // unleveraged spot buy is not refused by that rule.
    for caps in [
        format!(
            "max_perp_leverage = \"{}\"\n",
            crate::policy::global::NO_PERPS
        ),
        "max_perp_leverage = \"2\"\n".to_string(),
        "max_group_leverage = \"2\"\n".to_string(),
    ] {
        let m = mandate(&caps);
        let g = group(10);
        let (denial, rules) = evaluate_global(&m, &spot_buy(&g, 100, 10));
        assert_eq!(denial, None, "{caps}: {rules:?}");
        assert!(!rules.iter().any(|r| r == PERP_RULE), "{caps}: {rules:?}");
    }
    // A perp order without its facts still refuses.
    let m = mandate("max_perp_leverage = \"2\"\n");
    let g = group(10);
    let mut perp = spot_buy(&g, 100, 10);
    perp.core_spot = false;
    assert!(evaluate_global(&m, &perp).0.is_some());
}
