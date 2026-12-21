//! prepare_perp_order, from a hand-encoded size mistake to the rooted actions.
use super::*;

fn btc() -> (PackageMarket, MarketFacts) {
    (
        PackageMarket {
            label: "BTC perpetual (USDC margin)".into(),
            position_id: "1101".into(),
            asset: 0,
            sz_scale_factor: 1000,
            place_action: Some("hyperliquid.place_limit_order.BTC perpetual (USDC margin)".into()),
            close_action: Some("hyperliquid.close_position.BTC perpetual (USDC margin)".into()),
        },
        MarketFacts {
            coin: "BTC".into(),
            asset: 0,
            sz_decimals: 5,
            mark: WireDecimal::parse("81500").unwrap(),
        },
    )
}

fn limit(side: Side, size: &str, price: &str) -> Ask {
    Ask {
        side: Some(side),
        size: Some(size.into()),
        size_usd: None,
        order_type: OrderType::Limit,
        limit_price: Some(price.into()),
        slippage_bps: None,
        reduce_only: false,
        tif: None,
        close_position: false,
    }
}

fn safe() -> Address {
    Address::repeat_byte(7)
}

/// 0.00014 BTC at 81,500 is sz 14 and limit_px 81500000000, never the 0.14 BTC
/// that a hand-encoded call would send.
#[test]
fn the_staging_btc_order_encodes_to_the_package_units() {
    let (m, f) = btc();
    let p = prepare(&limit(Side::Buy, "0.00014", "81500"), &m, &f, None, 0).unwrap();
    assert_eq!(
        p.call,
        json!({"kind": "harvest", "action": "hyperliquid.place_limit_order.BTC perpetual (USDC margin)",
            "params": {"is_buy": true, "limit_px": "81500000000", "sz": "14", "reduce_only": false, "tif": "2", "slot": "0"}})
    );
    assert_eq!(p.sz_wire, 14_000, "0.00014 on the 8-decimal wire");
    assert_eq!(p.limit_px_wire, 8_150_000_000_000);
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    // The call deserializes as the CallSpec simulate_action takes.
    let _: crate::writes::CallSpec = serde_json::from_value(p.call.clone()).unwrap();
}

/// Round trip: what prepare returns, decoded by the simulation's own
/// decoder, says the order that was asked for.
#[test]
fn the_words_come_from_the_simulation_decoder_and_match_the_inputs() {
    let (m, f) = btc();
    let p = prepare(&limit(Side::Buy, "0.00014", "81500"), &m, &f, None, 0).unwrap();
    let text = words(&p, safe(), Some("USDC".into())).unwrap();
    assert_eq!(
        text,
        "Buy 0.00014 BTC (up to 11.41 USDC) at up to 81,500 USDC each. \
         It stays open until it fills or is cancelled."
    );
    // And the wire the words were made from is exactly the call's params
    // scaled by the package's template.
    let params = &p.call["params"];
    let sz: u64 = params["sz"].as_str().unwrap().parse().unwrap();
    let px: u64 = params["limit_px"].as_str().unwrap().parse().unwrap();
    assert_eq!(sz * m.sz_scale_factor, p.sz_wire);
    assert_eq!(px * TEMPLATE_PRICE_FACTOR, p.limit_px_wire);
    // Both sides and every tif read back as asked.
    let mut sell = limit(Side::Sell, "0.5", "90000");
    sell.tif = Some(Tif::Alo);
    let p = prepare(&sell, &m, &f, None, 0).unwrap();
    let text = words(&p, safe(), Some("USDC".into())).unwrap();
    assert!(
        text.starts_with("Sell 0.5 BTC (at least 45,000 USDC) at no less than 90,000 USDC each."),
        "{text}"
    );
    assert!(text.contains("never fills right away"), "{text}");
    assert_eq!(p.call["params"]["tif"], "1");
    assert_eq!(p.call["params"]["is_buy"], false);
}

