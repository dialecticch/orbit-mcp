//! A position its signed manifest declares `market_data: "none"`, in a package
//! whose feed is served: a current feed's silence about it is not a caution. The
//! package-level pauses still apply (late data, a lapsed plan, a feed with no
//! verified data), a status the curator does serve for it still binds, and every
//! other check (price, caps) is unchanged. Without the flag, nothing changes.

use super::*;
use crate::feed::{FeedCache, MachineFeed, ScopedFeedSources, Severity as F};
use crate::packages::{
    provenance::{self, ProvenanceMap},
    registry::InstalledPackage,
    test_support::*,
    verify_manifest,
};
use crate::policy::{SeverityResolution, SeveritySource, StalenessSource, effective_tier};
use std::sync::{Arc, RwLock};

const M: &str = "m";
const PKG: &str = "dialectic/usd-yield";
const OTHER: &str = "dialectic/eth-yield";
const SERVED: &str = "dialectic/usd-yield-pos-a";
const SILENT: &str = "dialectic/usd-yield-pos-b";

/// A feed-bearing package governing SERVED and SILENT, SILENT flagged or not.
fn package(id: &str, flag: bool) -> InstalledPackage {
    let mut v = demo_manifest(id, Some("https://feed.example"));
    v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(SERVED);
    v["chains"]["8453"]["positions"][1]["positionId"] = serde_json::json!(SILENT);
    if flag {
        v["chains"]["8453"]["positions"][1]["market_data"] = serde_json::json!("none");
    }
    sign_manifest(&mut v, VECTORS_KEY);
    let m = verify_manifest(&v).unwrap();
    InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    }
}

fn sources(packages: Vec<InstalledPackage>) -> (FeedCache, ScopedFeedSources) {
    let mut map = ProvenanceMap::new();
    map.insert(M.into(), provenance::build(8453, &[], &packages));
    let cache = FeedCache::new();
    let s = ScopedFeedSources::new(cache.clone(), Arc::new(RwLock::new(map)));
    (cache, s)
}

/// A verified feed fetched `age_s` ago with these statuses.
fn feed(age_s: i64, rows: &[(&str, F)]) -> MachineFeed {
    let mut f = MachineFeed {
        last_success_unix: Some(chrono::Utc::now().timestamp() - age_s),
        ..Default::default()
    };
    for (pid, s) in rows {
        f.severities.insert(pid.to_string(), *s);
    }
    f
}

/// Current: SERVED rated normal, SILENT left out.
fn current() -> MachineFeed {
    feed(5, &[(SERVED, F::Normal)])
}

/// Older than the mandate's L2 staleness limit.
fn late() -> MachineFeed {
    feed(
        mandate().staleness.l2_after_s as i64 + 60,
        &[(SERVED, F::Normal)],
    )
}

/// What the pipeline hands the engine for an increase into `pid`.
fn decide(s: &ScopedFeedSources, pid: &str, notional: Option<u64>) -> PolicyDraft {
    let inc = f(100);
    let mut facts = facts(&inc, notional);
    facts.position_id = Some(pid.into());
    let tier = effective_tier(&mandate(), s.feed_view(M, Some(pid)));
    let res = s.severity_resolution(M, Some(pid));
    let refused = s.feed_refusal(M, Some(pid));
    evaluate_with_reasons(
        &mandate(),
        &facts,
        &zero_counters(),
        tier,
        res.level(),
        res.unverified_reason(),
        res.not_covered(),
        refused.as_deref(),
        "OPEN",
    )
}

fn allowed(r: &PolicyDraft) -> bool {
    matches!(r.verdict, Verdict::Allow)
}

#[test]
fn an_increase_into_a_flagged_silent_position_is_allowed() {
    let (cache, s) = sources(vec![package(PKG, true)]);
    cache.insert_package_for_test(M, PKG, current());
    let r = decide(&s, SILENT, Some(100));
    assert!(allowed(&r), "{:?}", r.verdict);
}

#[test]
fn without_the_flag_the_silent_position_is_still_refused() {
    let (cache, s) = sources(vec![package(PKG, false)]);
    cache.insert_package_for_test(M, PKG, current());
    assert_eq!(
        s.severity_resolution(M, Some(SILENT)),
        SeverityResolution::NotCovered,
        "silence is told apart from a served caution"
    );
    let r = decide(&s, SILENT, Some(100));
    assert_eq!(
        verdict_rule(&r),
        Some("severity.caution"),
        "{:?}",
        r.verdict
    );
    let msg = format!("{:?}", r.verdict);
    assert!(msg.contains(NOT_COVERED_SENTENCE), "{msg}");
    assert!(!msg.contains(SERVED_CAUTION_SENTENCE), "{msg}");
    assert!(allowed(&decide(&s, SERVED, Some(100))));
}

#[test]
fn a_served_caution_is_not_feed_silence() {
    let (cache, s) = sources(vec![package(PKG, false)]);
    cache.insert_package_for_test(M, PKG, feed(5, &[(SILENT, F::Caution)]));
    let res = s.severity_resolution(M, Some(SILENT));
    assert!(!res.not_covered(), "{res:?}");
    assert_eq!(
        res,
        SeverityResolution::Curator(crate::policy::Severity::Caution)
    );
    let r = decide(&s, SILENT, Some(100));
    assert_eq!(verdict_rule(&r), Some("severity.caution"));
    let msg = format!("{:?}", r.verdict);
    assert!(msg.contains(SERVED_CAUTION_SENTENCE), "{msg}");
    assert!(!msg.contains(NOT_COVERED_SENTENCE), "{msg}");
}

