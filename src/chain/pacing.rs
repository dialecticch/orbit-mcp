//! One request pace per RPC endpoint, shared by every provider and client in this process, and
//! what Orbit does when an endpoint says "too many requests".
//!
//! - Reactive by default: an endpoint has no cap, so a healthy endpoint is never waited for, until
//!   it answers "too many requests" (a loopback endpoint, an anvil fork or a test stand-in, is
//!   never capped unless configured). From then on its requests are spaced at a cap (evenly spaced
//!   slots, so concurrent callers such as a `join_all` of status reads never burst past it; a batch
//!   takes one slot per request in it).
//! - "Too many requests" is HTTP 429, or a JSON-RPC error that means the same (see
//!   [`is_rate_limit_error`]). The cap starts at half of [`BUSY_MAX_REQUESTS_PER_SECOND`] and halves
//!   again with every further one (down to a floor); every answered request steps it back up. Once
//!   it is back at [`BUSY_MAX_REQUESTS_PER_SECOND`] and the endpoint has not said "too many
//!   requests" for [`BUSY_HOLD`], the cap is lifted.
//! - `[rpc_pacing."<host>"] max_requests_per_second` is a hard cap from the first request: it is
//!   never lifted, and "too many requests" halves it the same way and steps it back up to it.
//! - A read answered "too many requests" waits for `Retry-After`, or an exponential backoff with
//!   jitter, and asks again, at most [`MAX_RETRIES`] times within [`RETRY_BUDGET`]; past that the
//!   original error is returned unchanged.
//! - A read that fails in a way that passes on its own (the request timed out, the connection could
//!   not be made or was reset, or the endpoint answered HTTP 5xx; see [`is_transient`]) is asked
//!   again exactly once, after [`TRANSIENT_RETRY_DELAY`]. The second answer is returned as it is.
//! - A request that can change chain state or sign (any `*send*`, `*sign*` or `*submit*` method,
//!   and anything outside the read-only `eth_`/`net_`/`web3_` families) is paced but never asked
//!   again: a 429 or a failed answer does not prove it was not accepted, and the caller's own
//!   uncertain-send handling decides what happens next.
//! - Endpoint URLs carry keys. They are bucket keys in memory only, and are never logged except
//!   through [`crate::redact::url`].

use alloy::rpc::json_rpc::{RequestPacket, ResponsePacket, ResponsePayload};
use alloy::transports::{
    BoxTransport, TransportError, TransportErrorKind, TransportFut, TransportResult,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
// tokio's clock (std's outside paused-time tests), so pacing can be tested deterministically.
use tokio::time::Instant;
use tower::Service;

/// The cap an endpoint with no `[rpc_pacing]` entry climbs back to after it said "too many
/// requests" (it starts at half of this). Public endpoints commonly cap around 10 to 25 requests a
/// second (`mainnet.base.org` says "25/second request limit reached"), and a paid key is often
/// shared by several processes; 10 stays under the lower common cap with room left for a second
/// process.
pub const BUSY_MAX_REQUESTS_PER_SECOND: f64 = 10.0;

/// How long an endpoint with no `[rpc_pacing]` entry keeps its cap after its last "too many
/// requests", once the cap is back at [`BUSY_MAX_REQUESTS_PER_SECOND`]. Then it is lifted.
pub const BUSY_HOLD: Duration = Duration::from_secs(60);

/// Further tries of a read after a "too many requests" answer.
pub const MAX_RETRIES: u32 = 4;

/// The most one read waits in total for "too many requests" before the error is returned.
pub const RETRY_BUDGET: Duration = Duration::from_secs(20);

/// The first backoff when the endpoint names no wait; it doubles per try, up to [`BACKOFF_CAP`].
/// Unit tests use a short one so a stand-in that stays busy does not slow the suite.
pub const BACKOFF_BASE: Duration = if cfg!(test) {
    Duration::from_millis(5)
} else {
    Duration::from_millis(250)
};
const BACKOFF_CAP: Duration = Duration::from_secs(4);

/// The longest a `Retry-After` holds every other caller of the endpoint. The read that got it
/// still waits the whole time (within [`RETRY_BUDGET`]); a longer wait is left to the callers that
/// keep their own cooldown (reference and pinned reads), and the halved pace slows everyone else.
pub const MAX_SHARED_HOLD: Duration = Duration::from_secs(2);

/// The cap never drops below this share of the configured rate (or of
/// [`BUSY_MAX_REQUESTS_PER_SECOND`]) after a "too many requests".
const FLOOR_SHARE: f64 = 0.125;
/// Each answered request gives back this share of the configured rate (or of
/// [`BUSY_MAX_REQUESTS_PER_SECOND`]).
const RECOVERY_SHARE: f64 = 0.0625;

/// `[rpc_pacing."<endpoint>"]`: the most requests a second Orbit sends to that endpoint. The key is
/// the endpoint's host (`"base-mainnet.example.com"`), its host and port, or its host and the start
/// of its path; never paste a key into it.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointPacing {
    pub max_requests_per_second: f64,
}

