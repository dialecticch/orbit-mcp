//! Tool-boundary tests: one headline including Hyperliquid, stale snapshots
//! read again, and one billing status line. The pure rules have their own unit
//! tests beside them; these drive the real `Service` against loopback stubs.
use super::*;
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};

fn text(r: &CallToolResult) -> Value {
    let t = &r.content[0].as_text().expect("text content").text;
    serde_json::from_str(t).expect("json answer")
}

fn guardrails() -> String {
    serde_json::to_string(&crate::portfolio::Guardrails {
        operating_mode: "OPEN".into(),
        paused: false,
        suspended: false,
        max_swap_loss_bps: 30,
        max_pos_increase_loss_bps: 50,
        max_pos_decrease_loss_bps: 50,
        instr_cooldown_s: Some(0),
        root: "0xabc".into(),
        root_matches_local_rootfile: crate::portfolio::RootMatch::Known(true),
    })
    .unwrap()
}

/// A saved reading for `demo`, `age_s` old, on the USD reference basis.
fn snapshot(svc: &Service, age_s: i64, nav: &str) {
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 100,
            ts_unix: chrono::Utc::now().timestamp() - age_s,
            nav: nav.into(),
            nav_currency: crate::portfolio::ORACLE_REFERENCE_CURRENCY.into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: guardrails(),
            warnings_json: "[]".into(),
            nav_decimals: Some(18),
        })
        .unwrap();
}

async fn portfolio(svc: &Service, machine: &str) -> Value {
    text(
        &svc.get_portfolio(Parameters(GetPortfolioArgs {
            machine: Some(machine.into()),
            fresh: false,
            tokens: None,
            saved_only: false,
            detail: None,
        }))
        .await
        .expect("portfolio answer"),
    )
}

// ---------------------------------------------------------------- headline --

/// A one-Safe config gives the same headline from the single and the fleet
/// answer.
#[tokio::test]
async fn single_and_fleet_headlines_agree_and_nav_scope_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    snapshot(&svc, 10, "42.00");
    let single = portfolio(&svc, "demo").await;
    let fleet = portfolio(&svc, "*").await;
    assert_eq!(single["nav"]["amount"], fleet["global"]["nav"]["amount"]);
    assert_eq!(single["nav"], fleet["safes"][0]["nav"]);
    assert_eq!(single["nav"]["amount"], "42.00");
    assert_eq!(single["nav"]["evm_amount"], "42.00");
    assert_eq!(single["nav"]["core_included"], false);
    assert!(single.get("nav_scope").is_none(), "{single}");
    assert!(single.get("value_note").is_none(), "{single}");
}

/// An Info stub for one Safe without subaccounts. `busy` answers 429 to every
/// account query, the way a rate-limited Hyperliquid does.
async fn info(busy: bool) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let handler = move |axum::Json(request): axum::Json<Value>| async move {
        let kind = request["type"].as_str().unwrap_or_default().to_owned();
        if busy && request.get("user").is_some() {
            return (
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({"error": "rate limited"})),
            );
        }
        let value = match kind.as_str() {
            "spotMetaAndAssetCtxs" => json!([{"tokens": [], "universe": []}, []]),
            "metaAndAssetCtxs" => json!([{"universe": []}, []]),
            "userAbstraction" => json!("default"),
            "spotClearinghouseState" => json!({"balances": []}),
            "clearinghouseState" => json!({
                "time": crate::reads::hypercore::now(),
                "marginSummary": {"accountValue": "1.25", "totalNtlPos": "0"},
                "withdrawable": "1.25",
                "assetPositions": []
            }),
            "subAccounts" => Value::Null,
            _ => json!([]),
        };
        (axum::http::StatusCode::OK, axum::Json(value))
    };
    let app = axum::Router::new().route("/", axum::routing::post(handler));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (endpoint, server)
}

async fn hyper_service(dir: &std::path::Path) -> Service {
    crate::tools::tests::offline_service_with(dir, |s| {
        let cfg = s.machines.get_mut("demo").unwrap();
        cfg.chain = "hyperevm".into();
        cfg.safe = alloy::primitives::Address::repeat_byte(0x22);
        s.rpc_urls.clear();
        s.rpc_urls.insert(
            "hyperevm".into(),
            crate::settings::Endpoints::from("http://127.0.0.1:1"),
        );
    })
    .await
}

