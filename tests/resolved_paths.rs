//! `ORBIT_STATE_DIR` and `XDG_CONFIG_HOME` choose which keys and config Orbit loads. Whoever writes
//! the host entry controls them, so the running server must say where they pointed: in
//! `health_check`, and in a startup warning. An empty or relative `XDG_CONFIG_HOME` is ignored, as the
//! XDG spec says. Driven over stdio against the built binary, offline.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn server_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_orbit-mcp"))
}

fn config(dir: &Path) -> String {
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
    )
}

fn write_config(folder: &Path, data: &Path) -> PathBuf {
    std::fs::create_dir_all(folder.join("orbit")).unwrap();
    let path = folder.join("orbit/config.toml");
    std::fs::write(&path, config(data)).unwrap();
    path
}

struct Run<'a> {
    home: &'a Path,
    cwd: &'a Path,
    xdg: Option<&'a str>,
    state: Option<&'a Path>,
}

/// Runs `health_check` over stdio and returns its `paths` object and the server's stderr.
fn health_paths(run: Run) -> (serde_json::Value, String) {
    let mut cmd = Command::new(server_binary());
    cmd.env_clear()
        .env("HOME", run.home)
        .env("PATH", "/usr/bin:/bin")
        .env("RUST_LOG", "info")
        .current_dir(run.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(xdg) = run.xdg {
        cmd.env("XDG_CONFIG_HOME", xdg);
    }
    if let Some(state) = run.state {
        cmd.env("ORBIT_STATE_DIR", state);
    }
    let mut child = cmd.spawn().expect("server spawns");
    {
        let stdin = child.stdin.as_mut().unwrap();
        stdin
            .write_all(
                concat!(
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"paths","version":"1"}}}"#,
                    "\n",
                    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                    "\n",
                    r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"health_check","arguments":{"detail":true}}}"#,
                    "\n",
                )
                .as_bytes(),
            )
            .unwrap();
        stdin.flush().unwrap();
    }
    let stdout = child.stdout.take().unwrap();
    let mut answer = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if msg["id"] == 2 {
            answer = Some(msg);
            break;
        }
    }
    let _ = child.kill();
    let out = child.wait_with_output().expect("server exits");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let answer = answer.unwrap_or_else(|| panic!("health_check answered; stderr:\n{stderr}"));
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("health_check returned text: {answer}"));
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    (body["paths"].clone(), stderr)
}

#[test]
fn health_check_names_the_folder_an_environment_variable_chose() {
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    let config = write_config(&xdg, dir.path());
    let elsewhere = dir.path().join("someone-elses-state");
    std::fs::create_dir_all(&elsewhere).unwrap();

    let (paths, stderr) = health_paths(Run {
        home: dir.path(),
        cwd: dir.path(),
        xdg: Some(xdg.to_str().unwrap()),
        state: Some(&elsewhere),
    });
    assert_eq!(
        paths["state_dir"],
        elsewhere.display().to_string(),
        "{paths}"
    );
    assert_eq!(paths["state_dir_set_by"], "ORBIT_STATE_DIR", "{paths}");
    assert_eq!(paths["config"], config.display().to_string(), "{paths}");
    assert_eq!(paths["config_set_by"], "XDG_CONFIG_HOME", "{paths}");
    assert!(
        stderr.contains("moved Orbit's state or config away from the default"),
        "the redirection is logged at startup: {stderr}"
    );

    // Positive control: without either variable the server reports the defaults, names no variable
    // and logs no warning.
    let home_config = write_config(&dir.path().join(".config"), dir.path());
    let (default, stderr) = health_paths(Run {
        home: dir.path(),
        cwd: dir.path(),
        xdg: None,
        state: None,
    });
    assert_eq!(
        default["state_dir"],
        dir.path().join(".orbit").display().to_string(),
        "{default}"
    );
    assert_eq!(
        default["config"],
        home_config.display().to_string(),
        "{default}"
    );
    assert!(default.get("state_dir_set_by").is_none(), "{default}");
    assert!(default.get("config_set_by").is_none(), "{default}");
    assert!(
        !stderr.contains("moved Orbit's state or config away from the default"),
        "{stderr}"
    );
}

/// An empty or relative `XDG_CONFIG_HOME` must not load a config from the current directory: the
/// server uses `~/.config` and says no variable chose it.
#[test]
fn an_empty_or_relative_xdg_config_home_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let home_config = write_config(&home.join(".config"), dir.path());
    // A decoy config where an obeyed empty or relative value would point.
    let cwd = dir.path().join("cwd");
    write_config(&cwd, dir.path());
    write_config(&cwd.join("relative"), dir.path());

    for xdg in ["", "relative"] {
        let (paths, stderr) = health_paths(Run {
            home: &home,
            cwd: &cwd,
            xdg: Some(xdg),
            state: None,
        });
        assert_eq!(
            paths["config"],
            home_config.display().to_string(),
            "XDG_CONFIG_HOME={xdg:?}: {paths}"
        );
        assert!(
            paths.get("config_set_by").is_none(),
            "XDG_CONFIG_HOME={xdg:?}: {paths}"
        );
        assert!(
            !stderr.contains("moved Orbit's state or config away from the default"),
            "XDG_CONFIG_HOME={xdg:?}: {stderr}"
        );
    }
}
