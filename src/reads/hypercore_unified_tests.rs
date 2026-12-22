//! Every account mode counts its USDC exactly once. The two recordings are public account answers
//! with the address left out; `exchange_account_value` is Hyperliquid's own figure (`portfolio`)
//! for the same account at the same moment.
use super::super::hypercore_evm::{QuoteUsd, apply_quote};
use super::super::hypercore_prices::SpotPrices;
use super::*;
use crate::portfolio::Signed;

const SAFE: &str = "0x2222222222222222222222222222222222222222";
const NOW: u64 = 1_000_000_000;

fn recording(body: &str) -> Value {
    serde_json::from_str(body).unwrap()
}
fn unified() -> Value {
    recording(include_str!(
        "../../tests/fixtures/real/hyperliquid/account_unified.json"
    ))
}
fn portfolio_margin() -> Value {
    recording(include_str!(
        "../../tests/fixtures/real/hyperliquid/account_portfolio_margin.json"
    ))
}

/// The account as the live read builds it: parsed, priced (HYPE at `hype`), USDC at one dollar.
fn read(mode: Option<&Value>, spot: &Value, perps: &Value, hype: &str) -> ManagedCore {
    let mut perps = perps.clone();
    perps["time"] = json!(NOW - 1_000);
    let obs = |body| Observation {
        queried_account: SAFE,
        observed_at_ms: NOW - 1_000,
        body,
    };
    let mut account = parse_account(
        AccountIdentity::configured(SAFE, AccountKind::Master).unwrap(),
        mode.map(obs).as_ref(),
        Some(&obs(spot)),
        Some(&obs(&perps)),
        NOW,
        60_000,
    );
    let mut market = super::super::hypercore_prices::test_market();
    market[1][107]["markPx"] = json!(hype);
    SpotPrices::parse(Some(&market), NOW - 1_000, NOW).apply(&mut account);
    apply_quote(
        &mut account,
        QuoteUsd {
            quote_token: 0,
            quote_token_id: "0x6d1e7cde53ba9467b783cb7c530ce054".into(),
            quote_contract: Address::repeat_byte(7),
            module: Address::repeat_byte(8),
            usd_per_quote_unit: "1".into(),
            block: 1,
            block_hash: alloy::primitives::B256::ZERO,
            observed_at_ms: NOW,
            source: "configured_module_oracle_reference_usd",
            basis: "core_linked_contract",
        },
    );
    ManagedCore {
        price_source: None,
        safe: "hyper".into(),
        safe_address: Address::repeat_byte(2),
        chain_id: 999,
        source: "info",
        ownership_basis: "configured",
        accounts: vec![account],
        transfer_observations: vec![],
        forwarder_escrow: None,
        issues: vec![],
        token_issues: vec![],
    }
}
fn total(scope: &ManagedCore) -> (Signed, CoreSleeves) {
    let s = core_sleeves(std::slice::from_ref(scope), NOW);
    (Signed::sum([s.spot, s.perps]), s)
}
fn usd(text: &str) -> Signed {
    Signed::parse_humanized(text, 18).unwrap()
}
/// |a - b| in USD, on the 18-decimal basis.
fn apart(a: Signed, b: Signed) -> alloy::primitives::U256 {
    Signed::sum([a, Signed::with_is_debt(b.abs(), !b.is_negative())]).abs()
}
fn spot_usdc(total: &str) -> Value {
    json!({"balances":[{"coin":"USDC","token":0,"total":total,"hold":"0.0"}]})
}
fn flat(value: &str) -> Value {
    json!({"marginSummary":{"accountValue":value},"assetPositions":[]})
}

#[test]
fn a_unified_account_counts_the_whole_balance_once_like_the_exchange_does() {
    let r = unified();
    let scope = read(Some(&r["mode"]), &r["spot"], &r["perps"], "64");
    let (total, s) = total(&scope);
    let exchange = usd(r["exchange_account_value"].as_str().unwrap());
    assert!(
        apart(total, exchange) <= usd("0.01").abs(),
        "{} vs {}",
        total.humanize(18),
        exchange.humanize(18)
    );
    assert!(!s.partial, "{:?}", s.notes);
    // The recording really separates the rules: open profit and a perp value far from the total.
    let perp = &scope.accounts[0].native_perps;
    assert!(usd(perp.reported_equity_usd.as_deref().unwrap()).abs() > usd("20000").abs());
    assert!(!perp.positions.rows.is_empty() && !perp.counts_toward_nav);
}

