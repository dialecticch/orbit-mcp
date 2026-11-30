//! Whether the route a package declares is the route the module actually carries.
//!
//! The manifest's own `check` (`isFeedRouteRegistered(token)` expecting `true`)
//! is satisfied by any route on that token. Conformance is therefore derived
//! from the `set` call and compared against two different on-chain reads:
//!
//!   * **routing** is per (token, leg): `getFeedRoute(token) -> (feed1, feed2)`
//!   * **tolerance** is per feed: `getFeedStaleThreshold(feed) -> uint256`
//!
//! One aggregator carries one tolerance for the whole module, so two packages
//! declaring different tolerances for it can never both be satisfied. See
//! `packages::tolerance_conflicts`.

use alloy::primitives::Address;

use crate::{
    chain::{
        RootProvider,
        module::{IAggregatorV3, IOracleRegistry},
    },
    packages::FeedRoute,
};

/// One leg as one side of the comparison holds it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LegState {
    pub aggregator: String,
    /// Seconds. `None` only on the on-chain side, where the module could not be
    /// asked; never a default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_age_s: Option<u64>,
}

/// What the chain says about one declared route.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RouteConformance {
    /// Routing and every leg's tolerance match the declaration.
    Satisfied,
    /// The module and the declaration disagree, carrying the whole delta: both
    /// sides are reported in full, whichever dimension moved.
    Differs {
        /// The module routes this token through different aggregators (or
        /// through none).
        routing: bool,
        /// At least one aggregator BOTH sides name carries a different
        /// tolerance. Independent of `routing`: both can be true.
        tolerance: bool,
        declared: Vec<LegState>,
        onchain: Vec<LegState>,
        /// Per-aggregator deltas, for aggregators both sides use — the
        /// actionable subset, since the module keys tolerance by feed.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tolerance_deltas: Vec<ToleranceDelta>,
        /// Tolerances that could not be read while establishing the above.
        /// Present only when the difference was already settled without them.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        unreadable: Vec<String>,
    },
    /// A read failed and it was the read that would have decided. Neither
    /// "differs" nor satisfied.
    Unverified { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ToleranceDelta {
    pub aggregator: String,
    pub declared_s: u64,
    pub onchain_s: u64,
}

/// One leg, with the fact that makes a very small tolerance worth a second
/// look. Same threshold as `FeedRouteArgs::implausible_legs` applies to
/// DECLARED values, so the two cannot disagree about what counts as small.
fn fmt_leg(l: &LegState) -> String {
    match l.max_age_s {
        None => format!("{} @ tolerance UNREADABLE", l.aggregator),
        Some(v) if v < crate::packages::FeedRouteArgs::IMPLAUSIBLY_SMALL_S => format!(
            "{} @ {v}s (below any Chainlink update interval — this route reads stale essentially \
             always)",
            l.aggregator
        ),
        Some(v) => format!("{} @ {v}s", l.aggregator),
    }
}

/// Whether this error is the module saying no route is registered for that token.
///
/// `PriceFeedRouteNotRegistered(address)`, selector `0xebb3197d`
/// (`makina-x/src/libraries/Errors.sol`), decoded through `chain::taxonomy`.
/// True only for that typed error; any other revert or transport failure is not
/// a claim about registration.
pub fn route_not_registered(e: &alloy::contract::Error) -> bool {
    let Some(data) = e.as_revert_data() else {
        return false;
    };
    crate::chain::taxonomy::decode_revert(&data).code == "price_feed_route_not_registered"
}

fn fmt_side(legs: &[LegState]) -> String {
    if legs.is_empty() {
        return "no route".into();
    }
    legs.iter().map(fmt_leg).collect::<Vec<_>>().join(", ")
}

impl RouteConformance {
    /// Whether this route needs a `setFeedRoute` call. `Unverified` does not: a
    /// read failure must not put a signature behind a guess.
    pub fn needs_registration(&self) -> bool {
        matches!(self, Self::Differs { .. })
    }

    /// The delta in full, both sides, whichever dimension moved.
    pub fn describe(&self) -> String {
        match self {
            Self::Satisfied => "routing and every leg's tolerance match the declaration".into(),
            Self::Unverified { reason } => reason.clone(),
            Self::Differs {
                routing,
                tolerance,
                declared,
                onchain,
                unreadable,
                ..
            } => {
                let what = match (routing, tolerance) {
                    (true, true) => "routing AND tolerance differ",
                    (true, false) => "routing differs",
                    (false, true) => "routing matches, tolerance differs",
                    // Reachable only via an unreadable tolerance that did not decide anything.
                    (false, false) => "the comparison is incomplete",
                };
                let mut s = format!(
                    "{what} — declared: {}; on-chain: {}",
                    fmt_side(declared),
                    fmt_side(onchain)
                );
                if !unreadable.is_empty() {
                    s.push_str(&format!(" (unread: {})", unreadable.join("; ")));
                }
                s
            }
        }
    }
}

/// Compare one declared route against the module.
///
/// Always reads every on-chain leg's tolerance, even when routing already
/// differs, so the report carries the current state.
pub async fn check_route(
    provider: &RootProvider,
    module: Address,
    _safe: Address,
    declared: &FeedRoute,
) -> RouteConformance {
    let reg = IOracleRegistry::new(module, provider);

    // These public getters depend only on module storage and explicit arguments
    // (OracleRegistry.getFeedRoute/getFeedStaleThreshold), not msg.sender.
    // An explicit unfunded Safe sender can make eth_call fail its gas-balance
    // check on some providers even though no transaction is being sent.
    // 1. Routing, per (token, leg).
    let onchain_feeds: Vec<Address> = match route_read(&reg, declared.token).await {
        RouteRead::Feeds(feed1, feed2) => [feed1, feed2]
            .into_iter()
            .filter(|a| *a != Address::ZERO)
            .collect(),
        // A typed revert is a decisive answer: `getFeedRoute` reverts
        // `PriceFeedRouteNotRegistered(token)` when nothing is registered, which is
        // the state whose fix this comparison emits. Decode it (`chain::taxonomy`),
        // then decide.
        RouteRead::NotRegistered => Vec::new(),
        // Unknown selectors and transport errors stay unverified.
        RouteRead::Failed(e) => {
            return RouteConformance::Unverified {
                reason: format!("getFeedRoute({:?}): {e}", declared.token),
            };
        }
    };
    let declared_feeds: Vec<Address> = declared.legs.iter().map(|l| l.aggregator).collect();
    let routing = onchain_feeds != declared_feeds;

    // 2. Tolerance, per FEED — for what the module actually holds, which is
    //    not necessarily what was declared.
    let mut onchain_legs = Vec::with_capacity(onchain_feeds.len());
    let mut unreadable = Vec::new();
    for feed in &onchain_feeds {
        let max_age_s = match tolerance_read(&reg, *feed).await {
            // A tolerance wider than u64 is not a value we can compare;
            // saturating would invent agreement or disagreement out of an
            // overflow.
            Ok(v) => match u64::try_from(v) {
                Ok(s) => Some(s),
                Err(_) => {
                    unreadable.push(format!(
                        "getFeedStaleThreshold({}) returned {v}, which does not fit u64",
                        feed.to_checksum(None)
                    ));
                    None
                }
            },
            Err(e) => {
                unreadable.push(format!(
                    "getFeedStaleThreshold({}): {e}",
                    feed.to_checksum(None)
                ));
                None
            }
        };
        onchain_legs.push(LegState {
            aggregator: feed.to_checksum(None),
            max_age_s,
        });
    }

    // A failed read is fatal only when it is the read that would decide; once
    // routing differs the finding is settled.
    if !routing && !unreadable.is_empty() {
        return RouteConformance::Unverified {
            reason: unreadable.join("; "),
        };
    }

    // Deltas key on the AGGREGATOR, not on leg position, because that is how
    // the module stores a tolerance.
    let tolerance_deltas: Vec<ToleranceDelta> = declared
        .legs
        .iter()
        .filter_map(|d| {
            let checksum = d.aggregator.to_checksum(None);
            let o = onchain_legs.iter().find(|o| o.aggregator == checksum)?;
            let onchain_s = o.max_age_s?;
            (onchain_s != d.max_age_s).then_some(ToleranceDelta {
                aggregator: checksum,
                declared_s: d.max_age_s,
                onchain_s,
            })
        })
        .collect();

    if !routing && tolerance_deltas.is_empty() {
        return RouteConformance::Satisfied;
    }
    RouteConformance::Differs {
        routing,
        tolerance: !tolerance_deltas.is_empty(),
        declared: declared
            .legs
            .iter()
            .map(|l| LegState {
                aggregator: l.aggregator.to_checksum(None),
                max_age_s: Some(l.max_age_s),
            })
            .collect(),
        onchain: onchain_legs,
        tolerance_deltas,
        unreadable,
    }
}

// ── a route nothing declares ────────────────────────────────────────────────
//
// A route the composed root needs but no installed package declares is not
// stale config; it can be load-bearing for position valuation. With no
// declaration there is nothing to compare against, and which aggregator prices
// a position, and how stale an answer it may accept, belongs to whoever
// governs that position. So: facts, and only facts.

/// One leg of a route Orbit has no declaration for.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ObservedLeg {
    pub aggregator: String,
    /// The module's staleness tolerance for this aggregator, seconds.
    /// `None` is "the read failed", never a default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance_s: Option<u64>,
    /// Age of this aggregator's latest answer at read time: one sample of
    /// freshness, not an update interval or a cadence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_answer_age_s: Option<u64>,
}

