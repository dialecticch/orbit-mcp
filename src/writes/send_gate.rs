//! The gate around sign-and-broadcast, taken by every surface that sends.
//!
//! `PipelineCtx::send_lock` serialises sends INSIDE one process: the nonce
//! is read under it, the transaction signed and broadcast under it, and the
//! operations row written before it is released. A command-line one-shot beside a
//! running agent session needs a cross-process gate as well, so neither surface has to
//! refuse to sign while the other holds `kit.lock`.
//!
//! This gate is the same in-process mutex plus an
//! advisory lock on `<state>/send.lock` held for exactly the same window.
//! Two processes wanting to send take turns instead of one refusing. The
//! kernel releases a dead holder's lock with its last file descriptor, so
//! there is no stale-lock reclamation to get wrong here — unlike `kit.lock`,
//! which is a record and needs a liveness check. The stamp written into the
//! file names the holder for the MESSAGE, never for the decision.
//!
//! `kit.lock` keeps its meaning: one process runs the pollers and signs
//! bridge claims. Sending is a narrower exclusivity and gets its own lock.

use std::{
    io::{Seek, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// How long a sender waits for its turn before giving up. A send is a few
/// RPC round trips; ninety seconds is a slow chain, not a wedged one.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(150);

#[derive(Clone)]
pub struct SendGate {
    local: Arc<tokio::sync::Mutex<()>>,
    path: PathBuf,
    wait: Duration,
}

impl std::fmt::Debug for SendGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendGate")
            .field("path", &self.path)
            .field("wait", &self.wait)
            .finish()
    }
}

/// Held for the send window. Dropping it releases the file lock (the file
/// closes) and then the in-process mutex, in that order.
#[derive(Debug)]
pub struct SendGuard {
    _file: std::fs::File,
    _local: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for SendGuard {
    /// Unlock before the descriptor closes, so a child spawned by another
    /// thread (holding a copy of it until exec) never keeps the gate held.
    fn drop(&mut self) {
        let _ = self._file.unlock();
    }
}

/// Both halves of the operator send window: the process-local nonce mutex and
/// the cross-process gate, taken in that order.
pub type SendGuards = (tokio::sync::OwnedMutexGuard<()>, SendGuard);

/// Run a broadcast in its own task that OWNS both guards.
///
/// A sender that spawns its broadcast but leaves either guard in the caller's
/// future releases that half the moment the caller is cancelled, while the
/// broadcast is still in flight -- and another sender can then read the same
/// pending nonce. Every spawned sender goes through
/// here so the lock lifetime is decided once.
///
/// Generic over the guards: a dev execute also hands over its fork turn
/// Generic over the guards: a dev execute also hands over its fork turn,
pub fn spawn_guarded_send<G: Send + 'static, T: Send + 'static>(
    guards: G,
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> tokio::task::JoinHandle<(T, G)> {
    tokio::spawn(async move { (work.await, guards) })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendGateError {
    /// Another process held the gate for longer than this caller would wait.
    Busy {
        holder_pid: Option<u32>,
        waited: Duration,
    },
    /// The lock file could not be created or locked. Fails CLOSED: a send
    /// that cannot prove it is alone must not go out.
    Io { path: PathBuf, error: String },
}

impl std::fmt::Display for SendGateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendGateError::Busy { holder_pid, waited } => {
                let who = match holder_pid {
                    Some(pid) => format!("another Orbit process (pid {pid})"),
                    None => "another Orbit process".to_string(),
                };
                write!(
                    f,
                    "{who} is sending a transaction right now; waited {}s for it to finish. \
                     Nothing was signed — try again in a moment.",
                    waited.as_secs()
                )
            }
            SendGateError::Io { path, error } => write!(
                f,
                "cannot take the send lock at {}: {error}. Nothing was signed: a send that \
                 cannot prove it is the only signer does not go out.",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SendGateError {}

impl From<SendGateError> for crate::Error {
    fn from(e: SendGateError) -> Self {
        crate::Error::Config(e.to_string())
    }
}

impl From<SendGateError> for rmcp::ErrorData {
    fn from(e: SendGateError) -> Self {
        rmcp::ErrorData::invalid_params(e.to_string(), None)
    }
}

impl SendGate {
    pub fn in_state_dir(state_dir: &Path) -> Self {
        Self::at(state_dir.join("send.lock"))
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            local: Arc::new(tokio::sync::Mutex::new(())),
            path,
            wait: DEFAULT_WAIT,
        }
    }

    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take the gate: the in-process mutex first, then the file lock, polling
    /// until it is free or `wait` has passed. Holding the mutex while polling
    /// is deliberate — the process's own senders queue behind one poller
    /// rather than all polling the file.
    pub async fn lock(&self) -> Result<SendGuard, SendGateError> {
        let local = self.local.clone().lock_owned().await;
        let started = Instant::now();
        loop {
            match try_file_lock(&self.path) {
                Ok(file) => {
                    stamp(&file);
                    return Ok(SendGuard {
                        _file: file,
                        _local: local,
                    });
                }
                Err(TryLock::Busy) => {
                    if started.elapsed() >= self.wait {
                        return Err(SendGateError::Busy {
                            holder_pid: stamped_pid(&self.path),
                            waited: started.elapsed(),
                        });
                    }
                    tokio::time::sleep(POLL).await;
                }
                Err(TryLock::Io(error)) => {
                    return Err(SendGateError::Io {
                        path: self.path.clone(),
                        error: error.to_string(),
                    });
                }
            }
        }
    }
}

enum TryLock {
    Busy,
    Io(std::io::Error),
}

fn try_file_lock(path: &Path) -> Result<std::fs::File, TryLock> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(TryLock::Io)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path).map_err(TryLock::Io)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(TryLock::Busy),
        Err(std::fs::TryLockError::Error(e)) => Err(TryLock::Io(e)),
    }
}

