#![cfg(feature = "write")]
//! The spending plan is approved on the owner page (owner token AND same origin)
//! or from chat with a Safe owner's signature; never by an MCP tool alone or a
//! console action. The plan's rules are covered in
//! src/onboard/funding_plan_tests.rs and the Service in
//! src/tools/funding_plan_tools_tests.rs.

use orbit_mcp::owner::{self, console::ConsoleAction};
use orbit_mcp::tools::Service;

const ROUTE: &str = owner::FUNDING_PLAN_APPROVE;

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
fn the_approval_is_an_owner_route_not_a_tool_or_console_action() {
    assert!(owner::ROUTES.iter().any(|(m, p, e)| *m == "POST"
        && *p == ROUTE
        && matches!(e, owner::Exposure::OwnerSigned(_))));
    for name in ["approve_funding_plan", "approve_spending_plan"] {
        assert_eq!(ConsoleAction::from_name(name), None);
    }
    let tools = Service::tool_names();
    // No tool approves by itself. The chat path is the show/paste pair, approving
    // only with a current Safe owner's signature (see funding_plan_tools).
    assert!(!tools.iter().any(|t| t.contains("approve")));
    assert!(tools.iter().any(|t| t == "submit_funding_plan_signature"));
    assert!(tools.iter().any(|t| t == "get_funding_plan"));
    assert!(tools.iter().any(|t| t == "run_funding_plan"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_route_needs_the_owner_token_the_owner_origin_and_the_shown_plan() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new_cli(settings(dir.path())).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let digest = format!("0x{}", "11".repeat(32));
    let post = |origin: Option<&str>, auth: bool, body: String| {
        let mut r = client
            .post(format!("{base}{ROUTE}"))
            .header("content-type", "application/json")
            .body(body);
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        if auth {
            r = r.bearer_auth(token.trim());
        }
        r.send()
    };
    let body = serde_json::json!({ "digest": digest }).to_string();
    assert_eq!(
        post(Some(&base), false, body.clone())
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(post(None, true, body.clone()).await.unwrap().status(), 403);
    assert_eq!(
        post(Some("http://evil.example"), true, body.clone())
            .await
            .unwrap()
            .status(),
        403
    );
    // A body that isn't exactly a digest is refused.
    let r = post(Some(&base), true, "{\"digest\":\"0x12\",\"x\":1}".into())
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    // No plan was shown: nothing to approve.
    let r = post(Some(&base), true, body).await.unwrap();
    assert_eq!(r.status(), 409);
    assert!(
        !dir.path()
            .join("funding-plan")
            .join("current.json")
            .exists()
    );
}

/// Who sends the gas on another network is decided on the owner page alone: owner token and
/// owner origin, exact fields, and neither call is a tool or a console action.
#[tokio::test(flavor = "multi_thread")]
async fn ending_and_handing_back_a_gas_transfer_need_the_owner_page() {
    const END: &str = owner::END_PLAN_GAS_TRANSFER;
    const PLAN: &str = "/api/console/get_funding_plan";
    assert_eq!(ConsoleAction::from_name("end_plan_gas_transfer"), None);
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new_cli(settings(dir.path())).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let post = |path: &str, origin: Option<&str>, auth: bool, body: serde_json::Value| {
        let mut r = client.post(format!("{base}{path}")).json(&body);
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        if auth {
            r = r.bearer_auth(token.trim());
        }
        async move { r.send().await.unwrap().status().as_u16() }
    };
    for (path, body) in [
        (END, serde_json::json!({"chain": "hyperevm"})),
        (PLAN, serde_json::json!({"hand_back": "hyperevm"})),
    ] {
        assert_eq!(post(path, Some(&base), false, body.clone()).await, 401);
        assert_eq!(post(path, None, true, body.clone()).await, 403, "{path}");
        assert_eq!(
            post(path, Some("http://evil.example"), true, body.clone()).await,
            403,
            "{path}"
        );
        let mut more = body;
        more["refresh"] = true.into();
        assert_eq!(post(path, Some(&base), true, more).await, 400, "{path}");
    }
}