/// What the module carries for a token, with no declaration to judge it by.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ObservedRoute {
    pub token: String,
    pub legs: Vec<ObservedLeg>,
    /// Module reads that failed. Named, never omitted and never defaulted —
    /// an unreadable tolerance is not a missing one.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub unreadable: Vec<String>,
}

/// Legs whose latest answer is older than the tolerance the module declares
/// for them.
///
/// Measurement, not judgement: `getFeedStaleThreshold` is the module's own
/// number. No declared tolerance, or no readable answer age, means no comparison.
pub fn stale_against_declared(o: &ObservedRoute) -> Vec<String> {
    o.legs
        .iter()
        .filter_map(|l| {
            // BOTH, or nothing. Either half missing makes the comparison
            // unavailable, never favourable.
            let (tol, age) = (l.tolerance_s?, l.last_answer_age_s?);
            (age > tol).then(|| {
                format!(
                    "{}: its latest answer was {} old when read, past the {} staleness threshold \
                     THIS MODULE DECLARES for it (getFeedStaleThreshold). That is not our \
                     standard for the feed — it is the module's own, and a price past it is the \
                     case the module itself rejects, so valuation through this route reverts",
                    l.aggregator,
                    human_duration(age),
                    human_duration(tol)
                )
            })
        })
        .collect()
}

