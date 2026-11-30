//! The renewal window, the first renewal on the signed consent, and the
//! acting process's background renewal check. Stub curator answers only;
//! nothing here can make a real payment.

use super::renewal_watch::{self, Classified, WatchState};
use super::*;
use crate::onboard::auto_renew::{Decision, guard_history};
use crate::onboard::paid_progress::{self as progress, SendLedger};
use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

fn stamp(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339()
}

/// The curator's billing answer for one pro layer paid at `last` with
/// period `period`, read at `now`.
fn layer_body(
    safe: alloy::primitives::Address,
    last: i64,
    period: i64,
    now: i64,
) -> serde_json::Value {
    let due = last + period;
    serde_json::json!({"safe": safe, "indexed_as_of": stamp(now), "layers": [{
        "tier": "pro", "state": if now <= due { "current" } else { "grace" }, "entitled": true,
        "last_payment_at": stamp(last), "next_payment_due": stamp(due),
        "paid_until": stamp(due + DAY)}]})
}

fn billing_due(body: &serde_json::Value, now: i64) -> bool {
    progress::decide(
        body,
        alloy::primitives::Address::repeat_byte(9),
        false,
        Some(("pro", "20.00")),
        now,
    )
    .due()
}

fn quote_48h() -> crate::onboard::subscription_consent::Quote {
    let payer = crate::onboard::subscription_consent::Payer {
        safe: "base-safe".into(),
        chain: "base".into(),
        chain_id: 8453,
        safe_address: alloy::primitives::Address::repeat_byte(9),
        module_address: alloy::primitives::Address::repeat_byte(2),
    };
    let mut q = crate::onboard::subscription_consent::test_quote(
        payer,
        alloy::primitives::Address::repeat_byte(3),
        "20000000",
        0,
    );
    q.terms.tier_id = "pro".into();
    q.terms.period_s = 172_800;
    q
}

fn send(ledger: &mut Option<SendLedger>, now: i64) {
    *ledger = Some(match ledger.take() {
        None => SendLedger {
            first_sent_unix: now,
            last_sent_unix: now,
            sends: 1,
            period_s: 172_800,
            amount_raw: "20000000".into(),
        },
        Some(l) => SendLedger {
            last_sent_unix: now,
            sends: l.sends + 1,
            ..l
        },
    });
}

/// The renewal window at its boundaries, on a two-day plan: the owner paid at
/// T0 = 0, so the next payment is due at 48 h. Renewal opens at 24 h (not a
/// second earlier), pays once, a retry six hours later pays nothing, and the
/// next period renews again, never two payments in one period.
#[test]
fn pays_within_a_day_before_due_exactly_once_per_period() {
    let safe = alloy::primitives::Address::repeat_byte(9);
    let q = quote_48h();
    let mut ledger = None;
    send(&mut ledger, 0); // the owner's own payment wrote the record
    let mut paid_at = 0;
    // One second before the window opens: not due.
    assert!(!billing_due(
        &layer_body(safe, paid_at, 2 * DAY, DAY - 1),
        DAY - 1
    ));
    // T - 24 h: the billing picture opens renewal, and the record allows it.
    let now = DAY;
    assert!(billing_due(&layer_body(safe, paid_at, 2 * DAY, now), now));
    assert_eq!(
        guard_history(&q, ledger.as_ref(), now),
        Decision::Renew,
        "the early payment is this period's one payment, not 'already paid'"
    );
    send(&mut ledger, now);
    paid_at = now;
    // Six hours later: the curator dates the new period from the payment,
    // so it is not due; and even a curator that said "due" gets nothing.
    let retry = now + 6 * HOUR;
    assert!(!billing_due(
        &layer_body(safe, paid_at, 2 * DAY, retry),
        retry
    ));
    assert!(matches!(
        guard_history(&q, ledger.as_ref(), retry),
        Decision::NotYet { .. }
    ));
    // The next period renews again: the first moment both agree is when the
    // next window opens (72 h), and it pays once there.
    let next = (retry..retry + 3 * DAY)
        .step_by(60)
        .find(|&t| {
            billing_due(&layer_body(safe, paid_at, 2 * DAY, t), t)
                && guard_history(&q, ledger.as_ref(), t) == Decision::Renew
        })
        .expect("the next period renews");
    assert_eq!(next, 3 * DAY);
    assert_eq!(
        guard_history(&q, ledger.as_ref(), next - 1),
        Decision::NotYet { from: 3 * DAY }
    );
}

/// Thirty days of six-hourly checks against the real billing rule: one
/// payment per two-day period, never two inside one of Orbit's windows.
#[test]
fn six_hourly_checks_pay_once_per_period_over_a_month() {
    let safe = alloy::primitives::Address::repeat_byte(9);
    let q = quote_48h();
    let mut ledger = None;
    send(&mut ledger, 0);
    let mut paid = vec![0_i64];
    let mut t = 0;
    while t < 30 * DAY {
        t += 6 * HOUR + 17 * 60; // a jittered cadence
        let last = *paid.last().unwrap();
        if billing_due(&layer_body(safe, last, 2 * DAY, t), t)
            && guard_history(&q, ledger.as_ref(), t) == Decision::Renew
        {
            send(&mut ledger, t);
            paid.push(t);
        }
    }
    let lead = progress::renewal_lead_s(2 * DAY);
    let window = |t: i64| (t + lead) / (2 * DAY);
    for pair in paid.windows(2) {
        assert!(
            window(pair[0]) < window(pair[1]),
            "two in one period: {paid:?}"
        );
    }
    // 30 days of 2-day periods: the owner's payment plus at most one per
    // window that opened.
    assert!(paid.len() <= 16, "{paid:?}");
    assert!(paid.len() >= 14, "renewal kept up: {paid:?}");
}

