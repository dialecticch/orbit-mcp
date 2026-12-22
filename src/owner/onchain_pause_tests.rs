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

/// One network's connection, as the pause path reads it.
#[derive(Clone, Copy, PartialEq)]
enum Net {
    /// The guardian is registered there.
    Guarded,
    /// It isn't, so the owner's change has to be prepared.
    Unguarded,
    /// The connection takes requests and never answers.
    Silent,
}

/// A connection, and the raw transactions it was asked to send. A sent one stays pending.
async fn network(
    kind: Net,
    chain_id: u64,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::{Json, Router, routing::post};
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = sent.clone();
    let app = Router::new().route(
        "/rpc",
        post(move |Json(req): Json<Value>| {
            let seen = seen.clone();
            async move {
                if kind == Net::Silent {
                    std::future::pending::<()>().await;
                }
                let word = |n: u64| json!(format!("0x{n:064x}"));
                let result = match req["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => json!(format!("0x{chain_id:x}")),
                    "eth_blockNumber" => json!("0x64"),
                    "eth_gasPrice" => json!("0x3b9aca00"),
                    "eth_getBalance" => json!("0xde0b6b3a7640000"),
                    "eth_getTransactionCount" => {
                        let pending = req["params"][1] == "pending";
                        let n = if pending {
                            seen.lock().unwrap().len()
                        } else {
                            0
                        };
                        json!(format!("0x{n:x}"))
                    }
                    "eth_call" => {
                        let call = &req["params"][0];
                        let data = call["input"].as_str().or(call["data"].as_str());
                        let guardian =
                            alloy::hex::encode_prefixed(IMakinaXModule::isGuardianCall::SELECTOR);
                        let asks = data.unwrap_or_default().starts_with(&guardian);
                        word((asks && kind == Net::Guarded) as u64)
                    }
                    "eth_sendRawTransaction" => {
                        let raw = req["params"][0].as_str().unwrap_or_default().to_string();
                        let hash = alloy::primitives::keccak256(alloy::hex::decode(&raw).unwrap());
                        seen.lock().unwrap().push(raw);
                        json!(hash)
                    }
                    _ => Value::Null,
                };
                Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rpc", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, sent)
}

/// A service with the guardian's key on this machine and one Safe per `(name, network, module)`,
/// in name order.
async fn guarded_service(
    dir: &Path,
    urls: &[(&str, &str)],
    safes: &[(&str, &str, u8)],
) -> crate::tools::Service {
    use std::os::unix::fs::PermissionsExt;
    let signer = alloy::signers::local::PrivateKeySigner::random();
    alloy::signers::local::PrivateKeySigner::encrypt_keystore(
        dir,
        &mut rand::thread_rng(),
        signer.to_bytes(),
        b"test-pass",
        Some("guardian.json"),
    )
    .unwrap();
    std::fs::write(dir.join("guardian.pass"), "test-pass").unwrap();
    for file in ["guardian.json", "guardian.pass"] {
        std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let runtime = crate::watchdog_runtime::directory(dir);
    std::fs::create_dir_all(&runtime).unwrap();
    let text = format!(
        "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[safes.main]\nchain = \"base\"\n\
         safe = \"0x1111111111111111111111111111111111111111\"\n\
         module = \"0x2222222222222222222222222222222222222222\"\n\
         [guardian]\ntype = \"keystore\"\npath = {:?}\npassphrase_file = {:?}\n",
        dir.join("guardian.json").display().to_string(),
        dir.join("guardian.pass").display().to_string(),
    );
    crate::watchdog_config::parse(text.as_bytes()).unwrap();
    crate::watchdog_config::save(&runtime.join("watchdog.toml"), text.as_bytes()).unwrap();
    crate::tools::tests::offline_service_with(dir, |s| {
        let template = s.machines["demo"].clone();
        s.machines.clear();
        s.rpc_urls.clear();
        for (chain, url) in urls {
            s.rpc_urls.insert(
                (*chain).into(),
                crate::settings::Endpoints::One((*url).into()),
            );
        }
        for (name, chain, module) in safes {
            let mut cfg = template.clone();
            cfg.chain = (*chain).into();
            cfg.safe = Address::repeat_byte(module + 1);
            cfg.module = Address::repeat_byte(*module);
            cfg.guardian_address = Some(signer.address());
            s.machines.insert((*name).into(), cfg);
        }
    })
    .await
}

/// Ask for the pause and wait until the second network was asked to send one.
async fn second_is_paused(
    service: &crate::tools::Service,
    sent: &std::sync::Mutex<Vec<String>>,
) -> bool {
    let ctx = service.pipeline_snapshot();
    let names: Vec<_> = targets(&ctx).into_iter().map(|(n, _)| n).collect();
    assert_eq!(
        names,
        ["first", "second"],
        "the held-up network is asked first"
    );
    let asked = async {
        while sent.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = run(&ctx, Some(service), Action::Pause) => !sent.lock().unwrap().is_empty(),
        _ = asked => true,
        _ = tokio::time::sleep(std::time::Duration::from_secs(20)) => false,
    }
}

/// The first network has no guardian and its simulation never gets its turn (another action hangs
/// in it): the second is paused all the same.
#[tokio::test]
async fn a_hanging_simulation_does_not_hold_up_the_next_networks_pause() {
    let (first, first_sent) = network(Net::Unguarded, 8453).await;
    let (second, second_sent) = network(Net::Guarded, 999).await;
    let dir = tempfile::tempdir().unwrap();
    let service = guarded_service(
        dir.path(),
        &[("base", &first), ("hyperevm", &second)],
        &[("first", "base", 0x21), ("second", "hyperevm", 0x31)],
    )
    .await;
    let ctx = service.pipeline_snapshot();
    let _hanging = ctx.forks.exclusive("base").await;
    assert!(second_is_paused(&service, &second_sent).await);
    assert!(first_sent.lock().unwrap().is_empty());
}

/// The first network's connection never answers: the second is paused all the same.
#[tokio::test]
async fn a_silent_connection_does_not_hold_up_the_next_networks_pause() {
    let (first, _) = network(Net::Silent, 8453).await;
    let (second, second_sent) = network(Net::Guarded, 999).await;
    let dir = tempfile::tempdir().unwrap();
    let service = guarded_service(
        dir.path(),
        &[("base", &first), ("hyperevm", &second)],
        &[("first", "base", 0x21), ("second", "hyperevm", 0x31)],
    )
    .await;
    assert!(second_is_paused(&service, &second_sent).await);
}

/// Two modules on one network share the guardian's key: they take turns, so the second sees the
/// first pause pending and never reuses its nonce. A pause that was sent is not prepared again.
#[tokio::test]
async fn modules_on_one_network_take_turns() {
    let (url, sent) = network(Net::Guarded, 8453).await;
    let dir = tempfile::tempdir().unwrap();
    let service = guarded_service(
        dir.path(),
        &[("base", &url)],
        &[("first", "base", 0x21), ("second", "base", 0x31)],
    )
    .await;
    let ctx = service.pipeline_snapshot();
    let lines = run(&ctx, None, Action::Pause).await;
    let states: Vec<_> = lines.iter().map(|l| (l.safe.as_str(), l.state)).collect();
    assert_eq!(
        states,
        [
            ("first", OnchainState::Sent),
            ("second", OnchainState::Unknown)
        ]
    );
    assert_eq!(sent.lock().unwrap().len(), 1);
    assert!(waiting(&ctx.settings.state_dir()).is_empty());
}
