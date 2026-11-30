#![cfg(feature = "write")]
//! Warm-fork lifecycle. Needs the anvil binary but NO network: the fork
//! source is a plain local anvil.
//!
//! Run: cargo test --test fork_lifecycle -- --ignored --nocapture

use std::io::{Read, Write};

use alloy::node_bindings::Anvil;
use orbit_mcp::{Error, settings::Settings, writes::ForkManager};

fn settings_with_source(source_url: &str, timeout_ms: u64, retries: u32) -> Settings {
    let toml = format!(
        r#"
[rpc_urls]
mainnet = "{source_url}"

[fork]
timeout_ms = {timeout_ms}
retries = {retries}
retry_backoff_ms = 100

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{root}/tests/fixtures/uniswap-x-filler-20260617.toml"
"#,
        root = env!("CARGO_MANIFEST_DIR"),
    );
    toml::from_str(&toml).expect("settings parse")
}

/// Two consecutive facts-sims reuse ONE warm process (re-anchored between);
/// a crashed fork is respawned transparently.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns anvil (no network needed); run with --ignored"]
async fn warm_fork_is_reused_reset_and_respawned() {
    // Fork source: a plain local anvil (offline).
    let source = Anvil::new().try_spawn().expect("source anvil");
    let settings = settings_with_source(&source.endpoint(), 30_000, 2);
    let forks = ForkManager::new();

    // First use: spawn + reset.
    let e1 = forks
        .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
        .await
        .expect("first endpoint");
    let s1 = forks.stats("mainnet").expect("stats after spawn");
    assert!(s1.last_spawn_ms.is_some(), "spawn latency recorded");
    assert!(
        s1.last_reset_ms.is_some(),
        "anvil_reset ran before the facts sim"
    );
    assert_eq!(s1.respawns, 0);

    // Second use: SAME warm process (same URL, no respawn), reset again.
    let e2 = forks
        .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
        .await
        .expect("second endpoint");
    assert_eq!(e1, e2, "two consecutive facts-sims must reuse one process");
    assert_eq!(forks.stats("mainnet").unwrap().respawns, 0);

    // Crash the process (URL stays cached) → next use respawns transparently.
    forks.simulate_crash("mainnet");
    let e3 = forks
        .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
        .await
        .expect("post-crash endpoint");
    let s3 = forks.stats("mainnet").unwrap();
    assert_eq!(s3.respawns, 1, "crashed fork must be respawned");
    assert_ne!(e2, e3, "respawn binds a new port");
}

/// A rate-limited / dead fork source must produce the typed ForkBackend
/// error naming source and phase within the configured budget — never a
/// silent hang.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns anvil against a mock 408 source; run with --ignored"]
async fn hostile_fork_source_fails_typed_not_silent() {
    // Mock fork source: answers every request with HTTP 408.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 408 Request Timeout\r\ncontent-length: 21\r\n\r\n{\"error\":\"too slow\"}\n",
            );
        }
    });

    let settings = settings_with_source(&format!("http://{addr}"), 3_000, 1);
    let forks = ForkManager::new();
    let started = std::time::Instant::now();
    let err = match forks
        .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
        .await
    {
        Ok(u) => panic!("must not succeed against a 408-only source (got {u})"),
        Err(e) => e,
    };
    assert!(
        started.elapsed().as_secs() < 60,
        "failure must be bounded by the budget"
    );
    match &err {
        Error::ForkBackend {
            chain,
            phase,
            fork_source,
            ..
        } => {
            assert_eq!(chain, "mainnet");
            assert!(phase == "spawn" || phase == "reset", "phase named: {phase}");
            assert!(
                fork_source.contains(&addr.to_string()),
                "source named: {fork_source}"
            );
        }
        other => panic!("expected typed ForkBackend error, got: {other}"),
    }
    let msg = err.to_string();
    assert!(
        msg.contains("[fork]"),
        "error must point at the tuning knobs: {msg}"
    );
}

