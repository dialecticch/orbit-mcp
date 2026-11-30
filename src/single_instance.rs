//! One acting Orbit per state directory.
//!
//! Two processes acting against one state directory would both run pollers
//! (each portfolio poller can sign CCTP claims), append to the same audit log
//! and write the same heartbeat, so a claim could be signed twice. The lock
//! enforces the ACTING role (pollers, claim signing, owner endpoint): a second
//! process is refused it and told why, and keeps running read-only (a CLI
//! invocation beside a live server, `health_check`, a support bundle).
//!
//! The lock is a file rather than the owner port: it is acquired before any
//! daemon starts and cannot be ignored by continuing.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// What a process is allowed to do with this state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// Holds the lock: may run pollers, sign claims, serve the owner endpoint.
    Acting { lock_path: PathBuf },
    /// Another process is acting. Reads are fine; nothing that acts is.
    Observing { holder_pid: u32, reason: String },
}

impl Role {
    pub fn is_acting(&self) -> bool {
        matches!(self, Role::Acting { .. })
    }

    /// The line a second instance prints at boot. It names what is disabled and
    /// what to do about it.
    ///
    /// Pollers start only after `record_role(Acting)` and stop on Observing;
    /// writes still inline-fetch via `ensure_feeds_fresh`.
    pub fn boot_note(&self) -> Option<String> {
        match self {
            Role::Acting { .. } => None,
            Role::Observing { holder_pid, reason } => Some(format!(
                "SECOND INSTANCE — running in OBSERVE-ONLY mode. Another Orbit (pid \
                 {holder_pid}) already holds this state directory{reason}. Disabled here: the \
                 portfolio poller, standing feed pollers, CCTP claim signing, and the owner \
                 endpoint. Reads, simulations and CLI tool calls still work; a write \
                 inline-fetches the feed. This process re-checks on every `health_check` and \
                 promotes itself if the holder exits, so no restart is needed."
            )),
        }
    }
}

fn lock_path(state_dir: &Path) -> PathBuf {
    state_dir.join("kit.lock")
}

/// The owner endpoint's own exclusivity, separate from who may act.
///
/// `owner-serve` must be the only owner endpoint for this state directory
/// (two would fight over the port and serve two approval rails over one set of
/// pending approvals), but it performs no chain action, so it does not hold
/// the acting lock.
fn endpoint_lock_path(state_dir: &Path) -> PathBuf {
    state_dir.join("owner-endpoint.lock")
}

/// Take the owner-endpoint lock, or name who holds it.
///
/// `Role::Acting` here means "this process may serve the page", not that it
/// may act on chains.
pub fn acquire_endpoint(state_dir: &Path, kind: Option<HolderKind>) -> Role {
    acquire_at(&endpoint_lock_path(state_dir), state_dir, kind)
}

/// Who holds the owner endpoint, when someone else does and is alive.
pub fn endpoint_holder_kind(state_dir: &Path) -> Option<HolderKind> {
    let rec = read_lock(&endpoint_lock_path(state_dir))?;
    if rec.pid == std::process::id() || !holder_is_live(&rec) {
        return None;
    }
    rec.kind.as_deref().and_then(HolderKind::parse)
}

/// The one-line refusal a second owner endpoint prints.
pub fn endpoint_refusal_line(kind: Option<HolderKind>, holder_pid: u32) -> String {
    match kind {
        Some(HolderKind::McpHost) => {
            "Your agent's session is already serving the owner page. Ask your assistant to reopen it, or go on in chat.".into()
        }
        Some(HolderKind::OwnerServe) => {
            "Another `orbit-mcp owner-serve` is already serving the owner page. Ask your assistant to reopen it, or go on in chat.".into()
        }
        _ => format!(
            "Another Orbit process (pid {holder_pid}) is already serving the owner page. Ask your assistant to reopen it, or go on in chat."
        ),
    }
}

/// A process INSTANCE, recorded so a later reader can ask whether it is still
/// running: pid plus a start token, because a pid alone is reused.
///
/// Public so the quick-setup run marker (`onboard::progress`) and
/// [`LockRecord`] share one liveness implementation. `EPERM` from
/// `kill(pid, 0)` means the process exists under another uid and reads as
/// alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStamp {
    pub pid: u32,
    /// `None` for a legacy record, or on a host that cannot answer. Absence of
    /// evidence is never treated as evidence of death.
    pub start: Option<String>,
}

impl ProcessStamp {
    pub fn for_this_process() -> Self {
        let pid = std::process::id();
        Self {
            pid,
            start: process_start_token(pid),
        }
    }

