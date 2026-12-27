//! Detects RPCs that answer a read pinned to a past block with today's state. Historical reads on
//! such an endpoint are treated as not served.
//!
//! Every endpoint of a chain's list is probed, fallbacks included, because the provider fails over
//! without saying which one served a read. The probe asks each endpoint, pinned to the block before
//! its latest, for that block's own number ([`BLOCK_NUMBER_CODE`]):
//! - the number asked for: the endpoint serves past blocks;
//! - any other number: it ignores the block tag;
//! - any error: unknown. Never cached; asked again next time.

use alloy::eips::BlockId;
use alloy::providers::Provider;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// What the user is told. It names the missing capability (older balances) because reading older
/// activity (logs) is a separate check.
pub const NO_HISTORY: &str = "This network connection can't read older balances, so Orbit relies \
                              on your Safe's module for some checks, and others wait until they \
                              can be made. Older activity is checked separately.";

/// Kind of a deposit or withdrawal the module checked on chain, recorded where past-block reads
/// cannot be trusted: no hold, no strike.
pub const CHECKED_ON_CHAIN: &str = "checked_on_chain";
/// The mark of such a record once a connection has measured it after all.
pub const MEASURED_LATER: &str = "measured_alone";
/// What the user is told about it.
pub const CHECKED_ON_CHAIN_NOTE: &str = "Checked by your Safe's module on chain; Orbit couldn't \
                                         measure it independently on this network connection.";

/// What the on-chain check cannot do, in the user's words.
pub fn aggregation_note(
    increase_bps: alloy::primitives::U256,
    decrease_bps: alloy::primitives::U256,
) -> String {
    format!(
        "On this network connection Orbit can't add up small losses across actions; each one is \
         limited by your module's {} loss limit. Native coin leaving the Safe can't be seen on it.",
        crate::chain::position_value::cap_percent(increase_bps, decrease_bps)
    )
}

/// How long one connection has to say whether it serves a past block.
const ONE_ANSWER: std::time::Duration = std::time::Duration::from_secs(5);
/// How long the others still have once one has shown that it does.
const AGAIN: std::time::Duration = std::time::Duration::from_secs(1);
/// How long one connection has for a whole measurement.
pub const MEASURING: std::time::Duration = std::time::Duration::from_secs(10);

/// One connection alone, without the others behind it.
pub fn alone(endpoint: &str) -> Result<crate::chain::RootProvider, String> {
    crate::chain::provider_from_endpoints(&[endpoint.to_owned()], "rpc_urls")
        .map_err(|e| crate::redact::url(&e.to_string()))
}

/// Whether past-block reads can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    /// Known to serve past blocks: every endpoint gave two different,
    /// successful answers.
    Honours,
    /// Known to answer past-block reads with today's state.
    Ignores,
    /// Not known: treat past-block reads as not served.
    Unknown,
}

/// Per endpoint (and chain): `true` = ignores block tags. Only known
/// answers are kept.
static CACHE: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Default::default);

/// The cache key of one endpoint on one chain (a changed RPC is a new key,
/// so it is probed again).
pub fn endpoint_key(chain: &str, endpoint: &str) -> String {
    format!("{chain}|{endpoint}")
}

/// Init code that returns the number of the block it runs in:
/// `NUMBER PUSH1 0 MSTORE PUSH1 32 PUSH1 0 RETURN`.
pub const BLOCK_NUMBER_CODE: [u8; 9] = [0x43, 0x60, 0x00, 0x52, 0x60, 0x20, 0x60, 0x00, 0xf3];

/// Whether `chain`'s endpoint list serves past blocks.
pub async fn history(chain: &str, endpoints: &[String]) -> History {
    if endpoints.is_empty() {
        return History::Unknown;
    }
    let mut all = History::Honours;
    let asked = endpoints.iter().map(|e| async move {
        let answer = tokio::time::timeout(ONE_ANSWER, endpoint_history(chain, e));
        answer.await.unwrap_or(History::Unknown)
    });
    for one in futures::future::join_all(asked).await {
        match one {
            History::Ignores => return History::Ignores,
            History::Unknown => all = History::Unknown,
            History::Honours => {}
        }
    }
    all
}

