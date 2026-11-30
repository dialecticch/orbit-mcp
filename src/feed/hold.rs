//! A refused feed is asked again less often.
//!
//! Each refusal costs the server an auth and entitlement check and tells
//! Orbit nothing new, so a refusal holds that package's feed requests:
//!
//! - **HTTP 402 (access refused):** paused for 1 h, then 2 h, 4 h, and at
//!   most 6 h between tries. A billing change lifts the pause at once: a
//!   payment that newly reads as collected or active, a billing read that
//!   confirms the plan covers the package, or a
//!   (re)install. A plan that is due or in grace does not lift it.
//! - **HTTP 401 (key not accepted):** 1 min, doubling, at most 1 h between
//!   tries. A different access key lifts it: the hold remembers a short
//!   fingerprint of the key that was refused, and a request made with any
//!   other key is never held.
//!
//! Only `/v1/feed` is held. `/v1/status`, the free risk signal, keeps its own
//! cadence, so a blacklist still arrives during a pause.
//!
//! The holds are written to the state directory (0600 in a 0700 directory),
//! so a process that restarts, or a restart loop, waits out the same window
//! instead of asking again on start. Every request path goes through
//! [`super::FeedClient::poll_feed`], which consults the hold first, so the
//! poller, the write path's inline refetch and the setup check all respect it.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};

/// First pause after an HTTP 402, in seconds.
pub const REFUSED_FIRST_S: i64 = 3_600;
/// Longest pause after repeated HTTP 402s.
pub const REFUSED_CAP_S: i64 = 6 * 3_600;
/// First wait after an HTTP 401.
pub const KEY_FIRST_S: i64 = 60;
/// Longest wait after repeated HTTP 401s.
pub const KEY_CAP_S: i64 = 3_600;

/// The file the holds persist to, under the state directory.
pub const FILE: &str = "feed-holds.json";

/// Why a feed's requests are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    /// HTTP 402: the curator refused access to this package's feed.
    FeedRefused,
    /// HTTP 401: the curator did not accept the access key.
    KeyNotAccepted,
    /// HTTP 403 `access_code_required`. The same back-off as a
    /// refused key, with its own sentence.
    AccessCodeNeeded,
}

impl HoldReason {
    fn first_s(self) -> i64 {
        match self {
            Self::FeedRefused => REFUSED_FIRST_S,
            Self::KeyNotAccepted | Self::AccessCodeNeeded => KEY_FIRST_S,
        }
    }

    fn cap_s(self) -> i64 {
        match self {
            Self::FeedRefused => REFUSED_CAP_S,
            Self::KeyNotAccepted | Self::AccessCodeNeeded => KEY_CAP_S,
        }
    }

    /// The wait after the `refusals`-th refusal in a row: the first wait,
    /// doubled each time, never past the cap.
    pub fn wait_s(self, refusals: u32) -> i64 {
        let doublings = refusals.saturating_sub(1).min(20);
        self.first_s()
            .saturating_mul(1_i64 << doublings)
            .min(self.cap_s())
    }

    /// `health_check`'s word for the state.
    pub fn state(self) -> &'static str {
        match self {
            Self::FeedRefused => "paused",
            Self::KeyNotAccepted | Self::AccessCodeNeeded => "backing_off",
        }
    }

    /// What it means and what lifts it, in plain words.
    pub fn note(self) -> &'static str {
        match self {
            Self::FeedRefused => {
                "The curator's feed refused access for this package, so Orbit stopped asking \
                 for it. It asks again at the time shown, or straight away when billing shows \
                 the plan covers it. Risk alerts keep arriving meanwhile. Check billing \
                 (get_billing_status) for what the plan needs."
            }
            Self::KeyNotAccepted => {
                "The curator's feed did not let Orbit in: the access key was turned down, or \
                 no key could be sent to it. Orbit asks less often, waiting longer each time, \
                 at most an hour, and asks again straight away when a new key is saved."
            }
            Self::AccessCodeNeeded => ACCESS_CODE_HOLD_NOTE,
        }
    }
}

/// The hold note for a key that needs an access code.
pub const ACCESS_CODE_HOLD_NOTE: &str = "This key needs an access code. Ask the Orbit team \
     for one. Orbit asks less often meanwhile, waiting longer each time, at most an hour.";

