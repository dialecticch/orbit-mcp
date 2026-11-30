//! Only tokens with trusted provenance can be named by symbol: a held token
//! counts when registered (never `discovered`) and has a symbol; a package's
//! priced assets count. Discovered tokens are shown by address only.
use super::{DISCOVERED_BY_ADDRESS, TokenChoice, pick_token, trusted_named_tokens};
use alloy::primitives::Address;

const USDC: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
const SPCX: &str = "0x00000000000000000000000000000000000005c5";
const NVDA: &str = "0x00000000000000000000000000000000000000d1";
const GOOG: &str = "0x00000000000000000000000000000000000000a9";
const SPAM: &str = "0x000000000000000000000000000000000000dead";
const HELD: &str = "0x0000000000000000000000000000000000000b0b";

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn stocks_manifest() -> crate::packages::PackageManifest {
    let mut raw = crate::packages::test_support::demo_manifest(
        "dialectic/tokenized-stocks",
        Some("https://feed.example"),
    );
    raw["chains"]["8453"]["feed"]["kind"] = "prices".into();
    raw["chains"]["8453"]["feed"]["tokens"] =
        serde_json::json!([SPCX, NVDA, GOOG, "not an address"]);
    crate::packages::test_support::sign_manifest(
        &mut raw,
        crate::packages::test_support::VECTORS_KEY,
    );
    crate::packages::verify_manifest(&raw).unwrap()
}

fn choice(address: &str, symbol: &str) -> TokenChoice {
    TokenChoice {
        address: a(address),
        symbol: Some(symbol.into()),
        lookalike: false,
        aliases: &[],
    }
}

#[test]
fn only_registered_held_tokens_with_a_symbol_are_named() {
    let balances = serde_json::json!([
        {"address": SPAM, "symbol": "USDC", "registered_in": "discovered"},
        {"address": HELD, "symbol": "WIDGET", "registered_in": "feed_only"},
        {"address": NVDA, "symbol": null, "registered_in": "rootfile"},
        {"address": GOOG, "symbol": "GOOGLc"}
    ])
    .to_string();
    let (held, _) = trusted_named_tokens(Some(&balances), [], Some(8453));
    // Discovered: never; no symbol: left out; no recorded provenance: left out.
    assert_eq!(held, vec![a(HELD)]);
}

#[test]
fn an_airdrop_with_a_real_tokens_symbol_changes_nothing() {
    let balances = serde_json::json!([
        {"address": SPAM, "symbol": "USDC", "registered_in": "discovered"}
    ])
    .to_string();
    let (held, priced) = trusted_named_tokens(Some(&balances), [], Some(8453));
    assert!(held.is_empty() && priced.is_empty());
    // The choices stay what the Safe's own tokens are: USDC is still one.
    let choices = [choice(USDC, "USDC")];
    assert_eq!(pick_token("USDC", "Base", &choices).unwrap(), a(USDC));
}

#[test]
fn an_airdrop_with_a_new_symbol_can_be_used_by_address_only() {
    let balances = serde_json::json!([
        {"address": SPAM, "symbol": "FREEMONEY", "registered_in": "discovered"}
    ])
    .to_string();
    let (held, _) = trusted_named_tokens(Some(&balances), [], Some(8453));
    assert!(held.is_empty());
    let e = pick_token("FREEMONEY", "Base", &[choice(USDC, "USDC")]).unwrap_err();
    assert!(e.contains(DISCOVERED_BY_ADDRESS), "{e}");
    assert!(e.contains("token's address"), "{e}");
}

#[test]
fn tokenized_stocks_resolve_through_their_package() {
    let m = stocks_manifest();
    let (_, priced) = trusted_named_tokens(None, [&m], Some(8453));
    assert_eq!(priced, vec![a(SPCX), a(NVDA), a(GOOG)]);
    let choices = [
        choice(USDC, "USDC"),
        choice(SPCX, "SPCXc"),
        choice(NVDA, "NVDAc"),
        choice(GOOG, "GOOGLc"),
    ];
    for (symbol, address) in [("SPCXc", SPCX), ("NVDAc", NVDA), ("GOOGLc", GOOG)] {
        assert_eq!(pick_token(symbol, "Base", &choices).unwrap(), a(address));
    }
    // Another network: nothing priced there.
    assert!(trusted_named_tokens(None, [&m], Some(1)).1.is_empty());
}

#[test]
fn token_choices_use_only_the_trusted_set_and_drop_unnamed_held_tokens() {
    const SRC: &str = include_str!("inputs.rs");
    let at = SRC.find("pub(crate) async fn token_choices(").unwrap();
    let body = &SRC[at..at + 3000];
    assert!(body.contains("trusted_named_tokens("));
    assert!(body.contains(".filter(|a| !held_only.contains(a) || names.contains_key(a))"));
    assert!(!SRC.contains("tokens_from_balances_json"));
}

/// HyperEVM's listed `USD₮0` answers to its symbol and to `USDT0` only at its
/// pinned address; a lookalike at another address is never resolved as it.
#[test]
fn a_listed_alias_answers_only_for_its_pinned_address() {
    let usdt0 = "0xb8ce59fc3717ada4c02eadf9682a9e934f625ebb";
    let usdc = "0xb88339cb7199b77e23db6e890353e22632ba630f";
    let pinned = TokenChoice {
        aliases: &["USDT0"],
        ..choice(usdt0, "USD₮0")
    };
    let choices = [choice(usdc, "USDC"), pinned.clone()];
    for wanted in ["USD₮0", "USDT0", "usdt0"] {
        assert_eq!(
            pick_token(wanted, "HyperEVM", &choices).unwrap(),
            a(usdt0),
            "{wanted}"
        );
    }
    assert!(pick_token("USDT", "HyperEVM", &choices).is_err());
    // A different address calling itself USDT0 (flagged by contract_name)
    // is never picked as the listed token.
    let fake = TokenChoice {
        lookalike: true,
        ..choice(HELD, "USDT0")
    };
    let e = pick_token("USDT0", "HyperEVM", &[choice(usdc, "USDC"), fake.clone()]).unwrap_err();
    assert!(e.contains("Orbit won't pick it by name"), "{e}");
    let e = pick_token("USDT0", "HyperEVM", &[pinned, fake]).unwrap_err();
    assert!(e.contains("more than one"), "{e}");
    // The same alias on a choice without the pin answers nothing.
    assert!(pick_token("USDT0", "HyperEVM", &[choice(HELD, "USD-X")]).is_err());
}
