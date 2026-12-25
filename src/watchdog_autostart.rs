//! Starting the watchdog process: one place for `prepare_watchdog` and every later start.
use crate::watchdog_runtime as runtime;
use std::path::{Path, PathBuf};

/// The `orbit-watchdog` installed beside this Orbit.
pub fn binary_beside_orbit() -> Result<PathBuf, String> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("orbit-watchdog")))
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            "The matching orbit-watchdog binary is unavailable beside Orbit. Install the complete release on this host, then resume prepare_watchdog.".into()
        })
}

pub fn log_path(state: &Path) -> PathBuf {
    runtime::directory(state).join("watchdog.log")
}

#[cfg(unix)]
fn open_log(state: &Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(log_path(state))
        .map_err(|e| e.to_string())?;
    log.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    Ok(log)
}
/// Starts the watchdog on the saved `path`, whose content is `config`. The caller has saved the
/// file and holds the startup lock; `lock` is released just before the start, because the child
/// takes the same lock before opening its signer.
#[cfg(unix)]
pub fn start(
    state: &Path,
    path: &Path,
    config: &[u8],
    binary: &Path,
    lock: runtime::RuntimeLock,
) -> Result<runtime::Spawned, String> {
    let output = open_log(state)?;
    // Only what the guardian's signer and the runtime need.
    let guardian = crate::watchdog_config::parse(config)?.guardian;
    let env = runtime::watchdog_env(&guardian, std::env::vars_os());
    drop(lock);
    // In its own session, so an AI app reconnect doesn't stop it. Reaped by this process or, after it, the system.
    let mut command = std::process::Command::new(binary);
    command.arg("--config").arg(path);
    // The watchdog refuses to run on anything but what was just checked.
    command.arg("--expect-digest").arg(runtime::digest(config));
    runtime::spawn_in_own_session(command, env, output)
        .map_err(|e| format!("Watchdog startup failed: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Protection after this computer restarts. Two ways back, both through `start_saved`: a login item
// (a systemd user unit; none on a Mac yet) that runs `orbit-watchdog --start-saved`, and Orbit's own start.

use crate::watchdog_config::{self as config, WatchdogConfig};
use serde::{Deserialize, Serialize};

const LINGER_OFFER: &str =
    " If you want it to start without a login, your agent can give you one command to run.";
/// `loginctl` with no user name acts on the person running it.
pub const LINGER_COMMAND: &str = "loginctl enable-linger";

pub fn config_path(state: &Path) -> PathBuf {
    runtime::directory(state).join("watchdog.toml")
}
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}
/// This install's own name, from its state directory.
fn install_id(state: &Path) -> String {
    runtime::digest(real(state).to_string_lossy().as_bytes())
        .trim_start_matches("0x")
        .chars()
        .take(12)
        .collect()
}
/// The one systemd unit that belongs to this install. A watchdog it started is not "run by a
/// service": Orbit restarts it and changes its settings like any it started itself.
pub fn unit_name(state: &Path) -> String {
    format!("orbit-protection-{}.service", install_id(state))
}

/// Which computer this is, hashed so the identifier itself is never stored. `None` = can't tell.
fn computer() -> Option<String> {
    let id = machine_id()?;
    Some(runtime::digest(format!("orbit-computer:{id}").as_bytes()))
}
#[cfg(target_os = "macos")]
fn machine_id() -> Option<String> {
    unsafe extern "C" {
        fn gethostuuid(id: *mut u8, wait: *const libc::timespec) -> libc::c_int;
    }
    let mut id = [0u8; 16];
    let wait = libc::timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    // SAFETY: `id` is the 16 bytes gethostuuid(2) writes, `wait` a valid timespec; both outlive the call.
    let ok = unsafe { gethostuuid(id.as_mut_ptr(), &wait) } == 0;
    (ok && id != [0u8; 16]).then(|| alloy::primitives::hex::encode(id))
}
#[cfg(not(target_os = "macos"))]
fn machine_id() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|p| {
            let id = std::fs::read_to_string(p).ok()?;
            let id = id.trim();
            (id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit())).then(|| id.to_owned())
        })
}

