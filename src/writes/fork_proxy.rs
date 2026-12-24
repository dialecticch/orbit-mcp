//! Keeps RPC API keys off anvil's command line.
//!
//! anvil takes its upstream only as `--fork-url` on argv (no environment variable, config file or stdin), and argv is readable by every local user through `ps`, so a keyed gateway URL there is a leaked key.
//!
//! So the fork is pointed at this process's own loopback relay, `http://127.0.0.1:<port>/<random token>`, which forwards each JSON-RPC POST to the real upstream that only this process knows. A local user reading argv learns the relay address, never the key; while this process runs they could ask the relay to forward a request, which spends quota but reveals nothing.
//!
//! Loopback sources and anything that is not a network address carry no secret and are left as they are.
//!
//! A remote `ws`/`wss` source is relayed too: anvil forks over http, so the relay sends its requests to the same address over `http`/`https`. Its key never reaches argv.
//!
//! If the relay cannot start, or stops serving later, the real http(s) URL is used and a warning (never the URL) is logged. A `ws`/`wss` source is never put on argv: without the relay its fork is pointed at a closed local port and fails, and the warning says why.
//!
//! A free endpoint refuses or cuts some requests. anvil gives up on the first read that is cut while it starts, so the relay asks again itself: reads only, at the endpoint's shared pace, a few times with pauses, and never past the fork's own timeout. An answer the network gave, a contract's revert included, is passed on unchanged.
//!
//! Proxy settings: anvil reaches `http://127.0.0.1` directly even with `HTTP_PROXY`/`ALL_PROXY` set, so no `NO_PROXY` is needed on the spawn. The relay's own upstream client uses reqwest's defaults, so it follows the system proxy settings.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::chain::pacing::{MAX_RETRIES, RETRY_BUDGET, backoff};

/// Most bytes of one upstream answer the relay will pass on.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Most requests the relay forwards at once; more wait for a free slot
/// (within the fork's own timeout, then 503).
const MAX_CONCURRENT: usize = 64;
/// The longest one try of a read waits, so a connection that stalls leaves time to ask again.
const READ_TRY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct Route {
    upstream: String,
    /// anvil's own fork timeout: the relay never outlasts the request.
    timeout: Duration,
}

struct Relay {
    port: u16,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    /// False once the serving task has ended for any reason.
    alive: Arc<AtomicBool>,
}

static RELAY: OnceLock<Option<Relay>> = OnceLock::new();

/// How a fork source is handed to anvil.
#[derive(Debug, PartialEq, Eq)]
enum Masking {
    /// Loopback, local or not a network address: no secret, used as is.
    None,
    /// A remote http(s) endpoint: relayed.
    Http,
    /// A remote ws(s) endpoint: relayed to this http(s) form of it, and never
    /// put on argv.
    Ws(String),
}

/// Whether `url` is one whose text could carry a secret: a remote http(s) or
/// ws(s) endpoint. Loopback fixtures and local anvil attach URLs are not.
fn masking(url: &str) -> Masking {
    let Ok(mut u) = url.parse::<reqwest::Url>() else {
        return Masking::None;
    };
    let http = match u.scheme() {
        "http" | "https" => None,
        "ws" => Some("http"),
        "wss" => Some("https"),
        _ => return Masking::None,
    };
    let Some(host) = u.host_str() else {
        return Masking::None;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return Masking::None;
    }
    match http {
        None => Masking::Http,
        Some(scheme) => {
            if u.set_scheme(scheme).is_err() {
                return Masking::None;
            }
            Masking::Ws(u.to_string())
        }
    }
}

/// Where a ws(s) fork goes when the relay is not running: a closed local
/// port. The fork fails to start rather than carry the key on argv.
const NO_RELAY: &str = "http://127.0.0.1:9/";

fn relay() -> Option<&'static Relay> {
    RELAY.get_or_init(start_relay).as_ref()
}

