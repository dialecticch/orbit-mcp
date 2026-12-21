use super::*;
use std::os::unix::fs::PermissionsExt;

/// A state directory whose watchdog last ran here on the saved settings, and has stopped.
fn stopped_here(state: &Path) -> String {
    let text = format!(
        "state_dir = {:?}\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n\
         [safes.main]\nchain = \"base\"\n\
         safe = \"0x1111111111111111111111111111111111111111\"\n\
         module = \"0x2222222222222222222222222222222222222222\"\n\
         [guardian]\ntype = \"keystore\"\npath = \"/nowhere/guardian.json\"\n\
         passphrase_file = \"/nowhere/guardian.pass\"\n",
        state.display().to_string()
    );
    std::fs::create_dir_all(state).unwrap();
    config::parse(text.as_bytes()).unwrap();
    config::save(&config_path(state), text.as_bytes()).unwrap();
    let digest = runtime::digest(text.as_bytes());
    cycle(state, &digest);
    note_ran_here(state);
    assert!(
        ran_here(state),
        "these tests need a computer with a machine id"
    );
    digest
}
fn cycle(state: &Path, digest: &str) {
    let gone = serde_json::json!({"pid":4_000_000,"process_start":"gone","config_digest":digest,
        "scopes":[],"observed_unix":1,"healthy":true,"error":null});
    std::fs::write(
        runtime::directory(state).join("cycle.json"),
        gone.to_string(),
    )
    .unwrap();
}
/// Stands in for orbit-watchdog: notes its arguments and reports a cycle on the digest it was given.
fn stand_in(dir: &Path, state: &Path, body: &str) -> PathBuf {
    let path = dir.join("orbit-watchdog");
    let runs = runtime::directory(state);
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{0}/runs'\n{body}\n\
         printf '{{\"pid\":%s,\"config_digest\":\"%s\",\"scopes\":[],\"observed_unix\":1,\"healthy\":true,\"error\":null}}' $$ \"$4\" > '{0}/new'\n\
         mv '{0}/new' '{0}/cycle.json'\n",
        runs.display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}
fn runs(state: &Path) -> usize {
    std::fs::read_to_string(runtime::directory(state).join("runs"))
        .map(|t| t.lines().count())
        .unwrap_or(0)
}

#[test]
fn protection_that_ran_here_starts_again_on_exactly_the_saved_settings() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("a state 100% \"mine\"");
    let digest = stopped_here(&state);
    let binary = stand_in(dir.path(), &state, "");
    assert_eq!(start_saved(&state, &binary), Started::Yes);
    let seen = std::fs::read_to_string(runtime::directory(&state).join("runs")).unwrap();
    assert!(
        seen.contains(&format!("--expect-digest {digest}")),
        "{seen}"
    );
}

#[test]
fn nothing_starts_from_a_copy_changed_settings_or_a_missing_record() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let digest = stopped_here(&state);
    let binary = stand_in(dir.path(), &state, "");
    let refused = |state: &Path| matches!(start_saved(state, &binary), Started::No(_));

    // The whole folder copied elsewhere on this computer.
    let copy = dir.path().join("copy");
    std::fs::create_dir_all(runtime::directory(&copy)).unwrap();
    for name in ["watchdog.toml", "cycle.json", "ran-here.json"] {
        std::fs::copy(
            runtime::directory(&state).join(name),
            runtime::directory(&copy).join(name),
        )
        .unwrap();
    }
    assert!(refused(&copy));

    // The same place on another computer.
    let record = std::fs::read(ran_here_path(&state)).unwrap();
    let mut other: RanHere = serde_json::from_slice(&record).unwrap();
    other.computer = "another".into();
    std::fs::write(ran_here_path(&state), serde_json::to_vec(&other).unwrap()).unwrap();
    assert!(refused(&state));
    std::fs::remove_file(ran_here_path(&state)).unwrap();
    assert!(refused(&state), "no record");
    std::fs::write(ran_here_path(&state), &record).unwrap();

    // Settings the watchdog never ran on.
    cycle(&state, "0xother");
    assert!(refused(&state));
    cycle(&state, &digest);

    // A link in the settings' place.
    let real_settings = dir.path().join("settings.toml");
    std::fs::rename(config_path(&state), &real_settings).unwrap();
    std::os::unix::fs::symlink(&real_settings, config_path(&state)).unwrap();
    assert!(refused(&state));

    assert_eq!((runs(&state), runs(&copy)), (0, 0));
}

