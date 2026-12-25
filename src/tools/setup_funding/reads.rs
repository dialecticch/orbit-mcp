//! The reads behind one funding answer, made so that a slow or rate-limited connection still
//! finishes: a few at a time, one at a time after a refusal, only the unanswered ones again, and
//! what was answered is kept for the next call.
//!
//! - Every kept answer belongs to one block (number and hash). Blocks are never mixed: when the
//!   connection no longer knows the block, everything read at it is dropped and a new one is taken.
//! - Kept answers are used again only for the same settings and only when that block was read at
//!   most [`KEEP`] ago. A complete answer is never used twice.
//! - An unanswered read stays unanswered. It is never zero and never an older value.
use crate::{
    chain::{
        RootProvider,
        module::{IERC20, IOracleRegistry, ISafe},
    },
    owner::{
        checkout_drafts::Scope,
        module_settings::{FeedRoute, transient_call, transient_rpc},
    },
    reads::balances::TokenBalance,
};
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    providers::Provider,
    transports::{RpcError, TransportError},
};
use futures::StreamExt as _;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::time::Instant;

/// How old a kept block may be when a call starts from it. With the call's own limit
/// ([`super::CALL_LIMIT`]) no value in an answer is older than 90 seconds.
pub(super) const KEEP: Duration = Duration::from_secs(60);
/// Reads at the same time until the connection refuses one; then one at a time.
const AT_ONCE: usize = 4;
/// A read that did not answer in time is asked this often per call.
const TIMEOUTS: u8 = 2;

/// The waits of one call. Tests use short ones.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    /// All reads together, without the closing check.
    pub reads: Duration,
    /// One read.
    pub one: Duration,
    /// Between two rounds of asking again.
    pub pause: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            reads: Duration::from_secs(21),
            one: Duration::from_secs(6),
            pause: Duration::from_millis(500),
        }
    }
}

/// Why a read has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unread {
    /// The connection refused or dropped it; asking again can help.
    Refused,
    /// It did not answer in time.
    TimedOut,
    /// This connection does not know the block (yet, or any more).
    BlockUnknown,
    /// The contract answered with an error or something unreadable.
    NoValue,
}
impl Unread {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Refused | Self::BlockUnknown => "the connection refused the read",
            Self::TimedOut => "the connection did not answer in time",
            Self::NoValue => "the token contract gave no readable balance",
        }
    }
}

fn names_unknown_block(e: &TransportError) -> bool {
    let RpcError::ErrorResp(p) = e else {
        return false;
    };
    let m = p.message.to_ascii_lowercase();
    p.data.is_none()
        && ["header not found", "missing trie node", "unknown block"]
            .iter()
            .any(|w| m.starts_with(w))
}
fn why_rpc(e: &TransportError) -> Unread {
    if names_unknown_block(e) {
        Unread::BlockUnknown
    } else if transient_rpc(e) {
        Unread::Refused
    } else {
        Unread::NoValue
    }
}
fn why(e: &alloy::contract::Error) -> Unread {
    match e {
        alloy::contract::Error::TransportError(t) => why_rpc(t),
        e if transient_call(e) => Unread::Refused,
        _ => Unread::NoValue,
    }
}

/// One read at the kept block. The order is the order of asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ask {
    Code,
    Enabled,
    Registered(Address),
    Balance(Address),
    Route(Address),
    Symbol(Address),
    Decimals(Address),
}
#[derive(Clone, Debug)]
enum Answer {
    Code(B256),
    Yes(bool),
    Route(FeedRoute),
    Raw(U256),
    Symbol(Option<String>),
    Decimals(Option<u8>),
}

/// A symbol or decimals a token does not have is an answer; a refused read is not.
fn optional<T>(r: Result<T, alloy::contract::Error>) -> Result<Option<T>, Unread> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) => match why(&e) {
            Unread::NoValue => Ok(None),
            again => Err(again),
        },
    }
}

