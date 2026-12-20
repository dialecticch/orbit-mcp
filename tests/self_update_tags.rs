//! The updater script's own refusals, called directly: a release name outside `vX.Y.Z[-rc.N]`
//! never reaches a URL, a floored run never moves Orbit backwards or rolls back, and a downloaded
//! binary is never executed before the swap.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TRIPLE: &str = "aarch64-apple-darwin";
const ARTIFACT: &str = "orbit-mcp-aarch64-apple-darwin.tar.xz";

fn script() -> String {
    format!("{}/scripts/self-update.sh", env!("CARGO_MANIFEST_DIR"))
}

fn text(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn exec(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A minimal PATH, so a developer's Homebrew install can't turn a run into
/// a "run brew upgrade" refusal.
fn run(args: &[&str], bin: &Path, env: &[(&str, &Path)]) -> Output {
    let mut cmd = Command::new("bash");
    cmd.arg(script())
        .args(["--triple", TRIPLE])
        .args(args)
        .env("ORBIT_BIN_DIR", bin)
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("PATH", "/usr/bin:/bin");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

const BAD_NAMES: &[&str] = &[
    "../../../../evil/repo/releases/download/v1",
    "v1.0.0/../../../../evil/repo/releases/download/v1",
    "v1.0.0/../x",
    "v1.0.0?x=1",
    "v1.0.0#x",
    "v1.0.0 ",
    "v1.0.0\nx",
    "%2e%2e/v1.0.0",
    "1.0.0",
    "v1.0",
    "v1.0.0-beta.1",
    "v1.0.0-rc.1-x",
    "v1234567890.0.0",
    "",
];

#[test]
fn the_script_refuses_a_bad_release_name_before_building_any_url() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let print = tmp.path().join("print");
    std::fs::write(&print, "").unwrap();
    for name in BAD_NAMES {
        let out = Command::new("bash")
            .arg(script())
            .args(["--triple", TRIPLE, "--tag", name])
            .env("ORBIT_PRINT_URL", "1")
            .env("ORBIT_BIN_DIR", &bin)
            .env("ORBIT_SKIP_SERVICES", "1")
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{name:?}: {}", text(&out));
        assert!(
            out.stdout.is_empty(),
            "{name:?}: a URL was built: {}",
            text(&out)
        );
        assert!(
            text(&out).contains("not an Orbit release name"),
            "{name:?}: {}",
            text(&out)
        );
    }
    // Non-vacuity: a good name still resolves to the fixed public host.
    let out = Command::new("bash")
        .arg(script())
        .args(["--triple", TRIPLE, "--tag", "v0.1.3-rc.3"])
        .env("ORBIT_PRINT_URL", "1")
        .env("ORBIT_BIN_DIR", &bin)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!(
            "https://github.com/dialecticch/homebrew-orbit/releases/download/v0.1.3-rc.3/{ARTIFACT}"
        ),
        "{}",
        text(&out)
    );
}

#[test]
fn the_download_host_is_not_taken_from_the_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new("bash")
        .arg(script())
        .args(["--triple", TRIPLE, "--tag", "v1.0.0"])
        .env("ORBIT_PRINT_URL", "1")
        .env("ORBIT_DIST_REPO", "evil/repo")
        .env("ORBIT_BIN_DIR", tmp.path().join("bin"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    let url = String::from_utf8_lossy(&out.stdout);
    assert!(
        url.starts_with("https://github.com/dialecticch/homebrew-orbit/releases/download/v1.0.0/"),
        "{}",
        text(&out)
    );
}

#[test]
fn an_unpublished_triple_never_reaches_a_url() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new("bash")
        .arg(script())
        .args(["--tag", "v1.0.0", "--triple", "../../evil"])
        .env("ORBIT_PRINT_URL", "1")
        .env("ORBIT_BIN_DIR", tmp.path().join("bin"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(out.stdout.is_empty(), "{}", text(&out));
}

/// A stub `curl` that answers the newest-release lookups with `latest`.
fn stub_latest(dir: &Path, latest: &str) -> PathBuf {
    let stub = dir.join("stub");
    std::fs::create_dir_all(&stub).unwrap();
    exec(
        &stub.join("curl"),
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in */releases/latest) printf '%s' 'https://github.com/dialecticch/homebrew-orbit/releases/tag/{latest}'; exit 0 ;; esac; done\nexit 22\n"
        ),
    );
    stub
}

fn resolve_floored(latest: &str, floor: &str, installed: Option<&str>) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    if let Some(line) = installed {
        exec(
            &bin.join("orbit-mcp"),
            &format!("#!/bin/sh\necho \"{line}\"\n"),
        );
    }
    let stub = stub_latest(tmp.path(), latest);
    Command::new("bash")
        .arg(script())
        .args(["--triple", TRIPLE, "--floor", floor])
        .env("ORBIT_PRINT_URL", "1")
        .env("ORBIT_BIN_DIR", &bin)
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("PATH", format!("{}:/usr/bin:/bin", stub.display()))
        .output()
        .unwrap()
}