/// health_check's fork readiness reports the warm fork simulations use without starting anything:
/// two calls in a row, and a call after the poll interval, start no simulator and reuse the warm
/// child; `[fork] probe = "off"` skips it entirely.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns anvil (no network needed); run with --ignored"]
async fn readiness_reports_the_warm_fork_without_starting_one() {
    use orbit_mcp::writes::fork_readiness::{Status, probe};
    let wait = std::time::Duration::from_secs(60);
    let source = Anvil::new().try_spawn().expect("source anvil");
    let settings = settings_with_source(&source.endpoint(), 30_000, 3);
    let forks = std::sync::Arc::new(ForkManager::new());

    let warm_endpoint = forks
        .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
        .await
        .expect("establish healthy warm fork");
    let warm_pids = forks.child_pids();
    assert_eq!(warm_pids.len(), 1);
    // What a simulation that ran on it records.
    forks.record_simulation("mainnet", true, None);

    let r1 = probe(&forks, "mainnet", &settings, wait).await;
    let r2 = probe(&forks, "mainnet", &settings, wait).await;
    let mut later = settings.clone();
    later.mcp.poll_interval_s = 0;
    let r3 = probe(&forks, "mainnet", &later, wait).await;
    for r in [&r1, &r2, &r3] {
        assert_eq!((&r.status, r.cached), (&Status::Pass, true), "{r:?}");
        assert!(r.checked_at.is_some() && r.age_s.is_some(), "{r:?}");
    }
    assert_eq!(forks.checks_run(), 0, "no check ran");
    assert_eq!(forks.child_pids(), warm_pids, "no simulator was started");
    assert_eq!(
        forks
            .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
            .await
            .unwrap(),
        warm_endpoint,
        "readiness must not replace the established fork"
    );

    let mut off = settings.clone();
    off.fork.probe = "off".into();
    assert_eq!(
        probe(&forks, "mainnet", &off, wait).await.status,
        Status::Off
    );
}

/// Is `pid` alive? Signal-0 probe; anything but ESRCH is treated as alive.
fn pid_alive(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// A successful fork simulation must leave no extra anvil behind. The warm fork is excluded from
/// the count (one cached process per chain is the design); the count must not grow across repeated
/// successful work.
///
/// Assertions use the manager's own children (`ForkManager::child_pids`), not a `ps` scan, because
/// every test in this binary shares one ppid. `pid_alive` is the per-pid liveness probe; no
/// tolerance, no retry.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns anvil (no network needed); run with --ignored"]
async fn a_successful_sim_leaves_no_extra_anvil() {
    let source = Anvil::new().try_spawn().expect("source anvil");
    let settings = settings_with_source(&source.endpoint(), 30_000, 1);
    let forks = ForkManager::new();

    assert!(
        forks.child_pids().is_empty(),
        "a fresh manager holds nothing"
    );

    // Warm the fork: this legitimately creates ONE cached child per chain.
    let _ = forks
        .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
        .await
        .expect("warm fork");
    let warm = forks.child_pids();
    assert_eq!(
        warm.len(),
        1,
        "warming the fork should create exactly one cached child; got {warm:?}"
    );
    assert!(pid_alive(warm[0]), "the warm child is alive");

    // Now do the thing production does over and over: acquire a fresh endpoint
    // for each subsequent simulation. The warm process is reused and
    // re-anchored; nothing new should survive and the pid must not churn.
    for round in 1..=3 {
        let _ = forks
            .fresh_endpoint("mainnet", &settings, orbit_mcp::writes::ExecTarget::Dev)
            .await
            .expect("fresh endpoint");
        let now = forks.child_pids();
        assert_eq!(
            now, warm,
            "round {round}: a successful sim must reuse the SAME cached child — a new pid \
             here is the per-sim leak hypothesis (one orphan per successful sim, where a \
             live host's 239 orphans were first blamed)"
        );
    }

    // Explicit shutdown takes the cached child with it: `main` calls `process::exit`, which does not
    // run destructors, so Drop cannot be relied on.
    forks.shutdown();
    drop(forks);
    // Give the OS a moment to reap.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !pid_alive(warm[0]),
        "shutdown must kill the cached fork (pid {} survived)",
        warm[0]
    );
}

/// `main` exits via `std::process::exit`, which does not run destructors, so the forks must be
/// killed explicitly. This source guard proves `shutdown()` is called on that path.
#[test]
fn main_kills_its_forks_before_process_exit() {
    const MAIN: &str = include_str!("../src/main.rs");
    let at = MAIN
        .find("stdio transport closed; exiting")
        .expect("the normal exit path");
    let tail = &MAIN[at..];
    let shutdown_at = tail.find("forks.shutdown();");
    let exit_at = tail.find("std::process::exit(0);");
    assert!(
        shutdown_at.is_some(),
        "the server's exit path must kill its warm forks — `process::exit` skips Drop, so \
         every restart orphans one anvil per chain (measured live: 239 orphans over a day of restarts)"
    );
    assert!(
        shutdown_at < exit_at,
        "the fork shutdown must come BEFORE process::exit, or it never runs"
    );
}
