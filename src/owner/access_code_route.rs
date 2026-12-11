//! The owner page's access-code step. `POST {code}` checks the
//! code and keeps an accepted one, the same as the agent's
//! `record_access_code`; the wizard reads whether one is needed from
//! `get_onboarding_status.access_code` (`{needed, masked}`).
//!
//! Owner token AND same origin, like every owner write. Every answer is
//! `{state, message}` in the owner's words.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};

use super::{AppState, authed};

pub const ROUTE: &str = "/api/owner/access-code";

/// A token or origin problem, in plain words (never "wrong code").
pub const REFRESH_PAGE: &str = "Refresh this page, then try again.";
/// A request the route could not read (too big, unknown fields).
pub const NOT_UNDERSTOOD: &str = "Nothing changed. The request was not understood.";
/// An accepted code that could not be written to this computer.
pub const SAVE_FAILED: &str = "Orbit couldn't save the code on this computer. Try again.";

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CodeBody {
    /// Empty when only the Terms are left (a code recorded earlier).
    #[serde(default)]
    code: String,
    /// Present when the owner pressed "Accept Terms and continue":
    /// the version and hash of the text the page showed.
    #[serde(default)]
    terms: Option<TermsBody>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TermsBody {
    /// Billing's integer Terms version (a string is refused).
    terms_version: u32,
    text_hash: String,
}

/// Record the page's Terms acceptance; `None` when it was recorded.
pub(crate) fn accept_page_terms(
    state_dir: &std::path::Path,
    terms_version: u32,
    text_hash: &str,
) -> Option<serde_json::Value> {
    match crate::terms::accept(
        state_dir,
        terms_version,
        text_hash,
        crate::terms::Method::Page,
        chrono::Utc::now().timestamp(),
    ) {
        Ok(()) => None,
        Err(r) => Some(terms_refused(r)),
    }
}

/// The page's answer for an acceptance that was not recorded.
fn terms_refused(r: crate::terms::Refusal) -> serde_json::Value {
    serde_json::json!({
        "state": "try_later",
        "terms_state": r.state(),
        "message": match r {
            crate::terms::Refusal::WrongText => REFRESH_PAGE,
            other => other.message(),
        },
    })
}

/// Whether the page showed the Terms this build shows (the same test
/// `terms::accept` applies before it records anything). The text hash
/// decides: an earlier text carried the same number.
fn terms_are_current(t: &TermsBody) -> bool {
    crate::terms::is_current_text(&t.text_hash) && t.terms_version == crate::terms::VERSION
}

/// The answer for one code, `{state, message}`. `wallet_exists`: this
/// install already has a configured Safe, so a country refusal says the
/// sentence for a wallet that exists.
#[cfg(test)]
pub(crate) async fn answer(
    http: &reqwest::Client,
    endpoint: &str,
    state_dir: &std::path::Path,
    code: &str,
    wallet_exists: bool,
) -> serde_json::Value {
    answer_for(http, endpoint, state_dir, code, wallet_exists, None).await
}

/// [`answer`], sending the install's Safe with the check when it has one. A
/// residence answer is the approved sentence with its `link`, which the page
/// shows as a link.
pub(crate) async fn answer_for(
    http: &reqwest::Client,
    endpoint: &str,
    state_dir: &std::path::Path,
    code: &str,
    wallet_exists: bool,
    safe: Option<alloy::primitives::Address>,
) -> serde_json::Value {
    match crate::access_code::check_and_record(http, endpoint, state_dir, code, safe).await {
        Ok(outcome) if outcome.is_residence() => {
            match crate::access_code::kept_residence_check(state_dir) {
                Some(check) => serde_json::json!({
                    "state": check.code,
                    "message": check.owner_words(),
                    "link": check.link,
                }),
                None => serde_json::json!({
                    "state": crate::access_code::CheckOutcome::TryLater.state(),
                    "message": crate::access_code::TRY_LATER,
                }),
            }
        }
        Ok(outcome) => {
            let message = match outcome {
                crate::access_code::CheckOutcome::CountryNotSupported => {
                    crate::access_code::country_refusal(wallet_exists).0
                }
                other => other.message(),
            };
            serde_json::json!({ "state": outcome.state(), "message": message })
        }
        Err(e) => {
            tracing::warn!(error = %e, "the access code could not be saved");
            serde_json::json!({ "state": "try_later", "message": SAVE_FAILED })
        }
    }
}

pub(super) async fn access_code_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CodeBody>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error": "unauthorized", "message": REFRESH_PAGE})),
        )
            .into_response();
    }
    if !super::owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "wrong_origin", "message": REFRESH_PAGE})),
        )
            .into_response();
    }
    let Ok(Json(CodeBody { code, terms })) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": NOT_UNDERSTOOD, "message": NOT_UNDERSTOOD})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    let state_dir = ctx.settings.state_dir();
    let http = crate::feed::http_client_15s();
    let endpoint = crate::access_code::check_endpoint();
    // While a country refusal is remembered, a post without a code asks again
    // with the code that was refused (the page does this once per load).
    let code = if code.trim().is_empty() {
        crate::access_code::country_refused_code(&ctx.settings).unwrap_or(code)
    } else {
        code
    };
    let wallet_exists = crate::access_code::has_configured_safe(&ctx.settings);
    let safe = crate::access_code::known_safe(&ctx.settings);
    let Some(t) = terms else {
        return Json(answer_for(&http, &endpoint, &state_dir, &code, wallet_exists, safe).await)
            .into_response();
    };
    // With a code to check, the Terms are recorded only once the code is
    // accepted: a refusal for the country, a code that isn't valid or a check
    // that couldn't be made leaves no acceptance behind. Terms the page showed
    // in other words stop here, before any check.
    let mut checked = None;
    if !code.trim().is_empty() {
        if !terms_are_current(&t) {
            return Json(terms_refused(crate::terms::Refusal::WrongText)).into_response();
        }
        let v = answer_for(&http, &endpoint, &state_dir, &code, wallet_exists, safe).await;
        if v["state"] != crate::access_code::CheckOutcome::Accepted.state() {
            return Json(v).into_response();
        }
        checked = Some(v);
    }
    if let Some(refused) = accept_page_terms(&state_dir, t.terms_version, &t.text_hash) {
        return Json(refused).into_response();
    }
    // An install that already holds its key posts the acceptance now (billing
    // configured), not at its next mint.
    #[cfg(feature = "write")]
    if let Some(service) = state.service.as_ref() {
        service.spawn_terms_flush();
    }
    Json(checked.unwrap_or_else(
        || serde_json::json!({"state": "accepted", "message": crate::terms::ACCEPTED}),
    ))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn serve(status: u16, body: &'static str) -> String {
        let app = axum::Router::new().route(
            "/v1/codes/check",
            axum::routing::post(move || async move {
                (
                    StatusCode::from_u16(status).unwrap(),
                    [("content-type", "application/json")],
                    body,
                )
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        url
    }

    /// The country refusal says the sentence for the stage Orbit is at: a
    /// wallet that already exists is told it keeps working, and "nothing was
    /// created" is never said to it.
    #[tokio::test]
    async fn a_country_refusal_names_the_wallet_only_when_one_exists() {
        let url = serve(403, r#"{"error":"country_not_supported"}"#).await;
        let client = reqwest::Client::new();
        let dir = tempfile::tempdir().unwrap();
        let before = answer(&client, &url, dir.path(), "ORB-7K2P-9QXM", false).await;
        assert_eq!(
            before["message"],
            "Orbit isn't available in the country you're connecting from, so setup can't start. Nothing was created or charged. If you live elsewhere and are travelling, set Orbit up once you're home."
        );
        let dir = tempfile::tempdir().unwrap();
        let after = answer(&client, &url, dir.path(), "ORB-7K2P-9QXM", true).await;
        assert_eq!(after["state"], "country_not_supported");
        assert_eq!(
            after["message"],
            "Orbit isn't available in the country you're connecting from, so setup can't continue. Your wallet is yours and keeps working without Orbit. Orbit charged you nothing; network fees already paid can't be returned. If you live elsewhere and are travelling, continue once you're home."
        );
    }

    #[tokio::test]
    async fn every_check_answer_is_a_state_and_a_plain_sentence() {
        let cases = [
            (200, r#"{"valid":true,"access":true}"#, "accepted"),
            (200, r#"{"valid":true,"access":false}"#, "needs_access_code"),
            (403, r#"{"error":"code_invalid"}"#, "invalid"),
            (503, r#"{"error":"code_store_unavailable"}"#, "try_later"),
            (429, r#"{"error":"rate_limited"}"#, "slow_down"),
            (
                403,
                r#"{"error":"country_not_supported"}"#,
                "country_not_supported",
            ),
            // Any other 403 says nothing about the code: Orbit couldn't check it.
            (403, r#"{"error":"registration_refused"}"#, "try_later"),
        ];
        for (status, body, want) in cases {
            let dir = tempfile::tempdir().unwrap();
            let url = serve(status, body).await;
            let v = answer(
                &reqwest::Client::new(),
                &url,
                dir.path(),
                "ORB-7K2P-9QXM",
                false,
            )
            .await;
            assert_eq!(v["state"], want, "{v}");
            let msg = v["message"].as_str().unwrap();
            assert!(!msg.is_empty() && !msg.contains("curator") && !msg.contains("HTTP"));
            assert_eq!(
                msg == crate::access_code::COUNTRY_NOT_SUPPORTED,
                want == "country_not_supported"
            );
            assert_eq!(
                v.as_object().unwrap().len(),
                2,
                "exactly {{state, message}}"
            );
            assert_eq!(
                crate::access_code::stored_code(dir.path()).is_some(),
                want == "accepted"
            );
        }
    }

    /// A residence answer is the approved sentence with its link, which the
    /// page shows as a link; pending says the same; the typed code is not lost.
    #[tokio::test]
    async fn a_residence_answer_carries_the_sentence_and_the_link() {
        for code in ["residence_check_needed", "residence_check_pending"] {
            let body: &'static str = Box::leak(
                format!(
                    r#"{{"error":"{code}","link":"https://feed.dialectic.com/residence/rt_PAGE2345","ticket":"rt_PAGE2345","expires_in_s":900}}"#
                )
                .into_boxed_str(),
            );
            let url = serve(403, body).await;
            let dir = tempfile::tempdir().unwrap();
            let v = answer(
                &reqwest::Client::new(),
                &url,
                dir.path(),
                "ORB-7K2P-9QXM",
                false,
            )
            .await;
            assert_eq!(v["state"], code, "{v}");
            assert_eq!(
                v["link"],
                "https://feed.dialectic.com/residence/rt_PAGE2345"
            );
            assert_eq!(
                v["message"],
                "Orbit's catalog can't confirm where you are, because your agent runs on a computer in the US. Open this link on your own phone or computer to confirm your country: https://feed.dialectic.com/residence/rt_PAGE2345"
            );
            assert_eq!(
                crate::access_code::residence_ticket(dir.path()).as_deref(),
                Some("rt_PAGE2345")
            );
        }
        // Another link: no link on the page, and a plain "try again".
        let url = serve(
            403,
            r#"{"error":"residence_check_needed","link":"https://evil.example/r/rt_X2","ticket":"rt_X2"}"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let v = answer(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-7K2P-9QXM",
            false,
        )
        .await;
        assert_eq!(v["state"], "try_later", "{v}");
        assert!(
            v.get("link").is_none() && !v.to_string().contains("evil"),
            "{v}"
        );
    }

    /// Through the real router and its answer scrub, the residence link reaches the owner page
    /// whole, in `link` and in the sentence.
    #[tokio::test]
    async fn the_residence_link_survives_the_page_scrub() {
        use tower::ServiceExt as _;
        const LINK: &str = "https://feed.dialectic.com/residence/rt_PAGEEXIT23";
        let dir = tempfile::tempdir().unwrap();
        let mut settings: crate::settings::Settings =
            toml::from_str("[packages]\nprivate_beta = true\n").unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.packages.catalog_url = Some("https://feed.dialectic.com/v1/catalog".to_string());
        crate::redact::register_settings(&settings);
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        let state = super::super::AppState {
            ctx: std::sync::Arc::new(std::sync::RwLock::new(ctx)),
            service: None,
            token: std::sync::Arc::new("t".into()),
            guard: std::sync::Arc::new(super::super::GuardConfig {
                hosts: vec!["127.0.0.1".into()],
            }),
            read_bucket: std::sync::Arc::new(super::super::RateBuckets::new(60, 60)),
            sig_failures: std::sync::Arc::new(super::super::RateBuckets::new(60, 30)),
            owner_sign_begins: std::sync::Arc::new(super::super::RateBuckets::new(60, 30)),
        };
        let url = serve(
            403,
            r#"{"error":"residence_check_needed","link":"https://feed.dialectic.com/residence/rt_PAGEEXIT23","ticket":"rt_PAGEEXIT23","expires_in_s":900}"#,
        )
        .await;
        let rq = axum::http::Request::builder()
            .method("POST")
            .uri(ROUTE)
            .header("host", "127.0.0.1:7777")
            .header("origin", "http://127.0.0.1:7777")
            .header("authorization", "Bearer t")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"code":"ORB-7K2P-9QXM"}"#))
            .unwrap();
        let resp = crate::access_code::TEST_CHECK_ENDPOINT
            .scope(url, super::super::router(state).oneshot(rq))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["state"], "residence_check_needed", "{v}");
        assert_eq!(v["link"], LINK, "{v}");
        assert_eq!(v["message"], crate::residence::owner_words(LINK), "{v}");
    }

    /// Through the real router: token, origin, body limit and
    /// unknown fields each answer with a plain `message`, never a code state.
    #[tokio::test]
    async fn the_route_is_wired_with_its_guards() {
        use tower::ServiceExt as _;
        let settings: crate::settings::Settings = toml::from_str("").unwrap();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        let state = super::super::AppState {
            ctx: std::sync::Arc::new(std::sync::RwLock::new(ctx)),
            service: None,
            token: std::sync::Arc::new("t".into()),
            guard: std::sync::Arc::new(super::super::GuardConfig {
                hosts: vec!["127.0.0.1".into()],
            }),
            read_bucket: std::sync::Arc::new(super::super::RateBuckets::new(60, 60)),
            sig_failures: std::sync::Arc::new(super::super::RateBuckets::new(60, 30)),
            owner_sign_begins: std::sync::Arc::new(super::super::RateBuckets::new(60, 30)),
        };
        let send = |token: Option<&str>, origin: Option<&str>, body: String| {
            let mut rq = axum::http::Request::builder()
                .method("POST")
                .uri(ROUTE)
                .header("host", "127.0.0.1:7777")
                .header("content-type", "application/json");
            if let Some(t) = token {
                rq = rq.header("authorization", format!("Bearer {t}"));
            }
            if let Some(o) = origin {
                rq = rq.header("origin", o);
            }
            let app = super::super::router(state.clone());
            async move {
                let resp = app
                    .oneshot(rq.body(axum::body::Body::from(body)).unwrap())
                    .await
                    .unwrap();
                let status = resp.status();
                let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                    .await
                    .unwrap();
                let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
                (status, v)
            }
        };
        let me = Some("http://127.0.0.1:7777");
        let ok_body = r#"{"code":"ORB-7K2P-9QXM"}"#.to_string();
        // No token / wrong token.
        for token in [None, Some("wrong")] {
            let (status, v) = send(token, me, ok_body.clone()).await;
            assert!(status.is_client_error(), "{status} {v}");
            assert_eq!(v["message"], REFRESH_PAGE, "{v}");
            assert!(v.get("state").is_none());
        }
        // Another origin, or none.
        for origin in [None, Some("https://evil.example")] {
            let (status, v) = send(Some("t"), origin, ok_body.clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{origin:?} {v}");
            assert_eq!(v["message"], REFRESH_PAGE, "{v}");
        }
        // Over the 1 KiB body limit, and an unknown field.
        let big = format!(r#"{{"code":"{}"}}"#, "x".repeat(2048));
        for body in [big, r#"{"code":"x","safe":"y"}"#.to_string()] {
            let (status, v) = send(Some("t"), me, body).await;
            assert!(status.is_client_error(), "{status} {v}");
            assert_eq!(v["message"], NOT_UNDERSTOOD, "{v}");
            assert!(v.get("state").is_none());
        }
    }

    #[test]
    fn the_body_is_exactly_one_code() {
        assert!(serde_json::from_str::<CodeBody>(r#"{"code":"orb-7k2p"}"#).is_ok());
        // The Terms ride along with the code, or alone.
        assert!(
            serde_json::from_str::<CodeBody>(
                r#"{"code":"orb-7k2p","terms":{"terms_version":1,"text_hash":"h"}}"#
            )
            .is_ok()
        );
        assert!(
            serde_json::from_str::<CodeBody>(r#"{"terms":{"terms_version":1,"text_hash":"h"}}"#)
                .is_ok()
        );
        for bad in [
            r#"{"code":1}"#,
            r#"{"code":"x","safe":"y"}"#,
            r#"{"code":"x","terms":{"terms_version":1}}"#,
            // Billing's version is an integer: a string is refused.
            r#"{"code":"x","terms":{"terms_version":"1","text_hash":"h"}}"#,
            r#"{"code":"x","terms":{"terms_version":1,"text_hash":"h","email":"e"}}"#,
        ] {
            assert!(serde_json::from_str::<CodeBody>(bad).is_err(), "{bad}");
        }
    }
    /// Through the real router: a country refusal on "Accept Terms and
    /// continue" records no acceptance, a later empty post asks again with
    /// the refused code, and an accepted answer then keeps the code.
    #[tokio::test]
    async fn a_country_refusal_records_no_terms_and_is_asked_again_without_a_code() {
        use tower::ServiceExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mut settings: crate::settings::Settings =
            toml::from_str("[packages]\nprivate_beta = true\n").unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.packages.terms_gate = true;
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        let state = super::super::AppState {
            ctx: std::sync::Arc::new(std::sync::RwLock::new(ctx)),
            service: None,
            token: std::sync::Arc::new("t".into()),
            guard: std::sync::Arc::new(super::super::GuardConfig {
                hosts: vec!["127.0.0.1".into()],
            }),
            read_bucket: std::sync::Arc::new(super::super::RateBuckets::new(60, 60)),
            sig_failures: std::sync::Arc::new(super::super::RateBuckets::new(60, 30)),
            owner_sign_begins: std::sync::Arc::new(super::super::RateBuckets::new(60, 30)),
        };
        let send = |url: String, body: String| {
            let app = super::super::router(state.clone());
            async move {
                let rq = axum::http::Request::builder()
                    .method("POST")
                    .uri(ROUTE)
                    .header("host", "127.0.0.1:7777")
                    .header("origin", "http://127.0.0.1:7777")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body))
                    .unwrap();
                let resp = crate::access_code::TEST_CHECK_ENDPOINT
                    .scope(url, app.oneshot(rq))
                    .await
                    .unwrap();
                let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                    .await
                    .unwrap();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let with_terms = format!(
            r#"{{"code":"ORB-7K2P-9QXM","terms":{{"terms_version":{},"text_hash":"{}"}}}}"#,
            crate::terms::VERSION,
            crate::terms::text_hash()
        );
        let no_terms = || !crate::terms::path(dir.path()).exists();
        let terms_only = format!(
            r#"{{"code":"","terms":{{"terms_version":{},"text_hash":"{}"}}}}"#,
            crate::terms::VERSION,
            crate::terms::text_hash()
        );

        // A first click whose check couldn't be made records nothing.
        let down = serve(503, r#"{"error":"code_store_unavailable"}"#).await;
        let v = send(down, with_terms.clone()).await;
        assert_eq!(v["state"], "try_later", "{v}");
        assert!(no_terms(), "no acceptance beside a check that wasn't made");

        // The second click is refused for the country: still nothing accepted.
        let country = serve(403, r#"{"error":"country_not_supported"}"#).await;
        let v = send(country.clone(), with_terms.clone()).await;
        assert_eq!(v["state"], "country_not_supported", "{v}");
        assert_eq!(v["message"], crate::access_code::COUNTRY_NOT_SUPPORTED);
        assert!(no_terms(), "no acceptance");
        assert!(crate::access_code::stored_code(dir.path()).is_none());
        assert!(crate::access_code::country_refused(&settings));

        // Terms in other words still stop before any check.
        let v = send(
            country.clone(),
            r#"{"code":"ORB-7K2P-9QXM","terms":{"terms_version":999,"text_hash":"00"}}"#.into(),
        )
        .await;
        assert_eq!(v["terms_state"], "terms_text_mismatch", "{v}");
        // So does the earlier text under the number this build shows (a page
        // left open across an upgrade): the hash decides, not the number.
        let v = send(
            country.clone(),
            format!(
                r#"{{"code":"ORB-7K2P-9QXM","terms":{{"terms_version":{},"text_hash":"{}"}}}}"#,
                crate::terms::VERSION,
                crate::terms::EARLIER_TEXTS[0]
            ),
        )
        .await;
        assert_eq!(v["terms_state"], "terms_text_mismatch", "{v}");
        assert!(no_terms(), "no acceptance of the earlier text");

        // A reload asks again without a code: still refused, still remembered.
        let v = send(country.clone(), r#"{"code":""}"#.into()).await;
        assert_eq!(v["state"], "country_not_supported", "{v}");
        assert!(crate::access_code::country_refused(&settings));

        // The Terms alone, with no code, are not recorded while the refusal stands: the post
        // is the same question again.
        let v = send(country, terms_only.clone()).await;
        assert_eq!(v["state"], "country_not_supported", "{v}");
        assert!(no_terms(), "no acceptance while refused");

        // A code that isn't valid lifts the refusal and still records no acceptance.
        let invalid = serve(403, r#"{"error":"code_invalid"}"#).await;
        let v = send(invalid, with_terms.clone()).await;
        assert_eq!(v["state"], "invalid", "{v}");
        assert!(no_terms(), "no acceptance beside a code that isn't valid");
        assert!(!crate::access_code::country_refused(&settings));

        // An accepted code records both, in the one click.
        let open = serve(200, r#"{"valid":true,"access":true}"#).await;
        let v = send(open.clone(), with_terms).await;
        assert_eq!(v["state"], "accepted", "{v}");
        assert_eq!(
            crate::access_code::stored_code(dir.path()).as_deref(),
            Some("ORB-7K2P-9QXM")
        );
        assert!(crate::terms::accepted_current(dir.path()));

        // With a code already kept and nothing refused, the Terms alone are accepted as before.
        let later = tempfile::tempdir().unwrap();
        crate::access_code::record(later.path(), "ORB-7K2P-9QXM").unwrap();
        assert!(
            accept_page_terms(
                later.path(),
                crate::terms::VERSION,
                &crate::terms::text_hash()
            )
            .is_none()
        );
        assert!(crate::terms::accepted_current(later.path()));

        // With nothing remembered an empty post is what it always was.
        let other = tempfile::tempdir().unwrap();
        let v = answer(&reqwest::Client::new(), &open, other.path(), "", false).await;
        assert_eq!(v["state"], "invalid", "{v}");
    }
}