async fn endpoint_history(chain: &str, endpoint: &str) -> History {
    let key = endpoint_key(chain, endpoint);
    if let Some(ignores) = CACHE.lock().unwrap().get(&key).copied() {
        return if ignores {
            History::Ignores
        } else {
            History::Honours
        };
    }
    let Ok(provider) = crate::chain::provider_from_endpoints(&[endpoint.to_string()], "rpc_urls")
    else {
        return History::Unknown;
    };
    let Ok(latest) = provider.get_block_number().await else {
        return History::Unknown;
    };
    let Some(asked) = latest.checked_sub(1).filter(|b| *b > 0) else {
        return History::Unknown;
    };
    let call = alloy::rpc::types::TransactionRequest::default()
        .input(alloy::primitives::Bytes::from_static(&BLOCK_NUMBER_CODE).into());
    let Ok(answer) = provider.call(call).block(BlockId::number(asked)).await else {
        return History::Unknown;
    };
    if answer.len() != 32 {
        return History::Unknown;
    }
    let then = alloy::primitives::U256::from_be_slice(&answer);
    let now = alloy::primitives::U256::from(asked);
    let ignores = then != now;
    if ignores {
        tracing::warn!(
            chain,
            "an RPC answers past-block reads with today's state; historical reads are treated as not served"
        );
    }
    CACHE.lock().unwrap().insert(key, ignores);
    if ignores {
        History::Ignores
    } else {
        History::Honours
    }
}

/// The witness for one batch of past-block state reads. The sender's transaction count at the block
/// before its transaction must equal that transaction's nonce, on every endpoint of the list.
/// Greater: the endpoint served later state and is marked as ignoring block tags. Lower, an error
/// or no answer: not served. `true` only when every endpoint agrees.
pub async fn state_witness(
    chain: &str,
    endpoints: &[String],
    sender: alloy::primitives::Address,
    nonce: u64,
    before_block: u64,
) -> bool {
    if endpoints.is_empty() {
        return false;
    }
    for endpoint in endpoints {
        let Ok(provider) =
            crate::chain::provider_from_endpoints(std::slice::from_ref(endpoint), "rpc_urls")
        else {
            return false;
        };
        match provider
            .get_transaction_count(sender)
            .block_id(BlockId::number(before_block))
            .await
        {
            Ok(n) if n == nonce => {}
            Ok(n) if n > nonce => {
                tracing::warn!(
                    chain,
                    "an RPC served later state for a past block; historical reads are treated as not served"
                );
                CACHE
                    .lock()
                    .unwrap()
                    .insert(endpoint_key(chain, endpoint), true);
                return false;
            }
            _ => return false,
        }
    }
    true
}

/// The transaction, asked of every connection at the same time. `Err`: none could say, or two name
/// different blocks.
pub async fn transaction_in(
    endpoints: &[String],
    hash: alloy::primitives::B256,
) -> Result<Option<alloy::rpc::types::Transaction>, ()> {
    use futures::StreamExt as _;
    let mut asked: futures::stream::FuturesUnordered<_> = endpoints
        .iter()
        .map(|e| async move {
            let provider = alone(e).ok()?;
            let answer = provider.get_transaction_by_hash(hash);
            tokio::time::timeout(ONE_ANSWER, answer).await.ok()?.ok()
        })
        .collect();
    let mut found: Option<alloy::rpc::types::Transaction> = None;
    let (mut silent, mut ends) = (false, None);
    loop {
        let next = asked.next();
        let next = match ends {
            Some(ends) => tokio::time::timeout_at(ends, next).await.unwrap_or(None),
            None => next.await,
        };
        let Some(answer) = next else {
            break;
        };
        match (answer, &found) {
            (Some(Some(tx)), Some(other)) if tx.block_number != other.block_number => {
                return Err(());
            }
            (Some(Some(tx)), None) => {
                found = Some(tx);
                ends = Some(tokio::time::Instant::now() + AGAIN);
            }
            (None, _) => silent = true,
            _ => {}
        }
    }
    drop(asked);
    if found.is_none() && (silent || endpoints.is_empty()) {
        return Err(());
    }
    Ok(found)
}