/// Where this state directory's watchdog last ran. A copied or restored folder names another
/// computer or another place, so nothing starts from it by itself: two watchdogs with one guardian
/// key would compete for the same transaction number.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RanHere {
    computer: String,
    state_dir: PathBuf,
}
fn ran_here_path(state: &Path) -> PathBuf {
    runtime::directory(state).join("ran-here.json")
}
fn here(state: &Path) -> Option<RanHere> {
    Some(RanHere {
        computer: computer()?,
        state_dir: real(state),
    })
}
fn ran_here(state: &Path) -> bool {
    let saved = config::read(&ran_here_path(state))
        .ok()
        .and_then(|b| serde_json::from_slice::<RanHere>(&b).ok());
    saved.is_some() && saved == here(state)
}
/// Called by the watchdog as it starts, and by Orbit for one it finds running here.
pub fn note_ran_here(state: &Path) {
    if ran_here(state) {
        return;
    }
    let path = ran_here_path(state);
    match here(state).and_then(|h| serde_json::to_vec(&h).ok()) {
        Some(bytes) => {
            if let Err(why) = config::save(&path, &bytes) {
                tracing::warn!(reason = %crate::redact::scrub(&why), "could not note that protection runs on this computer; it may not start again by itself");
            }
        }
        // An older record must not vouch for a computer Orbit can't name.
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// What the guardian's key needs from the environment of whoever starts the watchdog.
fn needs_environment(cfg: &WatchdogConfig) -> bool {
    use crate::settings::SignerConfig;
    match &cfg.guardian {
        SignerConfig::Keystore(k) => {
            k.passphrase_env.is_some()
                || std::env::var_os("ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE").is_some()
        }
        SignerConfig::Gcp(_) => true,
        SignerConfig::PrivateKey(_) | SignerConfig::Unsigned => false,
    }
}
/// Settings this process has and a login start doesn't. Named, never copied into a file.
fn session_only_settings() -> bool {
    [
        "ORBIT_SHARE_DIR",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ]
    .iter()
    .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// What one try to start the saved watchdog came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// It runs now and has reported on exactly the saved settings.
    Yes,
    /// One is running already.
    AlreadyRunning,
    /// Not now; a later try may work (a lock is held, the network or the key store isn't up yet).
    Later(String),
    /// Nothing may be started from here by itself.
    No(String),
}

/// The saved settings, only if the watchdog that last ran here ran on exactly these.
fn startable(state: &Path) -> Result<(Vec<u8>, WatchdogConfig), String> {
    let cycle = runtime::load(state).ok_or("No watchdog has run here yet.")?;
    if !ran_here(state) {
        return Err(
            "These Orbit files come from another computer or place, or Orbit can't tell, so protection isn't started by itself. Start it with prepare_watchdog.".into(),
        );
    }
    let bytes = config::read(&config_path(state))?;
    let digest = runtime::digest(&bytes);
    if cycle.config_digest != digest && cycle.held_revision.as_deref() != Some(&digest) {
        return Err(
            "The saved protection settings aren't the ones the watchdog last ran with. Start it with prepare_watchdog.".into(),
        );
    }
    let cfg = config::parse(&bytes)?;
    if cfg.state_dir.as_deref().map(real) != Some(real(state)) {
        return Err("The saved protection settings name another state directory.".into());
    }
    let service = crate::watchdog_restart::supervisor_of(state, cycle.pid, &cycle.process_start)
        // Orbit itself runs in that service, so the watchdog was Orbit's own there.
        .filter(|unit| Some(unit) != crate::watchdog_restart::own_supervisor().as_ref())
        .or_else(|| cfg.supervisor.clone().filter(|s| !s.trim().is_empty()));
    if service.is_some() {
        return Err("A service manages the watchdog; it starts it again.".into());
    }
    if let crate::settings::SignerConfig::Keystore(k) = &cfg.guardian
        && k.passphrase_env
            .as_deref()
            .is_some_and(|name| std::env::var_os(name).is_none())
    {
        return Err(
            "The guardian key's passphrase comes from the app that runs Orbit, which isn't here."
                .into(),
        );
    }
    Ok((bytes, cfg))
}

/// One try to start the watchdog on its saved settings. Holds the startup lock only for this try.
#[cfg(unix)]
pub fn start_saved(state: &Path, binary: &Path) -> Started {
    let Ok(_startup) = runtime::StartupLock::acquire(state) else {
        return Started::Later("Protection is being started or changed right now.".into());
    };
    start_locked(state, binary)
}
/// The one try at the end of a restart whose new settings didn't start: on the settings the watchdog
/// last ran with, with every check of [`start_saved`].
#[cfg(unix)]
pub(crate) fn start_earlier(state: &Path, binary: &Path) -> Started {
    let Ok(_startup) = runtime::StartupLock::acquire(state) else {
        return Started::Later("Protection is being started or changed right now.".into());
    };
    if turned_off(state).is_some() {
        return Started::No(format!("{TURNED_OFF}."));
    }
    {
        let Ok(_runtime) = runtime::RuntimeLock::claim_for_start(state) else {
            return Started::AlreadyRunning;
        };
        if let Err(why) = crate::watchdog_restart::progress::put_back_earlier(state) {
            return Started::No(why);
        }
    }
    start_locked(state, binary)
}
/// [`start_saved`] for a caller that holds the startup lock.
#[cfg(unix)]
fn start_locked(state: &Path, binary: &Path) -> Started {
    if runtime::load(state).is_some_and(|c| c.live()) {
        return Started::AlreadyRunning;
    }
    if turned_off(state).is_some() {
        return Started::No(format!("{TURNED_OFF}."));
    }
    let (bytes, _) = match startable(state) {
        Ok(v) => v,
        Err(why) => return Started::No(why),
    };
    let Ok(lock) = runtime::RuntimeLock::claim_for_start(state) else {
        return Started::AlreadyRunning;
    };
    let digest = runtime::digest(&bytes);
    let spawned = match start(state, &config_path(state), &bytes, binary, lock) {
        Ok(s) => s,
        Err(e) => return Started::Later(e),
    };
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if runtime::load(state).is_some_and(|c| c.pid == spawned.pid && c.config_digest == digest) {
            return Started::Yes;
        }
        if let Some(status) = spawned.exited() {
            return Started::Later(format!(
                "The watchdog stopped right after it started ({status}); its log says why."
            ));
        }
    }
    Started::Later("The watchdog started but hasn't reported yet.".into())
}

/// Tries until it runs, may not run, or `waits` is used up. No lock is held between tries.
#[cfg(unix)]
fn start_with_retries(state: &Path, binary: &Path, waits: &[u64]) -> Started {
    let mut last = start_saved(state, binary);
    for wait in waits {
        if !matches!(last, Started::Later(_)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(*wait));
        last = start_saved(state, binary);
    }
    last
}

/// Whether protection runs from the login start and would end with the last login session, while one
/// started from this Orbit's own session would not. An Orbit that runs under systemd's user manager
/// itself (many desktops) can't do better, and with linger nothing ends.
#[cfg(unix)]
fn ends_at_logout_needlessly(state: &Path) -> bool {
    in_own_unit(state) && !lingers() && in_login_session()
}
/// Moves protection from the login start into this Orbit's session, so it outlives a logout as
/// always. `Yes`: moved. `AlreadyRunning`: nothing to do. `Later`: untouched, a later try may work.
/// `No`: it can't be moved; the words say whether protection runs.
#[cfg(unix)]
fn take_over(
    state: &Path,
    binary: &Path,
    polls: u32,
    needed: impl Fn() -> bool,
    login_start: impl FnOnce() -> Result<(), String>,
) -> Started {
    if !needed() {
        return Started::AlreadyRunning;
    }
    let Ok(startup) = runtime::StartupLock::acquire(state) else {
        return Started::Later("Protection is being started or changed right now.".into());
    };
    // Turning off takes the same lock, so this holds until the new one runs.
    if !needed() || turned_off(state).is_some() {
        return Started::AlreadyRunning;
    }
    // Everything a start needs is checked before the running one is asked to stop.
    if let Err(why) = startable(state) {
        return Started::No(format!("{why} It still runs from the login start."));
    }
    if let Err(why) = crate::watchdog_restart::stop_running(state, polls) {
        return Started::Later(why);
    }
    for _ in 0..20 {
        if runtime::RuntimeLock::claim_for_start(state).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let why = match start_locked(state, binary) {
        Started::Yes => return Started::Yes,
        Started::AlreadyRunning => "Another watchdog holds the lock.".into(),
        Started::Later(why) | Started::No(why) => why,
    };
    // The login start takes the startup lock itself. The runtime lock keeps it from being a second one.
    drop(startup);
    Started::No(match login_start() {
        Ok(()) => format!("{why} It runs from the login start again."),
        Err(again) => format!("{why} The login start failed too: {again} Protection is off."),
    })
}
/// Starts this install's login unit now, and waits until its watchdog runs.
#[cfg(unix)]
fn run_login_unit(state: &Path) -> Result<(), String> {
    let mut command = std::process::Command::new("systemctl");
    command.args(["--user", "start", &unit_name(state)]);
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        // SAFETY: getuid(2) has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
    }
    let done = command
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("systemctl can't be run ({e})."))?;
    if !done.status.success() {
        return Err(format!("systemctl ended with {}.", done.status));
    }
    for _ in 0..60 {
        if runtime::load(state).is_some_and(|c| c.live()) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err("its watchdog hasn't reported.".into())
}
/// The whole move, in a process of its own ([`move_to_this_session`]): tries again when the running
/// one couldn't be stopped, and never ends with protection off that wasn't turned off, also when the
/// old one stops only after a try gave up on it.
#[cfg(unix)]
fn take_over_until_it_runs(
    state: &Path,
    binary: &Path,
    polls: u32,
    waits: &[u64],
    needed: impl Fn() -> bool,
    login_start: impl Fn() -> Result<(), String>,
) -> Result<String, String> {
    let mut last = take_over(state, binary, polls, &needed, &login_start);
    for wait in waits {
        if !matches!(last, Started::Later(_)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(*wait));
        last = take_over(state, binary, polls, &needed, &login_start);
    }
    if last == Started::Yes {
        return Ok("Protection moved from the login start to this session.".into());
    }
    let now = start_with_retries(state, binary, &[15, 30, 60, 120]);
    let moved = match last {
        Started::Later(why) | Started::No(why) => format!("Protection was not moved: {why}"),
        _ => "Protection didn't need to be moved.".into(),
    };
    match now {
        Started::Yes => Ok(format!("{moved} It had stopped and was started again.")),
        Started::AlreadyRunning => Ok(format!("{moved} It is running.")),
        Started::Later(why) | Started::No(why) => Err(format!("{moved} It isn't running: {why}")),
    }
}
/// Moves protection from the login start to this Orbit's session, if it would end at logout there.
/// A separate process does it, so protection comes back even when Orbit is closed or killed halfway.
#[cfg(unix)]
pub fn move_to_this_session(state: &Path) -> Option<runtime::Spawned> {
    if !ends_at_logout_needlessly(state) || turned_off(state).is_some() {
        return None;
    }
    let started = binary_beside_orbit().and_then(|binary| {
        let mut command = std::process::Command::new(binary);
        command
            .arg("--take-over")
            .arg("--config")
            .arg(config_path(state));
        // Orbit's own environment: the guardian key's passphrase may come from it. The watchdog
        // itself gets only what `start` picks from it.
        runtime::spawn_in_own_session(command, std::env::vars_os().collect(), open_log(state)?)
            .map_err(|e| e.to_string())
    });
    match started {
        Ok(process) => Some(process),
        Err(why) => {
            tracing::warn!(reason = %crate::redact::scrub(&why), "protection was not moved from the login start");
            None
        }
    }
}

/// Orbit's own start: brings protection back when it ran here and stopped, and keeps the login item
/// current. In the background; it never delays Orbit.
#[cfg(unix)]
pub fn at_orbit_start(state: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("protection-start".into())
        .spawn(move || {
            let Some(cycle) = runtime::load(&state) else {
                return;
            };
            if cycle.live() {
                note_ran_here(&state);
            } else if !left_to_a_restart(&state) {
                bring_back(&state);
            }
            // Also when the login start was the one that just brought it back.
            move_to_this_session(&state);
            keep_login_item(&state);
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not check whether protection has to start");
    }
}

/// A restart in progress starts it itself, on the reviewed settings.
#[cfg(unix)]
fn left_to_a_restart(state: &Path) -> bool {
    crate::watchdog_restart::progress::is_open(state)
}

#[cfg(unix)]
fn bring_back(state: &Path) {
    let started = match binary_beside_orbit() {
        Ok(binary) => start_with_retries(state, &binary, &[15, 30, 60, 120]),
        Err(e) => Started::No(e),
    };
    match started {
        Started::Yes => tracing::info!("protection was off and is running again"),
        Started::AlreadyRunning => {}
        Started::Later(why) | Started::No(why) => {
            tracing::warn!(reason = %crate::redact::scrub(&why), "protection was not started")
        }
    }
}

/// Writes or refreshes the login item once a watchdog has reported; a failure is only logged,
/// because protection itself runs.
pub fn keep_login_item(state: &Path) {
    if let Err(why) = binary_beside_orbit().and_then(|b| ensure_login_item(state, &b)) {
        tracing::info!(reason = %crate::redact::scrub(&why), "no login start for protection");
    }
}

/// Protection the person turned off here on purpose. Only [`turn_off`] writes it; a signal never
/// does, because a logout and a shutdown send the same one.
#[derive(Debug, Serialize, Deserialize)]
struct TurnedOff {
    since: i64,
}
fn turned_off_path(state: &Path) -> PathBuf {
    runtime::directory(state).join("turned-off.json")
}
/// Whether it is turned off, and since when if the file says. A file that can't be read counts.
pub fn turned_off(state: &Path) -> Option<Option<i64>> {
    let path = turned_off_path(state);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => Some(
            config::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<TurnedOff>(&b).ok())
                .map(|t| t.since),
        ),
    }
}
/// `prepare_watchdog` only, once its watchdog has reported.
pub fn clear_turned_off(state: &Path) -> Result<(), String> {
    match std::fs::remove_file(turned_off_path(state)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "Protection runs, but Orbit couldn't clear that it was turned off, so it won't come back after a restart: {e}"
        )),
        _ => Ok(()),
    }
}
/// The start of a sentence that says so.
pub const TURNED_OFF: &str = "Protection is turned off on this computer";
/// "Protection has been turned off on this computer since …" while nothing runs; the running process
/// always wins over the marker.
pub fn turned_off_words(state: &Path) -> Option<String> {
    let since = turned_off(state)?;
    if runtime::load(state).is_some_and(|c| c.live()) {
        return None;
    }
    let when = since.and_then(|t| chrono::DateTime::from_timestamp(t, 0));
    Some(when.map_or_else(
        || TURNED_OFF.to_owned(),
        |t| {
            format!(
                "Protection has been turned off on this computer since {}",
                t.format("%-d %b %Y, %H:%M UTC")
            )
        },
    ))
}

