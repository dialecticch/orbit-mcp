//! A plain read of a list of connections asks one of them. The next is asked when the first refuses,
//! fails, doesn't have the block, has nothing there, or takes longer than [`SECOND_AFTER`]; the
//! first good answer counts.
//!
//! Every connection is still asked at once for what only one of them may know yet, and for whatever
//! isn't a plain read ([`asks_all`]). Code that compares connections builds a provider for each and
//! doesn't come through here, nor does the watchdog.

use super::*;
use futures::StreamExt as _;
use futures::stream::FuturesUnordered;

/// How long the first connection has before the next is asked too. Measured on 23 Dec 2026: the
/// built-in Base connections answer in about 30 to 130 ms.
pub(super) const SECOND_AFTER: Duration = Duration::from_millis(250);
/// How often the age of a connection's newest block is looked at while it is in use, and how long a
/// connection that is behind, or late [`LATE_IN_A_ROW`] times, goes second.
const LOOK_AGAIN: Duration = Duration::from_secs(60);
const LATE_IN_A_ROW: u32 = 3;
/// The oldest newest block of a connection that keeps up. It only decides who is asked first; safe
/// and final blocks have their own limit (`SETTLED_BLOCK_MAX_AGE_S`).
const NEWEST_MAX_AGE_S: u64 = 300;
/// Said when no connection has a recent safe or final block.
const NO_RECENT_SETTLED: &str =
    "no connection gave a recent settled block, so it couldn't be checked";

#[derive(Default)]
struct Standing {
    second_until: Option<Instant>,
    late: u32,
}

struct Endpoint {
    url: url::Url,
    bucket: Arc<Bucket>,
    standing: Mutex<Standing>,
    /// When its age was last looked at. Held while looking, so callers that start together look once.
    looked: tokio::sync::Mutex<Option<Instant>>,
}

impl Endpoint {
    fn standing(&self) -> std::sync::MutexGuard<'_, Standing> {
        self.standing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn goes_second(&self) -> bool {
        self.standing()
            .second_until
            .is_some_and(|until| until > Instant::now())
    }

    fn put_second(&self) {
        let mut s = self.standing();
        s.second_until = Some(Instant::now() + LOOK_AGAIN);
        s.late = 0;
    }

    fn was_late(&self) {
        let late = {
            let mut s = self.standing();
            s.late += 1;
            s.late
        };
        if late >= LATE_IN_A_ROW {
            self.put_second();
        }
    }
}

/// What one connection's answer is worth.
enum Got {
    Good(ResponsePacket),
    /// Nothing there: another connection may have something.
    Nothing(ResponsePacket),
    /// A block older than a connection that keeps up would give, and its timestamp.
    Old(u64, ResponsePacket),
    /// No answer.
    No(TransportResult<ResponsePacket>),
}

#[derive(Clone)]
pub(super) struct OneFirst {
    /// Every connection at once.
    all: Paced,
    client: alloy::transports::http::reqwest::Client,
    endpoints: Arc<[Arc<Endpoint>]>,
    /// Orbit's own free list: the connection with the shorter wait goes first. A list with one of
    /// the owner's own keeps its order.
    free: bool,
    /// Whether blocks have to be recent. Not on a list with a loopback connection: a local fork
    /// stands at an old block.
    ages: bool,
}

impl OneFirst {
    pub(super) fn new(all: Paced, urls: &[url::Url]) -> Self {
        let free = urls
            .iter()
            .all(|u| u.host_str().is_some_and(crate::redact::is_public_host));
        let ages = !urls
            .iter()
            .any(|u| crate::chain::endpoint_is_local(u.as_str()));
        Self::with(all, urls, free, ages)
    }

    pub(super) fn with(all: Paced, urls: &[url::Url], free: bool, ages: bool) -> Self {
        Self {
            all,
            client: crate::chain::provider::http_client().unwrap_or_default(),
            endpoints: urls
                .iter()
                .map(|url| {
                    Arc::new(Endpoint {
                        bucket: bucket(url.as_str()),
                        url: url.clone(),
                        standing: Mutex::default(),
                        looked: tokio::sync::Mutex::default(),
                    })
                })
                .collect(),
            free,
            ages,
        }
    }

    fn order(&self) -> Vec<Arc<Endpoint>> {
        let mut order: Vec<_> = self.endpoints.to_vec();
        order.sort_by_cached_key(|e| {
            let wait = if self.free {
                e.bucket.wait_ahead()
            } else {
                Duration::ZERO
            };
            (e.goes_second(), wait)
        });
        order
    }

