//! One in-process quick-setup run per chain, owned by a background task. A host
//! that times out loses nothing: the run continues, a second call attaches, and
//! `get_quick_setup_run` returns the whole result, including the owner batch.
//! Cross-process exclusion stays with the runner's `SendGate` and
//! `setup_scope::MUTATION`; this registry only answers whether THIS process is
//! running it. The result is passed through as the run produced it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// How long `run_quick_setup` waits before answering "in progress". A timing
/// parameter, well inside common host request windows (60 s and up).
pub const REPLY_BUDGET_S: u64 = 20;

#[derive(Clone, Debug)]
pub struct Outcome {
    pub finished_unix: u64,
    pub result: Result<serde_json::Value, rmcp::ErrorData>,
}

#[derive(Clone, Debug)]
pub struct JobView {
    pub run_id: String,
    pub started_unix: u64,
    pub outcome: Option<Outcome>,
}

struct Entry {
    run_id: String,
    /// What the run was asked to do (`quick_setup_fingerprint`); a second
    /// call attaches only when it asks for exactly the same.
    fingerprint: String,
    started_unix: u64,
    rx: watch::Receiver<Option<Outcome>>,
}

#[derive(Clone, Default)]
pub struct Jobs {
    inner: Arc<Mutex<BTreeMap<String, Entry>>>,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What a caller is told while a run is still going, including how a stuck run
/// is released: the background run lives in this process only, so a restart
/// ends it, and the next run continues from the confirmed steps.
pub const STILL_RUNNING: &str = "Setup is still running in the background. Call get_quick_setup_run with this chain for the current step and, when it is done, the full result. Do not start it again. If it stays on the same step for a long time, it is stopped by itself (or restarting Orbit releases it), and running quick setup again then continues from the steps that are confirmed.";

/// The longest one background run may take. A timing parameter, not a protocol
/// limit: far longer than a run's own waits, so it only ends a run that hung.
/// Past it the run is stopped and the chain is free for a new run.
pub const RUN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// What a run stopped at [`RUN_DEADLINE`] says.
pub const RUN_TIMED_OUT: &str = "The setup run took too long and was stopped. Run quick setup again; it continues from the steps that are confirmed and never repeats one.";

/// The sentence a run that died in its task ends with. No internals: the
/// panic text is for logs, not for the person reading the result.
const STOPPED_UNEXPECTEDLY: &str = "The setup run stopped unexpectedly. Run quick setup again; it continues from the steps that are confirmed.";

impl Jobs {
    /// Start `run(run_id)` for `chain` unless a run is still going there; then
    /// attach. `run` is not called when attaching. A call whose `fingerprint`
    /// differs from the live run's never attaches: `Err` carries the live
    /// run's id.
    ///
    /// With `persist_to` (the quick-setup store root) the outcome is saved
    /// after the run ends however it ends, a panic included, and before
    /// anyone is told it is done.
    pub fn start_or_attach<R, F>(
        &self,
        chain: &str,
        fingerprint: &str,
        choices: serde_json::Value,
        persist_to: Option<std::path::PathBuf>,
        run: R,
    ) -> Result<(String, watch::Receiver<Option<Outcome>>, bool), String>
    where
        R: FnOnce(String) -> F,
        F: std::future::Future<Output = Outcome> + Send + 'static,
    {
        self.start_or_attach_within(chain, fingerprint, choices, persist_to, RUN_DEADLINE, run)
    }

