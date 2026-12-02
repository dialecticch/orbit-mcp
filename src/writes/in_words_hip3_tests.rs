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
