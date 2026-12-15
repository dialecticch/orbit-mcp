//! A config change made outside the running Orbit reaches it, and
//! `health_check` says when what is loaded is not what is saved.
use super::Service;
use super::config_watch::Tick;
use crate::onboard::rpc_stub_tests_support as rpc;
use rmcp::handler::server::wrapper::Parameters;

fn mainnet_stub(head: u64) -> rpc::Stub {
    let s = rpc::state(head, 0x11);
    s.lock().unwrap().chain_id = 1;
    s
}

/// The demo Service with its config written to its own temp file and
/// loaded from it once, as a server that started from that file.
async fn service(dir: &std::path::Path, url: &str) -> Service {
    let svc = super::tests::offline_service(dir).await;
    write_config(&svc, |s| {
        s.rpc_urls = toml::from_str(&format!("mainnet = \"{url}\"")).unwrap();
        let demo = s.machines.get_mut("demo").unwrap();
        demo.rootfile = None;
        demo.swappers.clear();
    });
    let loaded = svc.apply_refresh().await;
    assert_eq!(loaded["config"], "reloaded", "{loaded}");
    assert_eq!(tick(&svc).await, Tick::InSync);
    svc
}

/// One watcher check. `setup_scope::MUTATION` is process-wide, so another
/// test holding it makes a check `Busy`; wait for it (no sleep) and look
/// again, as the next tick would.
async fn tick(svc: &Service) -> Tick {
    loop {
        match svc.config_watch_tick().await {
            Tick::Busy => {
                drop(crate::onboard::setup_scope::MUTATION.lock().await);
                tokio::task::yield_now().await;
            }
            other => return other,
        }
    }
}

/// Write the Service's own config file, changed by `edit`, as another
/// process would.
///
/// Connection lists written here count as approved (as the owner page or a signed
/// `record_rpc_profile` in another process would leave them); a hand edit that is
/// NOT approved is `conngate_tests`.
fn write_config(svc: &Service, edit: impl FnOnce(&mut crate::settings::Settings)) {
    let mut s = svc.settings();
    edit(&mut s);
    for (chain, endpoints) in &s.rpc_urls {
        crate::connections_approved::record(&s, chain, &endpoints.list()).unwrap();
    }
    std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
}

fn reloaded(tick: Tick) -> serde_json::Value {
    match tick {
        Tick::Reloaded(v) => v,
        other => panic!("expected a reload, got {other:?}"),
    }
}

/// The `health_check` parts this change adds. The full tool is called once,
/// in `health_check_carries_the_config_field_and_entry`.
fn health(svc: &Service) -> serde_json::Value {
    serde_json::json!({
        "blocking": svc.config_blocking_entries(),
        "config": svc.config_health(),
    })
}

fn config_entries(health: &serde_json::Value) -> Vec<serde_json::Value> {
    health["blocking"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["what"] == "config")
        .cloned()
        .collect()
}

async fn head_via_providers(svc: &Service) -> u64 {
    use alloy::providers::Provider as _;
    let providers = svc.providers();
    providers
        .get("mainnet")
        .unwrap()
        .get_block_number()
        .await
        .unwrap()
}

#[tokio::test]
async fn an_edit_from_another_process_is_applied_on_the_next_tick() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let new = rpc::serve(mainnet_stub(200)).await;
    let svc = service(dir.path(), &old).await;
    assert_eq!(head_via_providers(&svc).await, 100);

    write_config(&svc, |s| {
        s.rpc_urls = toml::from_str(&format!("mainnet = \"{new}\"")).unwrap();
    });
    // Nothing changes until the watcher looks.
    assert_eq!(head_via_providers(&svc).await, 100);
    let report = reloaded(tick(&svc).await);
    assert_eq!(report["config"], "reloaded", "{report}");
    assert!(
        report["changed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "rpc_urls"),
        "{report}"
    );
    // The chain's providers are the new connection's.
    assert_eq!(head_via_providers(&svc).await, 200);
    assert_eq!(svc.settings().rpc_urls["mainnet"].list(), vec![new]);
    // And it is done once.
    assert_eq!(tick(&svc).await, Tick::InSync);
    let h = health(&svc);
    assert!(config_entries(&h).is_empty(), "{h}");
    assert_eq!(h["config"]["loaded_digest_matches_disk"], true, "{h}");
    assert_eq!(h["config"]["last_reload_result"], "reloaded", "{h}");
    assert!(h["config"]["last_auto_reload_unix"].is_i64(), "{h}");
}

