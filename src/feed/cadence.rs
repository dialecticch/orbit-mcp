//! Where each feed poller's requests sit in time, and how a curator's
//! "too many requests" (HTTP 429) answer moves them.
//!
//! A curator limits each subscriber (one key) to a request rate. One process
//! runs one poller per installed feed package per Safe; grids anchored at a
//! common start would send every status request in the same instant each
//! minute.
//!
//! Each poller's grids carry an offset: the one its `(machine,
//! package_id)` hashes to, moved only when another poller of the same
//! process already sits too close ([`Slots`]). A process's pollers spread
//! over the period. The grids stay absolute (no drift, no burst after a slow
//! request).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::time::Instant;

/// One poller's place on its grids, relative to the poller's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PollSchedule {
    /// The first full feed after a start: a prompt one, so an agent has data
    /// soon after a restart. It is the status offset scaled into the first
    /// third of the shorter period (20 s at the default 60 s status cadence),
    /// so the start-up feeds are as spread as the status points: ten
    /// packages on two Safes average one request a second while starting.
    pub first_feed: Duration,
    /// The status grid: `epoch + status_offset + k * status_period`, where
    /// `epoch` is the process's (see [`Slots::epoch`]).
    pub status_offset: Duration,
    /// The full-feed grid: `epoch + feed_offset + j * feed_period`. When the
    /// feed period is a whole number of status periods, every full feed falls
    /// on one of the poller's own status points; the status request still
    /// follows it in the same wake (status keeps its own
    /// cadence), so the pair sits apart from every other poller's points.
    pub feed_offset: Duration,
}

fn digest_words(machine: &str, package_id: &str) -> [u64; 2] {
    let digest = Sha256::digest(format!("{machine}\n{package_id}").as_bytes());
    let word = |i: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&digest[i * 8..i * 8 + 8]);
        u64::from_be_bytes(b)
    };
    [word(0), word(1)]
}

fn millis(d: Duration) -> u64 {
    (d.as_millis() as u64).max(1)
}

/// Where a poller would like its status points: a stable offset from its
/// `(machine, package_id)` (SHA-256, not a per-process hash).
pub fn preferred_status_offset(machine: &str, package_id: &str, status_period: Duration) -> u64 {
    digest_words(machine, package_id)[0] % millis(status_period)
}

/// The full schedule for a poller whose status points sit at
/// `status_offset_ms` (from [`Slots::claim`]).
pub fn poll_schedule(
    machine: &str,
    package_id: &str,
    status_offset_ms: u64,
    status_period: Duration,
    feed_period: Duration,
) -> PollSchedule {
    let (s_ms, f_ms) = (millis(status_period), millis(feed_period));
    let status_offset = status_offset_ms % s_ms;
    let feed_offset = if f_ms >= s_ms {
        status_offset + (digest_words(machine, package_id)[1] % (f_ms / s_ms)) * s_ms
    } else {
        status_offset % f_ms
    };
    let window = s_ms.min(f_ms) / 3;
    PollSchedule {
        first_feed: Duration::from_millis(status_offset * window / s_ms),
        status_offset: Duration::from_millis(status_offset),
        feed_offset: Duration::from_millis(feed_offset),
    }
}

/// The status offsets the running pollers of one process hold, per period,
/// and the process epoch every grid is anchored at. The first poller takes
/// the offset its name hashes to; every later one, at start-up or started
/// while the process runs, takes the middle of the widest free gap between
/// the pollers running then (ties: the earliest gap). Running pollers never
/// move. Spacing stays at least half the even spacing, so twenty pollers on
/// a 60 s period are never closer than 1.5 s, whatever their names or start
/// times.
#[derive(Clone)]
pub struct Slots(Arc<(Mutex<SlotTable>, Instant)>);

impl Default for Slots {
    fn default() -> Self {
        Self(Arc::new((Mutex::default(), Instant::now())))
    }
}

#[derive(Default)]
struct SlotTable {
    next_id: u64,
    /// period ms → (slot id, offset ms).
    held: BTreeMap<u64, Vec<(u64, u64)>>,
}

/// A claimed status offset; dropping it (the poller ends) frees it.
pub struct Slot {
    slots: Slots,
    period_ms: u64,
    id: u64,
    pub offset_ms: u64,
}

impl Slots {
    /// The instant every poller grid of this process is anchored at, so a
    /// poller started later shares the grid with the ones already running.
    pub fn epoch(&self) -> Instant {
        self.0.1
    }

    /// The status offsets held now for `status_period`, in claim order.
    pub fn held(&self, status_period: Duration) -> Vec<u64> {
        self.table()
            .held
            .get(&millis(status_period))
            .map(|h| h.iter().map(|(_, o)| *o).collect())
            .unwrap_or_default()
    }