#[test]
fn a_dollar_notional_is_sized_down_to_the_size_step() {
    let (m, f) = btc();
    let mut ask = limit(Side::Buy, "", "81500");
    ask.size = None;
    ask.size_usd = Some("25".into());
    let p = prepare(&ask, &m, &f, None, 0).unwrap();
    // 25 / 81500 = 0.000306748… → 0.00030 BTC (30 lots), never more.
    assert_eq!(p.size, "0.0003");
    assert_eq!(p.call["params"]["sz"], "30");
    assert!(
        p.notes[0].contains("from 25 USDC at 81,500"),
        "{:?}",
        p.notes
    );
    // A market buy sizes from its worst price, so it never spends more than the
    // dollars asked.
    ask.order_type = OrderType::Market;
    ask.limit_price = None;
    ask.slippage_bps = Some(50);
    let p = prepare(&ask, &m, &f, None, 0).unwrap();
    assert_eq!(p.size, "0.0003");
    assert_eq!(p.tif, Tif::Ioc);
    // 81500 × 1.005 = 81907.5 → five significant figures, rounded down
    // for a buy so the bound is never wider than asked.
    assert_eq!(p.limit_price, "81907");
    assert!(
        p.notes.iter().any(|n| n.contains("from 25 USDC at 81,907")),
        "{:?}",
        p.notes
    );
    let worst = u128::from(p.sz_wire) * u128::from(p.limit_px_wire) / 10_000_000_000;
    assert!(
        worst <= 25_000_000,
        "worst case {worst} spends more than 25 USDC"
    );
    // Both sizes at once is refused.
    ask.size = Some("0.001".into());
    assert_eq!(
        prepare(&ask, &m, &f, None, 0).unwrap_err().state,
        "two_sizes"
    );
}

#[test]
fn size_and_price_round_to_the_market_grid_never_against_the_user() {
    let (m, f) = btc();
    // 0.000149 BTC → 0.00014; 81,537.7 → five significant figures.
    let p = prepare(&limit(Side::Buy, "0.000149", "81537.7"), &m, &f, None, 0).unwrap();
    assert_eq!(p.size, "0.00014");
    assert_eq!(p.limit_price, "81537", "a buy's limit rounds down");
    assert_eq!(p.call["params"]["limit_px"], "81537000000");
    // Rounded price, rounded size, and (81537 > 81500) through the market.
    assert_eq!(p.notes.len(), 3, "{:?}", p.notes);
    let p = prepare(&limit(Side::Sell, "0.000149", "81537.2"), &m, &f, None, 0).unwrap();
    assert_eq!(p.limit_price, "81538", "a sell's limit rounds up");
    // A small-priced market keeps its decimals (szDecimals 0: up to six).
    let m2 = PackageMarket {
        asset: 159,
        sz_scale_factor: 100_000_000,
        ..m.clone()
    };
    let f2 = MarketFacts {
        coin: "XYZ".into(),
        asset: 159,
        sz_decimals: 0,
        mark: WireDecimal::parse("0.4123456").unwrap(),
    };
    let p = prepare(&limit(Side::Buy, "100.7", "0.4123456"), &m2, &f2, None, 0).unwrap();
    assert_eq!(p.size, "100");
    assert_eq!(p.limit_price, "0.41234");
    assert_eq!(p.call["params"]["limit_px"], "412340");
    // Words agree with the rounded values.
    let text = words(&p, safe(), Some("USDC".into())).unwrap();
    assert!(text.starts_with("Buy 100 XYZ"), "{text}");
    assert!(text.contains("0.41234 USDC each"), "{text}");
    assert!(text.contains("rounded the size down to 100 XYZ"), "{text}");
}

#[test]
fn below_the_minimum_or_the_step_is_refused_in_plain_words() {
    let (m, f) = btc();
    let r = prepare(&limit(Side::Buy, "0.0001", "81500"), &m, &f, None, 0).unwrap_err();
    assert_eq!(r.state, "below_minimum");
    assert!(r.sentence.contains("about 8.15 USDC"), "{}", r.sentence);
    assert!(
        r.sentence.contains("at least 0.00013 BTC"),
        "{}",
        r.sentence
    );
    assert!(r.sentence.ends_with("Nothing was prepared."));
    let r = prepare(&limit(Side::Buy, "0.000001", "81500"), &m, &f, None, 0).unwrap_err();
    assert_eq!(r.state, "below_step");
    assert!(r.sentence.contains("0.00001 BTC"), "{}", r.sentence);
    // Reduce-only orders have no minimum, as at the gate.
    let mut ask = limit(Side::Sell, "0.0001", "81500");
    ask.reduce_only = true;
    let p = prepare(&ask, &m, &f, None, 0).unwrap();
    assert_eq!(p.call["params"]["reduce_only"], true);
    // No sentence carries a raw unit or technical field.
    for r in [
        prepare(&limit(Side::Buy, "abc", "81500"), &m, &f, None, 0).unwrap_err(),
        prepare(&limit(Side::Buy, "1", "0"), &m, &f, None, 0).unwrap_err(),
    ] {
        assert!(!r.sentence.contains("limit_px") && !r.sentence.contains("sz "));
    }
}

