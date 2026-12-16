//! Actual recovered destination evidence, evaluated with supplied operation facts.
//! Source burn/original OperationRow are missing: no full-transfer provenance claim.
use super::*;
use alloy::sol_types::SolCall;
#[test]
fn recovered_original_destination_receipt_matches_current_resolver() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-recovered-original-destination.json"
    ))
    .unwrap();
    let tx = &fixture["transaction"];
    let receipt = &fixture["receipt"];
    assert_eq!(receipt["status"], "0x1");
    assert_eq!(tx["hash"], receipt["transactionHash"]);
    assert_eq!(receipt["blockNumber"], "0x2b9beee");
    let input: alloy::primitives::Bytes = tx["input"].as_str().unwrap().parse().unwrap();
    let call = IMessageTransmitterV2::receiveMessageCall::abi_decode(&input).unwrap();
    assert_eq!(call.message.len(), 408);
    assert_eq!(&call.message[4..8], &0u32.to_be_bytes());
    assert_eq!(&call.message[8..12], &19u32.to_be_bytes());
    let nonce = cctp::nonce_from_message(&call.message).unwrap();
    assert_eq!(
        format!("{nonce:x}"),
        "74525e5b079f068f0733ba215440c86813785a316b322f911f27b360c8f91d35"
    );
    let manifests: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-six-paths.unsigned.json"
    ))
    .unwrap();
    let d: super::super::metadata::Deployment =
        serde_json::from_value(manifests["bridge_configuration"]["deployments"]["999"].clone())
            .unwrap();
    assert_eq!(d.domain, 19);
    assert_eq!(
        tx["to"].as_str().unwrap().parse::<Address>().unwrap(),
        d.message_transmitter
    );
    let recipient: Address = "0x5afe000000000000000000000000000000000006"
        .parse()
        .unwrap();
    let logs: Vec<alloy::rpc::types::Log> =
        serde_json::from_value(receipt["logs"].clone()).unwrap();
    let (mint, how) = decode_operation_mint(&logs, Some(recipient), &d, nonce, "1000000")
        .expect("original destination receipt must resolve");
    assert_eq!(mint.amount, U256::from(1000000));
    assert_eq!(mint.fee_collected, U256::ZERO);
    assert_eq!(mint.tx_hash.as_deref(), receipt["transactionHash"].as_str());
    assert_eq!(how, "recipient");
    assert!(decode_operation_mint(&logs, Some(Address::ZERO), &d, nonce, "1000000").is_none());
    assert!(decode_operation_mint(&logs, Some(recipient), &d, B256::ZERO, "1000000").is_none());
    assert!(decode_operation_mint(&logs, Some(recipient), &d, nonce, "1000001").is_none());
    assert!(decode_operation_mint(&logs, None, &d, nonce, "1000000").is_none());
    let transfer_only: Vec<_> = logs
        .iter()
        .filter(|l| l.address() == d.usdc)
        .cloned()
        .collect();
    assert!(decode_operation_mint(&transfer_only, Some(recipient), &d, nonce, "1000000").is_none());
}

