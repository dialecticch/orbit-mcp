//! Scope-bound watchdog readiness. A config file or legacy heartbeat is not health.
use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub chain_id: u64,
    pub safe: Address,
    pub module: Address,
    pub guardian: Address,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cycle {
    pub pid: u32,
    pub process_start: Option<String>,
    pub config_digest: String,
    #[serde(default)]
    pub scope_reload_version: Option<u8>,
    #[serde(default)]
    pub local_settings_version: Option<u8>,
    /// This watchdog keeps running on its loaded configuration when watchdog.toml changes only in its connections, until restarted.
    /// Absent in files from older watchdogs.
    #[serde(default)]
    pub restart_hold_version: Option<u8>,
    /// The saved watchdog.toml revision held for restart (a connections-only change not applied live); `None` when nothing is held.
    #[serde(default)]
    pub held_revision: Option<String>,
    pub scopes: Vec<Scope>,
    pub observed_unix: i64,
    pub healthy: bool,
    pub error: Option<String>,
    /// Scopes polled successfully this cycle; a scope not listed was not verified. Absent in older files: the whole-cycle rule applies.
    #[serde(default)]
    pub healthy_scopes: Option<Vec<Scope>>,
    /// Per Safe, the deposits or withdrawals the watchdog could not check exactly right now, in plain words; counts what is open now and drops as they are measured or leave the window.
    /// Absent in older files: not reported.
    #[serde(default)]
    pub unmeasured: Option<Vec<ScopeUnmeasured>>,
    /// Per Safe, how its poll ended this cycle and why, in plain words. `error` stays the aggregate.
    /// Absent in older files: readers fall back to `error`.
    #[serde(default)]
    pub scope_status: Option<Vec<ScopeStatus>>,
    /// The Orbit release the watchdog runs. Absent in older files.
    #[serde(default)]
    pub version: Option<String>,
    /// Per Safe without a healthy check now, when that began. Carried from file to file, so a
    /// watchdog that keeps stopping and starting never resets it. Absent in older files.
    #[serde(default)]
    pub unhealthy_since: Option<Vec<UnhealthySince>>,
}
/// A Safe whose checks are not healthy, and since when (unix).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnhealthySince {
    pub scope: Scope,
    pub since: i64,
}
/// How long protection may run without one healthy check before the owner is asked to restart it.
pub const STUCK_AFTER_S: i64 = 600;
/// The same while it makes sure that no connection keeps the older logs. It then goes on by itself.
const MAKES_SURE_S: i64 = 1_200;
/// Since when each scope that isn't healthy now has been so, continuing `before`.
fn unhealthy_since(
    before: Option<&Cycle>,
    scopes: &[Scope],
    healthy: impl Fn(&Scope) -> bool,
    now: i64,
) -> Vec<UnhealthySince> {
    let earlier = |scope: &Scope| {
        before?
            .unhealthy_since
            .as_ref()?
            .iter()
            .find(|u| u.scope == *scope)
            .map(|u| u.since)
            .filter(|since| *since <= now)
    };
    scopes
        .iter()
        .filter(|s| !healthy(s))
        .map(|s| UnhealthySince {
            scope: s.clone(),
            since: earlier(s).unwrap_or(now),
        })
        .collect()
}
/// One Safe's result this cycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeStatus {
    pub scope: Scope,
    /// The poll vouches for this Safe (it is in `healthy_scopes`).
    pub ok: bool,
    /// What kind of problem, so a reader can name the right remedy.
    pub kind: ProblemKind,
    /// The watchdog's own words for it (no endpoint URL); `None` when ok.
    #[serde(default)]
    pub reason: Option<String>,
    /// The latest stretch of blocks the watchdog could not read and carried on past; kept until a later one replaces it.
    #[serde(default)]
    pub skipped: Option<SkippedGap>,
    /// Stretches skipped before `skipped` that the loss window still reaches into.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_skipped: Vec<SkippedGap>,
    /// While a skipped stretch is inside the loss window, the unix time it leaves the window and protection is confirmed again.
    #[serde(default)]
    pub confirmed_again_unix: Option<i64>,
    /// A HyperEVM Safe's Hyperliquid account as the watchdog last read it. Absent for other networks and in older files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hyperliquid: Option<crate::watchdog_hyperliquid::Status>,
}
/// What ended a Safe's poll. Unknown kinds read as `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// Polled to the head (or within the tolerated lag).
    None,
    /// The guardian cannot pay for one pause at the current gas price.
    GuardianGas,
    /// The guardian's gas could not be read (price or balance unanswered).
    GuardianGasUnchecked,
    /// A loss trip is latched and its pause waits for guardian gas.
    TripWaiting,
    /// A pause was sent or is being reconciled.
    Pausing,
    /// Still reading module events up to the head.
    CatchingUp,
    /// The network connection answers behind its own head, for too long.
    NodeLag,
    /// A read in this poll was refused with "slow down" (a rate limit, with or without a named wait). Nothing was decided.
    RateLimited,
    /// The connection does not keep logs back to the saved position.
    LogsNotKept,
    /// A stretch was skipped and is still inside the loss window.
    SkippedInWindow,
    /// The other connections don't keep the old logs, but one configured connection can't be shown not to (it failed, or is on another network), so nothing is skipped.
    SkipBlocked,
    /// A deposit or withdrawal waits to be checked for loss.
    Unmeasured,
    /// The Safe, module or guardian setup on chain does not match.
    Setup,
    #[serde(other)]
    Other,
}
/// Blocks the watchdog could not read (no configured connection keeps their logs) and carried on past; reported in health and setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedGap {
    pub from_block: u64,
    pub to_block: u64,
    /// When the first and last skipped blocks were made (unix), as far as
    /// the connection answered; `None` when it did not say.
    #[serde(default)]
    pub from_unix: Option<i64>,
    #[serde(default)]
    pub to_unix: Option<i64>,
    /// When the watchdog carried on past it (unix).
    pub skipped_unix: i64,
}
impl SkippedGap {
    /// The stretch in plain words: blocks and, when known, times (UTC).
    pub fn words(&self) -> String {
        let when = |t: Option<i64>| {
            t.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        };
        match (when(self.from_unix), when(self.to_unix)) {
            (Some(a), Some(b)) => format!(
                "blocks {} to {} (from {a} to {b})",
                self.from_block, self.to_block
            ),
            (None, Some(b)) => format!(
                "blocks {} to {} (up to {b})",
                self.from_block, self.to_block
            ),
            _ => format!("blocks {} to {}", self.from_block, self.to_block),
        }
    }
}
/// One Safe's open "could not check exactly" count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeUnmeasured {
    pub scope: Scope,
    pub count: u32,
    /// The plain-words notice for the owner.
    pub note: String,
}
/// An RPC answered `eth_getLogs` with "block range extends beyond current head block" (JSON-RPC -32602): the node serving logs is behind the one that served `eth_blockNumber`.
/// The watchdog treats it as transient lag, never as a failed cycle.
pub fn rpc_head_lag(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    // A provider's range limit is not lag, whatever code carries it (some use -32602 too); wording is checked first.
    if ["exceeds", "max block range", "range too large", "limit"]
        .iter()
        .any(|w| m.contains(w))
    {
        return false;
    }
    m.contains("-32602")
        || (m.contains("beyond") && m.contains("head"))
        || m.contains("block range extends beyond")
}

