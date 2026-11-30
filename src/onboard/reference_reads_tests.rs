//! One reference endpoint, asked within its budget; a busy answer waits and asks
//! again, and only a network failure is "unavailable".
use super::*;
use crate::onboard::rpc_stub_tests_support as rpc;

fn quick() -> Tuning {
    Tuning {
        retries: 5,
        backoff: Duration::from_millis(10),
        budget: Duration::from_secs(3),
    }
}

#[tokio::test]
async fn a_busy_answer_waits_and_asks_again() {
    let stub = rpc::state(100, 0x11);
    stub.lock().unwrap().busy_for = 2;
    let url = rpc::serve(stub.clone()).await;
    assert_eq!(RefClient::new(&url, quick()).head().await, Ok(100));
    assert_eq!(stub.lock().unwrap().requests, 3);
}

#[tokio::test]
async fn retry_after_is_respected() {
    rpc::warm().await;
    let stub = rpc::state(100, 0x11);
    {
        let mut st = stub.lock().unwrap();
        st.busy_for = 1;
        st.retry_after_s = Some(1);
    }
    let url = rpc::serve(stub).await;
    let started = Instant::now();
    assert_eq!(RefClient::new(&url, quick()).head().await, Ok(100));
    assert!(started.elapsed() >= Duration::from_secs(1));
}