#[test]
fn a_failed_try_is_repeated_and_holds_no_lock_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    stopped_here(&state);
    // Fails until `up` exists, as with a network that isn't there yet.
    let up = dir.path().join("up");
    let body = format!("[ -e '{}' ] || exit 1", up.display());
    let binary = stand_in(dir.path(), &state, &body);
    let retrying = {
        let (state, binary) = (state.clone(), binary.clone());
        std::thread::spawn(move || start_with_retries(&state, &binary, &[4, 1, 1, 1]))
    };
    let begun = std::time::Instant::now();
    while runs(&state) == 0 {
        assert!(begun.elapsed().as_secs() < 30);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // Orbit's own start gets both locks while the retry waits.
    let mut held = None;
    while held.is_none() && begun.elapsed().as_secs() < 30 {
        held = runtime::StartupLock::acquire(&state).ok();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(held.is_some());
    assert!(runtime::RuntimeLock::claim_for_start(&state).is_ok());
    assert!(
        matches!(start_saved(&state, &binary), Started::Later(_)),
        "one start at a time"
    );
    drop(held);
    std::fs::write(&up, "").unwrap();
    assert_eq!(retrying.join().unwrap(), Started::Yes);
}

#[test]
fn a_login_item_carries_any_path_safely_and_only_paths() {
    let binary = Path::new("/opt/or bit/orbit-watchdog");
    let odd = Path::new("/home/a b/100%/\"q\"/$x/w.toml");
    let unit = systemd_unit(binary, odd).unwrap();
    assert!(
        unit.contains(
            "ExecStart=\"/opt/or bit/orbit-watchdog\" --start-saved --config \"/home/a b/100%%/\\\"q\\\"/$$x/w.toml\"\n"
        ),
        "{unit}"
    );
    assert!(unit.contains("KillMode=process") && unit.contains("Type=exec"));
    for bad in ["/a\nExecStart=/bin/x", "relative/w.toml"] {
        assert!(systemd_unit(binary, Path::new(bad)).is_err());
    }
    assert!(systemd_unit(Path::new("/opt/$x/orbit-watchdog"), odd).is_err());
}

#[test]
fn a_login_item_is_private_follows_no_link_and_stays_off_once_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let item = LoginItem {
        file: dir.path().join("user/one.service"),
        link: dir.path().join("user/default.target.wants/one.service"),
    };
    let once = dir.path().join("written");
    let place = |content: &str| super::place(&item, content, &once);
    place("first").unwrap();
    assert!(item.on());
    let mode = std::fs::metadata(&item.file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let through_link = std::fs::read_to_string(&item.link).unwrap();
    assert_eq!(through_link, "first");
    place("second").unwrap();
    assert_eq!(std::fs::read_to_string(&item.file).unwrap(), "second");

    // Switched off in systemd by the person: it stays off.
    std::fs::remove_file(&item.link).unwrap();
    assert!(place("second").is_err() && !item.on());

    item.remove().unwrap();
    item.remove().unwrap();
    assert!(
        place("second").is_err() && !item.file.exists(),
        "removed stays removed"
    );
    std::fs::remove_file(&once).unwrap();
    let theirs = dir.path().join("theirs");
    std::fs::write(&theirs, "theirs").unwrap();
    std::os::unix::fs::symlink(&theirs, &item.file).unwrap();
    assert!(place("mine").is_err());
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
}

#[test]
fn a_key_that_needs_the_apps_environment_gets_no_login_item() {
    let parse = |guardian: &str| {
        config::parse(
            format!(
                "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[safes.main]\nchain = \"base\"\n\
                 safe = \"0x1111111111111111111111111111111111111111\"\n\
                 module = \"0x2222222222222222222222222222222222222222\"\n\
                 [guardian]\n{guardian}"
            )
            .as_bytes(),
        )
        .unwrap()
    };
    let file = parse("type = \"keystore\"\npath = \"/g.json\"\npassphrase_file = \"/g.pass\"\n");
    assert!(!needs_environment(&file));
    let env = parse("type = \"keystore\"\npath = \"/g.json\"\npassphrase_env = \"SOME_PASS\"\n");
    assert!(needs_environment(&env));
}

/// Security C1: only this install's exact unit is exempt; every other service still counts.
#[test]
fn only_this_installs_own_unit_is_not_a_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    assert_ne!(unit_name(&a), unit_name(&b));
    assert_eq!(unit_name(&a), unit_name(&dir.path().join("b/../a")));
    let cgroup = |unit: &str| format!("0::/user.slice/user@1000.service/app.slice/{unit}\n");
    let own = format!("systemd:{}", unit_name(&a));
    let seen = |unit: &str| {
        crate::watchdog_restart::detect_supervisor(Some(&cgroup(unit)), None, None)
            .filter(|s| *s != own)
    };
    assert_eq!(seen(&unit_name(&a)), None);
    assert!(seen(&unit_name(&b)).is_some());
    assert!(seen("orbit-protection-.service").is_some());
}

