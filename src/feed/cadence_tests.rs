//! Pollers spread over the period, and a curator's 429 holds a
//! poller back instead of being asked again at once.
use super::cadence::{
    Cadence, PollSchedule, RateLimited, Slot, Slots, place, poll_schedule, preferred_status_offset,
    retry_after_s,
};
use super::{FeedCache, FeedClient};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SAFES: [&str; 2] = ["base-main", "base-treasury"];
const PACKAGES: [&str; 10] = [
    "dialectic/usd-yield",
    "dialectic/pkg-b",
    "dialectic/pkg-c",
    "dialectic/pkg-d",
    "dialectic/pkg-e",
    "dialectic/pkg-f",
    "dialectic/pkg-g",
    "dialectic/pkg-h",
    "dialectic/pkg-i",
    "dialectic/pkg-j",
];

const MIN: Duration = Duration::from_secs(60);
const FIVE_MIN: Duration = Duration::from_secs(300);

/// A poller on paper: its schedule and when it started (ms after the epoch).
#[derive(Clone, Copy)]
struct Poller {
    sched: PollSchedule,
    start_ms: u64,
}

/// The pollers a process starts, in this order, at `start_ms` (the slot
/// table is shared, so later ones see the earlier ones still running).
fn claim(
    slots: &Slots,
    held: &mut Vec<Slot>,
    names: &[(String, String)],
    start_ms: u64,
) -> Vec<Poller> {
    names
        .iter()
        .map(|(m, p)| {
            let slot = slots.claim(MIN, preferred_status_offset(m, p, MIN));
            let sched = poll_schedule(m, p, slot.offset_ms, MIN, FIVE_MIN);
            held.push(slot);
            Poller { sched, start_ms }
        })
        .collect()
}

/// Every request one poller sends up to `horizon` (ms after the epoch), when
/// nothing is rate-limited: the poller loop's own decisions, on paper (feed
/// first, then the status poll of the same wake: status keeps its cadence).
fn requests(p: Poller, horizon: Duration) -> Vec<u64> {
    let epoch = tokio::time::Instant::now();
    let start = epoch + Duration::from_millis(p.start_ms);
    let mut c = Cadence::new(p.sched, MIN, FIVE_MIN, epoch, start);
    let mut out = Vec::new();
    loop {
        let woke = c.next_wake();
        if woke > epoch + horizon {
            return out;
        }
        let at = woke.duration_since(epoch).as_millis() as u64;
        if c.feed_due(woke) {
            out.push(at);
            c.feed_done(woke);
        }
        if c.status_due(woke) {
            out.push(at);
            c.status_done(woke);
        }
    }
}

/// The most requests in any one-second window `[t, t + 1 s)` within `from..to`.
fn busiest_second(times: &[u64], from: u64, to: u64) -> usize {
    let mut t: Vec<u64> = times
        .iter()
        .copied()
        .filter(|&x| (from..to).contains(&x))
        .collect();
    t.sort_unstable();
    let mut best = 0;
    let mut lo = 0;
    for hi in 0..t.len() {
        while t[hi] - t[lo] >= 1_000 {
            lo += 1;
        }
        best = best.max(hi - lo + 1);
    }
    best
}

fn all_requests(pollers: &[Poller], horizon: Duration) -> Vec<u64> {
    pollers.iter().flat_map(|p| requests(*p, horizon)).collect()
}

fn live_case() -> Vec<(String, String)> {
    SAFES
        .iter()
        .flat_map(|m| PACKAGES.iter().map(|p| (m.to_string(), p.to_string())))
        .collect()
}

