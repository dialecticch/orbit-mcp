//! Tool-boundary tests: a confirmed renewal stays current across reads and a
//! restart, an older curator answer does not override it, and billing, the
//! subscription quote and paid feed access agree. Driven against one loopback
//! curator.
use crate::packages::test_support::{VECTORS_ADDR, VECTORS_KEY, demo_manifest, sign_manifest};
use crate::tools::{BillingStatusArgs, PresentSubscriptionQuoteArgs, Service};
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PACKAGE: &str = "dialectic/borrow";

fn stamp(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339()
}

/// The renewed Pro period (indexed after the payment) and the curator's
/// older, lapsed answer (indexed before it).
fn pictures(safe: alloy::primitives::Address) -> (Value, Value) {
    let now = chrono::Utc::now().timestamp();
    let day = 86_400;
    let renewed = json!({"safe": safe, "mode": "onchain", "indexed_as_of": stamp(now - 60),
        "effective_tier": {"id": "pro", "rank": 2, "paid_rank": 2, "granted_rank": 0},
        "layers": [{"tier": "pro", "rank": 2, "state": "current", "entitled": true,
            "last_payment_at": stamp(now - 600), "next_payment_due": stamp(now + 2 * day),
            "paid_until": stamp(now + 4 * day)}]});
    let older = json!({"safe": safe, "mode": "onchain", "indexed_as_of": stamp(now - 5 * 3600),
        "effective_tier": {"id": "free", "rank": 0, "paid_rank": null, "granted_rank": 0},
        "layers": [{"tier": "pro", "rank": 2, "state": "lapsed", "entitled": false,
            "last_payment_at": stamp(now - 5 * day), "next_payment_due": stamp(now - 3 * day),
            "paid_until": stamp(now - day)}]});
    (renewed, older)
}

