//! The curator's billing picture (`GET /v1/billing_status`) and the collect
//! poke (`POST /v1/billing/check_now`).
//!
//! Status is read-class. `check_now` is the second hop after a Safe USDC
//! approval: the **server** collects against the allowance. Approval is not
//! payment. A body `{"tier":"basic"|"pro"}` pulls one period; an empty body
//! is poke+join only and does not collect. The response is the
//! billing_status picture plus `collect.outcome` (all money outcomes are 200;
//! a garbled body is the one 400).
//!
//! Authenticate with the Safe's `dlk_` key. Never echo it.
//!
//! For paid-install, Orbit applies a **narrow** entitlement predicate
//! (any layer `current` or `grace`). Everything else is passed through.

use serde_json::Value;

/// One billing read, classified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BillingRead {
    /// 2xx with a JSON body — the curator's picture, verbatim.
    Reported(Value),
    /// The curator refused the key (401/403/402): the key is not accepted
    /// for this read. Body carried verbatim — it names the cause
    /// (`missing_key`, `unknown_key`, …).
    Refused { status: u16, body: String },
    /// 403 `access_code_required` — the key is fine but needs an
    /// access code during early access. Its own state, so nothing reads
    /// it as a bad key or a lapsed plan.
    AccessCodeRequired,
    /// The request was turned away before the curator did any work: its rate
    /// limit (429) or the throttle in front of it (503 with a page, not JSON).
    /// Nothing was read and, for a collection request, nothing was sent.
    Throttled { retry_after_s: Option<u64> },
    /// Any other non-2xx, or a 2xx that was not JSON: the curator did not
    /// answer the question. Never read as "no subscription".
    Unanswered(String),
}

/// What the person is told when a plan payment was turned away by a rate limit.
pub const THROTTLED_WORDS: &str = "Orbit's plan service is busy right now, so the payment \
     wasn't tried. Nothing was charged. Your agent tries again a little later.";

/// The longest wait Orbit passes on from a `Retry-After`.
pub const RETRY_AFTER_MAX_S: u64 = 3600;

/// Classify a transport answer: a throttle by its status code (never by what
/// the body says), anything else by [`classify`]. `retry_after` is the
/// `Retry-After` header in whole seconds, when one came.
pub fn classify_response(status: u16, retry_after: Option<&str>, body: &str) -> BillingRead {
    let json = serde_json::from_str::<Value>(body).ok();
    let throttled = status == 429 || (status == 503 && json.is_none());
    if !throttled {
        return classify(status, body);
    }
    let from_body = json.as_ref().and_then(|v| {
        v.get("retry_after_s")
            .or_else(|| v.get("retry_after"))
            .and_then(Value::as_u64)
    });
    BillingRead::Throttled {
        retry_after_s: retry_after
            .and_then(|h| h.trim().parse::<u64>().ok())
            .or(from_body)
            .map(|s| s.min(RETRY_AFTER_MAX_S)),
    }
}

async fn classified(resp: reqwest::Response) -> BillingRead {
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = resp.text().await.unwrap_or_default();
    classify_response(status, retry_after.as_deref(), &body)
}

/// Classify a billing response. Pure.
pub fn classify(status: u16, body: &str) -> BillingRead {
    match status {
        200..=299 => match serde_json::from_str::<Value>(body) {
            Ok(v) if v.is_object() => BillingRead::Reported(v),
            Ok(_) => BillingRead::Unanswered(format!(
                "the curator answered HTTP {status} with JSON that is not an object, so it was \
                 not a billing picture: {body}"
            )),
            Err(e) => BillingRead::Unanswered(format!(
                "the curator answered HTTP {status} but the body was not JSON ({e}): {body}"
            )),
        },
        403 if crate::access_code::is_data_required(status, body) => {
            BillingRead::AccessCodeRequired
        }
        401..=403 => BillingRead::Refused {
            status,
            body: body.to_string(),
        },
        _ => BillingRead::Unanswered(format!(
            "the curator answered HTTP {status} when asked for billing status: {body}"
        )),
    }
}