/// Bind, build the runtime and client, and only then report the relay as up:
/// every step that can fail happens before the first address is handed out.
fn start_relay() -> Option<Relay> {
    let fail = |why: &str| {
        tracing::warn!("fork relay did not start ({why}); forks use the upstream address directly");
        None
    };
    let listener = match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(_) => return fail("no local port"),
    };
    let Ok(addr) = listener.local_addr() else {
        return fail("no local address");
    };
    if listener.set_nonblocking(true).is_err() {
        return fail("socket setup");
    }
    let routes: Arc<Mutex<HashMap<String, Route>>> = Default::default();
    let alive = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let (served, flag) = (routes.clone(), alive.clone());
    let started = std::thread::Builder::new()
        .name("orbit-fork-relay".into())
        .spawn(move || serve(listener, served, flag, ready_tx));
    if started.is_err() {
        return fail("thread");
    }
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(true) => Some(Relay {
            port: addr.port(),
            routes,
            alive,
        }),
        _ => fail("server setup"),
    }
}

fn serve(
    listener: std::net::TcpListener,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    alive: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<bool>,
) {
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    else {
        let _ = ready.send(false);
        return;
    };
    let inner = alive.clone();
    rt.block_on(async move {
        use axum::{
            body::Bytes,
            extract::{Path, State},
            http::{HeaderValue, StatusCode, header},
            response::{IntoResponse, Response},
            routing::post,
        };
        let (Ok(client), Ok(listener)) = (
            reqwest::Client::builder().build(),
            tokio::net::TcpListener::from_std(listener),
        ) else {
            let _ = ready.send(false);
            return;
        };
        #[derive(Clone)]
        struct St {
            routes: Arc<Mutex<HashMap<String, Route>>>,
            client: reqwest::Client,
            slots: Arc<tokio::sync::Semaphore>,
        }
        // Errors are reduced to a fixed 502 and a fixed log line: reqwest's
        // own text can carry the URL, and the URL is the secret.
        fn bad_gateway() -> Response {
            (StatusCode::BAD_GATEWAY, "upstream did not answer").into_response()
        }
        async fn forward(State(st): State<St>, Path(token): Path<String>, body: Bytes) -> Response {
            let route = st
                .routes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&token)
                .cloned();
            let Some(route) = route else {
                return StatusCode::NOT_FOUND.into_response();
            };
            // Every wait and every try share one deadline, the fork's own timeout from the request's arrival, so the relay never outlasts the request.
            let deadline = tokio::time::Instant::now() + route.timeout;
            let calls = Calls::of(&body);
            let pace = crate::chain::pacing::bucket(&route.upstream);
            let (mut tries, mut waited) = (0u32, Duration::ZERO);
            let reply = loop {
                // Past the cap a request waits for a free slot rather than being refused (anvil backs off on a 503). The slot is held for one try only, never through a pause.
                let turn = async {
                    pace.acquire(calls.count()).await;
                    st.slots.clone().acquire_owned().await
                };
                let Ok(Ok(slot)) = tokio::time::timeout_at(deadline, turn).await else {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                };
                let mut left = deadline.saturating_duration_since(tokio::time::Instant::now());
                if left.is_zero() {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if calls.only_reads {
                    left = left.min(READ_TRY_TIMEOUT);
                }
                let reply = ask(&st.client, &route.upstream, body.clone(), left).await;
                drop(slot);
                let pause = match &reply {
                    Ok(r) if calls.says_slow_down(r) => {
                        let named = r.retry_after();
                        pace.on_rate_limited(named);
                        Some(named.unwrap_or_else(|| backoff(tries)))
                    }
                    Ok(r) if (500..=599).contains(&r.status) => Some(backoff(tries)),
                    Ok(_) => {
                        pace.on_answered();
                        None
                    }
                    Err(Miss::Cut(_)) => Some(backoff(tries)),
                    Err(Miss::TooLarge) => None,
                };
                let Some(pause) = pause.filter(|_| calls.only_reads && tries < MAX_RETRIES) else {
                    break reply;
                };
                // A pause that would use up the budget or the deadline isn't worth taking: anvil gets the upstream's own answer now.
                if waited + pause >= RETRY_BUDGET || tokio::time::Instant::now() + pause >= deadline
                {
                    break reply;
                }
                tries += 1;
                waited += pause;
                tracing::debug!(
                    try_number = tries,
                    wait_ms = pause.as_millis() as u64,
                    "fork relay: a read was refused or cut off; asking again"
                );
                tokio::time::sleep(pause).await;
            };
            let Reply {
                status,
                bytes,
                retry_after,
            } = match reply {
                Ok(reply) => reply,
                Err(miss) => {
                    tracing::warn!("fork relay: {}", miss.words());
                    return bad_gateway();
                }
            };
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            let mut out = (status, bytes).into_response();
            out.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            if let Some(v) = retry_after.and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok()) {
                out.headers_mut().insert(header::RETRY_AFTER, v);
            }
            out
        }
        let app = axum::Router::new()
            .route("/{token}", post(forward))
            .with_state(St {
                routes,
                client,
                slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT)),
            });
        inner.store(true, Ordering::SeqCst);
        let _ = ready.send(true);
        let ended = axum::serve(listener, app).await;
        inner.store(false, Ordering::SeqCst);
        tracing::error!(
            clean = ended.is_ok(),
            "fork relay stopped serving; forks use the upstream address directly from now on"
        );
    });
    // The runtime ended: whatever stopped it, no later address is handed out.
    alive.store(false, Ordering::SeqCst);
}