/// What the connections say about the state just before one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Past {
    /// Every one serves it.
    All,
    /// Only these do. What the others said, or didn't say, is left out.
    Some(Vec<String>),
    /// None does, and asking again wouldn't change that: each says that it doesn't have the block, or
    /// answers with another block's state.
    None,
    /// None serves it, and at least one gave no answer to go by: it can be different in a moment.
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnePast {
    Fits,
    Contradicts,
    Without,
    Open,
}

/// Asks every connection of `endpoints` at the same time for two things it can only get right with the
/// state before the transaction: that block's own number, and how many transactions the sender had
/// sent, before the block and with it. What one doesn't answer says nothing about the others.
pub async fn past_in(
    chain: &str,
    endpoints: &[String],
    sender: alloy::primitives::Address,
    nonce: u64,
    before_block: u64,
) -> Past {
    use futures::StreamExt as _;
    let mut asked: futures::stream::FuturesUnordered<_> = endpoints
        .iter()
        .enumerate()
        .map(|(i, e)| async move { (i, one_past(chain, e, sender, nonce, before_block).await) })
        .collect();
    let mut all = vec![OnePast::Open; endpoints.len()];
    // One is enough. The others get a little longer, so that a silent one holds up nothing.
    let mut ends = None;
    loop {
        let next = asked.next();
        let next = match ends {
            Some(ends) => tokio::time::timeout_at(ends, next).await.unwrap_or(None),
            None => next.await,
        };
        let Some((i, one)) = next else {
            break;
        };
        all[i] = one;
        if one == OnePast::Fits {
            ends.get_or_insert_with(|| tokio::time::Instant::now() + AGAIN);
        }
    }
    drop(asked);
    let fit: Vec<String> = endpoints
        .iter()
        .zip(&all)
        .filter(|(_, one)| **one == OnePast::Fits)
        .map(|(endpoint, _)| endpoint.clone())
        .collect();
    if !fit.is_empty() {
        return if fit.len() == all.len() {
            Past::All
        } else {
            Past::Some(fit)
        };
    }
    if all.contains(&OnePast::Open) {
        Past::Open
    } else {
        Past::None
    }
}

/// Whether one of them is known to answer with today's state whatever block is asked for.
pub fn one_ignores(chain: &str, endpoints: &[String]) -> bool {
    let known = CACHE.lock().unwrap();
    let ignores = |e: &String| known.get(&endpoint_key(chain, e)) == Some(&true);
    endpoints.iter().any(ignores)
}

async fn one_past(
    chain: &str,
    endpoint: &str,
    sender: alloy::primitives::Address,
    nonce: u64,
    before_block: u64,
) -> OnePast {
    let key = endpoint_key(chain, endpoint);
    let known = CACHE.lock().unwrap().get(&key).copied();
    if known == Some(true) {
        return OnePast::Contradicts;
    }
    let at = BlockId::number(before_block);
    let Ok(provider) = alone(endpoint) else {
        return OnePast::Open;
    };
    let answers = async {
        // The transaction's own block first: only a connection that has it can say that it doesn't
        // keep the one before.
        let with_it = BlockId::number(before_block.saturating_add(1));
        let after = match provider
            .get_transaction_count(sender)
            .block_id(with_it)
            .await
        {
            Err(e) if can_still_come(&e) => return Ok(None),
            after => after?,
        };
        let count = provider.get_transaction_count(sender).block_id(at).await?;
        // Asked anew when the count is lower.
        let number = if known.is_none() || count < nonce {
            let call = alloy::rpc::types::TransactionRequest::default()
                .input(alloy::primitives::Bytes::from_static(&BLOCK_NUMBER_CODE).into());
            Some(provider.call(call).block(at).await?)
        } else {
            None
        };
        Ok::<_, alloy::transports::TransportError>(Some((number, count, after)))
    };
    let (number, count, after) = match tokio::time::timeout(ONE_ANSWER, answers).await {
        Ok(Ok(Some(answers))) => answers,
        Ok(Ok(None)) => return OnePast::Open,
        Ok(Err(e)) if lacks_the_block(&e) => return OnePast::Without,
        Ok(Err(_)) | Err(_) => return OnePast::Open,
    };
    let other_block = match &number {
        Some(n) if n.len() != 32 => return OnePast::Open,
        Some(n) => {
            alloy::primitives::U256::from_be_slice(n) != alloy::primitives::U256::from(before_block)
        }
        None => false,
    };
    if other_block || count > nonce {
        tracing::warn!(
            chain,
            "an RPC served later state for a past block; historical reads are treated as not served"
        );
        CACHE.lock().unwrap().insert(key, true);
        return OnePast::Contradicts;
    }
    // The transaction isn't in it yet: it lags behind.
    if after <= nonce {
        return OnePast::Open;
    }
    OnePast::Fits
}