/// The live case: ten packages on two Safes, one process, defaults (status
/// every 60 s, full feed every 300 s). No second carries more than two
/// requests in steady state (a full feed and its own status poll), three
/// while starting.
#[tokio::test(start_paused = true)]
async fn ten_packages_on_two_safes_never_put_more_than_three_requests_in_a_second() {
    let (slots, mut held) = (Slots::default(), Vec::new());
    let pollers = claim(&slots, &mut held, &live_case(), 0);
    let all = all_requests(&pollers, Duration::from_secs(3_600));
    let steady = busiest_second(&all, 360_000, 3_600_000);
    let start_up = busiest_second(&all, 0, 60_000);
    assert!(steady <= 2, "steady state: {steady} requests in one second");
    assert!(start_up <= 3, "start-up: {start_up} requests in one second");
    // Status keeps its cadence: sixty a poller in the hour, plus
    // the prompt first feed and eleven or twelve grid feeds.
    let n = all.len();
    assert!(
        (20 * (60 + 1 + 11)..=20 * (60 + 1 + 12)).contains(&n),
        "{n} requests"
    );
    for p in &pollers {
        let each = requests(*p, Duration::from_secs(3_600)).len();
        assert!((72..=73).contains(&each), "{each}");
    }
    // The data still comes soon after a restart: every first feed within
    // the first third of a minute.
    for p in &pollers {
        assert!(
            p.sched.first_feed < Duration::from_secs(20),
            "{:?}",
            p.sched
        );
    }

    // Unspread control: every poller on the same grid from the same start
    // (first feed at once, status from the first minute on).
    let old: Vec<u64> = live_case()
        .iter()
        .flat_map(|_| {
            (1..=60u64)
                .map(|k| k * 60_000)
                .chain((0..=12u64).map(|j| j * 300_000))
        })
        .collect();
    assert_eq!(busiest_second(&old, 360_000, 3_600_000), 40);
    assert_eq!(busiest_second(&old, 0, 60_000), 20);
}

/// Any names, not only the ones above: across many fleets of 20 pollers no
/// one-second window carries more than three requests, and a poller's full
/// feeds land on its own status points.
#[tokio::test(start_paused = true)]
async fn any_fleet_of_twenty_stays_at_three_a_second() {
    let mut worst = 0;
    for fleet_no in 0..200 {
        let names: Vec<(String, String)> = (0..20)
            .map(|i| (format!("safe-{fleet_no}-{}", i % 2), format!("cur/pkg-{i}")))
            .collect();
        let (slots, mut held) = (Slots::default(), Vec::new());
        let pollers = claim(&slots, &mut held, &names, 0);
        let all = all_requests(&pollers, Duration::from_secs(1_800));
        worst = worst.max(busiest_second(&all, 0, 1_800_000));
        for p in &pollers {
            assert_eq!(
                p.sched.feed_offset.as_millis() % 60_000,
                p.sched.status_offset.as_millis()
            );
        }
    }
    assert!(worst <= 3, "busiest second across 200 fleets: {worst}");
}

/// Pollers started while the process runs (a package sync, a
/// replaced poller, a promotion) share the process's grid: they take the
/// widest free gap against the pollers running then, the running ones keep
/// their slots, and the steady-state bound still holds.
#[tokio::test(start_paused = true)]
async fn pollers_started_while_running_keep_the_spacing() {
    let (slots, mut held) = (Slots::default(), Vec::new());
    let names = live_case();
    // Fifteen at start-up.
    let mut pollers = claim(&slots, &mut held, &names[..15], 0);
    let before = slots.held(MIN);
    // Two stop (a removal), then five start mid-period, 1234.567 s in.
    drop(held.remove(3));
    drop(held.remove(7));
    pollers.remove(3);
    pollers.remove(7);
    let running = slots.held(MIN);
    assert!(
        running.iter().all(|o| before.contains(o)),
        "running pollers keep their slots"
    );
    let later = claim(&slots, &mut held, &names[15..], 1_234_567);
    assert_eq!(&slots.held(MIN)[..13], &running[..], "nobody reshuffled");
    pollers.extend(later.iter().copied());
    // Each newcomer took the widest gap it saw.
    let mut seen = running.clone();
    for p in &later {
        let o = p.sched.status_offset.as_millis() as u64;
        assert_eq!(o, place(&seen, 60_000, 0), "widest gap");
        seen.push(o);
    }
    let all = all_requests(&pollers, Duration::from_secs(3_600));
    let steady = busiest_second(&all, 1_234_567 + 360_000, 3_600_000);
    assert!(steady <= 2, "after the late start: {steady} in one second");
    // Started at its own time, a late poller's points sit on the epoch grid.
    let p = later[0];
    let mut times = requests(p, Duration::from_secs(3_600));
    times.sort_unstable();
    let status_offset = p.sched.status_offset.as_millis() as u64;
    assert!(
        times[1..].iter().all(|t| t % 60_000 == status_offset),
        "{times:?}"
    );
    assert!(times[0] >= 1_234_567, "nothing before it started");
}