/// The single-Safe headline counts Hyperliquid perp equity, keeps the EVM
/// figure beside it, and agrees with the fleet answer. The document policy
/// reads still carries the EVM figure.
#[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
#[tokio::test]
async fn a_hyperevm_headline_counts_perp_equity_and_policy_keeps_the_evm_figure() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, server) = info(false).await;
    let _env = crate::reads::hypercore::INFO_URL_ENV
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &endpoint) };
    let svc = hyper_service(dir.path()).await;
    snapshot(&svc, 10, "10.00");
    let single = portfolio(&svc, "demo").await;
    let fleet = portfolio(&svc, "*").await;
    let doc = svc.portfolio_for("demo", false).await.unwrap();
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    server.abort();

    assert_eq!(single["nav"]["evm_amount"], "10.00", "{single}");
    assert_eq!(single["nav"]["amount"], "11.25", "{single}");
    assert_eq!(single["nav"]["core_included"], true);
    assert_eq!(single["nav"]["amount"], single["sleeves"]["total_usd"]);
    assert_eq!(single["nav"]["amount"], fleet["global"]["nav"]["amount"]);
    // The fleet's entry for this Safe says the same as its
    // single-Safe answer, with the EVM figure beside it.
    let entry = &fleet["safes"][0]["nav"];
    assert_eq!(entry["amount"], single["nav"]["amount"], "{entry}");
    assert_eq!(entry["evm_amount"], "10.00");
    assert_eq!(entry["core_included"], true);
    // The roll-up's per-Safe row agrees with safes[] and the headline;
    // the EVM-only figure stays beside it.
    let row = &fleet["global"]["nav"]["per_safe"][0];
    assert_eq!(row["nav"], single["nav"]["amount"], "{row}");
    assert_eq!(row["nav"], fleet["global"]["nav"]["amount"], "{row}");
    assert_eq!(row["evm_nav"], "10.00", "{row}");
    assert!(single.get("nav_scope").is_none());
    // Display only: the struct policy divides by is the EVM figure.
    assert_eq!(doc.nav.amount, "10.00");
}

/// A rate-limited Hyperliquid never reads as included, and
/// the figure carries a plain note.
#[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
#[tokio::test]
async fn a_rate_limited_hyperliquid_is_left_out_with_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, server) = info(true).await;
    let _env = crate::reads::hypercore::INFO_URL_ENV
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &endpoint) };
    let svc = hyper_service(dir.path()).await;
    snapshot(&svc, 10, "10.00");
    let single = portfolio(&svc, "demo").await;
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    server.abort();

    assert_eq!(single["nav"]["core_included"], false, "{single}");
    assert_eq!(single["nav"]["partial"], true);
    assert_eq!(single["nav"]["amount"], "10.00");
    let note = single["value_note"]
        .as_str()
        .expect("a note beside the figure");
    assert!(note.contains("Hyperliquid"), "{note}");
}

// ---------------------------------------------------------------- stale snapshots --

/// An RPC endpoint that counts every connection and answers none of them, so
/// a live read is attempted (and counted) and then fails.
async fn counting_rpc() -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    let server = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(socket);
        }
    });
    (url, hits, server)
}

async fn counted_service(dir: &std::path::Path, url: &str) -> Service {
    let url = url.to_owned();
    crate::tools::tests::offline_service_with(dir, move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
    })
    .await
}

fn hits(h: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> usize {
    h.load(std::sync::atomic::Ordering::SeqCst)
}

/// Past the refresh window the one freshness sentence is "last updated … ago";
/// the failed re-read adds why, without repeating it.
const SAVED: &str = "Your balances were last updated ";
const UNREACHED: &str = "We couldn't reach the network just now. Refresh to try again.";

/// Past three poll intervals (180 s by default) the default read goes to the
/// chain instead of serving the old reading. Here the chain does not answer,
/// so the saved reading is served WITH the saved-balances warning, in the
/// single and the fleet answer alike (one Safe's failed re-read never blanks
/// the answer).
#[tokio::test]
async fn a_stale_snapshot_is_read_again_and_falls_back_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (url, count, server) = counting_rpc().await;
    let svc = counted_service(dir.path(), &url).await;
    snapshot(&svc, 400, "42.00");
    let single = portfolio(&svc, "demo").await;
    assert!(hits(&count) > 0, "a stale reading must be read again");
    assert_eq!(single["nav"]["amount"], "42.00");
    let warned = |doc: &Value| {
        doc["warnings"].as_array().is_some_and(|w| {
            w.iter()
                .any(|w| w.as_str().is_some_and(|w| w.starts_with(SAVED)))
                && w.iter().any(|w| w.as_str() == Some(UNREACHED))
                && !w.iter().any(|w| {
                    w.as_str()
                        .is_some_and(|w| w.starts_with("Showing your last saved balances"))
                })
        })
    };
    assert!(warned(&single), "{single}");
    let fleet = portfolio(&svc, "*").await;
    let safe = &fleet["safes"][0];
    assert!(safe.get("error").is_none(), "{safe}");
    assert!(warned(safe), "{safe}");
    server.abort();
}

/// Inside the window the saved reading is served: no chain call. An ordinary
/// ask reads again past the usage mode's cadence (`portfolio::on_demand_window_s`,
/// 60 s at the default medium mode), so "recent" is inside that.
#[tokio::test]
async fn a_recent_snapshot_is_served_without_a_chain_read() {
    let dir = tempfile::tempdir().unwrap();
    let (url, count, server) = counting_rpc().await;
    let svc = counted_service(dir.path(), &url).await;
    snapshot(&svc, 10, "42.00");
    let single = portfolio(&svc, "demo").await;
    assert_eq!(hits(&count), 0);
    assert_eq!(single["nav"]["amount"], "42.00");
    server.abort();
}

