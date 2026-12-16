//! Paid packages in a new network's first setup batch, and discarding a waiting
//! setup batch to choose again.
use super::tests::{PAID_PACKAGE, selection_fixture};
use super::*;

/// A curator billing endpoint on loopback answering `picture` to every read.
async fn billing(picture: serde_json::Value) -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().fallback(move || {
        let picture = picture.clone();
        async move { axum::Json(picture) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, server)
}

fn grant(svc: &Service, endpoint: &str) {
    let safe = svc.settings().machines["demo"].safe;
    svc.inner
        .credentials
        .store(
            "dialectic",
            "sk_test_this",
            endpoint,
            1_753_000_000,
            Some(safe),
        )
        .unwrap();
}

fn picture(svc: &Service, state: &str) -> serde_json::Value {
    let safe = svc.settings().machines["demo"].safe;
    serde_json::json!({"safe": safe.to_checksum(None), "layers": [{"tier": "pro", "state": state}]})
}

async fn select(svc: &Service, ids: Vec<String>) -> Result<CallToolResult, McpError> {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        svc.select_setup_packages(Parameters(SelectSetupPackagesArgs {
            setup_scope: Some(crate::tools::tests::fixture_setup_scope(svc)),
            chain: "mainnet".into(),
            package_ids: ids,
        })),
    )
    .await
    .expect("selection must not hang")
}

fn with_paid(plan: &setup_plan::SetupPlan) -> Vec<String> {
    let mut ids = plan.package_ids.clone();
    ids.push(PAID_PACKAGE.into());
    ids
}

/// Confirmed access: the paid package is part of the recorded first
/// selection, and the batch's package set (what composition and the setup
/// batch read) holds it alongside the free ones: one batch, one signature.
#[tokio::test]
async fn confirmed_paid_access_puts_the_paid_package_in_the_first_setup_batch() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    let (url, server) = billing(picture(&svc, "current")).await;
    grant(&svc, &url);
    select(&svc, with_paid(&plan))
        .await
        .expect("confirmed paid access is selectable at onboarding");
    let recorded = setup_plan::load(dir.path(), "mainnet").unwrap().unwrap();
    assert_eq!(recorded.package_ids, with_paid(&plan));
    assert!(setup_plan::selection_recorded(dir.path(), "mainnet").unwrap());
    // Every selected package, installed, is in the one setup scope.
    let catalog = svc.fetch_catalog(&svc.settings()).await.unwrap();
    let installed: Vec<_> = recorded
        .package_ids
        .iter()
        .map(|id| {
            let m = catalog.find(id).unwrap().clone();
            crate::packages::registry::InstalledPackage {
                package_id: id.clone(),
                version: m.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest: m,
                content_hash: None,
                signed_manifest: None,
            }
        })
        .collect();
    let scoped =
        crate::packages::setup_scoped(&installed, Some(recorded.package_ids.as_slice()), false);
    assert!(scoped.iter().any(|p| p.package_id == PAID_PACKAGE));
    assert_eq!(scoped.len(), recorded.package_ids.len());
    let ready = setup_plan::package_readiness(Some(&recorded), 1, &installed, true, true);
    assert!(ready.ready, "{:?}", ready.error);
    server.abort();
    rpc.abort();
}

/// Unconfirmed access (a lapsed plan): the refusal is in plain words, before
/// anything is recorded; the free selection still works.
#[tokio::test]
async fn unconfirmed_paid_access_refuses_with_a_plain_reason() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    let (url, server) = billing(picture(&svc, "lapsed")).await;
    grant(&svc, &url);
    let before = setup_plan::load(dir.path(), "mainnet").unwrap();
    let e = select(&svc, with_paid(&plan)).await.unwrap_err();
    let data = e.data.clone().unwrap();
    assert_eq!(data["code"], "paid_package_not_at_onboarding");
    assert_eq!(data["package_id"], PAID_PACKAGE);
    assert_eq!(data["reason"], "paid_access_unconfirmed");
    assert!(
        e.message
            .contains("couldn't confirm paid access for this Safe")
            && e.message.contains("add it later from Manage"),
        "{}",
        e.message
    );
    assert!(!e.message.contains('_'), "plain words: {}", e.message);
    assert_eq!(setup_plan::load(dir.path(), "mainnet").unwrap(), before);
    assert!(!setup_plan::pending_marker_path(dir.path(), "demo").exists());
    select(&svc, plan.package_ids.clone())
        .await
        .expect("the free selection is not what was refused");
    server.abort();
    rpc.abort();
}