#[test]
fn a_floored_update_to_the_newest_release_is_allowed() {
    for (latest, floor) in [
        ("v0.1.3", "0.1.3-rc.3"),
        ("v0.1.3-rc.3", "0.1.3-rc.3"),
        ("v0.2.0", "0.1.9"),
        ("v0.1.3-rc.10", "0.1.3-rc.9"),
    ] {
        let out = resolve_floored(latest, floor, None);
        assert!(
            out.status.success(),
            "{latest} over {floor}: {}",
            text(&out)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(&format!("/download/{latest}/")),
            "{}",
            text(&out)
        );
    }
}

#[test]
fn a_floored_update_never_moves_orbit_backwards() {
    for (latest, floor) in [
        ("v0.1.2", "0.1.3-rc.3"),
        ("v0.1.3-rc.2", "0.1.3-rc.3"),
        ("v0.1.3-rc.9", "0.1.3"),
        ("v0.9.0", "0.10.0"),
    ] {
        let out = resolve_floored(latest, floor, None);
        assert_eq!(
            out.status.code(),
            Some(3),
            "{latest} under {floor}: {}",
            text(&out)
        );
        assert!(
            out.stdout.is_empty(),
            "no URL for a downgrade: {}",
            text(&out)
        );
        assert!(text(&out).contains("needs the owner"), "{}", text(&out));
    }
    // The installed binary raises the floor: newer than this process.
    let out = resolve_floored(
        "v0.1.4",
        "0.1.3",
        Some("orbit-mcp (Dialectic Orbit) 0.2.0 (abc123def456) [read-write]"),
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
}

/// M6: an unattended shell's `--tag` run (floored, `--newer-than-installed`) installs only a
/// release newer than the installed binary, compared by version: the same one or an older one is
/// refused (exit 3) with no URL built.
#[test]
fn an_unattended_tag_run_must_be_newer_than_the_installed_binary() {
    let tag_run_with = |tag: &str, installed: &str| {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        exec(
            &bin.join("orbit-mcp"),
            &format!("#!/bin/sh\necho \"{installed}\"\n"),
        );
        let out = Command::new("bash")
            .arg(script())
            .args([
                "--triple",
                TRIPLE,
                "--tag",
                tag,
                "--floor",
                "0.1.16",
                "--newer-than-installed",
            ])
            .env("ORBIT_PRINT_URL", "1")
            // As Orbit runs it: its own variant, whatever the file says.
            .env("ORBIT_VARIANT", "read-write")
            .env("ORBIT_BIN_DIR", &bin)
            .env("ORBIT_SKIP_SERVICES", "1")
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        drop(tmp);
        out
    };
    let tag_run = |tag: &str| {
        tag_run_with(
            tag,
            "orbit-mcp (Dialectic Orbit) 0.1.17 (abc123def456) [read-write]",
        )
    };
    // Review R3: an installed version that can't be read refuses.
    let out = tag_run_with("v0.1.18", "something else");
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(out.stdout.is_empty(), "no URL: {}", text(&out));
    for not_newer in ["v0.1.17", "v0.1.17-rc.2"] {
        let out = tag_run(not_newer);
        assert_eq!(out.status.code(), Some(3), "{not_newer}: {}", text(&out));
        assert!(out.stdout.is_empty(), "no URL: {}", text(&out));
    }
    let out = tag_run("v0.1.18");
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("/download/v0.1.18/"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_floored_run_never_rolls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exec(&bin.join("orbit-mcp"), "#!/bin/sh\necho new\n");
    exec(&bin.join("orbit-mcp.prev"), "#!/bin/sh\necho old\n");
    let out = run(&["--rollback", "--floor", "0.1.3"], &bin, &[]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(
        bin.join("orbit-mcp.prev").exists(),
        "the previous binary is kept"
    );
    assert_eq!(
        std::fs::read_to_string(bin.join("orbit-mcp")).unwrap(),
        "#!/bin/sh\necho new\n"
    );
}

/// A release whose bytes match SHA256SUMS. Its `orbit-mcp` leaves a mark if
/// anything runs it.
fn release(dir: &Path, info: Option<&str>, mark: &Path) {
    let stage = dir.join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let body = format!(
        "#!/bin/sh\ntouch '{}'\necho 'orbit-mcp (Dialectic Orbit) 9.9.9 (deadbeef1234) [read-write]'\n",
        mark.display()
    );
    exec(&stage.join("orbit-mcp"), &body);
    exec(&stage.join("orbit-watchdog"), &body);
    let mut members = vec!["orbit-mcp", "orbit-watchdog"];
    if let Some(info) = info {
        std::fs::write(stage.join("BUILD-INFO"), info).unwrap();
        members.push("BUILD-INFO");
    }
    assert!(
        Command::new("tar")
            .args(["-cJf", ARTIFACT, "-C"])
            .arg(&stage)
            .args(&members)
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
    let sums = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "(command -v sha256sum >/dev/null && sha256sum {ARTIFACT}) || shasum -a 256 {ARTIFACT}"
        ))
        .current_dir(dir)
        .output()
        .unwrap();
    std::fs::write(dir.join("SHA256SUMS"), sums.stdout).unwrap();
}

const GOOD_INFO: &str = "tag=v9.9.9\nversion=9.9.9\ncommit=deadbeef1234\nvariant=read-write\ntriple=aarch64-apple-darwin\n";

#[test]
fn a_downloaded_binary_is_never_run_before_the_swap() {
    for (label, info, sums_ok, says) in [
        (
            "checksum mismatch",
            Some(GOOD_INFO),
            false,
            "checksum mismatch",
        ),
        ("no BUILD-INFO", None, true, "does not describe itself"),
        (
            "another version",
            Some(&*GOOD_INFO.replace("version=9.9.9", "version=9.9.8")),
            true,
            "expected version 9.9.9",
        ),
        (
            "another variant",
            Some(&*GOOD_INFO.replace("read-write", "read-only")),
            true,
            "cross-variant update REFUSED",
        ),
        (
            "another triple",
            Some(&*GOOD_INFO.replace("aarch64-apple-darwin", "x86_64-unknown-linux-gnu")),
            true,
            "built for",
        ),
        (
            "no commit",
            Some(&*GOOD_INFO.replace("commit=deadbeef1234", "commit=")),
            true,
            "no valid commit",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let rel = tmp.path().join("release");
        std::fs::create_dir_all(&rel).unwrap();
        let mark = tmp.path().join("ran");
        release(&rel, info, &mark);
        if !sums_ok {
            std::fs::write(
                rel.join("SHA256SUMS"),
                format!("{}  {ARTIFACT}\n", "0".repeat(64)),
            )
            .unwrap();
        }
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let out = run(&["--tag", "v9.9.9"], &bin, &[("ORBIT_UPDATE_SOURCE", &rel)]);
        assert!(!out.status.success(), "{label}: {}", text(&out));
        assert!(text(&out).contains(says), "{label}: {}", text(&out));
        assert!(
            !mark.exists(),
            "{label}: the downloaded binary was executed"
        );
        assert!(
            !bin.join("orbit-mcp").exists(),
            "{label}: something was installed"
        );
    }
}

/// Non-vacuity for the test above: the same release, described correctly,
/// installs. The new binary first runs after the swap, to print the version.
#[test]
fn a_release_that_describes_itself_installs() {
    let tmp = tempfile::tempdir().unwrap();
    let rel = tmp.path().join("release");
    std::fs::create_dir_all(&rel).unwrap();
    let mark = tmp.path().join("ran");
    release(&rel, Some(GOOD_INFO), &mark);
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let out = run(&["--tag", "v9.9.9"], &bin, &[("ORBIT_UPDATE_SOURCE", &rel)]);
    assert!(out.status.success(), "{}", text(&out));
    let all = text(&out);
    assert!(
        all.contains("staged: 9.9.9 (deadbeef1234) [read-write]"),
        "{all}"
    );
    assert!(all.find("staged:") < all.find("running:"), "{all}");
    assert!(bin.join("orbit-mcp").exists());
}

/// A PID no process can have: Linux PIDs stay below 2^22 (PID_MAX_LIMIT), macOS's below 99999.
/// A "dead" PID like 999999 can belong to a live process on a busy runner, even to one of the
/// updaters a test starts, and then every run waits on it (#257).
const DEAD_PID: &str = "4194304";

fn print_with_lock(bin: &Path, probe: Option<&Path>) -> Output {
    print_with_lock_on_path(bin, probe, "/usr/bin:/bin")
}

fn print_with_lock_on_path(bin: &Path, probe: Option<&Path>, path: &str) -> Output {
    let mut cmd = Command::new("bash");
    cmd.arg(script())
        .args(["--triple", TRIPLE, "--tag", "v1.0.0"])
        .env("ORBIT_PRINT_URL", "1")
        .env("ORBIT_BIN_DIR", bin)
        .env("PATH", path);
    if let Some(probe) = probe {
        cmd.env("ORBIT_LOCK_PROBE", probe);
    }
    cmd.output().unwrap()
}

/// A live process whose command line names self-update: a real holder.
fn updater_like_holder() -> std::process::Child {
    // `; :` keeps bash from exec'ing sleep, so its own command line stays.
    Command::new("bash")
        .args(["-c", "sleep 30; :", "self-update-holder"])
        .spawn()
        .unwrap()
}

/// One update at a time across processes: a live updater holding the lock makes a second run
/// refuse (exit 4), naming the lock, and change nothing. A lock whose PID is gone or reused by a
/// non-updater is stale and taken over. The lock is a file holding its owner's PID.
#[test]
fn a_second_run_refuses_while_another_holds_the_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let lock = bin.join(".update.lock");
    let mut holder = updater_like_holder();
    std::fs::write(&lock, holder.id().to_string()).unwrap();
    let out = print_with_lock(&bin, None);
    holder.kill().ok();
    holder.wait().ok();
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    assert!(out.stdout.is_empty(), "{}", text(&out));
    assert!(
        text(&out).contains("Another update is already running"),
        "{}",
        text(&out)
    );
    assert!(
        text(&out).contains(".update.lock"),
        "names the lock: {}",
        text(&out)
    );
    assert_eq!(
        std::fs::read_to_string(&lock).unwrap(),
        holder.id().to_string(),
        "the holder's lock is left alone"
    );

    // The PID is alive but reused by something else (this test).
    std::fs::write(&lock, std::process::id().to_string()).unwrap();
    let out = print_with_lock(&bin, None);
    assert!(
        out.status.success(),
        "a reused PID must not block: {}",
        text(&out)
    );
    assert!(!lock.exists(), "the run releases its lock");

    // A holder that is gone.
    std::fs::write(&lock, DEAD_PID).unwrap();
    let out = print_with_lock(&bin, None);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!lock.exists(), "the run releases its lock");
}

/// An earlier release kept the lock as a directory at the same path, its PID in `pid`; a live one
/// keeps this updater out, a stale one is taken over and released, leaving nothing.
#[test]
fn an_earlier_releases_lock_directory_is_read_the_same_way() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let lock = bin.join(".update.lock");
    std::fs::create_dir_all(&lock).unwrap();
    let mut holder = updater_like_holder();
    std::fs::write(lock.join("pid"), holder.id().to_string()).unwrap();
    let out = print_with_lock(&bin, None);
    holder.kill().ok();
    holder.wait().ok();
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    assert!(lock.is_dir(), "a live earlier updater's lock is left alone");

    std::fs::write(lock.join("pid"), DEAD_PID).unwrap();
    let out = print_with_lock(&bin, None);
    assert!(out.status.success(), "{}", text(&out));
    let leftovers: Vec<_> = std::fs::read_dir(&bin).unwrap().collect();
    assert!(
        leftovers.is_empty(),
        "taken over and released: {leftovers:?}"
    );
}

