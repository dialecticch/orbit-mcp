//! Neutral plain data and helpers the migration and setup-batch code shares
//! with the rest of the product. Nothing here reads a package, a setting or
//! product state, so it depends only on makinax and alloy.

use alloy::primitives::Address;
use serde::Serialize;

/// The positional layout of a declared `setFeedRoute(token, feed1, staleness1, feed2,
/// staleness2)` call in a signed manifest. The single parser of this shape;
/// `feed_route_parser_is_single_sourced` fails if another appears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedRouteArgs {
    pub token: Address,
    pub feed1: Address,
    /// The curator's declared tolerance for feed1. Never defaulted: a value that does not
    /// parse yields `None` for the whole route.
    pub staleness1_s: u64,
    /// `Address::ZERO` when the route has no second hop.
    pub feed2: Address,
    pub staleness2_s: u64,
}

impl FeedRouteArgs {
    /// Tolerances below this are surfaced as implausible rather than silently emitted; not a
    /// floor Orbit enforces.
    pub const IMPLAUSIBLY_SMALL_S: u64 = 60;

    /// Legs that must never reach a signature as they stand: a real feed with a zero
    /// tolerance is permanently stale (the manifest rule is `max_age_s > 0`).
    ///
    /// Returns one message per offending leg; empty means safe to emit.
    pub fn unemittable_legs(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (n, (feed, tol)) in [
            (self.feed1, self.staleness1_s),
            (self.feed2, self.staleness2_s),
        ]
        .into_iter()
        .enumerate()
        {
            // A zero feed is "no second hop" — its zero tolerance is correct.
            if feed == Address::ZERO {
                continue;
            }
            if tol == 0 {
                out.push(format!(
                    "leg {} (feed {}) has a ZERO staleness tolerance: the route would be stale at \
                     every read, so the position it prices could never be valued. A zero \
                     tolerance is not a declaration, it is the shape a failed parse leaves \
                     behind — refusing rather than emitting it for signature.",
                    n + 1,
                    feed.to_checksum(None)
                ));
            }
        }
        out
    }

    /// Legs whose declared tolerance is suspiciously small. Not refused (it is the curator's
    /// declaration), but reported.
    pub fn implausible_legs(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (n, (feed, tol)) in [
            (self.feed1, self.staleness1_s),
            (self.feed2, self.staleness2_s),
        ]
        .into_iter()
        .enumerate()
        {
            if feed == Address::ZERO || tol == 0 {
                continue;
            }
            if tol < Self::IMPLAUSIBLY_SMALL_S {
                out.push(format!(
                    "leg {} (feed {}) declares a {}s staleness tolerance — below any Chainlink \
                     update interval, so this route will read stale almost always. CONFIRM this \
                     is the curator's intent before signing.",
                    n + 1,
                    feed.to_checksum(None),
                    tol
                ));
            }
        }
        out
    }

    /// Argument index of each field, named so the positions are stated once.
    const TOKEN: usize = 0;
    const FEED1: usize = 1;
    const STALENESS1: usize = 2;
    const FEED2: usize = 3;
    const STALENESS2: usize = 4;

    /// Parse raw positional args (no requirement wrapper) — used where a call
    /// has already been rendered, e.g. annotating an emitted owner batch.
    pub fn parse_args(args: &[String]) -> Option<Self> {
        let arg = |i: usize| args.get(i).map(String::as_str);
        Some(Self {
            token: arg(Self::TOKEN)?.parse().ok()?,
            feed1: arg(Self::FEED1)?.parse().ok()?,
            staleness1_s: arg(Self::STALENESS1)?.parse().ok()?,
            // A single-hop route omits or zeroes the second pair, so absent degrades to
            // ZERO/0; a present-and-malformed value fails the parse.
            feed2: match arg(Self::FEED2) {
                None | Some("") => Address::ZERO,
                Some(s) => s.parse().ok()?,
            },
            staleness2_s: match arg(Self::STALENESS2) {
                None | Some("") => 0,
                Some(s) => s.parse().ok()?,
            },
        })
    }
}

/// Apply the operator `from` override to a contract call: accountForPosition and
/// accountForPositionBatch are operator-gated on-chain, so read-path eth_calls must be sent
/// from the operator address.
pub fn apply_read_operator<P, D, N>(
    call: alloy::contract::CallBuilder<P, D, N>,
    operator: Option<Address>,
) -> alloy::contract::CallBuilder<P, D, N>
where
    P: alloy::providers::Provider<N>,
    D: alloy::contract::CallDecoder,
    N: alloy::network::Network,
{
    match operator {
        Some(op) => call.from(op),
        None => call,
    }
}

// ── the typed route: ONE representation, many encodings ─────────────────────

/// One leg of a price route: an aggregator and the staleness tolerance
/// declared for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouteLeg {
    pub aggregator: Address,
    /// Seconds. The curator's declaration — never derived, never defaulted.
    pub max_age_s: u64,
}

/// A price route in typed form. Both the positional `setFeedRoute(token, feed1, s1, feed2,
/// s2)` args and the schema's `feed_routes[].legs[].max_age_s` parse into this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeedRoute {
    pub token: Address,
    /// Present legs only — a single-hop route has one. The zero aggregator is
    /// "no leg", not a leg pointing at address zero.
    pub legs: Vec<RouteLeg>,
}

impl FeedRoute {
    /// The tolerance this route declares for `aggregator`, if any leg uses it.
    pub fn tolerance_for(&self, aggregator: Address) -> Option<u64> {
        self.legs
            .iter()
            .find(|l| l.aggregator == aggregator)
            .map(|l| l.max_age_s)
    }
}

impl From<&FeedRouteArgs> for FeedRoute {
    fn from(a: &FeedRouteArgs) -> Self {
        let mut legs = Vec::new();
        for (agg, max_age_s) in [(a.feed1, a.staleness1_s), (a.feed2, a.staleness2_s)] {
            if agg != Address::ZERO {
                legs.push(RouteLeg {
                    aggregator: agg,
                    max_age_s,
                });
            }
        }
        Self {
            token: a.token,
            legs,
        }
    }
}
