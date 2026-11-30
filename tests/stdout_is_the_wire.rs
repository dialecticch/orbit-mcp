//! On a stdio MCP server, stdout is the JSON-RPC wire.
//!
//! In-process library code (such as the transpiler's `✅ Rootfile successfully transpiled to: …`)
//! must never print onto it. The server takes exclusive ownership of the protocol descriptor at
//! startup and points fd 1 at stderr for all other code; this asserts that holds, with a positive
//! control: the server is asked to emit a deliberately non-JSON line the way the transpiler does,
//! and it must never appear on the wire.
//!
//! The CLI has the same property: for `orbit-mcp <tool>` stdout carries the tool's JSON, which
//! agents and scripts parse. Both surfaces claim fd 1 through one helper and carry the same
//! positive control.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn server_binary() -> std::path::PathBuf {
    // The integration-test binary lives beside the built server.
    let mut p = std::env::current_exe().expect("test exe");
    p.pop();
    if p.ends_with("deps") {
        p.pop();
    }
    p.join("orbit-mcp")
}

/// Minimal config that boots: one safe, no rootfile (unrooted is fine — this
/// test is about the transport, not the safe).
fn write_config(dir: &std::path::Path) -> std::path::PathBuf {
    let cfg_dir = dir.join(".config/orbit");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let path = cfg_dir.join("config.toml");
    std::fs::write(
        &path,
        format!(
            r#"
[mcp]
mode = "read-only"
position_index_db = "{db}"
audit_log = "{audit}"

[fork]
probe = "off"

[rpc_urls]
base = "http://127.0.0.1:59999"

[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
        ),
    )
    .unwrap();
    path
}

/// Drive the real server over stdio and return every line it wrote to stdout.
fn handshake_stdout(stray: bool) -> Vec<String> {
    let bin = server_binary();
    if !bin.exists() {
        panic!(
            "server binary not built at {} — this test drives the real process, because the \
             defect is a process-wide file-descriptor property that no in-process test can see",
            bin.display()
        );
    }
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path());

    let mut cmd = Command::new(&bin);
    cmd.env_clear()
        .env("HOME", dir.path())
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stray {
        cmd.env("ORBIT_TEST_STRAY_STDOUT", "1");
    }
    let mut child = cmd.spawn().expect("spawn server");

    {
        let stdin = child.stdin.as_mut().unwrap();
        stdin
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{},\"clientInfo\":{\"name\":\"t\",\"version\":\"1\"}}}\n",
            )
            .unwrap();
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n")
            .unwrap();
        stdin.flush().unwrap();
    }

    // Read until we have the second response, then stop the server.
    let stdout = child.stdout.take().unwrap();
    let mut lines = Vec::new();
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let done = line.contains("\"id\":2");
        lines.push(line);
        if done || lines.len() > 40 {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    lines
}

#[test]
fn nothing_but_json_rpc_reaches_the_protocol_stream() {
    for line in handshake_stdout(false) {
        serde_json::from_str::<serde_json::Value>(&line).unwrap_or_else(|e| {
            panic!(
                "a non-JSON line reached the MCP wire, which corrupts the protocol: {e}\n  {line}"
            )
        });
    }
}

/// The positive control: make something print on purpose, the way the transpiler does, since a
/// server that stopped redirecting looks clean until something prints.
#[test]
fn a_stray_library_print_never_reaches_the_wire() {
    let lines = handshake_stdout(true);
    assert!(
        !lines.is_empty(),
        "no responses at all — the handshake itself failed, so this proves nothing"
    );
    for line in &lines {
        assert!(
            !line.contains("STRAY-NOT-JSON"),
            "the deliberate stray print reached the protocol stream: {line}"
        );
        serde_json::from_str::<serde_json::Value>(line)
            .unwrap_or_else(|e| panic!("non-JSON on the wire: {e}\n  {line}"));
    }
    // And the handshake still worked, so the redirect did not cost us the
    // real stdout.
    assert!(
        lines.iter().any(|l| l.contains("\"id\":1")),
        "initialize was never answered: {lines:?}"
    );
}

/// Run the real CLI for one tool and return (stdout, stderr).
///
/// `get_onboarding_status` against an unreachable RPC: Orbit answers in `Tri`
/// unknowns rather than failing, so this stays offline and deterministic while
/// still exercising the full dispatch path.
fn cli_stdout(stray: bool) -> (String, String) {
    let bin = server_binary();
    assert!(
        bin.exists(),
        "binary not built at {} — this test drives the real process, because the \
         defect is a process-wide file-descriptor property",
        bin.display()
    );
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path());

    let mut cmd = Command::new(&bin);
    cmd.arg("get_onboarding_status")
        .env_clear()
        .env("HOME", dir.path())
        .env("PATH", "/usr/bin:/bin");
    if stray {
        cmd.env("ORBIT_TEST_STRAY_STDOUT", "1");
    }
    let out = cmd.output().expect("run the CLI");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn the_cli_emits_exactly_one_json_document() {
    let (stdout, stderr) = cli_stdout(false);
    serde_json::from_str::<serde_json::Value>(&stdout).unwrap_or_else(|e| {
        panic!(
            "the CLI's stdout is not one JSON document — an agent parsing it fails \
             here: {e}\n  first line: {}\n  stderr: {stderr}",
            stdout.lines().next().unwrap_or("<empty>")
        )
    });
}

/// The CLI's positive control: a CLI that stopped redirecting stray output looks clean until
/// something prints.
#[test]
fn a_stray_library_print_never_reaches_the_cli_result() {
    let (stdout, stderr) = cli_stdout(true);
    assert!(
        !stdout.contains("STRAY-NOT-JSON"),
        "the deliberate stray print reached the CLI's stdout:\n{stdout}"
    );
    assert!(
        stderr.contains("STRAY-NOT-JSON"),
        "the stray line vanished rather than moving to stderr — it is diagnostic \
         output a human debugging a compose still needs:\n{stderr}"
    );
    // And the result still came through, so the redirect did not cost us the
    // real stdout.
    serde_json::from_str::<serde_json::Value>(&stdout)
        .unwrap_or_else(|e| panic!("no usable result after the redirect: {e}\n{stdout}"));
}
