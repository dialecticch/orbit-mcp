//! The onboarding `funded` check reads the Safe's balance the way `get_portfolio` does, not only
//! the saved reading, so a finished Safe whose background poll is stale is not told to fund itself.
use super::*;

/// A saved reading for `demo`, `age_s` old.
fn snapshot(svc: &Service, age_s: i64, nav: &str) {
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 100,
            ts_unix: chrono::Utc::now().timestamp() - age_s,
            nav: nav.into(),
            nav_currency: crate::portfolio::ORACLE_REFERENCE_CURRENCY.into(),
            positions_json: "[]".into(),
            balances_json: r#"[{"token":"0x0000000000000000000000000000000000000003"}]"#.into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(18),
        })
        .unwrap();
}

/// An RPC endpoint that counts every connection and answers none.
async fn counting_rpc() -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    let server = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(socket);
        }
    });
    (url, hits, server)
}

/// The chain connections one `onboarding_facts` call makes with a saved
/// reading `age_s` old, and the `funded` fact it ends with.
async fn facts_with_saved_reading(age_s: i64) -> (usize, crate::truth::Tri<bool>) {
    let dir = tempfile::tempdir().unwrap();
    let (url, count, server) = counting_rpc().await;
    let svc = crate::tools::tests::offline_service_with(dir.path(), move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
    })
    .await;
    snapshot(&svc, age_s, "42.00");
    let funded = svc.onboarding_facts("demo").await.funded;
    let hits = count.load(std::sync::atomic::Ordering::SeqCst);
    server.abort();
    (hits, funded)
}

/// Past its refresh window the saved reading is read again, as
/// `get_portfolio` would; inside it, it is used as it is.
#[tokio::test]
async fn the_funded_check_reads_an_old_balance_again_like_the_portfolio() {
    let (recent_hits, recent) = facts_with_saved_reading(10).await;
    assert_eq!(recent, crate::truth::Tri::Known(true));
    let (stale_hits, stale) = facts_with_saved_reading(400).await;
    assert!(
        stale_hits > recent_hits,
        "an old reading must be read again ({stale_hits} vs {recent_hits} connections)"
    );
    // The chain did not answer: not claimed, and not "go fund it".
    assert!(stale.why().is_some(), "{stale:?}");
}

/// A balance that could not be read never turns into a request to fund.
#[tokio::test]
async fn an_unreadable_balance_says_couldnt_check_and_asks_for_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    snapshot(&svc, 400, "42.00");
    let mut facts = svc.onboarding_facts("demo").await;
    assert!(facts.funded.why().is_some());
    // Every other fact of the stage satisfied, so `funded` is current.
    let ready = crate::onboarding::funded_tests::all_done();
    facts = crate::onboarding::StageFacts {
        funded: facts.funded,
        ..ready
    };
    let st = crate::onboarding::status("demo", &facts);
    let funded = st
        .stages
        .iter()
        .find(|s| s.stage == crate::onboarding::Stage::Funded)
        .unwrap();
    assert_eq!(funded.state, crate::onboarding::StageState::Unknown);
    assert_eq!(funded.next_action, crate::onboarding::FUNDED_UNCHECKED_NEXT);
    for text in [
        &funded.next_action,
        funded.blocking_reason.as_ref().unwrap(),
        &st.summary,
    ] {
        let lower = text.to_lowercase();
        assert!(lower.contains("couldn't check"), "{text}");
        assert!(!lower.contains("deposit"), "{text}");
    }
}

/// With nothing saved, a read that does not answer is "couldn't
/// read yet", never "empty", so nobody is asked to deposit.
#[tokio::test]
async fn nothing_saved_and_a_dead_connection_asks_for_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let facts = svc.onboarding_facts("demo").await;
    assert!(facts.funded.why().is_some(), "{:?}", facts.funded);
    assert!(
        facts.portfolio_agrees.why().is_some(),
        "{:?}",
        facts.portfolio_agrees
    );
    let st = crate::onboarding::status(
        "demo",
        &crate::onboarding::StageFacts {
            funded: facts.funded,
            portfolio_agrees: facts.portfolio_agrees,
            ..crate::onboarding::funded_tests::all_done()
        },
    );
    let funded = st
        .stages
        .iter()
        .find(|s| s.stage == crate::onboarding::Stage::Funded)
        .unwrap();
    assert_eq!(funded.state, crate::onboarding::StageState::Unknown);
    for text in [&funded.next_action, &st.summary] {
        assert!(!text.to_lowercase().contains("deposit"), "{text}");
    }
    // A gate that does not need the balance reads nothing for it.
    let gated = svc.onboarding_facts_with("demo", false).await;
    assert_eq!(gated.funded, crate::truth::Tri::Known(false));
}

