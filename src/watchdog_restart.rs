//! Explicit cooperative restart. No PID signals, forced stops or transaction writes.
use crate::{settings::Settings, watchdog_config as config, watchdog_runtime as runtime};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[path = "watchdog_restart_progress.rs"]
pub mod progress;

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RestartArgs {
    pub identity: crate::watchdog_settings::Identity,
    pub expected_revision: String,
    pub expected_rpc_revision: String,
    pub expected_instance_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Instance {
    version: u8,
    pid: u32,
    process_start: String,
    instance_id: String,
    applied_revision: String,
}

/// What a watchdog records about its own service manager, in its own
/// small file (never in `control.json`, which older versions parse strictly).
/// Tied to the process by pid and start token, so a stale file from a crashed
/// run is ignored. Missing or stale means not supervised by this record.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SupervisorRecord {
    pid: u32,
    process_start: String,
    supervisor: String,
}
fn supervisor_file(state: &Path) -> PathBuf {
    path(state, "supervisor.json")
}
fn write_supervisor(state: &Path, instance: &Instance, supervisor: Option<&str>) {
    match supervisor {
        Some(s) => {
            let _ = write(
                &supervisor_file(state),
                &SupervisorRecord {
                    pid: instance.pid,
                    process_start: instance.process_start.clone(),
                    supervisor: s.to_owned(),
                },
            );
        }
        None => {
            let _ = std::fs::remove_file(supervisor_file(state));
        }
    }
}
fn recorded_supervisor(state: &Path, instance: &Instance) -> Option<String> {
    let r = read::<SupervisorRecord>(&supervisor_file(state)).ok()??;
    (r.pid == instance.pid && r.process_start == instance.process_start)
        .then_some(r.supervisor)
        .and_then(managing)
}

/// Some desktops run every app they open as `app-<name>@<random>.service`, new each time (systemd's
/// naming for desktop apps). That is a launcher, not a service that manages what runs in it.
fn is_app_unit(unit: &str) -> bool {
    // The `@` is part of the convention: a service of someone's own may be called `app-orbit.service`.
    unit.starts_with("app-") && unit.contains('@') && unit.ends_with(".service")
}
/// A record by an earlier version may still name such a unit.
fn managing(supervisor: String) -> Option<String> {
    (!unit_of(&supervisor).is_some_and(|u| is_app_unit(&u))).then_some(supervisor)
}

/// Which service manager runs a process, from what that process and
/// its host say about it. The signal is the process's own control group on
/// Linux (a `*.service` unit; a login session `*.scope` is not a supervisor)
/// and the launchd job label the process was started with on macOS
/// (`XPC_SERVICE_NAME`, which is `0` outside launchd and names an app, not a
/// job, for a GUI-started process). Pure, so it is tested with fakes.
pub fn detect_supervisor(
    cgroup: Option<&str>,
    invocation_id: Option<&str>,
    xpc_service_name: Option<&str>,
) -> Option<String> {
    let unit = cgroup.and_then(|text| {
        text.lines().find_map(|line| {
            let leaf = line.rsplit('/').next()?.trim();
            (leaf.ends_with(".service") && leaf.len() > ".service".len()).then(|| leaf.to_owned())
        })
    });
    match unit {
        // The desktop's own unit for an app: nothing there starts the watchdog again.
        Some(unit) if is_app_unit(&unit) => return None,
        Some(unit) => return Some(format!("systemd:{unit}")),
        None if invocation_id.is_some_and(|v| !v.is_empty()) => return Some("systemd".into()),
        None => {}
    }
    xpc_service_name
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "0" && !n.starts_with("application."))
        .map(|n| format!("launchd:{n}"))
}

/// The service manager this very process runs under.
pub fn own_supervisor() -> Option<String> {
    detect_supervisor(
        std::fs::read_to_string("/proc/self/cgroup").ok().as_deref(),
        std::env::var("INVOCATION_ID").ok().as_deref(),
        std::env::var("XPC_SERVICE_NAME").ok().as_deref(),
    )
}
/// What the watchdog process named here recorded about its service manager, running or not.
pub fn supervisor_of(state: &Path, pid: u32, start: &Option<String>) -> Option<String> {
    let r = read::<SupervisorRecord>(&supervisor_file(state)).ok()??;
    (r.pid == pid && Some(&r.process_start) == start.as_ref())
        .then_some(r.supervisor)
        .and_then(managing)
}

/// The service manager of the live watchdog holding this state's
/// runtime lock, `None` when no verified-live watchdog is known or it has
/// no supervisor.
pub fn running_supervisor(state: &Path) -> Option<String> {
    let instance = read::<Instance>(&path(state, "control.json")).ok()??;
    instance.live().then_some(())?;
    recorded_supervisor(state, &instance)
}

/// `restart_watchdog` never starts a second, unsupervised process
/// beside a service manager. The plain answer and its typed data, only when
/// the running watchdog RECORDED a supervisor about itself at start, or
/// watchdog.toml declares one. Nothing else counts: no guessing from where
/// the process happens to live.
pub fn supervised_answer(state: &Path) -> Option<(String, serde_json::Value)> {
    let unit = unit_of(&supervisor(state)?);
    let words = match &unit {
        Some(u) => format!(
            "A service manages the watchdog ({u}). Restart it there; Orbit didn't start a second one."
        ),
        None => {
            "A service manages the watchdog. Restart it there; Orbit didn't start a second one."
                .to_owned()
        }
    };
    Some((
        words,
        serde_json::json!({"code":"supervised","unit":unit,"retry":false}),
    ))
}

/// The service manager of the live watchdog, as it recorded it about
/// itself at start, or as watchdog.toml declares it.
pub fn supervisor(state: &Path) -> Option<String> {
    let instance = read::<Instance>(&path(state, "control.json")).ok()??;
    instance.live().then_some(())?;
    let detected = recorded_supervisor(state, &instance);
    let declared = config::read(&path(state, "watchdog.toml"))
        .ok()
        .and_then(|b| config::parse(&b).ok())
        .and_then(|c| c.supervisor)
        .filter(|d| !d.trim().is_empty());
    detected.or(declared)
}
pub fn unit_of(supervisor: &str) -> Option<String> {
    supervisor
        .split_once(':')
        .map(|(_, u)| u.to_owned())
        .filter(|u| !u.is_empty())
}

/// What a supervised refresh saved, for a retry and for the pending
/// note until the service restarts the watchdog.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshRecord {
    instance: Instance,
    identity: crate::watchdog_settings::Identity,
    before_revision: String,
    after_revision: String,
    rpc_revision: String,
    affected_chains: Vec<String>,
}
fn refresh_file(state: &Path) -> PathBuf {
    path(state, "supervised-refresh.json")
}

/// What a supervised refresh refuses with: the reason, and typed data
/// saying a service runs the watchdog and nothing was written.
pub type SupervisedRefusal = (String, serde_json::Value);