/// Verified access rank from the issuer's current response. Modern grant and
/// payment-index semantics share the same predicate on install and in the UI.
/// An old/null payment index is not a grant expiry or an HTTP freshness clock.
pub fn verified_access_rank(picture: &Value, safe: alloy::primitives::Address) -> Option<usize> {
    if picture
        .get("safe")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<alloy::primitives::Address>().ok())
        != Some(safe)
    {
        return None;
    }
    let layers = picture.get("layers")?.as_array()?;
    let modern = picture.get("effective_tier").is_some()
        || layers.iter().any(|l| l.get("entitled").is_some());
    if modern {
        let effective = picture.get("effective_tier")?.as_object()?;
        let rank = effective.get("rank")?.as_u64()? as usize;
        let id_rank = crate::packages::tier_rank(effective.get("id")?.as_str()?)?;
        let granted = effective.get("granted_rank")?.as_u64()? as usize;
        let paid = match effective.get("paid_rank")? {
            Value::Null => 0,
            v => v.as_u64()? as usize,
        };
        if rank > 2 || granted > 2 || paid > 2 || rank != id_rank || rank != paid.max(granted) {
            return None;
        }
        let mut observed_paid = 0;
        for layer in layers {
            let tier = crate::packages::tier_rank(layer.get("tier")?.as_str()?)?;
            if layer.get("rank")?.as_u64()? as usize != tier {
                return None;
            }
            if layer.get("entitled")?.as_bool()? {
                observed_paid = observed_paid.max(tier);
            }
        }
        return (observed_paid == paid).then_some(rank);
    }
    // Compatibility with older complete layer responses only. Malformed modern
    // fields never fall back here and cannot widen access.
    let mut rank = 0;
    for layer in layers {
        let tier = crate::packages::tier_rank(layer.get("tier")?.as_str()?)?;
        match layer.get("state")?.as_str()? {
            "current" | "grace" => rank = rank.max(tier),
            "lapsed" | "expired" | "inactive" | "unpaid" | "none" => {}
            _ => return None,
        }
    }
    Some(rank)
}

/// Fetch a fresh Safe-bound picture before installation; an old UI result never
/// authorizes mutation. Granted access is not proof of a new payment.
pub fn paid_package_entitled(
    picture: &Value,
    safe: alloy::primitives::Address,
    minimum: Option<&str>,
) -> bool {
    let Some(required) = minimum.map(crate::packages::tier_rank).unwrap_or(Some(1)) else {
        return false;
    };
    verified_access_rank(picture, safe).is_some_and(|rank| rank >= required)
}

/// Measured sibling of `/v1/billing_status`. Do not invent another path.
pub fn check_now_url(endpoint: &str) -> String {
    format!(
        "{}/v1/billing/check_now",
        crate::packages::catalog::feed_origin(endpoint)
    )
}

pub fn billing_status_url(endpoint: &str) -> String {
    format!(
        "{}/v1/billing_status",
        crate::packages::catalog::feed_origin(endpoint)
    )
}

/// Why a billing request was not sent: the key belongs to another origin, or
/// the endpoint is not https. Callers check [`crate::key_scope::bearer_for`]
/// first and say so in plain words; this is the transport's own refusal.
pub const KEY_NOT_SENT: &str =
    "the key was not sent: this billing address is not the one the key was issued for";

/// `GET {endpoint}/v1/billing_status` with the bearer key, through the shared
/// key gate ([`crate::key_scope`]). Transport half.
pub async fn fetch(
    http: &reqwest::Client,
    endpoint: &str,
    key: &crate::key_scope::ScopedKey,
) -> BillingRead {
    let url = billing_status_url(endpoint);
    if crate::key_scope::bearer_for(&url, key).is_none() {
        return BillingRead::Unanswered(KEY_NOT_SENT.into());
    }
    match crate::feed::get_with_local_retry(|| {
        crate::key_scope::authorize(http.get(&url), &url, Some(key))
    })
    .await
    {
        Ok(resp) => classified(resp).await,
        Err(e) => BillingRead::Unanswered(format!("could not reach the curator at {url}: {e}")),
    }
}