/// The wait a rate-limited provider asks for, read from its own answer: Infura's `data.rate.backoff_seconds`, or "try again in N ms|s" in the error message or an HTTP 429 body.
/// `None` when the answer is not a rate limit or names no wait. Orbit adds no number of its own.
pub fn provider_retry_hint(e: &alloy::transports::TransportError) -> Option<std::time::Duration> {
    use alloy::transports::TransportErrorKind;
    if let Some(p) = e.as_error_resp() {
        if !p.is_retry_err() {
            return None;
        }
        if let Some(Ok(data)) = p.try_data_as::<serde_json::Value>() {
            let seconds = &data["rate"]["backoff_seconds"];
            if let Some(s) = seconds.as_u64() {
                return Some(std::time::Duration::from_secs(s));
            }
            if let Some(s) = seconds.as_f64().filter(|s| s.is_finite() && *s >= 0.0) {
                return Some(std::time::Duration::from_secs_f64(s.ceil()));
            }
        }
        return retry_after_words(&p.message);
    }
    match e.as_transport_err() {
        Some(TransportErrorKind::HttpError(h)) if h.is_rate_limit_err() => {
            retry_after_words(&h.body)
        }
        _ => None,
    }
}

/// Whether a provider answered "slow down" (a rate limit), with or without a named wait: JSON-RPC -32005 / 429, the other codes alloy's retry layer reads, or HTTP 429.
/// A rate limit says nothing about which blocks a connection keeps, so it is never read as a refusal.
pub fn rate_limited(e: &alloy::transports::TransportError) -> bool {
    use alloy::transports::TransportErrorKind;
    if let Some(p) = e.as_error_resp() {
        return p.is_retry_err();
    }
    matches!(
        e.as_transport_err(),
        Some(TransportErrorKind::HttpError(h)) if h.is_rate_limit_err()
    )
}

/// A read that did not answer in time (the HTTP client's own timeout), as opposed to one the network answered with an error.
pub fn timed_out(e: &alloy::transports::TransportError) -> bool {
    use alloy::transports::TransportErrorKind;
    let Some(TransportErrorKind::Custom(inner)) = e.as_transport_err() else {
        return false;
    };
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(inner.as_ref());
    while let Some(err) = source {
        // alloy's HTTP transport is reqwest 0.13; 0.12 is checked too.
        if err
            .downcast_ref::<reqwest_013::Error>()
            .is_some_and(reqwest_013::Error::is_timeout)
            || err
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
        {
            return true;
        }
        source = err.source();
    }
    false
}

/// The transport error behind `e`, directly or anywhere in a contract call's cause chain.
pub fn transport_error_in<'a>(
    e: &'a (dyn std::error::Error + 'static),
) -> Option<&'a alloy::transports::TransportError> {
    let mut source: Option<&'a (dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = source {
        if let Some(t) = err.downcast_ref::<alloy::transports::TransportError>() {
            return Some(t);
        }
        if let Some(alloy::contract::Error::TransportError(t)) =
            err.downcast_ref::<alloy::contract::Error>()
        {
            return Some(t);
        }
        source = err.source();
    }
    None
}

/// A read the network was too busy to answer: a rate limit or a timeout. Decided on structure, never on the error's words.
pub fn busy(e: &alloy::transports::TransportError) -> bool {
    rate_limited(e) || provider_retry_hint(e).is_some() || timed_out(e)
}

/// Whether a logs call was answered with a pruned-history refusal: the JSON-RPC -32602 "invalid block range" answer.
/// It counts inside an HTTP 4xx answer too, except "too many requests".
/// Any other error, no answer, and a rate limit say nothing about the history the connection keeps.
pub fn logs_refused(e: &alloy::transports::TransportError) -> bool {
    let within = crate::chain::block_tags::in_http_error(e);
    within
        .as_ref()
        .or_else(|| e.as_error_resp())
        .is_some_and(|p| p.code == -32602 && !p.is_retry_err())
}

/// "try again in 4ms" / "try again in 1s" (as alloy parses it).
fn retry_after_words(message: &str) -> Option<std::time::Duration> {
    let after = message.split_once("try again in ")?.1.trim_start();
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let (value, rest) = after.split_at(digits);
    let value: u64 = value.parse().ok()?;
    let unit: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    match unit.as_str() {
        "ms" => Some(std::time::Duration::from_millis(value)),
        "s" => Some(std::time::Duration::from_secs(value)),
        _ => None,
    }
}

/// Most `eth_getLogs` calls one scan makes: the same bound as the history read, shared rather than restated.
pub const MAX_LOG_CALLS: usize = 500;
/// Smallest `eth_getLogs` range a halving scan shrinks to; the indexer's floor.
pub const LOG_CHUNK_FLOOR: u64 = 10;
/// Widest `eth_getLogs` range one read asks for. A long backlog is read in
/// windows of at most this many blocks, never in one ask for all of it: public
/// endpoints refuse wide ranges, and a refused ask moves nothing.
pub const LOG_WINDOW_MAX: u64 = 2_000;

/// The first range a poll asks for. One step wider than the range the
/// connection last answered, so a limit that was lifted is found again, and
/// never wider than [`LOG_WINDOW_MAX`] or the blocks left to read.
pub fn scan_window(learned: Option<u64>, behind: u64) -> u64 {
    learned
        .map_or(LOG_WINDOW_MAX, |s| s.saturating_mul(2))
        .clamp(LOG_CHUNK_FLOOR, LOG_WINDOW_MAX)
        .min(behind)
}

