//! The startup line reaches stderr, carries the tool count, and never an environment value. stdout
//! stays the protocol wire.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn spawn_and_read_diag(dir: &std::path::Path, with_config: bool) -> String {
    if with_config {
        let cfg = dir.join("orbit");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("config.toml"),
            format!(
                "[mcp]\nposition_index_db = \"{}\"\naudit_log = \"{}\"\n\n[owner]\nport = 0\ntoken_file = \"{}\"\n\n[fork]\nprobe = \"off\"\n\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n\n[safes.demo]\nchain = \"mainnet\"\nsafe = \"0x0000000000000000000000000000000000000001\"\nmodule = \"0x0000000000000000000000000000000000000002\"\nrootfile = \"local:{}/tests/fixtures/uniswap-x-filler-20260617.toml\"\ndefault_context = true\n",
                dir.join("t.db").display(),
                dir.join("audit.jsonl").display(),
                dir.join("owner-token").display(),
                env!("CARGO_MANIFEST_DIR"),
            ),
        )
        .unwrap();
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    // A non-UTF-8 name and value: the diagnostics line must not panic the
    // server (`std::env::vars()` would, before it serves).
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        cmd.env(
            std::ffi::OsString::from_vec(b"ORBIT_PROBE_\xff".to_vec()),
            std::ffi::OsString::from_vec(vec![0xff, 0xfe]),
        );
    }
    let mut child = cmd
        .env("XDG_CONFIG_HOME", dir)
        .env("HOME", dir)
        .env("ORBIT_KEYSTORE_PASSPHRASE", "probe-value-7f3a-not-real")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("startup diagnostics") && tx.send(line).is_err() {
                return;
            }
        }
    });
    let (otx, orx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = otx.send(line);
        }
    });
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"diag","version":"0"}}}}}}"#).unwrap();
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("a startup diagnostics line on stderr");
    let first = orx
        .recv_timeout(Duration::from_secs(30))
        .expect("initialize answer");
    assert!(
        !first.contains("startup diagnostics"),
        "the line must never reach stdout"
    );
    let _ = child.kill();
    let _ = child.wait();
    line
}

#[test]
fn startup_diagnostics_name_env_vars_but_never_their_values() {
    let dir = tempfile::tempdir().unwrap();
    let line = spawn_and_read_diag(dir.path(), true);
    assert!(line.contains("\"tool_count\":"), "{line}");
    assert!(line.contains("\"tools_list_bytes\":"), "{line}");
    assert!(line.contains("ORBIT_KEYSTORE_PASSPHRASE"), "{line}");
    assert!(!line.contains("probe-value-7f3a"), "a value leaked: {line}");
    assert!(!line.contains("127.0.0.1:1"), "no RPC url: {line}");
}

#[test]
fn diagnostic_mode_logs_the_same_line() {
    let dir = tempfile::tempdir().unwrap();
    let line = spawn_and_read_diag(dir.path(), false);
    assert!(line.contains("\"mode\":\"diagnostic\""), "{line}");
    assert!(
        line.contains("\"tools_list_bytes\":null"),
        "unmeasured, not 0: {line}"
    );
    assert!(!line.contains("probe-value-7f3a"), "{line}");
}
