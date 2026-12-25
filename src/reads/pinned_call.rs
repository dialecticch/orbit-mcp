//! Block-pinned HyperCore precompile reads with same-block failover.
//!
//! A pinned read retries the identical call at the same block on each configured endpoint in order,
//! never at `latest`, and keeps each endpoint's own error (URLs redacted). A 429 that carries
//! `Retry-After` is remembered in the state directory so every Orbit process skips that endpoint
//! until then; Orbit never invents a wait of its own.
//!
//! A load-balanced node without HyperCore state for the pinned block answers out of gas (or `0x`),
//! and a fresh request often reaches a node that has it. When every endpoint failed only that way,
//! the whole pass is made once more after a short pause, at the same block, inside its own time
//! bound. A failure that survives it is marked [`PinnedReadError::node_side`] so the caller can
//! refuse it as "try again".
use crate::chain::RootProvider;
use crate::reads::hypercore_margin::MARGIN_SUMMARY;
use alloy::{
    primitives::{Address, Bytes},
    providers::Provider,
    rpc::types::TransactionRequest,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The per-attempt time bound.
const PER_TRY: Duration = Duration::from_secs(4);
const MAX_BODY: usize = 256 * 1024;
/// The bound applied to a Hyperliquid Retry-After (as in `reads::hypercore`).
const MAX_RETRY_AFTER_S: u64 = 86_400;
/// The pause before the one extra pass.
const SECOND_PASS_PAUSE: Duration = Duration::from_millis(1_500);
/// The extra pass's own bound: at most `SECOND_PASS_PAUSE + SECOND_PASS_BUDGET` is added to a read.
const SECOND_PASS_BUDGET: Duration = Duration::from_secs(8);
/// A Retry-After this short has run out by the end of the pause, so the endpoint is a node that may
/// answer on the next pass, not a long cooldown.
const SHORT_RETRY_AFTER_S: u64 = 1;
/// L1Read `tokenInfo` — the probe's read.
pub const TOKEN_INFO: Address =
    alloy::primitives::address!("000000000000000000000000000000000000080c");

/// The endpoints one pinned read may use: the configured provider first,
/// then each configured URL on its own.
pub struct PinnedEndpoints<'a> {
    pub primary: &'a RootProvider,
    pub urls: &'a [String],
    pub cooldown_dir: Option<&'a Path>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedReadError {
    pub to: Address,
    pub block: u64,
    pub attempts: Vec<String>,
    /// Every attempt, on both passes, failed only node-side (out of gas, an empty answer, a
    /// timeout, a rate limit): the provider's nodes could not serve the read just now. Never set
    /// for a difference from the reference or a missing reference.
    pub node_side: bool,
    /// Both connections answered at the same block, and differently.
    pub differs: bool,
}

impl std::fmt::Display for PinnedReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "precompile {:#x} at block {} failed on every endpoint: {}",
            self.to,
            self.block,
            self.attempts.join("; ")
        )
    }
}

struct RawFailure {
    message: String,
    retry_after_s: Option<u64>,
    miss: Miss,
}

/// What one failed attempt says about trying again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    /// The node could not serve the read just now (out of gas, an empty
    /// answer, a timeout, a rate limit without a long wait): another request
    /// can reach a node that can.
    NodeSide,
    /// The endpoint asked for a longer wait (Retry-After) and is skipped
    /// until then. Neither a reason to retry nor a reason not to.
    Cooling,
    /// Anything else (a missing block, a malformed answer, an HTTP error):
    /// not retried.
    Other,
}

/// A node's own words for "this node could not run the precompile": "out of gas: gas exhausted
/// during precompiled contract execution", or `PrecompileOutOfGas`; a timeout or a rate limit said
/// in words; or (the primary's transport) the HTTP status of a rate limit or a gateway timeout.
/// Never a bare number: digits can appear in revert data or a block number.
fn node_side_words(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("out of gas")
        || m.contains("outofgas")
        || m.contains("timed out")
        || m.contains("timeout")
        || m.contains("rate limit")
        || m.contains("too many requests")
        || m.contains("http error 429")
        || m.contains("http error 504")
}

/// Set on a failure text (for a caller that carries a failure as words, such as the perp leverage
/// read) when the pinned read failed only node-side on both passes. [`node_side_text`] finds it.
pub const NODE_SIDE_MARK: &str = "[node-side] ";
/// What Orbit writes right after [`NODE_SIDE_MARK`].
const NODE_SIDE_TAIL: &str = "precompile failed: ";

/// Whether a failure text carries [`NODE_SIDE_MARK`].
pub fn node_side_text(why: &str) -> bool {
    // Only Orbit's own mark counts. It sits right before the first "precompile failed: ", ahead of
    // any provider or Info API text, so a provider's words can't flip a refusal to retryable.
    why.find(NODE_SIDE_TAIL)
        .is_some_and(|i| why[..i].ends_with(NODE_SIDE_MARK))
}

fn now_s() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0)
}

fn cooldown_path(dir: &Path, url: &str) -> PathBuf {
    dir.join("rpc-cooldown").join(format!(
        "{:x}.json",
        alloy::primitives::keccak256(url.as_bytes())
    ))
}

fn cooling_until(dir: &Path, url: &str) -> Option<u64> {
    let bytes = std::fs::read(cooldown_path(dir, url)).ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()?["until_unix"].as_u64()
}

/// A stored cooldown counts only while it is in the future and within the bound a server may ask
/// for. A time beyond that (a clock that jumped back, a hand-edited or restored file) is not a rate
/// limit: it is removed and the endpoint is asked.
fn active_cooldown(dir: &Path, url: &str, now: u64) -> Option<u64> {
    let until = cooling_until(dir, url)?;
    if until > now.saturating_add(MAX_RETRY_AFTER_S) {
        let _ = std::fs::remove_file(cooldown_path(dir, url));
        return None;
    }
    (until > now).then_some(until)
}

/// Written 0600 inside 0700 directories; a missing state directory is created
/// 0700, never at the umask.
fn remember_cooldown(dir: &Path, url: &str, until: u64) -> std::io::Result<()> {
    let path = cooldown_path(dir, url);
    if let Some(parent) = path.parent() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(parent)?;
    }
    crate::perms::write_private(&path, &serde_json::to_vec(&json!({"until_unix": until}))?)
}

fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(PER_TRY)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
}

async fn raw_eth_call(
    client: &reqwest::Client,
    url: &str,
    to: Address,
    input: &Bytes,
    block: u64,
) -> Result<Bytes, RawFailure> {
    let fail = |message: String| RawFailure {
        miss: if node_side_words(&message) {
            Miss::NodeSide
        } else {
            Miss::Other
        },
        message,
        retry_after_s: None,
    };
    let body = json!({"jsonrpc":"2.0","id":1,"method":"eth_call",
        "params":[{"to": format!("{to:#x}"), "input": input, "data": input}, format!("{block:#x}")]});
    crate::chain::pacing::wait_turn(url).await;
    let response = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|e| RawFailure {
            miss: if e.is_timeout() {
                Miss::NodeSide
            } else {
                Miss::Other
            },
            message: format!("transport: {e}"),
            retry_after_s: None,
        })?;
    let status = response.status();
    if !status.is_success() {
        let retry_after_s = (status.as_u16() == 429)
            .then(|| {
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .filter(|s| *s <= MAX_RETRY_AFTER_S)
            })
            .flatten();
        if status.as_u16() == 429 {
            crate::chain::pacing::note_rate_limited(
                url,
                retry_after_s.map(std::time::Duration::from_secs),
            );
        }
        let miss = match (status.as_u16(), retry_after_s) {
            (429, Some(s)) if s > SHORT_RETRY_AFTER_S => Miss::Cooling,
            (429, _) => Miss::NodeSide,
            // A gateway timeout: the node behind it did not answer in time.
            (504, _) => Miss::NodeSide,
            _ => Miss::Other,
        };
        return Err(RawFailure {
            message: format!("HTTP {}", status.as_u16()),
            retry_after_s,
            miss,
        });
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err(fail("answer too large".into()));
    }
    let bytes = response.bytes().await.map_err(|e| RawFailure {
        miss: if e.is_timeout() {
            Miss::NodeSide
        } else {
            Miss::Other
        },
        message: format!("transport: {e}"),
        retry_after_s: None,
    })?;
    if bytes.len() > MAX_BODY {
        return Err(fail("answer too large".into()));
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| fail("malformed JSON-RPC answer".into()))?;
    if let Some(error) = value.get("error") {
        return Err(fail(
            error["message"]
                .as_str()
                .unwrap_or("JSON-RPC error")
                .chars()
                .take(200)
                .collect(),
        ));
    }
    value["result"]
        .as_str()
        .and_then(|s| s.parse::<Bytes>().ok())
        .ok_or_else(|| fail("answer carried no result".into()))
}