/// A waiting setup batch blocks a new choice; the refusal offers the discard,
/// the discard sets the batch aside, and the wider choice is then accepted.
#[tokio::test]
async fn a_waiting_setup_batch_can_be_discarded_and_recomposed() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    select(&svc, plan.package_ids.clone()).await.unwrap();
    let cfg = svc.settings().machines["demo"].clone();
    let digest =
        crate::tools::finalize_setup::discard::write_test_setup_review(dir.path(), "demo", &cfg, 0);
    let (url, server) = billing(picture(&svc, "current")).await;
    grant(&svc, &url);
    let e = select(&svc, with_paid(&plan)).await.unwrap_err();
    let data = e.data.unwrap();
    assert_eq!(data["stage"], "bound_initial_batch");
    assert_eq!(data["next_action"]["or"]["tool"], "discard_setup_batch");
    assert!(e.message.contains("discard it and choose again"));

    let args = || OwnerExportSetupArgs {
        setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
        chain: "mainnet".into(),
    };
    let done = svc.discard_setup_batch(Parameters(args())).await.unwrap();
    let body: serde_json::Value =
        serde_json::from_str(&done.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(body["discarded"], true);
    assert_eq!(body["next_action"]["tool"], "select_setup_packages");
    let summary = body["owner_summary"].as_str().unwrap();
    assert!(summary.contains("Nothing was sent"), "{summary}");
    assert!(!summary.contains('_'), "{summary}");
    // Warned although the owner page recorded no download.
    assert_eq!(body["discarded"], true);
    assert!(summary.contains("don't approve it"), "{summary}");
    assert!(
        !crate::tools::finalize_setup::discard::test_artifact_path(dir.path(), "demo", digest)
            .exists()
    );

    select(&svc, with_paid(&plan))
        .await
        .expect("after the discard the wider first selection is accepted");
    assert_eq!(
        setup_plan::load(dir.path(), "mainnet")
            .unwrap()
            .unwrap()
            .package_ids,
        with_paid(&plan)
    );
    // Nothing left to discard.
    let e = svc
        .discard_setup_batch(Parameters(args()))
        .await
        .unwrap_err();
    assert_eq!(e.data.unwrap()["code"], "no_waiting_setup_batch");
    server.abort();
    rpc.abort();
}

/// Selection decides "is this paid" exactly as install does, so a legacy
/// charging manifest (no declared tier) is checked at selection, not refused
/// later at install in technical words.
#[test]
fn selection_and_install_agree_on_what_is_paid() {
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
    let manifest = |id: &str, edit: &dyn Fn(&mut serde_json::Value)| {
        let mut raw = demo_manifest(id, None);
        edit(&mut raw);
        sign_manifest(&mut raw, VECTORS_KEY);
        serde_json::from_value::<crate::packages::PackageManifest>(raw).unwrap()
    };
    let free = |raw: &mut serde_json::Value| {
        raw.as_object_mut().unwrap().remove("subscription");
    };
    let tier = |t: &'static str| {
        move |raw: &mut serde_json::Value| {
            raw.as_object_mut().unwrap().remove("subscription");
            raw["schema_version"] = "4".into();
            raw["access"] = serde_json::json!({"min_tier": t});
        }
    };
    let legacy_charge = |_: &mut serde_json::Value| {};
    assert!(crate::onboard::corridor::needs_paid_access(
        "acme/vault",
        &manifest("acme/vault", &legacy_charge)
    ));
    assert!(crate::onboard::corridor::needs_paid_access(
        "acme/vault",
        &manifest("acme/vault", &tier("pro"))
    ));
    assert!(!crate::onboard::corridor::needs_paid_access(
        "acme/vault",
        &manifest("acme/vault", &tier("free"))
    ));
    assert!(!crate::onboard::corridor::needs_paid_access(
        "acme/vault",
        &manifest("acme/vault", &free)
    ));
    assert!(!crate::onboard::corridor::needs_paid_access(
        crate::onboard::corridor::BASIC_OPS,
        &manifest(crate::onboard::corridor::BASIC_OPS, &legacy_charge)
    ));
    // The id doesn't decide: a yield id whose signed manifest says it charges
    // nothing is free; the manifest is the authority.
    assert!(!crate::onboard::corridor::needs_paid_access(
        PAID_PACKAGE,
        &manifest(PAID_PACKAGE, &free)
    ));
    assert!(crate::onboard::corridor::needs_paid_access(
        PAID_PACKAGE,
        &manifest(PAID_PACKAGE, &tier("basic"))
    ));
}

