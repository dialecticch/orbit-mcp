//! HIP-3 market selection against the signed `hyperliquid` block: the
//! selection-time meta check, the draft carrying the dex, binding to the
//! signed positions only, and the dex-margin prototype joining with its dex.
//! Pure, no network.
use super::*;
use crate::packages::{HyperliquidBlock, HyperliquidDex, HyperliquidMarket};

fn fixtures() -> (Value, Value) {
    (
        serde_json::from_str(include_str!(
            "../tests/fixtures/hyperliquid-markets/perpDexs.json"
        ))
        .unwrap(),
        serde_json::from_str(include_str!(
            "../tests/fixtures/hyperliquid-markets/spotMeta.json"
        ))
        .unwrap(),
    )
}

/// A `meta{dex:"xyz"}` stub: the design's §8 rows at their indices (asset id
/// minus 110000), other rows filler.
pub(crate) fn xyz_meta() -> Value {
    let named: BTreeMap<u32, (&str, u64)> = [
        (52, ("xyz:SP500", 3)),
        (0, ("xyz:XYZ100", 4)),
        (3, ("xyz:GOLD", 4)),
        (2, ("xyz:NVDA", 3)),
        (76, ("xyz:SPCX", 2)),
        (9, ("xyz:AAPL", 3)),
        (13, ("xyz:AMZN", 3)),
        (12, ("xyz:GOOGL", 3)),
        (8, ("xyz:META", 3)),
        (10, ("xyz:MSFT", 3)),
        (1, ("xyz:TSLA", 3)),
    ]
    .into();
    let universe: Vec<Value> = (0..80u32)
        .map(|i| match named.get(&i) {
            Some((name, sz)) => json!({"name": name, "szDecimals": sz, "maxLeverage": 20}),
            None => json!({"name": format!("xyz:FILL{i}"), "szDecimals": 2, "maxLeverage": 10}),
        })
        .collect();
    json!({"universe": universe, "collateralToken": 0})
}

fn block() -> HyperliquidBlock {
    crate::packages::hip3_block_tests::sample()
        .chain_section(999)
        .unwrap()
        .hyperliquid
        .clone()
        .unwrap()
}

fn xyz(block: Option<&HyperliquidBlock>) -> Snapshot {
    let (dexs, spot) = fixtures();
    parse_snapshot_declared("xyz", &dexs, &xyz_meta(), &spot, block).unwrap()
}

fn candidate<'a>(s: &'a Snapshot, name: &str) -> &'a Candidate {
    s.candidates.iter().find(|c| c.market.name == name).unwrap()
}

#[test]
fn without_a_block_every_hip3_market_stays_unsupported() {
    let s = xyz(None);
    assert!(s.candidates.iter().all(|c| !c.compatible));
    // A block that does not declare the dex changes nothing.
    let mut b = block();
    b.dexes.retain(|d| d.dex == 0);
    b.markets.retain(|m| m.dex == 0);
    assert!(xyz(Some(&b)).candidates.iter().all(|c| !c.compatible));
}

#[test]
fn a_declared_and_listed_market_resolves_with_its_dex() {
    let b = block();
    let s = xyz(Some(&b));
    let nvda = candidate(&s, "xyz:NVDA");
    let id = nvda.identity.as_ref().unwrap();
    assert_eq!(id.market.asset_id, 110_002);
    assert_eq!(id.market.dex, "xyz");
    assert_eq!(id.dex_index, 1);
    assert_eq!((id.sz_decimals, id.size_scale_factor), (3, 100_000));
    // All eleven listed markets resolve; filler rows do not.
    let compatible: Vec<_> = s.candidates.iter().filter(|c| c.compatible).collect();
    assert_eq!(compatible.len(), 11);
    assert_eq!(
        candidate(&s, "xyz:FILL5").reason.as_deref(),
        Some(UNLISTED_DEX_MARKET)
    );
}

#[test]
fn the_selection_time_meta_check_refuses_a_disagreeing_market() {
    let b = block();
    let (dexs, spot) = fixtures();
    // Size decimals moved since the manifest was signed.
    let mut meta = xyz_meta();
    meta["universe"][2]["szDecimals"] = json!(4);
    let s = parse_snapshot_declared("xyz", &dexs, &meta, &spot, Some(&b)).unwrap();
    assert!(!candidate(&s, "xyz:NVDA").compatible);
    // The exchange made it isolated-only while the block says cross.
    let mut meta = xyz_meta();
    meta["universe"][2]["marginMode"] = json!("strictIsolated");
    let s = parse_snapshot_declared("xyz", &dexs, &meta, &spot, Some(&b)).unwrap();
    assert!(!candidate(&s, "xyz:NVDA").compatible);
    // A block marking it isolated-only is never offered (Orbit does not switch margin mode).
    let mut b2 = b.clone();
    b2.markets
        .iter_mut()
        .find(|m| m.asset == 110_002)
        .unwrap()
        .cross = false;
    let s = parse_snapshot_declared("xyz", &dexs, &xyz_meta(), &spot, Some(&b2)).unwrap();
    assert!(!candidate(&s, "xyz:NVDA").compatible);
    // Another collateral token.
    let mut meta = xyz_meta();
    meta["collateralToken"] = json!(360);
    let s = parse_snapshot_declared("xyz", &dexs, &meta, &spot, Some(&b)).unwrap();
    assert!(s.candidates.iter().all(|c| !c.compatible));
    // A name outside the dex's namespace.
    let mut meta = xyz_meta();
    meta["universe"][2]["name"] = json!("NVDA");
    let s = parse_snapshot_declared("xyz", &dexs, &meta, &spot, Some(&b)).unwrap();
    assert!(!candidate(&s, "NVDA").compatible);
}

