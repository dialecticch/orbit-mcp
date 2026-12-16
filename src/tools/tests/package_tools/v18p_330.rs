//! A package install or removal made by another process (a one-shot CLI call)
//! reaches the acting Orbit on its next watcher tick. Two Services share one
//! state dir, as the gateway and a CLI call do.
use super::*;

const PKG: &str = "dialectic/usd-yield";

fn key() -> (String, String) {
    ("demo".to_string(), PKG.to_string())
}

fn install_args() -> InstallPackageArgs {
    InstallPackageArgs {
        machine: Some("demo".into()),
        package_id: PKG.into(),
        api_key: Some("k-1".into()),
        accept_issues: None,
        deep_audit: None,
        allow_older_version: None,
    }
}

fn acting(svc: &Service, dir: &std::path::Path) {
    svc.record_role(crate::single_instance::Role::Acting {
        lock_path: dir.join("kit.lock"),
    });
}

/// The loaded root's record holds none of the package's positions, so a
/// local removal is allowed (as in `remove_package_unregisters`).
fn record_without_positions(svc: &Service) {
    crate::compose::store_caliber(
        &svc.settings().state_dir(),
        "demo",
        &crate::compose::StoredCaliber {
            produced_root: format!("{:?}", svc.libraries()["demo"].root()),
            integrations_ref: "test".into(),
            doc: crate::compose::CaliberDoc {
                chain_id: 8453,
                caliber_address: "0x1".into(),
                positions: Vec::new(),
                package_config: Default::default(),
            },
        },
    )
    .unwrap();
}

fn served_normal() -> crate::feed::MachineFeed {
    let mut feed = crate::feed::MachineFeed::default();
    for pid in [POS_A, POS_B] {
        feed.positions
            .insert(pid.into(), position_payload(pid, "normal"));
        feed.severities
            .insert(pid.into(), crate::feed::Severity::Normal);
    }
    feed.last_success_unix = Some(chrono::Utc::now().timestamp() - 10);
    feed
}

fn provenance_of(svc: &Service) -> serde_json::Value {
    serde_json::to_value(svc.inner.provenance.read().unwrap().get("demo")).unwrap()
}

/// "Can I add to this position": the answer the policy reads, through the
/// pipeline's own severity source (`ctx.severity`).
#[cfg(feature = "write")]
fn answers(svc: &Service) -> Vec<crate::policy::SeverityResolution> {
    let severity = svc.pipeline().severity;
    [POS_A, POS_B]
        .iter()
        .map(|pid| severity.severity_resolution("demo", Some(pid)))
        .collect()
}

#[cfg(feature = "write")]
fn all_held(answers: &[crate::policy::SeverityResolution]) -> bool {
    answers
        .iter()
        .all(|r| r.level() != crate::policy::Severity::Normal)
}

#[tokio::test]
async fn v18p_330_a_removal_elsewhere_reaches_the_acting_orbit() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    assert_eq!(gateway.poller_state("demo", PKG), "running");
    gateway
        .inner
        .feed
        .insert_package_for_test("demo", PKG, served_normal());
    record_without_positions(&gateway);
    // The gateway's own first tick only records what it saw.
    let first = gateway.sync_installed_packages().await;
    assert!(first.stopped.is_empty() && first.started.is_empty() && first.dropped.is_empty());

    // A one-shot CLI call removes the package.
    let cli = base_packages_service(dir.path()).await;
    cli.remove_package(Parameters(RemovePackageArgs {
        machine: Some("demo".into()),
        package_id: PKG.into(),
    }))
    .await
    .unwrap();
    assert!(cli.inner.packages.list("demo").unwrap().is_empty());

    // Before its tick the gateway still polls the removed package and
    // answers differently from the CLI.
    assert_eq!(gateway.poller_state("demo", PKG), "running");
    assert!(gateway.inner.feed.get("demo", PKG).is_some());
    assert_ne!(provenance_of(&gateway), provenance_of(&cli));
    #[cfg(feature = "write")]
    assert_ne!(answers(&gateway), answers(&cli));

    // Its next tick follows the records.
    let tick = gateway.sync_installed_packages().await;
    assert!(tick.provenance_rebuilt);
    assert_eq!(tick.stopped, vec![key()]);
    assert_eq!(tick.dropped, vec![key()]);
    assert!(tick.started.is_empty());
    assert_eq!(gateway.poller_state("demo", PKG), "not_this_process");
    assert!(gateway.inner.feed.get("demo", PKG).is_none());

    // The same answer in the gateway, the CLI, a CLI call made after the
    // removal, and a restarted gateway: all through `ctx.severity`.
    let restarted = base_packages_service(dir.path()).await;
    assert_eq!(provenance_of(&gateway), provenance_of(&cli));
    assert_eq!(provenance_of(&gateway), provenance_of(&restarted));
    #[cfg(feature = "write")]
    {
        let held = answers(&cli);
        assert!(
            all_held(&held),
            "the removed package's claim holds: {held:?}"
        );
        assert_eq!(answers(&gateway), held);
        assert_eq!(answers(&restarted), held, "a restart keeps the hold");
    }

    // Nothing more to do on the tick after.
    assert_eq!(
        gateway.sync_installed_packages().await,
        Default::default(),
        "a settled tick changes nothing"
    );
}