/// Seconds, plus the same figure in units a human reads at a glance. The
/// seconds always lead: the hours are a restatement, not a rounding.
fn human_duration(s: u64) -> String {
    match s {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{s}s (~{}m)", s / 60),
        s => format!("{s}s (~{}h{:02}m)", s / 3600, (s % 3600) / 60),
    }
}

impl ObservedRoute {
    /// The facts as one line, for a check detail a person reads.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = self
            .legs
            .iter()
            .map(|l| {
                let tol = match l.tolerance_s {
                    Some(s) => format!("accepts answers up to {} old", human_duration(s)),
                    None => "staleness tolerance unreadable".to_string(),
                };
                match l.last_answer_age_s {
                    Some(a) => format!(
                        "{} {tol}, and its latest answer was {} old when read",
                        l.aggregator,
                        human_duration(a)
                    ),
                    None => format!("{} {tol}", l.aggregator),
                }
            })
            .collect();
        parts.extend(self.unreadable.iter().cloned());
        if parts.is_empty() {
            return "the module reports no aggregator for this token".into();
        }
        parts.join("; ")
    }
}

/// Read what the module actually carries for `token`, without judging it.
/// Returns no verdict type: there is no declaration to satisfy.
pub async fn observe_route(
    provider: &RootProvider,
    module: Address,
    _safe: Address,
    token: Address,
    now_unix: u64,
) -> ObservedRoute {
    let reg = IOracleRegistry::new(module, provider);
    let mut out = ObservedRoute {
        token: token.to_checksum(None),
        legs: Vec::new(),
        unreadable: Vec::new(),
    };
    let feeds = match route_read(&reg, token).await {
        RouteRead::Feeds(feed1, feed2) => [feed1, feed2],
        // Decisive: the module says nothing is registered. Report an empty
        // route, not an unreadable one — `unreadable` means "we could not ask".
        RouteRead::NotRegistered => [Address::ZERO, Address::ZERO],
        RouteRead::Failed(e) => {
            out.unreadable
                .push(format!("getFeedRoute({}): {e}", token.to_checksum(None)));
            return out;
        }
    };
    for feed in feeds.into_iter().filter(|a| *a != Address::ZERO) {
        let tolerance_s = match tolerance_read(&reg, feed).await {
            Ok(v) => u64::try_from(v).ok(),
            Err(e) => {
                out.unreadable.push(format!(
                    "getFeedStaleThreshold({}): {e}",
                    feed.to_checksum(None)
                ));
                None
            }
        };
        // Advisory, and the only read here that is not on the module: a feed
        // that is not Chainlink-shaped, or that reverts, simply has no age to
        // report. That is not a gap in what we needed to know, so it does not
        // join `unreadable` — the absent field says it.
        let last_answer_age_s = match IAggregatorV3::new(feed, provider)
            .latestRoundData()
            .call()
            .await
        {
            Ok(r) => u64::try_from(r.updatedAt)
                .ok()
                .filter(|t| *t > 0 && *t <= now_unix)
                .map(|t| now_unix - t),
            Err(_) => None,
        };
        out.legs.push(ObservedLeg {
            aggregator: feed.to_checksum(None),
            tolerance_s,
            last_answer_age_s,
        });
    }
    out
}