/// The onboarding status only needs the saved reading, so an
/// old one makes no chain call there.
#[tokio::test]
async fn a_cached_status_read_never_goes_to_the_chain() {
    let dir = tempfile::tempdir().unwrap();
    let (url, count, server) = counting_rpc().await;
    let svc = counted_service(dir.path(), &url).await;
    snapshot(&svc, 400, "42.00");
    let doc = svc
        .portfolio_read("demo", crate::portfolio::Freshness::Cached, &[])
        .await
        .unwrap();
    assert_eq!(hits(&count), 0);
    assert_eq!(doc.nav.amount, "42.00");
    server.abort();
}

/// The onboarding "funded" fact from a saved reading past the
/// refresh window is marked unknown with the same stale marker, not claimed.
#[tokio::test]
async fn funded_from_an_old_saved_reading_is_not_claimed() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    snapshot(&svc, 10, "42.00");
    let recent = svc.onboarding_facts("demo").await.funded;
    assert_eq!(recent, crate::truth::Tri::Known(true));

    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    snapshot(&svc, 400, "42.00");
    let old = svc.onboarding_facts("demo").await.funded;
    let why = old.why().expect("unknown, not claimed");
    assert!(why.starts_with("This is a saved reading from "), "{why}");
}

// ---------------------------------------------------------------- billing --

mod billing {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

    async fn status(svc: &Service) -> Value {
        text(
            &svc.get_billing_status(Parameters(BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(false),
            }))
            .await
            .expect("billing answer"),
        )
    }

    /// On a fresh install the default Safe is `init`'s zero
    /// placeholder. Billing shows no address for it and says plainly that no
    /// Safe is set up yet; a real Safe keeps its address and no such note.
    #[tokio::test]
    async fn the_init_placeholder_shows_no_safe_address() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.machines.get_mut("demo").unwrap().safe = alloy::primitives::Address::ZERO;
        })
        .await;
        let v = status(&svc).await;
        assert!(v["safe_address"].is_null(), "{v}");
        assert_eq!(v["safe_note"], crate::onboard::context::NO_SAFE_YET, "{v}");
        assert!(
            !v.to_string()
                .contains(&format!("{:?}", alloy::primitives::Address::ZERO)),
            "{v}"
        );

        let dir = tempfile::tempdir().unwrap();
        let real = status(&crate::tools::tests::offline_service(dir.path()).await).await;
        assert_eq!(
            real["safe_address"], "0x0000000000000000000000000000000000000001",
            "{real}"
        );
        assert!(real.get("safe_note").is_none(), "{real}");
    }

    /// A curator that answers one billing read with `body`.
    async fn curator_once(body: String) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let _ = sock.read(&mut buf).await.unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        port
    }

    fn install_feed_package(svc: &Service, endpoint: &str) {
        let mut v = demo_manifest("dialectic/usd-yield", Some(endpoint));
        let chain = v["chains"]["8453"].take();
        v["chains"] = json!({ "1": chain });
        v["metadata"]["chains"] = json!([1]);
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
                    api_key: Some("dlk_lane_b_fixture".into()),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
    }

    fn stamp(t: i64) -> String {
        chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339()
    }

    /// Grace without consent gives one top-level line saying the plan ended
    /// and to renew; the renewal block agrees; and an unreadable paying-Safe
    /// balance is never a "will not go through" warning.
    #[tokio::test]
    async fn grace_gets_one_status_line_and_no_false_funds_warning() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let now = chrono::Utc::now().timestamp();
        let grace = json!({"safe": safe, "indexed_as_of": stamp(now - 60), "layers": [{
            "tier": "pro", "rank": 2, "state": "grace", "entitled": true,
            "last_payment_at": stamp(now - 240), "next_payment_due": stamp(now - 120),
            "paid_until": stamp(now + 600)}]});
        let port = curator_once(grace.to_string()).await;
        install_feed_package(&svc, &format!("http://127.0.0.1:{port}"));
        let v = status(&svc).await;
        let line = v["status_line"].as_str().expect("a top-level status line");
        assert!(line.starts_with("Your next payment was due on "), "{line}");
        assert!(line.ends_with("Renew to keep your plan."), "{line}");
        // The end of the period paid for is the only date said.
        assert!(!line.contains("stays on"), "{line}");
        let entry = &v["curators"][0];
        assert_eq!(entry["status_line"], line);
        assert_ne!(entry["renewal"]["next"], "No action needed yet.");
        assert_eq!(entry["renewal_funds"]["status"], "unchecked", "{entry}");
        assert!(!line.contains("will not go through"), "{line}");
    }

    /// A curator Orbit has no key for gets a line that says so,
    /// not "couldn't check right now".
    #[tokio::test]
    async fn a_missing_key_is_named_in_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut v = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:9"));
        let chain = v["chains"]["8453"].take();
        v["chains"] = json!({ "1": chain });
        v["metadata"]["chains"] = json!([1]);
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
                    api_key: None,
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let v = status(&svc).await;
        assert_eq!(v["curators"][0]["read"], "no_key", "{v}");
        let line = v["status_line"].as_str().unwrap();
        assert!(line.starts_with("No key for this curator"), "{line}");
        assert_eq!(v["curators"][0]["status_line"], line);
    }

    /// Without any curator to ask there is still one plain line.
    #[tokio::test]
    async fn no_curator_still_gets_a_plain_line() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let v = status(&svc).await;
        assert_eq!(v["status_line"], "No paid plan applies to this Safe.");
    }

    /// The payer is the Safe on Base (subscriptions are paid
    /// in Base USDC). A HyperEVM Safe is paid for by the same Safe address
    /// configured on Base; with none, nothing is read.
    #[test]
    fn the_payer_is_the_same_safe_on_base() {
        let mut machines = std::collections::BTreeMap::new();
        let cfg = |chain: &str, safe: u8| {
            let mut c =
                crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                    .clone();
            c.chain = chain.into();
            c.safe = alloy::primitives::Address::repeat_byte(safe);
            c
        };
        machines.insert("hyper".to_string(), cfg("hyperevm", 7));
        assert_eq!(base_payer(&machines, "hyper"), None);
        machines.insert("other".to_string(), cfg("base", 8));
        assert_eq!(base_payer(&machines, "hyper"), None);
        machines.insert("payer".to_string(), cfg("base", 7));
        assert_eq!(
            base_payer(&machines, "hyper"),
            Some(alloy::primitives::Address::repeat_byte(7))
        );
        assert_eq!(
            base_payer(&machines, "other"),
            Some(alloy::primitives::Address::repeat_byte(8))
        );
    }
}

