//! Hyperliquid package harness: checks a change to the Hyperliquid perps
//! package against fixtures, with no live agent, no network and nothing sent.
//!
//! The package shape is built in code from the signed sample (no new
//! addresses): the 14 sample markets plus the 11 cross markets the 0.4.0
//! release adds, 25 in all. Each case is one that broke in the week of
//! 14 Dec 2026:
//! - every listed market resolves to its asset, size decimals and cross
//!   margin, and an isolated-only or drifted market is refused with its
//!   plain reason (the 22 xyz markets);
//! - an isolated position on one market reads as isolated on that market
//!   only (#158);
//! - a matured redeem-queue claim is valued by its payout (#201).
//!
//! To check a package change, edit [`ADDED`] (or the sample fixture) and run
//! `cargo test --lib package_harness`.
use super::hip3_tests::xyz_meta;
use super::*;
use crate::packages::{HyperliquidBlock, PackageManifest, validate_permission_template};

/// The markets 0.4.0 adds to the sample: (name, asset id, size decimals,
/// position id). All on the xyz dex, all cross.
const ADDED: [(&str, u32, u8, &str); 11] = [
    ("xyz:ANT", 110_138, 2, "1122"),
    ("xyz:SKHX", 110_022, 3, "1123"),
    ("xyz:MU", 110_015, 3, "1124"),
    ("xyz:SNDK", 110_016, 3, "1125"),
    ("xyz:SKHY", 110_099, 2, "1126"),
    ("xyz:BRENTOIL", 110_049, 2, "1127"),
    ("xyz:SILVER", 110_026, 2, "1128"),
    ("xyz:DRAM", 110_065, 1, "1129"),
    ("xyz:CL", 110_029, 3, "1130"),
    ("xyz:CRCL", 110_018, 3, "1133"),
    ("xyz:INTC", 110_005, 2, "1134"),
];

/// Rows of the xyz universe the fixture lists as isolated-only, as the
/// exchange does for most of its markets: none of them is in the package.
const ISOLATED_ONLY: [u32; 6] = [4, 6, 7, 40, 100, 120];

/// The package as 0.4.0 ships it: the sample plus [`ADDED`].
fn package_value() -> Value {
    let mut v = crate::packages::hip3_block_tests::sample_value();
    v["version"] = json!("0.4.0");
    let chain = &mut v["chains"]["999"];
    for (name, asset, sz, position) in ADDED {
        chain["positions"].as_array_mut().unwrap().push(json!({
            "groupId": "0",
            "instructionKey": "hyperliquid-perp",
            "positionId": position,
            "vars": {
                "asset": asset.to_string(),
                "label": format!("{name} perpetual (USDC margin)"),
                "sz_scale_factor": 10u64.pow(8 - u32::from(sz)).to_string(),
            }
        }));
        chain["hyperliquid"]["markets"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "asset": asset, "cross": true, "dex": 1,
                "name": name, "position": position, "sz_decimals": sz,
            }));
    }
    v
}

fn package() -> PackageManifest {
    serde_json::from_value(package_value()).unwrap()
}

fn block_of(m: &PackageManifest) -> HyperliquidBlock {
    m.chain_section(999).unwrap().hyperliquid.clone().unwrap()
}

/// The exchange's metadata as the fixtures give it: `perpDexs`, `spotMeta`,
/// the default dex's `meta` and an xyz `meta` that carries every package
/// market at its index, with isolated-only and filler rows around them.
struct Exchange {
    dexs: Value,
    spot: Value,
    default: Value,
    xyz: Value,
}

fn exchange() -> Exchange {
    let read = |s: &str| -> Value { serde_json::from_str(s).unwrap() };
    let mut xyz = xyz_meta();
    let universe = xyz["universe"].as_array_mut().unwrap();
    while universe.len() < 140 {
        let i = universe.len();
        universe.push(json!({"name": format!("xyz:FILL{i}"), "szDecimals": 2, "maxLeverage": 10}));
    }
    for (name, asset, sz, _) in ADDED {
        universe[(asset - 110_000) as usize] =
            json!({"name": name, "szDecimals": sz, "maxLeverage": 10});
    }
    for i in ISOLATED_ONLY {
        let row = &mut universe[i as usize];
        row["onlyIsolated"] = json!(true);
        row["marginMode"] = json!("strictIsolated");
    }
    Exchange {
        dexs: read(include_str!(
            "../tests/fixtures/hyperliquid-markets/perpDexs.json"
        )),
        spot: read(include_str!(
            "../tests/fixtures/hyperliquid-markets/spotMeta.json"
        )),
        default: read(include_str!(
            "../tests/fixtures/hyperliquid-markets/meta.json"
        )),
        xyz,
    }
}