pub fn directory(state: &Path) -> PathBuf {
    state.join("watchdog-runtime")
}
pub fn digest(config: &[u8]) -> String {
    format!("{:x}", alloy::primitives::keccak256(config))
}
pub fn record(
    state: &Path,
    config_digest: &str,
    scopes: Vec<Scope>,
    error: Option<String>,
) -> std::io::Result<()> {
    record_scoped(state, config_digest, scopes, error, None)
}
/// `healthy_scopes`: `Some(list)` records the per-scope result; `error` then
/// stays the aggregate (any problem anywhere) for the heartbeat and
/// `health_check`, while readiness of one scope no longer depends on another.
pub fn record_scoped(
    state: &Path,
    config_digest: &str,
    scopes: Vec<Scope>,
    error: Option<String>,
    healthy_scopes: Option<Vec<Scope>>,
) -> std::io::Result<()> {
    record_cycle(state, config_digest, scopes, error, healthy_scopes, None)
}
/// [`record_cycle`] plus each Safe's own result.
pub fn record_cycle_status(
    state: &Path,
    config_digest: &str,
    scopes: Vec<Scope>,
    error: Option<String>,
    healthy_scopes: Vec<Scope>,
    unmeasured: Vec<ScopeUnmeasured>,
    status: Vec<ScopeStatus>,
) -> std::io::Result<()> {
    record_cycle_status_held(
        state,
        config_digest,
        scopes,
        error,
        healthy_scopes,
        unmeasured,
        status,
        None,
    )
}
/// [`record_cycle_status`] plus the revision held for restart.
#[allow(clippy::too_many_arguments)]
pub fn record_cycle_status_held(
    state: &Path,
    config_digest: &str,
    scopes: Vec<Scope>,
    error: Option<String>,
    healthy_scopes: Vec<Scope>,
    unmeasured: Vec<ScopeUnmeasured>,
    status: Vec<ScopeStatus>,
    held_revision: Option<String>,
) -> std::io::Result<()> {
    write_cycle(
        state,
        config_digest,
        scopes,
        error,
        Some(healthy_scopes),
        Some(unmeasured),
        Some(status),
        held_revision,
    )
}
/// [`record_scoped`] plus each Safe's open unmeasured count.
pub fn record_cycle(
    state: &Path,
    config_digest: &str,
    scopes: Vec<Scope>,
    error: Option<String>,
    healthy_scopes: Option<Vec<Scope>>,
    unmeasured: Option<Vec<ScopeUnmeasured>>,
) -> std::io::Result<()> {
    write_cycle(
        state,
        config_digest,
        scopes,
        error,
        healthy_scopes,
        unmeasured,
        None,
        None,
    )
}
#[allow(clippy::too_many_arguments)]
fn write_cycle(
    state: &Path,
    config_digest: &str,
    scopes: Vec<Scope>,
    error: Option<String>,
    healthy_scopes: Option<Vec<Scope>>,
    unmeasured: Option<Vec<ScopeUnmeasured>>,
    scope_status: Option<Vec<ScopeStatus>>,
    held_revision: Option<String>,
) -> std::io::Result<()> {
    let stamp = crate::single_instance::ProcessStamp::for_this_process();
    let now = chrono::Utc::now().timestamp();
    let unhealthy = unhealthy_since(
        load(state).as_ref(),
        &scopes,
        |s| match &healthy_scopes {
            Some(list) => list.contains(s),
            None => error.is_none(),
        },
        now,
    );
    let cycle = Cycle {
        unhealthy_since: Some(unhealthy),
        version: Some(crate::update_policy::RUNNING_VERSION.into()),
        pid: stamp.pid,
        process_start: stamp.start,
        config_digest: config_digest.into(),
        scope_reload_version: Some(1),
        local_settings_version: Some(1),
        restart_hold_version: Some(1),
        held_revision,
        scopes,
        observed_unix: now,
        healthy: error.is_none(),
        error: error.map(|e| crate::redact::url(&e)),
        healthy_scopes,
        unmeasured: unmeasured.map(|list| {
            list.into_iter()
                .map(|u| ScopeUnmeasured {
                    note: crate::redact::url(&u.note),
                    ..u
                })
                .collect()
        }),
        scope_status: scope_status.map(|list| {
            list.into_iter()
                .map(|s| ScopeStatus {
                    reason: s.reason.map(|r| crate::redact::no_urls(&r)),
                    ..s
                })
                .collect()
        }),
    };
    crate::perms::write_private(
        &directory(state).join("cycle.json"),
        &serde_json::to_vec(&cycle)?,
    )?;
    // A read-only build restarts nothing, so no restart waits for its report.
    #[cfg(feature = "write")]
    crate::watchdog_restart::progress::reported(
        state,
        &crate::single_instance::ProcessStamp {
            pid: cycle.pid,
            start: cycle.process_start,
        },
        &cycle.config_digest,
    );
    Ok(())
}
pub fn load(state: &Path) -> Option<Cycle> {
    serde_json::from_slice(&std::fs::read(directory(state).join("cycle.json")).ok()?).ok()
}
impl Cycle {
    /// Plain words when the running watchdog is an older Orbit release than this one (it keeps running across an update); a record with no version counts as older. `None` when it isn't running or is not older.
    pub fn older_version_note(&self) -> Option<String> {
        use crate::update_policy::ReleaseVersion;
        if !self.live() {
            return None;
        }
        let this = ReleaseVersion::running();
        let older = match self.version.as_deref() {
            None => true,
            Some(v) => ReleaseVersion::parse(v).is_some_and(|v| v < this),
        };
        older.then(|| {
            format!(
                "The running watchdog is from an older Orbit version{} than this one ({}). It keeps protecting your Safe; restart it with restart_watchdog so it runs the new version.",
                self.version
                    .as_deref()
                    .map(|v| format!(" ({v})"))
                    .unwrap_or_default(),
                crate::update_policy::RUNNING_VERSION
            )
        })
    }
    /// This Safe's own result this cycle, when the watchdog reports one.
    pub fn status_for(&self, scope: &Scope) -> Option<&ScopeStatus> {
        self.scope_status
            .as_ref()?
            .iter()
            .find(|s| s.scope == *scope)
    }
    /// Each HyperEVM Safe's Hyperliquid account as the watchdog last read it,
    /// for health_check: the Safe, then the watchdog's own status for it.
    pub fn hyperliquid_report(&self) -> Vec<serde_json::Value> {
        self.scope_status
            .iter()
            .flatten()
            .filter_map(|s| {
                let hl = s.hyperliquid.as_ref()?;
                let mut v = serde_json::json!({"chain_id": s.scope.chain_id, "safe": s.scope.safe});
                if let (Some(out), Ok(serde_json::Value::Object(fields))) =
                    (v.as_object_mut(), serde_json::to_value(hl))
                {
                    out.extend(fields);
                }
                Some(v)
            })
            .collect()
    }
    /// This Safe's open unmeasured count, when the watchdog reports one.
    pub fn unmeasured_for(&self, scope: &Scope) -> Option<&ScopeUnmeasured> {
        self.unmeasured.as_ref()?.iter().find(|u| u.scope == *scope)
    }
    /// The process this record names has ended: only a record that carries its process start can
    /// say so. One without (an older watchdog's, or a start the system wouldn't give) is unknown,
    /// never "stopped".
    pub fn stopped(&self) -> bool {
        self.process_start.is_some() && !self.live()
    }
    /// It runs and covers `scope`, but has had no healthy check of it for [`STUCK_AFTER_S`]. Not
    /// while it sends or prepares a pause, and not while it waits by design and says until when.
    pub fn stuck(&self, scope: &Scope, now: i64) -> bool {
        use ProblemKind as K;
        let busy = self.status_for(scope).is_some_and(|s| {
            !s.ok
                && matches!(
                    s.kind,
                    K::TripWaiting | K::Pausing | K::SkippedInWindow | K::Unmeasured
                )
        });
        let since = match &self.unhealthy_since {
            // Healthy when it last wrote: a watchdog that stopped writing is as old as that.
            Some(list) => list
                .iter()
                .find(|u| u.scope == *scope)
                .map_or(self.observed_unix, |u| u.since),
            None => return false,
        };
        let makes_sure = self
            .status_for(scope)
            .is_some_and(|s| !s.ok && s.kind == K::LogsNotKept);
        let after = if makes_sure {
            MAKES_SURE_S
        } else {
            STUCK_AFTER_S
        };
        !busy && self.watching(scope) && now - since >= after
    }
    /// A live watchdog whose cycle covers `scope`: protection is still watching that Safe.
    pub fn watching(&self, scope: &Scope) -> bool {
        self.live() && self.scopes.contains(scope)
    }
    pub fn live(&self) -> bool {
        // A completion claim requires process identity, unlike legacy liveness.
        self.process_start.is_some()
            && crate::single_instance::ProcessStamp {
                pid: self.pid,
                start: self.process_start.clone(),
            }
            .is_verified_live()
    }
    pub fn matches(&self, expected: &Scope, now: i64) -> bool {
        // Per-scope files: the scope must be on the positive list (a process-level failure records an empty list). Old files: whole-cycle rule.
        let scope_ok = match &self.healthy_scopes {
            Some(list) => list.contains(expected),
            None => self.healthy && self.error.is_none(),
        };
        scope_ok
            && !self.scopes.is_empty()
            && now >= self.observed_unix
            && now - self.observed_unix <= CYCLE_FRESH_S
            && self.scopes.contains(expected)
            && self.live()
    }
}
/// How old a watchdog cycle may be and still confirm protection (seconds):
/// the rule that decides "its last check is old". The watchdog also uses it
/// for how recently it must have read to the head before a "slow down"
/// answer is tolerated like lag.
pub const CYCLE_FRESH_S: i64 = 60;
/// A kernel lock is held for the entire process/launch lifetime. Separate
/// acquisitions in the same process are also exclusive; files are never
/// deleted underneath waiters. Exiting releases ownership automatically.
pub struct RuntimeLock(#[allow(dead_code)] crate::file_lock::ExclusiveFileLock);
impl RuntimeLock {
    pub fn acquire(state: &Path) -> Result<Self, String> {
        Self::at(&directory(state).join("runtime.lock"))
    }
    /// For starting a new watchdog: the runtime lock, or plain words when a running watchdog holds it.
    /// Every watchdog takes this lock before its first heartbeat and keeps it for its life, so a free lock means none is running; a stale heartbeat or `cycle.json` never blocks the start.
    pub fn claim_for_start(state: &Path) -> Result<Self, String> {
        Self::try_at(&directory(state).join("runtime.lock"))?
            .ok_or_else(|| ALREADY_RUNNING.to_owned())
    }
    fn at(path: &Path) -> Result<Self, String> {
        Self::try_at(path)?.ok_or_else(|| "Watchdog runtime or startup is already owned, or ownership cannot be verified. No duplicate is allowed.".into())
    }
    /// `Ok(None)` when another holder has the lock.
    fn try_at(path: &Path) -> Result<Option<Self>, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::create_dir_all(path.parent().ok_or("Invalid watchdog lock path")?)
                .map_err(|e| e.to_string())?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(|e| e.to_string())?;
            match crate::file_lock::ExclusiveFileLock::try_lock(file) {
                Ok(lock) => Ok(lock.map(Self)),
                Err(_) => Err("Watchdog runtime or startup is already owned, or ownership cannot be verified. No duplicate is allowed.".into()),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Err("This host has no supported watchdog process lock".into())
        }
    }
}
/// The only environment a spawned watchdog gets: an allowlist of the runtime basics (program, home, temp, config and share folders; locale, time zone, logging; proxy and certificate settings) plus what the guardian's signer needs (`passphrase_env`, Orbit's guardian passphrase variable, Google credential settings for Cloud KMS).
/// Every other variable, including operator and curator keystore passphrases, stays behind.
pub fn watchdog_env(
    guardian: &crate::settings::SignerConfig,
    parent: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    use crate::settings::SignerConfig;
    const RUNTIME: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
        "XDG_CONFIG_HOME",
        "ORBIT_SHARE_DIR",
        "RUST_LOG",
        "RUST_BACKTRACE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
    ];
    const GCP: &[&str] = &[
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_PROJECT",
        "CLOUDSDK_CONFIG",
        "GCE_METADATA_HOST",
        "GCE_METADATA_IP",
    ];
    let mut keep: Vec<&str> = RUNTIME.to_vec();
    match guardian {
        SignerConfig::Keystore(k) => {
            keep.push("ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE");
            if let Some(env) = k.passphrase_env.as_deref() {
                keep.push(env);
            }
        }
        SignerConfig::Gcp(_) => keep.extend_from_slice(GCP),
        // A raw key is refused by the watchdog; nothing to pass.
        SignerConfig::PrivateKey(_) | SignerConfig::Unsigned => {}
    }
    parent
        .into_iter()
        .filter(|(name, _)| name.to_str().is_some_and(|n| keep.contains(&n)))
        .collect()
}