/// `restart_watchdog` on a supervised host. The same checked refresh
/// as a cooperative restart (the exact review, `planned`, the latest Orbit
/// settings, an atomic write of watchdog.toml), but it never stops, signals
/// or spawns a process: the service applies the file when it restarts the
/// watchdog. Refuses before writing when the review does not match, or when
/// the running watchdog is too old to keep running unchanged on its loaded
/// configuration until then.
pub fn refresh_supervised(
    settings: &Settings,
    args: &RestartArgs,
    supervisor: &str,
    current: impl Fn() -> Settings,
) -> Result<serde_json::Value, SupervisedRefusal> {
    let unit = unit_of(supervisor);
    // Orbit never restarts a service-run watchdog itself: the shared
    // refusals say to refresh and try again instead.
    let refuse = |reason: String| -> SupervisedRefusal {
        (
            reason.replace(
                "refresh before restarting",
                "refresh the watchdog settings and try again",
            ),
            serde_json::json!({"code":"supervised","unit":unit,"retry":false,"config_refreshed":false}),
        )
    };
    let state = settings.state_dir();
    let _startup = runtime::StartupLock::acquire(&state).map_err(&refuse)?;
    let config_path = path(&state, "watchdog.toml");
    let before = config::read(&config_path).map_err(&refuse)?;
    let expected = crate::watchdog_settings::scope(settings, &args.identity).map_err(&refuse)?;
    let instance = read::<Instance>(&path(&state, "control.json"))
        .map_err(&refuse)?
        .filter(|i| i.live() && i.instance_id == args.expected_instance_id)
        .ok_or_else(|| {
            refuse("The watchdog process changed since review; refresh before restarting".into())
        })?;
    let cycle = runtime::load(&state)
        .filter(|c| {
            c.live()
                && c.pid == instance.pid
                && c.process_start.as_deref() == Some(instance.process_start.as_str())
        })
        .ok_or_else(|| refuse("Watchdog process evidence is unavailable".into()))?;
    if cycle.restart_hold_version != Some(1) {
        return Err(refuse(format!(
            "This watchdog runs an older Orbit release that can't take new settings while it runs. {} so it runs this release, then check the watchdog settings again and repeat this step. Nothing was changed.",
            restart_step(supervisor, unit.as_deref())
        )));
    }
    let digest = runtime::digest(&before);
    // A retry after the refresh was saved, before the service restarted the
    // watchdog: only the exact file this review wrote, recorded at the time,
    // still covering exactly what the running watchdog covers.
    if digest != args.expected_revision {
        let fresh = current();
        let record = read::<RefreshRecord>(&refresh_file(&state)).ok().flatten();
        let cfg = config::parse(&before).map_err(&refuse)?;
        let same_coverage = cfg.scopes(expected.guardian).is_ok_and(|scopes| {
            scopes.len() == cycle.scopes.len() && scopes.iter().all(|s| cycle.scopes.contains(s))
        });
        if record.is_some_and(|r| {
            r.instance == instance
                && same_identity(&r.identity, &args.identity)
                && r.before_revision == args.expected_revision
                && r.rpc_revision == args.expected_rpc_revision
                && r.after_revision == digest
        }) && cycle.config_digest == args.expected_revision
            && same_coverage
            && fresh.state_dir() == state
            && rpc_metadata(&fresh, Some(&cfg))["current_revision"].as_str()
                == Some(args.expected_rpc_revision.as_str())
            && config::validate_startup_settings(&before, &fresh, expected.guardian).is_ok()
        {
            return Ok(refreshed(args, supervisor, unit.clone(), &digest, true));
        }
    }
    // The same check as a cooperative restart: the live watchdog runs the
    // reviewed file, with exactly its coverage, including this Safe.
    let confirmed = confirmed_instance(&state, &before, &expected).map_err(&refuse)?;
    if confirmed.instance_id != args.expected_instance_id {
        return Err(refuse(
            "The watchdog process changed since review; refresh the watchdog settings and try again".into(),
        ));
    }
    let after = planned(settings, args, &before).map_err(&refuse)?;
    let fresh = current();
    if fresh.state_dir() != state || planned(&fresh, args, &before).map_err(&refuse)? != after {
        return Err(refuse(
            "Orbit scope or RPC settings changed before saving; refresh the review".into(),
        ));
    }
    config::validate_startup_settings(&after, &fresh, expected.guardian).map_err(&refuse)?;
    let changed = after != before;
    // Under a running service only a connections-only change is saved: the
    // watchdog keeps running on what it loaded until the service restarts
    // it. Anything else (coverage, guardian, runtime, detection settings)
    // it would fail on, so nothing is written.
    if changed && !config::restart_only_change(&before, &after) {
        return Err(refuse(
            "This change covers more than the watchdog's network connections, so Orbit didn't save it while the service runs the watchdog. Nothing was changed.".into(),
        ));
    }
    if changed {
        // Recorded first: a retry vouches only for the file this call wrote.
        let affected = rpc_metadata(&fresh, Some(&config::parse(&before).map_err(&refuse)?))
            ["affected_chains"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        write(
            &refresh_file(&state),
            &RefreshRecord {
                instance: confirmed.clone(),
                identity: args.identity.clone(),
                before_revision: args.expected_revision.clone(),
                after_revision: runtime::digest(&after),
                rpc_revision: args.expected_rpc_revision.clone(),
                affected_chains: affected,
            },
        )
        .map_err(&refuse)?;
        config::save_startup(&config_path, Some(&before), &after).map_err(&refuse)?;
    }
    Ok(refreshed(
        args,
        supervisor,
        unit.clone(),
        &runtime::digest(&after),
        changed,
    ))
}

fn restart_step(supervisor: &str, unit: Option<&str>) -> String {
    match unit {
        Some(u) if supervisor.starts_with("systemd") => {
            format!("Restart the service (e.g. systemctl restart {u})")
        }
        Some(u) => format!("Restart the service ({u})"),
        None => "Restart the service that runs the watchdog".into(),
    }
}

fn refreshed(
    args: &RestartArgs,
    supervisor: &str,
    unit: Option<String>,
    desired: &str,
    changed: bool,
) -> serde_json::Value {
    let step = restart_step(supervisor, unit.as_deref());
    let (words, next) = if changed {
        (
            format!(
                "The watchdog's new settings are saved. A service runs it, so Orbit didn't stop it or start a second one. {step} to apply them. Until then the watchdog keeps running with its previous network connections, so don't remove the previous connection or its key yet."
            ),
            format!(
                "{step} to apply them; until then the watchdog keeps running with its previous network connections, so don't remove the previous connection or its key yet. Until the restart, the watchdog settings say a restart is pending; after its first check they show the new settings as applied."
            ),
        )
    } else {
        (
            "The watchdog already runs with these settings; nothing needs restarting.".to_owned(),
            "Nothing to do.".to_owned(),
        )
    };
    serde_json::json!({
        "status":"supervised","code":"supervised","unit":unit,
        "config_refreshed":changed,"desired_revision":desired,
        "restarted":false,"completion_confirmed":false,
        "identity":args.identity,"words":words,"next":next,
    })
}

/// The running watchdog holds new saved settings for its restart.
pub struct PendingRestart {
    /// Networks whose connections change, when this Orbit saved them;
    /// empty when unknown (then every covered network counts).
    pub affected_chains: Vec<String>,
    /// Plain words for the owner, with the step.
    pub note: String,
}

/// A live watchdog reports, in its own cycle, that it holds the
/// saved watchdog.toml for a restart and still runs the previous one.
pub fn pending_restart(state: &Path) -> Option<PendingRestart> {
    let cycle = runtime::load(state).filter(runtime::Cycle::live)?;
    let desired = runtime::digest(&config::read(&path(state, "watchdog.toml")).ok()?);
    if cycle.held_revision.as_deref() != Some(desired.as_str()) || cycle.config_digest == desired {
        return None;
    }
    let affected_chains = read::<RefreshRecord>(&refresh_file(state))
        .ok()
        .flatten()
        .filter(|r| r.after_revision == desired && r.before_revision == cycle.config_digest)
        .map(|r| r.affected_chains)
        .unwrap_or_default();
    let supervisor = supervisor(state);
    let step = match &supervisor {
        Some(s) => restart_step(s, unit_of(s).as_deref()),
        None => "Restart the watchdog".into(),
    };
    Some(PendingRestart {
        affected_chains,
        note: format!(
            "New network connections for the watchdog are saved, but it keeps using the previous ones until it restarts. {step} to start using the new connections. Don't remove the previous connection or its key until then."
        ),
    })
}

/// For health_check. The running watchdog holds the lock outside the
/// supervisor the config declares: nothing restarts it after a crash or a
/// reboot, though the service waits beside it.
pub fn outside_supervisor_note(state: &Path) -> Option<String> {
    let cfg = config::parse(&config::read(&path(state, "watchdog.toml")).ok()?).ok()?;
    let declared = cfg.supervisor.filter(|d| !d.trim().is_empty())?;
    let running = running_supervisor(state);
    if running.as_deref() == Some(declared.as_str()) {
        return None;
    }
    let unit = declared
        .split_once(':')
        .map_or(declared.as_str(), |(_, u)| u);
    Some(format!(
        "The watchdog is running outside its service ({unit}), so nothing restarts it after a crash or a reboot. Stop it and start the service."
    ))
}
impl Instance {
    fn gone(&self) -> bool {
        !crate::single_instance::ProcessStamp {
            pid: self.pid,
            start: Some(self.process_start.clone()),
        }
        .is_live()
    }
    fn live(&self) -> bool {
        self.version == 1
            && crate::single_instance::ProcessStamp {
                pid: self.pid,
                start: Some(self.process_start.clone()),
            }
            .is_verified_live()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    identity: crate::watchdog_settings::Identity,
    instance: Instance,
    before_revision: String,
    after_revision: String,
    rpc_revision: String,
    expires_at: i64,
}

fn path(state: &Path, name: &str) -> PathBuf {
    runtime::directory(state).join(name)
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => serde_json::from_slice(&config::read(path)?)
            .map(Some)
            .map_err(|_| {
                "Watchdog restart metadata is invalid; inspect local runtime state".into()
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Watchdog restart metadata is unavailable".into()),
    }
}
fn write<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    config::save(
        path,
        &serde_json::to_vec(value).map_err(|_| "Could not encode watchdog restart metadata")?,
    )
    .map_err(|_| "Could not save watchdog restart metadata".into())
}

/// Owned by the actual daemon while holding its RuntimeLock.
pub struct DaemonControl {
    state: PathBuf,
    instance: Instance,
}
impl DaemonControl {
    pub fn register(state: &Path, applied_revision: &str) -> Result<Self, String> {
        let stamp = crate::single_instance::ProcessStamp::for_this_process();
        let process_start = stamp
            .start
            .ok_or("This host cannot verify watchdog restart process identity")?;
        let instance = Instance {
            version: 1,
            pid: stamp.pid,
            process_start,
            instance_id: format!("{:032x}", rand::random::<u128>()),
            applied_revision: applied_revision.into(),
        };
        write(&path(state, "control.json"), &instance)?;
        crate::watchdog_autostart::note_ran_here(state);
        // This install's own login unit only started the watchdog; it doesn't manage it.
        let own = format!("systemd:{}", crate::watchdog_autostart::unit_name(state));
        write_supervisor(
            state,
            &instance,
            own_supervisor().filter(|s| *s != own).as_deref(),
        );
        Ok(Self {
            state: state.into(),
            instance,
        })
    }

    /// Call only between fully persisted poll/action attempts, never during a send.
    pub fn stop_requested(&mut self, applied_revision: &str) -> Result<bool, String> {
        if self.instance.applied_revision != applied_revision {
            self.instance.applied_revision = applied_revision.into();
            write(&path(&self.state, "control.json"), &self.instance)?;
        }
        let Some(request) = read::<Request>(&path(&self.state, "restart-request.json"))? else {
            return Ok(false);
        };
        if request.instance != self.instance
            || request.before_revision != applied_revision
            || request.expires_at < chrono::Utc::now().timestamp()
        {
            return Ok(false);
        }
        write(&path(&self.state, "restart-ack.json"), &request)?;
        Ok(true)
    }
}

impl Drop for DaemonControl {
    /// Clean exit removes the supervisor record; a crash leaves a stale one
    /// that the pid and start token already ignore.
    fn drop(&mut self) {
        if recorded_supervisor(&self.state, &self.instance).is_some() {
            let _ = std::fs::remove_file(supervisor_file(&self.state));
        }
    }
}

/// Test hook: this process registers as a watchdog run by `supervisor`.
#[cfg(test)]
pub(crate) fn register_supervised_for_test(state: &Path, supervisor: Option<&str>) {
    let control = DaemonControl::register(state, "digest").unwrap();
    write_supervisor(state, &control.instance, supervisor);
    std::mem::forget(control);
}

/// Digest stays server-side-derived; raw endpoint lists never enter the response.
pub fn rpc_metadata(
    settings: &Settings,
    cfg: Option<&config::WatchdogConfig>,
) -> serde_json::Value {
    let Some(cfg) = cfg else {
        return serde_json::json!({"status":"unavailable","affected_chains":[],"current_revision":null});
    };
    let mut current = std::collections::BTreeMap::new();
    let mut affected = std::collections::BTreeSet::new();
    for scope in cfg.machines.values() {
        let Some(urls) = settings.rpc_urls.get(&scope.chain).map(|v| v.list()) else {
            return serde_json::json!({"status":"unavailable","affected_chains":[scope.chain],"current_revision":null});
        };
        if urls.is_empty() || urls.iter().any(|v| v.trim().is_empty()) {
            return serde_json::json!({"status":"unavailable","affected_chains":[scope.chain],"current_revision":null});
        }
        if cfg.rpc_urls.get(&scope.chain).map(|v| v.list()) != Some(urls.clone()) {
            affected.insert(scope.chain.clone());
        }
        current.insert(scope.chain.clone(), urls);
    }
    let revision = runtime::digest(&serde_json::to_vec(&current).expect("string map"));
    serde_json::json!({"status":if affected.is_empty(){"matches"}else{"restart_required"},"affected_chains":affected,"current_revision":revision})
}

fn confirmed_instance(
    state: &Path,
    before: &[u8],
    expected: &runtime::Scope,
) -> Result<Instance, String> {
    let instance = read::<Instance>(&path(state, "control.json"))?
        .ok_or("The watchdog does not expose controlled restart; update that process before using this action")?;
    let cycle = runtime::load(state).ok_or("Watchdog process evidence is unavailable")?;
    let cfg = config::parse(before)?;
    let scopes = cfg.scopes(expected.guardian)?;
    if !instance.live()
        || !cycle.live()
        || cycle.pid != instance.pid
        || cycle.process_start.as_deref() != Some(instance.process_start.as_str())
        || cycle.config_digest != runtime::digest(before)
        || instance.applied_revision != cycle.config_digest
        || cycle.scopes.len() != scopes.len()
        || !scopes.contains(expected)
        || scopes.iter().any(|s| !cycle.scopes.contains(s))
    {
        return Err("Watchdog process, applied configuration or exact coverage is unverified; refresh before restarting".into());
    }
    Ok(instance)
}

/// A review as `restart_watchdog` takes it on the wire: the Safe named
/// flat (`safe`, `expected_safe`, `expected_chain_id`) beside the three
/// revisions, so an agent passing it verbatim is never refused for the older
/// nested `identity` shape.
pub fn flat_review(args: &RestartArgs) -> serde_json::Value {
    serde_json::json!({
        "safe": args.identity.safe,
        "expected_safe": args.identity.expected_safe,
        "expected_chain_id": args.identity.expected_chain_id,
        "expected_revision": args.expected_revision,
        "expected_rpc_revision": args.expected_rpc_revision,
        "expected_instance_id": args.expected_instance_id,
    })
}

pub fn review(
    settings: &Settings,
    identity: &crate::watchdog_settings::Identity,
    before: Option<&[u8]>,
) -> serde_json::Value {
    let result = (|| -> Result<RestartArgs, String> {
        let expected = crate::watchdog_settings::scope(settings, identity)?;
        let before = before.ok_or("Watchdog is not configured")?;
        let cfg = config::parse(before)?;
        let instance = confirmed_instance(&settings.state_dir(), before, &expected)?;
        let rpc = rpc_metadata(settings, Some(&cfg));
        let rpc_revision = rpc["current_revision"]
            .as_str()
            .ok_or("Current RPC settings are unavailable")?;
        let args = RestartArgs {
            identity: identity.clone(),
            expected_revision: runtime::digest(before),
            expected_rpc_revision: rpc_revision.into(),
            expected_instance_id: instance.instance_id,
        };
        planned(settings, &args, before)?;
        Ok(args)
    })();
    match result {
        // `review` keeps its nested identity (the owner page checks and
        // stores it); `call_args` is the same review as restart_watchdog takes
        // it, for an agent to pass verbatim.
        Ok(review) => serde_json::json!({"available":true,"review":review,
            "call_args":flat_review(&review),"reason":null}),
        Err(reason) => match resume_review(settings, identity, before) {
            Some(review) => serde_json::json!({"available":true,"review":review,
                "call_args":flat_review(&review),"resuming":true,"reason":null}),
            None => serde_json::json!({"available":false,"review":null,"reason":reason}),
        },
    }
}

fn same_identity(
    a: &crate::watchdog_settings::Identity,
    b: &crate::watchdog_settings::Identity,
) -> bool {
    a.safe == b.safe
        && a.expected_safe == b.expected_safe
        && a.expected_chain_id == b.expected_chain_id
}
fn ack_matches(request: &Request, ack: &Request) -> bool {
    request.id == ack.id
        && request.instance == ack.instance
        && request.before_revision == ack.before_revision
        && request.after_revision == ack.after_revision
        && request.rpc_revision == ack.rpc_revision
        && same_identity(&request.identity, &ack.identity)
}
fn resume_review(
    settings: &Settings,
    identity: &crate::watchdog_settings::Identity,
    before: Option<&[u8]>,
) -> Option<RestartArgs> {
    let before = before?;
    let state = settings.state_dir();
    let request = read::<Request>(&path(&state, "restart-request.json")).ok()??;
    let ack = read::<Request>(&path(&state, "restart-ack.json")).ok()??;
    if !same_identity(&request.identity, identity)
        || !ack_matches(&request, &ack)
        || !request.instance.gone()
        || crate::watchdog_autostart::turned_off(&state).is_some()
    {
        return None;
    }
    let cfg = config::parse(before).ok()?;
    let expected = crate::watchdog_settings::scope(settings, identity).ok()?;
    let digest = runtime::digest(before);
    if (digest != request.before_revision && digest != request.after_revision)
        || rpc_metadata(settings, Some(&cfg))["current_revision"].as_str()
            != Some(request.rpc_revision.as_str())
    {
        return None;
    }
    let args = RestartArgs {
        identity: identity.clone(),
        expected_revision: request.before_revision,
        expected_rpc_revision: request.rpc_revision,
        expected_instance_id: request.instance.instance_id,
    };
    if digest == request.after_revision {
        config::validate_startup_settings(before, settings, expected.guardian).ok()?;
    } else {
        planned(settings, &args, before).ok()?;
    }
    Some(args)
}

fn planned(settings: &Settings, args: &RestartArgs, before: &[u8]) -> Result<Vec<u8>, String> {
    let expected = crate::watchdog_settings::scope(settings, &args.identity)?;
    let cfg = config::parse(before)?;
    if runtime::digest(before) != args.expected_revision
        || rpc_metadata(settings, Some(&cfg))["current_revision"].as_str()
            != Some(args.expected_rpc_revision.as_str())
    {
        return Err(
            "Watchdog configuration or RPC review changed; refresh before restarting".into(),
        );
    }
    let destination = &settings.machines[&args.identity.safe];
    let next = config::startup_config(
        Some(before),
        before,
        &args.identity.safe,
        destination,
        &settings.machines,
        &settings.rpc_urls,
    )?;
    config::validate_startup_settings(&next, settings, expected.guardian)?;
    Ok(next)
}

/// A known cooperative exit is not an unknown legacy heartbeat. RuntimeLock
/// must still be acquired by startup before any configuration or launch action.
pub fn acknowledged_stop(state: &Path) -> bool {
    let Ok(Some(request)) = read::<Request>(&path(state, "restart-request.json")) else {
        return false;
    };
    let Ok(Some(ack)) = read::<Request>(&path(state, "restart-ack.json")) else {
        return false;
    };
    let Some(cycle) = runtime::load(state) else {
        return false;
    };
    let stamp = crate::single_instance::ProcessStamp {
        pid: request.instance.pid,
        start: Some(request.instance.process_start.clone()),
    };
    ack_matches(&request, &ack)
        && !stamp.is_live()
        && cycle.pid == stamp.pid
        && cycle.process_start == stamp.start
        && cycle.config_digest == request.before_revision
        && config::read(&path(state, "watchdog.toml")).is_ok_and(|bytes| {
            let digest = runtime::digest(&bytes);
            digest == request.before_revision || digest == request.after_revision
        })
}

/// Asks the running watchdog to stop between two polls, never while it sends, and waits until it is
/// gone. The caller holds the startup lock. If it doesn't stop, the request is taken back.
pub(crate) fn stop_running(state: &Path, polls: u32) -> Result<(), String> {
    const STILL_ON: &str =
        "Protection is still running: it didn't stop in time. Nothing was turned off; try again.";
    let bytes = config::read(&path(state, "watchdog.toml"))?;
    let cfg = config::parse(&bytes)?;
    let (name, machine) = cfg.machines.iter().next().ok_or(STILL_ON)?;
    let instance = read::<Instance>(&path(state, "control.json"))?
        .filter(Instance::live)
        .ok_or("The running watchdog can't be asked to stop. Nothing was turned off.")?;
    let request = Request {
        id: format!("{:032x}", rand::random::<u128>()),
        identity: crate::watchdog_settings::Identity {
            safe: name.clone(),
            expected_safe: machine.safe,
            expected_chain_id: crate::chain::chain_id_for(&machine.chain).unwrap_or_default(),
        },
        before_revision: instance.applied_revision.clone(),
        after_revision: instance.applied_revision.clone(),
        // Matches no connections, so this is never taken for a restart to finish.
        rpc_revision: String::new(),
        expires_at: chrono::Utc::now().timestamp() + 300,
        instance,
    };
    let (asked, answered) = (
        path(state, "restart-request.json"),
        path(state, "restart-ack.json"),
    );
    let gone = |polls: u32| {
        (0..polls).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(250));
            !request.instance.live()
        })
    };
    write(&asked, &request)?;
    let mut stopped = gone(polls);
    if !stopped {
        std::fs::remove_file(&asked).map_err(|e| e.to_string())?;
        // It may have agreed just before the request was taken back.
        let agreed = read::<Request>(&answered)?.is_some_and(|a| ack_matches(&request, &a));
        stopped = agreed && gone(polls);
    }
    if !stopped {
        return Err(STILL_ON.into());
    }
    let _ = std::fs::remove_file(asked);
    let _ = std::fs::remove_file(answered);
    Ok(())
}