/// How often a stop request is looked at, four times a second. A poll of the watchdog ends within its
/// own time limit; a minute covers it.
#[cfg(unix)]
const STOP_POLLS: u32 = 240;
/// Turns protection off and keeps it off, after `confirm` was given the wallets that lose it.
#[cfg(unix)]
pub(crate) fn turn_off(
    state: &Path,
    confirm: impl FnOnce(&[String]) -> bool,
    polls: u32,
) -> Result<String, String> {
    let cfg = config::parse(&config::read(&config_path(state))?)?;
    let service = || {
        crate::watchdog_restart::supervisor(state)
            .or_else(|| {
                let c = runtime::load(state)?;
                crate::watchdog_restart::supervisor_of(state, c.pid, &c.process_start)
            })
            .or_else(|| cfg.supervisor.clone().filter(|s| !s.trim().is_empty()))
    };
    let refuse_service = || match service() {
        Some(s) => Err(format!(
            "A service manages the watchdog ({}), so protection can't be turned off separately here. Nothing was changed.",
            crate::watchdog_restart::unit_of(&s).unwrap_or(s)
        )),
        None => Ok(()),
    };
    refuse_service()?;
    let wallets: Vec<String> = cfg
        .machines
        .iter()
        .map(|(name, m)| format!("{name} on {}", crate::kit_chain::display_name(&m.chain)))
        .collect();
    if !confirm(&wallets) {
        return Err("Nothing was changed.".into());
    }
    let _startup = runtime::StartupLock::acquire(state).map_err(
        |_| "Protection is being started or changed right now. Nothing was changed; try again.",
    )?;
    refuse_service()?;
    let before = turned_off(state).is_some();
    let mark = serde_json::to_vec(&TurnedOff {
        since: chrono::Utc::now().timestamp(),
    })
    .map_err(|e| e.to_string())?;
    config::save(&turned_off_path(state), &mark)?;
    // A free runtime lock means no watchdog runs, whatever its last record says.
    if runtime::RuntimeLock::claim_for_start(state).is_err() {
        let stopped = crate::watchdog_restart::stop_running(state, polls).and_then(|_| {
            runtime::RuntimeLock::claim_for_start(state)
                .map(drop)
                .map_err(|_| "Protection is still running. Nothing was turned off.".into())
        });
        if let Err(why) = stopped {
            if !before {
                std::fs::remove_file(turned_off_path(state)).map_err(|e| e.to_string())?;
            }
            return Err(why);
        }
    }
    // After the mark, which alone already keeps a restart from starting it.
    if let Err(why) = crate::watchdog_restart::progress::turned_off(state) {
        tracing::warn!(reason = %why, "the end of a restart was not noted");
    }
    Ok("Protection is off on this computer and stays off, also after a restart. To turn it on again, ask your agent to turn protection on.".into())
}
/// A person at a terminal types the words. There is no flag that skips this.
#[cfg(unix)]
fn ask_at_terminal(wallets: &[String]) -> bool {
    use std::io::{BufRead, Write};
    println!(
        "This turns protection off on this computer. Nothing will watch these wallets for losses or pause them in an emergency:"
    );
    for wallet in wallets {
        println!("  {wallet}");
    }
    print!("It stays off until you turn it on again. Type \"turn off\" to confirm: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && line.trim() == "turn off"
}
#[cfg(unix)]
fn turn_off_at(state: &Path, terminal: bool) -> Result<String, String> {
    if !terminal {
        return Err("This has to be typed by a person at a terminal. Nothing was changed.".into());
    }
    turn_off(state, ask_at_terminal, STOP_POLLS)
}

/// The login item's files for this install.
#[derive(Debug, PartialEq, Eq)]
struct LoginItem {
    file: PathBuf,
    /// The link that switches the unit on.
    link: PathBuf,
}
fn login_item(state: &Path) -> Option<LoginItem> {
    // sd_booted(3): systemd runs this computer.
    if !cfg!(target_os = "linux") || !Path::new("/run/systemd/system").is_dir() {
        return None;
    }
    let dir = dirs::config_dir()?.join("systemd/user");
    let unit = unit_name(state);
    Some(LoginItem {
        link: dir.join("default.target.wants").join(&unit),
        file: dir.join(unit),
    })
}
fn is_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}
impl LoginItem {
    fn on(&self) -> bool {
        self.file.is_file() && is_there(&self.link)
    }
    fn remove(&self) -> Result<(), String> {
        for path in [&self.link, &self.file] {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("Could not remove the login start: {e}"));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Homebrew's `opt` path for a binary in its version folder, which an upgrade deletes.
fn lasting_path(binary: &Path) -> PathBuf {
    let parts: Vec<_> = binary.components().collect();
    let Some(at) = parts.iter().position(|c| c.as_os_str() == "Cellar") else {
        return binary.to_path_buf();
    };
    let (Some(formula), Some(rest)) = (parts.get(at + 1), parts.get(at + 3..)) else {
        return binary.to_path_buf();
    };
    let opt = parts[..at]
        .iter()
        .collect::<PathBuf>()
        .join("opt")
        .join(formula)
        .join(rest.iter().collect::<PathBuf>());
    if opt.canonicalize().ok() == binary.canonicalize().ok() && opt.is_file() {
        opt
    } else {
        binary.to_path_buf()
    }
}

fn plain_text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|p| path.is_absolute() && !p.chars().any(char::is_control))
        .ok_or_else(|| "A path here can't be written safely into a login item.".into())
}
fn systemd_unit(binary: &Path, config: &Path) -> Result<String, String> {
    let quoted = |path: &Path| {
        let p = plain_text(path)?;
        // In a command line `%` starts a specifier and `$` a variable; quotes and backslashes escape.
        let p = p.replace('\\', "\\\\").replace('"', "\\\"");
        Ok::<_, String>(format!("\"{}\"", p.replace('%', "%%").replace('$', "$$")))
    };
    if plain_text(binary)?.contains('$') {
        return Err("Orbit's own path has a character a login item can't use.".into());
    }
    // `exec`: the login doesn't wait for the retries. `process`: the watchdog outlives its starter.
    Ok(format!(
        "[Unit]\nDescription=Orbit protection: start it again after login\nConditionPathExists={}\n\n\
         [Service]\nType=exec\nExecStart={} --start-saved --config {}\nKillMode=process\nRestart=no\n\n\
         [Install]\nWantedBy=default.target\n",
        plain_text(binary)?.replace('%', "%%"),
        quoted(binary)?,
        quoted(config)?
    ))
}
/// Replaces `path` in one step, readable by this user only. A link there is somebody's own setup and
/// is left alone.
fn write_item(path: &Path, content: &str) -> Result<(), String> {
    use std::io::Write;
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err("Something else is in the login item's place; Orbit left it alone.".into());
    }
    let dir = path.parent().ok_or("Invalid login item path")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create the login folder: {e}"))?;
    let failed = |e: std::io::Error| format!("Could not write the login item: {e}");
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    temp.write_all(content.as_bytes()).map_err(failed)?;
    temp.as_file().sync_all().map_err(failed)?;
    temp.persist(path).map_err(|e| failed(e.error))?;
    Ok(())
}

