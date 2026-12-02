//! Schema 6: the `hyperliquid` block (HIP3-DESIGN 2026-12-01 §5) and the
//! native-perp template that reads it, against the Packages sample manifest
//! (`tests/fixtures/hip3/`, dialectic-packages PR #374).
use super::*;

const SAMPLE: &str = include_str!(
    "../../tests/fixtures/hip3/dialectic-hyperliquid-perps.sample.manifest.unsigned.json"
);

/// The sample as a manifest. It is unsigned; a placeholder signature makes it
/// parse (no test here verifies a signature).
pub(crate) fn sample_value() -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
    v["verification"] = serde_json::json!({"manifest_sig": "0x00"});
    v
}
pub(crate) fn sample() -> PackageManifest {
    serde_json::from_value(sample_value()).unwrap()
}
fn block(m: &mut PackageManifest) -> &mut HyperliquidBlock {
    m.chains
        .get_mut("999")
        .unwrap()
        .hyperliquid
        .as_mut()
        .unwrap()
}
fn position<'a>(m: &'a mut PackageManifest, id: &str) -> &'a mut PackagePosition {
    m.chains
        .get_mut("999")
        .unwrap()
        .positions
        .iter_mut()
        .find(|p| p.position_id == id)
        .unwrap()
}
fn refused(m: &PackageManifest, what: &str) {
    assert!(
        validate_permission_template(m).is_err(),
        "{what} must refuse"
    );
}

#[test]
fn the_sample_manifest_is_a_valid_schema_6_template() {
    let m = sample();
    assert_eq!(schema_major(&m), "6");
    validate_permission_template(&m).unwrap();
    let b = m.chain_section(999).unwrap().hyperliquid.clone().unwrap();
    assert_eq!(b.dex_indices(), [0, 1].into());
    assert_eq!(b.margin_dex("1110"), Some(1));
    assert_eq!(b.markets.len(), 14);
    // xyz markets 1111–1121, all on dex 1, all cross.
    let xyz: Vec<_> = b.markets.iter().filter(|m| m.dex == 1).collect();
    assert_eq!(xyz.len(), 11);
    assert!(xyz.iter().all(|m| m.cross));
    assert_eq!(b.market(110002).unwrap().position, "1114");
    assert_eq!(
        declared_hyperliquid([&m], 999).unwrap(),
        Some(b),
        "the installed block is the one Orbit reads"
    );
}

#[test]
fn asset_ids_follow_the_hip3_encoding() {
    assert_eq!(dex_asset_range(0), Some(0..10_000));
    assert_eq!(dex_asset_range(1), Some(110_000..120_000));
    assert_eq!(dex_of_asset(159), Some(0));
    assert_eq!(dex_of_asset(10_107), None, "spot");
    assert_eq!(dex_of_asset(110_002), Some(1));
    assert_eq!(dex_of_asset(129_999), Some(2));
    // Security review on #39: only below 10000 is dex 0; 100000..110000 is no valid id.
    assert_eq!(dex_of_asset(9_999), Some(0));
    assert_eq!(dex_of_asset(10_000), None);
    assert_eq!(dex_of_asset(100_005), None);
    assert_eq!(dex_of_asset(109_999), None);
    assert_eq!(dex_of_asset(110_000), Some(1));
    assert_eq!(dex_of_asset(110_002), Some(1));
    // A dex whose range would run past u32 is no dex.
    assert_eq!(dex_of_asset(u32::MAX), None);
    assert_eq!(sz_scale_of(3), Some(100_000));
    assert_eq!(sz_scale_of(9), None);
}

#[test]
fn every_section_5_rule_refuses_its_violation() {
    // A dex 0 entry is required.
    let mut m = sample();
    block(&mut m).dexes.retain(|d| d.dex != 0);
    refused(&m, "no dex 0");
    // Every market's dex exists in `dexes`.
    let mut m = sample();
    block(&mut m).markets[0].dex = 2;
    refused(&m, "undeclared market dex");
    // margin_position is required for every dex >= 1.
    let mut m = sample();
    block(&mut m).dexes[1].margin_position = None;
    refused(&m, "missing margin_position");
    // …and is a dex-margin position of the same section.
    let mut m = sample();
    block(&mut m).dexes[1].margin_position = Some("1101".into());
    refused(&m, "margin_position on a market position");
    let mut m = sample();
    block(&mut m).dexes[1].margin_position = Some("9999".into());
    refused(&m, "margin_position on no position");
    let mut m = sample();
    position(&mut m, "1110")
        .vars
        .insert("dex".into(), serde_json::json!("2"));
    refused(&m, "margin position pinned to another dex");
    // Dex 0 takes no margin position.
    let mut m = sample();
    block(&mut m).dexes[0].margin_position = Some("1110".into());
    refused(&m, "margin position on dex 0");
    // collateral_token must be 0.
    let mut m = sample();
    block(&mut m).dexes[1].collateral_token = 360;
    refused(&m, "non-USDC collateral");
    // No duplicate dex, asset or position.
    let mut m = sample();
    let d = block(&mut m).dexes[1].clone();
    block(&mut m).dexes.push(d);
    refused(&m, "duplicate dex");
    let mut m = sample();
    let mk = block(&mut m).markets[3].clone();
    block(&mut m).markets.push(mk);
    refused(&m, "duplicate market");
    let mut m = sample();
    block(&mut m).markets[4].position = "1111".into();
    refused(&m, "two markets on one position");
    // asset = 100000 + dex * 10000 + index for dex >= 1, and the position's pinned asset.
    let mut m = sample();
    block(&mut m).markets[3].asset = 10_052;
    position(&mut m, "1111")
        .vars
        .insert("asset".into(), serde_json::json!("10052"));
    refused(&m, "spot-range asset on dex 1");
    let mut m = sample();
    block(&mut m).markets[3].asset = 120_052;
    refused(&m, "asset of another dex");
    let mut m = sample();
    position(&mut m, "1111")
        .vars
        .insert("asset".into(), serde_json::json!("110053"));
    refused(&m, "block and position disagree on the asset");
    // sz_decimals agrees with sz_scale_factor.
    let mut m = sample();
    block(&mut m).markets[3].sz_decimals = 4;
    refused(&m, "block and position disagree on the scale");
    // A market position missing from the block.
    let mut m = sample();
    block(&mut m).markets.retain(|x| x.position != "1121");
    refused(&m, "market position not in the block");
    // A dex-margin position no dex names.
    let mut m = sample();
    let mut extra = position(&mut m, "1110").clone();
    extra.position_id = "1130".into();
    m.chains.get_mut("999").unwrap().positions.push(extra);
    refused(&m, "orphan dex-margin position");
    // Unknown block fields refuse at parse.
    let mut v = sample_value();
    v["chains"]["999"]["hyperliquid"]["dexes"][1]["encoder"] = serde_json::json!("0x00");
    assert!(serde_json::from_value::<PackageManifest>(v).is_err());
    // `name` is never read.
    let mut m = sample();
    for d in &mut block(&mut m).dexes {
        d.name = "renamed".into();
    }
    for x in &mut block(&mut m).markets {
        x.name = "renamed".into();
    }
    validate_permission_template(&m).unwrap();
}

