//! A refused feed is asked again less often, `/v1/status` keeps its
//! cadence, a billing change or a new key lifts the hold, and the hold
//! survives a restart. Driven against one loopback curator that counts what
//! it is asked.
use super::*;
use crate::feed::{FeedCache, FeedClient};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

const PKG: &str = "dialectic/usd-yield";

struct Curator {
    endpoint: String,
    /// What `/v1/feed` answers: 200, 401 or 402.
    feed_status: Arc<AtomicU16>,
    feed_reads: Arc<AtomicUsize>,
    status_reads: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}

/// Wait (bounded) until `done` holds. The poller's first request can be
/// slow under a loaded test run, so the tests wait for what they assert
/// instead of guessing how long it takes.
async fn eventually(what: &str, done: impl Fn() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < until, "never happened: {what}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

async fn curator(feed_status: u16) -> Curator {
    let status = Arc::new(AtomicU16::new(feed_status));
    let feed_reads = Arc::new(AtomicUsize::new(0));
    let status_reads = Arc::new(AtomicUsize::new(0));
    let (s, f, st) = (status.clone(), feed_reads.clone(), status_reads.clone());
    let app = axum::Router::new()
        .route(
            "/v1/feed",
            axum::routing::get(move || {
                f.fetch_add(1, Ordering::SeqCst);
                let code = s.load(Ordering::SeqCst);
                async move {
                    let body = match code {
                        402 => serde_json::json!({"error": "lapsed", "package": PKG, "since": "2026-10-20"}),
                        401 => serde_json::json!({"error": "unauthorized"}),
                        _ => serde_json::json!({"positions": []}),
                    };
                    (
                        axum::http::StatusCode::from_u16(code).unwrap(),
                        axum::Json(body),
                    )
                }
            }),
        )
        .route(
            "/v1/status",
            axum::routing::get(move || {
                st.fetch_add(1, Ordering::SeqCst);
                async { axum::Json(serde_json::json!({"status_states": []})) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Curator {
        endpoint,
        feed_status: status,
        feed_reads,
        status_reads,
        server,
    }
}

fn client(endpoint: &str, key: Option<&str>) -> FeedClient {
    FeedClient::for_package(
        endpoint,
        alloy::primitives::Address::ZERO,
        8453,
        PKG,
        key.map(|k| crate::key_scope::ScopedKey::new(k, endpoint)),
    )
}

/// Move the hold's next try into the past: the window has ended.
fn window_ends(cache: &FeedCache) {
    let mut inner = cache.holds().lock();
    let h = inner
        .holds
        .get_mut(&("m".to_string(), PKG.to_string()))
        .expect("held");
    h.next_try_unix = chrono::Utc::now().timestamp() - 1;
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[test]
fn waits_double_from_the_first_wait_to_the_cap() {
    let refused: Vec<i64> = (1..=6).map(|n| HoldReason::FeedRefused.wait_s(n)).collect();
    assert_eq!(refused, vec![3_600, 7_200, 14_400, 21_600, 21_600, 21_600]);
    let key: Vec<i64> = (1..=8)
        .map(|n| HoldReason::KeyNotAccepted.wait_s(n))
        .collect();
    assert_eq!(key, vec![60, 120, 240, 480, 960, 1_920, 3_600, 3_600]);
    assert_eq!(HoldReason::KeyNotAccepted.wait_s(u32::MAX), KEY_CAP_S);
    assert_eq!(HoldReason::FeedRefused.wait_s(u32::MAX), REFUSED_CAP_S);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_feed_is_asked_at_most_once_per_window() {
    let c = curator(402).await;
    let cache = FeedCache::new();
    let feed = client(&c.endpoint, Some("k"));
    for _ in 0..5 {
        let err = feed.poll_feed("m", &cache).await.unwrap_err();
        assert!(
            matches!(err, crate::Error::SubscriptionLapsed { .. }),
            "a held request answers like the refusal: {err:?}"
        );
    }
    assert_eq!(
        c.feed_reads.load(Ordering::SeqCst),
        1,
        "one request per window"
    );
    let hold = cache.holds().get("m", PKG).unwrap();
    assert_eq!(hold.reason, HoldReason::FeedRefused);
    assert_eq!(hold.refusals, 1);
    assert!((hold.next_try_unix - now() - 3_600).abs() <= 5, "{hold:?}");
    // The lapse stays marked for every reader.
    assert!(cache.get("m", PKG).unwrap().lapsed.is_some());

    // The window ends: one more request, then a longer pause.
    window_ends(&cache);
    for _ in 0..5 {
        let _ = feed.poll_feed("m", &cache).await;
    }
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 2);
    let hold = cache.holds().get("m", PKG).unwrap();
    assert_eq!(hold.refusals, 2);
    assert!((hold.next_try_unix - now() - 7_200).abs() <= 5, "{hold:?}");

    // The curator serves again after the next window: the hold is over.
    c.feed_status.store(200, Ordering::SeqCst);
    window_ends(&cache);
    feed.poll_feed("m", &cache).await.unwrap();
    assert!(cache.holds().get("m", PKG).is_none());
    c.server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_key_backs_off_to_an_hour_and_a_new_key_starts_over() {
    let c = curator(401).await;
    let cache = FeedCache::new();
    let old = client(&c.endpoint, Some("old-key"));
    let mut waits = Vec::new();
    for _ in 0..9 {
        let err = old.poll_feed("m", &cache).await.unwrap_err();
        assert!(matches!(err, crate::Error::Config(_)), "{err:?}");
        // Held: a second try in the same window sends nothing.
        let _ = old.poll_feed("m", &cache).await;
        let h = cache.holds().get("m", PKG).unwrap();
        assert_eq!(h.reason, HoldReason::KeyNotAccepted);
        waits.push(h.next_try_unix - now());
        window_ends(&cache);
    }
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 9);
    let rounded: Vec<i64> = waits.iter().map(|w| (w + 30) / 60 * 60).collect();
    assert_eq!(
        rounded,
        vec![60, 120, 240, 480, 960, 1_920, 3_600, 3_600, 3_600],
        "{waits:?}"
    );
    assert!(waits.iter().all(|w| *w <= KEY_CAP_S), "capped at an hour");

    // Held again for the old key...
    let _ = old.poll_feed("m", &cache).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 10);
    let _ = old.poll_feed("m", &cache).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 10);
    // ...but a new key goes out at once, and its refusal starts at a minute.
    let new = client(&c.endpoint, Some("new-key"));
    assert!(new.held("m", &cache, now()).is_none());
    let _ = new.poll_feed("m", &cache).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 11);
    let h = cache.holds().get("m", PKG).unwrap();
    assert_eq!(h.refusals, 1);
    assert!((h.next_try_unix - now() - 60).abs() <= 5, "{h:?}");
    assert_ne!(h.credential, old.credential());
    assert!(!h.credential.contains("new-key"), "never the key itself");
    c.server.abort();
}

/// The poller: the status poll keeps its cadence through a feed pause, and a
/// billing change lifts the pause within one feed cycle.
#[tokio::test(flavor = "multi_thread")]
async fn status_keeps_polling_through_a_pause_and_a_resume_fetches_next_cycle() {
    let c = curator(402).await;
    let cache = FeedCache::new();
    let poller = crate::feed::spawn_poller(
        "m".into(),
        client(&c.endpoint, Some("k")),
        cache.clone(),
        1,
        1,
        None,
    );
    eventually("the refusal is held", || {
        cache.holds().get("m", PKG).is_some()
    })
    .await;
    let refused = c.feed_reads.load(Ordering::SeqCst);
    let status_then = c.status_reads.load(Ordering::SeqCst);
    // Several feed and status cycles (1 s each) pass while held.
    eventually("status polled through the pause", || {
        c.status_reads.load(Ordering::SeqCst) >= status_then + 2
    })
    .await;
    assert_eq!(
        c.feed_reads.load(Ordering::SeqCst),
        refused,
        "paused after the first refusal"
    );
    assert_eq!(
        cache.holds().get("m", PKG).unwrap().reason.state(),
        "paused"
    );

    // Billing now shows the plan covers the feed.
    c.feed_status.store(200, Ordering::SeqCst);
    assert!(cache.holds().resume("m", PKG, now()));
    eventually("fetched again after the resume", || {
        c.feed_reads.load(Ordering::SeqCst) > refused
    })
    .await;
    assert!(cache.holds().get("m", PKG).is_none(), "the hold is over");
    poller.abort();
    c.server.abort();
}

/// The poller notices a key saved after the refusal and uses it at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_poller_picks_up_a_newly_saved_key() {
    let c = curator(401).await;
    let cache = FeedCache::new();
    let saved = Arc::new(std::sync::Mutex::new("old-key".to_string()));
    let rebuild: crate::feed::ClientRebuild = {
        let (saved, endpoint) = (saved.clone(), c.endpoint.clone());
        Box::new(move || Some(client(&endpoint, Some(&saved.lock().unwrap()))))
    };
    let poller = crate::feed::spawn_poller(
        "m".into(),
        client(&c.endpoint, Some("old-key")),
        cache.clone(),
        60,
        1,
        Some(rebuild),
    );
    eventually("the refused key is held", || {
        cache.holds().get("m", PKG).is_some()
    })
    .await;
    let refused = c.feed_reads.load(Ordering::SeqCst);
    // At least two 1 s feed cycles pass, counted from the hold itself (a
    // slower run only makes this check less strict, never flaky).
    tokio::time::sleep(std::time::Duration::from_millis(2_600)).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), refused, "backing off");
    c.feed_status.store(200, Ordering::SeqCst);
    *saved.lock().unwrap() = "new-key".into();
    eventually("the new key went out", || {
        c.feed_reads.load(Ordering::SeqCst) > refused
    })
    .await;
    assert!(cache.holds().get("m", PKG).is_none());
    poller.abort();
    c.server.abort();
}