// ── one report's route reads, shared ────────────────────────────────────────
//
// A setup report asks the module about every declared route, and packages
// declare the same token and aggregator more than once. Inside a
// [`RouteReads::scope`] every route and tolerance is read once, and
// [`RouteReads::prefetch`] asks for all of them in one Multicall3 batch at one
// block. A read the batch could not answer is asked on its own, so a finding
// keeps the node's own words and a typed `PriceFeedRouteNotRegistered` is still
// decoded. Outside a scope every read goes out on its own.

/// What the module answered for one token's route.
#[derive(Debug, Clone)]
enum RouteRead {
    Feeds(Address, Address),
    /// The typed `PriceFeedRouteNotRegistered` revert: a decisive answer.
    NotRegistered,
    /// Could not be asked, or failed some other way (the error's text).
    Failed(String),
}

type Cells<V> =
    std::sync::Mutex<std::collections::HashMap<Address, std::sync::Arc<tokio::sync::OnceCell<V>>>>;

/// The route and tolerance answers of one report (one request scope).
#[derive(Default)]
pub struct RouteReads {
    routes: Cells<RouteRead>,
    tolerances: Cells<Result<alloy::primitives::U256, String>>,
}

tokio::task_local! {
    static ROUTE_READS: std::sync::Arc<RouteReads>;
}

alloy::sol! {
    interface IMulticall3Block {
        function getBlockNumber() external view returns (uint256 blockNumber);
    }
}

fn cell<V>(cells: &Cells<V>, key: Address) -> std::sync::Arc<tokio::sync::OnceCell<V>> {
    cells
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(key)
        .or_default()
        .clone()
}

async fn route_read_one(
    reg: &IOracleRegistry::IOracleRegistryInstance<&RootProvider>,
    token: Address,
) -> RouteRead {
    match reg.getFeedRoute(token).call().await {
        Ok(r) => RouteRead::Feeds(r.feed1, r.feed2),
        Err(e) if route_not_registered(&e) => RouteRead::NotRegistered,
        Err(e) => RouteRead::Failed(e.to_string()),
    }
}

async fn tolerance_read_one(
    reg: &IOracleRegistry::IOracleRegistryInstance<&RootProvider>,
    feed: Address,
) -> Result<alloy::primitives::U256, String> {
    reg.getFeedStaleThreshold(feed)
        .call()
        .await
        .map_err(|e| e.to_string())
}

/// `getFeedRoute(token)`: the report's answer when in a scope, else asked now.
async fn route_read(
    reg: &IOracleRegistry::IOracleRegistryInstance<&RootProvider>,
    token: Address,
) -> RouteRead {
    match ROUTE_READS.try_with(|r| r.clone()) {
        Ok(reads) => cell(&reads.routes, token)
            .get_or_init(|| route_read_one(reg, token))
            .await
            .clone(),
        Err(_) => route_read_one(reg, token).await,
    }
}

/// `getFeedStaleThreshold(feed)`: the report's answer when in a scope, else
/// asked now.
async fn tolerance_read(
    reg: &IOracleRegistry::IOracleRegistryInstance<&RootProvider>,
    feed: Address,
) -> Result<alloy::primitives::U256, String> {
    match ROUTE_READS.try_with(|r| r.clone()) {
        Ok(reads) => cell(&reads.tolerances, feed)
            .get_or_init(|| tolerance_read_one(reg, feed))
            .await
            .clone(),
        Err(_) => tolerance_read_one(reg, feed).await,
    }
}

/// One `aggregate3` at `block` (`None`: latest). `None` when the batch did
/// not answer usably: the reads then go out one by one.
async fn batch(
    provider: &RootProvider,
    calls: &[(Address, Vec<u8>)],
    block: Option<u64>,
) -> Option<Vec<Option<alloy::primitives::Bytes>>> {
    use crate::onboard::reference_reads::{MULTICALL3, batch_answers, batch_calldata};
    use alloy::providers::Provider as _;
    let tx = alloy::rpc::types::TransactionRequest::default()
        .to(MULTICALL3)
        .input(batch_calldata(calls).into());
    let call = provider.call(tx);
    let ret = match block {
        Some(b) => call.block(b.into()).await,
        None => call.await,
    }
    .ok()?;
    if ret.is_empty() {
        return None;
    }
    batch_answers(&ret, calls.len())
}

impl RouteReads {
    /// Run `f` with one shared set of route answers. Nested scopes share the
    /// outer one.
    pub async fn scope<F: std::future::Future>(f: F) -> F::Output {
        match ROUTE_READS.try_with(|_| ()) {
            Ok(()) => f.await,
            Err(_) => ROUTE_READS.scope(Default::default(), f).await,
        }
    }

