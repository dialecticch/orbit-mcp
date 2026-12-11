#![cfg(feature = "write")]
//! Setting never-used saved wallets aside moves key files, so it is an owner-page
//! route only: owner token AND same origin, never an MCP tool or a console
//! action. The decision itself is covered in src/onboard/unused_wallets_tests.rs
//! and src/tools/unused_wallet_tools_tests.rs.

use orbit_mcp::owner::{self, console::ConsoleAction};
use orbit_mcp::tools::Service;

const ROUTE: &str = "/api/onboarding/set-aside-wallets";

fn settings(dir: &std::path::Path) -> orbit_mcp::settings::Settings {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        token = dir.join("owner-token").display(),
    );
    let mut s: orbit_mcp::settings::Settings = toml::from_str(&toml).unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s.config_path = Some(dir.join("config.toml"));
    s
}

#[test]
fn the_move_is_an_owner_route_not_a_tool_or_console_action() {
    assert!(owner::ROUTES.iter().any(|(m, p, e)| *m == "POST"
        && *p == ROUTE
        && matches!(e, owner::Exposure::OwnerSigned(_))));
    assert_eq!(ConsoleAction::from_name("set_aside_unused_wallets"), None);
    assert!(
        !Service::tool_names()
            .iter()
            .any(|t| t.contains("set_aside_unused"))
    );
    assert!(
        Service::tool_names()
            .iter()
            .any(|t| t == "check_unused_wallets")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_route_needs_the_owner_token_and_the_owner_origin() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new_cli(settings(dir.path())).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let post = |origin: Option<&str>, auth: bool| {
        let mut r = client
            .post(format!("{base}{ROUTE}"))
            .header("content-type", "application/json")
            .body("{}");
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        if auth {
            r = r.bearer_auth(token.trim());
        }
        r.send()
    };
    assert_eq!(post(Some(&base), false).await.unwrap().status(), 401);
    assert_eq!(post(None, true).await.unwrap().status(), 403);
    assert_eq!(
        post(Some("http://evil.example"), true)
            .await
            .unwrap()
            .status(),
        403
    );

    // Nothing saved: refused with a typed code, and nothing is created.
    let r = post(Some(&base), true).await.unwrap();
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["data"]["code"], "wallet_not_locked", "{body}");

    // A locked saved wallet on a network that can't be read: refused, kept.
    let ks = dir.path().join("keystore");
    std::fs::create_dir_all(&ks).unwrap();
    std::fs::write(
        ks.join("operator.json"),
        r#"{"address":"1111111111111111111111111111111111111111"}"#,
    )
    .unwrap();
    let r = post(Some(&base), true).await.unwrap();
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["data"]["code"], "wallets_unconfirmed", "{body}");
    assert!(ks.join("operator.json").is_file());
    assert!(!dir.path().join("set-aside").exists());
}

#[path = "support/owner_sign.rs"]
mod owner_sign;

/// DIA-3418: once a Safe is set up here, setting wallets aside is the owner's step: the page's
/// token and origin alone move nothing, and the owner's signature lets the route run its own checks.
/// Before any Safe exists there is no owner wallet to ask, and it stays one click (above).
#[tokio::test(flavor = "multi_thread")]
async fn with_a_safe_set_up_the_move_needs_the_owner_signature() {
    let dir = tempfile::tempdir().unwrap();
    let owners = vec![owner_sign::owner()];
    let rpc = owner_sign::owners_rpc(owners.clone()).await;
    let mut s = settings(dir.path());
    let extra: orbit_mcp::settings::Settings = toml::from_str(&format!(
        r#"
[rpc_urls]
mainnet = "{rpc}"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
"#
    ))
    .unwrap();
    s.rpc_urls = extra.rpc_urls;
    s.machines = extra.machines;
    let pin = orbit_mcp::onboard::owner_pin::OwnerPin::new(
        1,
        alloy::primitives::Address::with_last_byte(1),
        &owners,
        1,
        orbit_mcp::onboard::owner_pin::PinSource::SetupBatch,
    )
    .unwrap();
    orbit_mcp::onboard::owner_pin::save_first(dir.path(), "mainnet", &pin).unwrap();
    let ks = dir.path().join("keystore");
    std::fs::create_dir_all(&ks).unwrap();
    std::fs::write(
        ks.join("operator.json"),
        r#"{"address":"1111111111111111111111111111111111111111"}"#,
    )
    .unwrap();
    let service = Service::new_cli(s).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let r = client
        .post(format!("{base}{ROUTE}"))
        .bearer_auth(token.trim())
        .header("origin", &base)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "owner_signature_required", "{body}");
    assert!(ks.join("operator.json").is_file());
    assert!(!dir.path().join("set-aside").exists());
    // The owner signs the same words chat uses; the route then runs its own checks.
    let q = owner_sign::begin(&client, &base, &token, ROUTE, "{}")
        .await
        .unwrap();
    assert!(
        q["message_to_sign"]
            .as_str()
            .unwrap()
            .contains("Orbit will set aside the agent wallets saved on this computer"),
        "{q}"
    );
    let r = client
        .post(format!("{base}{ROUTE}"))
        .bearer_auth(token.trim())
        .header("origin", &base)
        .header("content-type", "application/json")
        .header(
            owner_sign::HEADER,
            owner_sign::answer(&q, &owner_sign::owner_signer()),
        )
        .body("{}")
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    assert_ne!(body["code"], "owner_signature_required", "{body}");
    assert_ne!(body["code"], "owner_signature_invalid", "{body}");
    assert!(
        body["data"]["code"].is_string(),
        "the route's own answer: {body}"
    );
}