// --------------------------------------------------- renewal --

#[cfg(feature = "write")]
mod renewal {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn only_a_pulled_payment_is_a_renewal() {
        use crate::tools::renewal_tools::renewal_outcome;
        let c = |outcome: &str| json!([{"collection_requested": true, "collect": {"outcome": outcome}}]);
        assert!(renewal_outcome(&c("pulled")).0);
        assert_eq!(renewal_outcome(&c("pulled")).1, "renewed");
        for o in ["pending", "in_flight", "cooldown"] {
            assert!(!renewal_outcome(&c(o)).0, "{o}");
            assert_eq!(renewal_outcome(&c(o)).1, "payment_pending", "{o}");
        }
        for o in ["balance_insufficient", "approval_missing", "disabled"] {
            assert_eq!(renewal_outcome(&c(o)).1, "not_collected", "{o}");
            assert!(!renewal_outcome(&c(o)).0, "{o}");
        }
        // The curator's own `not_due` is named, and is not a renewal (never "paid").
        assert_eq!(renewal_outcome(&c("not_due")).1, "needs_owner");
        assert!(!renewal_outcome(&c("not_due")).0);
        // No outcome at all is "not confirmed yet", not a refusal.
        let none = renewal_outcome(&json!([{"collection_requested": true}]));
        assert_eq!(none.1, "payment_unconfirmed");
        assert!(!none.0 && none.2.contains("not confirmed this payment yet"));
        // A pulled outcome on a curator this call did not ask is not ours.
        assert!(
            !renewal_outcome(
                &json!([{"collection_requested": false, "collect": {"outcome": "pulled"}}])
            )
            .0
        );
    }

