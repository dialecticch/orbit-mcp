//! Removing a package does not lift its curator status or turn its rooted
//! egress leaves into neutral harvests.

use std::collections::BTreeMap;

use super::*;
use crate::packages::provenance::{MachineProvenance, build};
use crate::packages::registry::PackageRegistry;
use crate::packages::test_support::*;

const CHAIN: u64 = 8453;
/// A position the fixture root holds (`aavev3.*.USDC`).
const ROOTED_PID: &str = "190354774460700706313461980309120708444";

async fn root() -> InstructionLibrary {
    InstructionLibrary::load(&crate::settings::RootfileSource::Local(
        format!(
            "{}/tests/fixtures/mainnet-aave-20260708.toml",
            env!("CARGO_MANIFEST_DIR")
        )
        .into(),
    ))
    .await
    .expect("fixture root loads")
}

/// A feed-bearing package governing `pid`, listing `add_collateral` as an
/// egress declared `increase`.
fn package(id: &str, pid: &str) -> InstalledPackage {
    let mut v = demo_manifest(id, Some("http://127.0.0.1:1"));
    v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(pid);
    v["egress"] = serde_json::json!(["add_collateral"]);
    v["directions"] = serde_json::json!({ "add_collateral": "increase" });
    sign_manifest(&mut v, VECTORS_KEY);
    InstalledPackage {
        package_id: id.into(),
        version: "1.0.0".into(),
        installed_at_unix: 0,
        api_key: Some("secret".into()),
        manifest: serde_json::from_value(v).unwrap(),
        content_hash: None,
        signed_manifest: None,
    }
}

fn exit_status() -> BTreeMap<String, RetainedStatus> {
    BTreeMap::from([(
        ROOTED_PID.to_string(),
        RetainedStatus {
            level: Severity::Exit,
            verified: true,
            failed_verification: false,
            unknown: false,
        },
    )])
}

fn retired_ids(reg: &PackageRegistry) -> Vec<String> {
    reg.retired("m")
        .unwrap()
        .into_iter()
        .map(|r| r.package.package_id)
        .collect()
}

fn retired_file(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("retired").join("m.json")
}

#[test]
fn retiring_keeps_the_record_without_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let reg = PackageRegistry::new(dir.path().to_path_buf());
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    let removed = reg.retire("m", "cur/a", |_| exit_status()).unwrap();
    assert_eq!(removed.package_id, "cur/a");
    assert!(reg.list("m").unwrap().is_empty());
    let retired = reg.retired("m").unwrap();
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].package.api_key, None, "the feed key is not kept");
    assert_eq!(retired[0].last_status, exit_status());
    assert!(
        retired_file(dir.path()).exists(),
        "kept apart from the installed list"
    );
}

#[test]
fn the_last_status_counts_only_data_verified_after_the_install() {
    let pkg = package("cur/a", ROOTED_PID);
    let mut feed = crate::feed::MachineFeed::default();
    feed.severities
        .insert(ROOTED_PID.into(), Severity::Blacklist);
    feed.last_success_unix = Some(100);
    let s = last_status(&pkg, CHAIN, Some(&feed), 50);
    assert_eq!(
        s[ROOTED_PID],
        RetainedStatus {
            level: Severity::Blacklist,
            verified: true,
            failed_verification: false,
            unknown: false,
        }
    );
    // The second position is omitted by a feed that answered: caution.
    let other = s.keys().find(|k| *k != ROOTED_PID).unwrap();
    assert_eq!(s[other].level, Severity::Caution);
    assert!(s[other].verified);

    // Data from before this install, or none: unverified caution.
    for stale in [
        last_status(&pkg, CHAIN, Some(&feed), 100),
        last_status(&pkg, CHAIN, None, 0),
    ] {
        assert!(
            stale
                .values()
                .all(|r| r.level == Severity::Caution && !r.verified)
        );
    }
}

#[tokio::test]
async fn a_rooted_removed_package_keeps_its_egress_and_curator_status() {
    let lib = root().await;
    let pkg = package("cur/a", ROOTED_PID);
    assert!(still_rooted(&pkg, CHAIN, &lib));

    let mut prov = build(CHAIN, &[], &[]);
    assert!(prov.packages.is_empty());
    apply(
        &mut prov,
        CHAIN,
        &[RetiredPackage::new(pkg, exit_status())],
        &[],
    );
    assert_eq!(prov.retained_packages, vec!["cur/a".to_string()]);
    assert_eq!(
        crate::packages::provenance::egress_listed_by(&prov.packages, "aavev3.add_collateral.USDC"),
        Some("cur/a"),
        "the rooted egress leaf is still an egress"
    );
    assert_eq!(prov.governors_of(ROOTED_PID).len(), 1);
    let claim = &prov.retained[ROOTED_PID][0];
    assert_eq!(claim.status.level, Severity::Exit);
    assert_eq!(
        claim.lift_after_unix,
        i64::MAX,
        "not installed: nothing lifts it"
    );
    assert!(prov.governors_of(ROOTED_PID)[0].has_feed);
    assert!(
        prov.feed_packages.is_empty(),
        "machine-level actions never wait on a removed package's feed"
    );
}

#[test]
fn a_feed_position_without_a_recorded_status_is_blacklisted() {
    let mut prov = build(CHAIN, &[], &[]);
    apply(
        &mut prov,
        CHAIN,
        &[RetiredPackage::new(
            package("cur/a", ROOTED_PID),
            BTreeMap::new(),
        )],
        &[],
    );
    let claim = &prov.retained[ROOTED_PID][0];
    assert_eq!(claim.status.level, Severity::Blacklist);
    assert!(!claim.status.verified);
}