async fn ask(p: &RootProvider, scope: &Scope, block: u64, ask: Ask) -> Result<Answer, Unread> {
    let at = block.into();
    let oracle = IOracleRegistry::new(scope.module, p);
    Ok(match ask {
        Ask::Code => {
            let code = p
                .get_code_at(scope.module)
                .block_id(at)
                .await
                .map_err(|e| why_rpc(&e))?;
            if code.is_empty() {
                return Err(Unread::NoValue);
            }
            Answer::Code(keccak256(code))
        }
        Ask::Enabled => Answer::Yes(
            ISafe::new(scope.expected_safe, p)
                .isModuleEnabled(scope.module)
                .block(at)
                .call()
                .await
                .map_err(|e| why(&e))?,
        ),
        Ask::Registered(t) => Answer::Yes(
            oracle
                .isFeedRouteRegistered(t)
                .block(at)
                .call()
                .await
                .map_err(|e| why(&e))?,
        ),
        Ask::Route(t) => {
            let r = oracle
                .getFeedRoute(t)
                .block(at)
                .call()
                .await
                .map_err(|e| why(&e))?;
            Answer::Route(FeedRoute {
                registered: true,
                first: r.feed1,
                second: r.feed2,
            })
        }
        Ask::Balance(t) => Answer::Raw(
            IERC20::new(t, p)
                .balanceOf(scope.expected_safe)
                .block(at)
                .call()
                .await
                .map_err(|e| why(&e))?,
        ),
        Ask::Symbol(t) => {
            Answer::Symbol(optional(IERC20::new(t, p).symbol().block(at).call().await)?)
        }
        Ask::Decimals(t) => Answer::Decimals(optional(
            IERC20::new(t, p).decimals().block(at).call().await,
        )?),
    })
}

/// The block every kept answer belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct At {
    pub block: u64,
    pub hash: B256,
    /// When it was read.
    pub since: Instant,
    pub observed: chrono::DateTime<chrono::Utc>,
    /// Taken by an earlier call.
    pub reused: bool,
}

/// What earlier calls read for one wallet under one set of settings.
#[derive(Default)]
pub(super) struct Kept {
    at: Option<At>,
    answers: BTreeMap<Ask, Answer>,
}
impl Kept {
    pub fn drop_block(&mut self) {
        self.at = None;
        // A token's symbol and decimals do not depend on the block.
        self.answers.retain(|k, v| {
            matches!(k, Ask::Symbol(_) | Ask::Decimals(_))
                && !matches!(v, Answer::Symbol(None) | Answer::Decimals(None))
        });
    }
    pub fn answered(&self) -> usize {
        self.answers.len()
    }
    pub fn at(&self) -> Option<At> {
        self.at
    }
    pub fn code_hash(&self) -> Option<B256> {
        match self.answers.get(&Ask::Code) {
            Some(Answer::Code(h)) => Some(*h),
            _ => None,
        }
    }
    fn yes(&self, ask: Ask) -> Option<bool> {
        match self.answers.get(&ask) {
            Some(Answer::Yes(v)) => Some(*v),
            _ => None,
        }
    }
    pub fn module_enabled(&self) -> Option<bool> {
        self.yes(Ask::Enabled)
    }
    pub fn registered(&self, token: Address) -> Option<bool> {
        self.yes(Ask::Registered(token))
    }
    /// Every candidate's route, or `None` while one of them is unread.
    pub fn routes(&self, candidates: &BTreeSet<Address>) -> Option<BTreeMap<Address, FeedRoute>> {
        candidates
            .iter()
            .map(|t| {
                let route = if self.registered(*t)? {
                    match self.answers.get(&Ask::Route(*t)) {
                        Some(Answer::Route(r)) => r.clone(),
                        _ => return None,
                    }
                } else {
                    FeedRoute {
                        registered: false,
                        first: Address::ZERO,
                        second: Address::ZERO,
                    }
                };
                Some((*t, route))
            })
            .collect()
    }
    pub fn symbol(&self, token: Address) -> Option<String> {
        match self.answers.get(&Ask::Symbol(token)) {
            Some(Answer::Symbol(s)) => s.clone(),
            _ => None,
        }
    }
    pub fn balance(&self, token: Address) -> Option<TokenBalance> {
        let Some(Answer::Raw(raw)) = self.answers.get(&Ask::Balance(token)) else {
            return None;
        };
        Some(TokenBalance {
            token,
            symbol: self.symbol(token),
            decimals: match self.answers.get(&Ask::Decimals(token)) {
                Some(Answer::Decimals(d)) => *d,
                _ => None,
            },
            balance: raw.to_string(),
            balance_hex: format!("0x{raw:x}"),
        })
    }
    /// Symbols and decimals Orbit already has on disk are not read again.
    pub fn know(&mut self, token: Address, symbol: Option<String>, decimals: Option<u8>) {
        self.answers
            .insert(Ask::Symbol(token), Answer::Symbol(symbol));
        self.answers
            .insert(Ask::Decimals(token), Answer::Decimals(decimals));
    }
    /// What the answer still needs, in the order of asking. A feed token's balance is wanted once
    /// its registration is known.
    fn wanted(&self, root: &BTreeSet<Address>, candidates: &BTreeSet<Address>) -> Vec<Ask> {
        let mut want = BTreeSet::from([Ask::Code, Ask::Enabled]);
        let mut held = root.clone();
        for t in candidates {
            want.insert(Ask::Registered(*t));
            if self.registered(*t) == Some(true) {
                want.insert(Ask::Route(*t));
                held.insert(*t);
            }
        }
        for t in held {
            want.extend([Ask::Balance(t), Ask::Symbol(t), Ask::Decimals(t)]);
        }
        want.into_iter()
            .filter(|a| !self.answers.contains_key(a))
            .collect()
    }
}