#[tokio::test]
async fn a_wait_longer_than_the_budget_gives_up_at_once_and_cools_the_endpoint() {
    rpc::warm().await;
    let stub = rpc::state(100, 0x11);
    {
        let mut st = stub.lock().unwrap();
        st.always_busy = true;
        st.retry_after_s = Some(60);
    }
    let url = rpc::serve(stub.clone()).await;
    let started = Instant::now();
    assert!(matches!(
        RefClient::new(&url, quick()).head().await,
        Err(Fail::Network(_))
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(stub.lock().unwrap().requests, 1);
    // Asked last until its wait is over, never dropped.
    let other = "http://127.0.0.1:9".to_string();
    assert_eq!(rotate(vec![url.clone(), other.clone()]), vec![other, url]);
}

#[tokio::test]
async fn retries_are_bounded_by_the_configured_count() {
    let stub = rpc::state(100, 0x11);
    stub.lock().unwrap().always_busy = true;
    let url = rpc::serve(stub.clone()).await;
    let tuning = Tuning {
        retries: 2,
        ..quick()
    };
    assert!(matches!(
        RefClient::new(&url, tuning).head().await,
        Err(Fail::Network(_))
    ));
    assert_eq!(stub.lock().unwrap().requests, 3);
}

#[tokio::test]
async fn an_unreachable_endpoint_is_a_network_failure() {
    assert!(matches!(
        RefClient::new("http://127.0.0.1:1", quick()).head().await,
        Err(Fail::Network(_))
    ));
}

/// What a reference answers is never an outage: a missing block, a refused
/// read.
#[tokio::test]
async fn an_answer_is_never_a_network_failure() {
    let url = rpc::serve(rpc::state(100, 0x11)).await;
    let c = RefClient::new(&url, quick());
    assert!(matches!(c.block_hash(500).await, Err(Fail::Faulty(_))));
    // A refused eth_call is the chain's "this call fails".
    assert_eq!(
        c.call(None, Address::ZERO, &[1, 2, 3, 4], 100).await,
        Ok(None)
    );
}

#[tokio::test]
async fn many_reads_go_out_as_one_request() {
    let stub = rpc::state(100, 0x11);
    let token = Address::repeat_byte(0x7c);
    stub.lock()
        .unwrap()
        .calls
        .insert((token, vec![9, 9, 9, 9]), vec![1]);
    let url = rpc::serve(stub.clone()).await;
    let calls: Vec<(Address, Vec<u8>)> = (0..40u8)
        .map(|i| (token, if i == 0 { vec![9, 9, 9, 9] } else { vec![i] }))
        .collect();
    let out = RefClient::new(&url, quick())
        .batch(&calls, 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.len(), 40);
    assert_eq!(out[0].as_ref().map(|b| b.to_vec()), Some(vec![1u8]));
    assert!(out[1..].iter().all(Option::is_none));
    assert_eq!(stub.lock().unwrap().requests, 1);
    // Where Multicall3 has no code, the caller is told to read one by one.
    stub.lock().unwrap().no_multicall = true;
    assert_eq!(
        RefClient::new(&url, quick()).batch(&calls, 100).await,
        Ok(None)
    );
}

#[test]
fn a_batch_answer_of_the_wrong_length_is_not_read() {
    let ret = IMulticall3::aggregate3Call::abi_encode_returns(&vec![IMulticall3::Result3 {
        success: true,
        returnData: vec![1].into(),
    }]);
    assert!(batch_answers(&ret, 1).is_some());
    assert!(batch_answers(&ret, 2).is_none());
    assert!(batch_answers(&[1, 2, 3], 1).is_none());
}

/// Only a network-level failure (429, timeout, refused or reset connection,
/// unresolvable host) is "could not be asked". Any other HTTP status is an
/// unusable answer (the caller still asks the next reference).
#[tokio::test]
async fn an_http_error_status_is_an_answer_not_an_outage() {
    for code in [500u16, 502, 503, 403, 404] {
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().http_status = Some(code);
        let url = rpc::serve(stub).await;
        assert!(
            matches!(
                RefClient::new(&url, quick()).head().await,
                Err(Fail::Faulty(_))
            ),
            "{code}"
        );
    }
    // An unresolvable host is an outage.
    assert!(matches!(
        RefClient::new("http://no-such-host.invalid", quick())
            .head()
            .await,
        Err(Fail::Network(_))
    ));
}

/// A huge Retry-After never panics and never waits past the budget.
#[tokio::test]
async fn a_huge_retry_after_is_capped() {
    rpc::warm().await;
    let stub = rpc::state(100, 0x11);
    {
        let mut st = stub.lock().unwrap();
        st.always_busy = true;
        st.retry_after_s = Some(u64::MAX);
    }
    let url = rpc::serve(stub).await;
    let started = Instant::now();
    assert!(matches!(
        RefClient::new(&url, quick()).head().await,
        Err(Fail::Network(_))
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(cooling(&url));
}

/// A JSON-RPC rate-limit error on HTTP 200 is "busy", like a 429.
#[tokio::test]
async fn a_rate_limit_error_on_200_is_busy() {
    let stub = rpc::state(100, 0x11);
    stub.lock().unwrap().rpc_rate_limited = true;
    let url = rpc::serve(stub.clone()).await;
    let tuning = Tuning {
        retries: 2,
        ..quick()
    };
    assert!(matches!(
        RefClient::new(&url, tuning).head().await,
        Err(Fail::Network(_))
    ));
    assert_eq!(stub.lock().unwrap().requests, 3);
    // Codes count on any method; words only where no contract can write
    // them, and never with `data`.
    let limit = serde_json::json!({"code": -32005, "message": "x"});
    assert!(is_rate_limit("eth_call", &limit));
    let words = serde_json::json!({"code": -32000, "message": "Rate limit exceeded"});
    assert!(is_rate_limit("eth_blockNumber", &words));
    assert!(!is_rate_limit("eth_call", &words));
    let with_data = serde_json::json!({"code": -32005, "message": "x", "data": "0x08c379a0"});
    assert!(!is_rate_limit("eth_call", &with_data));
    assert!(!is_rate_limit(
        "eth_blockNumber",
        &serde_json::json!({"code": 3, "message": "rate limit exceeded"})
    ));
}

/// An `eth_call` that reverts with "rate limit exceeded" is the contract's answer,
/// never "busy": no retry, no outage.
#[tokio::test]
async fn a_revert_saying_rate_limit_is_not_busy() {
    let stub = rpc::state(100, 0x11);
    stub.lock().unwrap().revert_message = Some("rate limit exceeded".into());
    let url = rpc::serve(stub.clone()).await;
    assert_eq!(
        RefClient::new(&url, quick())
            .call(None, Address::ZERO, &[1, 2, 3, 4], 100)
            .await,
        Ok(None)
    );
    assert_eq!(stub.lock().unwrap().requests, 1);
}

/// base.drpc.org's "You reached Public endpoint rate limit" (code 15) is a
/// slow-down on a read a contract cannot answer, never on `eth_call`, and never
/// with revert data.
#[test]
fn drpc_code_15_is_busy_only_where_no_contract_can_write_it() {
    let drpc = serde_json::json!({"code": 15, "message": "You reached Public endpoint rate limit for this method"});
    assert!(is_rate_limit("eth_blockNumber", &drpc));
    assert!(is_rate_limit("eth_getCode", &drpc));
    assert!(!is_rate_limit("eth_call", &drpc));
    let other15 = serde_json::json!({"code": 15, "message": "something else"});
    assert!(!is_rate_limit("eth_blockNumber", &other15));
    let with_data = serde_json::json!({"code": 15, "message": "rate limit", "data": "0x08c379a0"});
    assert!(!is_rate_limit("eth_blockNumber", &with_data));
}