/// The first poller keeps the offset its name hashes to; every later one
/// takes the middle of the widest gap; an ended poller frees its offset.
#[test]
fn slots_take_the_widest_gap() {
    assert_eq!(place(&[], 60_000, 12_345), 12_345);
    assert_eq!(place(&[40_000], 60_000, 12_345), 10_000, "opposite");
    assert_eq!(place(&[0, 30_000], 60_000, 5), 15_000, "earliest of a tie");
    // Twenty claims of the same preferred offset still end up spread: no
    // two closer than half the even spacing (1.5 s).
    let slots = Slots::default();
    let held: Vec<_> = (0..20).map(|_| slots.claim(MIN, 0)).collect();
    let mut at: Vec<u64> = held.iter().map(|s| s.offset_ms).collect();
    at.sort_unstable();
    let closest = at
        .windows(2)
        .map(|w| w[1] - w[0])
        .chain([at[0] + 60_000 - at[19]])
        .min()
        .unwrap();
    assert!(closest >= 1_500, "{at:?}");
    // Dropping every slot frees them: the next poller gets its own offset.
    drop(held);
    assert_eq!(slots.claim(MIN, 777).offset_ms, 777);
    // The hash offset is stable across restarts and differs between Safes.
    assert_eq!(
        preferred_status_offset("base-main", "dialectic/usd-yield", MIN),
        preferred_status_offset("base-main", "dialectic/usd-yield", MIN)
    );
    assert_ne!(
        preferred_status_offset("base-main", "dialectic/usd-yield", MIN),
        preferred_status_offset("base-treasury", "dialectic/usd-yield", MIN)
    );
}

/// The grid stays absolute: a request that takes longer than a period skips
/// the missed point instead of bursting.
#[tokio::test(start_paused = true)]
async fn the_spread_grid_is_absolute() {
    let a = poll_schedule("base-main", "dialectic/usd-yield", 37_000, MIN, FIVE_MIN);
    assert_eq!(a.status_offset, Duration::from_millis(37_000));
    assert_eq!(a.first_feed, Duration::from_millis(37_000 / 3));
    let start = tokio::time::Instant::now();
    let mut c = Cadence::new(a, MIN, FIVE_MIN, start, start);
    // The prompt feed, then the status points one minute apart.
    let first = c.next_wake();
    assert_eq!(first, start + a.first_feed);
    assert!(c.feed_due(first) && !c.status_due(first));
    c.feed_done(first);
    let mut status = Vec::new();
    for _ in 0..3 {
        let w = c.next_wake();
        if c.feed_due(w) {
            c.feed_done(w);
        }
        if c.status_due(w) {
            status.push(w);
            // A slow request finishing 70 s later does not shift the grid.
            c.status_done(w + Duration::from_secs(70));
        }
    }
    assert_eq!(status[0], start + Duration::from_millis(37_000));
    let gaps: Vec<u64> = status.windows(2).map(|w| (w[1] - w[0]).as_secs()).collect();
    assert_eq!(
        gaps,
        vec![120, 120],
        "a missed point is skipped, on the grid"
    );
}