#[tokio::test]
async fn v18p_330_an_install_elsewhere_starts_polling_in_the_acting_orbit() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    acting(&gateway, dir.path());
    gateway.sync_installed_packages().await;

    let cli = base_packages_service(dir.path()).await;
    cli.install_package(Parameters(install_args()))
        .await
        .unwrap();
    // A one-shot process opens no standing poller.
    assert_eq!(cli.poller_state("demo", PKG), "not_this_process");
    // The gateway has no poller yet and its provenance does not know the
    // package.
    assert_eq!(gateway.poller_state("demo", PKG), "not_this_process");
    assert_ne!(provenance_of(&gateway), provenance_of(&cli));

    let tick = gateway.sync_installed_packages().await;
    assert!(tick.provenance_rebuilt);
    assert_eq!(tick.started, vec![key()]);
    assert!(tick.stopped.is_empty() && tick.dropped.is_empty());
    assert_eq!(gateway.poller_state("demo", PKG), "running");
    assert_eq!(provenance_of(&gateway), provenance_of(&cli));
    // One poller: the next tick starts no second one.
    assert!(gateway.sync_installed_packages().await.started.is_empty());
}

/// Only the acting process polls: an observing or one-shot process that
/// syncs follows the records but opens no curator socket.
#[tokio::test]
async fn v18p_330_a_process_that_is_not_acting_starts_no_poller() {
    let dir = tempfile::tempdir().unwrap();
    let cli = base_packages_service(dir.path()).await;
    cli.install_package(Parameters(install_args()))
        .await
        .unwrap();
    let observer = base_packages_service(dir.path()).await;
    observer.record_role(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: String::new(),
    });
    let tick = observer.sync_installed_packages().await;
    assert!(tick.started.is_empty());
    assert!(observer.inner.feed_pollers.lock().unwrap().is_empty());
    assert_eq!(provenance_of(&observer), provenance_of(&cli));
}

/// A poller that ended stays with the supervisor (its restart pacing); the
/// sync neither restarts nor drops it while the package is installed.
#[tokio::test]
async fn v18p_330_an_ended_poller_is_left_to_the_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    let dead = tokio::spawn(async {});
    while !dead.is_finished() {
        tokio::task::yield_now().await;
    }
    let _ = gateway
        .inner
        .feed_pollers
        .lock()
        .unwrap()
        .insert(key(), dead)
        .map(|h| h.abort());
    let tick = gateway.sync_installed_packages().await;
    assert!(tick.started.is_empty() && tick.stopped.is_empty());
    assert_eq!(gateway.poller_state("demo", PKG), "dead");
}

/// Records that do not read stop and drop nothing.
#[tokio::test]
async fn v18p_330_unreadable_records_stop_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    gateway
        .inner
        .feed
        .insert_package_for_test("demo", PKG, served_normal());
    let file = crate::packages::local_store::json_path(&dir.path().join("pkgs"), "demo");
    assert!(file.exists(), "{}", file.display());
    std::fs::write(&file, "not json").unwrap();
    let tick = gateway.sync_installed_packages().await;
    assert!(tick.stopped.is_empty() && tick.dropped.is_empty());
    assert_eq!(gateway.poller_state("demo", PKG), "running");
    assert!(gateway.inner.feed.get("demo", PKG).is_some());
}

