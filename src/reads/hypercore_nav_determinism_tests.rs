//! Core spot NAV determinism: a HYPE row's USD value is the quote amount times the oracle rate, and
//! a 19-decimal product must not be refused by the 18-decimal NAV parser, which would drop the row
//! from `nav.amount` while it still shows `counts_toward_nav`.
use super::super::hypercore_account::{
    AccountIdentity, AccountKind, AccountMode, PerpAccount, Provenance, SpotBalance, Surface,
};
use super::super::hypercore_evm::{QuoteUsd, USD_DECIMALS, apply_quote};
use super::super::hypercore_prices::SpotValuation;
use super::*;
use crate::portfolio::Signed;
use alloy::primitives::{Address, B256};

const USDC_TOKEN_ID: &str = "0x6d1e7cde53ba9467b783cb7c530ce054";
const RATE: &str = "0.99984706";

/// (perp equity, HYPE amount in quote units, HYPE USD value as originally reported).
const READS: [(&str, &str, &str); 8] = [
    ("5.824019", "1.58772909715", "1.587486269861881879"),
    ("5.824431", "1.58779092862", "1.5875480918753768572"),
    ("5.814247", "1.58711078245", "1.586868049726932097"),
    ("5.823964", "1.58797642303", "1.5877335579158617918"),
    ("5.823289", "1.58826496989", "1.5880220606455050234"),
    ("5.918721", "1.59205730005", "1.591813810806530353"),
    ("5.919876", "1.59160386927", "1.5913604493742338462"),
    ("5.908716", "1.59082067065", "1.590577370536630789"),
];

fn fresh(at: u64) -> Option<Provenance> {
    Some(Provenance {
        endpoint: "info",
        observed_at_ms: at,
        source_time_ms: None,
        freshness: Freshness::Fresh,
    })
}

fn quote() -> QuoteUsd {
    QuoteUsd {
        quote_token: 0,
        quote_token_id: USDC_TOKEN_ID.into(),
        quote_contract: Address::repeat_byte(7),
        module: Address::repeat_byte(8),
        usd_per_quote_unit: RATE.into(),
        block: 49_243_540,
        block_hash: B256::repeat_byte(1),
        observed_at_ms: 2_000,
        source: "configured_module_oracle_reference_usd",
        basis: "package_declared_reference",
    }
}

fn row(coin: &str, token: u64, units: &str, amount_quote: &str) -> SpotBalance {
    SpotBalance {
        evm_link: None,
        value_usd: None,
        usd_value_issue: None,
        valuation: Some(SpotValuation {
            amount_quote: amount_quote.into(),
            quote_coin: "USDC".into(),
            quote_token: 0,
            quote_token_id: USDC_TOKEN_ID.into(),
            base_token_id: USDC_TOKEN_ID.into(),
            market_index: None,
            mark_quote_per_unit: "1".into(),
            observed_at_ms: 1_900,
            source: "spotMetaAndAssetCtxs",
            status: "indicative_quote_units_not_usd",
        }),
        valuation_issue: None,
        token,
        coin: coin.into(),
        total_units: units.into(),
        held_units: "0.0".into(),
        counts_toward_nav: true,
        overlap_reason: None,
    }
}

fn perps(equity: &str) -> PerpAccount {
    PerpAccount {
        positions: Surface {
            provenance: fresh(1_900),
            rows: vec![],
            complete: true,
            issues: vec![],
            source: "fresh",
        },
        reported_equity_usd: Some(equity.into()),
        withdrawable_usd: Some("0.0".into()),
        margin_used_usd: Some("6.753854".into()),
        counts_toward_nav: true,
        overlap_reason: None,
        equity_check: None,
        gross_notional_usd: None,
        account_leverage: None,
        funding_paid_usd: None,
        positions_source: "fresh",
        positions_observed_at_ms: Some(1_900),
        rate_limited_until_ms: None,
    }
}

/// One HyperEVM Safe's Core read: default mode, spot USDC and HYPE (HYPE with its native EVM link),
/// perp equity, valued through the same `apply` the live read runs.
pub(crate) fn read(equity: &str, hype_quote: &str) -> ManagedCore {
    let mut account = CoreSnapshot {
        spot_subtotal_usd: None,
        quote_usd: None,
        account: AccountIdentity::configured(
            "0x5afe00000000000000000000000000000000c001",
            AccountKind::Master,
        )
        .unwrap(),
        mode: AccountMode::Default,
        mode_provenance: fresh(1_900),
        mode_issues: vec![],
        spot: Surface {
            provenance: fresh(1_900),
            rows: vec![
                row("USDC", 0, "1.485", "1.485"),
                row("HYPE", 150, "0.02061049", hype_quote),
            ],
            complete: true,
            issues: vec![],
            source: "fresh",
        },
        native_perps: perps(equity),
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
    };
    apply_quote(&mut account, quote());
    ManagedCore {
        price_source: None,
        safe: "hyperevm-safe".into(),
        safe_address: Address::repeat_byte(2),
        chain_id: 999,
        source: "info",
        ownership_basis: "configured",
        accounts: vec![account],
        transfer_observations: vec![],
        forwarder_escrow: None,
        issues: vec!["core_linked_decimals_unavailable"],
        token_issues: vec![],
    }
}

