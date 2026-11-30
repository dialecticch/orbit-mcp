//! A one-shot `orbit-mcp <tool>` must reap the processes it spawned, and a caller
//! that captures its stdout must reach EOF.
//!
//! The one-shot exits via `std::process::exit`, which runs no destructors, so a
//! leaked anvil would keep the inherited stdout pipe open. These checks need a
//! real `anvil`: they are `#[ignore]`d, run by the job that installs foundry,
//! and fail hard when anvil is missing.

use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Anvils belonging to THIS invocation, identified by process GROUP.
///
/// The process group survives reparenting to init, so it still identifies the
/// invocation after the one-shot exits. The child is spawned with
/// `process_group(0)`: it leads the group (pgid == its pid) and every
/// descendant inherits it, so no unrelated process can land in the set.
fn anvils_in_group(pgid: u32) -> Vec<u32> {
    let out = Command::new("ps")
        .args(["-eo", "pid,pgid,comm"])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains("anvil"))
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let pid: u32 = f.next()?.parse().ok()?;
            let g: u32 = f.next()?.parse().ok()?;
            (g == pgid).then_some(pid)
        })
        .collect()
}

/// Spawn a one-shot in its OWN process group so its descendants are
/// attributable. Returns the child; its pid IS the group id.
fn spawn_in_own_group(cmd: &mut Command) -> std::process::Child {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0).spawn().expect("spawn makinax")
}

fn anvil_available() -> bool {
    if let Some(paths) = std::env::var_os("PATH")
        && std::env::split_paths(&paths).any(|d| d.join("anvil").is_file())
    {
        return true;
    }
    dirs::home_dir().is_some_and(|h| h.join(".foundry/bin/anvil").is_file())
}

/// A HOME with a config `orbit-mcp init` wrote: the state a first-time user is in.
fn init_home() -> Option<tempfile::TempDir> {
    let home = tempfile::tempdir().ok()?;
    let st = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .arg("init")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    st.success().then_some(home)
}

/// Control for the scoping, in both directions: the probe sees an anvil in its
/// own group and does not attribute a foreign group's anvil to another group.
#[test]
#[ignore = "spawns anvil; run with --ignored in a foundry job"]
fn the_scope_sees_its_own_group_and_ignores_another() {
    assert!(
        anvil_available(),
        "anvil is not installed — this runs only in a foundry job; the wiring is wrong"
    );
    let mut cmd = Command::new("anvil");
    cmd.args(["-p", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut foreign = spawn_in_own_group(&mut cmd);
    let foreign_pgid = foreign.id();

    // Wait for it to be visible to `ps` rather than assuming a fixed delay.
    let deadline = Instant::now() + Duration::from_secs(15);
    while anvils_in_group(foreign_pgid).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }

    let seen = anvils_in_group(foreign_pgid);
    let other = anvils_in_group(foreign_pgid + 1);

    let _ = foreign.kill();
    let _ = foreign.wait();

    // The probe can see an anvil at all; otherwise the negative below is vacuous.
    assert!(
        !seen.is_empty(),
        "the probe found no anvil in the group it just spawned one into — it is \
         measuring nothing, and every green result from it is vacuous"
    );
    // And it does not attribute that anvil to a different group.
    assert!(
        other.is_empty(),
        "an anvil from group {foreign_pgid} was attributed to a different group {:?} — \
         the scan is machine-wide again, and any stranger's orphan will be charged \
         to whichever test happens to be running",
        other
    );
}

/// The user-visible half: capture stdout the way every script and CI step does
/// (read to EOF) and require it to finish. A child the command failed to kill
/// would hold the write end of the pipe open.
#[test]
#[ignore = "spawns anvil via a one-shot; run with --ignored in a foundry job"]
fn a_one_shot_lets_a_caller_reading_stdout_reach_eof() {
    // A missing anvil is a hard failure: this runs only where foundry is installed.
    assert!(
        anvil_available(),
        "anvil is not installed, so this check cannot run. It is `#[ignore]`d so it \
         runs ONLY in a job that installs foundry — if you see this, the job wiring \
         is wrong. Do NOT restore an early return: a skip that reports `ok` is what \
         kept this check meaningless for its whole life."
    );
    let home = init_home().expect(
        "`orbit-mcp init` must succeed here — this used to `return` and report ok, \
         which made an init regression look like a passing teardown check",
    );

    // Both pipes, because a real caller captures both and an orphan may hold
    // either one open.
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .arg("health_check")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn makinax");

    // Read both to EOF on workers so a held-open pipe surfaces as a timeout.
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    // Tagged, because the two readers finish in either order.
    let (tx, rx) = std::sync::mpsc::channel::<(&'static str, std::io::Result<usize>)>();
    let tx2 = tx.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = stderr.read_to_end(&mut buf);
        let _ = tx2.send(("stderr", r.map(|_| buf.len())));
    });
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = stdout.read_to_end(&mut buf);
        let _ = tx.send(("stdout", r.map(|_| buf.len())));
    });

    // Both readers must reach EOF; waiting on one could pass while the orphan holds the other.
    let mut seen: std::collections::HashMap<&'static str, usize> = std::collections::HashMap::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while seen.len() < 2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((which, Ok(n))) => {
                seen.insert(which, n);
            }
            Ok((which, Err(e))) => panic!("reading {which} failed: {e}"),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(
        seen.len(),
        2,
        "a caller capturing `orbit-mcp health_check` NEVER reached EOF on {} of its streams \
         (reached EOF on: {:?}). The process itself exits in well under a second — but a fork \
         child it failed to reap inherited the pipe (lsof shows fds 0/1/9 as PIPE on the \
         orphan), so every script, CI step and `$(orbit-mcp …)` capture waits forever on a \
         process that is already gone. Reap the fork children before `std::process::exit`.",
        2 - seen.len(),
        seen.keys().collect::<Vec<_>>()
    );
    assert!(
        seen.get("stdout").copied().unwrap_or(0) > 0,
        "health_check wrote nothing to stdout — this test is no longer measuring teardown"
    );
}

