//! The owner page's "Paired browsers": the browsers paired through the remote portal, and
//! ending one. Only what [`super::portal_pairings::Pairing`] holds goes out; never the secret.
//! - `GET` lists the pairings. A store that cannot be read is an error, never "none".
//! - `DELETE {id}` ends one pairing.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::json;

use super::portal_pairings;
use super::{AppState, authed};

pub const ROUTE: &str = "/api/owner/portal-pairings";

fn unauthorized() -> axum::response::Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

fn unreadable() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "pairings_unreadable"})),
    )
        .into_response()
}

pub(super) fn listing(
    state_dir: &std::path::Path,
    now_unix: i64,
) -> std::io::Result<serde_json::Value> {
    let rows = portal_pairings::list(state_dir)?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "owner": p.owner,
                "created_unix": p.created_unix,
                "expires_unix": p.expires_unix,
                "last_used_unix": p.last_used_unix,
                "expired": p.expires_unix <= now_unix,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "pairings": rows }))
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(super) async fn pairings_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let dir = state.ctx().settings.state_dir();
    match listing(&dir, now_unix()) {
        Ok(v) => Json(v).into_response(),
        Err(_) => unreadable(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EndBody {
    id: String,
}

pub(super) async fn pairings_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<EndBody>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "bad_request"})),
        )
            .into_response();
    };
    let id = body.id.trim();
    if id.is_empty() || id.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "bad_request"})),
        )
            .into_response();
    }
    let dir = state.ctx().settings.state_dir();
    // With Orbit's service, ending also closes the pairing's inbox at the relay.
    let ended = match state.service.as_ref() {
        Some(service) => {
            service
                .portal_end_by_id(id, crate::tools::portal_lifecycle::EndedBy::OwnerPage)
                .await
        }
        None => portal_pairings::end(&dir, id),
    };
    match ended {
        Ok(true) => Json(json!({"ended": true})).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({"error": "not_found"}))).into_response(),
        Err(_) => unreadable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listing_marks_expired_pairings_and_sends_only_known_fields() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(portal_pairings::FILE),
            serde_json::to_vec(&json!({"pairings":[
                {"id":"a","owner":"0x00000000000000000000000000000000000000A1","created_unix":1,"expires_unix":50,"last_used_unix":null,"secret":"never-sent"},
                {"id":"b","owner":"0x00000000000000000000000000000000000000A1","created_unix":2,"expires_unix":500,"last_used_unix":40}
            ]}))
            .unwrap(),
        )
        .unwrap();
        let v = listing(dir.path(), 100).unwrap();
        let text = v.to_string();
        assert!(!text.contains("never-sent"), "{text}");
        assert_eq!(v["pairings"][0]["id"], "b");
        assert_eq!(v["pairings"][0]["expired"], false);
        assert_eq!(v["pairings"][1]["expired"], true);
    }

    #[test]
    fn an_unreadable_store_is_an_error_not_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(portal_pairings::FILE), b"[").unwrap();
        assert!(listing(dir.path(), 0).is_err());
    }
}
