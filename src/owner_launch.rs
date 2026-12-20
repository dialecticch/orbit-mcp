//! Opening the owner page for the user without putting the owner token on a command line.
//!
//! The launcher gets `http://…/launch?code=<one-time code>`. The code is single-use (even under concurrent redemption), expires in
//! seconds, is stored only as a hash in the state dir (so an `owner-serve` in another process can redeem it too), and the page
//! trades it for the session with a redirect the browser follows privately.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// How long a launch code is good for.
pub const LAUNCH_TTL_SECS: i64 = 30;

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("owner-launch.json")
}

fn digest(code: &str) -> String {
    hex::encode(Sha256::digest(code.trim().as_bytes()))
}

/// Mint a one-time code, replacing any earlier one.
pub fn issue(state_dir: &Path, now_unix: i64) -> Result<String, String> {
    use rand::RngCore;
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let code = hex::encode(raw);
    let record =
        serde_json::json!({"sha256": digest(&code), "expires_unix": now_unix + LAUNCH_TTL_SECS});
    std::fs::create_dir_all(state_dir).map_err(|e| e.to_string())?;
    crate::perms::write_private(&path(state_dir), record.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(code)
}

/// Redeem a code: true once, for the current code, before it expires.
///
/// A wrong code changes nothing (the live one still works); a matching code is consumed by atomically renaming the file to a
/// name of its own, so of two redemptions racing for one code exactly one succeeds. Digests compare in constant time.
pub fn redeem(state_dir: &Path, code: &str, now_unix: i64) -> bool {
    let live = path(state_dir);
    let Ok(raw) = std::fs::read(&live) else {
        return false;
    };
    let Ok(record) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    let matches = |record: &serde_json::Value| {
        record["sha256"].as_str().is_some_and(|stored| {
            crate::secrets::constant_time_eq(stored.as_bytes(), digest(code).as_bytes())
        })
    };
    if !matches(&record) {
        return false;
    }
    let taken = {
        use rand::RngCore;
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        state_dir.join(format!("owner-launch.redeemed-{}", hex::encode(raw)))
    };
    if std::fs::rename(&live, &taken).is_err() {
        return false;
    }
    // What was taken is what this caller checks: a code issued between the
    // read and the rename is judged on its own contents.
    let taken_raw = std::fs::read(&taken);
    let _ = std::fs::remove_file(&taken);
    let Ok(taken_raw) = taken_raw else {
        return false;
    };
    let Ok(record) = serde_json::from_slice::<serde_json::Value>(&taken_raw) else {
        return false;
    };
    matches(&record)
        && record["expires_unix"]
            .as_i64()
            .is_some_and(|t| now_unix <= t)
}

/// The URL the launcher opens: the owner page's origin, `/launch`, and the
/// one-time code. Never the owner token.
pub fn launch_url(owner_url: &str, code: &str) -> Result<String, String> {
    let origin = owner_url
        .split_once("://")
        .and_then(|(scheme, rest)| {
            let host = rest.split(['/', '?', '#']).next()?;
            Some(format!("{scheme}://{host}"))
        })
        .ok_or("the owner page URL is not understood")?;
    Ok(format!("{origin}/launch?code={code}"))
}

/// Why a browser cannot be opened for the user from here, if it cannot: a
/// remote session (SSH), or a Linux host with no display.
pub fn headless_reason(var: impl Fn(&str) -> Option<String>, os: &str) -> Option<&'static str> {
    if var("SSH_CONNECTION").is_some() || var("SSH_TTY").is_some() {
        return Some("this is a remote session");
    }
    if os != "macos"
        && os != "windows"
        && var("DISPLAY").is_none()
        && var("WAYLAND_DISPLAY").is_none()
    {
        return Some("this computer has no display");
    }
    None
}

/// Whether a process descends from an SSH daemon, by walking its parents (`parent_of` gives a pid's parent and command name).
pub fn has_sshd_ancestor(pid: u32, parent_of: impl Fn(u32) -> Option<(u32, String)>) -> bool {
    let mut pid = pid;
    for _ in 0..32 {
        let Some((parent, command)) = parent_of(pid) else {
            return false;
        };
        if command
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with("sshd"))
        {
            return true;
        }
        if parent <= 1 || parent == pid {
            return false;
        }
        pid = parent;
    }
    false
}