/// A restart reads the hold back, keeps the lapse visible and sends nothing
/// before the window ends. The file is private.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_the_hold_and_the_file_is_private() {
    let c = curator(402).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state").join(FILE);
    let feed = client(&c.endpoint, Some("k"));
    {
        let cache = FeedCache::with_holds(FeedHolds::load(file.clone()));
        let _ = feed.poll_feed("m", &cache).await;
    }
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("\"k\""), "the key is never written: {text}");

    // A new process on the same files.
    let restarted = FeedCache::with_holds(FeedHolds::load(file.clone()));
    for _ in 0..3 {
        let err = feed.poll_feed("m", &restarted).await.unwrap_err();
        assert!(
            matches!(err, crate::Error::SubscriptionLapsed { .. }),
            "{err:?}"
        );
    }
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1, "nothing on restart");
    let lapse = restarted.get("m", PKG).unwrap().lapsed.unwrap();
    assert_eq!(lapse.since.as_deref(), Some("2026-10-20"));

    // Removing the package forgets its hold, on disk too.
    restarted.remove("m", PKG);
    assert!(FeedHolds::load(file).get("m", PKG).is_none());
    c.server.abort();
}

#[test]
fn the_health_block_says_what_and_when_in_plain_words() {
    let holds = FeedHolds::new();
    let t = 1_800_000_000;
    let paused = holds.refused("m", PKG, HoldReason::FeedRefused, "none", t, None);
    let v = paused.health(t + 600);
    assert_eq!(v["state"], "paused");
    assert_eq!(v["reason"], "feed_refused");
    assert_eq!(v["refused_in_a_row"], 1);
    assert_eq!(v["next_try_in_s"], 3_000);
    assert_eq!(
        v["next_try_at"],
        chrono::DateTime::from_timestamp(t + 3_600, 0)
            .unwrap()
            .to_rfc3339()
    );
    let note = v["note"].as_str().unwrap();
    assert!(note.contains("Risk alerts keep arriving"), "{note}");
    assert!(!note.contains("HTTP") && !note.contains("402"), "{note}");
    let backing = holds.refused("m", PKG, HoldReason::KeyNotAccepted, "none", t, None);
    let v = backing.health(t);
    assert_eq!(v["state"], "backing_off");
    assert_eq!(v["reason"], "key_not_accepted");
    assert_eq!(v["next_try_in_s"], 60);
    assert!(v["note"].as_str().unwrap().contains("new key is saved"));
    // Past the next try, the wait reads zero, never negative.
    assert_eq!(backing.health(t + 10_000)["next_try_in_s"], 0);
}

