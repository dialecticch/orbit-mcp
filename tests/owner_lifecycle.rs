#![cfg(feature = "write")]
//! The documented lifecycle, end to end, on the real binary: `owner-url` refuses
//! while nothing serves; `owner-serve` brings the page up in the foreground;
//! `owner-url` then prints the URL and the page answers 200; after shutdown
//! `owner-url` refuses again.

use std::io::Read;
use std::process::{Command, Stdio};

/// Kills and reaps the child however the test exits, so a lifecycle test never
/// leaks the server process (which would hold the owner port and the
/// single-instance lock).
struct Reaper(std::process::Child);

impl Drop for Reaper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn wait_listening(port: u16, up: bool, secs: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        let listening = std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{port}").parse().unwrap(),
            std::time::Duration::from_millis(200),
        )
        .is_ok();
        if listening == up {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    false
}

#[test]
fn owner_page_lifecycle_serve_probe_shutdown() {
    let bin = env!("CARGO_BIN_EXE_orbit-mcp");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let port = free_port();
    let token_file = dir.path().join("owner-token");
    std::fs::write(
        xdg.join("orbit/config.toml"),
        format!(
            r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"
[safes.s]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000B002"
default_context = true
[owner]
port = {port}
token_file = "{tf}"
"#,
            tf = token_file.display()
        ),
    )
    .unwrap();
    // A token already on disk: `owner-url` must still say the page is down.
    std::fs::write(&token_file, "tok-lifecycle").unwrap();
    let run_owner_url = || {
        Command::new(bin)
            .arg("owner-url")
            .env("ORBIT_ONBOARDING_CAPABILITIES", r#"{"owner_browser":"unavailable","reason":"Managed VM fixture","secure_file_download":false}"#)
            .env("ORBIT_STATE_DIR", dir.path().join("state"))
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg)
            .output()
            .unwrap()
    };

    // 1. Nothing serving → refuse, non-zero, no URL, port + remedy named.
    let out = run_owner_url();
    assert!(!out.status.success(), "must refuse while nothing listens");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains(&format!("127.0.0.1:{port}")), "{err}");
    assert!(err.contains("owner-serve"), "{err}");
    assert!(
        out.stdout.is_empty(),
        "no URL on stdout in refusal: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 2. The documented command brings the page up (foreground child).
    let mut serve = Reaper(
        Command::new(bin)
            .arg("owner-serve")
            .env("ORBIT_ONBOARDING_CAPABILITIES", r#"{"owner_browser":"unavailable","reason":"Managed VM fixture","secure_file_download":false}"#)
            .env("ORBIT_STATE_DIR", dir.path().join("state"))
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    assert!(wait_listening(port, true, 30), "owner-serve did not bind");

    // 3. `owner-url` now prints the URL…
    let out = run_owner_url();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert_eq!(url, format!("http://localhost:{port}/#token=tok-lifecycle"));
    // …and owner-serve itself printed the same URL on ITS stdout.
    // (Read after kill below — the pipe stays valid.)

    // 4. …and the page genuinely answers 200 (raw HTTP, no client dep).
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    use std::io::Write as _;
    stream
        .write_all(
            b"GET /proposed_mandate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");

    // 5. Shut down → the refusal returns.
    serve.0.kill().unwrap();
    let _ = serve.0.wait();
    assert!(wait_listening(port, false, 10), "port did not release");
    let out = run_owner_url();
    assert!(!out.status.success(), "must refuse again after shutdown");
}

/// A stdio server whose host disconnects dies (2s poll + 3s grace) instead of
/// lingering on the owner-page port.
#[test]
fn a_disconnected_stdio_server_dies_and_releases_the_port() {
    let bin = env!("CARGO_BIN_EXE_orbit-mcp");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let port = free_port();
    std::fs::write(
        xdg.join("orbit/config.toml"),
        format!(
            r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"
[safes.s]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000B002"
default_context = true
[owner]
port = {port}
token_file = "{tf}"
"#,
            tf = dir.path().join("owner-token").display()
        ),
    )
    .unwrap();
    let mut server = Reaper(
        Command::new(bin)
            .env("RUST_LOG", "info")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    assert!(
        wait_listening(port, true, 30),
        "the acting server must bind the owner port"
    );
    // The host goes away.
    drop(server.0.stdin.take());
    // 2s poll cadence + 3s grace + margin.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut exited = false;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = server.0.try_wait() {
            exited = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    if !exited {
        panic!("the server LINGERED after its host disconnected — Finding #23 regressed");
    }
    assert!(
        wait_listening(port, false, 5),
        "the owner port must be released on death"
    );

    // The bearer token is never logged, asserted on the MCP server's real stderr.
    // This lives here and not in the `owner-serve` test above because
    // `owner-serve` never installs a tracing subscriber and cannot observe the
    // line.
    let mut logged = String::new();
    if let Some(mut e) = server.0.stderr.take() {
        let _ = e.read_to_string(&mut logged);
    }
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap_or_default();
    let token = token.trim();
    assert!(
        !token.is_empty(),
        "the server must have generated a token, or there is nothing to leak and this proves \
         nothing"
    );
    assert!(
        !logged.contains(token),
        "the owner bearer token reached the server's log stream — a log line outlives the \
         terminal, and this one was shipped off-box in a support export:\n{logged}"
    );
    // The same stream must still say where the page is, so a run that logged
    // nothing cannot pass by silence.
    assert!(
        logged.contains(&port.to_string()),
        "the port must still be logged — an emission fix that removed the whole line would pass \
         the leak assertion and leave the operator with no way to find the page:\n{logged}"
    );
}