/// [`ask_to_stop`]'s refusal while a turn-off is under way.
pub const TURNING_OFF: &str = "Protection is being turned off. Nothing was changed.";

/// What came of asking for a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// The request is valid until then.
    Until(i64),
    /// This restart is over: another process runs already.
    Over,
}
/// Whether another process than `old` has registered here and runs.
fn another_runs(state: &Path, old: &Instance) -> bool {
    read::<Instance>(&path(state, "control.json"))
        .ok()
        .flatten()
        .is_some_and(|i| i.instance_id != old.instance_id && i.live())
}
/// A turn-off whose command ended early: `instance` was asked to stop for it and still may, or has
/// agreed to.
fn turning_off(state: &Path, instance_id: &str) -> Result<bool, String> {
    if crate::watchdog_autostart::turned_off(state).is_none() {
        return Ok(false);
    }
    let now = chrono::Utc::now().timestamp();
    let for_it = |r: &Request| r.instance.instance_id == instance_id && r.rpc_revision.is_empty();
    let asked = read::<Request>(&path(state, "restart-request.json"))?
        .is_some_and(|r| for_it(&r) && r.expires_at >= now);
    let agreed = read::<Request>(&path(state, "restart-ack.json"))?.is_some_and(|r| for_it(&r));
    Ok(asked || agreed)
}

