//! A host reaches the guides over the MCP connection, as a tool and as resources, and the served
//! bytes are the shipped ones for this build.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn rpc(
    stdin: &mut std::process::ChildStdin,
    rx: &mpsc::Receiver<serde_json::Value>,
    id: u64,
    body: &str,
) -> serde_json::Value {
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":{id},{body}}}"#).unwrap();
    loop {
        let v = rx.recv_timeout(Duration::from_secs(30)).expect("answer");
        if v["id"] == id {
            return v;
        }
    }
}

#[test]
fn guides_are_served_as_a_tool_and_as_resources_without_a_config() {
    // No config at all: the diagnostic server must still serve the guides.
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("XDG_CONFIG_HOME", dir.path())
        .env("HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                let _ = tx.send(v);
            }
        }
    });
    let init = rpc(
        &mut stdin,
        &rx,
        1,
        r#""method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"guides","version":"0"}}"#,
    );
    assert!(
        init["result"]["capabilities"]["resources"].is_object(),
        "{init}"
    );
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();

    let idx = rpc(
        &mut stdin,
        &rx,
        2,
        r#""method":"tools/call","params":{"name":"get_guide","arguments":{}}"#,
    );
    let idx: serde_json::Value =
        serde_json::from_str(idx["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let names: Vec<String> = idx["guides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["name"].as_str().unwrap().to_string())
        .collect();
    let mut dirs: Vec<String> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/skills"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort();
    assert_eq!(names, dirs);

    let one = rpc(
        &mut stdin,
        &rx,
        3,
        r#""method":"tools/call","params":{"name":"get_guide","arguments":{"name":"orbit-onboarding"}}"#,
    );
    let one: serde_json::Value =
        serde_json::from_str(one["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let guide = one["guide"].as_str().unwrap();
    assert!(guide.contains("name: orbit-onboarding"));
    assert!(guide.contains(&format!("version: {}", env!("CARGO_PKG_VERSION"))));
    assert_eq!(
        guide.contains("write-build-only"),
        cfg!(feature = "write"),
        "read-only strips regions"
    );

    let list = rpc(
        &mut stdin,
        &rx,
        4,
        r#""method":"resources/list","params":{}"#,
    );
    assert_eq!(
        list["result"]["resources"].as_array().unwrap().len(),
        dirs.len()
    );
    let read = rpc(
        &mut stdin,
        &rx,
        5,
        r#""method":"resources/read","params":{"uri":"orbit://guides/orbit-onboarding"}"#,
    );
    assert_eq!(
        read["result"]["contents"][0]["text"].as_str().unwrap(),
        guide
    );
    let _ = child.kill();
    let _ = child.wait();
}