/// A Retry-After never holds the poller past its next full-feed
/// point, so a 429 skips no feed point and the wait is always shorter than
/// one feed period (the feed never goes longer between attempts than it
/// would without the 429, so it cannot cross its staleness line because of
/// the wait).
#[tokio::test(start_paused = true)]
async fn a_retry_after_never_reaches_past_the_next_feed_point() {
    let a = poll_schedule("m", "p", 10_000, MIN, FIVE_MIN);
    let start = tokio::time::Instant::now();
    let mut c = Cadence::new(a, MIN, FIVE_MIN, start, start);
    let first = c.next_wake();
    c.feed_done(first);
    // Walk to a grid feed point and meet a 429 there.
    let mut w = c.next_wake();
    while !c.feed_due(w) {
        c.status_done(w);
        w = c.next_wake();
    }
    c.feed_done(w);
    c.status_done(w);
    let next_feed = c.next_feed();
    assert_eq!(next_feed - w, FIVE_MIN);
    for asked in [10u64, 299, 300, 301, 900, 86_400] {
        let until = c.feed_wait_until(w + Duration::from_secs(asked));
        assert!(until <= next_feed, "{asked}: past the next feed point");
        assert!(until - w < FIVE_MIN + Duration::from_millis(1));
    }
    // A short wait is kept as asked.
    assert_eq!(
        c.feed_wait_until(w + Duration::from_secs(10)),
        w + Duration::from_secs(10)
    );
    // The next feed point itself is not skipped: at it, the wait has ended.
    assert!(next_feed >= c.feed_wait_until(w + Duration::from_secs(86_400)));
    // The status poll is held at most to its next point, one
    // status period after a 429 met on a status point.
    for asked in [600u64, 86_400] {
        let until = c.status_wait_until(w + Duration::from_secs(asked), w);
        assert_eq!(until, w + MIN, "{asked}");
    }
    assert_eq!(
        c.status_wait_until(w + Duration::from_secs(10), w),
        w + Duration::from_secs(10)
    );
}

/// A recorded 429 carries its time; it applies while its wait
/// runs (or within the wake it came in) and is dropped after; an answered
/// request clears it.
#[test]
fn a_recorded_429_expires_and_is_cleared() {
    let r = RateLimited {
        at_unix: 1_000,
        retry_after_s: Some(30),
    };
    assert_eq!(r.until_unix(), Some(1_030));
    assert!(r.applies(1_000, 1_000), "this wake");
    assert!(r.applies(1_010, 1_020), "its wait still runs");
    assert!(!r.applies(1_040, 1_040), "its wait has ended");
    let bare = RateLimited {
        at_unix: 1_000,
        retry_after_s: None,
    };
    assert!(bare.applies(999, 1_000), "met in this wake");
    assert!(!bare.applies(1_060, 1_060), "from an earlier wake: gone");

    // In the cache: a stale record is dropped when read.
    let cache = FeedCache::new();
    cache.insert_package_for_test(
        "m",
        PKG,
        super::MachineFeed {
            rate_limited: Some(r),
            ..Default::default()
        },
    );
    assert_eq!(cache.take_rate_limited("m", PKG, 1_040, 1_040), None);
    assert_eq!(cache.get("m", PKG).unwrap().rate_limited, None);
}

#[test]
fn retry_after_reads_seconds_and_http_dates() {
    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
    let with = |v: &str| {
        let mut h = HeaderMap::new();
        h.insert(RETRY_AFTER, HeaderValue::from_str(v).unwrap());
        h
    };
    let now = chrono::DateTime::parse_from_rfc2822("Mon, 16 Nov 2026 08:00:00 GMT")
        .unwrap()
        .timestamp();
    assert_eq!(retry_after_s(&with("7"), now), Some(7));
    assert_eq!(retry_after_s(&with(" 120 "), now), Some(120));
    assert_eq!(
        retry_after_s(&with("Mon, 16 Nov 2026 08:00:45 GMT"), now),
        Some(45)
    );
    assert_eq!(
        retry_after_s(&with("Mon, 16 Nov 2026 07:59:00 GMT"), now),
        Some(0),
        "a date gone by is no wait"
    );
    assert_eq!(retry_after_s(&with("soon"), now), None);
    assert_eq!(retry_after_s(&with("-5"), now), None);
    assert_eq!(retry_after_s(&HeaderMap::new(), now), None);
}