/// Only these two values pull. Anything else is an Orbit defect.
pub fn parse_collect_tier(s: &str) -> std::result::Result<&'static str, String> {
    match s.trim() {
        "basic" => Ok("basic"),
        "pro" => Ok("pro"),
        other => Err(format!(
            "check_now `tier` must be `basic` or `pro`, got `{other}`"
        )),
    }
}

/// POST body that actually collects. Empty `{}` is poke+join only.
pub fn check_now_body(tier: &str) -> std::result::Result<serde_json::Value, String> {
    Ok(serde_json::json!({ "tier": parse_collect_tier(tier)? }))
}

/// The collect body with the signed "checkout complete" statement for this
/// plan, when Orbit holds one (`{tier, attestation}`). Without one the body
/// carries only the tier.
pub fn check_now_body_with(
    tier: &str,
    attestation: Option<&serde_json::Value>,
) -> std::result::Result<serde_json::Value, String> {
    let mut body = check_now_body(tier)?;
    if let Some(a) = attestation {
        body["attestation"] = a.clone();
    }
    Ok(body)
}

/// `collect.outcome` value: the curator definitely did not collect (the
/// body's `reason` carries the internal cause; Orbit never shows it).
pub const COLLECT_REFUSED: &str = "refused";
/// `collect.outcome` value: the curator could not finish its checks; retry.
pub const COLLECT_CHECKS_UNAVAILABLE: &str = "screen_unavailable";

/// `collect.outcome` from a 200 picture. Absent = old poke+join (no pull).
pub fn collect_outcome(picture: &Value) -> Option<&str> {
    picture
        .get("collect")
        .and_then(|c| c.get("outcome"))
        .and_then(|o| o.as_str())
}

/// `POST {endpoint}/v1/billing/check_now {"tier":"basic"|"pro"}` — collect.
/// The Safe is the key binding. 45s timeout at the caller: a join can wait
/// 30s. Cooldown / free mode (`free_beta`) / join-timeout are still 200 with
/// `checked: false`, not a 4xx. Money outcomes are 200 + `collect.outcome`.
pub async fn poke(
    http: &reqwest::Client,
    endpoint: &str,
    key: &crate::key_scope::ScopedKey,
    tier: &str,
    attestation: Option<&serde_json::Value>,
) -> BillingRead {
    let url = check_now_url(endpoint);
    let body = match check_now_body_with(tier, attestation) {
        Ok(v) => v,
        Err(e) => return BillingRead::Unanswered(e),
    };
    if crate::key_scope::bearer_for(&url, key).is_none() {
        return BillingRead::Unanswered(KEY_NOT_SENT.into());
    }
    match crate::key_scope::authorize(http.post(&url), &url, Some(key))
        .json(&body)
        .send()
        .await
    {
        Ok(resp) => classified(resp).await,
        Err(e) => BillingRead::Unanswered(format!("could not reach the curator at {url}: {e}")),
    }
}

/// Reconcile the subscriber index without requesting collection. An absent
/// tier is the server's explicit poke/join contract; never pass tier here.
pub async fn reconcile(
    http: &reqwest::Client,
    endpoint: &str,
    key: &crate::key_scope::ScopedKey,
) -> BillingRead {
    let url = check_now_url(endpoint);
    if crate::key_scope::bearer_for(&url, key).is_none() {
        return BillingRead::Unanswered(KEY_NOT_SENT.into());
    }
    match crate::key_scope::authorize(http.post(&url), &url, Some(key))
        .json(&serde_json::json!({}))
        .send()
        .await
    {
        Ok(resp) => classified(resp).await,
        Err(_) => BillingRead::Unanswered(
            "Could not reconcile the curator index; no collection was requested".into(),
        ),
    }
}

/// State-only predicate kept for legacy fixture comparison.
/// Runtime authorization uses verified_access_rank with an exact Safe binding.
#[cfg(test)]
fn paid_install_entitled(picture: &Value) -> bool {
    picture
        .get("layers")
        .and_then(|l| l.as_array())
        .is_some_and(|layers| {
            layers.iter().any(|layer| {
                matches!(
                    layer.get("state").and_then(|s| s.as_str()),
                    Some("current") | Some("grace")
                )
            })
        })
}

