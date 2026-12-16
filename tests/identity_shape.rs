//! One Safe identity shape across tools, as the served `tools/list` publishes it (the spawned binary,
//! not the router in-process). The older shapes are no longer published, and a call using one is
//! refused with the call in the one shape.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const ADDRESS_PATTERN: &str = "^(0x)?[0-9a-fA-F]{40}$";

/// (tool, canonical properties, older properties, required when canonical).
fn table() -> Vec<(
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
)> {
    const FLAT: &[&str] = &["safe", "expected_safe", "expected_chain_id"];
    const SCOPE: &[&str] = &[
        "safe",
        "expected_safe",
        "expected_chain_id",
        "expected_module",
    ];
    const SETUP: &[&str] = &[
        "safe",
        "expected_safe",
        "expected_chain_id",
        "source_safe",
        "expected_source_safe",
        "expected_source_chain_id",
        "context_revision",
        "return_to",
    ];
    let mut t: Vec<(&str, &[&str], &[&str])> = vec![
        ("get_credential_quote", FLAT, &[]),
        ("get_protection_plan", FLAT, &[]),
        ("get_watchdog_settings", FLAT, &[]),
        ("get_setup_funding_balances", FLAT, &[]),
        ("refresh_bridge_operation", FLAT, &[]),
        ("get_hyperliquid_account_settings", FLAT, &[]),
        ("get_reviewed_batch_status", FLAT, &[]),
        ("acquire_credential", FLAT, &["identity"]),
        ("apply_watchdog_settings", FLAT, &["identity"]),
        ("restart_watchdog", FLAT, &["identity"]),
        ("get_checkout_draft", SCOPE, &["module"]),
        ("update_checkout_draft", SCOPE, &["scope"]),
        ("get_checkout_review", SCOPE, &["scope"]),
        (
            "get_add_chain_context",
            &[
                "chain",
                "safe",
                "expected_safe",
                "source_safe",
                "expected_source_safe",
                "expected_source_chain_id",
                "return_to",
            ],
            &[
                "destination_chain",
                "destination_safe",
                "expected_destination_safe",
            ],
        ),
        (
            "set_aside_add_chain",
            &[
                "source_safe",
                "expected_source_safe",
                "expected_source_chain_id",
            ],
            &["safe"],
        ),
        (
            "get_setup_bridge_eligibility",
            &[
                "source_safe",
                "expected_source_safe",
                "expected_source_chain_id",
                "safe",
                "expected_safe",
                "expected_chain_id",
            ],
            &["source", "destination"],
        ),
        ("record_quick_setup_inputs", SETUP, &["setup_scope"]),
        ("record_rpc_profile", SETUP, &["setup_scope"]),
        // The settings drafts gain only the optional chain check.
        ("get_gas_top_up", &["safe", "expected_chain_id"], &[]),
        (
            "skip_erc20_allowlist",
            &["safe", "expected_safe", "expected_chain_id"],
            &[],
        ),
        ("get_perp_permissions", &["safe", "expected_chain_id"], &[]),
    ];
    if cfg!(feature = "write") {
        t.extend([
            ("prepare_core_hype_top_up", FLAT, &[] as &[&str]),
            ("prepare_operator_guardian_funding", FLAT, &[]),
            ("simulate_reviewed_setup", FLAT, &[]),
            ("prepare_gas_return", FLAT, &[]),
            ("enable_guardian_protection", FLAT, &["identity"]),
            ("get_operator_guardian_funding_status", FLAT, &["identity"]),
            ("execute_operator_guardian_funding", FLAT, &["identity"]),
            ("prepare_checkout", SCOPE, &["scope"]),
            ("finalize_checkout", SCOPE, &["scope"]),
            ("propose_checkout", SCOPE, &["scope"]),
            ("prepare_subscription_approval", SCOPE, &["scope"]),
            ("execute_subscription_approval", SCOPE, &["scope"]),
            ("select_setup_packages", SETUP, &["setup_scope"]),
            ("use_owner_export_for_setup", SETUP, &["setup_scope"]),
            ("discard_setup_batch", SETUP, &["setup_scope"]),
            ("run_quick_setup", SETUP, &["setup_scope"]),
        ]);
    }
    t
}

/// Tier A: they sign or send with nothing Orbit issued binding the address,
/// so their checks stay required.
const TIER_A: &[&str] = &[
    "present_hyperliquid_account_action",
    "apply_hyperliquid_account_change",
    "set_hyperliquid_agent_stopped",
    "protect_position",
    "cancel_protection",
];

