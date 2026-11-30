//! Where the perp conversion price comes from, and what the user reads when it cannot be established. Pure.
use super::*;
use crate::packages::CoreQuoteRef;

const REFERENCE: Address = Address::repeat_byte(0x77);

fn declared(reference: Address, evm_decimals: u8) -> CoreQuoteRef {
    CoreQuoteRef {
        core_token: 0,
        price_reference: reference,
        evm_decimals,
    }
}

fn gap(r: std::result::Result<QuoteSource, ExposureGap>) -> Gap {
    r.unwrap_err().gap
}

/// With nothing declared, the built-in HyperEVM USDC address is an identity match only. It is
/// never priced.
#[test]
fn with_nothing_declared_the_built_in_usdc_is_an_identity_match_only() {
    assert_eq!(
        quote_source(Ok(None), USDC),
        Ok(QuoteSource::Identity {
            token: USDC,
            decimals: 6
        }),
        "a USDC-accounted Safe keeps working on package 0.1.4"
    );
    // Any other accounting currency prices the built-in USDC through the module's own oracle
    // route; a missing route is the "undeclared" refusal.
    for currency in [Address::ZERO, Address::repeat_byte(0x55)] {
        assert_eq!(
            quote_source(Ok(None), currency),
            Ok(QuoteSource::Reference {
                reference: USDC,
                decimals: 6,
                declared: false
            })
        );
    }
}

/// A package-declared reference always wins, even over the built-in identity match.
#[test]
fn a_declared_reference_always_wins() {
    let q = declared(REFERENCE, 6);
    assert_eq!(
        quote_source(Ok(Some(q)), Address::ZERO),
        Ok(QuoteSource::Reference {
            reference: REFERENCE,
            decimals: 6,
            declared: true
        })
    );
    assert_eq!(
        quote_source(Ok(Some(q)), USDC),
        Ok(QuoteSource::Reference {
            reference: REFERENCE,
            decimals: 6,
            declared: true
        }),
        "the built-in address is no longer an identity once a reference is declared"
    );
    // The accounting currency IS the declared reference: 1:1, at its own
    // scale, which is checked on chain.
    assert_eq!(
        quote_source(Ok(Some(declared(REFERENCE, 8))), REFERENCE),
        Ok(QuoteSource::Identity {
            token: REFERENCE,
            decimals: 8
        })
    );
}

/// A conflict and an unreadable package store refuse. Neither falls through to the built-in identity.
#[test]
fn a_conflict_or_an_unreadable_store_refuses_and_never_falls_back() {
    assert_eq!(
        gap(quote_source(Err("core_quote_reference_conflict"), USDC)),
        Gap::QuoteConflict
    );
    assert_eq!(
        gap(quote_source(Err("core_quote_packages_unreadable"), USDC)),
        Gap::QuoteUnpriced,
        "an unreadable store is never read as 'nothing declared'"
    );
    // A reference for a Core token other than the margin token (USDC, index
    // 0) is not a price for this account's units.
    let mut other = declared(REFERENCE, 6);
    other.core_token = 1;
    assert_eq!(
        gap(quote_source(Ok(Some(other)), Address::ZERO)),
        Gap::QuoteInvalid
    );
}

/// Core figures are whole-dollar-scaled 6-decimal units and the module oracle prices ONE WHOLE
/// reference token, so the conversion does not depend on the reference's own decimals.
#[test]
fn the_conversion_does_not_depend_on_the_reference_decimals() {
    // $1 in 18-decimal US dollars per whole token.
    let price = U256::from(10u64).pow(U256::from(18));
    let one_dollar_core = U256::from(1_000_000u64);
    assert_eq!(core_usd_to(one_dollar_core, price).unwrap(), price);
    // Identity at 8 decimals: one Core dollar is 10^8 base units.
    assert_eq!(
        core_usd_to(one_dollar_core, U256::from(100_000_000u64)).unwrap(),
        U256::from(100_000_000u64)
    );
    // Rounded up, so a value limit is never loosened by truncation.
    assert_eq!(
        core_usd_to(U256::from(1u64), U256::from(1u64)).unwrap(),
        U256::from(1u64)
    );
}

/// Each cause says what is missing and the remedy, never "try again shortly" where a retry cannot
/// help, and never leaks addresses, rule ids or a technical prefix.
#[test]
fn every_quote_refusal_is_plain_and_names_its_remedy() {
    for gap in [
        Gap::QuoteUndeclared,
        Gap::QuoteRouteMissing,
        Gap::QuoteConflict,
        Gap::QuoteInvalid,
        Gap::QuoteUnpriced,
    ] {
        let s = gap.sentence();
        assert!(s.contains("Nothing was sent"), "{gap:?}: {s}");
        assert!(
            s.contains("closing or reducing positions is not affected"),
            "{gap:?}: {s}"
        );
        for leak in [
            "0x",
            "global.",
            "Core order risk",
            "USDC/accounting",
            "block",
        ] {
            assert!(!s.contains(leak), "{gap:?} leaks {leak}: {s}");
        }
        assert_ne!(gap.remedy(), "try again shortly", "{gap:?}");
        assert!(!gap.code().is_empty());
        let denial = quote_refusal(&ExposureGap::new(gap, "measured detail"), "US dollars");
        match denial {
            Error::PolicyDenied {
                rule,
                explanation,
                remediation,
            } => {
                assert_eq!(rule, format!("core_quote.{}", gap.code()));
                assert_eq!(explanation, s);
                assert!(!explanation.contains("measured detail"));
                assert_eq!(remediation.as_deref(), Some(gap.remedy()));
            }
            other => panic!("expected a policy refusal, got {other}"),
        }
    }
    // What is missing, in plain words.
    assert!(
        Gap::QuoteUndeclared
            .sentence()
            .contains("Updating the Hyperliquid package")
    );
    assert!(
        Gap::QuoteRouteMissing
            .sentence()
            .contains("settings change")
    );
    assert!(Gap::QuoteRouteMissing.remedy().contains("HyperEVM Safe"));
    // Only a failed read is worth retrying.
    assert!(Gap::QuoteUnpriced.remedy().contains("try again"));
    assert!(!Gap::QuoteUndeclared.remedy().contains("try again"));
}

