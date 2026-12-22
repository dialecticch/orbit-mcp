//! Adversarial cases for chat aggregation: Core holdings counted once, equity only, never notional;
//! partial on stale, unpriced, disagreeing or non-USD input.
use super::super::hypercore_account::{
    AccountIdentity, AccountKind, AccountMode, EquityCheck, Freshness, PerpAccount, PerpPosition,
    Provenance, SpotBalance, Surface,
};
use super::super::hypercore_evm::QuoteUsd;
use super::*;
use crate::portfolio::Signed;
use alloy::primitives::{Address, B256};

fn prov(fresh: bool) -> Option<Provenance> {
    Some(Provenance {
        endpoint: "info",
        observed_at_ms: 1,
        source_time_ms: None,
        freshness: if fresh {
            Freshness::Fresh
        } else {
            Freshness::Stale
        },
    })
}
fn quote(rate: &str) -> Option<QuoteUsd> {
    Some(QuoteUsd {
        quote_token: 0,
        quote_token_id: "0x06".into(),
        quote_contract: Address::repeat_byte(7),
        module: Address::repeat_byte(8),
        usd_per_quote_unit: rate.into(),
        block: 1,
        block_hash: B256::ZERO,
        observed_at_ms: 1,
        source: "configured_module_oracle_reference_usd",
        basis: "core_linked_contract",
    })
}
fn spot(coin: &str, token: u64, value_usd: Option<&str>, counts: bool) -> SpotBalance {
    SpotBalance {
        evm_link: None,
        value_usd: value_usd.map(str::to_string),
        usd_value_issue: None,
        valuation: None,
        valuation_issue: None,
        token,
        coin: coin.into(),
        total_units: "5.0".into(),
        held_units: "0".into(),
        counts_toward_nav: counts,
        overlap_reason: if counts {
            None
        } else {
            Some("Counted in perp equity (unified account)")
        },
    }
}
fn perps(
    equity: Option<&str>,
    positions: bool,
    fresh: bool,
    check: Option<&'static str>,
) -> PerpAccount {
    PerpAccount {
        positions: Surface {
            provenance: prov(fresh),
            rows: if positions {
                vec![PerpPosition {
                    coin: "ETH".into(),
                    signed_size: "-1.5".into(),
                    notional_usd: Some("4500.0".into()),
                    entry_price_usd: Some("3000".into()),
                    unrealized_pnl_usd: Some("-55.00".into()),
                    liquidation_price_usd: None,
                    mark_price_usd: None,
                    leverage: None,
                    margin_used_usd: None,
                    funding_paid_usd: None,
                    return_on_equity_pct: None,
                    max_leverage: None,
                    perp_index: None,
                }]
            } else {
                vec![]
            },
            complete: true,
            issues: vec![],
            source: "fresh",
        },
        reported_equity_usd: equity.map(str::to_string),
        withdrawable_usd: equity.map(str::to_string),
        margin_used_usd: Some("0.50".into()),
        counts_toward_nav: true,
        overlap_reason: None,
        equity_check: check.map(|status| EquityCheck {
            status,
            precompile_usd: Some("1.0".into()),
            block: Some(100),
            reason: None,
        }),
        gross_notional_usd: None,
        account_leverage: None,
        funding_paid_usd: None,
        positions_source: "fresh",
        positions_observed_at_ms: Some(1),
        rate_limited_until_ms: None,
    }
}
fn scope(
    q: Option<QuoteUsd>,
    spot_rows: Vec<SpotBalance>,
    spot_fresh: bool,
    perp: PerpAccount,
    issues: Vec<&'static str>,
) -> ManagedCore {
    ManagedCore {
        price_source: None,
        safe: "hyper".into(),
        safe_address: Address::repeat_byte(2),
        chain_id: 999,
        source: "info",
        ownership_basis: "configured",
        accounts: vec![CoreSnapshot {
            spot_subtotal_usd: None,
            quote_usd: q,
            account: AccountIdentity::configured(
                "0x2222222222222222222222222222222222222222",
                AccountKind::Master,
            )
            .unwrap(),
            mode: AccountMode::Default,
            mode_provenance: None,
            mode_issues: vec![],
            spot: Surface {
                provenance: prov(spot_fresh),
                rows: spot_rows,
                complete: true,
                issues: vec![],
                source: "fresh",
            },
            native_perps: perp,
            // Unrelated to this aggregation suite; always absent here so these cases stay about
            // equity counting.
            open_orders: Surface {
                provenance: None,
                rows: vec![],
                complete: false,
                issues: vec![],
                source: "unavailable",
            },
            venues: vec![],
            combined_nav_usd: None,
            aggregation_status: "separate_surfaces_unreconciled",
        }],
        transfer_observations: vec![],
        forwarder_escrow: None,
        issues,
        token_issues: vec![],
    }
}
fn usd(s: &str) -> Signed {
    Signed::parse_humanized(s, 18).unwrap()
}

