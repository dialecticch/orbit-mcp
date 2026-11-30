//! How Orbit asks one of its built-in reference connections for something, so that
//! a busy public endpoint is a reason to wait or ask the next one, never to refuse.
//!
//! - Every request is a plain JSON-RPC POST, so an HTTP 429 and its
//!   `Retry-After` are seen (alloy's transport hides both).
//! - A 429, or a JSON-RPC "limit exceeded" answer, waits for `Retry-After`
//!   (or the configured `[fork] retry_backoff_ms`) and asks again,
//!   at most `[fork] retries` times, and never past this endpoint's budget
//!   ([`super::reference_rpc::REFERENCE_READ_TIMEOUT_S`]). Past that, the
//!   endpoint is UNAVAILABLE for this check and the caller moves on.
//! - An endpoint that asked us to wait is asked last until that time passes.
//! - Many contract reads go out as ONE Multicall3 `aggregate3` call at the
//!   facts block, so one action costs a handful of requests, not dozens.
//!
//! Nothing here decides what agrees with what; `reference_rpc` does.

use alloy::{
    primitives::{Address, B256, Bytes, address},
    sol,
    sol_types::SolCall as _,
};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// The canonical Multicall3 deployment (same address on every EVM chain it
/// is deployed on). Where it has no code, the reads go out one by one.
pub const MULTICALL3: Address = address!("cA11bde05977b3631167028862bE2a173976CA11");

sol! {
    interface IMulticall3 {
        struct Call3 {
            address target;
            bool allowFailure;
            bytes callData;
        }
        struct Result3 {
            bool success;
            bytes returnData;
        }
        function aggregate3(Call3[] calldata calls) external payable returns (Result3[] memory returnData);
        function getEthBalance(address addr) external view returns (uint256 balance);
    }
}

/// JSON-RPC error codes public endpoints use for "slow down": EIP-1474's
/// -32005 "limit exceeded", and -32007, which `mainnet.base.org` sends with
/// "25/second request limit reached". No contract can choose a JSON-RPC error
/// code, so a code is safe to trust on any method.
const RATE_LIMIT_CODES: [i64; 2] = [-32005, -32007];

/// The code `base.drpc.org` sends with "You reached Public endpoint rate
/// limit". See [`is_rate_limit`] for where it counts.
const DRPC_RATE_LIMIT_CODE: i64 = 15;

/// Whole provider phrases for "slow down", trusted ONLY on methods whose
/// error cannot carry a contract's revert reason (never `eth_call`).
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

/// Whether a JSON-RPC error answering `method` is a "slow down". An error with
/// `data` (where a revert reason travels) never is; a known code is; message
/// words count only on methods a contract cannot answer, with a server-error
/// code (-32000..=-32099).
fn is_rate_limit(method: &str, e: &serde_json::Value) -> bool {
    if e.get("data").is_some_and(|d| !d.is_null()) {
        return false;
    }
    let Some(code) = e.get("code").and_then(serde_json::Value::as_i64) else {
        return false;
    };
    if RATE_LIMIT_CODES.contains(&code) {
        return true;
    }
    if !NO_REVERT_TEXT.contains(&method) {
        return false;
    }
    let message = e
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    // base.drpc.org's free endpoint answers code 15 "You reached Public endpoint
    // rate limit"; trusted, like the phrases, only on methods a contract cannot
    // answer (with HTTP 429 it is busy anyway).
    if code == DRPC_RATE_LIMIT_CODE && message.contains("rate limit") {
        return true;
    }
    if !(-32099..=-32000).contains(&code) {
        return false;
    }
    RATE_LIMIT_PHRASES.iter().any(|p| message.contains(p))
}

/// Whether a JSON-RPC error says the call itself reverted: the EIP-1474 / geth
/// code 3 ("execution reverted", with data), or the node's own "revert" words
/// (geth and its forks send -32000 "execution reverted" when there is no revert
/// data). Anything else (a pruned block, a block the node does not have, an
/// unsupported method) is not a revert.
pub fn is_revert(e: &serde_json::Value) -> bool {
    if e.get("code").and_then(serde_json::Value::as_i64) == Some(3) {
        return true;
    }
    e.get("message")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|m| m.to_ascii_lowercase().contains("revert"))
}

/// How hard to try one endpoint, from the knobs `[fork]` already has.
#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    /// Further tries after a "slow down" answer (`[fork] retries`).
    pub retries: u32,
    /// The wait when the endpoint names none (`[fork] retry_backoff_ms`).
    pub backoff: Duration,
    /// This endpoint's whole budget for one check.
    pub budget: Duration,
}