/// L1Read `markPx`, `oraclePx` and `spotPx`.
pub const MARK_PRICE: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000806");
pub const ORACLE_PRICE: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000807");
pub const SPOT_PRICE: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000808");

/// The HyperCore reads that nodes answer with the exchange's newest state, whatever block is asked
/// for (measured: the same block gave a different answer seconds later). Two honest connections can
/// differ on them, so a difference is never a contradiction: the order is judged by the stricter
/// answer instead. Every read not named here is compared exactly.
pub fn follows_the_market(to: Address) -> bool {
    [MARK_PRICE, ORACLE_PRICE, SPOT_PRICE, MARGIN_SUMMARY].contains(&to)
}

/// L1Read `position2`: one account's position in one market.
pub const POSITION: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000813");

/// A usable answer to one of the [`follows_the_market`] reads: a price above zero, or a whole
/// account summary.
pub fn market_answer_is_valid(to: Address, bytes: &[u8]) -> bool {
    if to == MARGIN_SUMMARY {
        crate::reads::hypercore_margin::decode(bytes).is_ok()
    } else {
        follows_the_market(to) && price_in(bytes).is_some()
    }
}

fn price_in(bytes: &[u8]) -> Option<u64> {
    use alloy::sol_types::SolValue;
    u64::abi_decode(bytes).ok().filter(|p| *p > 0)
}

/// What a confirming task checks its pinned reads against.
#[derive(Clone)]
enum Confirm {
    /// No reference established yet: a pinned read refuses.
    NotYet,
    /// Every pinned read must also be answered, identically, here.
    With(RootProvider),
    /// No reference could confirm the pinned block, so the reads are the configured connection's
    /// own, unconfirmed. Nothing disagreed.
    Unavailable,
}

tokio::task_local! {
    /// While set, every pinned read is also asked of the reference connection at the same block,
    /// and a different answer refuses. Set by the HyperCore policy gather for a live action; until
    /// the pinned block is checked it is [`Confirm::NotYet`], which refuses.
    static CONFIRM_WITH: std::cell::RefCell<Confirm>;
    /// Set once any read in this confirming task went ahead without a reference confirming it.
    static UNCONFIRMED: std::cell::Cell<bool>;
    /// The first difference proven at the pinned block, as (plain fact, fact key).
    static CONTRADICTED: std::cell::RefCell<Option<(String, String)>>;
    /// The fact keys a reference re-read and agreed with.
    static AGREED: std::cell::RefCell<Vec<String>>;
}

/// The key of one HyperCore-path read (`input` to `to`), as a pause records the fact that diverged.
pub fn core_fact(to: Address, input: &[u8]) -> String {
    format!("core:{to:#x}:0x{}", alloy::hex::encode(input))
}

/// What a confirming task saw besides its result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Noted {
    /// A read went ahead without a reference confirming it.
    pub unconfirmed: bool,
    /// A reference contradicted a read at the pinned block (the plain fact, and its key), for the
    /// caller to record as a pause.
    pub contradiction: Option<(String, String)>,
    /// The reads (keys) a reference re-read at the pinned block and agreed with: only these can
    /// lift a HyperCore pause.
    pub agreed: Vec<String>,
}

/// Run `f` with reference confirmation of every pinned read (live actions).
pub async fn confirming<F: std::future::Future>(f: F) -> F::Output {
    confirming_noted(f).await.0
}

/// [`confirming`], and what it saw: whether any read went ahead unconfirmed (no reference confirmed
/// its block, or a reference did not answer a read), and the first difference a reference proved.
pub async fn confirming_noted<F: std::future::Future>(f: F) -> (F::Output, Noted) {
    AGREED
        .scope(
            std::cell::RefCell::new(Vec::new()),
            confirming_noted_inner(f),
        )
        .await
}

async fn confirming_noted_inner<F: std::future::Future>(f: F) -> (F::Output, Noted) {
    CONTRADICTED
        .scope(std::cell::RefCell::new(None), async {
            UNCONFIRMED
                .scope(std::cell::Cell::new(false), async {
                    let out = CONFIRM_WITH
                        .scope(std::cell::RefCell::new(Confirm::NotYet), f)
                        .await;
                    let noted = Noted {
                        unconfirmed: UNCONFIRMED.with(std::cell::Cell::get),
                        contradiction: CONTRADICTED.with(|c| c.borrow().clone()),
                        agreed: AGREED.with(|a| a.borrow().clone()),
                    };
                    (out, noted)
                })
                .await
        })
        .await
}

/// Record that a reference contradicted a read at the pinned block (`what`, the plain fact; `fact`,
/// its key). The first one is kept.
pub fn mark_contradicted(what: String, fact: String) {
    let _ = CONTRADICTED.try_with(|c| {
        c.borrow_mut().get_or_insert((what, fact));
    });
}

/// Record that a reference re-read `fact` at the pinned block and agreed.
pub fn mark_agreed(fact: String) {
    let _ = AGREED.try_with(|a| a.borrow_mut().push(fact));
}

/// Record that a read in this confirming task went ahead without a reference confirming it. Nothing
/// outside a confirming task.
pub fn mark_unconfirmed() {
    let _ = UNCONFIRMED.try_with(|u| u.set(true));
}

/// Whether reads are being confirmed in this task.
pub fn confirming_now() -> bool {
    CONFIRM_WITH.try_with(|_| ()).is_ok()
}

/// The task is confirming, but no reference was established: refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferenceNotEstablished;

/// The reference this task confirms against: `Ok(None)` when the task is not confirming, or when no
/// reference could confirm its block; an error when it is confirming but its block was not checked
/// yet.
pub fn confirming_reference() -> Result<Option<RootProvider>, ReferenceNotEstablished> {
    match CONFIRM_WITH.try_with(|r| r.borrow().clone()) {
        Err(_) | Ok(Confirm::Unavailable) => Ok(None),
        Ok(Confirm::With(r)) => Ok(Some(r)),
        Ok(Confirm::NotYet) => Err(ReferenceNotEstablished),
    }
}

/// Set the reference the confirmed reads use (after its block was checked).
pub fn confirm_with(reference: RootProvider) {
    let _ = CONFIRM_WITH.try_with(|r| *r.borrow_mut() = Confirm::With(reference));
}

/// The pinned block was checked on the configured connection, but no reference could confirm it:
/// the reads go ahead unconfirmed.
pub fn confirm_unavailable() {
    let _ = CONFIRM_WITH.try_with(|r| *r.borrow_mut() = Confirm::Unavailable);
    mark_unconfirmed();
}