    /// Looks at the age of `e`'s newest block when that is due, and waits for it no longer than
    /// [`SECOND_AFTER`]; a later answer still counts for the next read.
    async fn look(&self, e: &Arc<Endpoint>) {
        let mut looked = e.looked.lock().await;
        if looked.is_some_and(|at| at.elapsed() < LOOK_AGAIN) {
            return;
        }
        *looked = Some(Instant::now());
        let Ok(req) = alloy::rpc::json_rpc::Request::new(
            "eth_getBlockByNumber",
            alloy::rpc::json_rpc::Id::Number(0),
            ("latest", false),
        )
        .serialize() else {
            return;
        };
        let (this, e) = (self.clone(), e.clone());
        // An old block puts the connection second (`ask`).
        let read = tokio::spawn(async move {
            this.ask(&e, &RequestPacket::Single(req)).await;
        });
        let _ = tokio::time::timeout(SECOND_AFTER, read).await;
    }

    /// The order to ask in, with the first one's age looked at.
    async fn ready(&self) -> Vec<Arc<Endpoint>> {
        let mut order = self.order();
        if self.ages {
            for _ in 0..order.len() {
                let first = order[0].clone();
                self.look(&first).await;
                order = self.order();
                if Arc::ptr_eq(&order[0], &first) {
                    break;
                }
            }
        }
        order
    }

    async fn ask(&self, e: &Endpoint, req: &RequestPacket) -> (Got, Option<Duration>) {
        let (res, retry_after) =
            PacedHttp::post_once(self.client.clone(), e.url.clone(), req.clone()).await;
        if says_rate_limited(req, &res) {
            e.bucket.on_rate_limited(retry_after);
            return (Got::No(res), retry_after);
        }
        e.bucket.on_answered();
        let got = worth(req, res, self.ages);
        if matches!(got, Got::Old(..)) {
            e.put_second();
        }
        (got, retry_after)
    }

    async fn read(
        &self,
        req: RequestPacket,
    ) -> (TransportResult<ResponsePacket>, Option<Duration>) {
        let order = self.ready().await;
        let mut waiting = order.into_iter();
        let mut asked = FuturesUnordered::new();
        let ask = |e: Arc<Endpoint>, turn: usize| {
            let (this, req) = (self.clone(), req.clone());
            async move {
                if turn > 0 {
                    e.bucket.acquire(1).await;
                }
                (this.ask(&e, &req).await, turn)
            }
        };
        let Some(first) = waiting.next() else {
            let mut all = self.all.clone();
            return (all.call(req).await, None);
        };
        // The wait for its turn isn't the connection being slow.
        first.bucket.acquire(1).await;
        asked.push(ask(first.clone(), 0));
        let mut turn = 0;
        let mut first_answered = false;
        let mut nothing = None;
        let mut newest: Option<(u64, ResponsePacket)> = None;
        let mut limited = None;
        // A call's error that may be the connection's own, from the one asked earliest.
        let mut failed: Option<(usize, ResponsePacket)> = None;
        loop {
            let timer = tokio::time::sleep(SECOND_AFTER);
            let (got, from) = tokio::select! {
                Some(answer) = asked.next() => answer,
                () = timer, if waiting.len() > 0 => {
                    turn += 1;
                    if let Some(e) = waiting.next() {
                        asked.push(ask(e, turn));
                    }
                    continue;
                }
                else => break,
            };
            if from == 0 {
                first_answered = true;
                first.standing().late = 0;
            }
            match got {
                (Got::Good(packet), _) => {
                    if !first_answered {
                        first.was_late();
                    }
                    return (Ok(packet), None);
                }
                (Got::Nothing(packet), _) => nothing = nothing.or(Some(packet)),
                (Got::Old(at, packet), _) => {
                    if newest.as_ref().is_none_or(|(best, _)| at > *best) {
                        newest = Some((at, packet));
                    }
                }
                (Got::No(res), retry_after) => {
                    if says_rate_limited(&req, &res) {
                        limited = Some((res, retry_after));
                    } else if method(&req) == "eth_call"
                        && let Ok(packet) = res
                        && failed.as_ref().is_none_or(|(turn, _)| from < *turn)
                    {
                        failed = Some((from, packet));
                    }
                }
            }
            if let Some(e) = waiting.next() {
                turn += 1;
                asked.push(ask(e, turn));
            }
        }
        let settled = matches!(block_tag(&req).as_deref(), Some("safe" | "finalized"));
        match (newest, nothing, limited, failed) {
            (Some((_, packet)), _, _, _) if !settled => (Ok(packet), None),
            (None, Some(packet), _, _) => (Ok(packet), None),
            (_, _, Some((res, retry_after)), _) => (res, retry_after),
            (Some(_), _, None, _) => (Err(TransportErrorKind::custom_str(NO_RECENT_SETTLED)), None),
            (None, None, None, Some((_, packet))) => (Ok(packet), None),
            // Every one failed: the same error as when all are asked at once.
            (None, None, None, None) => {
                let mut all = self.all.clone();
                (all.call(req).await, None)
            }
        }
    }
}

fn params(req: &RequestPacket) -> Vec<serde_json::Value> {
    match req {
        RequestPacket::Single(r) => r
            .params()
            .and_then(|p| serde_json::from_str(p.get()).ok())
            .unwrap_or_default(),
        RequestPacket::Batch(_) => vec![],
    }
}

