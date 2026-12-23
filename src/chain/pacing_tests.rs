//! Pacing and "too many requests" handling against a local stand-in endpoint.

use super::*;
use alloy::primitives::{Address, Bytes};
use alloy::providers::Provider as _;
use axum::{Json, http::StatusCode, response::IntoResponse as _};
use std::sync::Mutex as StdMutex;

/// How the stand-in answers.
#[derive(Default)]
struct Stub {
    /// Answer this many requests "too many requests" before serving.
    busy_for: usize,
    /// Answer "too many requests" as HTTP 200 + JSON-RPC -32007 instead of HTTP 429.
    rpc_error: bool,
    /// The `Retry-After` (seconds) sent with each HTTP 429.
    retry_after_s: Option<u64>,
    /// A hard limit: more than this many requests in any one second get HTTP 429.
    hard_limit_per_s: Option<usize>,
    /// When each request arrived (a batch counts once per request in it).
    arrivals: Vec<Instant>,
    /// `eth_sendRawTransaction` requests received.
    sends: usize,
    /// "Too many requests" answers given.
    refused: usize,
    /// Answer this many requests HTTP 503 (a passing outage) before serving.
    down_for: usize,
}

type Shared = Arc<StdMutex<Stub>>;

fn answer(method: &str) -> serde_json::Value {
    match method {
        "eth_chainId" => "0x2105".into(),
        "eth_blockNumber" => "0x10".into(),
        "eth_getBalance" => "0x1".into(),
        "eth_getCode" => "0x".into(),
        "eth_gasPrice" => "0x1".into(),
        "eth_sendRawTransaction" => format!("0x{}", "ab".repeat(32)).into(),
        _ => serde_json::Value::Null,
    }
}

async fn handle(
    axum::extract::State(stub): axum::extract::State<Shared>,
    Json(body): Json<serde_json::Value>,
) -> axum::response::Response {
    let reqs: Vec<serde_json::Value> = match &body {
        serde_json::Value::Array(a) => a.clone(),
        one => vec![one.clone()],
    };
    let mut s = stub.lock().unwrap();
    let now = Instant::now();
    for r in &reqs {
        s.arrivals.push(now);
        if r["method"] == "eth_sendRawTransaction" {
            s.sends += 1;
        }
    }
    let over_hard_limit = s.hard_limit_per_s.is_some_and(|limit| {
        s.arrivals
            .iter()
            .filter(|t| now.duration_since(**t) < Duration::from_secs(1))
            .count()
            > limit
    });
    if s.down_for > 0 {
        s.down_for -= 1;
        return (StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable").into_response();
    }
    let busy = if s.busy_for > 0 {
        s.busy_for -= 1;
        true
    } else {
        over_hard_limit
    };
    if busy {
        s.refused += 1;
        if s.rpc_error {
            let id = reqs.first().map(|r| r["id"].clone()).unwrap_or_default();
            return Json(serde_json::json!({"jsonrpc":"2.0","id":id,"error":{
                "code":-32007,"message":"25/second request limit reached"}}))
            .into_response();
        }
        let mut resp = (StatusCode::TOO_MANY_REQUESTS, "Too Many Requests").into_response();
        if let Some(secs) = s.retry_after_s {
            resp.headers_mut()
                .insert("retry-after", secs.to_string().parse().unwrap());
        }
        return resp;
    }
    let out: Vec<serde_json::Value> = reqs
        .iter()
        .map(|r| {
            serde_json::json!({"jsonrpc":"2.0","id":r["id"].clone(),
                "result": answer(r["method"].as_str().unwrap_or_default())})
        })
        .collect();
    match body {
        serde_json::Value::Array(_) => Json(serde_json::Value::Array(out)).into_response(),
        _ => Json(out.into_iter().next().unwrap()).into_response(),
    }
}

async fn serve(stub: Stub) -> (String, Shared) {
    let shared: Shared = Arc::new(StdMutex::new(stub));
    let app = axum::Router::new()
        .route("/", axum::routing::post(handle))
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/");
    forget(&url);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, shared)
}

/// The most requests that arrived within any one second.
fn busiest_second(arrivals: &[Instant]) -> usize {
    let mut sorted = arrivals.to_vec();
    sorted.sort();
    (0..sorted.len())
        .map(|i| {
            sorted[i..]
                .iter()
                .take_while(|t| t.duration_since(sorted[i]) < Duration::from_secs(1))
                .count()
        })
        .max()
        .unwrap_or(0)
}

fn provider(url: &str) -> crate::chain::RootProvider {
    crate::chain::provider_from_endpoints(&[url.to_string()], "test").unwrap()
}

// --- the limiter itself ---