    /// [`Self::start_or_attach`] with the run's overall deadline.
    pub fn start_or_attach_within<R, F>(
        &self,
        chain: &str,
        fingerprint: &str,
        choices: serde_json::Value,
        persist_to: Option<std::path::PathBuf>,
        deadline: std::time::Duration,
        run: R,
    ) -> Result<(String, watch::Receiver<Option<Outcome>>, bool), String>
    where
        R: FnOnce(String) -> F,
        F: std::future::Future<Output = Outcome> + Send + 'static,
    {
        let mut map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = map.get(chain)
            && entry.rx.borrow().is_none()
        {
            if entry.fingerprint != fingerprint {
                return Err(entry.run_id.clone());
            }
            return Ok((entry.run_id.clone(), entry.rx.clone(), true));
        }
        let started_unix = now_unix();
        let run_id = format!(
            "{chain}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let (tx, rx) = watch::channel(None);
        let inner = tokio::spawn(run(run_id.clone()));
        let abort = inner.abort_handle();
        let saved_chain = chain.to_string();
        let saved_run = run_id.clone();
        tokio::spawn(async move {
            let outcome = match tokio::time::timeout(deadline, inner).await {
                Ok(joined) => joined.unwrap_or_else(|_| Outcome {
                    finished_unix: now_unix(),
                    result: Err(rmcp::ErrorData::internal_error(STOPPED_UNEXPECTEDLY, None)),
                }),
                // A hung run is stopped (its locks released with it) and ends
                // with a resumable answer.
                Err(_) => {
                    abort.abort();
                    Outcome {
                        finished_unix: now_unix(),
                        result: Err(rmcp::ErrorData::invalid_params(
                            RUN_TIMED_OUT,
                            Some(serde_json::json!({"code": "run_deadline", "retry": true,
                                "next": RUN_TIMED_OUT})),
                        )),
                    }
                }
            };
            if let Some(root) = persist_to {
                let store = crate::onboard::quick_setup::Store::new(root);
                if let Err(e) = persist_with(&store, &saved_chain, &saved_run, &outcome, &choices) {
                    tracing::warn!(error = %e, "could not save the quick setup result");
                }
            }
            let _ = tx.send(Some(outcome));
        });
        map.insert(
            chain.to_string(),
            Entry {
                run_id: run_id.clone(),
                fingerprint: fingerprint.to_string(),
                started_unix,
                rx: rx.clone(),
            },
        );
        Ok((run_id, rx, false))
    }

    pub fn snapshot(&self, chain: &str) -> Option<JobView> {
        let map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        map.get(chain).map(|e| JobView {
            run_id: e.run_id.clone(),
            started_unix: e.started_unix,
            outcome: e.rx.borrow().clone(),
        })
    }
}

/// Whether a run this process finished is still the latest word for the chain.
/// Not when another process is running setup on it (or stopped part-way), and
/// not when a newer run has recorded its lines since; `without_live_job`
/// answers those.
pub fn in_memory_is_current(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    finished_unix: u64,
) -> bool {
    use crate::onboard::progress::{Running, read};
    if !matches!(read(store, chain), Running::None) {
        return false;
    }
    crate::onboard::last_run::read(store, chain).is_none_or(|l| l.at_unix <= finished_unix)
}

/// The outcome if it arrives within `budget`, else `None` (still running).
pub async fn await_within(
    mut rx: watch::Receiver<Option<Outcome>>,
    budget: std::time::Duration,
) -> Option<Outcome> {
    match tokio::time::timeout(budget, rx.wait_for(|o| o.is_some())).await {
        Ok(Ok(outcome)) => outcome.clone(),
        _ => None,
    }
}

/// The JSON body both the saved file and the poll use for a finished run.
pub fn finished_body(run_id: &str, outcome: &Outcome) -> serde_json::Value {
    serde_json::json!({
        "run_id": run_id,
        "finished_unix": outcome.finished_unix,
        "ok": outcome.result.is_ok(),
        "result": outcome.result.as_ref().ok(),
        "error": outcome.result.as_ref().err().map(|e| serde_json::json!({"message": e.message, "data": e.data})),
    })
}

/// Save the full final result atomically, before anyone is told it is done.
/// Written to a private (0600) temporary file in the same directory and then
/// renamed, so a crash never leaves half a result.
///
/// A run that ends in an error (a refusal before anything ran, another
/// process holding the send lock, a run that stopped unexpectedly) never
/// replaces a saved result that succeeded: that result, with its owner batch,
/// is kept whole, and the failed attempt is saved beside it as
/// `latest_attempt` so nobody mistakes the kept result for the newest word.
pub fn persist(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    run_id: &str,
    outcome: &Outcome,
) -> std::io::Result<()> {
    persist_with(store, chain, run_id, outcome, &serde_json::Value::Null)
}

/// `persist`, recording the choices the run was asked to make (its
/// revisions), so a kept result and a later failed attempt can be told apart.
pub fn persist_with(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    run_id: &str,
    outcome: &Outcome,
    choices: &serde_json::Value,
) -> std::io::Result<()> {
    let path = store.last_result_path(chain);
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no chain directory"))?;
    std::fs::create_dir_all(dir)?;
    let mut this = finished_body(run_id, outcome);
    this["choices"] = choices.clone();
    let body = match (&outcome.result, read_persisted(store, chain)) {
        (Err(_), Some(mut kept)) if kept["ok"] == true => {
            kept["latest_attempt"] = this;
            kept
        }
        _ => this,
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, &serde_json::to_vec_pretty(&body)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

pub fn read_persisted(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(store.last_result_path(chain)).ok()?).ok()
}

/// The fields of a run's answer an agent acts on, copied as they are: where
/// it reached and why it stopped (with its code), `next`, the owner's step
/// when there is one, and the owner-facing lines `next` may tell the agent
/// to show (`settings`, which the owner's batch signature also approves,
/// and the mandate lines). A poll carries this as `outcome` beside the full
/// `result`, so an agent that only needs what to do next never runs quick
/// setup again to get it. Empty fields are left out. A failed run gives
/// only its own failure ([`failed_outcome`]).
pub fn compact_outcome(result: &serde_json::Value, error: &serde_json::Value) -> serde_json::Value {
    if !error.is_null() {
        return failed_outcome(error, false);
    }
    const KEPT: [&str; 14] = [
        "reached",
        "complete",
        "stopped",
        "stopped_code",
        "safe",
        "module",
        "owner_batch_ready",
        "primary_action",
        "proposer_approval",
        "credential_step",
        "settings",
        "mandate_why",
        "mandate_offer",
        "next",
    ];
    let mut out = serde_json::Map::new();
    for key in KEPT {
        match result.get(key) {
            Some(v) if !v.is_null() => {
                out.insert(key.into(), v.clone());
            }
            _ => {}
        }
    }
    out.into()
}

/// `next` for a run that did not go ahead and named no step of its own.
const FAILED_NEXT: &str = "This run did not go ahead. Act on message, then run quick setup again; it continues from the steps that are confirmed.";

/// `next` when an earlier finished result is kept beside the failure.
const FAILED_KEPT_NEXT: &str = "This run did not go ahead. Act on message, then run quick setup again; it continues from the steps that are confirmed. The result shown is from an earlier run and may be for earlier choices: do not act on its owner step.";

/// The outcome of a run that failed: its own code (when it has one),
/// message and next, never anything from an earlier run. `kept`: an earlier
/// finished result is shown beside it.
fn failed_outcome(error: &serde_json::Value, kept: bool) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if let Some(code) = error["data"].get("code").filter(|c| !c.is_null()) {
        out.insert("code".into(), code.clone());
    }
    out.insert("message".into(), error["message"].clone());
    let next = error["data"]["next"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| if kept { FAILED_KEPT_NEXT } else { FAILED_NEXT }.to_string());
    out.insert("next".into(), next.into());
    if let Some(action) = error["data"].get("next_action").filter(|a| !a.is_null()) {
        out.insert("next_action".into(), action.clone());
    }
    out.into()
}

/// The poll's answer for a saved result. When the latest attempt failed and
/// an earlier good result was kept, both are returned, each under its own name.
fn saved_view(saved: &serde_json::Value) -> serde_json::Value {
    let mut view = serde_json::json!({
        "status": "finished", "source": "saved", "run_id": saved["run_id"],
        "finished_unix": saved["finished_unix"],
        "ok": saved["ok"], "result": saved["result"], "error": saved["error"],
        "outcome": compact_outcome(&saved["result"], &saved["error"]),
    });
    if !saved["choices"].is_null() {
        view["choices"] = saved["choices"].clone();
    }
    if saved["latest_attempt"].is_object() {
        // The outcome is the latest run's: its failure, never the kept
        // result's owner step.
        view["outcome"] = failed_outcome(&saved["latest_attempt"]["error"], true);
        view["latest_attempt"] = saved["latest_attempt"].clone();
        view["note"] = "The latest quick setup run did not go ahead; its reason and the choices it was given are under latest_attempt. The result shown is from the last run that finished, kept unchanged, and may be for earlier choices."
            .into();
    }
    view
}

/// The poll's answer for a run this process finished. A failed run whose
/// earlier good result was kept answers with that kept result and its own
/// failure beside it, the same as after a restart.
pub fn finished_view(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    run_id: &str,
    outcome: &Outcome,
) -> serde_json::Value {
    // Same newer-run check as after a restart: a failed run that recorded
    // its lines after the kept result was saved went further than that
    // result, so the kept batch is not shown.
    let last = crate::onboard::last_run::read(store, chain);
    if outcome.result.is_err()
        && let Some(saved) = read_persisted(store, chain).filter(|s| {
            s["latest_attempt"]["run_id"] == run_id
                && last
                    .as_ref()
                    .is_none_or(|l| l.at_unix <= s["finished_unix"].as_u64().unwrap_or(0))
        })
    {
        return saved_view(&saved);
    }
    let mut v = finished_body(run_id, outcome);
    v["status"] = "finished".into();
    v["outcome"] = compact_outcome(&v["result"], &v["error"]);
    v
}

/// What `get_quick_setup_run` answers when THIS process has no run for the
/// chain (after a restart, or when another process ran it). In order: a run
/// another live process is on; a run that stopped part-way because its process
/// went away; the saved full result; the lines of a newer run that did not
/// save one (the command line); nothing.
pub fn without_live_job(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    run_id: Option<&str>,
) -> serde_json::Value {
    use crate::onboard::progress::{Running, read};
    match read(store, chain) {
        Running::Live(m) => {
            let mut v = serde_json::json!({
                "status": "running", "source": "another_process", "step": m.state.label(),
                "started_unix": m.since_unix,
                "next": "Setup is running in another Orbit process. Call get_quick_setup_run again for its progress; do not start it again.",
            });
            // This process cannot vouch that the run asked for is the one
            // going elsewhere, so it does not say so.
            if run_id.is_some() {
                v["requested_run_found"] = false.into();
                v["next"] = "The run asked for is not one this Orbit process knows. Setup is running in another Orbit process; call get_quick_setup_run with this chain and no run_id for its progress, and do not start it again.".into();
            }
            return v;
        }
        Running::Abandoned(m) => {
            return serde_json::json!({
                "status": "stopped", "source": "interrupted", "step": m.state.label(),
                "result": null,
                "next": "Setup stopped part-way through this step because Orbit restarted. Run quick setup again; it continues from the steps that are confirmed and never repeats one.",
            });
        }
        Running::None => {}
    }
    let last = crate::onboard::last_run::read(store, chain);
    let saved = read_persisted(store, chain).filter(|s| {
        run_id.is_none_or(|id| s["run_id"] == id || s["latest_attempt"]["run_id"] == id)
            && last
                .as_ref()
                .is_none_or(|l| l.at_unix <= s["finished_unix"].as_u64().unwrap_or(0))
    });
    if let Some(saved) = saved {
        return saved_view(&saved);
    }
    match last {
        Some(last) => serde_json::json!({
            "status": "finished", "source": "lines_only", "last_run": last, "result": null,
            "next": "Only the lines of that run were kept. Run quick setup again to see the full result; confirmed steps are not repeated.",
        }),
        None => serde_json::json!({"status": "not_started"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(v: serde_json::Value) -> Outcome {
        Outcome {
            finished_unix: 1,
            result: Ok(v),
        }
    }

    /// A slow run replies "in progress" within the budget, a second call
    /// attaches instead of starting another run, and the result arrives whole.
    /// A run that hangs past its deadline is stopped with a resumable answer,
    /// and the next call starts a new run instead of attaching.
    #[tokio::test(start_paused = true)]
    async fn a_hung_run_is_stopped_at_its_deadline_and_a_retry_starts_fresh() {
        let jobs = Jobs::default();
        let deadline = std::time::Duration::from_secs(60);
        let (first, rx, _) = jobs
            .start_or_attach_within(
                "base",
                "same",
                serde_json::Value::Null,
                None,
                deadline,
                |_| std::future::pending::<Outcome>(),
            )
            .unwrap();
        let out = await_within(rx, deadline * 2).await.expect("ended");
        let e = out.result.unwrap_err();
        assert_eq!(e.message, RUN_TIMED_OUT);
        let data = e.data.unwrap();
        assert_eq!(data["code"], "run_deadline");
        assert_eq!(data["retry"], true);
        // Run ids are wall-clock milliseconds and this test's clock is
        // paused, so the retry could otherwise get the same id.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (second, _, attached) = jobs
            .start_or_attach("base", "same", serde_json::Value::Null, None, |_| async {
                done(serde_json::json!({}))
            })
            .unwrap();
        assert!(!attached, "a new run, not the hung one");
        assert_ne!(second, first);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_run_replies_in_progress_and_the_poll_returns_the_full_result() {
        let jobs = Jobs::default();
        let (release, gate) = tokio::sync::oneshot::channel::<()>();
        let (run_id, rx, attached) = jobs.start_or_attach("hyperevm", "same", serde_json::Value::Null, None, |_| async move {
            let _ = gate.await;
            done(serde_json::json!({"corridor": {"generated": {"tx_builder_json": {"transactions": []}}}}))
        }).unwrap();
        assert!(!attached);
        assert!(
            await_within(rx.clone(), std::time::Duration::from_secs(REPLY_BUDGET_S))
                .await
                .is_none()
        );
        let (again, _, attached) = jobs
            .start_or_attach(
                "hyperevm",
                "same",
                serde_json::Value::Null,
                None,
                |_| async { done(serde_json::json!({})) },
            )
            .unwrap();
        assert!(attached, "a second call attaches to the live run");
        assert_eq!(again, run_id);
        assert!(
            jobs.snapshot("hyperevm").unwrap().outcome.is_none(),
            "running"
        );
        release.send(()).unwrap();
        let out = await_within(rx, std::time::Duration::from_secs(1))
            .await
            .expect("finished");
        assert!(out.result.unwrap()["corridor"]["generated"]["tx_builder_json"].is_object());
        let view = jobs.snapshot("hyperevm").unwrap();
        assert_eq!(view.run_id, run_id);
        assert!(view.outcome.is_some());
    }

    #[tokio::test]
    async fn a_run_that_panics_still_finishes_with_a_plain_error() {
        let jobs = Jobs::default();
        let (_, rx, _) = jobs
            .start_or_attach("base", "same", serde_json::Value::Null, None, |_| async {
                panic!("boom")
            })
            .unwrap();
        let out = await_within(rx, std::time::Duration::from_secs(5))
            .await
            .expect("finished");
        let err = out.result.unwrap_err();
        assert!(
            err.message.contains("stopped unexpectedly"),
            "{}",
            err.message
        );
        assert!(
            !err.message.contains("boom"),
            "no internals in the sentence"
        );
    }

    #[test]
    fn the_full_result_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        assert!(read_persisted(&store, "base").is_none());
        persist(
            &store,
            "base",
            "base-1",
            &done(serde_json::json!({"complete": true})),
        )
        .unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["run_id"], "base-1");
        assert_eq!(saved["result"]["complete"], true);
    }

    /// The mandate fields a run result carries and its `next` reach
    /// `get_quick_setup_run` unchanged, from memory and after a restart.
    #[test]
    fn the_poll_passes_the_mandate_fields_and_next_through_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let result = serde_json::json!({
            "mandate_generation": {"generated": true, "provenance": {"source": "recorded"}},
            "mandate_offer": "You can set limits now, or at the first move between networks.",
            "owner_batch_ready": true,
            "next": "Present both the mandate and the setup batch to the owner.",
        });
        let mut out = done(result.clone());
        out.finished_unix = u64::MAX / 2;
        let live = finished_view(&store, "base", "base-9", &out);
        assert_eq!(live["result"], result, "{live}");
        persist(&store, "base", "base-9", &out).unwrap();
        let saved = without_live_job(&store, "base", Some("base-9"));
        assert_eq!(saved["result"], result, "{saved}");
    }

    /// A finished poll carries the run's compact outcome (where it stopped, its
    /// code, `next`, the owner's step) beside the full result, from memory and
    /// after a restart. Bulky fields stay in `result`.
    #[test]
    fn a_finished_poll_carries_the_compact_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let result = serde_json::json!({
            "reached": "setup batch", "complete": false,
            "stopped": "The owner approves the setup batch.",
            "stopped_code": "owner_review", "owner_batch_ready": true,
            "primary_action": {"label": "Open the Safe app", "url": "https://app.safe.global/x"},
            "proposer_approval": null, "credential_step": null,
            "settings": {"heading": "Settings", "lead": "Signing also approves:", "rows": ["Gas top-up: 0.01 ETH"]},
            "mandate_generation": {"generated": true},
            "next": "First show the user settings (its heading, lead and every row) word for word. Then the link.",
            "lines": (vec!["a"; 50]), "corridor": {"generated": {"tx_builder_json": {"transactions": []}}},
            "tx_builder_json": {"transactions": []},
        });
        let mut out = done(result.clone());
        out.finished_unix = u64::MAX / 2;
        let want = serde_json::json!({
            "reached": "setup batch", "complete": false,
            "stopped": "The owner approves the setup batch.",
            "stopped_code": "owner_review", "owner_batch_ready": true,
            "primary_action": {"label": "Open the Safe app", "url": "https://app.safe.global/x"},
            // `next` says to show settings first, so they are here.
            "settings": {"heading": "Settings", "lead": "Signing also approves:", "rows": ["Gas top-up: 0.01 ETH"]},
            "next": result["next"],
        });
        // `next` names settings, so the outcome carries them.
        assert!(
            want["next"]
                .as_str()
                .unwrap()
                .starts_with("First show the user settings")
        );
        let live = finished_view(&store, "base", "base-9", &out);
        assert_eq!(live["outcome"], want, "{live}");
        assert_eq!(live["result"], result, "the full result is still there");
        persist(&store, "base", "base-9", &out).unwrap();
        let saved = without_live_job(&store, "base", Some("base-9"));
        assert_eq!(saved["outcome"], want, "{saved}");
        // A run that failed gives its code and sentence.
        let failed = Outcome {
            finished_unix: u64::MAX / 2,
            result: Err(rmcp::ErrorData::invalid_params(
                "No inputs are recorded.",
                Some(serde_json::json!({"code": "no_inputs"})),
            )),
        };
        // A good run, then a failed one. The kept result stays under `result`,
        // but the outcome is the failed run's own: its code, message and next,
        // never the earlier run's owner step.
        persist(&store, "base", "base-10", &failed).unwrap();
        for view in [
            finished_view(&store, "base", "base-10", &failed),
            without_live_job(&store, "base", None),
        ] {
            assert_eq!(view["result"], result, "kept: {view}");
            let o = &view["outcome"];
            assert_eq!(o["code"], "no_inputs", "{view}");
            assert_eq!(o["message"], "No inputs are recorded.");
            assert_eq!(o["next"], FAILED_KEPT_NEXT);
            for stale in ["primary_action", "owner_batch_ready", "settings", "stopped"] {
                assert!(o.get(stale).is_none(), "{stale} in {o}");
            }
        }
        // Without a kept result, the failure alone; a code it lacks is left out.
        let dir = tempfile::tempdir().unwrap();
        let fresh = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let view = finished_view(
            &fresh,
            "base",
            "base-11",
            &refused("Another process is sending."),
        );
        assert_eq!(
            view["outcome"],
            serde_json::json!({"message": "Another process is sending.", "next": FAILED_NEXT}),
            "{view}"
        );
    }

    #[test]
    fn after_a_restart_the_poll_reads_the_saved_result_and_never_hides_a_newer_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        assert_eq!(
            without_live_job(&store, "base", None)["status"],
            "not_started"
        );

        let batch = serde_json::json!({"corridor": {"generated": {"tx_builder_json": {"transactions": []}}},
            "owner_batch_ready": true, "mandate_generation": {"kept": "as is"}});
        let mut out = done(batch.clone());
        out.finished_unix = u64::MAX / 2;
        persist(&store, "base", "base-7", &out).unwrap();
        let v = without_live_job(&store, "base", None);
        assert_eq!(v["status"], "finished");
        assert_eq!(v["source"], "saved");
        assert_eq!(
            v["result"], batch,
            "the whole result, passed through unchanged"
        );
        assert_eq!(
            without_live_job(&store, "base", Some("base-7"))["source"],
            "saved"
        );
        assert_ne!(
            without_live_job(&store, "base", Some("base-1"))["source"],
            "saved",
            "a different run_id is not this run's result"
        );

        // A later run that saved only its lines (the command line) wins.
        out.finished_unix = 1;
        persist(&store, "base", "base-7", &out).unwrap();
        crate::onboard::last_run::record(
            &store,
            &crate::onboard::last_run::LastRun::now(
                "base",
                "safe_deployed",
                false,
                None,
                None,
                vec![],
            ),
        );
        let v = without_live_job(&store, "base", None);
        assert_eq!(v["source"], "lines_only");
        assert!(v["result"].is_null());

        // A run this machine is on right now is reported as running.
        let mut publisher = crate::onboard::progress::Publisher::new(&store, "base");
        publisher.begin(crate::onboard::quick_setup::QuickSetupState::SafeDeployed);
        let v = without_live_job(&store, "base", None);
        assert_eq!(v["status"], "running");
        assert_eq!(
            v["step"],
            crate::onboard::quick_setup::QuickSetupState::SafeDeployed.label()
        );
    }

