//! `restart_watchdog` from the stop to the start, and the background part that finishes it when the
//! old process stops late. It signs, sends and asks for nothing.
use super::{
    Service, json_pretty,
    onboard_tools::{REVIEW_CHANGED, StartAs},
    protection_tools::{first_json, watchdog_not_answering},
};
use crate::watchdog_restart::{
    self as restart, Asked, RestartArgs,
    progress::{self, Failed, Step},
};
use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, Content},
};
use serde_json::{Value, json};
use std::time::Duration;

const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long a call waits for the old process itself, at four looks a second.
#[cfg(not(test))]
const LOOKS: usize = 120;
#[cfg(test)]
const LOOKS: usize = 4;

fn text(value: &Value) -> CallToolResult {
    CallToolResult::success(vec![Content::text(json_pretty(value))])
}
fn identity_json(args: &RestartArgs) -> Value {
    json!({"safe":args.identity.safe,"expected_safe":args.identity.expected_safe,
        "expected_chain_id":args.identity.expected_chain_id})
}

impl Service {
    /// `guard`: the send lock, held until the stop has been asked for and not while it is waited for.
    pub(crate) async fn restart_and_start(
        &self,
        args: RestartArgs,
        guard: impl Send,
    ) -> Result<CallToolResult, McpError> {
        if let Some(off) = self.turned_off_answer(&identity_json(&args)) {
            return Ok(off);
        }
        let refused = |e: String| {
            let code = (e == restart::TURNING_OFF).then(|| json!({"code":"turning_off"}));
            McpError::invalid_params(crate::redact::scrub(&e), code)
        };
        let asked =
            restart::ask_to_stop(&self.settings(), &args, || self.settings()).map_err(refused)?;
        drop(guard);
        let state = self.state_dir();
        let Asked::Until(until) = asked else {
            return Ok(text(&json!({
                "status":"restart_over","completion_confirmed":false,"identity":args.identity,
                "progress":progress::status(&state, chrono::Utc::now().timestamp()),
                "next":"This restart is over and another protection process runs already, so nothing was stopped or started. progress says how the restart ended. Read get_watchdog_settings: only a fresh healthy cycle proves protection."
            })));
        };
        let mut looks = 0;
        while !restart::has_stopped(&state) {
            looks += 1;
            if looks > LOOKS {
                return Ok(text(&json!({
                    "status":"stop_pending","completion_confirmed":false,"identity":args.identity,
                    "until":until,"call_args":restart::flat_review(&args),
                    "next":"The earlier watchdog is finishing its current check. Orbit waits for it and starts the new one by itself, so don't call restart_watchdog again, force-stop it or launch a duplicate. Read get_watchdog_settings: restart.progress says how it stands, and only a fresh healthy cycle proves protection."
                })));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if let Some(answer) = self.restart_round(chrono::Utc::now().timestamp()).await {
            return Ok(answer);
        }
        if let Some(off) = self.turned_off_answer(&identity_json(&args)) {
            return Ok(off);
        }
        Ok(self.restart_goes_on(&args, None))
    }
    /// The start wasn't made here, or not yet: how the restart stands is what counts.
    fn restart_goes_on(&self, args: &RestartArgs, reason: Option<String>) -> CallToolResult {
        text(&json!({
            "status":"starting","completion_confirmed":false,"identity":args.identity,
            "reason":reason,
            "progress":progress::status(&self.state_dir(), chrono::Utc::now().timestamp()),
            "next":"Orbit goes on by itself; don't start another one. Read get_watchdog_settings: restart.progress says how it stands, and only a fresh healthy cycle proves protection."
        }))
    }

    /// Finishes a restart whose call has ended, also after Orbit was restarted. In the Orbit that acts.
    pub(crate) fn spawn_restart_watch(&self) {
        static SPAWNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if SPAWNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let service = self.clone();
        handle.spawn(async move {
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                service.restart_round(chrono::Utc::now().timestamp()).await;
            }
        });
    }
    /// One look at the restart, and the start when it is due. `None`: nothing was started here.
    pub(crate) async fn restart_round(&self, now: i64) -> Option<CallToolResult> {
        let state = self.state_dir();
        match progress::next(&state, now) {
            Step::Nothing => None,
            Step::Start(args) => Some(self.restart_start(*args).await),
            Step::Earlier => {
                self.start_earlier_settings().await;
                None
            }
        }
    }
    async fn restart_start(&self, args: RestartArgs) -> CallToolResult {
        let state = self.state_dir();
        let prepare = super::PrepareWatchdogArgs {
            machine: Some(args.identity.safe.clone()),
            expected_safe: Some(args.identity.expected_safe),
            expected_chain_id: Some(args.identity.expected_chain_id),
        };
        let started = self
            .prepare_watchdog_bounded(prepare, StartAs::Restart(Box::new(args.clone())))
            .await;
        let failed = |why| progress::failed(&state, &args, why, chrono::Utc::now().timestamp());
        match started {
            Some(Ok(answer)) => {
                if first_json(&answer).is_some_and(|v| v["status"] == "needs_gas") {
                    failed(Failed::NeedsGas);
                }
                answer
            }
            Some(Err(e)) => {
                if let Some(off) = self.turned_off_answer(&identity_json(&args)) {
                    return off;
                }
                let unfit = e.data.as_ref().is_some_and(|d| d["code"] == REVIEW_CHANGED);
                failed(if unfit { Failed::Unfit } else { Failed::Again });
                self.restart_goes_on(&args, Some(crate::redact::scrub(&e.message)))
            }
            None => {
                failed(Failed::Again);
                let mut value = watchdog_not_answering(identity_json(&args));
                value["completion_confirmed"] = json!(false);
                value["identity"] = json!(args.identity);
                text(&value)
            }
        }
    }
    #[cfg(unix)]
    async fn start_earlier_settings(&self) {
        let state = self.state_dir();
        let started = tokio::task::spawn_blocking(move || {
            crate::watchdog_autostart::binary_beside_orbit()
                .map(|binary| crate::watchdog_autostart::start_earlier(&state, &binary))
        })
        .await;
        tracing::warn!(outcome = ?started, "protection didn't start on its new settings; tried the earlier ones");
    }
    #[cfg(not(unix))]
    async fn start_earlier_settings(&self) {}
}

/// Test guard: which starts were asked for in this state directory, and a turn-off that comes exactly
/// then. Cleared on drop.
#[cfg(test)]
pub(crate) struct StartsForTest(std::path::PathBuf);
#[cfg(test)]
#[derive(Default)]
struct Starts {
    asked: Vec<String>,
    turn_off: bool,
}
#[cfg(test)]
static STARTS: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, Starts>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
#[cfg(test)]
#[allow(dead_code)]
impl StartsForTest {
    fn all()
    -> std::sync::MutexGuard<'static, std::collections::BTreeMap<std::path::PathBuf, Starts>> {
        STARTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(crate) fn watch(state: std::path::PathBuf, turn_off: bool) -> Self {
        let starts = Starts {
            turn_off,
            ..Starts::default()
        };
        Self::all().insert(state.clone(), starts);
        Self(state)
    }
    pub(crate) fn note(state: &std::path::Path, start: &StartAs) {
        if let Some(starts) = Self::all().get_mut(state) {
            let name = match start {
                StartAs::ByName => "by name",
                StartAs::Along => "along",
                StartAs::Restart(_) => "restart",
            };
            starts.asked.push(name.into());
            if starts.turn_off {
                let mark = crate::watchdog_runtime::directory(state).join("turned-off.json");
                crate::watchdog_config::save(&mark, b"{\"since\":1}").unwrap();
            }
        }
    }
    pub(crate) fn asked(&self) -> Vec<String> {
        Self::all()[&self.0].asked.clone()
    }
}
#[cfg(test)]
impl Drop for StartsForTest {
    fn drop(&mut self) {
        Self::all().remove(&self.0);
    }
}