#[test]
fn portfolio_margin_subtracts_borrowed_usdc_and_never_adds_the_perp_value() {
    let r = portfolio_margin();
    let scope = read(
        Some(&r["mode"]),
        &r["spot"],
        &r["perps"],
        r["hype_mid"].as_str().unwrap(),
    );
    let usdc = &scope.accounts[0].spot.rows[0];
    assert!(usdc.total_units.starts_with('-') && usdc.held_units.starts_with('-'));
    assert_eq!(usdc.value_usd.as_deref(), Some("-219.5093116"));
    let (total, s) = total(&scope);
    let exchange = usd(r["exchange_account_value"].as_str().unwrap());
    // The mid was read a few minutes before the account, so allow 0.1%; the perp value alone is
    // over a third of the total.
    assert!(
        apart(total, exchange) <= exchange.abs() / alloy::primitives::U256::from(1_000),
        "{} vs {}",
        total.humanize(18),
        exchange.humanize(18)
    );
    assert!(!s.partial, "{:?}", s.notes);
}

#[test]
fn separate_modes_still_add_spot_and_perp_equity() {
    for mode in ["default", "disabled"] {
        let (total, s) = total(&read(
            Some(&json!(mode)),
            &spot_usdc("5.0"),
            &flat("12.0"),
            "64",
        ));
        assert_eq!(total, usd("17"), "{mode}");
        assert!(!s.partial, "{mode}: {:?}", s.notes);
    }
}

#[test]
fn a_mode_that_cannot_say_leaves_spot_usdc_out_and_says_the_total_is_partial() {
    for mode in [
        None,
        Some(json!("aModeOrbitDoesNotKnow")),
        Some(json!("dexAbstraction")),
    ] {
        let (sum, s) = total(&read(mode.as_ref(), &spot_usdc("5.0"), &flat("12.0"), "64"));
        assert_eq!(sum, usd("12"), "{mode:?}");
        assert!(s.partial && s.left_out, "{mode:?}");
        assert!(
            s.notes.iter().any(|n| n.contains("spot USDC")),
            "{:?}",
            s.notes
        );
        // No spot USDC: the mode changes nothing.
        let (sum, s) = total(&read(mode.as_ref(), &spot_usdc("0.0"), &flat("12.0"), "64"));
        assert_eq!(sum, usd("12"), "{mode:?}");
        assert!(!s.partial, "{mode:?}: {:?}", s.notes);
    }
}

#[test]
fn an_unreadable_spot_answer_never_passes_for_an_empty_account() {
    for spot in [
        json!({"unexpected": true}),
        json!({"balances":[{"coin":"USDC","token":0,"total":"abc","hold":"0.0"}]}),
        json!({"balances":[
            {"coin":"USDC","token":0,"total":"5.0","hold":"0.0"},
            {"coin":"USDC","token":0,"total":"6.0","hold":"0.0"}]}),
    ] {
        let (sum, s) = total(&read(
            Some(&json!("unifiedAccount")),
            &spot,
            &flat("12.0"),
            "64",
        ));
        assert!(sum.is_zero());
        assert!(s.partial && s.left_out, "{spot}");
        assert!(
            s.notes.iter().any(|n| n.contains("couldn't be read")),
            "{:?}",
            s.notes
        );
    }
}

#[test]
fn a_cached_mode_or_surface_takes_the_same_rule() {
    let mut cache = BTreeMap::new();
    let mode = json!("unifiedAccount");
    let mut first = read(Some(&mode), &spot_usdc("50.0"), &flat("12.0"), "64");
    reconcile(&mut first, &mut cache, "k");
    // Only the mode fails: it comes from the last good read, and the perp value is still not added.
    let mut second = read(None, &spot_usdc("50.0"), &flat("12.0"), "64");
    assert_eq!(second.accounts[0].mode, AccountMode::Unknown);
    reconcile(&mut second, &mut cache, "k");
    assert_eq!(second.accounts[0].mode, AccountMode::UnifiedAccount);
    assert_eq!(total(&second).0, usd("50"));
    // The account has since moved to separate balances; the cached perps follow the mode read now.
    let mut third = read(
        Some(&json!("disabled")),
        &spot_usdc("50.0"),
        &flat("12.0"),
        "64",
    );
    third.accounts[0].native_perps =
        parse_perps(&third.accounts[0].account.clone(), None, NOW, 60_000);
    reconcile(&mut third, &mut cache, "k");
    let perps = &third.accounts[0].native_perps;
    assert!(perps.positions.source == "cached" && perps.counts_toward_nav);
    assert_eq!(total(&third).0, usd("62"));
}

