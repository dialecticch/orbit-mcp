#![cfg(feature = "write")]
//! The one signature for the spending plan and the limits, on the
//! owner page (owner token AND same origin) and from chat (the show/paste
//! pair). No tool or console action approves by itself: the owner's wallet
//! signature over the combined text does, verified inside activation. The
//! rules are covered in src/onboard/setup_approval.rs and the Service in
//! src/tools/setup_approval_tools_tests.rs.

use orbit_mcp::owner::{self, console::ConsoleAction};
use orbit_mcp::tools::Service;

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
fn the_setup_approval_is_owner_routes_and_a_signed_tool_pair_only() {
    for route in [
        owner::SETUP_APPROVAL_QUESTION,
        owner::SETUP_APPROVAL_APPROVE,
    ] {
        assert!(
            owner::ROUTES
                .iter()
                .any(|(m, p, e)| *m == "POST" && *p == route && *e == owner::Exposure::TokenGated),
            "{route}"
        );
    }
    for name in ["approve_setup", "setup_approval", "approve_setup_approval"] {
        assert_eq!(ConsoleAction::from_name(name), None);
    }
    let tools = Service::tool_names();
    assert!(
        !tools
            .iter()
            .any(|t| t.contains("approve") && !t.contains("setup_approval"))
    );
    assert!(
        tools
            .iter()
            .any(|t| t == "present_setup_approval_for_signing")
    );
    assert!(tools.iter().any(|t| t == "submit_setup_approval_signature"));
    // The two separate signatures stay.
    assert!(tools.iter().any(|t| t == "submit_funding_plan_signature"));
    assert!(tools.iter().any(|t| t == "submit_mandate_signature"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_routes_need_the_owner_token_and_origin_and_say_when_two_signatures_are_needed() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new_cli(settings(dir.path())).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let post = |route: &'static str, origin: Option<&str>, auth: bool, body: String| {
        let mut r = client
            .post(format!("{base}{route}"))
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
    let q = owner::SETUP_APPROVAL_QUESTION;
    let a = owner::SETUP_APPROVAL_APPROVE;
    let answer = serde_json::json!({"confirm": "00", "signature": "0x00"}).to_string();
    for (route, body) in [(q, "{}".to_string()), (a, answer.clone())] {
        assert_eq!(
            post(route, Some(&base), false, body.clone())
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            post(route, None, true, body.clone())
                .await
                .unwrap()
                .status(),
            403
        );
        assert_eq!(
            post(route, Some("http://evil.example"), true, body.clone())
                .await
                .unwrap()
                .status(),
            403
        );
    }
    // Unknown fields are refused.
    let r = post(q, Some(&base), true, "{\"x\":1}".into())
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = post(
        a,
        Some(&base),
        true,
        "{\"confirm\":\"0\",\"signature\":\"0x\",\"x\":1}".into(),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
    // No plan is waiting: nothing to approve together, and the page is
    // told to use the two separate steps.
    let r = post(q, Some(&base), true, "{}".into()).await.unwrap();
    assert_eq!(r.status(), 409);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["code"], "combined_not_available");
    assert_eq!(v["two_signatures"], true);
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("Nothing was changed.")
    );
    let r = post(a, Some(&base), true, answer).await.unwrap();
    assert_eq!(r.status(), 409);
    assert!(!dir.path().join("chat-confirm").exists());
}