/// The running server's own watcher tick runs the sync: no call needed.
#[tokio::test]
async fn v18p_330_the_watcher_tick_applies_a_removal_made_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    record_without_positions(&gateway);
    gateway.inner.settings.write().unwrap().mcp.poll_interval_s = 1;
    assert!(gateway.spawn_config_watch());

    let cli = base_packages_service(dir.path()).await;
    cli.remove_package(Parameters(RemovePackageArgs {
        machine: Some("demo".into()),
        package_id: PKG.into(),
    }))
    .await
    .unwrap();
    for _ in 0..100 {
        if gateway.poller_state("demo", PKG) == "not_this_process" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(gateway.poller_state("demo", PKG), "not_this_process");
    assert_eq!(provenance_of(&gateway), provenance_of(&cli));
}

/// Installs made by a one-shot CLI process show in the acting process's setup
/// status at once (it reads the installed list from disk on each call), before
/// any watcher tick.
#[tokio::test]
async fn v18p_330_an_install_elsewhere_shows_in_the_acting_status() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    acting(&gateway, dir.path());
    let before = gateway.onboarding_facts("demo").await;
    assert_eq!(before.packages_installed, 0);
    assert!(!before.venue_mandate_required);

    let cli = base_packages_service(dir.path()).await;
    cli.install_package(Parameters(install_args()))
        .await
        .unwrap();

    let in_cli = cli.onboarding_facts("demo").await;
    let in_gateway = gateway.onboarding_facts("demo").await;
    assert_eq!(in_gateway.packages_installed, 1);
    assert_eq!(in_gateway.packages_installed, in_cli.packages_installed);
    // The predicate compose_root's gate uses, in both processes.
    assert!(cli.mandate_required_for_ids("demo", [PKG.to_string()]));
    assert!(gateway.mandate_required_for_ids("demo", [PKG.to_string()]));
    assert_eq!(
        in_gateway.venue_mandate_required, in_cli.venue_mandate_required,
        "the acting status and the CLI's gate must agree on whether limits are owed"
    );
    assert!(in_gateway.venue_mandate_required);
}

/// After the Safe's only package is removed by a one-shot call, a later CLI
/// call or a restarted gateway still applies the removed package's hold
/// through `ctx.severity`, the same answer the gateway gives after its tick.
#[cfg(feature = "write")]
#[tokio::test]
async fn v18p_330_the_only_package_removed_elsewhere_still_holds_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    record_without_positions(&gateway);
    let cli = base_packages_service(dir.path()).await;
    cli.remove_package(Parameters(RemovePackageArgs {
        machine: Some("demo".into()),
        package_id: PKG.into(),
    }))
    .await
    .unwrap();
    gateway.sync_installed_packages().await;

    let later_cli = base_packages_service(dir.path()).await;
    let restarted = base_packages_service(dir.path()).await;
    let held = answers(&gateway);
    assert!(all_held(&held), "{held:?}");
    assert_eq!(answers(&cli), held);
    assert_eq!(answers(&later_cli), held);
    assert_eq!(answers(&restarted), held);
}

/// A gateway started with no package gets one installed elsewhere; after its
/// tick it reads curator data through `ctx.severity` (none yet: held).
#[cfg(feature = "write")]
#[tokio::test]
async fn v18p_330_an_install_elsewhere_switches_the_gateway_to_curator_severity() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    acting(&gateway, dir.path());
    gateway.sync_installed_packages().await;
    let before = answers(&gateway);
    assert!(
        before
            .iter()
            .all(|r| r.level() == crate::policy::Severity::Normal),
        "no package: {before:?}"
    );

    let cli = base_packages_service(dir.path()).await;
    cli.install_package(Parameters(install_args()))
        .await
        .unwrap();
    gateway.sync_installed_packages().await;
    let restarted = base_packages_service(dir.path()).await;
    let now = answers(&gateway);
    assert!(
        all_held(&now),
        "no curator data yet holds increases: {now:?}"
    );
    assert_eq!(answers(&restarted), now);
    // The installing process switched at once too.
    assert_eq!(answers(&cli), now);

    // Curator data reaching the gateway is now what it reads.
    gateway
        .inner
        .feed
        .insert_package_for_test("demo", PKG, served_normal());
    assert!(
        answers(&gateway)
            .iter()
            .all(|r| r.level() == crate::policy::Severity::Normal)
    );
}

