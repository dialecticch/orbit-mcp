//! The readiness probe and a simulation agree, because the probe gets the fork exactly the way a simulation does.

use super::*;

fn settings(toml_src: &str) -> Settings {
    toml::from_str(toml_src).unwrap()
}

#[tokio::test]
async fn off_is_off() {
    let s = settings("[fork]\nprobe = \"off\"\n");
    let r = probe(
        &Arc::new(ForkManager::new()),
        "mainnet",
        &s,
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(r.status, Status::Off);
}

/// A running simulation holds the fork: the probe answers at once, and says it did not check rather than that anything failed.
#[tokio::test]
async fn a_busy_fork_is_not_checked_and_is_not_waited_for() {
    let forks = Arc::new(ForkManager::new());
    let s = settings("[fork]\nprobe = \"auto\"\n");
    let _simulation = forks.exclusive("mainnet").await;
    let r = tokio::time::timeout(
        Duration::from_millis(200),
        probe(&forks, "mainnet", &s, Duration::from_secs(30)),
    )
    .await
    .expect("the probe does not wait for the turn");
    assert_eq!(r.status, Status::NotChecked);
    assert!(r.error.is_none());
    assert!(r.note.as_deref().unwrap().contains("in use"), "{r:?}");
}

/// Settings whose simulator never becomes ready (it exits after three seconds without starting).
#[cfg(unix)]
fn never_ready(dir: &std::path::Path, poll_interval_s: u64) -> Settings {
    use std::os::unix::fs::PermissionsExt;
    let slow = dir.join("anvil");
    std::fs::write(&slow, "#!/bin/sh\nsleep 3\n").unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    settings(&format!(
        "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n[fork]\nprobe = \"auto\"\ntimeout_ms = 1500\nanvil_path = \"{}\"\n[mcp]\npoll_interval_s = {poll_interval_s}\n",
        slow.display()
    ))
}

/// Out of the caller's time before a verdict, and no earlier result: `not_checked`, never `fail`. The check carries on and its result is the next call's answer, without a second check.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn no_verdict_in_time_is_not_checked_and_the_check_finishes_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let s = never_ready(dir.path(), 60);
    let forks = Arc::new(ForkManager::new());
    let r = probe(&forks, "mainnet", &s, Duration::from_millis(200)).await;
    assert_eq!(r.status, Status::NotChecked, "{r:?}");
    assert!(r.error.is_none(), "{r:?}");
    let note = r.note.unwrap();
    assert!(note.contains("isn't a failure"), "{note}");
    assert!(
        !note.contains("timeout_ms"),
        "no settings in plain words: {note}"
    );
    // While it runs, another call does not start a second check.
    let again = probe(&forks, "mainnet", &s, Duration::from_millis(200)).await;
    assert_eq!(again.status, Status::NotChecked);
    assert_eq!(forks.checks_run(), 1);
    // It finishes under the configured timeout and leaves its verdict.
    let deadline = Instant::now() + Duration::from_secs(30);
    while forks.last_verdict("mainnet").is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let after = probe(&forks, "mainnet", &s, Duration::from_millis(200)).await;
    assert_eq!(after.status, Status::Fail, "{after:?}");
    assert!(after.cached);
    assert_eq!(forks.checks_run(), 1);
}

/// The same failure for the probe and for the simulation path, in the fork's own words, with no advice about settings the probe ignores.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_that_cannot_start_fails_the_probe_and_the_simulation_alike() {
    let s = settings(
        "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n[fork]\nprobe = \"auto\"\nanvil_path = \"/nonexistent/anvil\"\n",
    );
    let r = probe(
        &Arc::new(ForkManager::new()),
        "mainnet",
        &s,
        Duration::from_secs(30),
    )
    .await;
    let sim = ForkManager::new()
        .fresh_endpoint("mainnet", &s, ExecTarget::Dev)
        .await
        .expect_err("a simulation cannot fork either");
    assert_eq!(r.status, Status::Fail, "{r:?}");
    assert_eq!(r.error.as_deref(), Some(sim.to_string().as_str()));
    let view =
        crate::fork_diagnosis::readiness_view(serde_json::to_value(&r).unwrap(), "mainnet", false);
    let text = view.to_string();
    for contradiction in [
        "IGNORE ANY ADVICE",
        "THIS IS NOT A PREDICTION",
        "1250",
        "INSIDE its",
    ] {
        assert!(!text.contains(contradiction), "{text}");
    }
    assert_eq!(view["cause"], "simulator_missing", "{view}");
}

/// A JSON-RPC pass-through that answers the chain-id read (the first read a fork makes) `delay` late, and everything else at once.
async fn slow_proxy(upstream: String, delay: Duration) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let client = reqwest::Client::new();
    let app = axum::Router::new().fallback(axum::routing::post(move |body: axum::body::Bytes| {
        let client = client.clone();
        let upstream = upstream.clone();
        async move {
            if String::from_utf8_lossy(&body).contains("eth_chainId") {
                tokio::time::sleep(delay).await;
            }
            let answer = client
                .post(&upstream)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            ([("content-type", "application/json")], answer)
        }
    }));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, task)
}