    fn signed_pricing() -> Value {
        let mut v = json!({"schema_version":"1","curator":{"id":"dialectic","pubkey":crate::packages::test_support::VECTORS_ADDR},"tiers":[
            {"id":"free","rank":0},
            {"id":"basic","rank":1,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000003","amount":"0.002","period_s":120,"grace_s":30}]},
            {"id":"pro","rank":2,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000004","amount":"0.02","period_s":120,"grace_s":30}]}
        ]});
        crate::packages::test_support::signed_catalog_fixture(
            &mut v,
            "makina-package-catalog/1/catalog",
        );
        v
    }

    fn sig(name: &str) -> String {
        format!(
            "0x{}",
            alloy::hex::encode(&alloy::primitives::keccak256(name)[..4])
        )
    }

    /// A curator reporting the pro period due, its signed catalog, and a
    /// Base RPC whose `balanceOf` answers `balance_raw`. Counts collections
    /// and every transaction-shaped RPC call.
    async fn stub(
        safe: alloy::primitives::Address,
        balance_raw: u64,
    ) -> (
        String,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let pricing = signed_pricing();
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let due = json!({"safe": safe, "indexed_as_of": stamp(now), "layers": [{
            "tier": "pro", "rank": 2, "state": "current", "entitled": true,
            "last_payment_at": stamp(now - 200), "next_payment_due": stamp(now - 10),
            "paid_until": stamp(now + 600)}]});
        let collects = Arc::new(AtomicUsize::new(0));
        let sends = Arc::new(AtomicUsize::new(0));
        let (c2, s2) = (collects.clone(), sends.clone());
        let app = axum::Router::new()
            .route(
                "/v1/catalog",
                axum::routing::get(move || {
                    let pricing = pricing.clone();
                    async move { axum::Json(pricing) }
                }),
            )
            .route(
                "/",
                axum::routing::post(move |axum::Json(rpc): axum::Json<Value>| {
                    let sends = s2.clone();
                    async move {
                        let method = rpc["method"].as_str().unwrap_or_default().to_owned();
                        if method.starts_with("eth_send") {
                            sends.fetch_add(1, Ordering::SeqCst);
                        }
                        let result: Value = match method.as_str() {
                            "eth_chainId" => json!("0x2105"),
                            "eth_blockNumber" => json!("0x10"),
                            "eth_getCode" => json!("0x60006000"),
                            "eth_call" => {
                                let data = rpc["params"][0]["input"]
                                    .as_str()
                                    .or_else(|| rpc["params"][0]["data"].as_str())
                                    .unwrap_or("0x00000000");
                                let selector = &data[..10.min(data.len())];
                                let value: u64 = if selector == sig("decimals()") {
                                    6
                                } else if selector == sig("balanceOf(address)") {
                                    balance_raw
                                } else if selector == sig("isModuleEnabled(address)")
                                    || selector == sig("isOperator(address)")
                                {
                                    1
                                } else {
                                    0
                                };
                                json!(format!("0x{value:064x}"))
                            }
                            _ => json!("0x0"),
                        };
                        axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
                    }
                }),
            )
            .fallback(move |uri: axum::http::Uri| {
                let body = due.clone();
                let counter = c2.clone();
                async move {
                    if uri.path().ends_with("check_now") {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    axum::Json(body)
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (endpoint, collects, sends, server)
    }

    /// A Service built (pipeline included) with `demo` on Base paying
    /// `endpoint`, a signed pro renewal consent and a feed package.
    async fn service(dir: &std::path::Path, endpoint: &str) -> Service {
        let url = endpoint.to_owned();
        let svc = crate::tools::tests::offline_service_with(dir, move |settings| {
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings
                .rpc_urls
                .insert("base".into(), serde_json::from_value(json!(url)).unwrap());
            settings.packages.catalog_url = Some(format!("{url}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        })
        .await;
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
                    api_key: Some("dlk_lane_b_fixture".into()),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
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
        active.global.auto_renew = Some(crate::policy::global::AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "20.00".into(),
        });
        svc.pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        svc
    }

    /// The paying Safe holds less than the signed price, so the
    /// renewal refuses in plain words before any approval is sent or any
    /// collection asked, and the consent it staged is withdrawn.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_short_balance_refuses_before_spending_anything() {
        // No symlink in the state path (the approval store refuses one).
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = crate::tools::tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        // 0.01 USDC against the 0.02 pro price.
        let (endpoint, collects, sends, server) = stub(safe, 10_000).await;
        let svc = service(dir.path(), &endpoint).await;
        let now = chrono::Utc::now().timestamp();
        // The owner's earlier payment, one window back (period 120 s).
        crate::onboard::paid_progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 200,
            120,
            "20000",
        )
        .unwrap();
        let r = svc
            .renew_subscription(Parameters(
                crate::tools::renewal_tools::RenewSubscriptionArgs { machine: None },
            ))
            .await
            .expect("answers");
        let v = text(&r);
        assert_eq!(v["renewed"], false, "{v}");
        assert_eq!(v["status"], "funds_short", "{v}");
        let reason = v["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("Renewing now needs 0.02 USDC"),
            "{reason}"
        );
        assert!(reason.contains("has 0.01 USDC"), "{reason}");
        assert_eq!(collects.load(Ordering::SeqCst), 0, "no collection");
        assert_eq!(sends.load(Ordering::SeqCst), 0, "no transaction sent");
        let payer = svc.subscription_payer("demo").unwrap();
        assert!(
            crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                .unwrap()
                .is_none_or(|r| r.confirmed_at.is_none()),
            "the staged consent was withdrawn: {v}"
        );
        server.abort();
    }

    /// With enough funds the renewal goes on to the approval step as
    /// usual (here it stops there, because this stub serves no package
    /// catalog): the funds check only ever narrows.
    #[tokio::test(flavor = "multi_thread")]
    async fn enough_funds_go_on_to_the_approval_step() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = crate::tools::tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, collects, _sends, server) = stub(safe, 20_000).await;
        let svc = service(dir.path(), &endpoint).await;
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 200,
            120,
            "20000",
        )
        .unwrap();
        let v = text(
            &svc.renew_subscription(Parameters(
                crate::tools::renewal_tools::RenewSubscriptionArgs { machine: None },
            ))
            .await
            .unwrap(),
        );
        assert_eq!(v["renewed"], false, "{v}");
        assert_eq!(v["status"], "approval_unavailable", "{v}");
        assert_eq!(collects.load(Ordering::SeqCst), 0);
        // The consent this call confirmed is withdrawn when the
        // preparation fails.
        let payer = svc.subscription_payer("demo").unwrap();
        assert!(
            crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                .unwrap()
                .is_none_or(|r| r.confirmed_at.is_none()),
            "the confirmed consent was withdrawn: {v}"
        );
        server.abort();
    }

    /// The end-to-end funds warning on the person-facing billing
    /// read: signed catalog price, Base `balanceOf`, one line.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_billing_line_warns_when_the_paying_safe_is_short() {
        // No symlink in the state path (the approval store refuses one).
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = crate::tools::tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, _collects, sends, server) = stub(safe, 10_000).await;
        let svc = service(dir.path(), &endpoint).await;
        let v = text(
            &svc.get_billing_status(Parameters(BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(false),
            }))
            .await
            .unwrap(),
        );
        let entry = &v["curators"][0];
        assert_eq!(entry["renewal_funds"]["status"], "short", "{entry}");
        assert_eq!(entry["renewal_funds"]["amount"], "0.02");
        assert_eq!(entry["renewal_funds"]["balance"], "0.01");
        let line = v["status_line"].as_str().unwrap();
        assert!(line.contains("needs 0.02 USDC"), "{line}");
        // No payment on record yet, so the line never says it
        // renews by itself; it says the owner approves, and to add funds.
        assert!(!line.contains("renews automatically"), "{line}");
        assert!(line.contains("This renewal needs your approval."), "{line}");
        assert!(line.ends_with("Add funds to renew."), "{line}");
        // The renewal block agrees with the line: add funds first, and
        // (no payment record yet) the owner approves the first renewal.
        let next = entry["renewal"]["next"].as_str().unwrap();
        assert!(next.contains("free that much USDC from your positions within your limits, or ask the owner to add funds"), "{next}");
        assert!(next.contains("first automatic renewal"), "{next}");
        assert!(!next.contains("call renew_subscription"), "{next}");
        assert_eq!(sends.load(Ordering::SeqCst), 0);
        server.abort();
    }

    async fn billing(svc: &Service) -> Value {
        text(
            &svc.get_billing_status(Parameters(BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(false),
            }))
            .await
            .unwrap(),
        )
    }