/// The lead is capped below the period (at half, the curator's own rule).
#[test]
fn the_lead_is_one_day_capped_at_half_the_period() {
    assert_eq!(progress::renewal_lead_s(2 * DAY), DAY);
    assert_eq!(progress::renewal_lead_s(30 * DAY), DAY);
    assert_eq!(progress::renewal_lead_s(DAY), DAY / 2);
    assert_eq!(progress::renewal_lead_s(120), 60);
    assert_eq!(progress::renewal_lead_s(0), 0);
}

#[test]
fn jitter_is_bounded() {
    for draw in [0, 1, renewal_watch::JITTER_MAX_S, u64::MAX, u64::MAX / 3] {
        assert!(renewal_watch::jitter_s(draw) <= renewal_watch::JITTER_MAX_S);
    }
    for _ in 0..10_000 {
        let d = renewal_watch::next_delay_s(rand::random());
        assert!(
            (renewal_watch::CHECK_EVERY_S
                ..=renewal_watch::CHECK_EVERY_S + renewal_watch::JITTER_MAX_S)
                .contains(&d),
            "{d}"
        );
    }
}

fn blocked(c: &Classified) -> bool {
    c.0 == "blocked"
}

#[test]
fn decisions_are_classified_with_their_reason() {
    let c = renewal_watch::classify(&serde_json::json!({"status": "not_due", "next": "x"}));
    assert_eq!((c.0, c.3.is_none()), ("not_due", true));
    let c = renewal_watch::classify(&serde_json::json!({"status": "renewed"}));
    assert_eq!(c.0, "renewed");
    let c = renewal_watch::classify(
        &serde_json::json!({"status": "needs_owner", "reason": "One period now costs 25.00 USDC"}),
    );
    assert_eq!(c.3.as_deref(), Some(renewal_watch::NOTICE_TERMS));
    // No record yet asks the owner once, in its own words.
    let c1 = renewal_watch::classify(&serde_json::json!({
        "status": "needs_owner", "reason": crate::onboard::auto_renew::FIRST_NEEDS_OWNER}));
    assert_eq!(c1.3.as_deref(), Some(renewal_watch::NOTICE_FIRST));
    // The unconfirmed and allowance codes.
    let c2 = renewal_watch::classify(
        &serde_json::json!({"status": "needs_owner", "code": "allowance_standing"}),
    );
    assert_eq!(c2.3.as_deref(), Some(renewal_watch::NOTICE_ALLOWANCE));
    let c3 = renewal_watch::classify(
        &serde_json::json!({"status": "needs_owner", "code": "curator_not_due"}),
    );
    assert_eq!(c3.3.as_deref(), Some(renewal_watch::NOTICE_APPROVAL));
    assert_eq!(
        renewal_watch::classify(&serde_json::json!({"status": "in_progress"})).0,
        "pending"
    );
    assert!(blocked(&c) && c.2.contains("25.00"));
    assert_eq!(c.3.as_deref(), Some(renewal_watch::NOTICE_TERMS));
    // Insufficient funds: blocked with the reason, and the owner told.
    let c = renewal_watch::classify(&serde_json::json!({
        "status": "funds_short", "reason": "Renewing now needs 0.02 USDC; the Safe has 0.00 USDC.",
        "funds": {"status": "short"}}));
    assert!(blocked(&c) && c.2.contains("0.02"), "{c:?}");
    assert_eq!(c.3.as_deref(), Some(renewal_watch::NOTICE_FUNDS));
    // Not the owner's to fix: logged, no notice.
    let c = renewal_watch::classify(
        &serde_json::json!({"status": "approval_unavailable", "reason": "no signer"}),
    );
    assert!(blocked(&c) && c.3.is_none() && c.2 == "no signer");
    // Owner-facing words only.
    for n in [
        renewal_watch::NOTICE_NO_CONSENT,
        renewal_watch::NOTICE_ENDED,
        renewal_watch::NOTICE_TERMS,
        renewal_watch::NOTICE_FUNDS,
        renewal_watch::NOTICE_APPROVAL,
        renewal_watch::NOTICE_FIRST,
        renewal_watch::NOTICE_ALLOWANCE,
    ] {
        for word in ["renew_subscription", "mandate", "_", "co-owner"] {
            assert!(!n.contains(word), "{n}");
        }
    }
}