    /// Ask the module for every `token`'s route and every `feed`'s tolerance
    /// in one Multicall3 request at one block (plus one more, at the same
    /// block, for an aggregator only the module names). Only answers are
    /// kept; anything else is read on its own when a check asks for it.
    /// A no-op outside a [`RouteReads::scope`].
    pub async fn prefetch(
        provider: &RootProvider,
        module: Address,
        tokens: &std::collections::BTreeSet<Address>,
        feeds: &std::collections::BTreeSet<Address>,
    ) {
        use IOracleRegistry as O;
        use alloy::sol_types::SolCall as _;
        let Ok(reads) = ROUTE_READS.try_with(|r| r.clone()) else {
            return;
        };
        let tokens: Vec<Address> = tokens
            .iter()
            .copied()
            .filter(|t| !t.is_zero() && !cell(&reads.routes, *t).initialized())
            .collect();
        if tokens.is_empty() {
            return;
        }
        let mut feeds: Vec<Address> = feeds
            .iter()
            .copied()
            .filter(|f| !f.is_zero() && !cell(&reads.tolerances, *f).initialized())
            .collect();
        let mut calls: Vec<(Address, Vec<u8>)> = vec![(
            crate::onboard::reference_reads::MULTICALL3,
            IMulticall3Block::getBlockNumberCall {}.abi_encode(),
        )];
        calls.extend(
            tokens
                .iter()
                .map(|&token| (module, O::getFeedRouteCall { token }.abi_encode())),
        );
        calls.extend(
            feeds
                .iter()
                .map(|&feed| (module, O::getFeedStaleThresholdCall { feed }.abi_encode())),
        );
        let Some(answers) = batch(provider, &calls, None).await else {
            return;
        };
        let block = answers[0]
            .as_ref()
            .and_then(|b| IMulticall3Block::getBlockNumberCall::abi_decode_returns(b).ok())
            .and_then(|n| u64::try_from(n).ok());
        let mut named = std::collections::BTreeSet::new();
        for (token, answer) in tokens.iter().zip(&answers[1..]) {
            if let Some(r) = answer
                .as_ref()
                .and_then(|b| O::getFeedRouteCall::abi_decode_returns(b).ok())
            {
                named.extend([r.feed1, r.feed2]);
                let _ = cell(&reads.routes, *token).set(RouteRead::Feeds(r.feed1, r.feed2));
            }
        }
        let keep_tolerances = |feeds: &[Address], answers: &[Option<alloy::primitives::Bytes>]| {
            for (feed, answer) in feeds.iter().zip(answers) {
                if let Some(v) = answer
                    .as_ref()
                    .and_then(|b| O::getFeedStaleThresholdCall::abi_decode_returns(b).ok())
                {
                    let _ = cell(&reads.tolerances, *feed).set(Ok(v));
                }
            }
        };
        keep_tolerances(&feeds, &answers[1 + tokens.len()..]);
        // An aggregator the module routes through that no declaration named.
        feeds = named
            .into_iter()
            .filter(|f| !f.is_zero() && !cell(&reads.tolerances, *f).initialized())
            .collect();
        // Without the batch's block, the second batch could land on another block:
        // those tolerances are then asked one by one.
        let (false, Some(block)) = (feeds.is_empty(), block) else {
            return;
        };
        let calls: Vec<(Address, Vec<u8>)> = feeds
            .iter()
            .map(|&feed| (module, O::getFeedStaleThresholdCall { feed }.abi_encode()))
            .collect();
        if let Some(answers) = batch(provider, &calls, Some(block)).await {
            keep_tolerances(&feeds, &answers);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::providers::ProviderBuilder;
    use alloy::transports::mock::Asserter;

    fn word(hex: &str) -> String {
        format!("0x{:0>64}", hex.trim_start_matches("0x"))
    }
    fn two_words(a: &str, b: &str) -> String {
        format!(
            "0x{}{}",
            word(a).trim_start_matches("0x"),
            word(b).trim_start_matches("0x")
        )
    }
    fn provider(a: Asserter) -> RootProvider {
        use alloy::providers::Provider;
        ProviderBuilder::new().connect_mocked_client(a).erased()
    }
    const F1: &str = "0x5f4ec3df9cbd43714fe2740f5e3616155c5b8419";
    const OTHER: &str = "0x658ecc3af352d9ee32c777d3c9629de3780590a0";

    #[tokio::test]
    async fn public_feed_reads_do_not_require_native_gas_in_the_safe() {
        use alloy::providers::Provider;
        use serde_json::{Value, json};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(request): axum::Json<Value>| {
            let count = count.clone();
            async move {
                assert_eq!(request["method"], "eth_call");
                let call = &request["params"][0];
                count.fetch_add(1, Ordering::SeqCst);
                // Reproduce the provider's unfunded-sender rejection; a read
                // must not work around this by funding or changing chain state.
                if !call["from"].is_null() {
                    return axum::Json(
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32003,"message":"Insufficient funds for gas * price + value"}}),
                    );
                }
                let data = call["input"]
                    .as_str()
                    .or_else(|| call["data"].as_str())
                    .unwrap();
                let selector = |sig: &str| {
                    format!("0x{}", hex::encode(&alloy::primitives::keccak256(sig)[..4]))
                };
                let result = if data.starts_with(&selector("getFeedRoute(address)")) {
                    two_words(F1, "0x0")
                } else if data.starts_with(&selector("getFeedStaleThreshold(address)")) {
                    word("0x1194") // 4500 seconds
                } else {
                    assert!(data.starts_with(&selector("latestRoundData()")));
                    format!(
                        "0x{}",
                        ["1", "1", "1", "64", "1"]
                            .map(|v| word(v)[2..].to_string())
                            .join("")
                    )
                };
                axum::Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        };
        let task = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().fallback(handler))
                .await
                .unwrap();
        });
        let provider = ProviderBuilder::new()
            .connect_http(endpoint.parse().unwrap())
            .erased();
        let module = Address::repeat_byte(1);
        let unfunded_safe = Address::repeat_byte(2);
        assert!(matches!(
            check_route(&provider, module, unfunded_safe, &declared(F1, 4500)).await,
            RouteConformance::Satisfied
        ));
        let observed =
            observe_route(&provider, module, unfunded_safe, TOK.parse().unwrap(), 120).await;
        assert!(observed.unreadable.is_empty());
        assert_eq!(observed.legs.len(), 1);
        assert_eq!(observed.legs[0].tolerance_s, Some(4500));
        assert_eq!(observed.legs[0].last_answer_age_s, Some(20));
        assert_eq!(requests.load(Ordering::SeqCst), 5);
        task.abort();
    }

    /// A route's answer age is compared with its own tolerance.
    mod stale_against_its_own_declaration {
        use super::super::*;

        fn leg(tolerance_s: Option<u64>, last_answer_age_s: Option<u64>) -> ObservedLeg {
            ObservedLeg {
                aggregator: "0xAgg".into(),
                tolerance_s,
                last_answer_age_s,
            }
        }
        fn route(legs: Vec<ObservedLeg>) -> ObservedRoute {
            ObservedRoute {
                token: "0xTok".into(),
                legs,
                unreadable: Vec::new(),
            }
        }

        /// A registered route whose answer is older than its threshold is a finding.
        #[test]
        fn an_answer_older_than_the_declared_threshold_is_a_finding() {
            let found = stale_against_declared(&route(vec![leg(Some(3600), Some(36_000))]));
            assert_eq!(found.len(), 1, "{found:?}");
            let s = &found[0];
            assert!(
                s.contains("THIS MODULE DECLARES"),
                "it must read as the module's own terms, never as our standard: {s}"
            );
            // Both figures, so a reader can see the comparison rather than
            // trust the verdict.
            assert!(s.contains("36000s") && s.contains("3600s"), "{s}");
        }

        /// Inside its own threshold is not a finding.
        #[test]
        fn an_answer_inside_the_declared_threshold_is_not_a_finding() {
            assert!(stale_against_declared(&route(vec![leg(Some(3600), Some(60))])).is_empty());
            // And the boundary is inclusive: exactly at the threshold is still
            // accepted, because that is what the module's own `>` does.
            assert!(stale_against_declared(&route(vec![leg(Some(3600), Some(3600))])).is_empty());
        }

        /// No declaration means no comparison.
        #[test]
        fn without_a_declared_tolerance_nothing_is_judged() {
            assert!(
                stale_against_declared(&route(vec![leg(None, Some(36_000))])).is_empty(),
                "a 10-hour-old answer with NO declared threshold is not a breach of anything — \
                 supplying the threshold ourselves is the judgement we do not get to make"
            );
        }

        /// A feed that did not answer cannot be told apart from one that is
        /// simply not Chainlink-shaped, and failing a valid non-Chainlink route
        /// would be crying wolf.
        #[test]
        fn without_a_readable_answer_age_nothing_is_judged() {
            assert!(stale_against_declared(&route(vec![leg(Some(3600), None)])).is_empty());
        }

        /// Multi-leg routes report each breach.
        #[test]
        fn every_breaching_leg_is_named() {
            let found = stale_against_declared(&route(vec![
                leg(Some(3600), Some(60)),     // fine
                leg(Some(3600), Some(36_000)), // stale
                leg(Some(60), Some(120)),      // stale
            ]));
            assert_eq!(
                found.len(),
                2,
                "each breaching leg gets its own line: {found:?}"
            );
        }
    }
    const TOK: &str = "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2";

    fn declared(agg: &str, tol: u64) -> FeedRoute {
        FeedRoute {
            token: TOK.parse().unwrap(),
            legs: vec![crate::packages::RouteLeg {
                aggregator: agg.parse().unwrap(),
                max_age_s: tol,
            }],
        }
    }

    /// A route registered with a different tolerance reports not-satisfied
    /// (`isFeedRouteRegistered` alone says true).
    #[tokio::test]
    async fn a_different_tolerance_is_not_satisfied() {
        let a = Asserter::new();
        a.push_success(&two_words(F1, "0x0")); // getFeedRoute -> (F1, 0)
        a.push_success(&word("0x1068")); // 4200
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        match &got {
            RouteConformance::Differs {
                routing,
                tolerance,
                tolerance_deltas,
                ..
            } => {
                assert!(!routing, "the aggregator is the declared one");
                assert!(tolerance);
                assert_eq!(tolerance_deltas.len(), 1);
                assert_eq!(tolerance_deltas[0].declared_s, 4500);
                assert_eq!(tolerance_deltas[0].onchain_s, 4200);
            }
            other => {
                panic!("a 4200s aggregator against a 4500s declaration must differ: {other:?}")
            }
        }
        assert!(got.needs_registration());
        // Both sides in full, even though only one dimension moved.
        let d = got.describe();
        assert!(d.contains("4500s") && d.contains("4200s"), "{d}");
    }

    /// An exact match reports satisfied and emits nothing.
    #[tokio::test]
    async fn an_exact_match_is_satisfied() {
        let a = Asserter::new();
        a.push_success(&two_words(F1, "0x0"));
        a.push_success(&word("0x1194")); // 4500
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        assert_eq!(got, RouteConformance::Satisfied);
        assert!(!got.needs_registration());
    }

    /// A routing difference does not hide the on-chain tolerances behind it.
    #[tokio::test]
    async fn a_routing_difference_still_reports_the_on_chain_tolerances() {
        let a = Asserter::new();
        a.push_success(&two_words(OTHER, "0x0")); // routed elsewhere
        a.push_success(&word("0x1")); // …at 1 second
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 108_000),
        )
        .await;
        match &got {
            RouteConformance::Differs {
                routing,
                tolerance,
                declared,
                onchain,
                ..
            } => {
                assert!(routing);
                // No aggregator is common to both sides, so there is no
                // per-aggregator delta — which is exactly why the on-chain
                // side has to be reported in full.
                assert!(!tolerance);
                assert_eq!(declared[0].max_age_s, Some(108_000));
                assert_eq!(onchain.len(), 1);
                assert_eq!(
                    onchain[0].max_age_s,
                    Some(1),
                    "the on-chain tolerance must be read even when routing already differs"
                );
            }
            other => panic!("wrong feed must be a difference: {other:?}"),
        }
        let d = got.describe();
        assert!(d.contains("108000s"), "declared side: {d}");
        assert!(d.contains("@ 1s"), "on-chain side: {d}");
        assert!(
            d.contains("below any Chainlink update interval"),
            "a 1s tolerance is worth saying out loud: {d}"
        );
    }

    /// A route can differ in BOTH dimensions, and the report says so rather
    /// than picking one. Two legs: the first is routed elsewhere, the second is
    /// the declared aggregator carrying a different tolerance.
    #[tokio::test]
    async fn both_dimensions_differ_and_both_are_reported() {
        let a = Asserter::new();
        a.push_success(&two_words(OTHER, F1)); // leg1 wrong, leg2 as declared
        a.push_success(&word("0x1")); // OTHER @ 1s
        a.push_success(&word("0x1068")); // F1 @ 4200s, declared 4500s
        let route = FeedRoute {
            token: TOK.parse().unwrap(),
            legs: vec![
                crate::packages::RouteLeg {
                    aggregator: "0x1111111111111111111111111111111111111111"
                        .parse()
                        .unwrap(),
                    max_age_s: 3600,
                },
                crate::packages::RouteLeg {
                    aggregator: F1.parse().unwrap(),
                    max_age_s: 4500,
                },
            ],
        };
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &route,
        )
        .await;
        match &got {
            RouteConformance::Differs {
                routing,
                tolerance,
                tolerance_deltas,
                onchain,
                ..
            } => {
                assert!(routing, "leg 1 is routed elsewhere");
                assert!(tolerance, "and leg 2's shared aggregator differs");
                assert_eq!(tolerance_deltas.len(), 1);
                assert_eq!(tolerance_deltas[0].declared_s, 4500);
                assert_eq!(tolerance_deltas[0].onchain_s, 4200);
                assert_eq!(onchain.len(), 2);
            }
            other => panic!("both dimensions must be reported: {other:?}"),
        }
        let d = got.describe();
        assert!(d.contains("routing AND tolerance differ"), "{d}");
        // Every number, both sides, none of it selected away.
        for want in ["3600s", "4500s", "@ 1s", "4200s"] {
            assert!(d.contains(want), "missing {want} from: {d}");
        }
    }

    /// An unreadable tolerance does not erase a routing difference that is
    /// already established — but it IS named. The reverse (routing matches, so
    /// the tolerance read is what decides) stays Unverified.
    #[tokio::test]
    async fn an_unreadable_tolerance_does_not_erase_a_settled_routing_difference() {
        let a = Asserter::new();
        a.push_success(&two_words(OTHER, "0x0"));
        a.push_failure_msg("connection refused");
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 108_000),
        )
        .await;
        match &got {
            RouteConformance::Differs {
                routing,
                onchain,
                unreadable,
                ..
            } => {
                assert!(routing);
                assert_eq!(onchain[0].max_age_s, None, "never defaulted");
                assert_eq!(unreadable.len(), 1, "and never silently omitted");
            }
            other => panic!("a settled routing difference survives a flake: {other:?}"),
        }
        assert!(got.describe().contains("tolerance UNREADABLE"), "{got:?}");
    }

    /// A failed read is UNVERIFIED, and unverified never emits: putting an
    /// owner signature behind a guess is worse than reporting the gap.
    #[tokio::test]
    async fn a_failed_read_is_unverified_and_never_emits() {
        let a = Asserter::new();
        a.push_failure_msg("connection refused");
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        assert!(
            matches!(got, RouteConformance::Unverified { .. }),
            "{got:?}"
        );
        assert!(
            !got.needs_registration(),
            "an unreadable route must not be re-registered on a guess"
        );

        // Routing MATCHES, so the tolerance read is the one that would decide
        // — and when it fails there is no difference to fall back on.
        let a = Asserter::new();
        a.push_success(&two_words(F1, "0x0"));
        a.push_failure_msg("connection refused");
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        assert!(
            matches!(got, RouteConformance::Unverified { .. }),
            "the deciding read failed: {got:?}"
        );
    }

    /// A node's actual revert response: JSON-RPC code 3 with the ABI-encoded
    /// custom error in `data` (`push_failure_msg` builds an internal error that
    /// never reaches the decode path).
    fn revert_payload(encoded: &[u8]) -> alloy::rpc::json_rpc::ErrorPayload {
        alloy::rpc::json_rpc::ErrorPayload {
            code: 3,
            message: "execution reverted".into(),
            data: Some(
                serde_json::value::to_raw_value(&format!("0x{}", alloy::hex::encode(encoded)))
                    .unwrap(),
            ),
        }
    }

    /// A typed revert is a decisive answer: no route registered means the route
    /// differs, so the set-call is emitted.
    #[tokio::test]
    async fn a_typed_route_not_registered_revert_is_decisive() {
        use alloy::sol_types::SolError;
        let a = Asserter::new();
        a.push_failure(revert_payload(
            &crate::chain::taxonomy::IMakinaXErrors::PriceFeedRouteNotRegistered {
                token: TOK.parse().unwrap(),
            }
            .abi_encode(),
        ));
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        match &got {
            RouteConformance::Differs {
                routing, onchain, ..
            } => {
                assert!(routing, "no route at all IS a routing difference");
                assert!(onchain.is_empty(), "on-chain side is empty: {onchain:?}");
            }
            other => {
                panic!("a typed PriceFeedRouteNotRegistered must decide, not defer: {other:?}")
            }
        }
        assert!(
            got.needs_registration(),
            "and it must emit the manifest's setFeedRoute — that is the whole point"
        );
        assert!(got.describe().contains("no route"), "{}", got.describe());
    }

    /// A transport failure still yields `Unverified` and emits nothing.
    #[tokio::test]
    async fn a_transport_error_is_still_unverified_and_emits_nothing() {
        let a = Asserter::new();
        a.push_failure_msg("connection refused");
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        assert!(
            matches!(got, RouteConformance::Unverified { .. }),
            "a transport failure is not a claim about registration: {got:?}"
        );
        assert!(!got.needs_registration(), "and must emit nothing");
    }

    /// An UNKNOWN typed revert is not a registration claim either. Only the one
    /// selector whose meaning the ABI fixes gets to be decisive.
    #[tokio::test]
    async fn an_unrelated_typed_revert_stays_unverified() {
        use alloy::sol_types::SolError;
        let a = Asserter::new();
        a.push_failure(revert_payload(
            &crate::chain::taxonomy::IMakinaXErrors::Paused {}.abi_encode(),
        ));
        let got = check_route(
            &provider(a),
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &declared(F1, 4500),
        )
        .await;
        assert!(
            matches!(got, RouteConformance::Unverified { .. }),
            "a different typed error says nothing about routes: {got:?}"
        );
    }

    /// The selector itself, pinned and recomputed rather than trusted.
    #[test]
    fn the_selector_is_the_one_errors_sol_declares() {
        use alloy::sol_types::SolError;
        assert_eq!(
            format!(
                "0x{}",
                alloy::hex::encode(
                    crate::chain::taxonomy::IMakinaXErrors::PriceFeedRouteNotRegistered::SELECTOR
                )
            ),
            "0xebb3197d"
        );
    }
}
