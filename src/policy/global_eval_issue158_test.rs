//! orbit-mcp #158: a perp leverage cap with an isolated position, and with
//! positions spread over dex 0 and dex 1 (xyz). The margin summary the cap
//! reads already counts isolated positions, so an isolated market is measured
//! like any other: allowed within the cap, refused above it, never frozen.
use super::*;
use crate::portfolio::Signed;

const CAPPED: &str = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\", \"b\"]\n\
    [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
    [global.caps]\nper_tx = \"1000\"\ndaily_deployment = \"5000\"\n{CAP}\
    [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"200\"\n";

fn mandate(cap: bool) -> GlobalMandate {
    let cap = if cap {
        "max_perp_leverage = \"3.00\"\n"
    } else {
        ""
    };
    crate::policy::global::parse_global(&CAPPED.replace("{CAP}", cap)).expect("parses")
}
fn usdc(n: i128) -> U256 {
    U256::from(n.unsigned_abs()) * U256::from(1_000_000u64)
}
fn row(dex: u32, gross: i128, equity: i128) -> DexLeverage {
    DexLeverage {
        dex,
        gross_after: usdc(gross),
        equity: equity * 1_000_000,
    }
}
fn facts(rows: Vec<DexLeverage>, isolated: bool) -> PerpFacts {
    PerpFacts {
        gross_after: rows.iter().fold(U256::ZERO, |a, d| a + d.gross_after),
        equity: rows.iter().map(|d| d.equity).sum(),
        block: 7,
        isolated,
        isolation_requested_at: 0,
        per_dex: rows,
    }
}
/// An order in an xyz (dex 1) cross market, e.g. xyz:NVDA.
fn verdict(cap: bool, p: PerpFacts, increase: bool) -> Option<Denial> {
    let f = GlobalFacts {
        global_nav: Some(Signed::credit(U256::from(10u64).pow(U256::from(21u64)))),
        basis: NavBasis::Conservative,
        deployments: &[],
        chain: "hyperevm",
        chain_nav: None,
        protocol: Some("hyperliquid"),
        position_id: Some("1110"),
        is_debt_position: false,
        position_after: None,
        is_increase: increase,
        is_core_order: true,
        core_spot: false,
        perp: Some(Ok(p)),
    };
    perp_leverage(&mandate(cap), &f)
}

/// S1: cap + one isolated position + an open in another (xyz cross) market
/// within the cap: allowed. Before #158 this was refused for the mode alone.
#[test]
fn issue158_s1_cap_with_isolated_position_allows_xyz_cross_open_within_cap() {
    let p = facts(vec![row(0, 100, 100), row(1, 50, 100)], true);
    assert_eq!(verdict(true, p, true), None);
}

/// S1b: the isolated position still counts. When it pushes the account over
/// the cap, in total or on its own dex, the open is refused by the cap itself.
#[test]
fn issue158_s1b_isolated_position_pushing_over_the_cap_still_refuses() {
    // Total 3.5x (dex 0 at 3.2x, dex 1 at 3.8x).
    let total_over = facts(vec![row(0, 320, 100), row(1, 380, 100)], true);
    let d = verdict(true, total_over, true).expect("over the cap in total");
    assert!(d.rule.starts_with(PERP_RULE), "{}", d.rule);
    assert!(!d.rule.ends_with("mode_unsupported"), "{}", d.rule);
    assert!(
        d.explanation.contains("Nothing was sent"),
        "{}",
        d.explanation
    );
    // Total 2.25x, but dex 1 alone at 4x.
    let dex1_over = facts(vec![row(0, 50, 100), row(1, 400, 100)], true);
    let d = verdict(true, dex1_over, true).expect("one dex over the cap");
    assert!(d.rule.starts_with(PERP_RULE), "{}", d.rule);
    assert!(!d.rule.ends_with("mode_unsupported"), "{}", d.rule);
    // The same figures without isolation give the same refusals: the mode
    // changes nothing in the judgement.
    for rows in [
        vec![row(0, 320, 100), row(1, 380, 100)],
        vec![row(0, 50, 100), row(1, 400, 100)],
    ] {
        let iso = verdict(true, facts(rows.clone(), true), true).map(|d| d.rule);
        let cross = verdict(true, facts(rows, false), true).map(|d| d.rule);
        assert_eq!(iso, cross);
    }
}

/// S2: same facts, reduce-only (not an increase): allowed.
#[test]
fn issue158_s2_reduce_only_with_isolated_position_is_allowed() {
    let p = facts(vec![row(0, 100, 100), row(1, 50, 100)], true);
    assert!(verdict(true, p, false).is_none());
}

/// S3: all cross over dex 0 and dex 1: allowed within the cap, refused above it
/// (per dex and in total).
#[test]
fn issue158_s3_all_cross_across_both_dexes_within_and_above_cap() {
    let within = facts(vec![row(0, 200, 100), row(1, 250, 100)], false);
    assert!(verdict(true, within, true).is_none());
    // xyz alone at 4x although the total is 3x.
    let dex1_over = facts(vec![row(0, 200, 100), row(1, 400, 100)], false);
    let d = verdict(true, dex1_over, true).expect("refused");
    assert!(d.rule.starts_with(PERP_RULE), "{}", d.rule);
    assert!(!d.rule.ends_with("mode_unsupported"), "{}", d.rule);
    // total 3.5x with both dexes under 3.5 but total over 3.
    let total_over = facts(vec![row(0, 290, 100), row(1, 410, 100)], false);
    assert!(verdict(true, total_over, true).is_some());
}

/// S4: no cap + isolated: allowed (the cap rule is not in play).
#[test]
fn issue158_s4_no_cap_with_isolated_position_is_allowed() {
    let p = facts(vec![row(0, 100, 100), row(1, 50, 100)], true);
    assert!(verdict(false, p, true).is_none());
}