/// A fork source that answers, but a start-up read takes longer than a fixed probe cap would allow: the probe passes exactly when the simulation's own path does, under the same `[fork]` settings.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns a local anvil; run with --ignored"]
async fn the_probe_agrees_with_the_simulation_on_a_slow_source() {
    let upstream = alloy::node_bindings::Anvil::new()
        .chain_id(1)
        .try_spawn()
        .expect("anvil on PATH");
    let delay = Duration::from_millis(1_500);
    let (source, proxy) = slow_proxy(upstream.endpoint(), delay).await;
    let s = settings(&format!(
        "[rpc_urls]\nmainnet = \"{source}\"\n[fork]\nprobe = \"auto\"\ntimeout_ms = 60000\n[fork.source_rpc_urls]\nmainnet = \"{source}\"\n"
    ));

    let forks = Arc::new(ForkManager::new());
    let r = probe(&forks, "mainnet", &s, Duration::from_secs(120)).await;
    drop(forks);
    let sim = ForkManager::new()
        .fresh_endpoint("mainnet", &s, ExecTarget::Mainnet)
        .await;
    assert!(sim.is_ok(), "the simulation path forks: {sim:?}");
    assert_eq!(r.status, Status::Pass, "the probe agrees: {r:?}");

    // A probe with its own cap and no retries, on the same settings, fails.
    let old = ForkManager::new()
        .inner()
        .readiness("mainnet", &s.makinax_config())
        .await;
    assert_eq!(old.status, "fail", "{old:?}");
    proxy.abort();
}

const DEAD_FORK: &str = "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n[fork]\nprobe = \"auto\"\nanvil_path = \"/nonexistent/anvil\"\n";

/// A result is kept and reported with its age; the real path runs at most once per `[mcp] poll_interval_s`.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_is_kept_for_a_poll_interval_and_reported_with_its_age() {
    let forks = Arc::new(ForkManager::new());
    let s = settings(DEAD_FORK);
    let first = probe(&forks, "mainnet", &s, Duration::from_secs(30)).await;
    assert_eq!(first.status, Status::Fail);
    assert!(!first.cached);
    let second = probe(&forks, "mainnet", &s, Duration::from_secs(30)).await;
    assert_eq!(
        forks.checks_run(),
        1,
        "the second call must not check again"
    );
    assert_eq!(second.status, Status::Fail);
    assert!(second.cached);
    assert_eq!(second.checked_at, first.checked_at);
    assert!(
        second.checked_at.is_some() && second.age_s.is_some(),
        "{second:?}"
    );
    assert_eq!(second.error, first.error);

    // Older than the interval: checked again.
    let mut stale = s.clone();
    stale.mcp.poll_interval_s = 0;
    let third = probe(&forks, "mainnet", &stale, Duration::from_secs(30)).await;
    assert_eq!(forks.checks_run(), 2);
    assert!(!third.cached);
}

/// `not_checked` only when there is no result yet: a busy fork, or no answer in time, reports the result Orbit already has.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_earlier_result_is_reported_instead_of_not_checked() {
    let forks = Arc::new(ForkManager::new());
    let mut s = settings(DEAD_FORK);
    s.mcp.poll_interval_s = 0;
    forks.record_simulation("mainnet", true, None);
    let _simulation = forks.exclusive("mainnet").await;
    let r = probe(&forks, "mainnet", &s, Duration::from_secs(30)).await;
    assert_eq!(r.status, Status::Pass, "{r:?}");
    assert!(r.cached);
    assert_eq!(forks.checks_run(), 0);
    drop(_simulation);
    let dir = tempfile::tempdir().unwrap();
    let r = probe(
        &forks,
        "mainnet",
        &never_ready(dir.path(), 0),
        Duration::from_millis(200),
    )
    .await;
    assert_eq!(r.status, Status::Pass, "{r:?}");
    assert!(r.cached && r.note.is_none(), "{r:?}");
}

/// A simulation's own view of the fork is the answer until something newer is seen: a fork simulation that fell back is a failure, and no check runs within the interval.
#[tokio::test]
async fn a_simulations_result_is_the_answer() {
    let forks = Arc::new(ForkManager::new());
    let s = settings(DEAD_FORK);
    forks.record_simulation("hyperevm", true, None);
    let r = probe(&forks, "hyperevm", &s, Duration::from_secs(30)).await;
    assert_eq!((r.status, r.cached), (Status::Pass, true));
    forks.record_simulation("hyperevm", false, Some("fell back".into()));
    let r = probe(&forks, "hyperevm", &s, Duration::from_secs(30)).await;
    assert_eq!(r.status, Status::Fail);
    assert_eq!(forks.checks_run(), 0);
}

/// Two health checks in a row start at most one simulator check.
#[tokio::test(flavor = "multi_thread")]
async fn two_health_checks_in_a_row_check_the_simulator_at_most_once() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.fork.probe = "auto".into();
        s.fork.timeout_ms = 2_000;
    })
    .await;
    for _ in 0..2 {
        svc.health_check(rmcp::handler::server::wrapper::Parameters(
            crate::tools::HealthCheckArgs::default(),
        ))
        .await
        .unwrap();
    }
    assert!(svc.pipeline().forks.checks_run() <= 1);
    assert!(svc.pipeline().forks.child_pids().len() <= 1);
}