/// What one request to the relay asks for.
struct Calls {
    /// Each call's id (as JSON) and method.
    methods: Vec<(String, String)>,
    /// Every call only reads, so it may be asked again.
    only_reads: bool,
}

impl Calls {
    fn of(body: &[u8]) -> Self {
        let methods: Option<Vec<(String, String)>> =
            serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| {
                    each(&v)
                        .map(|c| Some((c["id"].to_string(), c["method"].as_str()?.to_string())))
                        .collect()
                });
        let methods = methods.unwrap_or_default();
        let only_reads = !methods.is_empty()
            && methods
                .iter()
                .all(|(_, m)| crate::chain::pacing::is_read_method(m));
        Self {
            methods,
            only_reads,
        }
    }

    fn count(&self) -> usize {
        self.methods.len().max(1)
    }

    /// Whether the upstream asked for fewer requests: HTTP 429, or a JSON-RPC error that says so by the shared rule ([`crate::chain::pacing::is_rate_limit_error`]), which never counts a contract's revert.
    fn says_slow_down(&self, reply: &Reply) -> bool {
        if reply.status == 429 {
            return true;
        }
        // An error is short; a large answer is data and isn't parsed.
        if reply.bytes.len() > 64 * 1024 {
            return false;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&reply.bytes) else {
            return false;
        };
        each(&v).any(|a| {
            let Some(code) = a["error"]["code"].as_i64() else {
                return false;
            };
            let id = a["id"].to_string();
            let method = self.methods.iter().find(|(i, _)| *i == id);
            crate::chain::pacing::is_rate_limit_error(
                method.map_or("", |(_, m)| m),
                code,
                a["error"]["message"].as_str().unwrap_or_default(),
                !a["error"]["data"].is_null(),
            )
        })
    }
}

/// The members of a batch, or the one call itself.
fn each(v: &serde_json::Value) -> std::slice::Iter<'_, serde_json::Value> {
    match v {
        serde_json::Value::Array(all) => all.iter(),
        one => std::slice::from_ref(one).iter(),
    }
}

/// One answer of the upstream.
struct Reply {
    status: u16,
    bytes: Vec<u8>,
    retry_after: Option<reqwest::header::HeaderValue>,
}

impl Reply {
    fn retry_after(&self) -> Option<Duration> {
        let secs = self.retry_after.as_ref()?.to_str().ok()?.trim().parse();
        secs.ok().map(Duration::from_secs)
    }
}

/// Why a try has no answer to pass on.
enum Miss {
    /// No connection, or it was lost or ran out of time before the answer was complete.
    Cut(&'static str),
    TooLarge,
}

impl Miss {
    /// A fixed line: reqwest's own text can carry the URL, and the URL is the secret.
    fn words(&self) -> &'static str {
        match self {
            Miss::Cut(why) => why,
            Miss::TooLarge => "the upstream answer was too large",
        }
    }
}

