//! Replays a captured HyperEVM precompile out-of-gas error through
//! `reads::pinned_call::pinned_call`.
//!
//! The failover endpoint answers at the same pinned block, and when every endpoint fails the error
//! carries the captured wording. Fixture: tests/fixtures/real/precompile/precompile_out_of_gas.json.

use alloy::primitives::Bytes;
use orbit_mcp::reads::pinned_call::{PinnedEndpoints, TOKEN_INFO, pinned_call};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const FIXTURE: &str = include_str!("fixtures/real/precompile/precompile_out_of_gas.json");

/// The exact JSON-RPC `error` object our fixture recorded, used verbatim as
/// a mock endpoint's response — never hand-retyped.
fn captured_error_body() -> Value {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is valid JSON");
    let error = fixture
        .get("error")
        .expect("fixture has a top-level `error`")
        .clone();
    assert!(
        error.get("message").and_then(Value::as_str).is_some(),
        "fixture error carries a message"
    );
    error
}

/// A JSON-RPC endpoint that records each pinned block requested and always answers the same way:
/// the captured out-of-gas error or a valid 32-byte precompile word (value 7).
async fn endpoint(
    fail_with: Option<Value>,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let log = log.clone();
            let fail_with = fail_with.clone();
            async move {
                use axum::response::IntoResponse;
                if req["method"] == "eth_call" {
                    log.lock()
                        .unwrap()
                        .push(req["params"][1].as_str().unwrap_or("?").to_owned());
                }
                if req["method"] == "eth_blockNumber" {
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":"0x64"}))
                        .into_response();
                }
                match &fail_with {
                    Some(error) => {
                        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":error}))
                            .into_response()
                    }
                    None => axum::Json(json!({
                        "jsonrpc":"2.0",
                        "id":req["id"],
                        "result": format!("0x{}", "00".repeat(31) + "07"),
                    }))
                    .into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen, server)
}

/// The primary returns the captured out-of-gas error; the failover endpoint answers at the same
/// pinned block.
#[tokio::test]
async fn a_real_out_of_gas_error_fails_over_to_a_working_endpoint_at_the_same_block() {
    let error = captured_error_body();
    let (bad, bad_seen, s1) = endpoint(Some(error)).await;
    let (good, good_seen, s2) = endpoint(None).await;

    let primary = orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test")
        .expect("primary provider");
    let urls = vec![bad.clone(), good.clone()];
    let ep = PinnedEndpoints {
        primary: &primary,
        urls: &urls,
        cooldown_dir: None,
    };

    let got = pinned_call(&ep, TOKEN_INFO, Bytes::from(vec![0u8; 32]), 100)
        .await
        .expect("a working endpoint recovers the read");
    assert_eq!(got.len(), 32);
    assert_eq!(
        got[31], 7,
        "the recovered bytes are the GOOD endpoint's answer"
    );

    for block in bad_seen
        .lock()
        .unwrap()
        .iter()
        .chain(good_seen.lock().unwrap().iter())
    {
        assert_eq!(
            block, "0x64",
            "every attempt — including the one that hit the real captured \
             out-of-gas error — is pinned to the same block, never latest"
        );
    }
    s1.abort();
    s2.abort();
}

/// When every endpoint fails, the propagated error carries the captured wording verbatim.
#[tokio::test]
async fn when_every_endpoint_gives_the_real_error_the_failure_names_it_verbatim() {
    let error = captured_error_body();
    let real_message = error["message"].as_str().unwrap().to_string();
    let (bad, _seen, s1) = endpoint(Some(error)).await;

    let primary = orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test")
        .expect("primary provider");
    let urls = vec![bad.clone()];
    let ep = PinnedEndpoints {
        primary: &primary,
        urls: &urls,
        cooldown_dir: None,
    };

    let err = pinned_call(&ep, TOKEN_INFO, Bytes::from(vec![0u8; 32]), 100)
        .await
        .expect_err("every endpoint failed the same real way");
    assert_eq!(err.block, 100);
    // Two attempts per pass (provider call, then the same url as failover); out of gas is
    // node-side, so a second pass follows after a pause.
    assert_eq!(err.attempts.len(), 4, "{err}");
    assert!(err.node_side, "{err}");
    assert!(
        err.attempts.iter().all(|a| a.contains(&real_message)),
        "the propagated failure carries the REAL captured wording, not a \
         canned one: {err}"
    );
    s1.abort();
}
