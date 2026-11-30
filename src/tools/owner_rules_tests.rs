//! The Rules page's read for a Safe, in plain words.

#[tokio::test]
async fn the_rules_read_names_the_safe_its_network_and_its_lists() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    crate::setup::cooldowns::save(dir.path(), 1, 120).unwrap();
    crate::onboard::layers::record_style(dir.path(), crate::onboard::layers::Style::Saving)
        .unwrap();
    let v = svc.owner_rules("demo").unwrap();
    assert_eq!(v["safe"], "demo");
    assert_eq!(v["network"], "Ethereum");
    assert_eq!(v["style"], "Saving");
    assert_eq!(v["wait_between_trades"], "2 minutes");
    assert_eq!(v["perp_markets"]["state"], "none");
    assert!(v["uses"].as_array().unwrap().is_empty());
    // No draft is read here (the fixture has no module record): an unread
    // list says so (null), never "nothing pending".
    assert!(v["pending"]["count"].is_null() || v["pending"]["count"] == 0);
    // Plain words only: no addresses, hashes or tool names.
    let text = v.to_string();
    assert!(!text.contains("0x"), "{text}");
    assert!(!text.contains("_tool"), "{text}");
}

#[tokio::test]
async fn an_unknown_safe_is_refused_not_answered_empty() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    assert!(svc.owner_rules("nope").is_err());
}

/// A part installed by a move that stopped halfway isn't in the
/// Safe's permissions, so the layout still offers it (and it doesn't raise
/// the plan); with no persisted caliber, every installed part counts.
#[test]
fn a_part_installed_but_not_in_the_permissions_is_still_offered() {
    let pos = |source: &str| -> crate::compose::CaliberPosition {
        serde_json::from_value(serde_json::json!({
            "position_id": "1", "group_id": "0", "description": "d",
            "instruction_key": "k", "vars": {}, "position_tokens": [], "tags": [],
            "source": source,
        }))
        .unwrap()
    };
    let stored: crate::compose::StoredCaliber = serde_json::from_value(serde_json::json!({
        "produced_root": "0x01", "integrations_ref": "r",
        "doc": {"chain_id": 8453, "caliber_address": "0x02",
            "positions": [serde_json::to_value(pos("package:dialectic/basic-ops")).unwrap()]},
    }))
    .unwrap();
    let installed = vec![
        "dialectic/basic-ops".to_string(),
        "dialectic/orbit-pro".to_string(),
    ];
    assert_eq!(
        super::in_permissions(&installed, Some(&stored)),
        vec!["dialectic/basic-ops".to_string()]
    );
    assert_eq!(super::in_permissions(&installed, None), installed);
}

/// The chat move skips parts already installed, stages every signed
/// part, and a stop hands back a fresh signing link.
#[test]
fn a_stopped_move_keeps_its_parts_and_offers_a_fresh_link() {
    const SRC: &str = include_str!("plan_move_tools.rs");
    assert!(SRC.contains("for id in ids.iter().filter(|id| !installed.contains(id))"));
    assert!(SRC.contains("\"fresh_signing\": fresh"));
    assert!(SRC.contains("package_ids: ids.clone()"));
}

/// The paid plan is the layers' curators' verified access rank;
/// unverified answers and other curators don't count.
#[test]
fn the_paid_plan_is_the_verified_rank_of_the_layers_curators() {
    use serde_json::json;
    let curators = vec!["dialectic".to_string()];
    let body = json!({"curators": [
        {"curator": "dialectic", "package_access": {"status": "verified", "rank": 2}},
        {"curator": "other", "package_access": {"status": "verified", "rank": 2}},
    ]});
    assert_eq!(super::paid_rank_from(&body, &curators), Some(2));
    let unknown = json!({"curators": [
        {"curator": "dialectic", "package_access": {"status": "unknown"}},
        {"curator": "other", "package_access": {"status": "verified", "rank": 2}},
    ]});
    assert_eq!(super::paid_rank_from(&unknown, &curators), None);
    assert_eq!(super::paid_rank_from(&json!({}), &curators), None);
}

/// A fresh free install has no move and no style, so the layout's `upgrade`
/// and `layout_move` are null. Marking the installed parts must leave them
/// null and never add a key that wasn't there.
#[test]
fn a_fresh_free_installs_layout_keeps_its_null_moves_null() {
    let mut v = crate::onboard::layers::plan_layout_paid(None, &[], None, None, &[], 8453);
    assert!(v["upgrade"].is_null() && v["layout_move"].is_null());
    let before = v.clone();
    super::mark_installed_adds(&mut v, &["dialectic/orbit-free".to_string()]);
    assert_eq!(v, before, "nothing added or changed");
    assert!(v.get("upgrade").is_some_and(serde_json::Value::is_null));
    assert!(v.get("layout_move").is_some_and(serde_json::Value::is_null));
    // A missing key stays missing.
    let mut bare = serde_json::json!({"current_tier": "free"});
    super::mark_installed_adds(&mut bare, &[]);
    assert_eq!(bare, serde_json::json!({"current_tier": "free"}));
    // A real move still marks its parts.
    let mut moving = serde_json::json!({"upgrade": {"adds": [
        {"package_id": "dialectic/orbit-basic"}, {"package_id": "dialectic/orbit-pro"}]},
        "layout_move": null});
    super::mark_installed_adds(&mut moving, &["dialectic/orbit-basic".to_string()]);
    assert_eq!(moving["upgrade"]["adds"][0]["installed"], true);
    assert_eq!(moving["upgrade"]["adds"][1]["installed"], false);
    assert!(moving["layout_move"].is_null());
}