/// One pinned precompile read, confirmed against the reference when the task is confirming (see
/// [`confirming`]). Only a different answer at the same block refuses; a reference that does not
/// answer leaves the read unconfirmed.
pub async fn pinned_call(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
) -> Result<Bytes, PinnedReadError> {
    pinned_call_passes(ep, to, input, block, true).await
}

/// The lower and the higher answer to one [`follows_the_market`] price: the configured connection's
/// and the reference's. The caller uses whichever is stricter at each place, so an order passes only
/// if it passes with both. Equal when no reference answered (unconfirmed, as any pinned read) or
/// outside a confirming task. A price either side gives as zero or unreadable is an error.
pub async fn pinned_price(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
) -> Result<(u64, u64), PinnedReadError> {
    let pass = SecondPass {
        pause: SECOND_PASS_PAUSE,
        budget: SECOND_PASS_BUDGET,
    };
    let (ours, theirs) = pinned_pair_timed(ep, to, input, block, Some(pass), false).await?;
    let read = |bytes: &Bytes| {
        price_in(bytes).ok_or_else(|| PinnedReadError {
            to,
            block,
            attempts: vec!["the price is zero or unreadable".into()],
            node_side: false,
            differs: false,
        })
    };
    let ours = read(&ours)?;
    let theirs = theirs.as_ref().map_or(Ok(ours), read)?;
    Ok((ours.min(theirs), ours.max(theirs)))
}

/// The answers to one [`POSITION`] read, for a close only: the configured connection's and, where
/// the reference's differs, that one too. A fill between the two reads can make honest connections
/// differ, and a close must not wait on that. Every other caller compares the read exactly.
pub async fn position_for_a_close(
    ep: &PinnedEndpoints<'_>,
    input: Bytes,
    block: u64,
) -> Result<(Bytes, Option<Bytes>), PinnedReadError> {
    let pass = SecondPass {
        pause: SECOND_PASS_PAUSE,
        budget: SECOND_PASS_BUDGET,
    };
    pinned_pair_timed(ep, POSITION, input, block, Some(pass), true).await
}

/// One read at `block` on the primary, then every configured endpoint, with no reference
/// confirmation and no second pass: for a caller that compares the answer itself (issue 264: a
/// node that refuses a HyperCore read at an explicit block number with "out of gas" is passed over
/// for the next one, never taken as the answer).
pub async fn call_at_any_endpoint(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
) -> Result<Bytes, PinnedReadError> {
    pinned_call_unconfirmed(ep, to, input, block, None).await
}

/// [`pinned_call`] without the second pass, for a caller that has its own fallback for a node that
/// cannot serve the pinned read (the portfolio's token metadata falls back to `latest`).
pub async fn pinned_call_single_pass(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
) -> Result<Bytes, PinnedReadError> {
    pinned_call_passes(ep, to, input, block, false).await
}

async fn pinned_call_passes(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
    second_pass: bool,
) -> Result<Bytes, PinnedReadError> {
    let pass = second_pass.then_some(SecondPass {
        pause: SECOND_PASS_PAUSE,
        budget: SECOND_PASS_BUDGET,
    });
    pinned_call_timed(ep, to, input, block, pass).await
}

/// The pause and bound of the one extra pass (`None`: single pass).
#[derive(Debug, Clone, Copy)]
struct SecondPass {
    pause: Duration,
    budget: Duration,
}

async fn pinned_call_timed(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
    second_pass: Option<SecondPass>,
) -> Result<Bytes, PinnedReadError> {
    let refuse = |why: &str| PinnedReadError {
        to,
        block,
        attempts: vec![why.into()],
        node_side: false,
        differs: false,
    };
    match pinned_pair_timed(ep, to, input, block, second_pass, false).await? {
        (ours, None) => Ok(ours),
        // Every account summary read goes through here, so each one gets the stricter figures.
        (ours, Some(theirs)) if to == MARGIN_SUMMARY => {
            crate::reads::hypercore_margin::stricter(&ours, &theirs)
                .ok_or_else(|| refuse("the account summary is unreadable"))
        }
        // A price is read with [`pinned_price`], which hands both answers on.
        (_, Some(_)) => Err(refuse("the market moved between two reads")),
    }
}

/// The configured connection's answer and, for a [`follows_the_market`] read (or with `keep_both`)
/// the reference answered differently, the reference's.
async fn pinned_pair_timed(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
    second_pass: Option<SecondPass>,
    keep_both: bool,
) -> Result<(Bytes, Option<Bytes>), PinnedReadError> {
    let refuse = |why: &str| PinnedReadError {
        to,
        block,
        attempts: vec![why.to_string()],
        node_side: false,
        differs: false,
    };
    // A confirming task without its reference refuses whatever the read says, so it refuses before
    // reading (no second pass).
    let confirm = CONFIRM_WITH.try_with(|r| r.borrow().clone()).ok();
    if matches!(confirm, Some(Confirm::NotYet)) {
        return Err(refuse("Orbit's reference connection was not established"));
    }
    let got = pinned_call_unconfirmed(ep, to, input.clone(), block, second_pass).await?;
    let input_key = input.to_vec();
    let Some(confirm) = confirm else {
        return Ok((got, None));
    };
    let reference = match confirm {
        Confirm::NotYet => {
            return Err(refuse("Orbit's reference connection was not established"));
        }
        Confirm::Unavailable => return Ok((got, None)),
        Confirm::With(reference) => reference,
    };
    let want = tokio::time::timeout(
        PER_TRY,
        reference
            .call(TransactionRequest::default().to(to).input(input.into()))
            .block(block.into()),
    )
    .await;
    match want {
        Ok(Ok(bytes)) if bytes == got => {
            mark_agreed(core_fact(to, &input_key));
            Ok((bytes, None))
        }
        // Neither agreed nor contradicted: both answers go on to the caller.
        Ok(Ok(bytes)) if !bytes.is_empty() && (keep_both || follows_the_market(to)) => {
            tracing::info!(%to, block, ours = %got, reference = %bytes, "two answers to one read; the stricter one counts");
            Ok((got, Some(bytes)))
        }
        // `0x` is a node that does not serve this read (as above): no answer.
        Ok(Ok(bytes)) if !bytes.is_empty() => {
            mark_contradicted(
                format!(
                    "a HyperCore read for this order differs from Orbit's reference connection \
                     at block {block}"
                ),
                core_fact(to, &input_key),
            );
            Err(PinnedReadError {
                differs: true,
                ..refuse("differs from Orbit's reference connection")
            })
        }
        _ => {
            tracing::debug!(%to, block, "the reference did not answer a pinned read; unconfirmed");
            mark_unconfirmed();
            Ok((got, None))
        }
    }
}

