//! A watchdog that ran here and stopped is reported in health, protection
//! status and portfolio reads, with how to start it again; a running one is not.
use super::gas_health::{ProtectionFacts, WATCHDOG_STOPPED, protection_verdict};

fn stop_the_recorded_watchdog(state: &std::path::Path) {
    for entry in std::fs::read_dir(crate::watchdog_runtime::directory(state)).unwrap() {
        let path = entry.unwrap().path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        v["pid"] = 4_000_000.into();
        v["process_start"] = "not-this-process".into();
        std::fs::write(&path, v.to_string()).unwrap();
    }
}

#[tokio::test]
async fn a_stopped_watchdog_is_said_where_the_owner_reads_and_a_running_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    assert_eq!(
        svc.protection_stopped_note(),
        None,
        "never ran: nothing to say"
    );
    crate::watchdog_runtime::record(&state, "d", vec![], None).unwrap();
    assert_eq!(svc.protection_stopped_note(), None, "running");
    stop_the_recorded_watchdog(&state);
    let note = svc.protection_stopped_note().unwrap();
    assert!(note.contains("prepare_watchdog"), "{note}");
    assert!(note.contains("restarted"), "{note}");
}

#[test]
fn protection_status_says_it_stopped_and_offers_to_start_it() {
    let v = protection_verdict(ProtectionFacts {
        guardian_sufficient: Some(true),
        healthy: false,
        watchdog_live: false,
        watchdog_covers_scope: false,
        watchdog_extension_saved: false,
        host_supported: true,
        watchdog_stopped: true,
        watchdog_stuck: false,
        watchdog_read_unanswered: None,
    });
    assert_eq!(v.status, "needs_watchdog");
    assert_eq!(v.reason, WATCHDOG_STOPPED);
    assert!(v.resume);
    assert!(!WATCHDOG_STOPPED.contains("pid") && !WATCHDOG_STOPPED.contains("prepare_"));
}

/// S2: a stopped watchdog is said even when the protection wallet's balance can't be read, so the
/// last good "on" never stands in for it; with the watchdog running, a failed read stays unknown.
#[test]
fn a_failed_balance_read_never_hides_a_stopped_watchdog() {
    let facts = |live: bool, stopped: bool| ProtectionFacts {
        guardian_sufficient: None,
        healthy: false,
        watchdog_live: live,
        watchdog_covers_scope: live,
        watchdog_extension_saved: false,
        host_supported: true,
        watchdog_stopped: stopped,
        watchdog_stuck: false,
        watchdog_read_unanswered: None,
    };
    let v = protection_verdict(facts(false, true));
    assert_eq!(v.status, "needs_watchdog");
    assert_eq!(v.reason, WATCHDOG_STOPPED);
    // And the page shows it, not the saved "on".
    let entry = crate::owner::protection_status::entry(
        "hl",
        &serde_json::json!({"status": v.status, "reason": v.reason}),
        false,
        100,
    );
    let saved = serde_json::json!({"safe": "hl", "state": "on", "read": {"observed_at": 90}});
    let shown = crate::owner::protection_status::with_last_good(entry, Some(&saved), 100);
    assert_eq!(shown["state"], "needs_restart", "{shown}");
    assert_eq!(protection_verdict(facts(true, false)).status, "unknown");
    assert_eq!(protection_verdict(facts(false, false)).status, "unknown");
}

/// A record that doesn't name its process is never "stopped" where the owner or agent reads:
/// no stopped note (and so no protection_restart), and health says it can't tell.
#[tokio::test]
async fn a_record_without_its_process_start_is_never_said_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    crate::watchdog_runtime::record(&state, "d", vec![], None).unwrap();
    for entry in std::fs::read_dir(crate::watchdog_runtime::directory(&state)).unwrap() {
        let path = entry.unwrap().path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        v["pid"] = 4_000_000.into();
        v["process_start"] = serde_json::Value::Null;
        std::fs::write(&path, v.to_string()).unwrap();
    }
    assert_eq!(svc.protection_stopped_note(), None);
    const SETUP: &str = include_str!("setup_tools.rs");
    assert!(SETUP.contains("\"status\": \"cant_tell\""));
    // A watchdog started again (prepare_watchdog's process writes its record the same way)
    // carries its process start, so can't-tell doesn't stick: the record is live, not stopped.
    crate::watchdog_runtime::record(&state, "d", vec![], None).unwrap();
    let c = crate::watchdog_runtime::load(&state).unwrap();
    assert!(c.process_start.is_some(), "a new record names its process");
    assert!(c.live() && !c.stopped());
    assert_eq!(svc.protection_stopped_note(), None);
}

#[test]
fn health_and_portfolio_carry_it() {
    const SETUP: &str = include_str!("setup_tools.rs");
    assert!(SETUP.contains("\"status\": \"stopped\""));
    const READ: &str = include_str!("read_tools.rs");
    assert_eq!(READ.matches("self.protection_stopped_note()").count(), 2);
}

async fn onboarding_status(svc: &super::Service) -> serde_json::Value {
    use rmcp::handler::server::wrapper::Parameters;
    let args = serde_json::from_value(serde_json::json!({})).unwrap();
    let res = svc.get_onboarding_status(Parameters(args)).await.unwrap();
    serde_json::from_str(
        &res.content
            .iter()
            .find_map(|c| c.as_text().map(|t| t.text.clone()))
            .unwrap(),
    )
    .unwrap()
}

/// #154: the watchdog does not start again after this computer restarts. The session's first
/// read says so, with the one step to start it again; never ran or running says nothing.
#[tokio::test]
async fn the_session_start_read_says_a_stopped_watchdog_and_its_restart_step() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let status = onboarding_status(&svc).await;
    assert!(
        status.get("protection_note").is_none(),
        "never ran: {status}"
    );
    crate::watchdog_runtime::record(&state, "d", vec![], None).unwrap();
    let status = onboarding_status(&svc).await;
    assert!(status.get("protection_note").is_none(), "running: {status}");
    stop_the_recorded_watchdog(&state);
    let status = onboarding_status(&svc).await;
    assert_eq!(
        status["protection_note"],
        super::read_tools::PROTECTION_STOPPED_NOTE,
        "{status}"
    );
    assert_eq!(status["safe"], "demo", "{status}");
    assert_eq!(status["protection_restart"]["tool"], "prepare_watchdog");
    assert_eq!(status["protection_restart"]["args"]["safe"], "demo");
}

#[test]
fn the_agent_is_told_to_surface_the_note_first() {
    let mod_rs = include_str!("mod.rs");
    assert!(mod_rs.contains("carries protection_note, tell the user that line"));
}

/// Protection that runs without one healthy check for too long asks for a restart, also when the
/// balance read failed; a guardian short of gas keeps its own remedy.
#[test]
fn protection_that_never_completes_a_check_asks_for_a_restart() {
    let facts = |guardian_sufficient| ProtectionFacts {
        guardian_sufficient,
        healthy: false,
        watchdog_live: true,
        watchdog_covers_scope: true,
        watchdog_extension_saved: false,
        host_supported: true,
        watchdog_stopped: false,
        watchdog_stuck: true,
        watchdog_read_unanswered: None,
    };
    for gas in [Some(true), None] {
        let v = protection_verdict(facts(gas));
        assert_eq!((v.status, v.resume), ("watchdog_stuck", true));
    }
    assert_eq!(
        protection_verdict(facts(Some(false))).status,
        "needs_funding"
    );
}