#[tokio::test]
async fn an_invalid_edit_keeps_the_previous_settings_and_is_tried_once() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let new = rpc::serve(mainnet_stub(200)).await;
    let svc = service(dir.path(), &old).await;
    let path = svc.settings().config_path();
    let valid = svc.settings();

    std::fs::write(&path, "[safes.demo\nnot toml").unwrap();
    let report = reloaded(tick(&svc).await);
    assert_eq!(report["config"], "invalid_kept_previous", "{report}");
    assert_eq!(head_via_providers(&svc).await, 100);
    assert!(svc.settings().machines.contains_key("demo"));

    let h = health(&svc);
    let entries = config_entries(&h);
    assert_eq!(entries.len(), 1, "{h}");
    let e = &entries[0];
    assert_eq!(e["status"], "not_loaded", "{e}");
    assert!(e["error"].as_str().is_some_and(|s| !s.is_empty()), "{e}");
    assert!(
        e["consequence"]
            .as_str()
            .unwrap()
            .contains("still using the settings it had before"),
        "{e}"
    );
    assert!(e["remedy"].as_str().unwrap().contains("Fix it"), "{e}");
    assert_eq!(h["config"]["loaded_digest_matches_disk"], false, "{h}");
    assert_eq!(
        h["config"]["last_reload_result"], "invalid_kept_previous",
        "{h}"
    );

    // Not re-attempted while the file stays the same.
    assert_eq!(tick(&svc).await, Tick::AlreadyTried);
    assert_eq!(tick(&svc).await, Tick::AlreadyTried);

    // A later valid edit is applied and clears the entry.
    let mut s = valid;
    s.rpc_urls = toml::from_str(&format!("mainnet = \"{new}\"")).unwrap();
    // Through an approved route.
    crate::connections_approved::record(&s, "mainnet", std::slice::from_ref(&new)).unwrap();
    std::fs::write(&path, toml::to_string(&s).unwrap()).unwrap();
    let report = reloaded(tick(&svc).await);
    assert_eq!(report["config"], "reloaded", "{report}");
    assert_eq!(head_via_providers(&svc).await, 200);
    let h = health(&svc);
    assert!(config_entries(&h).is_empty(), "{h}");
    assert_eq!(h["config"]["loaded_digest_matches_disk"], true, "{h}");
}

#[tokio::test]
async fn a_restart_only_change_shows_as_needing_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let svc = service(dir.path(), &old).await;
    let port = svc.settings().owner.port;
    write_config(&svc, |s| s.owner.port = port.wrapping_add(1));
    let report = reloaded(tick(&svc).await);
    assert_eq!(report["config"], "reloaded", "{report}");
    assert!(
        report["requires_restart"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "owner"),
        "{report}"
    );
    let h = health(&svc);
    let entries = config_entries(&h);
    assert_eq!(entries.len(), 1, "{h}");
    assert_eq!(entries[0]["status"], "needs_restart", "{h}");
    assert_eq!(entries[0]["sections"], serde_json::json!(["owner"]), "{h}");
    assert!(
        entries[0]["remedy"].as_str().unwrap().contains("Restart"),
        "{h}"
    );
    // A later reload of something else still remembers the restart.
    write_config(&svc, |s| s.mcp.poll_interval_s += 1);
    reloaded(tick(&svc).await);
    assert_eq!(config_entries(&health(&svc)).len(), 1);
    // Putting it back clears it.
    write_config(&svc, |s| s.owner.port = port);
    reloaded(tick(&svc).await);
    assert!(config_entries(&health(&svc)).is_empty());
}

/// A setup step or a send in progress holds the serialization; the check
/// waits for the next tick instead of reloading under it.
#[tokio::test]
async fn a_held_setup_or_send_lock_defers_the_reload_to_the_next_tick() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let new = rpc::serve(mainnet_stub(200)).await;
    let svc = service(dir.path(), &old).await;
    write_config(&svc, |s| {
        s.rpc_urls = toml::from_str(&format!("mainnet = \"{new}\"")).unwrap();
    });
    {
        let _held = crate::onboard::setup_scope::MUTATION.lock().await;
        assert_eq!(svc.config_watch_tick().await, Tick::Busy);
    }
    #[cfg(feature = "write")]
    {
        let send_lock = svc.pipeline_snapshot().send_lock.clone();
        let _held = send_lock.lock().await;
        assert_eq!(svc.config_watch_tick().await, Tick::Busy);
    }
    assert_eq!(head_via_providers(&svc).await, 100);
    reloaded(tick(&svc).await);
    assert_eq!(head_via_providers(&svc).await, 200);
}