/// The invocation must not leave a live anvil, scoped to its own process group
/// (see [`anvils_in_group`]).
///
/// `#[ignore]` because this needs a real `anvil`; the job that installs foundry
/// runs it via `-- --ignored`.
#[test]
#[ignore = "spawns anvil via a one-shot; run with --ignored in a foundry job"]
fn a_one_shot_leaves_no_orphaned_anvil() {
    // A missing anvil is a hard failure: this runs only in a job that installs foundry.
    assert!(
        anvil_available(),
        "anvil is not installed, so this check cannot run. It is `#[ignore]`d \
         precisely so it runs ONLY in a job that installs foundry — if you are \
         seeing this, the job wiring is wrong, not the test. Do NOT restore an \
         early return: a skip that reports `ok` is what hid this for its whole life."
    );
    let home = init_home().expect(
        "`orbit-mcp init` must succeed here — this used to `return` and report ok, \
         which made an init regression look like a passing teardown check",
    );

    let started = Instant::now();
    // stdout goes to /dev/null and `status()` waits for the process rather than
    // for EOF, so a leaked orphan holding the pipe fails the test instead of
    // hanging it; the EOF property is measured by the sibling test above.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    cmd.arg("health_check")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = spawn_in_own_group(&mut cmd);
    // The child leads its own group, so its pid is the group id every descendant
    // inherits; captured before the wait, after which the pid is gone.
    let pgid = child.id();
    let status = child.wait().expect("run orbit-mcp health_check");
    assert!(status.success(), "health_check did not succeed");
    // Give the OS a moment to reparent/reap so this measures teardown, not scheduling.
    std::thread::sleep(Duration::from_millis(750));

    let leaked = anvils_in_group(pgid);
    // Reap before asserting so a failing run does not leave an orphan behind.
    for pid in &leaked {
        let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
    }
    assert!(
        leaked.is_empty(),
        "the one-shot finished in {:?} and left {} live anvil(s) {:?} in its own process \
         group. `std::process::exit` runs no destructors, so `AnvilInstance`'s kill-on-drop \
         never fires — the fork children must be reaped explicitly before the process ends. \
         Each orphan also holds the inherited stdout pipe open, so a caller capturing output \
         hangs. (These have been killed so the next run starts clean.)",
        started.elapsed(),
        leaked.len(),
        leaked
    );
}