/// Whether a configured rate is usable (finite and above zero).
pub fn valid_rate(rate: f64) -> bool {
    rate.is_finite() && rate > 0.0
}

/// The key one endpoint's pace is kept under: host, port and path, without scheme, user info,
/// query or fragment.
fn endpoint_key(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => {
            let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            let path = u.path().trim_end_matches('/');
            format!("{host}{port}{path}")
        }
        Err(_) => url.to_string(),
    }
}

/// The `[rpc_pacing]` entry that applies to `url`: the longest key that is its host, its host and
/// port, or a prefix of its host, port and path ending at a `/`.
pub fn configured_rate(url: &str, pacing: &BTreeMap<String, EndpointPacing>) -> Option<f64> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let full = endpoint_key(url);
    pacing
        .iter()
        .filter(|(k, _)| {
            let k = k.trim().trim_end_matches('/').to_ascii_lowercase();
            !k.is_empty()
                && (k == host
                    || k == full
                    || (full.starts_with(&k) && full[k.len()..].starts_with(['/', ':'])))
        })
        .max_by_key(|(k, _)| k.len())
        .map(|(_, p)| p.max_requests_per_second)
        .filter(|r| valid_rate(*r))
}

/// The `[rpc_pacing]` section last applied ([`apply_settings`]), for endpoints first used after it
/// (the built-in reference endpoints, an endpoint a tool is given).
static CONFIGURED: LazyLock<std::sync::RwLock<BTreeMap<String, EndpointPacing>>> =
    LazyLock::new(Default::default);

/// The hard cap an endpoint gets when no rate was set for it directly: its `[rpc_pacing]` entry,
/// else none (reactive).
fn default_rate(url: &str) -> Option<f64> {
    let configured = CONFIGURED.read().unwrap_or_else(|e| e.into_inner());
    configured_rate(url, &configured)
}

struct State {
    /// The hard cap the owner set; `None` is reactive.
    configured: Option<f64>,
    /// The cap in force now: `configured`, a slower one after a "too many requests", or `None`
    /// (no wait at all).
    cap: Option<f64>,
    /// When this endpoint last said "too many requests".
    last_limited: Option<Instant>,
    /// Whether "too many requests" caps this endpoint when no cap is configured: every endpoint
    /// but a loopback one (an anvil fork or a test stand-in, which never rate-limits in use).
    reactive: bool,
    /// When the next slot opens.
    next_slot: Instant,
    /// No slot opens before this (the endpoint's `Retry-After`).
    blocked_until: Option<Instant>,
    /// "Too many requests" answers seen (tests and diagnostics).
    rate_limited: u64,
}

/// One endpoint's pace.
pub struct Bucket {
    state: Mutex<State>,
    /// The endpoint as logs may name it ([`endpoint_label`]): never its key.
    label: String,
}

/// The endpoint as a log line may name it: its redacted name ([`crate::redact::url`]) and a short
/// tag (16 bits of a hash of its key) that tells two endpoints with the same redacted name apart
/// without revealing anything of the key.
fn endpoint_label(url: &str) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    endpoint_key(url).hash(&mut h);
    format!("{}#{:04x}", crate::redact::url(url), h.finish() & 0xffff)
}

impl Bucket {
    #[cfg(test)]
    fn new(configured: Option<f64>) -> Self {
        Self::labelled(configured, "endpoint".into(), true)
    }

