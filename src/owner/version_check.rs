//! The newest Orbit release beside the running one, for the owner page and the hourly check.
//!
//! One source, [`releases_url`]: the public release list of the distribution
//! host, read without a key, once a day; after a failed read again after an hour at the
//! earliest. The page and the hourly check
//! share that read; its time and version are saved in the state folder, so a
//! restart doesn't read again. `[mcp] version_check = false` stops it. Only the
//! parsed version number is taken from the answer. A build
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
use std::future::Future;
use std::path::{Path, PathBuf};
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

/// The last read of this process and the file it is saved in. Held across a read, so requests that
/// arrive together share one.
static LAST_READ: tokio::sync::Mutex<Option<(PathBuf, ReleaseRead)>> =
    tokio::sync::Mutex::const_new(None);

/// The last read as saved. `prerelease` is the kind of build that read it: a stable build must not
/// take over what a prerelease build found.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    at: i64,
    newest: Option<String>,
    prerelease: bool,
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join("release-check.json")
}

/// The saved read; anything unreadable or from another kind of build is "not read yet".
fn load(file: &Path, running: ReleaseVersion) -> Option<ReleaseRead> {
    let saved: Saved = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    if saved.prerelease != running.rc.is_some() {
        return None;
    }
    let newest = match saved.newest {
        Some(v) => Some(ReleaseVersion::parse(&v)?),
        None => None,
    };
    Some(ReleaseRead {
        at: saved.at,
        newest,
    })
}

fn save(file: &Path, running: ReleaseVersion, read: ReleaseRead) {
    let saved = Saved {
        at: read.at,
        newest: read.newest.map(|v| v.to_string()),
        prerelease: running.rc.is_some(),
    };
    if let Ok(bytes) = serde_json::to_vec(&saved) {
        let _ = crate::atomic_file::write_atomic(file, &bytes);
    }
}

/// The last read, or a new one when it is due. `mine` is what this process read itself, for a state
/// folder that can't be written. A time in the future is never taken over.
async fn read_with(
    mine: Option<ReleaseRead>,
    file: &Path,
    running: ReleaseVersion,
    now: i64,
    list: impl Future<Output = Option<Value>>,
) -> ReleaseRead {
    let last = [mine, load(file, running)]
        .into_iter()
        .flatten()
        .filter(|r| r.at <= now)
        .max_by_key(|r| r.at);
    if let Some(read) = last.filter(|_| !due(last, now)) {
        return read;
    }
    let newest = list.await.and_then(|list| newest_of(&list, running));
    if newest.is_none() {
        tracing::warn!("release list could not be read");
    }
    let read = ReleaseRead { at: now, newest };
    save(file, running, read);
    read
}

/// The read the owner page and the hourly check share.
async fn shared(
    state_dir: &Path,
    running: ReleaseVersion,
    now: i64,
    list: impl Future<Output = Option<Value>>,
) -> ReleaseRead {
    let file = file(state_dir);
    let mut last = LAST_READ.lock().await;
    let mine = last.as_ref().filter(|(f, _)| *f == file).map(|(_, r)| *r);
    let read = read_with(mine, &file, running, now, list).await;
    *last = Some((file, read));
    read
}

/// The newest release for the hourly check; `None` when it isn't known.
#[cfg(feature = "write")]
pub(crate) async fn newest(
    state_dir: &Path,
    running: ReleaseVersion,
    now: i64,
    list: impl Future<Output = Option<Value>>,
) -> Option<ReleaseVersion> {
    shared(state_dir, running, now, list).await.newest
}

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
pub(crate) async fn read_release_list() -> Option<Value> {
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
    let settings = state.ctx().settings.clone();
    let read = if settings.mcp.version_check {
        let now = chrono::Utc::now().timestamp();
        Some(shared(&settings.state_dir(), running, now, read_release_list()).await)
    } else {
        None
    };
    Json(body(running, read)).into_response()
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

    #[tokio::test]
    async fn one_read_a_day_also_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        let first = read_with(None, &file, v("0.1.16"), 1_000, async { Some(list()) }).await;
        assert_eq!(first.newest, Some(v("0.1.17")));
        // Nothing in memory, as after a restart: the saved read answers.
        let none = async { panic!("read again within a day") };
        let again = read_with(None, &file, v("0.1.16"), 1_000 + READ_EVERY_SECS - 1, none).await;
        assert_eq!(again, first);
        let newer = async { Some(json!([{"tag_name": "v0.1.18"}])) };
        let next = read_with(None, &file, v("0.1.16"), 1_000 + READ_EVERY_SECS, newer).await;
        assert_eq!(next.newest, Some(v("0.1.18")));
    }

    #[tokio::test]
    async fn a_failed_read_waits_an_hour_also_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        let failed = read_with(None, &file, v("0.1.17"), 1_000, async { None }).await;
        assert_eq!(failed.newest, None);
        let soon = 1_000 + RETRY_AFTER_FAILURE_SECS - 1;
        let none = async { panic!("read again within the hour") };
        assert_eq!(
            read_with(None, &file, v("0.1.17"), soon, none).await,
            failed
        );
    }

    #[tokio::test]
    async fn a_clock_set_back_reads_once_not_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        read_with(None, &file, v("0.1.16"), 9_000, async { Some(list()) }).await;
        let back = read_with(None, &file, v("0.1.16"), 1_000, async { Some(list()) }).await;
        assert_eq!(back.at, 1_000);
        let none = async { panic!("read on every run") };
        assert_eq!(read_with(None, &file, v("0.1.16"), 1_100, none).await, back);
    }

    #[tokio::test]
    async fn an_unreadable_file_or_another_kind_of_build_is_not_read_yet() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        for bad in [
            "",
            "{",
            r#"{"at":1000,"newest":"nonsense","prerelease":false}"#,
        ] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(load(&file, v("0.1.17")), None, "{bad}");
        }
        read_with(None, &file, v("0.1.17-rc.1"), 1_000, async { Some(list()) }).await;
        assert!(load(&file, v("0.1.17-rc.1")).is_some());
        assert_eq!(load(&file, v("0.1.17")), None);
    }

    #[test]
    fn the_source_is_the_distribution_host() {
        assert!(releases_url().starts_with("https://api.github.com/repos/"));
        assert!(releases_url().contains(crate::host_ops::DIST_REPO));
    }
}