    /// Completion claims require both current liveness and a matching start
    /// token. Unsupported identity reads cannot prove a healthy runtime.
    pub fn is_verified_live(&self) -> bool {
        self.pid > 0
            && self.pid <= i32::MAX as u32
            && pid_alive(self.pid)
            && matches!((&self.start,process_start_token(self.pid)),(Some(recorded),Some(actual)) if *recorded == actual)
    }

    /// Is the process this stamp names still the process that made it?
    ///
    /// Both must hold: a process with that pid exists, and its start token
    /// matches.
    pub fn is_live(&self) -> bool {
        if self.pid == 0 || self.pid > i32::MAX as u32 || !pid_alive(self.pid) {
            return false;
        }
        match (&self.start, process_start_token(self.pid)) {
            (Some(recorded), Some(actual)) => *recorded == actual,
            // A legacy record carries no token, and some hosts cannot produce
            // one. Absence of evidence is not evidence of death: fall back to
            // the pid-only answer.
            _ => true,
        }
    }
}

/// What the lock file records about its holder.
///
/// A bare pid is not enough to decide whether a lock is live: pids are reused,
/// and the start token tells a recycled pid (a different process instance)
/// from the holder.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LockRecord {
    pid: u32,
    /// Identifies the holder's process INSTANCE, not just its pid. `None` for
    /// a legacy bare-pid lock, or on a host that cannot answer.
    start: Option<String>,
    /// Which build took the lock. Diagnostic only.
    version: Option<String>,
    /// What kind of process holds the lock (`owner-serve`, `mcp`, `cli`), so a
    /// refusal can say "the owner page" instead of a pid.
    kind: Option<String>,
}

/// The kinds of process that take the acting role, as the lock records them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderKind {
    OwnerServe,
    McpHost,
    Cli,
}

impl HolderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HolderKind::OwnerServe => "owner-serve",
            HolderKind::McpHost => "mcp",
            HolderKind::Cli => "cli",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "owner-serve" => Some(HolderKind::OwnerServe),
            "mcp" => Some(HolderKind::McpHost),
            "cli" => Some(HolderKind::Cli),
            _ => None,
        }
    }
}

impl LockRecord {
    fn for_this_process(kind: Option<HolderKind>) -> Self {
        let s = ProcessStamp::for_this_process();
        Self {
            pid: s.pid,
            start: s.start,
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            kind: kind.map(|k| k.as_str().to_string()),
        }
    }

    fn encode(&self) -> String {
        let mut v = serde_json::Map::new();
        v.insert("pid".into(), serde_json::json!(self.pid));
        if let Some(s) = &self.start {
            v.insert("start".into(), serde_json::json!(s));
        }
        if let Some(s) = &self.version {
            v.insert("version".into(), serde_json::json!(s));
        }
        if let Some(s) = &self.kind {
            v.insert("kind".into(), serde_json::json!(s));
        }
        serde_json::Value::Object(v).to_string()
    }

    /// Parses both the current JSON form and the legacy bare-pid form. An
    /// older binary's lock must stay honourable across an upgrade, or a second
    /// Orbit could seize the lock from a live holder.
    fn decode(buf: &str) -> Option<Self> {
        let t = buf.trim();
        if t.is_empty() {
            return None;
        }
        if t.starts_with('{') {
            let v: serde_json::Value = serde_json::from_str(t).ok()?;
            return Some(Self {
                pid: u32::try_from(v.get("pid")?.as_u64()?).ok()?,
                start: v.get("start").and_then(|s| s.as_str()).map(str::to_string),
                version: v
                    .get("version")
                    .and_then(|s| s.as_str())
                    .map(str::to_string),
                kind: v.get("kind").and_then(|s| s.as_str()).map(str::to_string),
            });
        }
        Some(Self {
            pid: t.parse().ok()?,
            start: None,
            version: None,
            kind: None,
        })
    }
}

/// A token identifying a process INSTANCE, stable for that process's life and
/// different for a later process that reuses the pid.
///
/// `None` means "this host cannot answer", which is treated as no evidence
/// either way — never as proof the holder is gone.
#[cfg(target_os = "linux")]
fn process_start_token(pid: u32) -> Option<String> {
    // /proc/<pid>/stat field 22 is starttime, in clock ticks since boot. The
    // comm field (2) is parenthesised and may itself contain spaces and
    // parentheses, so split at the LAST ')' — everything after it starts at
    // field 3.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(19).map(str::to_string)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_start_token(pid: u32) -> Option<String> {
    // No /proc. `ps -o lstart=` is portable across the BSD-derived hosts we
    // ship to and needs no libc struct binding. One-second resolution, which
    // is enough: a recycled pid would have to be reused within the same second
    // that the previous holder died.
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(not(unix))]
fn process_start_token(_pid: u32) -> Option<String> {
    None
}