// ── against a loopback curator ──────────────────────────────────────────────

const PKG: &str = "dialectic/usd-yield";

/// What one request is answered: status code and Retry-After.
type Answer = Box<dyn Fn(&str, usize) -> (u16, Option<&'static str>) + Send + Sync>;

struct Curator {
    endpoint: String,
    /// `(path, when)` of every request, in arrival order.
    log: Arc<Mutex<Vec<(String, std::time::Instant)>>>,
    server: tokio::task::JoinHandle<()>,
}

async fn curator(answer: Answer) -> Curator {
    let log: Arc<Mutex<Vec<(String, std::time::Instant)>>> = Arc::default();
    let answer = Arc::new(answer);
    let handler = {
        let log = log.clone();
        move |uri: axum::http::Uri| {
            let path = uri.path().to_string();
            let n = {
                let mut l = log.lock().unwrap();
                l.push((path.clone(), std::time::Instant::now()));
                l.len() - 1
            };
            let (code, retry) = answer(&path, n);
            async move {
                let body = if path == "/v1/feed" {
                    serde_json::json!({"positions": []})
                } else {
                    serde_json::json!({"status_states": []})
                };
                let mut headers = axum::http::HeaderMap::new();
                if let Some(r) = retry {
                    headers.insert("retry-after", r.parse().unwrap());
                }
                (
                    axum::http::StatusCode::from_u16(code).unwrap(),
                    headers,
                    axum::Json(body),
                )
            }
        }
    };
    let app = axum::Router::new()
        .route("/v1/feed", axum::routing::get(handler.clone()))
        .route("/v1/status", axum::routing::get(handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Curator {
        endpoint,
        log,
        server,
    }
}

fn client(endpoint: &str) -> FeedClient {
    FeedClient::for_package(
        endpoint,
        alloy::primitives::Address::ZERO,
        8453,
        PKG,
        Some(crate::key_scope::ScopedKey::new("k", endpoint)),
    )
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    let until = std::time::Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < until, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A 429 with a Retry-After of 600 s still lets the
/// next status poll go at most one status period later, on its grid point
/// (never at once: no retry). It is not a refusal: no hold, no lapse.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_retry_after_delays_status_by_at_most_one_status_period() {
    let c = curator(Box::new(|_, n| {
        if n <= 1 {
            (429, Some("600"))
        } else {
            (200, None)
        }
    }))
    .await;
    let cache = FeedCache::new();
    // Status every 2 s, full feed every minute.
    let poller = super::spawn_poller("m".into(), client(&c.endpoint), cache.clone(), 2, 60, None);
    eventually("three requests", || c.log.lock().unwrap().len() >= 3).await;
    let log = c.log.lock().unwrap().clone();
    // The prompt first feed met the first 429, the first status the second.
    assert_eq!(log[0].0, "/v1/feed");
    assert_eq!(log[1].0, "/v1/status");
    assert_eq!(log[2].0, "/v1/status");
    let after_feed = log[1].1.duration_since(log[0].1);
    assert!(
        after_feed <= Duration::from_millis(2_300),
        "status {after_feed:?} after the feed 429"
    );
    let after_status = log[2].1.duration_since(log[1].1);
    assert!(
        after_status <= Duration::from_millis(2_300),
        "status {after_status:?} after its own 429"
    );
    assert!(
        after_status >= Duration::from_millis(1_500),
        "on the next grid point, not at once: {after_status:?}"
    );
    assert!(cache.holds().get("m", PKG).is_none(), "a 429 holds nothing");
    let f = cache.get("m", PKG).unwrap();
    assert!(f.lapsed.is_none(), "a 429 is not a lapse");
    assert!(
        f.rate_limited.is_none(),
        "read, then cleared by the answered status"
    );
    poller.abort();
    c.server.abort();
}

/// A 429 without Retry-After: no retry, the poller waits for its next grid
/// point. Status every second, each one answered 429: one request a second,
/// never two close together.
#[tokio::test(flavor = "multi_thread")]
async fn a_429_without_retry_after_backs_off_one_grid_step() {
    let c = curator(Box::new(|path, _| {
        if path == "/v1/status" {
            (429, None)
        } else {
            (200, None)
        }
    }))
    .await;
    let cache = FeedCache::new();
    let poller = super::spawn_poller("m".into(), client(&c.endpoint), cache.clone(), 1, 60, None);
    eventually("four status requests", || {
        c.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/v1/status")
            .count()
            >= 4
    })
    .await;
    let status: Vec<std::time::Instant> = c
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p == "/v1/status")
        .map(|(_, t)| *t)
        .collect();
    for w in status.windows(2) {
        let gap = w[1].duration_since(w[0]);
        assert!(
            gap >= Duration::from_millis(900),
            "status asked again after {gap:?}"
        );
    }
    assert!(cache.holds().get("m", PKG).is_none());
    poller.abort();
    c.server.abort();
}

/// A feed 429 keeps back the status request due in the same instant: when
/// the full feed and the status poll share a grid point, the 429 on the
/// first means the second is not sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_feed_429_keeps_the_status_poll_of_the_same_wake_back() {
    let c = curator(Box::new(|path, _| {
        if path == "/v1/feed" {
            (429, None)
        } else {
            (200, None)
        }
    }))
    .await;
    let cache = FeedCache::new();
    // Feed and status both every second: every grid point is shared.
    let poller = super::spawn_poller("m".into(), client(&c.endpoint), cache.clone(), 1, 1, None);
    eventually("four feed requests", || {
        c.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/v1/feed")
            .count()
            >= 4
    })
    .await;
    let status = c
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p == "/v1/status")
        .count();
    // At most the one status point between the prompt feed and the grid.
    assert!(status <= 1, "{status} status requests beside 429 feeds");
    poller.abort();
    c.server.abort();
}

