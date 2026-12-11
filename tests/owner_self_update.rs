#![cfg(feature = "write")]
//! The owner page's update route. A chosen version or going back is the owner's
//! step: owner token AND same origin, release names checked before anything
//! runs. Only refusals are exercised here: a request that passed every check
//! would run the real updater.

const ROOTFILE_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/uniswap-x-filler-20260617.toml"
);

use orbit_mcp::{owner, settings::Settings};

async fn boot(dir: &std::path::Path) -> (u16, String) {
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

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
mandate_path = "{mandate}"
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        token = dir.join("owner-token").display(),
        rootfile = ROOTFILE_FIXTURE,
        mandate = dir.join("demo-mandate.toml").display(),
    );
    let mut settings: Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    let service = orbit_mcp::tools::Service::new_cli(settings).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.join("owner-token")).unwrap();
    (port, token.trim().to_string())
}

fn post(port: u16, token: &str, origin: bool, body: &str) -> reqwest::RequestBuilder {
    let mut req = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{port}{}",
            owner::SELF_UPDATE_ROUTE
        ))
        .bearer_auth(token)
        .header("host", format!("127.0.0.1:{port}"))
        .header("content-type", "application/json")
        .body(body.to_string());
    if origin {
        req = req
            .header("origin", format!("http://127.0.0.1:{port}"))
            .header("sec-fetch-site", "same-origin");
    }
    req
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_update_route_needs_the_token_and_the_page_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token) = boot(dir.path()).await;
    // No token.
    let r = post(port, "wrong", true, r#"{"rollback":true}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // The token alone, without the page's own origin (curl, the agent's
    // shell): refused before anything runs. (A newer version: going back
    // is refused even earlier, for the owner's signature.)
    let r = post(port, &token, false, r#"{"tag":"v99.0.0"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(
        body["error"].as_str().unwrap().contains("owner page"),
        "{body}"
    );
    // Another site's origin: the guard refuses it.
    let r = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{port}{}",
            owner::SELF_UPDATE_ROUTE
        ))
        .bearer_auth(&token)
        .header("origin", "http://evil.example")
        .header("content-type", "application/json")
        .body(r#"{"rollback":true}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_update_route_refuses_what_is_not_a_release_before_running() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token) = boot(dir.path()).await;
    for (body, code) in [
        (
            r#"{"tag":"../../../../evil/repo/releases/download/v1"}"#,
            "invalid_release_name",
        ),
        (r#"{"tag":"v1.0.0/../x"}"#, "invalid_release_name"),
        (r#"{"tag":"1.0.0"}"#, "invalid_release_name"),
        (r#"{"tag":"v1.0.0","rollback":true}"#, "conflicting_request"),
        (r#"{"tag":"v1.0.0","extra":1}"#, "invalid_request"),
        (r#"{"tag":7}"#, "invalid_request"),
    ] {
        let r = post(port, &token, true, body).send().await.unwrap();
        assert_eq!(r.status(), 400, "{body}");
        let answer: serde_json::Value = r.json().await.unwrap();
        assert_eq!(answer["code"], code, "{body}: {answer}");
    }
    // Each attempt is one audit row, by the owner page, with its code.
    let rows: Vec<serde_json::Value> = std::fs::read_to_string(dir.path().join("audit.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|r: &serde_json::Value| r["tool"] == "self_update")
        .collect();
    let seen: Vec<(String, String, String)> = rows
        .iter()
        .map(|r| {
            let p: serde_json::Value =
                serde_json::from_str(r["params_json"].as_str().unwrap()).unwrap();
            assert_eq!(p["by"], "owner_page");
            assert_eq!(p["outcome"], "refused");
            (
                p["requested"].as_str().unwrap().to_owned(),
                p["code"].as_str().unwrap().to_owned(),
                r["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let row = |r: &str, c: &str| (r.to_string(), c.to_string(), "refused".to_string());
    assert_eq!(
        seen,
        vec![
            row("not a release name", "invalid_release_name"),
            row("not a release name", "invalid_release_name"),
            row("not a release name", "invalid_release_name"),
            row("v1.0.0", "conflicting_request"),
            row("not a release name", "invalid_request"),
            row("not a release name", "invalid_request"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_the_page_origin_is_audited_as_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token) = boot(dir.path()).await;
    let r = post(port, &token, false, r#"{"tag":"v99.0.0"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let row: serde_json::Value = log
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["tool"] == "self_update")
        .expect("an audit row for the refused attempt");
    let p: serde_json::Value = serde_json::from_str(row["params_json"].as_str().unwrap()).unwrap();
    assert_eq!(p["by"], "owner_page");
    assert_eq!(p["requested"], "v99.0.0");
    assert_eq!(p["code"], "owner_origin_required");
    assert_eq!(row["error"], "owner_origin_required");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_version_panel_reads_the_running_version() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token) = boot(dir.path()).await;
    let r = reqwest::Client::new()
        .get(format!(
            "http://127.0.0.1:{port}{}",
            owner::SELF_UPDATE_ROUTE
        ))
        .bearer_auth(&token)
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["version"], orbit_mcp::update_policy::RUNNING_VERSION);
}

/// DIA-3418: going back to an earlier version is the owner's step: the page's token and origin
/// alone are refused before anything runs or is audited as started, and the owner is asked to sign
/// the same words chat uses. Moving forward stays one click (the route's own checks still apply).
#[tokio::test(flavor = "multi_thread")]
async fn going_back_needs_the_owner_signature_on_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let (port, token) = boot(dir.path()).await;
    for body in [r#"{"rollback":true}"#, r#"{"tag":"v0.0.1"}"#] {
        let r = post(port, &token, true, body).send().await.unwrap();
        assert_eq!(r.status(), 403, "{body}");
        let answer: serde_json::Value = r.json().await.unwrap();
        assert_eq!(answer["code"], "owner_signature_required", "{body}");
    }
    let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap_or_default();
    assert!(
        !log.lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .any(|r| r["tool"] == "self_update"),
        "nothing ran: {log}"
    );
    let q: serde_json::Value = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/api/owner-sign/begin"))
        .bearer_auth(&token)
        .json(
            &serde_json::json!({"path": owner::SELF_UPDATE_ROUTE, "body": r#"{"rollback":true}"#}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // This fixture's chain can't be read, so Orbit can't name the Safe's owners: it says so plainly
    // and asks nothing.
    assert!(q.get("message_to_sign").is_none(), "{q}");
    assert!(
        !q["error"].as_str().unwrap_or_default().contains('_'),
        "{q}"
    );
    // Forward: no signature asked; the route's own refusal (here: no page origin) answers.
    let r = post(port, &token, false, r#"{"tag":"v99.0.0"}"#)
        .send()
        .await
        .unwrap();
    let answer: serde_json::Value = r.json().await.unwrap();
    assert_ne!(answer["code"], "owner_signature_required", "{answer}");
}