#[test]
fn margin_counted_once_equity_only_never_notional() {
    let s = scope(
        quote("1.00"),
        vec![spot("USDC", 0, Some("5.00"), true)],
        true,
        perps(Some("1.0"), true, true, Some("agrees")),
        vec![],
    );
    let (total, partial) = counted_core_usd(&[s]);
    assert_eq!(
        total,
        Some(usd("6")),
        "5 spot + 1 equity; notional 4500 never enters"
    );
    assert!(!partial);
    // One balance in the exchange's unified mode: the spot USDC holds the perp margin.
    let mut unified = scope(
        quote("1.00"),
        vec![spot("USDC", 0, Some("5.00"), true)],
        true,
        perps(Some("1.0"), true, true, Some("agrees")),
        vec![],
    );
    let account = &mut unified.accounts[0];
    account.mode = AccountMode::UnifiedAccount;
    apply_overlap(
        &account.mode,
        &mut account.spot.rows,
        &mut account.native_perps,
    );
    let (total, partial) = counted_core_usd(&[unified]);
    assert_eq!(
        total,
        Some(usd("5")),
        "the spot balance once; the perp value is part of it"
    );
    assert!(!partial);
}

#[test]
fn disagreeing_equity_check_excludes_equity_and_marks_partial() {
    let s = scope(
        quote("1.00"),
        vec![spot("USDC", 0, Some("5.00"), true)],
        true,
        perps(Some("1.0"), true, true, Some("disagrees")),
        vec![],
    );
    let (total, partial) = counted_core_usd(&[s]);
    assert_eq!(
        total,
        Some(usd("5")),
        "equity that disagrees with the pinned precompile is not counted"
    );
    assert!(partial);
}

#[test]
fn stale_unpriced_missing_equity_and_scope_issues_are_partial_never_closed() {
    let stale = scope(
        quote("1.00"),
        vec![spot("USDC", 0, Some("5.00"), true)],
        false,
        perps(Some("1.0"), false, true, None),
        vec![],
    );
    assert!(
        counted_core_usd(&[stale]).1,
        "stale spot provenance is partial"
    );
    let no_quote = scope(
        None,
        vec![spot("USDC", 0, Some("5.00"), true)],
        true,
        perps(Some("1.0"), false, true, None),
        vec![],
    );
    let (total, partial) = counted_core_usd(&[no_quote]);
    assert!(partial, "no module oracle: quote units are not USD");
    assert_eq!(
        total,
        Some(usd("1")),
        "only the equity enters without a USD quote"
    );
    let unpriced = scope(
        quote("1.00"),
        vec![spot("HYPE", 150, None, true)],
        true,
        perps(None, false, true, None),
        vec![],
    );
    let (total, partial) = counted_core_usd(&[unpriced]);
    assert!(partial);
    assert_eq!(total, Some(Signed::ZERO));
    let notional_only = scope(
        quote("1.00"),
        vec![spot("USDC", 0, Some("5.00"), true)],
        true,
        perps(None, true, true, None),
        vec![],
    );
    let (total, partial) = counted_core_usd(&[notional_only]);
    assert_eq!(
        total,
        Some(usd("5")),
        "positions without equity add nothing, never 4500"
    );
    assert!(partial, "missing equity with open positions is partial");
    let issues = scope(
        quote("1.00"),
        vec![],
        true,
        perps(None, false, true, None),
        vec!["ownership_unverified"],
    );
    assert!(counted_core_usd(&[issues]).1);
}

#[test]
fn quote_rate_converts_units_and_a_short_keeps_its_sign_in_the_row() {
    let s = scope(
        quote("0.99"),
        vec![spot("USDC", 0, Some("4.95"), true)],
        true,
        perps(Some("1.0"), true, true, Some("agrees")),
        vec![],
    );
    assert_eq!(counted_core_usd(&[s]).0, Some(usd("5.95")));
    let p = perps(Some("1.0"), true, true, None);
    assert!(p.positions.rows[0].signed_size.starts_with('-'));
    assert_eq!(
        p.positions.rows[0].notional_usd.as_deref(),
        Some("4500.0"),
        "notional shown on the row, never counted"
    );
}
