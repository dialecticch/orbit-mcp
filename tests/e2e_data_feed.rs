//! Curator data-feed consumer behaviour that needs the full crate surface.
//!
//! The reference curator implementation is no longer in the repo. Orbit is the
//! feed's consumer: it polls a curator's HTTP endpoint and verifies every
//! payload's signature, whoever serves it. Covered elsewhere:
//!
//!   - signature verification against the published spec vectors:
//!     `feed::tests::verifies_the_published_spec_vectors`;
//!   - tampered / wrong-key / cross-domain rejection:
//!     `feed::tests::rejects_tampered_wrong_key_and_cross_domain`;
//!   - staleness tiers and severity binding: `policy::sources` and the
//!     pipeline's feed tests.
//!
//! Not covered: an end-to-end run against a real HTTP server over live Base data.

#![cfg(feature = "write")]

use orbit_mcp::{
    feed::{FeedCache, MachineFeed, ScopedFeedSources, Severity},
    packages::provenance::{MachineProvenance, PackageRef, ProvenanceMap},
    policy::SeveritySource,
};

/// Live Base machine (a real deployment — READ ONLY here).
const STEAKHOUSE_PID: &str = "124950897666043067778490963210168271104";
const GAUNTLET_PID: &str = "139413950872178327618780794029720272648";

/// Feeds are package-scoped, so severity is only ever read through a
/// package that governs the position.
const PKG: &str = "dialectic/base-reference";

/// Provenance in which PKG governs every position the test touches, wired
/// into the package-aware policy source (there is no unscoped cache view).
fn scoped(cache: &FeedCache, positions: &[&str]) -> ScopedFeedSources {
    let mut prov = MachineProvenance::default();
    prov.feed_packages.push(PKG.to_string());
    for pid in positions {
        prov.governors
            .entry((*pid).to_string())
            .or_default()
            .push(PackageRef {
                directions: Default::default(),
                package_id: PKG.into(),
                has_feed: true,
                egress: vec![],
            });
    }
    let mut map = ProvenanceMap::new();
    map.insert("base_safe".to_string(), prov);
    ScopedFeedSources::new(
        cache.clone(),
        std::sync::Arc::new(std::sync::RwLock::new(map)),
    )
}

/// Silence is not consent: a position in the rootfile that a VERIFIED response
/// omits becomes `caution`, and the absence clock starts at that response.
#[test]
fn missing_position_becomes_caution_after_a_verified_response() {
    let cache = FeedCache::new();
    let mut f = MachineFeed::default();
    // never fetched: severity says nothing (staleness handles it)
    assert_eq!(f.severity_for(STEAKHOUSE_PID), Severity::Normal);
    f.last_success_unix = Some(chrono::Utc::now().timestamp());
    cache.insert_package_for_test("base_safe", PKG, f);
    assert_eq!(
        scoped(&cache, &[STEAKHOUSE_PID, GAUNTLET_PID]).severity("base_safe", Some(STEAKHOUSE_PID)),
        orbit_mcp::policy::Severity::Caution,
        "a covered position the curator dropped is caution, not normal"
    );
}
