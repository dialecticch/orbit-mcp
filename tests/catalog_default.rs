#![cfg(feature = "write")]
//! The shipped default catalog URL serves a consumable catalog.
//!
//! Fetches the default through `fetch_catalog_auth` (the path `list_packages`
//! uses) and asserts a package comes back with its manifest resolved and
//! signature-verified. The default is the feed's catalog (`{feed}/v1/catalog`),
//! read with the stored access key; with no stored key the check stops with a
//! next step and never buys a key.
//!
//! Network-gated `#[ignore]`, since it hits the live feed.
//!
//! Run: cargo test --test catalog_default -- --ignored --nocapture

use std::collections::BTreeMap;

use orbit_mcp::credentials::CredentialStore;
use orbit_mcp::packages::catalog::{
    default_catalog_url, fetch_catalog_auth, needs_feed_key, stored_default_catalog_access,
};

/// The shipped default is the feed's catalog, never a git host, and it is
/// read only with the access key. Offline.
#[test]
fn the_shipped_default_is_the_feed_catalog_behind_the_key() {
    let default = default_catalog_url();
    assert_eq!(default, "https://feed.dialectic.com/v1/catalog");
    assert!(
        needs_feed_key(&default),
        "the default must be read with the access key, never anonymously"
    );
    let lower = default.to_ascii_lowercase();
    assert!(
        !lower.contains("github") && !lower.contains("dialectic-catalog"),
        "the default points at a git host: {default}"
    );
}

/// The shipped default resolves to a real catalog whose manifests fetch and
/// verify.
#[tokio::test]
#[ignore = "network: fetches the live default catalog + one manifest with the stored key"]
async fn shipped_default_serves_a_consumable_catalog() {
    let store = CredentialStore::new(orbit_mcp::settings::state_dir().join("credentials"));
    let (url, bearer) = match stored_default_catalog_access(&store) {
        Ok(access) => access,
        Err(plain) => panic!("{plain}"),
    };
    let trusted = BTreeMap::new(); // no pins; the signature is the trust anchor
    let catalog = fetch_catalog_auth(&url, &trusted, Some(&bearer))
        .await
        .unwrap_or_else(|e| panic!("the shipped default catalog is unfetchable: {e}"));

    println!(
        "default {url}\n  → {} package(s) verified, {} rejected",
        catalog.packages.len(),
        catalog.rejected.len()
    );
    for r in &catalog.rejected {
        println!("  REJECTED {:?}: {}", r.package_id, r.reason);
    }

    // The manifests must resolve and verify; a catalog with zero verified
    // packages is a failure.
    assert!(
        !catalog.packages.is_empty(),
        "the default catalog verified NO packages — this is the exact first-run failure \
         ({} rejected)",
        catalog.rejected.len()
    );

    // The starter kit must be present with its manifest resolved (a fetched,
    // signature-verified manifest proves the manifest_url resolved). No version
    // pin, so a new release does not break the test.
    let sk = catalog
        .packages
        .iter()
        .find(|m| m.package_id == "dialectic/starter-kit")
        .expect("starter-kit must be present and its manifest must resolve");
    println!("  starter-kit verified at version {}", sk.version);
    assert!(
        !sk.version.is_empty(),
        "a resolved manifest carries its version"
    );
}