/// With a batch waiting and paid access lapsed, the owner hears about the
/// waiting batch (and the discard) first; the local check needs no network
/// read.
#[tokio::test]
async fn a_waiting_batch_is_reported_before_paid_access() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    select(&svc, plan.package_ids.clone()).await.unwrap();
    let cfg = svc.settings().machines["demo"].clone();
    crate::tools::finalize_setup::discard::write_test_setup_review(dir.path(), "demo", &cfg, 0);
    let (url, server) = billing(picture(&svc, "lapsed")).await;
    grant(&svc, &url);
    let e = select(&svc, with_paid(&plan)).await.unwrap_err();
    let data = e.data.unwrap();
    assert_eq!(data["stage"], "bound_initial_batch", "{data}");
    assert_eq!(data["next_action"]["or"]["tool"], "discard_setup_batch");
    server.abort();
    rpc.abort();
}

/// The discard always warns about the earlier file, whether or not the owner
/// page recorded a download, in plain words.
#[test]
fn the_discard_always_warns_not_to_approve_the_earlier_file() {
    let summary = discard_owner_summary();
    assert!(
        summary.contains("don't approve it; approve the new one Orbit prepares instead"),
        "{summary}"
    );
    assert!(summary.contains("Nothing was sent"), "{summary}");
    assert!(!summary.contains('_'), "{summary}");
    assert!(!summary.to_lowercase().contains("co-owner"), "{summary}");
}

/// A code holder's paid package is recorded as waiting for confirmation
/// instead of refused. The curator shows the code's grant only once Orbit's key
/// for this Safe is minted (the code is claimed at mint), which can come after
/// the package choice. Nothing is composed until access is confirmed.
#[tokio::test]
async fn a_code_holders_paid_package_is_recorded_as_waiting_for_access() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    crate::access_code::record_with_perk(dir.path(), "ORB-TEST-0000", Some("pro".into())).unwrap();
    let answer = select(&svc, with_paid(&plan))
        .await
        .expect("a code holder's paid package waits for access, not refused");
    let v: serde_json::Value =
        serde_json::from_str(&answer.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(
        v["paid_access_pending"][0]["package_id"], PAID_PACKAGE,
        "{v}"
    );
    let words = v["paid_access_pending_words"].as_str().unwrap();
    assert!(
        !words.contains('_'),
        "no tool names in owner words: {words}"
    );
    let recorded = setup_plan::load(dir.path(), "mainnet").unwrap().unwrap();
    assert_eq!(recorded.package_ids, with_paid(&plan));
    // Before composing, unconfirmed access refuses, fail-closed.
    let catalog = svc.fetch_catalog(&svc.settings()).await.unwrap();
    let paid = catalog.find(PAID_PACKAGE).unwrap().clone();
    let cfg = svc.settings().machines["demo"].clone();
    // The code is checked again before composing; its perk still grants the
    // tier, so the package waits.
    let (check, check_server) =
        billing(serde_json::json!({"valid": true, "access": true, "perk_tier": "pro"})).await;
    let err = crate::access_code::TEST_CHECK_ENDPOINT
        .scope(
            check.clone(),
            svc.confirm_paid_setup_access("demo", &cfg, &[(PAID_PACKAGE, &paid)]),
        )
        .await
        .expect_err("unconfirmed paid access never composes");
    assert_eq!(err.data.as_ref().unwrap()["code"], "paid_access_pending");
    check_server.abort();
    // The perk ended (perk_tier null): the plain refusal, no retry.
    let (ended, ended_server) =
        billing(serde_json::json!({"valid": true, "access": true, "perk_tier": null})).await;
    let err = crate::access_code::TEST_CHECK_ENDPOINT
        .scope(
            ended,
            svc.confirm_paid_setup_access("demo", &cfg, &[(PAID_PACKAGE, &paid)]),
        )
        .await
        .expect_err("an ended perk never composes");
    assert_eq!(
        err.data.as_ref().unwrap()["code"],
        "paid_package_not_at_onboarding"
    );
    ended_server.abort();
    // Once the curator shows the grant for this Safe, composition may go on.
    let (url, server) = billing(picture(&svc, "current")).await;
    grant(&svc, &url);
    svc.confirm_paid_setup_access("demo", &cfg, &[(PAID_PACKAGE, &paid)])
        .await
        .expect("confirmed access composes");
    server.abort();
    rpc.abort();
}