/// A poll answered after the removal must not lift the removed package's
/// claim: the cache is dropped before provenance gains the claim.
#[cfg(feature = "write")]
#[tokio::test]
async fn v18p_330_a_poll_after_the_removal_never_lifts_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    record_without_positions(&gateway);
    let cli = base_packages_service(dir.path()).await;
    cli.remove_package(Parameters(RemovePackageArgs {
        machine: Some("demo".into()),
        package_id: PKG.into(),
    }))
    .await
    .unwrap();
    // The gateway's poller answers after the removal.
    let mut late = served_normal();
    late.last_success_unix = Some(chrono::Utc::now().timestamp() + 60);
    gateway
        .inner
        .feed
        .insert_package_for_test("demo", PKG, late);
    gateway.sync_installed_packages().await;
    assert!(gateway.inner.feed.get("demo", PKG).is_none());
    let held = answers(&gateway);
    assert!(all_held(&held), "{held:?}");
    assert_eq!(held, answers(&cli));
    // The claim itself never lifts on its own removed package's data.
    let prov = gateway.inner.provenance.read().unwrap();
    let claims = &prov["demo"].retained;
    assert!(!claims.is_empty());
    let late = served_normal();
    for c in claims.values().flatten() {
        assert!(!crate::packages::retired::lifts(c, Some(&late)));
    }
}

/// A removed-package file that does not read keeps every
/// restriction (provenance says the records are unreadable, adds are held),
/// in the gateway after its tick as in a restarted process.
#[cfg(feature = "write")]
#[tokio::test]
async fn v18p_330_an_unreadable_removed_package_file_keeps_the_hold() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    gateway
        .inner
        .feed
        .insert_package_for_test("demo", PKG, served_normal());
    gateway.sync_installed_packages().await;
    let retired = dir.path().join("pkgs").join("retired");
    std::fs::create_dir_all(&retired).unwrap();
    std::fs::write(retired.join("demo.json"), "not json").unwrap();
    assert!(gateway.inner.packages.retired("demo").is_err());

    let tick = gateway.sync_installed_packages().await;
    assert!(tick.provenance_rebuilt);
    assert!(tick.stopped.is_empty() && tick.dropped.is_empty());
    assert!(
        gateway.inner.provenance.read().unwrap()["demo"]
            .records_unreadable
            .is_some()
    );
    let restarted = base_packages_service(dir.path()).await;
    let held = answers(&gateway);
    assert!(
        held.iter()
            .all(|r| r.level() == crate::policy::Severity::Blacklist),
        "{held:?}"
    );
    assert_eq!(answers(&restarted), held);
}

/// A re-install or upgrade made elsewhere replaces the gateway's
/// poller, which was built from the old manifest.
#[tokio::test]
async fn v18p_330_a_reinstall_elsewhere_restarts_the_poller() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    gateway
        .install_package(Parameters(install_args()))
        .await
        .unwrap();
    acting(&gateway, dir.path());
    gateway.sync_installed_packages().await;
    let old = gateway.inner.feed_pollers.lock().unwrap()[&key()].abort_handle();

    // Installed again from the CLI: a new install time on the record.
    let cli = base_packages_service(dir.path()).await;
    let mut pkg = cli.inner.packages.list("demo").unwrap().remove(0);
    pkg.installed_at_unix += 1;
    pkg.version = "9.9.9".into();
    cli.inner.packages.install("demo", pkg).unwrap();

    let tick = gateway.sync_installed_packages().await;
    assert_eq!(tick.restarted, vec![key()]);
    assert!(tick.started.is_empty() && tick.stopped.is_empty());
    assert!(old.is_finished(), "the old poller was stopped");
    assert_eq!(gateway.poller_state("demo", PKG), "running");
    // Settled: the next tick replaces nothing.
    assert!(gateway.sync_installed_packages().await.restarted.is_empty());
}

/// A process that turned observing after a sync read the role
/// cannot be left polling: the role is read under the poller lock.
#[tokio::test]
async fn v18p_330_a_sync_after_turning_observing_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = base_packages_service(dir.path()).await;
    acting(&gateway, dir.path());
    gateway.sync_installed_packages().await;
    let cli = base_packages_service(dir.path()).await;
    cli.install_package(Parameters(install_args()))
        .await
        .unwrap();
    gateway.record_role(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: String::new(),
    });
    let tick = gateway.sync_installed_packages().await;
    assert!(tick.started.is_empty());
    assert!(gateway.inner.feed_pollers.lock().unwrap().is_empty());
}