/// Start a watchdog process in its own session, so it survives the MCP's process group or session ending. Its stdin is empty, both outputs go to `log`, and its environment is exactly `env` (see [`watchdog_env`]).
/// Stopping it is the cooperative stop request matched by pid and process identity, never a process-group kill; one per state directory is the runtime lock's job.
#[cfg(unix)]
pub fn spawn_in_own_session(
    mut command: std::process::Command,
    env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    log: std::fs::File,
) -> std::io::Result<Spawned> {
    use std::os::unix::process::CommandExt;
    let out = log.try_clone()?;
    command
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(log);
    // SAFETY: runs in the child between fork and exec; setsid(2) is
    // async-signal-safe and touches no memory shared with the parent.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn()?;
    let pid = child.id();
    let exit = std::sync::Arc::new(std::sync::OnceLock::new());
    let seen = exit.clone();
    std::thread::spawn(move || {
        if let Ok(status) = child.wait() {
            let _ = seen.set(status);
        }
    });
    Ok(Spawned { pid, exit })
}

/// A watchdog started by [`spawn_in_own_session`]: its pid, and its exit once the reaper thread has
/// seen it. The reaper owns the child, so this is the only way to learn that it already stopped.
pub struct Spawned {
    pub pid: u32,
    exit: std::sync::Arc<std::sync::OnceLock<std::process::ExitStatus>>,
}

impl Spawned {
    /// How the process ended, if it already has; never waits.
    pub fn exited(&self) -> Option<std::process::ExitStatus> {
        self.exit.get().copied()
    }
}

