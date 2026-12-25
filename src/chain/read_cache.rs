//! Answers a connection gives that can be shared instead of asked again.
//!
//! - **Chain id**: a connection's network is taken as unchanged, so the first
//!   answer is kept for the life of the process. Only an answer is kept: a
//!   failed read is asked again next time. For displays, estimates, proposals
//!   and searches only. Never for signing, sending or the watchdog, a review
//!   that leads to an approval, or a read that ends a payment or gives up an
//!   address: those ask each time.
//! - **Newest block**: callers that only need "about now" (the indexer's scan
//!   end, an advisory feed age) share one head read for [`SHARED_HEAD_WINDOW`].
//!   Safety paths (the watchdog, the spot check against a second connection,
//!   pinned reads before an action, the portfolio reading an action re-reads)
//!   keep reading their own fresh head and never call this.
//!
//! - **The Safe factory's proxy code**: a constant of the pinned factory. Kept for the life of the
//!   process once it matches the pinned hash; anything else is asked again. The step that creates
//!   the Safe reads its own.
//!
//! A connection is identified by its RPC client (the same client a provider's
//! clones share). The cache holds a weak reference, so the client's memory is
//! never reused for another connection while an entry names it, and an entry
//! whose connection is gone is dropped.

use std::{
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use alloy::{
    primitives::Bytes, providers::Provider, rpc::client::WeakClient, transports::TransportResult,
};

/// How long one newest-block answer is shared: one second. That is about one block on HyperEVM and
/// about five on Base, so a shared answer can be a few blocks old.
pub const SHARED_HEAD_WINDOW: Duration = Duration::from_secs(1);

struct Entry<V> {
    client: WeakClient,
    value: V,
}

/// One cell per connection, so reads that start together share one ask.
type IdCell = std::sync::Arc<tokio::sync::OnceCell<u64>>;

fn chain_ids() -> &'static Mutex<Vec<Entry<IdCell>>> {
    static IDS: OnceLock<Mutex<Vec<Entry<IdCell>>>> = OnceLock::new();
    IDS.get_or_init(Default::default)
}

fn heads() -> &'static Mutex<Vec<Entry<(Instant, u64)>>> {
    static HEADS: OnceLock<Mutex<Vec<Entry<(Instant, u64)>>>> = OnceLock::new();
    HEADS.get_or_init(Default::default)
}

fn proxy_codes() -> &'static Mutex<Vec<Entry<Bytes>>> {
    static CODES: OnceLock<Mutex<Vec<Entry<Bytes>>>> = OnceLock::new();
    CODES.get_or_init(Default::default)
}

fn lookup<V: Clone>(cache: &Mutex<Vec<Entry<V>>>, client: &WeakClient) -> Option<V> {
    let cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    cache
        .iter()
        .find(|e| e.client.ptr_eq(client) && e.client.strong_count() > 0)
        .map(|e| e.value.clone())
}

fn store<V>(cache: &Mutex<Vec<Entry<V>>>, client: WeakClient, value: V) {
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    cache.retain(|e| e.client.strong_count() > 0 && !e.client.ptr_eq(&client));
    cache.push(Entry { client, value });
}

/// The chain id this connection answers: asked once per process, then kept.
pub async fn chain_id<P: Provider + ?Sized>(provider: &P) -> TransportResult<u64> {
    let client = provider.weak_client();
    let cell = {
        let mut ids = chain_ids().lock().unwrap_or_else(|p| p.into_inner());
        match ids
            .iter()
            .find(|e| e.client.ptr_eq(&client) && e.client.strong_count() > 0)
        {
            Some(e) => e.value.clone(),
            None => {
                ids.retain(|e| e.client.strong_count() > 0);
                let cell = IdCell::default();
                ids.push(Entry {
                    client,
                    value: cell.clone(),
                });
                cell
            }
        }
    };
    // A failed read leaves the cell empty: the next caller asks again.
    cell.get_or_try_init(|| provider.get_chain_id())
        .await
        .copied()
}

/// `SafeProxyFactory.proxyCreationCode()` through `read`, asked until this connection has answered
/// with the pinned code, then kept.
pub async fn proxy_code<P, E, F>(provider: &P, read: F) -> Result<Bytes, E>
where
    P: Provider + ?Sized,
    F: std::future::Future<Output = Result<Bytes, E>>,
{
    let client = provider.weak_client();
    if let Some(code) = lookup(proxy_codes(), &client) {
        return Ok(code);
    }
    let code = read.await?;
    if alloy::primitives::keccak256(&code) == crate::onboard::deploy::PROXY_CREATION_CODE_HASH {
        store(proxy_codes(), client, code.clone());
    }
    Ok(code)
}

/// The newest block, shared with any other caller that asked this connection
/// within [`SHARED_HEAD_WINDOW`]. Not for safety paths (see the module notes).
pub async fn shared_head<P: Provider + ?Sized>(provider: &P) -> TransportResult<u64> {
    let client = provider.weak_client();
    if let Some((at, head)) = lookup(heads(), &client)
        && at.elapsed() < SHARED_HEAD_WINDOW
    {
        return Ok(head);
    }
    let asked = Instant::now();
    let head = provider.get_block_number().await?;
    store(heads(), client, (asked, head));
    Ok(head)
}

#[cfg(test)]
#[path = "read_cache_tests.rs"]
mod tests;