fn switched_off(state: &Path) -> PathBuf {
    runtime::directory(state).join("no-login-start")
}
fn written(state: &Path) -> PathBuf {
    runtime::directory(state).join("login-start-written")
}
/// Why this install gets no login item, if it doesn't.
fn no_login_item(state: &Path, cfg: &WatchdogConfig) -> Option<&'static str> {
    let temporary = [std::env::temp_dir(), "/tmp".into()]
        .iter()
        .any(|t| real(state).starts_with(real(t)));
    if std::env::var_os("ORBIT_SKIP_SERVICES").is_some_and(|v| v == "1") {
        Some("this Orbit is set up to install no services")
    } else if is_there(&switched_off(state)) {
        Some("it was switched off with --remove-login-start")
    } else if temporary {
        Some("Orbit's files are in a temporary folder")
    } else if needs_environment(cfg) {
        Some("the guardian key needs settings only the app that runs Orbit has")
    } else if crate::watchdog_restart::supervisor(state).is_some() {
        Some("a service manages the watchdog")
    } else {
        None
    }
}

fn ensure_login_item(state: &Path, binary: &Path) -> Result<(), String> {
    let cfg = config::parse(&config::read(&config_path(state))?)?;
    let item = login_item(state).ok_or("this computer has no login service Orbit can use")?;
    if let Some(why) = no_login_item(state, &cfg) {
        item.remove()?;
        return Err(why.into());
    }
    let (binary, config) = (lasting_path(binary), config_path(&real(state)));
    place(&item, &systemd_unit(&binary, &config)?, &written(state))
}
/// `once` notes that Orbit wrote the item: gone or switched off since then is the person's choice.
fn place(item: &LoginItem, content: &str, once: &Path) -> Result<(), String> {
    if is_there(once) && !(is_there(&item.file) && is_there(&item.link)) {
        return Err("the login start was removed or switched off; Orbit left it off".into());
    }
    if std::fs::read_to_string(&item.file).ok().as_deref() != Some(content) {
        write_item(&item.file, content)?;
    }
    if !is_there(&item.link) {
        let dir = item.link.parent().ok_or("Invalid login item path")?;
        let name = item.file.file_name().ok_or("Invalid login item path")?;
        #[cfg(unix)]
        std::fs::create_dir_all(dir)
            .and_then(|_| std::os::unix::fs::symlink(Path::new("..").join(name), &item.link))
            .map_err(|e| format!("Could not switch the login start on: {e}"))?;
        #[cfg(not(unix))]
        let _ = (dir, name);
    }
    config::save(once, b"")
}