/// No consent: a due renewal is a notice, told once per episode, shown in
/// the health view with the next check.
#[test]
fn without_consent_a_due_renewal_is_one_owner_notice() {
    let due = serde_json::json!({"curators": [{"renewal": {"due": true}}]});
    let quiet = serde_json::json!({"curators": [{"renewal": {"due": false}}]});
    let c = renewal_watch::classify_without_consent(&due);
    assert!(blocked(&c));
    assert_eq!(c.3.as_deref(), Some(renewal_watch::NOTICE_NO_CONSENT));
    assert!(!blocked(&renewal_watch::classify_without_consent(&quiet)));

    let mut s = WatchState::default();
    let first = renewal_watch::record(&mut s, "base-safe", c.clone(), 1);
    assert_eq!(first.as_deref(), Some(renewal_watch::NOTICE_NO_CONSENT));
    assert_eq!(
        renewal_watch::record(&mut s, "base-safe", c.clone(), 2),
        None,
        "told once"
    );
    // Cleared by a decision without a notice; a later block is told again.
    renewal_watch::record(
        &mut s,
        "base-safe",
        renewal_watch::classify_without_consent(&quiet),
        3,
    );
    assert!(renewal_watch::record(&mut s, "base-safe", c, 4).is_some());

    let dir = tempfile::tempdir().unwrap();
    assert!(
        renewal_watch::health_view(dir.path()).is_none(),
        "nothing before a check"
    );
    s.last_check_unix = Some(10);
    s.next_check_unix = Some(10 + 6 * HOUR);
    crate::perms::write_private(
        &dir.path().join("subscription-renewal-check.json"),
        &serde_json::to_vec(&s).unwrap(),
    )
    .unwrap();
    let v = renewal_watch::health_view_at(dir.path(), 10).unwrap();
    assert_eq!(v["owner_notice"], renewal_watch::NOTICE_NO_CONSENT);
    assert_eq!(v["safes"][0]["decision"], "blocked");
    assert_eq!(v["next_check"], stamp(10 + 6 * HOUR));
    assert!(v.get("next_check_due").is_none());
    // Once the planned time has passed, the check is reported as due,
    // never as a past "next" time.
    let v = renewal_watch::health_view_at(dir.path(), 10 + 6 * HOUR + 1).unwrap();
    assert!(v["next_check"].is_null(), "{v}");
    assert_eq!(v["next_check_due"], renewal_watch::NEXT_CHECK_DUE);
}

// ---------------------------------------------------------------------------
// Through the service, against a stub curator (catalog, Base RPC, billing).

struct Stub {
    catalog: Mutex<serde_json::Value>,
    billing: Mutex<serde_json::Value>,
    /// The `collect` block answered to a collection request.
    collect: Mutex<serde_json::Value>,
    balance: AtomicU64,
    /// USDC allowance from the Safe to the receiver (`allowance`).
    allowance: AtomicU64,
    collects: AtomicUsize,
}

