//! The rows the paired page gets, against the owner page's own. `portalHoldings.json` holds the
//! portfolio answer and the rows made from it; web/src/console/portalHoldings.test.ts runs the first
//! through the owner page's model and compares the totals. Regenerate it with
//! `ORBIT_WRITE_FIXTURES=1 cargo test --lib portal_holdings`.

use serde_json::{Value, json};

use super::*;
use crate::reads::hypercore_holdings::reading;

const NOW: i64 = 1_797_885_600;
const FIXTURE: &str = "src/owner/web/src/console/fixtures/portalHoldings.json";

fn addr(b: u8) -> Address {
    Address::repeat_byte(b)
}

fn doc(name: &str, chain: &str, nav: &str, idle: Value, positions: Value, moving: Value) -> Value {
    json!({"machine": name, "chain": chain, "as_of": "2026-12-21T20:00:00Z", "block": 1,
        "data_age_seconds": 0,
        "nav": {"amount": nav, "currency": ORACLE_REFERENCE_CURRENCY, "decimals": 18},
        "idle_balances": idle, "positions": positions, "bridges_in_flight": moving,
        "guardrails": {"operating_mode": "OPEN", "max_swap_loss_bps": 0, "paused": false,
            "suspended": false, "max_pos_increase_loss_bps": 0, "max_pos_decrease_loss_bps": 0,
            "instr_cooldown_s": 0, "root": "0x0", "root_matches_local_rootfile": true},
        "warnings": []})
}

fn token(symbol: &str, b: u8, amount: &str, value: Option<&str>) -> Value {
    json!({"token": symbol, "amount": amount, "address": format!("{:#x}", addr(b)),
        "quantity_unit": symbol, "value": value, "registered_in": "both"})
}

fn position(id: &str, name: &str, value: &str, debt: bool, group: Option<&str>) -> Value {
    json!({"position_id": id, "label": format!("x.{id}"), "description": "", "value": value,
        "valuation_source": "accounting_instruction", "is_debt": debt, "group_id": "0",
        "last_accounted_block": 1, "protocol": "aavev3", "display_label": name,
        "holding_id": group, "holding_label": group.map(|_| "Aave account"),
        "quantity": value, "quantity_unit": "USDC"})
}

fn wallet(name: &str, chain: u64, b: u8, doc: Option<Value>) -> WalletReading {
    WalletReading {
        name: name.into(),
        chain: Some(chain),
        safe: addr(b),
        owned: true,
        doc: doc.map(|d| serde_json::from_value(d).unwrap()),
        hyperliquid: None,
    }
}

fn base(nav: &str, extra: Option<Value>, moving: Value) -> Value {
    let mut idle = vec![
        token("USDC", 0x11, "1000.5", Some("1000.25")),
        token("WETH", 0x12, "0.1", Some("300")),
        token("DUST", 0x13, "0", Some("0")),
    ];
    idle.extend(
        extra
            .into_iter()
            .flat_map(|e| e.as_array().unwrap().clone()),
    );
    doc(
        "main",
        "base",
        nav,
        json!(idle),
        json!([
            position("7", "USDC lent on Aave", "500", false, Some("aave")),
            position("8", "USDC borrowed on Aave", "200", true, Some("aave")),
            position("9", "Morpho vault", "300.5", false, None),
        ]),
        moving,
    )
}

/// (the portfolio answer, the rows made from the same readings)
fn case(base_doc: Value, borrowed_and_unread_venue: bool) -> (Value, Holdings) {
    let hyper = doc(
        "trading",
        "hyperevm",
        "40",
        json!([token("WHYPE", 0x21, "1", Some("40"))]),
        json!([]),
        json!([]),
    );
    let mut core =
        crate::reads::hypercore::hypercore_nav_determinism_tests::read("5.824019", "1.58772909715");
    core.issues.clear();
    core.safe = "trading".into();
    core.safe_address = addr(2);
    if borrowed_and_unread_venue {
        let account = &mut core.accounts[0];
        // Borrowed USDC, as a portfolio margin account reports it.
        let mut owed = account.spot.rows[0].clone();
        (owed.token, owed.coin) = (0, "USDC".into());
        owed.total_units = "-12.5".into();
        owed.value_usd = Some("-12.25".into());
        account.spot.rows.retain(|r| r.token != 0);
        account.spot.rows.push(owed);
        let mut perps = account.native_perps.clone();
        perps.positions.rows.clear();
        perps.positions.source = "unavailable";
        perps.positions_source = "unavailable";
        perps.reported_equity_usd = None;
        perps.withdrawable_usd = None;
        perps.margin_used_usd = None;
        account.venues = vec![crate::reads::hypercore_account::VenueAccount {
            venue: "xyz".into(),
            dex: 1,
            perps,
        }];
    }
    let mut trading = wallet("trading", 999, 2, Some(hyper.clone()));
    trading.hyperliquid = Some(reading(&core, 2_000));
    let rows = holdings(
        &[wallet("main", 8453, 1, Some(base_doc.clone())), trading],
        NOW,
    );
    let shown = |mut d: Value, chain: u64, b: u8| {
        d["safe"] = d["machine"].clone();
        d["safe_address"] = json!(format!("{:#x}", addr(b)));
        d["chain_id"] = json!(chain);
        d["accounting_basis"] = json!("oracle_reference_usd");
        d
    };
    let answer = json!({
        "safes": [shown(base_doc, 8453, 1), shown(hyper, 999, 2)],
        "global": {"nav": {"in_flight_double_count_risk": {"amount": "0", "ops": []}}},
        "core_accounts": [core],
    });
    (answer, rows)
}

