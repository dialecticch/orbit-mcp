//! get_portfolio's warning about a position the curator stopped serving does
//! not fire for a position its package declares without curator data while its
//! status is normal. Its wording is unchanged here.
use super::*;

fn settings(dir: &std::path::Path) -> Settings {
    let mut s: Settings = toml::from_str(
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.b]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/tmp/x.toml"
"#,
    )
    .unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s
}

fn g1() -> crate::policy::global::GlobalMandate {
    crate::policy::global::parse_global(
        r#"
[mandate]
schema = "g1"
version = 1
safes = ["b"]

[global.cadence]
max_actions_per_hour = 12
max_actions_per_day = 50

[global.caps]
per_tx = "125"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "100"
above_daily = "400"
"#,
    )
    .unwrap()
}

const PKG: &str = "dialectic/usd-yield";
const PLAIN: &str = "dialectic/usd-yield-pos-a";
const FLAGGED: &str = "dialectic/usd-yield-pos-b";

async fn warnings(flagged_status: crate::feed::Severity) -> Vec<String> {
    use crate::packages::test_support::*;
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
        &s,
        dir.path().join("g/global.toml"),
    )
    .await;
    ctx.mandates.activate_global(&g1()).unwrap();

    let mut v = demo_manifest(PKG, Some("https://feed.example"));
    v["chains"]["8453"]["positions"][1]["market_data"] = serde_json::json!("none");
    sign_manifest(&mut v, VECTORS_KEY);
    let m = crate::packages::verify_manifest(&v).unwrap();
    let pkg = crate::packages::registry::InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    };
    let mut map = crate::packages::provenance::ProvenanceMap::new();
    map.insert(
        "b".into(),
        crate::packages::provenance::build(8453, &[], &[pkg]),
    );
    ctx.provenance = std::sync::Arc::new(std::sync::RwLock::new(map));

    // Both positions were served once and are now left out.
    let now = chrono::Utc::now().timestamp();
    let mut feed = crate::feed::MachineFeed {
        last_success_unix: Some(now - 5),
        ..Default::default()
    };
    feed.severities
        .insert(PLAIN.into(), crate::feed::Severity::Normal);
    feed.severities.insert(FLAGGED.into(), flagged_status);
    feed.first_absence_unix.insert(PLAIN.into(), now - 60);
    feed.first_absence_unix.insert(FLAGGED.into(), now - 60);
    ctx.feed.insert_package_for_test("b", PKG, feed);

    let cfg = ctx.cfg("b").unwrap().clone();
    let block = portfolio_policy_block(
        &ctx,
        "b",
        &cfg,
        "OPEN",
        Some(std::time::Duration::from_millis(50)),
    )
    .await;
    block["derived"]["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{block}"))
        .iter()
        .filter_map(|w| w.as_str().map(str::to_string))
        .filter(|w| w.contains("absent from the curator feed"))
        .collect()
}

#[tokio::test]
async fn a_flagged_position_in_the_normal_state_gets_no_absence_warning() {
    let w = warnings(crate::feed::Severity::Normal).await;
    assert!(w.iter().any(|w| w.contains(PLAIN)), "{w:?}");
    assert!(!w.iter().any(|w| w.contains(FLAGGED)), "{w:?}");
}

#[tokio::test]
async fn a_flagged_position_not_in_the_normal_state_keeps_the_warning() {
    let w = warnings(crate::feed::Severity::Caution).await;
    assert!(w.iter().any(|w| w.contains(FLAGGED)), "{w:?}");
}