#[test]
fn a_status_the_curator_serves_for_a_flagged_position_still_binds() {
    let (cache, s) = sources(vec![package(PKG, true)]);
    for (status, rule) in [
        (F::Caution, "severity.caution"),
        (F::Exit, "severity.curator_exit_only"),
        (F::Blacklist, "severity.curator_exit_only"),
    ] {
        cache.insert_package_for_test(M, PKG, feed(5, &[(SERVED, F::Normal), (SILENT, status)]));
        let r = decide(&s, SILENT, Some(100));
        assert_eq!(verdict_rule(&r), Some(rule), "{status:?}: {:?}", r.verdict);
    }
}

/// Late data pauses a flagged position exactly like the package's others.
#[test]
fn late_data_pauses_a_flagged_position_like_the_others() {
    let (cache, s) = sources(vec![package(PKG, true)]);
    cache.insert_package_for_test(M, PKG, late());
    let flagged = decide(&s, SILENT, Some(100));
    let served = decide(&s, SERVED, Some(100));
    assert_eq!(
        verdict_rule(&flagged),
        Some("staleness.l2"),
        "{:?}",
        flagged.verdict
    );
    assert_eq!(verdict_rule(&flagged), verdict_rule(&served));
}

/// A lapsed or unpaid plan pauses a flagged position exactly like the others,
/// with the same billing cause.
#[test]
fn a_lapsed_plan_pauses_a_flagged_position_like_the_others() {
    let (cache, s) = sources(vec![package(PKG, true)]);
    let mut f = late();
    f.lapsed = Some(crate::feed::LapseInfo {
        package: PKG.into(),
        since: None,
    });
    cache.insert_package_for_test(M, PKG, f);
    let flagged = decide(&s, SILENT, Some(100));
    let served = decide(&s, SERVED, Some(100));
    assert_eq!(
        verdict_rule(&flagged),
        Some("staleness.l2"),
        "{:?}",
        flagged.verdict
    );
    assert_eq!(
        format!("{:?}", flagged.verdict),
        format!("{:?}", served.verdict)
    );
    assert!(format!("{:?}", flagged.verdict).contains("HTTP 402"));
}

/// No verified data from the only governing package: refused, never normal.
#[test]
fn a_flagged_position_with_no_verified_data_is_refused() {
    let (_cache, s) = sources(vec![package(PKG, true)]);
    let res = s.severity_resolution(M, Some(SILENT));
    assert!(
        matches!(res, SeverityResolution::NoVerifiedData { .. }),
        "{res:?}"
    );
    assert!(!allowed(&decide(&s, SILENT, Some(100))));
}

/// Two packages flag the position; one is current, the other has no verified
/// data: refused, never normal.
#[test]
fn another_governing_feed_without_verified_data_still_refuses() {
    let (cache, s) = sources(vec![package(PKG, true), package(OTHER, true)]);
    cache.insert_package_for_test(M, PKG, current());
    let res = s.severity_resolution(M, Some(SILENT));
    assert!(
        matches!(res, SeverityResolution::NoVerifiedData { .. }),
        "a missing governing feed keeps the fail-closed default: {res:?}"
    );
    assert!(!allowed(&decide(&s, SILENT, Some(100))));
}

/// Two packages flag the position; one is current, the other is late: refused.
#[test]
fn another_governing_feed_that_is_late_still_refuses() {
    let (cache, s) = sources(vec![package(PKG, true), package(OTHER, true)]);
    cache.insert_package_for_test(M, PKG, current());
    cache.insert_package_for_test(M, OTHER, late());
    let r = decide(&s, SILENT, Some(100));
    assert_eq!(verdict_rule(&r), Some("staleness.l2"), "{:?}", r.verdict);
}

/// Every governing package flags it, all current and silent: allowed.
#[test]
fn every_governing_feed_current_and_flagging_is_allowed() {
    let (cache, s) = sources(vec![package(PKG, true), package(OTHER, true)]);
    cache.insert_package_for_test(M, PKG, current());
    cache.insert_package_for_test(M, OTHER, current());
    assert!(allowed(&decide(&s, SILENT, Some(100))));
}

/// Only the flagging package is excused: another current package's silence
/// about the same position still refuses it.
#[test]
fn a_non_flagging_package_s_silence_still_refuses() {
    let (cache, s) = sources(vec![package(PKG, true), package(OTHER, false)]);
    cache.insert_package_for_test(M, PKG, current());
    cache.insert_package_for_test(M, OTHER, current());
    assert_eq!(
        verdict_rule(&decide(&s, SILENT, Some(100))),
        Some("severity.caution")
    );
}

#[test]
fn an_unpriced_flagged_position_is_still_unpriceable() {
    let (cache, s) = sources(vec![package(PKG, true)]);
    cache.insert_package_for_test(M, PKG, current());
    let r = decide(&s, SILENT, None);
    assert_eq!(
        verdict_rule(&r),
        Some("pricing.unpriceable"),
        "{:?}",
        r.verdict
    );
}

#[test]
fn caps_still_bind_a_flagged_position() {
    let (cache, s) = sources(vec![package(PKG, true)]);
    cache.insert_package_for_test(M, PKG, current());
    let r = decide(&s, SILENT, Some(600));
    assert!(
        matches!(r.verdict, Verdict::Deny { .. }),
        "the per-action cap still binds: {:?}",
        r.verdict
    );
}