impl Tuning {
    pub fn from_fork(fork: &crate::settings::ForkConfig) -> Self {
        Self {
            retries: fork.retries,
            backoff: Duration::from_millis(fork.retry_backoff_ms),
            budget: Duration::from_secs(super::reference_rpc::REFERENCE_READ_TIMEOUT_S),
        }
    }
}

impl Default for Tuning {
    fn default() -> Self {
        Self::from_fork(&crate::settings::ForkConfig::default())
    }
}

/// One answer from a reference endpoint.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Answer(serde_json::Value),
    /// The endpoint answered with a JSON-RPC error that is neither "slow
    /// down" nor a revert (an unsupported call, a pruned block, a block it
    /// does not have).
    Refused(String),
    /// The endpoint answered that the call itself reverts (JSON-RPC code 3, or the
    /// node's own "revert" words): the chain's answer, not a failure of the endpoint.
    Reverted(String),
    /// No answer this time: busy past its budget, timed out, unreachable,
    /// or an HTTP error status. The only network-level failure.
    Unavailable(String),
    /// It answered, but not with anything readable.
    Unreadable(String),
}

static COOLING: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

fn cool(url: &str, until: Instant) {
    let mut map = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    map.get_or_insert_with(HashMap::new)
        .insert(url.to_string(), until);
}

/// Whether `url` asked us to wait and that time has not passed.
pub fn cooling(url: &str) -> bool {
    let map = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref()
        .and_then(|m| m.get(url))
        .is_some_and(|until| *until > Instant::now())
}

/// `urls` in the same order, except that endpoints still asking us to wait go
/// last. Nothing is dropped: a cooling endpoint is still asked when every
/// other one has failed.
pub fn rotate(urls: Vec<String>) -> Vec<String> {
    let (cool, ready): (Vec<String>, Vec<String>) = urls.into_iter().partition(|u| cooling(u));
    ready.into_iter().chain(cool).collect()
}

fn http() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(
                    super::reference_rpc::REFERENCE_READ_TIMEOUT_S,
                ))
                .build()
                .unwrap_or_default()
        })
        .clone()
}

/// The `Retry-After` an endpoint sent, in whole seconds (the HTTP-date form
/// is not used by JSON-RPC endpoints and is ignored).
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// The network-level failures that make a reference "could not be asked":
/// a timeout, a refused, reset or aborted connection, or a host name that
/// does not resolve. A TLS failure, or anything else, is not one.
fn network_failure(e: &reqwest::Error) -> Option<&'static str> {
    if e.is_timeout() {
        return Some("it did not answer in time");
    }
    let mut chain = String::new();
    let mut source: Option<&dyn std::error::Error> = Some(e);
    let mut io_kind = None;
    while let Some(err) = source {
        chain.push_str(&err.to_string().to_ascii_lowercase());
        chain.push(' ');
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            io_kind.get_or_insert(io.kind());
        }
        source = err.source();
    }
    if chain.contains("tls") || chain.contains("certificate") || chain.contains("handshake") {
        return None;
    }
    use std::io::ErrorKind as K;
    match io_kind {
        Some(K::ConnectionRefused | K::ConnectionReset | K::ConnectionAborted | K::TimedOut) => {
            Some("it could not be reached")
        }
        _ if chain.contains("dns error") || chain.contains("failed to lookup address") => {
            Some("it could not be reached")
        }
        _ if e.is_connect() && chain.contains("connection refused") => {
            Some("it could not be reached")
        }
        _ => None,
    }
}

/// One reference endpoint, asked within one budget.
pub struct RefClient {
    url: String,
    tuning: Tuning,
    deadline: Instant,
}