#[test]
fn the_answer_says_what_a_restart_does_and_names_the_one_command_only_where_it_helps() {
    assert!(answer_for(false, true, true, true).by_itself());
    let off = answer_for(false, true, false, true);
    assert_eq!(
        (off.starts, off.command),
        ("at_login", Some(LINGER_COMMAND))
    );
    assert!(off.note.contains("once you log in") && !off.note.contains(LINGER_COMMAND));
    assert_eq!(
        answer_for(false, false, true, true).starts,
        "when_orbit_opens"
    );
    assert_eq!(answer_for(false, false, true, false).starts, "manual");
    assert_eq!(answer_for(true, true, true, true).starts, "service");
    // Said before the first restart too, not only once it runs from the login start.
    assert_eq!(
        at_logout(false, true, false),
        " If you log out again before your agent has opened Orbit, it stops."
    );
    assert_eq!(
        at_logout(true, true, false),
        " Right now it stops when you log out of this computer."
    );
    assert_eq!(
        at_logout(false, false, false),
        " It stops when you log out of this computer."
    );
    assert!(at_logout(false, true, true).starts_with(" If it started at login and you log out"));
}

#[test]
fn an_upgrade_does_not_leave_the_login_item_on_a_deleted_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let keg = root.join("Cellar/orbit/1.2.3/bin");
    std::fs::create_dir_all(&keg).unwrap();
    std::fs::write(keg.join("orbit-watchdog"), "").unwrap();
    assert_eq!(
        lasting_path(&keg.join("orbit-watchdog")),
        keg.join("orbit-watchdog")
    );
    std::fs::create_dir_all(root.join("opt")).unwrap();
    std::os::unix::fs::symlink("../Cellar/orbit/1.2.3", root.join("opt/orbit")).unwrap();
    assert_eq!(
        lasting_path(&keg.join("orbit-watchdog")),
        root.join("opt/orbit/bin/orbit-watchdog")
    );
    let plain = Path::new("/usr/local/bin/orbit-watchdog");
    assert_eq!(lasting_path(plain), plain);
}

