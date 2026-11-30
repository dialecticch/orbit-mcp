//! A config.toml broken on a line that holds a key starts Orbit in diagnostic
//! mode; neither its status answer nor its log carries the key. The load error
//! is a location and a fixed sentence, never the parser's text.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

#[test]
fn a_broken_config_line_never_reaches_the_fallback_server_or_its_log() {
    const KEY: &str = "k-SECRET";
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    std::fs::write(
        xdg.join("orbit/config.toml"),
        format!("[mcp]\npoll_interval_s = 60\n\n[tenderly]\naccess_key = '{KEY}\n"),
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", &xdg)
        .env("ORBIT_STATE_DIR", dir.path().join("state"))
        .env("RUST_LOG", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
    stdin
        .write_all(
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"n1","version":"1"}}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"orbit_status","arguments":{}}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"health_check","arguments":{}}}"#,
                "\n",
            )
            .as_bytes(),
        )
        .unwrap();
    stdin.flush().unwrap();

    let mut answers = Vec::new();
    let mut status = None;
    while answers.len() < 3 {
        let line = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the fallback server answers");
        let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
        if msg.get("id").is_some() {
            if msg["id"] == 2 {
                status = msg["result"]["content"][0]["text"]
                    .as_str()
                    .map(|t| serde_json::from_str::<serde_json::Value>(t).unwrap());
            }
            answers.push(line);
        }
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let mut log = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();

    let status = status.expect("orbit_status answered");
    assert_eq!(status["state"], "not_configured", "{status}");
    let problem = status["problem"].as_str().unwrap();
    assert!(
        problem.contains("line ") && problem.contains("the config file isn't valid TOML"),
        "{problem}"
    );
    assert!(
        log.contains("DIAGNOSTIC MODE"),
        "the startup log line is missing, so the check below proves nothing: {log}"
    );
    for (what, text) in [("answers", answers.join("\n")), ("log", log)] {
        assert!(!text.contains(KEY), "the key reached the {what}: {text}");
        assert!(
            !text.contains("SECRET"),
            "part of the key reached the {what}: {text}"
        );
    }
}
