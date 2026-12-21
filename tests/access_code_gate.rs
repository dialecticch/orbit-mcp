//! The gate ON (the release default), through the real
//! binary, on a fresh install with no access code: onboarding stops at the
//! access-code step and quick setup refuses before any chain or config write.

use std::path::Path;
use std::process::{Command, Output, Stdio};

const QUESTION: &str = "Do you have an Orbit access code?";

fn command(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    cmd.args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("ORBIT_STATE_DIR", home.join("state"))
        // Offline: the check goes to a loopback address that refuses.
        .env("ORBIT_TEST_CURATOR_URL", "http://127.0.0.1:1")
        .env_remove("ORBIT_ACCESS_CODE")
        .env_remove("ORBIT_ONBOARDING_CAPABILITIES");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd
}

fn run(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    command(home, args, env)
        .stdin(Stdio::null())
        .output()
        .expect("binary spawns")
}

// `quick-setup` runs only with a person at the terminal (DIA-3420); its access
// code refusal is asked of that person.
#[cfg(feature = "write")]
#[path = "support/pty.rs"]
mod pty;

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn a_fresh_onboard_stops_at_the_access_code_and_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let out = run(home.path(), &["onboard"], &[]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(3), "{t}");
    assert!(t.contains(QUESTION), "{t}");
    assert!(t.contains("ORBIT_ACCESS_CODE"), "{t}");
    assert!(
        !home.path().join("xdg/orbit/config.toml").exists(),
        "no config is written before the access code"
    );
    // A code passed in the environment is checked; an unreachable check is
    // "try later", not finished, and still nothing is written.
    let out = run(
        home.path(),
        &["onboard"],
        &[("ORBIT_ACCESS_CODE", "ORB-7K2P-9QXM")],
    );
    let t = text(&out);
    assert_eq!(out.status.code(), Some(3), "{t}");
    assert!(t.contains("Orbit couldn't check the code right now"), "{t}");
    assert!(!t.contains("ORB-7K2P-9QXM"), "never echoed in full: {t}");
    assert!(!home.path().join("xdg/orbit/config.toml").exists());
}

#[cfg(feature = "write")] // quick-setup exists only in the read-write build
#[test]
fn a_fresh_quick_setup_is_refused_before_any_write() {
    let home = tempfile::tempdir().unwrap();
    let cfg_dir = home.path().join("xdg/orbit");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let config = format!(
        "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n[owner]\nport = 0\ntoken_file = \"{token}\"\n[fork]\nprobe = \"off\"\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n",
        db = home.path().join("t.db").display(),
        audit = home.path().join("audit.jsonl").display(),
        token = home.path().join("owner-token").display(),
    );
    std::fs::write(cfg_dir.join("config.toml"), &config).unwrap();
    let args = [
        "quick-setup",
        "--chain",
        "base",
        "--signers",
        "0x00000000000000000000000000000000000000Aa",
        "--owner-started",
        "true",
    ];
    // DIA-3420: from a shell with no person at the terminal it refuses first,
    // names the MCP tool, and writes nothing.
    let unattended = run(home.path(), &args, &[]);
    let t = text(&unattended);
    assert_eq!(unattended.status.code(), Some(2), "{t}");
    assert!(
        t.contains("Call run_quick_setup through your MCP connection"),
        "{t}"
    );
    assert!(!home.path().join("state").exists(), "nothing is written");
    let out = pty::output_at_terminal(command(home.path(), &args, &[]));
    let t = text(&out);
    assert_eq!(out.status.code(), Some(3), "{t}");
    assert!(
        t.contains("An access code is needed before setup can start.")
            && t.contains("https://orbit.dialectic.com/beta")
            && t.contains("Nothing was changed."),
        "{t}"
    );
    assert_eq!(
        std::fs::read_to_string(cfg_dir.join("config.toml")).unwrap(),
        config,
        "the config is untouched"
    );
    assert!(
        !home.path().join("state/quick-setup").exists(),
        "no setup receipt is written"
    );
}