    /// A due renewal under the signed consent, enough funds, and
    /// no payment record yet. `renewal.next` names the owner step instead of
    /// sending the agent to renew_subscription, which would only answer
    /// needs_owner. With a record, it names renew_subscription again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_renewal_names_the_owner_step_not_a_call_that_asks_them() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = crate::tools::tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, collects, _sends, server) = stub(safe, 20_000).await;
        let svc = service(dir.path(), &endpoint).await;
        let v = billing(&svc).await;
        let next = v["curators"][0]["renewal"]["next"].as_str().unwrap();
        assert!(
            next.contains("ask the owner whether to renew now"),
            "{next}"
        );
        assert!(
            next.contains(crate::onboard::auto_renew::OWNER_ROUTE),
            "{next}"
        );
        assert!(!next.contains("call renew_subscription"), "{next}");
        let line = v["status_line"].as_str().unwrap();
        assert!(
            line.ends_with("This renewal needs your approval."),
            "{line}"
        );
        // ...and the call it no longer names would indeed ask the owner.
        let r = text(
            &svc.renew_subscription(Parameters(
                crate::tools::renewal_tools::RenewSubscriptionArgs { machine: None },
            ))
            .await
            .unwrap(),
        );
        assert_eq!(r["status"], "needs_owner", "{r}");
        assert!(r.get("funds").is_none(), "enough funds: {r}");
        assert_eq!(collects.load(Ordering::SeqCst), 0);
        // Once a payment is on record, the routine renews by itself.
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 200,
            120,
            "20000",
        )
        .unwrap();
        let v = billing(&svc).await;
        let next = v["curators"][0]["renewal"]["next"].as_str().unwrap();
        assert!(next.contains("call renew_subscription"), "{next}");
        let line = v["status_line"].as_str().unwrap();
        assert!(line.contains("it renews automatically"), "{line}");
        server.abort();
    }

    /// Short AND first renewal: one needs_owner answer that names both.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_short_first_renewal_asks_the_owner_for_both_at_once() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = crate::tools::tests::offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let (endpoint, collects, sends, server) = stub(safe, 10_000).await;
        let svc = service(dir.path(), &endpoint).await;
        let r = text(
            &svc.renew_subscription(Parameters(
                crate::tools::renewal_tools::RenewSubscriptionArgs { machine: None },
            ))
            .await
            .unwrap(),
        );
        assert_eq!(r["status"], "needs_owner", "{r}");
        assert_eq!(r["funds"]["status"], "short", "{r}");
        assert!(r["next"].as_str().unwrap().contains("add funds"), "{r}");
        assert_eq!(collects.load(Ordering::SeqCst), 0);
        assert_eq!(sends.load(Ordering::SeqCst), 0);
        server.abort();
    }
}