/// Several updaters started at once over a planted stale lock never hold it together. Each holder
/// marks a probe (an exclusive create) for 0.3 s; overlap is a failure. Planted as a file and as a
/// directory; neither the lock nor the probe uses mkdir, which is not exclusive on every platform.
#[test]
fn simultaneous_runs_over_a_stale_lock_never_overlap() {
    for round in 0..8 {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        let probe = tmp.path().join("probe");
        std::fs::create_dir_all(&bin).unwrap();
        if round % 2 == 0 {
            std::fs::write(bin.join(".update.lock"), DEAD_PID).unwrap();
        } else {
            std::fs::create_dir_all(bin.join(".update.lock")).unwrap();
            std::fs::write(bin.join(".update.lock/pid"), DEAD_PID).unwrap();
        }
        std::fs::create_dir_all(&probe).unwrap();
        let runs: Vec<_> = (0..6)
            .map(|_| {
                let (bin, probe) = (bin.clone(), probe.clone());
                std::thread::spawn(move || print_with_lock(&bin, Some(&probe)))
            })
            .collect();
        let outs: Vec<Output> = runs.into_iter().map(|t| t.join().unwrap()).collect();
        let codes: Vec<Option<i32>> = outs.iter().map(|o| o.status.code()).collect();
        // A run that ends in anything but 0 or 4 shows its own output, so a CI failure can be read.
        let odd: Vec<String> = outs
            .iter()
            .enumerate()
            .filter(|(_, o)| !matches!(o.status.code(), Some(0) | Some(4)))
            .map(|(i, o)| format!("run {i} ({:?}):\n{}", o.status, text(o)))
            .collect();
        assert!(
            !probe.join("OVERLAP").exists(),
            "round {round}: two holders at once: {codes:?}"
        );
        assert!(
            odd.is_empty(),
            "round {round}: {codes:?}\n{}",
            odd.join("\n")
        );
        assert!(
            codes.contains(&Some(0)),
            "round {round}: someone takes the stale lock: {codes:?}"
        );
        assert!(
            !bin.join(".update.lock").exists(),
            "round {round}: lock left behind"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&bin)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        assert!(leftovers.is_empty(), "round {round}: {leftovers:?}");
    }
}