#[cfg(test)]
mod key_scope_tests {
    use super::*;

    /// The transport itself refuses a key for another origin, or for plain
    /// http: nothing connects, and the reason is the plain KEY_NOT_SENT.
    #[tokio::test]
    async fn billing_transport_sends_a_key_only_to_its_own_origin() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let endpoint = format!("http://127.0.0.1:{port}");
        // Hermetic and bounded: a request that wrongly goes out meets a
        // listener that never answers, and must fail in seconds, not hang.
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        for key in [
            crate::key_scope::ScopedKey::new("k", "https://feed.dialectic.com"),
            crate::key_scope::ScopedKey::new("k", format!("http://127.0.0.1:{}", port + 1)),
            crate::key_scope::ScopedKey::new("k", "http://billing.example.invalid"),
        ] {
            for read in [
                fetch(&http, &endpoint, &key).await,
                reconcile(&http, &endpoint, &key).await,
                poke(&http, &endpoint, &key, "basic", None).await,
            ] {
                assert!(
                    matches!(&read, BillingRead::Unanswered(m) if m == KEY_NOT_SENT),
                    "{key:?}: {read:?}"
                );
            }
        }
        let nothing = tokio::time::timeout(std::time::Duration::from_millis(200), l.accept()).await;
        assert!(nothing.is_err(), "the billing endpoint was contacted");
        assert_eq!(
            fetch(
                &http,
                "http://billing.example.invalid",
                &crate::key_scope::ScopedKey::new("k", "http://billing.example.invalid"),
            )
            .await,
            BillingRead::Unanswered(KEY_NOT_SENT.into())
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_2xx_object_is_the_curators_picture_verbatim() {
        let body =
            r#"{"subscriber":"s","mode":"onchain","layers":[{"tier":"basic","state":"current"}]}"#;
        match classify(200, body) {
            BillingRead::Reported(v) => {
                assert_eq!(v["layers"][0]["state"], "current");
                assert_eq!(v["mode"], "onchain");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_refused_key_carries_the_curators_own_cause() {
        assert_eq!(
            classify(401, r#"{"error":"unknown_key"}"#),
            BillingRead::Refused {
                status: 401,
                body: r#"{"error":"unknown_key"}"#.into()
            }
        );
        assert!(matches!(
            classify(402, "{}"),
            BillingRead::Refused { status: 402, .. }
        ));
        assert!(matches!(
            classify(403, "{}"),
            BillingRead::Refused { status: 403, .. }
        ));
    }

    #[test]
    fn access_code_required_is_its_own_state() {
        assert_eq!(
            classify(403, r#"{"error":"access_code_required"}"#),
            BillingRead::AccessCodeRequired
        );
        // Only that slug, and only on 403.
        assert!(matches!(
            classify(403, r#"{"error":"not_owner"}"#),
            BillingRead::Refused { status: 403, .. }
        ));
        assert!(matches!(
            classify(401, r#"{"error":"access_code_required"}"#),
            BillingRead::Refused { status: 401, .. }
        ));
    }

    /// The distinction that keeps a gateway hiccup from reading as "lapsed":
    /// a curator that did not answer has not said anything about billing.
    #[test]
    fn anything_else_is_unanswered_never_a_billing_fact() {
        for (status, body) in [
            (500u16, "boom"),
            (503, "gateway"),
            (429, "slow"),
            (404, "gone"),
        ] {
            match classify(status, body) {
                BillingRead::Unanswered(why) => {
                    assert!(why.contains(&status.to_string()), "{why}");
                    assert!(why.contains(body), "{why}");
                }
                other => panic!("HTTP {status} classified {other:?}"),
            }
        }
        assert!(matches!(
            classify(200, "<html>maintenance</html>"),
            BillingRead::Unanswered(_)
        ));
        assert!(matches!(classify(200, "[1,2]"), BillingRead::Unanswered(_)));
    }

    /// A throttle is told by its status code alone, whatever the body says: 429 always, 503
    /// only when the body is not JSON (the throttle in front of the curator). The wait comes
    /// from the header first, then the body, and is bounded.
    #[test]
    fn a_throttle_is_classified_by_status_never_by_body() {
        let t = |s| BillingRead::Throttled { retry_after_s: s };
        assert_eq!(
            classify_response(
                429,
                Some("12"),
                r#"{"error":"rate_limited","retry_after_s":30}"#
            ),
            t(Some(12))
        );
        assert_eq!(
            classify_response(429, None, r#"{"error":"rate_limited","retry_after_s":30}"#),
            t(Some(30))
        );
        assert_eq!(
            classify_response(429, None, r#"{"error": "cooldown", "retry_after": 10}"#),
            t(Some(10))
        );
        assert_eq!(classify_response(429, None, "slow"), t(None));
        assert_eq!(
            classify_response(429, None, r#"{"error":"checkout_needed"}"#),
            t(None)
        );
        assert_eq!(classify_response(429, Some("soon"), ""), t(None));
        assert_eq!(
            classify_response(429, Some("999999"), ""),
            t(Some(RETRY_AFTER_MAX_S))
        );
        assert_eq!(
            classify_response(503, None, "<html>Service Unavailable</html>"),
            t(None)
        );
        // The curator's own 503, a gateway error, and every other answer are unchanged.
        for (status, body) in [
            (503u16, r#"{"error":"unavailable"}"#),
            (502, "<html>bad gateway</html>"),
            (504, "<html>timeout</html>"),
            (500, "boom"),
        ] {
            assert!(
                matches!(
                    classify_response(status, Some("5"), body),
                    BillingRead::Unanswered(_)
                ),
                "{status}"
            );
        }
        assert_eq!(
            classify_response(
                200,
                None,
                r#"{"checked":false,"retry_after_s":20,"layers":[]}"#
            ),
            classify(200, r#"{"checked":false,"retry_after_s":20,"layers":[]}"#)
        );
        assert_eq!(
            classify_response(403, None, r#"{"error":"checkout_needed"}"#),
            classify(403, r#"{"error":"checkout_needed"}"#)
        );
    }

    #[test]
    fn check_now_is_the_measured_billing_sibling() {
        assert_eq!(
            check_now_url("https://feed.dialectic.com"),
            "https://feed.dialectic.com/v1/billing/check_now"
        );
        assert_eq!(
            check_now_url("https://feed.dialectic.com/"),
            "https://feed.dialectic.com/v1/billing/check_now"
        );
        assert!(
            !check_now_url("https://feed.dialectic.com").contains("/v1/account"),
            "do not invent /v1/account"
        );
        assert_eq!(
            billing_status_url("https://feed.dialectic.com"),
            "https://feed.dialectic.com/v1/billing_status"
        );
        assert_eq!(
            billing_status_url("https://feed.dialectic.com/v1/register"),
            "https://feed.dialectic.com/v1/billing_status"
        );
        assert_eq!(
            check_now_url("https://feed.dialectic.com/v1/catalog"),
            "https://feed.dialectic.com/v1/billing/check_now"
        );
    }

    #[test]
    fn paid_install_entitled_is_current_or_grace_only() {
        let current = serde_json::json!({
            "layers": [{"tier": "basic", "state": "current"}]
        });
        let grace = serde_json::json!({
            "layers": [{"tier": "pro", "state": "grace"}]
        });
        let lapsed = serde_json::json!({
            "layers": [{"tier": "basic", "state": "lapsed"}]
        });
        assert!(paid_install_entitled(&current));
        assert!(paid_install_entitled(&grace));
        assert!(!paid_install_entitled(&lapsed));
        assert!(!paid_install_entitled(&serde_json::json!({})));
        assert!(!paid_install_entitled(&serde_json::json!({"layers": []})));
    }

    #[test]
    fn check_now_200_with_checked_false_is_still_a_picture() {
        match classify(200, r#"{"checked":false,"retry_after_s":30,"layers":[]}"#) {
            BillingRead::Reported(v) => assert_eq!(v["checked"], false),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn collect_tier_is_basic_or_pro_only() {
        assert_eq!(parse_collect_tier("basic").unwrap(), "basic");
        assert_eq!(parse_collect_tier("pro").unwrap(), "pro");
        assert!(parse_collect_tier("free").is_err());
        assert!(parse_collect_tier("").is_err());
        let body = check_now_body("pro").unwrap();
        assert_eq!(body, serde_json::json!({"tier": "pro"}));
    }

    /// Empty `{}` is poke+join only. The collect hop POSTs `{"tier":…}`.
    #[tokio::test]
    async fn poke_posts_tier_json_to_measured_check_now() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut sock, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"checked":true,"layers":[{"tier":"pro","state":"current"}],"collect":{"outcome":"pulled","tier":"pro"}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        let http = reqwest::Client::new();
        let endpoint = format!("http://127.0.0.1:{port}");
        let key = crate::key_scope::ScopedKey::new("dlk_test_key", endpoint.as_str());
        let read = poke(&http, &endpoint, &key, "pro", None).await;
        let raw = h.await.unwrap();
        assert!(raw.contains("POST /v1/billing/check_now HTTP/1.1"), "{raw}");
        assert!(
            raw.contains(r#""tier":"pro""#) || raw.contains(r#""tier": "pro""#),
            "collect body must name the tier, empty {{}} does not collect: {raw}"
        );
        assert!(
            raw.to_ascii_lowercase()
                .contains("authorization: bearer dlk_test_key"),
            "{raw}"
        );
        match read {
            BillingRead::Reported(v) => assert_eq!(collect_outcome(&v), Some("pulled")),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn poke_rejects_a_non_collect_tier_without_hitting_the_wire() {
        let http = reqwest::Client::new();
        let key = crate::key_scope::ScopedKey::new("dlk_x", "http://127.0.0.1:1");
        match poke(&http, "http://127.0.0.1:1", &key, "free", None).await {
            BillingRead::Unanswered(why) => {
                assert!(why.contains("basic") && why.contains("pro"), "{why}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod package_entitlement_tests {
    use super::*;
    #[test]
    fn paid_access_requires_reported_safe_current_window_and_sufficient_tier() {
        let safe = alloy::primitives::Address::repeat_byte(1);
        let picture =
            |state, tier| serde_json::json!({"safe":safe,"layers":[{"state":state,"tier":tier}]});
        for state in ["current", "grace"] {
            assert!(paid_package_entitled(
                &picture(state, "pro"),
                safe,
                Some("basic")
            ));
            assert!(paid_package_entitled(
                &picture(state, "pro"),
                safe,
                Some("pro")
            ));
        }
        assert!(!paid_package_entitled(
            &picture("current", "basic"),
            safe,
            Some("pro")
        ));
        for state in ["lapsed", "pending", "unknown"] {
            assert!(!paid_package_entitled(
                &picture(state, "pro"),
                safe,
                Some("basic")
            ));
        }
        assert!(!paid_package_entitled(
            &picture("current", "pro"),
            alloy::primitives::Address::repeat_byte(2),
            Some("basic")
        ));
        assert!(!paid_package_entitled(
            &serde_json::json!({"layers":[{"state":"current","tier":"pro"}]}),
            safe,
            Some("basic")
        ));
        assert!(!paid_package_entitled(
            &picture("current", "pro"),
            safe,
            Some("unknown")
        ));
    }
}

#[cfg(test)]
mod modern_entitlement_tests {
    use super::*;
    #[test]
    fn modern_issuer_access_fixtures_preserve_grants_index_lag_and_refusals() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/billing-entitlement-cases.json"
        ))
        .unwrap();
        let safe = fixture["expected_safe"].as_str().unwrap().parse().unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let Some(expected) = case["expected_entitled"].as_bool() else {
                continue;
            };
            assert_eq!(
                paid_package_entitled(
                    &case["fresh_billing_response"],
                    safe,
                    case["required_tier"].as_str()
                ),
                expected,
                "{}",
                case["id"]
            );
        }
    }
}