#[test]
fn dex_names_come_from_the_exchange_not_the_block() {
    let (dexs, _) = fixtures();
    let mut b = block();
    b.dexes[1].name = "anything".into();
    assert_eq!(
        declared_dex_names(&dexs, &b).unwrap(),
        vec![(1, "xyz".to_string())]
    );
    b.dexes.push(HyperliquidDex {
        dex: 200,
        name: String::new(),
        collateral_token: 0,
        margin_position: Some("9".into()),
    });
    assert!(declared_dex_names(&dexs, &b).is_err());
}

#[test]
fn merged_snapshots_keep_the_default_digest_and_resolve_both_dexes() {
    let (dexs, spot) = fixtures();
    let meta: Value = serde_json::from_str(include_str!(
        "../tests/fixtures/hyperliquid-markets/meta.json"
    ))
    .unwrap();
    let b = block();
    let default = parse_snapshot_declared("", &dexs, &meta, &spot, Some(&b)).unwrap();
    let plain = parse_snapshot("", &dexs, &meta, &spot).unwrap();
    assert_eq!(default.digest, plain.digest, "dex 0 is judged as before");
    let alone = merge_snapshots(parse_snapshot("", &dexs, &meta, &spot).unwrap(), vec![]);
    assert_eq!(alone.digest, plain.digest);
    let merged = merge_snapshots(default, vec![xyz(Some(&b))]);
    assert_ne!(merged.digest, plain.digest);
    let nvda = candidate(&merged, "xyz:NVDA").market.clone();
    let btc = candidate(&merged, "BTC").market.clone();
    assert_eq!(merged.resolve(&nvda).unwrap().dex_index, 1);
    assert_eq!(merged.resolve(&btc).unwrap().dex_index, 0);
}

fn proto(key: &str, id: &str, vars: &[(&str, &str)]) -> CaliberPosition {
    CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: id.into(),
        instruction_key: key.into(),
        vars: vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        position_tokens: vec![],
        tags: vec![],
        source: SOURCE.into(),
        also_from: vec![],
    }
}

fn draft_with(state: &Path, refs: &[MarketRef], s: &Snapshot) -> Draft {
    save_at_root(
        state,
        Address::repeat_byte(7),
        "0xhash".into(),
        refs,
        s,
        B256::ZERO,
        false,
    )
    .unwrap()
}

#[test]
fn the_draft_carries_the_dex_and_binds_hip3_markets_to_signed_positions_only() {
    let dir = tempfile::tempdir().unwrap();
    let b = block();
    let s = xyz(Some(&b));
    let nvda = candidate(&s, "xyz:NVDA").market.clone();
    let d = draft_with(dir.path(), std::slice::from_ref(&nvda), &s);
    assert_eq!(d.markets[0].dex_index, 1);
    assert_eq!(d.markets[0].market.dex, "xyz");
    // The draft as persisted reloads with its dex.
    let loaded = load(dir.path(), Address::repeat_byte(7)).unwrap().unwrap();
    assert_eq!(loaded.markets[0].market.dex, "xyz");
    let btc = proto(
        "hyperliquid-perp",
        "1101",
        &[
            ("asset", "0"),
            ("sz_scale_factor", "1000"),
            ("label", "BTC"),
        ],
    );
    let nvda_p = proto(
        "hyperliquid-perp",
        "1114",
        &[
            ("asset", "110002"),
            ("sz_scale_factor", "100000"),
            ("label", "xyz:NVDA perpetual (USDC margin)"),
        ],
    );
    let bound = bind(&d, &[btc.clone(), nvda_p.clone()], &[]).unwrap();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].position_id, "1114");
    // No signed position pins it: refused, never cloned from another market.
    assert!(bind(&d, &[btc], &[]).is_err());
}

#[test]
fn the_dex_margin_prototype_joins_with_the_first_market_on_its_dex() {
    let dir = tempfile::tempdir().unwrap();
    let b = block();
    let s = xyz(Some(&b));
    let nvda = candidate(&s, "xyz:NVDA").market.clone();
    let d = draft_with(dir.path(), &[nvda], &s);
    let margin = proto(
        crate::packages::DEX_MARGIN_KEY,
        "1110",
        &[
            ("dex", "1"),
            ("label", "Hyperliquid margin for the xyz venue"),
        ],
    );
    let dexes = margin_dexes_to_add(Some(&d), &[]);
    assert_eq!(dexes, ["1".to_string()].into());
    assert!(keep_dex_margin_prototype(&margin, &dexes, true));
    // Never on a compose that names no package, never through the cash rule.
    assert!(!keep_dex_margin_prototype(&margin, &dexes, false));
    assert!(!keep_template_prototype(&margin, true, true, true));
    // Already in the root: not added again.
    assert!(margin_dexes_to_add(Some(&d), std::slice::from_ref(&margin)).is_empty());
    // A list with only default-dex markets, or a skipped list, adds none.
    let mut skipped = d.clone();
    skipped.skipped = true;
    assert!(margin_dexes_to_add(Some(&skipped), &[]).is_empty());
    assert!(margin_dexes_to_add(None, &[]).is_empty());
    // Another dex's margin prototype is not added.
    let other = proto(
        crate::packages::DEX_MARGIN_KEY,
        "1130",
        &[("dex", "2"), ("label", "x")],
    );
    assert!(!keep_dex_margin_prototype(&other, &dexes, true));
}

#[test]
fn the_block_market_shape_is_what_the_sample_signs() {
    let b = block();
    let m: &HyperliquidMarket = b.market(110_076).unwrap();
    assert_eq!((m.dex, m.sz_decimals, m.cross), (1, 2, true));
}