impl Exchange {
    fn snapshot(&self, b: &HyperliquidBlock) -> Snapshot {
        let default =
            parse_snapshot_declared("", &self.dexs, &self.default, &self.spot, Some(b)).unwrap();
        let xyz =
            parse_snapshot_declared("xyz", &self.dexs, &self.xyz, &self.spot, Some(b)).unwrap();
        merge_snapshots(default, vec![xyz])
    }
}

fn market_ref(dex: &str, asset_id: u32, name: &str) -> MarketRef {
    MarketRef {
        environment: "mainnet".into(),
        dex: dex.into(),
        asset_id,
        name: name.into(),
    }
}

/// The reference the package's market `m` asks for.
fn package_ref(m: &crate::packages::HyperliquidMarket) -> MarketRef {
    market_ref(if m.dex == 0 { "" } else { "xyz" }, m.asset, &m.name)
}

#[test]
fn package_harness_the_040_shape_is_a_valid_template() {
    let m = package();
    validate_permission_template(&m).unwrap();
    let b = block_of(&m);
    assert_eq!(b.markets.len(), 25);
    assert_eq!(b.markets.iter().filter(|m| m.dex == 1).count(), 22);
    assert!(b.markets.iter().all(|m| m.cross), "0.4.0 lists cross only");
    for (name, asset, _, position) in ADDED {
        assert_eq!(b.market(asset).unwrap().position, position, "{name}");
    }
}

#[test]
fn package_harness_every_listed_market_resolves_cross_with_its_precision() {
    let b = block_of(&package());
    let s = exchange().snapshot(&b);
    for m in &b.markets {
        let id = s
            .resolve(&package_ref(m))
            .unwrap_or_else(|e| panic!("{} refused: {e}", m.name));
        assert_eq!(id.market.asset_id, m.asset, "{}", m.name);
        assert_eq!(id.sz_decimals, m.sz_decimals, "{}", m.name);
        assert_eq!(
            id.size_scale_factor,
            10u64.pow(8 - u32::from(m.sz_decimals)),
            "{}",
            m.name
        );
        assert_eq!(id.margin_mode, "cross", "{}", m.name);
        assert_eq!(id.dex_index, m.dex, "{}", m.name);
    }
    // Nothing outside the package is offered on the xyz dex.
    let offered = s
        .candidates
        .iter()
        .filter(|c| c.dex_index == 1 && c.compatible)
        .count();
    assert_eq!(offered, 22);
}

#[test]
fn package_harness_isolated_only_and_unlisted_markets_are_refused_plainly() {
    let b = block_of(&package());
    let x = exchange();
    let s = x.snapshot(&b);
    for i in ISOLATED_ONLY {
        let name = x.xyz["universe"][i as usize]["name"].as_str().unwrap();
        let err = s
            .resolve(&market_ref("xyz", 110_000 + i, name))
            .unwrap_err()
            .to_string();
        assert!(err.contains(UNLISTED_DEX_MARKET), "{name}: {err}");
    }
    // An isolated-only market the package did list (as a cross market) is
    // refused too: Orbit does not switch margin mode.
    let mut v = package_value();
    v["chains"]["999"]["hyperliquid"]["markets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"asset": 110_004, "cross": true, "dex": 1,
            "name": "xyz:FILL4", "position": "1135", "sz_decimals": 2}));
    v["chains"]["999"]["positions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"groupId": "0", "instructionKey": "hyperliquid-perp",
            "positionId": "1135", "vars": {"asset": "110004",
            "label": "xyz:FILL4 perpetual (USDC margin)", "sz_scale_factor": "1000000"}}));
    let m: PackageManifest = serde_json::from_value(v).unwrap();
    let b = block_of(&m);
    let s = x.snapshot(&b);
    let err = s
        .resolve(&market_ref("xyz", 110_004, "xyz:FILL4"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("changed; save and review again"), "{err}");
}