fn method(req: &RequestPacket) -> &str {
    match req {
        RequestPacket::Single(r) => r.method(),
        RequestPacket::Batch(_) => "",
    }
}

/// The tag a block is asked for by, when it is one.
fn block_tag(req: &RequestPacket) -> Option<String> {
    if method(req) != "eth_getBlockByNumber" {
        return None;
    }
    let tag = params(req).first()?.as_str()?.to_string();
    (!tag.starts_with("0x")).then_some(tag)
}

/// Whether every connection is asked at once: a batch, anything that isn't a plain read, a
/// transaction or its receipt, a transaction count, a gas estimate, and state at the safe or final
/// block (the answer doesn't show how old that block is).
fn asks_all(req: &RequestPacket) -> bool {
    const ONE: [&str; 11] = [
        "eth_call",
        "eth_getCode",
        "eth_getBalance",
        "eth_getStorageAt",
        "eth_getLogs",
        "eth_blockNumber",
        "eth_getBlockByNumber",
        "eth_getBlockByHash",
        "eth_chainId",
        "eth_gasPrice",
        "eth_feeHistory",
    ];
    if !ONE.contains(&method(req)) {
        return true;
    }
    let settled = |v: &serde_json::Value| matches!(v.as_str(), Some("safe" | "finalized"));
    !method(req).starts_with("eth_getBlock")
        && params(req)
            .iter()
            .any(|p| settled(p) || p.as_object().is_some_and(|o| o.values().any(settled)))
}

/// Whether a call's error says that the connection doesn't have the block, not that the call failed.
fn lacks_block(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    !m.contains("revert")
        && [
            "header not found",
            "unknown block",
            "block not found",
            "beyond the last",
            "missing trie node",
            "state not available",
            "historical state",
            "pruned",
            "archive",
        ]
        .iter()
        .any(|w| m.contains(w))
}

/// Whether a call's error is the contract's answer: the call ran and failed. Anything else may be
/// the connection's own trouble, and another one may answer.
fn call_failed(e: &alloy::rpc::json_rpc::ErrorPayload) -> bool {
    let m = e.message.to_ascii_lowercase();
    e.data.is_some()
        || !lacks_block(&m)
            && (e.code == 3
                || [
                    "revert",
                    "out of gas",
                    "gas required exceeds",
                    "invalid opcode",
                    "bad instruction",
                    "invalid jump",
                    "stack underflow",
                    "stack overflow",
                    "stack limit",
                    "write protection",
                    "vm execution error",
                    "insufficient funds",
                    "insufficient balance",
                ]
                .iter()
                .any(|w| m.contains(w)))
}

fn recent(tag: &str, at: u64) -> bool {
    let now = chrono::Utc::now().timestamp().unsigned_abs();
    match tag {
        "latest" => now.saturating_sub(at) <= NEWEST_MAX_AGE_S,
        "safe" | "finalized" => crate::onboard::reference_rpc::is_recent(at, now),
        _ => true,
    }
}

fn worth(req: &RequestPacket, res: TransportResult<ResponsePacket>, ages: bool) -> Got {
    let Ok(packet) = res else {
        return Got::No(res);
    };
    let value = match &packet {
        ResponsePacket::Single(r) => match &r.payload {
            ResponsePayload::Success(v) => {
                serde_json::from_str::<serde_json::Value>(v.get()).unwrap_or_default()
            }
            ResponsePayload::Failure(e) if method(req) == "eth_call" && call_failed(e) => {
                return Got::Good(packet);
            }
            ResponsePayload::Failure(_) => return Got::No(Ok(packet)),
        },
        ResponsePacket::Batch(_) => return Got::Good(packet),
    };
    let nothing = value.is_null()
        || value.as_array().is_some_and(Vec::is_empty)
        || matches!(method(req), "eth_call" | "eth_getCode") && value.as_str() == Some("0x");
    if nothing {
        return Got::Nothing(packet);
    }
    if ages
        && let Some(tag) = block_tag(req)
        && let Some(at) = value["timestamp"]
            .as_str()
            .and_then(|t| u64::from_str_radix(t.trim_start_matches("0x"), 16).ok())
        && !recent(&tag, at)
    {
        return Got::Old(at, packet);
    }
    Got::Good(packet)
}

impl Service<RequestPacket> for OneFirst {
    type Response = ResponsePacket;
    type Error = TransportError;
    type Future = TransportFut<'static>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: RequestPacket) -> Self::Future {
        if asks_all(&req) {
            return self.all.call(req);
        }
        let this = self.clone();
        // Each connection's pace is kept where it is asked.
        let policy = Policy {
            pace: false,
            ..SHARED
        };
        Box::pin(async move {
            paced(&[], policy, req, |r| {
                let this = this.clone();
                async move { this.read(r).await }
            })
            .await
        })
    }
}

#[cfg(test)]
#[path = "one_first_tests.rs"]
mod tests;
