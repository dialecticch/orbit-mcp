//! The hourly routine's one call (DIA-5424, plan part 7). The person sets up an
//! hourly routine through their agent; each run calls `routine_check`, which:
//!
//! - applies pauses waiting from paired browsers, ends expired pairings and
//!   sends every pairing a fresh snapshot;
//! - collects signatures returned through the relay (the existing wake);
//! - says whether the watchdog is beating, and how long Orbit went unchecked
//!   before this run, from Orbit's own record (labelled so, Security
//!   heartbeat-routine-check must-have 3).
//!
//! It never signs, sends or changes anything the owner didn't ask for: the only
//! change it can make is a pause the owner sent. At most one run per
//! [`MIN_GAP_S`] (must-have 1): a routine run more often is answered, not run.

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Service;
use super::relay_wake::unix_now;

/// At most one run per five minutes.
pub const MIN_GAP_S: u64 = 300;
/// A gap longer than this between runs is said ("Orbit wasn't checked for …").
pub const SAY_GAP_S: u64 = 2 * 3600;

/// The one question the agent asks after setup (the owner's "yes ask once at setup").
pub const ASK_ONCE: &str = "Should I check on Orbit once an hour while you're away? It catches up on protection, collects approvals you sign, and tells you if protection was off.";
/// What the agent does on a yes.
pub const ON_YES: &str = "Ask the person this once, in your next message to them. With their yes, set up an hourly routine that calls routine_check. With a no, don't ask again.";

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutineCheckArgs {}

/// Orbit's own record of the routine's runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runs {
    pub last: Option<u64>,
    pub count: u64,
}

fn path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("routine-check.json")
}

pub fn load(state_dir: &std::path::Path) -> Runs {
    std::fs::read(path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Whether a run may go now; `Err(next)` = not before `next`.
pub fn may_run(runs: &Runs, now: u64) -> Result<(), u64> {
    match runs.last {
        Some(l) if now < l.saturating_add(MIN_GAP_S) => Err(l.saturating_add(MIN_GAP_S)),
        _ => Ok(()),
    }
}

/// Plain words for a duration.
pub fn words(s: u64) -> String {
    let n = |v: u64, one: &str, many: &str| {
        if v == 1 {
            format!("1 {one}")
        } else {
            format!("{v} {many}")
        }
    };
    match s {
        s if s < 3_600 => n(s.max(60) / 60, "minute", "minutes"),
        s if s < 86_400 => n(s / 3_600, "hour", "hours"),
        s => n(s / 86_400, "day", "days"),
    }
}

/// The gap since the last run, when long enough to say.
pub fn gap(runs: &Runs, now: u64) -> Option<serde_json::Value> {
    let last = runs.last?;
    let s = now.saturating_sub(last);
    (s > SAY_GAP_S).then(|| {
        json!({
            "seconds": s,
            "words": format!("Orbit wasn't checked for {} before this run.", words(s)),
            "source": "orbit_record",
        })
    })
}

#[tool_router(router = routine_check_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "ROUTINE. Call once from the hourly routine the person set up with you (not more often than every 5 minutes; a sooner call is answered without running). Catches up on protection: places stop-losses still waiting for their fill (`stop_losses` says whether it ran, found nothing waiting, or another Orbit process acts). Applies a pause the person sent from a paired browser, collects signatures they returned, refreshes their paired browsers, and answers whether protection is running and how long Orbit went unchecked before this run. Changes nothing else: the only orders it sends are those stop-losses, approved with their orders, and it never signs for the owner. Say something to the person only when `tell_the_person` is present."
    )]
    pub(crate) async fn routine_check(
        &self,
        Parameters(_args): Parameters<RoutineCheckArgs>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.settings().state_dir();
        let now = unix_now();
        let runs = load(&state);
        if let Err(next) = may_run(&runs, now) {
            return Ok(CallToolResult::success(vec![Content::text(
                json!({ "ran": false, "next_after": next, "reason_code": "ran_recently" })
                    .to_string(),
            )]));
        }
        let said_gap = gap(&runs, now);
        let next = Runs {
            last: Some(now),
            count: runs.count.saturating_add(1),
        };
        if let Ok(text) = serde_json::to_vec(&next) {
            let _ = crate::portal::pairing::write_private(&path(&state), &text);
        }
        // Catch up on protection: place the stop-losses still waiting for their fill, the same
        // bounded pass the owner page runs, never while another Orbit process acts.
        let stop_losses = self
            .perp_stops_once(crate::single_instance::HolderKind::McpHost)
            .await;
        self.relay_wake();
        self.portal_take_pauses().await;
        self.portal_sweep().await;
        self.portal_refresh_all().await;
        let hb = crate::reliability::heartbeat_dir_in(&state);
        let age = crate::reliability::heartbeat_age(&hb, "watchdog", now as i64);
        let failing = crate::reliability::heartbeat_failure(&hb, "watchdog").is_some();
        let (status, stale) =
            super::setup_tools::heartbeat_status("watchdog", age, failing, None, now as i64);
        let mut out = json!({
            "ran": true,
            "stop_losses": stop_losses,
            "protection": { "watchdog": status, "last_beat_s_ago": age },
            // `null`: the pause flag couldn't be read.
            "paused": match crate::owner::agent_state::read_state(
                &self.pipeline().indexer,
                self.settings().mcp.execution_paused,
            ) {
                crate::owner::agent_state::AgentState::Paused => Some(true),
                crate::owner::agent_state::AgentState::Running => Some(false),
                crate::owner::agent_state::AgentState::Unknown => None,
            },
        });
        let mut tell = Vec::new();
        if stale {
            tell.push("Protection isn't running right now: ask me to start it again.".to_string());
        }
        if let Some(g) = said_gap {
            tell.push(g["words"].as_str().unwrap_or_default().to_string());
            out["unchecked"] = g;
        }
        if !tell.is_empty() {
            out["tell_the_person"] = json!(tell.join(" "));
        }
        Ok(CallToolResult::success(vec![Content::text(
            out.to_string(),
        )]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_waits_five_minutes_after_the_last() {
        let runs = Runs {
            last: Some(1_000),
            count: 1,
        };
        assert_eq!(may_run(&runs, 1_299), Err(1_300));
        assert_eq!(may_run(&runs, 1_300), Ok(()));
        assert_eq!(may_run(&Runs::default(), 5), Ok(()));
    }

    #[test]
    fn a_long_gap_is_said_and_labelled_as_orbits_own_record() {
        let runs = Runs {
            last: Some(0),
            count: 3,
        };
        assert!(gap(&runs, SAY_GAP_S).is_none());
        let g = gap(&runs, 3 * 3600).unwrap();
        assert_eq!(
            g["words"],
            "Orbit wasn't checked for 3 hours before this run."
        );
        assert_eq!(g["source"], "orbit_record");
        assert!(
            gap(&Runs::default(), 10_000).is_none(),
            "no run yet: nothing to say"
        );
        assert_eq!(words(90), "1 minute");
        assert_eq!(words(2 * 86_400 + 5), "2 days");
    }
}