#[test]
fn an_endpoint_without_a_configured_cap_starts_uncapped() {
    for url in [
        "https://pacing-default.example/v1/secret-key",
        "http://127.0.0.1:9/",
        "http://localhost:9/",
    ] {
        let b = bucket(url);
        assert_eq!(b.configured_rate(), None, "{url}");
        assert_eq!(b.current_rate(), None, "{url}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_healthy_endpoint_is_never_waited_for() {
    let b = Bucket::new(None);
    for _ in 0..200 {
        assert_eq!(b.acquire(1).await, Duration::ZERO);
        b.on_answered();
    }
    assert_eq!(b.acquire(50).await, Duration::ZERO, "a batch neither");
    assert_eq!(b.current_rate(), None);
}

#[tokio::test(start_paused = true)]
async fn after_a_429_the_pace_slows_steps_back_up_and_the_cap_is_lifted_after_the_hold() {
    let b = Bucket::new(None);
    b.on_rate_limited(None);
    let half = BUSY_MAX_REQUESTS_PER_SECOND / 2.0;
    assert_eq!(b.current_rate(), Some(half));
    // Requests are now spaced at the cap.
    assert_eq!(b.acquire(1).await, Duration::ZERO);
    let waited = b.acquire(1).await;
    assert!(
        (waited.as_secs_f64() - 1.0 / half).abs() < 1e-3,
        "{waited:?}"
    );
    // A further "too many requests" halves it again, down to the floor.
    for _ in 0..10 {
        b.on_rate_limited(None);
    }
    assert_eq!(
        b.current_rate(),
        Some(BUSY_MAX_REQUESTS_PER_SECOND * FLOOR_SHARE)
    );
    // Answers step it back up, one step at a time, to the ceiling, not past it.
    b.on_answered();
    assert_eq!(
        b.current_rate(),
        Some(BUSY_MAX_REQUESTS_PER_SECOND * (FLOOR_SHARE + RECOVERY_SHARE))
    );
    for _ in 0..100 {
        b.on_answered();
    }
    assert_eq!(b.current_rate(), Some(BUSY_MAX_REQUESTS_PER_SECOND));
    // Held at the ceiling until the endpoint has been quiet for the hold.
    tokio::time::advance(BUSY_HOLD - Duration::from_secs(1)).await;
    b.on_answered();
    assert_eq!(b.current_rate(), Some(BUSY_MAX_REQUESTS_PER_SECOND));
    tokio::time::advance(Duration::from_secs(1)).await;
    b.on_answered();
    assert_eq!(b.current_rate(), None, "lifted");
    // No wait again: not even the slot reserved while capped.
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(b.acquire(1).await, Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn a_configured_cap_is_never_lifted() {
    let b = Bucket::new(Some(4.0));
    b.on_rate_limited(None);
    assert_eq!(b.current_rate(), Some(2.0));
    for _ in 0..100 {
        b.on_answered();
    }
    tokio::time::advance(BUSY_HOLD * 2).await;
    b.on_answered();
    assert_eq!(b.current_rate(), Some(4.0));
}

#[tokio::test]
async fn a_healthy_endpoint_answers_a_burst_at_full_speed() {
    let (url, stub) = serve(Stub::default()).await;
    let p = provider(&url);
    let started = Instant::now();
    let reads = (0..60).map(|_| {
        let p = p.clone();
        async move { p.get_block_number().await }
    });
    for r in futures::future::join_all(reads).await {
        r.unwrap();
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stub.lock().unwrap().arrivals.len(), 60);
    assert_eq!(bucket(&url).current_rate(), None);
}

#[tokio::test]
async fn an_endpoint_that_said_too_many_requests_is_capped() {
    let (url, stub) = serve(Stub {
        busy_for: 1,
        ..Stub::default()
    })
    .await;
    make_reactive(&url);
    let p = provider(&url);
    assert_eq!(p.get_block_number().await.unwrap(), 16);
    // Capped at half the ceiling, stepped up once by the answer to the retry.
    let capped = bucket(&url).current_rate().unwrap();
    assert!(capped < BUSY_MAX_REQUESTS_PER_SECOND, "{capped}");
    // Later reads are spaced at the cap.
    let started = Instant::now();
    for _ in 0..3 {
        p.get_block_number().await.unwrap();
    }
    assert!(
        started.elapsed() >= Duration::from_secs_f64(1.5 / BUSY_MAX_REQUESTS_PER_SECOND),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stub.lock().unwrap().refused, 1);
}

#[tokio::test]
async fn a_configured_cap_holds_from_the_first_request() {
    let (url, stub) = serve(Stub::default()).await;
    set_max_requests_per_second(&url, Some(5.0));
    let p = provider(&url);
    let started = Instant::now();
    let reads = (0..6).map(|_| {
        let p = p.clone();
        async move { p.get_block_number().await }
    });
    for r in futures::future::join_all(reads).await {
        r.unwrap();
    }
    // Six requests at five a second: five gaps of 200 ms, with no "too many requests" at all.
    assert!(
        started.elapsed() >= Duration::from_millis(950),
        "{:?}",
        started.elapsed()
    );
    let s = stub.lock().unwrap();
    assert_eq!(s.refused, 0);
    assert!(busiest_second(&s.arrivals) <= 6);
}

#[test]
fn one_endpoint_shares_one_pace_whatever_the_query_or_trailing_slash() {
    let a = bucket("https://shared-pace.example/v2/k?x=1");
    let b = bucket("https://shared-pace.example/v2/k/");
    assert!(Arc::ptr_eq(&a, &b));
    let other_key = bucket("https://shared-pace.example/v2/other");
    assert!(!Arc::ptr_eq(&a, &other_key));
}

#[test]
fn a_configured_rate_matches_by_host_port_or_path_prefix_longest_first() {
    let mut pacing = BTreeMap::new();
    let p = |r| EndpointPacing {
        max_requests_per_second: r,
    };
    pacing.insert("rpc.example.com".to_string(), p(25.0));
    pacing.insert("rpc.example.com/base".to_string(), p(40.0));
    pacing.insert("127.0.0.1:8545".to_string(), p(1000.0));
    pacing.insert("broken.example".to_string(), p(0.0));
    assert_eq!(
        configured_rate("https://rpc.example.com/eth/KEY", &pacing),
        Some(25.0)
    );
    assert_eq!(
        configured_rate("https://rpc.example.com/base/KEY", &pacing),
        Some(40.0)
    );
    assert_eq!(
        configured_rate("https://rpc.example.com/basement/KEY", &pacing),
        Some(25.0),
        "a path prefix ends at a segment"
    );
    assert_eq!(
        configured_rate("http://127.0.0.1:8545", &pacing),
        Some(1000.0)
    );
    assert_eq!(configured_rate("http://127.0.0.1:8546", &pacing), None);
    assert_eq!(configured_rate("https://other.example/", &pacing), None);
    assert_eq!(
        configured_rate("https://broken.example/", &pacing),
        None,
        "an unusable rate is not applied"
    );
}

#[test]
fn a_too_many_requests_slows_the_endpoint_and_answers_bring_it_back_gradually() {
    let b = Bucket::new(Some(16.0));
    b.on_rate_limited(None);
    assert_eq!(b.current_rate(), Some(8.0));
    b.on_rate_limited(None);
    b.on_rate_limited(None);
    b.on_rate_limited(None);
    assert_eq!(b.current_rate(), Some(2.0), "floored at an eighth");
    b.on_answered();
    assert_eq!(
        b.current_rate(),
        Some(3.0),
        "one step back, not all the way"
    );
    for _ in 0..100 {
        b.on_answered();
    }
    assert_eq!(
        b.current_rate(),
        Some(16.0),
        "never above the configured pace"
    );
}

#[tokio::test]
async fn a_retry_after_holds_every_caller_of_that_endpoint() {
    let b = Bucket::new(None);
    b.on_rate_limited(Some(Duration::from_millis(300)));
    let started = Instant::now();
    b.acquire(1).await;
    assert!(started.elapsed() >= Duration::from_millis(290));
}

#[test]
fn only_read_only_requests_may_be_asked_again() {
    use alloy::rpc::json_rpc::{Request, SerializedRequest};
    let packet = |method: &'static str| {
        let r: SerializedRequest = Request::new(method, 1u64.into(), ()).try_into().unwrap();
        RequestPacket::Single(r)
    };
    assert!(retryable(&packet("eth_call")));
    assert!(retryable(&packet("eth_getBlockByNumber")));
    assert!(!retryable(&packet("eth_sendRawTransaction")));
    assert!(!retryable(&packet("eth_sendRawTransactionSync")));
    assert!(!retryable(&packet("eth_sendTransaction")));
    assert!(!retryable(&packet("anvil_setBalance")));
    assert!(!retryable(&packet("evm_mine")));
    assert!(!retryable(&packet("eth_sign")));
    assert!(!retryable(&packet("eth_signTypedData_v4")));
    assert!(!retryable(&packet("eth_signTransaction")));
    assert!(!retryable(&packet("personal_sign")));
    assert!(!retryable(&packet("eth_submitWork")));
}

#[test]
fn only_a_passing_failure_counts_as_transient() {
    use alloy::transports::RpcError;
    let http = |status: u16| -> TransportResult<ResponsePacket> {
        Err(TransportErrorKind::http_error(status, String::new()))
    };
    let io = |kind: std::io::ErrorKind| -> TransportResult<ResponsePacket> {
        Err(TransportErrorKind::custom(std::io::Error::from(kind)))
    };
    assert!(is_transient(&http(500)));
    assert!(is_transient(&http(502)));
    assert!(is_transient(&http(503)));
    assert!(is_transient(&http(504)));
    assert!(!is_transient(&http(400)));
    assert!(!is_transient(&http(401)));
    assert!(!is_transient(&http(404)));
    // A 429 is handled by the rate-limit path, never by this one.
    assert!(!is_transient(&http(429)));
    assert!(is_transient(&io(std::io::ErrorKind::TimedOut)));
    assert!(is_transient(&io(std::io::ErrorKind::ConnectionReset)));
    assert!(is_transient(&io(std::io::ErrorKind::ConnectionRefused)));
    assert!(!is_transient(&io(std::io::ErrorKind::PermissionDenied)));
    assert!(!is_transient(&Err(TransportErrorKind::custom_str(
        "endpoint refused the request"
    ))));
    // A JSON-RPC error (a revert, a bad parameter) is an answer, not an outage.
    let reverted: TransportResult<ResponsePacket> =
        Err(RpcError::ErrorResp(alloy::rpc::json_rpc::ErrorPayload {
            code: 3,
            message: "execution reverted".into(),
            data: None,
        }));
    assert!(!is_transient(&reverted));
}

#[test]
fn a_rate_limit_answer_is_told_apart_from_a_revert() {
    assert!(is_rate_limit_error(
        "eth_call",
        -32007,
        "25/second request limit reached",
        false
    ));
    assert!(is_rate_limit_error(
        "eth_getBalance",
        -32005,
        "limit exceeded",
        false
    ));
    assert!(is_rate_limit_error(
        "eth_blockNumber",
        -32000,
        "Too Many Requests",
        false
    ));
    // A revert reason never reads as a rate limit.
    assert!(!is_rate_limit_error(
        "eth_call",
        -32000,
        "execution reverted: too many requests",
        false
    ));
    assert!(!is_rate_limit_error(
        "eth_call",
        3,
        "execution reverted",
        true
    ));
    assert!(!is_rate_limit_error("eth_call", -32005, "x", true));
}

// --- against the stand-in ---

#[tokio::test]
async fn a_read_answered_429_without_retry_after_succeeds_within_the_same_step() {
    let (url, stub) = serve(Stub {
        busy_for: 2,
        ..Stub::default()
    })
    .await;
    assert_eq!(provider(&url).get_block_number().await.unwrap(), 16);
    let s = stub.lock().unwrap();
    assert_eq!(s.refused, 2);
    assert_eq!(s.arrivals.len(), 3);
}

#[tokio::test]
async fn a_read_answered_429_waits_for_the_endpoints_retry_after() {
    let (url, stub) = serve(Stub {
        busy_for: 1,
        retry_after_s: Some(1),
        ..Stub::default()
    })
    .await;
    let started = Instant::now();
    assert_eq!(provider(&url).get_block_number().await.unwrap(), 16);
    assert!(
        started.elapsed() >= Duration::from_millis(950),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stub.lock().unwrap().arrivals.len(), 2);
}

#[tokio::test]
async fn a_jsonrpc_rate_limit_answer_is_asked_again() {
    let (url, stub) = serve(Stub {
        busy_for: 2,
        rpc_error: true,
        ..Stub::default()
    })
    .await;
    assert_eq!(
        provider(&url)
            .get_balance(Address::ZERO)
            .await
            .unwrap()
            .to::<u64>(),
        1
    );
    assert_eq!(stub.lock().unwrap().arrivals.len(), 3);
}

#[tokio::test]
async fn a_read_still_busy_after_its_retries_surfaces_the_endpoints_own_error() {
    let (url, stub) = serve(Stub {
        busy_for: usize::MAX,
        ..Stub::default()
    })
    .await;
    let err = provider(&url).get_block_number().await.unwrap_err();
    assert!(
        matches!(
            &err,
            alloy::transports::RpcError::Transport(TransportErrorKind::HttpError(h)) if h.status == 429
        ),
        "{err}"
    );
    assert_eq!(
        stub.lock().unwrap().arrivals.len(),
        1 + MAX_RETRIES as usize
    );
}

#[tokio::test]
async fn a_send_answered_429_is_never_sent_again() {
    for rpc_error in [false, true] {
        let (url, stub) = serve(Stub {
            busy_for: 1,
            rpc_error,
            ..Stub::default()
        })
        .await;
        let p = provider(&url);
        let raw = Bytes::from_static(&[0x02, 0xf8, 0x01]);
        let sent = p.send_raw_transaction(&raw).await;
        assert!(sent.is_err(), "rpc_error={rpc_error}");
        assert_eq!(stub.lock().unwrap().sends, 1, "rpc_error={rpc_error}");
        // The next read on the same endpoint still works.
        assert_eq!(p.get_block_number().await.unwrap(), 16);
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_callers_get_slots_no_faster_than_the_configured_rate() {
    let b = Arc::new(Bucket::new(Some(20.0)));
    let started = Instant::now();
    let tasks: Vec<_> = (0..60)
        .map(|i| {
            let b = b.clone();
            tokio::spawn(async move {
                // A batch takes one slot per request in it.
                b.acquire(if i % 10 == 0 { 3 } else { 1 }).await;
                (Instant::now(), if i % 10 == 0 { 3 } else { 1 })
            })
        })
        .collect();
    let mut slots = Vec::new();
    for t in tasks {
        let (at, n) = t.await.unwrap();
        slots.extend(std::iter::repeat_n(at, n));
    }
    assert_eq!(slots.len(), 72);
    // Every one-second window holds at most 20 dispatched requests (+1 for a closed window's
    // edge), however the 60 callers interleave.
    assert!(busiest_second(&slots) <= 21, "{}", busiest_second(&slots));
    assert!(started.elapsed() >= Duration::from_millis(3_000));
}

#[tokio::test]
async fn concurrent_callers_through_separate_providers_share_one_pace() {
    let (url, stub) = serve(Stub::default()).await;
    set_max_requests_per_second(&url, Some(20.0));
    // Separate providers to the same endpoint share one pace.
    let providers: Vec<_> = (0..4).map(|_| provider(&url)).collect();
    let started = Instant::now();
    let reads = (0..40).map(|i| {
        let p = providers[i % providers.len()].clone();
        async move { p.get_block_number().await }
    });
    for r in futures::future::join_all(reads).await {
        r.unwrap();
    }
    let elapsed = started.elapsed();
    let s = stub.lock().unwrap();
    assert_eq!(s.arrivals.len(), 40);
    // 40 requests at 20 a second take at least 39 slot gaps. (Arrival times can bunch a little in
    // transit on a busy machine, so the per-window bound is checked on the dispatch side above.)
    assert!(elapsed >= Duration::from_millis(1_900), "{elapsed:?}");
    let span = s.arrivals.last().unwrap().duration_since(s.arrivals[0]);
    assert!(span >= Duration::from_millis(1_700), "{span:?}");
}

#[tokio::test]
async fn parallel_status_reads_against_a_hard_limited_endpoint_surface_no_429() {
    let (url, stub) = serve(Stub {
        hard_limit_per_s: Some(20),
        ..Stub::default()
    })
    .await;
    let port = url
        .trim_end_matches('/')
        .rsplit(':')
        .next()
        .unwrap()
        .to_string();
    let toml = format!(
        "[rpc_urls]\nbase = \"{url}\"\n\n[rpc_pacing.\"127.0.0.1:{port}\"]\nmax_requests_per_second = 10\n"
    );
    let settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    use crate::chain::ProvidersExt as _;
    let providers = crate::chain::Providers::from_settings(&settings)
        .await
        .unwrap();
    assert_eq!(bucket(&url).configured_rate(), Some(10.0));
    // Eight "status reads" at once, each fanning out three reads.
    let status = |p: crate::chain::RootProvider| async move {
        let (head, balance, code) = tokio::join!(
            p.get_block_number(),
            p.get_balance(Address::ZERO),
            p.get_code_at(Address::ZERO)
        );
        (head.is_ok(), balance.is_ok(), code.is_ok())
    };
    let all =
        futures::future::join_all((0..8).map(|_| status(providers.get("base").unwrap().clone())))
            .await;
    assert!(all.iter().all(|r| *r == (true, true, true)), "{all:?}");
    let s = stub.lock().unwrap();
    assert_eq!(s.refused, 0, "the pace, not the retries, kept it under");
    assert_eq!(s.arrivals.len(), 24);
}

// --- a passing outage on a read (#149) ---

#[tokio::test]
async fn a_read_that_fails_once_in_a_passing_way_succeeds_on_the_single_retry() {
    let (url, stub) = serve(Stub {
        down_for: 1,
        ..Stub::default()
    })
    .await;
    assert_eq!(provider(&url).get_block_number().await.unwrap(), 16);
    assert_eq!(stub.lock().unwrap().arrivals.len(), 2);
}

#[tokio::test]
async fn a_read_is_asked_again_only_once() {
    let (url, stub) = serve(Stub {
        down_for: usize::MAX,
        ..Stub::default()
    })
    .await;
    let err = provider(&url).get_balance(Address::ZERO).await.unwrap_err();
    assert!(
        matches!(
            &err,
            alloy::transports::RpcError::Transport(TransportErrorKind::HttpError(h)) if h.status == 503
        ),
        "{err}"
    );
    assert_eq!(stub.lock().unwrap().arrivals.len(), 2);
}

#[tokio::test]
async fn a_send_that_fails_in_a_passing_way_is_never_sent_again() {
    let (url, stub) = serve(Stub {
        down_for: 1,
        ..Stub::default()
    })
    .await;
    let p = provider(&url);
    let raw = Bytes::from_static(&[0x02, 0xf8, 0x01]);
    assert!(p.send_raw_transaction(&raw).await.is_err());
    assert_eq!(stub.lock().unwrap().sends, 1);
    assert_eq!(stub.lock().unwrap().arrivals.len(), 1);
}

#[tokio::test]
async fn a_read_against_a_closed_port_is_asked_once_more_then_refused() {
    // Nothing listens on port 1: the connection is refused both times.
    let started = Instant::now();
    assert!(
        provider("http://127.0.0.1:1/")
            .get_block_number()
            .await
            .is_err()
    );
    assert!(started.elapsed() >= delay(TRANSIENT_RETRY_DELAY));
}

// --- failover lists behave as before ---

#[tokio::test]
async fn a_failover_list_still_answers_from_the_next_endpoint() {
    let (good, _) = serve(Stub::default()).await;
    let dead = "http://127.0.0.1:1/".to_string();
    let p = crate::chain::provider_from_endpoints(&[dead, good], "test").unwrap();
    assert_eq!(p.get_block_number().await.unwrap(), 16);
}

#[tokio::test]
async fn a_failover_list_skips_a_rate_limited_endpoint_without_waiting() {
    let (busy, busy_stub) = serve(Stub {
        busy_for: usize::MAX,
        ..Stub::default()
    })
    .await;
    let (good, _) = serve(Stub::default()).await;
    let p = crate::chain::provider_from_endpoints(&[busy, good], "test").unwrap();
    assert_eq!(p.get_block_number().await.unwrap(), 16);
    assert_eq!(busy_stub.lock().unwrap().arrivals.len(), 1);
}

#[tokio::test]
async fn a_failover_list_where_every_endpoint_is_busy_is_asked_again() {
    let (a, a_stub) = serve(Stub {
        busy_for: 1,
        ..Stub::default()
    })
    .await;
    let (b, b_stub) = serve(Stub {
        busy_for: 1,
        ..Stub::default()
    })
    .await;
    let p = crate::chain::provider_from_endpoints(&[a, b], "test").unwrap();
    assert_eq!(p.get_block_number().await.unwrap(), 16);
    assert_eq!(a_stub.lock().unwrap().refused, 1);
    assert_eq!(b_stub.lock().unwrap().refused, 1);
}

#[tokio::test]
async fn providers_keep_makinax_errors_and_endpoint_lists() {
    let (url, _) = serve(Stub::default()).await;
    let toml = format!("[rpc_urls]\nbase = [\"{url}\", \"http://127.0.0.1:1/\"]\n");
    let settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    use crate::chain::ProvidersExt as _;
    let providers = crate::chain::Providers::from_settings(&settings)
        .await
        .unwrap();
    assert_eq!(providers.endpoints("base").unwrap().len(), 2);
    let unpaced = providers.makinax();
    assert_eq!(
        providers.get("nowhere").err().unwrap().to_string(),
        unpaced.get("nowhere").err().unwrap().to_string()
    );
    assert_eq!(
        providers
            .url_for_mode("base", crate::chain::ProviderMode::Mainnet)
            .unwrap(),
        url
    );
}

#[test]
fn the_config_field_loads_and_an_unusable_rate_refuses_the_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let load = |pacing: &str| {
        std::fs::write(
            &path,
            format!("[rpc_urls]\nbase = \"https://base.example.com/v2/KEY\"\n\n{pacing}"),
        )
        .unwrap();
        crate::settings::Settings::load_allowing_no_safes_from(&path)
    };
    let s = load("[rpc_pacing.\"base.example.com\"]\nmax_requests_per_second = 25\n").unwrap();
    assert_eq!(
        s.rpc_pacing.get("base.example.com"),
        Some(&EndpointPacing {
            max_requests_per_second: 25.0
        })
    );
    assert_eq!(
        configured_rate("https://base.example.com/v2/KEY", &s.rpc_pacing),
        Some(25.0)
    );
    let err = load("[rpc_pacing.\"base.example.com\"]\nmax_requests_per_second = 0\n")
        .unwrap_err()
        .to_string();
    assert!(err.contains("max_requests_per_second"), "{err}");
    assert!(
        load("[rpc_pacing.\"base.example.com\"]\nmax_requests_per_seconds = 5\n").is_err(),
        "a misspelt field is refused"
    );
}

#[test]
fn a_long_retry_after_holds_other_callers_only_briefly() {
    let b = Bucket::new(Some(10.0));
    b.on_rate_limited(Some(Duration::from_secs(60)));
    let held = b
        .lock()
        .blocked_until
        .unwrap()
        .saturating_duration_since(Instant::now());
    assert!(held <= MAX_SHARED_HOLD, "{held:?}");
    assert!(held > Duration::ZERO);
}

// --- review fixes ---

#[test]
fn an_untrusted_retry_after_never_panics_or_sleeps_past_the_budget() {
    use alloy::transports::http::reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
    let parse = |v: &str| {
        let mut h = HeaderMap::new();
        h.insert(RETRY_AFTER, HeaderValue::from_str(v).unwrap());
        retry_after_header(&h)
    };
    assert_eq!(parse("2"), Some(Duration::from_secs(2)));
    assert_eq!(parse("0.5"), Some(Duration::from_millis(500)));
    for huge in ["3600", "1e300", "18446744073709551616", "inf"] {
        assert_eq!(parse(huge), Some(RETRY_BUDGET), "{huge}");
    }
    for bad in ["-1", "NaN", "Wed, 21 Oct 2015 07:28:00 GMT", ""] {
        assert_eq!(parse(bad), None, "{bad}");
    }
}

#[test]
fn a_failover_refusal_is_a_rate_limit_only_by_code_or_on_a_method_that_cannot_revert() {
    use alloy::rpc::json_rpc::{Request, SerializedRequest};
    let refused = |method: &str, why: &str| {
        let r: SerializedRequest = Request::new(method.to_string(), 1u64.into(), ())
            .try_into()
            .unwrap();
        let err = TransportErrorKind::custom(crate::chain::hedge::CannotAnswer {
            method: method.to_string(),
            refusals: vec![("primary".into(), "host".into(), why.to_string())],
        });
        says_rate_limited(&RequestPacket::Single(r), &Err(err))
    };
    assert!(refused(
        "eth_call",
        "JSON-RPC -32007: 25/second request limit reached"
    ));
    assert!(refused("eth_getLogs", "JSON-RPC -32005: limit exceeded"));
    assert!(refused(
        "eth_blockNumber",
        "JSON-RPC -32000: rate limit exceeded"
    ));
    // Words alone, on a method whose error can carry a contract's text, are not a rate limit.
    assert!(!refused(
        "eth_getStorageAt",
        "JSON-RPC -32000: too many requests"
    ));
    assert!(!refused(
        "eth_call",
        "JSON-RPC -32000: execution reverted: rate limit exceeded"
    ));
    // Words outside the structured form never count.
    assert!(!refused("eth_blockNumber", "too many requests"));
    assert!(!refused(
        "eth_blockNumber",
        "archive node required (rate limit)"
    ));
}

#[tokio::test]
async fn a_saturated_pace_does_not_hold_back_the_emergency_path() {
    let (url, stub) = serve(Stub::default()).await;
    // Saturate the endpoint's pace: one slot every two seconds, the next hundred taken.
    set_max_requests_per_second(&url, Some(0.5));
    let _ = tokio::time::timeout(Duration::from_millis(5), bucket(&url).acquire(100)).await;
    let ordinary = provider(&url);
    assert!(
        tokio::time::timeout(Duration::from_millis(500), ordinary.get_block_number())
            .await
            .is_err(),
        "an ordinary read waits its turn"
    );
    use alloy::providers::ProviderBuilder;
    let pause = ProviderBuilder::new().connect_client(alloy::rpc::client::RpcClient::new(
        PacedHttp::priority(Default::default(), url.parse().unwrap()),
        false,
    ));
    let started = Instant::now();
    assert_eq!(pause.get_chain_id().await.unwrap(), 8453);
    assert_eq!(pause.get_block_number().await.unwrap(), 16);
    let sent = pause
        .send_raw_transaction(&Bytes::from_static(&[0x02, 0xf8, 0x01]))
        .await
        .unwrap();
    assert_eq!(*sent.tx_hash(), alloy::primitives::B256::repeat_byte(0xab));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stub.lock().unwrap().sends, 1);
}

#[tokio::test]
async fn the_emergency_path_asks_a_busy_endpoint_again_only_briefly() {
    // Busy with a long Retry-After, then answers: asked again within the short bound.
    let (url, stub) = serve(Stub {
        busy_for: 1,
        retry_after_s: Some(3600),
        ..Stub::default()
    })
    .await;
    let pause = alloy::providers::ProviderBuilder::new().connect_client(
        alloy::rpc::client::RpcClient::new(
            PacedHttp::priority(Default::default(), url.parse().unwrap()),
            false,
        ),
    );
    let started = Instant::now();
    assert_eq!(pause.get_block_number().await.unwrap(), 16);
    assert!(started.elapsed() <= PRIORITY_RETRY_BUDGET + Duration::from_millis(300));
    assert_eq!(stub.lock().unwrap().arrivals.len(), 2);
    // Busy throughout: the endpoint's own error, within the same bound.
    let (url, stub) = serve(Stub {
        busy_for: usize::MAX,
        ..Stub::default()
    })
    .await;
    let pause = alloy::providers::ProviderBuilder::new().connect_client(
        alloy::rpc::client::RpcClient::new(
            PacedHttp::priority(Default::default(), url.parse().unwrap()),
            false,
        ),
    );
    let started = Instant::now();
    assert!(pause.get_block_number().await.is_err());
    assert!(started.elapsed() <= PRIORITY_RETRY_BUDGET + Duration::from_millis(300));
    assert_eq!(
        stub.lock().unwrap().arrivals.len(),
        1 + PRIORITY_MAX_RETRIES as usize
    );
}

#[tokio::test]
async fn a_retry_after_past_the_budget_returns_the_answer_at_once() {
    let (url, stub) = serve(Stub {
        busy_for: 1,
        retry_after_s: Some(3600),
        ..Stub::default()
    })
    .await;
    let started = Instant::now();
    let err = provider(&url).get_block_number().await.unwrap_err();
    assert!(err.to_string().contains("429"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stub.lock().unwrap().arrivals.len(), 1);
}

#[test]
fn an_endpoint_label_never_carries_its_key_and_tells_endpoints_apart() {
    let a = endpoint_label("https://rpc.example.com/v2/k3y-s3cr3t-0123456789abcdef");
    let b = endpoint_label("https://rpc.example.com/v2/other-s3cr3t-0123456789abcd");
    assert!(!a.contains("k3y-s3cr3t"), "{a}");
    assert!(!b.contains("other-s3cr3t"), "{b}");
    assert_ne!(a, b);
    assert_eq!(
        a,
        endpoint_label("https://rpc.example.com/v2/k3y-s3cr3t-0123456789abcdef/"),
        "stable for one endpoint"
    );
}

#[tokio::test]
async fn a_loopback_endpoint_is_not_capped_by_a_429_unless_configured() {
    let (url, stub) = serve(Stub {
        busy_for: 1,
        ..Stub::default()
    })
    .await;
    assert_eq!(provider(&url).get_block_number().await.unwrap(), 16);
    assert_eq!(stub.lock().unwrap().refused, 1);
    assert_eq!(bucket(&url).current_rate(), None);
    assert_eq!(bucket(&url).rate_limited_count(), 1);
}

#[tokio::test]
async fn a_reused_port_starts_with_a_fresh_pace() {
    let (url, _stub) = serve(Stub::default()).await;
    set_max_requests_per_second(&url, Some(0.5));
    bucket(&url).on_rate_limited(None);
    assert_eq!(bucket(&url).rate_limited_count(), 1);
    forget(&url);
    assert_eq!(bucket(&url).configured_rate(), None);
    assert_eq!(bucket(&url).current_rate(), None);
    assert_eq!(bucket(&url).rate_limited_count(), 0);
}

#[tokio::test]
async fn a_reused_port_does_not_inherit_a_hold() {
    let (url, _stub) = serve(Stub::default()).await;
    bucket(&url).on_rate_limited(Some(std::time::Duration::from_secs(30)));
    forget(&url);
    assert_eq!(bucket(&url).acquire(1).await, std::time::Duration::ZERO);
    assert_eq!(bucket(&url).rate_limited_count(), 0);
}

#[test]
fn a_fresh_stand_in_does_not_inherit_a_port_cap_another_test_loaded() {
    // Port 1 is never given to a stand-in, so no other test shares this pace.
    let url = "http://127.0.0.1:1/";
    let load = |toml: &str| {
        let settings: crate::settings::Settings = toml::from_str(toml).unwrap();
        apply_settings(&settings);
    };
    load("[rpc_pacing.\"127.0.0.1:1\"]\nmax_requests_per_second = 10\n");
    BUCKETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&endpoint_key(url));
    // Without a fresh start, a stand-in later given the port picks up the loaded cap.
    assert_eq!(bucket(url).configured_rate(), Some(10.0));
    forget(url);
    let fresh = bucket(url);
    load("");
    assert_eq!(fresh.configured_rate(), None);
    // "Too many requests" from a loopback stand-in leaves it uncapped.
    fresh.on_rate_limited(None);
    assert_eq!(fresh.lock().cap, None);
}

fn packet(method: &'static str) -> RequestPacket {
    let req =
        alloy::rpc::json_rpc::Request::new(method, alloy::rpc::json_rpc::Id::Number(1), ("0x00",));
    RequestPacket::Single(req.serialize().unwrap())
}

/// (e) A normal build refuses nothing (unchanged). A test build (acceptance-fixtures) refuses a
/// transaction send to any non-loopback endpoint (the starter config's public RPCs,
/// set_network_connection kind=public, safe_config's built-in probe all end here); reads on those
/// endpoints stay allowed, and a loopback fork takes the send.
#[test]
fn a_test_build_sends_transactions_only_to_loopback() {
    let on = cfg!(feature = "acceptance-fixtures");
    let public = ["https://mainnet.base.org"];
    let fork = ["http://127.0.0.1:8545"];
    for m in ["eth_sendRawTransaction", "eth_sendTransaction"] {
        assert_eq!(fixtures_refuses_send(public, &packet(m)), on, "{m}");
        assert!(!fixtures_refuses_send(fork, &packet(m)), "{m} to a fork");
        // A failover set with any public endpoint.
        assert_eq!(
            fixtures_refuses_send(
                ["http://127.0.0.1:8545", "https://mainnet.base.org"],
                &packet(m)
            ),
            on
        );
    }
    for read in ["eth_call", "eth_getBalance", "eth_chainId"] {
        assert!(!fixtures_refuses_send(public, &packet(read)), "{read}");
    }
    let batch = match (packet("eth_call"), packet("eth_sendRawTransaction")) {
        (RequestPacket::Single(a), RequestPacket::Single(b)) => RequestPacket::Batch(vec![a, b]),
        _ => unreachable!(),
    };
    assert_eq!(fixtures_refuses_send(public, &batch), on);
}

/// In a test build the paced client returns the plain reason for a send to a public RPC, before
/// any request is made (the endpoint here is unroutable: an attempt would fail differently).
#[cfg(feature = "acceptance-fixtures")]
#[tokio::test]
async fn a_test_build_send_to_a_public_rpc_is_refused_before_any_request() {
    use alloy::providers::{Provider as _, ProviderBuilder};
    let provider = ProviderBuilder::new()
        .connect_client(client("https://192.0.2.1/".parse().unwrap()))
        .erased();
    let e = provider
        .send_raw_transaction(&[0x02, 0x00])
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains(FIXTURES_SEND_REFUSED), "{e}");
}

/// (h) makinax's Executor sends on its own client: a test build hands it only a loopback RPC
/// (writes/execute.rs refuses before Executor::new); a normal build hands any (unchanged).
#[test]
fn a_test_build_hands_the_module_executor_only_a_loopback_rpc() {
    let on = cfg!(feature = "acceptance-fixtures");
    assert_eq!(fixtures_refuses_send_to("https://mainnet.base.org"), on);
    assert!(!fixtures_refuses_send_to("http://127.0.0.1:8545"));
    let src = include_str!("../writes/execute.rs");
    let guard = src
        .find("fixtures_refuses_send_to(url.as_str())")
        .expect("the guard");
    let build = src
        .find(concat!("makinax::ext::Executor", "::new("))
        .expect("the executor");
    assert!(
        guard < build,
        "the check comes before the executor is built"
    );
}

/// (g) No code a test build (acceptance-fixtures) compiles names Hyperliquid's real hosts: each
/// literal sits behind a normal-build-only gate (or is the normal-build constant only that branch
/// returns). A new literal fails here until it is gated.
#[test]
fn no_test_build_path_names_hyperliquids_real_hosts() {
    let allowed: &[(&str, &str)] = &[
        ("hl_exchange.rs", include_str!("../hl_exchange.rs")),
        ("perp_markets.rs", include_str!("../perp_markets.rs")),
        (
            "pipeline/core_perp.rs",
            include_str!("../pipeline/core_perp.rs"),
        ),
        ("writes/in_words.rs", include_str!("../writes/in_words.rs")),
        ("reads/hypercore.rs", include_str!("../reads/hypercore.rs")),
    ];
    for (name, src) in allowed {
        let code = src.split("#[cfg(test)]").next().unwrap();
        for (i, line) in code.lines().enumerate() {
            if !(line.contains("api.hyperliquid.xyz")
                || line.contains("api.hyperliquid-testnet.xyz"))
            {
                continue;
            }
            let before: Vec<&str> = code.lines().take(i).collect();
            let gate = before.iter().rev().take(3).any(|l| {
                l.contains("not(feature = \"acceptance-fixtures\")")
                    || l.contains("not(any(test, feature = \"acceptance-fixtures\"))")
            });
            // The Exchange constant itself is ungated; only the normal-build branch returns it.
            let exchange_const = line.contains("pub const EXCHANGE_URL");
            assert!(gate || exchange_const, "{name}:{}: {line}", i + 1);
        }
    }
    let exchange = include_str!("../hl_exchange.rs");
    let default = &exchange[exchange.find("fn exchange_default()").unwrap()..];
    let default = &default[..default.find("\n}\n").unwrap()];
    assert!(
        default.contains("#[cfg(not(feature = \"acceptance-fixtures\"))]\n    EXCHANGE_URL"),
        "{default}"
    );
}