/// A lock with no PID yet belongs to a run that has just created it (or an empty lock directory):
/// busy, never stale. One with no PID unchanged for a minute is taken over.
#[test]
fn a_lock_without_a_pid_is_busy_until_it_is_a_minute_old() {
    for earlier_directory in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let lock = bin.join(".update.lock");
        if earlier_directory {
            std::fs::create_dir_all(&lock).unwrap();
        } else {
            std::fs::write(&lock, "").unwrap();
        }
        let out = print_with_lock(&bin, None);
        assert_eq!(out.status.code(), Some(4), "{}", text(&out));
        assert!(lock.exists(), "a lock being made is left alone");

        let touched = Command::new("touch")
            .args(["-t", "202001010000"])
            .arg(&lock)
            .status()
            .unwrap();
        assert!(touched.success());
        let out = print_with_lock(&bin, None);
        assert!(out.status.success(), "{}", text(&out));
        let leftovers: Vec<_> = std::fs::read_dir(&bin).unwrap().collect();
        assert!(
            leftovers.is_empty(),
            "the old lock is taken over and released"
        );
    }
}

/// `ps | grep -q` under pipefail can fail with SIGPIPE when grep stops early; a live updater
/// holding the lock must still read as live when `ps` writes more than a pipe holds after the match.
#[test]
fn a_live_updater_is_never_stale_however_ps_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("stub");
    std::fs::create_dir_all(&stub).unwrap();
    exec(
        &stub.join("ps"),
        "#!/bin/sh\necho 'bash self-update-holder'\nyes filler | head -c 1000000\n",
    );
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let lock = bin.join(".update.lock");
    let mut holder = updater_like_holder();
    std::fs::write(&lock, holder.id().to_string()).unwrap();
    let path = format!("{}:/usr/bin:/bin", stub.display());
    let out = print_with_lock_on_path(&bin, None, &path);
    let pid = std::fs::read_to_string(&lock).unwrap_or_default();
    holder.kill().ok();
    holder.wait().ok();
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    assert_eq!(
        pid,
        holder.id().to_string(),
        "the live holder keeps its lock"
    );
}