/// A one-shot service (no role) names what a running Orbit does next; a
/// server that holds a role applied the change itself and says nothing.
#[tokio::test]
async fn the_one_shot_note_names_the_poll_interval() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let note = svc
        .running_orbit_note()
        .expect("a one-shot carries the note");
    assert!(note.contains("by itself within about 60 seconds"), "{note}");
    assert!(note.contains("health_check"), "{note}");
    *svc.inner.lock_role.write().unwrap() = Some(crate::single_instance::Role::Acting {
        lock_path: dir.path().join("kit.lock"),
    });
    assert!(svc.running_orbit_note().is_none());
}

/// The full tool carries the field and the entry (the parts above are what
/// it calls).
#[tokio::test]
async fn health_check_carries_the_config_field_and_entry() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    // No warm fork is started for this check.
    write_config(&svc, |s| s.fork.probe = "off".into());
    assert_eq!(svc.apply_refresh().await["config"], "reloaded");
    std::fs::write(svc.settings().config_path(), "[safes.demo\nnot toml").unwrap();
    reloaded(tick(&svc).await);
    let res = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let h: serde_json::Value =
        serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(h["config"]["loaded_digest_matches_disk"], false, "{h}");
    let entries = config_entries(&h);
    assert_eq!(entries.len(), 1, "{h}");
    assert_eq!(entries[0]["status"], "not_loaded", "{h}");
}

/// A config writer holds the config-write guard from its write
/// through its own refresh, so the watcher can never apply the write first
/// and leave the writer's refresh reporting "unchanged".
#[tokio::test]
async fn a_writers_own_refresh_is_never_preempted_by_the_watcher() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let new = rpc::serve(mainnet_stub(200)).await;
    let svc = service(dir.path(), &old).await;
    let writer = async {
        let guard = svc.config_write_guard().await;
        write_config(&svc, |s| {
            s.rpc_urls = toml::from_str(&format!("mainnet = \"{new}\"")).unwrap();
        });
        // A slow step between the write and the refresh (a keystore
        // encryption, a network identification), where the watcher ticks.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        let report = svc.apply_refresh().await;
        drop(guard);
        report
    };
    let watcher = async {
        let mut ticks = Vec::new();
        for _ in 0..50 {
            ticks.push(svc.config_watch_tick().await);
            tokio::task::yield_now().await;
        }
        ticks
    };
    let (report, ticks) = tokio::join!(writer, watcher);
    assert_eq!(report["config"], "reloaded", "{report}");
    assert!(
        ticks.iter().all(|t| !matches!(t, Tick::Reloaded(_))),
        "the watcher reloaded a write in progress: {ticks:?}"
    );
    assert!(ticks.contains(&Tick::Busy), "{ticks:?}");
    assert_eq!(tick(&svc).await, Tick::InSync);
    assert_eq!(head_via_providers(&svc).await, 200);
}

/// Two refreshes that overlap (a call and the watcher, on two
/// versions of the file) end with settings, providers and the send
/// pipeline all from the same file.
#[tokio::test]
async fn overlapping_refreshes_end_on_one_files_view() {
    let dir = tempfile::tempdir().unwrap();
    let base = rpc::serve(mainnet_stub(100)).await;
    let first = rpc::serve(mainnet_stub(150)).await;
    let second = rpc::serve(mainnet_stub(200)).await;
    let svc = service(dir.path(), &base).await;
    write_config(&svc, |s| {
        s.rpc_urls = toml::from_str(&format!("mainnet = \"{first}\"")).unwrap();
    });
    let call = svc.apply_refresh();
    let watcher = async {
        tokio::task::yield_now().await;
        write_config(&svc, |s| {
            s.rpc_urls = toml::from_str(&format!("mainnet = \"{second}\"")).unwrap();
        });
        tick(&svc).await
    };
    let _ = tokio::join!(call, watcher);
    // Whatever order they ran in, a last tick settles on the file.
    let _ = tick(&svc).await;
    let settings = svc.settings();
    assert_eq!(settings.rpc_urls["mainnet"].list(), vec![second.clone()]);
    assert_eq!(head_via_providers(&svc).await, 200);
    assert_eq!(svc.config_health()["loaded_digest_matches_disk"], true);
    #[cfg(feature = "write")]
    {
        use alloy::providers::Provider as _;
        let ctx = svc.pipeline_snapshot();
        assert_eq!(ctx.settings.rpc_urls["mainnet"].list(), vec![second]);
        assert_eq!(ctx.settings.loaded_digest, settings.loaded_digest);
        assert_eq!(
            ctx.providers
                .get("mainnet")
                .unwrap()
                .get_block_number()
                .await
                .unwrap(),
            200
        );
    }
}