#[test]
fn the_block_belongs_to_schema_6_and_the_native_template_only() {
    let mut m = sample();
    m.schema_version = "5".into();
    refused(&m, "block at schema 5");
    let mut m = sample();
    m.chains.get_mut("999").unwrap().hyperliquid = None;
    refused(&m, "schema 6 without the block");
    let mut m = sample();
    m.metadata.permission_template = None;
    refused(&m, "block outside the template");
}

#[test]
fn dex_margin_needs_its_source_and_both_neutral_verbs() {
    let mut m = sample();
    m.metadata.integrations_ref = Some(crate::perp_markets::SPOT_BUY_SOURCES[0].into());
    refused(&m, "dex margin on an older source");
    for verb in [MOVE_TO_DEX_VERB, MOVE_FROM_DEX_VERB] {
        let mut m = sample();
        m.directions.remove(verb);
        refused(&m, "one dex-margin verb missing");
        let mut m = sample();
        m.directions.insert(verb.into(), "increase".into());
        refused(&m, "a dex-margin verb not neutral");
    }
    // Without any dex-margin position, the move verbs are not allowed.
    let mut m = sample();
    let section = m.chains.get_mut("999").unwrap();
    section.positions.retain(|p| {
        p.instruction_key != DEX_MARGIN_KEY
            && !p.position_id.starts_with("111")
            && !p.position_id.starts_with("112")
    });
    let b = section.hyperliquid.as_mut().unwrap();
    b.dexes.retain(|d| d.dex == 0);
    b.markets.retain(|x| x.dex == 0);
    refused(&m, "move verbs without a dex-margin position");
    m.directions.remove(MOVE_TO_DEX_VERB);
    m.directions.remove(MOVE_FROM_DEX_VERB);
    validate_permission_template(&m).unwrap();
}

#[test]
fn schema_6_accepts_any_listed_perp_asset_and_older_schemas_keep_the_fixed_three() {
    // Schema 6: a market beyond BTC/ETH/HYPE, listed in the block, is accepted.
    let mut m = sample();
    let section = m.chains.get_mut("999").unwrap();
    let mut sol = section.positions[1].clone();
    sol.position_id = "1106".into();
    sol.vars.insert("asset".into(), serde_json::json!("5"));
    sol.vars
        .insert("sz_scale_factor".into(), serde_json::json!("1000000"));
    section.positions.push(sol);
    section
        .hyperliquid
        .as_mut()
        .unwrap()
        .markets
        .push(HyperliquidMarket {
            position: "1106".into(),
            dex: 0,
            asset: 5,
            name: "SOL".into(),
            sz_decimals: 2,
            cross: true,
        });
    validate_permission_template(&m).unwrap();
    // Without the block entry it refuses.
    m.chains
        .get_mut("999")
        .unwrap()
        .hyperliquid
        .as_mut()
        .unwrap()
        .markets
        .pop();
    refused(&m, "unlisted market");
}

#[test]
fn the_dex_margin_source_carries_the_spot_sale_and_buy() {
    let src = "Meph1587/hypercore-integrations@57fa41842bf21c450c84546522b8f6f1c3fb31df";
    assert!(crate::perp_markets::is_reviewed_source(src));
    assert!(crate::perp_markets::is_dex_margin_source(src));
    assert!(crate::perp_markets::is_spot_sale_source(src));
    assert!(crate::perp_markets::is_spot_buy_source(src));
    assert!(!crate::perp_markets::is_dex_margin_source(
        crate::perp_markets::SPOT_BUY_SOURCES[0]
    ));
    // The old reviewed sources stay accepted (the cash transition, §4).
    for old in crate::perp_markets::REVIEWED_SOURCES {
        assert!(crate::perp_markets::is_reviewed_source(old));
    }
}