/// One call's reading: what is kept, and how this connection behaved so far.
pub(super) struct Reading<'a> {
    pub provider: &'a RootProvider,
    pub scope: &'a Scope,
    pub limits: Limits,
    pub until: Instant,
    pub kept: &'a mut Kept,
    /// The connection refused a read in this call.
    one_at_a_time: bool,
    unread: BTreeMap<Ask, (Unread, u8)>,
}
impl<'a> Reading<'a> {
    pub fn new(
        provider: &'a RootProvider,
        scope: &'a Scope,
        limits: Limits,
        kept: &'a mut Kept,
    ) -> Self {
        Self {
            provider,
            scope,
            limits,
            until: Instant::now() + limits.reads,
            kept,
            one_at_a_time: false,
            unread: BTreeMap::new(),
        }
    }

    /// One read the whole answer depends on, asked again until it answers or the time is over.
    async fn insist<T, F, Fut>(&mut self, until: Instant, read: F) -> Result<T, Unread>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<T, Unread>>,
    {
        loop {
            let limit = until.min(Instant::now() + self.limits.one);
            let failed = match tokio::time::timeout_at(limit, read()).await {
                Ok(Ok(v)) => return Ok(v),
                Ok(Err(Unread::NoValue)) => return Err(Unread::NoValue),
                Ok(Err(e)) => e,
                Err(_) => Unread::TimedOut,
            };
            self.one_at_a_time = true;
            if Instant::now() + self.limits.pause >= until {
                return Err(failed);
            }
            tokio::time::sleep(self.limits.pause).await;
        }
    }
    pub async fn chain_id(&mut self, until: Instant) -> Result<u64, Unread> {
        let p = self.provider;
        self.insist(until, || async move {
            crate::chain::read_cache::chain_id(p)
                .await
                .map_err(|e| why_rpc(&e))
        })
        .await
    }
    /// The block's hash; a connection that does not know the block is asked again.
    pub async fn block_hash(&mut self, block: u64, until: Instant) -> Result<B256, Unread> {
        let p = self.provider;
        self.insist(until, || async move {
            p.get_block_by_number(block.into())
                .await
                .map_err(|e| why_rpc(&e))?
                .map(|b| b.header.hash)
                .filter(|h| *h != B256::ZERO)
                .ok_or(Unread::BlockUnknown)
        })
        .await
    }
    /// The kept block, else the newest one with nothing kept. A kept block the connection says it
    /// does not have, or has with another hash, is replaced; when the connection only refuses to
    /// say, the closing check decides.
    pub async fn choose_block(&mut self) -> Result<At, Unread> {
        if let Some(at) = self.kept.at.filter(|at| at.since.elapsed() <= KEEP) {
            // Two tries: a connection made of several servers may ask one that lags.
            let until = self
                .until
                .min(Instant::now() + self.limits.one + self.limits.pause * 2);
            match self.block_hash(at.block, until).await {
                Ok(hash) if hash != at.hash => {}
                Err(Unread::BlockUnknown | Unread::NoValue) => {}
                Ok(_) | Err(Unread::Refused | Unread::TimedOut) => {
                    let at = At { reused: true, ..at };
                    self.kept.at = Some(at);
                    return Ok(at);
                }
            }
        }
        self.new_block().await
    }
    async fn new_block(&mut self) -> Result<At, Unread> {
        self.kept.drop_block();
        self.unread.clear();
        let (p, until) = (self.provider, self.until);
        let (since, observed) = (Instant::now(), chrono::Utc::now());
        let block = self
            .insist(until, || async move {
                p.get_block_number().await.map_err(|e| why_rpc(&e))
            })
            .await?;
        let hash = self.block_hash(block, until).await?;
        let at = At {
            block,
            hash,
            since,
            observed,
            reused: false,
        };
        self.kept.at = Some(at);
        Ok(at)
    }