impl RefClient {
    pub fn new(url: &str, tuning: Tuning) -> Self {
        Self {
            url: url.to_string(),
            tuning,
            deadline: Instant::now() + tuning.budget,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// What is left of this endpoint's budget.
    pub fn time_left(&self) -> Duration {
        self.remaining()
    }

    fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Ask once; on "slow down", wait as told (or the configured backoff) and
    /// ask again, within the retries and this endpoint's budget.
    pub async fn request(&self, method: &str, params: serde_json::Value) -> Reply {
        let body =
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut tries = 0u32;
        // Out of time after a "slow down" is still a busy endpoint.
        let out_of_time = |tries: u32| {
            Reply::Unavailable(
                if tries > 0 {
                    BUSY
                } else {
                    "it did not answer in time"
                }
                .into(),
            )
        };
        loop {
            let remaining = self.remaining();
            if remaining.is_zero() {
                return out_of_time(tries);
            }
            let sent = tokio::time::timeout(remaining, async {
                let resp = http().post(&self.url).json(&body).send().await?;
                let status = resp.status();
                let wait = provider_wait(resp.headers());
                let text = resp.text().await?;
                Ok::<_, reqwest::Error>((status, wait, text))
            })
            .await;
            let (status, wait, text) = match sent {
                Err(_) => return out_of_time(tries),
                Ok(Err(e)) => {
                    return match network_failure(&e) {
                        Some(why) => Reply::Unavailable(why.into()),
                        None => Reply::Unreadable("its answer could not be read".into()),
                    };
                }
                Ok(Ok(r)) => r,
            };
            let parsed: Option<serde_json::Value> = serde_json::from_str(&text).ok();
            let rpc_error = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .filter(|e| !e.is_null());
            let http_busy = status == reqwest::StatusCode::TOO_MANY_REQUESTS;
            let limited = http_busy || rpc_error.is_some_and(|e| is_rate_limit(method, e));
            if limited {
                // Never past this endpoint's budget, whatever the header says.
                let remaining = self.remaining();
                let wait = wait.unwrap_or(self.tuning.backoff).min(self.tuning.budget);
                tries += 1;
                let give_up = tries > self.tuning.retries || wait >= remaining;
                if let Some(until) = Instant::now().checked_add(wait) {
                    cool(&self.url, until);
                }
                if give_up {
                    tracing::debug!(url = %crate::redact::url(&self.url), "reference endpoint busy; trying the next one");
                    return Reply::Unavailable(BUSY.into());
                }
                tokio::time::sleep(wait).await;
                continue;
            }
            if !status.is_success() {
                // Any other status is an answer, not an outage.
                return Reply::Unreadable(format!("it answered HTTP {}", status.as_u16()));
            }
            let Some(v) = parsed.as_ref() else {
                return Reply::Unreadable("its answer could not be read".into());
            };
            if let Some(e) = rpc_error {
                let message = e
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("refused")
                    .to_string();
                return if is_revert(e) {
                    Reply::Reverted(message)
                } else {
                    Reply::Refused(message)
                };
            }
            return match v.get("result") {
                Some(r) => Reply::Answer(r.clone()),
                None => Reply::Unreadable("its answer could not be read".into()),
            };
        }
    }

    /// The endpoint's head.
    pub async fn head(&self) -> Result<u64, Fail> {
        match self.request("eth_blockNumber", serde_json::json!([])).await {
            Reply::Answer(v) => v
                .as_str()
                .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .ok_or_else(|| Fail::Faulty("its head could not be read".into())),
            Reply::Refused(why) | Reply::Reverted(why) | Reply::Unreadable(why) => {
                Err(Fail::Faulty(why))
            }
            Reply::Unavailable(why) => Err(Fail::Network(why)),
        }
    }

    /// The endpoint's newest block, as (number, hash), in one request.
    pub async fn latest(&self) -> Result<(u64, B256), Fail> {
        match self
            .request("eth_getBlockByNumber", serde_json::json!(["latest", false]))
            .await
        {
            Reply::Answer(v) => {
                let number = v
                    .get("number")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
                let hash = v
                    .get("hash")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.parse().ok());
                number
                    .zip(hash)
                    .ok_or_else(|| Fail::Faulty("its newest block could not be read".into()))
            }
            Reply::Refused(why) | Reply::Reverted(why) | Reply::Unreadable(why) => {
                Err(Fail::Faulty(why))
            }
            Reply::Unavailable(why) => Err(Fail::Network(why)),
        }
    }

    /// The hash of block `h`. A reference that answers without the block
    /// is `Fail::Faulty`, never an outage.
    pub async fn block_hash(&self, h: u64) -> Result<B256, Fail> {
        match self
            .request(
                "eth_getBlockByNumber",
                serde_json::json!([format!("{h:#x}"), false]),
            )
            .await
        {
            // Only the block asked for counts; a header for another number is no answer.
            Reply::Answer(v)
                if v.get("number").and_then(serde_json::Value::as_str)
                    == Some(format!("{h:#x}").as_str()) =>
            {
                v.get("hash")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| Fail::Faulty("it did not return the block".into()))
            }
            Reply::Answer(_) => Err(Fail::Faulty("it did not return the block".into())),
            Reply::Refused(why) | Reply::Reverted(why) | Reply::Unreadable(why) => {
                Err(Fail::Faulty(why))
            }
            Reply::Unavailable(why) => Err(Fail::Network(why)),
        }
    }

