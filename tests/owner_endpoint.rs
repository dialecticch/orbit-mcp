#![cfg(feature = "write")]
//! In-process owner-endpoint tests: auth, strict-CORS posture (no ACAO header,
//! ever), reject path, and proposal approval → mandate activation. No chain
//! access needed (approval of CONFIRMATIONS, which re-simulates, is covered by
//! the policy fork E2E).

const ROOTFILE_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/uniswap-x-filler-20260617.toml"
);

use std::sync::{Arc, Mutex};

#[path = "support/owner_sign.rs"]
mod owner_sign;

use orbit_mcp::{
    indexer::{IndexerStore, MandateProposal, PendingConfirmation},
    owner,
    pipeline::PipelineCtx,
    settings::Settings,
};

const MANDATE_V1: &str = r#"
[mandate]
version = 1
machine = "demo"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12

[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#;

#[tokio::test]
async fn scoped_setup_reads_and_finalize_keep_identity_auth_and_no_write_boundaries() {
    use orbit_mcp::onboard::quick_setup::{QuickSetupState, Receipt, Store};
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    for endpoint in ["rail", "last-run", "artifact"] {
        assert_eq!(
            client
                .get(format!("{base}/api/onboarding/{endpoint}?chain=mainnet"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let scope=serde_json::json!({"destination_safe":"demo","expected_destination_safe":ctx.settings.machines["demo"].safe,"expected_destination_chain_id":1}).to_string();
    let q = [("chain", "mainnet"), ("setup_scope", scope.as_str())];
    let read_last_run = || async {
        let r = client
            .get(format!("{base}/api/onboarding/last-run"))
            .query(&q)
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap();
        (
            r.status().as_u16(),
            r.json::<serde_json::Value>().await.unwrap(),
        )
    };
    let store = Store::new(dir.path().join("quick-setup"));
    let deployed = |safe| Receipt {
        chain: "mainnet".into(),
        state: QuickSetupState::SafeDeployed,
        predicted: None,
        actual: Some(safe),
        inputs: None,
        expected_owners: None,
        detail: Default::default(),
    };
    // A Safe the owner connected, with no receipts: its page loads, and a run saved for this
    // network is never shown as its own.
    let run = orbit_mcp::onboard::last_run::LastRun::now(
        "mainnet",
        "prepared",
        false,
        None,
        None,
        vec![],
    );
    orbit_mcp::onboard::last_run::record(&store, &run);
    let (status, body) = read_last_run().await;
    assert_eq!((status, &body["exists"]), (200, &false.into()));
    std::fs::remove_file(store.last_run_path("mainnet")).unwrap();
    let mut other = ctx.settings.machines["demo"].safe;
    other.0[0] ^= 0xff;
    store.put(&deployed(other)).unwrap();
    assert_eq!(
        read_last_run().await.0,
        409,
        "unbound chain receipts cannot be claimed by a Safe"
    );
    store
        .put(&deployed(ctx.settings.machines["demo"].safe))
        .unwrap();
    let before = std::fs::read_dir(store.last_run_path("mainnet").parent().unwrap())
        .unwrap()
        .count();
    let r = client
        .get(format!("{base}/api/onboarding/last-run"))
        .query(&q)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(
        r.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["exists"], false);
    assert_eq!(body["setup_scope"]["safe"], "demo");
    let r = client
        .get(format!("{base}/api/onboarding/artifact"))
        .query(&q)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.json::<serde_json::Value>().await.unwrap()["artifact"].is_null());
    assert_eq!(
        std::fs::read_dir(store.last_run_path("mainnet").parent().unwrap())
            .unwrap()
            .count(),
        before,
        "passive reads never bind or rewrite state"
    );
    // A stop the agent's run_quick_setup recorded reaches the owner page with its
    // typed code (null when the run had none).
    let mut rec = orbit_mcp::onboard::last_run::LastRun::now(
        "mainnet",
        "operator_ready",
        false,
        Some("factory closed".into()),
        Some("safe_deployed".into()),
        vec![],
    );
    rec.stopped_code = Some("module_deployment_disabled".into());
    orbit_mcp::onboard::last_run::record(&store, &rec);
    let body: serde_json::Value = client
        .get(format!("{base}/api/onboarding/last-run"))
        .query(&q)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (
            &body["exists"],
            &body["stopped_code"],
            &body["stopped_state"]
        ),
        (
            &serde_json::json!(true),
            &serde_json::json!("module_deployment_disabled"),
            &serde_json::json!("safe_deployed")
        )
    );
    rec.stopped_code = None;
    orbit_mcp::onboard::last_run::record(&store, &rec);
    let body: serde_json::Value = client
        .get(format!("{base}/api/onboarding/last-run"))
        .query(&q)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(body["stopped_code"].is_null());
    std::fs::write(store.last_run_path("mainnet"), b"invalid").unwrap();
    assert_eq!(
        client
            .get(format!("{base}/api/onboarding/last-run"))
            .query(&q)
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    let payload = serde_json::json!({"chain":"mainnet","setup_scope":serde_json::from_str::<serde_json::Value>(&scope).unwrap(),"reviewed_batch":{"safe":"demo","expected_safe":ctx.settings.machines["demo"].safe,"expected_chain_id":1,"safe_tx_hash":format!("0x{}","11".repeat(32))}});
    assert_eq!(
        client
            .post(format!("{base}/api/onboarding/finalize"))
            .header("content-type", "application/json")
            .body("{")
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "authentication precedes malformed body handling"
    );
    assert_eq!(
        client
            .post(format!("{base}/api/onboarding/finalize"))
            .header("origin", &base)
            .bearer_auth(token.trim())
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        400,
        "an authenticated same-origin request still requires a valid body"
    );
    assert_eq!(
        client
            .post(format!("{base}/api/onboarding/finalize"))
            .bearer_auth(token.trim())
            .json(&payload)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(format!("{base}/api/onboarding/finalize"))
            .header("origin", &base)
            .bearer_auth(token.trim())
            .json(&payload)
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert!(!dir.path().join("onboarding-finalization").exists());
}

async fn boot(dir: &std::path::Path) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    boot_with_rpc(dir, "http://127.0.0.1:1").await
}

/// A JSON-RPC stand-in whose every `eth_call` answers a Safe's owner list
/// with one address that is nobody the tests sign as, so a wrong signature
/// is genuinely wrong rather than unverifiable.
async fn owners_stub_rpc() -> String {
    use alloy::sol_types::SolValue as _;
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(
            |axum::Json(req): axum::Json<serde_json::Value>| async move {
                let id = req["id"].clone();
                let data = req["params"][0]["input"]
                    .as_str()
                    .or(req["params"][0]["data"].as_str())
                    .unwrap_or_default()
                    .to_string();
                let result = match req["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => serde_json::json!("0x1"),
                    "eth_blockNumber" => serde_json::json!("0x10"),
                    // The owner check reads the threshold with the owners.
                    "eth_call" if data.starts_with("0xe75235b8") => serde_json::json!(format!(
                        "0x{}",
                        alloy::hex::encode(alloy::primitives::U256::from(1).abi_encode())
                    )),
                    "eth_call" => serde_json::json!(format!(
                        "0x{}",
                        alloy::hex::encode(
                            (vec![alloy::primitives::Address::repeat_byte(0x77)],)
                                .abi_encode_params()
                        )
                    )),
                    _ => serde_json::Value::Null,
                };
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":id,"result":result}))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://127.0.0.1:{port}")
}

async fn boot_with_rpc(
    dir: &std::path::Path,
    rpc: &str,
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    boot_with(dir, rpc, &[alloy::primitives::Address::repeat_byte(0x77)]).await
}

/// DIA-3418: a page whose demo Safe the test owner controls, so an owner-signed route can be
/// confirmed with a real owner signature.
async fn boot_with_owner(
    dir: &std::path::Path,
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    let owners = vec![owner_sign::owner()];
    let rpc = owner_sign::owners_rpc(owners.clone()).await;
    boot_with(dir, &rpc, &owners).await
}

async fn boot_with(
    dir: &std::path::Path,
    rpc: &str,
    owners: &[alloy::primitives::Address],
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    boot_from(dir, rpc, owners, false, true, false).await
}

/// Like [`boot_with_owner`], with the settings also written to a config file in `dir` that the page's
/// connection editor reads and saves (never the real one). Without `safe_set_up` the demo Safe's
/// address is still zero, as before setup creates it.
async fn boot_with_owner_and_config_file(
    dir: &std::path::Path,
    safe_set_up: bool,
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    let owners = vec![owner_sign::owner()];
    let rpc = owner_sign::owners_rpc(owners.clone()).await;
    boot_from(dir, &rpc, &owners, true, safe_set_up, false).await
}

/// [`boot_with_owner_and_config_file`] with a Safe, plus a second network (`base`) that has a
/// connection but no Safe here.
async fn boot_with_owner_config_and_base(
    dir: &std::path::Path,
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    let owners = vec![owner_sign::owner()];
    let rpc = owner_sign::owners_rpc(owners.clone()).await;
    boot_from(dir, &rpc, &owners, true, true, true).await
}

async fn boot_from(
    dir: &std::path::Path,
    rpc: &str,
    owners: &[alloy::primitives::Address],
    config_file: bool,
    safe_set_up: bool,
    base_network: bool,
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    boot_from_on(
        dir,
        rpc,
        owners,
        config_file,
        safe_set_up,
        base_network,
        "mainnet",
    )
    .await
}

/// [`boot_from`] with the demo Safe on `chain`.
async fn boot_from_on(
    dir: &std::path::Path,
    rpc: &str,
    owners: &[alloy::primitives::Address],
    config_file: bool,
    safe_set_up: bool,
    base_network: bool,
    chain: &str,
) -> (u16, String, Arc<Mutex<IndexerStore>>, PipelineCtx) {
    let safe = if safe_set_up {
        "0x0000000000000000000000000000000000000001"
    } else {
        "0x0000000000000000000000000000000000000000"
    };
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

[rpc_urls]
{chain} = "{rpc}"
{base}

[safes.demo]
chain = "{chain}"
safe = "{safe}"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
mandate_path = "{mandate}"
"#,
        rpc = rpc,
        chain = chain,
        base = if base_network {
            // Never read here: only its list is changed.
            "base = \"http://127.0.0.1:9/base\"".to_string()
        } else {
            String::new()
        },
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        token = dir.join("owner-token").display(),
        rootfile = ROOTFILE_FIXTURE,
        mandate = dir.join("demo-mandate.toml").display(),
    );
    let mut settings: Settings = toml::from_str(&toml).unwrap();
    if config_file {
        let path = dir.join("config.toml");
        std::fs::write(&path, &toml).unwrap();
        settings.config_path = Some(path);
    }
    // The Service's own state dir: without it the mandate resolvers read the
    // developer's real `~/.orbit`.
    settings.state_dir = Some(dir.to_path_buf());
    // The demo Safe's owners on record (the one wallet the stub connection
    // reports), so activation reaches the signature check without public
    // reference connections.
    let pin = orbit_mcp::onboard::owner_pin::OwnerPin::new(
        orbit_mcp::chain::chain_id_for(chain).unwrap(),
        alloy::primitives::Address::with_last_byte(1),
        owners,
        1,
        orbit_mcp::onboard::owner_pin::PinSource::SetupBatch,
    )
    .unwrap();
    // A second boot on the same folder finds the record already there.
    if let Err(e) = orbit_mcp::onboard::owner_pin::save_first(dir, chain, &pin) {
        assert!(e.contains("already has recorded wallets"), "{e}");
    }
    // The owner endpoint stands on the whole `Service`, as in production;
    // `new_cli` spawns no feed pollers. The indexer handle is the one the server
    // uses (`PipelineCtx.indexer`), so a proposal inserted here is visible there.
    let service = orbit_mcp::tools::Service::new_cli(settings).await.unwrap();
    let ctx = service.pipeline_snapshot();
    let indexer = ctx.indexer.clone();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.join("owner-token")).unwrap();
    (port, token, indexer, ctx)
}

/// The browser is opened on `/launch?code=…`, never on the owner token. The page
/// trades a live code once for the session and refuses anything else, without
/// the token-401.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_code_opens_the_session_once() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let url = |code: &str| format!("http://127.0.0.1:{port}/launch?code={code}");
    let code = orbit_mcp::owner_launch::issue(dir.path(), chrono::Utc::now().timestamp()).unwrap();
    let r = client.get(url(&code)).send().await.unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(
        r.headers()["location"].to_str().unwrap(),
        format!("/#token={}", token.trim()),
        "#49: the token rides the fragment, never a query string"
    );
    assert!(
        r.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    for again in [code.as_str(), "not-a-code", ""] {
        let r = client.get(url(again)).send().await.unwrap();
        assert_eq!(r.status(), 404, "{again}");
        assert!(r.headers().get("location").is_none());
    }
}

/// `/launch` answers only under a name of the bound address, like every route
/// that does anything: a request under another name (a rebound DNS name) gets
/// no token and does not spend the code, which the real launch then still
/// redeems.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_under_another_host_name_is_refused_and_keeps_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let code = orbit_mcp::owner_launch::issue(dir.path(), chrono::Utc::now().timestamp()).unwrap();
    let url = format!("http://127.0.0.1:{port}/launch?code={code}");
    for host in [
        format!("attacker.example:{port}"),
        format!("localhost.attacker.example:{port}"),
        "attacker.example".to_string(),
    ] {
        let r = client.get(&url).header("host", &host).send().await.unwrap();
        assert_eq!(r.status(), 403, "{host}");
        assert!(r.headers().get("location").is_none(), "{host}");
        assert!(
            r.headers()["cache-control"]
                .to_str()
                .unwrap()
                .contains("no-store")
        );
        assert!(!r.text().await.unwrap().contains(token.trim()), "{host}");
    }
    // Every name of the bound address still opens the session; the code was not spent above.
    let r = client
        .get(&url)
        .header("host", format!("localhost:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(
        r.headers()["location"].to_str().unwrap(),
        format!("/#token={}", token.trim())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_download_requires_a_fresh_user_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[mcp]\n").unwrap();
    for role in ["operator", "guardian"] {
        orbit_mcp::keystore_wizard::provision(
            &dir.path().join("keystore"),
            orbit_mcp::keystore_wizard::parse_role(Some(role)).unwrap(),
            None,
            &config,
            1,
        )
        .unwrap();
    }
    let (port, token, _, _) = boot_with_owner(dir.path()).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let base = format!("http://127.0.0.1:{port}/api/recovery");
    assert_eq!(
        client
            .get(format!("{base}/status"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let ack = |id: &str, saved: bool| {
        client
            .post(format!("{base}/acknowledge"))
            .bearer_auth(token.trim())
            .json(&serde_json::json!({"download_id":id,"saved_by_user":saved}))
    };
    assert_eq!(
        client
            .post(format!("{base}/download"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    // DIA-3545: a code that names no download is the handler's refusal; nothing is saved.
    assert_eq!(ack("unknown", true).send().await.unwrap().status(), 422);
    // DIA-3418: the owner token alone never releases the keys, and no backup is prepared.
    let token_only = client
        .post(format!("{base}/download"))
        .bearer_auth(token.trim())
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(token_only.status(), 403);
    assert_eq!(
        token_only.json::<serde_json::Value>().await.unwrap()["code"],
        "owner_signature_required"
    );
    assert!(!dir.path().join("recovery-delivery.json").exists());
    let proof = owner_sign::header(&client, &origin, &token, "/api/recovery/download", "{}").await;
    let response = client
        .post(format!("{base}/download"))
        .bearer_auth(token.trim())
        .header(owner_sign::HEADER, &proof)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(
        response.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    let id = response.headers()["x-recovery-id"]
        .to_str()
        .unwrap()
        .to_string();
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["keys"].as_array().unwrap().len(), 2);
    assert_eq!(
        orbit_mcp::recovery::status(dir.path())["saved_by_user"],
        false
    );
    assert_eq!(ack(&id, false).send().await.unwrap().status(), 400);
    // A reopened browser uses only the authenticated metadata response, not
    // secret bytes or an ID retained in the old component's memory.
    let receipt_before = std::fs::read(dir.path().join("recovery-delivery.json")).unwrap();
    let reopened = reqwest::Client::new();
    let response = reopened
        .get(format!("{base}/status"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let metadata: serde_json::Value = response.json().await.unwrap();
    assert_eq!(metadata["can_acknowledge"], true);
    assert!(!metadata.to_string().contains(&id));
    assert!(metadata.get("keys").is_none());
    assert_eq!(
        std::fs::read(dir.path().join("recovery-delivery.json")).unwrap(),
        receipt_before
    );
    let revision = metadata["delivery_revision"].as_str().unwrap();
    let resume = |saved| {
        reopened
            .post(format!("{base}/acknowledge"))
            .bearer_auth(token.trim())
            .json(&serde_json::json!({"delivery_revision":revision,"saved_by_user":saved}))
    };
    // DIA-3545: without the download's own code, the token alone can't say the backup was saved.
    let without_code = resume(true).send().await.unwrap();
    assert_eq!(without_code.status(), 403);
    assert_eq!(
        without_code.json::<serde_json::Value>().await.unwrap()["code"],
        "owner_signature_required"
    );
    assert_eq!(
        orbit_mcp::recovery::status(dir.path())["saved_by_user"],
        false
    );
    // The code right after the download stays one click: the token alone.
    assert_eq!(ack(&id, true).send().await.unwrap().status(), 200);
    assert_eq!(
        orbit_mcp::recovery::status(dir.path())["saved_by_user"],
        true
    );
}

/// DIA-3545: after a reload (no download code in the page), "I saved it" asks for the owner's
/// signature, and with it the acknowledgement goes through.
#[tokio::test(flavor = "multi_thread")]
async fn a_backup_acknowledged_after_a_reload_needs_the_owner_signature() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[mcp]\n").unwrap();
    for role in ["operator", "guardian"] {
        orbit_mcp::keystore_wizard::provision(
            &dir.path().join("keystore"),
            orbit_mcp::keystore_wizard::parse_role(Some(role)).unwrap(),
            None,
            &config,
            1,
        )
        .unwrap();
    }
    let (port, token, _, _) = boot_with_owner(dir.path()).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let proof = owner_sign::header(&client, &origin, &token, "/api/recovery/download", "{}").await;
    let response = client
        .post(format!("{origin}/api/recovery/download"))
        .bearer_auth(token.trim())
        .header(owner_sign::HEADER, &proof)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let status: serde_json::Value = client
        .get(format!("{origin}/api/recovery/status"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let revision = status["delivery_revision"].as_str().unwrap();
    let body =
        serde_json::json!({"delivery_revision": revision, "saved_by_user": true}).to_string();
    let send = |proof: Option<String>| {
        let mut r = client
            .post(format!("{origin}/api/recovery/acknowledge"))
            .bearer_auth(token.trim())
            .header("content-type", "application/json")
            .body(body.clone());
        if let Some(p) = proof {
            r = r.header(owner_sign::HEADER, p);
        }
        r.send()
    };
    assert_eq!(send(None).await.unwrap().status(), 403);
    // An empty code is no code.
    let empty = client
        .post(format!("{origin}/api/recovery/acknowledge"))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({"download_id": " ", "saved_by_user": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(empty.status(), 403);
    assert_eq!(
        orbit_mcp::recovery::status(dir.path())["saved_by_user"],
        false
    );
    let proof =
        owner_sign::header(&client, &origin, &token, "/api/recovery/acknowledge", &body).await;
    assert_eq!(send(Some(proof)).await.unwrap().status(), 200);
    assert_eq!(
        orbit_mcp::recovery::status(dir.path())["saved_by_user"],
        true
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn safe_display_name_is_authenticated_local_and_context_bound() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, ctx) = boot(dir.path()).await;
    let url = format!("http://127.0.0.1:{port}/api/settings/safe/demo/label");
    let client = reqwest::Client::new();
    let body = serde_json::json!({"display_name":"Treasury","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain":"mainnet"});
    assert_eq!(
        client.post(&url).json(&body).send().await.unwrap().status(),
        401
    );
    assert!(orbit_mcp::safe_labels::get(dir.path(), &ctx.settings.machines["demo"]).is_none());
    let response = client
        .post(&url)
        .bearer_auth(token.trim())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        orbit_mcp::safe_labels::get(dir.path(), &ctx.settings.machines["demo"]),
        Some("Treasury".into())
    );
    let mut wrong = body.clone();
    wrong["expected_chain"] = serde_json::json!("base");
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&wrong)
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        orbit_mcp::safe_labels::get(dir.path(), &ctx.settings.machines["demo"]),
        Some("Treasury".into())
    );
    wrong = body;
    wrong["display_name"] = serde_json::json!("invalid\nname");
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&wrong)
            .send()
            .await
            .unwrap()
            .status(),
        422
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_cors_reject_and_proposal_activation() {
    let dir = tempfile::tempdir().unwrap();
    // A connection whose owners match the record, so a garbage signature is
    // refused by the verifier (403), not by an unreadable read.
    let rpc = owners_stub_rpc().await;
    let (port, token, indexer, ctx) = boot_with_rpc(dir.path(), &rpc).await;
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();

    // 401 without token
    let r = client
        .get(format!("{}/api/pending", base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // 200 with token; strict CORS = NO Access-Control-Allow-Origin header
    let r = client
        .get(format!("{}/api/pending", base))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(
        r.headers().get("access-control-allow-origin").is_none(),
        "must never emit CORS allow headers"
    );
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["confirmations"].as_array().unwrap().len(), 0);
    assert_eq!(body["proposals"].as_array().unwrap().len(), 0);

    // the index page serves without auth (the SPA reads ?token= and supplies
    // it as a bearer header on every /api call). It is the embedded
    // single-file RainbowKit build — assert its mount point + title.
    let r = client.get(format!("{}/", base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let html = r.text().await.unwrap();
    assert!(html.contains("id=\"root\""), "SPA mount point present");
    // The bundle's one inline module is served from its own route, so the
    // markers below live in that script.
    assert!(
        html.contains("src=\"/assets/owner.js\""),
        "the page loads its script from its own route"
    );
    let r = client
        .get(format!("{}/assets/owner.js", base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let page = format!("{html}{}", r.text().await.unwrap());
    assert!(page.contains("Makina owner"), "SPA title present");
    // The shipped bundle carries the Owner Console: its nav marker and the one
    // console route it calls. Markers, not prose (an attribute is a contract).
    assert!(
        page.contains("data-console-nav"),
        "the shipped bundle must carry the console tab (rebuild: scripts/build-owner-page.sh)"
    );
    assert!(
        page.contains("/api/console/"),
        "the shipped bundle must call the console route"
    );

    // pending confirmation appears + reject path
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_pending(&PendingConfirmation {
            id: "pc_t1".into(),
            machine: "demo".into(),
            call_spec_json: "{}".into(),
            summary_json: serde_json::json!({
                "kind": "swap",
                "order": {
                    "swapper_id": 2,
                    "input_token": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                    "output_token": "0x4200000000000000000000000000000000000006",
                    "input_amount": "20000000",
                    "min_output_amount": "5600000000000000",
                    "data": "0x",
                },
            })
            .to_string(),
            sim_json: "{}".into(),
            reason: "above threshold".into(),
            initiator: "agent".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
            result_json: None,
            mode: "explicit_approval".into(),
            resolve_after: None,
            target: "dev".into(),
        })
        .unwrap();
    let r = client
        .get(format!("{}/api/pending", base))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["confirmations"].as_array().unwrap().len(), 1);
    // Every pending item carries a server-composed plain-language summary.
    let human = body["confirmations"][0]["human"]
        .as_str()
        .expect("human summary present");
    assert!(human.starts_with("Swap"), "human summary: {human}");
    assert!(
        human.contains("Queued because: above threshold"),
        "human summary: {human}"
    );

    // reject requires auth
    let r = client
        .post(format!("{}/api/confirmations/pc_t1/reject", base))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = client
        .post(format!("{}/api/confirmations/pc_t1/reject", base))
        .bearer_auth(token.trim())
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // An owner-page rejection is an OBJECTION in review terms, with the
    // same attestation shape as record_review_outcome.
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_pending("pc_t1")
            .unwrap()
            .unwrap()
            .status,
        "objected"
    );
    let events = indexer
        .lock()
        .unwrap()
        .events_between("demo", 0, u64::MAX, 100)
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == "ReviewOutcomeRecorded" && e.payload_json.contains("owner_page")),
        "owner-page objection must write the attestation event: {events:?}"
    );

    // proposal approval writes the mandate file and the registry serves it
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "mp_t1".into(),
            machine: "demo".into(),
            mandate_toml: MANDATE_V1.into(),
            diff_json: "{\"changes\":[],\"loosenings\":[],\"tightenings\":[]}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();
    // The proposal payload carries the entire resulting mandate, scope and
    // staleness rules included, even for a first mandate where the diff is empty.
    let r = client
        .get(format!("{}/api/pending", base))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let toml_payload = body["proposals"][0]["mandate_toml"]
        .as_str()
        .expect("mandate_toml in payload");
    let parsed: orbit_mcp::policy::Mandate =
        toml::from_str(toml_payload).expect("payload parses as a full mandate");
    let _ = parsed.scope.allow_debt_positions; // scope present in the document
    for section in ["[caps]", "[cadence]", "[review]"] {
        assert!(
            toml_payload.contains(section),
            "complete mandate must include {section}: {toml_payload}"
        );
    }

    assert!(ctx.mandates.active_per_chain("demo", "OPEN").is_none());

    // The bearer token is readable by the agent's UID, so token-only activation
    // must refuse with a typed error carrying the exact message to sign.
    let r = client
        .post(format!("{}/api/proposals/mp_t1/approve", base))
        .bearer_auth(token.trim())
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "token-only activation must be refused");
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["error"], "owner_signature_required");
    assert!(
        body["message_to_sign"]
            .as_str()
            .unwrap()
            .contains("mandate_keccak"),
        "{body}"
    );

    // A signature that does not verify against the Safe's owner set (garbage
    // sig) must also refuse — token + signature-SHAPED
    // input still cannot activate without on-chain owner verification.
    let r = client
        .post(format!("{}/api/proposals/mp_t1/approve", base))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({ "signature": format!("0x{}", "ab".repeat(65)) }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "unverifiable signature must be refused");

    // Nothing activated; the proposal is still pending.
    assert!(
        ctx.mandates.active_per_chain("demo", "OPEN").is_none(),
        "mandate must NOT be active"
    );
    assert!(!dir.path().join("demo-mandate.toml").exists());
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_proposal("mp_t1")
            .unwrap()
            .unwrap()
            .status,
        "pending"
    );
    // (The positive path — a real Safe owner's signature activating — is
    // covered on a mainnet fork in tests/e2e_findings.rs.)
}

/// SPA-support endpoints: the token-authed boot config and the pre-sign owner
/// set, plus the malformed-signature refusal. The valid-but-foreign signer
/// refusal is covered on a fork in tests/e2e_findings.rs.
#[tokio::test(flavor = "multi_thread")]
async fn spa_config_and_owner_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();

    // /api/config is token-authed; wc_project_id is absent by default (WC QR
    // disabled, injected wallets still work).
    let r = client
        .get(format!("{}/api/config", base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "config must require the token");
    let body: serde_json::Value = client
        .get(format!("{}/api/config", base))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["wc_project_id"], serde_json::Value::Null);
    assert_eq!(body["page"], "spa");
    // The boot config carries the preset columns byte-equal to their one
    // producer; the no-args interview serves the same block, so the two surfaces
    // cannot drift.
    assert_eq!(
        body["presets"],
        orbit_mcp::presets::served(),
        "the boot config's preset block is the producer's, byte-equal"
    );

    // A proposal to hang the owners lookup on.
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "mp_owners".into(),
            machine: "demo".into(),
            mandate_toml: MANDATE_V1.into(),
            diff_json: "{\"changes\":[],\"loosenings\":[],\"tightenings\":[]}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();

    // /api/proposals/{id}/owners: auth required; unknown id → 404; and with a
    // dead RPC the guard DEGRADES (owners: null + note) rather than blocking.
    let r = client
        .get(format!("{}/api/proposals/mp_owners/owners", base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = client
        .get(format!("{}/api/proposals/nope/owners", base))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let body: serde_json::Value = client
        .get(format!("{}/api/proposals/mp_owners/owners", base))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["machine"], "demo");
    assert_eq!(body["safe"], "0x0000000000000000000000000000000000000001");
    assert_eq!(
        body["owners"],
        serde_json::Value::Null,
        "dead RPC → degraded, not empty"
    );
    assert!(
        body["note"]
            .as_str()
            .unwrap()
            .contains("could not read the Safe owner set")
    );

    // A MALFORMED signature (bad hex) is a typed 422 and never activates.
    let r = client
        .post(format!("{}/api/proposals/mp_owners/approve", base))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({ "signature": "0xnothexatall" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        422,
        "malformed signature hex must be a typed refusal"
    );
    assert!(
        ctx.mandates.active_per_chain("demo", "OPEN").is_none(),
        "nothing may activate from a bad signature"
    );
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_proposal("mp_owners")
            .unwrap()
            .unwrap()
            .status,
        "pending"
    );
}

/// The G1 rollback route exists, is token-gated, and refuses to roll anything
/// back without a Safe-owner signature.
///
/// This boots a real endpoint with no G1 document active, so it covers auth and
/// the nothing-to-roll-back path. The absence of global limits must not be
/// reported as proof that each Safe has individual limits. The signed
/// activation/rollback cycle has separate policy::g1_runtime coverage.
#[tokio::test(flavor = "multi_thread")]
async fn global_mandate_rollback_route_is_gated_and_signature_bound() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _indexer, ctx) = boot(dir.path()).await;
    assert!(ctx.mandates.active_global().is_none());
    assert!(ctx.mandates.active_per_chain("demo", "OPEN").is_none());
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();

    // The read (which discloses the full G1 document) stays behind the token; the
    // deactivate is signature-gated and tokenless, inert without a Safe-owner
    // EIP-191 signature. Here the read 401s without the token and the deactivate
    // answers tokenless but refuses to act (422 no-mandate here; the signature
    // paths are asserted below and in `route_exposure_is_declared_and_enforced`).
    assert_eq!(
        client
            .get(format!("{base}/api/global-mandate"))
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "GET /api/global-mandate must require the token"
    );
    let r = client
        .post(format!("{base}/api/global-mandate/deactivate"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_ne!(
        r.status(),
        401,
        "POST deactivate is tokenless by design (signature-gated)"
    );

    // No global document does not establish any per-Safe mandate coverage.
    let body: serde_json::Value = client
        .get(format!("{base}/api/global-mandate"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["active"], false);
    assert_eq!(body["schema"], "per_chain");
    assert_eq!(
        body["explanation"],
        "Global limits are not configured. Review each wallet’s limits separately."
    );
    assert!(ctx.mandates.active_per_chain("demo", "OPEN").is_none());
    // The page says plainly that nothing limits amounts only when the server
    // confirms no Safe has limits of its own either.
    assert_eq!(
        body["per_safe_limits"], false,
        "no Safe in this fixture has limits of its own: {body}"
    );

    assert!(
        body["deactivation_message_to_sign"].is_null(),
        "there is nothing to sign a rollback for"
    );

    // And rolling back nothing is refused by NAME, not silently accepted.
    let r = client
        .post(format!("{base}/api/global-mandate/deactivate"))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({ "signature": "0xdeadbeef" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["deactivated"], false);
    assert_eq!(body["error"], "no_global_mandate");

    // The route is not on the MCP surface (tool_surface.rs pins the served
    // registry, and `rollback_is_an_owner_route_and_only_an_owner_route` proves
    // the agent's write surface never calls it): the only way in is an HTTP route
    // on the owner endpoint, which binds 127.0.0.1 and emits no CORS headers.
    let r = client
        .post(format!("{base}/api/global-mandate/deactivate"))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({ "signature": "0xdeadbeef" }))
        .send()
        .await
        .unwrap();
    assert!(
        r.headers().get("access-control-allow-origin").is_none(),
        "a rollback route must never be reachable from a web page the user happens to visit"
    );
}

/// The page receives the GLOBAL domain for a G1 proposal, over HTTP: the string
/// `message_for_proposal` picks must reach the wire through `/api/pending`.
#[tokio::test(flavor = "multi_thread")]
async fn pending_serves_the_global_domain_for_a_global_proposal() {
    const G1_DOC: &str = r#"
[mandate]
schema = "g1"
version = 4
safes = ["mainnet_safe", "demo"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "500"
daily_deployment = "2000"

[global.review]
mode = "explicit_approval"
above_per_tx = "153.28"
above_daily = "613.12"
"#;
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, _ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();

    for (id, machine, toml) in [
        ("gp_global", "*global*", G1_DOC),
        ("mp_perchain", "demo", MANDATE_V1),
    ] {
        indexer
            .lock()
            .unwrap()
            .insert_proposal(&MandateProposal {
                id: id.into(),
                machine: machine.into(),
                mandate_toml: toml.into(),
                diff_json: "{\"changes\":[],\"loosenings\":[],\"tightenings\":[]}".into(),
                created_unix: now,
                expires_unix: now + 3600,
                status: "pending".into(),
            })
            .unwrap();
    }

    let body: serde_json::Value = client
        .get(format!("{base}/api/pending"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let proposals = body["proposals"].as_array().unwrap();
    let find = |id: &str| {
        proposals
            .iter()
            .find(|p| p["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing"))
            .clone()
    };

    let g1 = find("gp_global");
    let msg = g1["message_to_sign"].as_str().expect("a message");
    assert!(
        msg.starts_with("makinaX GLOBAL mandate activation\n"),
        "a G1 proposal must be served the GLOBAL domain, got:\n{msg}"
    );
    assert!(
        msg.contains("safes: demo,mainnet_safe"),
        "…binding the SORTED safe set: {msg}"
    );
    assert_eq!(g1["schema"], "g1");
    // The per-chain template must not be served for a global proposal.
    assert!(
        !msg.contains("machine: *global*"),
        "served the per-chain template for a G1 proposal — this is the rc.15 defect:\n{msg}"
    );

    // Per-chain proposals are untouched.
    let pc = find("mp_perchain");
    assert_eq!(pc["schema"], "per_chain");
    assert!(
        pc["message_to_sign"]
            .as_str()
            .unwrap()
            .starts_with("makinaX mandate activation\nmachine: demo\n")
    );

    // The owners pre-check resolves a global proposal instead of 422ing.
    let r = client
        .get(format!("{base}/api/proposals/gp_global/owners"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        200,
        "the owners pre-check must resolve a G1 proposal to a governed safe"
    );
    let owners: serde_json::Value = r.json().await.unwrap();
    assert_eq!(owners["machine"], "*global*");
    assert_eq!(
        owners["authorizing_safe"], "demo",
        "the first governed safe THIS host configures — `mainnet_safe` sorts first but is not \
         configured here, and refusing for that reason would have nothing to do with the owner"
    );
    // The RPC is dead in this fixture, so the guard degrades — with a stated
    // reason rather than the page guessing "network".
    assert!(owners["owners"].is_null());
    assert!(
        owners["note"].as_str().is_some_and(|n| !n.is_empty()),
        "a degraded pre-check must say why: {owners}"
    );
}

/// Walks the route registry (`owner::ROUTES`, which the router is built from) and
/// asserts every declared exposure is real:
///
/// - `TokenGated` → the exact token-401 without a token, never with one;
/// - `Open` / `SignatureGated` → never the token-401;
/// - the signature-gated approve still refuses an absent and a garbage
///   signature, with or without the token.
///
/// A route added later carries `TokenGated` by default or fails compilation in
/// `mount()`.
#[tokio::test(flavor = "multi_thread")]
async fn route_exposure_is_declared_and_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, _ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "mp_route".into(),
            machine: "demo".into(),
            mandate_toml: MANDATE_V1.into(),
            diff_json: "{\"changes\":[],\"loosenings\":[],\"tightenings\":[]}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();

    let token_401 = serde_json::json!({"error": "unauthorized"});
    for (method, path, exposure) in owner::ROUTES {
        let url = format!(
            "{base}{}",
            path.replace("{id}", "mp_route")
                .replace("{machine}", "demo")
                .replace("{action}", "get_onboarding_status")
        );
        let req = match *method {
            "GET" => client.get(&url),
            "POST" => client
                .post(&url)
                .header("content-type", "application/json")
                .body("{}"),
            "DELETE" => client
                .delete(&url)
                .header("content-type", "application/json")
                .body("{}"),
            m => panic!("unhandled method {m} in ROUTES"),
        };
        let r = req.send().await.unwrap();
        let status = r.status();
        let body: serde_json::Value = r.json().await.unwrap_or_default();
        match exposure {
            owner::Exposure::TokenGated | owner::Exposure::OwnerSigned(_) => {
                assert_eq!(status, 401, "{method} {path} must 401 without the token");
                // The access-code step shows `message`, so its 401 also says what
                // to do; the error is the same.
                let want = if *path == owner::access_code_route::ROUTE {
                    serde_json::json!({
                        "error": "unauthorized",
                        "message": owner::access_code_route::REFRESH_PAGE,
                    })
                } else if *path == owner::checkout_route::ROUTE {
                    // The checkout card shows `owner_words`.
                    serde_json::json!({
                        "error": "unauthorized",
                        "message": owner::checkout_route::REFRESH_PAGE,
                        "owner_words": owner::checkout_route::REFRESH_PAGE,
                    })
                } else {
                    token_401.clone()
                };
                assert_eq!(
                    body, want,
                    "{method} {path} must refuse with the token-401 body"
                );
            }
            owner::Exposure::Open | owner::Exposure::SignatureGated => {
                assert_ne!(
                    body, token_401,
                    "{method} {path} is declared tokenless but demanded the token"
                );
            }
        }
    }

    // The tokenless read serves ONLY the proposal surface — confirmations,
    // config and breaker state stay behind the token.
    let r = client
        .get(format!("{base}/api/proposed_mandate"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let obj = body.as_object().unwrap();
    assert_eq!(
        obj.keys().collect::<Vec<_>>(),
        vec!["proposals"],
        "the tokenless read must expose proposals and NOTHING else: {body}"
    );
    assert_eq!(body["proposals"][0]["id"], "mp_route");
    assert!(
        body["proposals"][0]["message_to_sign"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "the page needs the exact message: {body}"
    );

    // The fixed signing page answers tokenless.
    let r = client
        .get(format!("{base}/proposed_mandate"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let csp = r.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        csp.contains("script-src 'sha256-") && csp.contains("frame-ancestors 'none'"),
        "{csp}"
    );
    assert!(r.text().await.unwrap().contains("Sign a proposed mandate"));

    // Signature still gates the approve — absent sig refused (with the
    // message served), garbage sig refused, and the TOKEN CHANGES NEITHER.
    for with_token in [false, true] {
        let mut req = client
            .post(format!("{base}/api/proposals/mp_route/approve"))
            .header("content-type", "application/json")
            .body("{}");
        if with_token {
            req = req.bearer_auth(token.trim());
        }
        let r = req.send().await.unwrap();
        assert_eq!(r.status(), 403, "absent signature must refuse");
        let b: serde_json::Value = r.json().await.unwrap();
        assert_eq!(b["error"], "owner_signature_required");
        assert!(b["message_to_sign"].as_str().is_some());

        let r = client
            .post(format!("{base}/api/proposals/mp_route/approve"))
            .json(&serde_json::json!({"signature": format!("0x{}", "11".repeat(65))}))
            .send()
            .await
            .unwrap();
        assert_ne!(r.status(), 200, "a garbage signature must never activate");
        let b: serde_json::Value = r.json().await.unwrap();
        assert_eq!(b["approved"], false, "{b}");
    }
}

/// The limiter throttles what it can protect and never the owner's way out.
///
/// - approve: definitive signature failures (absent/malformed) are counted per
///   source and eventually 429; a well-formed signature still reaches the
///   verifier after 100 prior failures, so a valid signature is always served.
/// - deactivate: no limit at all.
/// - the tokenless reads are limited.
#[tokio::test(flavor = "multi_thread")]
async fn the_limiter_throttles_garbage_not_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    // Owners readable and on record, so the verifier is what answers.
    let rpc = owners_stub_rpc().await;
    let (port, _token, indexer, _ctx) = boot_with_rpc(dir.path(), &rpc).await;
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "mp_limit".into(),
            machine: "demo".into(),
            mandate_toml: MANDATE_V1.into(),
            diff_json: "{\"changes\":[],\"loosenings\":[],\"tightenings\":[]}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();

    // 100 definitive failures (malformed hex) — the budget (30/min) trips.
    let mut saw_429 = false;
    for _ in 0..100 {
        let r = client
            .post(format!("{base}/api/proposals/mp_limit/approve"))
            .json(&serde_json::json!({"signature": "0xnothex"}))
            .send()
            .await
            .unwrap();
        if r.status() == 429 {
            saw_429 = true;
        }
    }
    assert!(saw_429, "definitive garbage must trip the limiter");

    // A well-formed signature after 100 failures still reaches the verifier: the
    // response is the verifier's refusal, never the limiter's 429.
    let r = client
        .post(format!("{base}/api/proposals/mp_limit/approve"))
        .json(&serde_json::json!({"signature": format!("0x{}", "ab".repeat(65))}))
        .send()
        .await
        .unwrap();
    assert_ne!(
        r.status(),
        429,
        "a well-formed signature must never be throttled"
    );
    assert_eq!(r.status(), 403, "it reaches the verifier");

    // The stop button never rate-limits: 100 hostile posts are each answered by
    // the route's own logic (here 422 no_global_mandate), none by the limiter.
    for _ in 0..100 {
        let r = client
            .post(format!("{base}/api/global-mandate/deactivate"))
            .json(&serde_json::json!({"signature": "0xgarbage"}))
            .send()
            .await
            .unwrap();
        assert_ne!(
            r.status(),
            429,
            "deactivate is the owner's way to STOP the agent — it always answers"
        );
        assert_eq!(r.status(), 422);
    }

    // The unauthenticated reads are limited.
    let mut read_429 = false;
    for _ in 0..100 {
        let r = client
            .get(format!("{base}/api/proposed_mandate"))
            .send()
            .await
            .unwrap();
        if r.status() == 429 {
            read_429 = true;
            break;
        }
    }
    assert!(read_429, "the tokenless read must be rate-limited");
}

/// The wizard's rail endpoint, checked against the contract's own parser: every
/// answer round-trips through the scoped transport parser used by the SPA adapter
/// (or Envelope::from_wire for unscoped refusals), which refuse consumer-only
/// outcomes and any input key their own output does not carry.
#[tokio::test]
async fn the_wizard_rail_answers_only_in_envelopes_the_contracts_parser_accepts() {
    use orbit_mcp::onboard::envelope::{Envelope, PATH};
    use orbit_mcp::onboard::quick_setup::{QuickSetupState, Receipt, Store};

    let dir = tempfile::tempdir().unwrap();
    let (port, token, _indexer, ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();

    // The path is the contract's, not a literal retyped here.
    let url = format!("{base}{PATH}");

    let r = client.get(&url).send().await.unwrap();
    assert_eq!(
        r.status(),
        401,
        "the rail discloses setup state and must be token-gated"
    );

    // A configured chain with a dead RPC is the canonical could-not-observe case
    // and must still produce a rail: labels, authority and the reader's own
    // receipts. Bind this fixture's own setup receipt and explicit destination, as
    // the production route requires before exposing chain-keyed setup state.
    let safe = ctx.settings.machines["demo"].safe;
    Store::new(dir.path().join("quick-setup"))
        .put(&Receipt {
            chain: "mainnet".into(),
            state: QuickSetupState::SafeDeployed,
            predicted: None,
            actual: Some(safe),
            inputs: None,
            expected_owners: None,
            detail: Default::default(),
        })
        .unwrap();
    let scope = serde_json::json!({"destination_safe":"demo", "expected_destination_safe":safe, "expected_destination_chain_id":1}).to_string();
    let r = client
        .get(&url)
        .query(&[("chain", "mainnet"), ("setup_scope", scope.as_str())])
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let scoped =
        orbit_mcp::onboard::envelope::ScopedEnvelope::from_wire(&body).unwrap_or_else(|e| {
            panic!("the endpoint emitted a scoped envelope its own consumer refuses: {e}\n{body}")
        });
    assert_eq!(scoped.setup_scope.safe.as_deref(), Some("demo"));
    assert_eq!(scoped.setup_scope.address, Some(safe));
    assert_eq!(scoped.setup_scope.chain_id, 1);
    match scoped.envelope {
        Envelope::Rail { chain, rail } => {
            assert_eq!(chain, "mainnet");
            assert!(
                !rail.stages.is_empty(),
                "an empty rail renders as a finished-looking page for a setup that never started"
            );
            rail.validate()
                .expect("the endpoint emitted a rail that fails the contract it just checked");
        }
        other => panic!("a configured chain with an unreachable RPC answered {other:?}"),
    }

    // A refusal about a chain is an envelope too, and names a different next
    // move: asking again never helps, so it is not `could_not_observe`.
    let r = client
        .get(format!("{url}?chain=not-a-chain"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        422,
        "a refusal must still carry a parseable body"
    );
    let body: serde_json::Value = r.json().await.unwrap();
    let env = Envelope::from_wire(&body)
        .unwrap_or_else(|e| panic!("the refusal is not a valid envelope: {e}\n{body}"));
    assert!(
        matches!(env, Envelope::NotAddressable { .. }),
        "an unconfigured chain answered {env:?}"
    );

    // A request naming no chain is deliberately not an envelope: every outcome
    // carries a non-empty `chain` because every outcome is an answer about one,
    // and the contract's parser refuses an empty `chain`.
    let r = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        400,
        "a request naming no chain is a bad request"
    );
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(
        Envelope::from_wire(&body).is_err(),
        "this body must NOT pass as an envelope — the vocabulary presupposes a chain, and an \
         envelope here could only be built by inventing one: {body}"
    );
    assert!(
        body["error"].as_str().is_some_and(|e| e.contains("chain")),
        "the reader is refused without being told what was missing: {body}"
    );
}

/// A failed G1 signature verification charges the limiter (well-formed wrong
/// signatures are the brute-force shape; undecodable pastes are benign). On
/// exhaustion the limiter speaks, not the signature, so the response does not
/// invite trying again.
#[tokio::test(flavor = "multi_thread")]
async fn repeated_wrong_g1_signatures_exhaust_the_limiter() {
    let dir = tempfile::tempdir().unwrap();
    // An RPC that answers the Safe's owners: the signature is genuinely wrong.
    let rpc = owners_stub_rpc().await;
    let (port, token, indexer, _ctx) = boot_with_rpc(dir.path(), &rpc).await;
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();

    let now = chrono::Utc::now().timestamp();
    let g1_toml = r#"
[mandate]
schema = "g1"
version = 1
safes = ["demo"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20
max_protocol_concentration_pct = 40

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#;
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "gp_limit".into(),
            machine: orbit_mcp::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
            mandate_toml: g1_toml.into(),
            diff_json: "{}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();

    // The probe for count-first (below): a second G1 proposal that parses and
    // serves a message, then refuses inside the activation flow (it governs a safe
    // this host does not run, so `authorizing_safe_for` refuses and the handler
    // maps that to 422 without charging the limiter). That non-charging arm is
    // the only way to tell the two mechanisms apart.
    let unconfigured_toml =
        g1_toml.replace(r#"safes = ["demo"]"#, r#"safes = ["not_on_this_host"]"#);
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "gp_unconfigured".into(),
            machine: orbit_mcp::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
            mandate_toml: unconfigured_toml,
            diff_json: "{}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();

    // Well-formed hex, wrong signature: the brute-force shape. The limiter is 30
    // definitive failures per 60s window per source.
    let mut statuses = Vec::new();
    for _ in 0..33 {
        let r = client
            .post(format!("{}/api/proposals/gp_limit/approve", base))
            .bearer_auth(token.trim())
            .json(&serde_json::json!({ "signature": format!("0x{}", "ab".repeat(65)) }))
            .send()
            .await
            .unwrap();
        statuses.push(r.status().as_u16());
        if r.status().as_u16() == 429 {
            let body: serde_json::Value = r.json().await.unwrap();
            assert_eq!(body["error"], "rate_limited");
            // The limiter speaks; the signature does not.
            assert!(
                !body.to_string().contains("signature"),
                "on exhaustion the operative fact is the window, not the paste: {body}"
            );
            break;
        }
    }
    assert!(
        statuses.contains(&403),
        "the pre-exhaustion refusals are the signature's own: {statuses:?}"
    );
    assert_eq!(
        *statuses.last().unwrap(),
        429,
        "repeated wrong signatures must exhaust the limiter: {statuses:?}"
    );

    // No oracle at exhaustion: once the window is spent, every paste gets the
    // limiter's one response (byte-identical bodies) and verification never runs
    // (count-first).
    let mut bodies = Vec::new();
    for (proposal, sig) in [
        // Same class, different bytes.
        ("gp_limit", format!("0x{}", "ab".repeat(65))),
        ("gp_limit", format!("0x{}", "cd".repeat(65))),
        // A different refusal class (undecodable hex, which below the limit answers
        // 422 in its own words) must be the same bytes as the rest at the limit.
        ("gp_limit", "0xzz".to_string()),
        // Count-first: this proposal's own refusal is never charged, so with the
        // pre-gate present it answers 429 like everything else; without it the
        // activation flow runs and this answers 422.
        ("gp_unconfigured", format!("0x{}", "ab".repeat(65))),
    ] {
        let r = client
            .post(format!("{}/api/proposals/{}/approve", base, proposal))
            .bearer_auth(token.trim())
            .json(&serde_json::json!({ "signature": sig }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status().as_u16(),
            429,
            "at exhaustion every paste gets the limiter's one answer, including \
             the never-charged refusal class ({proposal})"
        );
        bodies.push(r.text().await.unwrap());
    }
    for (i, body) in bodies.iter().enumerate() {
        assert_eq!(
            &bodies[0], body,
            "at exhaustion the response must depend on neither the paste nor \
             the document (arm {i})"
        );
    }
}

/// A dead RPC is not the signature's fault: the owners cannot be read, so
/// the refusal is the retryable 422 `owners_unreadable` and the limiter is
/// never charged, however many times the owner retries.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_owner_set_never_exhausts_the_g1_limiter() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, _ctx) = boot(dir.path()).await; // RPC is dead
    let base = format!("http://127.0.0.1:{}", port);
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "gp_dead".into(),
            machine: orbit_mcp::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
            mandate_toml: LIFECYCLE_G1.into(),
            diff_json: "{}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();
    for i in 0..35 {
        let r = client
            .post(format!("{}/api/proposals/gp_dead/approve", base))
            .bearer_auth(token.trim())
            .json(&serde_json::json!({ "signature": format!("0x{}", "ab".repeat(65)) }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 422, "attempt {i}");
        let v: serde_json::Value = r.json().await.unwrap();
        assert_eq!(v["error"], "owners_unreadable", "{v}");
        assert_eq!(v["retryable"], true, "{v}");
    }
}

const LIFECYCLE_G1: &str = r#"
[mandate]
schema = "g1"
version = 4
safes = ["demo"]
[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20
[global.caps]
per_tx = "500"
daily_deployment = "2000"
[global.review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#;

#[tokio::test(flavor = "multi_thread")]
async fn proposal_lifecycle_rejection_and_completed_retry() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();
    for (id, status, expires) in [
        ("pending", "pending", now + 60),
        ("expired", "pending", now - 1),
        ("activated", "activated", now - 1),
        ("superseded", "superseded", now + 60),
    ] {
        indexer
            .lock()
            .unwrap()
            .insert_proposal(&MandateProposal {
                id: id.into(),
                machine: "*global*".into(),
                mandate_toml: LIFECYCLE_G1.into(),
                diff_json: "{}".into(),
                created_unix: now - 10,
                expires_unix: expires,
                status: status.into(),
            })
            .unwrap();
    }
    assert_eq!(
        client
            .post(format!("{base}/api/proposals/pending/reject"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_proposal("pending")
            .unwrap()
            .unwrap()
            .status,
        "pending"
    );
    for (id, code, outcome) in [
        ("pending", 200, "rejected"),
        ("pending", 200, "rejected"),
        ("expired", 409, "expired"),
        ("activated", 409, "activated"),
        ("superseded", 409, "superseded"),
        ("missing", 404, "unknown"),
    ] {
        let response = client
            .post(format!("{base}/api/proposals/{id}/reject"))
            .bearer_auth(token.trim())
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), code);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body: serde_json::Value = response.json().await.unwrap();
        assert_eq!(body["outcome"], outcome);
        assert_eq!(body["rejected"], code == 200);
    }
    for _ in 0..2 {
        let response = client
            .post(format!("{base}/api/proposals/activated/approve"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body: serde_json::Value = response.json().await.unwrap();
        assert_eq!(body["outcome"], "already_approved");
        assert_eq!(body["schema"], "g1");
        assert_eq!(body["version"], 4);
        assert_eq!(body["safes"], serde_json::json!(["demo"]));
        assert!(body["current_global_version"].is_null());
    }
    // Historical success does not re-activate a no-longer-current mandate.
    assert!(ctx.mandates.active_global().is_none());
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_proposal("activated")
            .unwrap()
            .unwrap()
            .status,
        "activated"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn proposal_lifecycle_storage_failure_is_not_empty_or_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _indexer, _ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    rusqlite::Connection::open(dir.path().join("t.db"))
        .unwrap()
        .execute("DROP TABLE mandate_proposals", [])
        .unwrap();
    for path in [
        "/api/pending",
        "/api/proposed_mandate",
        "/api/proposals/missing",
    ] {
        let response = client
            .get(format!("{base}{path}"))
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 503);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body: serde_json::Value = response.json().await.unwrap();
        assert_eq!(body["error"], "pending_state_unavailable");
        assert!(body.get("proposals").is_none());
    }
    for action in ["approve", "reject"] {
        let response = client
            .post(format!("{base}/api/proposals/missing/{action}"))
            .bearer_auth(token.trim())
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 503);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn proposal_record_terminal_origin_auth_and_interrupted_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, ctx) = boot(dir.path()).await;
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    let now = chrono::Utc::now().timestamp();
    let proposal = MandateProposal {
        id: "record".into(),
        machine: "demo".into(),
        mandate_toml: MANDATE_V1.into(),
        diff_json: "{}".into(),
        created_unix: now,
        expires_unix: now + 60,
        status: "pending".into(),
    };
    indexer
        .lock()
        .unwrap()
        .insert_scoped_proposal(&proposal, "owner_console", &serde_json::json!([{"safe":"demo","chain":"mainnet","chain_id":1,"safe_address":ctx.settings.machines["demo"].safe.to_checksum(None),"module":ctx.settings.machines["demo"].module.to_checksum(None)}]).to_string())
        .unwrap();
    let unauth = client
        .get(format!("{base}/api/proposals/record"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    assert_eq!(unauth.headers()["cache-control"], "no-store");
    let read = || {
        client
            .get(format!("{base}/api/proposals/record"))
            .bearer_auth(token.trim())
    };
    let body: serde_json::Value = read().send().await.unwrap().json().await.unwrap();
    assert_eq!(body["proposal"]["origin"], "owner_console");
    assert_eq!(body["proposal"]["scope_matches"], true);
    assert_eq!(body["proposal"]["scope_current"][0]["safe"], "demo");
    assert_eq!(
        client
            .get(format!("{base}/api/proposals/missing"))
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    // Simulated interruption AFTER a stamped write but BEFORE terminal status.
    let mut doc = orbit_mcp::policy::mandate::parse_mandate(MANDATE_V1).unwrap();
    doc.mandate.activated_at = Some("2026-09-12T00:00:00Z".into());
    let after = toml::to_string_pretty(&doc).unwrap();
    indexer
        .lock()
        .unwrap()
        .begin_proposal_activation(
            &proposal,
            None,
            &after,
            "approved",
            now,
            &ctx.mandates.mandate_path("demo").unwrap().to_string_lossy(),
        )
        .unwrap();
    let before: serde_json::Value = read().send().await.unwrap().json().await.unwrap();
    assert_eq!(before["proposal"]["activation"]["state"], "not_committed");
    ctx.mandates.activate("demo", &doc).unwrap();
    let body: serde_json::Value = read().send().await.unwrap().json().await.unwrap();
    assert_eq!(body["proposal"]["status"], "activating");
    assert_eq!(
        body["proposal"]["activation"]["state"],
        "committed_record_pending"
    );
    assert!(body["proposal"].get("message_to_sign").is_none());
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_proposal("record")
            .unwrap()
            .unwrap()
            .status,
        "activating",
        "GET must not repair or activate"
    );
    let pending: serde_json::Value = client
        .get(format!("{base}/api/pending"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        pending["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "record")
    );
    let retry: serde_json::Value = client
        .post(format!("{base}/api/proposals/record/approve"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(retry["outcome"], "already_approved");
    let body: serde_json::Value = read().send().await.unwrap().json().await.unwrap();
    assert_eq!(body["proposal"]["status"], "approved");
    assert_eq!(body["proposal"]["origin"], "owner_console");
    let events = indexer
        .lock()
        .unwrap()
        .events_between("demo", 0, 1, 20)
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.tx_hash == "mandate:MandateActivated:record")
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn proposal_record_recovery_conflict_never_overwrites_policy() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, ctx) = boot(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    let p = MandateProposal {
        id: "conflict".into(),
        machine: "demo".into(),
        mandate_toml: MANDATE_V1.into(),
        diff_json: "{}".into(),
        created_unix: now,
        expires_unix: now + 60,
        status: "pending".into(),
    };
    indexer.lock().unwrap().insert_proposal(&p).unwrap();
    indexer
        .lock()
        .unwrap()
        .begin_proposal_activation(
            &p,
            None,
            "intended",
            "approved",
            now,
            &ctx.mandates.mandate_path("demo").unwrap().to_string_lossy(),
        )
        .unwrap();
    let path = ctx.mandates.mandate_path("demo").unwrap();
    std::fs::write(&path, "different").unwrap();
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}/api/proposals/conflict");
    let body: serde_json::Value = client
        .get(&base)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["proposal"]["origin"], "unknown_legacy");
    assert_eq!(body["proposal"]["activation"]["state"], "conflict");
    assert_eq!(
        client
            .post(format!("{base}/approve"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "different");
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_proposal("conflict")
            .unwrap()
            .unwrap()
            .status,
        "activation_conflict"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn proposal_lifecycle_rechecks_after_waiting_for_mutation_lock() {
    let dir = tempfile::tempdir().unwrap();
    let (port, _token, indexer, ctx) = boot(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&MandateProposal {
            id: "racing".into(),
            machine: "*global*".into(),
            mandate_toml: LIFECYCLE_G1.into(),
            diff_json: "{}".into(),
            created_unix: now,
            expires_unix: now + 60,
            status: "pending".into(),
        })
        .unwrap();
    let guard = ctx.send_lock.lock().await;
    let request = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/api/proposals/racing/approve"
            ))
            .json(&serde_json::json!({"signature":format!("0x{}", "11".repeat(65))}))
            .send()
            .await
            .unwrap()
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert!(!request.is_finished());
    indexer
        .lock()
        .unwrap()
        .reject_proposal("racing", now)
        .unwrap();
    drop(guard);
    let response = request.await.unwrap();
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["outcome"], "rejected");
    assert_eq!(body["approved"], false);
    assert!(ctx.mandates.active_global().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_utf8_and_private_add_chain_context_contract() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let client = reqwest::Client::new();
    for path in ["/", "/proposed_mandate"] {
        let response = client
            .get(format!("http://127.0.0.1:{port}{path}"))
            .send()
            .await
            .unwrap();
        assert!(
            response.headers()["content-type"]
                .to_str()
                .unwrap()
                .to_lowercase()
                .contains("charset=utf-8")
        );
        let bytes = response.bytes().await.unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        let head = html.split("</head>").next().unwrap().to_lowercase();
        assert!(head.contains("charset=\"utf-8\"") || head.contains("charset=utf-8"));
    }
    let url = format!("http://127.0.0.1:{port}/api/console/get_add_chain_context");
    let args = serde_json::json!({"source_safe":"demo","expected_source_safe":"0x0000000000000000000000000000000000000001","expected_source_chain_id":1,"chain":"base","return_to":"manage_networks"});
    let refused = client.post(&url).json(&args).send().await.unwrap();
    assert_eq!(refused.status(), 401);
    assert_eq!(refused.headers()["cache-control"], "no-store");
    let response = client
        .post(&url)
        .bearer_auth(token.trim())
        .json(&args)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let context: serde_json::Value = response.json().await.unwrap();
    assert_eq!(context["source"]["owner_provenance"], "unavailable");
    assert_eq!(context["destination"]["chain"], "base");
    assert_eq!(context["destination"]["current_verified"], false);
    let malformed = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert!(malformed.status().is_client_error());
    assert_eq!(malformed.headers()["cache-control"], "no-store");
    assert!(!dir.path().join("quick-setup").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_safe_service_key_settings_are_private_guarded_and_revision_bound() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot_with_owner(dir.path()).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/api/settings/safe-service");
    let payload = serde_json::json!({"action":"set","revision":"absent","origin":"https://api.safe.global","api_key":"DISPOSABLE-OWNER-TEST"});
    for method in [reqwest::Method::GET, reqwest::Method::POST] {
        let res = client
            .request(method, &url)
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401);
        assert_eq!(res.headers()["cache-control"], "no-store");
    }
    let res = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["cache-control"], "no-store");
    let initial: serde_json::Value = res.json().await.unwrap();
    assert_eq!(initial["configured"], false);
    assert!(!dir.path().join("safe-service").exists());
    for supplied_origin in [None, Some("https://elsewhere.example")] {
        let req = client.post(&url).bearer_auth(token.trim()).json(&payload);
        let req = if let Some(value) = supplied_origin {
            req.header("origin", value)
        } else {
            req
        };
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), 403);
        assert_eq!(res.headers()["cache-control"], "no-store");
    }
    // DIA-3418: the same origin and the token alone save nothing.
    let res = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    assert_eq!(
        res.json::<serde_json::Value>().await.unwrap()["code"],
        "owner_signature_required"
    );
    assert!(!dir.path().join("safe-service").exists());
    let path = "/api/settings/safe-service";
    let res = owner_sign::post_as_owner(&client, &origin, &token, path, &payload.to_string()).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["cache-control"], "no-store");
    let body = res.text().await.unwrap();
    assert!(!body.contains("DISPOSABLE"));
    assert!(!body.contains("api_key"));
    let saved: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(saved["configured"], true);
    assert_eq!(saved["verification"], "not_checked");
    let stale =
        owner_sign::post_as_owner(&client, &origin, &token, path, &payload.to_string()).await;
    assert_eq!(stale.status(), 422);
    assert_eq!(stale.headers()["cache-control"], "no-store");
    for body in ["{".to_string(), "x".repeat(8193)] {
        let res = client
            .post(&url)
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert!(res.status().is_client_error());
        assert_eq!(res.headers()["cache-control"], "no-store");
        assert!(!res.text().await.unwrap().contains("DISPOSABLE"));
    }
    let remove = serde_json::json!({"action":"remove","revision":saved["revision"]}).to_string();
    let removed = owner_sign::post_as_owner(&client, &origin, &token, path, &remove).await;
    assert_eq!(removed.status(), 200);
    let removed: serde_json::Value = removed.json().await.unwrap();
    assert_eq!(removed["configured"], false);
    assert_ne!(removed["revision"], initial["revision"]);
    assert!(
        !std::fs::read_to_string(dir.path().join("safe-service/credential.json"))
            .unwrap()
            .contains("DISPOSABLE")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_watchdog_settings_require_exact_scope_origin_and_revision() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, ctx) = boot_with_owner(dir.path()).await;
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/api/settings/watchdog");
    let query =
        "safe=demo&expected_safe=0x0000000000000000000000000000000000000001&expected_chain_id=1";
    let client = reqwest::Client::new();
    for method in [reqwest::Method::GET, reqwest::Method::POST] {
        let r = client
            .request(method, &url)
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);
        assert_eq!(r.headers()["cache-control"], "no-store");
    }
    let guardian_path = orbit_mcp::settings::guardian_keystore_path(dir.path());
    orbit_mcp::perms::write_private(
        &guardian_path,
        br#"{"address":"0000000000000000000000000000000000000003"}"#,
    )
    .unwrap();
    let get = || {
        client
            .get(format!("{url}?{query}"))
            .bearer_auth(token.trim())
    };
    let initial = get().send().await.unwrap();
    assert_eq!(initial.status(), 200);
    assert_eq!(initial.headers()["cache-control"], "no-store");
    assert_eq!(
        initial.json::<serde_json::Value>().await.unwrap()["configured"],
        false
    );
    assert!(!dir.path().join("watchdog-runtime").exists());
    let m = &ctx.settings.machines["demo"];
    let bytes = orbit_mcp::onboard::working_kit::render_watchdog_toml(
        &ctx.settings.rpc_urls,
        &[("demo".into(), m.chain.clone(), m.module, m.safe)],
        &guardian_path,
    )
    .into_bytes();
    let path = orbit_mcp::watchdog_runtime::directory(dir.path()).join("watchdog.toml");
    orbit_mcp::watchdog_config::save(&path, &bytes).unwrap();
    let payload = serde_json::json!({"identity":{"safe":"demo","expected_safe":m.safe,"expected_chain_id":1},
        "revision":orbit_mcp::watchdog_runtime::digest(&bytes),"settings":{"poll_interval_s":5,"bleed_threshold":0.6,
        "window_cooldown_multiple":20,"max_bleeding_actions":4,"max_window_loss":null}});
    let r = client
        .post(&url)
        .bearer_auth(token.trim())
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(r.headers()["cache-control"], "no-store");
    // DIA-3418: the owner's signature when this change protects less; none when it doesn't.
    let post = |value: serde_json::Value| {
        let (client, origin, token) = (client.clone(), origin.clone(), token.clone());
        async move {
            owner_sign::post_as_owner(
                &client,
                &origin,
                &token,
                "/api/settings/watchdog",
                &value.to_string(),
            )
            .await
        }
    };
    let mut wrong = payload.clone();
    wrong["identity"]["expected_chain_id"] = serde_json::json!(8453);
    assert_eq!(post(wrong).await.status(), 422);
    assert_eq!(orbit_mcp::watchdog_config::read(&path).unwrap(), bytes);
    let r = post(payload.clone()).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["cache-control"], "no-store");
    let body = r.text().await.unwrap();
    assert!(
        !body.contains("127.0.0.1"),
        "the connection never leaks: {body}"
    );
    assert!(!body.contains("guardian.json"));
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["settings"]["poll_interval_s"], 5);
    assert_eq!(value["healthy"], false);
    // A request for settings other than the saved ones is refused before any decision about a
    // signature is made on them (the check and the write see the same settings).
    let saved_now = orbit_mcp::watchdog_config::read(&path).unwrap();
    let r = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .header("content-type", "application/json")
        .body(payload.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["code"],
        "confirmation_changed"
    );
    assert_eq!(orbit_mcp::watchdog_config::read(&path).unwrap(), saved_now);
    let r = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .header("content-type", "application/json")
        .body("{".to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(r.headers()["cache-control"], "no-store");
}

#[tokio::test]
async fn bridge_refresh_requires_auth_origin_and_exact_review_and_preserves_pending() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, ctx) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}/api/console");
    let cfg = &ctx.settings.machines["demo"];
    let diagnostic = "RPC unavailable https://rpc.example/v2/syntheticCredential1234567890";
    let op = orbit_mcp::indexer::store::OperationRow {id:"refresh-http".into(),machine:"demo".into(),kind:"bridge".into(),status:"pending".into(),reason_code:None,reason:Some(diagnostic.into()),remediation:Some(diagnostic.into()),tx_hash:None,created_unix:1,updated_unix:1,detail_json:json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"mainnet","dest_chain":"base","dest_chain_id":8453,"input_token":cfg.safe,"output_token":cfg.safe,"input_amount":"50","min_output_amount":"50","output_amount":"50","recipient":cfg.safe,"sent_unix":1,"state":"sent","reason":diagnostic}).to_string()};
    indexer.lock().unwrap().record_operation(&op).unwrap();
    let client = reqwest::Client::new();
    let listed: Value = client
        .post(format!("{base}/list_operations"))
        .bearer_auth(token.trim())
        .json(&json!({"since":"0"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = listed.to_string();
    assert!(!text.contains("syntheticCredential"));
    // The private host is not shown either.
    assert!(!text.contains("rpc.example"));
    let args = listed["operations"][0]["bridge_refresh"].clone();
    assert_eq!(args["operation_id"], op.id);
    let url = format!("{base}/refresh_bridge_operation");
    assert_eq!(
        client.post(&url).json(&args).send().await.unwrap().status(),
        401
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(token.trim())
            .header("Origin", "https://untrusted.example")
            .json(&args)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let mut wrong = args.clone();
    wrong["expected_revision"] = json!(format!("0x{}", "0".repeat(64)));
    assert!(
        !client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&wrong)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let response = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("Origin", format!("http://127.0.0.1:{port}"))
        .json(&args)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["network_action"], "read_only");
    assert_eq!(body["operation"]["status"], "pending");
    assert_eq!(body["operation"]["id"], op.id);
    assert!(!body.to_string().contains("syntheticCredential"));
    let saved = indexer
        .lock()
        .unwrap()
        .get_operation(&op.id)
        .unwrap()
        .unwrap();
    let detail: orbit_mcp::bridges::PendingBridge =
        serde_json::from_str(&saved.detail_json).unwrap();
    assert!(detail.claim_tx.is_none() && detail.received_tx.is_none());
    // The review binds the row's meaning, not the bookkeeping a refresh re-saves,
    // so a pass that learned nothing leaves it valid (and still read-only)...
    let again = client
        .post(&url)
        .bearer_auth(token.trim())
        .json(&args)
        .send()
        .await
        .unwrap();
    assert_eq!(
        again.status(),
        200,
        "a replay after a no-news pass is accepted"
    );
    let again: Value = again.json().await.unwrap();
    assert_eq!(again["network_action"], "read_only");
    // ...but once the row's meaning changes, the old review is refused.
    let mut moved = indexer
        .lock()
        .unwrap()
        .get_operation(&op.id)
        .unwrap()
        .unwrap();
    let mut d: Value = serde_json::from_str(&moved.detail_json).unwrap();
    d["attestation_status"] = json!("complete");
    moved.detail_json = d.to_string();
    indexer.lock().unwrap().record_operation(&moved).unwrap();
    assert!(
        !client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&args)
            .send()
            .await
            .unwrap()
            .status()
            .is_success(),
        "a review of a changed operation is never accepted"
    );
}

/// The zero-friction browser guards on top of the owner token. A web page in the
/// owner's browser, or a DNS-rebound name, must not drive or read the local
/// owner page; the page itself (same origin, JSON) is unaffected.
#[tokio::test(flavor = "multi_thread")]
async fn cross_site_and_rebound_requests_are_refused_before_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let reset = format!("{base}/api/breaker/demo/reset");
    // A cross-origin POST (a malicious site's fetch or form) is refused.
    let r = client
        .post(&reset)
        .header("origin", "https://evil.example")
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = client
        .post(&reset)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // A form post (no preflight needed) is refused for its content type.
    let r = client
        .post(&reset)
        .header("content-type", "application/x-www-form-urlencoded")
        .body("a=b")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 415);
    let r = client
        .post(format!("{base}/api/recovery/download"))
        .header("content-type", "text/plain")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 415);
    // DNS rebinding: the right socket under another name is refused, for
    // reads too.
    for path in [
        "/api/pending",
        "/api/settings/safe-service",
        "/api/onboarding/artifact",
    ] {
        let r = client
            .get(format!("{base}{path}"))
            .header("host", format!("attacker.example:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{path}");
    }
    // The page itself: same origin, JSON. Accepted.
    let r = client
        .get(format!("{base}/api/pending"))
        .bearer_auth(token.trim())
        .header("origin", &base)
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = client
        .post(format!("{base}/api/console/health_check"))
        .bearer_auth(token.trim())
        .header("origin", format!("http://localhost:{port}"))
        .header("host", format!("localhost:{port}"))
        .header("sec-fetch-site", "same-origin")
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_ne!(r.status(), 403);
    assert_ne!(r.status(), 415);
    // No permissive CORS, ever.
    assert!(r.headers().get("access-control-allow-origin").is_none());
}

/// The guard fires on every non-open route of the table, and never on an open one.
#[tokio::test(flavor = "multi_thread")]
async fn the_guard_covers_every_route_in_the_table() {
    let dir = tempfile::tempdir().unwrap();
    let (port, _, _, _) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    for (method, path, exposure) in owner::ROUTES {
        let url = format!(
            "{base}{}",
            path.replace("{id}", "mp_route")
                .replace("{machine}", "demo")
                .replace("{action}", "get_onboarding_status")
        );
        let req = match *method {
            "GET" => client.get(&url),
            "POST" => client
                .post(&url)
                .header("content-type", "application/json")
                .body("{}"),
            "DELETE" => client
                .delete(&url)
                .header("content-type", "application/json")
                .body("{}"),
            m => panic!("unhandled method {m} in ROUTES"),
        };
        let status = req
            .header("sec-fetch-site", "cross-site")
            .header("sec-fetch-mode", "cors")
            .send()
            .await
            .unwrap()
            .status();
        if *exposure == owner::Exposure::Open {
            assert_ne!(status, 403, "{method} {path} is open");
        } else {
            assert_eq!(status, 403, "{method} {path} must be guarded");
        }
    }
}

/// A link opened from another site still opens the signing page; an SSH forward
/// to another local port still works; HEAD answers where GET does.
#[tokio::test(flavor = "multi_thread")]
async fn navigation_forwards_and_head_keep_working_under_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let r = client
        .get(format!("{base}/proposed_mandate"))
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("<html"));
    let r = client
        .get(format!("{base}/api/proposed_mandate"))
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "cors")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        403,
        "an API read from another site stays refused"
    );
    // `ssh -L 9000:localhost:<port>`: the browser says localhost:9000.
    let forwarded = |origin: &str| {
        client
            .post(format!("{base}/api/console/health_check"))
            .bearer_auth(token.trim())
            .header("host", "localhost:9000")
            .header("origin", origin.to_string())
            .header("sec-fetch-site", "same-origin")
            .header("content-type", "application/json")
            .body("{}")
    };
    let ok = forwarded("http://localhost:9000")
        .send()
        .await
        .unwrap()
        .status();
    assert!(ok != 403 && ok != 415, "{ok}");
    assert_eq!(
        forwarded("http://localhost:3000")
            .send()
            .await
            .unwrap()
            .status(),
        403,
        "another local port is another origin"
    );
    for path in ["/livez", "/proposed_mandate", "/"] {
        let r = client.head(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 200, "HEAD {path}");
    }
}

/// Owner pages send `Referrer-Policy: no-referrer`.
#[tokio::test(flavor = "multi_thread")]
async fn owner_pages_never_send_a_referrer() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    for path in ["/", "/proposed_mandate", "/api/pending", "/livez"] {
        let r = client
            .get(format!("{base}{path}"))
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.headers()
                .get("referrer-policy")
                .map(|v| v.to_str().unwrap()),
            Some("no-referrer"),
            "{path}"
        );
    }
}

/// The "owner downloaded this change's file" fact is recorded by the owner page
/// on a token-gated route, never by an agent tool. Unknown changes are refused;
/// nothing is recorded for them.
#[tokio::test(flavor = "multi_thread")]
async fn the_export_marker_is_an_owner_page_route() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let url = format!("http://127.0.0.1:{port}/api/onboarding/exported");
    let client = reqwest::Client::new();
    let body = serde_json::json!({"safe":"demo","safe_tx_hash":format!("0x{}","09".repeat(32))});
    let r = client.post(&url).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 401, "token-gated");
    let r = client
        .post(&url)
        .bearer_auth(token.trim())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409, "an unreviewed change is refused");
    assert!(orbit_mcp::tools::Service::tool_descriptor("record_owner_export").is_none());
}

/// Loss-check holds are readable behind the token (with how many only the owner
/// can lift) and the existing reset lifts only the holds, never the loss
/// observations; with nothing held the reset still refuses.
#[tokio::test(flavor = "multi_thread")]
async fn a_loss_check_hold_is_listed_and_the_owner_reset_lifts_only_the_holds() {
    use orbit_mcp::indexer::BleedObsRow;
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, _) = boot_with_owner(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let pending = || async {
        let r = client
            .get(format!("{base}/api/pending"))
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap();
        r.json::<Value>().await.unwrap()
    };
    let reset = || async {
        owner_sign::post_as_owner(&client, &base, &token, "/api/breaker/demo/reset", "{}").await
    };
    assert!(
        pending().await["breaker_holds"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(reset().await.status(), 422, "nothing held, nothing to lift");
    let now = chrono::Utc::now().timestamp();
    let row = |ts: i64, r: &str, kind: &str, detail: Value| BleedObsRow {
        machine: "demo".into(),
        ts_unix: ts,
        ref_id: r.into(),
        kind: kind.into(),
        realized_loss_raw: "0".into(),
        max_allowed_loss_raw: "0".into(),
        detail_json: detail.to_string(),
    };
    {
        let g = indexer.lock().unwrap();
        g.insert_bleed_observation(&row(now - 9, "swap1", "swap", json!({})))
            .unwrap();
        g.insert_bleed_observation(&row(
            now - 5,
            "r1",
            "unmeasured",
            json!({ "position_id": "7", "tx_block": 10 }),
        ))
        .unwrap();
        g.insert_bleed_observation(&row(
            now - 4,
            "r2",
            "unmeasured",
            json!({ "position_id": "8", "tx_block": 11, "owner_reset_only": true }),
        ))
        .unwrap();
    }
    let held = pending().await;
    assert_eq!(held["breaker_holds"][0]["machine"], "demo");
    assert_eq!(held["breaker_holds"][0]["positions"], 2);
    assert_eq!(held["breaker_holds"][0]["owner_only"], 1);
    // No token, no lift.
    let r = client
        .post(format!("{base}/api/breaker/demo/reset"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // DIA-3418: the token alone does not lift it either.
    let r = client
        .post(format!("{base}/api/breaker/demo/reset"))
        .bearer_auth(token.trim())
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(pending().await["breaker_holds"][0]["positions"], 2);
    assert_eq!(reset().await.status(), 200);
    assert!(
        pending().await["breaker_holds"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let left = indexer
        .lock()
        .unwrap()
        .bleed_observations_since("demo", 0)
        .unwrap();
    assert!(
        left.iter().any(|r| r.ref_id == "swap1"),
        "lifting a hold never clears loss observations"
    );
}

/// Console actions the page names on purpose although the console does not
/// serve them, each with the reason. An entry here must still be named by the
/// page and must not be served (both asserted), so the list cannot go stale.
const PAGE_NAMES_NOT_ON_THE_CONSOLE: &[(&str, &str)] = &[(
    "end_plan_gas_transfer",
    "an owner route of its own, so no agent tool can call it",
)];

/// Where the page hands a console action name on without spelling it: the
/// helpers themselves and the places that forward a caller's name. Every
/// other call must name its action in quotes, so the scan sees it.
const CONSOLE_NAME_FORWARDERS: &[(&str, &str)] = &[
    // `consoleCall` / `consoleCallRaw` are defined here: `/api/console/${tool}`.
    ("api.ts", "consoleCallRaw"),
    ("api.ts", "consoleCall"),
    // `optionalRead(action, …)` is defined here and calls `consoleCall(action, …)`.
    ("contracts/v015Client.ts", "optionalRead"),
    ("contracts/v015Client.ts", "consoleCall"),
    // `call:(tool,args)=>consoleCall(tool,args)`: planMove's `deps.call('…')` names it.
    ("console/Console.tsx", "consoleCall"),
];

/// The files that build `/api/console/${name}` from a variable, each the home
/// of a helper the scan reads calls to: `consoleCall` / `consoleCallRaw`, and
/// the setup transport's `tool`. `transport.ts` calls nothing: it compares a request's path with
/// the names in its own `PATIENT_READS`.
const CONSOLE_PATH_BUILDERS: &[&str] = &[
    "api.ts",
    "transport.ts",
    "wizard/productionSetupTransport.ts",
];

/// The first argument of a call whose name ends at `open` (the byte after the
/// helper's name): skips a type argument list (nested `<…>`, and the parens
/// of `import('./x')` inside it), then reads up to the first top-level `,` or
/// `)`. `None` when no call follows (a declaration, a property, a type).
fn first_call_argument(text: &str, open: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = open;
    if bytes.get(i) == Some(&b'<') {
        let mut depth = 0i32;
        while i < bytes.len() {
            match bytes[i] {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    if bytes.get(i) != Some(&b'(') {
        return None;
    }
    let start = i + 1;
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut j = start;
    while j < bytes.len() {
        let b = bytes[j];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None => match b {
                b'\'' | b'"' | b'`' => quote = Some(b),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' if depth > 0 => depth -= 1,
                b')' | b',' if depth == 0 => return Some(&text[start..j]),
                _ => {}
            },
        }
        j += 1;
    }
    None
}

/// Every action the page's source calls must be a registered action, or be
/// listed in [`PAGE_NAMES_NOT_ON_THE_CONSOLE`] with its reason. A call shape the
/// scan cannot read (a name it is not given in quotes) fails unless it is one of
/// [`CONSOLE_NAME_FORWARDERS`], so a new helper cannot hide a name.
#[test]
fn every_console_action_the_page_calls_is_registered() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "__tests__") {
                    continue;
                }
                walk(&p, out);
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("ts" | "tsx"))
                && !p.to_string_lossy().contains(".test.")
            {
                out.push(p);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/owner/web/src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    // Every helper that reaches `/api/console/<name>`: the api helpers, the setup
    // transport's `tool`, `optionalRead`, and the injected `call` / `deps.call`.
    let helper =
        regex::Regex::new(r"(?:\bdeps\.call|\b(?:consoleCallRaw|consoleCall|optionalRead|tool))\b")
            .unwrap();
    let quoted = regex::Regex::new(r#"['"`]([a-z_0-9]+)['"`]"#).unwrap();
    let direct = regex::Regex::new(r#"/api/console/([a-z_0-9]+)"#).unwrap();
    let mut seen: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mut unreadable = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        let rel = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let mut names: Vec<String> = direct
            .captures_iter(&text)
            .map(|c| c[1].to_string())
            .collect();
        // A file that builds the console path from a variable is a helper:
        // it must be one the scan reads calls to.
        if text.contains("/api/console/${") && !CONSOLE_PATH_BUILDERS.contains(&rel.as_str()) {
            unreadable.push(format!("{rel}: builds /api/console/${{…}} itself"));
        }
        for m in helper.find_iter(&text) {
            let Some(arg) = first_call_argument(&text, m.end()) else {
                continue;
            };
            // A ternary's condition is not a name: only its two branches are.
            // A quoted first argument is a name or a path, never a ternary.
            let literal = arg.trim_start().starts_with(['\'', '"', '`']);
            let arg = if literal {
                arg
            } else {
                arg.split_once('?').map_or(arg, |(_, branches)| branches)
            };
            let found: Vec<String> = quoted
                .captures_iter(arg)
                .map(|q| q[1].to_string())
                .collect();
            let path_like = literal && arg.contains('/');
            if found.is_empty()
                && !path_like
                && !CONSOLE_NAME_FORWARDERS
                    .iter()
                    .any(|(file, h)| *file == rel && *h == m.as_str())
            {
                unreadable.push(format!("{rel}: {}({})", m.as_str(), arg.trim()));
            }
            names.extend(found);
        }
        for name in names {
            seen.entry(name).or_default().push(rel.clone());
        }
    }
    assert!(
        unreadable.is_empty(),
        "console calls the scan cannot read (name the action in quotes, or list the forwarder): {unreadable:#?}"
    );
    for (name, files) in &seen {
        let served = owner::console::ConsoleAction::from_name(name).is_some();
        let excused = PAGE_NAMES_NOT_ON_THE_CONSOLE.iter().any(|(n, _)| n == name);
        assert!(
            served || excused,
            "{files:?} call console action `{name}`, which is not in CONSOLE_ACTIONS (the page would get a 404)"
        );
        assert!(
            !(served && excused),
            "`{name}` is served now: take it off PAGE_NAMES_NOT_ON_THE_CONSOLE"
        );
    }
    for (name, _) in PAGE_NAMES_NOT_ON_THE_CONSOLE {
        assert!(
            seen.contains_key(*name),
            "`{name}` is no longer called by the page: take it off PAGE_NAMES_NOT_ON_THE_CONSOLE"
        );
    }
    assert!(
        seen.contains_key("discard_setup_batch") && seen.contains_key("install_package"),
        "the scan no longer sees the setup transport's or planMove's calls; the pattern is stale"
    );
    assert!(
        seen.len() > 60,
        "the scan found only {} names; the pattern is stale",
        seen.len()
    );
}

/// The two Hyperliquid reads answer the signer state for a staged Safe,
/// token-gated and no-store like every console read.
#[tokio::test(flavor = "multi_thread")]
async fn hyperliquid_signer_reads_are_console_actions_with_the_console_guards() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot(dir.path()).await;
    let client = reqwest::Client::new();
    let args = serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1});
    for action in [
        "get_hyperliquid_signer_status",
        "get_hyperliquid_account_settings",
    ] {
        let url = format!("http://127.0.0.1:{port}/api/console/{action}");
        let refused = client.post(&url).json(&args).send().await.unwrap();
        assert_eq!(refused.status(), 401, "{action} must be token-gated");
        let response = client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&args)
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = response.text().await.unwrap();
        assert!(
            !body.contains("unknown console action"),
            "{action} is not registered: {status} {body}"
        );
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        if action == "get_hyperliquid_signer_status" {
            assert_eq!(status, 200, "{body}");
            assert!(
                json["state"].is_string(),
                "the signer state is returned: {body}"
            );
        } else {
            // A mainnet Safe: the tool's own plain refusal, not the console's 404.
            assert_eq!(status, 400, "{body}");
            assert!(
                json["error"].as_str().unwrap().contains("HyperEVM"),
                "{body}"
            );
        }
    }
}

/// DIA-3418: the agent can read the owner token, so the token alone must not approve. An
/// owner-signed request runs only with a Safe owner's signature over the question for exactly
/// that request, once. Reject stays one click.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_token_alone_cannot_approve_and_a_signature_fits_one_request_once() {
    let dir = tempfile::tempdir().unwrap();
    // A wallet Orbit keeps here, which is also (wrongly) an owner of the Safe: it never counts.
    let agent = alloy::signers::local::PrivateKeySigner::from_slice(&[0x33; 32]).unwrap();
    std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
    std::fs::write(
        dir.path().join("keystore/operator.json"),
        serde_json::json!({"address": format!("{:x}", agent.address())}).to_string(),
    )
    .unwrap();
    let owners = vec![owner_sign::owner(), agent.address()];
    let rpc = owner_sign::owners_rpc(owners.clone()).await;
    let (port, token, indexer, _) = boot_with(dir.path(), &rpc, &owners).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();
    for id in ["p_a", "p_b"] {
        indexer
            .lock()
            .unwrap()
            .insert_pending(&PendingConfirmation {
                id: id.into(),
                machine: "demo".into(),
                call_spec_json: r#"{"kind":"manage_position","mgmt_action":"aavev3.supply.USDC","mgmt_params":{"amount":"400000000"},"acct_action":null}"#.into(),
                summary_json: "{}".into(),
                sim_json: "{}".into(),
                reason: "above review line".into(),
                initiator: "agent".into(),
                created_unix: now,
                expires_unix: now + 3600,
                status: "pending".into(),
                result_json: None,
                mode: "explicit_approval".into(),
                resolve_after: None,
                target: "mainnet".into(),
            })
            .unwrap();
    }
    let status_of = |id: &str| {
        indexer
            .lock()
            .unwrap()
            .get_pending(id)
            .unwrap()
            .unwrap()
            .status
    };
    let approve = |id: &str, body: &str, proof: Option<String>| {
        let mut r = client
            .post(format!("{base}/api/confirmations/{id}/approve"))
            .bearer_auth(token.trim())
            .header("content-type", "application/json")
            .body(body.to_string());
        if let Some(p) = proof {
            r = r.header(owner_sign::HEADER, p);
        }
        r.send()
    };
    let code = |r: reqwest::Response| async move {
        let status = r.status().as_u16();
        let body: serde_json::Value = r.json().await.unwrap_or_default();
        (
            status,
            body["code"].as_str().unwrap_or_default().to_string(),
        )
    };
    let path = |id: &str| format!("/api/confirmations/{id}/approve");

    // The token alone: refused before the handler, nothing changes.
    let r = approve("p_a", "{}", None).await.unwrap();
    assert_eq!(code(r).await, (403, "owner_signature_required".to_string()));
    assert_eq!(status_of("p_a"), "pending");

    // The question names the one action in plain words, and the public signing link carries it.
    let q = owner_sign::begin(&client, &base, &token, &path("p_a"), "{}")
        .await
        .unwrap();
    let message = q["message_to_sign"].as_str().unwrap();
    assert!(message.contains("Step: review-approval"), "{message}");
    assert!(
        message.contains("Approve one action on your Safe"),
        "{message}"
    );
    assert!(
        q["signing_link"].as_str().unwrap().contains("/sign#"),
        "{q}"
    );

    // A wallet that does not control the Safe.
    let stranger = alloy::signers::local::PrivateKeySigner::from_slice(&[0x22; 32]).unwrap();
    let r = approve("p_a", "{}", Some(owner_sign::answer(&q, &stranger)))
        .await
        .unwrap();
    assert_eq!(code(r).await, (403, "owner_signature_invalid".to_string()));
    assert_eq!(status_of("p_a"), "pending");

    // The agent's own wallet, even listed as an owner.
    let r = approve("p_a", "{}", Some(owner_sign::answer(&q, &agent)))
        .await
        .unwrap();
    assert_eq!(code(r).await, (403, "operator_signature".to_string()));
    assert_eq!(status_of("p_a"), "pending");

    // The owner's answer for one review never approves another.
    let for_a = owner_sign::answer(&q, &owner_sign::owner_signer());
    let r = approve("p_b", "{}", Some(for_a.clone())).await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(status_of("p_b"), "pending");
    // Nor the same review with another body.
    let r = approve("p_a", r#"{"x":1}"#, Some(for_a.clone()))
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(status_of("p_a"), "pending");

    // Positive control: the owner's answer for exactly this request reaches the handler (which
    // then runs the action; this offline fixture cannot, so the handler answers, not the gate).
    let r = approve("p_a", "{}", Some(for_a.clone())).await.unwrap();
    let (_, c) = code(r).await;
    assert_ne!(c, "owner_signature_required");
    assert_ne!(c, "owner_signature_invalid");
    // A second use of that answer is refused (the question is used up, or the review is gone).
    let r = approve("p_a", "{}", Some(for_a)).await.unwrap();
    assert!(matches!(r.status().as_u16(), 403 | 409), "{}", r.status());

    // Reject stays one click: it only reduces risk.
    let r = client
        .post(format!("{base}/api/confirmations/p_b/reject"))
        .bearer_auth(token.trim())
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_ne!(status_of("p_b"), "pending");
}

/// DIA-3418: every POST is classified. A POST that runs on the token alone is one of the listed
/// safer, neutral or separately signed actions; anything else is owner-signed, so a new route
/// left off this list fails here until someone decides.
#[test]
fn every_post_is_owner_signed_unless_listed_as_token_only() {
    const TOKEN_ONLY: &[&str] = &[
        // Neutral: a name the page shows.
        "/api/settings/safe/{machine}/label",
        // Its own wallet signature over the wallets record, checked in the handler.
        "/api/settings/safe/{machine}/wallets/confirm",
        // Prepares Safe transactions the owner signs in the Safe app.
        "/api/settings/module/{machine}",
        // Safer: rejecting or objecting.
        "/api/confirmations/{id}/reject",
        "/api/proposals/{id}/reject",
        // Setup steps the owner's own setup signature or file download covers.
        "/api/onboarding/finalize",
        "/api/onboarding/exported",
        "/api/onboarding/protection-ack",
        "/api/setup/module-cooldown",
        "/api/onboarding/base-gas-top-up/confirm",
        "/api/onboarding/setup-approval/question",
        "/api/onboarding/setup-approval/approve",
        // Billing: the access code, checkout (paid from the owner's wallet), renewal (signed).
        "/api/owner/access-code",
        "/api/owner/checkout",
        "/api/owner/renewal-consent",
        // Runs agent tools, which apply their own class-A gates.
        "/api/console/{action}",
        // Only ever stops Orbit from sending gas to a network; handing it back needs the plan's approval.
        "/api/console/end_plan_gas_transfer",
        // Pause and resume: the agent can resume itself from chat, so gating the page adds nothing.
        "/api/owner/agent",
        "/api/owner/agent/onchain",
        // The question for an owner-signed request; nothing changes.
        "/api/owner-sign/begin",
        // DIA-3417: a notice the owner chose to see goes away; an alert never does.
        "/api/hyperliquid/{machine}/notice-seen",
        // Stop for good: builds a Safe step that waits for the owner's approval in the Safe app,
        // or reads back after it; nothing changes without that approval.
        "/api/owner/stop-for-good",
    ];
    let mut unexpected = Vec::new();
    for (method, path, exposure) in owner::ROUTES {
        if *method != "POST" {
            continue;
        }
        match exposure {
            owner::Exposure::OwnerSigned(_) => {
                assert!(
                    !TOKEN_ONLY.contains(path),
                    "{path} is listed as token-only but is owner-signed"
                );
            }
            owner::Exposure::SignatureGated => {}
            _ if TOKEN_ONLY.contains(path) => {}
            _ => unexpected.push(*path),
        }
    }
    assert!(
        unexpected.is_empty(),
        "POST routes that run on the token alone without a decision: {unexpected:?}"
    );
    for signed in [
        "/api/confirmations/{id}/approve",
        "/api/breaker/{machine}/reset",
        "/api/recovery/download",
        "/api/recovery/acknowledge",
        "/api/settings/rpcs",
        "/api/settings/safe-service",
        "/api/settings/watchdog",
        "/api/settings/guardian/{machine}",
        "/api/hyperliquid/{machine}/resume",
        "/api/hyperliquid/{machine}/self-trading",
        "/api/onboarding/set-aside-wallets",
        "/api/onboarding/funding-plan/approve",
        "/api/self-update",
        "/api/owner/activity/dismiss",
    ] {
        assert!(
            owner::ROUTES.iter().any(|(m, p, e)| *m == "POST"
                && *p == signed
                && matches!(e, owner::Exposure::OwnerSigned(_))),
            "{signed} must need the owner's signature"
        );
    }
}

/// DIA-3418 (owner decision, 11 Dec): once a Safe is set up, any change to a network's connection
/// list on the page needs the owner's wallet, an added fallback included, as in chat: a token-only
/// add would be recorded as approved. Before any Safe exists, adding one stays one click.
#[tokio::test(flavor = "multi_thread")]
async fn adding_a_connection_needs_the_owner_once_a_safe_is_set_up() {
    for safe_set_up in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (port, token, _, _) = boot_with_owner_and_config_file(dir.path(), safe_set_up).await;
        let client = reqwest::Client::new();
        let origin = format!("http://127.0.0.1:{port}");
        let url = format!("{origin}/api/settings/rpcs");
        let overview: serde_json::Value = client
            .get(&url)
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let revision = overview["revision"].as_str().unwrap().to_string();
        let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        let fallback = owner_sign::owners_rpc(vec![owner_sign::owner()]).await;
        let added = client
            .post(&url)
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .json(&serde_json::json!({"chain":"mainnet","endpoints":[{"retain_index":0},fallback],"revision":revision}))
            .send()
            .await
            .unwrap();
        let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        if safe_set_up {
            assert_eq!(added.status(), 403);
            let body: serde_json::Value = added.json().await.unwrap();
            assert_eq!(body["code"], "owner_signature_required");
            assert_eq!(saved, before, "nothing was saved");
        } else {
            assert_eq!(added.status(), 200, "{:?}", added.text().await);
            assert!(saved.contains(&fallback), "the added connection was saved");
        }
    }
}

/// DIA-3421: the protection wallet stays on this computer by default; keeping it on another device
/// (or bringing it back) is the owner's step once a Safe is set up. A wrong address is refused before
/// anyone signs, and the recovery backup then holds the agent's key alone.
#[tokio::test(flavor = "multi_thread")]
async fn moving_the_protection_wallet_is_the_owners_step_and_the_backup_follows() {
    let dir = tempfile::tempdir().unwrap();
    // The agent's key on this computer, no guardian key yet. Its own config file, so the Safe's
    // config below is the one the page edits.
    orbit_mcp::keystore_wizard::provision(
        &dir.path().join("keystore"),
        orbit_mcp::keystore_wizard::parse_role(Some("operator")).unwrap(),
        None,
        &dir.path().join("provision.toml"),
        1,
    )
    .unwrap();
    let (port, token, _, _) = boot_with_owner_and_config_file(dir.path(), true).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let path = "/api/settings/guardian/demo";
    let config = || std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    let post = |body: String, proof: Option<String>| {
        let mut r = client
            .post(format!("{origin}{path}"))
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .header("content-type", "application/json")
            .body(body);
        if let Some(proof) = proof {
            r = r.header(owner_sign::HEADER, proof);
        }
        r.send()
    };
    let elsewhere = |a: alloy::primitives::Address| {
        serde_json::json!({"kept_on": "another_device", "guardian_address": format!("{a:?}")})
            .to_string()
    };
    let before = config();
    // The Safe itself is refused before anyone signs.
    let safe = alloy::primitives::Address::with_last_byte(1);
    let refused = owner_sign::begin(&client, &origin, &token, path, &elsewhere(safe))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "guardian_is_safe", "{refused}");
    // The agent's own wallet too.
    let agent =
        orbit_mcp::settings::keystore_recorded_address(&dir.path().join("keystore/operator.json"))
            .unwrap();
    let refused = owner_sign::begin(&client, &origin, &token, path, &elsewhere(agent))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "guardian_is_orbits", "{refused}");
    // The token alone never moves it.
    let other = alloy::primitives::Address::repeat_byte(0x77);
    let r = post(elsewhere(other), None).await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["code"],
        "owner_signature_required"
    );
    assert_eq!(config(), before, "nothing was saved");
    // A stranger's signature doesn't either.
    let stranger: alloy::signers::local::PrivateKeySigner =
        "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
            .parse()
            .unwrap();
    let proof =
        owner_sign::header_signed_by(&client, &origin, &token, path, &elsewhere(other), &stranger)
            .await
            .unwrap();
    let r = post(elsewhere(other), Some(proof)).await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(config(), before, "nothing was saved");
    // The owner's signature saves it.
    let r = owner_sign::post_as_owner(&client, &origin, &token, path, &elsewhere(other)).await;
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    let saved: toml::Value = toml::from_str(&config()).unwrap();
    assert_eq!(
        saved["safes"]["demo"]["guardian_address"].as_str().unwrap(),
        other.to_checksum(None)
    );
    assert!(!dir.path().join("keystore/guardian.json").exists());

    // The backup of this computer now holds the agent's key alone, and the page accepts it.
    let proof = owner_sign::header(&client, &origin, &token, "/api/recovery/download", "{}").await;
    let r = client
        .post(format!("{origin}/api/recovery/download"))
        .bearer_auth(token.trim())
        .header(owner_sign::HEADER, &proof)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let bundle: serde_json::Value = r.json().await.unwrap();
    let roles: Vec<&str> = bundle["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["operator"]);

    // Back to this computer: signed again; the line goes and the key is made here.
    let back = serde_json::json!({"kept_on": "this_computer"}).to_string();
    let r = post(back.clone(), None).await.unwrap();
    assert_eq!(r.status(), 403);
    let r = owner_sign::post_as_owner(&client, &origin, &token, path, &back).await;
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    let saved: toml::Value = toml::from_str(&config()).unwrap();
    assert!(saved["safes"]["demo"].get("guardian_address").is_none());
    assert!(dir.path().join("keystore/guardian.json").exists());
    // Already there: nothing to sign, nothing changes.
    let unchanged = config();
    let r = post(back, None).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["changed"],
        false
    );
    assert_eq!(config(), unchanged);
}

/// DIA-3422 at upgrade: an approval from chat left waiting by an earlier Orbit
/// does not run after boot. It shows in Needs you as the agent's word, and
/// approving it on the page needs the owner's signature.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_left_waiting_before_the_upgrade_does_not_run_and_shows_in_needs_you() {
    let dir = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp();
    let call = r#"{"kind":"manage_position","mgmt_action":"aavev3.supply.USDC","mgmt_params":{"amount":"100000000"},"acct_action":null}"#;
    {
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        store
            .insert_pending(&PendingConfirmation {
                id: "pc_old".into(),
                machine: "demo".into(),
                call_spec_json: call.into(),
                summary_json: "{}".into(),
                sim_json: "{}".into(),
                reason: "above review line".into(),
                initiator: "agent".into(),
                created_unix: now,
                expires_unix: now + 3600,
                status: "pending".into(),
                result_json: None,
                mode: "explicit_approval".into(),
                resolve_after: None,
                target: "mainnet".into(),
            })
            .unwrap();
    }
    let binding = format!("{:?}|none", alloy::primitives::keccak256(call.as_bytes()));
    std::fs::write(
        dir.path().join("agent-approvals.json"),
        serde_json::json!([{
            "pending_id": "pc_old", "machine": "demo", "recorded_at": 0, "execute_after": 0,
            "in_call": false, "user_message_quote": "yes do it", "channel": "telegram",
            "timestamp": "t", "binding": binding
        }])
        .to_string(),
    )
    .unwrap();
    let (port, token, indexer, _) = boot_with_owner(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    assert!(!dir.path().join("agent-approvals.json").exists());
    let needs: serde_json::Value = client
        .get(format!("{base}/api/owner/needs-you"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item = needs["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "review:pc_old")
        .unwrap_or_else(|| panic!("{needs}"));
    assert!(
        item["detail"].as_str().unwrap().ends_with(
            "Your agent says you approved this in chat. It runs only when you approve it here."
        ),
        "{item}"
    );
    let approve = client
        .post(format!("{base}/api/confirmations/pc_old/approve"))
        .bearer_auth(token.trim())
        .header("origin", &base)
        .header("content-type", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(approve.status(), 403);
    let body: serde_json::Value = approve.json().await.unwrap();
    assert_eq!(body["code"], "owner_signature_required");
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_pending("pc_old")
            .unwrap()
            .unwrap()
            .status,
        "pending",
        "nothing ran"
    );
}

/// Review F1: the page compares a connection change with the list in effect (the approved one),
/// never the file alone. A file edited out of band, then saved as it is, needs the owner.
#[tokio::test(flavor = "multi_thread")]
async fn saving_a_connection_list_edited_outside_orbit_needs_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot_with_owner_and_config_file(dir.path(), true).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/api/settings/rpcs");
    // Out of band: a second connection appears in the file only.
    let path = dir.path().join("config.toml");
    let raw = std::fs::read_to_string(&path).unwrap();
    let planted = "http://127.0.0.1:9/planted";
    let (head, rest) = raw.split_once("mainnet = \"").unwrap();
    let (first, tail) = rest.split_once('"').unwrap();
    std::fs::write(
        &path,
        format!("{head}mainnet = [\"{first}\", \"{planted}\"]{tail}"),
    )
    .unwrap();
    let edited = std::fs::read_to_string(&path).unwrap();
    let overview: serde_json::Value = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // Every entry kept as it is in the file: no change against the file, but not the approved list.
    let saved = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .json(&serde_json::json!({"chain":"mainnet","endpoints":[{"retain_index":0},{"retain_index":1}],"revision":overview["revision"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 403);
    let body: serde_json::Value = saved.json().await.unwrap();
    assert_eq!(body["code"], "owner_signature_required");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
    assert!(
        !std::fs::read_to_string(dir.path().join("connections-approved.json"))
            .unwrap_or_default()
            .contains("planted"),
        "the planted connection was not approved"
    );
}

/// Review F1: a network that had a Safe stays guarded after its Safe is gone from the settings.
/// Changing its connections needs the owner of the Safes still set up here.
#[tokio::test(flavor = "multi_thread")]
async fn a_guarded_network_without_its_safe_still_needs_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let base_key = orbit_mcp::connections_approved::key("base");
    std::fs::write(
        dir.path().join("connections-approved.json"),
        serde_json::json!({"chains": {}, "guarded": [base_key]}).to_string(),
    )
    .unwrap();
    let (port, token, _, _) = boot_with_owner_config_and_base(dir.path()).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/api/settings/rpcs");
    let overview: serde_json::Value = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    let changed = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .json(&serde_json::json!({"chain":"base","endpoints":[{"retain_index":0},"http://127.0.0.1:9/other"],"revision":overview["revision"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(changed.status(), 403);
    let body: serde_json::Value = changed.json().await.unwrap();
    assert_eq!(body["code"], "owner_signature_required");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
        before,
        "nothing was saved"
    );
}

/// Review F4: once a Safe was set up here, removing it from the config file doesn't turn the owner
/// page's signatures off.
#[tokio::test(flavor = "multi_thread")]
async fn a_safe_removed_from_the_file_still_keeps_signed_routes_signed() {
    let dir = tempfile::tempdir().unwrap();
    {
        let _ = boot_with_owner_and_config_file(dir.path(), true).await;
    }
    assert!(
        dir.path()
            .join(orbit_mcp::owner::owner_signed::SAFE_SET_UP_MARKER)
            .exists()
    );
    // The same folder, now with the Safe's address zeroed in the file.
    let (port, token, _, _) = boot_with_owner_and_config_file(dir.path(), false).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let r = client
        .post(format!("{origin}/api/recovery/download"))
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_ne!(
        r.status(),
        200,
        "the backup is not released on the token alone"
    );
    assert!(r.status().is_client_error());
    assert!(!dir.path().join("recovery-delivery.json").exists());
}

/// Review F8: guessing the backup's download code is charged like a failed signature.
#[tokio::test(flavor = "multi_thread")]
async fn guessing_the_download_code_is_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot_with_owner(dir.path()).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let mut limited = false;
    for i in 0..40 {
        let r = client
            .post(format!("{origin}/api/recovery/acknowledge"))
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .json(&serde_json::json!({"download_id": format!("guess-{i}"), "saved_by_user": true}))
            .send()
            .await
            .unwrap();
        if r.status() == 429 {
            let body: serde_json::Value = r.json().await.unwrap();
            assert_eq!(body["code"], "rate_limited");
            assert!(!body["error"].as_str().unwrap().contains('_'), "{body}");
            limited = true;
            break;
        }
        assert_eq!(r.status(), 422, "a wrong code saves nothing");
    }
    assert!(limited, "wrong codes are limited");
}

/// Review F9: asking for owner confirmations in a loop is limited per source.
#[tokio::test(flavor = "multi_thread")]
async fn asking_for_confirmations_in_a_loop_is_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token, _, _) = boot_with_owner(dir.path()).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let mut statuses = Vec::new();
    for _ in 0..35 {
        let r = client
            .post(format!("{origin}/api/owner-sign/begin"))
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .json(&serde_json::json!({"path": "/api/recovery/download", "body": "{}"}))
            .send()
            .await
            .unwrap();
        statuses.push(r.status().as_u16());
    }
    assert!(statuses[..30].iter().all(|s| *s == 200), "{statuses:?}");
    assert_eq!(statuses[30], 429, "{statuses:?}");
}

/// DIA-3417 / DIA-3544: only the owner lets Orbit use its stopped Hyperliquid key again ("I placed
/// these" clears the alert); "I also trade this account myself" on is signed, off is one click; the
/// notice goes away in one click and never takes an alert with it.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_lets_orbit_use_its_hyperliquid_key_again() {
    let dir = tempfile::tempdir().unwrap();
    let owners = vec![owner_sign::owner()];
    let rpc = owner_sign::owners_rpc_on(owners.clone(), "0x3e7").await;
    let (port, token, _, _) =
        boot_from_on(dir.path(), &rpc, &owners, true, true, false, "hyperevm").await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let safe = alloy::primitives::Address::with_last_byte(1);
    let stop = orbit_mcp::hl_agent::LocalStop::for_safe(dir.path(), safe);
    let foreign = orbit_mcp::hl_monitor::Foreign {
        kind: "open_order".into(),
        coin: "BTC".into(),
        oid: Some(7),
        tid: None,
        side: Some("B".into()),
        size: Some("1".into()),
        price: None,
        time_ms: 5,
    };
    // An alert that stopped Orbit's key, as the monitor leaves it.
    stop.engage_for_alert().unwrap();
    let mut w = orbit_mcp::hl_monitor::Watch {
        machine: "demo".into(),
        foreign: vec![foreign.clone()],
        stopped_by_alert: true,
        last_result: "alert".into(),
        ..Default::default()
    };
    orbit_mcp::hl_monitor::save(dir.path(), safe, &w).unwrap();
    let post = |path: &'static str, body: &'static str| {
        client
            .post(format!("{origin}{path}"))
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .header("content-type", "application/json")
            .body(body)
            .send()
    };
    // The token alone never resumes.
    let r = post("/api/hyperliquid/demo/resume", "{}").await.unwrap();
    assert_eq!(r.status(), 403);
    assert!(stop.engaged(), "still stopped");
    // "Got it" on a notice never clears the alert.
    let r = post("/api/hyperliquid/demo/notice-seen", "{}")
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    let kept = orbit_mcp::hl_monitor::load_watch(dir.path(), safe).unwrap();
    assert_eq!(kept.foreign.len(), 1, "the alert stays");
    // The owner's question names what they say they placed.
    let q = owner_sign::begin(
        &client,
        &origin,
        &token,
        "/api/hyperliquid/demo/resume",
        "{}",
    )
    .await
    .unwrap();
    assert!(
        q["sentence"]
            .as_str()
            .unwrap()
            .starts_with("I placed the order"),
        "{q}"
    );
    // The owner's signature clears it and lets Orbit use its key again.
    let r = owner_sign::post_as_owner(
        &client,
        &origin,
        &token,
        "/api/hyperliquid/demo/resume",
        "{}",
    )
    .await;
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    assert!(!stop.engaged(), "resumed");
    let after = orbit_mcp::hl_monitor::load_watch(dir.path(), safe).unwrap();
    assert!(after.foreign.is_empty());
    // Nothing stopped: nothing to sign, nothing changes.
    let r = post("/api/hyperliquid/demo/resume", "{}").await.unwrap();
    assert_eq!(r.status(), 200, "{:?}", r.text().await);

    // "I also trade this account myself": on needs the owner, off is one click.
    let r = post("/api/hyperliquid/demo/self-trading", r#"{"on":true}"#)
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(!orbit_mcp::hl_monitor::self_trading(dir.path(), safe));
    let r = owner_sign::post_as_owner(
        &client,
        &origin,
        &token,
        "/api/hyperliquid/demo/self-trading",
        r#"{"on":true}"#,
    )
    .await;
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    assert!(orbit_mcp::hl_monitor::self_trading(dir.path(), safe));
    let r = post("/api/hyperliquid/demo/self-trading", r#"{"on":false}"#)
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    assert!(!orbit_mcp::hl_monitor::self_trading(dir.path(), safe));

    // A notice goes away in one click.
    w = orbit_mcp::hl_monitor::load_watch(dir.path(), safe).unwrap();
    w.noticed = vec![foreign];
    orbit_mcp::hl_monitor::save(dir.path(), safe, &w).unwrap();
    let r = post("/api/hyperliquid/demo/notice-seen", "{}")
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(
        orbit_mcp::hl_monitor::load_watch(dir.path(), safe)
            .unwrap()
            .noticed
            .is_empty()
    );
}

/// F3: connections no owner signature has shown yet (a limits text had no room for them) wait for
/// the owner's wallet: the page says so, and saving them even unchanged asks for the signature.
#[tokio::test(flavor = "multi_thread")]
async fn connections_waiting_for_the_owner_need_the_wallet_even_saved_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let mainnet = orbit_mcp::connections_approved::key("mainnet");
    std::fs::write(
        dir.path().join("connections-approved.json"),
        serde_json::json!({"chains": {}, "guarded": [], "awaiting_owner": [mainnet]}).to_string(),
    )
    .unwrap();
    let (port, token, _, _) = boot_with_owner_and_config_file(dir.path(), true).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/api/settings/rpcs");
    let overview: serde_json::Value = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = overview["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["chain"] == "mainnet")
        .unwrap()
        .clone();
    assert_eq!(row["awaiting_owner"], true, "{overview}");
    assert_eq!(
        overview["notice"],
        orbit_mcp::owner::rpc_settings::AWAITING_OWNER_NOTICE
    );
    let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    let saved = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .json(&serde_json::json!({"chain":"mainnet","endpoints":[{"retain_index":0}],"revision":overview["revision"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 403);
    let body: serde_json::Value = saved.json().await.unwrap();
    assert_eq!(body["code"], "owner_signature_required");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
        before
    );
}

/// Review T6 (M1): the reset clears only what the owner signed. A hold that lands between the
/// signature and the POST is refused as changed and every hold stays. Review T5 (L5): when the record
/// that a Safe was set up here can't be saved, the signed route answers 503 `record_unsaved`.
#[tokio::test(flavor = "multi_thread")]
async fn a_reset_signed_before_a_new_hold_is_refused_and_an_unsaved_record_refuses_the_route() {
    use orbit_mcp::indexer::BleedObsRow;
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let (port, token, indexer, _) = boot_with_owner(dir.path()).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let now = chrono::Utc::now().timestamp();
    let hold = |ts: i64, r: &str, position: &str| BleedObsRow {
        machine: "demo".into(),
        ts_unix: ts,
        ref_id: r.into(),
        kind: "unmeasured".into(),
        realized_loss_raw: "0".into(),
        max_allowed_loss_raw: "0".into(),
        detail_json: json!({ "position_id": position, "tx_block": 10 }).to_string(),
    };
    let holds = || async {
        let r = client
            .get(format!("{base}/api/pending"))
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap();
        r.json::<Value>().await.unwrap()["breaker_holds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["positions"].as_u64().unwrap())
            .sum::<u64>()
    };
    let path = "/api/breaker/demo/reset";
    indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold(now - 5, "r1", "7"))
        .unwrap();
    // The owner signs the reset of the one hold shown.
    let signed = owner_sign::header(&client, &base, &token, path, "{}").await;
    // Another hold lands before the POST.
    indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold(now - 4, "r2", "8"))
        .unwrap();
    let post = |header: Option<String>| {
        let mut r = client
            .post(format!("{base}{path}"))
            .bearer_auth(token.trim())
            .header("origin", &base)
            .header("content-type", "application/json")
            .body("{}");
        if let Some(h) = header {
            r = r.header(owner_sign::HEADER, h);
        }
        r.send()
    };
    // The gate reads the holds again and refuses first (403); the handler's own compare (409) is
    // for a hold landing between that read and the clear, tested on `owner_reset_as_signed`.
    let r = post(Some(signed)).await.unwrap();
    let status = r.status();
    let body: Value = r.json().await.unwrap();
    assert!(status == 403 || status == 409, "{status} {body}");
    assert_eq!(body["code"], "confirmation_changed", "{body}");
    assert_eq!(holds().await, 2, "every hold stays");

    // L5: the record can't be saved (its folder refuses new files).
    use std::os::unix::fs::PermissionsExt as _;
    let marker = dir
        .path()
        .join(orbit_mcp::owner::owner_signed::SAFE_SET_UP_MARKER);
    std::fs::remove_file(&marker).unwrap();
    let before = std::fs::metadata(dir.path()).unwrap().permissions();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.path().join("probe");
    // Run as a user the folder can't refuse (root): nothing to show here.
    let refuses = std::fs::write(&probe, b"x").is_err();
    let r = post(None).await.unwrap();
    let status = r.status();
    let body: Value = r.json().await.unwrap_or(Value::Null);
    std::fs::set_permissions(dir.path(), before).unwrap();
    let _ = std::fs::remove_file(&probe);
    if refuses {
        assert_eq!(status, 503, "{body}");
        assert_eq!(body["code"], "record_unsaved", "{body}");
        assert!(!marker.exists());
    }
    assert_eq!(holds().await, 2, "nothing cleared");
}

/// Clearing a failed attempt from Activity is the owner's step, end to end: the page's token alone
/// clears nothing, a signature from anyone but the owner clears nothing, the owner's signature clears
/// exactly the attempt it names, and that answer is good once.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_attempt_is_cleared_only_by_the_owners_signature() {
    use orbit_mcp::indexer::store::OperationRow;
    use orbit_mcp::reliability::status as st;
    const PATH: &str = "/api/owner/activity/dismiss";

    let dir = tempfile::tempdir().unwrap();
    let (port, token, store, _) = boot_with_owner_and_config_file(dir.path(), true).await;
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let at = chrono::Utc::now().timestamp() - 3600;
    for id in ["first", "second"] {
        store
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                id: id.into(),
                machine: "demo".into(),
                kind: "execute".into(),
                status: st::POLICY_DENIED.into(),
                reason_code: Some("caps.per_tx".into()),
                reason: Some("notional exceeds the cap".into()),
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: at,
                updated_unix: at,
            })
            .unwrap();
    }
    let status_of = |id: &str| {
        store
            .lock()
            .unwrap()
            .get_operation(id)
            .unwrap()
            .unwrap()
            .status
    };
    let send = |body: &'static str, proof: Option<String>| {
        let mut r = client
            .post(format!("{origin}{PATH}"))
            .bearer_auth(token.trim())
            .header("origin", &origin)
            .header("content-type", "application/json")
            .body(body);
        if let Some(proof) = proof {
            r = r.header(owner_sign::HEADER, proof);
        }
        r.send()
    };
    const FIRST: &str = r#"{"id":"first"}"#;
    const SECOND: &str = r#"{"id":"second"}"#;

    // The page's token and origin alone: refused, and nothing is cleared.
    let r = send(FIRST, None).await.unwrap();
    assert_eq!(r.status(), 403);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "owner_signature_required", "{body}");
    assert_eq!(status_of("first"), st::POLICY_DENIED);

    // A signature from a wallet that is not an owner: refused, and the attempt stays.
    let stranger = alloy::signers::local::PrivateKeySigner::random();
    let proof = owner_sign::header_signed_by(&client, &origin, &token, PATH, FIRST, &stranger)
        .await
        .expect("the question is asked whoever answers");
    let r = send(FIRST, Some(proof)).await.unwrap();
    assert_ne!(r.status(), 200, "{:?}", r.text().await);
    assert_eq!(status_of("first"), st::POLICY_DENIED);

    // The owner's answer for one attempt does not clear another.
    let q = owner_sign::begin(&client, &origin, &token, PATH, FIRST)
        .await
        .expect("a question for the first attempt");
    let proof = owner_sign::answer(&q, &owner_sign::owner_signer());
    let r = send(SECOND, Some(proof.clone())).await.unwrap();
    assert_ne!(r.status(), 200, "{:?}", r.text().await);
    assert_eq!(status_of("second"), st::POLICY_DENIED);

    // The owner's signature clears the attempt it names, and only that one.
    let r = send(FIRST, Some(proof.clone())).await.unwrap();
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["cleared"], true, "{body}");
    assert_eq!(status_of("first"), st::SETTLED);
    assert_eq!(status_of("second"), st::POLICY_DENIED);

    // The same answer is good once; an attempt already cleared has no question left to ask.
    let r = send(FIRST, Some(proof)).await.unwrap();
    assert_ne!(r.status(), 200, "{:?}", r.text().await);
    let again = owner_sign::begin(&client, &origin, &token, PATH, FIRST).await;
    assert_eq!(
        again.expect_err("nothing to clear")["code"],
        "not_clearable"
    );
    assert_eq!(status_of("second"), st::POLICY_DENIED);
}