/// A Retry-After far beyond the feed period holds the full feed
/// back only until its next feed point (and status only to its next status
/// point).
#[tokio::test(flavor = "multi_thread")]
async fn a_huge_retry_after_stops_at_the_next_feed_point() {
    let c = curator(Box::new(|_, n| {
        if n == 0 {
            (429, Some("86400"))
        } else {
            (200, None)
        }
    }))
    .await;
    let cache = FeedCache::new();
    // Status every second, full feed every 4 s.
    let poller = super::spawn_poller("m".into(), client(&c.endpoint), cache.clone(), 1, 4, None);
    let feeds = || -> Vec<std::time::Instant> {
        c.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/v1/feed")
            .map(|(_, t)| *t)
            .collect()
    };
    eventually("a feed after the 429", || feeds().len() >= 2).await;
    let f = feeds();
    let gap = f[1].duration_since(f[0]);
    assert!(
        gap <= Duration::from_millis(5_500),
        "feed asked again after {gap:?}"
    );
    let log = c.log.lock().unwrap().clone();
    assert_eq!(log[0].0, "/v1/feed", "the prompt first feed met the 429");
    assert_eq!(log[1].0, "/v1/status", "status went on at its next point");
    assert!(cache.holds().get("m", PKG).is_none());
    poller.abort();
    c.server.abort();
}

/// The status poll keeps its own cadence; a full feed that
/// answered does not stand in for it.
#[tokio::test(flavor = "multi_thread")]
async fn status_is_polled_after_an_answered_feed() {
    let c = curator(Box::new(|_, _| (200, None))).await;
    let cache = FeedCache::new();
    // Feed and status both every second: every grid point is shared.
    let poller = super::spawn_poller("m".into(), client(&c.endpoint), cache.clone(), 1, 1, None);
    let count = |path: &str| {
        c.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .count()
    };
    eventually("four feed requests", || count("/v1/feed") >= 4).await;
    // Every grid feed is followed by its status poll.
    assert!(
        count("/v1/status") + 2 >= count("/v1/feed"),
        "{} status, {} feed",
        count("/v1/status"),
        count("/v1/feed")
    );
    poller.abort();
    c.server.abort();
}