    /// `eth_call` at block `h`. `Ok(None)`: the endpoint answered that the
    /// call fails (a revert or an unsupported read).
    pub async fn call(
        &self,
        from: Option<Address>,
        to: Address,
        data: &[u8],
        h: u64,
    ) -> Result<Option<Bytes>, Fail> {
        let input = format!("0x{}", alloy::hex::encode(data));
        let mut tx = serde_json::json!({"to": format!("{to:?}"), "input": input, "data": input});
        if let Some(from) = from {
            tx["from"] = serde_json::json!(format!("{from:?}"));
        }
        match self
            .request("eth_call", serde_json::json!([tx, format!("{h:#x}")]))
            .await
        {
            Reply::Answer(v) => v
                .as_str()
                .and_then(|s| alloy::hex::decode(s.trim_start_matches("0x")).ok())
                .map(|b| Some(Bytes::from(b)))
                .ok_or_else(|| Fail::Faulty("its answer could not be read".into())),
            // Only a revert is the endpoint's "this call fails"; any other error (a pruned
            // block, a block it does not have, an unsupported call) is a failure to answer.
            Reply::Reverted(_) => Ok(None),
            Reply::Refused(why) | Reply::Unreadable(why) => Err(Fail::Faulty(why)),
            Reply::Unavailable(why) => Err(Fail::Network(why)),
        }
    }

    /// A transaction's receipt as (block number, block hash, success).
    /// `None`: no receipt here (not seen yet, or this endpoint does not serve
    /// receipts), which is never a conflict.
    pub async fn receipt(&self, hash: B256) -> Option<(u64, B256, bool)> {
        let Reply::Answer(v) = self
            .request(
                "eth_getTransactionReceipt",
                serde_json::json!([format!("{hash:?}")]),
            )
            .await
        else {
            return None;
        };
        let hex = |k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        };
        Some((
            hex("blockNumber")?,
            v.get("blockHash")?.as_str()?.parse().ok()?,
            hex("status")? == 1,
        ))
    }

    /// `eth_getCode` at block `h`.
    pub async fn code_at(&self, who: Address, h: u64) -> Result<Bytes, Fail> {
        match self
            .request(
                "eth_getCode",
                serde_json::json!([format!("{who:?}"), format!("{h:#x}")]),
            )
            .await
        {
            Reply::Answer(v) => v
                .as_str()
                .and_then(|s| alloy::hex::decode(s.trim_start_matches("0x")).ok())
                .map(Bytes::from)
                .ok_or_else(|| Fail::Faulty("its answer could not be read".into())),
            Reply::Refused(why) | Reply::Reverted(why) | Reply::Unreadable(why) => {
                Err(Fail::Faulty(why))
            }
            Reply::Unavailable(why) => Err(Fail::Network(why)),
        }
    }

    /// Several plain reads at block `h` in ONE request (Multicall3), one
    /// answer per read in order (`None` = that read failed). `Ok(None)` when
    /// Multicall3 has no code on this chain: the caller reads one by one.
    pub async fn batch(
        &self,
        calls: &[(Address, Vec<u8>)],
        h: u64,
    ) -> Result<Option<Vec<Option<Bytes>>>, Fail> {
        let data = batch_calldata(calls);
        match self.call(None, MULTICALL3, &data, h).await? {
            Some(ret) if ret.is_empty() => Ok(None),
            None => Ok(None),
            Some(ret) => batch_answers(&ret, calls.len())
                .map(Some)
                .ok_or_else(|| Fail::Faulty("its answer could not be read".into())),
        }
    }
}

/// The `Reply::Unavailable` / `Fail::Network` reason when an endpoint kept saying
/// "slow down" past its retries or budget.
pub const BUSY: &str = "it is busy";

/// Why a reference gave no usable answer. Either way the caller asks the
/// next reference; the kinds decide the FINAL answer once all were asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// It could not be asked: busy (HTTP 429 or a JSON-RPC rate-limit
    /// error) past its budget, timed out, a refused or reset connection, or
    /// a host name that does not resolve. Only this is an outage.
    Network(String),
    /// It answered, but not usably: another HTTP error status (5xx, 4xx), a
    /// TLS failure, a malformed answer, an error instead of a value, or no
    /// block. Never an outage.
    Faulty(String),
}