#[test]
fn a_market_order_needs_a_slippage_and_never_invents_one() {
    let (m, f) = btc();
    let ask = Ask {
        side: Some(Side::Sell),
        size: Some("0.001".into()),
        size_usd: None,
        order_type: OrderType::Market,
        limit_price: None,
        slippage_bps: None,
        reduce_only: false,
        tif: None,
        close_position: false,
    };
    assert_eq!(
        prepare(&ask, &m, &f, None, 0).unwrap_err().state,
        "no_slippage"
    );
    // Never a package's allowance; the caller's only.
    let r = prepare(&ask, &m, &f, None, 0).unwrap_err();
    assert!(
        r.sentence.contains("Orbit doesn't pick one"),
        "{}",
        r.sentence
    );
    assert!(!r.sentence.contains("package"), "{}", r.sentence);
    let mut given = ask.clone();
    given.slippage_bps = Some(100);
    let p = prepare(&given, &m, &f, None, 0).unwrap();
    assert_eq!(
        p.limit_price, "80685",
        "81500 × 0.99, a sell's bound rounds up"
    );
    assert!(p.notes[0].contains("price of 81,500 now"), "{:?}", p.notes);
    assert!(p.notes[0].contains("does not move"), "{:?}", p.notes);
    let mut gtc = ask.clone();
    gtc.slippage_bps = Some(10);
    gtc.tif = Some(Tif::Gtc);
    assert_eq!(prepare(&gtc, &m, &f, None, 0).unwrap_err().state, "bad_tif");
}

/// A close is the package's reduce-only IOC close: opposite side, the
/// whole position by default, no minimum.
#[test]
fn a_reduce_only_close_is_built_from_the_position() {
    let (m, f) = btc();
    let ask = Ask {
        side: None,
        size: None,
        size_usd: None,
        order_type: OrderType::Market,
        limit_price: None,
        slippage_bps: Some(100),
        reduce_only: false,
        tif: None,
        close_position: true,
    };
    let p = prepare(&ask, &m, &f, Some("0.00014"), 0).unwrap();
    assert_eq!(
        p.call,
        json!({"kind": "harvest", "action": "hyperliquid.close_position.BTC perpetual (USDC margin)",
            "params": {"is_buy": false, "limit_px": "80685000000", "sz": "14", "slot": "0"}})
    );
    assert!(p.reduce_only && p.tif == Tif::Ioc);
    let text = words(&p, safe(), Some("USDC".into())).unwrap();
    assert!(text.starts_with("Sell 0.00014 BTC"), "{text}");
    assert!(
        text.contains("It only reduces your open position."),
        "{text}"
    );
    assert!(text.contains("the rest is cancelled"), "{text}");
    // A short closes with a buy; a partial size is kept; too much refused.
    let mut part = ask.clone();
    part.size = Some("0.00005".into());
    let p = prepare(&part, &m, &f, Some("-0.0002"), 0).unwrap();
    assert_eq!(p.call["params"]["is_buy"], true);
    assert_eq!(p.call["params"]["sz"], "5");
    part.size = Some("0.001".into());
    assert_eq!(
        prepare(&part, &m, &f, Some("-0.0002"), 0)
            .unwrap_err()
            .state,
        "larger_than_position"
    );
    // No position, the wrong side, a waiting tif: refused.
    assert_eq!(
        prepare(&ask, &m, &f, None, 0).unwrap_err().state,
        "no_position"
    );
    let mut wrong = ask.clone();
    wrong.side = Some(Side::Buy);
    assert_eq!(
        prepare(&wrong, &m, &f, Some("0.00014"), 0)
            .unwrap_err()
            .state,
        "wrong_side"
    );
    let mut gtc = ask.clone();
    gtc.tif = Some(Tif::Gtc);
    assert_eq!(
        prepare(&gtc, &m, &f, Some("0.00014"), 0).unwrap_err().state,
        "bad_tif"
    );
}