/// Eight Safes under one daily limit, 500 charges in the day, the limit passed: every Safe of one
/// answer says the same and when room comes back. Prints how long the whole answer takes; the bound
/// only catches a reading per charge.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_busy_day_doesnt_slow_the_whole_answer() {
    let dir = tempfile::tempdir().unwrap();
    // Every value read is zero: accounts in the reference currency, with 18 decimals.
    let reply = |req: &Value| {
        let result = match req["method"].as_str().unwrap() {
            "eth_chainId" => json!("0x1"),
            "eth_call" => json!(format!("0x{}", "0".repeat(64))),
            _ => json!("0x0"),
        };
        json!({"jsonrpc": "2.0", "id": req["id"], "result": result})
    };
    let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
        let answer = match body.as_array() {
            Some(many) => Value::Array(many.iter().map(reply).collect()),
            None => reply(&body),
        };
        async move { axum::Json(answer) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut names = vec!["demo".to_owned()];
    names.extend((1..8).map(|i| format!("m{i}")));
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        for (i, name) in names.iter().enumerate().skip(1) {
            let mut more = s.machines["demo"].clone();
            more.safe = alloy::primitives::Address::repeat_byte(0x20 + i as u8);
            more.default_context = false;
            s.machines.insert(name.clone(), more);
        }
    })
    .await;
    let limits = format!(
        r#"
[mandate]
schema = "g1"
version = 1
safes = {names:?}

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
    );
    let limits = crate::policy::global::parse_global(&limits).unwrap();
    let ctx = svc.pipeline();
    ctx.mandates.activate_global(&limits).unwrap();
    let now = chrono::Utc::now().timestamp();
    let first = now - 80_000;
    {
        let store = ctx.indexer.lock().unwrap();
        for name in &names {
            store
                .insert_snapshot(&crate::indexer::SnapshotRow {
                    machine: name.clone(),
                    block: 100,
                    ts_unix: now - 10,
                    nav: "1000.00".into(),
                    nav_currency: crate::portfolio::ORACLE_REFERENCE_CURRENCY.into(),
                    positions_json: "[]".into(),
                    balances_json: "[]".into(),
                    guardrails_json: guardrails(),
                    warnings_json: "[]".into(),
                    nav_decimals: Some(18),
                })
                .unwrap();
        }
        for i in 0..500i64 {
            store
                .record_spend(&crate::indexer::SpendRow {
                    machine: names[i as usize % 8].clone(),
                    ts_unix: first + i * 100,
                    kind: "increase".into(),
                    notional_raw: format!("10{}", "0".repeat(18)),
                    ref_id: format!("c{i}"),
                    recipient: None,
                })
                .unwrap();
        }
    }
    let started = std::time::Instant::now();
    let answer = portfolio(&svc, "*").await;
    let took = started.elapsed();
    let safes = answer["safes"].as_array().unwrap();
    assert_eq!(safes.len(), 8, "{answer}");
    for safe in safes {
        let policy = &safe["policy"];
        assert_eq!(policy["remaining_daily_budget"], "0.00", "{policy}");
        // 500 fit, so the 451st charge has to leave first.
        let at = first + 450 * 100 + 86_401;
        assert_eq!(policy["derived"]["budget_reset_unix"], at, "{policy}");
    }
    println!("a whole answer for eight Safes, 500 charges, limit passed: {took:?}");
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
    server.abort();
}

/// Home's read is the saved readings only. A stale
/// reading is served with its age and the chain is never asked; a Safe with
/// nothing saved yet says so instead of being read.
#[tokio::test]
async fn homes_portfolio_never_reads_the_chain() {
    let dir = tempfile::tempdir().unwrap();
    let (url, count, server) = counting_rpc().await;
    let svc = counted_service(dir.path(), &url).await;
    let home = || async {
        text(
            &svc.get_portfolio(Parameters(GetPortfolioArgs {
                machine: Some("*".into()),
                fresh: false,
                tokens: None,
                saved_only: true,
                detail: None,
            }))
            .await
            .expect("portfolio answer"),
        )
    };
    let empty = home().await;
    assert!(empty["safes"][0].get("error").is_some(), "{empty}");
    snapshot(&svc, 400, "42.00");
    let stale = home().await;
    assert_eq!(stale["safes"][0]["nav"]["amount"], "42.00", "{stale}");
    let saved = stale["safes"][0]["warnings"].as_array().is_some_and(|w| {
        w.iter()
            .any(|w| w.as_str().is_some_and(|w| w.starts_with(SAVED)))
    });
    assert!(saved, "the reading's age is said: {stale}");
    assert_eq!(hits(&count), 0, "Home never reads the chain");
    // The input can't ask for it: the field isn't part of the tool's schema.
    let schema = serde_json::to_value(schemars::schema_for!(GetPortfolioArgs)).unwrap();
    assert!(!schema.to_string().contains("saved_only"), "{schema}");
    server.abort();
}