/// What happens to protection when this computer restarts, for the answers that say so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AfterRestart {
    /// `by_itself`, `at_login`, `when_orbit_opens`, `service`, `manual` or `stays_off`.
    pub starts: &'static str,
    pub note: String,
    /// The one command that changes it, for the person to run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<&'static str>,
    /// How the agent handles this, never shown to the person as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub for_agent: Option<&'static str>,
}
/// Orbit never switches linger on; the person decides.
const LINGER_FOR_AGENT: &str = "Give the user this command only if they want protection to start without a login: loginctl enable-linger. They run it once, on this computer, as the user Orbit runs under. Don't run it for them without asking.";
impl AfterRestart {
    pub fn by_itself(&self) -> bool {
        self.starts == "by_itself"
    }
}
pub fn after_restart(state: &Path) -> AfterRestart {
    if turned_off(state).is_some() {
        // Both at once is left behind by a turn-off that was interrupted.
        let running = runtime::load(state).is_some_and(|c| c.live());
        return AfterRestart {
            starts: "stays_off",
            note: if running {
                "Protection is running now, but it won't start again by itself after a restart. To change that, ask your agent to turn protection on.".into()
            } else {
                format!(
                    "{TURNED_OFF}, so it doesn't start again by itself after a restart. Your agent can turn it on again."
                )
            },
            command: None,
            for_agent: Some(
                "When the user wants protection on again, call prepare_watchdog for each Safe.",
            ),
        };
    }
    let service = crate::watchdog_restart::supervisor(state)
        .filter(|s| Some(s) != crate::watchdog_restart::own_supervisor().as_ref());
    let mut answer = answer_for(
        service.is_some(),
        login_item(state).is_some_and(|i| i.on()),
        lingers(),
        ran_here(state),
    );
    let unsure = matches!(answer.starts, "by_itself" | "at_login") && session_only_settings();
    if unsure {
        answer.starts = "at_login";
        answer.note = "After this computer restarts, protection may not start again by itself, because this Orbit uses proxy, certificate or folder settings that a start at login doesn't have. If it doesn't, it starts when your agent next opens Orbit.".into();
    }
    if answer.starts == "at_login" && !lingers() {
        answer
            .note
            .push_str(at_logout(in_own_unit(state), in_login_session(), unsure));
    }
    if answer.command.is_some() {
        answer.note.push_str(LINGER_OFFER);
    }
    answer
}
/// Without linger, protection that started at login ends with the last login session, unless Orbit
/// has moved it to its own ([`take_over`]).
fn at_logout(in_own_unit: bool, in_login_session: bool, unsure: bool) -> &'static str {
    match (in_own_unit, in_login_session, unsure) {
        (true, _, _) => " Right now it stops when you log out of this computer.",
        (false, false, _) => " It stops when you log out of this computer.",
        (false, true, false) => {
            " If you log out again before your agent has opened Orbit, it stops."
        }
        (false, true, true) => {
            " If it started at login and you log out before your agent has opened Orbit, it stops."
        }
    }
}
fn answer_for(service: bool, item: bool, lingers: bool, known_here: bool) -> AfterRestart {
    let (starts, note, command) = if service {
        (
            "service",
            "A service manages protection here and decides when it starts again.".to_string(),
            None,
        )
    } else if item && lingers {
        (
            "by_itself",
            "Protection starts again by itself after this computer restarts.".into(),
            None,
        )
    } else if item {
        (
            "at_login",
            "After this computer restarts, protection starts again once you log in. Until then, nothing watches your wallet.".into(),
            Some(LINGER_COMMAND),
        )
    } else if known_here {
        (
            "when_orbit_opens",
            "After this computer restarts, protection starts again when your agent next opens Orbit. Until then, nothing watches your wallet."
                .into(),
            None,
        )
    } else {
        (
            "manual",
            "Protection doesn't start again by itself after this computer restarts. After a restart, ask your agent to turn it back on."
                .into(),
            None,
        )
    };
    AfterRestart {
        starts,
        note,
        command,
        for_agent: match starts {
            "at_login" => Some(LINGER_FOR_AGENT),
            "manual" => Some("After a restart, call prepare_watchdog for each Safe."),
            _ => None,
        },
    }
}