/// Write `broken` after the valid config, run a watcher reload and a
/// `refresh_state`-style reload, and return (watcher report, call report,
/// health_check parts, captured log).
async fn reload_broken(
    svc: &Service,
    broken: &str,
) -> (
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    String,
) {
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
        type Writer = Buf;
        fn make_writer(&'a self) -> Buf {
            self.clone()
        }
    }
    let path = svc.settings().config_path();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n{broken}")).unwrap();
    let buf = Buf(Arc::new(Mutex::new(Vec::new())));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let (from_watcher, from_call) = {
        let _guard = tracing::subscriber::set_default(subscriber);
        tracing::warn!("capture-control");
        let w = reloaded(tick(svc).await);
        let c = svc.apply_refresh().await;
        (w, c)
    };
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("capture-control"), "{log}");
    assert!(log.contains("new config invalid"), "{log}");
    (from_watcher, from_call, health(svc), log)
}

fn assert_nowhere(
    value: &str,
    out: &(
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
        String,
    ),
) {
    let (w, c, h, log) = out;
    for (what, text) in [
        ("watcher answer", w.to_string()),
        ("refresh answer", c.to_string()),
        ("health_check", h.to_string()),
        ("log", log.clone()),
    ] {
        assert!(
            !text.contains(value),
            "`{value}` reached the {what}: {text}"
        );
    }
    assert_eq!(config_entries(h)[0]["status"], "not_loaded", "{h}");
}

/// A broken line holding a key-like value, in a double-quoted
/// basic string or a single-quoted literal string, is reported by line,
/// column and a fixed sentence; the value is nowhere in the refresh answer,
/// health_check or the log.
#[tokio::test]
async fn a_broken_line_with_a_key_never_reaches_an_answer_or_log() {
    for (key, broken) in [
        (
            "double-quoted-key-SECRET1",
            "[tenderly]\naccess_key = \"double-quoted-key-SECRET1\naccount = \"me\"\n",
        ),
        (
            "single-quoted-key-SECRET2",
            "[tenderly]\naccess_key = 'single-quoted-key-SECRET2\naccount = 'me'\n",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let old = rpc::serve(mainnet_stub(100)).await;
        let svc = service(dir.path(), &old).await;
        let out = reload_broken(&svc, broken).await;
        for report in [&out.0, &out.1] {
            assert_eq!(report["config"], "invalid_kept_previous", "{report}");
            let error = report["error"].as_str().unwrap();
            assert!(
                error.starts_with("line ") && error.ends_with("the config file isn't valid TOML"),
                "{error}"
            );
        }
        assert_nowhere(key, &out);
        assert_nowhere("SECRET", &out);
    }
}

/// A valid file whose field doesn't load names the field path only.
#[tokio::test]
async fn a_field_that_does_not_load_is_named_by_its_path_only() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let svc = service(dir.path(), &old).await;
    // The written file already sets `poll_interval_s`; give it a string.
    let path = svc.settings().config_path();
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "poll_interval_s = 60",
        "poll_interval_s = 'literal-SECRET3'",
    );
    assert!(text.contains("literal-SECRET3"), "{text}");
    std::fs::write(&path, text).unwrap();
    let report = reloaded(tick(&svc).await);
    let error = report["error"].as_str().unwrap();
    assert!(
        error.starts_with("line ")
            && error.ends_with("`mcp.poll_interval_s` doesn't have the form Orbit expects"),
        "{error}"
    );
    let h = health(&svc);
    assert!(!h.to_string().contains("SECRET3"), "{h}");
    assert!(!report.to_string().contains("SECRET3"), "{report}");
}

/// The spawned watcher ticks on the poll interval by itself (virtual
/// time), and a second spawn starts nothing.
#[tokio::test(start_paused = true)]
async fn the_spawned_watcher_reloads_on_its_own_interval() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    // No network change: `poll_interval_s` alone, so the reload needs no
    // connection under virtual time.
    write_config(&svc, |_| {});
    assert_eq!(svc.apply_refresh().await["config"], "unchanged");
    assert!(svc.spawn_config_watch());
    assert!(!svc.spawn_config_watch(), "a second watcher was started");
    write_config(&svc, |s| s.mcp.poll_interval_s = 61);
    // Let the task start its first sleep, then move time one interval at a
    // time (another test holding the process-wide setup lock makes a tick
    // `Busy`, and the next interval retries, as in production).
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    for _ in 0..20 {
        if svc.settings().mcp.poll_interval_s == 61 {
            break;
        }
        // Wait (no sleep) for a sibling test's hold on the setup lock to end.
        drop(crate::onboard::setup_scope::MUTATION.lock().await);
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(svc.settings().mcp.poll_interval_s, 61);
    assert!(svc.config_health()["last_auto_reload_unix"].is_i64());
}