/// One pinned precompile read. The primary provider first; on any error, every configured endpoint
/// once, same call, same block. When every attempt failed only node-side, the whole pass once more
/// after [`SECOND_PASS_PAUSE`], same block, bounded by [`SECOND_PASS_BUDGET`].
async fn pinned_call_unconfirmed(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: Bytes,
    block: u64,
    second_pass: Option<SecondPass>,
) -> Result<Bytes, PinnedReadError> {
    // Each pass is boxed, so the two passes and the budget timer add a pointer each to every
    // order-path read, not a copy of the pass's state.
    let first = match Box::pin(one_pass(ep, to, &input, block, "")).await {
        Ok(bytes) => return Ok(bytes),
        Err(first) => first,
    };
    let only_node_side = |misses: &[(String, Miss)]| misses.iter().all(|(_, m)| *m != Miss::Other);
    let words = |misses: Vec<(String, Miss)>| misses.into_iter().map(|(a, _)| a);
    let Some(timing) = second_pass.filter(|_| only_node_side(&first)) else {
        return Err(PinnedReadError {
            to,
            block,
            node_side: false,
            differs: false,
            attempts: words(first).collect(),
        });
    };
    tracing::debug!(%to, block, "every endpoint failed node-side; one more pass after a pause");
    tokio::time::sleep(timing.pause).await;
    let second = match tokio::time::timeout(
        timing.budget,
        Box::pin(one_pass(ep, to, &input, block, "again, ")),
    )
    .await
    {
        Ok(Ok(bytes)) => return Ok(bytes),
        Ok(Err(second)) => second,
        Err(_) => vec![("again: timed out".to_string(), Miss::NodeSide)],
    };
    let node_side = only_node_side(&second);
    Err(PinnedReadError {
        to,
        block,
        attempts: words(first).chain(words(second)).collect(),
        node_side,
        differs: false,
    })
}

/// One pass over the primary, then every configured endpoint, at `block`.
/// Each failed attempt is labelled (`prefix` names the pass) and classified.
async fn one_pass(
    ep: &PinnedEndpoints<'_>,
    to: Address,
    input: &Bytes,
    block: u64,
    prefix: &str,
) -> Result<Bytes, Vec<(String, Miss)>> {
    let mut attempts = Vec::new();
    let primary = tokio::time::timeout(
        PER_TRY,
        ep.primary
            .call(
                TransactionRequest::default()
                    .to(to)
                    .input(input.clone().into()),
            )
            .block(block.into()),
    )
    .await;
    match primary {
        Ok(Ok(bytes)) if !bytes.is_empty() => return Ok(bytes),
        // Every L1Read precompile answers ABI data; `0x` means this node does
        // not serve it, so the next endpoint is asked.
        Ok(Ok(_)) => attempts.push((format!("{prefix}primary: empty answer"), Miss::NodeSide)),
        Ok(Err(e)) => {
            let words = crate::redact::no_urls(&e.to_string());
            let miss = if node_side_words(&words) {
                Miss::NodeSide
            } else {
                Miss::Other
            };
            attempts.push((format!("{prefix}primary: {words}"), miss));
        }
        Err(_) => attempts.push((format!("{prefix}primary: timed out"), Miss::NodeSide)),
    }
    let Some(client) = client() else {
        attempts.push((format!("{prefix}failover client unavailable"), Miss::Other));
        return Err(attempts);
    };
    let now = now_s();
    for (i, url) in ep.urls.iter().enumerate() {
        let label = format!("{prefix}endpoint {}", i + 1);
        if let Some(dir) = ep.cooldown_dir
            && let Some(until) = active_cooldown(dir, url, now)
        {
            attempts.push((
                format!("{label}: rate limited for {} more s", until - now),
                Miss::Cooling,
            ));
            continue;
        }
        match raw_eth_call(&client, url, to, input, block).await {
            Ok(bytes) if !bytes.is_empty() => return Ok(bytes),
            Ok(_) => attempts.push((format!("{label}: empty answer"), Miss::NodeSide)),
            Err(failure) => {
                if let (Some(dir), Some(seconds)) = (ep.cooldown_dir, failure.retry_after_s) {
                    let _ = remember_cooldown(dir, url, now + seconds);
                }
                attempts.push((
                    format!("{label}: {}", crate::redact::no_urls(&failure.message)),
                    failure.miss,
                ));
            }
        }
    }
    Err(attempts)
}

/// One endpoint's answer to the health probe.
///
/// `ok` is true only when the endpoint answered the order path's own read (block-pinned, at the
/// block an order pins to) for a block older than its own newest one. `status` says which case it
/// is:
/// - `ok`: it served the pinned read for a past block;
/// - `not_served`: it answered as a node that can't run the read at that
///   block (out of gas, an empty answer): the fault where a pinned read moves on to
///   the next connection, and orders are refused when none can;
/// - `not_tested_yet`: it answered, but the block was its own newest, so a
///   past block was not tested;
/// - `failed`: anything else (no answer, an error, behind the block).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EndpointProbe {
    pub endpoint: usize,
    pub ok: bool,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Plain words for anything but `ok`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<&'static str>,
}

/// The words for an endpoint that can't serve the order path's pinned read, by what the others
/// answered: a pinned read asks each connection in turn, so one that works is enough.
pub const OTHER_WORKS_NOTE: &str = "This connection can't answer right now. Orbit uses your other \
     connection instead, so orders still go through it. If this lasts, replace this connection.";
pub const OTHER_UNTESTED_NOTE: &str = "This connection can't answer right now, and your other \
     connection isn't fully tested yet. Check again in a moment.";
pub const NONE_WORKS: &str = "None of your connections can answer right now, so Orbit can't place \
     orders until one can. That includes most orders that close a position. If this lasts, replace a \
     connection.";
const NOT_TESTED_NOTE: &str = "This connection answered at its own newest block, so reading a \
     past block wasn't tested yet. Check again in a moment.";
const FAILED_NOTE: &str = "This connection didn't answer the check just now.";

/// The read the probe makes: the order path's margin summary for `account`
/// (dex 0, as the limits check reads it); without an account (no Safe on
/// this network yet), the earlier probe's `tokenInfo(0)`.
pub fn order_read(account: Option<Address>) -> (Address, Bytes) {
    use alloy::sol_types::SolValue;
    match account.filter(|a| !a.is_zero()) {
        Some(a) => (
            crate::reads::hypercore_margin::MARGIN_SUMMARY,
            crate::reads::hypercore_margin::summary_input(0, a),
        ),
        None => (TOKEN_INFO, Bytes::from(0u32.abi_encode())),
    }
}

/// Checks that "works for perps" holds: the block is the one an order pins to
/// ([`crate::onboard::reference_rpc::pin_to_reference`]), and each configured endpoint is asked, on
/// its own, the order path's read ([`order_read`]) at it, through the same pass a pinned read
/// makes. An endpoint that serves precompile reads only at `latest` shows `not_served`.
pub async fn probe_endpoints(
    primary: &RootProvider,
    chain: &str,
    urls: &[String],
    account: Option<Address>,
) -> Result<(u64, Vec<EndpointProbe>), String> {
    let block = crate::onboard::reference_rpc::pin_to_reference(primary, chain, None)
        .await
        .map_err(|e| crate::redact::no_urls(&e))?
        .block;
    let (to, input) = order_read(account);
    let mut rows = futures::future::join_all(
        urls.iter()
            .enumerate()
            .map(|(i, url)| probe_one(i + 1, url, to, &input, block)),
    )
    .await;
    let note = not_served_note(&rows);
    for row in rows.iter_mut().filter(|r| r.status == "not_served") {
        row.note = Some(note);
    }
    Ok((block, rows))
}

