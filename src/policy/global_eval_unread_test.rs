//! A total left unknown only because a governed Safe has never been read
//! refuses increases with a sentence that names the Safe's network and says
//! Orbit is reading it, and a next step that reads it. Every other cause of
//! an unknown total keeps its own wording.
use super::*;

const ONE: &str = "Your Safe on HyperEVM hasn't been read yet, so the total value of your Safes \
                   isn't known and this can't be checked against your limits. Orbit is reading \
                   it now; try again in a minute. Exits, repays and deleveraging are not affected.";

const TWO: &str = "Your Safes on HyperEVM and Base haven't been read yet, so the total value of \
                   your Safes isn't known and this can't be checked against your limits. Orbit is \
                   reading them now; try again in a minute. Exits, repays and deleveraging are \
                   not affected.";

const TWO_ON_ONE_NETWORK: &str = "Your Safes on HyperEVM haven't been read yet, so the total \
                   value of your Safes isn't known and this can't be checked against your limits. \
                   Orbit is reading them now; try again in a minute. Exits, repays and \
                   deleveraging are not affected.";

fn mandate(caps: &str) -> GlobalMandate {
    crate::policy::global::parse_global(&format!(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"base-safe\", \"hyperevm-safe\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"1000\"\ndaily_deployment = \"5000\"\n{caps}\
         [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"200\"\n"
    ))
    .expect("test mandate parses")
}

fn unknown_total(basis: NavBasis) -> GlobalFacts<'static> {
    GlobalFacts {
        global_nav: None,
        basis,
        deployments: &[],
        chain: "base",
        chain_nav: None,
        protocol: Some("aave"),
        position_id: Some("1"),
        is_debt_position: false,
        position_after: None,
        is_increase: true,
        is_core_order: false,
        core_spot: false,
        perp: None,
    }
}

fn unread(names: &[(&str, &str)]) -> NavBasis {
    NavBasis::Unread {
        unread: names
            .iter()
            .map(|(safe, chain)| UnreadSafe {
                safe: (*safe).into(),
                chain: (*chain).into(),
            })
            .collect(),
    }
}

#[test]
fn one_unread_safe_is_named_by_its_network_with_a_next_step_that_reads_it() {
    let m = mandate("max_position_concentration_pct = 20\nmax_protocol_concentration_pct = 30\n");
    let f = unknown_total(unread(&[("hyperevm-safe", "hyperevm")]));
    for (d, rule) in [
        (
            position_concentration(&m, None, &f).expect("position cap denies"),
            "global.caps.concentration.nav_unread_safe",
        ),
        (
            protocol_concentration(&m, None, &f).expect("protocol cap denies"),
            "global.caps.protocol_concentration.nav_unread_safe",
        ),
    ] {
        assert_eq!(d.rule, rule);
        assert_eq!(d.explanation, ONE);
        let next = d.remediation.unwrap();
        assert!(next.contains("get_portfolio"), "{next}");
        assert!(next.contains("`hyperevm-safe`"), "{next}");
        assert!(next.contains("fresh: true"), "{next}");
    }
    let (d, rules) = evaluate_global(&m, &f);
    assert_eq!(d.unwrap().rule, "global.caps.concentration.nav_unread_safe");
    assert_eq!(rules[0], "global.nav.unknown_unread:hyperevm-safe");
}

#[test]
fn two_unread_safes_name_each_network_in_one_sentence() {
    let m = mandate("max_protocol_concentration_pct = 30\n");
    let f = unknown_total(unread(&[
        ("hyperevm-safe", "hyperevm"),
        ("base-safe", "base"),
    ]));
    let d = protocol_concentration(&m, None, &f).expect("protocol cap denies");
    assert_eq!(d.explanation, TWO);
    let next = d.remediation.unwrap();
    for needle in [
        "get_portfolio",
        "fresh: true",
        "`hyperevm-safe`",
        "`base-safe`",
    ] {
        assert!(next.contains(needle), "{needle}: {next}");
    }
}

#[test]
fn two_unread_safes_on_one_network_name_it_once() {
    let m = mandate("max_protocol_concentration_pct = 30\n");
    let f = unknown_total(unread(&[("a", "hyperevm"), ("b", "hyperevm")]));
    let d = protocol_concentration(&m, None, &f).expect("protocol cap denies");
    assert_eq!(d.explanation, TWO_ON_ONE_NETWORK);
}

#[test]
fn the_chain_allocation_cap_says_the_same() {
    let overlay: ChainOverlay = toml::from_str("max_nav_allocation_pct = 60\n").unwrap();
    let f = unknown_total(unread(&[("hyperevm-safe", "hyperevm")]));
    let d = chain_allocation(Some(&overlay), &f).expect("refused while unknown");
    assert_eq!(d.rule, "chains.max_nav_allocation_pct.nav_unread_safe");
    assert_eq!(d.explanation, ONE);
    assert!(d.remediation.unwrap().contains("fresh: true"));
}

#[test]
fn exits_are_never_blocked_by_an_unread_safe() {
    let m = mandate("max_position_concentration_pct = 20\nmax_protocol_concentration_pct = 30\n");
    let mut f = unknown_total(unread(&[("hyperevm-safe", "hyperevm")]));
    f.is_increase = false;
    assert!(evaluate_global(&m, &f).0.is_none());
}

/// The in-flight/no-price and stale-Safe causes keep their own words.
#[test]
fn every_other_cause_of_an_unknown_total_keeps_its_wording() {
    let m = mandate("max_protocol_concentration_pct = 30\n");
    let d = protocol_concentration(&m, None, &unknown_total(NavBasis::Conservative)).unwrap();
    assert_eq!(
        d.rule,
        "global.caps.protocol_concentration.nav_unverifiable"
    );
    assert!(
        d.explanation
            .contains("a transfer between your accounts may still be on its way"),
        "{}",
        d.explanation
    );
    let stale = NavBasis::Unconfirmed {
        stale: vec![StaleSafe {
            safe: "base-safe".into(),
            chain: "base".into(),
            saved: "17 Oct 2026, 14:06 UTC".into(),
            why: None,
        }],
    };
    let d = protocol_concentration(&m, None, &unknown_total(stale)).unwrap();
    assert_eq!(d.rule, "global.caps.protocol_concentration.nav_stale_safe");
    assert!(
        d.explanation.contains("couldn't read the current balances"),
        "{}",
        d.explanation
    );
    assert!(!d.explanation.contains("hasn't been read yet"));
    // An empty list is no cause at all: the plain unknown total.
    let d = protocol_concentration(&m, None, &unknown_total(unread(&[]))).unwrap();
    assert_eq!(
        d.rule,
        "global.caps.protocol_concentration.nav_unverifiable"
    );
}
