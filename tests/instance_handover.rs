//! At the process level, a server retires only itself, and two live agent apps on one Orbit both
//! stay connected.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 delivers nothing.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

struct Host {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<serde_json::Value>,
}

fn start_host(dir: &std::path::Path) -> Host {
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("XDG_CONFIG_HOME", dir)
        // Hermetic: keep the spawned server off the developer's real state dir.
        .env("HOME", dir)
        .env_remove("ORBIT_STATE_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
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
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"handover","version":"0"}}}}}}"#).unwrap();
    let init = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("initialize");
    assert_eq!(init["id"], 1);
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    Host { child, stdin, rx }
}

fn health(host: &mut Host, id: u64) -> serde_json::Value {
    writeln!(host.stdin, r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"health_check","arguments":{{"detail":true}}}}}}"#).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let v = host
            .rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("health_check answer");
        if v["id"] == id {
            let text = v["result"]["content"][0]["text"].as_str().unwrap();
            return serde_json::from_str(text).unwrap();
        }
    }
}

#[test]
fn two_live_hosts_share_one_state_dir_and_both_survive() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path());
    let mut first = start_host(dir.path());
    let mut second = start_host(dir.path());

    let a = health(&mut first, 10);
    let b = health(&mut second, 11);
    assert_eq!(a["instance"]["role"], "acting", "{}", a["instance"]);
    assert_eq!(b["instance"]["role"], "observing", "{}", b["instance"]);
    assert_eq!(b["instance"]["acting_pid"], first.child.id());
    assert_eq!(b["instance"]["acting_kind"], "mcp");
    let role = b["blocking"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["what"] == "instance_role")
        .expect("observer reports its role");
    assert_eq!(role["status"], "informational");

    std::thread::sleep(Duration::from_secs(8));
    assert!(
        alive(first.child.id()) && alive(second.child.id()),
        "neither host may retire"
    );
    let _ = first.child.kill();
    let _ = second.child.kill();
    let _ = first.child.wait();
    let _ = second.child.wait();
}

#[test]
fn an_orphaned_server_retires_itself_and_a_parented_one_stays() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path());
    let pidfile = dir.path().join("server.pid");
    let logfile = dir.path().join("server.log");
    // The shell keeps the test's pipe on fd 3 and hands it to the server as
    // stdin explicitly (an async command otherwise gets /dev/null), records
    // the server's pid, then becomes `sleep` — the server's parent.
    let mut parent = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"exec 3<&0; "$1" <&3 >/dev/null 2>"$3" & echo $! > "$2"; exec sleep 600"#)
        .arg("sh")
        .arg(env!("CARGO_BIN_EXE_orbit-mcp"))
        .arg(&pidfile)
        .arg(&logfile)
        .env("XDG_CONFIG_HOME", dir.path())
        .env("HOME", dir.path())
        .env_remove("ORBIT_STATE_DIR")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    // Kept open for the whole test: the server's stdin never closes, so
    // only the parent change can retire it.
    let _held_stdin = parent.stdin.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid: u32 = loop {
        if let Ok(s) = std::fs::read_to_string(&pidfile)
            && let Ok(p) = s.trim().parse()
        {
            break p;
        }
        assert!(Instant::now() < deadline, "the server never started");
        std::thread::sleep(Duration::from_millis(100));
    };

    // NON-VACUITY: with its parent alive and stdin open, it stays.
    // The watchdog starts just after the startup diagnostics line; poll for
    // it (generous bound) instead of guessing a boot time.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !std::fs::read_to_string(&logfile)
        .map(|l| l.contains("startup diagnostics"))
        .unwrap_or(false)
    {
        assert!(
            Instant::now() < deadline,
            "the server never finished booting"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        alive(pid),
        "a parented server with an open stdin must not retire"
    );

    parent.kill().unwrap();
    let _ = parent.wait();
    let deadline = Instant::now() + Duration::from_secs(15);
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "an orphaned server must retire itself within a few ticks"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}