async fn probe_one(
    endpoint: usize,
    url: &str,
    to: Address,
    input: &Bytes,
    block: u64,
) -> EndpointProbe {
    let row =
        |status: &'static str, error: Option<String>, note: Option<&'static str>| EndpointProbe {
            endpoint,
            ok: status == "ok",
            status,
            error,
            note,
        };
    let Ok(provider) = crate::chain::provider_from_endpoints(&[url.to_string()], "rpc_urls") else {
        return row(
            "failed",
            Some("not a usable address".into()),
            Some(FAILED_NOTE),
        );
    };
    let ep = PinnedEndpoints {
        primary: &provider,
        urls: &[],
        cooldown_dir: None,
    };
    match Box::pin(one_pass(&ep, to, input, block, "")).await {
        Ok(_) => {
            let head = tokio::time::timeout(PER_TRY, provider.get_block_number())
                .await
                .ok()
                .and_then(Result::ok);
            match head {
                Some(head) if head > block => row("ok", None, None),
                _ => row("not_tested_yet", None, Some(NOT_TESTED_NOTE)),
            }
        }
        Err(misses) => {
            let words = misses
                .iter()
                .map(|(w, _)| w.strip_prefix("primary: ").unwrap_or(w).to_string())
                .collect::<Vec<_>>()
                .join("; ");
            let served_nothing = !misses.is_empty()
                && misses.iter().all(|(w, m)| {
                    // Only the node's own "can't run it here": out of gas or
                    // an empty answer. A timeout or a rate limit says nothing
                    // about pinned reads.
                    let w = w.to_ascii_lowercase();
                    *m == Miss::NodeSide
                        && (w.contains("out of gas")
                            || w.contains("outofgas")
                            || w.contains("empty answer"))
                });
            if served_nothing {
                // The note depends on the other rows: `probe_endpoints` adds it.
                row("not_served", Some(words), None)
            } else {
                row("failed", Some(words), Some(FAILED_NOTE))
            }
        }
    }
}

/// The pinned-read check for a connection list about to be saved (`record_rpc_profile`, the owner
/// page). HyperEVM only (`None` elsewhere). It never refuses by itself: it is a measurement, and
/// its rows say which endpoint can't serve orders.
pub async fn check_connections(
    chain: &str,
    urls: &[String],
    account: Option<Address>,
) -> Option<serde_json::Value> {
    if crate::chain::chain_id_for(chain) != Some(999) || urls.is_empty() {
        return None;
    }
    let primary = crate::chain::provider_from_endpoints(urls, "rpc_urls").ok()?;
    Some(
        match probe_endpoints(&primary, chain, urls, account).await {
            Ok((block, rows)) => probe_body(block, rows),
            Err(e) => json!({"error": e}),
        },
    )
}

/// The probe as `health_check` and the list checks show it: the block, the
/// rows, and, when an endpoint can't serve the pinned read, `not_served`
/// (1-based places) and `note` in plain words.
pub fn probe_body(block: u64, rows: Vec<EndpointProbe>) -> serde_json::Value {
    let not_served: Vec<usize> = rows
        .iter()
        .filter(|r| r.status == "not_served")
        .map(|r| r.endpoint)
        .collect();
    let note = (!not_served.is_empty()).then(|| not_served_sentence(&not_served, &rows));
    let mut body = json!({"block": block, "endpoints": rows});
    if let Some(note) = note {
        body["not_served"] = json!(not_served);
        body["note"] = json!(note);
    }
    body
}

/// The note for an endpoint that isn't served, from every row of the same check.
fn not_served_note(rows: &[EndpointProbe]) -> &'static str {
    let any = |status| rows.iter().any(|r| r.status == status);
    if any("ok") {
        OTHER_WORKS_NOTE
    } else if any("not_tested_yet") {
        OTHER_UNTESTED_NOTE
    } else {
        NONE_WORKS
    }
}