struct Server {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    rx: mpsc::Receiver<serde_json::Value>,
    next: i64,
    _dir: tempfile::TempDir,
}

impl Server {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("orbit");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let rootfile = format!(
            "{}/tests/fixtures/uniswap-x-filler-20260617.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(
            cfg_dir.join("config.toml"),
            format!(
                r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

[fork]
probe = "off"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
                db = dir.path().join("t.db").display(),
                audit = dir.path().join("audit.jsonl").display(),
                token = dir.path().join("owner-token").display(),
            ),
        )
        .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
            .env("XDG_CONFIG_HOME", dir.path())
            .env("HOME", dir.path())
            .env_remove("ORBIT__MCP__MODE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn server binary");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<serde_json::Value>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
        });
        let mut server = Server {
            child,
            stdin,
            rx,
            next: 1,
            _dir: dir,
        };
        server.request(
            "initialize",
            serde_json::json!({"protocolVersion":"2024-11-05","capabilities":{},
                "clientInfo":{"name":"identity-shape-test","version":"0"}}),
        );
        writeln!(
            server.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        server
    }

    fn request(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let id = self.next;
        self.next += 1;
        let frame = serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(self.stdin, "{frame}").unwrap();
        loop {
            let msg = self
                .rx
                .recv_timeout(Duration::from_secs(60))
                .expect("server answered");
            if msg["id"] == id {
                return msg;
            }
        }
    }

    /// A tool's answer as JSON, or its refusal's (message, data).
    #[cfg(feature = "write")]
    fn call(
        &mut self,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, (String, serde_json::Value)> {
        let msg = self.request(
            "tools/call",
            serde_json::json!({"name": tool, "arguments": args}),
        );
        if let Some(e) = msg.get("error") {
            return Err((
                e["message"].as_str().unwrap().to_string(),
                e["data"].clone(),
            ));
        }
        // A known tool's refusal is an `isError` result: its message,
        // then `{refused, data}` as JSON.
        if msg["result"]["isError"] == true {
            let data = msg["result"]["content"][1]["text"]
                .as_str()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
                .map(|v| v["data"].clone())
                .unwrap_or(serde_json::Value::Null);
            return Err((
                msg["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                data,
            ));
        }
        let text = msg["result"]["content"][0]["text"].as_str().unwrap();
        Ok(serde_json::from_str(text).unwrap_or(serde_json::Value::String(text.into())))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A property, with `$ref` into `$defs` (or `anyOf[$ref, null]`) followed.
fn resolved<'a>(
    schema: &'a serde_json::Value,
    prop: &'a serde_json::Value,
) -> &'a serde_json::Value {
    let link = prop
        .get("$ref")
        .or_else(|| prop["anyOf"].get(0).and_then(|a| a.get("$ref")))
        .and_then(|l| l.as_str());
    match link {
        Some(l) => &schema["$defs"][l.rsplit('/').next().unwrap()],
        None => prop,
    }
}

#[test]
fn the_served_schema_offers_one_identity_shape() {
    let mut server = Server::start();
    // A finished setup lists fewer tools; check the whole served set.
    #[cfg(feature = "write")]
    server
        .call("open_tools", serde_json::json!({"group": "all"}))
        .expect("open every tool group");
    let list = server.request("tools/list", serde_json::json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools");
    let mut checked = 0;
    for (tool, canonical, older) in table() {
        // The read-only build serves a subset; the write build serves all.
        let Some(served) = tools.iter().find(|t| t["name"] == tool) else {
            #[cfg(feature = "write")]
            panic!("{tool} is not served");
            #[cfg(not(feature = "write"))]
            continue;
        };
        checked += 1;
        let schema = &served["inputSchema"];
        let props = &schema["properties"];
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|r| r.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        for p in canonical {
            let prop = &props[*p];
            assert!(!prop.is_null(), "{tool} has no `{p}`: {schema}");
            if p.starts_with("expected_") && !p.ends_with("chain_id") {
                assert_eq!(
                    resolved(schema, prop)["pattern"],
                    ADDRESS_PATTERN,
                    "{tool}.{p} is an address"
                );
            }
            if p.starts_with("expected_") {
                assert!(!required.contains(p), "{tool}: `{p}` is an optional check");
            }
        }
        for p in older {
            // set_aside_add_chain's older `safe` was the source Safe.
            assert!(
                props[*p].is_null() || canonical.contains(p),
                "{tool}: the older `{p}` is not published: {schema}"
            );
            assert!(
                !required.contains(p) || canonical.contains(p),
                "{tool}: the older `{p}` is not required"
            );
        }
        // `safe` is required on every tool that acts on a Safe. The
        // settings drafts are per network and take it only once one exists.
        let draft = [
            "get_gas_top_up",
            "skip_erc20_allowlist",
            "get_perp_permissions",
        ];
        if canonical.first() == Some(&"safe")
            && canonical.contains(&"expected_safe")
            && !canonical.contains(&"source_safe")
            && !draft.contains(&tool)
        {
            assert!(
                required.contains(&"safe"),
                "{tool} requires `safe`: {schema}"
            );
        }
    }
    assert!(checked > 0, "no table tool is served");
    for tool in TIER_A {
        let Some(t) = tools.iter().find(|t| t["name"] == *tool) else {
            continue; // write build only
        };
        let required: Vec<&str> = t["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for p in ["safe", "expected_safe", "expected_chain_id"] {
            assert!(required.contains(&p), "Tier A {tool} still requires `{p}`");
        }
    }
}

/// An older shape is refused, with the same call in the one shape,
/// and the canonical shape is never refused for its shape.
#[cfg(feature = "write")]
#[test]
fn an_older_shape_is_refused_with_the_call_in_the_one_shape() {
    let mut server = Server::start();
    let demo = "0x0000000000000000000000000000000000000001";
    let pairs = [
        (
            "get_add_chain_context",
            serde_json::json!({"source_safe":"demo","expected_source_safe":demo,
                "expected_source_chain_id":1,"destination_chain":"base","return_to":"manage_networks"}),
            serde_json::json!({"source_safe":"demo","chain":"base"}),
        ),
        (
            "acquire_credential",
            serde_json::json!({"identity":{"safe":"demo","expected_safe":demo,"expected_chain_id":1},
                "revision":format!("0x{}","00".repeat(32))}),
            serde_json::json!({"safe":"demo","revision":format!("0x{}","00".repeat(32))}),
        ),
        (
            "set_aside_add_chain",
            serde_json::json!({"safe":"demo","chain":"base"}),
            serde_json::json!({"source_safe":"demo","chain":"base"}),
        ),
        (
            "get_checkout_draft",
            serde_json::json!({"safe":"demo","expected_safe":demo,"expected_chain_id":1,
                "module":"0x0000000000000000000000000000000000000002"}),
            serde_json::json!({"safe":"demo"}),
        ),
    ];
    for (tool, older, canonical) in pairs {
        let (msg, data) = server
            .call(tool, older.clone())
            .expect_err("an older shape is refused");
        assert!(msg.starts_with("Nothing was done"), "{tool}: {msg}");
        assert_eq!(data["code"], "identity_shape_removed", "{tool}: {data}");
        assert_eq!(data["removed_in"], "0.1.5", "{tool}");
        assert!(data["use_instead"].is_object(), "{tool}: {data}");
        if let Err((_, data)) = server.call(tool, canonical.clone()) {
            assert_ne!(data["code"], "identity_shape_removed", "{tool}");
        }
    }
}

/// Never a guess: an address alone names no Safe, and both forms at once are
/// refused, each with the fix in plain words.
#[cfg(feature = "write")]
#[test]
fn an_address_alone_or_both_forms_are_refused_with_the_fix() {
    let mut server = Server::start();
    let demo = "0x0000000000000000000000000000000000000001";
    let (msg, data) = server
        .call(
            "get_watchdog_settings",
            serde_json::json!({"expected_safe": demo}),
        )
        .unwrap_err();
    assert!(msg.contains("`safe`"), "{msg}");
    assert!(msg.contains("list_safes"), "{msg}");
    assert_eq!(data["missing"], serde_json::json!(["safe"]));
    let (msg, _) = server
        .call(
            "acquire_credential",
            serde_json::json!({"safe":"demo","identity":{"safe":"demo","expected_safe":demo,
                "expected_chain_id":1},"revision":format!("0x{}","00".repeat(32))}),
        )
        .unwrap_err();
    assert!(msg.starts_with("Give the Safe once"), "{msg}");
    let (msg, _) = server
        .call(
            "get_watchdog_settings",
            serde_json::json!({"safe":"demo","expected_chain_id":8453}),
        )
        .unwrap_err();
    assert!(
        msg.starts_with("Nothing was done: \"demo\" is set up on Ethereum (1), not Base (8453)."),
        "{msg}"
    );
}
