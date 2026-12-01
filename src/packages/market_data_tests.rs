//! `chains.<id>.positions[].market_data: "none"`: a position the curator's data
//! does not cover by design. Signed with the manifest, refused for any other
//! value, never part of the composed root, and left out of feed coverage.
use super::test_support::*;
use super::*;

const FLAGGED: &str = "dialectic/usd-yield-pos-b";
const PLAIN: &str = "dialectic/usd-yield-pos-a";

/// The demo manifest with its second position flagged `market_data: value`.
fn flagged_manifest(value: serde_json::Value) -> serde_json::Value {
    let mut v = demo_manifest("dialectic/usd-yield", Some("https://feed.example"));
    v["chains"]["8453"]["positions"][1]["market_data"] = value;
    sign_manifest(&mut v, VECTORS_KEY);
    v
}

fn installed(v: &serde_json::Value) -> registry::InstalledPackage {
    let m = verify_manifest(v).unwrap();
    registry::InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    }
}

#[test]
fn the_flag_parses_and_absent_means_none_declared() {
    let m = verify_manifest(&flagged_manifest(serde_json::json!("none"))).unwrap();
    let positions = &m.chains["8453"].positions;
    assert!(!positions[0].declares_no_market_data());
    assert!(positions[1].declares_no_market_data());
    assert_eq!(positions[1].market_data.as_deref(), Some("none"));
}

#[test]
fn any_other_value_is_refused_at_verify() {
    for bad in [
        serde_json::json!("None"),
        serde_json::json!("prices"),
        serde_json::json!(""),
    ] {
        let err =
            verify_manifest(&flagged_manifest(bad.clone())).expect_err("only \"none\" is accepted");
        let text = err.to_string();
        assert!(
            text.contains(FLAGGED) && text.contains("market_data") && text.contains("\"none\""),
            "the reason names the position, the field and the accepted value: {text}"
        );
    }
    // A non-string is a malformed manifest, as for any other typed field.
    assert!(verify_manifest(&flagged_manifest(serde_json::json!(true))).is_err());
}

/// The flag is under the curator signature like every other field.
#[test]
fn the_flag_is_signed() {
    let mut v = flagged_manifest(serde_json::json!("none"));
    v["chains"]["8453"]["positions"][0]["market_data"] = serde_json::json!("none");
    assert!(
        verify_manifest(&v).is_err(),
        "adding the flag after signing breaks the signature"
    );
}

/// A manifest with and without the flag composes to the same root: the field
/// never reaches the transpiler.
#[tokio::test]
async fn the_flag_does_not_change_the_composed_root() {
    use crate::instructions::cooldown_fixture as fx;
    let proto = fx::prototypes(8453).remove(0);
    let position = serde_json::json!({
        "instructionKey": proto.instruction_key,
        "positionId": proto.position_id,
        "groupId": "0",
        "vars": proto.vars,
    });
    let root_of = |flag: bool| {
        let mut v = demo_manifest("dialectic/gas-top-up", None);
        let mut p = position.clone();
        if flag {
            p["market_data"] = serde_json::json!("none");
        }
        v["chains"]["8453"]["positions"] = serde_json::json!([p]);
        sign_manifest(&mut v, VECTORS_KEY);
        let m = verify_manifest(&v).unwrap();
        let leaves: Vec<_> = m.chains["8453"]
            .positions
            .iter()
            .map(|p| crate::compose::package_leaf(&m.package_id, p))
            .collect();
        (
            m.chains["8453"].positions[0].declares_no_market_data(),
            leaves,
        )
    };
    let (plain_flag, plain) = root_of(false);
    let (flagged_flag, flagged) = root_of(true);
    assert!(!plain_flag && flagged_flag, "the flag was read");
    let plain = fx::compile(8453, plain).await.unwrap().root();
    let flagged = fx::compile(8453, flagged).await.unwrap().root();
    assert_ne!(plain, alloy::primitives::B256::ZERO);
    assert_eq!(plain, flagged, "the flag must not change the root");
}

/// A flagged position in a served-feed package is governed like a feed-less
/// one: its scope demands no curator feed; the unflagged one keeps the feed.
#[test]
fn a_flagged_position_demands_no_curator_feed() {
    use provenance::FeedScope;
    let prov = provenance::build(
        8453,
        &[],
        &[installed(&flagged_manifest(serde_json::json!("none")))],
    );
    assert_eq!(prov.scope(Some(FLAGGED)), FeedScope::ContentOnlyGoverned);
    assert!(!prov.expects_feed(Some(FLAGGED)));
    assert_eq!(
        prov.status_only_feeds(FLAGGED),
        vec!["dialectic/usd-yield".to_string()],
        "a status the curator does serve for it is still read"
    );
    assert_eq!(
        prov.scope(Some(PLAIN)),
        FeedScope::Governed {
            feed_packages: vec!["dialectic/usd-yield".into()]
        }
    );
    assert!(prov.status_only_feeds(PLAIN).is_empty());
    // The package still governs it (directions, egress, errors).
    assert_eq!(prov.governors_of(FLAGGED).len(), 1);
}

/// Without the flag nothing changes: both positions demand the feed.
#[test]
fn no_flag_keeps_todays_scope() {
    use provenance::FeedScope;
    let mut v = demo_manifest("dialectic/usd-yield", Some("https://feed.example"));
    sign_manifest(&mut v, VECTORS_KEY);
    let prov = provenance::build(8453, &[], &[installed(&v)]);
    for pid in [PLAIN, FLAGGED] {
        assert!(matches!(prov.scope(Some(pid)), FeedScope::Governed { .. }));
        assert!(prov.status_only_feeds(pid).is_empty());
    }
}

/// Two packages govern one position; only the one that flags it is excused.
/// The other's silence is still caution territory.
#[test]
fn only_the_flagging_package_is_excused() {
    use provenance::FeedScope;
    let a = flagged_manifest(serde_json::json!("none"));
    let mut b = demo_manifest("dialectic/eth-yield", Some("https://feed-b.example"));
    b["chains"]["8453"]["positions"][1]["positionId"] = serde_json::json!(FLAGGED);
    sign_manifest(&mut b, VECTORS_KEY);
    let prov = provenance::build(8453, &[], &[installed(&a), installed(&b)]);
    assert_eq!(
        prov.scope(Some(FLAGGED)),
        FeedScope::Governed {
            feed_packages: vec!["dialectic/eth-yield".into()]
        }
    );
    assert_eq!(
        prov.status_only_feeds(FLAGGED),
        vec!["dialectic/usd-yield".to_string()]
    );
}

/// The health counts: a flagged position is not declared for the feed. The
/// audit's `coverage_missing` side is in `audit::tests`.
#[test]
fn coverage_counts_leave_flagged_positions_out() {
    let flagged = verify_manifest(&flagged_manifest(serde_json::json!("none"))).unwrap();
    assert_eq!(audit::feed_declared_positions(&flagged), 1);
    let mut plain = demo_manifest("dialectic/usd-yield", Some("https://feed.example"));
    sign_manifest(&mut plain, VECTORS_KEY);
    let plain = verify_manifest(&plain).unwrap();
    assert_eq!(
        audit::feed_declared_positions(&plain),
        2,
        "no flag: unchanged"
    );
}
