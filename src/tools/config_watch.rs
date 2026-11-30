//! A config change made outside the running Orbit reaches it.
//!
//! `record_rpc_profile` and the other config-writing tools reload settings
//! and providers in the process that ran them. A change from any other
//! process (a one-shot `orbit-mcp call …`, a second chat's Orbit, a hand
//! edit of config.toml) reaches a running server through the watcher below,
//! `refresh_state` or a restart.
//!
//! Every long-running server (acting and observing, and `owner-serve`)
//! checks the content digest of its own config.toml on the existing
//! `mcp.poll_interval_s` and, when it changed, runs the same
//! `apply_refresh` that `refresh_state` runs.
//!
//! - The digest of what is loaded travels with the settings
//!   (`Settings::loaded_digest`, recorded by `load_from`), so every
//!   successful reload, in-process or automatic, records what it loaded.
//! - A reload that fails keeps the previous settings (as `apply_refresh`
//!   always did) and records the digest it tried. The watcher does not try
//!   that digest again; only a new change to the file (or `refresh_state`)
//!   does.
//! - Locks, always in this order: `setup_scope::MUTATION`, the pipeline's
//!   `send_lock`, `Inner.config_write`, `Inner.reload`.
//!   - Every in-process config writer holds `config_write` from its write
//!     of config.toml through its own `apply_refresh`, so the watcher never
//!     reloads a write half-way and the writer's own refresh never finds its
//!     change already applied.
//!   - `apply_refresh` holds `reload` for its whole body, so two reloads
//!     never interleave and the settings, providers and pipeline always come
//!     from one file.
//!   - The watcher `try_lock`s MUTATION, `send_lock` and `config_write` in
//!     that order and never awaits them: when one is held, a setup step, a
//!     send or a config write is running, and the check waits for the next
//!     tick. It never reloads in the middle of a send and cannot deadlock.
//! - `health_check` carries a `config` field and, when what is loaded
//!   differs from the file for a reason a reload cannot fix by itself, a
//!   `blocking` entry.
//! - A file that does not load is reported by line, column and a fixed
//!   sentence per kind of failure (`settings::describe_load_failure`), never
//!   the parser's message: a broken line can hold a key that no redaction
//!   layer knows yet.
//! - The same tick also brings this process in line with the package
//!   records on disk (`package_sync.rs`).

use super::Service;
use serde_json::{Value, json};

/// Sections that a reload records but that take effect only after a restart:
/// the owner endpoint is a bound listener and the Tenderly client is built
/// once at startup. `apply_refresh` reports them under `requires_restart`.
pub(crate) const RESTART_ONLY: [&str; 2] = ["owner", "tenderly"];

/// Who asked for a reload; only the log line differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshSource {
    /// A tool call (`refresh_state`, or a tool that wrote the config).
    Call,
    /// The config watcher.
    Watcher,
}

/// The last failed reload.
#[derive(Debug, Clone)]
pub(crate) struct Failed {
    /// The digest of the file content it tried.
    pub digest: Option<String>,
    /// The plain error, without any source text.
    pub error: String,
    /// The file itself did not load (as opposed to a rootfile, a pin or a
    /// connection failing after it loaded).
    pub file_problem: bool,
}

/// What this process knows about its config file beyond the loaded settings.
#[derive(Debug, Default, Clone)]
pub(crate) struct WatchState {
    /// The watcher task was spawned for this Service.
    pub started: bool,
    /// The last failed reload. Cleared by the next successful one.
    pub failed: Option<Failed>,
    /// When the watcher last reloaded by itself (successfully or not).
    pub last_auto_reload_unix: Option<i64>,
    /// `apply_refresh`'s `config` answer for the last reload of any kind:
    /// `reloaded` | `unchanged` | `invalid_kept_previous`.
    pub last_reload_result: Option<String>,
    /// The package records `sync_installed_packages` last saw.
    pub packages_seen: Option<String>,
    /// Each installed package's (version, install time) at
    /// the last sync, to notice a re-install made elsewhere.
    pub package_builds: Option<std::collections::BTreeMap<(String, String), (String, i64)>>,
}