/// Beyond the environment, whether the person driving this session may be on another computer. The server's own parents
/// include an SSH daemon; or it runs inside tmux or screen, where a client attached over SSH leaves no trace in the server's
/// environment: any tmux client under SSH, or a client list that cannot be read, counts as remote, and screen cannot be asked
/// at all. When unsure, do not open.
pub fn remote_client_reason(
    own_pid: u32,
    var: impl Fn(&str) -> Option<String>,
    parent_of: impl Fn(u32) -> Option<(u32, String)>,
    tmux_clients: impl FnOnce() -> Option<Vec<u32>>,
) -> Option<&'static str> {
    if has_sshd_ancestor(own_pid, &parent_of) {
        return Some("this is a remote session");
    }
    if var("TMUX").is_some() {
        return match tmux_clients() {
            Some(clients) if !clients.is_empty() => clients
                .into_iter()
                .any(|c| has_sshd_ancestor(c, &parent_of))
                .then_some("this session may be used from another computer"),
            _ => Some("this session may be used from another computer"),
        };
    }
    if var("STY").is_some() {
        return Some("this session may be used from another computer");
    }
    None
}

/// How long the whole remote check may take (the launcher's bound), and each `ps` or `tmux` it runs.
pub const REMOTE_CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);
pub const REMOTE_COMMAND_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Run the remote check with a time limit. One that does not answer in time
/// counts as unsure, so the page is not opened (its thread finishes on its
/// own; each command it runs is itself bounded).
pub fn remote_reason_within(
    limit: std::time::Duration,
    check: impl FnOnce() -> Option<&'static str> + Send + 'static,
) -> Option<&'static str> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(check());
    });
    rx.recv_timeout(limit)
        .unwrap_or(Some("this session may be used from another computer"))
}

/// A command's standard output if it exits successfully within `limit`;
/// otherwise it is stopped and there is no answer.
pub fn output_within(
    mut command: std::process::Command,
    limit: std::time::Duration,
) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let deadline = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().ok()?;
                return status.success().then_some(out);
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The process table, read with `ps`: a pid's parent and command name.
pub fn parent_from_ps(pid: u32) -> Option<(u32, String)> {
    let mut ps = std::process::Command::new("ps");
    ps.args(["-o", "ppid=,comm=", "-p", &pid.to_string()]);
    let out = output_within(ps, REMOTE_COMMAND_LIMIT)?;
    let line = String::from_utf8_lossy(&out).trim().to_string();
    let (ppid, command) = line.split_once(char::is_whitespace)?;
    Some((ppid.trim().parse().ok()?, command.trim().to_string()))
}

/// The pids of the clients attached to this tmux server.
pub fn tmux_clients_from_tmux() -> Option<Vec<u32>> {
    let mut tmux = std::process::Command::new("tmux");
    tmux.args(["list-clients", "-F", "#{client_pid}"]);
    let out = output_within(tmux, REMOTE_COMMAND_LIMIT)?;
    Some(
        String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect(),
    )
}

/// Run a browser launcher honestly: stdin, stdout and stderr detached (never
/// the MCP wire), a short wait for its exit status, non-zero is failure, and
/// a launcher still running after the wait is reaped in the background.
pub fn run_launcher(mut command: std::process::Command) -> Result<(), String> {
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "no browser launcher could be started".to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err("the browser launcher failed".into()),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            Err(_) => return Err("the browser launcher could not be checked".into()),
        }
    }
}

/// The platform launcher for `url`.
pub fn launcher_for(url: &str) -> std::process::Command {
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("cmd");
        // cmd reads a bare `&` as "run the next command"; a launch URL with a rule has one.
        c.args(["/c", "start", "", &url.replace('&', "^&")]);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    }
}

/// Open the owner page for the user: refuse a headless or remote session,
/// mint a one-time code, and launch `/launch?code=…`. `launch` is the
/// launcher (a test passes its own to see the argv).
pub fn open_owner_page(
    state_dir: &Path,
    owner_url: &str,
    now_unix: i64,
    headless: Option<&'static str>,
    launch: impl FnOnce(std::process::Command) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(why) = headless {
        return Err(why.to_string());
    }
    open_owner_page_at(state_dir, owner_url, now_unix, None, launch)
}

