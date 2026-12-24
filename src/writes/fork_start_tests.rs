use super::*;
use std::time::Instant;

fn child(pid: u32, exited: bool, command: &str) -> Child {
    Child {
        pid,
        exited,
        command: command.into(),
    }
}

fn watch() -> Watch {
    Watch {
        known: [7].into(),
        source: "http://127.0.0.1:4000/tok".into(),
        seen: None,
    }
}

const FORK: &str = "/x/orbit-base-anvil --fork-url http://127.0.0.1:4000/tok --base";

#[test]
fn a_fork_that_was_running_and_then_exits_has_stopped() {
    let mut w = watch();
    assert!(!w.stopped(&[child(9, false, FORK)], false));
    assert!(w.stopped(&[child(9, true, "[orbit-base-anvi] <defunct>")], false));
    assert!(w.stopped(&[], false), "collected already");
    // A replacement counts as the fork being started.
    assert!(!w.stopped(&[child(10, false, FORK)], false));
}

/// Another chain's fork, an earlier one, or none at all is no reason to give up.
#[test]
fn only_this_starts_own_fork_counts() {
    let mut w = watch();
    assert!(!w.stopped(&[], true), "not started yet");
    assert!(
        !w.stopped(&[child(7, true, "[anvil] <defunct>")], true),
        "from before"
    );
    assert!(!w.stopped(&[child(8, true, "[sh] <defunct>")], true));
    let other = child(9, true, "[anvil] <defunct>");
    assert!(
        !w.stopped(std::slice::from_ref(&other), false),
        "it can belong to the other start running now"
    );
    assert!(
        w.stopped(&[other], true),
        "stopped before it was seen running"
    );
}

#[test]
fn only_this_processs_children_are_read() {
    let ps = "  10   5 S    /x/anvil --port 1\n  11   6 S    /x/anvil\n  12   5 ZN   [orbit-base-anvi] <defunct>\nbad line\n";
    assert_eq!(
        parse(ps, 5),
        vec![
            child(10, false, "/x/anvil --port 1"),
            child(12, true, "[orbit-base-anvi] <defunct>")
        ]
    );
}

/// A manager whose node is the shell script `body`, with a start timeout of 30 s.
#[cfg(unix)]
fn node(dir: &std::path::Path, body: &str) -> crate::settings::Settings {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("anvil");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    toml::from_str(&format!(
        "[rpc_urls]\nmainnet = \"http://127.0.0.1:1/{}\"\n[fork]\ntimeout_ms = 30000\nanvil_path = \"{}\"\n",
        dir.file_name().unwrap().to_string_lossy(),
        path.display()
    ))
    .unwrap()
}

/// The node exits while it starts, as anvil does when a first read is cut: Orbit says so at once, not at the timeout.
#[cfg(unix)]
#[tokio::test]
async fn a_node_that_stops_while_starting_is_noticed_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let s = node(dir.path(), "sleep 1; exit 1");
    let started = Instant::now();
    let e = super::super::ForkManager::new()
        .endpoint("mainnet", &s)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("stopped while it was starting"), "{e}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// A slow start is waited for, even when its command line changes on the way.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_start_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let s = node(
        dir.path(),
        "sleep 2; echo 'Listening on 127.0.0.1:18599'; exec sleep 20",
    );
    let forks = super::super::ForkManager::new();
    let url = forks.endpoint("mainnet", &s).await.unwrap();
    assert!(url.contains("18599"), "{url}");
    forks.shutdown();
}