    fn labelled(configured: Option<f64>, label: String, reactive: bool) -> Self {
        Self {
            label,
            state: Mutex::new(State {
                configured,
                cap: configured,
                last_limited: None,
                reactive,
                next_slot: Instant::now(),
                blocked_until: None,
                rate_limited: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_configured(&self, rate: Option<f64>) {
        let mut s = self.lock();
        if s.configured != rate {
            s.configured = rate;
            s.cap = rate;
            s.last_limited = None;
        }
    }

    /// The cap in force now, `None` when requests are not waited for.
    pub fn current_rate(&self) -> Option<f64> {
        self.lock().cap
    }

    /// The configured hard cap, `None` when reactive.
    pub fn configured_rate(&self) -> Option<f64> {
        self.lock().configured
    }

    /// "Too many requests" answers this endpoint gave.
    pub fn rate_limited_count(&self) -> u64 {
        self.lock().rate_limited
    }

    /// Waits for this caller's turn: one slot for a single request; a batch of n is spaced n - 1
    /// empty slots from its neighbours on each side. Returns how long it waited, and logs it (at
    /// debug, target `orbit_mcp::chain::pacing`) with the endpoint's label ([`endpoint_label`]),
    /// so the requests and the time spent waiting per endpoint can be counted.
    pub async fn acquire(&self, slots: usize) -> Duration {
        let wait = {
            let mut s = self.lock();
            let now = Instant::now();
            let mut start = now;
            if let Some(b) = s.blocked_until {
                if b > now {
                    start = b;
                } else {
                    s.blocked_until = None;
                }
            }
            if let Some(cap) = s.cap.filter(|c| *c > 0.0) {
                start = start.max(s.next_slot);
                let step = Duration::from_secs_f64(1.0 / cap);
                let n = u32::try_from(slots.max(1)).unwrap_or(u32::MAX);
                // A batch of n requests leaves n - 1 empty slots before it and after it, so no
                // one-second window, wherever it starts, holds more than the rate.
                start += step * (n - 1);
                s.next_slot = start + step * n;
            }
            start.saturating_duration_since(now)
        };
        tracing::debug!(
            endpoint = %self.label,
            requests = slots,
            waited_us = wait.as_micros() as u64,
            "rpc request paced"
        );
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        wait
    }

    /// How long a request that came now would wait for its slot.
    fn wait_ahead(&self) -> Duration {
        let s = self.lock();
        let now = Instant::now();
        let slot = if s.cap.is_some() { s.next_slot } else { now };
        let blocked = s.blocked_until.unwrap_or(now);
        slot.max(blocked).saturating_duration_since(now)
    }

    /// The endpoint said "too many requests": cap it (or halve its cap, down to a floor), and hold
    /// every caller until its `Retry-After` when it named one.
    pub fn on_rate_limited(&self, retry_after: Option<Duration>) {
        let mut s = self.lock();
        s.rate_limited += 1;
        if s.configured.is_some() || s.reactive {
            let ceiling = s.configured.unwrap_or(BUSY_MAX_REQUESTS_PER_SECOND);
            s.cap = Some((s.cap.unwrap_or(ceiling) / 2.0).max(ceiling * FLOOR_SHARE));
            s.last_limited = Some(Instant::now());
        }
        if let Some(d) = retry_after
            && let Some(until) = Instant::now().checked_add(d.min(MAX_SHARED_HOLD))
        {
            s.blocked_until = Some(s.blocked_until.map_or(until, |b| b.max(until)));
        }
    }

    /// The endpoint answered: step the cap back up towards its ceiling; an endpoint with no
    /// configured cap loses its cap once it is back at the ceiling and [`BUSY_HOLD`] has passed
    /// since its last "too many requests".
    pub fn on_answered(&self) {
        let mut s = self.lock();
        let Some(cap) = s.cap else {
            return;
        };
        let ceiling = s.configured.unwrap_or(BUSY_MAX_REQUESTS_PER_SECOND);
        if cap < ceiling {
            s.cap = Some((cap + ceiling * RECOVERY_SHARE).min(ceiling));
        } else if s.configured.is_none() && s.last_limited.is_none_or(|t| t.elapsed() >= BUSY_HOLD)
        {
            s.cap = None;
        }
    }
}

static BUCKETS: LazyLock<Mutex<HashMap<String, Arc<Bucket>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The shared pace for `url`, created the first time it is asked for: its `[rpc_pacing]` cap, or
/// none.
pub fn bucket(url: &str) -> Arc<Bucket> {
    let key = endpoint_key(url);
    let mut map = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key)
        .or_insert_with(|| {
            Arc::new(Bucket::labelled(
                default_rate(url),
                endpoint_label(url),
                !crate::chain::endpoint_is_local(url),
            ))
        })
        .clone()
}

/// Starts `url`'s pace fresh, so a test stand-in that was just given a port does not inherit the
/// caps or holds of an earlier stand-in on the same port, nor an `[rpc_pacing]` cap another test
/// loaded for that port (the loaded section is process-wide and stays until the next load).
#[cfg(test)]
pub(crate) fn forget(url: &str) {
    BUCKETS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        endpoint_key(url),
        Arc::new(Bucket::labelled(
            None,
            endpoint_label(url),
            !crate::chain::endpoint_is_local(url),
        )),
    );
}

/// Lets a test stand-in on loopback be capped after "too many requests", as a remote endpoint is.
#[cfg(test)]
pub(crate) fn make_reactive(url: &str) {
    bucket(url).lock().reactive = true;
}

/// Sets `url`'s hard cap: `Some(rate)` requests a second, or `None` for its `[rpc_pacing]` entry or
/// none (reactive).
pub fn set_max_requests_per_second(url: &str, rate: Option<f64>) {
    let rate = match rate {
        Some(r) if valid_rate(r) => Some(r),
        _ => default_rate(url),
    };
    bucket(url).set_configured(rate);
}

/// Applies `[rpc_pacing]` to every endpoint `settings` names, and keeps it for endpoints first used
/// later. Called on every load and reload.
pub fn apply_settings(settings: &crate::settings::Settings) {
    *CONFIGURED.write().unwrap_or_else(|e| e.into_inner()) = settings.rpc_pacing.clone();
    let urls = settings
        .rpc_urls
        .values()
        .flat_map(|e| e.list())
        .chain(settings.dev_rpc_urls.values().cloned());
    for url in urls {
        set_max_requests_per_second(&url, configured_rate(&url, &settings.rpc_pacing));
    }
}

/// JSON-RPC error codes that mean "slow down": EIP-1474's -32005 "limit exceeded", and -32007,
/// which `mainnet.base.org` sends with "25/second request limit reached". No contract can choose a
/// JSON-RPC error code, so a code is trusted on any method.
pub const RATE_LIMIT_CODES: [i64; 2] = [-32005, -32007];

/// The code `base.drpc.org` sends with "You reached Public endpoint rate limit".
const DRPC_RATE_LIMIT_CODE: i64 = 15;

/// Whole provider phrases for "slow down", trusted only on methods whose error cannot carry a
/// contract's revert reason.
const RATE_LIMIT_PHRASES: [&str; 3] = [
    "rate limit exceeded",
    "too many requests",
    "request limit reached",
];

/// Methods whose error text a contract can never write.
const NO_REVERT_TEXT: [&str; 5] = [
    "eth_chainId",
    "eth_blockNumber",
    "eth_getBlockByNumber",
    "eth_getCode",
    "eth_getTransactionReceipt",
];

/// Whether a JSON-RPC error answering `method` is a "slow down". An error with `data` (where a
/// revert reason travels) never is; a known code is; message words count only on methods a
/// contract cannot answer, with a server-error code (-32000..=-32099).
pub fn is_rate_limit_error(method: &str, code: i64, message: &str, has_data: bool) -> bool {
    if has_data {
        return false;
    }
    if RATE_LIMIT_CODES.contains(&code) {
        return true;
    }
    if !NO_REVERT_TEXT.contains(&method) {
        return false;
    }
    let message = message.to_ascii_lowercase();
    if code == DRPC_RATE_LIMIT_CODE && message.contains("rate limit") {
        return true;
    }
    if !(-32099..=-32000).contains(&code) {
        return false;
    }
    RATE_LIMIT_PHRASES.iter().any(|p| message.contains(p))
}

/// Whether every request in `req` may be asked again: read-only families, nothing that sends,
/// signs or submits.
pub fn retryable(req: &RequestPacket) -> bool {
    req.method_names().all(|m| {
        let lower = m.to_ascii_lowercase();
        (lower.starts_with("eth_") || lower.starts_with("net_") || lower.starts_with("web3_"))
            && !["send", "sign", "submit"].iter().any(|w| lower.contains(w))
    })
}

/// How long a read waits before its one further try after a transient failure.
pub const TRANSIENT_RETRY_DELAY: Duration = if cfg!(test) {
    Duration::from_millis(5)
} else {
    Duration::from_millis(500)
};

/// Whether a failed answer is one that usually passes when asked again: the endpoint answered
/// HTTP 5xx, or the request timed out, could not connect, or lost its connection. An answer the
/// endpoint gave (a JSON-RPC error, a revert, 4xx) never is.
pub fn is_transient(res: &TransportResult<ResponsePacket>) -> bool {
    match res {
        Ok(_) => false,
        Err(alloy::transports::RpcError::Transport(TransportErrorKind::HttpError(h))) => {
            (500..=599).contains(&h.status)
        }
        Err(alloy::transports::RpcError::Transport(TransportErrorKind::Custom(inner))) => {
            let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(inner.as_ref());
            while let Some(e) = cause {
                if let Some(r) = e.downcast_ref::<alloy::transports::http::reqwest::Error>()
                    && (r.is_timeout() || r.is_connect())
                {
                    return true;
                }
                if let Some(io) = e.downcast_ref::<std::io::Error>() {
                    use std::io::ErrorKind::*;
                    if matches!(
                        io.kind(),
                        TimedOut
                            | ConnectionReset
                            | ConnectionAborted
                            | ConnectionRefused
                            | BrokenPipe
                            | UnexpectedEof
                    ) {
                        return true;
                    }
                }
                cause = e.source();
            }
            false
        }
        Err(_) => false,
    }
}

/// Whether an answer says "too many requests".
fn says_rate_limited(req: &RequestPacket, res: &TransportResult<ResponsePacket>) -> bool {
    match res {
        Ok(packet) => {
            let methods: HashMap<String, &str> = req
                .requests()
                .iter()
                .map(|r| (r.id().to_string(), r.method()))
                .collect();
            packet.responses().iter().any(|r| match &r.payload {
                ResponsePayload::Failure(e) => {
                    let method = methods.get(&r.id.to_string()).copied().unwrap_or("");
                    is_rate_limit_error(method, e.code, &e.message, e.data.is_some())
                }
                ResponsePayload::Success(_) => false,
            })
        }
        Err(alloy::transports::RpcError::Transport(TransportErrorKind::HttpError(h))) => {
            h.status == 429
        }
        Err(e) => crate::chain::hedge::cannot_answer_error(e).is_some_and(|c| {
            c.refusals
                .iter()
                .any(|(_, _, why)| refusal_is_rate_limit(&c.method, why))
        }),
    }
}

/// Whether one failover refusal (makinax renders it "JSON-RPC <code>: <message>") is a "slow
/// down", by the same rule as a direct answer ([`is_rate_limit_error`]): the code, or the provider
/// phrases only on methods a contract cannot answer. A refusal not in that form never is.
fn refusal_is_rate_limit(method: &str, why: &str) -> bool {
    let Some(rest) = why.trim().strip_prefix("JSON-RPC ") else {
        return false;
    };
    let Some((code, message)) = rest.split_once(':') else {
        return false;
    };
    let Ok(code) = code.trim().parse::<i64>() else {
        return false;
    };
    // The refusal does not carry the error's `data`; the phrase rule only applies to methods
    // whose errors cannot carry a revert reason in the first place.
    is_rate_limit_error(method, code, message.trim(), false)
}

/// A small, unseeded-enough jitter source (no `rand` in the read-only build).
fn jitter_unit() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let mut x = SEQ.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed) ^ nanos;
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// The wait before try `attempt + 1` when the endpoint named none: doubling from
/// [`BACKOFF_BASE`], capped, with jitter over its upper half.
pub fn backoff(attempt: u32) -> Duration {
    let full = BACKOFF_BASE
        .saturating_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
        .min(BACKOFF_CAP);
    full.mul_f64(0.5 + 0.5 * jitter_unit())
}

/// How one transport waits and asks again.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Policy {
    /// Wait for the endpoint's shared slot before each try.
    pace: bool,
    max_retries: u32,
    /// The most all waits of one request add up to.
    budget: Duration,
    /// The most one wait lasts, whatever the endpoint asks.
    max_wait: Duration,
}