/// Asks the exact reviewed process to stop between two polls. Holds the startup lock only to ask, so
/// protection can still be turned off while it is waited for. The same review again asks nothing
/// new and doesn't make the wait longer.
pub fn ask_to_stop(
    settings: &Settings,
    args: &RestartArgs,
    current: impl Fn() -> Settings,
) -> Result<Asked, String> {
    let state = settings.state_dir();
    let _startup = runtime::StartupLock::acquire(&state)?;
    if turning_off(&state, &args.expected_instance_id)? {
        return Err(TURNING_OFF.into());
    }
    let config_path = path(&state, "watchdog.toml");
    let before = config::read(&config_path)?;
    let expected = crate::watchdog_settings::scope(settings, &args.identity)?;
    let request_path = path(&state, "restart-request.json");
    let prior = read::<Request>(&request_path)?
        .into_iter()
        .chain(progress::request(&state))
        .find(|r| is_for(r, args));
    if let Some(prior) = &prior {
        // It has stopped: only its start is left. A new process is never stopped for an old review.
        if prior.instance.gone() {
            if another_runs(&state, &prior.instance) {
                return Ok(Asked::Over);
            }
            check_reviewed(settings, args, &before, &prior.after_revision)?;
            progress::ask_again(&state, prior)?;
            return Ok(Asked::Until(prior.expires_at));
        }
        if progress::is_open(&state) && progress::request(&state).is_some_and(|r| r.id == prior.id)
        {
            return Ok(Asked::Until(prior.expires_at));
        }
    }
    let after = planned(settings, args, &before)?;
    let instance = confirmed_instance(&state, &before, &expected)?;
    if instance.instance_id != args.expected_instance_id {
        return Err("The watchdog process changed since review; refresh before restarting".into());
    }
    let fresh = current();
    if fresh.state_dir() != state || planned(&fresh, args, &before)? != after {
        return Err("Orbit scope or RPC settings changed before requesting restart".into());
    }
    if config::read(&config_path)? != before {
        return Err("Watchdog configuration changed before restart; refresh the review".into());
    }
    // It runs and the person wants it running, so a mark left behind doesn't count.
    crate::watchdog_autostart::clear_turned_off(&state)?;
    let request = Request {
        id: format!("{:032x}", rand::random::<u128>()),
        identity: args.identity.clone(),
        instance,
        before_revision: args.expected_revision.clone(),
        after_revision: runtime::digest(&after),
        rpc_revision: args.expected_rpc_revision.clone(),
        // Running out is not permission to kill or duplicate.
        expires_at: chrono::Utc::now().timestamp() + 300,
    };
    progress::begin(&state, &request)?;
    write(&request_path, &request)?;
    Ok(Asked::Until(request.expires_at))
}
fn is_for(r: &Request, args: &RestartArgs) -> bool {
    r.instance.instance_id == args.expected_instance_id
        && r.before_revision == args.expected_revision
        && r.rpc_revision == args.expected_rpc_revision
        && same_identity(&r.identity, &args.identity)
}