#[tokio::test]
async fn recovered_receipt_scan_resumes_after_ten_block_limit_and_429() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::{Value, json};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-recovered-original-destination.json"
    ))
    .unwrap();
    let receipt = fixture["receipt"].clone();
    let input: alloy::primitives::Bytes = fixture["transaction"]["input"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let call = IMessageTransmitterV2::receiveMessageCall::abi_decode(&input).unwrap();
    let nonce = cctp::nonce_from_message(&call.message).unwrap();
    let manifests: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-six-paths.unsigned.json"
    ))
    .unwrap();
    let source =
        serde_json::from_value(manifests["bridge_configuration"]["deployments"]["1"].clone())
            .unwrap();
    let destination: super::super::metadata::Deployment =
        serde_json::from_value(manifests["bridge_configuration"]["deployments"]["999"].clone())
            .unwrap();
    let received = receipt["logs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|log| log["topics"][0] == MESSAGE_RECEIVED_TOPIC0)
        .unwrap()
        .clone();
    let block = 45_727_470u64;
    let start = block - 20;
    let limited = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let app = Router::new().route("/", post({
        let limited = limited.clone(); let calls = calls.clone();
        move |Json(request): Json<Value>| {
            let limited = limited.clone(); let calls = calls.clone();
            let receipt = receipt.clone(); let received = received.clone();
            async move {
                calls.lock().unwrap().push(request.clone());
                let result = match request["method"].as_str().unwrap() {
                    "eth_chainId" => json!("0x3e7"),
                    "eth_blockNumber" => json!(format!("{block:#x}")),
                    "eth_getLogs" => {
                        let filter = &request["params"][0];
                        assert_eq!(filter["topics"][2], json!(nonce));
                        let parse = |v: &Value| u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
                        let from = parse(&filter["fromBlock"]); let to = parse(&filter["toBlock"]);
                        if to - from + 1 > 10 {
                            return Json(json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32005,"message":"maximum block range is 10"}})).into_response();
                        }
                        if from > start && limited.load(Ordering::SeqCst) {
                            return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":429,"message":"429 rate limit"}}))).into_response();
                        }
                        if from <= block && block <= to { json!([received]) } else { json!([]) }
                    }
                    "eth_getTransactionReceipt" => {
                        assert_eq!(request["params"][0], receipt["transactionHash"]);
                        receipt
                    }
                    other => panic!("unexpected RPC: {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // The port may have served an earlier stand-in; its pace must not carry over.
    crate::chain::pacing::forget(&url);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut settings: Settings =
        serde_json::from_value(json!({"rpc_urls":{"hyper":url},"safes":{}})).unwrap();
    settings.mcp.event_chunk_size = 1000;
    let providers = Providers::from_settings(&settings).await.unwrap();
    // Supplied operation facts only: the original source burn/OperationRow is unavailable.
    let mut pending: PendingBridge = serde_json::from_value(json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"mainnet","dest_chain":"hyper","dest_chain_id":999,"input_token":"0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48","output_token":destination.usdc,"input_amount":"1000000","min_output_amount":"1000000","output_amount":"1000000","recipient":"0x5afe000000000000000000000000000000000006","sent_unix":1,"state":"sent"})).unwrap();
    pending.cctp_route = Some(super::super::metadata::Route {
        from_chain: 1,
        to_chain: 999,
        source,
        destination,
        finality: super::super::metadata::Finality::Standard,
        message_sender: None,
    });
    pending.dest_scan_from = Some(start);
    let op = OperationRow {
        id: "supplied-b3-facts".into(),
        machine: "demo".into(),
        kind: "bridge".into(),
        status: "pending".into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: None,
        detail_json: serde_json::to_string(&pending).unwrap(),
        created_unix: 1,
        updated_unix: 1,
    };
    let (mint, scanned) = find_mint_with_budget(
        &mut pending,
        &op,
        &providers,
        &settings,
        nonce,
        2,
        std::time::Duration::from_secs(3),
    )
    .await;
    assert!(mint.is_none());
    assert!(!pending.state.is_terminal());
    assert!(pending.claim_tx.is_none());
    let window = pending.dest_scan_window.unwrap();
    assert!(window <= 10);
    assert_eq!(scanned, Some(start + window - 1));
    let first_calls = calls.lock().unwrap().clone();
    let scans: Vec<_> = first_calls
        .iter()
        .filter(|c| c["method"] == "eth_getLogs")
        .collect();
    let failed_start = format!("{:#x}", scanned.unwrap() + 1);
    assert_eq!(
        scans
            .iter()
            .filter(|c| c["params"][0]["fromBlock"] == failed_start)
            .count(),
        1 + crate::chain::pacing::MAX_RETRIES as usize,
        "429 is asked again a bounded number of times, then ends this poll (no retry storm)"
    );
    pending.dest_scan_from = scanned.map(|n| n + 1);
    limited.store(false, Ordering::SeqCst);
    calls.lock().unwrap().clear();
    let (mint, scanned) = find_mint_with_budget(
        &mut pending,
        &op,
        &providers,
        &settings,
        nonce,
        2,
        std::time::Duration::from_secs(3),
    )
    .await;
    server.abort();
    let (mint, how) = mint.expect("next poll finds the exact recovered external mint");
    assert_eq!(mint.amount, U256::from(1000000));
    assert_eq!(mint.fee_collected, U256::ZERO);
    assert_eq!(
        mint.tx_hash.as_deref(),
        fixture["receipt"]["transactionHash"].as_str()
    );
    assert_eq!(how, "recipient");
    assert_eq!(scanned, Some(block));
    assert!(pending.claim_tx.is_none());
    let second_calls = calls.lock().unwrap();
    let first_scan = second_calls
        .iter()
        .find(|c| c["method"] == "eth_getLogs")
        .unwrap();
    assert_eq!(first_scan["params"][0]["fromBlock"], failed_start);
    assert!(second_calls.iter().all(|c| matches!(
        c["method"].as_str(),
        Some("eth_chainId" | "eth_blockNumber" | "eth_getLogs" | "eth_getTransactionReceipt")
    )));
}