/// Every ordinary transport.
const SHARED: Policy = Policy {
    pace: true,
    max_retries: MAX_RETRIES,
    budget: RETRY_BUDGET,
    max_wait: RETRY_BUDGET,
};

/// Further tries of a read on the emergency path after a "too many requests".
pub const PRIORITY_MAX_RETRIES: u32 = 2;
/// The most the emergency path waits in total for "too many requests".
pub const PRIORITY_RETRY_BUDGET: Duration = Duration::from_secs(1);

/// The emergency path ([`PacedHttp::priority`]): never waits for the shared pace, and asks again
/// only briefly.
const PRIORITY: Policy = Policy {
    pace: false,
    max_retries: PRIORITY_MAX_RETRIES,
    budget: PRIORITY_RETRY_BUDGET,
    max_wait: Duration::from_millis(500),
};

/// Sends `req` through `attempt` at the pace of `buckets` (when `policy` paces), and asks again
/// after a "too many requests" while that is safe and within the budget, or once after a transient
/// failure ([`is_transient`]) when that is safe. The last answer is returned unchanged.
async fn paced<F, Fut>(
    buckets: &[Arc<Bucket>],
    policy: Policy,
    req: RequestPacket,
    mut attempt: F,
) -> TransportResult<ResponsePacket>
where
    F: FnMut(RequestPacket) -> Fut,
    Fut: std::future::Future<Output = (TransportResult<ResponsePacket>, Option<Duration>)>,
{
    let slots = req.len().max(1);
    let may_retry = retryable(&req);
    let mut tries = 0u32;
    let mut waited = Duration::ZERO;
    let mut transient_retried = false;
    loop {
        if policy.pace {
            for b in buckets {
                b.acquire(slots).await;
            }
        }
        let (res, retry_after) = attempt(req.clone()).await;
        if !says_rate_limited(&req, &res) {
            if may_retry && !transient_retried && is_transient(&res) {
                transient_retried = true;
                tracing::debug!(
                    "an RPC read failed in a way that usually passes; asking once more"
                );
                tokio::time::sleep(TRANSIENT_RETRY_DELAY.min(policy.max_wait)).await;
                continue;
            }
            for b in buckets {
                b.on_answered();
            }
            return res;
        }
        for b in buckets {
            b.on_rate_limited(retry_after);
        }
        if !may_retry || tries >= policy.max_retries {
            return res;
        }
        let wait = retry_after
            .unwrap_or_else(|| backoff(tries))
            .min(policy.max_wait);
        // A wait that uses up the budget (a Retry-After at or past it, clamped) is not worth
        // taking: the caller gets the endpoint's answer now.
        if waited + wait >= policy.budget {
            return res;
        }
        tracing::debug!(
            try_number = tries + 1,
            wait_ms = wait.as_millis() as u64,
            "an RPC endpoint asked Orbit to slow down; asking again"
        );
        waited += wait;
        tries += 1;
        tokio::time::sleep(wait).await;
    }
}

