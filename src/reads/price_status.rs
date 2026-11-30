//! Why a token has no price right now. The module's oracle answers one of: no route registered; a
//! route whose price call reverted (stale by the module's own threshold, or refused for another
//! reason); or the read itself failed. Only the first means "no price route". Values never change
//! here: an unpriced token stays unpriced. Generic over every token.
use alloy::{network::Ethereum, primitives::Address, providers::Provider};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PriceStatus {
    Priced,
    NoRoute,
    Stale { age_s: u64, threshold_s: u64 },
    Refused { why: String },
    Unavailable { why: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    /// `isFeedRouteRegistered` itself failed: nothing is known.
    RouteLookup,
    /// The route exists; the price call failed (`reverted` = the contract said no).
    PriceCall { reverted: bool },
}

/// `makinax::ext::read_price` prefixes each failure with the call it made;
/// its `Error::Rpc` Display adds `rpc: ` in front of that. A revert is
/// recognised however the node words it: "execution reverted", JSON-RPC
/// error code 3 (as alloy renders it), or "VM execution error".
pub fn from_read_error(message: &str) -> ReadFailure {
    let call = message.strip_prefix("rpc: ").unwrap_or(message);
    if call.starts_with("isFeedRouteRegistered") {
        return ReadFailure::RouteLookup;
    }
    let lower = call.to_ascii_lowercase();
    ReadFailure::PriceCall {
        reverted: lower.contains("revert")
            || lower.contains("error code 3:")
            || lower.contains("vm execution error"),
    }
}

/// The tool's error branch. `age` is the worst leg's (age, threshold) and is
/// consulted only when the contract said no.
pub fn status_from_failure(
    failure: ReadFailure,
    why: &str,
    age: Option<(u64, u64)>,
) -> PriceStatus {
    match failure {
        ReadFailure::RouteLookup | ReadFailure::PriceCall { reverted: false } => {
            PriceStatus::Unavailable {
                why: why.to_string(),
            }
        }
        ReadFailure::PriceCall { reverted: true } => match age {
            Some((age, threshold)) => from_age(age, threshold, why),
            None => PriceStatus::Refused {
                why: why.to_string(),
            },
        },
    }
}

/// `registered` after a failed read: unknown (null) when the route lookup
/// itself failed, so nothing is claimed; true once the price call was made.
pub fn registered_after(failure: ReadFailure) -> serde_json::Value {
    match failure {
        ReadFailure::RouteLookup => serde_json::Value::Null,
        ReadFailure::PriceCall { .. } => serde_json::json!(true),
    }
}

/// Of `(updated_at, threshold)` legs at `now`, the (age, threshold) of the
/// one furthest past its own threshold.
pub fn worst_leg(now: u64, legs: &[(u64, u64)]) -> Option<(u64, u64)> {
    worst_of(
        legs.iter()
            .map(|&(updated, threshold)| Some((now.saturating_sub(updated), threshold))),
    )
}

/// The (age, threshold) furthest past its threshold; unknown entries skipped.
pub fn worst_of(ages: impl IntoIterator<Item = Option<(u64, u64)>>) -> Option<(u64, u64)> {
    ages.into_iter().flatten().fold(
        None,
        |worst: Option<(u64, u64)>, (age, threshold)| match worst {
            Some((a, t)) if a.saturating_sub(t) >= age.saturating_sub(threshold) => worst,
            _ => Some((age, threshold)),
        },
    )
}

pub fn from_age(age_s: u64, threshold_s: u64, why: &str) -> PriceStatus {
    if age_s > threshold_s {
        PriceStatus::Stale { age_s, threshold_s }
    } else {
        PriceStatus::Refused {
            why: why.to_string(),
        }
    }
}

pub fn sentence(s: &PriceStatus) -> &'static str {
    match s {
        PriceStatus::Priced => "Price read.",
        PriceStatus::NoRoute => "This token has no price route in this Safe's module.",
        PriceStatus::Stale { .. } => {
            "This token has a price route, but its latest price is older than the module allows (often because its market is closed). It will price again once the feed updates."
        }
        PriceStatus::Refused { .. } => {
            "This token has a price route, but the module did not return a price just now."
        }
        PriceStatus::Unavailable { .. } => {
            "The price could not be read right now; try again shortly."
        }
    }
}