fn signed_pricing(period_s: u64) -> serde_json::Value {
    let mut v = serde_json::json!({"schema_version":"1","curator":{"id":"dialectic","pubkey":crate::packages::test_support::VECTORS_ADDR},"tiers":[
        {"id":"free","rank":0},
        {"id":"basic","rank":1,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000003","amount":"0.002","period_s":period_s,"grace_s":30}]},
        {"id":"pro","rank":2,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000004","amount":"0.02","period_s":period_s,"grace_s":30}]}
    ]});
    crate::packages::test_support::signed_catalog_fixture(
        &mut v,
        "makina-package-catalog/1/catalog",
    );
    v
}

async fn stub(
    safe: alloy::primitives::Address,
) -> (String, Arc<Stub>, tokio::task::JoinHandle<()>) {
    let now = chrono::Utc::now().timestamp();
    // Period 120 s (lead 60 s): paid 70 s ago, due in 50 s — inside the
    // renewal window, still current.
    let st = Arc::new(Stub {
        catalog: Mutex::new(signed_pricing(120)),
        billing: Mutex::new(layer_body(safe, now - 70, 120, now)),
        collect: Mutex::new(
            serde_json::json!({"outcome": "pending", "tier": "pro", "tx_hash": format!("0x{}", "cd".repeat(32))}),
        ),
        balance: AtomicU64::new(1_000_000_000),
        allowance: AtomicU64::new(0),
        collects: AtomicUsize::new(0),
    });
    let (a, b, c) = (st.clone(), st.clone(), st.clone());
    let app = axum::Router::new()
        .route(
            "/v1/catalog",
            axum::routing::get(move || {
                let v = a.catalog.lock().unwrap().clone();
                async move { axum::Json(v) }
            }),
        )
        .route(
            "/",
            axum::routing::post(move |axum::Json(rpc): axum::Json<serde_json::Value>| {
                let balance = b.balance.load(Ordering::SeqCst);
                let allowance = b.allowance.load(Ordering::SeqCst);
                async move {
                    let call = rpc["params"][0]["input"]
                        .as_str()
                        .or_else(|| rpc["params"][0]["data"].as_str())
                        .unwrap_or("");
                    let value = if call.starts_with("0x70a08231") {
                        balance
                    } else if call.starts_with("0xdd62ed3e") {
                        allowance
                    } else {
                        6
                    };
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",value)}}))
                }
            }),
        )
        .fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
            let st = c.clone();
            async move {
                let mut v = st.billing.lock().unwrap().clone();
                if uri.path().ends_with("check_now")
                    && String::from_utf8_lossy(&body).contains("tier")
                {
                    st.collects.fetch_add(1, Ordering::SeqCst);
                    v["collect"] = st.collect.lock().unwrap().clone();
                }
                axum::Json(v)
            }
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (endpoint, st, server)
}

fn install_feed_package(svc: &Service, endpoint: &str) {
    let mut v = demo_manifest("dialectic/usd-yield", Some(endpoint));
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
                api_key: Some("dlk_record_key".into()),
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// A service paying `endpoint` on Base, with `consent` (max price) signed as
/// the mandate's automatic renewal of the pro plan, or none.
async fn service(dir: &std::path::Path, endpoint: &str, consent: Option<&str>) -> Service {
    let svc = tests::offline_service(dir).await;
    {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.machines.get_mut("demo").unwrap().chain = "base".into();
        settings.rpc_urls.insert(
            "base".into(),
            serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
        );
        settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
        settings.packages.trusted_curators.insert(
            "dialectic".into(),
            crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
        );
    }
    *svc.inner.providers.write().unwrap() =
        crate::chain::provider::Providers::from_settings(&svc.settings())
            .await
            .unwrap();
    install_feed_package(&svc, endpoint);
    let profile = crate::policy::profile::Profile {
        intent: crate::policy::profile::Intent::Yield,
        assets: vec![],
        intended_deposit: "5000".into(),
        risk: crate::policy::profile::RiskTier::Cautious,
        allow_debt: Some(false),
        no_review: false,
    };
    let mut active =
        crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1).expect("derives");
    active.mandate.safes = vec!["demo".into()];
    active.global.auto_renew = consent.map(|max| crate::policy::global::AutoRenew {
        tier: "pro".into(),
        max_price_per_period: max.into(),
    });
    svc.pipeline()
        .mandates
        .activate_global(&active)
        .expect("activates");
    svc
}

fn acting(svc: &Service, dir: &std::path::Path) {
    *svc.inner.lock_role.write().unwrap() = Some(crate::single_instance::Role::Acting {
        lock_path: dir.join("lock"),
    });
}

async fn renew(svc: &Service) -> serde_json::Value {
    let r = svc
        .renew_subscription(Parameters(super::renewal_tools::RenewSubscriptionArgs {
            machine: None,
        }))
        .await
        .expect("answers");
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

/// Stage and confirm the current pro quote, as renew_subscription does.
async fn confirmed(svc: &Service) -> crate::onboard::subscription_consent::Reference {
    use crate::onboard::subscription_consent as consent;
    let quote = svc.current_subscription_quote("demo", "pro").await.unwrap();
    let state = svc.settings().state_dir();
    let _g = consent::lock(&state).unwrap();
    let now = chrono::Utc::now().timestamp();
    let review = consent::stage_locked(&state, quote.clone(), now).unwrap();
    let reference = review.quote.reference();
    consent::confirm_locked(&state, &reference, &quote, now).unwrap();
    reference
}

fn pro(reference: crate::onboard::subscription_consent::Reference) -> CheckNowArgs {
    CheckNowArgs {
        machine: Some("demo".into()),
        tier: "pro".into(),
        payment: Some(reference),
    }
}

fn ledger_of(svc: &Service, endpoint: &str) -> Option<SendLedger> {
    let safe = svc.machine_cfg("demo").unwrap().safe;
    progress::load_sends(
        &svc.settings().state_dir(),
        safe,
        "dialectic",
        endpoint,
        "pro",
    )
    .unwrap()
}

/// The owner's earlier payment for `endpoint`, one window back (period 120 s),
/// so this period's renewal is allowed by the record.
fn paid_before(svc: &Service, endpoint: &str) {
    let safe = svc.machine_cfg("demo").unwrap().safe;
    let now = chrono::Utc::now().timestamp();
    progress::record_send(
        &svc.settings().state_dir(),
        safe,
        "dialectic",
        endpoint,
        "pro",
        now - 200,
        120,
        "20000",
    )
    .unwrap();
}

async fn billing_entry(svc: &Service) -> serde_json::Value {
    let r = svc
        .billing_status(
            super::BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(false),
            },
            true,
        )
        .await
        .expect("answers");
    let v: serde_json::Value = serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
    v["curators"][0].clone()
}

/// get_billing_status and renew_subscription agree for the same Safe. A change the owner decides
/// (here a shorter period than the last payment's) reads "needs your approval once" with both
/// terms and the owner's route; one that stays automatic (a longer period at the same price)
/// still says to call renew_subscription and mentions the new period; unchanged terms say
/// nothing new.
#[tokio::test(flavor = "multi_thread")]
async fn billing_status_agrees_with_renewal_when_the_terms_changed() {
    for (stored_period, owner) in [(240_u64, Some(true)), (60, Some(false)), (120, None)] {
        let dir = tempfile::tempdir().unwrap();
        let safe = tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, _st, server) = stub(safe).await;
        let svc = service(dir.path(), &endpoint, Some("20.00")).await;
        progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            chrono::Utc::now().timestamp() - 300,
            stored_period,
            "20000",
        )
        .unwrap();
        let entry = billing_entry(&svc).await;
        let line = entry["status_line"].as_str().unwrap();
        let next = entry["renewal"]["next"].as_str().unwrap();
        let change = &entry["renewal"]["terms_change"];
        assert_eq!(entry["renewal"]["due"], true, "{entry}");
        match owner {
            Some(true) => {
                assert!(line.contains("needs your approval once"), "{line}");
                assert!(
                    line.contains("0.02 USDC every 2 minutes")
                        && line.contains("0.02 USDC every 4 minutes"),
                    "{line}"
                );
                assert!(!line.contains("renews automatically"), "{line}");
                assert!(!next.contains("call renew_subscription"), "{next}");
                assert!(
                    next.contains(crate::onboard::auto_renew::OWNER_ROUTE),
                    "{next}"
                );
                assert_eq!(change["owner_needed"], true, "{entry}");
                assert_eq!(change["reason_code"], "period_changed");
                assert_eq!(change["paid"]["period"], "4 minutes");
                assert_eq!(change["now"]["period"], "2 minutes");
                assert_eq!(change["now"]["price"], "0.02");
                let v = renew(&svc).await;
                assert_eq!(v["status"], "needs_owner", "{v}");
                assert_eq!(v["reason_code"], "period_changed");
            }
            Some(false) => {
                assert!(
                    line.contains("It renews automatically, now at 0.02 USDC every 2 minutes"),
                    "{line}"
                );
                assert!(next.contains("call renew_subscription"), "{next}");
                assert!(
                    next.contains("every 2 minutes instead of every 1 minute"),
                    "{next}"
                );
                assert_eq!(change["owner_needed"], false, "{entry}");
                assert!(change["reason_code"].is_null());
            }
            None => {
                assert!(change.is_null(), "{entry}");
                assert!(line.contains("it renews automatically"), "{line}");
                assert!(next.contains("call renew_subscription"), "{next}");
            }
        }
        server.abort();
    }
}