/// The running watchdog lives in this install's login unit, which ends with the last login session.
fn in_own_unit(state: &Path) -> bool {
    runtime::load(state)
        .filter(|c| c.live())
        .and_then(|c| std::fs::read_to_string(format!("/proc/{}/cgroup", c.pid)).ok())
        .is_some_and(|text| text.contains(&format!("/{}", unit_name(state))))
}
/// This process runs in a login session, not under systemd's user manager, which ends at logout.
fn in_login_session() -> bool {
    std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|text| is_login_session(&text))
}
fn is_login_session(cgroup: &str) -> bool {
    cgroup.lines().any(|line| {
        !line.contains("/user@")
            && line
                .split('/')
                .any(|part| part.starts_with("session-") && part.ends_with(".scope"))
    })
}
/// systemd keeps this user's services running without a login.
#[cfg(target_os = "linux")]
fn lingers() -> bool {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let mut buffer = [0 as libc::c_char; 4096];
    // SAFETY: every pointer is to a live local; on success `pw_name` points into `buffer`.
    let name = unsafe {
        let rc = libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        );
        if rc != 0 || found.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(entry.pw_name)
            .to_string_lossy()
            .into_owned()
    };
    Path::new("/var/lib/systemd/linger").join(name).exists()
}
#[cfg(not(target_os = "linux"))]
fn lingers() -> bool {
    false
}