/// The `Retry-After` an endpoint sent, in seconds, at most [`RETRY_BUDGET`] (the HTTP-date form is
/// not used by JSON-RPC endpoints and is ignored).
pub fn retry_after_header(
    headers: &alloy::transports::http::reqwest::header::HeaderMap,
) -> Option<Duration> {
    let v = headers
        .get(alloy::transports::http::reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    let secs: f64 = v.parse().ok()?;
    // An untrusted header: a negative or NaN value is ignored, and a huge or infinite one is
    // clamped to the budget before it becomes a Duration, so it is never a panic or a long sleep.
    if secs.is_nan() || secs < 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(secs.min(RETRY_BUDGET.as_secs_f64())).ok()
}

/// A JSON-RPC-over-HTTP transport for one endpoint, at that endpoint's shared pace. It sends
/// exactly what alloy's own HTTP transport sends and maps answers the same way; unlike it, it sees
/// `Retry-After`.
#[derive(Clone)]
pub struct PacedHttp {
    client: alloy::transports::http::reqwest::Client,
    url: url::Url,
    bucket: Arc<Bucket>,
    policy: Policy,
}

impl std::fmt::Debug for PacedHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PacedHttp")
            .field("endpoint", &crate::redact::url(self.url.as_str()))
            .finish()
    }
}