/// A `needs_owner` answer says how the owner answers, and still forbids renewing without them.
fn names_the_owner_route(v: &serde_json::Value) {
    let next = v["next"].as_str().unwrap();
    for part in [
        "present_subscription_quote",
        "confirm_subscription",
        "owner page under Billing",
        "Do not renew by hand without it",
    ] {
        assert!(next.contains(part), "{part}: {next}");
    }
    assert!(!next.chars().any(|c| c.is_ascii_digit()), "{next}");
}

/// A shorter period, a higher price, an unreadable record and a record at an unusable period
/// each stop with their own reason_code and the owner's route; a short Safe adds the funds line.
#[tokio::test(flavor = "multi_thread")]
async fn each_owner_question_is_typed_and_names_the_route() {
    for (period_s, amount, want) in [
        (240_u64, "20000", "period_changed"),
        (120, "19999", "price_changed"),
        (0, "20000", "period_unusable"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let safe = tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, st, server) = stub(safe).await;
        let svc = service(dir.path(), &endpoint, Some("20.00")).await;
        progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            chrono::Utc::now().timestamp() - 200,
            period_s,
            amount,
        )
        .unwrap();
        let v = renew(&svc).await;
        assert_eq!(v["status"], "needs_owner", "{want}: {v}");
        assert_eq!(v["reason_code"], want, "{v}");
        assert!(v["reason"].as_str().is_some_and(|r| !r.is_empty()), "{v}");
        names_the_owner_route(&v);
        assert_eq!(st.collects.load(Ordering::SeqCst), 0);
        server.abort();
    }
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, &endpoint);
    let sends = svc.settings().state_dir().join("subscription-sends");
    for f in std::fs::read_dir(&sends).unwrap() {
        std::fs::write(f.unwrap().path(), b"not json").unwrap();
    }
    let v = renew(&svc).await;
    assert_eq!(v["status"], "needs_owner", "{v}");
    assert_eq!(v["reason_code"], "record_unreadable", "{v}");
    names_the_owner_route(&v);
    st.balance.store(0, Ordering::SeqCst);
    let v = renew(&svc).await;
    assert_eq!(v["funds"]["status"], "short", "{v}");
    names_the_owner_route(&v);
    assert!(v["next"].as_str().unwrap().contains("add funds"), "{v}");
    server.abort();
}

/// A curator endpoint Orbit has no payment record for (here a new one,
/// reported as due, while the record sits under the old endpoint) asks the
/// owner and never pays, in renew_subscription and in the in-lock re-check.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_endpoint_reported_due_without_a_record_asks_the_owner_and_never_pays() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, "https://old-feed.example");
    assert!(ledger_of(&svc, &endpoint).is_none());
    let v = renew(&svc).await;
    assert_eq!(v["status"], "needs_owner", "{v}");
    assert_eq!(v["reason"], crate::onboard::auto_renew::FIRST_NEEDS_OWNER);
    assert_eq!(v["reason_code"], "first_renewal", "{v}");
    names_the_owner_route(&v);
    let err = svc
        .check_now_with(pro(confirmed(&svc).await), true)
        .await
        .expect_err("no record for this key");
    assert_eq!(err.data.as_ref().unwrap()["code"], "needs_owner", "{err:?}");
    assert_eq!(st.collects.load(Ordering::SeqCst), 0);
    assert!(ledger_of(&svc, &endpoint).is_none(), "no record created");
    server.abort();
}

/// With a record from the previous period, an automatic collection inside
/// the window sends once and records it; a retry in the period sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_renewal_in_the_window_collects_once_with_a_record() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, &endpoint);
    svc.check_now_with(pro(confirmed(&svc).await), true)
        .await
        .expect("collects");
    assert_eq!(st.collects.load(Ordering::SeqCst), 1);
    assert_eq!(ledger_of(&svc, &endpoint).unwrap().sends, 2);
    let _ = svc.check_now_with(pro(confirmed(&svc).await), true).await;
    assert_eq!(st.collects.load(Ordering::SeqCst), 1);
    server.abort();
}

