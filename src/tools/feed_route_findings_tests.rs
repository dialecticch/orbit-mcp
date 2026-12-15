//! A declared price route the last `verify_setup` found not set is
//! named by health, onboarding and the swap quote, from the same verdict.

use super::*;
use crate::setup::requirements::{Requirement, derive_declared, feed_route_target, label};
use crate::tools::tests::offline_service;

/// The demo package, moved onto mainnet (the fixture Safe's network).
fn installed_on_mainnet(package_id: &str) -> crate::packages::registry::InstalledPackage {
    let mut v = crate::packages::test_support::demo_manifest(package_id, None);
    let section = v["chains"]["8453"].take();
    v["chains"] = serde_json::json!({ "1": section });
    v["verification"]["manifest_sig"] = serde_json::json!("");
    let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    crate::packages::registry::InstalledPackage {
        package_id: manifest.package_id.clone(),
        version: manifest.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest,
        content_hash: None,
        signed_manifest: None,
    }
}

fn verdict(unsatisfied: Vec<String>, at_unix: i64) -> crate::setup::Verdict {
    crate::setup::Verdict {
        ready: unsatisfied.is_empty(),
        at_unix,
        unsatisfied,
        third_party: Vec::new(),
    }
}

#[tokio::test]
async fn the_last_setup_checks_route_findings_reach_health_and_onboarding() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let pkg = installed_on_mainnet("dialectic/tokenized-stocks");
    svc.inner.packages.install("demo", pkg.clone()).unwrap();
    let (route_label, token) = derive_declared(
        1,
        std::slice::from_ref(&pkg),
        None,
        &crate::bridges::selection::BridgeScope::Published,
    )
    .iter()
    .find_map(|r| match r {
        Requirement::Declared { req, .. } => feed_route_target(req).map(|t| (label(r), t)),
        _ => None,
    })
    .expect("the fixture declares a feed route");

    // No verdict yet: nothing is claimed.
    assert!(svc.feed_route_findings("demo").is_empty());

    let now = chrono::Utc::now().timestamp();
    svc.inner.setup_verdicts.lock().unwrap().insert(
        "demo".into(),
        verdict(vec![route_label.clone(), "not_paused".into()], now),
    );
    let findings = svc.feed_route_findings("demo");
    assert_eq!(findings.len(), 1);
    assert!(findings[&token].contains("dialectic/tokenized-stocks"));

    let entry = feed_route_health_entry("demo", &findings).unwrap();
    assert_eq!(entry["what"], "feed_routes");
    assert_eq!(entry["safe"], "demo");
    assert_eq!(entry["tokens"][0], token.to_checksum(None));
    let consequence = entry["consequence"].as_str().unwrap();
    assert!(
        consequence.contains("1 price route not set"),
        "{consequence}"
    );
    assert!(
        consequence.contains("dialectic/tokenized-stocks"),
        "{consequence}"
    );
    assert!(entry["remedy"].as_str().unwrap().contains("verify_setup"));

    // Health says it, as verify_setup did.
    let health: serde_json::Value = serde_json::from_str(
        &svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
            .await
            .unwrap()
            .content[0]
            .as_text()
            .unwrap()
            .text,
    )
    .unwrap();
    assert!(
        health["blocking"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["what"] == "feed_routes" && b["safe"] == "demo"),
        "{}",
        health["blocking"]
    );

    // And so does the onboarding status.
    let status: serde_json::Value = serde_json::from_str(
        &svc.get_onboarding_status(Parameters(crate::tools::OnboardingStatusArgs {
            detail: None,
            machine: Some("demo".into()),
            chain: None,
        }))
        .await
        .unwrap()
        .content[0]
            .as_text()
            .unwrap()
            .text,
    )
    .unwrap();
    assert_eq!(
        status["feed_route_findings"]["tokens"][0],
        token.to_checksum(None)
    );

    // A verdict past its time limit speaks for nothing.
    svc.inner.setup_verdicts.lock().unwrap().insert(
        "demo".into(),
        verdict(vec![route_label], now - crate::setup::VERDICT_TTL_S - 1),
    );
    assert!(svc.feed_route_findings("demo").is_empty());
}

#[test]
fn the_findings_sentence_is_plain_and_counts() {
    let a = alloy::primitives::Address::repeat_byte(1);
    let b = alloy::primitives::Address::repeat_byte(2);
    assert_eq!(feed_route_findings_sentence(&Default::default()), None);
    let two = std::collections::BTreeMap::from([
        (
            a,
            std::collections::BTreeSet::from(["dialectic/tokenized-stocks".to_string()]),
        ),
        (
            b,
            std::collections::BTreeSet::from(["dialectic/tokenized-stocks".to_string()]),
        ),
    ]);
    let s = feed_route_findings_sentence(&two).unwrap();
    assert_eq!(
        s,
        "Orbit's last setup check found 2 price routes not set the way \
         dialectic/tokenized-stocks asks, so this Safe isn't ready yet. Your next permissions \
         update sets them."
    );
    assert!(!s.contains("0x"));
}