// ------------------------------------------- zero placeholder --

/// The demo Service with its Safe set to `init`'s zero placeholder.
async fn placeholder_service(dir: &std::path::Path) -> Service {
    crate::tools::tests::offline_service_with(dir, |s| {
        s.machines.get_mut("demo").unwrap().safe = alloy::primitives::Address::ZERO;
    })
    .await
}

const ZERO: &str = "0x0000000000000000000000000000000000000000";

/// list_safes (the agent's tool) shows no address for the placeholder and
/// says no Safe is set up yet. The owner page's list keeps the zero string,
/// which is how it tells the placeholder apart.
#[tokio::test]
async fn list_safes_shows_the_placeholder_as_no_safe_yet() {
    let dir = tempfile::tempdir().unwrap();
    let svc = placeholder_service(dir.path()).await;
    let v = text(
        &svc.list_safes(Parameters(crate::tools::EmptyArgs {}))
            .await
            .unwrap(),
    );
    assert!(v[0]["safe"].is_null(), "{v}");
    assert_eq!(
        v[0]["safe_note"],
        crate::onboard::context::NO_SAFE_YET,
        "{v}"
    );
    assert!(!v.to_string().contains(ZERO), "{v}");
    let console = serde_json::to_value(svc.safe_list(false)).unwrap();
    assert_eq!(console[0]["safe"], ZERO, "{console}");
    assert!(console[0].get("safe_note").is_none(), "{console}");

    let dir = tempfile::tempdir().unwrap();
    let real = crate::tools::tests::offline_service(dir.path()).await;
    let v = text(
        &real
            .list_safes(Parameters(crate::tools::EmptyArgs {}))
            .await
            .unwrap(),
    );
    assert_eq!(
        v[0]["safe"], "0x0000000000000000000000000000000000000001",
        "{v}"
    );
    assert!(v[0].get("safe_note").is_none(), "{v}");
}

/// get_context names the default, and says no Safe is set up yet when that
/// default is the placeholder.
#[tokio::test]
async fn get_context_says_the_placeholder_is_no_safe_yet() {
    let dir = tempfile::tempdir().unwrap();
    let svc = placeholder_service(dir.path()).await;
    let v = text(
        &svc.get_context(Parameters(crate::tools::EmptyArgs {}))
            .await
            .unwrap(),
    );
    assert_eq!(v["default_machine"], "demo", "{v}");
    assert_eq!(v["safe_note"], crate::onboard::context::NO_SAFE_YET, "{v}");

    let dir = tempfile::tempdir().unwrap();
    let real = crate::tools::tests::offline_service(dir.path()).await;
    let v = text(
        &real
            .get_context(Parameters(crate::tools::EmptyArgs {}))
            .await
            .unwrap(),
    );
    assert!(v.get("safe_note").is_none(), "{v}");
}

/// A new install has no saved reading either. Asking for money says no Safe is set up yet, not
/// that the network couldn't be reached.
#[tokio::test]
async fn before_a_safe_exists_the_balance_reads_say_so() {
    let dir = tempfile::tempdir().unwrap();
    let svc = placeholder_service(dir.path()).await;
    let balances = text(
        &svc.get_balances(Parameters(
            serde_json::from_value(json!({"safe": "demo", "fresh": true})).unwrap(),
        ))
        .await
        .unwrap(),
    );
    for v in [balances, portfolio(&svc, "demo").await] {
        assert!(v["safe_address"].is_null(), "{v}");
        assert_eq!(v["safe_note"], crate::onboard::context::NO_SAFE_YET, "{v}");
        assert!(!v.to_string().contains("network"), "{v}");
    }
    let all = portfolio(&svc, "*").await;
    let row = &all["safes"][0];
    assert_eq!(
        row["safe_note"],
        crate::onboard::context::NO_SAFE_YET,
        "{all}"
    );
    assert!(row.get("error").is_none(), "{all}");
    assert!(!all.to_string().contains(ZERO), "{all}");
}

/// get_portfolio's all-Safes answer (the one that carries
/// `safe_address`) shows none for the placeholder, and says why.
#[tokio::test]
async fn get_portfolio_shows_no_address_for_the_placeholder() {
    let dir = tempfile::tempdir().unwrap();
    let svc = placeholder_service(dir.path()).await;
    snapshot(&svc, 10, "42.00");
    let v = portfolio(&svc, "*").await;
    assert!(!v.to_string().contains(ZERO), "{v}");
    let entry = v.to_string().contains(crate::onboard::context::NO_SAFE_YET);
    assert!(entry, "{v}");

    let dir = tempfile::tempdir().unwrap();
    let real = crate::tools::tests::offline_service(dir.path()).await;
    snapshot(&real, 10, "42.00");
    let v = portfolio(&real, "*").await;
    assert!(
        v.to_string()
            .contains("0x0000000000000000000000000000000000000001"),
        "{v}"
    );
}
