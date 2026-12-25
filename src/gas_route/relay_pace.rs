//! Relay answers only a few price requests a minute. A spending plan and a send always ask it
//! afresh. The setup figure and the route offer are read again and again and only inform, so they
//! give way: they share a price one of them got a moment ago, and neither asks while Relay refuses.
//! The figure counts a network's need at twice today's gas price, the offer at today's, so their
//! amounts differ by about half: prices for both are kept side by side.
//!
//! Kept in memory only, for this process, on a clock that never jumps.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use alloy::primitives::{Address, U256};

use super::relay::{self, QuoteRequest, VerifiedQuote};

/// How long Relay is left alone after "too many requests" when it names no time: its limit was
/// seen to count the last 60 seconds.
const WAIT: Duration = Duration::from_secs(60);
/// How much longer the figure and the offer stay away, so that whoever tries a plan or a send
/// again "in a minute" comes first.
const PLAN_FIRST: Duration = Duration::from_secs(30);
/// The longest named wait that is followed.
const LONGEST_WAIT: Duration = Duration::from_secs(300);
/// How long the figure and the offer reuse a price.
const PRICE_KEPT: Duration = Duration::from_secs(60);

/// What a price is for: where it was asked, the signed contracts it was checked against, and the
/// request without its amount (payer, recipient, both networks).
type Key = (String, Vec<Address>, Address, Address, u64, u64);

struct Kept {
    at: Instant,
    /// The amount asked for.
    amount: U256,
    quote: VerifiedQuote,
}

/// When the pause of each Relay address ends, for all networks together.
static PAUSED_UNTIL: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
/// The recent prices for each route, oldest first.
static KEPT: Mutex<BTreeMap<Key, Vec<Kept>>> = Mutex::new(BTreeMap::new());
/// One request at a time for the same price: a second read waits for the first one's answer.
static ASKING: Mutex<BTreeMap<Key, Arc<tokio::sync::Mutex<()>>>> = Mutex::new(BTreeMap::new());

fn held<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The clock. A test moves it on for its own stand-in.
fn now(_api_base: &str) -> Instant {
    #[cfg(test)]
    let moved = held(&MOVED).get(_api_base).copied().unwrap_or_default();
    #[cfg(not(test))]
    let moved = Duration::ZERO;
    Instant::now() + moved
}

#[cfg(test)]
static MOVED: Mutex<BTreeMap<String, Duration>> = Mutex::new(BTreeMap::new());

/// Relay at `api_base` said "too many requests"; `retry_after` is the wait it named, if any.
/// Returns how long the figure and the offer now stay away. A plan or a send never does.
pub(super) fn note_refused(api_base: &str, retry_after: Option<Duration>) -> Duration {
    let pause = retry_after.unwrap_or(WAIT).min(LONGEST_WAIT) + PLAN_FIRST;
    let until = now(api_base) + pause;
    held(&PAUSED_UNTIL).insert(api_base.to_owned(), until);
    pause
}

pub(super) fn paused(api_base: &str) -> bool {
    let now = now(api_base);
    held(&PAUSED_UNTIL)
        .get(api_base)
        .is_some_and(|until| now < *until)
}

/// What is left of Relay's own wait after "too many requests", without the time the figure and the
/// offer add to let a plan come first.
pub(crate) fn relay_wait_left(api_base: &str) -> Duration {
    let now = now(api_base);
    held(&PAUSED_UNTIL)
        .get(api_base)
        .map(|until| {
            until
                .saturating_duration_since(now)
                .saturating_sub(PLAN_FIRST)
        })
        .unwrap_or_default()
}

/// What Relay is asked to deliver for `need`: a tenth more. What a network needs moves with its gas
/// price at every read, and a price for exactly today's need would cover the next read only half
/// the time.
pub(super) fn amount_to_ask(need: U256) -> U256 {
    need.saturating_add(need / U256::from(10u8))
}

/// The latest price for this route that delivers at least `need` and at most `most`.
fn kept(key: &Key, need: U256, most: U256) -> Option<VerifiedQuote> {
    let now = now(&key.0);
    held(&KEPT)
        .get(key)?
        .iter()
        .rev()
        .filter(|k| now.saturating_duration_since(k.at) < PRICE_KEPT)
        .find(|k| k.amount >= need && k.amount <= most)
        .map(|k| k.quote.clone())
}

