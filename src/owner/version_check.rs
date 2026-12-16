//! The newest Orbit release beside the running one, for the owner page.
//!
//! One source, [`releases_url`]: the public release list of the distribution
//! host, read without a key, at most once a day, and kept in memory. A build
//! on a prerelease compares against every release; a stable build against
//! stable releases only. Any failure answers `newest: null` with
//! `status: "unavailable"`; nothing is guessed.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde_json::{Value, json};
use std::time::Duration;

use super::{AppState, authed};
use crate::update_policy::{ReleaseTag, ReleaseVersion};

pub const VERSION_ROUTE: &str = "/api/settings/version";

const READ_EVERY_SECS: i64 = 24 * 60 * 60;
const RETRY_AFTER_FAILURE_SECS: i64 = 60 * 60;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// The only place the release list is read from.
fn releases_url() -> String {
    format!(
        "https://api.github.com/repos/{}/releases?per_page=30",
        crate::host_ops::DIST_REPO
    )
}

/// One read of the release list: when it ran, and what it found (`None` when
/// it failed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReleaseRead {
    at: i64,
    newest: Option<ReleaseVersion>,
}

/// The last read. Held across a read, so requests that arrive together share one.
static LAST_READ: tokio::sync::Mutex<Option<ReleaseRead>> = tokio::sync::Mutex::const_new(None);

/// Whether a new read may run: none yet, the last one a day old, a failed one
/// an hour old, or a clock that went back.
fn due(last: Option<ReleaseRead>, now: i64) -> bool {
    last.is_none_or(|r| {
        let every = if r.newest.is_some() {
            READ_EVERY_SECS
        } else {
            RETRY_AFTER_FAILURE_SECS
        };
        now - r.at >= every || now < r.at
    })
}

/// The newest release a build on `running` compares against: any release for a
/// prerelease build, stable releases only for a stable build. Drafts and tags of
/// any other shape are skipped.
fn newest_of(list: &Value, running: ReleaseVersion) -> Option<ReleaseVersion> {
    list.as_array()?
        .iter()
        .filter(|r| r["draft"] != Value::Bool(true))
        .filter_map(|r| ReleaseTag::parse(r["tag_name"].as_str()?).map(|t| t.0))
        .filter(|v| running.rc.is_some() || v.rc.is_none())
        .max()
}

/// The answer for the owner page.
fn body(running: ReleaseVersion, read: Option<ReleaseRead>) -> Value {
    match read.and_then(|r| r.newest.map(|n| (r.at, n))) {
        Some((at, newest)) => json!({
            "running": running.to_string(),
            "newest": newest.to_string(),
            "up_to_date": newest <= running,
            "checked_at": at,
            "status": "fresh",
        }),
        None => json!({
            "running": running.to_string(),
            "newest": null,
            "up_to_date": null,
            "checked_at": read.map(|r| r.at),
            "status": "unavailable",
        }),
    }
}

/// One bounded read of the release list; `None` on any failure.
async fn read_release_list() -> Option<Value> {
    let client = reqwest::Client::builder()
        .timeout(READ_TIMEOUT)
        .user_agent("orbit")
        .build()
        .ok()?;
    let response = client
        .get(releases_url())
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY_BYTES as u64)
    {
        return None;
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) async fn version_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let running = ReleaseVersion::running();
    let mut last = LAST_READ.lock().await;
    let now = chrono::Utc::now().timestamp();
    if due(*last, now) {
        let newest = read_release_list()
            .await
            .and_then(|list| newest_of(&list, running));
        if newest.is_none() {
            tracing::warn!("release list could not be read");
        }
        *last = Some(ReleaseRead { at: now, newest });
    }
    Json(body(running, *last)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> ReleaseVersion {
        ReleaseVersion::parse(s).unwrap()
    }

    fn list() -> Value {
        json!([
            {"tag_name": "v0.1.18-rc.2", "draft": false, "prerelease": true},
            {"tag_name": "v0.1.19-rc.1", "draft": true, "prerelease": true},
            {"tag_name": "v0.1.17", "draft": false, "prerelease": false},
            {"tag_name": "v0.1.18-rc.10", "draft": false, "prerelease": true},
            {"tag_name": "nightly", "draft": false, "prerelease": true},
            {"tag_name": "v9.9", "draft": false, "prerelease": false},
            {"name": "no tag"}
        ])
    }

    #[test]
    fn a_prerelease_build_compares_against_every_release() {
        assert_eq!(
            newest_of(&list(), v("0.1.18-rc.1")),
            Some(v("0.1.18-rc.10"))
        );
    }

    #[test]
    fn a_stable_build_compares_against_stable_releases_only() {
        assert_eq!(newest_of(&list(), v("0.1.17")), Some(v("0.1.17")));
        assert_eq!(
            newest_of(&json!([{"tag_name": "v0.1.18-rc.1"}]), v("0.1.17")),
            None
        );
        assert_eq!(
            newest_of(&json!({"message": "rate limited"}), v("0.1.17")),
            None
        );
    }

    #[test]
    fn the_answer_says_fresh_or_unavailable() {
        let fresh = body(
            v("0.1.17-rc.1"),
            Some(ReleaseRead {
                at: 7,
                newest: Some(v("0.1.17-rc.2")),
            }),
        );
        assert_eq!(
            fresh,
            json!({"running": "0.1.17-rc.1", "newest": "0.1.17-rc.2", "up_to_date": false,
                   "checked_at": 7, "status": "fresh"})
        );
        let current = body(
            v("0.1.17"),
            Some(ReleaseRead {
                at: 7,
                newest: Some(v("0.1.17")),
            }),
        );
        assert_eq!(current["up_to_date"], true);
        let failed = body(
            v("0.1.17"),
            Some(ReleaseRead {
                at: 7,
                newest: None,
            }),
        );
        assert_eq!(
            failed,
            json!({"running": "0.1.17", "newest": null, "up_to_date": null,
                   "checked_at": 7, "status": "unavailable"})
        );
        assert_eq!(body(v("0.1.17"), None)["checked_at"], Value::Null);
    }

    #[test]
    fn the_list_is_read_at_most_once_a_day() {
        let read = Some(ReleaseRead {
            at: 1_000,
            newest: Some(v("0.1.16")),
        });
        assert!(due(None, 1_000));
        assert!(!due(read, 1_000 + READ_EVERY_SECS - 1));
        assert!(due(read, 1_000 + READ_EVERY_SECS));
        assert!(due(read, 999));
    }

    #[test]
    fn a_failed_read_is_retried_after_an_hour() {
        let failed = Some(ReleaseRead {
            at: 1_000,
            newest: None,
        });
        assert!(!due(failed, 1_000 + RETRY_AFTER_FAILURE_SECS - 1));
        assert!(due(failed, 1_000 + RETRY_AFTER_FAILURE_SECS));
    }

    #[test]
    fn the_source_is_the_distribution_host() {
        assert!(releases_url().starts_with("https://api.github.com/repos/"));
        assert!(releases_url().contains(crate::host_ops::DIST_REPO));
    }
}