/// On simulate, a quote refusal is a deny verdict with the rule id in its own field and the plain
/// sentence as the explanation. The user text never starts with the rule id.
#[test]
fn a_quote_refusal_renders_on_simulate_as_a_plain_deny_verdict() {
    let gap = ExposureGap::new(Gap::QuoteUndeclared, "measured detail");
    let v = crate::pipeline::policy_error_value(quote_refusal(&gap, "US dollars"));
    assert_eq!(v["verdict"], "deny");
    assert_eq!(v["rule"], "core_quote.quote_undeclared");
    assert_eq!(v["explanation"], Gap::QuoteUndeclared.sentence());
    assert_eq!(v["remediation"], Gap::QuoteUndeclared.remedy());
    let text = v["explanation"].as_str().unwrap();
    assert!(
        !text.starts_with("policy denied") && !text.contains('['),
        "{text}"
    );
    // Any other evaluation error keeps its existing shape.
    let other = crate::pipeline::policy_error_value(Error::Rpc("down".into()));
    assert_eq!(other["error"], "policy_evaluation_failed");
}

/// Every cause another governed Safe can produce reads as that Safe's, by name, in plain words,
/// with a remedy aimed at it. The acting Safe's wording is unchanged.
#[test]
fn an_other_safe_refusal_names_that_safe() {
    for gap in [
        Gap::Unreadable,
        Gap::Settling,
        Gap::Isolated,
        Gap::OtherDex,
        Gap::NegativeValue,
    ] {
        let own = ExposureGap::new(gap, "d");
        assert_eq!(own.owner_sentence(), gap.sentence());
        assert_eq!(own.owner_remedy(), gap.remedy());
        let other = own.on_other_safe("treasury-hl");
        let s = other.owner_sentence();
        assert!(
            s.contains("your other HyperEVM Safe, treasury-hl"),
            "{gap:?}: {s}"
        );
        assert!(s.contains("Nothing was sent"), "{gap:?}: {s}");
        assert!(
            s.contains("losing or reducing positions is not affected"),
            "{gap:?}: {s}"
        );
        assert!(!s.contains("your Hyperliquid account"), "{gap:?}: {s}");
        assert!(!s.contains("0x") && !s.contains('('), "{gap:?}: {s}");
        let r = other.owner_remedy();
        if !matches!(gap, Gap::Unreadable | Gap::Settling) {
            assert!(r.contains("treasury-hl"), "{gap:?}: {r}");
        }
    }
}

/// The "nothing declared" refusal names the limits' actual currency: US dollars for the oracle
/// reference; the token's own symbol for an ERC-20 accounting currency; a neutral phrase when the
/// symbol is unreadable or not a plain ticker.
#[test]
fn the_undeclared_refusal_names_the_actual_accounting_currency() {
    let gap = ExposureGap::new(Gap::QuoteUndeclared, "d");
    let text = |label: &str| match quote_refusal(&gap, label) {
        Error::PolicyDenied { explanation, .. } => explanation,
        other => panic!("{other}"),
    };
    assert_eq!(text("US dollars"), Gap::QuoteUndeclared.sentence());
    let weth = text("WETH");
    assert!(
        weth.starts_with("Your limits count value in WETH,"),
        "{weth}"
    );
    assert!(
        weth.contains("in WETH yet") && !weth.contains("US dollars"),
        "{weth}"
    );
    assert_eq!(currency_label(Address::ZERO, None), "US dollars");
    assert_eq!(
        currency_label(Address::repeat_byte(5), Some("WETH".into())),
        "WETH"
    );
    for odd in [
        None,
        Some(String::new()),
        Some("<b>x</b>".into()),
        Some("A".repeat(20)),
    ] {
        assert_eq!(
            currency_label(Address::repeat_byte(5), odd.clone()),
            "your limits' currency",
            "{odd:?}"
        );
    }
    // Other causes are unchanged by the label.
    match quote_refusal(&ExposureGap::new(Gap::QuoteConflict, "d"), "WETH") {
        Error::PolicyDenied { explanation, .. } => {
            assert_eq!(explanation, Gap::QuoteConflict.sentence())
        }
        other => panic!("{other}"),
    }
}