/// Only the known words for a block it doesn't have. Any other error can be gone in a moment.
fn lacks_the_block(e: &alloy::transports::TransportError) -> bool {
    use crate::chain::position_value::{CallFailure, call_failure};
    let within = in_http_error(e).or_else(|| e.as_error_resp().cloned());
    within.is_some_and(|within| {
        let e = alloy::transports::RpcError::ErrorResp(within);
        call_failure(&alloy::contract::Error::TransportError(e)) == CallFailure::Unserved
    })
}

/// Whether it may only not have the block yet. The other words for a block it doesn't have name what
/// it no longer keeps.
fn can_still_come(e: &alloy::transports::TransportError) -> bool {
    let within = in_http_error(e).or_else(|| e.as_error_resp().cloned());
    let said = within.map(|e| e.message.trim().to_lowercase());
    lacks_the_block(e) && said.is_some_and(|m| m.starts_with("header not found"))
}

/// The node's own error in an answer with an HTTP error status, as PublicNode sends it for blocks it
/// doesn't have.
pub(crate) fn in_http_error(
    e: &alloy::transports::TransportError,
) -> Option<alloy::rpc::json_rpc::ErrorPayload> {
    use alloy::transports::{RpcError, TransportErrorKind};
    #[derive(serde::Deserialize)]
    struct Body {
        error: alloy::rpc::json_rpc::ErrorPayload,
    }
    let RpcError::Transport(TransportErrorKind::HttpError(h)) = e else {
        return None;
    };
    let refused = (400..500).contains(&h.status) && h.status != 429;
    let body: Option<Body> = refused
        .then(|| serde_json::from_str(&h.body).ok())
        .flatten();
    body.map(|b| b.error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Arc;

    /// The cache is per URL for the whole process, so each mock gets a URL no other mock had.
    fn unique_url(listener: &tokio::net::TcpListener) -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        format!(
            "http://{}/mock-{}",
            listener.local_addr().unwrap(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }

    #[derive(Clone, Copy)]
    enum Mode {
        Honours,
        Ignores,
        /// The block-1 read gets this JSON-RPC error over HTTP 200.
        Error(i64, &'static str),
    }

    /// A JSON-RPC endpoint at head 100: the probe's `eth_call` pinned to a
    /// block answers that block's number (honours), today's (ignores), or an
    /// error.
    async fn endpoint(mode: Arc<Mutex<Mode>>) -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().route(
            "/{mock}",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let mode = *mode.lock().unwrap();
                async move {
                    let result = match req["method"].as_str().unwrap_or("") {
                        "eth_blockNumber" => json!("0x64"),
                        "eth_call" => {
                            let asked = u64::from_str_radix(
                                req["params"][1].as_str().unwrap_or("0x64").trim_start_matches("0x"),
                                16,
                            )
                            .unwrap();
                            match mode {
                                Mode::Honours => json!(format!("0x{asked:064x}")),
                                Mode::Ignores => json!(format!("0x{:064x}", 100)),
                                Mode::Error(code, message) => {
                                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":message}}));
                                }
                            }
                        }
                        _ => json!(null),
                    };
                    axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = unique_url(&listener);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, server)
    }

    #[tokio::test]
    async fn an_rpc_that_ignores_block_tags_is_detected_and_cached() {
        for (mode, want) in [
            (Mode::Ignores, History::Ignores),
            (Mode::Honours, History::Honours),
        ] {
            let (url, server) = endpoint(Arc::new(Mutex::new(mode))).await;
            let list = [url];
            assert_eq!(history("test", &list).await, want);
            server.abort();
            // Cached: no further read.
            assert_eq!(history("test", &list).await, want);
        }
    }

    /// The list is trusted with past blocks only when every endpoint serves them.
    #[tokio::test]
    async fn a_capable_first_endpoint_does_not_hide_one_that_ignores_blocks() {
        let (good, s1) = endpoint(Arc::new(Mutex::new(Mode::Honours))).await;
        let (bad, s2) = endpoint(Arc::new(Mutex::new(Mode::Ignores))).await;
        assert_eq!(
            history("pair", &[good.clone(), bad]).await,
            History::Ignores
        );
        assert_eq!(history("pair-one", &[good]).await, History::Honours);
        s1.abort();
        s2.abort();
        assert!(NO_HISTORY.contains("older balances"));
        assert!(!NO_HISTORY.contains("past blocks"));
    }

    /// An error on the probe proves nothing: unknown, never cached.
    #[tokio::test]
    async fn an_error_on_the_probe_is_unknown_and_never_cached() {
        for error in [
            Mode::Error(-32005, "project rate limit"),
            Mode::Error(-32603, "internal error"),
            Mode::Error(-32602, "Archive requests require a personal token."),
        ] {
            let mode = Arc::new(Mutex::new(error));
            let (url, server) = endpoint(mode.clone()).await;
            let list = [url];
            assert_eq!(history("test", &list).await, History::Unknown);
            // Asked again next time: the node now ignores the tag.
            *mode.lock().unwrap() = Mode::Ignores;
            assert_eq!(history("test", &list).await, History::Ignores);
            server.abort();
        }
    }

    /// Every endpoint is probed, fallbacks included.
    #[tokio::test]
    async fn an_unprobed_fallback_is_never_trusted() {
        let (good, a) = endpoint(Arc::new(Mutex::new(Mode::Honours))).await;
        let (bad, b) = endpoint(Arc::new(Mutex::new(Mode::Ignores))).await;
        let (limited, c) = endpoint(Arc::new(Mutex::new(Mode::Error(-32005, "rate limit")))).await;
        assert_eq!(
            history("test", &[good.clone(), bad]).await,
            History::Ignores
        );
        assert_eq!(
            history("test", &[good.clone(), limited]).await,
            History::Unknown
        );
        assert_eq!(history("test", &[good]).await, History::Honours);
        for s in [a, b, c] {
            s.abort();
        }
    }

    /// An endpoint whose state is later or stale never passes; a correct one does.
    #[tokio::test]
    async fn the_state_witness_is_the_senders_nonce_before_the_transaction() {
        async fn nonce_endpoint(answer: Option<u64>) -> (String, tokio::task::JoinHandle<()>) {
            let app = axum::Router::new().route(
                "/{mock}",
                axum::routing::post(move |axum::Json(req): axum::Json<Value>| async move {
                    match answer {
                        Some(n) => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":format!("0x{n:x}")})),
                        None => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":429,"message":"slow down"}})),
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = unique_url(&listener);
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            (url, server)
        }
        let sender = alloy::primitives::Address::repeat_byte(7);
        // The transaction's nonce is 5: the count before it must be 5.
        let (correct, a) = nonce_endpoint(Some(5)).await;
        let (later, b) = nonce_endpoint(Some(6)).await;
        let (behind, c) = nonce_endpoint(Some(4)).await;
        let (silent, d) = nonce_endpoint(None).await;
        assert!(state_witness("w", std::slice::from_ref(&correct), sender, 5, 99).await);
        // Later state: not served, and the endpoint is marked.
        assert!(!state_witness("w", &[correct.clone(), later.clone()], sender, 5, 99).await);
        assert_eq!(
            CACHE
                .lock()
                .unwrap()
                .get(&endpoint_key("w", &later))
                .copied(),
            Some(true)
        );
        // One block behind (stale state), or no answer: not served, unmarked.
        assert!(!state_witness("w", std::slice::from_ref(&behind), sender, 5, 99).await);
        assert!(!state_witness("w", std::slice::from_ref(&silent), sender, 5, 99).await);
        assert_eq!(
            CACHE
                .lock()
                .unwrap()
                .get(&endpoint_key("w", &behind))
                .copied(),
            None
        );
        for s in [a, b, c, d] {
            s.abort();
        }
    }
}