/// One held feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedHold {
    pub safe: String,
    pub package_id: String,
    pub reason: HoldReason,
    /// Refusals in a row for this reason and key.
    pub refusals: u32,
    pub since_unix: i64,
    /// No feed request before this time.
    pub next_try_unix: i64,
    /// A short one-way fingerprint of the key that was refused ("none" when
    /// no key went out). Never the key.
    pub credential: String,
    /// The curator's own `since` on a 402, kept so a restarted process can
    /// still say when access was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_since: Option<String>,
    /// The package the curator named on a 402.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_package: Option<String>,
}

impl FeedHold {
    /// Never trust a stored time past what this reason could have set at
    /// `now` (a clock that was ahead, or a bad file). `true` when anything
    /// changed.
    pub fn clamp(&mut self, now: i64) -> bool {
        let next = self
            .next_try_unix
            .min(now.saturating_add(self.reason.cap_s()));
        let since = self.since_unix.min(now);
        let changed = next != self.next_try_unix || since != self.since_unix;
        self.next_try_unix = next;
        self.since_unix = since;
        changed
    }

    /// The `feed_requests` block `health_check` shows for this feed.
    pub fn health(&self, now: i64) -> serde_json::Value {
        serde_json::json!({
            "state": self.reason.state(),
            "reason": self.reason,
            "note": self.reason.note(),
            "refused_in_a_row": self.refusals,
            "next_try_at": chrono::DateTime::from_timestamp(self.next_try_unix, 0)
                .map(|t| t.to_rfc3339()),
            "next_try_in_s": self.next_try_unix.saturating_sub(now).max(0),
        })
    }
}

/// A short fingerprint of the key a client sends, so a hold can tell a new
/// key from the one that was refused without keeping the key itself.
pub fn fingerprint(key: Option<&crate::key_scope::ScopedKey>) -> String {
    use sha2::Digest as _;
    match key {
        None => "none".into(),
        Some(k) => {
            let mut h = sha2::Sha256::new();
            h.update(b"orbit/feed-hold/v1\0");
            h.update(k.key.as_bytes());
            h.update(b"\0");
            h.update(k.origin.as_bytes());
            hex::encode(&h.finalize()[..8])
        }
    }
}

type Key = (String, String);

#[derive(Default)]
struct Inner {
    holds: BTreeMap<Key, FeedHold>,
    /// Where the holds persist; `None` keeps them in memory (tests, and a
    /// cache built without a state directory).
    file: Option<PathBuf>,
}

/// Every held feed, shared by the pollers and the tools.
#[derive(Clone, Default)]
pub struct FeedHolds(Arc<Mutex<Inner>>);

impl FeedHolds {
    /// In memory only.
    pub fn new() -> Self {
        Self::default()
    }