/// A far-future time in the file (a clock that was ahead, or a
/// bad value) is clamped on load to now plus the reason's longest wait.
#[test]
fn a_far_future_hold_in_the_file_loads_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let now = now();
    let far = now + 10 * 365 * 86_400;
    let hold = |pkg: &str, reason| FeedHold {
        safe: "m".into(),
        package_id: pkg.into(),
        reason,
        refusals: 3,
        since_unix: far,
        next_try_unix: far,
        credential: "none".into(),
        refused_since: None,
        refused_package: None,
    };
    let list = vec![
        hold("p/refused", HoldReason::FeedRefused),
        hold("p/key", HoldReason::KeyNotAccepted),
    ];
    std::fs::write(&file, serde_json::to_vec(&list).unwrap()).unwrap();
    let holds = FeedHolds::load(file);
    let refused = holds.get("m", "p/refused").unwrap();
    assert!(
        refused.next_try_unix <= now + REFUSED_CAP_S + 5,
        "{refused:?}"
    );
    assert!(refused.since_unix <= now + 5, "{refused:?}");
    let key = holds.get("m", "p/key").unwrap();
    assert!(key.next_try_unix <= now + KEY_CAP_S + 5, "{key:?}");
    // The check that gates a request applies the same bound.
    let held = holds.blocking("m", "p/key", "none", now).unwrap();
    assert!(held.next_try_unix <= now + KEY_CAP_S + 5, "{held:?}");
    assert!(
        holds
            .blocking("m", "p/key", "none", now + KEY_CAP_S + 10)
            .is_none()
    );
}