/// Is the process this lock names still the process that took it?
///
/// Delegates to [`ProcessStamp::is_live`] so there is one liveness
/// implementation.
fn holder_is_live(rec: &LockRecord) -> bool {
    ProcessStamp {
        pid: rec.pid,
        start: rec.start.clone(),
    }
    .is_live()
}

/// Is `pid` a live process?
///
/// `kill(pid, 0)` is the portable liveness probe on unix: it delivers
/// nothing. A stale lock (crash, reboot) must not disable the next process
/// forever.
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 delivers nothing; it only probes existence and
    // permission. No memory is touched.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        // A zombie (exited, not yet reaped by its parent) still answers
        // `kill(pid, 0)` but runs nothing, so it holds nothing.
        return !pid_is_zombie(pid);
    }
    // `kill` failing does not mean the process is gone:
    //   ESRCH: no such process; the lock is stale.
    //   EPERM: it exists under a different uid.
    // Anything other than ESRCH is treated as alive, so a live Orbit owned by
    // another user is never displaced.
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Has `pid` exited and is only waiting to be reaped (state `Z`)?
/// `false` when the state can't be read: never evidence of death.
#[cfg(target_os = "linux")]
fn pid_is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            let after = &stat[stat.rfind(')')? + 1..];
            after.split_whitespace().next().map(|state| state == "Z")
        })
        .unwrap_or(false)
}

/// The same on the BSD-derived hosts, from `ps -o stat=`.
#[cfg(all(unix, not(target_os = "linux")))]
fn pid_is_zombie(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim_start()
                .starts_with('Z')
        })
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    // Without a liveness probe, assume the holder is gone rather than
    // permanently disabling every future process on a stale file.
    false
}

/// Try to become the acting instance for `state_dir`.
///
/// Never fails the caller: a process that cannot acquire the lock gets
/// [`Role::Observing`] and keeps running, minus everything that acts.
pub fn acquire(state_dir: &Path) -> Role {
    acquire_as(state_dir, None)
}

/// [`acquire`], recording what kind of process this is in the lock so a later
/// refusal can name it.
pub fn acquire_as(state_dir: &Path, kind: Option<HolderKind>) -> Role {
    acquire_at(&lock_path(state_dir), state_dir, kind)
}

/// The one acquisition implementation, so the acting lock and the endpoint
/// lock cannot drift in how they read liveness or handle a stale record.
fn acquire_at(path: &Path, state_dir: &Path, kind: Option<HolderKind>) -> Role {
    let path = path.to_path_buf();
    std::fs::create_dir_all(state_dir).ok();

    let _guard = match mutation_guard(state_dir) {
        Ok(guard) => guard,
        Err(e) => {
            return Role::Observing {
                holder_pid: read_live_holder(&path).unwrap_or(0),
                reason: format!(" (lock acquisition could not be serialized: {e})"),
            };
        }
    };

    if let Some(holder) = read_live_holder(&path) {
        return Role::Observing {
            holder_pid: holder,
            reason: String::new(),
        };
    }

    // Either no lock, or a stale one. Take it.
    match write_lock(&path, kind) {
        Ok(()) => Role::Acting { lock_path: path },
        Err(e) => {
            // Cannot write the lock — do NOT assume the acting role. An
            // unwritable state directory is exactly when two processes are most
            // likely to be fighting over it.
            Role::Observing {
                holder_pid: 0,
                reason: format!(" (and this process could not write its own lock: {e})"),
            }
        }
    }
}

/// Re-run the role decision for a process that already holds one.
///
/// Returns `Some(Role::Acting)` when an observing process may now promote
/// (the recorded holder is gone and this process took the lock), `None`
/// otherwise.
///
/// Only for a long-lived process: a one-shot `orbit-mcp <tool>` invocation
/// must never reach this, since it would take the lock for one command and
/// demote the real server.
pub fn reevaluate(state_dir: &Path, current: &Role) -> Option<Role> {
    if current.is_acting() {
        return None;
    }
    let role = acquire(state_dir);
    role.is_acting().then_some(role)
}

/// Serialize the liveness check and record mutation across processes.
/// This guard inode is never unlinked: replacing it would let waiters lock
/// different files. The kernel releases flock when the descriptor/process
/// exits, including SIGKILL. The PID/start record still honors older Kits.
#[cfg(unix)]
fn mutation_guard(state_dir: &Path) -> std::io::Result<std::fs::File> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(state_dir.join(".kit.lock.guard"))?;
    // SAFETY: the descriptor is owned by `file` and remains open through
    // the critical section. No memory is accessed by flock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}

