//! Whether a package needs a paid-plan check is the package's own signed `min_tier`, never a
//! list of ids compiled into Orbit.

use super::*;
use crate::packages::PackageManifest;
use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

fn manifest(id: &str, edit: impl Fn(&mut serde_json::Value)) -> PackageManifest {
    let mut raw = demo_manifest(id, None);
    edit(&mut raw);
    sign_manifest(&mut raw, VECTORS_KEY);
    serde_json::from_value(raw).unwrap()
}

fn min_tier(t: &'static str) -> impl Fn(&mut serde_json::Value) {
    move |raw| {
        raw.as_object_mut().unwrap().remove("subscription");
        raw["schema_version"] = "4".into();
        raw["access"] = serde_json::json!({ "min_tier": t });
    }
}

fn charges_nothing(raw: &mut serde_json::Value) {
    raw.as_object_mut().unwrap().remove("subscription");
}

#[test]
fn a_new_layer_is_paid_by_its_own_min_tier_not_by_its_name() {
    // None of these ids is special-cased.
    for (id, tier, paid) in [
        ("dialectic/orbit-free", "free", false),
        ("dialectic/orbit-basic", "basic", true),
        ("dialectic/orbit-pro", "pro", true),
        ("dialectic/orbit-pro-trading", "pro", true),
    ] {
        assert_eq!(
            needs_paid_access(id, &manifest(id, min_tier(tier))),
            paid,
            "{id} at {tier}"
        );
    }
}

#[test]
fn a_yield_package_the_curator_made_free_installs_without_a_plan_check() {
    for id in [
        "dialectic/usd-yield",
        "dialectic/eth-yield",
        "dialectic/btc-yield",
        "dialectic/borrow",
    ] {
        assert!(
            !needs_paid_access(id, &manifest(id, min_tier("free"))),
            "{id}"
        );
        assert!(
            !needs_paid_access(id, &manifest(id, charges_nothing)),
            "{id}"
        );
    }
}

#[test]
fn a_manifest_whose_tier_cannot_be_read_still_needs_the_check() {
    // Schema 4 without `access` is malformed: unknown access never becomes unpaid.
    let undeclared = manifest("acme/vault", |raw| {
        charges_nothing(raw);
        raw["schema_version"] = "4".into();
    });
    assert_eq!(
        crate::packages::requires_paid_entitlement(&undeclared),
        None,
        "non-vacuity: the fixture must be the unreadable case"
    );
    assert!(needs_paid_access("acme/vault", &undeclared));
}

#[test]
fn the_subscribe_package_is_never_asked_for_a_plan() {
    assert!(!needs_paid_access(
        BASIC_OPS,
        &manifest(BASIC_OPS, min_tier("pro"))
    ));
    assert!(!needs_paid_access(BASIC_OPS, &manifest(BASIC_OPS, |_| {})));
}
