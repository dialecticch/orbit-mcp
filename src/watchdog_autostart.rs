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
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let output = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(log_path(state))
        .map_err(|e| e.to_string())?;
    output
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    // Only what the guardian's signer and the runtime need.
    let guardian = crate::watchdog_config::parse(config)?.guardian;
    let env = runtime::watchdog_env(&guardian, std::env::vars_os());
    drop(lock);
    // In its own session, so an AI app reconnect doesn't stop it. Reaped by this process or, after it, the system.
    let mut command = std::process::Command::new(binary);
    command.arg("--config").arg(path);
    runtime::spawn_in_own_session(command, env, output)
        .map_err(|e| format!("Watchdog startup failed: {e}"))
}
