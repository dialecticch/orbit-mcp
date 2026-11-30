//! The runtime build identity is reachable by the agent: `health_check.version` is byte-equal to
//! `serverInfo.version`, both derived from the single `BUILD_IDENTITY` expression.
//!
//! Driven over stdio against the built binary in both variants, offline (dead-port RPC, fork probe
//! off).

use std::io::Write;
use std::process::{Command, Stdio};

/// With no config the diagnostic server serves the same build identity, and when a valid config
/// appears it promotes itself to the full surface and sends tools/list_changed.
#[test]
fn diagnostic_mode_serves_identity_and_promotes_without_restart() {
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    // NOTE: no config file yet.

    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", &xdg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("server spawns");
    let mut stdin = child.stdin.take().unwrap();

    // Read stdout progressively so each phase waits for its responses.
    let stdout_pipe = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout_pipe)
            .lines()
            .map_while(Result::ok)
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let recv = |what: &str| -> String {
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    };

    stdin
        .write_all(
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"cc102","version":"1"}}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"orbit_status","arguments":{}}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
                "\n",
            )
            .as_bytes(),
        )
        .unwrap();
    stdin.flush().unwrap();

    let mut handshake_version = None;
    let mut status_version = None;
    let mut pre_tools: Vec<String> = Vec::new();
    let mut seen = 0;
    while seen < 3 {
        let line = recv("phase-A responses (ids 1-3)");
        let msg: serde_json::Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("non-JSON on the wire: {e}: {line}"));
        match msg.get("id").and_then(|i| i.as_i64()) {
            Some(1) => {
                handshake_version = msg["result"]["serverInfo"]["version"]
                    .as_str()
                    .map(str::to_string);
                seen += 1;
            }
            Some(2) => {
                let text = msg["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_else(|| panic!("unexpected id=2 shape: {line}"));
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                status_version = body["version"].as_str().map(str::to_string);
                seen += 1;
            }
            Some(3) => {
                pre_tools = msg["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t["name"].as_str().unwrap().to_string())
                    .collect();
                seen += 1;
            }
            _ => {}
        }
    }

    // Phase A is fully answered; only now does the config appear (as `orbit-mcp onboard` writes it).
    std::fs::write(
        xdg.join("orbit/config.toml"),
        format!(
            r#"[mcp]
position_index_db = "{d}/t.db"
audit_log = "{d}/audit.jsonl"

[owner]
enabled = false

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[fork]
probe = "off"

[safes.promoted]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#,
            d = dir.path().display()
        ),
    )
    .unwrap();

    // The watcher (2s interval) must promote and announce it.
    let list_changed = loop {
        let line = recv("notifications/tools/list_changed after the config appeared");
        let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
        if msg.get("method").and_then(|m| m.as_str()) == Some("notifications/tools/list_changed") {
            break true;
        }
    };
    // A host that hasn't refreshed its cached tools may still call status.
    // Server promotion must not claim that the host accepted the new catalog.
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc":"2.0","id":40,"method":"tools/call","params":{"name":"orbit_status","arguments":{}}})).unwrap();
    stdin.flush().unwrap();
    loop {
        let msg: serde_json::Value =
            serde_json::from_str(&recv("promoted status before host catalog refresh")).unwrap();
        if msg["id"] == 40 {
            let status: serde_json::Value =
                serde_json::from_str(msg["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(status["host_tool_catalog"], "unverified");
            assert!(status["server_tool_count"].as_u64().unwrap() > 1);
            assert!(status["next"].as_str().unwrap().contains("tools/list"));
            break;
        }
    }
    stdin
        .write_all(concat!(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#, "\n").as_bytes())
        .unwrap();
    stdin.flush().unwrap();
    let post_tools: Vec<String> = loop {
        let line = recv("the post-promotion tools/list (id 4)");
        let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
        if msg.get("id").and_then(|i| i.as_i64()) == Some(4) {
            break msg["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect();
        }
    };
    drop(stdin);
    let _ = child.wait();

    // Identity is byte-identical with and without a config, and agent-reachable via orbit_status.
    assert_eq!(
        handshake_version.as_deref(),
        Some(orbit_mcp::BUILD_IDENTITY),
        "diagnostic serverInfo must carry the ONE identity expression"
    );
    assert_eq!(
        status_version.as_deref(),
        Some(orbit_mcp::BUILD_IDENTITY),
        "orbit_status must carry the identity — diagnostic mode had NO agent-reachable build id"
    );
    // Promotion happens without a restart.
    assert_eq!(
        pre_tools,
        vec!["get_guide".to_string(), "orbit_status".to_string()],
        "before the config exists, the surface is the diagnostic tool and the \
         read-only guides (get_guide is served in diagnostic mode too, W6)"
    );
    assert!(
        post_tools.iter().any(|t| t == "health_check") && post_tools.len() > 1,
        "after the config appeared the FULL surface must be served without a restart; got {post_tools:?}"
    );
    assert!(
        list_changed,
        "the transition must be announced via notifications/tools/list_changed"
    );
}

#[test]
fn handshake_and_health_check_serve_the_same_build_identity() {
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    std::fs::write(
        xdg.join("orbit/config.toml"),
        format!(
            r#"[mcp]
position_index_db = "{d}/t.db"
audit_log = "{d}/audit.jsonl"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[fork]
probe = "off"

[safes.identity]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#,
            d = dir.path().display()
        ),
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", &xdg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("server spawns");

    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"runtime-identity","version":"1"}}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"health_check","arguments":{}}}"#,
                "\n",
            )
            .as_bytes(),
        )
        .unwrap();
    drop(stdin); // EOF; the server answers what it read, then exits.

    let out = child.wait_with_output().expect("server exits");
    let stdout = String::from_utf8_lossy(&out.stdout);

    let mut handshake_version = None;
    let mut health_version = None;
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        let msg: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("non-JSON on the wire: {e}: {line}"));
        match msg.get("id").and_then(|i| i.as_i64()) {
            Some(1) => {
                handshake_version = msg["result"]["serverInfo"]["version"]
                    .as_str()
                    .map(str::to_string);
            }
            Some(2) => {
                let text = msg["result"]["content"][0]["text"]
                    .as_str()
                    .expect("health_check answers with text");
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                health_version = body["version"].as_str().map(str::to_string);
            }
            _ => {}
        }
    }

    let handshake_version = handshake_version.expect("initialize answered with serverInfo");
    let health_version = health_version.expect("health_check answered with a version field");
    assert_eq!(
        handshake_version, health_version,
        "the handshake and the tool surface must serve the SAME identity"
    );
    assert_eq!(
        health_version,
        orbit_mcp::BUILD_IDENTITY,
        "both must be the one shared expression"
    );
    // Shape check: version+sha, so an operator can compare against
    // `orbit-mcp --version` (which prints `version (sha)`).
    assert!(
        health_version.contains('+'),
        "identity must carry the sha: {health_version}"
    );
}