/// `orbit-watchdog`'s own commands about starting; `None` when `argv` asks for something else.
#[cfg(unix)]
pub fn command(argv: &[String]) -> Option<i32> {
    let asked = argv.get(1)?.as_str();
    if ![
        "--start-saved",
        "--take-over",
        "--turn-off",
        "--remove-login-start",
        "--restore-login-start",
    ]
    .contains(&asked)
    {
        return None;
    }
    let state = argv
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| argv.get(i + 1))
        .and_then(|p| {
            // The one place Orbit saves it: <state>/watchdog-runtime/watchdog.toml.
            let state = Path::new(p).parent()?.parent()?.to_path_buf();
            (config_path(&state) == Path::new(p)).then_some(state)
        });
    let Some(state) = state else {
        eprintln!(
            "usage: orbit-watchdog {asked} --config <Orbit's folder>/watchdog-runtime/watchdog.toml"
        );
        return Some(2);
    };
    let done = match asked {
        "--start-saved" => run_start_saved(&state),
        // Orbit's own, not for a person: see `move_to_this_session`.
        "--take-over" => binary_beside_orbit().and_then(|binary| {
            take_over_until_it_runs(
                &state,
                &binary,
                STOP_POLLS,
                &[15, 60, 60],
                || ends_at_logout_needlessly(&state),
                || run_login_unit(&state),
            )
        }),
        "--turn-off" => {
            use std::io::IsTerminal;
            let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            turn_off_at(&state, terminal)
        }
        "--remove-login-start" => config::save(&switched_off(&state), b"")
            .and_then(|_| login_item(&state).map_or(Ok(()), |i| i.remove()))
            .map(|_| {
                "Protection no longer starts when you log in. It still starts when Orbit opens."
                    .into()
            }),
        _ => [switched_off(&state), written(&state)]
            .iter()
            .try_for_each(|f| match std::fs::remove_file(f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            })
            .and_then(|_| binary_beside_orbit())
            .and_then(|b| ensure_login_item(&state, &b))
            .map(|_| after_restart(&state).note),
    };
    Some(match done {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(why) => {
            eprintln!("{}", crate::redact::scrub(&why));
            1
        }
    })
}
/// The login item's run: about an hour of tries, for a network or key store that comes up late.
#[cfg(unix)]
fn run_start_saved(state: &Path) -> Result<String, String> {
    let binary = binary_beside_orbit()?;
    let waits: Vec<u64> = [15, 30, 60, 120].into_iter().chain([300; 11]).collect();
    match start_with_retries(state, &binary, &waits) {
        Started::Yes => Ok("Protection is running.".into()),
        Started::AlreadyRunning => Ok("Protection was already running.".into()),
        Started::Later(why) | Started::No(why) => Err(why),
    }
}

#[cfg(all(test, unix))]
#[path = "watchdog_autostart_tests.rs"]
mod tests;