/// A watchdog an earlier Orbit started from a desktop app's own unit, whose name is new every time.
#[test]
fn an_apps_own_unit_does_not_keep_protection_off_but_a_real_service_does() {
    let app = |unit: &str| {
        let cgroup = format!("0::/user.slice/user@1000.service/app.slice/{unit}\n");
        crate::watchdog_restart::detect_supervisor(Some(&cgroup), Some("an-invocation"), None)
    };
    assert_eq!(app("app-org.kde.konsole@1.service"), None);
    assert_eq!(
        app("orbit.service").as_deref(),
        Some("systemd:orbit.service")
    );
    assert_eq!(
        app("app-orbit.service").as_deref(),
        Some("systemd:app-orbit.service")
    );

    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    stopped_here(&state);
    let binary = stand_in(dir.path(), &state, "");
    let recorded = |unit: &str| {
        let record = serde_json::json!({"pid":4_000_000,"process_start":"gone",
            "supervisor":format!("systemd:{unit}")});
        let path = runtime::directory(&state).join("supervisor.json");
        config::save(&path, record.to_string().as_bytes()).unwrap();
    };
    recorded("orbit.service");
    assert!(matches!(start_saved(&state, &binary), Started::No(_)));
    recorded("app-org.kde.konsole@1.service");
    assert_eq!(start_saved(&state, &binary), Started::Yes);
}

#[test]
fn turned_off_stays_off_whatever_starts_by_itself_and_an_unreadable_marker_counts() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    stopped_here(&state);
    let binary = stand_in(dir.path(), &state, "");
    let marker = turned_off_path(&state);
    // Not running: the marker is all there is to do.
    turn_off(&state, |wallets| wallets == ["main on Base"], 4).unwrap();
    assert!(turned_off(&state).unwrap().is_some());
    assert!(matches!(
        start_with_retries(&state, &binary, &[0, 0]),
        Started::No(_)
    ));
    assert!(
        turned_off_words(&state)
            .unwrap()
            .starts_with("Protection has been turned off on this computer since ")
    );
    assert_eq!(after_restart(&state).starts, "stays_off");
    std::fs::write(&marker, "not json").unwrap();
    assert!(matches!(start_saved(&state, &binary), Started::No(_)));
    std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(matches!(start_saved(&state, &binary), Started::No(_)));
    assert_eq!(runs(&state), 0);
    clear_turned_off(&state).unwrap();
    clear_turned_off(&state).unwrap();
    assert_eq!(start_saved(&state, &binary), Started::Yes);
}

#[test]
fn only_a_person_who_confirms_at_a_terminal_turns_it_off() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    stopped_here(&state);
    assert!(turn_off_at(&state, false).unwrap_err().contains("terminal"));
    assert!(turn_off(&state, |_| false, 4).is_err());
    assert!(turned_off(&state).is_none());
    // A service's watchdog is its own to turn off, asked before anything else.
    let record = serde_json::json!({"pid":4_000_000,"process_start":"gone",
        "supervisor":"systemd:orbit.service"});
    config::save(
        &runtime::directory(&state).join("supervisor.json"),
        record.to_string().as_bytes(),
    )
    .unwrap();
    let refused = turn_off(&state, |_| panic!("not asked"), 4).unwrap_err();
    assert!(refused.contains("orbit.service"), "{refused}");
    assert!(turned_off(&state).is_none());
}

