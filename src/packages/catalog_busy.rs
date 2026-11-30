//! A catalog that answers HTTP 429 (rate limited) is busy, not a package that
//! failed its checks. The fetch retries within its existing attempts, waiting
//! what the catalog asks (`Retry-After`) or else the poller's backoff
//! (`portfolio::poller::backoff_delay`), never longer than the fetch's own time
//! bound. What is left is reported as temporary.

/// The fetch's own bound on one request (`feed::http_client_30s`): a wait
/// longer than this is not made inside a tool call; the answer says when to
/// try again instead.
pub const WAIT_BOUND_S: u64 = 30;

/// The words every rate-limited refusal carries; also how one is recognised.
pub const BUSY: &str = "the package catalog is busy right now (too many requests)";

/// How long to wait before attempt `attempt + 1`, or `None` when that would
/// exceed [`WAIT_BOUND_S`]. The catalog's own `Retry-After` (in seconds)
/// wins; without one, the poller's backoff from one second.
pub fn wait_s(retry_after_s: Option<u64>, attempt: u32) -> Option<u64> {
    let wait = retry_after_s.unwrap_or_else(|| crate::portfolio::poller::backoff_delay(1, attempt));
    (wait <= WAIT_BOUND_S).then_some(wait)
}

/// `Retry-After` as delta-seconds; an HTTP date or anything else is ignored.
pub fn retry_after_s(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The sentence for a fetch that is still rate limited after its retries.
pub fn busy_words(retry_after_s: Option<u64>) -> String {
    let when = match retry_after_s {
        Some(s) if s > 0 => format!("try again in about {s} seconds"),
        _ => "try again in a minute".to_string(),
    };
    format!("{BUSY}. This is temporary and says nothing about the package; {when}.")
}

/// The plain part of a busy refusal: from [`BUSY`] to the end of its
/// sentence, without the address or the server's raw words.
pub fn busy_sentence(reason: &str) -> Option<&str> {
    let from = reason.find(BUSY)?;
    let rest = &reason[from..];
    Some(rest.split(" — ").next().unwrap_or(rest))
}

/// Whether a fetch failure is the catalog being busy.
pub fn is_busy(reason: &str) -> bool {
    reason.contains(BUSY)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The catalog's own wait is used when it gives one, the poller's backoff
    /// otherwise, and nothing longer than the fetch bound is waited.
    #[test]
    fn a_busy_catalog_is_waited_for_within_the_fetch_bound() {
        assert_eq!(wait_s(None, 0), Some(1));
        assert_eq!(wait_s(None, 1), Some(2));
        assert_eq!(wait_s(Some(7), 0), Some(7));
        assert_eq!(wait_s(Some(WAIT_BOUND_S + 1), 0), None);
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(reqwest::header::RETRY_AFTER, "12".parse().unwrap());
        assert_eq!(retry_after_s(&h), Some(12));
        h.insert(
            reqwest::header::RETRY_AFTER,
            "Wed, 21 Oct 2026 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(retry_after_s(&h), None);
        let words = busy_words(Some(60));
        assert!(is_busy(&words));
        assert!(words.contains("temporary"));
        assert!(words.contains("about 60 seconds"));
        assert!(busy_words(None).contains("in a minute"));
        let reason = format!(
            "fetching manifest https://catalog.example/m.json: HTTP 429 Too Many Requests — {} — the catalog said: rate_limited",
            busy_words(None)
        );
        assert_eq!(busy_sentence(&reason), Some(busy_words(None).as_str()));
        assert_eq!(busy_sentence("HTTP 500"), None);
    }

    /// A catalog serving `status` with `Retry-After: retry` to every request
    /// numbered below `busy_for`, then 200.
    async fn catalog(
        busy_for: u32,
        retry: u64,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicU32>) {
        use std::sync::atomic::{AtomicU32, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let hits = std::sync::Arc::new(AtomicU32::new(0));
        let h = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let n = h.fetch_add(1, Ordering::SeqCst);
                let (status, body) = if n < busy_for {
                    ("429 Too Many Requests", r#"{"error":"rate_limited"}"#)
                } else {
                    ("200 OK", r#"{"ok":true}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nretry-after: {retry}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://127.0.0.1:{port}/m.json"), hits)
    }

    /// A 429 is retried after the catalog's own wait and then succeeds.
    #[tokio::test]
    async fn a_rate_limited_fetch_is_retried_and_then_succeeds() {
        let (url, hits) = catalog(1, 0).await;
        let got = crate::packages::catalog::fetch_text_auth(&url, None)
            .await
            .expect("429 then 200");
        assert!(got.contains("ok"), "{got}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A wait longer than the fetch bound is not made; the refusal says the
    /// catalog is busy, that it is temporary and when to try again, and the
    /// install error never says "manifest rejected".
    #[tokio::test]
    async fn a_long_rate_limit_says_busy_and_when_to_retry() {
        let (url, hits) = catalog(u32::MAX, 120).await;
        let err = crate::packages::catalog::fetch_text_auth(&url, None)
            .await
            .expect_err("stays 429");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(is_busy(&err), "{err}");
        assert!(err.contains("about 120 seconds"), "{err}");
        let shown = crate::Error::CatalogBusy {
            package_id: "dialectic/gas-top-up".into(),
            reason: format!("fetching manifest {url}: {err}"),
        }
        .to_string();
        assert_eq!(
            shown,
            format!(
                "dialectic/gas-top-up was not installed: {} Nothing was changed.",
                busy_words(Some(120))
            )
        );
        assert!(
            !shown.contains("rejected") && !shown.contains("127.0.0.1"),
            "{shown}"
        );
    }

    /// One manifest that stays busy stops the fetching; the other entries are
    /// marked busy without a request each, so a busy catalog cannot add a wait
    /// per package.
    #[tokio::test]
    async fn one_busy_manifest_stops_the_rest_from_being_fetched() {
        let (url, hits) = catalog(u32::MAX, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let entries: Vec<_> = ["a/one", "a/two", "a/three"]
            .iter()
            .map(|id| {
                serde_json::json!({"package_id": id, "latest": "1.0.0",
                    "versions": [{"version": "1.0.0", "status": "active", "manifest_url": url}]})
            })
            .collect();
        let path = dir.path().join("catalog.json");
        std::fs::write(
            &path,
            serde_json::json!({"schema_version": "1", "packages": entries}).to_string(),
        )
        .unwrap();
        let cat =
            crate::packages::catalog::fetch_catalog(&path.to_string_lossy(), &Default::default())
                .await
                .unwrap();
        assert_eq!(cat.rejected.len(), 3, "{:?}", cat.rejected);
        assert!(cat.rejected.iter().all(|r| r.busy), "{:?}", cat.rejected);
        // Only the first manifest was asked for (its three attempts).
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3);
        let e = cat.find("a/three").unwrap_err().to_string();
        assert!(is_busy(&e) && !e.contains("127.0.0.1"), "{e}");
    }
}
