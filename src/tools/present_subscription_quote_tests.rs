//! `present_subscription_quote` must not stage a quote while this curator's billing read is
//! unconfirmed (refused or did not answer) rather than a definite "no plan"; otherwise the
//! plan could be paid for twice.
use super::*;
use crate::packages::test_support::{VECTORS_ADDR, VECTORS_KEY, demo_manifest, sign_manifest};
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};

fn signed_pricing() -> Value {
    let mut v = json!({"schema_version":"1","curator":{"id":"dialectic","pubkey":VECTORS_ADDR},"tiers":[
        {"id":"free","rank":0},
        {"id":"basic","rank":1,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000003","amount":"0.002","period_s":120,"grace_s":30}]},
        {"id":"pro","rank":2,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000004","amount":"0.02","period_s":120,"grace_s":30}]}
    ]});
    crate::packages::test_support::signed_catalog_fixture(
        &mut v,
        "makina-package-catalog/1/catalog",
    );
    v
}

/// A signed catalog plus a Base RPC (chain id 8453, USDC decimals 6), so
/// `current_subscription_quote` succeeds and the test reaches the staging branch.
async fn quote_stub() -> (String, tokio::task::JoinHandle<()>) {
    let pricing = signed_pricing();
    let app = axum::Router::new()
        .route(
            "/v1/catalog",
            axum::routing::get(move || {
                let pricing = pricing.clone();
                async move { axum::Json(pricing) }
            }),
        )
        .route(
            "/",
            axum::routing::post(|axum::Json(rpc): axum::Json<Value>| async move {
                axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (endpoint, server)
}

/// A curator billing endpoint that refuses every read (HTTP 401) — the
/// "could not be confirmed" case, distinct from a definite "no plan".
async fn refusing_curator() -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new()
        .fallback(|| async { (axum::http::StatusCode::UNAUTHORIZED, "curator unavailable") });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (endpoint, server)
}

/// A feed-bearing package for `demo`, curator `dialectic`, with a key on
/// file, so `get_billing_status` actually asks `endpoint` rather than
/// reporting `no_key`.
fn install_feed_package(svc: &Service, endpoint: &str) {
    let mut v = demo_manifest("dialectic/hyperliquid-perps", Some(endpoint));
    sign_manifest(&mut v, VECTORS_KEY);
    let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: Some("dlk_lane_b_fixture".into()),
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// The Safe already pays for pro; its curator billing read just refused (an outage, not a
/// verdict). `present_subscription_quote` must refuse to stage a quote.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_billing_read_blocks_the_quote_instead_of_staging_it() {
    let dir = tempfile::tempdir().unwrap();
    let (rpc_endpoint, rpc_server) = quote_stub().await;
    let (curator_endpoint, curator_server) = refusing_curator().await;
    let rpc_for_settings = rpc_endpoint.clone();
    let svc = crate::tools::tests::offline_service_with(dir.path(), move |settings| {
        settings.machines.get_mut("demo").unwrap().chain = "base".into();
        settings.rpc_urls.insert(
            "base".into(),
            serde_json::from_value(json!(rpc_for_settings)).unwrap(),
        );
        settings.packages.catalog_url = Some(format!("{rpc_for_settings}/v1/catalog"));
        settings
            .packages
            .trusted_curators
            .insert("dialectic".into(), VECTORS_ADDR.parse().unwrap());
    })
    .await;
    install_feed_package(&svc, &curator_endpoint);

    let result = svc
        .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
            machine: Some("demo".into()),
            tier: Some("pro".into()),
        }))
        .await;
    rpc_server.abort();
    curator_server.abort();

    let err = result.expect_err("a quote must not be staged against an unconfirmed billing read");
    assert_eq!(err.data.as_ref().unwrap()["code"], "billing_unconfirmed");
    // The agent's step (read get_billing_status first, do not pay twice) lives in data.next,
    // not in the owner-visible message.
    let next = err.data.as_ref().unwrap()["next"]
        .as_str()
        .expect("next is a string");
    assert!(next.contains("get_billing_status"), "{next}");
    assert!(next.to_lowercase().contains("not pay again"), "{next}");
    assert!(err.message.contains("pro plan"), "{err:?}");
    // The owner-visible message is plain and leaks no tool name.
    for tool in [
        "get_billing_status",
        "present_subscription_quote",
        "run_quick_setup",
    ] {
        assert!(!err.message.contains(tool), "{err:?}");
    }
    // No review was staged for this payer.
    let payer = svc.subscription_payer("demo").unwrap();
    assert!(
        crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
            .unwrap()
            .is_none(),
        "no quote should have been staged"
    );
}

/// With no feed-bearing package installed at all (nothing to ask billing about for this
/// curator), the guard does not fire: this is the "no curator on file yet" quote path.
#[tokio::test(flavor = "multi_thread")]
async fn no_installed_package_does_not_block_a_first_quote() {
    let dir = tempfile::tempdir().unwrap();
    let (rpc_endpoint, rpc_server) = quote_stub().await;
    let rpc_for_settings = rpc_endpoint.clone();
    let svc = crate::tools::tests::offline_service_with(dir.path(), move |settings| {
        settings.machines.get_mut("demo").unwrap().chain = "base".into();
        settings.rpc_urls.insert(
            "base".into(),
            serde_json::from_value(json!(rpc_for_settings)).unwrap(),
        );
        settings.packages.catalog_url = Some(format!("{rpc_for_settings}/v1/catalog"));
        settings
            .packages
            .trusted_curators
            .insert("dialectic".into(), VECTORS_ADDR.parse().unwrap());
    })
    .await;

    let result = svc
        .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
            machine: Some("demo".into()),
            tier: Some("pro".into()),
        }))
        .await;
    rpc_server.abort();

    let body = result.expect("no curator on file yet must not block a first quote");
    let v: Value = serde_json::from_str(&body.content[0].as_text().unwrap().text).unwrap();
    assert!(!v["quote"].is_null(), "{v}");
}