/// The real signed prototype and its rooted orders: the markets come from
/// the package and the root, and every prepared call builds against the
/// rooted action exactly as simulate_action builds it.
#[tokio::test]
async fn prepared_calls_build_against_the_rooted_package_actions() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let manifest: crate::packages::PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    let trusted: std::collections::BTreeMap<String, Address> =
        [("dialectic".to_owned(), manifest.curator.pubkey)].into();
    let markets = package_markets([&manifest], &trusted, &lib, &[]);
    assert_eq!(
        markets.iter().map(|m| m.asset).collect::<Vec<_>>(),
        vec![0, 1, 159]
    );
    let (_, f) = btc();
    let m = match_market("BTC", &markets, |a| (a == 0).then(|| "BTC".to_owned())).unwrap();
    assert_eq!(m.sz_scale_factor, 1000);
    let mut cfg = crate::setup::requirements::tests_support::demo_settings(false)
        .machines
        .get("demo")
        .unwrap()
        .clone();
    cfg.chain = "hyperevm".into();
    let open = prepare(&limit(Side::Buy, "0.00014", "81500"), m, &f, None, 0).unwrap();
    let mut close_ask = limit(Side::Sell, "", "80000");
    close_ask.size = None;
    close_ask.close_position = true;
    let close = prepare(&close_ask, m, &f, Some("0.00014"), 0).unwrap();
    for p in [open, close] {
        let call: crate::writes::CallSpec = serde_json::from_value(p.call.clone()).unwrap();
        crate::writes::build_call(&cfg, &lib, &call).unwrap_or_else(|e| panic!("{}: {e}", p.call));
    }
}

#[test]
fn a_package_market_that_disagrees_with_hyperliquid_is_refused() {
    let (mut m, f) = btc();
    m.sz_scale_factor = 100;
    assert_eq!(
        prepare(&limit(Side::Buy, "0.00014", "81500"), &m, &f, None, 0)
            .unwrap_err()
            .state,
        "market_mismatch"
    );
}

#[test]
fn markets_are_matched_by_coin_label_or_position_id_only() {
    let (m, _) = btc();
    let eth = PackageMarket {
        label: "ETH perpetual (USDC margin)".into(),
        position_id: "1102".into(),
        asset: 1,
        sz_scale_factor: 10_000,
        place_action: None,
        close_action: None,
    };
    let markets = vec![m, eth];
    let coin_at = |a: u32| ["BTC", "ETH"].get(a as usize).map(|s| s.to_string());
    for asked in [
        "BTC",
        "btc",
        "BTC-PERP",
        "BTC perpetual (USDC margin)",
        "1101",
    ] {
        assert_eq!(
            match_market(asked, &markets, coin_at).unwrap().asset,
            0,
            "{asked}"
        );
    }
    let r = match_market("SOL", &markets, coin_at).unwrap_err();
    assert!(r.sentence.contains("BTC, ETH"), "{}", r.sentence);
}

/// The template helper's client order ids, as the deployed helper encodes them
/// (`encodeLimitOrder` / `encodeCancelOrder`): "CLOID" << 32 | asset << 4 |
/// slot.
#[test]
fn the_slot_is_the_template_helpers_client_order_id() {
    assert_eq!(cloid_for(0, 0), 0x434c4f494400000000);
    assert_eq!(cloid_for(0, 1), 0x434c4f494400000001);
    assert_eq!(cloid_for(1, 1), 0x434c4f494400000011);
    assert_eq!(cloid_for(159, 2), 0x434c4f4944000009f2);
    assert_eq!(cloid_for(5000, 2), 0x434c4f494400013882);
    assert_ne!(cloid_for(0, 0), 0, "slot 0 is a real client id, never none");
    // The words carry the order's own id, not zero.
    let (m, f) = btc();
    let p = prepare(&limit(Side::Buy, "0.00014", "81500"), &m, &f, None, 2).unwrap();
    assert_eq!(p.slot, 2);
    assert_eq!(p.cloid, cloid_for(0, 2));
    assert_eq!(p.call["params"]["slot"], "2");
    assert_eq!(
        prepare(&limit(Side::Buy, "0.00014", "81500"), &m, &f, None, 3)
            .unwrap_err()
            .state,
        "bad_slot"
    );
}

/// A close refused because three orders haven't finished names each one, by slot, and the way out.
#[test]
fn a_close_with_no_free_slot_names_the_orders_and_the_way_out() {
    let id = |s: u8| format!("{:#034x}", cloid_for(159, s));
    let open = open_order_words(&json!([
        {"coin": "HYPE", "side": "B", "sz": "2.5", "limitPx": "38", "cloid": id(0)},
        {"coin": "HYPE", "side": "A", "sz": "1", "limitPx": "52.5", "cloid": id(1)},
        {"coin": "HYPE", "side": "A", "sz": "<b>", "limitPx": "52.5", "cloid": id(2)},
        {"coin": "HYPE", "side": "A", "sz": "1", "limitPx": "50"},
    ]));
    let r = close_slots_full(159, "HYPE", &open);
    assert_eq!(r.state, "slots_full");
    for part in [
        "slot 0: buy 2.5 at 38;",
        "slot 1: sell 1 at 52.5;",
        "slot 2: waiting for approval or still being processed)",
        "cancel one and its slot is free for this close",
        "stop-losses already in place stay in place",
        "Nothing was prepared.",
    ] {
        assert!(r.sentence.contains(part), "{part}: {}", r.sentence);
    }
}