#[cfg(not(unix))]
fn mutation_guard(_state_dir: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process locking requires a supported Unix host",
    ))
}

/// Write this process's record, readable and writable by its owner only.
///
/// `0600` matches the rest of `~/.orbit`. The lock carries no secret, but a
/// world-writable lock is a way to demote someone else's Orbit.
/// What kind of process holds the lock right now, when the lock says and the
/// holder is alive. `None` for a legacy lock, a dead holder, or no lock.
pub fn holder_kind(state_dir: &Path) -> Option<HolderKind> {
    let rec = read_lock(&lock_path(state_dir))?;
    if rec.pid == std::process::id() || !holder_is_live(&rec) {
        return None;
    }
    rec.kind.as_deref().and_then(HolderKind::parse)
}

/// The live process holding the acting role, when it is not this process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderInfo {
    pub pid: u32,
    pub kind: Option<HolderKind>,
    pub version: Option<String>,
}

/// Who acts for this state directory, read from the lock it wrote. `None` for
/// no lock, our own lock, or a holder that is gone.
pub fn acting_holder(state_dir: &Path) -> Option<HolderInfo> {
    let rec = read_lock(&lock_path(state_dir))?;
    if rec.pid == std::process::id() || !holder_is_live(&rec) {
        return None;
    }
    Some(HolderInfo {
        pid: rec.pid,
        kind: rec.kind.as_deref().and_then(HolderKind::parse),
        version: rec.version,
    })
}

/// The acting Orbit runs a different release from this one (after an upgrade,
/// an app opened before it keeps the older Orbit acting until the app
/// closes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionGap {
    /// The acting Orbit is older: the update is not in use yet.
    HolderOlder,
    /// This Orbit is the older one: its app was opened before the update.
    HolderNewer,
}

impl VersionGap {
    /// How the acting holder's version compares with this build's. `None`
    /// when they match, or when the lock names no version this build reads
    /// (a lock from before versions were recorded says nothing either way).
    pub fn of(holder_version: Option<&str>) -> Option<Self> {
        use crate::update_policy::ReleaseVersion;
        Self::between(
            ReleaseVersion::parse(holder_version?)?,
            ReleaseVersion::running(),
        )
    }

    fn between(
        holder: crate::update_policy::ReleaseVersion,
        this: crate::update_policy::ReleaseVersion,
    ) -> Option<Self> {
        match holder.cmp(&this) {
            std::cmp::Ordering::Less => Some(Self::HolderOlder),
            std::cmp::Ordering::Greater => Some(Self::HolderNewer),
            std::cmp::Ordering::Equal => None,
        }
    }

    /// What it means, in `health_check`'s `consequence` words.
    pub fn consequence(self, holder_version: &str) -> String {
        let this = env!("CARGO_PKG_VERSION");
        match self {
            Self::HolderOlder => format!(
                "an older Orbit ({holder_version}) from before the update is still running and \
                 acts for this Orbit, so the update is not in use yet. This one ({this}) only \
                 reads and simulates."
            ),
            Self::HolderNewer => format!(
                "this Orbit ({this}) is older than the one that acts ({holder_version}): its app \
                 was opened before the update, so it reads and simulates with the older version."
            ),
        }
    }

    /// What fixes it. The agent never stops another process itself: closing or
    /// restarting an app is the owner's step, and the newer Orbit takes over
    /// once the older one is gone.
    pub fn remedy(self) -> &'static str {
        match self {
            Self::HolderOlder => {
                "ask the owner to close or restart the app that still runs the older Orbit (an \
                 app or session opened before the update). This one then takes over by itself \
                 within the minute; nothing else is needed. Do not stop the process yourself."
            }
            Self::HolderNewer => {
                "ask the owner to restart this app so it loads the new version. Nothing else is \
                 needed, and the Orbit that acts keeps working meanwhile. Do not stop any Orbit \
                 process yourself."
            }
        }
    }
}

/// A server's own evidence that its agent app is gone: the parent it had at
/// boot is no longer its parent (it was orphaned and reparented). Only the
/// process itself can read this, so only it acts on it; no sibling ever
/// signals another.
///
/// A boot parent of 1 or less is a server started by init, launchd or a
/// container's pid 1; for it ppid 1 is normal life, so it never retires on
/// this signal. An unreadable parent is "unknown, stay".
///
/// Known uncovered case: a launcher that exits AFTER the boot parent was
/// recorded while the real host still holds stdin would retire a healthy
/// server. No common host does this; the log line names the cause.
pub fn parent_is_gone(boot_parent: i32, current_parent: i32) -> bool {
    boot_parent > 1 && current_parent != boot_parent
}

