//! The owner page's checkout steps that are not agent tools.
//!
//! `POST /api/owner/checkout {step, safe, …}` (owner token AND same origin):
//! - `confirm`: the owner pressed "Subscribe and pay": Orbit records the
//!   page acceptance of the text the page showed and answers `submit_url`,
//!   where the browser then submits the details DIRECTLY (its real IP);
//! - `result`: the browser's own answer, kept in step (a finished checkout
//!   is confirmed with the billing service itself, never from the browser);
//! - `line`: the withdrawal line the declared country needs when the
//!   pre-filled one didn't;
//! - `country_confirm`: a country change the browser's submit couldn't
//!   accept (new tax treatment): the owner's same press, over the keyed path;
//! - `done`: take the finished checkout's statement from the billing service.
//!
//! Not a tool on purpose: the agent can't press the owner's button. The
//! email and country of `line` go to the billing service only.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};

use super::{AppState, authed};
use crate::vat_checkout as vc;

pub const ROUTE: &str = "/api/owner/checkout";

pub const REFRESH_PAGE: &str = "Refresh this page, then try again.";

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Body {
    step: String,
    safe: String,
    #[serde(default)]
    checkout_id: Option<String>,
    #[serde(default)]
    text_hash: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    result: Option<serde_json::Value>,
    #[serde(default)]
    tier: Option<String>,
    #[serde(default)]
    billing_address: Option<String>,
}

fn refused(status: StatusCode) -> axum::response::Response {
    (
        status,
        Json(serde_json::json!({"error": "refused", "message": REFRESH_PAGE, "owner_words": REFRESH_PAGE})),
    )
        .into_response()
}

pub(super) async fn checkout_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Body>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        // The token-401 body every gated route answers (`error:
        // unauthorized`), plus the page's words, like the access-code step.
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "error": "unauthorized",
                "message": REFRESH_PAGE,
                "owner_words": REFRESH_PAGE,
            })),
        )
            .into_response();
    }
    if !super::owner_origin_matches(&headers) {
        return refused(StatusCode::FORBIDDEN);
    }
    let Ok(Json(b)) = body else {
        return refused(StatusCode::BAD_REQUEST);
    };
    let Some(service) = state.service.as_ref() else {
        return Json(serde_json::json!({"state": "try_later", "owner_words": vc::BILLING_DOWN}))
            .into_response();
    };
    let Ok((_, scope, key)) = service.billing_scope(Some(b.safe.clone())) else {
        return refused(StatusCode::BAD_REQUEST);
    };
    let Some(key) = key else {
        return Json(serde_json::json!({"state": "no_key", "owner_words": vc::NO_KEY}))
            .into_response();
    };
    let settings = service.settings();
    let dir = settings.state_dir();
    let http = crate::feed::http_client_15s();
    let billing = vc::Billing::new(&http, settings.packages.billing_url(), &key);
    let now = chrono::Utc::now().timestamp();
    let answer = match b.step.as_str() {
        "confirm" => {
            vc::page_confirm(
                billing.as_ref(),
                &dir,
                scope,
                b.checkout_id.as_deref().unwrap_or_default(),
                b.text_hash.as_deref().unwrap_or_default(),
                now,
            )
            .await
        }
        "result" => match &b.result {
            Some(r) => vc::page_result(billing.as_ref(), &dir, scope, r).await,
            None => return refused(StatusCode::BAD_REQUEST),
        },
        "line" => {
            let d = vc::Details {
                email: b.email.unwrap_or_default(),
                country: b.country.unwrap_or_default(),
                billing_address: None,
            };
            vc::page_withdrawal_line(billing.as_ref(), &dir, scope, &d).await
        }
        // The owner's country "Confirm" finished over the keyed path.
        "country_confirm" => {
            let d = vc::Details {
                email: String::new(),
                country: b.country.unwrap_or_default(),
                billing_address: b.billing_address,
            };
            vc::page_country_confirm(billing.as_ref(), &dir, scope, &d).await
        }
        "done" => match b
            .tier
            .as_deref()
            .map(crate::feed::billing::parse_collect_tier)
        {
            Some(Ok(tier)) => vc::page_done(billing.as_ref(), &dir, scope, tier).await,
            _ => return refused(StatusCode::BAD_REQUEST),
        },
        _ => return refused(StatusCode::BAD_REQUEST),
    };
    Json(answer).into_response()
}