impl PacedHttp {
    pub fn new(client: alloy::transports::http::reqwest::Client, url: url::Url) -> Self {
        let bucket = bucket(url.as_str());
        Self {
            client,
            url,
            bucket,
            policy: SHARED,
        }
    }

    /// The emergency path (the watchdog's pause): never waits for the endpoint's shared pace, so
    /// a busy endpoint cannot hold a pause back. A read answered "too many requests" is asked
    /// again at most [`PRIORITY_MAX_RETRIES`] times within [`PRIORITY_RETRY_BUDGET`]; a send never
    /// is. Its answers still tell the shared pace when the endpoint is busy.
    pub fn priority(client: alloy::transports::http::reqwest::Client, url: url::Url) -> Self {
        Self {
            policy: PRIORITY,
            ..Self::new(client, url)
        }
    }

    async fn post_once(
        client: alloy::transports::http::reqwest::Client,
        url: url::Url,
        req: RequestPacket,
    ) -> (TransportResult<ResponsePacket>, Option<Duration>) {
        let sent = client
            .post(url)
            .json(&req)
            .headers(req.headers())
            .send()
            .await;
        let resp = match sent {
            Ok(r) => r,
            Err(e) => return (Err(TransportErrorKind::custom(e)), None),
        };
        let status = resp.status();
        let wait = retry_after_header(resp.headers());
        let body = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => return (Err(TransportErrorKind::custom(e)), wait),
        };
        if !status.is_success() {
            return (
                Err(TransportErrorKind::http_error(
                    status.as_u16(),
                    String::from_utf8_lossy(&body).into_owned(),
                )),
                wait,
            );
        }
        (
            serde_json::from_slice(&body)
                .map_err(|err| TransportError::deser_err(err, String::from_utf8_lossy(&body))),
            wait,
        )
    }
}

