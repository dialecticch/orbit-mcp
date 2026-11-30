//! Declared Hyperliquid funding actions in plain words.
use super::*;

fn plain(kind: Kind, movements: Vec<Movement>) -> Evidence {
    Evidence {
        gate: Gate::Ready,
        kind,
        amounts_seen: true,
        movements,
        core: Core::Absent,
        native: None,
    }
}

fn usdc(delta: i128) -> Movement {
    Movement {
        token: None,
        symbol: Some("USDC".into()),
        decimals: Some(6),
        delta: I256::try_from(delta).unwrap(),
        worth: Worth::IsAccounting,
    }
}

/// A funding action the caller resolved to the pinned, reviewed package reads in Orbit's
/// words; the same name from anywhere else keeps "a package action (its name isn't shown)",
/// because the words say where money goes and a name alone never earns them.
#[test]
fn hyperliquid_funding_actions_are_named_in_plain_words_only_when_reviewed() {
    let deposit = plain(
        Kind::Action {
            name: "hyperliquid.deposit_usdc_for_perp.Hyperliquid USDC funding and withdrawal"
                .into(),
        },
        vec![usdc(-50_000_000)],
    );
    let look_alike = render(&with_reviewed_funding(deposit.clone(), false)).in_words;
    assert!(
        look_alike
            .contains("Run a package action (its name isn't shown): your Safe sends 50 USDC."),
        "{look_alike}"
    );
    assert!(!look_alike.contains("trading account"), "{look_alike}");
    assert_eq!(
        render(&deposit).in_words,
        look_alike,
        "unmarked evidence never says it"
    );
    assert_eq!(
        render(&with_reviewed_funding(deposit, true)).in_words,
        "Ready to send.\nMove USDC from your Safe to your Hyperliquid trading account: \
         your Safe sends 50 USDC."
    );
    for (verb, words) in [
        ("withdraw_usdc_to_evm", "back to your Safe"),
        ("transfer_usdc_spot_to_perp", "from spot to perps"),
        ("transfer_usdc_perp_to_spot", "from perps to spot"),
    ] {
        let e = plain(
            Kind::Action {
                name: format!("hyperliquid.{verb}.Hyperliquid USDC funding and withdrawal"),
            },
            vec![],
        );
        assert!(
            render(&with_reviewed_funding(e.clone(), false))
                .in_words
                .contains("its name isn't shown")
        );
        let text = render(&with_reviewed_funding(e, true)).in_words;
        assert!(text.contains(words), "{verb}: {text}");
        assert!(!text.contains("unverified"), "{verb}: {text}");
    }
    for other in [
        "hyperliquid.deposit_usdc_for_perp",
        "hyperliquid.deposit_usdc_for_perp. ",
        "other.deposit_usdc_for_perp.Hyperliquid USDC funding and withdrawal",
        "hyperliquid.add_api_wallet.Hyperliquid USDC funding and withdrawal",
    ] {
        assert_eq!(hyperliquid_funding_words(other), None, "{other}");
    }
}

/// Reviewed or not, a name that isn't a funding verb gets no fixed words.
#[test]
fn only_funding_verbs_are_ever_restated_in_fixed_words() {
    let e = plain(
        Kind::Action {
            name: "hyperliquid.add_api_wallet.Hyperliquid USDC funding and withdrawal".into(),
        },
        vec![usdc(-1_000_000)],
    );
    let marked = with_reviewed_funding(e.clone(), true);
    assert_eq!(marked.kind, e.kind);
}
