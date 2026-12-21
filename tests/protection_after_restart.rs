//! The real programs, no network and a throwaway key: protection that was killed comes back when Orbit
//! opens, and protection a person turned off at a terminal stays off.
#![cfg(all(unix, feature = "write"))]

use std::io::Write;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const WATCHDOG: &str = env!("CARGO_BIN_EXE_orbit-watchdog");

struct Rig {
    dir: tempfile::TempDir,
}
impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let rig = Self { dir };
        let state = rig.state();
        std::fs::create_dir_all(rig.runtime()).unwrap();
        alloy::signers::local::PrivateKeySigner::encrypt_keystore(
            &state,
            &mut rand::thread_rng(),
            [7u8; 32],
            b"rig",
            Some("guardian.json"),
        )
        .unwrap();
        let private = |path: PathBuf, text: &str| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        };
        private(state.join("pass"), "rig");
        // Nothing answers at this address, so the watchdog runs without one good check.
        let text = format!(
            "state_dir = {state:?}\npoll_interval_s = 1\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n\
             [safes.main]\nchain = \"base\"\n\
             safe = \"0x1111111111111111111111111111111111111111\"\n\
             module = \"0x2222222222222222222222222222222222222222\"\n\
             [guardian]\ntype = \"keystore\"\npath = {:?}\npassphrase_file = {:?}\n",
            state.join("guardian.json"),
            state.join("pass"),
        );
        private(rig.config(), &text);
        // Orbit's own settings for the same wallet; without any it starts in its diagnostic mode.
        std::fs::create_dir_all(rig.dir.path().join("xdg/orbit")).unwrap();
        private(
            rig.dir.path().join("xdg/orbit/config.toml"),
            "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[safes.main]\nchain = \"base\"\n\
             safe = \"0x1111111111111111111111111111111111111111\"\n\
             module = \"0x2222222222222222222222222222222222222222\"\n",
        );
        rig
    }
    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }
    fn runtime(&self) -> PathBuf {
        self.state().join("watchdog-runtime")
    }
    fn config(&self) -> PathBuf {
        self.runtime().join("watchdog.toml")
    }
    fn program(&self, path: &str) -> Command {
        let mut c = Command::new(path);
        c.env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("xdg"))
            .env("ORBIT_STATE_DIR", self.state())
            .env_remove("INVOCATION_ID")
            .env_remove("XPC_SERVICE_NAME")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }
    /// Opens Orbit as an AI app does. Dropping its input closes it.
    fn open_orbit(&self) -> Child {
        let mut c = self.program(env!("CARGO_BIN_EXE_orbit-mcp"));
        c.stderr(std::fs::File::create(self.dir.path().join("orbit.log")).unwrap());
        let mut orbit = c.stdin(Stdio::piped()).spawn().unwrap();
        let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"rig","version":"1"}}}"#;
        let done = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let input = orbit.stdin.as_mut().unwrap();
        writeln!(input, "{hello}\n{done}").unwrap();
        orbit
    }
    /// The running watchdog's pid, once one other than `not` has reported and can be asked to stop.
    fn watchdog(&self, not: u32, within_s: u64) -> Option<u32> {
        let pid = |file: &str| -> Option<u32> {
            let bytes = std::fs::read(self.runtime().join(file)).ok()?;
            let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            u32::try_from(v["pid"].as_u64()?).ok()
        };
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(within_s) {
            if let (Some(a), Some(b)) = (pid("cycle.json"), pid("control.json"))
                && a == b
                && a != not
                && runs(a)
            {
                return Some(a);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }
}
impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(pid) = self.watchdog(0, 1) {
            kill(pid);
        }
    }
}
fn runs(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
fn kill(pid: u32) {
    // SAFETY: a pid this test's own folder recorded for its own watchdog.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}
fn close(mut orbit: Child) {
    drop(orbit.stdin.take());
    let _ = orbit.kill();
    let _ = orbit.wait();
}

/// `--turn-off` with a person's terminal, typing `words`.
fn turn_off(rig: &Rig, config: &Path, words: &str) -> bool {
    let (mut ours, mut theirs) = (0, 0);
    // SAFETY: opens a new terminal pair; both ends are owned below.
    let (mut ours, theirs) = unsafe {
        let none = std::ptr::null_mut();
        assert_eq!(
            libc::openpty(&mut ours, &mut theirs, none, none as _, none as _),
            0
        );
        (
            std::fs::File::from_raw_fd(ours),
            std::fs::File::from_raw_fd(theirs),
        )
    };
    let mut c = rig.program(WATCHDOG);
    c.args(["--turn-off", "--config"]).arg(config);
    c.stdin(theirs.try_clone().unwrap()).stdout(theirs);
    let mut asked = c.spawn().unwrap();
    writeln!(ours, "{words}").unwrap();
    asked.wait().unwrap().success()
}

#[test]
fn killed_protection_comes_back_and_turned_off_protection_stays_off() {
    let rig = Rig::new();
    let mut first = rig
        .program(WATCHDOG)
        .arg("--config")
        .arg(rig.config())
        .spawn()
        .unwrap();
    let ran = rig.watchdog(0, 60).expect("the watchdog starts");
    assert_eq!(ran, first.id());
    first.kill().unwrap();
    first.wait().unwrap();

    let orbit = rig.open_orbit();
    let back = rig.watchdog(ran, 60).unwrap_or_else(|| {
        let log = std::fs::read_to_string(rig.dir.path().join("orbit.log")).unwrap_or_default();
        panic!("Orbit didn't start it again. Its log:\n{log}")
    });
    close(orbit);
    assert!(runs(back), "it outlives Orbit");

    // Not at a terminal, or not confirmed: nothing changes.
    let marker = rig.runtime().join("turned-off.json");
    let mut c = rig.program(WATCHDOG);
    c.args(["--turn-off", "--config"]).arg(rig.config());
    assert!(!c.stdin(Stdio::null()).status().unwrap().success());
    assert!(!turn_off(&rig, &rig.config(), "no"));
    assert!(runs(back) && !marker.exists());

    // Where these tests themselves run inside a service (some build machines), the watchdog belongs to
    // it and only the service may turn it off.
    if rig.runtime().join("supervisor.json").exists() {
        eprintln!("run inside a service: the refusal was checked, the turn-off was not");
        assert!(!turn_off(&rig, &rig.config(), "turn off"));
        assert!(runs(back) && !marker.exists());
        return;
    }
    assert!(turn_off(&rig, &rig.config(), "turn off"));
    assert!(marker.exists());
    let orbit = rig.open_orbit();
    assert_eq!(rig.watchdog(back, 15), None, "it stays off");
    assert!(marker.exists());
    close(orbit);
}