/// The plan's period got longer at the same price since the recorded payment: the automatic
/// collection goes through once, the record takes the new period and restarts at this send, and
/// a retry sends nothing. A record at a longer period than the quote asks the owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_longer_period_at_the_same_price_collects_once_and_re_anchors() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    let record = |period_s: u64| {
        progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            chrono::Utc::now().timestamp() - 200,
            period_s,
            "20000",
        )
        .unwrap();
    };
    record(240);
    let err = svc
        .check_now_with(pro(confirmed(&svc).await), true)
        .await
        .expect_err("a shorter period is the owner's decision");
    assert_eq!(err.data.as_ref().unwrap()["code"], "needs_owner", "{err:?}");
    assert_eq!(st.collects.load(Ordering::SeqCst), 0);
    std::fs::remove_dir_all(svc.settings().state_dir().join("subscription-sends")).unwrap();
    record(60);
    let before = chrono::Utc::now().timestamp();
    svc.check_now_with(pro(confirmed(&svc).await), true)
        .await
        .expect("collects");
    assert_eq!(st.collects.load(Ordering::SeqCst), 1);
    let l = ledger_of(&svc, &endpoint).unwrap();
    assert_eq!(
        (l.period_s, l.amount_raw.as_str(), l.sends),
        (120, "20000", 2)
    );
    assert!(l.first_sent_unix >= before && l.first_sent_unix == l.last_sent_unix);
    let _ = svc.check_now_with(pro(confirmed(&svc).await), true).await;
    assert_eq!(st.collects.load(Ordering::SeqCst), 1, "no second payment");
    assert_eq!(ledger_of(&svc, &endpoint).unwrap().sends, 2);
    server.abort();
}

/// A price above the consented maximum asks the owner; nothing is collected.
#[tokio::test(flavor = "multi_thread")]
async fn a_price_above_the_consented_maximum_asks_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("0.01")).await; // price is 0.02
    paid_before(&svc, &endpoint);
    let v = renew(&svc).await;
    assert_eq!(v["status"], "needs_owner", "{v}");
    assert!(v["reason"].as_str().unwrap().contains("0.01"), "{v}");
    assert_eq!(v["reason_code"], "above_signed_max", "{v}");
    names_the_owner_route(&v);
    assert_eq!(st.collects.load(Ordering::SeqCst), 0);
    server.abort();
}

/// Insufficient funds: blocked with the reason, nothing approved or sent, and
/// the background check raises the owner notice.
#[tokio::test(flavor = "multi_thread")]
async fn insufficient_funds_block_with_a_reason_and_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    st.balance.store(10, Ordering::SeqCst);
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, &endpoint);
    let v = renew(&svc).await;
    assert_eq!(v["status"], "funds_short", "{v}");
    assert!(v["reason"].as_str().unwrap().contains("Add funds"), "{v}");
    acting(&svc, dir.path());
    let decided = svc.renewal_check_once().await;
    assert_eq!(decided.len(), 1, "{decided:?}");
    assert_eq!(decided[0].1.decision, "blocked");
    assert_eq!(decided[0].1.status, "funds_short");
    assert_eq!(
        decided[0].1.owner_notice.as_deref(),
        Some(renewal_watch::NOTICE_FUNDS)
    );
    assert_eq!(st.collects.load(Ordering::SeqCst), 0);
    server.abort();
}

/// No consent: the background check pays nothing, and the owner sees the
/// notice in health_check with the next check time.
#[tokio::test(flavor = "multi_thread")]
async fn without_consent_nothing_is_paid_and_the_notice_is_shown() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, None).await;
    acting(&svc, dir.path());
    let decided = svc.renewal_check_once().await;
    assert_eq!(decided[0].1.status, "no_consent", "{decided:?}");
    assert_eq!(st.collects.load(Ordering::SeqCst), 0);
    let health = renewal_watch::health_view(&svc.settings().state_dir()).unwrap();
    // The stub's plan is current with its renewal window open.
    assert!(
        health["owner_notice"]
            .as_str()
            .is_some_and(|n| n.starts_with("Your plan's next payment is due on ")),
        "{health}"
    );
    assert!(health["next_check"].is_string(), "{health}");
    assert!(health["last_check"].is_string(), "{health}");
    server.abort();
}

/// An observing process (or a one-shot with no role) never renews or even
/// records a check.
#[tokio::test(flavor = "multi_thread")]
async fn an_observing_process_never_renews() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, &endpoint);
    assert!(
        svc.renewal_check_once().await.is_empty(),
        "no role: a one-shot"
    );
    *svc.inner.lock_role.write().unwrap() = Some(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: "another Orbit acts".into(),
    });
    assert!(svc.renewal_check_once().await.is_empty());
    assert_eq!(st.collects.load(Ordering::SeqCst), 0);
    assert!(renewal_watch::health_view(&svc.settings().state_dir()).is_none());
    server.abort();
}

/// A curator answer that nothing was collected never takes a send out of
/// Orbit's payment record: whether or not a transfer happened, the period's
/// payment stays counted.
#[tokio::test(flavor = "multi_thread")]
async fn a_curator_refusal_keeps_the_payment_record() {
    for answer in [
        serde_json::json!({"outcome": "balance_insufficient", "tier": "pro"}),
        serde_json::json!({"outcome": "not_due", "tier": "pro"}),
        // The curator says not collected while a transfer is on record.
        serde_json::json!({"outcome": "approval_missing", "tier": "pro", "tx_hash": format!("0x{}", "ef".repeat(32))}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let safe = tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, st, server) = stub(safe).await;
        *st.collect.lock().unwrap() = answer.clone();
        let svc = service(dir.path(), &endpoint, Some("20.00")).await;
        paid_before(&svc, &endpoint);
        let _ = svc.check_now_with(pro(confirmed(&svc).await), true).await;
        assert_eq!(st.collects.load(Ordering::SeqCst), 1, "{answer}");
        let record = ledger_of(&svc, &endpoint).expect("the send stays recorded");
        assert_eq!(record.sends, 2, "{answer}");
        // ...so this period gets no second automatic payment.
        let quote = svc.current_subscription_quote("demo", "pro").await.unwrap();
        assert!(
            matches!(
                guard_history(&quote, Some(&record), chrono::Utc::now().timestamp()),
                Decision::NotYet { .. }
            ),
            "{answer}"
        );
        server.abort();
    }
}

