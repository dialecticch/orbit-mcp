//! The optional on-chain pause step.

use super::*;

#[test]
fn the_route_is_never_a_guess() {
    assert_eq!(choose(Some(true), true), Route::Already);
    assert_eq!(choose(Some(true), false), Route::Already);
    assert_eq!(choose(Some(false), true), Route::Guardian);
    assert_eq!(choose(Some(false), false), Route::Owner);
    // An unreadable module is neither paused nor sent anything.
    assert_eq!(choose(None, true), Route::Unknown);
    assert_eq!(choose(None, false), Route::Unknown);
}

#[test]
fn every_sentence_is_plain_and_names_the_network() {
    for state in [
        OnchainState::Paused,
        OnchainState::Running,
        OnchainState::Sent,
        OnchainState::WaitingForYou,
        OnchainState::Unknown,
    ] {
        for action in [Action::Read, Action::Pause, Action::Resume] {
            let s = sentence("Base", state, action);
            assert!(s.starts_with("Base: "), "{s}");
            for word in [
                "guardian", "module", "0x", "_", "batch", "co-owner", "owners",
            ] {
                assert!(!s.to_ascii_lowercase().contains(word), "{s}");
            }
        }
    }
    assert_eq!(
        sentence("Base", OnchainState::Sent, Action::Pause),
        "Base: the pause was sent by your protection key. No signature needed."
    );
    assert_eq!(
        sentence("Ethereum", OnchainState::WaitingForYou, Action::Pause),
        "Ethereum: approve the pause in your Safe app. It’s waiting under Needs you."
    );
    assert_eq!(
        sentence("Base", OnchainState::Paused, Action::Read),
        "Base: paused on-chain. Only you can lift it."
    );
    assert!(sentence("Base", OnchainState::Unknown, Action::Pause).contains("Nothing was sent"));
}

fn batch(safe: &str, function: &str) -> WaitingBatch {
    WaitingBatch {
        safe: safe.into(),
        chain: "base".into(),
        function: function.into(),
        safe_tx_hash: format!("0x{}", "a".repeat(64)),
        tx_builder_json: json!({"transactions": []}),
        safe_app_url: Some("https://app.safe.global/transactions/queue?safe=base:0x1".into()),
        prepared_unix: 100,
    }
}

#[test]
fn a_prepared_change_waits_until_the_module_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    assert!(waiting(state).is_empty());
    remember(state, batch("base-safe", "pause")).unwrap();
    remember(state, batch("eth-safe", "pause")).unwrap();
    // A second ask for the same Safe replaces the first.
    remember(state, batch("base-safe", "pause")).unwrap();
    assert_eq!(waiting(state).len(), 2);
    // Still running: the pause is still waiting.
    settle(state, "base-safe", false).unwrap();
    assert_eq!(waiting(state).len(), 2);
    // Paused: done.
    settle(state, "base-safe", true).unwrap();
    assert_eq!(
        waiting(state)
            .iter()
            .map(|w| w.safe.as_str())
            .collect::<Vec<_>>(),
        ["eth-safe"]
    );
    // A lift waits until the module runs again.
    remember(state, batch("eth-safe", "unpause")).unwrap();
    settle(state, "eth-safe", true).unwrap();
    assert_eq!(waiting(state).len(), 1);
    settle(state, "eth-safe", false).unwrap();
    assert!(waiting(state).is_empty());
}

#[test]
fn a_waiting_change_is_a_needs_you_signature_with_the_file() {
    let item = need_item(&batch("base-safe", "pause"));
    assert_eq!(item.id, "onchain:base-safe");
    assert_eq!(item.kind, "signature");
    assert_eq!(item.title, "Approve the on-chain pause on Base");
    let b = item.batch.unwrap();
    assert_eq!(b["file_name"], "base-safe-pause.json");
    assert!(b["tx_builder_json"].is_object());
    assert_eq!(
        need_item(&batch("x", "unpause")).title,
        "Approve lifting the on-chain pause on Base"
    );
}

#[test]
fn networks_have_their_names() {
    assert_eq!(network_name("mainnet"), "Ethereum");
    assert_eq!(network_name("base"), "Base");
    assert_eq!(network_name("hyperevm"), "HyperEVM");
}

/// The guardian's own `pause()` is a broadcast
/// like every gas send, so it leaves an audit record: requested before it
/// goes out, and its outcome after.
#[tokio::test]
async fn a_guardian_pause_leaves_an_audit_record() {
    use crate::chain::ProvidersExt as _;
    use alloy::signers::local::PrivateKeySigner;
    use axum::{Json, Router, routing::post};
    let app = Router::new().route(
        "/rpc",
        post(|Json(req): Json<Value>| async move {
            let result = match req["method"].as_str().unwrap_or_default() {
                "eth_chainId" => json!("0x2105"),
                "eth_getTransactionCount" => json!("0x0"),
                "eth_sendRawTransaction" => {
                    let raw = req["params"][0].as_str().unwrap_or_default();
                    let bytes = alloy::hex::decode(raw).unwrap_or_default();
                    json!(alloy::primitives::keccak256(bytes))
                }
                _ => Value::Null,
            };
            Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rpc", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let mut ctx = service.pipeline_snapshot();
    ctx.settings
        .rpc_urls
        .insert("base".into(), crate::settings::Endpoints::One(url));
    ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
        .await
        .unwrap();
    let mut cfg = ctx.settings.machines["demo"].clone();
    cfg.chain = "base".into();
    cfg.module = Address::repeat_byte(0x4d);
    let signer = PrivateKeySigner::random();
    let from = signer.address();
    guardian_pause(&ctx, "demo", &cfg, signer.into(), from, 1_000_000_000)
        .await
        .unwrap();
    let log = std::fs::read_to_string(ctx.audit.path()).unwrap();
    let rows: Vec<Value> = log
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|e: &Value| e["tool"] == "pause_module")
        .collect();
    assert!(
        rows.iter().any(|e| e["outcome"] == "signature_requested"),
        "{log}"
    );
    assert!(
        rows.iter().any(|e| e["outcome"] == "mainnet_broadcast"),
        "{log}"
    );
}