/// A hold written while the clock ran ahead is bounded once the
/// clock is corrected, in memory as well as on load.
#[test]
fn a_hold_written_with_a_clock_ahead_is_bounded_after_correction() {
    let holds = FeedHolds::new();
    let real = now();
    holds.refused(
        "m",
        PKG,
        HoldReason::FeedRefused,
        "none",
        real + 30 * 86_400,
        None,
    );
    let held = holds.blocking("m", PKG, "none", real).unwrap();
    assert!(held.next_try_unix <= real + REFUSED_CAP_S, "{held:?}");
    assert!(held.since_unix <= real, "{held:?}");
}

/// A corrupt or malformed file starts empty, and the feed is
/// asked for as usual (the poller does not crash); the next refusal writes
/// a good file over it.
#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_hold_file_starts_empty_and_is_replaced() {
    for junk in [
        &b"\x00\xffnot json"[..],
        &br#"{"safe": 1}"#[..],
        &br#"[{"reason": "nope"}]"#[..],
    ] {
        let c = curator(402).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, junk).unwrap();
        let cache = FeedCache::with_holds(FeedHolds::load(file.clone()));
        assert!(cache.holds().all().is_empty());
        let poller = crate::feed::spawn_poller(
            "m".into(),
            client(&c.endpoint, Some("k")),
            cache.clone(),
            60,
            1,
            None,
        );
        // Wait for the refusal to be written, not for a guessed time: the
        // poller's first feed request lands somewhere in its first period and
        // can be slow on a loaded machine.
        eventually("a good file again", || {
            FeedHolds::load(file.clone()).get("m", PKG).is_some()
        })
        .await;
        assert!(!poller.is_finished(), "the poller keeps running");
        assert_eq!(
            c.feed_reads.load(Ordering::SeqCst),
            1,
            "the feed was asked for as usual, once, and then held"
        );
        poller.abort();
        c.server.abort();
    }
}

/// `/v1/status` refusals never hold anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_status_refusal_records_no_hold() {
    for code in ["402 Payment Required", "401 Unauthorized"] {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", l.local_addr().unwrap());
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = r#"{"error":"x","package":"dialectic/usd-yield"}"#;
            let resp = format!(
                "HTTP/1.1 {code}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let cache = FeedCache::new();
        let feed = client(&endpoint, Some("k"));
        assert!(feed.poll_status("m", &cache).await.is_err());
        assert!(cache.holds().get("m", PKG).is_none(), "{code}");
        server.await.unwrap();
    }
}

/// A collected payment or a reinstall restarts the count: the next refusal
/// waits the first window again.
#[test]
fn a_restart_starts_the_count_over() {
    let holds = FeedHolds::new();
    let t = now();
    for _ in 0..4 {
        holds.refused("m", PKG, HoldReason::FeedRefused, "none", t, None);
    }
    assert_eq!(holds.get("m", PKG).unwrap().refusals, 4);
    assert!(holds.restart("m", PKG, t));
    assert!(holds.blocking("m", PKG, "none", t).is_none());
    let again = holds.refused("m", PKG, HoldReason::FeedRefused, "none", t, None);
    assert_eq!(again.refusals, 1);
    assert_eq!(again.next_try_unix, t + REFUSED_FIRST_S);
}
