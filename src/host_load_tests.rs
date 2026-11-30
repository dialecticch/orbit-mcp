//! The doctor starts the binary as a host does and says whether it lists its
//! tools, and what to do when a host still can't load it.
#![cfg(unix)]
use crate::host_ops::{host_load_check, host_load_line};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

fn script(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let p = dir.join("fake-orbit");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// Retries the launch while Linux reports "Text file busy": a parallel test's
/// fork can briefly hold the just-written script's descriptor open.
fn check(exe: &std::path::Path, wait: Duration) -> Result<usize, String> {
    for _ in 0..50 {
        let r = host_load_check(exe, wait);
        match &r {
            Err(e) if e.contains("Text file busy") => std::thread::sleep(Duration::from_millis(20)),
            _ => return r,
        }
    }
    host_load_check(exe, wait)
}

#[test]
fn a_binary_that_lists_its_tools_passes_and_names_the_host_fix() {
    let dir = tempfile::tempdir().unwrap();
    let exe = script(
        dir.path(),
        r#"read a; read b; read c
echo '{"jsonrpc":"2.0","id":1,"result":{}}'
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"},{"name":"b"}]}}'
sleep 5"#,
    );
    let r = check(&exe, Duration::from_secs(10));
    assert_eq!(r, Ok(2));
    let line = host_load_line(&r);
    assert!(line.contains("lists its 2 tools"), "{line}");
    assert!(
        line.contains("remove the Orbit entry from the host and add it again"),
        "{line}"
    );
}

#[test]
fn a_binary_that_never_answers_or_cant_start_fails_plainly() {
    let dir = tempfile::tempdir().unwrap();
    let silent = script(dir.path(), "sleep 5");
    let r = check(&silent, Duration::from_millis(300));
    assert!(
        r.as_ref().unwrap_err().contains("did not list its tools"),
        "{r:?}"
    );
    assert!(host_load_line(&r).contains("FAILED"));
    let missing = host_load_check(&dir.path().join("absent"), Duration::from_secs(1));
    assert!(missing.unwrap_err().contains("could not be started"));
}

#[test]
fn doctor_runs_it_on_this_binary() {
    const MAIN: &str = include_str!("main.rs");
    assert!(MAIN.contains("orbit_mcp::host_ops::host_load_check("));
}
