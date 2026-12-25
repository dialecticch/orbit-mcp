//! Isolated cooperative-process fixtures; no real watchdog, signer or network.
#![cfg(feature = "write")]
use alloy::primitives::Address;
use orbit_mcp::watchdog_restart::{
    Asked, DaemonControl, RestartArgs, acknowledged_stop, ask_to_stop, has_stopped, review,
    save_reviewed,
};
use orbit_mcp::{settings::Settings, watchdog_config as config, watchdog_runtime as runtime};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Instance {
    version: u8,
    pid: u32,
    process_start: String,
    instance_id: String,
    applied_revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    identity: orbit_mcp::watchdog_settings::Identity,
    instance: Instance,
    before_revision: String,
    after_revision: String,
    rpc_revision: String,
    expires_at: i64,
}

fn path(state: &Path, name: &str) -> PathBuf {
    runtime::directory(state).join(name)
}
fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Result<Option<T>, String> {
    match std::fs::read(p) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn write<T: Serialize>(p: &Path, v: &T) -> Result<(), String> {
    config::save(p, &serde_json::to_vec(v).unwrap())
}
/// The steps of a restart up to the start, as Orbit makes them.
async fn stop_and_refresh(
    settings: &Settings,
    args: &RestartArgs,
    current: impl Fn() -> Settings,
) -> Result<bool, String> {
    let state = settings.state_dir();
    if ask_to_stop(settings, args, &current)? == Asked::Over {
        return Ok(true);
    }
    for _ in 0..120 {
        if has_stopped(&state) {
            let startup = runtime::StartupLock::acquire(&state)?;
            let lock = runtime::RuntimeLock::claim_for_start(&state)?;
            save_reviewed(&current(), args, &startup, &lock)?;
            return Ok(true);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    Ok(false)
}
static PROCESS_FIXTURE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn fixture(state: &Path) -> (Settings, orbit_mcp::watchdog_settings::Identity, Vec<u8>) {
    let guardian = Address::repeat_byte(3);
    let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "safes":{
                "source":{"chain":"base","safe":Address::repeat_byte(1),"module":Address::repeat_byte(2),"guardian_address":guardian},
                "destination":{"chain":"ethereum","safe":Address::repeat_byte(4),"module":Address::repeat_byte(5),"guardian_address":guardian}
            },"rpc_urls":{"base":["http://127.0.0.1:1/private-canary","http://127.0.0.1:2"],"ethereum":"http://127.0.0.1:3"}
        })).unwrap();
    settings.state_dir = Some(state.into());
    let body = orbit_mcp::onboard::working_kit::render_watchdog_toml(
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
    let identity = orbit_mcp::watchdog_settings::Identity {
        safe: "source".into(),
        expected_safe: Address::repeat_byte(1),
        expected_chain_id: 8453,
    };
    (settings, identity, bytes)
}

struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn child(state: &Path) -> Child {
    Child(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cooperative_child", "--nocapture"])
            .env("ORBIT_WATCHDOG_CONTROL_TEST_STATE", state)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap(),
    )
}
// Child startup and process identity probes can be slow on a loaded host.
// Wait for the real cycle and fail with child diagnostics; never assume readiness.
async fn wait_ready(child: &mut Child, state: &Path) {
    let started = std::time::Instant::now();
    loop {
        if runtime::load(state).is_some() {
            eprintln!(
                "cooperative fixture recorded readiness after {:?}",
                started.elapsed()
            );
            return;
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "cooperative child exited before recording readiness"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "cooperative child readiness missing; cycle={:?}",
            std::fs::read_to_string(path(state, "cycle.json"))
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}
#[test]
fn cooperative_child() {
    let Some(state) = std::env::var_os("ORBIT_WATCHDOG_CONTROL_TEST_STATE") else {
        return;
    };
    let state = PathBuf::from(state);
    let _runtime = runtime::RuntimeLock::acquire(&state).unwrap();
    let bytes = config::read(&path(&state, "watchdog.toml")).unwrap();
    let digest = runtime::digest(&bytes);
    let scopes = config::parse(&bytes)
        .unwrap()
        .scopes(Address::repeat_byte(3))
        .unwrap();
    let mut control = DaemonControl::register(&state, &digest).unwrap();
    runtime::record(&state, &digest, scopes.clone(), None).unwrap();
    for _ in 0..1000 {
        if control.stop_requested(&digest).unwrap() {
            runtime::record(&state, &digest, scopes, Some("Controlled test stop".into())).unwrap();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("test child did not receive its cooperative request");
}
#[tokio::test]
async fn disposable_process_stop_refresh_preserves_checkpoints_and_retry() {
    let _serial = PROCESS_FIXTURE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (mut settings, identity, before) = fixture(dir.path());
    config::save(&path(dir.path(), "watchdog.toml"), &before).unwrap();
    let checkpoint = path(dir.path(), "checkpoint-test.json");
    orbit_mcp::perms::write_private(&checkpoint, b"durable-trip-and-signed-attempt").unwrap();
    let mut child = child(dir.path());
    wait_ready(&mut child, dir.path()).await;
    settings.rpc_urls.insert(
        "base".into(),
        orbit_mcp::settings::Endpoints::One("http://127.0.0.1:9/replacement".into()),
    );
    assert!(runtime::RuntimeLock::acquire(dir.path()).is_err());
    let restart_review = review(&settings, &identity, Some(&before));
    assert_eq!(restart_review["available"], true, "{restart_review}");
    let args: RestartArgs = serde_json::from_value(restart_review["review"].clone()).unwrap();
    let mut stale = args.clone();
    stale.expected_rpc_revision = "stale".into();
    assert!(
        stop_and_refresh(&settings, &stale, || settings.clone())
            .await
            .is_err()
    );
    assert!(child.0.try_wait().unwrap().is_none());
    assert!(!path(dir.path(), "restart-request.json").exists());
    let mut changed_settings = settings.clone();
    changed_settings
        .machines
        .get_mut("destination")
        .unwrap()
        .guardian_address = Some(Address::repeat_byte(8));
    assert!(
        stop_and_refresh(&settings, &args, || changed_settings.clone())
            .await
            .is_err()
    );
    assert!(child.0.try_wait().unwrap().is_none());
    assert!(!path(dir.path(), "restart-request.json").exists());
    let reaper = std::thread::spawn(move || child.0.wait().unwrap());
    assert!(
        stop_and_refresh(&settings, &args, || settings.clone())
            .await
            .unwrap()
    );
    assert!(reaper.join().unwrap().success());
    assert!(acknowledged_stop(dir.path()));
    drop(runtime::RuntimeLock::acquire(dir.path()).unwrap());
    let after = config::read(&path(dir.path(), "watchdog.toml")).unwrap();
    let recovered = review(&settings, &identity, Some(&after));
    assert_eq!(recovered["available"], true);
    assert_eq!(recovered["resuming"], true);
    assert_eq!(
        recovered["review"]["expected_instance_id"],
        args.expected_instance_id
    );
    assert_ne!(after, before);
    assert_eq!(
        config::parse(&after).unwrap().machines,
        config::parse(&before).unwrap().machines
    );
    assert_eq!(
        std::fs::read(&checkpoint).unwrap(),
        b"durable-trip-and-signed-attempt"
    );
    assert!(
        stop_and_refresh(&settings, &args, || settings.clone())
            .await
            .unwrap()
    );
    assert_eq!(
        config::read(&path(dir.path(), "watchdog.toml")).unwrap(),
        after
    );
    let mut forged = read::<Request>(&path(dir.path(), "restart-ack.json"))
        .unwrap()
        .unwrap();
    let genuine_ack = forged.clone();
    forged.before_revision = "wrong-config".into();
    write(&path(dir.path(), "restart-ack.json"), &forged).unwrap();
    assert!(!acknowledged_stop(dir.path()));
    assert_eq!(
        review(&settings, &identity, Some(&after))["available"],
        false
    );
    forged = genuine_ack.clone();
    forged.identity.expected_safe = Address::repeat_byte(9);
    write(&path(dir.path(), "restart-ack.json"), &forged).unwrap();
    assert!(!acknowledged_stop(dir.path()));
    forged = genuine_ack;
    forged.instance.instance_id = "forged".into();
    write(&path(dir.path(), "restart-ack.json"), &forged).unwrap();
    assert!(!acknowledged_stop(dir.path()));
    assert!(
        !orbit_mcp::watchdog_settings::overview(&settings, &identity).unwrap()["healthy"]
            .as_bool()
            .unwrap()
    );
}

#[tokio::test]
async fn same_revision_restart_resumes_without_resignalling_new_instance() {
    let _serial = PROCESS_FIXTURE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (settings, identity, before) = fixture(dir.path());
    config::save(&path(dir.path(), "watchdog.toml"), &before).unwrap();
    let mut child = child(dir.path());
    wait_ready(&mut child, dir.path()).await;
    let restart_review = review(&settings, &identity, Some(&before));
    assert_eq!(restart_review["available"], true, "{restart_review}");
    let args: RestartArgs = serde_json::from_value(restart_review["review"].clone()).unwrap();
    let reaper = std::thread::spawn(move || child.0.wait().unwrap());
    assert!(
        stop_and_refresh(&settings, &args, || settings.clone())
            .await
            .unwrap()
    );
    assert!(reaper.join().unwrap().success());
    assert_eq!(
        config::read(&path(dir.path(), "watchdog.toml")).unwrap(),
        before
    );
    assert_eq!(
        review(&settings, &identity, Some(&before))["resuming"],
        true
    );
    assert!(
        stop_and_refresh(&settings, &args, || settings.clone())
            .await
            .unwrap()
    );
    let request = config::read(&path(dir.path(), "restart-request.json")).unwrap();
    let _new_control = DaemonControl::register(dir.path(), &runtime::digest(&before)).unwrap();
    let scopes = config::parse(&before)
        .unwrap()
        .scopes(Address::repeat_byte(3))
        .unwrap();
    runtime::record(dir.path(), &runtime::digest(&before), scopes, None).unwrap();
    assert!(
        stop_and_refresh(&settings, &args, || settings.clone())
            .await
            .unwrap()
    );
    assert_eq!(
        config::read(&path(dir.path(), "restart-request.json")).unwrap(),
        request
    );
    assert!(!acknowledged_stop(dir.path()));
}

/// A test-only parent (the MCP's stand-in) starts the cooperative watchdog fixture through the
/// same spawn Orbit uses, writes its pid, then waits to be killed.
#[test]
fn detached_parent() {
    let Some(state) = std::env::var_os("ORBIT_WATCHDOG_DETACHED_PARENT_STATE") else {
        return;
    };
    let state = PathBuf::from(state);
    let pid = spawn_fixture(&state);
    std::fs::write(state.join("fixture.pid"), pid.to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}

/// The cooperative fixture, started as Orbit starts the watchdog.
#[cfg(unix)]
fn spawn_fixture(state: &Path) -> u32 {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "cooperative_child", "--nocapture"]);
    // The environment Orbit gives the watchdog, plus the fixture's state.
    let mut env = runtime::watchdog_env(
        &orbit_mcp::settings::SignerConfig::Unsigned,
        std::env::vars_os(),
    );
    env.push((
        "ORBIT_WATCHDOG_CONTROL_TEST_STATE".into(),
        state.as_os_str().to_owned(),
    ));
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.join("fixture.log"))
        .unwrap();
    runtime::spawn_in_own_session(command, env, log)
        .unwrap()
        .pid
}

/// Kills the detached processes a test started if it fails partway; they are in no group the test
/// harness ends.
#[cfg(unix)]
struct KillOnDrop(Vec<u32>);
#[cfg(unix)]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        for pid in &self.0 {
            // SAFETY: ends a process this test started.
            unsafe { libc::kill(*pid as libc::pid_t, libc::SIGKILL) };
        }
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// The watchdog runs in its own session. When the
/// process that started it is killed with its whole process group (what an
/// AI app reconnect does to the MCP), the watchdog keeps running and keeps
/// the runtime lock, so a second one can't start. restart_watchdog's
/// cooperative stop still finds and stops it by its pid and identity (no
/// process-group kill), and a replacement then starts.
#[cfg(unix)]
#[tokio::test]
async fn a_detached_watchdog_outlives_its_parent_and_restart_still_stops_it() {
    let _serial = PROCESS_FIXTURE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (settings, identity, before) = fixture(dir.path());
    config::save(&path(dir.path(), "watchdog.toml"), &before).unwrap();
    // The MCP stand-in, in its own process group so the test can kill that
    // whole group without killing itself.
    use std::os::unix::process::CommandExt;
    let mut parent = Child(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "detached_parent", "--nocapture"])
            .env("ORBIT_WATCHDOG_DETACHED_PARENT_STATE", dir.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let pid_file = dir.path().join("fixture.pid");
    let started = std::time::Instant::now();
    let pid: u32 = loop {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse()
            && runtime::load(dir.path()).is_some_and(|c| c.pid == pid)
        {
            break pid;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "fixture never ready"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let mut cleanup = KillOnDrop(vec![pid]);
    let parent_group = parent.0.id() as libc::pid_t;
    // SAFETY: plain syscalls on processes this test started.
    assert_eq!(
        unsafe { libc::getsid(pid as libc::pid_t) },
        pid as libc::pid_t,
        "its own session"
    );
    assert_ne!(unsafe { libc::getpgid(pid as libc::pid_t) }, parent_group);
    // The app reconnects: the MCP's whole process group is killed.
    assert_eq!(unsafe { libc::killpg(parent_group, libc::SIGKILL) }, 0);
    parent.0.wait().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(alive(pid), "the watchdog outlived its parent");
    assert!(
        runtime::load(dir.path()).unwrap().live(),
        "still read as running"
    );
    assert!(
        runtime::RuntimeLock::acquire(dir.path()).is_err(),
        "the lock still keeps it to one"
    );
    // restart_watchdog's stop: cooperative, by pid and process identity.
    let restart_review = review(&settings, &identity, Some(&before));
    assert_eq!(restart_review["available"], true, "{restart_review}");
    let args: RestartArgs = serde_json::from_value(restart_review["review"].clone()).unwrap();
    assert!(
        stop_and_refresh(&settings, &args, || settings.clone())
            .await
            .unwrap(),
        "stopped"
    );
    let started = std::time::Instant::now();
    while alive(pid) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "it exited"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // The replacement starts the same way and holds the lock again.
    std::fs::remove_file(path(dir.path(), "cycle.json")).unwrap();
    let replacement = spawn_fixture(dir.path());
    cleanup.0.push(replacement);
    let started = std::time::Instant::now();
    while !runtime::load(dir.path()).is_some_and(|c| c.pid == replacement) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "replacement never ready"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_ne!(replacement, pid);
    assert!(
        runtime::RuntimeLock::acquire(dir.path()).is_err(),
        "one at a time"
    );
    drop(cleanup); // ends the replacement
}
