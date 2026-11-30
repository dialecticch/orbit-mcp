//! A 24-hour quote never pays changed or unreadable terms.

use super::*;
use crate::packages::test_support::{
    VECTORS_ADDR, VECTORS_KEY, demo_manifest, sign_manifest, signed_catalog_fixture,
};
use alloy::primitives::Address;

fn payer() -> Payer {
    Payer {
        safe: "demo".into(),
        chain: "base".into(),
        chain_id: 8453,
        safe_address: Address::repeat_byte(1),
        module_address: Address::repeat_byte(2),
    }
}

/// A signed pricing catalog with the basic plan at `amount`.
fn write_catalog(path: &std::path::Path, amount: &str) {
    let mut manifest = demo_manifest(crate::onboard::corridor::BASIC_OPS, None);
    sign_manifest(&mut manifest, VECTORS_KEY);
    let mut index = serde_json::json!({
        "schema_version": "1",
        "curator": {"id": "dialectic", "pubkey": VECTORS_ADDR},
        "packages": [manifest],
        "tiers": [
            {"id":"free","rank":0},
            {"id":"basic","rank":1,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,
             "terms":[{"from_ts":0,"receiver":Address::repeat_byte(3),"amount":amount,"period_s":60,"grace_s":0}]},
            {"id":"pro","rank":2,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,
             "terms":[{"from_ts":0,"receiver":Address::repeat_byte(4),"amount":"2","period_s":60,"grace_s":0}]}
        ]
    });
    signed_catalog_fixture(&mut index, "makina-package-catalog/1/catalog");
    std::fs::write(path, serde_json::to_vec(&index).unwrap()).unwrap();
}

struct Setup {
    _dir: tempfile::TempDir,
    settings: crate::settings::Settings,
    catalog: std::path::PathBuf,
    served: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
}

impl Setup {
    /// Serve the catalog file's current bytes, or a 404 once it is gone.
    fn publish(&self) {
        *self.served.lock().unwrap() = std::fs::read(&self.catalog).ok();
    }
}

async fn setup() -> Setup {
    let dir = tempfile::Builder::new()
        .prefix("subscription-terms-")
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let catalog = dir.path().join("catalog.json");
    write_catalog(&catalog, "1");
    let mut settings = crate::tools::tests::offline_service(dir.path())
        .await
        .settings();
    let served = std::sync::Arc::new(std::sync::Mutex::new(std::fs::read(&catalog).ok()));
    let body = served.clone();
    let app = axum::Router::new().route(
        "/v1/catalog",
        axum::routing::get(move || {
            let body = body.clone();
            async move {
                match body.lock().unwrap().clone() {
                    Some(b) => (axum::http::StatusCode::OK, b),
                    None => (axum::http::StatusCode::NOT_FOUND, Vec::new()),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    settings.packages.catalog_url = Some(format!("{origin}/v1/catalog"));
    settings
        .packages
        .trusted_curators
        .insert("dialectic".into(), VECTORS_ADDR.parse().unwrap());
    Setup {
        _dir: dir,
        settings,
        catalog,
        served,
    }
}

/// Stage and confirm a quote read from the current catalog, as the owner did.
async fn confirmed(s: &Setup) -> Reference {
    let now = chrono::Utc::now().timestamp();
    let q = current_quote(&s.settings, &payer(), "basic", now)
        .await
        .unwrap();
    let state = s.settings.state_dir();
    let q = consent::stage_locked(&state, q, now).unwrap().quote;
    consent::confirm_locked(&state, &q.reference(), &q, now).unwrap();
    q.reference()
}

#[tokio::test]
async fn unchanged_terms_within_24_hours_are_allowed() {
    let s = setup().await;
    let r = confirmed(&s).await;
    assert_eq!(
        still_current(&s.settings, &r, chrono::Utc::now().timestamp()).await,
        Ok(())
    );
}

#[tokio::test]
async fn terms_changed_since_confirmation_refuse_the_send() {
    let s = setup().await;
    let r = confirmed(&s).await;
    write_catalog(&s.catalog, "5");
    s.publish();
    s.publish();
    assert_eq!(
        still_current(&s.settings, &r, chrono::Utc::now().timestamp()).await,
        Err(QUOTE_CHANGED.to_string())
    );
}

#[tokio::test]
async fn a_catalog_that_cannot_be_read_or_verified_refuses_the_send() {
    let s = setup().await;
    let r = confirmed(&s).await;
    std::fs::remove_file(&s.catalog).unwrap();
    s.publish();
    s.publish();
    assert_eq!(
        still_current(&s.settings, &r, chrono::Utc::now().timestamp()).await,
        Err(TERMS_UNCHECKED.to_string())
    );
    // Tampered (signature no longer recovers to the pinned key): refused too.
    write_catalog(&s.catalog, "1");
    let mut raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&s.catalog).unwrap()).unwrap();
    raw["tiers"][1]["terms"][0]["amount"] = "1".into();
    raw["tiers"][1]["terms"][0]["period_s"] = 61.into();
    std::fs::write(&s.catalog, serde_json::to_vec(&raw).unwrap()).unwrap();
    s.publish();
    s.publish();
    assert_eq!(
        still_current(&s.settings, &r, chrono::Utc::now().timestamp()).await,
        Err(TERMS_UNCHECKED.to_string())
    );
}

#[tokio::test]
async fn a_reference_without_its_confirmed_review_is_refused() {
    let s = setup().await;
    let mut r = confirmed(&s).await;
    r.quote_digest = "f".repeat(64);
    assert_eq!(
        still_current(&s.settings, &r, chrono::Utc::now().timestamp()).await,
        Err(QUOTE_CHANGED.to_string())
    );
}

#[test]
fn judge_is_the_rule() {
    let now = 1_000;
    let q = consent::test_quote(payer(), Address::repeat_byte(3), "2000", now);
    assert_eq!(judge(&q, Ok(q.clone())), Ok(()));
    let mut changed = q.clone();
    changed.terms.amount_raw = "3000".into();
    assert_eq!(judge(&q, Ok(changed)), Err(QUOTE_CHANGED.to_string()));
    assert_eq!(
        judge(&q, Err("offline".into())),
        Err(TERMS_UNCHECKED.to_string())
    );
}

/// The seams: the agent-executed send and the owner's approval execution both
/// re-check before anything is signed. A source guard, so a refactor that
/// drops the call fails here.
#[test]
fn both_send_seams_call_the_re_check() {
    let execute = include_str!("../writes/execute.rs");
    let at = execute
        .find("let subscription_payment = subscription_consent_for(")
        .expect("execute reads consent");
    let check = execute
        .find("subscription_terms::still_current(")
        .expect("execute re-checks terms");
    let sign = execute
        .find("acquire_send_locks(send_lock")
        .expect("execute signs under the send lock");
    assert!(
        at < check && check < sign,
        "the re-check sits after consent and before signing"
    );
    assert!(
        include_str!("../tools/subscription_checkout_tools.rs")
            .contains("subscription_terms::still_current(")
    );
}
