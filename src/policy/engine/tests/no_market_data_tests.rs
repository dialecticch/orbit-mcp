//! A position its signed manifest declares `market_data: "none"`, in a package
//! whose feed is served: the feed's silence about it is not caution, a status
//! the curator does serve for it still applies, and every other check (price,
//! caps) is unchanged. Without the flag, nothing changes.

use super::*;
use crate::feed::{FeedCache, MachineFeed, ScopedFeedSources};
use crate::packages::{
    provenance::{self, ProvenanceMap},
    registry::InstalledPackage,
    test_support::*,
    verify_manifest,
};
use crate::policy::{SeveritySource, StalenessSource, effective_tier};
use std::sync::{Arc, RwLock};

const M: &str = "m";
const PKG: &str = "dialectic/usd-yield";
const SERVED: &str = "dialectic/usd-yield-pos-a";
const SILENT: &str = "dialectic/usd-yield-pos-b";

fn sources(flag: bool) -> (FeedCache, ScopedFeedSources) {
    let mut v = demo_manifest(PKG, Some("https://feed.example"));
    if flag {
        v["chains"]["8453"]["positions"][1]["market_data"] = serde_json::json!("none");
    }
    sign_manifest(&mut v, VECTORS_KEY);
    let m = verify_manifest(&v).unwrap();
    let pkg = InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    };
    let mut map = ProvenanceMap::new();
    map.insert(M.into(), provenance::build(8453, &[], &[pkg]));
    let cache = FeedCache::new();
    // The curator serves the package: SERVED is rated, SILENT is not in it.
    cache.insert_package_for_test(M, PKG, served(&[(SERVED, crate::feed::Severity::Normal)]));
    let s = ScopedFeedSources::new(cache.clone(), Arc::new(RwLock::new(map)));
    (cache, s)
}

fn served(rows: &[(&str, crate::feed::Severity)]) -> MachineFeed {
    let mut f = MachineFeed {
        last_success_unix: Some(chrono::Utc::now().timestamp() - 5),
        ..Default::default()
    };
    for (pid, s) in rows {
        f.severities.insert(pid.to_string(), *s);
    }
    f
}

/// What the pipeline hands the engine for an increase into `pid`.
fn decide(s: &ScopedFeedSources, pid: &str, notional: Option<u64>) -> PolicyDraft {
    let inc = f(100);
    let mut facts = facts(&inc, notional);
    facts.position_id = Some(pid.into());
    let tier = effective_tier(&mandate(), s.feed_view(M, Some(pid)));
    let res = s.severity_resolution(M, Some(pid));
    evaluate_with_severity_reason(
        &mandate(),
        &facts,
        &zero_counters(),
        tier,
        res.level(),
        res.unverified_reason(),
        "OPEN",
    )
}

#[test]
fn an_increase_into_a_flagged_silent_position_is_allowed() {
    let (_, s) = sources(true);
    let r = decide(&s, SILENT, Some(100));
    assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
}

#[test]
fn without_the_flag_the_silent_position_is_still_refused() {
    let (_, s) = sources(false);
    let r = decide(&s, SILENT, Some(100));
    assert_eq!(
        verdict_rule(&r),
        Some("severity.caution"),
        "{:?}",
        r.verdict
    );
    // The served one is unaffected either way.
    assert!(matches!(
        decide(&s, SERVED, Some(100)).verdict,
        Verdict::Allow
    ));
}

#[test]
fn a_status_the_curator_serves_for_a_flagged_position_still_binds() {
    let (cache, s) = sources(true);
    use crate::feed::Severity as F;
    for (status, rule) in [
        (F::Caution, "severity.caution"),
        (F::Exit, "severity.curator_exit_only"),
        (F::Blacklist, "severity.curator_exit_only"),
    ] {
        cache.insert_package_for_test(M, PKG, served(&[(SERVED, F::Normal), (SILENT, status)]));
        let r = decide(&s, SILENT, Some(100));
        assert_eq!(verdict_rule(&r), Some(rule), "{status:?}: {:?}", r.verdict);
    }
    // A served normal is normal.
    cache.insert_package_for_test(M, PKG, served(&[(SILENT, F::Normal)]));
    assert!(matches!(
        decide(&s, SILENT, Some(100)).verdict,
        Verdict::Allow
    ));
}

#[test]
fn an_unpriced_flagged_position_is_still_unpriceable() {
    let (_, s) = sources(true);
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
    let (_, s) = sources(true);
    // Over the per-action cap (500).
    let r = decide(&s, SILENT, Some(600));
    assert!(
        matches!(r.verdict, Verdict::Deny { .. }),
        "the cap still binds: {:?}",
        r.verdict
    );
}