/// After the curator answers `not_due` to a recorded send
/// that collected nothing, renewal says the owner is needed (never "paid")
/// and the owner notice stays on every check until a payment is seen.
#[tokio::test(flavor = "multi_thread")]
async fn an_uncollected_send_answered_not_due_keeps_the_notice_and_never_claims_paid() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    *st.collect.lock().unwrap() = serde_json::json!({"outcome": "not_due", "tier": "pro"});
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, &endpoint);
    let _ = svc.check_now_with(pro(confirmed(&svc).await), true).await;
    assert_eq!(st.collects.load(Ordering::SeqCst), 1);
    let v = renew(&svc).await;
    assert_eq!(v["status"], "needs_owner", "{v}");
    assert_eq!(v["code"], "curator_not_due", "{v}");
    let text = v.to_string();
    assert!(
        !text.contains("is paid") && !text.contains("already paid"),
        "{text}"
    );
    acting(&svc, dir.path());
    for _ in 0..2 {
        let decided = svc.renewal_check_once().await;
        assert_eq!(decided[0].1.decision, "blocked", "{decided:?}");
        let health = renewal_watch::health_view(&svc.settings().state_dir()).unwrap();
        assert_eq!(
            health["owner_notice"],
            renewal_watch::NOTICE_APPROVAL,
            "{health}"
        );
    }
    assert_eq!(
        st.collects.load(Ordering::SeqCst),
        1,
        "never retried on its own"
    );
    server.abort();
}

#[test]
fn a_not_due_answer_to_a_renewal_resolves_as_not_collected() {
    let safe = alloy::primitives::Address::repeat_byte(1);
    let mut p = progress::Progress {
        safe,
        curator: "dialectic".into(),
        endpoint: "https://issuer.example".into(),
        tier: "pro".into(),
        confirmation_unix: 1,
        started_unix: 1,
        state: "sending".into(),
        tx_hash: None,
        indexed_as_of: None,
        entitled_until: None,
        observed_unix: 0,
        paid_at: None,
        renewal_period: Some(progress::PaymentPeriod {
            last_payment_at: 0,
            next_payment_due: 120,
            paid_until: 150,
        }),
    };
    let mut body = layer_body(safe, 0, 120, 70);
    body["collect"] = serde_json::json!({"outcome": "not_due", "tier": "pro"});
    progress::observe_collection(&mut p, &body);
    assert_eq!(p.state, "not_collected");
    let (renewed, status, _) = super::renewal_tools::renewal_outcome(&serde_json::json!([
        {"collection_requested": true, "collect": {"outcome": "not_due"}}
    ]));
    assert!(!renewed);
    assert_eq!(status, "needs_owner");
}

/// One renewal per paying Safe at a time. While one holds
/// the lock, another is told so and stages, approves and sends nothing; two
/// at once send at most one payment.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_renewals_make_at_most_one_approval_and_payment() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    paid_before(&svc, &endpoint);
    {
        let _held = super::renewal_tools::renewal_lock(&svc.settings().state_dir(), safe).unwrap();
        let v = renew(&svc).await;
        assert_eq!(v["status"], "in_progress", "{v}");
        let payer = svc.subscription_payer("demo").unwrap();
        assert!(
            crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                .unwrap()
                .is_none(),
            "nothing staged while another renewal runs"
        );
    }
    let (a, b) = tokio::join!(renew(&svc), renew(&svc));
    for v in [&a, &b] {
        assert_ne!(v["status"], "renewed", "{v}");
    }
    assert!(st.collects.load(Ordering::SeqCst) <= 1);
    server.abort();
}

/// A run that stopped after an approval step reads the
/// allowance. Zero left: the stop stands as it was. Anything left (or an
/// unreadable allowance): the owner is needed, with what is left.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_after_an_approval_checks_the_allowance_is_zero() {
    let dir = tempfile::tempdir().unwrap();
    let safe = tests::offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, st, server) = stub(safe).await;
    let svc = service(dir.path(), &endpoint, Some("20.00")).await;
    let stopped = serde_json::json!({
        "renewed": false,
        "status": "collection_not_requested",
        "_approval_step": {
            "owner": safe.to_string(),
            "spender": "0x0000000000000000000000000000000000000004",
        },
    });
    let v = svc.after_approval(stopped.clone()).await;
    assert_eq!(v["status"], "collection_not_requested", "{v}");
    assert!(v.get("_approval_step").is_none(), "{v}");
    st.allowance.store(20_000, Ordering::SeqCst);
    let v = svc.after_approval(stopped.clone()).await;
    assert_eq!(v["status"], "needs_owner", "{v}");
    assert_eq!(v["code"], "allowance_standing", "{v}");
    assert_eq!(v["allowance_left"], "0.02", "{v}");
    assert_eq!(v["stopped_at"], "collection_not_requested", "{v}");
    // A completed payment is left alone.
    let mut paid = stopped;
    paid["status"] = serde_json::json!("renewed");
    assert_eq!(svc.after_approval(paid).await["status"], "renewed");
    server.abort();
}

