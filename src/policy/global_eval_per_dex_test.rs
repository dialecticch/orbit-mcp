//! The perp leverage limit per declared Hyperliquid dex AND across all dexes
//! together (HIP3-DESIGN §6): gross over total equity alone could hide one dex
//! far above the limit.
use super::*;
use crate::portfolio::Signed;

fn mandate() -> GlobalMandate {
    crate::policy::global::parse_global(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\", \"b\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"1000\"\ndaily_deployment = \"5000\"\nmax_perp_leverage = \"3.00\"\n\
         [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"200\"\n",
    )
    .expect("test mandate parses")
}

/// Whole USDC in 6-decimal units.
fn usdc(n: i128) -> U256 {
    U256::from(n.unsigned_abs()) * U256::from(1_000_000u64)
}
fn dex(dex: u32, gross: i128, equity: i128) -> DexLeverage {
    DexLeverage {
        dex,
        gross_after: usdc(gross),
        equity: equity * 1_000_000,
    }
}
/// Totals are the sums of the per-dex rows, as the order path builds them.
fn facts(rows: Vec<DexLeverage>) -> PerpFacts {
    PerpFacts {
        gross_after: rows.iter().fold(U256::ZERO, |a, d| a + d.gross_after),
        equity: rows.iter().map(|d| d.equity).sum(),
        block: 7,
        isolated: false,
        isolation_requested_at: 0,
        per_dex: rows,
    }
}
fn verdict(p: PerpFacts) -> Option<Denial> {
    let f = GlobalFacts {
        global_nav: Some(Signed::credit(U256::from(10u64).pow(U256::from(21u64)))),
        basis: NavBasis::Conservative,
        deployments: &[],
        chain: "hyperevm",
        chain_nav: None,
        protocol: Some("hyperliquid"),
        position_id: Some("1114"),
        is_debt_position: false,
        position_after: None,
        is_increase: true,
        is_core_order: true,
        core_spot: false,
        perp: Some(Ok(p)),
    };
    perp_leverage(&mandate(), &f)
}

#[test]
fn every_dex_within_the_cap_and_the_total_within_passes() {
    // 2× on dex 0, 2.5× on xyz, 2.17× together.
    assert!(verdict(facts(vec![dex(0, 200, 100), dex(1, 125, 50)])).is_none());
    // A dex with no exposure is never over, even with no equity.
    assert!(verdict(facts(vec![dex(0, 200, 100), dex(1, 0, 0)])).is_none());
}

#[test]
fn one_dex_over_the_cap_refuses_although_the_total_is_within() {
    // xyz alone at 20× (200 / 10); together 300 / 1010 ≈ 0.3×.
    let d = verdict(facts(vec![dex(0, 100, 1_000), dex(1, 200, 10)])).expect("per-dex cap");
    assert_eq!(d.rule, PERP_DEX_RULE);
    assert!(d.explanation.contains("20.00×"), "{}", d.explanation);
    assert!(
        d.explanation
            .contains("Closing or reducing positions is not affected")
    );
}

#[test]
fn a_dex_with_exposure_and_no_equity_refuses() {
    let d = verdict(facts(vec![dex(0, 100, 1_000), dex(1, 50, 0)])).expect("no equity on xyz");
    assert_eq!(d.rule, format!("{PERP_DEX_RULE}.equity_non_positive"));
}

#[test]
fn the_total_over_the_cap_refuses_under_the_account_rule() {
    // Each dex at 2.9×, but a third dex's equity is already counted negative
    // in the total: 580 / (100 + 100 - 10) ≈ 3.05×.
    let d = verdict(facts(vec![
        dex(0, 290, 100),
        dex(1, 290, 100),
        dex(2, 0, -10),
    ]))
    .expect("total cap");
    assert_eq!(d.rule, PERP_RULE);
}

#[test]
fn dex_over_cap_is_exact_at_the_boundary() {
    let cap = U256::from(300u64);
    assert_eq!(
        dex_over_cap(&[dex(1, 300, 100)], cap),
        None,
        "3.00× is at the cap"
    );
    assert_eq!(
        dex_over_cap(&[dex(1, 301, 100)], cap),
        Some((1, Some(U256::from(301u64))))
    );
    assert_eq!(dex_over_cap(&[], cap), None);
}