/// The one-line refusal a second signer prints, by holder kind. Under
/// 120 characters, ends with a period, no pid unless the kind is unknown.
pub fn signer_refusal_line(kind: Option<HolderKind>, holder_pid: u32) -> String {
    match kind {
        Some(HolderKind::OwnerServe) => {
            // Names what to stop: the page is not the holder, the terminal
            // running `owner-serve` is.
            "The owner page is open and holds this Safe. Use it, or stop its `orbit-mcp owner-serve` terminal to act here.".into()
        }
        Some(HolderKind::McpHost) => {
            "Your agent's session holds this Safe. Continue there, or stop it to use the command line.".into()
        }
        Some(HolderKind::Cli) | None => format!(
            "Another Orbit process (pid {holder_pid}) holds this Safe. Stop it, then run this again."
        ),
    }
}

fn write_lock(path: &Path, kind: Option<HolderKind>) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(LockRecord::for_this_process(kind).encode().as_bytes())?;
    f.flush()?;
    // `create` does not change the mode of a file that already exists, and a
    // lock written by an older build is 0644.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// The pid in the lock file, if it names a process instance that is still
/// alive.
fn read_live_holder(path: &Path) -> Option<u32> {
    let rec = read_lock(path)?;
    if rec.pid == std::process::id() {
        // Our own lock from an earlier acquire in the same process.
        return None;
    }
    holder_is_live(&rec).then_some(rec.pid)
}

/// Release the lock, if this process holds it.
///
/// Every acquiring path should call this on the way out. A process that exits
/// without releasing leaves a lock naming a dead pid, and the only thing then
/// standing between that and a permanently demoted Orbit is the liveness check.
pub fn release(role: &Role) {
    if let Role::Acting { lock_path } = role {
        let Some(state_dir) = lock_path.parent() else {
            return;
        };
        let Ok(_guard) = mutation_guard(state_dir) else {
            return;
        };
        // Only remove a lock that still names us — another process may have
        // taken over after we were declared stale.
        if read_lock(lock_path).map(|r| r.pid) == Some(std::process::id()) {
            let _ = std::fs::remove_file(lock_path);
        }
    }
}