#[test]
fn orbit_picks_a_free_slot_and_refuses_one_that_is_held() {
    use std::collections::BTreeSet;
    let none = BTreeSet::new();
    assert_eq!(pick_slot(None, 0, "BTC", &none).unwrap(), 0);
    // Another market's open order never blocks this one.
    let other: BTreeSet<u128> = [cloid_for(1, 0), 7].into();
    assert_eq!(pick_slot(None, 0, "BTC", &other).unwrap(), 0);
    // Two orders prepared back to back never share a slot once the first
    // is open.
    let first = pick_slot(None, 0, "BTC", &none).unwrap();
    let held: BTreeSet<u128> = [cloid_for(0, first)].into();
    let second = pick_slot(None, 0, "BTC", &held).unwrap();
    assert_ne!(first, second);
    // A slot asked for that an open order holds is refused.
    let r = pick_slot(Some("0"), 0, "BTC", &held).unwrap_err();
    assert_eq!(r.state, "slot_in_use");
    assert!(r.sentence.contains("slot 0"), "{}", r.sentence);
    assert_eq!(pick_slot(Some("1"), 0, "BTC", &held).unwrap(), 1);
    assert_eq!(
        pick_slot(Some("9"), 0, "BTC", &none).unwrap_err().state,
        "bad_slot"
    );
    let full: BTreeSet<u128> = SLOTS.iter().map(|s| cloid_for(0, *s)).collect();
    assert_eq!(
        pick_slot(None, 0, "BTC", &full).unwrap_err().state,
        "slots_full"
    );
}

#[test]
fn held_ids_come_from_the_open_book_and_orbits_unfinished_orders() {
    let book = json!([
        {"coin": "BTC", "oid": 1, "cloid": "0x0000000000000000434c4f494400000000"},
        {"coin": "ETH", "oid": 2, "cloid": null},
        {"coin": "ETH", "oid": 3},
    ]);
    assert_eq!(open_cloids(&book).unwrap(), [cloid_for(0, 0)].into());
    assert!(
        open_cloids(&json!([{"cloid": 5}])).is_err(),
        "unreadable id refuses"
    );
    assert!(open_cloids(&json!({"error": "x"})).is_err());
    let row = |result: Value, ts_unix: i64| crate::indexer::store::ExecutionRow {
        idempotency_key: "k".into(),
        machine: "demo".into(),
        initiator: "agent".into(),
        sim_receipt_id: "r".into(),
        tx_hash: None,
        status: "success".into(),
        gas_used: None,
        block: None,
        decoded_events_json: "[]".into(),
        result_json: result.to_string(),
        ts_unix,
        policy_json: None,
    };
    let order = |slot: u8| json!({"core_order": {"order": {"cloid": format!("{:#034x}", cloid_for(0, slot))}}});
    let rows = [
        row(order(1), 100),
        row(order(1), 250),
        row(json!({"status": "success"}), 300),
    ];
    // Each id once, with the newest moment Orbit recorded it.
    assert_eq!(recorded_cloids(&rows), [(cloid_for(0, 1), 250)].into());
    // An unreadable answer keeps the slot; open keeps it; done frees it,
    // recent or not.
    for recent in [true, false] {
        assert!(status_holds(None, recent));
        for open in ["open", "triggered"] {
            assert!(status_holds(
                Some(&json!({"status": "order", "order": {"status": open}})),
                recent
            ));
        }
        for done in ["filled", "canceled"] {
            assert!(!status_holds(
                Some(&json!({"status": "order", "order": {"status": done}})),
                recent
            ));
        }
        assert!(status_holds(Some(&json!({"status": "error"})), recent));
    }
}

/// An order Orbit just sent that Hyperliquid doesn't know yet holds its slot
/// through Hyperliquid's processing delay; an old unknown one (dropped, never
/// accepted) frees it, so no slot is lost for good.
#[test]
fn a_recent_unknown_order_holds_its_slot_and_an_old_one_frees_it() {
    let unknown = json!({"status": "unknownOid"});
    let now = 1_000_000i64;
    let recent = |at: i64| now.saturating_sub(at) <= CORE_PROCESSING_DELAY_S;
    // Sent five seconds ago, not yet on HyperCore: held.
    assert!(status_holds(Some(&unknown), recent(now - 5)));
    // At the edge of the delay: still held.
    assert!(status_holds(
        Some(&unknown),
        recent(now - CORE_PROCESSING_DELAY_S)
    ));
    // Past it: Hyperliquid never took it, so the slot is free.
    assert!(!status_holds(
        Some(&unknown),
        recent(now - CORE_PROCESSING_DELAY_S - 1)
    ));
    assert!(!status_holds(Some(&unknown), recent(0)));
    // And the picker then skips a held slot for the next order.
    let held: std::collections::BTreeSet<u128> = [cloid_for(0, 0)].into();
    assert_eq!(pick_slot(None, 0, "BTC", &held).unwrap(), 1);
}