    /// Holds kept at `file`, read now. An unreadable or malformed file starts
    /// empty (a hold only saves requests; losing one costs one request).
    pub fn load(file: PathBuf) -> Self {
        let mut holds = BTreeMap::new();
        match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice::<Vec<FeedHold>>(&bytes) {
                Ok(list) => {
                    let _ = crate::perms::harden_file(&file);
                    let now = chrono::Utc::now().timestamp();
                    for mut h in list {
                        h.clamp(now);
                        holds.insert((h.safe.clone(), h.package_id.clone()), h);
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "feed holds file unreadable; starting without holds")
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(error = %e, "feed holds file unreadable; starting without holds")
            }
        }
        Self(Arc::new(Mutex::new(Inner {
            holds,
            file: Some(file),
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(inner: &Inner) {
        let Some(file) = &inner.file else {
            return;
        };
        let list: Vec<&FeedHold> = inner.holds.values().collect();
        let bytes = match serde_json::to_vec_pretty(&list) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "feed holds could not be encoded");
                return;
            }
        };
        if let Err(e) = crate::perms::write_private(file, &bytes) {
            tracing::warn!(error = %e, "feed holds could not be saved; they last until this process ends");
        }
    }

    fn key(machine: &str, package_id: &str) -> Key {
        (machine.to_string(), package_id.to_string())
    }

    /// The hold on this feed, if any.
    pub fn get(&self, machine: &str, package_id: &str) -> Option<FeedHold> {
        let mut h = self
            .lock()
            .holds
            .get(&Self::key(machine, package_id))
            .cloned()?;
        h.clamp(chrono::Utc::now().timestamp());
        Some(h)
    }

    /// Every hold (for reports).
    pub fn all(&self) -> Vec<FeedHold> {
        self.lock().holds.values().cloned().collect()
    }

    /// The hold that keeps a request with `credential` from going out at
    /// `now`, if any. A hold made for a different key is lifted here: the
    /// key it refused is no longer the one in use.
    pub fn blocking(
        &self,
        machine: &str,
        package_id: &str,
        credential: &str,
        now: i64,
    ) -> Option<FeedHold> {
        let mut inner = self.lock();
        let key = Self::key(machine, package_id);
        let clamped = inner.holds.get_mut(&key)?.clamp(now);
        if clamped {
            Self::save(&inner);
        }
        let hold = inner.holds.get(&key)?.clone();
        if hold.credential != credential {
            inner.holds.remove(&key);
            Self::save(&inner);
            tracing::info!(safe = %machine, package = %package_id, "a different access key is in use; feed requests start again");
            return None;
        }
        (now < hold.next_try_unix).then_some(hold)
    }

    /// Record a refusal at `now` and hold the feed. A refusal for the same
    /// reason and key as the current hold doubles the wait; anything else
    /// starts over at the first wait.
    pub fn refused(
        &self,
        machine: &str,
        package_id: &str,
        reason: HoldReason,
        credential: &str,
        now: i64,
        refused: Option<(String, Option<String>)>,
    ) -> FeedHold {
        let mut inner = self.lock();
        let key = Self::key(machine, package_id);
        let (refusals, since_unix) = match inner.holds.get(&key) {
            Some(h) if h.reason == reason && h.credential == credential => {
                (h.refusals.saturating_add(1).max(1), h.since_unix)
            }
            _ => (1, now),
        };
        let (refused_package, refused_since) = match refused {
            Some((p, s)) => (Some(p), s),
            None => (None, None),
        };
        let hold = FeedHold {
            safe: machine.to_string(),
            package_id: package_id.to_string(),
            reason,
            refusals,
            since_unix,
            next_try_unix: now.saturating_add(reason.wait_s(refusals)),
            credential: credential.to_string(),
            refused_since,
            refused_package,
        };
        inner.holds.insert(key, hold.clone());
        Self::save(&inner);
        tracing::warn!(
            safe = %machine,
            package = %package_id,
            reason = ?reason,
            refusals,
            wait_s = reason.wait_s(refusals),
            "feed requests held after a refusal; risk status keeps its own schedule"
        );
        hold
    }

    /// The curator answered normally: the feed is no longer held.
    pub fn answered(&self, machine: &str, package_id: &str) {
        let mut inner = self.lock();
        if inner
            .holds
            .remove(&Self::key(machine, package_id))
            .is_some()
        {
            Self::save(&inner);
            tracing::info!(safe = %machine, package = %package_id, "feed answered again; requests back on their normal schedule");
        }
    }

    /// Something changed that may restore access (billing, a reinstall): the
    /// next request may go out now. The refusal count is kept, so a feed
    /// still refused afterwards waits longer, not shorter. `true` when a hold
    /// was lifted.
    pub fn resume(&self, machine: &str, package_id: &str, now: i64) -> bool {
        let mut inner = self.lock();
        let Some(h) = inner.holds.get_mut(&Self::key(machine, package_id)) else {
            return false;
        };
        if h.next_try_unix <= now {
            return false;
        }
        h.next_try_unix = now;
        Self::save(&inner);
        tracing::info!(safe = %machine, package = %package_id, "feed requests resume: billing or the package changed");
        true
    }

    /// A payment newly collected or the package reinstalled: the next
    /// request may go out now, and a refusal after it starts over at the
    /// first wait (1 h for a 402), not where the old count left off.
    pub fn restart(&self, machine: &str, package_id: &str, now: i64) -> bool {
        let mut inner = self.lock();
        let Some(h) = inner.holds.get_mut(&Self::key(machine, package_id)) else {
            return false;
        };
        h.next_try_unix = h.next_try_unix.min(now);
        h.refusals = 0;
        Self::save(&inner);
        tracing::info!(safe = %machine, package = %package_id, "feed requests start over: a payment went through or the package was installed again");
        true
    }

    /// Forget a feed's hold (the package was removed).
    pub fn forget(&self, machine: &str, package_id: &str) {
        let mut inner = self.lock();
        if inner
            .holds
            .remove(&Self::key(machine, package_id))
            .is_some()
        {
            Self::save(&inner);
        }
    }
}

#[cfg(test)]
#[path = "hold_tests.rs"]
mod tests;