/// [`open_owner_page`] on one Rules row: `rule` must be a key the Rules page opens on
/// ([`crate::owner::plain_words::place_by_key`]); anything else is refused before a code is issued
/// or a browser opens, so no free text reaches the URL.
pub fn open_owner_page_at(
    state_dir: &Path,
    owner_url: &str,
    now_unix: i64,
    rule: Option<&str>,
    launch: impl FnOnce(std::process::Command) -> Result<(), String>,
) -> Result<(), String> {
    let rule = match rule {
        None => None,
        Some(k) => Some(
            crate::owner::plain_words::place_by_key(k)
                .ok_or("that is not a rule the owner page opens on")?
                .key,
        ),
    };
    let code = issue(state_dir, now_unix)?;
    let mut url = launch_url(owner_url, &code)?;
    if let Some(k) = rule {
        url.push_str("&rule=");
        url.push_str(k);
    }
    launch(launcher_for(&url))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER_URL: &str = "http://localhost:8437/?token=long-lived-owner-token";

    /// A launch on one limit carries only its key, never the token; anything else opens nothing.
    #[test]
    fn a_launch_on_a_rule_carries_only_a_known_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = String::new();
        open_owner_page_at(dir.path(), OWNER_URL, 100, Some("caps.per_tx"), |cmd| {
            seen = cmd
                .get_args()
                .map(|a| a.to_string_lossy().to_string())
                .collect();
            Ok(())
        })
        .unwrap();
        assert!(seen.contains("/launch?code="), "{seen}");
        assert!(seen.contains("rule=caps.per_tx"), "{seen}");
        assert!(!seen.contains("long-lived-owner-token"), "{seen}");
        for bad in [
            "caps.per_tx&x=1",
            "javascript:alert(1)",
            "",
            "circuit_breaker",
        ] {
            let mut launched = false;
            let r = open_owner_page_at(dir.path(), OWNER_URL, 100, Some(bad), |_| {
                launched = true;
                Ok(())
            });
            assert!(r.is_err() && !launched, "{bad}");
        }
    }

    #[test]
    fn the_launcher_never_carries_the_owner_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen: Vec<String> = Vec::new();
        open_owner_page(dir.path(), OWNER_URL, 100, None, |cmd| {
            seen = cmd
                .get_args()
                .map(|a| a.to_string_lossy().to_string())
                .collect();
            seen.push(cmd.get_program().to_string_lossy().to_string());
            Ok(())
        })
        .unwrap();
        let argv = seen.join(" ");
        assert!(!argv.contains("long-lived-owner-token"), "{argv}");
        assert!(
            argv.contains("http://localhost:8437/launch?code="),
            "{argv}"
        );
    }

    #[test]
    fn a_code_works_once_and_only_before_it_expires() {
        let dir = tempfile::tempdir().unwrap();
        let code = issue(dir.path(), 100).unwrap();
        // A wrong attempt does not burn the live code.
        assert!(!redeem(dir.path(), "guess", 100), "a wrong code fails…");
        assert!(
            redeem(dir.path(), &code, 100),
            "…and the live code still works"
        );
        let code = issue(dir.path(), 100).unwrap();
        assert!(redeem(dir.path(), &code, 100 + LAUNCH_TTL_SECS));
        assert!(!redeem(dir.path(), &code, 100), "single use");
        let code = issue(dir.path(), 100).unwrap();
        assert!(!redeem(dir.path(), &code, 101 + LAUNCH_TTL_SECS), "expired");
    }

    /// Two redemptions racing for one code: exactly one wins, every time.
    #[test]
    fn a_code_is_single_use_under_a_race() {
        for _ in 0..300 {
            let dir = tempfile::tempdir().unwrap();
            let code = issue(dir.path(), 100).unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let (dir, code, barrier) =
                        (dir.path().to_path_buf(), code.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        redeem(&dir, &code, 100)
                    })
                })
                .collect();
            let wins = handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|&won| won)
                .count();
            assert_eq!(wins, 1);
        }
    }

    #[test]
    fn a_remote_or_headless_session_is_not_a_place_to_open_a_browser() {
        let env =
            |set: &'static [&'static str]| move |k: &str| set.contains(&k).then(|| "x".to_string());
        assert!(headless_reason(env(&["SSH_CONNECTION"]), "macos").is_some());
        assert!(headless_reason(env(&["SSH_TTY", "DISPLAY"]), "linux").is_some());
        assert!(headless_reason(env(&[]), "linux").is_some());
        assert!(headless_reason(env(&["WAYLAND_DISPLAY"]), "linux").is_none());
        assert!(headless_reason(env(&[]), "macos").is_none());
        let dir = tempfile::tempdir().unwrap();
        let mut launched = false;
        let result = open_owner_page(
            dir.path(),
            OWNER_URL,
            1,
            Some("this is a remote session"),
            |_| {
                launched = true;
                Ok(())
            },
        );
        assert!(result.is_err() && !launched);
    }

    /// The remote check is bounded. A check that does not answer in time counts as unsure, so the page is not opened; a process
    /// that hangs is stopped rather than waited for.
    #[test]
    fn a_slow_remote_check_counts_as_unsure() {
        let limit = std::time::Duration::from_millis(200);
        let started = std::time::Instant::now();
        let slow = remote_reason_within(limit, || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            None
        });
        assert!(slow.is_some());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(remote_reason_within(limit, || None), None);
        assert_eq!(
            remote_reason_within(limit, || Some("this is a remote session")),
            Some("this is a remote session")
        );
        let started = std::time::Instant::now();
        let mut hang = std::process::Command::new("sleep");
        hang.arg("5");
        assert_eq!(output_within(hang, limit), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // A process that answers is read back. Its bound is generous: under a
        // loaded test run, spawning `echo` alone can take longer than the
        // 200 ms used above to prove a hang is cut short.
        let mut echo = std::process::Command::new("echo");
        echo.arg("12 zsh");
        assert_eq!(
            output_within(echo, std::time::Duration::from_secs(10)).as_deref(),
            Some(&b"12 zsh\n"[..])
        );
    }

    /// A tmux session attached over SSH, or one whose clients cannot be read, is not a place to open a browser; a local one is.
    #[test]
    fn a_session_driven_from_another_computer_is_detected() {
        // pid -> (parent, command)
        let table = |pid: u32| match pid {
            10 => Some((9, "orbit-mcp".to_string())),
            9 => Some((8, "tmux".to_string())),
            8 => Some((1, "launchd".to_string())),
            20 => Some((19, "-zsh".to_string())),
            19 => Some((18, "/usr/sbin/sshd".to_string())),
            18 => Some((1, "sshd".to_string())),
            30 => Some((29, "-zsh".to_string())),
            29 => Some((1, "Terminal".to_string())),
            _ => None,
        };
        let env =
            |set: &'static [&'static str]| move |k: &str| set.contains(&k).then(|| "x".to_string());
        assert!(
            remote_client_reason(10, env(&[]), table, || None).is_none(),
            "local, no tmux"
        );
        assert!(
            remote_client_reason(20, env(&[]), table, || None).is_some(),
            "under sshd"
        );
        assert!(
            remote_client_reason(10, env(&["TMUX"]), table, || Some(vec![20])).is_some(),
            "tmux client over ssh"
        );
        assert!(
            remote_client_reason(10, env(&["TMUX"]), table, || Some(vec![30])).is_none(),
            "tmux client local"
        );
        assert!(
            remote_client_reason(10, env(&["TMUX"]), table, || None).is_some(),
            "unsure: do not open"
        );
        assert!(
            remote_client_reason(10, env(&["STY"]), table, || None).is_some(),
            "screen: cannot ask"
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_a_launcher_that_succeeded_counts_as_opened() {
        assert!(run_launcher(std::process::Command::new("/usr/bin/true")).is_ok());
        assert!(run_launcher(std::process::Command::new("/usr/bin/false")).is_err());
        let mut slow = std::process::Command::new("/bin/sh");
        slow.args(["-c", "sleep 3"]);
        assert!(
            run_launcher(slow).is_ok(),
            "a launcher still running is reaped later"
        );
    }
}
