use super::*;
use crate::bridges::{
    cctp_discover::{DepositForBurn, DiscoveredBurn},
    metadata,
};
use alloy::rpc::types::Log;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn fixture() -> (Value, PendingBridge, Vec<Log>) {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-identical-source-burns.json"
    ))
    .unwrap();
    let manifest: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-six-paths.unsigned.json"
    ))
    .unwrap();
    let deployments = &manifest["bridge_configuration"]["deployments"];
    let route = metadata::Route {
        from_chain: 999,
        to_chain: 1,
        source: serde_json::from_value(deployments["999"].clone()).unwrap(),
        destination: serde_json::from_value(deployments["1"].clone()).unwrap(),
        finality: metadata::Finality::Standard,
        message_sender: None,
    };
    let logs: Vec<Log> = serde_json::from_value(fixture["receipt"]["logs"].clone()).unwrap();
    let log = logs
        .iter()
        .find(|l| {
            l.address() == route.source.token_messenger
                && DepositForBurn::decode_log(&l.inner).is_ok()
        })
        .unwrap();
    let event = DepositForBurn::decode_log(&log.inner).unwrap().data;
    let burn = DiscoveredBurn {
        source_tx: fixture["receipt"]["transactionHash"]
            .as_str()
            .unwrap()
            .into(),
        block: log.block_number.unwrap(),
        log_index: log.log_index.unwrap(),
        burn_unix: 1,
        amount: event.amount,
        burn_token: event.burnToken,
        mint_recipient: Address::from_word(event.mintRecipient),
        destination_domain: event.destinationDomain,
        max_fee: event.maxFee,
        depositor: event.depositor,
    };
    (
        fixture,
        burn.to_pending_with_route("hyperevm", "mainnet", Some(route)),
        logs,
    )
}

#[test]
fn actual_source_receipt_requires_one_fully_matching_burn() {
    let (_, pending, logs) = fixture();
    assert!(
        unique_source_burn(&pending, &logs)
            .unwrap_err()
            .contains("ambiguous")
    );
    let burns: Vec<_> = logs
        .into_iter()
        .filter(|l| DepositForBurn::decode_log(&l.inner).is_ok())
        .collect();
    assert_eq!(burns.len(), 2);
    assert!(unique_source_burn(&pending, &burns[..1]).is_ok());
    assert!(unique_source_burn(&pending, &[]).is_err());
    // A second, distinguishable burn must not block the first one.
    for field in [
        "amount",
        "recipient",
        "token",
        "sender",
        "domain",
        "messenger",
        "caller",
        "fee",
        "finality",
        "emitter",
    ] {
        let mut other = burns[1].clone();
        let mut event = DepositForBurn::decode_log(&other.inner).unwrap().data;
        match field {
            "amount" => event.amount += U256::from(1),
            "recipient" => event.mintRecipient = Address::repeat_byte(9).into_word(),
            "token" => event.burnToken = Address::repeat_byte(9),
            "sender" => event.depositor = Address::repeat_byte(9),
            "domain" => event.destinationDomain = 6,
            "messenger" => event.destinationTokenMessenger = Address::repeat_byte(9).into_word(),
            "caller" => event.destinationCaller = Address::repeat_byte(9).into_word(),
            "fee" => event.maxFee += U256::from(1),
            "finality" => event.minFinalityThreshold = 1000,
            "emitter" => other.inner.address = Address::repeat_byte(9),
            _ => unreachable!(),
        }
        other.inner.data = event.encode_log_data();
        assert!(
            unique_source_burn(&pending, &[burns[0].clone(), other.clone()]).is_ok(),
            "{field}"
        );
        // Everything but the claimer is ours: this transfer, noted as one Orbit can't claim. Two
        // of them are as ambiguous as two open ones.
        if field == "caller" {
            assert_eq!(unique_source_burn(&pending, &[other.clone()]), Ok(true));
            assert!(unique_source_burn(&pending, &[other.clone(), other]).is_err());
        } else {
            assert!(unique_source_burn(&pending, &[other]).is_err(), "{field}");
        }
    }
}