fn complete() -> (Value, Holdings) {
    case(base("1900.75", None, json!([])), false)
}

fn partial() -> (Value, Holdings) {
    let mut old = token("OLD", 0x14, "10", None);
    old["indicative_value"] = json!({"amount": "12.5", "age_seconds": 600,
        "source": "last_good_module_oracle_display_only",
        "price": {"raw": "0x1", "block": 1, "observed_unix": NOW - 600, "identity": {
            "chain": "base", "safe": addr(1), "module": addr(9), "token": addr(0x14),
            "currency": Address::ZERO, "token_decimals": 18, "currency_decimals": 18}}});
    let extra = json!([old, token("NEW", 0x15, "3", None)]);
    let moving = json!([{"op_id": "0xAB", "bridge": "cctp", "dest_chain": "arbitrum",
        "dest_chain_id": 42161, "token": format!("{:#x}", addr(0x11)), "amount_raw": "50000000",
        "state": "sent", "sent_unix": NOW - 60, "value_raw": "50000000000000000000"}]);
    case(base("unverifiable", Some(extra), moving), true)
}

fn find<'a>(h: &'a Holdings, name: &str) -> &'a Holding {
    h.rows
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("{name}: {:?}", h.rows))
}

#[test]
fn a_loan_is_its_own_kind_and_every_holding_has_a_row() {
    let (_, h) = complete();
    assert!(h.complete, "{h:?}");
    assert!(h.not_read.is_empty());
    let loan = find(&h, "USDC borrowed on Aave");
    assert_eq!(loan.kind, HoldingKind::Loan);
    assert_eq!(loan.value_usd.as_deref(), Some("200.00"), "never negative");
    let lent = find(&h, "USDC lent on Aave");
    assert_eq!(lent.kind, HoldingKind::Position);
    assert!(lent.group.is_some() && lent.group == loan.group);
    assert_eq!(find(&h, "Morpho vault").group, None);
    let usdc = h
        .rows
        .iter()
        .find(|r| r.kind == HoldingKind::Token && r.name == "USDC")
        .unwrap();
    assert_eq!(
        usdc.asset_address.as_deref(),
        Some(format!("{:#x}", addr(0x11)).as_str())
    );
    assert_eq!(usdc.as_of, 1_797_883_200, "the reading's time");
    assert!(h.rows.iter().all(|r| r.name != "DUST"));
    assert_eq!(h.rows.len(), 9, "2 + 3 on Base, 1 + 3 on HyperEVM");
    let ids: BTreeSet<_> = h.rows.iter().map(|r| &r.id).collect();
    assert_eq!(ids.len(), h.rows.len());
}

#[test]
fn what_is_not_valued_old_or_moving_makes_the_total_partial() {
    let (_, h) = partial();
    assert!(!h.complete);
    let new = find(&h, "NEW");
    assert_eq!((new.priced, &new.value_usd), (Priced::No, &None));
    let old = find(&h, "OLD");
    assert_eq!(old.priced, Priced::LastKnown);
    assert_eq!(old.value_usd.as_deref(), Some("12.50"));
    let moving = find(&h, "On its way to Arbitrum");
    assert!(
        moving.counted,
        "no wallet on Arbitrum could hold it already"
    );
}