/// A curator that did not answer is retried on the next check with no
/// notice; a real refusal stays blocked.
#[test]
fn an_issuer_that_did_not_answer_is_retried_quietly() {
    let c = renewal_watch::classify(&serde_json::json!({
        "status": "approval_unavailable", "code": "issuer_unavailable", "retry": true,
        "reason": crate::owner::subscription_checkout::ISSUER_UNAVAILABLE}));
    assert_eq!(c.0, "pending", "{c:?}");
    assert!(c.3.is_none(), "no owner notice for a transient answer");
    let c = renewal_watch::classify(&serde_json::json!({
        "status": "approval_unavailable", "code": "issuer_binding_mismatch"}));
    assert_eq!(c.0, "blocked", "{c:?}");
}

/// A standing "didn't renew automatically" notice is cleared before the next six-hourly check
/// only by a payment Orbit itself recorded as collected and settled, for the same curator and
/// the same plan the notice is about. Anything else leaves it for the next check.
#[tokio::test]
async fn only_the_matching_recorded_payment_clears_the_renewal_notice() {
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let svc = tests::offline_service(dir.path()).await;
    let state_dir = svc.settings().state_dir();
    let blocked = || -> Classified {
        (
            "blocked",
            "needs_owner".into(),
            "The pro plan's price changed since the last payment.".into(),
            Some(renewal_watch::NOTICE_TERMS.to_string()),
        )
    };
    let raise = |about: Option<(&str, &str)>, at: i64| {
        let mut state = renewal_watch::load(&state_dir);
        let sent = renewal_watch::record_about(
            &mut state,
            "demo",
            blocked(),
            about.map(|(c, t)| (c.to_string(), t.to_string())),
            at,
        );
        state.last_check_unix = Some(at);
        renewal_watch::save_for_test(&state_dir, &state);
        sent
    };
    // When the payment on record was paid; after the notice (raised at 1000) unless a case
    // sets it otherwise.
    let paid_time = std::cell::Cell::new(1_500i64);
    let payment =
        |curator: &str, tier: &str, state: &str, tx: bool, paid: bool| progress::Progress {
            safe: alloy::primitives::Address::repeat_byte(1),
            curator: curator.into(),
            endpoint: "https://feed.example".into(),
            tier: tier.into(),
            confirmation_unix: 100,
            started_unix: 110,
            state: state.into(),
            tx_hash: tx.then(|| format!("0x{}", "ab".repeat(32))),
            indexed_as_of: None,
            entitled_until: Some(10_000),
            observed_unix: 0,
            renewal_period: None,
            paid_at: paid.then_some(paid_time.get()),
        };
    let shown = || crate::owner::needs_sources::renewal_from_state(&state_dir).len();
    assert!(raise(Some(("dialectic", "pro")), 1_000).is_some());
    assert_eq!(shown(), 1);

    // Another plan, another curator, another wallet.
    svc.note_collected_payment("demo", &payment("dialectic", "basic", "active", true, true));
    svc.note_collected_payment(
        "demo",
        &payment("someone-else", "pro", "active", true, true),
    );
    svc.note_collected_payment("other", &payment("dialectic", "pro", "active", true, true));
    // Reported by the curator, but not a collection Orbit has on record as settled.
    svc.note_collected_payment(
        "demo",
        &payment("dialectic", "pro", "awaiting_index", true, false),
    );
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", false, true));
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, false));
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "unknown", true, true));
    // The matching plan's record, already paid and active before the notice was raised, or
    // at the very moment of it.
    paid_time.set(900);
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, true));
    paid_time.set(1_000);
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, true));
    paid_time.set(1_500);
    // A state change alone clears nothing.
    svc.note_payment_transition("demo", "sending", "active", "dialectic");
    assert_eq!(shown(), 1);
    assert!(renewal_watch::health_view(&state_dir).unwrap()["owner_notice"].is_string());

    // The matching recorded payment.
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, true));
    assert_eq!(shown(), 0);
    let state = renewal_watch::load(&state_dir);
    let d = &state.safes["demo"];
    assert_eq!(d.owner_notice, None);
    assert_eq!(d.decision, "renewed");
    assert!(!d.notified);
    assert!(
        renewal_watch::health_view(&state_dir)
            .unwrap()
            .get("owner_notice")
            .is_none()
    );

    // A later block is a new episode: shown and sent again, and the payment that cleared the
    // earlier one says nothing about it.
    assert!(raise(Some(("dialectic", "pro")), 2_000).is_some());
    assert_eq!(shown(), 1);
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, true));
    assert_eq!(shown(), 1);
    paid_time.set(2_500);
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, true));
    assert_eq!(shown(), 0);
    assert!(raise(Some(("dialectic", "pro")), 2_600).is_some());
    // A notice whose plan the check could not name waits for the next check.
    raise(None, 3_000);
    paid_time.set(3_500);
    svc.note_collected_payment("demo", &payment("dialectic", "pro", "active", true, true));
    assert_eq!(shown(), 1);
}