#[test]
fn records_with_unknown_fields_or_missing_status_do_not_parse() {
    let dir = tempfile::tempdir().unwrap();
    let reg = PackageRegistry::new(dir.path().to_path_buf());
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    reg.retire("m", "cur/a", |_| exit_status()).unwrap();
    let raw = std::fs::read_to_string(retired_file(dir.path())).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&raw).unwrap();

    let mut unknown = v.clone();
    unknown["records"][0]["lifted"] = serde_json::json!(true);
    let mut missing = v.clone();
    missing["records"][0]
        .as_object_mut()
        .unwrap()
        .remove("last_status");
    let mut bad_level = v.clone();
    bad_level["records"][0]["last_status"][ROOTED_PID]["level"] = serde_json::json!("fine");
    v["extra"] = serde_json::json!(1);
    for broken in [unknown, missing, bad_level, v] {
        std::fs::write(retired_file(dir.path()), broken.to_string()).unwrap();
        assert!(reg.retired("m").is_err(), "{broken}");
    }
}

#[test]
fn unreadable_records_hold_every_restriction() {
    let dir = tempfile::tempdir().unwrap();
    let reg = PackageRegistry::new(dir.path().to_path_buf());
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    reg.retire("m", "cur/a", |_| exit_status()).unwrap();
    std::fs::write(retired_file(dir.path()), "{ not json").unwrap();
    let mut prov = MachineProvenance::default();
    apply_stored(&mut prov, &reg, "m", CHAIN, None);
    assert!(prov.records_unreadable.is_some());

    // The installed list unreadable: the same.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(dir2.path().join("m.json"), "{ not json").unwrap();
    let reg2 = PackageRegistry::new(dir2.path().to_path_buf());
    let mut prov2 = MachineProvenance::default();
    apply_stored(&mut prov2, &reg2, "m", CHAIN, None);
    assert!(prov2.records_unreadable.is_some());

    // No file at all is the one "none".
    let dir3 = tempfile::tempdir().unwrap();
    let mut prov3 = MachineProvenance::default();
    apply_stored(
        &mut prov3,
        &PackageRegistry::new(dir3.path().to_path_buf()),
        "m",
        CHAIN,
        None,
    );
    assert!(prov3.records_unreadable.is_none());
}

#[test]
fn an_earlier_orbit_rewriting_the_installed_list_keeps_the_records() {
    let dir = tempfile::tempdir().unwrap();
    let reg = PackageRegistry::new(dir.path().to_path_buf());
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    reg.retire("m", "cur/a", |_| exit_status()).unwrap();
    std::fs::write(dir.path().join("m.json"), r#"{"packages":[]}"#).unwrap();
    assert_eq!(retired_ids(&reg), vec!["cur/a".to_string()]);
}

/// A registry holding one removed package whose leaves left the root
/// (`cur/gone`) and one whose leaves are still there (`cur/a`).
async fn registry_with_two_retired(dir: &std::path::Path) -> (PackageRegistry, InstructionLibrary) {
    let lib = root().await;
    let mut v = demo_manifest("cur/gone", None);
    v["directions"] = serde_json::json!({ "not_in_this_root": "increase" });
    sign_manifest(&mut v, VECTORS_KEY);
    let gone = InstalledPackage {
        manifest: serde_json::from_value(v).unwrap(),
        ..package("cur/gone", "123")
    };
    assert!(!still_rooted(&gone, CHAIN, &lib));
    let reg = PackageRegistry::new(dir.to_path_buf());
    reg.install("m", gone).unwrap();
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    reg.retire("m", "cur/gone", |_| BTreeMap::new()).unwrap();
    reg.retire("m", "cur/a", |_| exit_status()).unwrap();
    (reg, lib)
}

#[tokio::test]
async fn a_package_whose_leaves_left_the_verified_live_root_is_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, lib) = registry_with_two_retired(dir.path()).await;
    let dropped = prune_if_root_verified(
        &reg,
        "m",
        CHAIN,
        Some(&lib),
        Some(lib.root()),
        Some(lib.root()),
    );
    assert_eq!(dropped, vec!["cur/gone".to_string()]);
    assert_eq!(retired_ids(&reg), vec!["cur/a".to_string()]);
}

#[tokio::test]
async fn nothing_is_pruned_unless_the_live_root_matches_the_local_one() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, lib) = registry_with_two_retired(dir.path()).await;
    let other = alloy::primitives::B256::repeat_byte(7);
    for live in [None, Some(alloy::primitives::B256::ZERO), Some(other)] {
        assert!(prune_if_root_verified(&reg, "m", CHAIN, Some(&lib), live, live).is_empty());
    }
    assert!(
        prune_if_root_verified(&reg, "m", CHAIN, None, Some(lib.root()), Some(lib.root()))
            .is_empty()
    );
    assert_eq!(
        retired_ids(&reg).len(),
        2,
        "every record is kept when in doubt"
    );

    // An unreadable record file is never pruned to empty.
    std::fs::write(retired_file(dir.path()), "{ not json").unwrap();
    assert!(
        prune_if_root_verified(
            &reg,
            "m",
            CHAIN,
            Some(&lib),
            Some(lib.root()),
            Some(lib.root())
        )
        .is_empty()
    );
    assert!(reg.retired("m").is_err());

    // Provenance never filters on the local rootfile alone.
    let dir2 = tempfile::tempdir().unwrap();
    let (reg2, _) = registry_with_two_retired(dir2.path()).await;
    let mut prov = MachineProvenance::default();
    apply_stored(&mut prov, &reg2, "m", CHAIN, None);
    assert_eq!(prov.retained_packages.len(), 2);
}

