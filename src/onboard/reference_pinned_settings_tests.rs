//! Issue 264: the HyperCore settings re-read at the head goes over every configured endpoint, so an
//! endpoint that refuses a HyperCore read at an explicit block number is passed over. Nothing is
//! relaxed: a different answer is still a change, and no usable answer anywhere still refuses.

use super::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const HEAD: u64 = 100;
const MARGIN_TOKEN: Address =
    alloy::primitives::address!("000000000000000000000000000000000000080c");

/// How a stand-in node answers an `eth_call` at an explicit block number.
#[derive(Clone, Copy)]
enum Answers {
    /// PublicNode's fault: "out of gas" for a HyperCore read at any explicit block.
    RefusesPinned,
    /// This word, every time.
    Word(u8),
    /// The call reverts.
    Reverts,
}

/// A HyperEVM node at `HEAD` that answers `eth_call` as `answers` says. Records each call's block.
async fn node(answers: Answers) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let log = log.clone();
            async move {
                let id = req["id"].clone();
                let ok = |result: Value| axum::Json(json!({"jsonrpc":"2.0","id":id,"result":result}));
                match req["method"].as_str().unwrap_or("") {
                    "eth_chainId" => ok(json!("0x3e7")),
                    "eth_blockNumber" => ok(json!(format!("{HEAD:#x}"))),
                    "eth_call" => {
                        let at = req["params"][1].as_str().unwrap_or("latest").to_string();
                        log.lock().unwrap().push(at.clone());
                        let pinned = at.starts_with("0x");
                        match answers {
                            Answers::RefusesPinned if pinned => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],
                                "error":{"code":-32603,"message":"out of gas: gas exhausted during precompiled contract execution: 50000000"}})),
                            Answers::RefusesPinned => ok(json!(format!("0x{}", "07".repeat(32)))),
                            Answers::Reverts => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],
                                "error":{"code":3,"message":"execution reverted"}})),
                            Answers::Word(w) => ok(json!(format!("0x{}", format!("{w:02x}").repeat(32)))),
                        }
                    }
                    _ => ok(Value::Null),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    crate::chain::pacing::forget(&url);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen, server)
}

fn word(w: u8) -> Bytes {
    Bytes::from(vec![w; 32])
}

/// The margin token's decimals as read at block `h` (the order's pinned block).
fn settings(at_h: Bytes) -> Vec<(&'static str, Address, Vec<u8>, Bytes)> {
    vec![(
        "the margin token's decimals",
        MARGIN_TOKEN,
        vec![0u8; 32],
        at_h,
    )]
}

async fn check(primary_url: &str, urls: &[String], at_h: Bytes) -> Result<(), SettingCheck> {
    let primary =
        crate::chain::provider_from_endpoints(&[primary_url.to_string()], "rpc_urls").unwrap();
    let ep = crate::reads::pinned_call::PinnedEndpoints {
        primary: &primary,
        urls,
        cooldown_dir: None,
    };
    settings_unchanged_at_head_on(&ep, HEAD - 2, &settings(at_h)).await
}

/// The default order (PublicNode first): the first endpoint refuses the pinned HyperCore read with
/// "out of gas", the next one answers the same value, and the order is not held back.
#[tokio::test]
async fn an_endpoint_that_refuses_pinned_hypercore_reads_is_passed_over() {
    let (refusing, refusing_seen, a) = node(Answers::RefusesPinned).await;
    let (serving, serving_seen, b) = node(Answers::Word(7)).await;
    let urls = vec![refusing.clone(), serving.clone()];
    assert_eq!(check(&refusing, &urls, word(7)).await, Ok(()));
    // Both were asked at the head the configured connection reported, never at `latest`.
    let at = format!("{HEAD:#x}");
    assert!(refusing_seen.lock().unwrap().iter().all(|b| *b == at));
    assert_eq!(*serving_seen.lock().unwrap(), vec![at]);
    a.abort();
    b.abort();
}

/// A different answer from the endpoint that serves the read is still a change: refused.
#[tokio::test]
async fn a_different_answer_from_the_next_endpoint_is_still_a_change() {
    let (refusing, _, a) = node(Answers::RefusesPinned).await;
    let (serving, _, b) = node(Answers::Word(8)).await;
    let urls = vec![refusing.clone(), serving];
    assert!(matches!(
        check(&refusing, &urls, word(7)).await,
        Err(SettingCheck::Changed(_))
    ));
    a.abort();
    b.abort();
}

/// No endpoint gives a usable answer (refusals and a revert): unconfirmed, so the order is refused
/// and retryable, never let through.
#[tokio::test]
async fn no_usable_answer_on_any_endpoint_still_refuses() {
    let (refusing, _, a) = node(Answers::RefusesPinned).await;
    let (reverting, _, b) = node(Answers::Reverts).await;
    let urls = vec![refusing.clone(), reverting];
    let Err(SettingCheck::Unconfirmed(why)) = check(&refusing, &urls, word(7)).await else {
        panic!("no usable answer must refuse as unconfirmed");
    };
    assert!(
        why.contains("did not give a usable answer for the margin token's decimals"),
        "{why}"
    );
    a.abort();
    b.abort();
}

/// The head hasn't moved past the pinned block: nothing to re-read, as before.
#[tokio::test]
async fn nothing_is_read_when_the_head_is_the_pinned_block() {
    let (refusing, seen, a) = node(Answers::RefusesPinned).await;
    let primary =
        crate::chain::provider_from_endpoints(std::slice::from_ref(&refusing), "rpc_urls").unwrap();
    let urls = vec![refusing.clone()];
    let ep = crate::reads::pinned_call::PinnedEndpoints {
        primary: &primary,
        urls: &urls,
        cooldown_dir: None,
    };
    assert_eq!(
        settings_unchanged_at_head_on(&ep, HEAD, &settings(word(7))).await,
        Ok(())
    );
    assert!(seen.lock().unwrap().is_empty());
    a.abort();
}
