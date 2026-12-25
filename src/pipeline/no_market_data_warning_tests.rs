//! get_portfolio's warning about a position the curator stopped serving does
//! not fire for a position its package declares without curator data while its
//! status is normal.
use super::*;

fn settings(dir: &std::path::Path, name: &str) -> Settings {
    let mut s: Settings = toml::from_str(
        &r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.b]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/tmp/x.toml"
"#
        .replace("[safes.b]", &format!("[safes.{name}]")),
    )
    .unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s
}

fn g1(name: &str) -> crate::policy::global::GlobalMandate {
    crate::policy::global::parse_global(
        &r#"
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
"#
        .replace("[\"b\"]", &format!("[\"{name}\"]")),
    )
    .unwrap()
}

const PKG: &str = "dialectic/usd-yield";
const PLAIN: &str = "dialectic/usd-yield-pos-a";
const FLAGGED: &str = "dialectic/usd-yield-pos-b";

/// A Safe called `name` with the package installed, and no feed yet.
async fn ctx_for(dir: &std::path::Path, name: &str) -> PipelineCtx {
    use crate::packages::test_support::*;
    let s = settings(dir, name);
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
        &s,
        dir.join("g/global.toml"),
    )
    .await;
    ctx.mandates.activate_global(&g1(name)).unwrap();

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
        name.into(),
        crate::packages::provenance::build(8453, &[], &[pkg]),
    );
    ctx.provenance = std::sync::Arc::new(std::sync::RwLock::new(map));
    ctx
}

async fn warnings(flagged_status: crate::feed::Severity) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_for(dir.path(), "b").await;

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
        .filter(|w| w.contains(crate::policy::engine::NOT_COVERED_SENTENCE))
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

/// Every new text in the warnings becomes an event. How a queue position is left carries a time and
/// a count, so it isn't among them: a new reading alone writes nothing.
#[tokio::test]
async fn a_new_reading_of_a_withdrawal_queue_is_no_event() {
    const SAFE: &str = "queue_events";
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_for(dir.path(), SAFE).await;
    let read = |minute: u32, waiting: u32, self_issued: bool| {
        let position: crate::feed::PositionFeed = serde_json::from_value(serde_json::json!({
            "schema_version": "1", "position_id": PLAIN, "chain_id": 8453u64,
            "as_of": format!("2026-12-23T15:{minute}:00Z"), "ttl_s": 900,
            "risk_status": "normal", "self_issued": self_issued,
            "exit_queue": {"waiting_requests": waiting, "fixed_wait_hours": 24,
                "as_of": format!("2026-12-23T15:{minute}:00Z")},
        }))
        .unwrap();
        assert!(position.exit_words().unwrap().contains("waiting"));
        let mut feed = crate::feed::MachineFeed {
            last_success_unix: Some(chrono::Utc::now().timestamp()),
            ..Default::default()
        };
        feed.positions.insert(PLAIN.into(), position);
        ctx.feed.insert_package_for_test(SAFE, PKG, feed);
        let ctx = &ctx;
        async move {
            let cfg = ctx.cfg(SAFE).unwrap().clone();
            let wait = Some(std::time::Duration::from_millis(50));
            let block = portfolio_policy_block(ctx, SAFE, &cfg, "OPEN", wait).await;
            // Two events of the same second share a key, so each reading gets its own.
            tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
            let store = ctx.indexer.lock().unwrap();
            let events = store.events_between(SAFE, 0, 0, 100).unwrap();
            let changes = events.iter().filter(|e| e.kind == "DerivedStateChanged");
            (block["derived"]["warnings"].clone(), changes.count())
        }
    };
    let (first, events) = read(10, 3, false).await;
    assert_eq!(events, 1);
    assert_eq!(read(25, 7, false).await, (first.clone(), 1));
    // A real change still is one.
    let (changed, events) = read(25, 7, true).await;
    assert!(changed != first && events == 2, "{changed} {events}");
}