/// The configured connection is agent-editable: when it lies (reports the
/// local root) and the built-in reference endpoints disagree or do not
/// answer, nothing is pruned.
#[tokio::test]
async fn a_lying_configured_endpoint_prunes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, lib) = registry_with_two_retired(dir.path()).await;
    let lie = Some(lib.root());
    let honest = Some(alloy::primitives::B256::repeat_byte(9));
    assert!(prune_if_root_verified(&reg, "m", CHAIN, Some(&lib), lie, honest).is_empty());
    assert!(prune_if_root_verified(&reg, "m", CHAIN, Some(&lib), lie, None).is_empty());
    assert!(prune_if_root_verified(&reg, "m", CHAIN, Some(&lib), None, lie).is_empty());
    assert_eq!(retired_ids(&reg).len(), 2);

    // The reference read in tests is set per thread and never reaches the network.
    TEST_REFERENCE_ROOT.with(|r| *r.borrow_mut() = honest);
    let reference = reference_root("base", alloy::primitives::Address::ZERO).await;
    TEST_REFERENCE_ROOT.with(|r| *r.borrow_mut() = None);
    assert!(prune_if_root_verified(&reg, "m", CHAIN, Some(&lib), lie, reference).is_empty());
    assert_eq!(retired_ids(&reg).len(), 2);
}

#[test]
fn reinstalling_keeps_the_retired_record() {
    let dir = tempfile::tempdir().unwrap();
    let reg = PackageRegistry::new(dir.path().to_path_buf());
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    reg.retire("m", "cur/a", |_| exit_status()).unwrap();
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    assert_eq!(retired_ids(&reg), vec!["cur/a".to_string()]);

    let levels = |reg: &PackageRegistry| -> Vec<Severity> {
        reg.retired("m")
            .unwrap()
            .iter()
            .filter_map(|r| r.last_status.get(ROOTED_PID).map(|s| s.level))
            .collect()
    };
    // Removed again before its feed spoke: the Exit claim is not replaced.
    reg.retire("m", "cur/a", |p| {
        last_status(p, CHAIN, None, p.installed_at_unix)
    })
    .unwrap();
    assert!(levels(&reg).contains(&Severity::Exit), "{:?}", levels(&reg));

    // Removed after its own verified feed spoke: that status replaces them.
    reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
    let mut feed = crate::feed::MachineFeed::default();
    feed.severities.insert(ROOTED_PID.into(), Severity::Normal);
    feed.last_success_unix = Some(1);
    reg.retire("m", "cur/a", |p| {
        last_status(p, CHAIN, Some(&feed), p.installed_at_unix - 1)
    })
    .unwrap();
    assert!(
        levels(&reg).iter().all(|l| *l == Severity::Normal),
        "{:?}",
        levels(&reg)
    );
}

#[test]
fn a_reinstalled_version_cannot_drop_the_removed_egress_claim() {
    let mut v = demo_manifest("cur/a", Some("http://127.0.0.1:1"));
    v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(ROOTED_PID);
    sign_manifest(&mut v, VECTORS_KEY);
    let quiet = InstalledPackage {
        manifest: serde_json::from_value(v).unwrap(),
        ..package("cur/a", ROOTED_PID)
    };
    let mut prov = build(CHAIN, &[], std::slice::from_ref(&quiet));
    assert_eq!(
        crate::packages::provenance::egress_listed_by(&prov.packages, "aavev3.add_collateral.USDC"),
        None
    );
    apply(
        &mut prov,
        CHAIN,
        &[RetiredPackage::new(
            package("cur/a", ROOTED_PID),
            exit_status(),
        )],
        &[quiet],
    );
    assert_eq!(
        crate::packages::provenance::egress_listed_by(&prov.packages, "aavev3.add_collateral.USDC"),
        Some("cur/a")
    );
}

#[cfg(feature = "write")]
mod policy {
    use super::*;
    use crate::policy::{Severity as P, SeverityResolution as R, SeveritySource};

    fn sources_with(
        prov: MachineProvenance,
        cache: crate::feed::FeedCache,
    ) -> crate::feed::ScopedFeedSources {
        let shared = std::sync::Arc::new(std::sync::RwLock::new(BTreeMap::from([(
            "m".to_string(),
            prov,
        )])));
        crate::feed::ScopedFeedSources::new(cache, shared)
    }

    fn sources(prov: MachineProvenance) -> crate::feed::ScopedFeedSources {
        sources_with(prov, crate::feed::FeedCache::new())
    }

    fn claim(level: Severity, verified: bool) -> RetainedClaim {
        RetainedClaim {
            package_id: "cur/a".into(),
            status: RetainedStatus {
                level,
                verified,
                failed_verification: false,
                unknown: false,
            },
            lift_after_unix: 10,
            current_feeds: Vec::new(),
        }
    }

    fn verified_feed(level: Severity, at: i64) -> crate::feed::MachineFeed {
        let mut feed = crate::feed::MachineFeed::default();
        feed.severities.insert(ROOTED_PID.into(), level);
        feed.last_success_unix = Some(at);
        feed
    }

