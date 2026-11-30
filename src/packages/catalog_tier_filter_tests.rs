//! `list_packages` filters by what a plan can use, read from each package's
//! signed `min_tier`, not from the deprecated `metadata.tier`.

use super::*;
use crate::packages::test_support::*;

fn signed(id: &str, edit: impl Fn(&mut serde_json::Value)) -> PackageManifest {
    let mut raw = demo_manifest(id, None);
    edit(&mut raw);
    sign_manifest(&mut raw, VECTORS_KEY);
    verify_manifest(&raw).unwrap()
}

fn at(tier: &'static str) -> impl Fn(&mut serde_json::Value) {
    move |raw| {
        raw.as_object_mut().unwrap().remove("subscription");
        raw["schema_version"] = "4".into();
        raw["access"] = serde_json::json!({ "min_tier": tier });
        // The deprecated word disagrees on purpose: it must not decide.
        raw["metadata"]["tier"] = "paid".into();
    }
}

fn catalog() -> Vec<PackageManifest> {
    vec![
        signed("dialectic/orbit-free", at("free")),
        signed("dialectic/orbit-basic", at("basic")),
        signed("dialectic/orbit-pro", at("pro")),
        // Schema 3 with no charge block: a legacy statement of "free".
        signed("dialectic/legacy-free", |raw| {
            raw.as_object_mut().unwrap().remove("subscription");
            raw["metadata"]["tier"] = "free".into();
        }),
        // Schema 3 with the legacy charge block: paid, tier unknown.
        signed("dialectic/legacy-paid", |_| {}),
        // Schema 4 with no access block: nobody has said.
        signed("dialectic/unreadable", |raw| {
            raw.as_object_mut().unwrap().remove("subscription");
            raw["schema_version"] = "4".into();
        }),
    ]
}

fn ids(tier: &str) -> Vec<String> {
    let pkgs = catalog();
    filter(
        &pkgs,
        &CatalogFilter {
            tier: Some(tier),
            ..Default::default()
        },
    )
    .iter()
    .map(|m| m.package_id.clone())
    .collect()
}

#[test]
fn each_plan_lists_what_it_can_use() {
    assert_eq!(
        ids("free"),
        ["dialectic/orbit-free", "dialectic/legacy-free"]
    );
    assert_eq!(
        ids("basic"),
        [
            "dialectic/orbit-free",
            "dialectic/orbit-basic",
            "dialectic/legacy-free"
        ]
    );
    assert_eq!(
        ids("pro"),
        [
            "dialectic/orbit-free",
            "dialectic/orbit-basic",
            "dialectic/orbit-pro",
            "dialectic/legacy-free"
        ]
    );
    // Spelling is forgiven; the meaning is the same.
    assert_eq!(ids(" Pro "), ids("pro"));
}

#[test]
fn paid_lists_every_package_that_needs_a_plan() {
    assert_eq!(
        ids("paid"),
        [
            "dialectic/orbit-basic",
            "dialectic/orbit-pro",
            "dialectic/legacy-paid"
        ]
    );
}

#[test]
fn an_unreadable_tier_matches_no_tier_filter_but_stays_listed() {
    for tier in ["free", "basic", "pro", "paid"] {
        assert!(
            !ids(tier).iter().any(|id| id == "dialectic/unreadable"),
            "{tier}"
        );
    }
    let pkgs = catalog();
    assert_eq!(filter(&pkgs, &CatalogFilter::default()).len(), pkgs.len());
}