/// Send `body` to `upstream` once and read the whole answer within `left`.
async fn ask(
    client: &reqwest::Client,
    upstream: &str,
    body: axum::body::Bytes,
    left: Duration,
) -> Result<Reply, Miss> {
    let mut resp = client
        .post(upstream)
        .timeout(left)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|_| Miss::Cut("the upstream did not answer"))?;
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE_BYTES as u64)
    {
        return Err(Miss::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(c) = resp
        .chunk()
        .await
        .map_err(|_| Miss::Cut("the upstream answer was cut off"))?
    {
        if bytes.len() + c.len() > MAX_RESPONSE_BYTES {
            return Err(Miss::TooLarge);
        }
        bytes.extend_from_slice(&c);
    }
    Ok(Reply {
        status: resp.status().as_u16(),
        bytes,
        retry_after: resp.headers().get(reqwest::header::RETRY_AFTER).cloned(),
    })
}

/// The address anvil should fork from in place of `source`: this process's
/// relay for a remote http(s) upstream, `source` itself otherwise (including
/// when the relay is not running). `timeout_ms` is anvil's own fork timeout.
pub fn masked_fork_source(source: &str, timeout_ms: u64) -> String {
    if masking(source) == Masking::None {
        return source.to_string();
    }
    mask_with(relay(), source, timeout_ms)
}

/// [`masked_fork_source`] against a given relay: a missing or stopped relay
/// gives the real http(s) address back, so a fork still starts; a ws(s)
/// address is never given back ([`NO_RELAY`]).
fn mask_with(relay: Option<&Relay>, source: &str, timeout_ms: u64) -> String {
    let upstream = match masking(source) {
        Masking::None => return source.to_string(),
        Masking::Http => source.to_string(),
        Masking::Ws(http) => http,
    };
    match relay {
        Some(relay) if relay.alive.load(Ordering::SeqCst) => {
            relay.address_for(&upstream, timeout_ms)
        }
        _ if upstream != source => {
            tracing::warn!(
                "fork relay is not running; a ws/wss network address is never put on the fork's \
                 command line, so this fork cannot start"
            );
            crate::redact::register_stand_in(NO_RELAY.trim_end_matches('/'));
            NO_RELAY.to_string()
        }
        _ => source.to_string(),
    }
}

impl Relay {
    fn address_for(&self, source: &str, timeout_ms: u64) -> String {
        let mut routes = self
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let timeout = Duration::from_millis(timeout_ms.max(1));
        let token = routes
            .iter()
            .find(|(_, r)| r.upstream == source)
            .map(|(t, _)| t.clone())
            .unwrap_or_else(|| {
                use rand::Rng;
                let t = hex::encode(rand::thread_rng().r#gen::<[u8; 16]>());
                routes.insert(
                    t.clone(),
                    Route {
                        upstream: source.to_string(),
                        timeout,
                    },
                );
                t
            });
        if let Some(r) = routes.get_mut(&token) {
            r.timeout = timeout;
        }
        let address = format!("http://127.0.0.1:{}/{token}", self.port);
        // Errors name the address the fork was given: show it as an endpoint
        // (`[endpoint]`) like the upstream it stands for, never as raw text.
        crate::redact::register_stand_in(&format!("http://127.0.0.1:{}", self.port));
        address
    }
}

#[cfg(test)]
#[path = "fork_proxy_retry_tests.rs"]
mod retry_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn route(upstream: String) -> Route {
        Route {
            upstream,
            timeout: Duration::from_secs(120),
        }
    }

    #[test]
    fn loopback_and_non_http_sources_are_left_alone() {
        for u in [
            "http://127.0.0.1:8545",
            "http://localhost:8545/x",
            "http://[::1]:8545",
            "ws://127.0.0.1:8546",
            "wss://localhost/x",
            "not a url",
        ] {
            assert_eq!(masked_fork_source(u, 120_000), u);
        }
    }

    #[test]
    fn a_keyed_source_is_replaced_by_a_loopback_address_without_the_key() {
        let real = "https://base-mainnet.example-gateway.invalid/v2/SECRETKEY123";
        let masked = masked_fork_source(real, 120_000);
        assert!(masked.starts_with("http://127.0.0.1:"), "{masked}");
        assert!(!masked.contains("SECRETKEY123") && !masked.contains("example-gateway"));
        assert_eq!(
            masked,
            masked_fork_source(real, 120_000),
            "stable per upstream"
        );
    }

    /// The relay really relays: a JSON-RPC POST to the masked address reaches
    /// the upstream and its answer comes back; an unknown token is refused.
    #[tokio::test]
    async fn the_relay_forwards_a_request_to_the_real_upstream() {
        use axum::{Router, routing::post};
        let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = up.local_addr().unwrap().port();
        tokio::spawn(async move {
            let app = Router::new().route("/key/{k}", post(|| async { r#"{"result":"0x1"}"# }));
            let _ = axum::serve(up, app).await;
        });
        // A loopback upstream is never masked, so register the route by hand.
        let relay = relay().expect("relay");
        relay.routes.lock().unwrap().insert(
            "tok".into(),
            route(format!("http://127.0.0.1:{up_port}/key/abc")),
        );
        let c = reqwest::Client::new();
        let ok = c
            .post(format!("http://127.0.0.1:{}/tok", relay.port))
            .body(r#"{"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.text().await.unwrap(), r#"{"result":"0x1"}"#);
        let no = c
            .post(format!("http://127.0.0.1:{}/nope", relay.port))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(no.status(), 404);
    }

    /// The bridge hands makinax the relay, never the keyed address, while
    /// every other reader of the settings still sees the real one.
    #[test]
    fn the_address_makinax_forks_from_carries_no_key() {
        let s: crate::settings::Settings = toml::from_str(
            r#"
[rpc_urls]
base = "https://base-mainnet.example-gateway.invalid/v2/RPCKEY999"
mainnet = ["https://eth.example-gateway.invalid/KEY2", "https://b.invalid/KEY3"]

[fork.source_rpc_urls]
mainnet = "https://eth-fork.example-gateway.invalid/FORKKEY4"
"#,
        )
        .unwrap();
        let mc = s.makinax_config();
        for chain in ["base", "mainnet"] {
            let src = makinax::ext::sim::fork::fork_source(chain, &mc).unwrap();
            assert!(src.starts_with("http://127.0.0.1:"), "{chain}: {src}");
            for key in ["RPCKEY999", "KEY2", "KEY3", "FORKKEY4", "gateway"] {
                assert!(!src.contains(key), "{chain}: {src}");
            }
        }
        // Reads and provider failover still use the real endpoints.
        assert!(mc.rpc_urls["base"].primary().unwrap().contains("RPCKEY999"));
        assert!(s.rpc_urls["base"].primary().unwrap().contains("RPCKEY999"));
    }

    /// A keyed ws/wss source never reaches anvil's argv: it is relayed to the
    /// same address over http(s), and without a relay it is not given back.
    #[test]
    fn a_keyed_websocket_source_is_relayed_over_http_and_never_given_back() {
        assert_eq!(
            masking("wss://base.example-gateway.invalid/v2/WSKEY1"),
            Masking::Ws("https://base.example-gateway.invalid/v2/WSKEY1".into())
        );
        assert_eq!(
            masking("ws://rpc.example.invalid:8546/k?apikey=WSKEY2"),
            Masking::Ws("http://rpc.example.invalid:8546/k?apikey=WSKEY2".into())
        );
        let real = "wss://base.example-gateway.invalid/v2/WSKEY3";
        let masked = masked_fork_source(real, 120_000);
        assert!(masked.starts_with("http://127.0.0.1:"), "{masked}");
        assert!(!masked.contains("WSKEY3") && !masked.contains("example-gateway"));
        let relay = relay().expect("relay");
        let token = masked.rsplit('/').next().unwrap();
        assert_eq!(
            relay.routes.lock().unwrap()[token].upstream,
            "https://base.example-gateway.invalid/v2/WSKEY3",
            "the relay forwards over https"
        );
        let dead = Relay {
            port: 1,
            routes: Default::default(),
            alive: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(mask_with(Some(&dead), real, 120_000), NO_RELAY);
        assert_eq!(mask_with(None, real, 120_000), NO_RELAY);
    }

    /// The bridge hands makinax the relay for a ws/wss upstream too.
    #[test]
    fn the_address_makinax_forks_from_carries_no_websocket_key() {
        let s: crate::settings::Settings = toml::from_str(
            r#"
[rpc_urls]
base = "wss://base-mainnet.example-gateway.invalid/v2/WSRPCKEY7"

[fork.source_rpc_urls]
mainnet = "ws://eth-fork.example-gateway.invalid/WSFORKKEY8"
"#,
        )
        .unwrap();
        let mc = s.makinax_config();
        for chain in ["base", "mainnet"] {
            let src = makinax::ext::sim::fork::fork_source(chain, &mc).unwrap();
            assert!(src.starts_with("http://127.0.0.1:"), "{chain}: {src}");
            for key in ["WSRPCKEY7", "WSFORKKEY8", "gateway", "ws://", "wss://"] {
                assert!(!src.contains(key), "{chain}: {src}");
            }
        }
    }

    /// A relay that stopped serving is never handed out: the real address is
    /// used, so simulations do not fail on a dead local port.
    #[test]
    fn a_stopped_relay_falls_back_to_the_real_address() {
        let real = "https://gw.example.invalid/v2/KEYXYZ";
        let dead = Relay {
            port: 1,
            routes: Default::default(),
            alive: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(mask_with(Some(&dead), real, 120_000), real);
        assert_eq!(mask_with(None, real, 120_000), real);
        dead.alive.store(true, Ordering::SeqCst);
        let m = mask_with(Some(&dead), real, 120_000);
        assert!(
            m.starts_with("http://127.0.0.1:1/") && !m.contains("KEYXYZ"),
            "{m}"
        );
    }

    /// When the upstream cannot be reached the relay answers a bare 502: the
    /// body names neither the upstream host nor its key path.
    #[tokio::test]
    async fn a_failed_upstream_gives_a_502_that_names_no_url_or_key() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = closed.local_addr().unwrap().port();
        drop(closed);
        let relay = relay().expect("relay");
        relay.routes.lock().unwrap().insert(
            "tok3".into(),
            route(format!("http://127.0.0.1:{dead_port}/v2/SECRETKEY777")),
        );
        let r = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{}/tok3", relay.port))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 502);
        let body = r.text().await.unwrap();
        assert_eq!(body, "upstream did not answer");
        assert!(!body.contains("SECRETKEY777") && !body.contains(&dead_port.to_string()));
    }

    /// Two forks starting at once send many requests at the same moment; past the cap a request waits for a free slot (within the fork's own timeout) and is answered rather than refused with 503.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_past_the_cap_wait_for_a_slot_instead_of_a_503() {
        use axum::{Router, routing::post};
        let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = up.local_addr().unwrap().port();
        tokio::spawn(async move {
            let app = Router::new().route(
                "/slow",
                post(|| async {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    r#"{"result":"0x1"}"#
                }),
            );
            let _ = axum::serve(up, app).await;
        });
        let relay = relay().expect("relay");
        relay.routes.lock().unwrap().insert(
            "tok-cap".into(),
            route(format!("http://127.0.0.1:{up_port}/slow")),
        );
        let c = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/tok-cap", relay.port);
        let sends = (0..MAX_CONCURRENT + 8).map(|_| {
            let (c, url) = (c.clone(), url.clone());
            async move { c.post(url).body("{}").send().await.unwrap().status() }
        });
        let statuses = futures::future::join_all(sends).await;
        assert!(
            statuses.iter().all(|s| *s == 200),
            "every request is answered: {statuses:?}"
        );
    }

    /// A request that waited for a slot gets only what is left of the fork's timeout for the upstream call, so the whole request ends within one timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_request_that_waited_for_a_slot_ends_within_one_timeout() {
        use axum::{Router, routing::post};
        let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = up.local_addr().unwrap().port();
        tokio::spawn(async move {
            let app = Router::new()
                .route(
                    "/hold",
                    post(|| async {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        r#"{"result":"0x1"}"#
                    }),
                )
                .route(
                    "/hang",
                    post(|| async {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        r#"{"result":"0x1"}"#
                    }),
                );
            let _ = axum::serve(up, app).await;
        });
        let relay = relay().expect("relay");
        let timeout = Duration::from_millis(700);
        {
            let mut routes = relay.routes.lock().unwrap();
            routes.insert(
                "tok-hold".into(),
                route(format!("http://127.0.0.1:{up_port}/hold")),
            );
            routes.insert(
                "tok-hang".into(),
                Route {
                    upstream: format!("http://127.0.0.1:{up_port}/hang"),
                    timeout,
                },
            );
        }
        let c = reqwest::Client::new();
        // Every slot held for about 400 ms.
        let hold = format!("http://127.0.0.1:{}/tok-hold", relay.port);
        let holders: Vec<_> = (0..MAX_CONCURRENT)
            .map(|_| {
                let (c, url) = (c.clone(), hold.clone());
                tokio::spawn(async move { c.post(url).body("{}").send().await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Waits about 300 ms for a slot, then meets an upstream that never
        // answers in time: it must end at about 700 ms, not about 1000 ms.
        let started = std::time::Instant::now();
        let r = c
            .post(format!("http://127.0.0.1:{}/tok-hang", relay.port))
            .body("{}")
            .send()
            .await
            .unwrap();
        let took = started.elapsed();
        assert_ne!(r.status(), 200);
        assert!(
            took < timeout + Duration::from_millis(200),
            "the request outlasted its timeout: {took:?}"
        );
        for h in holders {
            let _ = h.await;
        }
    }

    /// An answer past the cap is refused, not buffered.
    #[tokio::test]
    async fn an_oversized_upstream_answer_is_refused() {
        use axum::{Router, routing::post};
        let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = up.local_addr().unwrap().port();
        tokio::spawn(async move {
            let big = "x".repeat(MAX_RESPONSE_BYTES + 1);
            let app = Router::new().route(
                "/k",
                post(move || {
                    let big = big.clone();
                    async move { big }
                }),
            );
            let _ = axum::serve(up, app).await;
        });
        let relay = relay().expect("relay");
        relay.routes.lock().unwrap().insert(
            "tok4".into(),
            route(format!("http://127.0.0.1:{up_port}/k")),
        );
        let r = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{}/tok4", relay.port))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 502);
    }

    /// The route's timeout is anvil's own fork timeout, and a later spawn with
    /// a different one updates it.
    #[test]
    fn the_route_timeout_follows_the_fork_timeout() {
        let relay = Relay {
            port: 1,
            routes: Default::default(),
            alive: Arc::new(AtomicBool::new(true)),
        };
        relay.address_for("https://a.invalid/K", 45_000);
        let t = relay
            .routes
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .timeout;
        assert_eq!(t, Duration::from_secs(45));
        relay.address_for("https://a.invalid/K", 120_000);
        assert_eq!(relay.routes.lock().unwrap().len(), 1);
        let t = relay
            .routes
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .timeout;
        assert_eq!(t, Duration::from_secs(120));
    }

    /// End to end with a real anvil: forking through the relay works, and the
    /// anvil process's command line holds no part of the upstream address.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "spawns two local anvils"]
    async fn a_real_anvil_forks_through_the_relay_and_its_argv_has_no_key() {
        use alloy::providers::{Provider, ProviderBuilder};
        let upstream = alloy::node_bindings::Anvil::new()
            .try_spawn()
            .expect("anvil spawn (foundry installed?)");
        // The upstream is on loopback, which is never masked: register the
        // route by hand, with a path that stands in for a key.
        let relay = relay().expect("relay");
        relay
            .routes
            .lock()
            .unwrap()
            .insert("tok2".into(), route(upstream.endpoint()));
        let masked = format!("http://127.0.0.1:{}/tok2", relay.port);
        let fork = alloy::node_bindings::Anvil::new()
            .fork(&masked)
            .try_spawn()
            .expect("fork through the relay");
        let id = ProviderBuilder::new()
            .connect_http(fork.endpoint().parse().unwrap())
            .get_chain_id()
            .await
            .unwrap();
        assert_eq!(id, 31337);
        let ps = std::process::Command::new("ps")
            .args(["-ww", "-eo", "args"])
            .output()
            .unwrap();
        let ps = String::from_utf8_lossy(&ps.stdout);
        let line = ps.lines().find(|l| l.contains("tok2")).unwrap_or_else(|| {
            panic!(
                "the fork's own command line; anvils: {:?}",
                ps.lines()
                    .filter(|l| l.contains("anvil"))
                    .collect::<Vec<_>>()
            )
        });
        assert!(line.contains(&masked), "{line}");
        assert!(!line.contains(&upstream.endpoint()), "{line}");
    }
}