/// A stand-in that runs: it holds the runtime lock and, if `obeys`, answers a stop request as the
/// real watchdog does, by copying the request into its answer and ending.
#[cfg(target_os = "linux")]
fn running(dir: &Path, state: &Path, obeys: bool) -> runtime::Spawned {
    let folder = runtime::directory(state);
    let lock = folder.join("runtime.lock");
    std::fs::write(&lock, "").unwrap();
    let answer = if obeys {
        "if [ -e restart-request.json ]; then cp restart-request.json a; mv a restart-ack.json; exit 0; fi"
    } else {
        ":"
    };
    let script = format!(
        "cd '{}'; while :; do {answer}; sleep 0.1; done",
        folder.display()
    );
    let mut command = std::process::Command::new("flock");
    command
        .arg("--no-fork")
        .arg(&lock)
        .args(["sh", "-c", &script]);
    let log = std::fs::File::create(dir.join("log")).unwrap();
    let env = vec![("PATH".into(), "/usr/bin:/bin".into())];
    let spawned = runtime::spawn_in_own_session(command, env, log).unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", spawned.pid)).unwrap();
    let start = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .nth(19)
        .unwrap();
    let digest = runtime::digest(&config::read(&config_path(state)).unwrap());
    let control = serde_json::json!({"version":1,"pid":spawned.pid,"process_start":start,
        "instance_id":"one","applied_revision":digest});
    let cycle = serde_json::json!({"pid":spawned.pid,"process_start":start,"config_digest":digest,
        "scopes":[],"observed_unix":1,"healthy":true,"error":null});
    std::fs::write(folder.join("control.json"), control.to_string()).unwrap();
    std::fs::write(folder.join("cycle.json"), cycle.to_string()).unwrap();
    let begun = std::time::Instant::now();
    while runtime::RuntimeLock::claim_for_start(state).is_ok() {
        assert!(
            begun.elapsed().as_secs() < 20,
            "the stand-in never took the lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    spawned
}

#[test]
fn only_an_orbit_in_a_login_session_takes_protection_over() {
    assert!(is_login_session(
        "0::/user.slice/user-1000.slice/session-3.scope\n"
    ));
    for other in [
        "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-agent.scope\n",
        "0::/user.slice/user-1000.slice/user@1000.service/session.slice/session-x.scope\n",
        "0::/system.slice/orbit.service\n",
        "0::/\n",
        "",
    ] {
        assert!(!is_login_session(other), "{other}");
    }
}

/// Orbit moves protection out of the login start: the old one stops first, the new one runs on the
/// same settings, and whatever goes wrong leaves protection running or says that it is off.
#[cfg(target_os = "linux")]
#[test]
fn a_takeover_never_leaves_two_and_never_ends_protection_silently() {
    let never = || -> Result<(), String> { panic!("the login start isn't needed") };
    let set_up = || {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        stopped_here(&state);
        (dir, state)
    };

    let (dir, state) = set_up();
    let old = running(dir.path(), &state, true);
    let binary = stand_in(dir.path(), &state, "");
    let nothing = take_over(&state, &binary, 80, || false, never);
    assert_eq!(nothing, Started::AlreadyRunning);
    // Turned off, or being turned off right now: left alone.
    config::save(&turned_off_path(&state), b"{\"since\":1}").unwrap();
    let off = take_over(&state, &binary, 80, || true, never);
    assert_eq!(off, Started::AlreadyRunning);
    clear_turned_off(&state).unwrap();
    let busy = runtime::StartupLock::acquire(&state).unwrap();
    let later = take_over(&state, &binary, 80, || true, never);
    assert!(matches!(later, Started::Later(_)));
    drop(busy);
    // Settings it didn't last run with: refused before anything stops.
    let saved = config::read(&config_path(&state)).unwrap();
    let mut changed = saved.clone();
    changed.extend_from_slice(b"# changed\n");
    config::save(&config_path(&state), &changed).unwrap();
    let refused = take_over(&state, &binary, 80, || true, never);
    assert!(matches!(&refused, Started::No(why) if why.contains("still runs")));
    config::save(&config_path(&state), &saved).unwrap();
    assert!(old.exited().is_none());
    assert_eq!(runs(&state), 0);

    let moved = take_over(&state, &binary, 80, || true, never);
    assert_eq!(moved, Started::Yes);
    assert_eq!(runs(&state), 1);
    let still = runtime::load(&state).unwrap();
    assert_ne!(still.pid, old.pid);

    // It doesn't stop: untouched, no request left waiting.
    let (dir, state) = set_up();
    let stubborn = running(dir.path(), &state, false);
    let binary = stand_in(dir.path(), &state, "");
    let kept = take_over(&state, &binary, 4, || true, never);
    assert!(matches!(kept, Started::Later(_)));
    assert!(stubborn.exited().is_none());
    assert_eq!(runs(&state), 0);
    let request = runtime::directory(&state).join("restart-request.json");
    assert!(!request.exists());
    // SAFETY: the pid is this test's own child, still running.
    unsafe { libc::kill(stubborn.pid as i32, libc::SIGKILL) };

    // The new one fails: the login start gets its turn, with the startup lock free, once.
    for works in [true, false] {
        let (dir, state) = set_up();
        let _old = running(dir.path(), &state, true);
        let broken = stand_in(dir.path(), &state, "exit 3");
        let asked = std::cell::Cell::new(0);
        let result = take_over(
            &state,
            &broken,
            80,
            || true,
            || {
                asked.set(asked.get() + 1);
                drop(runtime::StartupLock::acquire(&state).unwrap());
                works.then_some(()).ok_or_else(|| "no unit.".into())
            },
        );
        assert_eq!(asked.get(), 1);
        let Started::No(why) = result else {
            panic!("{result:?}")
        };
        assert!(why.contains("stopped right after it started"), "{why}");
        assert_eq!(why.contains("runs from the login start again"), works);
        assert_eq!(why.contains("Protection is off"), !works);
    }
}

/// The old one ignores the request and stops by itself once the try has given up: protection still
/// ends up on. Turned off meanwhile, it stays off.
#[cfg(target_os = "linux")]
#[test]
fn a_watchdog_that_stops_late_is_started_again_unless_it_was_turned_off() {
    for off in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        stopped_here(&state);
        let late = running(dir.path(), &state, false);
        let binary = stand_in(dir.path(), &state, "");
        let live = || runtime::load(&state).is_some_and(|c| c.live());
        let result = std::thread::scope(|threads| {
            threads.spawn(|| {
                // Past the four looks, a second in all, that the try below gives it.
                std::thread::sleep(std::time::Duration::from_millis(2_500));
                if off {
                    config::save(&turned_off_path(&state), b"{\"since\":1}").unwrap();
                }
                // SAFETY: the pid is this test's own child, still running.
                unsafe { libc::kill(late.pid as i32, libc::SIGKILL) };
            });
            take_over_until_it_runs(&state, &binary, 4, &[4], live, || {
                panic!("the login start isn't needed")
            })
        });
        assert_eq!(result.is_err(), off, "{result:?}");
        assert_eq!(runs(&state), usize::from(!off), "{result:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn turning_off_ends_the_running_watchdog_or_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    stopped_here(&state);
    let stubborn = running(dir.path(), &state, false);
    assert!(
        turn_off(&state, |_| true, 4)
            .unwrap_err()
            .contains("still running")
    );
    assert!(turned_off(&state).is_none(), "still on, so not marked off");
    let folder = runtime::directory(&state);
    assert!(
        !folder.join("restart-request.json").exists(),
        "no stop is left waiting"
    );

    // A kill marks nothing: protection comes back.
    // SAFETY: the pid is this test's own child, still running.
    unsafe { libc::kill(stubborn.pid as i32, libc::SIGKILL) };
    while stubborn.exited().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(turned_off(&state).is_none());
    // The stand-in's last `sleep` inherited its lock and outlives it by a moment.
    while runtime::RuntimeLock::claim_for_start(&state).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let binary = stand_in(dir.path(), &state, "");
    assert_eq!(start_saved(&state, &binary), Started::Yes);

    let willing = running(dir.path(), &state, true);
    // While it runs, the status follows the process.
    config::save(&turned_off_path(&state), b"{\"since\":1}").unwrap();
    assert!(turned_off_words(&state).is_none());
    let after = after_restart(&state);
    assert!(
        after.note.starts_with("Protection is running"),
        "{}",
        after.note
    );
    clear_turned_off(&state).unwrap();
    turn_off(&state, |_| true, 80).unwrap();
    assert!(willing.exited().is_some() || !runtime::load(&state).unwrap().live());
    assert!(turned_off(&state).is_some());
}