/// The package's cancel_order(slot) reaches the order this tool prepared:
/// the cancel builds against the rooted action with the same slot, and the
/// helper gives both the same client id.
#[tokio::test]
async fn the_packages_cancel_reaches_the_prepared_order() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let mut cfg = crate::setup::requirements::tests_support::demo_settings(false)
        .machines
        .get("demo")
        .unwrap()
        .clone();
    cfg.chain = "hyperevm".into();
    let (m, f) = btc();
    let p = prepare(&limit(Side::Buy, "0.0002", "78000"), &m, &f, None, 1).unwrap();
    let cancel_name = lib
        .iter()
        .find(|a| a.action == "cancel_order" && a.instruction.position_id.to_string() == "1101")
        .unwrap()
        .qualified_name
        .clone();
    let cancel: crate::writes::CallSpec = serde_json::from_value(json!({
        "kind": "harvest", "action": cancel_name, "params": {"slot": p.call["params"]["slot"]}
    }))
    .unwrap();
    crate::writes::build_call(&cfg, &lib, &cancel).unwrap();
    // The helper's encodeCancelOrder(0, 1) names the same id.
    assert_eq!(p.cloid, 0x434c4f494400000001);
}

/// The ×100 and the size scale are the rooted template's own constants
/// (order.yaml: mulDiv(limit_px, 100, 1), mulDiv(sz, sz_scale_factor, 1)), and
/// only the reviewed, pinned package counts.
#[tokio::test]
async fn the_price_factor_is_the_reviewed_templates_and_only_it_counts() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let root: toml::Value = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let word = |n: u64| format!("0x{n:064x}");
    for (verb, label, scale) in [
        ("place_limit_order", "BTC perpetual (USDC margin)", 1000u64),
        ("close_position", "BTC perpetual (USDC margin)", 1000),
        ("place_limit_order", "ETH perpetual (USDC margin)", 10_000),
        (
            "place_limit_order",
            "HYPE perpetual (USDC margin)",
            1_000_000,
        ),
    ] {
        let ins = &root["instructions"]["hyperliquid"][verb][label];
        let commands: Vec<&str> = ins["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        let state: Vec<&str> = ins["state"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        // Commands 0 and 1 are mulDiv(uint256,uint256,uint256) (0xaa9a0912).
        let arg =
            |c: &str, i: usize| usize::from_str_radix(&c[12 + 2 * i..14 + 2 * i], 16).unwrap();
        assert!(commands[0].starts_with("0xaa9a0912") && commands[1].starts_with("0xaa9a0912"));
        assert_eq!(
            state[arg(commands[0], 1)],
            word(TEMPLATE_PRICE_FACTOR),
            "{verb} {label}"
        );
        assert_eq!(state[arg(commands[0], 2)], word(1));
        assert_eq!(state[arg(commands[1], 1)], word(scale), "{verb} {label}");
        assert_eq!(state[arg(commands[1], 2)], word(1));
    }
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let manifest: crate::packages::PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    let pinned: std::collections::BTreeMap<String, Address> =
        [("dialectic".to_owned(), manifest.curator.pubkey)].into();
    assert_eq!(package_markets([&manifest], &pinned, &lib, &[]).len(), 3);
    // Not pinned (the shipped pin is another key): nothing.
    assert!(package_markets([&manifest], &Default::default(), &lib, &[]).is_empty());
    // Another source, or another package: nothing.
    let mut other_source = manifest.clone();
    other_source.metadata.integrations_ref = Some("someone/else@0000".into());
    assert!(package_markets([&other_source], &pinned, &lib, &[]).is_empty());
    let mut other_package = manifest.clone();
    other_package.package_id = "dialectic/other-perps".into();
    assert!(package_markets([&other_package], &pinned, &lib, &[]).is_empty());
}