    /// Reads what is missing, in rounds, until it is all there, asking again cannot help, or the
    /// time is over.
    pub async fn read(
        &mut self,
        root: &BTreeSet<Address>,
        candidates: &BTreeSet<Address>,
    ) -> Result<(), Unread> {
        let mut unknown_rounds = 0;
        let mut pause = self.limits.pause;
        loop {
            let Some(at) = self.kept.at else {
                return Err(Unread::BlockUnknown);
            };
            let mut todo: Vec<Ask> = self
                .kept
                .wanted(root, candidates)
                .into_iter()
                .filter(|a| {
                    !matches!(self.unread.get(a), Some((Unread::NoValue, _)))
                        && self.unread.get(a).is_none_or(|(_, n)| *n < TIMEOUTS)
                })
                .collect();
            if todo.is_empty() || Instant::now() >= self.until {
                return Ok(());
            }
            // A read that hangs waits behind the others.
            todo.sort_by_key(|a| self.unread.get(a).map_or(0, |(_, n)| *n));
            let refused = std::sync::atomic::AtomicBool::new(false);
            let (p, scope, until, one) = (self.provider, self.scope, self.until, self.limits.one);
            let serial = self.one_at_a_time;
            let refused_ref = &refused;
            let mut round = futures::stream::iter(todo)
                .map(|a| async move {
                    use std::sync::atomic::Ordering::Relaxed;
                    // The first refusal ends a round of several at once.
                    if (!serial && refused_ref.load(Relaxed)) || Instant::now() >= until {
                        return (a, None);
                    }
                    let limit = until.min(Instant::now() + one);
                    let got = tokio::time::timeout_at(limit, ask(p, scope, at.block, a))
                        .await
                        .unwrap_or(Err(Unread::TimedOut));
                    if matches!(got, Err(e) if e != Unread::NoValue) {
                        refused_ref.store(true, Relaxed);
                    }
                    (a, Some(got))
                })
                .buffer_unordered(if serial { 1 } else { AT_ONCE });
            let (mut unknown, mut gained) = (false, false);
            while let Some((a, got)) = round.next().await {
                match got {
                    Some(Ok(v)) => {
                        gained = true;
                        self.unread.remove(&a);
                        self.kept.answers.insert(a, v);
                    }
                    Some(Err(e)) => {
                        unknown |= e == Unread::BlockUnknown;
                        let entry = self.unread.entry(a).or_insert((e, 0));
                        entry.0 = e;
                        entry.1 += u8::from(e == Unread::TimedOut);
                    }
                    None => {}
                }
            }
            drop(round);
            if !refused.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            self.one_at_a_time = true;
            unknown_rounds = if unknown { unknown_rounds + 1 } else { 0 };
            if unknown_rounds >= 2 {
                // Not a server that lags for a moment: this block is gone here.
                self.new_block().await?;
                unknown_rounds = 0;
            }
            // A round without any answer doubles the wait, so a busy connection is asked less.
            pause = if gained {
                self.limits.pause
            } else {
                (pause * 2).min(self.limits.pause * 8)
            };
            tokio::time::sleep_until(self.until.min(Instant::now() + pause)).await;
        }
    }

    /// Requested balances that are not there, with the reason.
    pub fn missing(
        &self,
        root: &BTreeSet<Address>,
        candidates: &BTreeSet<Address>,
    ) -> Vec<(Address, Unread)> {
        root.union(candidates)
            .filter_map(|t| {
                let open = if root.contains(t) || self.kept.registered(*t) == Some(true) {
                    Ask::Balance(*t)
                } else if self.kept.registered(*t).is_none() {
                    Ask::Registered(*t)
                } else {
                    return None;
                };
                (!self.kept.answers.contains_key(&open)).then(|| {
                    let why = self.unread.get(&open).map_or(Unread::TimedOut, |u| u.0);
                    (*t, why)
                })
            })
            .collect()
    }
}

type Shared = Arc<tokio::sync::Mutex<Kept>>;
/// Settings each entry belongs to, newest last. The settings hold the connection's address: this
/// stays in memory and is never logged.
static STORE: LazyLock<Mutex<Vec<(Value, Shared)>>> = LazyLock::new(Default::default);
const STORED: usize = 16;

/// What was kept for exactly these settings. Two calls for the same wallet take turns.
pub(super) fn kept_for(settings: &Value) -> Shared {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, kept)) = store.iter().find(|(s, _)| s == settings) {
        return kept.clone();
    }
    if store.len() >= STORED {
        store.remove(0);
    }
    let kept = Shared::default();
    store.push((settings.clone(), kept.clone()));
    kept
}