    fn table(&self) -> std::sync::MutexGuard<'_, SlotTable> {
        self.0
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn claim(&self, status_period: Duration, preferred_ms: u64) -> Slot {
        let period = millis(status_period);
        let mut t = self.table();
        t.next_id += 1;
        let id = t.next_id;
        let held = t.held.entry(period).or_default();
        let offset = place(
            &held.iter().map(|(_, o)| *o).collect::<Vec<_>>(),
            period,
            preferred_ms % period,
        );
        held.push((id, offset));
        Slot {
            slots: self.clone(),
            period_ms: period,
            id,
            offset_ms: offset,
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(held) = self.slots.table().held.get_mut(&self.period_ms) {
            held.retain(|(id, _)| *id != self.id);
        }
    }
}

/// The offset a new poller takes on a circle of `period` ms already holding
/// `taken`: `preferred` on an empty circle, else the middle of the widest
/// gap (the earliest one on a tie).
pub fn place(taken: &[u64], period: u64, preferred: u64) -> u64 {
    if taken.is_empty() {
        return preferred;
    }
    let mut sorted = taken.to_vec();
    sorted.sort_unstable();
    let mut best = (0, sorted[0]);
    for (i, &o) in sorted.iter().enumerate() {
        let next = if i + 1 < sorted.len() {
            sorted[i + 1]
        } else {
            sorted[0] + period
        };
        if next - o > best.0 {
            best = (next - o, o);
        }
    }
    (best.1 + best.0 / 2) % period
}

/// The next deadline is always the first GRID point
/// (deadline + k*period) strictly after `woke` — request latency shifts the
/// wake time, never the grid, so latency cannot accumulate; latency longer
/// than a period skips the missed points instead of bursting.
pub fn advance_past(mut deadline: Instant, period: Duration, woke: Instant) -> Instant {
    if deadline <= woke {
        // Whole periods at once, then the loop's last step: a grid anchored
        // long ago does not walk every missed point one by one.
        let behind = woke.duration_since(deadline).as_nanos();
        let steps = behind / period.as_nanos().max(1);
        deadline += period * u32::try_from(steps).unwrap_or(u32::MAX);
    }
    while deadline <= woke {
        deadline += period;
    }
    deadline
}

/// The poller's two deadlines: the full feed and the status poll.
#[derive(Debug, Clone)]
pub struct Cadence {
    status_period: Duration,
    feed_period: Duration,
    /// End of the start-up window: the feed grid's first point lies after it.
    settled: Instant,
    next_feed: Instant,
    /// The feed grid's anchor, until the prompt first feed has gone.
    feed_anchor: Option<Instant>,
    next_status: Instant,
}

impl Cadence {
    /// `epoch` anchors the grids (the process's, [`Slots::epoch`]); `start`
    /// is this poller's own start, which the prompt first feed follows.
    pub fn new(
        s: PollSchedule,
        status_period: Duration,
        feed_period: Duration,
        epoch: Instant,
        start: Instant,
    ) -> Self {
        let first_feed = start + s.first_feed;
        Self {
            status_period,
            feed_period,
            settled: start + status_period.min(feed_period),
            next_feed: first_feed,
            feed_anchor: Some(epoch + s.feed_offset),
            // The first status point after the prompt feed, which already
            // carried every status.
            next_status: advance_past(epoch + s.status_offset, status_period, first_feed),
        }
    }

    /// When the poller next has something to do.
    pub fn next_wake(&self) -> Instant {
        self.next_feed.min(self.next_status)
    }

    pub fn feed_due(&self, woke: Instant) -> bool {
        woke >= self.next_feed
    }

    pub fn status_due(&self, woke: Instant) -> bool {
        woke >= self.next_status
    }

    /// The feed point at or before `woke` has been dealt with.
    pub fn feed_done(&mut self, woke: Instant) {
        self.next_feed = match self.feed_anchor.take() {
            Some(anchor) => advance_past(anchor, self.feed_period, woke.max(self.settled)),
            None => advance_past(self.next_feed, self.feed_period, woke),
        };
    }

    /// The status point at or before `woke` has been dealt with.
    pub fn status_done(&mut self, woke: Instant) {
        self.next_status = advance_past(self.next_status, self.status_period, woke);
    }

    /// The next full-feed point (after the current wake's `feed_done`).
    pub fn next_feed(&self) -> Instant {
        self.next_feed
    }

    /// How long a curator's Retry-After may hold this
    /// poller's full feed back. Never past its next full-feed point, so a 429
    /// skips no feed point: the feed never goes longer between attempts than
    /// it would without the 429, and the wait is always shorter than one feed
    /// period.
    pub fn feed_wait_until(&self, asked: Instant) -> Instant {
        asked.min(self.next_feed)
    }

    /// How long a Retry-After may hold the status
    /// poll back. Never past the first status point after `woke`, so the
    /// next status poll goes at most one status period after the 429: a
    /// severity change is never later than without the 429.
    pub fn status_wait_until(&self, asked: Instant, woke: Instant) -> Instant {
        asked.min(advance_past(self.next_status, self.status_period, woke))
    }
}

/// A curator's HTTP 429 answer, kept until the poller reads it.
/// It carries when it came and, with a Retry-After, until
/// when (unix seconds). The next answered request clears it, and it is read
/// only while it still applies: a wait that has ended, or a 429 without a
/// wait from before the poller's current wake, is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimited {
    pub at_unix: i64,
    /// The wait the curator asked for (Retry-After), when it named one.
    pub retry_after_s: Option<u64>,
}

impl RateLimited {
    pub fn until_unix(&self) -> Option<i64> {
        self.retry_after_s.map(|s| {
            self.at_unix
                .saturating_add(i64::try_from(s).unwrap_or(i64::MAX))
        })
    }

    /// Whether it still applies at `now` for a poller that woke at `woke`.
    pub fn applies(&self, woke_unix: i64, now_unix: i64) -> bool {
        self.at_unix >= woke_unix || self.until_unix().is_some_and(|u| u > now_unix)
    }
}

/// Retry-After in seconds: a number of seconds, or an HTTP date (a date in
/// the past is no wait). Anything else is no Retry-After.
pub fn retry_after_s(headers: &reqwest::header::HeaderMap, now_unix: i64) -> Option<u64> {
    let v = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(s) = v.parse::<u64>() {
        return Some(s);
    }
    let at = chrono::DateTime::parse_from_rfc2822(v).ok()?;
    Some(u64::try_from(at.timestamp() - now_unix).unwrap_or(0))
}