/// A limit through the market says the current price, once, as a fact.
#[test]
fn a_limit_through_the_market_states_the_current_price() {
    let (m, f) = btc();
    let p = prepare(&limit(Side::Buy, "0.001", "118500"), &m, &f, None, 0).unwrap();
    let text = words(&p, safe(), Some("USDC".into())).unwrap();
    assert!(
        text.contains("Your price is above BTC's current price of 81,500, so it fills right away, at up to your price."),
        "{text}"
    );
    let p = prepare(&limit(Side::Sell, "0.001", "60000"), &m, &f, None, 0).unwrap();
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("below BTC's current price of 81,500")),
        "{:?}",
        p.notes
    );
    let mut alo = limit(Side::Buy, "0.001", "90000");
    alo.tif = Some(Tif::Alo);
    let p = prepare(&alo, &m, &f, None, 0).unwrap();
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("refuse it as a post-only order")),
        "{:?}",
        p.notes
    );
    // A resting limit says nothing extra.
    let p = prepare(&limit(Side::Buy, "0.001", "78000"), &m, &f, None, 0).unwrap();
    assert!(p.notes.is_empty(), "{:?}", p.notes);
}

/// The funding words need the action to resolve to the pinned, reviewed perps
/// package. A look-alike from an unpinned curator or from another package never
/// gets them.
#[tokio::test]
async fn only_the_pinned_reviewed_package_earns_the_funding_words() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let manifest: crate::packages::PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    let pinned: std::collections::BTreeMap<String, Address> =
        [("dialectic".to_owned(), manifest.curator.pubkey)].into();
    let deposit = lib
        .iter()
        .find(|a| a.action == "deposit_usdc_for_perp")
        .unwrap()
        .qualified_name
        .clone();
    let call: crate::writes::CallSpec = serde_json::from_value(json!({
        "kind": "harvest", "action": deposit, "params": {}
    }))
    .unwrap();
    assert!(reviewed_perps_action(&call, [&manifest], &pinned, &lib));
    // Unpinned curator, another package, another source: not reviewed.
    assert!(!reviewed_perps_action(
        &call,
        [&manifest],
        &Default::default(),
        &lib
    ));
    let mut other = manifest.clone();
    other.package_id = "someone/hyperliquid-lookalike".into();
    assert!(!reviewed_perps_action(&call, [&other], &pinned, &lib));
    let mut source = manifest.clone();
    source.metadata.integrations_ref = Some("someone/else@0000".into());
    assert!(!reviewed_perps_action(&call, [&source], &pinned, &lib));
    // The declared position must be the reviewed cash instruction under the
    // rooted action's own label, not only the same position id (a root built
    // outside Orbit could put another instruction there).
    let mut relabelled = manifest.clone();
    for p in &mut relabelled.chains.get_mut("999").unwrap().positions {
        if p.instruction_key == "hyperliquid-cash" {
            p.vars.insert("label".into(), json!("Something else"));
        }
    }
    assert!(!reviewed_perps_action(&call, [&relabelled], &pinned, &lib));
    let mut rekeyed = manifest.clone();
    for p in &mut rekeyed.chains.get_mut("999").unwrap().positions {
        if p.instruction_key == "hyperliquid-cash" {
            p.instruction_key = "hyperliquid-perp".into();
        }
    }
    assert!(!reviewed_perps_action(&call, [&rekeyed], &pinned, &lib));
    // A trading action at a reviewed market position is not funding.
    let place = lib
        .iter()
        .find(|a| a.action == "place_limit_order")
        .unwrap()
        .qualified_name
        .clone();
    let trade: crate::writes::CallSpec = serde_json::from_value(json!({
        "kind": "harvest", "action": place, "params": {}
    }))
    .unwrap();
    assert!(!reviewed_perps_action(&trade, [&manifest], &pinned, &lib));
    // A name the root doesn't hold is never reviewed.
    let unknown: crate::writes::CallSpec = serde_json::from_value(json!({
        "kind": "harvest", "action": "hyperliquid.deposit_usdc_for_perp.Lookalike", "params": {}
    }))
    .unwrap();
    assert!(!reviewed_perps_action(&unknown, [&manifest], &pinned, &lib));
    // End to end: the words follow the verdict.
    let e = |reviewed| {
        crate::writes::in_words::render(&crate::writes::in_words::with_reviewed_funding(
            crate::writes::in_words::Evidence {
                gate: crate::writes::in_words::Gate::Ready,
                kind: crate::writes::in_words::Kind::Action {
                    name: deposit.clone(),
                },
                amounts_seen: true,
                movements: vec![],
                core: crate::writes::in_words::Core::Absent,
                native: None,
            },
            reviewed,
        ))
        .in_words
    };
    assert!(
        e(reviewed_perps_action(&call, [&manifest], &pinned, &lib))
            .contains("Hyperliquid trading account")
    );
    assert!(
        e(reviewed_perps_action(&call, [&other], &pinned, &lib)).contains("(its name isn't shown)")
    );
}