/// Said when a test build (acceptance-fixtures) would send a transaction to a non-loopback RPC.
pub const FIXTURES_SEND_REFUSED: &str = "test build (acceptance-fixtures): a transaction is sent only \
     to a loopback RPC, so nothing was sent";

/// Whether this build refuses `req` before sending it to `urls`: only a test build
/// (acceptance-fixtures), only a packet that sends a transaction (`eth_sendRawTransaction`,
/// `eth_sendTransaction`), and only when an endpoint is not loopback. Reads always go. A normal
/// build refuses nothing here.
pub fn fixtures_refuses_send<'a>(
    urls: impl IntoIterator<Item = &'a str>,
    req: &RequestPacket,
) -> bool {
    if !cfg!(feature = "acceptance-fixtures") {
        return false;
    }
    let sends = |m: &str| m == "eth_sendRawTransaction" || m == "eth_sendTransaction";
    let sending = match req {
        RequestPacket::Single(r) => sends(r.method()),
        RequestPacket::Batch(rs) => rs.iter().any(|r| sends(r.method())),
    };
    sending
        && urls
            .into_iter()
            .any(|u| !crate::onboard::rpc_choice::is_loopback_rpc(u))
}

/// For a library that takes the URL and sends transactions on its own client (makinax's
/// Executor): whether this build refuses to hand it `url`. Only a test build (acceptance-fixtures),
/// only a non-loopback URL.
pub fn fixtures_refuses_send_to(url: &str) -> bool {
    cfg!(feature = "acceptance-fixtures") && !crate::onboard::rpc_choice::is_loopback_rpc(url)
}

impl Service<RequestPacket> for PacedHttp {
    type Response = ResponsePacket;
    type Error = TransportError;
    type Future = TransportFut<'static>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: RequestPacket) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            if fixtures_refuses_send([this.url.as_str()], &req) {
                return Err(TransportErrorKind::custom_str(FIXTURES_SEND_REFUSED));
            }
            let buckets = [this.bucket.clone()];
            paced(&buckets, this.policy, req, |r| {
                Self::post_once(this.client.clone(), this.url.clone(), r)
            })
            .await
        })
    }
}

/// An existing transport (a failover set) put at the pace of every endpoint it reaches: a hedged
/// read asks all of them at once, so it takes a slot from each.
#[derive(Clone)]
pub struct Paced {
    inner: BoxTransport,
    buckets: Arc<[Arc<Bucket>]>,
    urls: Arc<[String]>,
}

impl std::fmt::Debug for Paced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Paced")
            .field("endpoints", &self.buckets.len())
            .finish()
    }
}

