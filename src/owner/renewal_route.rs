//! The owner page's one-step automatic renewal.
//!
//! `POST /api/owner/renewal-consent {safe, tier, choice, expected_max?}`
//! (owner token AND same origin):
//! - `approve`: Orbit prepares the limits revision that changes only the
//!   automatic-renewal line, at the plan's signed price for one period, and
//!   answers `state: sign` with its `proposal_id`. The page then signs it
//!   through the existing limits approval; nothing is on until that
//!   signature;
//! - `turn_off`: the same one-line revision with renewal off;
//! - `decline`: "No, ask me each time", kept for this wallet and plan; an
//!   approval started and not signed is withdrawn with it.
//!
//! Not a tool on purpose: the agent can't press the owner's button. The
//! wallet signature is what authorizes.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};

use super::{AppState, authed};
use crate::policy::global::AutoRenew;
use crate::vat_checkout as vc;

pub const ROUTE: &str = "/api/owner/renewal-consent";

/// Said when the step can't be prepared; nothing changed.
pub const NOT_NOW: &str =
    "Automatic renewal couldn't be set up just now. Nothing changed. Try again in a moment.";
/// Said when another change to the agent rules waits for the owner.
pub const RULES_WAITING: &str = "A change to your agent rules is waiting for you. Approve or \
     decline it first, then set automatic renewal.";

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Body {
    safe: String,
    tier: String,
    choice: String,
    /// The price for one period the page showed. A different signed price
    /// is said, never signed unseen.
    #[serde(default)]
    expected_max: Option<String>,
}

fn refused(status: StatusCode) -> axum::response::Response {
    let words = super::checkout_route::REFRESH_PAGE;
    (
        status,
        Json(serde_json::json!({"error": "refused", "message": words, "owner_words": words})),
    )
        .into_response()
}

fn not_now() -> serde_json::Value {
    serde_json::json!({"state": "try_later", "owner_words": NOT_NOW})
}

/// The same amount, however it is written ("20" and "20.00").
fn same_amount(a: &str, b: &str) -> bool {
    let units = |s: &str| crate::portfolio::Signed::parse_units(s.trim(), 6).ok();
    units(a).is_some() && units(a) == units(b)
}

pub(super) async fn renewal_consent_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Body>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        // The token-401 body every gated route answers; the page then says
        // its own "try again in a moment".
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error": "unauthorized"})),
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
        return Json(not_now()).into_response();
    };
    let Ok(tier) = crate::feed::billing::parse_collect_tier(&b.tier) else {
        return refused(StatusCode::BAD_REQUEST);
    };
    let Ok((machine, scope, _)) = service.billing_scope(Some(b.safe.clone())) else {
        return refused(StatusCode::BAD_REQUEST);
    };
    let dir = service.settings().state_dir();
    let answer = match b.choice.as_str() {
        "decline" => {
            // An approval the owner started and didn't sign is withdrawn with
            // their no, so nothing is left waiting for a signature.
            if let Some(id) = service.waiting_renewal_revision_for(tier) {
                let _ = service.decline_mandate_proposal(&id).await;
            }
            match vc::decline_renewal(&dir, scope, tier, chrono::Utc::now().timestamp()) {
                Ok(()) => {
                    serde_json::json!({"state": "declined", "owner_words": vc::RENEWAL_DECLINED})
                }
                Err(_) => not_now(),
            }
        }
        "approve" => {
            let Ok(quote) = service.current_subscription_quote(&machine, tier).await else {
                return Json(not_now()).into_response();
            };
            // The plan's signed price, whatever is signed now.
            let Some(terms) = vc::renewal_offer_terms(tier, None, &quote.terms, false) else {
                return Json(not_now()).into_response();
            };
            let renewal = serde_json::json!({
                "tier": terms.tier,
                "max_price_per_period": terms.max_price_per_period,
                "period_s": terms.period_s,
            });
            if b.expected_max
                .as_deref()
                .is_some_and(|shown| !same_amount(shown, &terms.max_price_per_period))
            {
                return Json(serde_json::json!({"state": "price_changed", "renewal": renewal}))
                    .into_response();
            }
            let wanted = AutoRenew {
                tier: terms.tier.clone(),
                max_price_per_period: terms.max_price_per_period.clone(),
            };
            if service.renewal_consent(&machine).as_ref() == Some(&wanted) {
                return Json(serde_json::json!({"state": "on", "renewal": renewal,
                    "owner_words": vc::renewal_on_words(&wanted.tier, &wanted.max_price_per_period)}))
                .into_response();
            }
            let _ = vc::accept_renewal(&dir, scope, tier);
            let mut v = sign_step(service, Some(wanted)).await;
            v["renewal"] = renewal;
            v
        }
        "turn_off" => {
            if service.renewal_consent(&machine).is_none() {
                return Json(serde_json::json!({"state": "off"})).into_response();
            }
            sign_step(service, None).await
        }
        _ => return refused(StatusCode::BAD_REQUEST),
    };
    Json(answer).into_response()
}

/// `state: sign` with the proposal to sign: a new one-line revision, or the
/// waiting one when it is exactly this revision (a cancelled wallet prompt
/// pressed again).
async fn sign_step(
    service: &crate::tools::Service,
    wanted: Option<AutoRenew>,
) -> serde_json::Value {
    if let Some(id) = service.waiting_renewal_revision(&wanted) {
        return serde_json::json!({"state": "sign", "proposal_id": id});
    }
    let proposed = service
        .propose_renewal_revision(wanted, "owner_console")
        .await;
    match proposed["proposal_id"].as_str() {
        Some(id) if proposed["generated"] == true => {
            serde_json::json!({"state": "sign", "proposal_id": id})
        }
        _ if proposed["pending_id"].is_string() => {
            serde_json::json!({"state": "rules_waiting", "owner_words": RULES_WAITING})
        }
        _ => not_now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_compare_by_value_not_by_spelling() {
        assert!(same_amount("20", "20.00"));
        assert!(same_amount(" 0.02 ", "0.020"));
        assert!(!same_amount("0.02", "0.03"));
        assert!(!same_amount("", "0.02"));
        assert!(!same_amount("abc", "abc"));
    }

    /// The page's sentences name no grace days and no technical word.
    #[test]
    fn the_route_words_are_plain() {
        for words in [NOT_NOW, RULES_WAITING] {
            let lower = words.to_lowercase();
            for gone in [
                "grace",
                "mandate",
                "proposal",
                "limits revision",
                "paid_until",
            ] {
                assert!(!lower.contains(gone), "{words}");
            }
        }
    }
}