    #[test]
    fn the_curator_exit_survives_removal() {
        let mut prov = build(CHAIN, &[], &[]);
        apply(
            &mut prov,
            CHAIN,
            &[RetiredPackage::new(
                package("cur/a", ROOTED_PID),
                exit_status(),
            )],
            &[],
        );
        let src = sources(prov);
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit)
        );
        // With a normal last status, the missing feed still holds increases.
        let mut normal = build(CHAIN, &[], &[]);
        let mut status = exit_status();
        status.get_mut(ROOTED_PID).unwrap().level = Severity::Normal;
        apply(
            &mut normal,
            CHAIN,
            &[RetiredPackage::new(package("cur/a", ROOTED_PID), status)],
            &[],
        );
        let held = sources(normal).severity_resolution("m", Some(ROOTED_PID));
        assert_eq!(held.level(), P::Caution);
        assert!(held.unverified_reason().unwrap().contains("was removed"));
        // Unrelated positions and machine-level actions are not touched.
        assert_eq!(src.severity_resolution("m", Some("999")), R::Ungoverned);
        assert_eq!(src.severity_resolution("m", None), R::Ungoverned);
    }

    /// Retire, reinstall: Exit holds until the package's own verified feed
    /// speaks after the reinstall, then the fresh status decides.
    #[test]
    fn reinstalling_does_not_lift_exit_until_a_fresh_curator_status() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
        reg.retire("m", "cur/a", |_| exit_status()).unwrap();
        let reinstalled = InstalledPackage {
            installed_at_unix: chrono::Utc::now().timestamp(),
            ..package("cur/a", ROOTED_PID)
        };
        let at = reinstalled.installed_at_unix;
        reg.install("m", reinstalled).unwrap();

        let mut prov = build(CHAIN, &[], &reg.list("m").unwrap());
        apply_stored(&mut prov, &reg, "m", CHAIN, None);
        let cache = crate::feed::FeedCache::new();
        let src = sources_with(prov, cache.clone());
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit),
            "a reinstall alone never lowers the retained status"
        );
        // A stale snapshot (fetched before the reinstall) lifts nothing.
        cache.insert_package_for_test("m", "cur/a", verified_feed(Severity::Normal, at - 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit)
        );
        // A fresh verified status decides, as for any package.
        cache.insert_package_for_test("m", "cur/a", verified_feed(Severity::Normal, at + 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Normal)
        );
    }

    /// Concurrent retire/reinstall from independent handles and a feed
    /// writing stale snapshots: no retired claim is lost and nothing lifts.
    #[test]
    fn concurrent_retire_reinstall_and_stale_feed_writes_never_lose_the_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        PackageRegistry::new(path.clone())
            .install("m", package("cur/a", ROOTED_PID))
            .unwrap();
        let cache = crate::feed::FeedCache::new();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (cache, stop) = (cache.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    // A poller's late write of data fetched long ago.
                    cache.insert_package_for_test("m", "cur/a", verified_feed(Severity::Normal, 1));
                }
            })
        };
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let reg = PackageRegistry::new(path);
                    let mut retired = 0;
                    for _ in 0..10 {
                        if reg.retire("m", "cur/a", |_| exit_status()).is_ok() {
                            retired += 1;
                        }
                        let _ = reg.install("m", package("cur/a", ROOTED_PID));
                    }
                    retired
                })
            })
            .collect();
        let total: usize = workers.into_iter().map(|w| w.join().unwrap()).sum();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        writer.join().unwrap();

        let reg = PackageRegistry::new(path);
        let records = reg.retired("m").unwrap();
        assert_eq!(records.len(), total, "every retire left its record");
        assert!(total > 0);
        assert!(
            records
                .iter()
                .all(|r| r.last_status[ROOTED_PID].level == Severity::Exit)
        );
        let installed = reg.list("m").unwrap();
        let mut prov = build(CHAIN, &[], &installed);
        apply_stored(&mut prov, &reg, "m", CHAIN, None);
        assert_eq!(
            sources_with(prov, cache).severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit)
        );
    }

    #[test]
    fn unreadable_records_make_every_position_exit_only_and_refuse_harvests() {
        let prov = MachineProvenance {
            records_unreadable: Some(UNREADABLE_REASON.into()),
            ..Default::default()
        };
        assert!(unreadable_refusal(&prov).is_some());
        let r = sources(prov).severity_resolution("m", Some(ROOTED_PID));
        assert_eq!(r.level(), P::Blacklist);
        assert!(
            r.unverified_reason().is_some(),
            "held, not a curator signal"
        );
    }

    #[test]
    fn merge_rules() {
        let never = |_: &RetainedClaim| false;
        let merged = merge_retained(
            R::Ungoverned,
            &[claim(Severity::Caution, false)],
            None,
            never,
        );
        assert_eq!(merged.level(), P::Caution);
        assert!(merged.unverified_reason().is_some());
        let blk = merge_retained(
            R::Ungoverned,
            &[claim(Severity::Blacklist, false)],
            None,
            never,
        );
        assert_eq!(blk.level(), P::Blacklist);
        // A stricter live signal wins.
        assert_eq!(
            merge_retained(
                R::Curator(P::Blacklist),
                &[claim(Severity::Exit, true)],
                None,
                never
            ),
            R::Curator(P::Blacklist)
        );
        // A lifted claim no longer binds.
        assert_eq!(
            merge_retained(
                R::Curator(P::Normal),
                &[claim(Severity::Exit, true)],
                None,
                |_| true
            ),
            R::Curator(P::Normal)
        );
        // Lifting needs a fresh, verified, served feed.
        let c = claim(Severity::Exit, true);
        assert!(!lifts(&c, None));
        assert!(!lifts(&c, Some(&verified_feed(Severity::Normal, 10))));
        assert!(lifts(&c, Some(&verified_feed(Severity::Normal, 11))));
        let mut absent = verified_feed(Severity::Normal, 11);
        absent.feed_absent = Some("gone".into());
        assert!(!lifts(&c, Some(&absent)));
    }

    #[test]
    fn a_rooted_egress_of_a_removed_package_is_never_neutral() {
        use crate::instructions::direction::Direction;
        use crate::pipeline::{HarvestDirection, harvest_direction};
        let mut prov = build(CHAIN, &[], &[]);
        assert_eq!(
            harvest_direction(&prov.packages, "aavev3.add_collateral.USDC"),
            HarvestDirection::Silent,
            "before the fix: no package, so the harvest read as neutral"
        );
        apply(
            &mut prov,
            CHAIN,
            &[RetiredPackage::new(
                package("cur/a", ROOTED_PID),
                BTreeMap::new(),
            )],
            &[],
        );
        assert_eq!(
            harvest_direction(&prov.packages, "aavev3.add_collateral.USDC"),
            HarvestDirection::Declared(Direction::Increase)
        );
    }

    /// The loaded root's record as composition wrote it from `cur/a` (its real
    /// leaves), with `config` and the keys each leaf reads.
    fn record_with(
        config: BTreeMap<String, String>,
        refs: Option<std::collections::BTreeSet<String>>,
    ) -> crate::compose::RecordLeaves {
        let pkg = package("cur/a", ROOTED_PID);
        let doc = crate::compose::CaliberDoc {
            chain_id: CHAIN,
            caliber_address: "0x1".into(),
            positions: pkg
                .manifest
                .chain_section(CHAIN)
                .unwrap()
                .positions
                .iter()
                .map(|p| crate::compose::package_leaf("cur/a", p))
                .collect(),
            package_config: config,
        };
        crate::compose::RecordLeaves::with_refs(&doc, |_| refs.clone())
    }

    /// The demo leaves read no package config key.
    fn record() -> crate::compose::RecordLeaves {
        record_with(BTreeMap::new(), Some(Default::default()))
    }

    /// Fixtures: `cur/a` was removed with `status` recorded for the rooted
    /// position (`None`: no status recorded); `current` is installed.
    fn moved_with(
        status: Option<RetainedStatus>,
        current: &[InstalledPackage],
        record: Option<&crate::compose::RecordLeaves>,
    ) -> (crate::feed::FeedCache, crate::feed::ScopedFeedSources, i64) {
        let retired = RetiredPackage::new(
            package("cur/a", ROOTED_PID),
            status
                .map(|s| BTreeMap::from([(ROOTED_PID.to_string(), s)]))
                .unwrap_or_default(),
        );
        let removed_at = retired.removed_at_unix;
        let mut prov = build(CHAIN, &[], current);
        apply_with(&mut prov, CHAIN, &[retired], current, record);
        let cache = crate::feed::FeedCache::new();
        (cache.clone(), sources_with(prov, cache), removed_at)
    }

    fn moved(
        status: RetainedStatus,
        current: &[InstalledPackage],
    ) -> (crate::feed::FeedCache, crate::feed::ScopedFeedSources, i64) {
        moved_with(Some(status), current, Some(&record()))
    }

    /// What Orbit itself writes at removal when it polled the feed since the
    /// install, reached the curator, and never held verified data for the
    /// position: an unverified Caution, proven "never verified".
    fn orbit_default() -> RetainedStatus {
        let polled = crate::feed::MachineFeed {
            last_contact_unix: Some(10),
            ..Default::default()
        };
        let s = last_status(&package("cur/a", ROOTED_PID), CHAIN, Some(&polled), 0);
        s[ROOTED_PID]
    }

    /// What Orbit writes when it can't tell: a removal right after a restart
    /// (no cache entry), or after a first poll that never reached the curator.
    fn unknown_statuses() -> [RetainedStatus; 2] {
        let pkg = package("cur/a", ROOTED_PID);
        let failed_poll = crate::feed::MachineFeed {
            last_error: Some("connection refused".into()),
            ..Default::default()
        };
        [
            last_status(&pkg, CHAIN, None, 0)[ROOTED_PID],
            last_status(&pkg, CHAIN, Some(&failed_poll), 0)[ROOTED_PID],
        ]
    }

    fn verified_exit() -> RetainedStatus {
        RetainedStatus {
            level: Severity::Exit,
            verified: true,
            failed_verification: false,
            unknown: false,
        }
    }

    /// A full verified response at `at` that serves the rooted position with
    /// `level` (the payload is the signed test vector, re-keyed).
    fn served(level: Severity, at: i64) -> crate::feed::MachineFeed {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/data-feed-vectors.json"
        ))
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let mut p: crate::feed::PositionFeed =
            serde_json::from_value(v["vectors"][0]["payload"].clone()).unwrap();
        p.position_id = ROOTED_PID.into();
        let mut feed = verified_feed(level, at);
        feed.positions.insert(ROOTED_PID.into(), p);
        feed
    }

    /// `package` re-signed as another curator: another id, or the same id
    /// with another signing key.
    fn other_curator(id: &str, pid: &str, curator_id: &str, pubkey: &str) -> InstalledPackage {
        let mut v = demo_manifest(id, Some("http://127.0.0.1:1"));
        v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(pid);
        v["curator"]["id"] = serde_json::json!(curator_id);
        v["curator"]["pubkey"] = serde_json::json!(pubkey);
        sign_manifest(&mut v, VECTORS_KEY);
        InstalledPackage {
            manifest: serde_json::from_value(v).unwrap(),
            ..package(id, pid)
        }
    }

    /// A same-curator package that declares `pid` with the same leaf as
    /// [`package`], with `feed` or none (the orbit-free shape), and `config`.
    fn twin(id: &str, feed: bool, config: serde_json::Value) -> InstalledPackage {
        let mut v = demo_manifest(id, feed.then_some("http://127.0.0.1:1"));
        v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(ROOTED_PID);
        v["chains"]["8453"]["config"] = config;
        sign_manifest(&mut v, VECTORS_KEY);
        InstalledPackage {
            manifest: serde_json::from_value(v).unwrap(),
            ..package(id, ROOTED_PID)
        }
    }

    fn feedless(id: &str) -> InstalledPackage {
        twin(id, false, serde_json::json!({}))
    }

    /// What Orbit writes for a position with no verified data: an unverified
    /// Caution, marked when data that failed verification arrived since the
    /// install (and only then).
    #[test]
    fn v18n_327_the_no_data_status_records_a_failed_verification() {
        let pkg = package("cur/a", ROOTED_PID);
        assert_eq!(
            orbit_default(),
            RetainedStatus {
                level: Severity::Caution,
                verified: false,
                failed_verification: false,
                unknown: false,
            }
        );
        // No answer held is unknown, never Orbit's default.
        for s in unknown_statuses() {
            assert!(!s.verified && s.unknown, "{s:?}");
        }
        // Verified data from before the install (a reinstall) is unknown too.
        let before = crate::feed::MachineFeed {
            last_success_unix: Some(5),
            last_contact_unix: Some(5),
            ..Default::default()
        };
        assert!(last_status(&pkg, CHAIN, Some(&before), 10)[ROOTED_PID].unknown);
        // The curator says it serves no such feed: proven empty.
        let absent = crate::feed::MachineFeed {
            feed_absent: Some("not served".into()),
            ..Default::default()
        };
        assert!(!last_status(&pkg, CHAIN, Some(&absent), 10)[ROOTED_PID].unknown);
        let mut feed = crate::feed::MachineFeed {
            last_verification_failure_unix: Some(50),
            ..Default::default()
        };
        let s = last_status(&pkg, CHAIN, Some(&feed), 10);
        assert!(!s[ROOTED_PID].verified && s[ROOTED_PID].failed_verification);
        feed.last_verification_failure_unix = Some(5);
        let s = last_status(&pkg, CHAIN, Some(&feed), 10);
        assert!(!s[ROOTED_PID].failed_verification, "before the install");
        // Records without the markers read as Orbit's own default.
        let old: RetainedStatus =
            serde_json::from_str(r#"{"level":"caution","verified":false}"#).unwrap();
        assert_eq!(old, orbit_default());
    }

    /// One curator: the old package was removed while a package of the same
    /// curator with a feed declares the same leaf. That curator's fresh
    /// verified status for the position decides, with no owner step.
    #[test]
    fn v18n_327_a_current_feed_with_the_same_leaf_lifts_the_departed_claim() {
        let (cache, src, removed_at) = moved(orbit_default(), &[package("cur/c", ROOTED_PID)]);
        let held = src.severity_resolution("m", Some(ROOTED_PID));
        assert_eq!(held.level(), P::Caution);
        assert!(held.unverified_reason().is_some(), "{held:?}");
        cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, removed_at + 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Normal)
        );
        use crate::policy::StalenessSource;
        let view = src.feed_view("m", Some(ROOTED_PID));
        assert!(view.governed && view.age_s.is_some(), "{view:?}");
        cache.insert_package_for_test("m", "cur/c", served(Severity::Blacklist, removed_at + 6));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Blacklist)
        );
    }

    /// A position both packages declare as having no curator data: the removed
    /// feed's silence about it was no caution, so the current feed's answer
    /// (which also leaves it out) decides. Any other omitted position stays a
    /// caution, and with no current feed nothing is lifted.
    #[test]
    fn a_position_without_curator_data_by_design_is_not_held_after_a_replacement() {
        let no_data = |id: &str| {
            let pkg = package(id, ROOTED_PID);
            let mut v = serde_json::to_value(&pkg.manifest).unwrap();
            v["chains"]["8453"]["positions"][0]["market_data"] = serde_json::json!("none");
            InstalledPackage {
                manifest: serde_json::from_value(v).unwrap(),
                ..pkg
            }
        };
        let answered = |at: i64| crate::feed::MachineFeed {
            last_success_unix: Some(at),
            last_contact_unix: Some(at),
            ..Default::default()
        };
        let removed = last_status(&no_data("cur/a"), CHAIN, Some(&answered(10)), 0);
        assert_eq!(removed[ROOTED_PID].level, Severity::Normal);
        let omitted = removed.iter().find(|(k, _)| *k != ROOTED_PID).unwrap().1;
        assert_eq!(omitted.level, Severity::Caution);

        let (cache, src, removed_at) = moved(removed[ROOTED_PID], &[no_data("cur/c")]);
        cache.insert_package_for_test("m", "cur/c", answered(removed_at + 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Normal)
        );

        let (_, src, _) = moved(removed[ROOTED_PID], &[]);
        assert_ne!(
            src.severity_resolution("m", Some(ROOTED_PID)).level(),
            P::Normal,
            "no package speaks for the position any more"
        );
    }

    /// A twin installed after the removal lifts only on data verified after its
    /// own install, not on anything cached in between.
    #[test]
    fn v18n_327_a_twin_installed_after_the_removal_lifts_only_on_its_own_newer_data() {
        let later = chrono::Utc::now().timestamp() + 100;
        let installed_later = InstalledPackage {
            installed_at_unix: later,
            ..package("cur/c", ROOTED_PID)
        };
        let (cache, src, removed_at) = moved(verified_exit(), &[installed_later]);
        assert!(later > removed_at);
        cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, later - 50));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit),
            "data from between the removal and the twin's install"
        );
        cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, later + 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Normal)
        );
    }

    /// A VERIFIED Exit the departed curator really sent is replaced only by the
    /// same curator's own newer verified status for that position. Another
    /// curator's twin (another id, or the same id with another key) never lifts
    /// it, however fresh its feed.
    #[test]
    fn v18n_327_a_verified_exit_is_replaced_only_by_the_same_curators_newer_status() {
        for twin in [
            other_curator(
                "cur/c",
                ROOTED_PID,
                "othercurator",
                "0x00000000000000000000000000000000000000c1",
            ),
            other_curator(
                "cur/c",
                ROOTED_PID,
                "dialectic",
                "0x00000000000000000000000000000000000000c1",
            ),
        ] {
            let (cache, src, removed_at) = moved(verified_exit(), &[twin]);
            cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, removed_at + 5));
            assert_eq!(
                src.severity_resolution("m", Some(ROOTED_PID)),
                R::Curator(P::Exit),
                "another curator's twin lifted the departed curator's exit"
            );
        }
        let (cache, src, removed_at) = moved(verified_exit(), &[package("cur/c", ROOTED_PID)]);
        cache.insert_package_for_test("m", "cur/c", served(Severity::Caution, removed_at + 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Caution),
            "the same curator's fresh verified word on the position replaces it"
        );
    }

    /// The same curator's feed lifts nothing unless it served a verified status
    /// for THIS position after the removal.
    #[test]
    fn v18n_327_an_unverified_stale_absent_or_unserved_current_feed_does_not_lift() {
        let (cache, src, removed_at) = moved(verified_exit(), &[package("cur/c", ROOTED_PID)]);
        let still_exit = |why: &str| {
            assert_eq!(
                src.severity_resolution("m", Some(ROOTED_PID)),
                R::Curator(P::Exit),
                "{why}"
            );
        };
        still_exit("no verified data from the current feed");
        cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, removed_at));
        still_exit("fetched before the removal");
        let mut absent = served(Severity::Normal, removed_at + 5);
        absent.feed_absent = Some("gone".into());
        cache.insert_package_for_test("m", "cur/c", absent);
        still_exit("a feed the curator does not serve");
        let never = crate::feed::MachineFeed {
            last_contact_unix: Some(removed_at + 5),
            ..Default::default()
        };
        cache.insert_package_for_test("m", "cur/c", never);
        still_exit("contact without a verified response");
        cache.insert_package_for_test(
            "m",
            "cur/c",
            verified_feed(Severity::Normal, removed_at + 5),
        );
        still_exit("a fresh poll that served no payload for this position");
        let mut omitted = served(Severity::Normal, removed_at + 5);
        omitted
            .first_absence_unix
            .insert(ROOTED_PID.into(), removed_at + 5);
        cache.insert_package_for_test("m", "cur/c", omitted);
        still_exit("the latest verified response omitted the position");
    }

    /// With no current package of the same curator declaring the root's leaf
    /// (none, an unrelated one, one whose leaf differs, or no record of the
    /// root to compare against), the departed status binds.
    #[test]
    fn v18n_327_a_departed_claim_still_binds_without_a_current_governor() {
        let mut v = demo_manifest("cur/c", Some("http://127.0.0.1:1"));
        v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(ROOTED_PID);
        v["chains"]["8453"]["positions"][0]["vars"]["vault_address"] =
            serde_json::json!("0x0000000000000000000000000000000000000ccc");
        sign_manifest(&mut v, VECTORS_KEY);
        let other_leaf = InstalledPackage {
            manifest: serde_json::from_value(v).unwrap(),
            ..package("cur/c", ROOTED_PID)
        };
        let unrelated = package("cur/u", "999");
        let rec = record();
        for (current, record) in [
            (vec![], Some(&rec)),
            (vec![unrelated], Some(&rec)),
            (vec![other_leaf], Some(&rec)),
            (vec![package("cur/c", ROOTED_PID)], None),
        ] {
            let (cache, src, removed_at) = moved_with(Some(verified_exit()), &current, record);
            for id in ["cur/c", "cur/u"] {
                cache.insert_package_for_test("m", id, served(Severity::Normal, removed_at + 5));
            }
            assert_eq!(
                src.severity_resolution("m", Some(ROOTED_PID)),
                R::Curator(P::Exit),
                "{current:?}"
            );
        }
        let (_, src, _) = moved(orbit_default(), &[]);
        let held = src.severity_resolution("m", Some(ROOTED_PID));
        assert_eq!(held.level(), P::Caution);
        assert!(held.unverified_reason().is_some());
    }

    /// The record's config holds four keys, the leaf reads only
    /// `unsigned_math_helper_address`, and the twin declares only two keys.
    /// Strict on the keys the leaf reads, and only those.
    #[test]
    fn v18n_327_only_the_keys_the_leaf_reads_must_match() {
        let math = "0x00000000000000000000000000000000000000aa";
        let lens = "0x00000000000000000000000000000000000000dd";
        let config: BTreeMap<String, String> = [
            (
                "caliber_helper_address",
                "0x00000000000000000000000000000000000000c0",
            ),
            (
                "morpho_address",
                "0x00000000000000000000000000000000000000c1",
            ),
            ("morpho_v2_liquidity_lens_address", lens),
            ("unsigned_math_helper_address", math),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let reads: std::collections::BTreeSet<String> =
            ["unsigned_math_helper_address".to_string()].into();
        let rec = record_with(config.clone(), Some(reads));
        let cases = [
            // Missing two keys the leaf does not read: the same leaf.
            (
                serde_json::json!({ "morpho_v2_liquidity_lens_address": lens, "unsigned_math_helper_address": math }),
                true,
            ),
            // The read key missing: not the same.
            (
                serde_json::json!({ "morpho_v2_liquidity_lens_address": lens }),
                false,
            ),
            // The read key at another value: not the same.
            (
                serde_json::json!({ "morpho_v2_liquidity_lens_address": lens,
                    "unsigned_math_helper_address": "0x00000000000000000000000000000000000000bb" }),
                false,
            ),
        ];
        for (config, same) in cases {
            let (cache, src, removed_at) = moved_with(
                Some(verified_exit()),
                &[twin("cur/c", true, config.clone())],
                Some(&rec),
            );
            cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, removed_at + 5));
            let lifted = src.severity_resolution("m", Some(ROOTED_PID)) == R::Curator(P::Normal);
            assert_eq!(lifted, same, "{config}");
        }
        // Keys that cannot be derived offline: never the same.
        let unknown = record_with(config, None);
        let (cache, src, removed_at) = moved_with(
            Some(verified_exit()),
            &[twin(
                "cur/c",
                true,
                serde_json::json!({ "unsigned_math_helper_address": math }),
            )],
            Some(&unknown),
        );
        cache.insert_package_for_test("m", "cur/c", served(Severity::Normal, removed_at + 5));
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit)
        );
    }

    /// A same-curator package WITHOUT a feed declaring the same leaf clears
    /// Orbit's own no-data default (as Orbit writes it), and no status
    /// recorded. A verified status or a failed verification keeps the hold;
    /// another curator's feedless twin clears nothing.
    #[test]
    fn v18n_327_a_feedless_twin_clears_only_orbits_own_no_data_default() {
        use crate::policy::StalenessSource;
        let rec = record();
        for status in [Some(orbit_default()), None] {
            let (_, src, _) = moved_with(status, &[feedless("cur/free")], Some(&rec));
            let r = src.severity_resolution("m", Some(ROOTED_PID));
            assert_eq!(r.level(), P::Normal, "{status:?}: {r:?}");
            assert!(!src.feed_view("m", Some(ROOTED_PID)).expects_feed);
        }
        let failed = RetainedStatus {
            failed_verification: true,
            ..orbit_default()
        };
        let (_, src, _) = moved(failed, &[feedless("cur/free")]);
        let r = src.severity_resolution("m", Some(ROOTED_PID));
        assert_eq!(r.level(), P::Caution, "{r:?}");
        assert!(r.unverified_reason().is_some());
        // A removal right after a restart, or after a failed first poll, keeps
        // the hold.
        for unknown in unknown_statuses() {
            let (_, src, _) = moved(unknown, &[feedless("cur/free")]);
            let r = src.severity_resolution("m", Some(ROOTED_PID));
            assert_eq!(r.level(), P::Caution, "{unknown:?}: {r:?}");
            assert!(r.unverified_reason().is_some());
            assert!(!twin_without_feed_clears(Some(unknown)));
        }
        let (_, src, _) = moved(verified_exit(), &[feedless("cur/free")]);
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)),
            R::Curator(P::Exit)
        );
        let mut v = demo_manifest("cur/free", None);
        v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(ROOTED_PID);
        v["curator"]["id"] = serde_json::json!("othercurator");
        sign_manifest(&mut v, VECTORS_KEY);
        let foreign = InstalledPackage {
            manifest: serde_json::from_value(v).unwrap(),
            ..package("cur/free", ROOTED_PID)
        };
        let (_, src, _) = moved(orbit_default(), &[foreign]);
        assert_eq!(
            src.severity_resolution("m", Some(ROOTED_PID)).level(),
            P::Caution
        );
        assert!(!twin_without_feed_clears(Some(verified_exit())));
        assert!(!twin_without_feed_clears(Some(failed)));
        assert!(twin_without_feed_clears(Some(orbit_default())));
        assert!(twin_without_feed_clears(None));
    }

    /// Safes already in this state on upgrade: the retired record and the
    /// current installs are read from disk as an older version stored them (no
    /// failed-verification marker). A twin with a feed lifts on its next
    /// verified status for the position; a feedless twin clears Orbit's default
    /// at once. Nothing signed.
    #[test]
    fn v18n_327_a_safe_already_stuck_recovers_from_its_stored_records() {
        for feed in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let reg = PackageRegistry::new(dir.path().to_path_buf());
            reg.install("m", package("cur/a", ROOTED_PID)).unwrap();
            reg.install("m", twin("cur/c", feed, serde_json::json!({})))
                .unwrap();
            // As an older version wrote it: `{"level":"caution","verified":false}`.
            reg.retire("m", "cur/a", |_| {
                BTreeMap::from([(
                    ROOTED_PID.to_string(),
                    serde_json::from_str(r#"{"level":"caution","verified":false}"#).unwrap(),
                )])
            })
            .unwrap();
            let raw = std::fs::read_to_string(retired_file(dir.path())).unwrap();
            assert!(!raw.contains("failed_verification"));
            let removed_at = reg.retired("m").unwrap()[0].removed_at_unix;
            let mut prov = build(CHAIN, &[], &reg.list("m").unwrap());
            apply_stored(&mut prov, &reg, "m", CHAIN, Some(&record()));
            let cache = crate::feed::FeedCache::new();
            let src = sources_with(prov, cache.clone());
            if feed {
                assert_eq!(
                    src.severity_resolution("m", Some(ROOTED_PID)).level(),
                    P::Caution
                );
                cache.insert_package_for_test(
                    "m",
                    "cur/c",
                    served(Severity::Normal, removed_at + 5),
                );
                assert_eq!(
                    src.severity_resolution("m", Some(ROOTED_PID)),
                    R::Curator(P::Normal)
                );
            } else {
                assert_eq!(
                    src.severity_resolution("m", Some(ROOTED_PID)).level(),
                    P::Normal
                );
            }
        }
    }

    #[test]
    fn the_refusal_hint_never_suggests_removing_a_package() {
        let src = include_str!("../policy/engine.rs");
        assert!(!src.contains("remove the package that disagrees"));
    }
}