/// The refusal when a running watchdog holds the runtime lock.
pub const ALREADY_RUNNING: &str = "A watchdog is already running on this computer, so Orbit didn't start a second one. Check this Safe's protection status; if it stays off, restart the watchdog (restart_watchdog works from chat).";
pub struct StartupLock(#[allow(dead_code)] RuntimeLock);
impl StartupLock {
    pub fn acquire(state: &Path) -> Result<Self, String> {
        RuntimeLock::at(&directory(state).join("startup.lock")).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time without a healthy check is kept across watchdog starts and ends with a healthy one.
    #[test]
    fn a_restarting_watchdog_never_resets_how_long_it_has_been_unhealthy() {
        let dir = tempfile::tempdir().unwrap();
        let scope = |n: u8| Scope {
            chain_id: 8453,
            safe: Address::repeat_byte(n),
            module: Address::repeat_byte(9),
            guardian: Address::repeat_byte(8),
        };
        let (good, bad) = (scope(1), scope(2));
        let both = vec![good.clone(), bad.clone()];
        let write = |healthy: Vec<Scope>, error: Option<&str>| {
            record_scoped(
                dir.path(),
                "d",
                both.clone(),
                error.map(str::to_owned),
                Some(healthy),
            )
            .unwrap();
            load(dir.path()).unwrap()
        };
        let first = write(vec![good.clone()], Some("no"));
        let now = first.observed_unix;
        assert!(!first.stuck(&bad, now + STUCK_AFTER_S - 1));
        assert!(first.stuck(&bad, now + STUCK_AFTER_S));

        // Long ago; then the process starts again, over and over.
        let mut aged = first.clone();
        aged.unhealthy_since.as_mut().unwrap()[0].since = now - 5_000;
        aged.process_start = Some("an earlier process".into());
        let path = directory(dir.path()).join("cycle.json");
        std::fs::write(&path, serde_json::to_vec(&aged).unwrap()).unwrap();
        record(dir.path(), "d", both.clone(), Some("Starting".into())).unwrap();
        let again = write(vec![good.clone()], Some("no"));
        assert!(again.stuck(&bad, again.observed_unix));
        assert!(
            !again.stuck(&good, again.observed_unix),
            "each Safe on its own"
        );

        // While a pause is sent nobody is asked to restart it.
        let mut pausing = again.clone();
        pausing.scope_status = Some(vec![ScopeStatus {
            scope: bad.clone(),
            ok: false,
            kind: ProblemKind::Pausing,
            reason: None,
            skipped: None,
            earlier_skipped: vec![],
            confirmed_again_unix: None,
            hyperliquid: None,
        }]);
        assert!(!pausing.stuck(&bad, pausing.observed_unix));

        // One healthy check ends it; a watchdog that then stops writing is stuck in its turn.
        let healthy = write(both.clone(), None);
        assert!(!healthy.stuck(&bad, healthy.observed_unix));
        assert!(healthy.stuck(&bad, healthy.observed_unix + STUCK_AFTER_S));
        // An older watchdog says nothing about it.
        let mut older = again;
        older.unhealthy_since = None;
        assert!(!older.stuck(&bad, older.observed_unix + 5_000));
    }

    /// The spawned watchdog's environment is an allowlist: the guardian's passphrase variable and the runtime basics, nothing else of the parent's.
    #[cfg(unix)]
    #[test]
    fn the_spawned_watchdog_gets_only_the_guardians_secret() {
        let guardian: crate::settings::SignerConfig = serde_json::from_value(serde_json::json!({
            "type": "keystore",
            "path": "/nowhere/guardian.json",
            "passphrase_env": "PS_U_GUARDIAN_PASS",
        }))
        .unwrap();
        let parent = [
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/home/test"),
            ("ORBIT_KEYSTORE_PASSPHRASE", "operator-secret"),
            ("ORBIT_CURATOR_KEYSTORE_PASSPHRASE", "curator-secret"),
            ("ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE", "guardian-default"),
            ("PS_U_GUARDIAN_PASS", "guardian-secret"),
            ("OPERATOR_PASS_ENV", "custom-operator-secret"),
            ("AWS_SECRET_ACCESS_KEY", "unrelated-secret"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        let env = watchdog_env(&guardian, parent);
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("env.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let spawned =
            spawn_in_own_session(std::process::Command::new("/usr/bin/env"), env, log).unwrap();
        let started = std::time::Instant::now();
        while spawned.exited().is_none() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let seen = std::fs::read_to_string(&log_path).unwrap();
        assert!(
            seen.contains("PS_U_GUARDIAN_PASS=guardian-secret"),
            "{seen}"
        );
        assert!(
            seen.contains("ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE="),
            "{seen}"
        );
        assert!(seen.contains("PATH=/usr/bin:/bin"), "{seen}");
        for secret in [
            "operator-secret",
            "curator-secret",
            "custom-operator-secret",
            "unrelated-secret",
        ] {
            assert!(!seen.contains(secret), "{secret} leaked: {seen}");
        }
        assert!(!seen.contains("ORBIT_KEYSTORE_PASSPHRASE="), "{seen}");
        assert!(
            !seen.contains("ORBIT_CURATOR_KEYSTORE_PASSPHRASE"),
            "{seen}"
        );
    }

    /// A running watchdog from an older Orbit, or one whose record has no version, is said plainly with the fix; this version's own is not.
    #[test]
    fn an_older_running_watchdog_is_said_with_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "d", vec![], None).unwrap();
        let mut cycle = load(dir.path()).unwrap();
        assert_eq!(
            cycle.version.as_deref(),
            Some(crate::update_policy::RUNNING_VERSION)
        );
        assert_eq!(cycle.older_version_note(), None, "this version's own");
        cycle.version = Some("0.1.3".into());
        let note = cycle.older_version_note().expect("older");
        assert!(note.contains("older Orbit version (0.1.3)"), "{note}");
        assert!(note.contains("restart_watchdog"), "{note}");
        cycle.version = None;
        assert!(cycle.older_version_note().is_some(), "no version: older");
        cycle.version = Some("99.0.0".into());
        assert_eq!(cycle.older_version_note(), None, "not older");
        cycle.version = Some("0.1.3".into());
        cycle.pid = 4_000_000;
        assert_eq!(
            cycle.older_version_note(),
            None,
            "not running: nothing to restart"
        );
    }

    fn scope(n: u8) -> Scope {
        Scope {
            chain_id: 8453 + u64::from(n),
            safe: Address::from([n; 20]),
            module: Address::from([n + 1; 20]),
            guardian: Address::from([9; 20]),
        }
    }
    #[test]
    fn one_scopes_problem_does_not_unready_another_but_health_stays_red() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (scope(1), scope(3), scope(5));
        // A polled fine; B hit a guardian gas shortfall; C was never polled.
        record_scoped(
            dir.path(),
            "fixture",
            vec![a.clone(), b.clone(), c.clone()],
            Some("hyperevm: Guardian native gas reserve is insufficient".into()),
            Some(vec![a.clone()]),
        )
        .unwrap();
        let cycle = load(dir.path()).unwrap();
        let now = chrono::Utc::now().timestamp();
        assert!(cycle.matches(&a, now));
        assert!(!cycle.matches(&b, now), "failed scope");
        assert!(
            !cycle.matches(&c, now),
            "unpolled scope is never assumed healthy"
        );
        assert!(
            !cycle.healthy && cycle.error.is_some(),
            "overall stays not green"
        );
        // A process-level failure vouches for nothing.
        record_scoped(
            dir.path(),
            "fixture",
            vec![a.clone()],
            Some("config".into()),
            Some(vec![]),
        )
        .unwrap();
        assert!(!load(dir.path()).unwrap().matches(&a, now));
        // A listed scope that is not one of the cycle's scopes does not match.
        let stray = Cycle {
            scopes: vec![b.clone()],
            healthy_scopes: Some(vec![a.clone()]),
            ..cycle
        };
        assert!(!stray.matches(&a, now));
    }
    #[test]
    fn old_and_new_cycle_files_read_both_ways() {
        let dir = tempfile::tempdir().unwrap();
        let a = scope(1);
        record(dir.path(), "fixture", vec![a.clone()], None).unwrap();
        let now = chrono::Utc::now().timestamp();
        // File with no healthy_scopes key at all.
        let mut value: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory(dir.path()).join("cycle.json")).unwrap(),
        )
        .unwrap();
        value.as_object_mut().unwrap().remove("healthy_scopes");
        let old: Cycle = serde_json::from_value(value.clone()).unwrap();
        assert!(old.healthy_scopes.is_none());
        assert!(old.matches(&a, now), "old healthy file keeps today's rule");
        let old_bad = Cycle {
            healthy: false,
            error: Some("x".into()),
            ..old
        };
        assert!(
            !old_bad.matches(&a, now),
            "old unhealthy file keeps today's rule"
        );
        // A struct copy without deny_unknown_fields must still deserialize the new file, aggregate intact.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Rc1Cycle {
            pid: u32,
            process_start: Option<String>,
            config_digest: String,
            #[serde(default)]
            scope_reload_version: Option<u8>,
            #[serde(default)]
            local_settings_version: Option<u8>,
            scopes: Vec<Scope>,
            observed_unix: i64,
            healthy: bool,
            error: Option<String>,
        }
        record_scoped(
            dir.path(),
            "fixture",
            vec![a.clone()],
            Some("x".into()),
            Some(vec![a.clone()]),
        )
        .unwrap();
        let new_file = std::fs::read(directory(dir.path()).join("cycle.json")).unwrap();
        assert!(String::from_utf8_lossy(&new_file).contains("healthy_scopes"));
        let seen: Rc1Cycle = serde_json::from_slice(&new_file).unwrap();
        assert!(
            !seen.healthy && seen.error.is_some(),
            "rc.1 reads the stricter aggregate"
        );
    }
    /// The watchdog records, per Safe, how many deposits or withdrawals it could not check exactly right now. An older file has no such field (`None`: not reported, never "zero"), and an older reader still reads the new file.
    #[test]
    fn the_unmeasured_count_is_recorded_and_old_files_still_read() {
        let dir = tempfile::tempdir().unwrap();
        let a = scope(1);
        let entry = ScopeUnmeasured {
            scope: a.clone(),
            count: 2,
            note: "2 deposit or withdrawal action(s) are waiting to be checked again".into(),
        };
        record_cycle(
            dir.path(),
            "fixture",
            vec![a.clone()],
            None,
            Some(vec![a.clone()]),
            Some(vec![entry.clone()]),
        )
        .unwrap();
        let cycle = load(dir.path()).unwrap();
        assert_eq!(cycle.unmeasured, Some(vec![entry]));
        assert_eq!(cycle.unmeasured_for(&a).map(|u| u.count), Some(2));
        assert!(cycle.unmeasured_for(&scope(3)).is_none());
        // An older Cycle (healthy_scopes, no unmeasured) reads the new file.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Rc3Cycle {
            pid: u32,
            process_start: Option<String>,
            config_digest: String,
            scopes: Vec<Scope>,
            observed_unix: i64,
            healthy: bool,
            error: Option<String>,
            #[serde(default)]
            healthy_scopes: Option<Vec<Scope>>,
        }
        let bytes = std::fs::read(directory(dir.path()).join("cycle.json")).unwrap();
        let old: Rc3Cycle = serde_json::from_slice(&bytes).unwrap();
        assert!(old.healthy);
        // And an older file (no field) reads as not reported.
        record_scoped(
            dir.path(),
            "fixture",
            vec![a.clone()],
            None,
            Some(vec![a.clone()]),
        )
        .unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory(dir.path()).join("cycle.json")).unwrap(),
        )
        .unwrap();
        value.as_object_mut().unwrap().remove("unmeasured");
        let rc3: Cycle = serde_json::from_value(value).unwrap();
        assert!(rc3.unmeasured.is_none());
        assert!(rc3.unmeasured_for(&a).is_none());
    }
    #[test]
    fn a_providers_own_retry_hint_is_read_and_nothing_else_is() {
        use alloy::rpc::json_rpc::{ErrorPayload, RpcError};
        use alloy::transports::{HttpError, TransportErrorKind};
        let resp = |code: i64, message: &str, data: Option<&str>| {
            RpcError::<TransportErrorKind>::ErrorResp(ErrorPayload {
                code,
                message: message.to_owned().into(),
                data: data.map(|d| serde_json::value::RawValue::from_string(d.into()).unwrap()),
            })
        };
        let ms = std::time::Duration::from_millis;
        assert_eq!(
            provider_retry_hint(&resp(429, "rate limited, try again in 250ms", None)),
            Some(ms(250))
        );
        assert_eq!(
            provider_retry_hint(&resp(
                -32005,
                "limit",
                Some(r#"{"rate":{"backoff_seconds":2}}"#)
            )),
            Some(ms(2_000))
        );
        assert_eq!(
            provider_retry_hint(&resp(
                -32005,
                "limit",
                Some(r#"{"rate":{"backoff_seconds":0.5}}"#)
            )),
            Some(ms(1_000))
        );
        // A rate limit naming no wait, or an answer that is not a rate limit.
        assert_eq!(provider_retry_hint(&resp(429, "slow down", None)), None);
        assert_eq!(
            provider_retry_hint(&resp(-32000, "try again in 5ms", None)),
            None,
            "not a rate limit: never waited for"
        );
        let http = |status: u16, body: &str| {
            RpcError::Transport(TransportErrorKind::HttpError(HttpError {
                status,
                body: body.into(),
            }))
        };
        assert_eq!(
            provider_retry_hint(&http(429, "try again in 3s")),
            Some(ms(3_000))
        );
        assert_eq!(provider_retry_hint(&http(429, "")), None);
        assert_eq!(provider_retry_hint(&http(500, "try again in 3s")), None);
    }
    #[test]
    fn a_range_limit_is_never_head_lag() {
        assert!(!rpc_head_lag("query exceeds max block range 1000"));
        assert!(!rpc_head_lag("-32602: query exceeds max block range 1000"));
        assert!(!rpc_head_lag("eth_getLogs range too large, limit 2000"));
        assert!(!rpc_head_lag("-32602 invalid params: block range limit"));
        assert!(rpc_head_lag(
            "block range extends beyond current head block"
        ));
        assert!(rpc_head_lag(
            "-32602 block range extends beyond current head block"
        ));
    }
    #[test]
    fn setup_readiness_requires_scoped_health_and_routes_missing_to_host_agent() {
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            chain_id: 8453,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(3),
        };
        record(dir.path(), "fixture", vec![scope.clone()], None).unwrap();
        let cycle = load(dir.path()).unwrap();
        let now = chrono::Utc::now().timestamp();
        let check = |scope: Option<&Scope>, cycle: Option<&Cycle>, at| {
            crate::setup::scoped_watchdog_check(true, scope, cycle, "test-safe", at).unwrap()
        };
        assert_eq!(
            check(Some(&scope), Some(&cycle), now).status,
            crate::setup::CheckStatus::Ok
        );
        let mut wrong_safe = scope.clone();
        wrong_safe.safe = Address::ZERO;
        let mut wrong_chain = scope.clone();
        wrong_chain.chain_id = 1;
        let mut wrong_module = scope.clone();
        wrong_module.module = Address::ZERO;
        let mut wrong_guardian = scope.clone();
        wrong_guardian.guardian = Address::ZERO;
        let unhealthy = Cycle {
            healthy: false,
            ..cycle.clone()
        };
        let no_process = Cycle {
            process_start: None,
            ..cycle.clone()
        };
        // Review N1 (PR 297): no process start is never read as stopped; a named start whose
        // process is gone is.
        assert!(!no_process.stopped() && !no_process.live());
        let gone = Cycle {
            pid: 4_000_000,
            process_start: Some("not-this-process".into()),
            ..cycle.clone()
        };
        assert!(gone.stopped());
        for missing in [
            check(Some(&wrong_safe), Some(&cycle), now),
            check(Some(&wrong_chain), Some(&cycle), now),
            check(Some(&wrong_module), Some(&cycle), now),
            check(Some(&wrong_guardian), Some(&cycle), now),
            check(Some(&scope), Some(&cycle), now + 61),
            check(Some(&scope), Some(&unhealthy), now),
            check(Some(&scope), Some(&no_process), now),
            check(Some(&scope), None, now),
            check(None, Some(&cycle), now),
        ] {
            assert_eq!(missing.status, crate::setup::CheckStatus::Missing);
            let report = crate::setup::assemble("test-safe", "base", vec![missing]);
            assert!(!report.ready);
            let fix = report.checks[0].fix.as_ref().unwrap();
            assert!(!crate::setup::is_third_party(fix.owner));
            assert_eq!(serde_json::to_value(fix).unwrap()["owner"], "host_agent");
            assert_eq!(fix.params["tool"], "prepare_watchdog");
            assert_eq!(fix.params["arguments"]["safe"], "test-safe");
            assert!(crate::setup::instruction_line(fix).starts_with("Host agent:"));
            assert!(crate::setup::third_party_blockers(&report.checks).is_empty());
        }
    }
    /// verify_setup's watchdog check says why a Safe is not ready, from the watchdog's own per-Safe result, with a matching fix; prepare_watchdog is only for a watchdog that is stopped, missing or not watching this Safe.
    #[test]
    fn the_watchdog_check_names_its_reason_and_a_matching_fix() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (scope(1), scope(3));
        let now = chrono::Utc::now().timestamp();
        let gap = SkippedGap {
            from_block: 3001,
            to_block: 6999,
            from_unix: None,
            to_unix: Some(1_700_000_000),
            skipped_unix: 1_700_000_100,
        };
        let status = |kind: ProblemKind, reason: &str| ScopeStatus {
            scope: a.clone(),
            ok: false,
            kind,
            reason: Some(reason.into()),
            skipped: None,
            earlier_skipped: vec![],
            confirmed_again_unix: None,
            hyperliquid: None,
        };
        let check_with = |s: ScopeStatus| {
            let _lock = RuntimeLock::acquire(dir.path()).unwrap();
            record_cycle_status(
                dir.path(),
                "fixture",
                vec![a.clone(), b.clone()],
                Some("aggregate".into()),
                vec![b.clone()],
                vec![],
                vec![s],
            )
            .unwrap();
            let cycle = load(dir.path()).unwrap();
            // Checked at the moment the cycle was written, so the age is 0 whatever second the wall clock is in.
            let at = cycle.observed_unix;
            crate::setup::scoped_watchdog_check(true, Some(&a), Some(&cycle), "safe-a", at).unwrap()
        };
        let missing = |c: &crate::setup::Check| {
            assert_eq!(c.status, crate::setup::CheckStatus::Missing, "{}", c.detail);
            serde_json::to_value(c.fix.as_ref().unwrap()).unwrap()
        };
        // The canary case: a live, fresh watchdog whose guardian is short.
        let c = check_with(status(
            ProblemKind::GuardianGas,
            "Guardian native gas reserve is insufficient: it cannot pay for one pause at the current gas price (balance 75 wei, one pause 82 wei at 1 wei)",
        ));
        let fix = missing(&c);
        assert!(c.detail.contains("is running"), "{}", c.detail);
        assert!(c.detail.contains("balance 75 wei"), "{}", c.detail);
        assert_eq!(fix["owner"], "safe_owner", "{fix}");
        assert_eq!(fix["params"]["tool"], "get_protection_plan", "{fix}");
        assert_ne!(fix["params"]["tool"], "prepare_watchdog");
        // While it makes sure, and while a skipped stretch is in the window.
        let c = check_with(status(
            ProblemKind::LogsNotKept,
            "This network's connection doesn't keep logs back to block 3001: the oldest it serves is block 7000.",
        ));
        let fix = missing(&c);
        assert!(c.detail.contains("block 3001"), "{}", c.detail);
        assert_eq!(fix["params"]["tool"], "record_rpc_profile", "{fix}");
        let c = check_with(ScopeStatus {
            skipped: Some(gap.clone()),
            earlier_skipped: vec![],
            confirmed_again_unix: Some(now + 3600),
            hyperliquid: None,
            ..status(
                ProblemKind::SkippedInWindow,
                "The watchdog could not read blocks 3001 to 6999.",
            )
        });
        let fix = missing(&c);
        assert!(c.detail.contains("blocks 3001 to 6999"), "{}", c.detail);
        assert_eq!(fix["params"]["confirmed_again_unix"], now + 3600, "{fix}");
        assert!(
            fix["action"].as_str().unwrap().starts_with("Nothing to do"),
            "{fix}"
        );
        // A connection problem is not a restart.
        let c = check_with(status(
            ProblemKind::GuardianGasUnchecked,
            "the gas price read failed",
        ));
        assert_eq!(missing(&c)["params"]["tool"], "get_watchdog_settings");
        // A ready Safe with a stretch on record still says it plainly.
        let c = check_with(ScopeStatus {
            scope: b.clone(),
            ok: true,
            kind: ProblemKind::None,
            reason: None,
            skipped: Some(gap.clone()),
            earlier_skipped: vec![],
            confirmed_again_unix: None,
            hyperliquid: None,
        });
        assert_eq!(
            c.status,
            crate::setup::CheckStatus::Missing,
            "a is not listed"
        );
        let _lock = RuntimeLock::acquire(dir.path()).unwrap();
        record_cycle_status(
            dir.path(),
            "fixture",
            vec![b.clone()],
            None,
            vec![b.clone()],
            vec![],
            vec![ScopeStatus {
                scope: b.clone(),
                ok: true,
                kind: ProblemKind::None,
                reason: None,
                skipped: Some(gap),
                earlier_skipped: vec![],
                confirmed_again_unix: None,
                hyperliquid: None,
            }],
        )
        .unwrap();
        let cycle = load(dir.path()).unwrap();
        let at = cycle.observed_unix;
        let ok = crate::setup::scoped_watchdog_check(true, Some(&b), Some(&cycle), "safe-b", at)
            .unwrap();
        assert_eq!(ok.status, crate::setup::CheckStatus::Ok);
        assert!(
            ok.detail.contains("could not read blocks 3001 to 6999"),
            "{}",
            ok.detail
        );
        // Earlier stretches still in the loss window are said too.
        let earlier = SkippedGap {
            from_block: 1001,
            to_block: 1999,
            from_unix: None,
            to_unix: None,
            skipped_unix: 1_699_000_000,
        };
        record_cycle_status(
            dir.path(),
            "fixture",
            vec![b.clone()],
            None,
            vec![b.clone()],
            vec![],
            vec![ScopeStatus {
                scope: b.clone(),
                ok: true,
                kind: ProblemKind::None,
                reason: None,
                skipped: Some(SkippedGap {
                    from_block: 3001,
                    to_block: 6999,
                    from_unix: None,
                    to_unix: Some(1_700_000_000),
                    skipped_unix: 1_700_000_100,
                }),
                earlier_skipped: vec![earlier],
                confirmed_again_unix: None,
                hyperliquid: None,
            }],
        )
        .unwrap();
        let cycle = load(dir.path()).unwrap();
        // The cycle was written after `at` was taken, so check its age at its own time.
        let at = cycle.observed_unix;
        let ok = crate::setup::scoped_watchdog_check(true, Some(&b), Some(&cycle), "safe-b", at)
            .unwrap();
        assert!(ok.detail.contains("blocks 3001 to 6999"), "{}", ok.detail);
        assert!(
            ok.detail
                .contains("also could not read blocks 1001 to 1999"),
            "{}",
            ok.detail
        );
        // A stopped watchdog is the one case for prepare_watchdog.
        let stopped = Cycle {
            process_start: None,
            ..cycle
        };
        let c = crate::setup::scoped_watchdog_check(true, Some(&b), Some(&stopped), "safe-b", at)
            .unwrap();
        assert!(c.detail.contains("isn't running"), "{}", c.detail);
        assert_eq!(missing(&c)["params"]["tool"], "prepare_watchdog");
    }
    /// An older watchdog's file has no per-Safe results; it still reads, and the cycle's own words are shown.
    #[test]
    fn an_older_cycle_file_without_per_safe_results_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let a = scope(1);
        record_scoped(
            dir.path(),
            "fixture",
            vec![a.clone()],
            Some("safe-a: something".into()),
            Some(vec![]),
        )
        .unwrap();
        let cycle = load(dir.path()).unwrap();
        assert!(cycle.scope_status.is_none());
        assert!(cycle.status_for(&a).is_none());
        let mut value: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory(dir.path()).join("cycle.json")).unwrap(),
        )
        .unwrap();
        value.as_object_mut().unwrap().remove("scope_status");
        let old: Cycle = serde_json::from_value(value).unwrap();
        assert!(old.scope_status.is_none());
        // And an unknown kind from a newer watchdog reads as Other.
        let k: ProblemKind = serde_json::from_str("\"something_new\"").unwrap();
        assert_eq!(k, ProblemKind::Other);
    }
    #[test]
    fn completion_requires_fresh_healthy_matching_live_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            chain_id: 8453,
            safe: Address::from([1; 20]),
            module: Address::from([2; 20]),
            guardian: Address::from([3; 20]),
        };
        let _lock = RuntimeLock::acquire(dir.path()).unwrap();
        assert!(RuntimeLock::acquire(dir.path()).is_err());
        record(dir.path(), "fixture", vec![scope.clone()], None).unwrap();
        let cycle = load(dir.path()).unwrap();
        let now = chrono::Utc::now().timestamp();
        assert!(cycle.matches(&scope, now));
        assert!(!cycle.matches(
            &Scope {
                chain_id: 1,
                ..scope.clone()
            },
            now
        ));
        assert!(!cycle.matches(
            &Scope {
                safe: Address::ZERO,
                ..scope.clone()
            },
            now
        ));
        assert!(!cycle.matches(
            &Scope {
                guardian: Address::ZERO,
                ..scope.clone()
            },
            now
        ));
        assert!(!cycle.matches(&scope, now + 61));
        assert!(
            !Cycle {
                healthy: false,
                ..cycle.clone()
            }
            .matches(&scope, now)
        );
        assert!(
            !Cycle {
                process_start: None,
                ..cycle.clone()
            }
            .matches(&scope, now)
        );
        assert!(
            !Cycle {
                pid: u32::MAX,
                ..cycle
            }
            .matches(&scope, now)
        );
    }
    /// A HyperEVM Safe's Hyperliquid status reaches health_check with its Safe;
    /// a status written by an older watchdog has none and reports nothing.
    #[test]
    fn hyperliquid_status_is_reported_per_safe_and_absent_in_older_files() {
        let scope = Scope {
            chain_id: 999,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(3),
        };
        let old = serde_json::json!({"scope": scope, "ok": true, "kind": "none"});
        let status: ScopeStatus = serde_json::from_value(old).unwrap();
        assert_eq!(status.hyperliquid, None);
        let mut cycle: Cycle = serde_json::from_value(serde_json::json!({
            "pid": 1, "process_start": null, "config_digest": "d", "scopes": [scope],
            "observed_unix": 1, "healthy": true, "error": null,
            "scope_status": [status.clone()]
        }))
        .unwrap();
        assert!(cycle.hyperliquid_report().is_empty());
        let hl = crate::watchdog_hyperliquid::Status {
            checked_unix: Some(1),
            readable: true,
            realized_loss_usdc: Some("2.5".into()),
            counted: false,
            unrealized_loss_usdc: None,
            positions: vec![],
            dexes_not_checked: 0,
            note: "n".into(),
        };
        cycle.scope_status = Some(vec![ScopeStatus {
            hyperliquid: Some(hl),
            ..status
        }]);
        let report = cycle.hyperliquid_report();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0]["chain_id"], 999);
        assert_eq!(report[0]["realized_loss_usdc"], "2.5");
        assert_eq!(report[0]["counted"], false);
    }
}