alloy::sol! {
    #[sol(rpc)]
    interface IFeedAge {
        function latestRoundData() external view returns (uint80, int256, uint256, uint256 updatedAt, uint80);
    }
}

/// The oldest leg's age and that leg's own module threshold, at the head.
/// `None` when any read fails (the caller then says "refused", never "stale").
pub async fn feed_age<P: Provider<Ethereum>>(
    provider: &P,
    module: Address,
    token: Address,
) -> Option<(u64, u64)> {
    // Advisory, so a head asked within a second is shared.
    let head = crate::chain::read_cache::shared_head(provider).await.ok()?;
    let now = provider
        .get_block_by_number(head.into())
        .await
        .ok()??
        .header
        .timestamp;
    let route = crate::reads::oracle::read_feed_routes(provider, module, &[token], head)
        .await
        .ok()?
        .into_iter()
        .next()?;
    let mut legs = Vec::new();
    for (feed, threshold) in [
        (route.feed1, Some(route.stale_threshold1_s)),
        (route.feed2, route.stale_threshold2_s),
    ] {
        let Some(threshold) = threshold else { continue };
        if feed == Address::ZERO {
            continue;
        }
        let updated: u64 = IFeedAge::new(feed, provider)
            .latestRoundData()
            .block(head.into())
            .call()
            .await
            .ok()?
            .updatedAt
            .try_into()
            .ok()?;
        legs.push((updated, threshold));
    }
    worst_leg(now, &legs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registered_route_whose_price_call_reverted_is_not_no_feed() {
        assert_eq!(
            from_read_error("isFeedRouteRegistered: error sending request"),
            ReadFailure::RouteLookup
        );
        assert_eq!(
            from_read_error(
                "getReferencePrice: server returned an error response: execution reverted: 0x…"
            ),
            ReadFailure::PriceCall { reverted: true }
        );
        assert_eq!(
            from_read_error("getPrice: connection closed"),
            ReadFailure::PriceCall { reverted: false }
        );
        // The module's own threshold decides staleness (432000 s on stocks is deliberate).
        assert_eq!(
            from_age(500_000, 432_000, "reverted"),
            PriceStatus::Stale {
                age_s: 500_000,
                threshold_s: 432_000
            }
        );
        assert_eq!(
            from_age(10, 432_000, "reverted"),
            PriceStatus::Refused {
                why: "reverted".into()
            }
        );
    }

    /// makinax renders `Error::Rpc` as `rpc: <call>: <cause>`; the call name
    /// is what decides, with or without that prefix.
    #[test]
    fn the_rendered_makinax_error_prefix_does_not_hide_the_call() {
        assert_eq!(
            from_read_error("rpc: isFeedRouteRegistered: error sending request"),
            ReadFailure::RouteLookup
        );
        assert_eq!(
            from_read_error("rpc: getPrice: server returned an error response: execution reverted"),
            ReadFailure::PriceCall { reverted: true }
        );
    }

    /// Nodes word a revert differently; alloy renders the JSON-RPC error code, and code 3 is
    /// "execution reverted".
    #[test]
    fn a_revert_is_recognised_in_the_usual_node_wordings() {
        for message in [
            "rpc: getPrice: server returned an error response: error code 3: execution reverted, data: \"0x\"",
            "getReferencePrice: server returned an error response: error code 3: some other words",
            "getPrice: Execution Reverted",
            "getPrice: server returned an error response: error code -32015: VM execution error.",
        ] {
            assert_eq!(
                from_read_error(message),
                ReadFailure::PriceCall { reverted: true },
                "{message}"
            );
        }
        assert_eq!(
            from_read_error(
                "getPrice: server returned an error response: error code 30: rate limited"
            ),
            ReadFailure::PriceCall { reverted: false }
        );
        assert_eq!(
            from_read_error("getPrice: error code -32005: limit exceeded"),
            ReadFailure::PriceCall { reverted: false }
        );
    }

    /// The age arithmetic, without a provider. The leg furthest past its own threshold decides; a
    /// leg not yet updated counts as age 0.
    #[test]
    fn the_worst_leg_is_the_one_furthest_past_its_own_threshold() {
        let now = 1_000_000;
        assert_eq!(worst_leg(now, &[]), None);
        // (updated_at, threshold)
        assert_eq!(worst_leg(now, &[(now - 10, 3_600)]), Some((10, 3_600)));
        assert_eq!(
            worst_leg(now, &[(now - 500_000, 432_000), (now - 4_000, 3_600)]),
            Some((500_000, 432_000))
        );
        assert_eq!(
            worst_leg(now, &[(now - 100, 432_000), (now - 4_000, 3_600)]),
            Some((4_000, 3_600))
        );
        assert_eq!(worst_leg(now, &[(now + 5, 60)]), Some((0, 60)));
        // Across the base and the quote route: either one stale is stale.
        assert_eq!(
            worst_of([Some((10, 3_600)), Some((90_000, 86_400))]),
            Some((90_000, 86_400))
        );
        assert_eq!(worst_of([None, Some((10, 3_600))]), Some((10, 3_600)));
        assert_eq!(worst_of([None, None]), None);
    }

    /// The tool's error branch, as a pure function.
    #[test]
    fn every_read_failure_maps_to_one_status() {
        let why = "getPrice: execution reverted";
        assert_eq!(
            status_from_failure(ReadFailure::RouteLookup, why, Some((9, 1))),
            PriceStatus::Unavailable { why: why.into() }
        );
        assert_eq!(
            status_from_failure(
                ReadFailure::PriceCall { reverted: false },
                why,
                Some((9, 1))
            ),
            PriceStatus::Unavailable { why: why.into() }
        );
        assert_eq!(
            status_from_failure(ReadFailure::PriceCall { reverted: true }, why, Some((9, 1))),
            PriceStatus::Stale {
                age_s: 9,
                threshold_s: 1
            }
        );
        assert_eq!(
            status_from_failure(ReadFailure::PriceCall { reverted: true }, why, Some((1, 9))),
            PriceStatus::Refused { why: why.into() }
        );
        assert_eq!(
            status_from_failure(ReadFailure::PriceCall { reverted: true }, why, None),
            PriceStatus::Refused { why: why.into() }
        );
        assert_eq!(
            registered_after(ReadFailure::RouteLookup),
            serde_json::Value::Null
        );
        assert_eq!(
            registered_after(ReadFailure::PriceCall { reverted: true }),
            serde_json::json!(true)
        );
    }

    #[test]
    fn only_no_route_says_there_is_no_price_route() {
        assert!(sentence(&PriceStatus::NoRoute).contains("no price route"));
        for s in [
            PriceStatus::Stale {
                age_s: 1,
                threshold_s: 1,
            },
            PriceStatus::Refused { why: "x".into() },
            PriceStatus::Unavailable { why: "x".into() },
            PriceStatus::Priced,
        ] {
            let text = sentence(&s);
            assert!(
                !text.contains("no price route") && !text.to_lowercase().contains("no feed"),
                "{text}"
            );
        }
        assert_eq!(
            serde_json::to_value(PriceStatus::Stale {
                age_s: 5,
                threshold_s: 4
            })
            .unwrap(),
            serde_json::json!({"status":"stale","age_s":5,"threshold_s":4})
        );
    }
}
