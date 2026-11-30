//! Replays real and synthetic Hyperliquid info-API fixtures through Orbit's public code paths.
//!
//! Covers `reads::hypercore::info_url` (loopback-only env override) and
//! `reads::hypercore::extra_agents` (`extraAgents` parsing). Fixtures:
//! tests/fixtures/real/hyperliquid/, see tests/fixtures/real/README.md.

use alloy::primitives::Address;
use orbit_mcp::reads::hypercore::{extra_agents, info_url};
use serde_json::Value;
// An async-aware mutex: two of this file's three tests hold the guard
// across an `.await` (serving the mock, then calling `extra_agents`), which
// a `std::sync::Mutex` guard must never do (clippy::await_holding_lock).
use tokio::sync::Mutex;

/// `ORBIT_HYPERLIQUID_INFO_URL` is process-global; this test file is its
/// only user in this binary, but serialise anyway against future additions.
static ENV_GUARD: Mutex<()> = Mutex::const_new(());

/// `info_url()` honours only a loopback override; any other value is ignored and the production
/// endpoint is used.
#[test]
fn info_url_only_honours_a_loopback_override() {
    let _g = ENV_GUARD.blocking_lock();
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    assert_eq!(info_url(), "https://api.hyperliquid.xyz/info");

    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", "https://evil.example/info") };
    assert_eq!(
        info_url(),
        "https://api.hyperliquid.xyz/info",
        "a non-loopback override must be ignored, not followed"
    );

    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", "http://127.0.0.1:9/info") };
    assert_eq!(info_url(), "http://127.0.0.1:9/info");

    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
}

async fn serve_extra_agents(body: Value) -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().route(
        "/info",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let body = body.clone();
            async move {
                assert_eq!(req["type"], "extraAgents");
                axum::Json(body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, server)
}

/// Replays the synthetic `extraAgents` shape through `extra_agents()`: numeric expiry, `null`
/// (never expires) and quoted-string expiry, which stays distinct from "never expires".
#[tokio::test]
async fn extra_agents_distinguishes_numeric_null_and_unreadable_expiry() {
    let _g = ENV_GUARD.lock().await;
    let fixture: Value = serde_json::from_str(include_str!(
        "fixtures/real/hyperliquid/extraAgents.synthetic.json"
    ))
    .unwrap();
    let (url, server) = serve_extra_agents(fixture).await;
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", format!("{url}/info")) };

    let safe: Address = Address::repeat_byte(0x0f);
    let (agents, _at) = extra_agents(safe).await.expect("a well-formed list parses");
    assert_eq!(agents.len(), 4, "{agents:?}");

    let numeric = &agents[0];
    assert_eq!(numeric.valid_until_ms, Some(1_900_000_000_000));
    assert!(!numeric.expiry_unreadable);

    let never_expires = &agents[2];
    assert_eq!(never_expires.valid_until_ms, None);
    assert!(
        !never_expires.expiry_unreadable,
        "a null validUntil is 'never expires', not 'unreadable': {never_expires:?}"
    );

    let unreadable = &agents[3];
    assert_eq!(
        unreadable.valid_until_ms, None,
        "a quoted-string validUntil cannot be read as a number"
    );
    assert!(
        unreadable.expiry_unreadable,
        "a quoted-string validUntil must be flagged unreadable, never \
         silently treated as 'never expires': {unreadable:?}"
    );

    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    server.abort();
}

/// A zero-address row (what a removal approves) is skipped and the rest of the list kept; an
/// unparseable address still refuses the whole list. Exercised inline.
#[tokio::test]
async fn a_zero_address_row_is_skipped_and_a_bad_one_fails_closed() {
    let _g = ENV_GUARD.lock().await;
    let agent = "0x00000000000000000000000000000000000000a1";
    let with_zero = serde_json::json!([
        {"address": "0x0000000000000000000000000000000000000000", "name": "safe-operator", "validUntil": null},
        {"address": agent, "name": "dialectic-safe", "validUntil": null}
    ]);
    let (url, server) = serve_extra_agents(with_zero).await;
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", format!("{url}/info")) };
    let safe: Address = Address::repeat_byte(0x0f);
    let (agents, _) = extra_agents(safe)
        .await
        .expect("a zero-address row is skipped, not a failed read");
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].address, agent.parse::<Address>().unwrap());
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    server.abort();

    let malformed = serde_json::json!([
        {"address": "0x00", "name": "x", "validUntil": null}
    ]);
    let (url, server) = serve_extra_agents(malformed).await;
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", format!("{url}/info")) };
    let err = extra_agents(safe)
        .await
        .expect_err("an unparseable address must refuse the whole list, not skip it");
    assert_eq!(err, "extra_agents_malformed");
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    server.abort();
}

/// The captured order fixtures hold distinct shapes: a spot-dex order (`@`-prefixed coin), a
/// reduce-only perp trigger and a plain perp resting order.
#[test]
fn the_captured_order_fixture_has_a_resting_a_trigger_and_a_spot_order() {
    for name in ["frontendOpenOrders", "openOrders"] {
        let path = format!("fixtures/real/hyperliquid/{name}.json");
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join(&path),
        )
        .unwrap();
        let rows: Vec<Value> = serde_json::from_str(&text).unwrap();
        assert_eq!(rows.len(), 3, "{name}: {rows:?}");

        let spot = rows
            .iter()
            .find(|r| r["coin"].as_str().unwrap().starts_with('@'))
            .unwrap_or_else(|| panic!("{name}: no spot-dex order: {rows:?}"));
        assert_ne!(spot["coin"], "BTC");
        assert_ne!(spot["coin"], "ETH");

        let reduce_only_trigger = rows
            .iter()
            .find(|r| r["reduceOnly"] == true && r["coin"] != spot["coin"])
            .unwrap_or_else(|| panic!("{name}: no reduce-only perp order: {rows:?}"));
        // A missing `reduceOnly` field means not reduce-only, so match "not true" rather than
        // "equals false".
        let plain_perp = rows
            .iter()
            .find(|r| r["coin"] != spot["coin"] && r["reduceOnly"] != true)
            .unwrap_or_else(|| panic!("{name}: no plain perp order: {rows:?}"));
        assert_ne!(
            reduce_only_trigger["coin"], plain_perp["coin"],
            "{name}: the reduce-only and plain perp rows must be genuinely \
             distinct orders, not the same row matched twice"
        );
    }
}