/// The `aggregate3` calldata for `calls`, every read allowed to fail on its
/// own (so one unpriced token does not hide the others).
pub fn batch_calldata(calls: &[(Address, Vec<u8>)]) -> Vec<u8> {
    IMulticall3::aggregate3Call {
        calls: calls
            .iter()
            .map(|(target, data)| IMulticall3::Call3 {
                target: *target,
                allowFailure: true,
                callData: data.clone().into(),
            })
            .collect(),
    }
    .abi_encode()
}

/// Decode an `aggregate3` answer into one result per read; `None` when it
/// does not decode or does not have exactly `n` entries.
pub fn batch_answers(ret: &[u8], n: usize) -> Option<Vec<Option<Bytes>>> {
    let out = IMulticall3::aggregate3Call::abi_decode_returns(ret).ok()?;
    (out.len() == n).then(|| {
        out.into_iter()
            .map(|r| r.success.then_some(r.returnData))
            .collect()
    })
}

/// The Multicall3 read of an address's native balance, as one batch entry.
pub fn eth_balance_read(who: Address) -> (Address, Vec<u8>) {
    (
        MULTICALL3,
        IMulticall3::getEthBalanceCall { addr: who }.abi_encode(),
    )
}

/// What one plain ask of a reference said, without waiting or asking again. The
/// live-simulation path uses it to pick where to fork from: a busy reference
/// there is a reason to move on at once, not to sleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// It answered with its head.
    Answers,
    /// It said "slow down" (HTTP 429, -32005, -32007 or its rate-limit
    /// words), with the wait it named, if it named one.
    Busy(Option<Duration>),
    /// No usable answer (unreachable, timed out, another error).
    Silent,
}

/// The wait a "slow down" answer names, in the provider's own words:
/// `Retry-After` in seconds; else the seconds left in its window
/// (`x-ratelimit-reset` / `ratelimit-reset`, when above zero); else the
/// window of its rate-limit policy header (`x-ratelimit-limit: 25, 25;w=1`
/// on `mainnet.base.org`, which sends `x-ratelimit-reset: 0`, or the standard
/// `ratelimit-policy`). `None` when it names none: Orbit adds no number.
pub fn provider_wait(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    retry_after(headers)
        .or_else(|| ratelimit_reset(headers))
        .or_else(|| ratelimit_window(headers))
}

fn ratelimit_reset(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    ["x-ratelimit-reset", "ratelimit-reset"]
        .iter()
        .filter_map(|name| {
            headers
                .get(*name)?
                .to_str()
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .find(|s| *s > 0)
        .map(Duration::from_secs)
}

fn ratelimit_window(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    ["x-ratelimit-limit", "ratelimit-policy"]
        .iter()
        .flat_map(|name| headers.get_all(*name).iter())
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split([',', ';']))
        .find_map(|part| part.trim().strip_prefix("w=")?.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Ask `url` for its head once. A "slow down" answer that names a wait keeps this
/// endpoint asked last (and, on the simulation path, not asked at all) until that
/// wait passes. No retry and no sleep here.
pub async fn probe_once(url: &str) -> Probe {
    let body =
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "eth_blockNumber", "params": []});
    let Ok(resp) = http().post(url).json(&body).send().await else {
        return Probe::Silent;
    };
    let status = resp.status();
    let wait = provider_wait(resp.headers());
    let Ok(text) = resp.text().await else {
        return Probe::Silent;
    };
    let parsed: Option<serde_json::Value> = serde_json::from_str(&text).ok();
    let rpc_error = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .filter(|e| !e.is_null());
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || rpc_error.is_some_and(|e| is_rate_limit("eth_blockNumber", e))
    {
        if let Some(until) = wait.and_then(|w| Instant::now().checked_add(w)) {
            cool(url, until);
        }
        return Probe::Busy(wait);
    }
    let head = parsed
        .as_ref()
        .and_then(|v| v.get("result"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
    if status.is_success() && rpc_error.is_none() && head.is_some() {
        Probe::Answers
    } else {
        Probe::Silent
    }
}

/// When `url` asked to be left alone until, if that time has not passed.
pub fn cooling_until(url: &str) -> Option<Instant> {
    let map = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref()
        .and_then(|m| m.get(url))
        .copied()
        .filter(|until| *until > Instant::now())
}

#[cfg(test)]
#[path = "reference_reads_tests.rs"]
mod tests;