/// An RPC that answers a Safe holding 0.01 WETH at 2,000 per WETH: every
/// read a portfolio refresh makes, by method and call selector.
async fn funded_rpc() -> (String, tokio::task::JoinHandle<()>) {
    use alloy::primitives::{Bytes, U256};
    use alloy::sol_types::{SolCall, SolValue};
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(|axum::Json(rpc): axum::Json<serde_json::Value>| async move {
            let one = |m: &serde_json::Value| -> serde_json::Value {
                match m["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => serde_json::json!("0x1"),
                    "eth_blockNumber" => serde_json::json!("0x2"),
                    "eth_getLogs" => serde_json::json!([]),
                    "eth_gasPrice" => serde_json::json!("0x1"),
                    "eth_getBalance" => serde_json::json!("0x0"),
                    "eth_getCode" => serde_json::json!("0x6080"),
                    "eth_call" => {
                        let data = m["params"][0]["input"]
                            .as_str()
                            .or_else(|| m["params"][0]["data"].as_str())
                            .unwrap_or("0x");
                        let bytes: Bytes = data.parse().unwrap_or_default();
                        let sel: [u8; 4] = bytes
                            .get(..4)
                            .and_then(|s| s.try_into().ok())
                            .unwrap_or_default();
                        let value: Vec<u8> = if sel
                            == crate::chain::module::IOracleRegistry::getReferencePriceCall::SELECTOR
                        {
                            (U256::from(2000) * U256::from(10).pow(U256::from(18))).abi_encode()
                        } else if sel == crate::chain::module::IERC20::balanceOfCall::SELECTOR {
                            U256::from(10_000_000_000_000_000u64).abi_encode()
                        } else if sel == crate::chain::module::IERC20::decimalsCall::SELECTOR {
                            U256::from(18).abi_encode()
                        } else if sel == [0x95, 0xd8, 0x9b, 0x41] {
                            ("WETH".to_string(),).abi_encode_params()
                        } else {
                            U256::ZERO.abi_encode()
                        };
                        serde_json::json!(Bytes::from(value))
                    }
                    _ => serde_json::json!(format!("0x{:064x}", 0)),
                }
            };
            let answer = |m: &serde_json::Value| {
                serde_json::json!({"jsonrpc": "2.0", "id": m["id"], "result": one(m)})
            };
            axum::Json(match rpc.as_array() {
                Some(batch) => serde_json::Value::Array(batch.iter().map(answer).collect()),
                None => answer(&rpc),
            })
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, server)
}

/// A stale saved reading of a funded Safe is read
/// again, and the funded stage is done.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_funded_safe_is_read_again_and_the_stage_is_done() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = funded_rpc().await;
    let svc = crate::tools::tests::offline_service_with(dir.path(), move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
    })
    .await;
    {
        let g = svc.inner.indexer.lock().unwrap();
        // The activity record learned one feed token, and is at block 1.
        g.insert_event(&crate::indexer::EventRow {
            machine: "demo".into(),
            block: 1,
            tx_hash: format!("{:?}", alloy::primitives::B256::repeat_byte(2)),
            log_index: 0,
            kind: "FeedRouteRegistered".into(),
            initiator: "external".into(),
            payload_json: serde_json::json!({
                "token": format!("{:?}", alloy::primitives::Address::repeat_byte(4))
            })
            .to_string(),
            ts_unix: None,
        })
        .unwrap();
        g.set_checkpoint("demo", 1).unwrap();
    }
    // Saved 400 s ago, past the refresh window.
    snapshot(&svc, 400, "1.00");
    let before = svc
        .inner
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot("demo")
        .unwrap()
        .unwrap();
    let facts = svc.onboarding_facts("demo").await;
    let after = svc
        .inner
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot("demo")
        .unwrap()
        .unwrap();
    server.abort();
    assert!(after.ts_unix > before.ts_unix, "read again and saved");
    // 0.01 WETH at 2,000 of each of the 13 tokens it reads: the new reading.
    assert_eq!(after.nav, "260.00", "{}", after.nav);
    assert_eq!(facts.funded, crate::truth::Tri::Known(true));
    assert_eq!(facts.portfolio_agrees, crate::truth::Tri::Known(true));
    let st = crate::onboarding::status(
        "demo",
        &crate::onboarding::StageFacts {
            funded: facts.funded,
            portfolio_agrees: facts.portfolio_agrees,
            ..crate::onboarding::funded_tests::all_done()
        },
    );
    assert_eq!(st.current, None, "{}", st.summary);
}