impl Paced {
    pub fn new(inner: BoxTransport, urls: &[String]) -> Self {
        Self {
            inner,
            buckets: urls.iter().map(|u| bucket(u)).collect(),
            urls: urls.iter().cloned().collect(),
        }
    }
}

impl Service<RequestPacket> for Paced {
    type Response = ResponsePacket;
    type Error = TransportError;
    type Future = TransportFut<'static>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: RequestPacket) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            if fixtures_refuses_send(this.urls.iter().map(String::as_str), &req) {
                return Err(TransportErrorKind::custom_str(FIXTURES_SEND_REFUSED));
            }
            paced(&this.buckets, SHARED, req, |r| {
                let mut inner = this.inner.clone();
                async move { (inner.call(r).await, None) }
            })
            .await
        })
    }
}

/// An RPC client for one endpoint at its shared pace, as `connect_http` would build it (a default
/// HTTP client, local-or-not guessed from the URL).
pub fn client(url: url::Url) -> alloy::rpc::client::RpcClient {
    let local = alloy::transports::utils::guess_local_url(url.as_str());
    alloy::rpc::client::RpcClient::new(
        PacedHttp::new(alloy::transports::http::reqwest::Client::new(), url),
        local,
    )
}

/// An RPC client for one endpoint at its shared pace, with Orbit's process-wide 30 s request
/// deadline ([`crate::chain::provider::http_client`]).
pub fn timed_client(url: url::Url) -> alloy::rpc::client::RpcClient {
    let http = crate::chain::provider::http_client().unwrap_or_default();
    alloy::rpc::client::RpcClient::new(PacedHttp::new(http, url), false)
}

/// `provider` (built by makinax from `urls`) with the same failover and receipt cadence, at the
/// shared pace of every endpoint in `urls`. A single endpoint gets [`PacedHttp`] over the same
/// timed HTTP client (so `Retry-After` is seen); a failover set keeps makinax's own transport,
/// wrapped in [`Paced`].
pub fn pace_provider(
    provider: &crate::chain::RootProvider,
    urls: &[String],
) -> crate::chain::RootProvider {
    use alloy::providers::{Provider as _, ProviderBuilder};
    let poll = provider.client().poll_interval();
    let client = match urls {
        [one] => match one.parse::<url::Url>() {
            Ok(u) => {
                let http = crate::chain::provider::http_client().unwrap_or_default();
                alloy::rpc::client::RpcClient::new(PacedHttp::new(http, u), false)
            }
            Err(_) => alloy::rpc::client::RpcClient::new(
                Paced::new(provider.client().transport().clone(), urls),
                false,
            ),
        },
        _ => alloy::rpc::client::RpcClient::new(
            Paced::new(provider.client().transport().clone(), urls),
            false,
        ),
    }
    .with_poll_interval(poll);
    ProviderBuilder::new().connect_client(client).erased()
}

/// As [`pace_provider`], but a plain read of a list asks one connection first ([`one_first`]).
pub fn one_first_provider(
    provider: &crate::chain::RootProvider,
    urls: &[String],
) -> crate::chain::RootProvider {
    use alloy::providers::{Provider as _, ProviderBuilder};
    let paced = pace_provider(provider, urls);
    let parsed: Result<Vec<url::Url>, _> = urls.iter().map(|u| u.parse()).collect();
    let (Ok(parsed), true) = (parsed, urls.len() > 1) else {
        return paced;
    };
    let all = Paced::new(provider.client().transport().clone(), urls);
    let client = alloy::rpc::client::RpcClient::new(one_first::OneFirst::new(all, &parsed), false)
        .with_poll_interval(provider.client().poll_interval());
    ProviderBuilder::new().connect_client(client).erased()
}

#[path = "one_first.rs"]
mod one_first;

/// For a plain JSON-RPC POST made outside alloy: waits for `url`'s slot.
pub async fn wait_turn(url: &str) {
    let _ = bucket(url).acquire(1).await;
}

/// For a plain JSON-RPC POST made outside alloy: the endpoint said "too many requests".
pub fn note_rate_limited(url: &str, retry_after: Option<Duration>) {
    bucket(url).on_rate_limited(retry_after);
}

/// For a plain JSON-RPC POST made outside alloy: the endpoint answered.
pub fn note_answered(url: &str) {
    bucket(url).on_answered();
}

#[cfg(test)]
#[path = "pacing_tests.rs"]
mod tests;