/// The same for the whole list, naming the connections (1-based places) that aren't served.
fn not_served_sentence(places: &[usize], rows: &[EndpointProbe]) -> String {
    let note = not_served_note(rows);
    let list = places
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let many = if places.len() == 1 { "" } else { "s" };
    note.replace("This connection", &format!("Connection{many} {list}"))
        .replace("this connection", &format!("connection{many} {list}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn only_orbits_own_node_side_mark_counts() {
        assert!(node_side_text(
            "Core margin observation unavailable: [node-side] precompile failed: out of gas"
        ));
        assert!(!node_side_text(
            "Core margin observation unavailable: precompile failed: provider says [node-side] precompile failed: x"
        ));
        assert!(!node_side_text("Info API: [node-side] something"));
        assert!(!node_side_text("precompile failed: out of gas"));
    }

    /// A JSON-RPC endpoint that records the block of every `eth_call` and
    /// answers per `mode`: "ok" (32-byte word 7), "oog" (PrecompileOutOfGas),
    /// "429" (rate limit, Retry-After when `retry` is set), "empty" (`0x`, a
    /// node without the precompiles), "noblock" (a lagging node without the
    /// pinned block), "oog2" (out of gas for the first two `eth_call`s,
    /// then "ok"), "ok9" (a different 32-byte word, 9), "slow" (answers "ok"
    /// after 1 s), "oog_slow" (out of gas twice, then answers after 3 s),
    /// "504" (a gateway timeout), "500" (a server error).
    pub(crate) async fn rpc(
        mode: &'static str,
        retry: Option<&'static str>,
    ) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let log = log.clone();
                async move {
                    use axum::response::IntoResponse;
                    let mut calls = 0;
                    if req["method"] == "eth_call" {
                        let mut log = log.lock().unwrap();
                        log.push(req["params"][1].as_str().unwrap_or("?").to_owned());
                        calls = log.len();
                    }
                    if req["method"] == "eth_blockNumber" {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":"0x64"})).into_response();
                    }
                    let mode = match mode {
                        "oog2" | "oog_slow" if calls <= 2 => "oog",
                        "oog2" => "ok",
                        "oog_slow" => {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                            "ok"
                        }
                        "slow" => {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            "ok"
                        }
                        other => other,
                    };
                    match mode {
                        "504" => (axum::http::StatusCode::GATEWAY_TIMEOUT, "gateway timeout").into_response(),
                        "500" => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "oops").into_response(),
                        "ok9" => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":format!("0x{}", "00".repeat(31) + "09")})).into_response(),
                        "ok" => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":format!("0x{}", "00".repeat(31) + "07")})).into_response(),
                        "oog" => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"PrecompileOutOfGas"}})).into_response(),
                        "empty" => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":"0x"})).into_response(),
                        "noblock" => axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"header not found"}})).into_response(),
                        _ => {
                            let mut response = (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down").into_response();
                            if let Some(s) = retry {
                                response.headers_mut().insert(axum::http::header::RETRY_AFTER, s.parse().unwrap());
                            }
                            response
                        }
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen, server)
    }

    #[tokio::test]
    async fn a_pinned_read_fails_over_at_the_same_block_and_keeps_each_error() {
        let (bad, bad_seen, s1) = rpc("oog", None).await;
        let (good, good_seen, s2) = rpc("ok", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test").unwrap();
        let urls = vec![bad.clone(), good.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let to = TOKEN_INFO;
        let got = pinned_call(&ep, to, Bytes::from(vec![0u8; 32]), 100)
            .await
            .unwrap();
        assert_eq!(got.len(), 32);
        assert_eq!(got[31], 7);
        for block in bad_seen
            .lock()
            .unwrap()
            .iter()
            .chain(good_seen.lock().unwrap().iter())
        {
            assert_eq!(
                block, "0x64",
                "every attempt is pinned to the same block, never latest"
            );
        }
        // Every endpoint failing keeps every endpoint's own words.
        let urls = vec![bad.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let err = pinned_call(&ep, to, Bytes::from(vec![0u8; 32]), 100)
            .await
            .unwrap_err();
        assert_eq!(err.block, 100);
        // Out of gas everywhere is node-side: both passes are kept.
        assert_eq!(err.attempts.len(), 4);
        assert!(err.node_side);
        assert!(
            err.attempts
                .iter()
                .all(|a| a.contains("PrecompileOutOfGas")),
            "{err}"
        );
        assert!(
            !err.to_string().contains("127.0.0.1"),
            "URLs are redacted: {err}"
        );
        s1.abort();
        s2.abort();
    }

    #[tokio::test]
    async fn a_rate_limit_with_retry_after_is_shared_through_the_state_dir() {
        let dir = tempfile::tempdir().unwrap();
        let (limited, limited_seen, s1) = rpc("429", Some("30")).await;
        let (good, _, s2) = rpc("ok", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&limited), "test").unwrap();
        let urls = vec![limited.clone(), good.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: Some(dir.path()),
        };
        pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap();
        let after_first = limited_seen.lock().unwrap().len();
        assert!(cooling_until(dir.path(), &limited).is_some_and(|t| t > now_s()));
        // A second process (same state dir) skips the cooling endpoint's raw retry.
        let err_free = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap();
        assert_eq!(err_free[31], 7);
        assert_eq!(
            limited_seen.lock().unwrap().len(),
            after_first + 1,
            "only the primary attempt reached the cooling endpoint"
        );
        s1.abort();
        s2.abort();
    }

    #[tokio::test]
    async fn a_rate_limit_without_retry_after_waits_for_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (limited, _, s1) = rpc("429", None).await;
        let (good, _, s2) = rpc("ok", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&limited), "test").unwrap();
        let urls = vec![limited.clone(), good];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: Some(dir.path()),
        };
        pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap();
        assert!(cooling_until(dir.path(), &limited).is_none());
        s1.abort();
        s2.abort();
    }

    /// A HyperEVM endpoint whose head is `head`. `latest_only`: it answers HyperCore precompile
    /// reads at `latest` or at its own head, and at any older block with "out of gas: gas exhausted
    /// during precompiled contract execution". Records each `eth_call`'s (to, block).
    pub(crate) async fn hl_rpc(
        head: u64,
        latest_only: bool,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let log = log.clone();
                async move {
                    let tag = |v: &Value| match v.as_str() {
                        Some("latest") | None => head,
                        Some(h) => u64::from_str_radix(h.trim_start_matches("0x"), 16).unwrap(),
                    };
                    let b = |n: u8| format!("0x{}", format!("{n:02x}").repeat(32));
                    let result = match req["method"].as_str().unwrap_or("") {
                        "eth_chainId" => json!("0x3e7"),
                        "eth_blockNumber" => json!(format!("{head:#x}")),
                        "eth_getBlockByNumber" => {
                            let n = tag(&req["params"][0]);
                            if n > head {
                                Value::Null
                            } else {
                                json!({"number":format!("{n:#x}"),"hash":b(1),"parentHash":b(2),
                                "sha3Uncles":b(0),"miner":format!("0x{}", "00".repeat(20)),"stateRoot":b(0),
                                "transactionsRoot":b(0),"receiptsRoot":b(0),"logsBloom":format!("0x{}","00".repeat(256)),
                                "difficulty":"0x0","gasLimit":"0x1c9c380","gasUsed":"0x0",
                                "timestamp":format!("{:#x}", now_s()),"extraData":"0x","mixHash":b(0),
                                "nonce":"0x0000000000000000","transactions":[],"uncles":[]})
                            }
                        }
                        "eth_call" => {
                            let at = req["params"][1].as_str().unwrap_or("latest").to_string();
                            log.lock().unwrap().push((
                                req["params"][0]["to"].as_str().unwrap_or("").to_string(),
                                at.clone(),
                            ));
                            if latest_only && tag(&req["params"][1]) < head {
                                return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32603,
                                    "message":"out of gas: gas exhausted during precompiled contract execution"}}));
                            }
                            json!(format!("0x{}", "00".repeat(31) + "07"))
                        }
                        _ => Value::Null,
                    };
                    axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen, server)
    }

    /// An endpoint that answers precompile reads at its head but not pinned to the order's block is
    /// named: the probe makes the order path's read, the margin summary, at the block an order pins
    /// to (the reference's head), on each endpoint on its own.
    #[tokio::test]
    async fn the_probe_reads_like_an_order_and_names_an_endpoint_that_serves_only_latest() {
        let (reference, _, r) = hl_rpc(98, false).await;
        crate::onboard::reference_rpc::set_test_references(vec![reference]);
        let (latest_only, latest_seen, s1) = hl_rpc(100, true).await;
        let (good, good_seen, s2) = hl_rpc(100, false).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&latest_only), "test")
                .unwrap();
        let safe = Address::repeat_byte(0x5a);
        let (block, rows) = probe_endpoints(&primary, "hyperevm", &[latest_only, good], Some(safe))
            .await
            .unwrap();
        assert_eq!(
            block, 98,
            "the block an order pins to: the reference's head"
        );
        assert_eq!(rows[0].status, "not_served", "{rows:?}");
        assert!(!rows[0].ok);
        assert_eq!(rows[0].note, Some(OTHER_WORKS_NOTE));
        assert!(
            rows[0].error.as_deref().unwrap().contains("out of gas"),
            "{rows:?}"
        );
        assert_eq!(
            rows[1],
            EndpointProbe {
                endpoint: 2,
                ok: true,
                status: "ok",
                error: None,
                note: None
            }
        );
        let margin = format!("{:#x}", crate::reads::hypercore_margin::MARGIN_SUMMARY);
        for (to, at) in latest_seen
            .lock()
            .unwrap()
            .iter()
            .chain(good_seen.lock().unwrap().iter())
        {
            assert_eq!(to, &margin, "the order path's own read");
            assert_eq!(at, "0x62", "pinned to the order's block, never latest");
        }
        crate::onboard::reference_rpc::set_test_references(vec![]);
        r.abort();
        s1.abort();
        s2.abort();
    }

    /// At the endpoint's own newest block a past block is not tested, so it is not called ok; the
    /// `tokenInfo(0)` read stays for a network without a Safe yet; a list check says it in plain
    /// words.
    #[tokio::test]
    async fn a_read_at_the_endpoints_own_head_is_not_tested_yet() {
        crate::onboard::reference_rpc::set_test_references(vec![]);
        let (latest_only, seen, s1) = hl_rpc(100, true).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&latest_only), "test")
                .unwrap();
        let (block, rows) = probe_endpoints(
            &primary,
            "hyperevm",
            std::slice::from_ref(&latest_only),
            None,
        )
        .await
        .unwrap();
        assert_eq!(block, 100);
        assert_eq!(rows[0].status, "not_tested_yet");
        assert!(!rows[0].ok);
        assert_eq!(seen.lock().unwrap()[0].0, format!("{TOKEN_INFO:#x}"));
        s1.abort();
    }

    /// What is said about a connection that isn't served follows from the others, and is what a
    /// pinned read over the same list then does.
    #[tokio::test]
    async fn the_note_says_what_an_order_does_with_the_other_connections() {
        for (second, note, served) in [
            (Some((100, false)), OTHER_WORKS_NOTE, true),
            (Some((98, false)), OTHER_UNTESTED_NOTE, true),
            (Some((100, true)), NONE_WORKS, false),
            (None, NONE_WORKS, false),
        ] {
            let (reference, _, r) = hl_rpc(98, false).await;
            crate::onboard::reference_rpc::set_test_references(vec![reference]);
            let (latest_only, _, s1) = hl_rpc(100, true).await;
            let mut urls = vec![latest_only];
            let mut servers = vec![r, s1];
            if let Some((head, only_latest)) = second {
                let (url, _, server) = hl_rpc(head, only_latest).await;
                urls.push(url);
                servers.push(server);
            }
            let primary = crate::chain::provider_from_endpoints(&urls[..1], "test").unwrap();
            let safe = Address::repeat_byte(0x5a);
            let (block, rows) = probe_endpoints(&primary, "hyperevm", &urls, Some(safe))
                .await
                .unwrap();
            assert_eq!(rows[0].status, "not_served", "{rows:?}");
            assert_eq!(rows[0].note, Some(note), "{rows:?}");
            let ep = PinnedEndpoints {
                primary: &primary,
                urls: &urls,
                cooldown_dir: None,
            };
            let (to, input) = order_read(Some(safe));
            let read = pinned_call_single_pass(&ep, to, input, block).await;
            assert_eq!(read.is_ok(), served, "{read:?}");
            let body = probe_body(block, rows);
            let said = body["note"].as_str().unwrap();
            assert_eq!(
                said.contains("orders still go through"),
                note == OTHER_WORKS_NOTE
            );
            assert_eq!(
                said.contains("can't place orders until one can"),
                !served,
                "{said}"
            );
            crate::onboard::reference_rpc::set_test_references(vec![]);
            servers.iter().for_each(|s| s.abort());
        }
    }

    #[tokio::test]
    async fn a_list_check_names_the_connection_that_cant_serve_orders() {
        let (reference, _, r) = hl_rpc(98, false).await;
        crate::onboard::reference_rpc::set_test_references(vec![reference]);
        let (good, _, s1) = hl_rpc(100, false).await;
        let (latest_only, _, s2) = hl_rpc(100, true).await;
        let body = check_connections(
            "hyperevm",
            &[good.clone(), latest_only],
            Some(Address::repeat_byte(1)),
        )
        .await
        .unwrap();
        assert_eq!(body["not_served"], json!([2]), "{body}");
        let note = body["note"].as_str().unwrap();
        assert_eq!(
            note,
            "Connection 2 can't answer right now. Orbit uses your other connection instead, so \
             orders still go through it. If this lasts, replace connection 2."
        );
        assert!(
            !body.to_string().contains("127.0.0.1"),
            "never an address: {body}"
        );
        assert!(check_connections("base", &[good], None).await.is_none());
        crate::onboard::reference_rpc::set_test_references(vec![]);
        r.abort();
        s1.abort();
        s2.abort();
    }

    /// A stored cooldown is honoured only inside the bound a server may ask for. A corrupt file,
    /// `u64::MAX` or a far-future time never blocks failover.
    #[tokio::test]
    async fn an_out_of_range_or_corrupt_cooldown_never_blocks_failover() {
        let (bad, _, s1) = rpc("oog", None).await;
        let (good, good_seen, s2) = rpc("ok", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test").unwrap();
        let urls = vec![good.clone()];
        for stored in [
            b"not json".to_vec(),
            format!("{{\"until_unix\": {}}}", u64::MAX).into_bytes(),
            format!(
                "{{\"until_unix\": {}}}",
                now_s() + MAX_RETRY_AFTER_S + 3_600
            )
            .into_bytes(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = cooldown_path(dir.path(), &good);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &stored).unwrap();
            let ep = PinnedEndpoints {
                primary: &primary,
                urls: &urls,
                cooldown_dir: Some(dir.path()),
            };
            let before = good_seen.lock().unwrap().len();
            let got = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
                .await
                .unwrap();
            assert_eq!(got[31], 7);
            assert_eq!(
                good_seen.lock().unwrap().len(),
                before + 1,
                "the endpoint is still asked despite {}",
                String::from_utf8_lossy(&stored)
            );
        }
        s1.abort();
        s2.abort();
    }

    /// An empty `0x` answer (no precompile on that node) is a failed attempt, so failover continues
    /// and the detail is kept.
    #[tokio::test]
    async fn an_empty_answer_is_a_failed_attempt_and_failover_continues() {
        let (empty, _, s1) = rpc("empty", None).await;
        let (good, _, s2) = rpc("ok", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&empty), "test").unwrap();
        let urls = vec![empty.clone(), good];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let got = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap();
        assert_eq!(got[31], 7);
        let urls = vec![empty];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let err = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap_err();
        assert_eq!(
            err.attempts,
            vec![
                "primary: empty answer",
                "endpoint 1: empty answer",
                "again, primary: empty answer",
                "again, endpoint 1: empty answer"
            ]
        );
        assert!(err.node_side);
        s1.abort();
        s2.abort();
    }

    /// An endpoint that does not have the pinned block yet is an error and the next endpoint is
    /// asked at the same block; its answer is never taken as a value.
    #[tokio::test]
    async fn an_endpoint_without_the_pinned_block_fails_over_never_stale() {
        let (lagging, lagging_seen, s1) = rpc("noblock", None).await;
        let (good, good_seen, s2) = rpc("ok", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&lagging), "test").unwrap();
        let urls = vec![lagging.clone(), good];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let got = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap();
        assert_eq!(got[31], 7);
        assert!(
            lagging_seen
                .lock()
                .unwrap()
                .iter()
                .chain(good_seen.lock().unwrap().iter())
                .all(|b| b == "0x64")
        );
        let urls = vec![lagging];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let err = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap_err();
        // A missing block is not node-side: no second pass.
        assert_eq!(err.attempts.len(), 2);
        assert!(!err.node_side);
        assert!(
            err.attempts.iter().all(|a| a.contains("header not found")),
            "{err}"
        );
        s1.abort();
        s2.abort();
    }

    /// A provider whose nodes answer out of gas the first time is asked once more after a pause, at
    /// the same block, and its answer is taken.
    #[tokio::test]
    async fn an_out_of_gas_pass_is_retried_once_after_a_pause_at_the_same_block() {
        let (flaky, seen, s1) = rpc("oog2", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&flaky), "test").unwrap();
        let urls = vec![flaky.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let started = std::time::Instant::now();
        let got = pinned_call(&ep, TOKEN_INFO, Bytes::from(vec![0u8; 32]), 100)
            .await
            .expect("the second pass answers");
        assert_eq!(got[31], 7);
        assert!(
            started.elapsed() >= SECOND_PASS_PAUSE,
            "the second pass waits for the pause"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.len(),
            3,
            "two failed attempts, then one retry: {seen:?}"
        );
        assert!(seen.iter().all(|b| b == "0x64"), "same block: {seen:?}");
        s1.abort();
    }

    /// Out of gas on every endpoint, on both passes, is node-side; the order path refuses it as
    /// `check_unavailable` (retry), never as `policy_evaluation_failed`.
    #[tokio::test]
    async fn out_of_gas_on_both_passes_refuses_as_check_unavailable() {
        let (bad, seen, s1) = rpc("oog", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test").unwrap();
        let urls = vec![bad.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let started = std::time::Instant::now();
        let err = pinned_call(&ep, TOKEN_INFO, Bytes::from(vec![0u8; 32]), 100)
            .await
            .unwrap_err();
        let took = started.elapsed();
        assert!(err.node_side, "{err}");
        assert!(took >= SECOND_PASS_PAUSE, "one pause");
        assert!(
            took < SECOND_PASS_PAUSE + SECOND_PASS_BUDGET + PER_TRY * 2,
            "bounded: {took:?}"
        );
        assert!(
            err.attempts.iter().any(|a| a.starts_with("again, ")),
            "{err}"
        );
        assert!(!err.to_string().contains("127.0.0.1"), "{err}");
        assert!(seen.lock().unwrap().iter().all(|b| b == "0x64"));
        #[cfg(feature = "write")]
        {
            use crate::pipeline::reference_unavailable as ru;
            let refusal = ru::core_read_refusal(&err).expect("node-side refuses as a read miss");
            let policy = crate::pipeline::policy_error_value(ru::core_read_refusal(&err).unwrap());
            assert_eq!(policy["rule"], ru::CORE_READ_RULE);
            assert_eq!(policy["explanation"], ru::CORE_READ_SENTENCE);
            assert!(
                policy.get("error").is_none(),
                "not policy_evaluation_failed: {policy}"
            );
            let mcp = crate::tools::write_tools::map_exec_error_payload(refusal);
            assert_eq!(mcp.message, ru::CORE_READ_SENTENCE);
            let data = mcp.data.unwrap();
            assert_eq!(data["code"], "check_unavailable");
            assert_eq!(data["retry"], true);
            assert_eq!(data["rule"], ru::CORE_READ_RULE);
            assert!(!mcp.message.contains("limits"), "never the owner's limits");
        }
        s1.abort();
    }

    /// A pass with any failure that is not node-side (here a node without the pinned block) is not
    /// made again, and is not a read miss.
    #[tokio::test]
    async fn a_pass_with_a_failure_that_is_not_node_side_is_not_retried() {
        let (bad, bad_seen, s1) = rpc("oog", None).await;
        let (lagging, lagging_seen, s2) = rpc("noblock", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test").unwrap();
        let urls = vec![lagging];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let started = std::time::Instant::now();
        let err = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .unwrap_err();
        assert!(
            started.elapsed() < SECOND_PASS_PAUSE,
            "no pause, no second pass"
        );
        assert!(!err.node_side);
        assert_eq!(err.attempts.len(), 2, "{err}");
        assert_eq!(lagging_seen.lock().unwrap().len(), 1);
        assert!(!bad_seen.lock().unwrap().is_empty());
        #[cfg(feature = "write")]
        assert!(crate::pipeline::reference_unavailable::core_read_refusal(&err).is_none());
        s1.abort();
        s2.abort();
    }

    /// A rate limit that asks for a long wait does not stop the second pass for the others, and
    /// that endpoint is not asked again until then.
    #[tokio::test]
    async fn a_long_rate_limit_is_skipped_on_the_second_pass() {
        let dir = tempfile::tempdir().unwrap();
        let (flaky, _, s1) = rpc("oog2", None).await;
        let (limited, limited_seen, s2) = rpc("429", Some("30")).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&flaky), "test").unwrap();
        let urls = vec![limited];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: Some(dir.path()),
        };
        let err = pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100)
            .await
            .expect_err("the primary is out of gas on both passes");
        // The 429 endpoint is asked once only, never on the second pass.
        assert_eq!(limited_seen.lock().unwrap().len(), 1);
        assert!(err.node_side, "{err}");
        assert!(
            err.attempts
                .iter()
                .any(|a| a.starts_with("again, endpoint 1: rate limited for")),
            "the second pass was made and skipped the cooling endpoint: {err}"
        );
        s1.abort();
        s2.abort();
    }

    /// A timeout, a short Retry-After and a gateway timeout are node-side; a long Retry-After is a
    /// cooldown; a server error is not node-side.
    #[tokio::test]
    async fn timeouts_short_rate_limits_and_gateway_timeouts_are_node_side() {
        let (slow, _, s1) = rpc("slow", None).await;
        let (short, _, s2) = rpc("429", Some("1")).await;
        let (long, _, s3) = rpc("429", Some("30")).await;
        let (gateway, _, s4) = rpc("504", None).await;
        let (broken, _, s5) = rpc("500", None).await;
        let quick = reqwest::Client::builder()
            .timeout(Duration::from_millis(200))
            .build()
            .unwrap();
        let input = Bytes::new();
        let miss = |r: Result<Bytes, RawFailure>| r.err().map(|f| f.miss);
        assert_eq!(
            miss(raw_eth_call(&quick, &slow, TOKEN_INFO, &input, 100).await),
            Some(Miss::NodeSide)
        );
        let client = client().unwrap();
        for (url, want) in [
            (&short, Miss::NodeSide),
            (&long, Miss::Cooling),
            (&gateway, Miss::NodeSide),
            (&broken, Miss::Other),
        ] {
            assert_eq!(
                miss(raw_eth_call(&client, url, TOKEN_INFO, &input, 100).await),
                Some(want),
                "{url}"
            );
        }
        for server in [s1, s2, s3, s4, s5] {
            server.abort();
        }
    }

    /// A rate limit is told by its status or words, never by the digits 429 inside other text.
    #[test]
    fn a_rate_limit_is_told_by_status_or_words_not_digits() {
        assert!(node_side_words("HTTP error 429 with body: slow down"));
        assert!(node_side_words("Too Many Requests"));
        assert!(node_side_words("HTTP error 504 with body: gateway"));
        assert!(node_side_words(
            "out of gas: gas exhausted during precompiled contract execution: 50000000"
        ));
        assert!(!node_side_words("execution reverted: 0x4290aa"));
        assert!(!node_side_words("header not found for block 4291"));
    }

    /// A second pass that outruns its budget ends as "again: timed out", still node-side.
    #[tokio::test]
    async fn a_second_pass_past_its_budget_ends_node_side() {
        let (flaky, _, s1) = rpc("oog_slow", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&flaky), "test").unwrap();
        let urls = vec![flaky.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let started = std::time::Instant::now();
        let err = pinned_call_timed(
            &ep,
            TOKEN_INFO,
            Bytes::new(),
            100,
            Some(SecondPass {
                pause: Duration::from_millis(10),
                budget: Duration::from_millis(300),
            }),
        )
        .await
        .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "bounded by the budget"
        );
        assert_eq!(
            err.attempts.last().map(String::as_str),
            Some("again: timed out")
        );
        assert!(err.node_side, "{err}");
        s1.abort();
    }

    /// A confirming task without its reference refuses before reading: no read, no pause.
    #[tokio::test]
    async fn no_reference_refuses_before_reading() {
        let (bad, seen, s1) = rpc("oog", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test").unwrap();
        let urls = vec![bad.clone()];
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &urls,
            cooldown_dir: None,
        };
        let started = std::time::Instant::now();
        let err = confirming(pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("reference"), "{err}");
        assert!(!err.node_side);
        assert!(started.elapsed() < SECOND_PASS_PAUSE);
        assert!(seen.lock().unwrap().is_empty(), "nothing was read");
        s1.abort();
    }

    /// A difference from the reference is a refusal, never retried.
    #[tokio::test]
    async fn a_difference_from_the_reference_is_never_retried() {
        let (configured, configured_seen, s1) = rpc("ok", None).await;
        let (liar, liar_seen, s2) = rpc("ok9", None).await;
        let primary =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&configured), "test")
                .unwrap();
        let reference =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&liar), "test").unwrap();
        let ep = PinnedEndpoints {
            primary: &primary,
            urls: &[],
            cooldown_dir: None,
        };
        let started = std::time::Instant::now();
        let err = confirming(async {
            confirm_with(reference.clone());
            pinned_call(&ep, TOKEN_INFO, Bytes::new(), 100).await
        })
        .await
        .unwrap_err();
        assert!(err.to_string().contains("differs"), "{err}");
        assert!(!err.node_side);
        assert!(started.elapsed() < SECOND_PASS_PAUSE, "no second pass");
        assert_eq!(configured_seen.lock().unwrap().len(), 1);
        assert_eq!(liar_seen.lock().unwrap().len(), 1);
        #[cfg(feature = "write")]
        assert!(crate::pipeline::reference_unavailable::core_read_refusal(&err).is_none());
        s1.abort();
        s2.abort();
    }

    /// The cooldown is written private (0600 in 0700) and a missing state directory is never
    /// created world-readable.
    #[cfg(unix)]
    #[test]
    fn a_cooldown_is_written_private_and_never_creates_an_open_state_dir() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        remember_cooldown(&state, "http://example.invalid", now_s() + 30).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&state.join("rpc-cooldown")), 0o700);
        assert_eq!(
            mode(&cooldown_path(&state, "http://example.invalid")),
            0o600
        );
    }
}

#[cfg(test)]
#[path = "pinned_call_confirm_tests.rs"]
mod confirm_tests;