fn signed_pricing() -> Value {
    let mut v = json!({"schema_version":"1","curator":{"id":"dialectic","pubkey":VECTORS_ADDR},"tiers":[
        {"id":"free","rank":0},
        {"id":"basic","rank":1,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000003","amount":"0.002","period_s":172800,"grace_s":172800}]},
        {"id":"pro","rank":2,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000004","amount":"0.02","period_s":172800,"grace_s":172800}]}
    ]});
    crate::packages::test_support::signed_catalog_fixture(
        &mut v,
        "makina-package-catalog/1/catalog",
    );
    v
}

/// One verified position payload for chain 8453 (the published vectors).
fn feed_payload() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/data-feed-vectors.json"
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    json!({"positions": [v["vectors"][0]["payload"].clone()]})
}

struct Curator {
    endpoint: String,
    /// 0: the renewed answer; 1: the older answer.
    phase: Arc<AtomicUsize>,
    feed_open: Arc<AtomicBool>,
    feed_reads: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}

/// The curator, its catalog and a Base RPC on one loopback origin.
async fn curator(renewed: Value, older: Value) -> Curator {
    let phase = Arc::new(AtomicUsize::new(0));
    let feed_open = Arc::new(AtomicBool::new(false));
    let feed_reads = Arc::new(AtomicUsize::new(0));
    let billing = {
        let phase = phase.clone();
        move || {
            if phase.load(Ordering::SeqCst) == 0 {
                renewed.clone()
            } else {
                older.clone()
            }
        }
    };
    let get_billing = billing.clone();
    let post_billing = billing;
    let pricing = signed_pricing();
    let (open, reads) = (feed_open.clone(), feed_reads.clone());
    let app = axum::Router::new()
        .route(
            "/v1/catalog",
            axum::routing::get(move || {
                let pricing = pricing.clone();
                async move { axum::Json(pricing) }
            }),
        )
        .route(
            "/v1/billing_status",
            axum::routing::get(move || {
                let body = get_billing();
                async move { axum::Json(body) }
            }),
        )
        .route(
            "/v1/billing/check_now",
            axum::routing::post(move || {
                let body = post_billing();
                async move { axum::Json(body) }
            }),
        )
        .route(
            "/v1/feed",
            axum::routing::get(move || {
                reads.fetch_add(1, Ordering::SeqCst);
                let open = open.load(Ordering::SeqCst);
                async move {
                    if open {
                        (axum::http::StatusCode::OK, axum::Json(feed_payload()))
                    } else {
                        (
                            axum::http::StatusCode::PAYMENT_REQUIRED,
                            axum::Json(json!({"error": "subscription_lapsed", "package": PACKAGE})),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1/status",
            axum::routing::get(|| async { axum::Json(json!({"status_states": []})) }),
        )
        .route(
            "/",
            axum::routing::post(|axum::Json(rpc): axum::Json<Value>| async move {
                axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Curator {
        endpoint,
        phase,
        feed_open,
        feed_reads,
        server,
    }
}

/// A Base Safe with the signed catalog and a Base RPC on `endpoint`. Called
/// again on the same directory, it is a restart: only the files remain.
pub(crate) async fn service(dir: &std::path::Path, endpoint: &str) -> Service {
    let endpoint = endpoint.to_string();
    crate::tools::tests::offline_service_with(dir, move |settings| {
        settings.machines.get_mut("demo").unwrap().chain = "base".into();
        settings.rpc_urls.insert(
            "base".into(),
            serde_json::from_value(json!(endpoint.clone())).unwrap(),
        );
        settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
        settings
            .packages
            .trusted_curators
            .insert("dialectic".into(), VECTORS_ADDR.parse().unwrap());
    })
    .await
}

pub(crate) fn install(svc: &Service, endpoint: &str) {
    install_with_key(svc, endpoint, Some("dlk_rc4_billing_fixture".into()));
}

pub(crate) fn install_with_key(svc: &Service, endpoint: &str, api_key: Option<String>) {
    let mut v = demo_manifest(PACKAGE, Some(endpoint));
    sign_manifest(&mut v, VECTORS_KEY);
    let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// The collected renewal waiting for the curator's index, as recorded right
/// after `check_now`.
fn collected(svc: &Service, endpoint: &str) {
    let now = chrono::Utc::now().timestamp();
    crate::onboard::paid_progress::save(
        &svc.settings().state_dir(),
        &crate::onboard::paid_progress::Progress {
            safe: svc.machine_cfg("demo").unwrap().safe,
            curator: "dialectic".into(),
            endpoint: crate::packages::catalog::feed_origin(endpoint),
            tier: "pro".into(),
            confirmation_unix: now - 900,
            started_unix: now - 700,
            state: "awaiting_index".into(),
            tx_hash: Some(format!("0x{}", "86".repeat(32))),
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            paid_at: None,
            renewal_period: None,
        },
    )
    .unwrap();
}

/// The feed starts out refused (402): marked lapsed in this process.
async fn lapse_the_feed(svc: &Service, endpoint: &str) {
    let client = crate::feed::FeedClient::for_package(
        endpoint,
        VECTORS_ADDR.parse().unwrap(),
        8453,
        PACKAGE,
        None,
    );
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert!(
        svc.inner
            .feed
            .get("demo", PACKAGE)
            .unwrap()
            .lapsed
            .is_some()
    );
}

async fn billing(svc: &Service) -> Value {
    let r = svc
        .billing_status(
            BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(true),
            },
            false,
        )
        .await
        .expect("billing answer");
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

async fn quote(svc: &Service) -> Value {
    let r = svc
        .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
            machine: Some("demo".into()),
            tier: None,
        }))
        .await
        .expect("quote answer");
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

/// Billing, the quote and feed access say the same plan: current Pro.
async fn agree_on_current_pro(svc: &Service, label: &str) -> Value {
    let b = billing(svc).await;
    let entry = &b["curators"][0];
    assert_eq!(entry["plan"]["status"], "current", "{label}: {entry}");
    assert_eq!(entry["plan"]["tier"], "pro", "{label}");
    assert_eq!(entry["package_access"]["rank"], 2, "{label}: {entry}");
    assert_eq!(
        entry["payment_progress"]["state"], "active",
        "{label}: {entry}"
    );
    let line = b["status_line"].as_str().unwrap();
    assert!(line.starts_with("Next payment due "), "{label}: {line}");
    assert!(!line.contains("stays on until"), "{label}: {line}");
    assert!(line.contains("Next payment due "), "{label}: {line}");
    let q = quote(svc).await;
    assert_eq!(q["paid_plan"]["status"], "current", "{label}: {q}");
    assert_eq!(q["paid_plan"]["plan_tier"], "pro", "{label}");
    assert_eq!(
        q["paid_plan"]["status_line"], entry["status_line"],
        "{label}"
    );
    assert_eq!(
        q["paid_plan"]["paid_until"], entry["plan"]["paid_until"],
        "{label}"
    );
    b
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renewal_confirmed_after_a_lapse_stays_current_and_reopens_paid_feeds() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (renewed, older) = pictures(safe);
    let c = curator(renewed, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    collected(&svc, &c.endpoint);
    lapse_the_feed(&svc, &c.endpoint).await;

    // The curator confirms the renewal and its feed now serves.
    c.feed_open.store(true, Ordering::SeqCst);
    let first = agree_on_current_pro(&svc, "confirmed").await;
    let entry = &first["curators"][0];
    assert_eq!(
        entry["feed_access"]["packages"][0],
        json!({"package_id": PACKAGE, "open": true}),
        "{entry}"
    );
    assert!(entry["feed_access"].get("note").is_none(), "{entry}");
    assert!(
        svc.inner
            .feed
            .get("demo", PACKAGE)
            .unwrap()
            .lapsed
            .is_none(),
        "the paid feed is open once the plan is confirmed"
    );

    // The curator answers with its older, lapsed record again.
    c.phase.store(1, Ordering::SeqCst);
    let again = agree_on_current_pro(&svc, "older answer").await;
    let ignored = &again["curators"][0]["older_answer_ignored"];
    assert!(
        ignored["note"].as_str().unwrap().contains("older record"),
        "{again}"
    );

    // A restart: a new process on the same files, still the older answer.
    drop(svc);
    let svc = service(dir.path(), &c.endpoint).await;
    agree_on_current_pro(&svc, "after restart").await;
    c.server.abort();
}

/// The plan is confirmed but the curator's feed still refuses: the answer
/// says so, says no new payment is needed, and nothing is charged.
#[tokio::test(flavor = "multi_thread")]
async fn a_feed_still_refused_after_a_confirmed_plan_is_named_without_asking_to_pay() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (renewed, older) = pictures(safe);
    let c = curator(renewed, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    lapse_the_feed(&svc, &c.endpoint).await;
    let before = c.feed_reads.load(Ordering::SeqCst);
    let b = billing(&svc).await;
    let access = &b["curators"][0]["feed_access"];
    assert_eq!(access["packages"][0]["open"], false, "{b}");
    let note = access["note"].as_str().unwrap();
    assert!(note.contains("No new payment is needed"), "{note}");
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), before + 1);
    assert!(b["curators"][0]["renewal"]["due"] == false, "{b}");
    // Backed off: the next read within the feed's own cadence does not
    // fetch it again.
    billing(&svc).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), before + 1);
    c.server.abort();
}

/// The paid-install gate decides on the issuer's own fresh answer only: an
/// older lapsed answer still refuses the install; the current answer allows it.
#[tokio::test(flavor = "multi_thread")]
async fn the_paid_install_gate_never_decides_on_the_kept_record() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (renewed, older) = pictures(safe);
    let c = curator(renewed, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    let cfg = svc.machine_cfg("demo").unwrap();
    let mut v = demo_manifest("dialectic/eth-yield", Some(&c.endpoint));
    sign_manifest(&mut v, VECTORS_KEY);
    let installing: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    let gate = || {
        svc.billing_entitles_later_sitting(
            "demo",
            &cfg,
            &installing,
            Some("dlk_rc4_billing_fixture"),
        )
    };
    assert!(
        gate().await,
        "the issuer's current answer entitles the install"
    );
    // Billing has kept the current record; the issuer now serves an older one.
    billing(&svc).await;
    c.phase.store(1, Ordering::SeqCst);
    assert_eq!(
        billing(&svc).await["curators"][0]["plan"]["status"],
        "current",
        "billing reads the kept record"
    );
    assert!(
        !gate().await,
        "the install gate refuses on the issuer's own older answer"
    );
    c.server.abort();
}

/// The refused-feed note fits the plan: only a current paid plan says "paid"
/// and "no new payment is needed".
#[test]
fn the_refused_feed_note_fits_the_plan_state() {
    use super::Confirmed;
    use crate::onboard::paid_progress::{PaymentPeriod, Plan};
    let period = PaymentPeriod {
        last_payment_at: 1,
        next_payment_due: 2,
        paid_until: 3,
    };
    let tier = "pro".to_string();
    let current = Confirmed::of(&Plan::Current {
        tier: tier.clone(),
        period: period.clone(),
    })
    .unwrap();
    let due = Confirmed::of(&Plan::Due { tier, period }).unwrap();
    let granted = Confirmed::of(&Plan::Granted(crate::onboard::paid_progress::Grant {
        tier: None,
        source: None,
    }))
    .unwrap();
    assert!(Confirmed::of(&Plan::Free).is_none());
    assert!(
        Confirmed::of(&Plan::Ended {
            paid: None,
            grant: None
        })
        .is_none()
    );
    let paid = current.still_refused();
    assert!(
        paid.contains("paid") && paid.contains("No new payment is needed"),
        "{paid}"
    );
    for note in [due.still_refused(), granted.still_refused()] {
        assert!(!note.contains("paid,"), "{note}");
        assert!(!note.contains("is paid"), "{note}");
        assert!(!note.to_lowercase().contains("no new payment"), "{note}");
        assert!(note.contains("still refuses access"), "{note}");
    }
    assert!(due.still_refused().contains("next payment is due"));
    assert!(granted.still_refused().contains("provided by the curator"));
}

/// In grace (due), the refused feed is named without "no new payment is
/// needed", and the line says to renew.
#[tokio::test(flavor = "multi_thread")]
async fn a_due_plan_with_a_refused_feed_never_says_nothing_to_pay() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (mut grace, older) = pictures(safe);
    let now = chrono::Utc::now().timestamp();
    grace["layers"][0]["state"] = json!("grace");
    grace["layers"][0]["next_payment_due"] = json!(stamp(now - 300));
    let c = curator(grace, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    lapse_the_feed(&svc, &c.endpoint).await;
    let b = billing(&svc).await;
    let entry = &b["curators"][0];
    assert_eq!(entry["plan"]["status"], "due", "{entry}");
    let note = entry["feed_access"]["note"].as_str().unwrap();
    assert!(!note.to_lowercase().contains("no new payment"), "{note}");
    assert!(note.contains("next payment is due"), "{note}");
    assert!(
        entry["status_line"]
            .as_str()
            .unwrap()
            .contains("Renew to keep your plan"),
        "{entry}"
    );
    c.server.abort();
}

/// A refused feed is paused, `health_check` says so with the reason and the
/// next try, nothing more is asked meanwhile, and a billing read that confirms
/// the plan lifts the pause at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_plan_lifts_the_pause_on_a_refused_feed() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (renewed, older) = pictures(safe);
    let c = curator(renewed, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    collected(&svc, &c.endpoint);
    // Refused through the same client (and key) the Service itself uses.
    let pkg = svc
        .inner
        .packages
        .list("demo")
        .unwrap()
        .into_iter()
        .find(|p| p.package_id == PACKAGE)
        .unwrap();
    let client = crate::tools::feed_client_for(8453, &pkg, &svc.inner.credentials, safe).unwrap();
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1);

    let now = chrono::Utc::now().timestamp();
    let row = svc
        .feed_health(now)
        .into_iter()
        .find(|r| r["package_id"] == PACKAGE)
        .unwrap();
    let held = &row["feed_requests"];
    assert_eq!(held["state"], "paused", "{row}");
    assert_eq!(held["reason"], "feed_refused", "{row}");
    assert!(held["next_try_in_s"].as_i64().unwrap() > 3_500, "{row}");
    assert!(held["next_try_at"].is_string(), "{row}");

    // Paused: neither the setup check's refetch nor another poll asks.
    #[cfg(feature = "write")]
    svc.refresh_setup_feeds("demo").await;
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert_eq!(
        c.feed_reads.load(Ordering::SeqCst),
        1,
        "nothing asked while paused"
    );

    // The curator confirms the renewal; billing lifts the pause and fetches.
    c.feed_open.store(true, Ordering::SeqCst);
    let b = billing(&svc).await;
    assert_eq!(
        b["curators"][0]["feed_access"]["packages"][0]["open"], true,
        "{b}"
    );
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 2);
    assert!(svc.inner.feed.holds().get("demo", PACKAGE).is_none());
    let row = svc
        .feed_health(chrono::Utc::now().timestamp())
        .into_iter()
        .find(|r| r["package_id"] == PACKAGE)
        .unwrap();
    assert!(row.get("feed_requests").is_none(), "{row}");
    c.server.abort();
}

/// The pause survives a restart: a new process on the same files does not ask
/// again before the window ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_process_keeps_the_pause() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (renewed, older) = pictures(safe);
    let c = curator(renewed, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    let pkg = svc.inner.packages.list("demo").unwrap().remove(0);
    let client = crate::tools::feed_client_for(8453, &pkg, &svc.inner.credentials, safe).unwrap();
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1);
    drop(svc);
    let svc = service(dir.path(), &c.endpoint).await;
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1, "nothing on restart");
    assert!(
        svc.inner
            .feed
            .get("demo", PACKAGE)
            .unwrap()
            .lapsed
            .is_some(),
        "the refusal stays visible after the restart"
    );
    let row = svc
        .feed_health(chrono::Utc::now().timestamp())
        .into_iter()
        .find(|r| r["package_id"] == PACKAGE)
        .unwrap();
    assert_eq!(row["feed_requests"]["state"], "paused", "{row}");
    c.server.abort();
}

/// A payment that newly reads as collected (`check_now`, which a renewal
/// runs) lifts the pause on that curator's feeds.
#[tokio::test(flavor = "multi_thread")]
async fn a_collected_payment_lifts_the_pause() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (renewed, older) = pictures(safe);
    let c = curator(renewed, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    lapse_the_feed(&svc, &c.endpoint).await;
    let now = chrono::Utc::now().timestamp();
    let held = svc.inner.feed.holds().get("demo", PACKAGE).unwrap();
    assert!(held.next_try_unix > now + 3_000, "{held:?}");
    svc.note_payment_transition("demo", "sending", "awaiting_index", "dialectic");
    let held = svc.inner.feed.holds().get("demo", PACKAGE).unwrap();
    assert!(
        held.next_try_unix <= chrono::Utc::now().timestamp(),
        "the next poll cycle asks again: {held:?}"
    );
    c.server.abort();
}

/// In grace (due) with the curator still refusing, repeated billing reads
/// never lift the pause.
#[tokio::test(flavor = "multi_thread")]
async fn billing_reads_in_grace_never_lift_the_pause() {
    let dir = tempfile::tempdir().unwrap();
    let safe = crate::tools::tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (mut grace, older) = pictures(safe);
    let now = chrono::Utc::now().timestamp();
    grace["layers"][0]["state"] = json!("grace");
    grace["layers"][0]["next_payment_due"] = json!(stamp(now - 300));
    let c = curator(grace, older).await;
    let svc = service(dir.path(), &c.endpoint).await;
    install(&svc, &c.endpoint);
    let pkg = svc.inner.packages.list("demo").unwrap().remove(0);
    let client = crate::tools::feed_client_for(8453, &pkg, &svc.inner.credentials, safe).unwrap();
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1);
    let paused = svc.inner.feed.holds().get("demo", PACKAGE).unwrap();
    for _ in 0..3 {
        // Clear the inline back-off so only the hold can keep the feed quiet.
        svc.inner.feed_inline_attempts.lock().unwrap().clear();
        let b = billing(&svc).await;
        assert_eq!(b["curators"][0]["plan"]["status"], "due", "{b}");
        assert_eq!(c.feed_reads.load(Ordering::SeqCst), 1, "{b}");
        assert_eq!(
            svc.inner.feed.holds().get("demo", PACKAGE).unwrap(),
            paused,
            "a billing read in grace leaves the pause as it was"
        );
    }
    let _ = client.poll_feed("demo", &svc.inner.feed).await;
    assert_eq!(
        c.feed_reads.load(Ordering::SeqCst),
        1,
        "nothing asked while paused in grace"
    );
    c.server.abort();
}
