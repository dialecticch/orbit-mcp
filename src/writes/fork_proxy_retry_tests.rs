//! The relay asks again when the upstream refuses or cuts a read.
use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What the stand-in upstream does with one request.
#[derive(Clone)]
enum Do {
    Answer(&'static str),
    Refuse,
    Cut,
    /// Never answers.
    Hang,
}

/// An upstream that handles its nth request (from 0) as `plan` says, and counts them.
async fn upstream(
    plan: impl Fn(usize) -> Do + Send + Sync + 'static,
) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    crate::chain::pacing::forget(&url);
    let count = Arc::new(AtomicUsize::new(0));
    let (n, plan) = (count.clone(), Arc::new(plan));
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let (n, plan) = (n.clone(), plan.clone());
            tokio::spawn(async move {
                if !read_request(&mut sock).await {
                    return;
                }
                let (head, body) = match plan(n.fetch_add(1, Ordering::SeqCst)) {
                    Do::Answer(body) => ("200 OK", body),
                    Do::Refuse => ("429 Too Many Requests\r\nretry-after: 0", "slow down"),
                    Do::Cut => return,
                    Do::Hang => {
                        tokio::time::sleep(Duration::from_secs(600)).await;
                        return;
                    }
                };
                let out = format!(
                    "HTTP/1.1 {head}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    (url, count)
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> bool {
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
    loop {
        let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if body.len() >= len {
                return true;
            }
        }
        match sock.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return false,
        }
    }
}

/// The relay's address for `upstream`; a loopback upstream is never masked by itself.
fn relayed(upstream: &str, timeout: Duration) -> String {
    let relay = relay().expect("relay");
    relay.address_for(upstream, timeout.as_millis() as u64)
}

async fn call(url: &str, method: &str) -> (u16, String) {
    let r = reqwest::Client::new()
        .post(url)
        .body(format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":[]}}"#
        ))
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

const OK: &str = r#"{"jsonrpc":"2.0","id":1,"result":"0x1"}"#;
const LONG: Duration = Duration::from_secs(60);

#[tokio::test]
async fn every_tenth_read_refused_or_cut_reaches_the_fork_as_an_answer() {
    let (up, count) = upstream(|n| match n % 20 {
        9 => Do::Refuse,
        19 => Do::Cut,
        _ => Do::Answer(OK),
    })
    .await;
    let url = relayed(&up, LONG);
    for i in 0..100 {
        assert_eq!(
            call(&url, "eth_getBalance").await,
            (200, OK.into()),
            "read {i}"
        );
    }
    assert_eq!(
        count.load(Ordering::SeqCst),
        111,
        "one more try per refusal"
    );
}

/// The first reads decide whether anvil starts at all.
#[tokio::test]
async fn reads_cut_right_at_the_start_are_asked_again() {
    let (up, _) = upstream(|n| if n < 3 { Do::Cut } else { Do::Answer(OK) }).await;
    let url = relayed(&up, LONG);
    assert_eq!(call(&url, "eth_getAccountInfo").await, (200, OK.into()));
}

/// Some providers refuse inside a 200 answer.
#[tokio::test]
async fn a_refusal_inside_a_json_answer_is_asked_again() {
    const BUSY: &str =
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32005,"message":"limit exceeded"}}"#;
    let (up, _) = upstream(|n| Do::Answer(if n == 0 { BUSY } else { OK })).await;
    let url = relayed(&up, LONG);
    assert_eq!(call(&url, "eth_getCode").await, (200, OK.into()));
}

#[tokio::test]
async fn only_reads_are_asked_again() {
    for method in ["eth_sendRawTransaction", "eth_sign", "anvil_reset"] {
        let (up, count) = upstream(|_| Do::Refuse).await;
        assert_eq!(call(&relayed(&up, LONG), method).await.0, 429);
        assert_eq!(count.load(Ordering::SeqCst), 1, "{method}");
    }
    let both = br#"[{"id":1,"method":"eth_call"},{"id":2,"method":"eth_sendRawTransaction"}]"#;
    assert!(
        !Calls::of(both).only_reads,
        "one send in a batch counts for all"
    );
    assert!(
        !Calls::of(b"{}").only_reads && !Calls::of(b"[]").only_reads && !Calls::of(b"x").only_reads
    );
}

/// A revert is the chain's answer, whatever words the contract chose.
#[tokio::test]
async fn a_revert_is_passed_on_once_and_unchanged() {
    const REVERT: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":3,"message":"execution reverted: too many requests","data":"0x08c379a0"}}"#;
    let (up, count) = upstream(|_| Do::Answer(REVERT)).await;
    assert_eq!(
        call(&relayed(&up, LONG), "eth_call").await,
        (200, REVERT.into())
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn it_stops_asking_and_passes_the_refusal_on() {
    let (up, count) = upstream(|_| Do::Refuse).await;
    assert_eq!(
        call(&relayed(&up, LONG), "eth_getBalance").await,
        (429, "slow down".into())
    );
    assert_eq!(count.load(Ordering::SeqCst), 1 + MAX_RETRIES as usize);
}

/// A network that never answers ends within the fork's own timeout, as before.
#[tokio::test]
async fn a_network_that_never_answers_ends_within_the_timeout() {
    let (up, _) = upstream(|_| Do::Hang).await;
    let started = Instant::now();
    let (status, _) = call(&relayed(&up, Duration::from_millis(700)), "eth_getBalance").await;
    assert!(status == 502 || status == 503, "{status}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

/// Measures starts of a real anvil on a connection that refuses 10 % and cuts 2 % of requests: straight on it, which is what
/// the relay passed on before, and through the relay. Prints both; only the relay's starts must all work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "spawns local anvils; run with --ignored --nocapture"]
async fn starts_on_a_limited_connection_before_and_after() {
    let chain = alloy::node_bindings::Anvil::new().try_spawn().unwrap();
    let target = chain.endpoint();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let limited = format!("http://{}", listener.local_addr().unwrap());
    let n = Arc::new(AtomicUsize::new(0));
    let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
        let (n, target) = (n.clone(), target.clone());
        async move {
            use axum::response::IntoResponse;
            // A fixed, evenly mixed sequence, so both halves meet the same kind of connection.
            let roll = (n.fetch_add(1, Ordering::SeqCst) * 37) % 100;
            if roll < 10 {
                return (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "1")],
                    "",
                )
                    .into_response();
            }
            if roll < 12 {
                // Ends the connection before an answer.
                panic!("cut");
            }
            let r = reqwest::Client::new()
                .post(target)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .unwrap();
            r.bytes().await.unwrap().into_response()
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });
    let forks = |source: String| async move {
        let (mut worked, mut took) = (0, Vec::new());
        for _ in 0..12 {
            let s: crate::settings::Settings = toml::from_str(&format!(
                "[fork]\ntimeout_ms = 60000\n[fork.source_rpc_urls]\nmainnet = \"{source}\"\n"
            ))
            .unwrap();
            let manager = crate::writes::ForkManager::new();
            let started = Instant::now();
            let ok = manager
                .fresh_endpoint("mainnet", &s, crate::writes::ExecTarget::Mainnet)
                .await
                .is_ok();
            worked += usize::from(ok);
            took.push(started.elapsed().as_millis());
            manager.shutdown();
        }
        (worked, took)
    };
    let before = forks(limited.clone()).await;
    let after = forks(relayed(&limited, LONG)).await;
    println!("straight: {} of 12 started, ms {:?}", before.0, before.1);
    println!("relayed:  {} of 12 started, ms {:?}", after.0, after.1);
    assert_eq!(after.0, 12);
}