/// A stored code whose check named no perk (or a lower tier) is not a reason
/// to wait: the paid package keeps the normal route, a plain refusal at
/// selection and before composing, never a retry loop.
#[tokio::test]
async fn a_code_without_this_tiers_perk_keeps_the_normal_refusal() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    crate::access_code::record(dir.path(), "ORB-TEST-0000").unwrap();
    let err = select(&svc, with_paid(&plan)).await.expect_err("refused");
    assert_eq!(
        err.data.as_ref().unwrap()["code"],
        "paid_package_not_at_onboarding"
    );
    let catalog = svc.fetch_catalog(&svc.settings()).await.unwrap();
    let paid = catalog.find(PAID_PACKAGE).unwrap().clone();
    let cfg = svc.settings().machines["demo"].clone();
    let err = svc
        .confirm_paid_setup_access("demo", &cfg, &[(PAID_PACKAGE, &paid)])
        .await
        .expect_err("unconfirmed paid access never composes");
    assert_eq!(
        err.data.as_ref().unwrap()["code"],
        "paid_package_not_at_onboarding"
    );
    assert!(err.data.as_ref().unwrap().get("retry").is_none());
    rpc.abort();
}

/// Without an access code nothing has been claimed for this Safe, so an
/// unconfirmed paid package is still refused at selection.
#[tokio::test]
async fn without_an_access_code_an_unconfirmed_paid_package_is_still_refused() {
    let (_dir, svc, plan, rpc) = selection_fixture().await;
    let err = select(&svc, with_paid(&plan)).await.expect_err("refused");
    assert_eq!(
        err.data.as_ref().unwrap()["code"],
        "paid_package_not_at_onboarding"
    );
    rpc.abort();
}

/// While that first setup waits, installing the code holder's chosen paid
/// package says access is still being confirmed (retry), never "buy a plan":
/// they hold a code, so asking them to pay would be wrong.
#[tokio::test]
async fn installing_a_code_holders_waiting_paid_package_asks_to_retry_not_to_pay() {
    let (dir, svc, plan, rpc) = selection_fixture().await;
    crate::access_code::record_with_perk(dir.path(), "ORB-TEST-0000", Some("pro".into())).unwrap();
    select(&svc, with_paid(&plan))
        .await
        .expect("recorded as waiting");
    let (url, server) = billing(picture(&svc, "lapsed")).await;
    grant(&svc, &url);
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        svc.install_package(Parameters(crate::tools::InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: PAID_PACKAGE.into(),
            api_key: None,
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        })),
    )
    .await
    .unwrap()
    .expect_err("unconfirmed access never installs");
    assert_eq!(
        err.data.as_ref().map(|d| d["code"].clone()),
        Some(serde_json::json!("paid_access_pending")),
        "{err:?}"
    );
    server.abort();
    rpc.abort();
}
