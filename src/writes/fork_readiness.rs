//! `health_check`'s fork readiness: does a simulation on this chain get a fork right now?
//!
//! The answer is the last thing Orbit saw the fork do, from a simulation or from this check, with when it saw it:
//!
//! - a fork already up whose last use worked is reported as it is, and no simulator is started;
//! - otherwise a result younger than `[mcp] poll_interval_s` is reported as it is;
//! - otherwise the check gets the fork exactly as a live simulation does ([`ForkManager::fresh_endpoint`] from the source [`crate::writes::simulate::live_simulation_settings`] forks from, under the same `[fork]` `timeout_ms` and `retries`), at most once per poll interval, since its result is kept. A check still running when the caller must answer carries on and leaves its result for the next call.
//!
//! The only time limit is the caller's (the health check's own deadline). With no result yet and none reached in time, the answer is `not_checked`, never `fail`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::settings::Settings;
use crate::writes::fork::ForkVerdict;
use crate::writes::{ExecTarget, ForkManager};

/// What the check found.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The fork started, re-anchored or ran a simulation.
    Pass,
    /// It did not: a simulation on this chain could not use the fork either.
    Fail,
    /// No result yet: the check could not run, or did not finish in time.
    NotChecked,
    /// `[fork] probe = "off"`.
    Off,
}

/// `fork_readiness` in `health_check`, before [`crate::fork_diagnosis::readiness_view`]
/// adds the plain cause of a failure.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Readiness {
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// A failure's own reason, as the fork reported it (redacted by the view).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why there is no result, in plain words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When the result was seen (RFC 3339, UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
    /// How old the result is, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_s: Option<i64>,
    /// True when the result is one Orbit already had, not one this call made.
    pub cached: bool,
}

impl Readiness {
    fn bare(status: Status, note: Option<String>) -> Self {
        Self {
            status,
            latency_ms: None,
            error: None,
            note,
            checked_at: None,
            age_s: None,
            cached: false,
        }
    }

    fn seen(v: &ForkVerdict, now: i64, cached: bool) -> Self {
        Self {
            status: if v.ok { Status::Pass } else { Status::Fail },
            latency_ms: v.latency_ms,
            error: v.error.clone(),
            note: None,
            checked_at: chrono::DateTime::from_timestamp(v.checked_unix, 0)
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            age_s: Some(now.saturating_sub(v.checked_unix).max(0)),
            cached,
        }
    }
}

/// The readiness of `chain`'s fork, waiting at most `wait` (the caller's deadline) when it has to check; a check that has not finished by then keeps running and leaves its result for the next call.
pub async fn probe(
    forks: &Arc<ForkManager>,
    chain: &str,
    settings: &Settings,
    wait: Duration,
) -> Readiness {
    if settings.fork.probe == "off" {
        return Readiness::bare(Status::Off, None);
    }
    let now = chrono::Utc::now().timestamp();
    let last = forks.last_verdict(chain);
    if let Some(v) = &last {
        let fresh = now.saturating_sub(v.checked_unix)
            < i64::try_from(settings.mcp.poll_interval_s).unwrap_or(i64::MAX);
        if fresh || (v.ok && forks.still_warm(v)) {
            return Readiness::seen(v, now, true);
        }
    }
    let earlier = |note: String| match &last {
        Some(v) => Readiness::seen(v, now, true),
        None => Readiness::bare(Status::NotChecked, Some(note)),
    };
    // The check may spawn or re-anchor the fork, so it never runs under another fork user (a simulation, or a check still running) and does not wait for one.
    let Some(turn) = forks.try_exclusive(chain) else {
        return earlier(format!(
            "The simulator for {chain} was in use, so it wasn't checked again."
        ));
    };
    forks.count_check();
    let task = {
        let forks = forks.clone();
        let chain = chain.to_string();
        let settings = settings.clone();
        tokio::spawn(async move {
            let _turn = turn;
            let started = Instant::now();
            let outcome = async {
                let live = crate::writes::simulate::live_simulation_settings(
                    &settings,
                    &chain,
                    ExecTarget::Mainnet,
                )
                .await
                .map_err(|_| None)?;
                // Liveness only: it simulates nothing, so a machine that also
                // runs a practice endpoint is not refused.
                forks
                    .fresh_endpoint(&chain, live.as_ref().unwrap_or(&settings), ExecTarget::Dev)
                    .await
                    .map_err(|e| Some(e.to_string()))
            }
            .await;
            let (ok, error) = match outcome {
                Ok(_) => (true, None),
                Err(Some(error)) => (false, Some(error)),
                // The network itself could not be reached: no verdict.
                Err(None) => return None,
            };
            let v = ForkVerdict {
                ok,
                error,
                latency_ms: Some(started.elapsed().as_millis() as u64),
                checked_unix: now,
                forks_up: forks.child_pids(),
            };
            forks.record_verdict(&chain, v.clone());
            Some(v)
        })
    };
    match tokio::time::timeout(wait, task).await {
        Ok(Ok(Some(v))) => Readiness::seen(&v, now, false),
        Ok(_) => earlier(format!(
            "Orbit couldn't reach the network for {chain}, so the simulator wasn't checked."
        )),
        Err(_) => earlier(format!(
            "The simulator for {chain} was still starting when this check had to answer, so it wasn't checked yet. That isn't a failure."
        )),
    }
}

#[cfg(test)]
#[path = "fork_readiness_tests.rs"]
mod tests;
