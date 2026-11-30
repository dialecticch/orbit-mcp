//! `doctor`'s host-load check starts Orbit in its list-only mode. With no host
//! running it answers `tools/list`, takes no instance lock, starts no poller
//! and no owner page, and leaves by itself when its input closes; it is never
//! killed.

fn write_config(dir: &std::path::Path) {
    let cfg_dir = dir.join("orbit");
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

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            token = dir.join("owner-token").display(),
        ),
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn the_load_check_lists_tools_and_starts_nothing_acting() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path());
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    let home = dir.path().display().to_string();
    let state_s = state.display().to_string();
    let r = orbit_mcp::host_ops::host_load_check_with(
        exe,
        std::time::Duration::from_secs(60),
        &[
            ("HOME", &home),
            ("XDG_CONFIG_HOME", &home),
            ("ORBIT_STATE_DIR", &state_s),
        ],
    )
    .unwrap();
    assert!(r.tools > 0, "{r:?}");
    assert!(r.exited_cleanly, "left by itself once its input closed");
    // No instance lock, no owner page lock, no poller heartbeat, no token.
    for path in [
        state.join("kit.lock"),
        state.join("owner-endpoint.lock"),
        dir.path().join("owner-token"),
    ] {
        assert!(!path.exists(), "{} was created", path.display());
    }
    let beats = orbit_mcp::reliability::heartbeat_dir_in(&state);
    let any_beat = std::fs::read_dir(&beats)
        .map(|d| d.count() > 0)
        .unwrap_or(false);
    assert!(!any_beat, "a poller wrote a heartbeat");
}

/// In the load-check mode a `tools/call` is refused, and a config that can't be
/// loaded never starts the diagnostic server (which could take the lock).
#[cfg(unix)]
#[test]
fn the_load_check_refuses_calls_and_takes_no_lock_without_a_config() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    // No config at all.
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("ORBIT_LOAD_CHECK", "1")
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("ORBIT_STATE_DIR", &state)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for f in [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"health_check","arguments":{}}}),
    ] {
        writeln!(stdin, "{f}").unwrap();
    }
    drop(stdin);
    let out: Vec<serde_json::Value> = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect();
    let status = child.wait().unwrap();
    assert!(status.success());
    let by_id = |id: i64| out.iter().find(|v| v["id"] == id).cloned().unwrap();
    assert!(by_id(1)["result"]["serverInfo"]["name"] == "orbit");
    assert!(by_id(2)["result"]["tools"].as_array().unwrap().len() > 10);
    let call = by_id(3);
    assert!(call.get("result").is_none(), "{call}");
    assert!(
        call["error"]["message"]
            .as_str()
            .unwrap()
            .contains("only lists its tools")
    );
    for path in [state.join("kit.lock"), state.join("owner-endpoint.lock")] {
        assert!(!path.exists(), "{} was created", path.display());
    }
}