fn usd(text: &str) -> Signed {
    Signed::parse_humanized(text, 18).unwrap()
}

/// The `nav.amount` the portfolio answer reports for this Safe alone (no EVM
/// documents: the EVM side is exact and zero, so the total is Core's).
fn nav(core: &ManagedCore) -> String {
    crate::portfolio::sleeves::sleeves(&[], std::slice::from_ref(core), 2_000)
        .total
        .expect("an exact total")
        .humanize(18)
}

/// The consistency rule: the counted Core value is exactly perp equity plus
/// the sum of the counted spot rows, and the spot subtotal the row list shows
/// is that same sum.
fn assert_consistent(core: &ManagedCore) {
    let sleeves = core_sleeves(std::slice::from_ref(core), 2_000);
    let account = &core.accounts[0];
    let counted: Vec<Signed> = account
        .spot
        .rows
        .iter()
        .filter(|r| r.counts_toward_nav)
        .map(|r| {
            let text = r.value_usd.as_deref().expect("a counted row is valued");
            let decimals = text.split_once('.').map_or(0, |(_, f)| f.len());
            assert!(
                decimals <= USD_DECIMALS,
                "{} is valued beyond the NAV basis: {text}",
                r.coin
            );
            usd(text)
        })
        .collect();
    let spot = Signed::sum(counted.iter().copied());
    assert_eq!(
        sleeves.spot, spot,
        "every counted row is in the spot sleeve"
    );
    assert_eq!(
        usd(account.spot_subtotal_usd.as_deref().unwrap()),
        spot,
        "spot_subtotal_usd is the sum of the counted rows"
    );
    let equity = usd(account.native_perps.reported_equity_usd.as_deref().unwrap());
    assert_eq!(sleeves.perps, equity);
    assert_eq!(
        usd(&nav(core)),
        Signed::sum([equity, spot]),
        "nav = perp equity + counted spot"
    );
    assert!(
        !sleeves.notes.iter().any(|n| n.contains("estimate")),
        "no counted row falls out as an estimate: {:?}",
        sleeves.notes
    );
}

#[test]
fn every_tester_read_counts_hype_and_stays_consistent() {
    for (equity, hype_quote, seen) in READS {
        let core = read(equity, hype_quote);
        let hype = &core.accounts[0].spot.rows[1];
        // The value is on the 18-decimal basis (rounded down).
        let expected = super::super::hypercore_prices::truncate_scale(seen, 18).unwrap();
        assert_eq!(hype.value_usd.as_deref(), Some(expected.as_str()));
        assert_consistent(&core);
    }
}

#[test]
fn the_reads_that_dropped_hype_had_nineteen_decimals() {
    // 4 of the 8 products carry 19 decimals, which the 18-decimal NAV parser refuses.
    let long: Vec<&str> = READS
        .iter()
        .filter(|(_, _, seen)| Signed::parse_humanized(seen, 18).is_err())
        .map(|(_, _, seen)| *seen)
        .collect();
    assert_eq!(long.len(), 4, "{long:?}");
    // Each of them counts by its own rounded-down value.
    for seen in long {
        assert!(counted_usd(seen).is_some(), "{seen}");
    }
}

#[test]
fn the_same_input_gives_the_same_nav_every_time() {
    let usdc = usd("1.4847728841");
    for (equity, hype_quote, _) in READS {
        let first = nav(&read(equity, hype_quote));
        for _ in 0..200 {
            assert_eq!(nav(&read(equity, hype_quote)), first);
        }
        // Every read has HYPE inside: nav minus perp equity minus spot USDC is the HYPE value
        // (about 1.59), never zero.
        let hype = Signed::sum([
            usd(&first),
            Signed::debt(usd(equity).abs()),
            Signed::debt(usdc.abs()),
        ]);
        assert!(
            Signed::sum([hype, Signed::debt(usd("1.5").abs())]).is_positive(),
            "HYPE is missing from nav {first} (equity {equity})"
        );
    }
}

#[test]
fn a_cached_value_beyond_the_basis_still_counts() {
    // A cached read keeps its 19-decimal value; the sum rounds it down instead of dropping the row.
    let mut core = read(READS[1].0, READS[1].1);
    core.accounts[0].spot.rows[1].value_usd = Some(READS[1].2.into());
    let sleeves = core_sleeves(std::slice::from_ref(&core), 2_000);
    assert_eq!(
        sleeves.spot,
        Signed::sum([usd("1.4847728841"), usd("1.587548091875376857")])
    );
    assert!(!sleeves.notes.iter().any(|n| n.contains("estimate")));
}

#[test]
fn truncation_rounds_down_and_keeps_short_values() {
    use super::super::hypercore_prices::truncate_scale;
    assert_eq!(
        truncate_scale("1.5875480918753768572", 18).as_deref(),
        Some("1.587548091875376857")
    );
    assert_eq!(
        truncate_scale("1.4847728841", 18).as_deref(),
        Some("1.4847728841")
    );
    assert_eq!(
        truncate_scale("2.0000000000000000009", 18).as_deref(),
        Some("2")
    );
    assert_eq!(truncate_scale("7", 18).as_deref(), Some("7"));
    assert!(truncate_scale("-1.5", 18).is_none());
    assert!(truncate_scale("1e2", 18).is_none());
}