#[test]
fn the_summary_says_where_a_unified_accounts_margin_is_counted() {
    let r = unified();
    let scope = [read(Some(&r["mode"]), &r["spot"], &r["perps"], "64")];
    let sleeves = crate::portfolio::sleeves::sleeves(&[], &scope, NOW);
    let first = &crate::portfolio::sleeves::summary(&sleeves, &scope)[0];
    assert!(
        first.contains("account is unified") && first.contains("counted in spot"),
        "{first}"
    );
    let separate = [read(
        Some(&json!("disabled")),
        &r["spot"],
        &r["perps"],
        "64",
    )];
    let sleeves = crate::portfolio::sleeves::sleeves(&[], &separate, NOW);
    assert!(!crate::portfolio::sleeves::summary(&sleeves, &separate)[0].contains("unified"));
}

/// Money that could not be read gives a history point without a value, never a smaller one.
#[test]
fn an_unread_part_gives_no_history_value() {
    let value = |scope: &ManagedCore| counted_core_usd(std::slice::from_ref(scope)).0;
    let standard = json!("default");
    let whole = || read(Some(&standard), &spot_usdc("100"), &flat("50"), "64");
    assert_eq!(value(&whole()), Some(usd("150")));
    assert_eq!(counted_core_usd(&[]).0, None);
    assert_eq!(value(&timed_out("hyper", Address::repeat_byte(2))), None);

    let mut spot = whole();
    spot.accounts[0].spot.source = "unavailable";
    spot.accounts[0].spot.rows.clear();
    assert_eq!(value(&spot), None);

    let mut perps = whole();
    perps.accounts[0].native_perps.positions.source = "unavailable";
    perps.accounts[0].native_perps.reported_equity_usd = None;
    assert_eq!(value(&perps), None);
    let sleeves = core_sleeves(std::slice::from_ref(&perps), NOW);
    assert!(sleeves.left_out, "missing, not only estimated");

    // Answers that arrive without the figures in them.
    let no_equity = read(
        Some(&standard),
        &spot_usdc("100"),
        &json!({"assetPositions":[]}),
        "64",
    );
    let sleeves = core_sleeves(std::slice::from_ref(&no_equity), NOW);
    assert!(sleeves.partial && sleeves.left_out, "{:?}", sleeves.notes);
    assert_eq!(value(&no_equity), None);
    let no_balances = read(Some(&standard), &json!({}), &flat("50"), "64");
    assert_eq!(value(&no_balances), None);
    let no_mode = read(None, &spot_usdc("100"), &flat("50"), "64");
    assert_eq!(value(&no_mode), None);
}

/// In the unified modes spot holds the money, so unread perps leave nothing out.
#[test]
fn a_unified_account_keeps_its_value_when_only_perps_are_unread() {
    let r = unified();
    let mut scope = read(Some(&r["mode"]), &r["spot"], &r["perps"], "64");
    let before = counted_core_usd(std::slice::from_ref(&scope)).0;
    scope.accounts[0].native_perps.positions.source = "unavailable";
    let (after, partial) = counted_core_usd(std::slice::from_ref(&scope));
    assert!(before.is_some());
    assert_eq!(after, before);
    assert!(partial);
}

#[test]
fn an_answer_without_a_position_list_is_not_no_open_positions() {
    let standard = json!("default");
    let listed = read(Some(&standard), &spot_usdc("1"), &flat("50"), "64");
    assert!(positions_read(&listed.accounts[0].native_perps));
    let missing = read(
        Some(&standard),
        &spot_usdc("1"),
        &json!({"marginSummary":{"accountValue":"50"}}),
        "64",
    );
    assert!(!positions_read(&missing.accounts[0].native_perps));
}