    fn refused(message: &'static str) -> Outcome {
        Outcome {
            finished_unix: 2,
            result: Err(rmcp::ErrorData::invalid_params(message, None)),
        }
    }

    /// A refused run never replaces the saved owner batch; the refusal is kept
    /// beside it, and a later good run replaces both.
    #[test]
    fn a_refusal_never_replaces_the_saved_owner_batch() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let batch =
            serde_json::json!({"owner_batch_ready": true, "corridor": {"generated": {"ok": true}}});
        persist(&store, "base", "base-1", &done(batch.clone())).unwrap();
        persist(&store, "base", "base-2", &refused("no inputs are recorded")).unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["run_id"], "base-1", "{saved}");
        assert_eq!(saved["ok"], true);
        assert_eq!(saved["result"], batch, "the owner batch is kept whole");
        assert_eq!(saved["latest_attempt"]["run_id"], "base-2");
        assert_eq!(saved["latest_attempt"]["ok"], false);
        assert!(
            saved["latest_attempt"]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no inputs are recorded")
        );
        let polled = without_live_job(&store, "base", None);
        assert_eq!(polled["result"], batch, "{polled}");
        assert_eq!(polled["latest_attempt"]["ok"], false, "{polled}");
        // A later refusal replaces only the refusal.
        persist(&store, "base", "base-3", &refused("busy")).unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["result"], batch);
        assert_eq!(saved["latest_attempt"]["run_id"], "base-3");
        // A refusal with nothing good saved is saved as the result.
        persist(
            &store,
            "hyperevm",
            "h-1",
            &refused("no inputs are recorded"),
        )
        .unwrap();
        assert_eq!(read_persisted(&store, "hyperevm").unwrap()["ok"], false);
        // A new good run replaces both.
        persist(
            &store,
            "base",
            "base-4",
            &done(serde_json::json!({"complete": true})),
        )
        .unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["run_id"], "base-4");
        assert!(saved.get("latest_attempt").is_none(), "{saved}");
    }

    /// A call with other inputs never attaches to a run it did not ask for.
    #[tokio::test]
    async fn a_second_call_with_other_inputs_is_refused_not_attached() {
        let jobs = Jobs::default();
        let (release, gate) = tokio::sync::oneshot::channel::<()>();
        let (run_id, rx, _) = jobs
            .start_or_attach(
                "base",
                "inputs-a",
                serde_json::Value::Null,
                None,
                |_| async move {
                    let _ = gate.await;
                    done(serde_json::json!({}))
                },
            )
            .unwrap();
        let busy = jobs
            .start_or_attach(
                "base",
                "inputs-b",
                serde_json::Value::Null,
                None,
                |_| async { done(serde_json::json!({"other": true})) },
            )
            .unwrap_err();
        assert_eq!(busy, run_id, "names the run that is going");
        let (same, _, attached) = jobs
            .start_or_attach(
                "base",
                "inputs-a",
                serde_json::Value::Null,
                None,
                |_| async { done(serde_json::json!({})) },
            )
            .unwrap();
        assert!(attached);
        assert_eq!(same, run_id);
        release.send(()).unwrap();
        await_within(rx, std::time::Duration::from_secs(5))
            .await
            .unwrap();
        let (_, _, attached) = jobs
            .start_or_attach(
                "base",
                "inputs-b",
                serde_json::Value::Null,
                None,
                |_| async { done(serde_json::json!({})) },
            )
            .unwrap();
        assert!(
            !attached,
            "once the first run is done, other inputs start a run"
        );
    }

    /// A run that panics records its failure, so an older saved result is never
    /// shown as the latest without saying so.
    #[tokio::test]
    async fn a_run_that_panics_records_its_failure() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let jobs = Jobs::default();
        let (_, rx, _) = jobs
            .start_or_attach(
                "base",
                "x",
                serde_json::Value::Null,
                Some(dir.path().join("quick-setup")),
                |_| async { panic!("boom") },
            )
            .unwrap();
        await_within(rx, std::time::Duration::from_secs(5))
            .await
            .unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["ok"], false, "{saved}");

        persist(
            &store,
            "base",
            "base-1",
            &done(serde_json::json!({"owner_batch_ready": true})),
        )
        .unwrap();
        let (run_id, rx, _) = jobs
            .start_or_attach(
                "base",
                "x",
                serde_json::Value::Null,
                Some(dir.path().join("quick-setup")),
                |_| async { panic!("boom") },
            )
            .unwrap();
        await_within(rx, std::time::Duration::from_secs(5))
            .await
            .unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["run_id"], "base-1");
        assert_eq!(saved["latest_attempt"]["run_id"], run_id.as_str());
        assert_eq!(saved["latest_attempt"]["ok"], false);
    }

    /// A run this process finished is not the latest word once another process
    /// is running or has run since.
    #[test]
    fn a_finished_in_memory_run_yields_to_newer_activity() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let finished = now_unix();
        assert!(in_memory_is_current(&store, "base", finished));
        crate::onboard::last_run::record(
            &store,
            &crate::onboard::last_run::LastRun::now(
                "base",
                "safe_deployed",
                false,
                None,
                None,
                vec![],
            ),
        );
        assert!(
            in_memory_is_current(&store, "base", u64::MAX / 2),
            "an older last run does not hide this one"
        );
        assert!(
            !in_memory_is_current(&store, "base", 1),
            "a newer last run elsewhere wins"
        );
        let mut publisher = crate::onboard::progress::Publisher::new(&store, "base");
        publisher.begin(crate::onboard::quick_setup::QuickSetupState::SafeDeployed);
        assert!(
            !in_memory_is_current(&store, "base", u64::MAX / 2),
            "a run going on elsewhere wins"
        );
    }

    /// A run_id this process does not know, while another process is running
    /// setup, is answered as that other process's run, never echoed back.
    #[test]
    fn an_unknown_run_id_beside_another_process_is_not_vouched_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let mut publisher = crate::onboard::progress::Publisher::new(&store, "base");
        publisher.begin(crate::onboard::quick_setup::QuickSetupState::SafeDeployed);
        let v = without_live_job(&store, "base", Some("base-42"));
        assert_eq!(v["source"], "another_process", "{v}");
        assert_eq!(v["requested_run_found"], false, "{v}");
        assert!(!v.to_string().contains("base-42"), "{v}");
        let v = without_live_job(&store, "base", None);
        assert_eq!(v["source"], "another_process", "{v}");
        assert!(v.get("requested_run_found").is_none(), "{v}");
    }

    /// The "still running" sentence says that restarting Orbit releases a stuck
    /// run.
    #[test]
    fn the_still_running_sentence_says_a_restart_releases_a_stuck_run() {
        assert!(
            STILL_RUNNING.contains("restarting Orbit"),
            "{STILL_RUNNING}"
        );
        assert!(
            STILL_RUNNING.contains("Do not start it again"),
            "{STILL_RUNNING}"
        );
    }

    /// A failed run that got as far as recording its lines is newer than the
    /// kept owner batch, so the kept batch is not shown as ready.
    #[test]
    fn a_failed_run_that_ran_further_does_not_show_the_kept_batch() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let batch = serde_json::json!({"owner_batch_ready": true});
        persist(&store, "base", "base-1", &done(batch.clone())).unwrap();
        crate::onboard::last_run::record(
            &store,
            &crate::onboard::last_run::LastRun::now(
                "base",
                "safe_deployed",
                false,
                None,
                None,
                vec![],
            ),
        );
        let failed = Outcome {
            finished_unix: u64::MAX / 2,
            result: Err(rmcp::ErrorData::internal_error(STOPPED_UNEXPECTEDLY, None)),
        };
        persist(&store, "base", "base-2", &failed).unwrap();
        let view = finished_view(&store, "base", "base-2", &failed);
        assert_eq!(view["ok"], false, "{view}");
        assert!(view["result"].is_null(), "{view}");
        assert_ne!(view["result"], batch, "{view}");
        // Nothing newer: the kept batch is still shown, with the failure beside it.
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let mut kept = done(batch.clone());
        kept.finished_unix = u64::MAX / 4;
        persist(&store, "base", "base-1", &kept).unwrap();
        persist(&store, "base", "base-2", &failed).unwrap();
        let view = finished_view(&store, "base", "base-2", &failed);
        assert_eq!(view["result"], batch, "{view}");
        assert_eq!(view["latest_attempt"]["ok"], false, "{view}");
    }

    /// The kept batch says it may be for earlier choices, and the failed attempt
    /// carries the revisions it was asked for.
    #[test]
    fn the_kept_batch_says_it_may_be_for_earlier_choices() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let r1 = serde_json::json!({"gas_top_up_revision": "r1"});
        let r2 = serde_json::json!({"gas_top_up_revision": "r2"});
        persist_with(
            &store,
            "base",
            "base-1",
            &done(serde_json::json!({"owner_batch_ready": true})),
            &r1,
        )
        .unwrap();
        persist_with(&store, "base", "base-2", &refused("busy"), &r2).unwrap();
        let saved = read_persisted(&store, "base").unwrap();
        assert_eq!(saved["choices"], r1, "{saved}");
        assert_eq!(saved["latest_attempt"]["choices"], r2, "{saved}");
        let view = without_live_job(&store, "base", None);
        let note = view["note"].as_str().unwrap();
        assert!(note.contains("earlier choices"), "{note}");
        assert_eq!(view["latest_attempt"]["choices"], r2, "{view}");
    }
}