/// Who holds it, for the message. Best effort: a failure to stamp never
/// fails the send, because the lock — not the stamp — is the decision.
fn stamp(mut file: &std::fs::File) {
    let s = crate::single_instance::ProcessStamp::for_this_process();
    let body = serde_json::json!({ "pid": s.pid, "start": s.start }).to_string();
    let _ = file.set_len(0);
    let _ = file.seek(std::io::SeekFrom::Start(0));
    let _ = file.write_all(body.as_bytes());
    let _ = file.flush();
}

fn stamped_pid(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("pid")?.as_u64().map(|p| p as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two gates on one path with SEPARATE in-process mutexes model two
    /// processes: only the file lock stands between them.
    fn pair(dir: &Path) -> (SendGate, SendGate) {
        let p = dir.join("send.lock");
        (SendGate::at(p.clone()), SendGate::at(p))
    }

    #[tokio::test]
    async fn a_second_sender_waits_its_turn_instead_of_being_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = pair(dir.path());
        let first = a.lock().await.expect("free gate");
        let b = b.with_wait(Duration::from_secs(5));
        let started = Instant::now();
        let second = tokio::spawn(async move { b.lock().await.map(|_| started.elapsed()) });
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(first);
        let waited = second
            .await
            .unwrap()
            .expect("the second sender gets its turn");
        assert!(
            waited >= Duration::from_millis(280),
            "the second sender must have WAITED for the first, not run beside it: {waited:?}"
        );
    }

    #[tokio::test]
    async fn a_holder_past_the_wait_is_reported_by_pid_and_nothing_is_signed() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = pair(dir.path());
        let _held = a.lock().await.unwrap();
        let err = b
            .with_wait(Duration::from_millis(250))
            .lock()
            .await
            .expect_err("a held gate past the wait is busy");
        match &err {
            SendGateError::Busy { holder_pid, waited } => {
                assert_eq!(*holder_pid, Some(std::process::id()), "{err}");
                assert!(*waited >= Duration::from_millis(250), "{waited:?}");
            }
            other => panic!("expected Busy, got {other:?}"),
        }
        let msg = err.to_string();
        assert!(msg.contains("Nothing was signed"), "{msg}");
        assert!(
            msg.contains(&format!("pid {}", std::process::id())),
            "{msg}"
        );
    }

    /// Success IS the proof here: with a 50ms wait and a 150ms poll interval,
    /// `lock()` can only succeed if its FIRST attempt found the file free — a
    /// held lock would poll once, exceed the wait, and return `Busy`.
    #[tokio::test]
    async fn dropping_the_guard_frees_the_gate_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = pair(dir.path());
        drop(a.lock().await.unwrap());
        let _g = b
            .with_wait(Duration::from_millis(50))
            .lock()
            .await
            .expect("released gate is free on the first attempt");
    }

    /// The in-process half still works: two senders on ONE gate serialise
    /// through the mutex without touching the file twice.
    #[tokio::test]
    async fn senders_in_one_process_queue_behind_the_mutex() {
        let dir = tempfile::tempdir().unwrap();
        let gate = SendGate::at(dir.path().join("send.lock"));
        let first = gate.lock().await.unwrap();
        let g2 = gate.clone();
        let started = Instant::now();
        let second = tokio::spawn(async move { g2.lock().await.map(|_| started.elapsed()) });
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(first);
        let waited = second.await.unwrap().unwrap();
        assert!(waited >= Duration::from_millis(180), "{waited:?}");
    }

    /// An unwritable lock path fails CLOSED with the path in the message.
    #[tokio::test]
    async fn an_unwritable_lock_path_refuses_rather_than_sending_unguarded() {
        let dir = tempfile::tempdir().unwrap();
        let file_where_a_dir_should_be = dir.path().join("not-a-dir");
        std::fs::write(&file_where_a_dir_should_be, b"x").unwrap();
        let gate = SendGate::at(file_where_a_dir_should_be.join("send.lock"));
        let err = gate.lock().await.expect_err("cannot create the lock file");
        assert!(matches!(err, SendGateError::Io { .. }), "{err:?}");
        assert!(err.to_string().contains("Nothing was signed"), "{err}");
    }
}