/// A `--dev` start stays in dev mode across a reload.
#[tokio::test]
async fn a_dev_start_stays_dev_across_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let old = rpc::serve(mainnet_stub(100)).await;
    let svc = service(dir.path(), &old).await;
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.mcp.dev_mode = true;
        s.forced_dev_mode = true;
    }
    write_config(&svc, |s| {
        s.mcp.dev_mode = false;
        s.mcp.poll_interval_s += 1;
    });
    let report = reloaded(tick(&svc).await);
    assert_eq!(report["config"], "reloaded", "{report}");
    assert!(svc.settings().mcp.dev_mode);
}

/// Orbit's own pause shows where the agent looks: a
/// health_check blocking entry and field, and get_portfolio's fields; the
/// simulation's verdict names it.
#[test]
fn the_soft_pause_is_visible_in_reads() {
    let paused = crate::tools::setup_tools::agent_pause_entry(Some(true)).unwrap();
    assert_eq!(paused["what"], "execution_paused");
    assert_eq!(paused["status"], "paused");
    assert_eq!(
        paused["consequence"],
        crate::tools::read_tools::AGENT_PAUSED_NOTE
    );
    assert!(crate::tools::setup_tools::agent_pause_entry(Some(false)).is_none());
    assert_eq!(
        crate::tools::setup_tools::agent_pause_entry(None).unwrap()["status"],
        "unknown"
    );
    let mut portfolio = serde_json::json!({"nav": {}});
    crate::tools::read_tools::add_pause_fields(&mut portfolio, Some(true));
    assert_eq!(portfolio["execution_paused"], true);
    assert_eq!(
        portfolio["execution_paused_note"],
        crate::tools::read_tools::AGENT_PAUSED_NOTE
    );
    let mut running = serde_json::json!({});
    crate::tools::read_tools::add_pause_fields(&mut running, Some(false));
    assert_eq!(running["execution_paused"], false);
    assert!(running.get("execution_paused_note").is_none());
    #[cfg(feature = "write")]
    {
        let next = crate::writes::execute::ExecuteBlocker::Paused.next();
        assert_eq!(
            crate::writes::in_words::gate(true, Some(false), Some(next)),
            crate::writes::in_words::Gate::Paused
        );
    }
}

/// The full health_check, with the pause set as set_execution_paused
/// sets it.
#[tokio::test]
async fn health_check_shows_the_soft_pause() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    write_config(&svc, |s| s.fork.probe = "off".into());
    assert_eq!(svc.apply_refresh().await["config"], "reloaded");
    let read = |svc: &Service| {
        let svc = svc.clone();
        async move {
            let res = svc
                .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
                .await
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&res.content[0].as_text().unwrap().text)
                .unwrap()
        }
    };
    let h = read(&svc).await;
    assert_eq!(h["execution_paused"], false, "{h}");
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .set_flag("execution_paused", "true")
        .unwrap();
    let h = read(&svc).await;
    assert_eq!(h["execution_paused"], true, "{h}");
    assert!(
        h["blocking"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["what"] == "execution_paused" && e["status"] == "paused"),
        "{h}"
    );
}

/// Refresh's per-Safe report does not call `init`'s zero placeholder
/// an unrooted Safe with expert rooting steps; it says no Safe is set up.
/// A real unrooted Safe keeps its rooting text.
#[tokio::test]
async fn refresh_reports_the_init_placeholder_as_no_safe_yet() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    write_config(&svc, |s| {
        let mut placeholder = s.machines["demo"].clone();
        placeholder.safe = alloy::primitives::Address::ZERO;
        placeholder.default_context = false;
        s.machines.insert("my-safe".into(), placeholder);
    });
    let report = svc.apply_refresh().await;
    assert_eq!(report["config"], "reloaded", "{report}");
    let placeholder = &report["safes"]["my-safe"];
    assert!(placeholder["safe_address"].is_null(), "{placeholder}");
    assert_eq!(
        placeholder["note"],
        crate::onboard::context::NO_SAFE_YET,
        "{placeholder}"
    );
    assert!(placeholder.get("rootfile").is_none(), "{placeholder}");
    let real = report["safes"]["demo"]["rootfile"].as_str().unwrap_or("");
    assert!(real.contains("this safe is UNROOTED"), "{report}");
}
