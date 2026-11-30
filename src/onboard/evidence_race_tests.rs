//! A Safe deployment that confirms while the status is polled writes its receipt
//! between the up-front chain reads and the loop. The early "absent" answer is
//! older than that receipt, so it is not paired with it: the step is never
//! `Contradicted`, it reads the chain again.
use super::*;
use alloy::primitives::Bytes;
use alloy::sol_types::SolValue;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const CREATION_CODE: &str = include_str!("../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex");

/// Base RPC where the Safe has no code for the first `absent_reads` code
/// reads, then has code (the deployment confirmed).
async fn deploying_rpc(absent_reads: usize) -> (String, tokio::task::JoinHandle<()>) {
    let code_reads = Arc::new(AtomicUsize::new(0));
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(rpc): axum::Json<serde_json::Value>| {
            let code_reads = code_reads.clone();
            async move {
                let one = |m: &serde_json::Value| {
                    let result = match m["method"].as_str().unwrap_or_default() {
                        "eth_chainId" => serde_json::json!("0x2105"),
                        "eth_blockNumber" => serde_json::json!("0x1000"),
                        "eth_getCode" => {
                            if code_reads.fetch_add(1, Ordering::SeqCst) < absent_reads {
                                serde_json::json!("0x")
                            } else {
                                serde_json::json!("0x6080")
                            }
                        }
                        "eth_call" => serde_json::json!(Bytes::from(
                            CREATION_CODE.trim().parse::<Bytes>().unwrap().abi_encode()
                        )),
                        _ => serde_json::json!(format!("0x{:064x}", 0)),
                    };
                    serde_json::json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
                };
                axum::Json(match rpc.as_array() {
                    Some(batch) => serde_json::Value::Array(batch.iter().map(one).collect()),
                    None => one(&rpc),
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, server)
}

#[tokio::test]
async fn a_receipt_written_after_the_early_read_is_never_contradicted() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("quick-setup"));
    let operator = Address::repeat_byte(0x0a);
    let owner = Address::repeat_byte(0x0e);
    store
        .put(&Receipt {
            state: QuickSetupState::CollectInputs,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: Some(QuickSetupInputs::d3_only(vec![owner], 1)),
        })
        .unwrap();
    let seed = crate::onboard::deploy::SafeSeed::new(vec![owner], 1, operator).unwrap();
    let code: Bytes = CREATION_CODE.trim().parse().unwrap();
    let safe = seed.predict_pinned(&code).unwrap();

    // The early read sees no Safe; every read after it sees the Safe.
    let (url, server) = deploying_rpc(1).await;
    let provider = crate::chain::provider_from_endpoints(&[url], "rpc_urls").unwrap();
    let writer = Store::new(dir.path().join("quick-setup"));
    AFTER_EARLY_READS.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            writer
                .put(&Receipt {
                    state: QuickSetupState::SafeDeployed,
                    chain: "base".into(),
                    predicted: Some(safe),
                    actual: Some(safe),
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: None,
                })
                .unwrap();
        }));
    });
    let verdicts = gather(
        &provider,
        &reqwest::Client::new(),
        &store,
        8453,
        "base",
        operator,
        None,
        &super::super::quick_setup::SkipDecision::nothing(),
    )
    .await;
    server.abort();
    let (_, safe_step) = verdicts
        .iter()
        .find(|(s, _)| *s == QuickSetupState::SafeDeployed)
        .unwrap();
    assert!(
        !matches!(safe_step, StepVerdict::Contradicted { .. }),
        "the early 'absent' was paired with a newer receipt: {safe_step:?}"
    );
    assert_eq!(*safe_step, StepVerdict::Done, "{safe_step:?}");
}

/// The recovery backup never blocks setup. An unsaved backup on a
/// host with a managed operator key leaves the operator step to the funding
/// read; it is never `Waiting` on the backup.
#[cfg(feature = "write")]
#[tokio::test]
async fn an_unsaved_backup_never_holds_the_operator_step() {
    let dir = tempfile::tempdir().unwrap();
    let ks = dir.path().join("keystore");
    std::fs::create_dir_all(&ks).unwrap();
    std::fs::write(
        ks.join("operator.json"),
        r#"{"address":"00000000000000000000000000000000000000aa","crypto":{}}"#,
    )
    .unwrap();
    let recovery = crate::recovery::status(dir.path());
    assert_eq!(recovery["saved_by_user"], false, "{recovery}");
    let store = Store::new(dir.path().join("quick-setup"));
    let provider =
        crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "rpc_urls")
            .unwrap();
    let verdicts = gather(
        &provider,
        &reqwest::Client::new(),
        &store,
        8453,
        "base",
        Address::repeat_byte(0x0a),
        None,
        &super::super::quick_setup::SkipDecision::nothing(),
    )
    .await;
    let (_, operator_step) = verdicts
        .iter()
        .find(|(s, _)| *s == QuickSetupState::OperatorReady)
        .unwrap();
    if let StepVerdict::Waiting { on, .. } = operator_step {
        assert!(
            !on.to_lowercase().contains("backup"),
            "setup waited on the backup: {on}"
        );
    }
}
