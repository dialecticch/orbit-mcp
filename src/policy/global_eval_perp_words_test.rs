//! Every perp-leverage refusal is in plain words: no "Core margin account",
//! block numbers or rule ids; each says nothing was sent, that exits are
//! unaffected, and what to do.
use super::*;
use crate::portfolio::Signed;

fn mandate(caps: &str) -> GlobalMandate {
    crate::policy::global::parse_global(&format!(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\", \"b\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"1000\"\ndaily_deployment = \"5000\"\n{caps}\
         [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"200\"\n"
    ))
    .expect("test mandate parses")
}

fn perp(gross_cents: u64, equity_cents: i128, isolated: bool) -> PerpFacts {
    PerpFacts {
        isolation_requested_at: 0,
        per_dex: vec![],
        gross_after: U256::from(gross_cents) * U256::from(10_000u64),
        equity: equity_cents * 10_000,
        block: 4_242_424,
        isolated,
    }
}

fn denial(m: &GlobalMandate, perp: Option<std::result::Result<PerpFacts, String>>) -> Denial {
    let facts = GlobalFacts {
        global_nav: Some(Signed::credit(U256::from(10u64).pow(U256::from(21u64)))),
        basis: NavBasis::Conservative,
        deployments: &[],
        chain: "hyperevm",
        chain_nav: None,
        protocol: Some("hyperliquid"),
        position_id: Some("perp-pos"),
        is_debt_position: false,
        position_after: None,
        is_increase: true,
        is_core_order: true,
        core_spot: false,
        perp,
    };
    perp_leverage(m, &facts).expect("refused")
}

fn plain(d: &Denial) {
    let s = &d.explanation;
    for leak in [
        "Core margin account",
        "block",
        "4242424",
        "4,242,424",
        "global.",
        "USDC at",
        "Core equity",
        "verified equity",
        "gross open notional",
        "the mandate",
    ] {
        assert!(!s.contains(leak), "leaks {leak:?}: {s}");
    }
    assert!(s.contains("Nothing was sent"), "{s}");
    assert!(s.contains("Closing or reducing"), "{s}");
    let r = d.remediation.as_deref().unwrap_or_default();
    assert!(
        !r.is_empty() && !r.contains("Core") && !r.contains("HyperEVM read"),
        "{r}"
    );
}

#[test]
fn the_over_limit_refusal_states_the_leverage_and_the_limit_in_plain_words() {
    let d = denial(
        &mandate("max_perp_leverage = \"3\"\n"),
        Some(Ok(perp(420, 100, false))),
    );
    assert_eq!(d.rule, PERP_RULE);
    plain(&d);
    assert!(
        d.explanation
            .starts_with("This order would put this Safe's Hyperliquid leverage at 4.20×; your perp leverage limit is 3.00×."),
        "{}",
        d.explanation
    );
    // An isolated position over the limit gets the same plain refusal (#158).
    let iso = denial(
        &mandate("max_perp_leverage = \"3\"\n"),
        Some(Ok(perp(420, 100, true))),
    );
    assert_eq!(iso.rule, PERP_RULE);
    assert_eq!(iso.explanation, d.explanation);
    // The group limit, used for perps when no perp limit is set, says so.
    let d = denial(
        &mandate("max_group_leverage = \"2\"\n"),
        Some(Ok(perp(250, 100, false))),
    );
    plain(&d);
    assert!(
        d.explanation
            .contains("at 2.50×; your group leverage limit, which also covers perps, is 2.00×."),
        "{}",
        d.explanation
    );
}

#[test]
fn every_other_perp_leverage_refusal_is_plain() {
    let m = mandate("max_perp_leverage = \"3\"\n");
    for perp in [
        None,
        Some(Err("isolation mode unverifiable: the exchange listed no open positions while the pinned block 0x64 shows".into())),
        Some(Ok(perp(10, 0, false))),
        Some(Ok(perp(10, -5, false))),
    ] {
        let d = denial(&m, perp);
        plain(&d);
        assert!(!d.explanation.contains('×'), "{}", d.explanation);
        assert!(!d.explanation.contains("0x"), "{}", d.explanation);
    }
    let d = denial(
        &mandate("max_perp_leverage = \"no perps\"\n"),
        Some(Ok(perp(1, 100, false))),
    );
    plain(&d);
    assert!(
        d.explanation.contains("don't allow perp positions"),
        "{}",
        d.explanation
    );
}
