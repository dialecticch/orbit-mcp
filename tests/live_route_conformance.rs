//! Walk the route comparator against the LIVE module, not a fixture. Mock tests cannot catch a
//! comparator the evaluation path never calls, so this walks the real mainnet module and prints
//! what it finds; the assertions are about the two surfaces agreeing with the comparator, not
//! about any particular chain state.
//!
//! Requires a mainnet RPC:
//!   ORBIT_E2E_RPC_MAINNET=<url> cargo test --test live_route_conformance \
//!     --features write -- --ignored --nocapture
//!
//! `ORBIT_E2E_MAINNET_MODULE` is the module under test; the tests skip without it.

use alloy::{
    primitives::{Address, U256},
    providers::{Provider, ProviderBuilder},
};
use orbit_mcp::{
    chain::module::IOracleRegistry,
    packages::{FeedRoute, RouteLeg},
    setup::conformance::{RouteConformance, check_route, observe_route},
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

/// The live mainnet deployment (config.toml `machines.mainnet_safe`); the module comes from
/// `ORBIT_E2E_MAINNET_MODULE`, and the tests skip without it.
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");
const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";

const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
const WETH: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";
const WEETH: &str = "0xCd5fE23C85820F7B72D0926FC9b05b43E359b7ee";

fn rpc() -> String {
    std::env::var("ORBIT_E2E_RPC_MAINNET").expect("set ORBIT_E2E_RPC_MAINNET to a mainnet endpoint")
}

#[tokio::test]
#[ignore = "requires a live mainnet RPC"]
async fn the_comparator_reaches_the_live_module_and_agrees_with_it() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let provider = ProviderBuilder::new()
        .connect(&rpc())
        .await
        .unwrap()
        .erased();
    let module: Address = MODULE.parse().unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let now = chrono::Utc::now().timestamp() as u64;
    let reg = IOracleRegistry::new(module, &provider);

    for (name, hex) in [("USDC", USDC), ("WETH", WETH), ("weETH", WEETH)] {
        let token: Address = hex.parse().unwrap();

        // What the module carries, through the same code path the probe uses
        // for a route no package declares.
        let obs = observe_route(&provider, module, safe, token, now).await;
        println!("\n{name} {hex}\n  observed: {}", obs.summary());
        assert!(
            obs.unreadable.is_empty(),
            "{name}: module reads failed: {:?}",
            obs.unreadable
        );
        if obs.legs.is_empty() {
            println!("  (no route registered — nothing to compare)");
            continue;
        }

        // Rebuild the on-chain route as if a package had declared exactly it.
        // The comparator must call that Satisfied: if it does not, the two
        // surfaces are being read inconsistently and every verdict built on
        // them is suspect.
        let legs: Vec<RouteLeg> = obs
            .legs
            .iter()
            .map(|l| RouteLeg {
                aggregator: l.aggregator.parse().unwrap(),
                max_age_s: l.tolerance_s.expect("tolerance read above"),
            })
            .collect();
        let as_declared = FeedRoute {
            token,
            legs: legs.clone(),
        };
        let verdict = check_route(&provider, module, safe, &as_declared).await;
        assert_eq!(
            verdict,
            RouteConformance::Satisfied,
            "{name}: a declaration identical to the chain must be satisfied"
        );
        println!("  declaring exactly this  -> Satisfied");

        // …and one second off must NOT be. This is the weETH shape: routing
        // identical, tolerance different, `isFeedRouteRegistered` still true.
        let mut off = as_declared.clone();
        off.legs[0].max_age_s += 1;
        let verdict = check_route(&provider, module, safe, &off).await;
        match &verdict {
            RouteConformance::Differs {
                routing,
                tolerance,
                tolerance_deltas,
                ..
            } => {
                assert!(!routing, "{name}: only the tolerance was perturbed");
                assert!(tolerance, "{name}: a 1s difference must be caught");
                println!(
                    "  declaring +1s on leg 1 -> Differs ({} @ {}s on-chain vs {}s declared)",
                    tolerance_deltas[0].aggregator,
                    tolerance_deltas[0].onchain_s,
                    tolerance_deltas[0].declared_s
                );
            }
            other => panic!("{name}: a 1s tolerance difference must be caught, got {other:?}"),
        }
        assert!(verdict.needs_registration(), "{name}: and must emit a fix");

        // The weETH shape: route the token somewhere else entirely and confirm the diagnostic still
        // carries every on-chain tolerance.
        let elsewhere = FeedRoute {
            token,
            legs: vec![RouteLeg {
                aggregator: "0x1111111111111111111111111111111111111111"
                    .parse()
                    .unwrap(),
                max_age_s: 108_000,
            }],
        };
        let verdict = check_route(&provider, module, safe, &elsewhere).await;
        let described = verdict.describe();
        println!("  declaring a different feed -> {described}");
        for leg in &obs.legs {
            let tol = leg.tolerance_s.expect("read above");
            assert!(
                described.contains(&format!("@ {tol}s")),
                "{name}: routing differs, but on-chain tolerance {tol}s is missing from: {described}"
            );
        }

        // The weaker question the manifest's own check asks, for contrast:
        // it is `true` for every one of these, conformant or not.
        let registered = reg
            .isFeedRouteRegistered(token)
            .from(safe)
            .call()
            .await
            .unwrap();
        println!("  isFeedRouteRegistered   -> {registered} (the question rc.3 was answering)");
        assert!(
            registered,
            "{name}: a token with a route must report registered"
        );
    }
}

/// The asymmetry the design rests on: routing is keyed by (token, leg), tolerance is keyed by FEED.
/// Checked against the live module; "one aggregator, one tolerance module-wide" and the
/// cross-package conflict refusal both depend on it.
#[tokio::test]
#[ignore = "requires a live mainnet RPC"]
async fn tolerance_is_keyed_by_feed_not_by_token() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let provider = ProviderBuilder::new()
        .connect(&rpc())
        .await
        .unwrap()
        .erased();
    let module: Address = MODULE.parse().unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let reg = IOracleRegistry::new(module, &provider);

    // Collect every aggregator each token routes through, with the tolerance
    // the module reports for it.
    let mut seen: std::collections::BTreeMap<Address, Vec<(String, U256)>> = Default::default();
    for (name, hex) in [("USDC", USDC), ("WETH", WETH), ("weETH", WEETH)] {
        let token: Address = hex.parse().unwrap();
        let r = reg.getFeedRoute(token).from(safe).call().await.unwrap();
        for feed in [r.feed1, r.feed2] {
            if feed == Address::ZERO {
                continue;
            }
            let tol = reg
                .getFeedStaleThreshold(feed)
                .from(safe)
                .call()
                .await
                .unwrap();
            println!("{name} leg {} -> {tol}s", feed.to_checksum(None));
            seen.entry(feed).or_default().push((name.into(), tol));
        }
    }

    // Any aggregator two tokens share must report ONE value. If the module
    // ever keyed this by (token, leg), this is where it would show.
    for (feed, claims) in &seen {
        if claims.len() < 2 {
            continue;
        }
        let distinct: std::collections::BTreeSet<U256> = claims.iter().map(|(_, t)| *t).collect();
        println!(
            "\nshared aggregator {} used by {:?}",
            feed.to_checksum(None),
            claims.iter().map(|(n, _)| n).collect::<Vec<_>>()
        );
        assert_eq!(
            distinct.len(),
            1,
            "{}: shared by {} tokens but reports {distinct:?} — tolerance would be keyed by (token, leg), not by feed",
            feed.to_checksum(None),
            claims.len()
        );
    }
}