/// L5c: a market read that failed (an error body, or an empty list) is never read as "not
/// covered"; a list that reads is.
#[test]
fn a_failed_market_read_is_never_a_market_not_covered() {
    use crate::tools::perp_order::market_list_readable;
    assert!(!market_list_readable(&json!({"error": "rate limited"})));
    assert!(!market_list_readable(&json!(null)));
    assert!(!market_list_readable(&json!([{"universe": []}, []])));
    assert!(!market_list_readable(
        &json!([{"universe": [{"name": "BTC"}]}])
    ));
    assert!(market_list_readable(
        &json!([{"universe": [{"name": "BTC", "szDecimals": 5}]}, [{"markPx": "60000"}]])
    ));
}

/// L5d: listed but its price missing: the price sentence (Product's wording), state busy.
#[test]
fn a_listed_market_without_a_price_says_the_price() {
    let body = json!([{"universe": [{"name": "BTC", "szDecimals": 5}]}, [{"markPx": null, "midPx": null, "oraclePx": null}]]);
    assert_eq!(
        crate::tools::protective_orders::parse_market(&body, "BTC").err(),
        Some("mark_unavailable")
    );
    let r = crate::tools::perp_order::price_unreadable("BTC");
    assert_eq!(r.state, "busy");
    assert_eq!(
        r.sentence,
        "Orbit couldn't read BTC's price on Hyperliquid just now. Try again in a minute; nothing was prepared."
    );
}

/// #336: a market the Safe can't trade names the Perp markets row and the way there.
#[test]
fn a_market_refusal_names_the_perp_markets_row() {
    let v = super::refusal_json(&super::refuse(
        "market_not_covered",
        "This Safe can trade BTC on Hyperliquid; name one of them. Nothing was prepared.",
    ));
    assert_eq!(v["state"], "market_not_covered");
    assert_eq!(v["sent"], false);
    assert_eq!(v["rule_key"], "perp-markets");
    assert_eq!(v["rule_label"], "Perp markets");
    assert_eq!(v["change_in"], "Rules on your Orbit page, Perp markets");
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("open_owner_wizard with rule \"perp-markets\"")
    );
    // Any other refusal is unchanged.
    let other = super::refusal_json(&super::refuse("no_position", "x"));
    assert!(other.get("rule_key").is_none(), "{other}");
}

/// #336: "Nothing was sent." on the market refusal holds because every perp refusal answer is
/// built inside prepare_perp_order, and prepare_perp_order sends nothing: no exchange call, no
/// transaction, no signature leaves it.
#[test]
fn the_market_refusal_comes_only_from_a_prepare_that_sends_nothing() {
    let src = include_str!("perp_order.rs");
    let code = src.split("#[cfg(test)]").next().unwrap();
    let start = code
        .find("pub(crate) async fn prepare_perp_order(")
        .unwrap();
    let body = &code[start..];
    let body = &body[..body[1..]
        .find("\n    #[tool(")
        .map_or(body.len(), |i| i + 1)];
    assert_eq!(
        code.matches("refusal_json(").count(),
        body.matches("refusal_json(").count() + 1,
        "every refusal answer is built in prepare_perp_order (plus the fn itself)"
    );
    for sends in [
        "submit",
        "post_exchange",
        "exchange(",
        "broadcast",
        "send_raw",
        "sign_l1",
        ".execute_action(",
    ] {
        assert!(!body.contains(sends), "prepare_perp_order must not {sends}");
    }
    let v = super::refusal_json(&super::refuse("market_not_covered", "x"));
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .starts_with("Nothing was sent. Tell the user")
    );
}

/// A stop given while Orbit's key is stopped carries the stopped notice's own detail in the
/// prepare answer; with no stop asked, nothing is added; with the key in use, no note.
#[cfg(feature = "write")]
#[test]
fn a_stop_prepared_while_the_key_is_stopped_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(0x52);
    let stop = serde_json::json!({"preview_id": "p"});
    assert!(super::key_note(dir.path(), "m", safe, stop.clone())["key_note"].is_null());
    crate::hl_agent::LocalStop::for_safe(dir.path(), safe)
        .engage()
        .unwrap();
    assert_eq!(
        super::key_note(dir.path(), "m", safe, stop)["key_note"],
        crate::hl_agent::SIGNER_STOPPED_DETAIL
    );
    assert!(super::key_note(dir.path(), "m", safe, serde_json::Value::Null).is_null());
}