/// When GitHub can't be reached at all (no network, DNS, proxy), the run says so instead of
/// "no prebuilt artifact".
#[test]
fn an_unreachable_github_is_said_plainly() {
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("stub");
    std::fs::create_dir_all(&stub).unwrap();
    exec(&stub.join("curl"), "#!/bin/sh\nexit 7\n");
    let out = Command::new("bash")
        .arg(script())
        .args(["--triple", TRIPLE, "--tag", "v1.0.0"])
        .env("ORBIT_BIN_DIR", tmp.path().join("bin"))
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("PATH", format!("{}:/usr/bin:/bin", stub.display()))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        text(&out).contains("couldn't reach GitHub"),
        "{}",
        text(&out)
    );
    assert!(
        !text(&out).contains("no prebuilt artifact"),
        "{}",
        text(&out)
    );
}

/// The production curl calls never read a ~/.curlrc.
#[test]
fn every_curl_call_ignores_curlrc() {
    let body = std::fs::read_to_string(script()).unwrap();
    let calls: Vec<&str> = body
        .lines()
        .filter(|l| {
            l.contains("curl ")
                && !l.trim_start().starts_with('#')
                && !l.contains("command -v")
                && !l.contains("echo ")
        })
        .collect();
    assert_eq!(calls.len(), 4, "{calls:?}");
    for line in calls {
        assert!(line.contains("curl -q "), "{line}");
    }
}