async fn observe_fixture(receipt: Value, chain: Value, iris: Value) -> (Observed, usize) {
    let (_, pending, _) = fixture();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // Tokio is present in both variants; the owner-console HTTP framework is write-only.
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let (header_end, content_length) = loop {
                let mut chunk = [0; 4096];
                let n = socket.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0);
                buffer.extend_from_slice(&chunk[..n]);
                if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = std::str::from_utf8(&buffer[..end]).unwrap();
                    let len = headers
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    break (end + 4, len);
                }
            };
            while buffer.len() < header_end + content_length {
                let mut chunk = [0; 4096];
                let n = socket.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0);
                buffer.extend_from_slice(&chunk[..n]);
            }
            let response = if buffer.starts_with(b"GET ") {
                counted.fetch_add(1, Ordering::SeqCst);
                iris.clone()
            } else {
                let request: Value =
                    serde_json::from_slice(&buffer[header_end..header_end + content_length])
                        .unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "eth_chainId" => chain.clone(),
                    "eth_getTransactionReceipt" => receipt.clone(),
                    method => panic!("unexpected RPC {method}"),
                };
                json!({"jsonrpc":"2.0", "id":request["id"], "result":result})
            }
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let settings: Settings =
        serde_json::from_value(json!({"rpc_urls":{"hyperevm":url},"safes":{}})).unwrap();
    let providers = Providers::from_settings(&settings).await.unwrap();
    let op = OperationRow {
        id: "test-source".into(),
        machine: "source".into(),
        kind: "bridge".into(),
        status: status::PENDING.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: pending.source_tx.clone(),
        detail_json: serde_json::to_string(&pending).unwrap(),
        created_unix: 1,
        updated_unix: 1,
    };
    let (observed, scanned) =
        observe(&mut pending.clone(), &op, &providers, &settings, 2, &url).await;
    assert!(scanned.is_none());
    server.abort();
    (observed, hits.load(Ordering::SeqCst))
}

#[tokio::test]
async fn partial_or_omitted_iris_message_cannot_claim_or_credit_identical_burns() {
    let (fixture, pending, _) = fixture();
    let partial = fixture["partial_iris"].clone();
    let omitted = json!({"messages":[partial["messages"][0]]});
    for iris in [partial, omitted] {
        // Iris alone would select a completed message.
        assert!(matches!(
            iris::interpret_for_pending(200, &iris.to_string(), &pending),
            Attestation::Complete { .. }
        ));
        let (obs, hits) = observe_fixture(fixture["receipt"].clone(), json!("0x3e7"), iris).await;
        assert!(obs.refusal.unwrap().contains("ambiguous"));
        assert_eq!(obs.attestation, Attestation::Pending);
        assert!(obs.mint.is_none() && obs.nonce_used.is_none());
        assert_eq!(
            hits, 0,
            "source proof must precede advisory Iris and destination credit"
        );
    }
}

#[tokio::test]
async fn unavailable_failed_or_wrong_source_proof_remains_pending() {
    let (fixture, _, _) = fixture();
    let mut failed = fixture["receipt"].clone();
    failed["status"] = json!("0x0");
    let mut wrong_hash = fixture["receipt"].clone();
    wrong_hash["transactionHash"] = json!(format!("{:?}", B256::repeat_byte(9)));
    for (receipt, chain) in [
        (Value::Null, json!("0x3e7")),
        (failed, json!("0x3e7")),
        (wrong_hash, json!("0x3e7")),
        (fixture["receipt"].clone(), json!("0x1")),
    ] {
        let (obs, hits) = observe_fixture(receipt, chain, fixture["partial_iris"].clone()).await;
        assert!(obs.refusal.is_some());
        assert!(obs.mint.is_none() && obs.nonce_used.is_none());
        assert_eq!(hits, 0);
    }
}

#[tokio::test]
async fn single_source_burn_accepts_a_duplicated_iris_entry() {
    let (fixture, _, logs) = fixture();
    let mut receipt = fixture["receipt"].clone();
    let burn = logs
        .iter()
        .find(|l| DepositForBurn::decode_log(&l.inner).is_ok())
        .unwrap();
    receipt["logs"] = serde_json::to_value(vec![burn]).unwrap();
    let message = &fixture["partial_iris"]["messages"][0];
    let (obs, hits) = observe_fixture(
        receipt,
        json!("0x3e7"),
        json!({"messages":[message,message]}),
    )
    .await;
    assert!(obs.refusal.is_none());
    assert!(matches!(obs.attestation, Attestation::Complete { .. }));
    assert_eq!(hits, 1);
}