fn read_lock(path: &Path) -> Option<LockRecord> {
    let mut buf = String::new();
    std::fs::File::open(path)
        .ok()?
        .read_to_string(&mut buf)
        .ok()?;
    LockRecord::decode(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lock says what kind of process holds it, and every refusal line is
    /// one sentence under 120 characters ending with a period.
    #[test]
    fn the_holder_kind_is_recorded_and_each_refusal_is_one_short_line() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire_as(dir.path(), Some(HolderKind::OwnerServe));
        assert!(first.is_acting());
        // A second process cannot be simulated in-process (the record names
        // our own pid, which reads as "our own lock"), so the record itself
        // is checked for the kind it carries.
        let rec = read_lock(&lock_path(dir.path())).unwrap();
        assert_eq!(rec.kind.as_deref(), Some("owner-serve"));
        assert_eq!(HolderKind::parse("mcp"), Some(HolderKind::McpHost));
        assert_eq!(HolderKind::parse("something-else"), None);
        assert!(
            holder_kind(dir.path()).is_none(),
            "our own lock names no other holder"
        );
        release(&first);
        for (kind, pid) in [
            (Some(HolderKind::OwnerServe), 0),
            (Some(HolderKind::McpHost), 0),
            (Some(HolderKind::Cli), 4242),
            (None, 4242),
        ] {
            let line = signer_refusal_line(kind, pid);
            assert!(line.len() < 120, "{line}");
            assert!(line.ends_with('.'), "{line}");
            assert_eq!(line.lines().count(), 1, "{line}");
            assert!(!line.contains("REFUSED"), "{line}");
            if kind.is_some_and(|k| k != HolderKind::Cli) {
                assert!(!line.contains("4242") && !line.contains("pid"), "{line}");
            } else {
                assert!(line.contains("pid 4242"), "{line}");
            }
        }
        // Legacy bare-pid locks still parse, with no kind.
        assert!(LockRecord::decode("123").unwrap().kind.is_none());
    }

    /// A holder that exited but was never reaped by its parent (a zombie)
    /// still answers `kill(pid, 0)`. It holds nothing: the next process acts.
    #[cfg(unix)]
    #[test]
    fn a_zombie_holder_does_not_keep_the_next_process_observing() {
        let dir = tempfile::tempdir().unwrap();
        // A child that exits at once and is not waited for: a zombie.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !pid_is_zombie(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the child never exited"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!pid_alive(pid), "a zombie is not alive");
        std::fs::write(dir.path().join("kit.lock"), pid.to_string()).unwrap();
        assert!(
            acquire(dir.path()).is_acting(),
            "the dead holder's lock is stale"
        );
        child.wait().unwrap();
        // A running process is never read as a zombie.
        assert!(!pid_is_zombie(std::process::id()));
        assert!(pid_alive(std::process::id()));
    }

    #[test]
    fn the_first_process_acts_and_the_second_observes() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path());
        assert!(first.is_acting(), "the first process must be able to act");
        assert!(
            first.boot_note().is_none(),
            "an acting instance has nothing to disclose"
        );

        // Simulate a DIFFERENT live process holding the lock: pid 1 always
        // exists on unix and is never us.
        std::fs::write(dir.path().join("kit.lock"), "1").unwrap();
        let second = acquire(dir.path());
        assert!(
            !second.is_acting(),
            "a second instance must NOT act — each poller can sign CCTP claims"
        );
        let note = second.boot_note().expect("it must say so at boot");
        for expected in ["OBSERVE-ONLY", "claim signing", "owner endpoint"] {
            assert!(
                note.contains(expected),
                "the boot note must name what is disabled ({expected}): {note}"
            );
        }
    }

    /// A crashed holder must not disable Orbit forever.
    #[test]
    fn a_stale_lock_is_reclaimed() {
        let dir = tempfile::tempdir().unwrap();
        // A pid that cannot be alive.
        std::fs::write(dir.path().join("kit.lock"), "4294967290").unwrap();
        let role = acquire(dir.path());
        assert!(
            role.is_acting(),
            "a lock naming a dead process must be reclaimed, not honoured"
        );
    }

    /// A JSON record with a kind, a start token and a version, naming a pid
    /// with no process behind it, is reclaimed. The test above covers the
    /// legacy bare-pid file.
    #[test]
    fn a_stale_lock_in_the_current_format_is_reclaimed_too() {
        for record in [
            // Full record, dead pid, start token present.
            r#"{"kind":"mcp","pid":4294967290,"start":"Fri Sep 19 09:00:00 2026","version":"0.7.0-rc.31"}"#,
            // Same, from `owner-serve`.
            r#"{"kind":"owner-serve","pid":4294967290,"start":"Fri Sep 19 09:00:00 2026","version":"0.7.0-rc.31"}"#,
            // No start token, as a legacy JSON record would be.
            r#"{"kind":"cli","pid":4294967290}"#,
            // Unparseable: a truncated write must not hold Orbit hostage.
            r#"{"kind":"mcp","pid":"#,
            "",
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("kit.lock"), record).unwrap();
            let role = acquire(dir.path());
            assert!(
                role.is_acting(),
                "a lock naming a process that cannot exist must be reclaimed: {record}"
            );
        }
    }

    #[test]
    fn releasing_lets_the_next_process_act() {
        let dir = tempfile::tempdir().unwrap();
        let role = acquire(dir.path());
        assert!(role.is_acting());
        release(&role);
        assert!(
            !dir.path().join("kit.lock").exists(),
            "release must remove the lock it holds"
        );
        assert!(acquire(dir.path()).is_acting());
    }

    /// Garbage in the lock file must not be read as a live holder — that would
    /// wedge every future process.
    #[test]
    fn an_unreadable_lock_is_not_a_holder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("kit.lock"), "not-a-pid").unwrap();
        assert!(acquire(dir.path()).is_acting());
    }

    /// Instrument check for the tests below: a host that cannot produce a
    /// start token degrades `holder_is_live` to the pid-only answer, which
    /// would make every recycled-pid assertion vacuous. Proves the token
    /// exists, is stable for one process, and differs between two.
    #[test]
    fn the_start_token_distinguishes_process_instances() {
        let me = std::process::id();
        let mine = process_start_token(me).expect(
            "this host produced no process start token, so the recycled-pid guard silently \
             degrades to a bare pid check and the tests below would prove nothing",
        );
        assert_eq!(
            Some(&mine),
            process_start_token(me).as_ref(),
            "the token must be stable for the life of one process, or a live holder would \
             read as recycled and be evicted"
        );
        let init = process_start_token(1).expect("pid 1 must be readable");
        assert_ne!(
            mine, init,
            "this process and pid 1 produced the SAME token — it does not identify a process \
             instance, so it cannot tell a recycled pid from a live holder"
        );
    }

    /// A pid alone cannot say whether a lock is live: once the OS hands a dead
    /// holder's pid to something else, a pid-only check reads the lock as live
    /// forever.
    #[test]
    fn a_recycled_pid_does_not_impersonate_a_live_holder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kit.lock");

        // What a dead holder's lock looks like after its pid is reused: pid 1
        // is alive and is not us, but it is not the process that wrote this.
        std::fs::write(
            &path,
            LockRecord {
                pid: 1,
                start: Some("not-the-token-of-pid-1".to_string()),
                version: None,
                kind: None,
            }
            .encode(),
        )
        .unwrap();
        assert!(
            acquire(dir.path()).is_acting(),
            "a lock whose recorded process instance is gone must be reclaimed — the pid being \
             alive is not the question"
        );

        // Non-vacuity: the same live pid, with the token it really has, is a
        // real holder and must still be honoured.
        std::fs::write(
            &path,
            LockRecord {
                pid: 1,
                start: process_start_token(1),
                version: None,
                kind: None,
            }
            .encode(),
        )
        .unwrap();
        assert!(
            !acquire(dir.path()).is_acting(),
            "a lock naming a LIVE process instance must be honoured — seizing it is the \
             duplicate-signing condition this module exists to prevent"
        );
    }

    /// Upgrade safety: a lock written by an older build carries a bare pid and
    /// no token. It must not be read as garbage, which would let a second
    /// Orbit seize the lock from a live holder.
    #[test]
    fn a_legacy_bare_pid_lock_is_still_honoured() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("kit.lock"), "1").unwrap();
        assert!(
            !acquire(dir.path()).is_acting(),
            "a legacy bare-pid lock naming a live process must still be honoured"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_is_not_readable_by_other_users() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // A lock left by an older build at the default mode must be tightened
        // when it is retaken, not left as it was found.
        std::fs::write(dir.path().join("kit.lock"), "4294967290").unwrap();
        std::fs::set_permissions(
            dir.path().join("kit.lock"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(acquire(dir.path()).is_acting());
        let mode = std::fs::metadata(dir.path().join("kit.lock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "kit.lock must be 0600 like the rest of ~/.orbit"
        );
    }

    /// An observing process must promote when the holder dies, without being
    /// restarted.
    #[test]
    fn an_observer_promotes_when_the_holder_dies_without_restarting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kit.lock");

        // A live holder that is not us: this process starts out observing.
        std::fs::write(
            &path,
            LockRecord {
                pid: 1,
                start: process_start_token(1),
                version: None,
                kind: None,
            }
            .encode(),
        )
        .unwrap();
        let role = acquire(dir.path());
        assert!(!role.is_acting(), "precondition: this process observes");

        // Step under test, and the only thing that changed. While the holder is
        // still alive, re-evaluating must not promote: an observer beside a
        // live acting Orbit is the duplicate-signing condition.
        assert!(
            reevaluate(dir.path(), &role).is_none(),
            "re-evaluation must not promote while the recorded holder is alive"
        );

        // The holder dies. No restart, no new process — the same `role` value
        // this process has been carrying since boot.
        std::fs::write(
            &path,
            LockRecord {
                pid: 1,
                start: Some("the-holder-that-wrote-this-is-gone".to_string()),
                version: None,
                kind: None,
            }
            .encode(),
        )
        .unwrap();
        let promoted = reevaluate(dir.path(), &role)
            .expect("the survivor must promote once the holder is gone, with no restart");
        assert!(promoted.is_acting());
        assert_eq!(
            read_lock(&path).map(|r| r.pid),
            Some(std::process::id()),
            "promotion must actually take the lock, not merely report a new role"
        );

        // An already-acting process re-evaluating is a no-op, not a re-take.
        assert!(reevaluate(dir.path(), &promoted).is_none());
    }
}

#[cfg(test)]
mod endpoint_lock_tests {
    use super::*;

    /// Taking the owner endpoint does not take the acting lock: `owner-serve`
    /// performs no chain action and must not demote the MCP host that does.
    #[test]
    fn serving_the_page_and_acting_on_a_chain_are_separate_exclusivities() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = dir.path();

        // Taking the endpoint must not take the acting lock with it.
        let endpoint = acquire_endpoint(state, Some(HolderKind::OwnerServe));
        assert!(
            endpoint.is_acting(),
            "the first endpoint claim must succeed"
        );
        assert!(
            !lock_path(state).exists(),
            "serving the page must not reserve the right to act on chains"
        );

        // And the acting lock is still free for whoever will actually use it.
        let acting = acquire_as(state, Some(HolderKind::McpHost));
        assert!(
            acting.is_acting(),
            "an MCP host must still become the acting Orbit while the portal is open"
        );
        assert!(acting.boot_note().is_none(), "and must not be demoted");
    }

    #[test]
    fn two_owner_endpoints_are_still_refused_and_the_refusal_names_the_holder() {
        // The narrower exclusivity the page does need: two endpoints would
        // fight over the port and serve two approval rails over one set of
        // pending approvals.
        assert!(
            endpoint_refusal_line(Some(HolderKind::OwnerServe), 1).contains("owner-serve"),
            "the refusal must name what is holding it"
        );
        // It reaches the agent, so no CLI command to type.
        assert!(
            endpoint_refusal_line(Some(HolderKind::McpHost), 1).contains("agent's session"),
            "and must tell an agent session apart from a terminal"
        );
        for kind in [
            Some(HolderKind::OwnerServe),
            Some(HolderKind::McpHost),
            None,
        ] {
            let line = endpoint_refusal_line(kind, 42);
            assert!(!line.contains("owner-url"), "#93: {line}");
            assert!(
                line.contains("Ask your assistant to reopen it"),
                "must name the way in: {line}"
            );
            // The owner page is never the only way.
            assert!(line.contains("in chat"), "must offer the chat path: {line}");
            assert!(line.len() < 120, "one line: {line}");
        }
    }

    #[test]
    fn a_server_retires_only_when_its_own_parent_changed() {
        // Normal life: same parent as at boot.
        assert!(!parent_is_gone(4242, 4242));
        // Orphaned: reparented to init, launchd or a subreaper.
        assert!(parent_is_gone(4242, 1));
        assert!(parent_is_gone(4242, 777));
        // Started directly by init/launchd (a service manager or a container's
        // pid 1): ppid 1 is its normal parent, never evidence of anything.
        assert!(!parent_is_gone(1, 1));
        // An unreadable parent (0 or negative) is "unknown, stay".
        assert!(!parent_is_gone(0, 1));
        assert!(!parent_is_gone(-1, 1));
    }

    #[test]
    fn a_version_gap_is_named_only_when_the_versions_differ() {
        use crate::update_policy::ReleaseVersion;
        let v = |s: &str| ReleaseVersion::parse(s).unwrap();
        // An rc is older than its stable release, and older than the next one.
        assert_eq!(
            VersionGap::between(v("0.1.4-rc.2"), v("0.1.4")),
            Some(VersionGap::HolderOlder)
        );
        assert_eq!(
            VersionGap::between(v("0.1.3"), v("0.1.4-rc.2")),
            Some(VersionGap::HolderOlder)
        );
        assert_eq!(
            VersionGap::between(v("0.1.5"), v("0.1.4")),
            Some(VersionGap::HolderNewer)
        );
        assert_eq!(VersionGap::between(v("0.1.4"), v("0.1.4")), None);
        // Against this build: same version, no version, an unreadable one.
        assert_eq!(VersionGap::of(Some(env!("CARGO_PKG_VERSION"))), None);
        assert_eq!(VersionGap::of(None), None);
        assert_eq!(VersionGap::of(Some("dev")), None);
        assert_eq!(VersionGap::of(Some("0.0.1")), Some(VersionGap::HolderOlder));
        assert_eq!(
            VersionGap::of(Some("999.0.0")),
            Some(VersionGap::HolderNewer)
        );
        // The words name both versions and never tell the agent to stop a
        // process itself.
        for gap in [VersionGap::HolderOlder, VersionGap::HolderNewer] {
            let text = format!("{} {}", gap.consequence("0.0.1"), gap.remedy());
            assert!(text.contains("0.0.1") && text.contains(env!("CARGO_PKG_VERSION")));
            assert!(text.contains("Do not stop"), "{text}");
            assert!(!text.to_lowercase().contains("kill"), "{text}");
            assert!(!text.contains("nothing to fix"), "{text}");
        }
    }

    #[test]
    fn the_acting_holder_reports_kind_and_version_and_never_itself() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("kit.lock"),
            r#"{"kind":"mcp","pid":1,"version":"0.1.1"}"#,
        )
        .unwrap();
        let h = acting_holder(dir.path()).expect("pid 1 is alive and is not us");
        assert_eq!(h.pid, 1);
        assert_eq!(h.kind, Some(HolderKind::McpHost));
        assert_eq!(h.version.as_deref(), Some("0.1.1"));
        assert_eq!(HolderKind::McpHost.as_str(), "mcp");

        // Our own lock names no other holder.
        let own = tempfile::tempdir().unwrap();
        assert!(acquire_as(own.path(), Some(HolderKind::McpHost)).is_acting());
        assert!(acting_holder(own.path()).is_none());

        // A dead holder is not reported.
        let dead = tempfile::tempdir().unwrap();
        std::fs::write(
            dead.path().join("kit.lock"),
            r#"{"kind":"mcp","pid":4294967290}"#,
        )
        .unwrap();
        assert!(acting_holder(dead.path()).is_none());
    }
}
