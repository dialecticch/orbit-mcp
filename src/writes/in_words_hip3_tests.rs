//! HIP-3 market names in the words: `<dex>:<COIN>`, strict, and only for a dex the installed
//! package declares.
use super::*;
use serde_json::json;

fn order(coin: Option<&str>) -> CoreOrder {
    CoreOrder {
        coin: coin.map(str::to_owned),
        is_buy: true,
        sz_wire: 150_000_000,
        limit_px_wire: 18_012_000_000,
        reduce_only: false,
        tif: 3,
        leverage: None,
        owner_limit: None,
        quote: Some("USDC".into()),
    }
}

#[test]
fn the_hip3_form_is_strict() {
    for good in ["xyz:NVDA", "xyz:XYZ100", "km2:SP500"] {
        assert_eq!(hip3_market_symbol(good).as_deref(), Some(good), "{good}");
        assert_eq!(market_symbol(good).as_deref(), Some(good));
    }
    for bad in [
        "XYZ:NVDA",
        "xyz:nvda",
        "xyz:Nvda",
        "xyz:",
        ":NVDA",
        "x-y:NVDA",
        "xyz:NV-DA",
        "xyz:NV:DA",
        "1xyz:NVDA",
        "xyz:1NVDA",
        "xyz:NVDA\u{200b}",
        "abcdefghijklmnopq:NVDA",
        "NVDA",
    ] {
        assert_eq!(hip3_market_symbol(bad), None, "{bad}");
    }
    // A plain symbol still reads as before.
    assert_eq!(market_symbol("HYPE").as_deref(), Some("HYPE"));
}

#[test]
fn a_hip3_order_names_its_market_and_an_unnamed_one_says_so() {
    let words = order_words(&order(Some("xyz:NVDA")));
    assert!(words.starts_with("Buy 1.5 xyz:NVDA "), "{words}");
    let words = order_words(&order(Some("XYZ:NVDA")));
    assert!(words.contains("on a market Orbit couldn't name"), "{words}");
    let cancel = render(&Evidence {
        gate: Gate::Ready,
        kind: Kind::Action {
            name: "hyperliquid.cancel_order.NVDA".into(),
        },
        amounts_seen: true,
        movements: vec![],
        core: Core::Cancel {
            coin: Some("xyz:NVDA".into()),
        },
        native: None,
    });
    assert!(
        cancel.in_words.contains("Cancel an open xyz:NVDA order."),
        "{}",
        cancel.in_words
    );
}

#[test]
fn only_a_declared_dex_is_named_and_only_by_its_perp_dexs_name() {
    let dexs = json!([null, {"name": "xyz"}, {"name": "flx"}]);
    let meta = json!({"universe": [
        {"name": "xyz:XYZ100"}, {"name": "xyz:TSLA"}, {"name": "xyz:NVDA"}
    ]});
    let declared: std::collections::BTreeSet<u32> = [1].into();
    assert_eq!(
        hip3_market_name(&dexs, &meta, 110_002, &declared).as_deref(),
        Some("xyz:NVDA")
    );
    // An undeclared dex is never named, whatever its lists say.
    assert_eq!(hip3_market_name(&dexs, &meta, 110_002, &[2].into()), None);
    assert_eq!(hip3_market_name(&dexs, &meta, 110_002, &[].into()), None);
    // The name must carry the dex's own name from perpDexs.
    let other = json!({"universe": [{"name": "flx:A"}, {"name": "flx:B"}, {"name": "flx:NVDA"}]});
    assert_eq!(hip3_market_name(&dexs, &other, 110_002, &declared), None);
    // No dex-0 or out-of-range ids.
    assert_eq!(hip3_market_name(&dexs, &meta, 2, &declared), None);
    assert_eq!(hip3_market_name(&dexs, &meta, 100_002, &declared), None);
    assert_eq!(hip3_market_name(&dexs, &meta, 110_009, &declared), None);
}

/// The owner-approved words for a move between Hyperliquid venues, pinned.
#[test]
fn a_venue_move_reads_in_the_approved_words() {
    assert_eq!(
        dex_move_line(500_000_000, "xyz", true),
        "Move 5 USDC in your Hyperliquid account to the xyz markets"
    );
    assert_eq!(
        dex_move_line(150_000_000, "xyz", false),
        "Move 1.5 USDC in your Hyperliquid account from the xyz markets"
    );
    let words = render(&Evidence {
        gate: Gate::Ready,
        kind: Kind::Action {
            name: "hyperliquid.move_usdc_to_dex.xyz".into(),
        },
        amounts_seen: true,
        movements: vec![],
        core: Core::DexMove {
            amount_8dp: 500_000_000,
            venue: "xyz".into(),
            to_dex: true,
        },
        native: None,
    })
    .in_words;
    assert!(
        words.contains("Move 5 USDC in your Hyperliquid account to the xyz markets."),
        "{words}"
    );
    assert_eq!(safe_venue("xyz").as_deref(), Some("xyz"));
    for bad in ["XYZ", "x-y", "", "1xy", "xyz:A"] {
        assert_eq!(safe_venue(bad), None, "{bad}");
    }
}

/// The captured action 13 decodes as a venue move only to the Safe itself, between the default
/// dex and one other.
#[test]
fn a_send_asset_to_the_safe_between_dex_0_and_a_venue_decodes_as_a_move() {
    use alloy::sol_types::SolValue;
    let safe = Address::repeat_byte(0x5a);
    let ev = |dest: Address, from: u32, to: u32| {
        let mut b = vec![1, 0, 0, 13];
        b.extend((dest, Address::ZERO, from, to, 0u64, 500_000_000u64).abi_encode_params());
        CoreWriterEvidence {
            dropped_ours: false,
            account: safe,
            actions: vec![b.into()],
            complete: true,
        }
    };
    assert_eq!(
        decode_core(Some(&ev(safe, 0, 1)), safe),
        CoreAction::DexMove {
            amount_8dp: 500_000_000,
            dex: 1,
            to_dex: true
        }
    );
    assert_eq!(
        decode_core(Some(&ev(safe, 1, 0)), safe),
        CoreAction::DexMove {
            amount_8dp: 500_000_000,
            dex: 1,
            to_dex: false
        }
    );
    for bad in [
        ev(Address::repeat_byte(9), 0, 1),
        ev(safe, 1, 2),
        ev(safe, 0, 0),
        ev(safe, u32::MAX, 0),
    ] {
        assert_eq!(decode_core(Some(&bad), safe), CoreAction::Unrestatable);
    }
}