/// A Hyperliquid venue that couldn't be read keeps its row, with no value.
#[test]
fn an_unread_venue_is_shown_and_makes_the_total_partial() {
    let (_, h) = partial();
    let venue = h.rows.iter().find(|r| r.id.ends_with("equity:1")).unwrap();
    assert_eq!(
        (venue.value_usd.as_deref(), venue.priced),
        (None, Priced::No)
    );
    assert!(!h.complete);
    let (_, h) = complete();
    assert!(!h.rows.iter().any(|r| r.id.ends_with("equity:1")));
}

#[test]
fn money_on_its_way_to_a_network_with_a_wallet_is_not_counted_twice() {
    let moving = json!([{"op_id": "0xab", "bridge": "cctp", "dest_chain": "arbitrum",
        "dest_chain_id": 42161, "token": "0x1", "amount_raw": "1", "state": "sent",
        "sent_unix": 1, "value_raw": "50"}]);
    let from = || wallet("main", 8453, 1, Some(base("1900.75", None, moving.clone())));
    // Another owner's wallet, or one that couldn't be read, counts as a wallet there.
    for doc in [None, Some(base("1900.75", None, json!([])))] {
        let mut there = wallet("other", 42161, 3, doc);
        there.owned = false;
        let h = holdings(&[from(), there], NOW);
        assert!(!find(&h, "On its way to Arbitrum").counted);
    }
    assert!(find(&holdings(&[from()], NOW), "On its way to Arbitrum").counted);
}

#[test]
fn an_owner_of_one_wallet_never_sees_the_other_wallets_rows() {
    let both = |mine: &str| {
        let mut w = [
            wallet("main", 8453, 1, Some(base("1900.75", None, json!([])))),
            wallet("other", 999, 3, None),
        ];
        w.iter_mut().for_each(|w| w.owned = w.name == mine);
        serde_json::to_string(&holdings(&w, NOW)).unwrap()
    };
    let (main, other) = (both("main"), both("other"));
    assert!(main.contains("main") && !main.contains("other") && !main.contains("0x0303"));
    assert!(!other.contains("main") && !other.contains("0x0101"));
    // The unread wallet is named: its balances and its Hyperliquid account.
    let v: Value = serde_json::from_str(&other).unwrap();
    assert_eq!(v["not_read"][0]["what"], "wallet");
    assert_eq!(v["not_read"][1]["what"], "hyperliquid");
    assert_eq!(v["complete"], false);
}

#[test]
fn a_reading_that_contradicts_itself_or_is_not_in_dollars_is_never_added() {
    let mut d = base("1900.75", None, json!([]));
    d["positions"][0]["exposure_raw"] = json!("-5");
    let h = holdings(&[wallet("main", 8453, 1, Some(d))], NOW);
    assert!(!h.complete && h.rows.iter().all(|r| !r.counted));
    let mut d = base("1900.75", None, json!([]));
    d["nav"]["currency"] = json!("WETH");
    let h = holdings(&[wallet("main", 8453, 1, Some(d))], NOW);
    assert!(!h.complete && !h.rows.is_empty());
    assert!(h.rows.iter().all(|r| r.value_usd.is_none()));
}

/// USDC borrowed in a portfolio margin account: the size without a sign, the value below zero.
#[test]
fn a_borrowed_balance_lowers_the_total() {
    let (_, h) = partial();
    let owed = h.rows.iter().find(|r| r.id.ends_with(":spot:0")).unwrap();
    assert_eq!(owed.kind, HoldingKind::HlSpot);
    assert_eq!(owed.amount.as_deref(), Some("12.5"));
    assert_eq!(owed.value_usd.as_deref(), Some("-12.25"));
    assert!(owed.counted);
    // Only Hyperliquid's own rows may be below zero; nothing else sends a signed amount.
    assert_eq!(super::amount(Some("-12.5")), None);
    for r in &h.rows {
        let signed = r.value_usd.as_deref().is_some_and(|v| v.starts_with('-'));
        assert!(
            !signed || matches!(r.kind, HoldingKind::HlSpot | HoldingKind::HlEquity),
            "{r:?}"
        );
    }
}

/// The pair the two pages are compared on is what this code makes today.
#[test]
fn the_shared_fixture_is_current() {
    let pair = |(portfolio, holdings): (Value, Holdings)| json!({"portfolio": portfolio, "holdings": holdings});
    let now = json!({"complete": pair(complete()), "partial": pair(partial())});
    if std::env::var_os("ORBIT_WRITE_FIXTURES").is_some() {
        let text = serde_json::to_string_pretty(&now).unwrap() + "\n";
        std::fs::write(FIXTURE, text).unwrap();
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    assert_eq!(saved, now, "run it with ORBIT_WRITE_FIXTURES=1");
}