/// What one watcher check did.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tick {
    /// No config file at the path: nothing to compare.
    NoFile,
    /// The file is what is loaded.
    InSync,
    /// The file is the content a reload already failed on.
    AlreadyTried,
    /// A setup step, a send or a config write holds its lock; next tick.
    Busy,
    /// A reload ran; its report.
    Reloaded(Value),
}

/// The restart-only values a process is running with, keyed by the name
/// `requires_restart` uses.
pub(crate) fn restart_only_view(settings: &crate::settings::Settings) -> Value {
    json!({
        "owner": serde_json::to_value(&settings.owner).unwrap_or_default(),
        "tenderly": serde_json::to_value(&settings.tenderly).unwrap_or_default(),
        "mcp.position_index_db": settings.mcp.position_index_db,
        "mcp.audit_log": settings.mcp.audit_log,
    })
}

/// The plain consequence every config `blocking` entry carries.
const NOT_IN_EFFECT: &str = "The running Orbit is still using the settings it had before, so \
                             your recent change isn't in effect.";

impl Service {
    /// The digest of the config file on disk, if there is one.
    fn disk_config_digest(&self) -> Option<String> {
        std::fs::read(self.settings().config_path())
            .ok()
            .map(|b| crate::settings::config_digest(&b))
    }

    /// Held by an in-process config writer from just before it writes
    /// config.toml until its own `apply_refresh` returns. Take it after
    /// MUTATION and `send_lock` when the writer holds those, never before.
    pub(crate) async fn config_write_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.config_write.lock().await
    }

    /// Called by `apply_refresh` after every attempt.
    pub(super) fn record_reload_result(&self, attempted: Option<String>, report: &Value) {
        let mut state = self.inner.config_watch.lock().unwrap();
        let result = report["config"].as_str().unwrap_or("unknown").to_string();
        if result == "invalid_kept_previous" {
            let error = report["error"]
                .as_str()
                .map(crate::redact::no_urls)
                .unwrap_or_default();
            state.failed = Some(Failed {
                digest: attempted,
                error,
                // Failures after the file loaded carry `changed_detected`.
                file_problem: report.get("changed_detected").is_none(),
            });
        } else {
            state.failed = None;
        }
        state.last_reload_result = Some(result);
    }

    /// One watcher check: reload when config.toml changed since it was
    /// loaded, unless that content already failed or a step is in progress.
    pub(crate) async fn config_watch_tick(&self) -> Tick {
        let Some(disk) = self.disk_config_digest() else {
            return Tick::NoFile;
        };
        if self.settings().loaded_digest.as_deref() == Some(disk.as_str()) {
            return Tick::InSync;
        }
        if matches!(
            &self.inner.config_watch.lock().unwrap().failed,
            Some(Failed { digest: Some(d), .. }) if *d == disk
        ) {
            return Tick::AlreadyTried;
        }
        // The module-level lock order, each only tried, never awaited.
        let Ok(_setup_guard) = crate::onboard::setup_scope::MUTATION.try_lock() else {
            return Tick::Busy;
        };
        #[cfg(feature = "write")]
        let send_lock = self.inner.pipeline.read().unwrap().send_lock.clone();
        #[cfg(feature = "write")]
        let Ok(_send_guard) = send_lock.try_lock() else {
            return Tick::Busy;
        };
        let Ok(_write_guard) = self.inner.config_write.try_lock() else {
            return Tick::Busy;
        };
        // Re-read under the locks: the holder that just released them may
        // have written and reloaded this very content.
        let Some(disk) = self.disk_config_digest() else {
            return Tick::NoFile;
        };
        if self.settings().loaded_digest.as_deref() == Some(disk.as_str()) {
            return Tick::InSync;
        }
        let report = self.apply_refresh_from(RefreshSource::Watcher).await;
        // A failure was logged once by `apply_refresh_from`.
        if report["config"] != "invalid_kept_previous" {
            let changed: Vec<&str> = report["changed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            tracing::info!(
                result = report["config"].as_str().unwrap_or("unknown"),
                changed = ?changed,
                requires_restart = ?report["requires_restart"],
                "config watcher: config.toml changed since this Orbit loaded it; reloaded"
            );
        }
        self.inner
            .config_watch
            .lock()
            .unwrap()
            .last_auto_reload_unix = Some(chrono::Utc::now().timestamp());
        Tick::Reloaded(report)
    }

    /// Start the config watcher for this long-running server, from its
    /// startup, in either role. A one-shot CLI never calls it. Returns
    /// whether this call started it: later calls (and calls with no runtime)
    /// start nothing.
    pub fn spawn_config_watch(&self) -> bool {
        {
            let mut state = self.inner.config_watch.lock().unwrap();
            if state.started {
                return false;
            }
            let Ok(_) = tokio::runtime::Handle::try_current() else {
                return false;
            };
            state.started = true;
        }
        let svc = self.clone();
        tokio::spawn(async move {
            loop {
                // The existing interval, re-read so a change to it applies.
                // `.max(1)` is only a busy-loop guard for `poll_interval_s = 0`
                // (checked once a second rather than in a spin); it is not a
                // product interval or threshold.
                let every = svc.settings().mcp.poll_interval_s.max(1);
                tokio::time::sleep(std::time::Duration::from_secs(every)).await;
                svc.config_watch_tick().await;
                // A package install or removal made elsewhere.
                svc.sync_installed_packages().await;
            }
        });
        true
    }

    /// `health_check.config`: whether what is loaded is what is on disk.
    pub(crate) fn config_health(&self) -> Value {
        let state = self.inner.config_watch.lock().unwrap().clone();
        let disk = self.disk_config_digest();
        json!({
            "loaded_digest_matches_disk": disk.is_some()
                && self.settings().loaded_digest == disk,
            "last_auto_reload_unix": state.last_auto_reload_unix,
            "last_reload_result": state.last_reload_result,
        })
    }

    /// `health_check.blocking` entries for a config that is saved but not in
    /// effect: the file did not load, or a restart-only section changed.
    pub(crate) fn config_blocking_entries(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let state = self.inner.config_watch.lock().unwrap().clone();
        let disk = self.disk_config_digest();
        if let Some(failed) = &state.failed
            && disk.is_some()
            && failed.digest == disk
            && self.settings().loaded_digest != disk
        {
            out.push(json!({
                "what": "config",
                "status": "not_loaded",
                "error": failed.error,
                "consequence": NOT_IN_EFFECT,
                "remedy": if failed.file_problem {
                    "The saved settings file has a problem, named in `error`. Fix it there \
                     and save it again: Orbit picks it up by itself."
                } else {
                    "The settings file loaded, but applying it failed for the reason in \
                     `error` (for example a rootfile or a network connection). Fix that, then \
                     call refresh_state."
                },
            }));
        }
        let now = restart_only_view(&self.settings());
        let pending: Vec<&str> = self
            .inner
            .boot_restart_only
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, v)| now.get(k.as_str()) != Some(v))
            .map(|(k, _)| k.as_str())
            .collect();
        if !pending.is_empty() {
            out.push(json!({
                "what": "config",
                "status": "needs_restart",
                "sections": pending,
                "consequence": NOT_IN_EFFECT,
                "remedy": format!(
                    "These saved settings take effect only after a restart: {}. Restart Orbit \
                     (quit and reopen the app that runs it) to apply them.",
                    pending.join(", ")
                ),
            }));
        }
        out
    }

    /// The sentence a config write made from a one-shot CLI call
    /// carries. `None` in a long-running server, which applied it itself.
    pub(crate) fn running_orbit_note(&self) -> Option<String> {
        if self.inner.lock_role.read().unwrap().is_some() {
            return None;
        }
        Some(format!(
            "Saved. A running Orbit app picks up this change by itself within about {} \
             seconds, a little longer while a setup step or a send is running; its \
             health_check shows whether it did.",
            self.settings().mcp.poll_interval_s.max(1)
        ))
    }
}