/// For the figure: at most half more than it needs, so neither too low nor still counting gas that
/// has arrived since.
fn kept_for_figure(key: &Key, need: U256) -> Option<VerifiedQuote> {
    kept(key, need, need.saturating_add(need / U256::from(2u8)))
}

/// A recent price for `need` or more that the wallet can pay from `spare`: then it can pay for
/// `need` too.
fn kept_within(key: &Key, need: U256, spare: U256) -> Option<VerifiedQuote> {
    let now = now(&key.0);
    held(&KEPT)
        .get(key)?
        .iter()
        .filter(|k| now.saturating_duration_since(k.at) < PRICE_KEPT)
        .filter(|k| k.amount >= need && k.quote.value <= spare)
        .min_by_key(|k| k.amount)
        .map(|k| k.quote.clone())
}

fn key_of(api_base: &str, contracts: &[Address], request: &QuoteRequest) -> Key {
    (
        api_base.to_owned(),
        contracts.to_vec(),
        request.user,
        request.recipient,
        request.origin_chain_id,
        request.destination_chain_id,
    )
}

/// Asks Relay for `need` and a tenth, and keeps the answer beside the other recent ones.
/// [`relay::BUSY`] while Relay refuses.
async fn ask(
    key: &Key,
    contracts: &[Address],
    request: &QuoteRequest,
    need: U256,
) -> Result<VerifiedQuote, String> {
    let api_base = &key.0;
    if paused(api_base) {
        return Err(relay::BUSY.into());
    }
    let request = QuoteRequest {
        amount_out: amount_to_ask(need),
        ..request.clone()
    };
    let body = relay::quote(api_base, &request).await?;
    let quote = relay::verify_quote(&body, &request, contracts)?;
    let at = now(api_base);
    let mut all = held(&KEPT);
    let prices = all.entry(key.clone()).or_default();
    prices.retain(|k| at.saturating_duration_since(k.at) < PRICE_KEPT);
    prices.push(Kept {
        at,
        amount: request.amount_out,
        quote: quote.clone(),
    });
    Ok(quote)
}

/// A price for the figure, whose `amount_out` is what is needed now: a kept one, else Relay's.
/// [`relay::BUSY`] while Relay refuses. Never for a plan or a send.
pub(crate) async fn price_to_show(
    api_base: &str,
    contracts: &[Address],
    request: &QuoteRequest,
) -> Result<VerifiedQuote, String> {
    let need = request.amount_out;
    let key = key_of(api_base, contracts, request);
    let asking = held(&ASKING).entry(key.clone()).or_default().clone();
    let _one = asking.lock().await;
    match kept_for_figure(&key, need) {
        Some(quote) => Ok(quote),
        None => ask(&key, contracts, request, need).await,
    }
}

/// The same for the offer, which only says whether the wallet can pay from `spare`. `figure` is
/// what the figure counts for this network. A price for that amount serves both, so it is asked
/// for first; the offer's own amount is priced only when the wallet can't pay the larger one.
pub(super) async fn price_to_offer(
    api_base: &str,
    contracts: &[Address],
    request: &QuoteRequest,
    figure: U256,
    spare: U256,
) -> Result<VerifiedQuote, String> {
    let need = request.amount_out;
    let key = key_of(api_base, contracts, request);
    let asking = held(&ASKING).entry(key.clone()).or_default().clone();
    let _one = asking.lock().await;
    let own = need.saturating_add(need / U256::from(4u8));
    if let Some(quote) = kept_within(&key, need, spare).or_else(|| kept(&key, need, own)) {
        return Ok(quote);
    }
    if figure > need && kept_for_figure(&key, figure).is_none() {
        let quote = ask(&key, contracts, request, figure).await?;
        if quote.value <= spare {
            return Ok(quote);
        }
    }
    ask(&key, contracts, request, need).await
}

#[cfg(test)]
#[path = "relay_pace_tests.rs"]
pub(crate) mod tests;
