//! Local oracle-route price reads for FEED-LESS packages.
//!
//! The Starter Kit serves no curator feed: the prices it needs are already
//! configured on-chain by its own `runtime_requirements` — each `feed_route`
//! declares `setFeedRoute(token, feed1, staleness1, feed2, staleness2)`, i.e.
//! token → Chainlink aggregator → heartbeat. So Orbit reads them itself
//! over its own RPC.
//!
//! ADVISORY ONLY. These numbers are display/context: they never feed NAV,
//! valuation or exit sizing — those come from the caliber's on-chain oracle
//! route (`reads::oracle::read_price` via the module's OracleRegistry), which
//! stays authoritative. The distinction is carried in the output so an agent
//! cannot quietly promote one into the other.

use alloy::primitives::Address;
use serde::Serialize;

use crate::chain::{RootProvider, module::IAggregatorV3};

/// One declared route: what the package told the Safe to register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredRoute {
    pub package_id: String,
    pub token: Address,
    pub feed: Address,
    /// The route's staleness threshold — the aggregator's heartbeat + margin
    /// as the curator declared it.
    pub heartbeat_s: u64,
}

/// Extract every `setFeedRoute` the installed packages declare for this
/// chain. Pure: no chain access, so it is testable without an RPC.
pub fn declared_routes(
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<DeclaredRoute> {
    let mut out = Vec::new();
    for pkg in installed {
        // The shared parser decodes the positional args.
        for (req, route) in
            crate::packages::FeedRouteArgs::all_declared(&pkg.manifest, chain_id, registry)
        {
            if req.req_type != "feed_route" {
                continue;
            }
            for (feed, heartbeat_s) in [
                (route.feed1, route.staleness1_s),
                (route.feed2, route.staleness2_s),
            ] {
                if feed == alloy::primitives::Address::ZERO {
                    continue;
                }
                out.push(DeclaredRoute {
                    package_id: pkg.package_id.clone(),
                    token: route.token,
                    feed,
                    heartbeat_s,
                });
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct AdvisoryPrice {
    pub package_id: String,
    pub token: String,
    pub feed: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Decimal string in the aggregator's own decimals (never a float).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at_unix: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_s: Option<u64>,
    pub heartbeat_s: u64,
    /// `fresh` | `stale` (age > declared heartbeat) | `unverified` (the read
    /// failed — never a guessed price).
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Read each declared route's aggregator. A failed read is `unverified`: could-not-read never
/// becomes a number.
pub async fn read_advisory_prices(
    provider: &RootProvider,
    routes: &[DeclaredRoute],
    now: i64,
) -> Vec<AdvisoryPrice> {
    let mut out = Vec::with_capacity(routes.len());
    for r in routes {
        let agg = IAggregatorV3::new(r.feed, provider);
        let mut p = AdvisoryPrice {
            package_id: r.package_id.clone(),
            token: format!("{:?}", r.token),
            feed: format!("{:?}", r.feed),
            description: None,
            answer: None,
            decimals: None,
            updated_at_unix: None,
            age_s: None,
            heartbeat_s: r.heartbeat_s,
            status: "unverified",
            detail: None,
        };
        match agg.latestRoundData().call().await {
            Err(e) => {
                p.detail = Some(format!("latestRoundData: {e}"));
                out.push(p);
                continue;
            }
            Ok(rd) => {
                p.answer = Some(rd.answer.to_string());
                let updated = u64::try_from(rd.updatedAt).unwrap_or(0);
                p.updated_at_unix = Some(updated);
                let age = (now - updated as i64).max(0) as u64;
                p.age_s = Some(age);
                // A zero/negative answer is not a price — say so rather than
                // publishing it.
                if rd.answer <= alloy::primitives::I256::ZERO {
                    p.status = "unverified";
                    p.detail =
                        Some("aggregator answer is not positive — not a usable price".into());
                } else if r.heartbeat_s > 0 && age > r.heartbeat_s {
                    p.status = "stale";
                    p.detail = Some(format!(
                        "age {age}s exceeds the route's declared heartbeat {}s",
                        r.heartbeat_s
                    ));
                } else {
                    p.status = "fresh";
                }
            }
        }
        p.decimals = agg.decimals().call().await.ok();
        p.description = agg.description().call().await.ok();
        out.push(p);
    }
    out
}

/// The one-line contract that rides with every advisory price set.
pub const ADVISORY_NOTE: &str = "ADVISORY ONLY (display/context): these are direct reads of the Chainlink aggregators the package's declared feed routes point at, over Orbit's own RPC. They are NOT valuation: NAV, position values and exit sizing come from the caliber's on-chain oracle route (get_oracle_price / get_portfolio) and remain authoritative. Never substitute one for the other.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

    fn installed(v: serde_json::Value) -> crate::packages::registry::InstalledPackage {
        crate::packages::registry::InstalledPackage {
            package_id: v["package_id"].as_str().unwrap().to_string(),
            version: "1.0.0".into(),
            installed_at_unix: 0,
            api_key: None,
            manifest: serde_json::from_value(v).unwrap(),
            content_hash: None,
            signed_manifest: None,
        }
    }

    /// The declared `setFeedRoute` args ARE the price source for a feed-less
    /// package: token → aggregator → heartbeat, both feeds when present, the
    /// zero-address second feed skipped.
    #[test]
    fn declared_routes_extract_token_feed_and_heartbeat() {
        let mut v = demo_manifest("dialectic/starter-kit", None);
        // Second route with BOTH feeds populated.
        v["chains"]["8453"]["runtime_requirements"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "type": "feed_route", "who": "safe_owner",
                "check": { "fn": "isFeedRouteRegistered(address)", "args": ["0x4200000000000000000000000000000000000006"], "expect": "true" },
                "set": { "fn": "setFeedRoute(address,address,uint256,address,uint256)",
                         "args": ["0x4200000000000000000000000000000000000006",
                                  "0x0000000000000000000000000000000000000f01", "1200",
                                  "0x0000000000000000000000000000000000000f02", "3600"] },
            }));
        sign_manifest(&mut v, VECTORS_KEY);
        let routes = declared_routes(
            &[installed(v)],
            8453,
            &crate::bridges::selection::BridgeScope::Published,
        );

        // demo's USDC route (feed1 only, second is address(0) → skipped) +
        // the WETH route's two feeds = 3.
        assert_eq!(routes.len(), 3, "{routes:?}");
        let usdc = &routes[0];
        assert_eq!(
            usdc.feed,
            "0x0000000000000000000000000000000000000fed"
                .parse::<Address>()
                .unwrap()
        );
        assert_eq!(usdc.heartbeat_s, 3600);
        assert!(
            routes.iter().all(|r| r.feed != Address::ZERO),
            "zero feed must be skipped"
        );
        assert!(
            routes
                .iter()
                .any(|r| r.heartbeat_s == 1200 && r.package_id == "dialectic/starter-kit")
        );

        // A package for another chain contributes nothing here.
        assert!(
            declared_routes(
                &[installed({
                    let mut v = demo_manifest("dialectic/other", None);
                    sign_manifest(&mut v, VECTORS_KEY);
                    v
                })],
                1,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty()
        );
    }
}