/// Whether the reviewed process has stopped and no other runs.
pub fn has_stopped(state: &Path) -> bool {
    progress::request(state).is_some_and(|r| r.instance.gone())
        && runtime::RuntimeLock::claim_for_start(state).is_ok()
}

/// The saved settings are the reviewed ones, or become them; returns those to save.
fn check_reviewed(
    settings: &Settings,
    args: &RestartArgs,
    before: &[u8],
    after_revision: &str,
) -> Result<Option<Vec<u8>>, String> {
    if runtime::digest(before) == after_revision {
        let expected = crate::watchdog_settings::scope(settings, &args.identity)?;
        let cfg = config::parse(before)?;
        if rpc_metadata(settings, Some(&cfg))["current_revision"].as_str()
            != Some(args.expected_rpc_revision.as_str())
        {
            return Err(
                "RPC settings changed after restart; review the current configuration".into(),
            );
        }
        config::validate_startup_settings(before, settings, expected.guardian)?;
        return Ok(None);
    }
    let after = planned(settings, args, before)?;
    if runtime::digest(&after) != after_revision {
        return Err("Prepared restart changed; refresh the review".into());
    }
    Ok(Some(after))
}

/// Saves the reviewed settings after the old process stopped. The caller keeps both locks up to the
/// start.
pub fn save_reviewed(
    settings: &Settings,
    args: &RestartArgs,
    _startup: &runtime::StartupLock,
    _runtime: &runtime::RuntimeLock,
) -> Result<(), String> {
    let state = settings.state_dir();
    let request = progress::request(&state)
        .filter(|r| is_for(r, args))
        .ok_or("No restart with this review is known here; refresh the review")?;
    let config_path = path(&state, "watchdog.toml");
    let before = config::read(&config_path)?;
    if let Some(after) = check_reviewed(settings, args, &before, &request.after_revision)? {
        progress::keep_earlier(&state, &before)?;
        config::save_startup(&config_path, Some(&before), &after)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::Address;
    fn fixture(state: &Path) -> (Settings, crate::watchdog_settings::Identity, Vec<u8>) {
        let guardian = Address::repeat_byte(3);
        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "safes":{
                "source":{"chain":"base","safe":Address::repeat_byte(1),"module":Address::repeat_byte(2),"guardian_address":guardian},
                "destination":{"chain":"ethereum","safe":Address::repeat_byte(4),"module":Address::repeat_byte(5),"guardian_address":guardian}
            },"rpc_urls":{"base":["http://127.0.0.1:1/private-canary","http://127.0.0.1:2"],"ethereum":"http://127.0.0.1:3"}
        })).unwrap();
        settings.state_dir = Some(state.into());
        let body = crate::onboard::working_kit::render_watchdog_toml(
            &settings.rpc_urls,
            &settings
                .machines
                .iter()
                .map(|(n, m)| (n.clone(), m.chain.clone(), m.module, m.safe))
                .collect::<Vec<_>>(),
            &state.join("keystore/guardian.json"),
        );
        let bytes = format!(
            "state_dir = {}\n{}",
            serde_json::to_string(&state.to_string_lossy()).unwrap(),
            body
        )
        .into_bytes();
        let identity = crate::watchdog_settings::Identity {
            safe: "source".into(),
            expected_safe: Address::repeat_byte(1),
            expected_chain_id: 8453,
        };
        (settings, identity, bytes)
    }
    #[test]
    fn rpc_metadata_is_private_and_order_sensitive() {
        let dir = tempfile::tempdir().unwrap();
        let (mut settings, identity, before) = fixture(dir.path());
        let cfg = config::parse(&before).unwrap();
        let initial = rpc_metadata(&settings, Some(&cfg));
        assert_eq!(initial["status"], "matches");
        assert!(!initial.to_string().contains("private-canary"));
        settings.rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::Many(vec![
                "http://127.0.0.1:2".into(),
                "http://127.0.0.1:1/private-canary".into(),
            ]),
        );
        let changed = rpc_metadata(&settings, Some(&cfg));
        assert_eq!(changed["status"], "restart_required");
        assert_ne!(initial["current_revision"], changed["current_revision"]);
        assert_eq!(changed["affected_chains"], serde_json::json!(["base"]));
        assert!(!changed.to_string().contains("http"));
        assert_eq!(
            review(&settings, &identity, Some(&before))["available"],
            false
        );
        settings.rpc_urls.remove("ethereum");
        assert_eq!(rpc_metadata(&settings, Some(&cfg))["status"], "unavailable");
        assert_eq!(rpc_metadata(&settings, None)["status"], "unavailable");
    }
    #[test]
    fn cooperative_control_refuses_wrong_instance_digest_and_expired_request() {
        let dir = tempfile::tempdir().unwrap();
        let mut control = DaemonControl::register(dir.path(), "digest").unwrap();
        let valid = Request {
            id: "reviewed".into(),
            identity: fixture(dir.path()).1,
            instance: control.instance.clone(),
            before_revision: "digest".into(),
            after_revision: "next".into(),
            rpc_revision: "rpc".into(),
            expires_at: chrono::Utc::now().timestamp() + 30,
        };
        for mut wrong in [valid.clone(), valid.clone(), valid.clone()]
            .into_iter()
            .enumerate()
        {
            match wrong.0 {
                0 => wrong.1.instance.instance_id = "another".into(),
                1 => wrong.1.before_revision = "old".into(),
                _ => wrong.1.expires_at = 0,
            }
            write(&path(dir.path(), "restart-request.json"), &wrong.1).unwrap();
            assert!(!control.stop_requested("digest").unwrap());
            assert!(!path(dir.path(), "restart-ack.json").exists());
        }
        write(&path(dir.path(), "restart-request.json"), &valid).unwrap();
        assert!(control.stop_requested("digest").unwrap());
        assert!(!acknowledged_stop(dir.path()));
    }
    #[test]
    fn review_refuses_legacy_wrong_process_and_wrong_scope() {
        let dir = tempfile::tempdir().unwrap();
        let (settings, identity, before) = fixture(dir.path());
        let mut control = DaemonControl::register(dir.path(), &runtime::digest(&before)).unwrap();
        let scopes = config::parse(&before)
            .unwrap()
            .scopes(Address::repeat_byte(3))
            .unwrap();
        runtime::record(dir.path(), &runtime::digest(&before), scopes.clone(), None).unwrap();
        assert_eq!(
            review(&settings, &identity, Some(&before))["available"],
            true
        );
        control.instance.process_start = "not-current".into();
        write(&path(dir.path(), "control.json"), &control.instance).unwrap();
        assert_eq!(
            review(&settings, &identity, Some(&before))["available"],
            false
        );
        let control = DaemonControl::register(dir.path(), &runtime::digest(&before)).unwrap();
        runtime::record(
            dir.path(),
            &runtime::digest(&before),
            vec![scopes[0].clone()],
            None,
        )
        .unwrap();
        assert_eq!(
            review(&settings, &identity, Some(&before))["available"],
            false
        );
        let mut legacy = control.instance.clone();
        legacy.version = 0;
        write(&path(dir.path(), "control.json"), &legacy).unwrap();
        assert_eq!(
            review(&settings, &identity, Some(&before))["available"],
            false
        );
    }

    #[test]
    fn supervisor_detection_reads_units_not_sessions() {
        let svc = "0::/system.slice/orbit-watchdog.service\n";
        assert_eq!(
            detect_supervisor(Some(svc), None, None).as_deref(),
            Some("systemd:orbit-watchdog.service")
        );
        let user =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/orbit-watchdog.service\n";
        assert_eq!(
            detect_supervisor(Some(user), None, None).as_deref(),
            Some("systemd:orbit-watchdog.service")
        );
        let session = "0::/user.slice/user-1000.slice/session-3.scope\n";
        assert_eq!(detect_supervisor(Some(session), None, None), None);
        assert_eq!(detect_supervisor(None, None, Some("0")), None);
        assert_eq!(
            detect_supervisor(None, None, Some("application.com.example.App.1.2")),
            None
        );
        assert_eq!(
            detect_supervisor(None, None, Some("ch.dialectic.watchdog")).as_deref(),
            Some("launchd:ch.dialectic.watchdog")
        );
    }

    #[test]
    fn supervised_watchdog_gets_the_plain_answer_and_unsupervised_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut control = DaemonControl::register(dir.path(), "digest").unwrap();
        // No record and no declaration (a plain Mac, or a stray watchdog in
        // some other unit): not supervised.
        write_supervisor(dir.path(), &control.instance, None);
        assert!(supervised_answer(dir.path()).is_none());
        write_supervisor(
            dir.path(),
            &control.instance,
            Some("systemd:orbit-watchdog.service"),
        );
        let (words, data) = supervised_answer(dir.path()).expect("supervised");
        assert!(words.contains("A service manages the watchdog"), "{words}");
        assert!(words.contains("orbit-watchdog.service"), "{words}");
        assert_eq!(data["code"], "supervised");
        assert_eq!(data["unit"], "orbit-watchdog.service");
        assert_eq!(data["retry"], false);
        // A dead holder is not a supervised watchdog.
        control.instance.process_start = "not-current".into();
        write(&path(dir.path(), "control.json"), &control.instance).unwrap();
        assert!(supervised_answer(dir.path()).is_none());
    }

    #[test]
    fn a_declared_supervisor_means_supervised() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _, before) = fixture(dir.path());
        let declared = format!(
            "supervisor = \"systemd:orbit-watchdog.service\"\n{}",
            String::from_utf8(before).unwrap()
        );
        std::fs::create_dir_all(runtime::directory(dir.path())).unwrap();
        std::fs::write(path(dir.path(), "watchdog.toml"), declared).unwrap();
        let control = DaemonControl::register(dir.path(), "digest").unwrap();
        write_supervisor(dir.path(), &control.instance, None);
        let (_, data) = supervised_answer(dir.path()).expect("declared");
        assert_eq!(data["code"], "supervised");
        assert_eq!(data["unit"], "orbit-watchdog.service");
    }

    #[test]
    fn health_flags_a_watchdog_outside_its_declared_supervisor() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _, before) = fixture(dir.path());
        let declared = format!(
            "supervisor = \"systemd:orbit-watchdog.service\"\n{}",
            String::from_utf8(before.clone()).unwrap()
        );
        std::fs::create_dir_all(runtime::directory(dir.path())).unwrap();
        std::fs::write(path(dir.path(), "watchdog.toml"), declared).unwrap();
        let control = DaemonControl::register(dir.path(), "digest").unwrap();
        write_supervisor(dir.path(), &control.instance, None);
        let note = outside_supervisor_note(dir.path()).expect("flagged");
        assert!(note.contains("outside its service"), "{note}");
        write_supervisor(
            dir.path(),
            &control.instance,
            Some("systemd:orbit-watchdog.service"),
        );
        assert!(outside_supervisor_note(dir.path()).is_none());
        // No declaration, no flag.
        std::fs::write(path(dir.path(), "watchdog.toml"), &before).unwrap();
        write_supervisor(dir.path(), &control.instance, None);
        assert!(outside_supervisor_note(dir.path()).is_none());
    }

    /// A supervised, running watchdog with its applied file, and the
    /// exact review taken after the owner recorded a new connection for base.
    fn supervised_with_new_rpc(
        state: &Path,
    ) -> (
        Settings,
        crate::watchdog_settings::Identity,
        Vec<u8>,
        RestartArgs,
    ) {
        let (settings, identity, before) = fixture(state);
        supervised_running(state, settings, identity, before)
    }
    type Running = (
        Settings,
        crate::watchdog_settings::Identity,
        Vec<u8>,
        RestartArgs,
    );
    fn supervised_running(
        state: &Path,
        mut settings: Settings,
        identity: crate::watchdog_settings::Identity,
        before: Vec<u8>,
    ) -> Running {
        std::fs::create_dir_all(runtime::directory(state)).unwrap();
        std::fs::write(path(state, "watchdog.toml"), &before).unwrap();
        let control = DaemonControl::register(state, &runtime::digest(&before)).unwrap();
        write_supervisor(state, &control.instance, Some(UNIT));
        std::mem::forget(control);
        let scopes = config::parse(&before)
            .unwrap()
            .scopes(Address::repeat_byte(3))
            .unwrap();
        runtime::record(state, &runtime::digest(&before), scopes, None).unwrap();
        settings.rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::Many(vec![
                "http://127.0.0.1:9/new-paid".into(),
                "http://127.0.0.1:2".into(),
            ]),
        );
        let reviewed = review(&settings, &identity, Some(&before));
        assert_eq!(reviewed["available"], true, "{reviewed}");
        let args: RestartArgs = serde_json::from_value(reviewed["review"].clone()).unwrap();
        (settings, identity, before, args)
    }
    const UNIT: &str = "systemd:s2-orbit-watchdog.service";
    fn untouched_process(state: &Path) {
        assert!(!path(state, "restart-request.json").exists());
        assert!(!path(state, "restart-ack.json").exists());
    }

    #[tokio::test]
    async fn a_live_supervised_watchdog_gets_the_reviewed_file_and_is_never_stopped_or_spawned() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let (settings, identity, before, args) = supervised_with_new_rpc(state);
        // The unit is running: a live, verified instance (the unit is never
        // stopped first).
        assert!(supervised_answer(state).is_some());
        assert_eq!(supervisor(state).as_deref(), Some(UNIT));
        let control_before = std::fs::read(path(state, "control.json")).unwrap();
        let answer = refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap();
        assert_eq!(answer["code"], "supervised");
        assert_eq!(answer["unit"], "s2-orbit-watchdog.service");
        assert_eq!(answer["config_refreshed"], true);
        assert_eq!(answer["restarted"], false);
        let next = answer["next"].as_str().unwrap();
        assert!(
            next.contains("systemctl restart s2-orbit-watchdog.service"),
            "{next}"
        );
        assert!(!answer.to_string().contains("http"), "{answer}");
        for text in [next, answer["words"].as_str().unwrap()] {
            assert!(text.contains("previous network connections"), "{text}");
        }
        let after = std::fs::read(path(state, "watchdog.toml")).unwrap();
        assert_ne!(after, before);
        assert!(String::from_utf8_lossy(&after).contains("new-paid"));
        assert_eq!(answer["desired_revision"], runtime::digest(&after));
        config::validate_startup_settings(&after, &settings, Address::repeat_byte(3)).unwrap();
        // No stop request, no ack, the process record unchanged.
        untouched_process(state);
        assert_eq!(
            std::fs::read(path(state, "control.json")).unwrap(),
            control_before
        );
        // The running watchdog re-reads the file each cycle. Its live reload
        // refuses a connection change (an older watchdog fails its cycle on
        // it); this one keeps running on what it loaded.
        assert!(config::validate_reload(&before, &after).is_err());
        assert!(config::restart_only_change(&before, &after));
        // The same call again (a retry before the service restart) is the
        // same answer and leaves the saved file as it is.
        let again = refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap();
        assert_eq!(again["config_refreshed"], true);
        assert_eq!(std::fs::read(path(state, "watchdog.toml")).unwrap(), after);
        untouched_process(state);
        // The service restarts the watchdog: it loads the new file, and the
        // settings read shows applied = desired with the new connection.
        // The running watchdog holds the saved file and says so in its
        // cycle; the settings read and health say a restart is pending, and
        // the connections don't read `matches` until it is applied.
        let scopes0 = config::parse(&before)
            .unwrap()
            .scopes(Address::repeat_byte(3))
            .unwrap();
        runtime::record_cycle_status_held(
            state,
            &runtime::digest(&before),
            scopes0.clone(),
            None,
            scopes0,
            vec![],
            vec![],
            Some(runtime::digest(&after)),
        )
        .unwrap();
        let pending = crate::watchdog_settings::overview(&settings, &identity).unwrap();
        assert_eq!(pending["application"], "restart_pending");
        assert_eq!(pending["rpc_settings"]["status"], "restart_pending");
        assert_eq!(
            pending["rpc_settings"]["affected_chains"],
            serde_json::json!(["base"])
        );
        let note = pending["next"].as_str().unwrap();
        assert!(
            note.contains("systemctl restart s2-orbit-watchdog.service"),
            "{note}"
        );
        assert!(
            note.contains("Don't remove the previous connection"),
            "{note}"
        );
        assert!(crate::watchdog_settings::running_with_previous_rpc(
            &settings, "base"
        ));
        assert!(!crate::watchdog_settings::running_with_previous_rpc(
            &settings, "ethereum"
        ));
        assert_eq!(pending_restart(state).unwrap().note, note);
        let control = DaemonControl::register(state, &runtime::digest(&after)).unwrap();
        write_supervisor(state, &control.instance, Some(UNIT));
        let scopes = config::parse(&after)
            .unwrap()
            .scopes(Address::repeat_byte(3))
            .unwrap();
        runtime::record(state, &runtime::digest(&after), scopes, None).unwrap();
        let applied = crate::watchdog_settings::overview(&settings, &identity).unwrap();
        assert_eq!(applied["application"], "applied");
        assert_eq!(applied["desired_revision"], applied["applied_revision"]);
        assert_eq!(applied["rpc_settings"]["status"], "matches");
        assert!(pending_restart(state).is_none());
        assert_eq!(
            applied["rpc_settings"]["current_revision"],
            args.expected_rpc_revision.as_str()
        );
    }

    #[tokio::test]
    async fn a_supervised_refresh_refuses_a_changed_review_before_writing() {
        for wrong in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let state = dir.path();
            let (settings, _, before, mut args) = supervised_with_new_rpc(state);
            match wrong {
                0 => args.expected_revision = "stale".into(),
                1 => args.expected_rpc_revision = "stale".into(),
                _ => args.expected_instance_id = "another".into(),
            }
            let (words, data) =
                refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap_err();
            assert!(words.contains("refresh"), "{words}");
            assert!(!words.contains("before restarting"), "{words}");
            assert_eq!(data["code"], "supervised");
            assert_eq!(data["config_refreshed"], false);
            assert_eq!(std::fs::read(path(state, "watchdog.toml")).unwrap(), before);
            untouched_process(state);
        }
    }

    /// The restart step names the service the way its manager does.
    #[test]
    fn the_restart_step_names_systemd_launchd_or_just_the_service() {
        assert_eq!(
            restart_step(UNIT, unit_of(UNIT).as_deref()),
            "Restart the service (e.g. systemctl restart s2-orbit-watchdog.service)"
        );
        let launchd = "launchd:ch.dialectic.watchdog";
        assert_eq!(
            restart_step(launchd, unit_of(launchd).as_deref()),
            "Restart the service (ch.dialectic.watchdog)"
        );
        assert_eq!(unit_of("systemd"), None);
        assert_eq!(
            restart_step("systemd", None),
            "Restart the service that runs the watchdog"
        );
        let args = RestartArgs {
            identity: fixture(tempfile::tempdir().unwrap().path()).1,
            expected_revision: "a".into(),
            expected_rpc_revision: "b".into(),
            expected_instance_id: "c".into(),
        };
        let answer = refreshed(&args, launchd, unit_of(launchd), "d", true);
        assert!(
            answer["words"]
                .as_str()
                .unwrap()
                .contains("Restart the service (ch.dialectic.watchdog) to apply them"),
            "{answer}"
        );
        let answer = refreshed(&args, "systemd", None, "d", true);
        assert!(
            answer["next"]
                .as_str()
                .unwrap()
                .starts_with("Restart the service that runs the watchdog to apply them"),
            "{answer}"
        );
    }

    /// A retry vouches only for the file the refresh wrote. A file
    /// changed after the save (fewer Safes, another guardian) is refused.
    #[tokio::test]
    async fn a_retry_refuses_a_file_changed_after_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let (settings, _, _, args) = supervised_with_new_rpc(state);
        refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap();
        let saved = std::fs::read(path(state, "watchdog.toml")).unwrap();
        let text = String::from_utf8(saved.clone()).unwrap();
        let start = text.find("[safes.destination]").unwrap();
        let end = start + text[start..].find("\n\n").unwrap() + 2;
        let fewer = format!("{}{}", &text[..start], &text[end..]);
        let other_guardian = text.replace("guardian.json", "other.json");
        assert_ne!(other_guardian, text);
        for tampered in [fewer, other_guardian] {
            config::save(&path(state, "watchdog.toml"), tampered.as_bytes()).unwrap();
            let (words, data) =
                refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap_err();
            assert_eq!(data["config_refreshed"], false, "{words}");
            assert_eq!(
                std::fs::read(path(state, "watchdog.toml")).unwrap(),
                tampered.as_bytes()
            );
            untouched_process(state);
        }
        // The file it wrote is accepted again.
        config::save(&path(state, "watchdog.toml"), &saved).unwrap();
        assert_eq!(
            refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap()["config_refreshed"],
            true
        );
    }

    /// A `call_args` spliced with the identity of a Safe the running
    /// watchdog doesn't cover would add coverage (not connections-only),
    /// which the running watchdog fails on: refused before writing.
    #[tokio::test]
    async fn a_spliced_uncovered_identity_is_refused_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let (settings, identity, full) = fixture(state);
        // The running file covers only `source`.
        let text = String::from_utf8(full).unwrap();
        let start = text.find("[safes.destination]").unwrap();
        let end = start + text[start..].find("\n\n").unwrap() + 2;
        let before = format!("{}{}", &text[..start], &text[end..]).into_bytes();
        assert_eq!(config::parse(&before).unwrap().machines.len(), 1);
        let (settings, _, before, mut args) = supervised_running(state, settings, identity, before);
        args.identity = crate::watchdog_settings::Identity {
            safe: "destination".into(),
            expected_safe: Address::repeat_byte(4),
            expected_chain_id: 1,
        };
        let (words, data) =
            refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap_err();
        assert_eq!(data["code"], "supervised");
        assert_eq!(data["config_refreshed"], false, "{words}");
        assert_eq!(std::fs::read(path(state, "watchdog.toml")).unwrap(), before);
        untouched_process(state);
    }

    #[tokio::test]
    async fn an_older_supervised_watchdog_is_not_given_a_file_it_would_fail_on() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let (settings, _, before, args) = supervised_with_new_rpc(state);
        let cycle_path = path(state, "cycle.json");
        let mut cycle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&cycle_path).unwrap()).unwrap();
        cycle
            .as_object_mut()
            .unwrap()
            .remove("restart_hold_version");
        std::fs::write(&cycle_path, serde_json::to_vec(&cycle).unwrap()).unwrap();
        let (words, data) =
            refresh_supervised(&settings, &args, UNIT, || settings.clone()).unwrap_err();
        assert!(words.contains("older Orbit release"), "{words}");
        assert!(
            words.contains("systemctl restart s2-orbit-watchdog.service"),
            "{words}"
        );
        assert_eq!(data["code"], "supervised");
        assert_eq!(std::fs::read(path(state, "watchdog.toml")).unwrap(), before);
        untouched_process(state);
    }

    #[test]
    fn only_a_connection_change_is_held_for_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _, before) = fixture(dir.path());
        assert!(!restart_only(&before, &before));
        let text = String::from_utf8(before.clone()).unwrap();
        let rpc = text.replace("http://127.0.0.1:3", "http://127.0.0.1:7");
        assert_ne!(rpc, text);
        assert!(restart_only(&before, rpc.as_bytes()));
        let poll = format!("poll_interval_s = 7\n{text}");
        assert!(!restart_only(&before, poll.as_bytes()));
        let both = format!("poll_interval_s = 7\n{rpc}");
        assert!(!restart_only(&before, both.as_bytes()));
        assert!(!restart_only(&before, b"not toml"));
    }
    fn restart_only(a: &[u8], b: &[u8]) -> bool {
        config::restart_only_change(a, b)
    }

    #[test]
    fn control_record_keeps_its_old_shape_and_the_supervisor_has_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let control = DaemonControl::register(dir.path(), "digest").unwrap();
        // Strict readers still parse control.json.
        let raw = std::fs::read_to_string(path(dir.path(), "control.json")).unwrap();
        assert!(!raw.contains("supervisor"), "{raw}");
        let old =
            r#"{"version":1,"pid":1,"process_start":"x","instance_id":"i","applied_revision":"r"}"#;
        assert!(serde_json::from_str::<Instance>(old).is_ok());
        // A supervised watchdog's own file leads to `supervised`; a clean exit removes it.
        write_supervisor(dir.path(), &control.instance, Some("systemd:u.service"));
        assert!(supervised_answer(dir.path()).is_some());
        drop(control);
        assert!(!supervisor_file(dir.path()).exists());
    }
}