/// When the staged version equals the installed one, *.prev is never touched: identical bytes take
/// the "up to date" path (guidance refreshed) and a damaged binary of that version is repaired. A
/// newer version keeps the old binary as *.prev.
fn prev_case(
    installed: &str,
    same_bytes: bool,
    floor: &str,
) -> (Output, std::path::PathBuf, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let rel = tmp.path().join("release");
    std::fs::create_dir_all(&rel).unwrap();
    let mark = tmp.path().join("ran");
    release(&rel, Some(GOOD_INFO), &mark);
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for b in ["orbit-mcp", "orbit-watchdog"] {
        if same_bytes {
            std::fs::copy(rel.join("stage").join(b), bin.join(b)).unwrap();
        } else {
            exec(
                &bin.join(b),
                &format!(
                    "#!/bin/sh\necho 'orbit-mcp (Dialectic Orbit) {installed} (cafe00000000) [read-write]'\n"
                ),
            );
        }
        std::fs::write(bin.join(format!("{b}.prev")), b"the previous version").unwrap();
    }
    let out = run(
        &["--tag", "v9.9.9", "--floor", floor],
        &bin,
        &[("ORBIT_UPDATE_SOURCE", &rel)],
    );
    (out, bin, tmp)
}

#[test]
fn an_up_to_date_update_succeeds_and_keeps_the_rollback_copy() {
    let (out, bin, tmp) = prev_case("9.9.9", true, "9.9.9");
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("up to date (v9.9.9)"), "{}", text(&out));
    assert!(text(&out).contains("guidance refreshed"), "{}", text(&out));
    assert_eq!(
        std::fs::read(bin.join("orbit-mcp.prev")).unwrap(),
        b"the previous version"
    );
    drop(tmp);
}

