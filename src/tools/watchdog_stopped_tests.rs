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
    assert!(note.contains("restarts"), "{note}");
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
        watchdog_read_unanswered: None,
    });
    assert_eq!(v.status, "needs_watchdog");
    assert_eq!(v.reason, WATCHDOG_STOPPED);
    assert!(v.resume);
    assert!(!WATCHDOG_STOPPED.contains("pid") && !WATCHDOG_STOPPED.contains("prepare_"));
}

#[test]
fn health_and_portfolio_carry_it() {
    const SETUP: &str = include_str!("setup_tools.rs");
    assert!(SETUP.contains("\"status\": \"stopped\""));
    const READ: &str = include_str!("read_tools.rs");
    assert_eq!(READ.matches("self.protection_stopped_note()").count(), 2);
}
