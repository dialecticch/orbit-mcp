//! An Orbit started before `orbit-mcp init` boots in diagnostic mode, then
//! promotes itself when the starter config appears. The owner page that promotion
//! starts must answer the setup status exactly as
//! `orbit-mcp call get_onboarding_status` does, with no restart.
//!
//! Driven against the BUILT binary with `init`'s own starter config, offline
//! (dead-port RPC, fork probe off).
#![cfg(feature = "write")]

use std::io::Write;
use std::process::{Command, Stdio};

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[tokio::test]
async fn owner_page_started_by_promotion_answers_the_setup_status() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = home.join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    let port = free_port();
    let bin = env!("CARGO_BIN_EXE_orbit-mcp");

    // 1. Orbit starts with no config: diagnostic mode.
    let mut child = Command::new(bin)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("server spawns");
    let mut stdin = child.stdin.take().unwrap();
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
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"promotion","version":"1"}}}}}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    stdin.flush().unwrap();
    loop {
        let msg: serde_json::Value = serde_json::from_str(&recv("initialize")).unwrap();
        if msg["id"] == 1 {
            break;
        }
    }

    // 2. `orbit-mcp init` writes the starter config (staged elsewhere, then
    // made offline and moved into place in one rename).
    let stage = dir.path().join("stage");
    std::fs::create_dir_all(stage.join("xdg/orbit")).unwrap();
    let out = Command::new(bin)
        .arg("init")
        .env("HOME", &stage)
        .env("XDG_CONFIG_HOME", stage.join("xdg"))
        .output()
        .expect("init runs");
    assert!(out.status.success(), "init: {out:?}");
    let starter = std::fs::read_to_string(stage.join("xdg/orbit/config.toml")).unwrap();
    let mut offline = String::new();
    let mut in_rpc = false;
    for line in starter.lines() {
        if line.starts_with('[') {
            in_rpc = line.trim() == "[rpc_urls]";
            offline.push_str(line);
            offline.push('\n');
            if in_rpc {
                offline
                    .push_str("mainnet = \"http://127.0.0.1:1\"\nbase = \"http://127.0.0.1:1\"\n");
            }
            continue;
        }
        if in_rpc && !line.trim_start().starts_with('#') && line.contains('=') {
            continue;
        }
        offline.push_str(line);
        offline.push('\n');
    }
    offline.push_str(&format!(
        "\n[owner]\nport = {port}\n\n[fork]\nprobe = \"off\"\n"
    ));
    let tmp = xdg.join("orbit/config.toml.tmp");
    std::fs::write(&tmp, offline).unwrap();
    std::fs::rename(&tmp, xdg.join("orbit/config.toml")).unwrap();

    // 3. Promotion re-advertises the full surface.
    loop {
        let msg: serde_json::Value =
            serde_json::from_str(&recv("notifications/tools/list_changed")).unwrap();
        if msg["method"] == "notifications/tools/list_changed" {
            break;
        }
    }

    // 4. The owner page answers the setup status, as the CLI does.
    let token_file = home.join(".orbit/owner-token");
    let token = std::fs::read_to_string(&token_file)
        .unwrap_or_else(|e| panic!("owner token at {}: {e}", token_file.display()));
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/api/console/get_onboarding_status");
    let page: serde_json::Value = client
        .post(&url)
        .bearer_auth(token.trim())
        .json(&serde_json::json!({"chain": "base"}))
        .send()
        .await
        .expect("owner page reachable after promotion")
        .error_for_status()
        .expect("status read answers 200")
        .json()
        .await
        .unwrap();
    let cli = Command::new(bin)
        .args(["call", "get_onboarding_status"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .expect("cli runs");
    let cli: serde_json::Value =
        serde_json::from_slice(&cli.stdout).unwrap_or_else(|e| panic!("cli json: {e}: {cli:?}"));

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(page["current"], "access_code", "{page}");
    assert_eq!(page["access_code"]["needed"], true, "{page}");
    assert_eq!(page["current"], cli["current"], "page and CLI agree");
    assert_eq!(
        page["access_code"], cli["access_code"],
        "page and CLI agree"
    );
}