#[test]
fn a_damaged_binary_of_the_same_version_is_repaired_and_keeps_the_rollback_copy() {
    let (out, bin, tmp) = prev_case("9.9.9", false, "9.9.9");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        std::fs::read(bin.join("orbit-mcp")).unwrap(),
        std::fs::read(tmp.path().join("release/stage/orbit-mcp")).unwrap(),
        "repaired"
    );
    assert_eq!(
        std::fs::read(bin.join("orbit-mcp.prev")).unwrap(),
        b"the previous version"
    );
}

/// An installed binary that won't run (can't say its version) is repaired, and *.prev, the last
/// good copy, is kept.
#[test]
fn a_binary_that_wont_run_is_repaired_and_keeps_the_rollback_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let rel = tmp.path().join("release");
    std::fs::create_dir_all(&rel).unwrap();
    let mark = tmp.path().join("ran");
    release(&rel, Some(GOOD_INFO), &mark);
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for b in ["orbit-mcp", "orbit-watchdog"] {
        exec(&bin.join(b), "#!/bin/sh\nexit 1\n");
        std::fs::write(bin.join(format!("{b}.prev")), b"the previous version").unwrap();
    }
    let out = run(
        &["--tag", "v9.9.9", "--floor", "9.9.9"],
        &bin,
        &[
            ("ORBIT_UPDATE_SOURCE", &rel),
            // Orbit passes its own variant: the file can't say it.
            ("ORBIT_VARIANT", Path::new("read-write")),
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        std::fs::read(bin.join("orbit-mcp")).unwrap(),
        std::fs::read(rel.join("stage/orbit-mcp")).unwrap(),
        "repaired"
    );
    assert_eq!(
        std::fs::read(bin.join("orbit-mcp.prev")).unwrap(),
        b"the previous version"
    );
}

#[test]
fn a_newer_version_keeps_the_old_binary_as_the_rollback_copy() {
    let (out, bin, tmp) = prev_case("9.9.8", false, "9.9.8");
    assert!(out.status.success(), "{}", text(&out));
    let prev = String::from_utf8(std::fs::read(bin.join("orbit-mcp.prev")).unwrap()).unwrap();
    assert!(prev.contains("9.9.8"), "{prev}");
    drop(tmp);
}

/// #257: a lock holding the run's own PID was left by an earlier process with that PID; the run
/// takes it over instead of waiting on itself (it would report busy forever).
#[test]
fn a_lock_holding_the_runs_own_pid_is_taken_over() {
    for earlier_directory in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let lock = bin.join(".update.lock");
        let target = if earlier_directory {
            std::fs::create_dir_all(&lock).unwrap();
            lock.join("pid")
        } else {
            lock.clone()
        };
        // `exec` keeps the PID: the lock holds the updater's own PID before it starts.
        let out = Command::new("bash")
            .args([
                "-c",
                "echo $$ > \"$ORBIT_TEST_LOCK\"; exec bash \"$0\" --triple \"$1\" --tag v1.0.0",
            ])
            .arg(script())
            .arg(TRIPLE)
            .env("ORBIT_TEST_LOCK", &target)
            .env("ORBIT_PRINT_URL", "1")
            .env("ORBIT_BIN_DIR", &bin)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let leftovers: Vec<_> = std::fs::read_dir(&bin).unwrap().collect();
        assert!(
            leftovers.is_empty(),
            "taken over and released: {leftovers:?}"
        );
    }
}