#[test]
fn package_harness_a_precision_drift_refuses_that_market_only() {
    let b = block_of(&package());
    let mut x = exchange();
    // The exchange moves xyz:MU from 3 to 4 size decimals after signing.
    x.xyz["universe"][15]["szDecimals"] = json!(4);
    let s = x.snapshot(&b);
    let err = s
        .resolve(&market_ref("xyz", 110_015, "xyz:MU"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("changed; save and review again"), "{err}");
    let fine = b
        .markets
        .iter()
        .filter(|m| s.resolve(&package_ref(m)).is_ok())
        .count();
    assert_eq!(fine, 24);
}

/// #158: an isolated position on one package market is read as isolated on
/// that market and leaves every other market flat. The limits' side of it is
/// in `core_perp_isolated_limits_e2e_test.rs`.
#[cfg(feature = "write")]
#[test]
fn package_harness_an_isolated_position_stays_on_its_own_market() {
    use crate::pipeline::core_perp::dex::dex_position;
    let b = block_of(&package());
    let state = json!({"assetPositions":[{"type":"oneWay","position":{
        "coin": "xyz:TSLA", "szi": "0.5",
        "leverage": {"type":"isolated","value":5,"rawUsd":"-40"}
    }}]});
    for m in &b.markets {
        let p = dex_position(&state, &m.name, m.sz_decimals)
            .unwrap_or_else(|e| panic!("{}: {e}", m.name));
        if m.name == "xyz:TSLA" {
            assert!(p.isIsolated);
            assert_eq!(p.szi, 500);
            assert_eq!(p.leverage, 5);
        } else {
            assert!(!p.isIsolated && p.szi == 0, "{}", m.name);
        }
    }
}

/// #201: the three matured claims that tripped the watchdog, settled in one
/// receipt. Each burns its ticket and is paid by its own queue, so none is
/// an unpriceable outflow; a payout from another contract still is.
#[test]
fn package_harness_matured_claims_are_valued_by_their_payout() {
    use crate::chain::module::IERC20;
    use crate::chain::position_value::{
        safe_token_flows, safe_transfer_tokens, unpriceable_outflow,
    };
    use alloy::primitives::{Address, Bytes, U256};
    use alloy::rpc::types::Log;
    use alloy::sol_types::SolEvent as _;
    let transfer = |token: Address, from: Address, to: Address, value: u128| Log {
        inner: alloy::primitives::Log {
            address: token,
            data: IERC20::Transfer {
                from,
                to,
                value: U256::from(value),
            }
            .encode_log_data(),
        },
        ..Default::default()
    };
    let ticket = |nft: Address, from: Address, id: u64| Log {
        inner: alloy::primitives::Log::new_unchecked(
            nft,
            vec![
                IERC20::Transfer::SIGNATURE_HASH,
                from.into_word(),
                Address::ZERO.into_word(),
                U256::from(id).into(),
            ],
            Bytes::new(),
        ),
        ..Default::default()
    };
    let safe = Address::repeat_byte(0x5a);
    let stock = Address::repeat_byte(0x77);
    let e14 = 100_000_000_000_000u128;
    // Paid out, 18 decimals: 0.6636, 0.3141, 0.1808.
    let payouts = [6_636 * e14, 3_141 * e14, 1_808 * e14];
    let mut logs = Vec::new();
    // The claim's management instruction calls each queue (and the stray one below).
    let stray = Address::repeat_byte(0x24);
    let mut issuers = vec![stray];
    for (n, paid) in payouts.iter().enumerate() {
        let queue = Address::repeat_byte(0x21 + n as u8);
        issuers.push(queue);
        logs.push(ticket(queue, safe, n as u64 + 1));
        logs.push(transfer(stock, queue, safe, *paid));
    }
    assert_eq!(unpriceable_outflow(&logs, safe, &[], &issuers), None);
    // Without the queues as call targets, the first ticket is refused.
    assert_eq!(
        unpriceable_outflow(&logs, safe, &[], &[]),
        Some(Address::repeat_byte(0x21))
    );
    let (tokens, refused) = safe_transfer_tokens(&logs, safe, &issuers);
    assert!(refused.is_empty());
    let total: u128 = payouts.iter().sum();
    assert_eq!(
        safe_token_flows(&logs, safe, &tokens),
        vec![(stock, U256::from(total), U256::ZERO)]
    );
    // A fourth ticket paid by a contract other than its queue stays refused,
    // even though the call targets the queue.
    logs.push(ticket(stray, safe, 4));
    logs.push(transfer(stock, Address::repeat_byte(0x99), safe, 1));
    assert_eq!(unpriceable_outflow(&logs, safe, &[], &issuers), Some(stray));
}
