//! The makinaX server tools this product serves are a reviewed allowlist with a tripwire: a tool the
//! server gains is in neither list, and the first test here fails until it is put in one.

use std::collections::BTreeSet;
use std::io::Write;

use makinax_mcp_server::MakinaxService;
use orbit_mcp::tools::{
    Service,
    makinax_surface::{ALLOW, DENY},
};

fn server_tools() -> BTreeSet<String> {
    MakinaxService::router()
        .list_all()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

/// Everything the agent can see on a running product server.
async fn offered_tool_names() -> BTreeSet<String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::File::create(&path)
        .unwrap()
        .write_all(
            br#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#,
        )
        .unwrap();
    let mut settings = orbit_mcp::settings::Settings::load_from(&path).unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.mcp.position_index_db = dir.path().join("index.db");
    settings.mcp.audit_log = dir.path().join("audit.log");
    settings.owner.token_file = dir.path().join("owner-token");
    settings.packages.dir = Some(dir.path().join("packages"));
    let service = Service::new(settings).await.unwrap();
    service.offered_tool_names().into_iter().collect()
}

#[test]
fn every_makinax_tool_is_reviewed() {
    let reviewed: BTreeSet<String> = ALLOW.iter().chain(DENY).map(|s| s.to_string()).collect();
    let new: Vec<_> = server_tools().difference(&reviewed).cloned().collect();
    assert!(
        new.is_empty(),
        "new makinax tools need review (add to ALLOW or DENY in src/tools/makinax_surface.rs): {new:?}"
    );
}

#[test]
fn every_makinax_tool_is_reviewed_once() {
    let allow: BTreeSet<&str> = ALLOW.iter().copied().collect();
    let deny: BTreeSet<&str> = DENY.iter().copied().collect();
    assert_eq!(allow.len(), ALLOW.len(), "ALLOW names a tool twice");
    assert_eq!(deny.len(), DENY.len(), "DENY names a tool twice");
    let both: Vec<_> = allow.intersection(&deny).collect();
    assert!(both.is_empty(), "in ALLOW and DENY: {both:?}");
}

/// A name the server does not have would sit in ALLOW doing nothing, and a
/// renamed server tool would silently drop off the product's surface.
#[test]
fn every_allowed_tool_is_a_server_tool() {
    let server = server_tools();
    for a in ALLOW {
        assert!(
            server.contains(*a),
            "ALLOW names `{a}`, which the server does not serve"
        );
    }
}

/// DENY may name `execute_call` in the read-only build, where the server
/// does not have it; every other denied name must be real.
#[test]
fn every_denied_tool_is_a_server_tool() {
    let server = server_tools();
    for d in DENY {
        if *d == "execute_call" && !cfg!(feature = "write") {
            assert!(!server.contains(*d));
            continue;
        }
        assert!(
            server.contains(*d),
            "DENY names `{d}`, which the server does not serve"
        );
    }
}

#[tokio::test]
async fn allowed_tools_reach_the_agent() {
    let offered = offered_tool_names().await;
    for a in ALLOW {
        assert!(offered.contains(*a), "{a}");
    }
}

#[tokio::test]
async fn denied_tools_never_reach_the_agent() {
    let offered = offered_tool_names().await;
    let product: BTreeSet<String> = Service::product_tool_names().into_iter().collect();
    for d in DENY {
        // A denied name the product serves itself is the product's tool.
        if product.contains(*d) {
            continue;
        }
        assert!(!offered.contains(*d), "{d}");
    }
}

/// A denied tool that shares a name with a product tool is served by the
/// product's own handler: the served description is the product's, not the
/// server's.
#[test]
fn a_shared_name_is_served_by_the_product() {
    let server: Vec<_> = MakinaxService::router().list_all();
    let product = Service::product_tool_names();
    for d in DENY {
        if !product.iter().any(|p| p == d) {
            continue;
        }
        let ours = Service::tool_descriptor(d).unwrap();
        let theirs = server.iter().find(|t| t.name == *d).unwrap();
        assert_ne!(
            ours.description, theirs.description,
            "`{d}` is served by the makinaX handler, not the product's"
        );
    }
}

#[test]
fn allowed_tools_do_not_collide_with_product_tools() {
    // Routers merge by name, so a collision would replace one handler with
    // the other without an error.
    let product: BTreeSet<String> = Service::product_tool_names().into_iter().collect();
    for a in ALLOW {
        assert!(!product.contains(*a), "{a} collides with a product tool");
        let served = Service::tool_descriptor(a).unwrap();
        let server = MakinaxService::router()
            .list_all()
            .into_iter()
            .find(|t| t.name == *a)
            .unwrap();
        // The served description is the server's, in the product's words
        // (it may gain one sentence naming `safe`).
        assert!(
            served
                .description
                .as_deref()
                .unwrap_or_default()
                .starts_with(server.description.as_deref().unwrap_or_default()),
            "`{a}` is not served by the makinaX handler: a product tool of the same name won"
        );
    }
}

/// The makinaX tools speak the product's config. A call over the real MCP pipe names `safe` /
/// `[safes.*]`, never the server's `modules`.
#[tokio::test]
async fn errors_name_safes_not_modules() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#,
    )
    .unwrap();
    let settings = || {
        let mut s = orbit_mcp::settings::Settings::load_from(&path).unwrap();
        s.state_dir = Some(dir.path().to_path_buf());
        s.mcp.position_index_db = dir.path().join("index.db");
        s.mcp.audit_log = dir.path().join("audit.log");
        s.owner.token_file = dir.path().join("owner-token");
        s.packages.dir = Some(dir.path().join("packages"));
        s
    };
    let text = |v: serde_json::Value| match v {
        serde_json::Value::String(s) => s,
        v => v.to_string(),
    };

    let unknown = orbit_mcp::cli::call_tool(
        settings(),
        "get_proof",
        serde_json::json!({"safe": "nope", "action": "a.b.c"}),
    )
    .await
    .map(text)
    .unwrap_or_else(|e| e);
    assert_eq!(
        unknown, "safe 'nope' is not configured (configured: demo)",
        "{unknown}"
    );

    let unrooted = orbit_mcp::cli::call_tool(
        settings(),
        "get_proof",
        serde_json::json!({"safe": "demo", "action": "a.b.c"}),
    )
    .await
    .map(text)
    .unwrap_or_else(|e| e);
    assert_eq!(
        unrooted, "safe 'demo' has no rootfile: set safes.demo.rootfile (\"local:<path>\")",
        "{unrooted}"
    );
    for t in [&unknown, &unrooted] {
        assert!(!t.contains("module"), "{t}");
    }
}

/// The served schema of every allowed tool takes `safe`, never `module`.
#[test]
fn allowed_tools_are_served_with_safe_not_module() {
    for a in ALLOW {
        let tool = Service::tool_descriptor(a).unwrap();
        let props = tool.input_schema["properties"].as_object().unwrap();
        assert!(!props.contains_key("module"), "{a}: {props:?}");
        let listed = serde_json::to_string(&tool).unwrap();
        assert!(!listed.contains("[modules."), "{a}: {listed}");
    }
    for a in [
        "get_module_state",
        "get_module_events",
        "get_proof",
        "check_root",
    ] {
        let tool = Service::tool_descriptor(a).unwrap();
        assert!(tool.input_schema["properties"]["safe"].is_object(), "{a}");
    }
}
