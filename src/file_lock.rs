//! Exclusive advisory file locks that release the moment their guard drops.
//!
//! `flock` belongs to the open file description, so a child process spawned by
//! another thread can keep a copy alive after our descriptor closes. Unlocking
//! explicitly (`LOCK_UN`) before the close releases the lock itself. The kernel
//! still releases it when a holder dies.

/// An exclusive `flock` held on `file` until this guard drops.
#[derive(Debug)]
pub struct ExclusiveFileLock(std::fs::File);

impl ExclusiveFileLock {
    /// Take the lock without waiting. `Ok(None)` when another holder has it.
    #[cfg(unix)]
    pub fn try_lock(file: std::fs::File) -> std::io::Result<Option<Self>> {
        use std::os::fd::AsRawFd;
        // SAFETY: flock only reads the live descriptor owned by `file`.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(Self(file)));
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
            Ok(None)
        } else {
            Err(error)
        }
    }

    #[cfg(not(unix))]
    pub fn try_lock(_file: std::fs::File) -> std::io::Result<Option<Self>> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "file locking requires a supported Unix host",
        ))
    }

    /// The locked file.
    pub fn file(&self) -> &std::fs::File {
        &self.0
    }
}

impl Drop for ExclusiveFileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: flock only reads the live descriptor owned by `self.0`.
            unsafe {
                libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn open(path: &std::path::Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .unwrap()
    }

    /// A released lock is free at once, even while another thread keeps
    /// spawning processes (whose children briefly share our descriptors).
    #[test]
    fn a_released_lock_is_free_while_other_threads_spawn_processes() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let count = std::sync::Arc::new(AtomicU32::new(0));
        let spawning = {
            let (stop, count) = (stop.clone(), count.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = std::process::Command::new("/usr/bin/true").status();
                    count.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        let mut refused = 0u32;
        let started = std::time::Instant::now();
        let mut cycles = 0u32;
        // At least 4 s AND enough concurrent spawns: a loaded machine spawns
        // slowly, so the run is extended (up to 60 s) instead of failing the
        // precondition. The property asserted below is unchanged.
        while (started.elapsed() < std::time::Duration::from_secs(4)
            || count.load(Ordering::Relaxed) <= 20)
            && started.elapsed() < std::time::Duration::from_secs(60)
        {
            let path = dir.path().join(format!("l{}", cycles % 4));
            match ExclusiveFileLock::try_lock(open(&path)).unwrap() {
                Some(lock) => drop(lock),
                None => refused += 1,
            }
            cycles += 1;
        }
        stop.store(true, Ordering::Relaxed);
        spawning.join().unwrap();
        let spawned = count.load(Ordering::Relaxed);
        assert!(spawned > 20, "the test needs concurrent spawns ({spawned})");
        assert_eq!(
            refused, 0,
            "{refused} of {cycles} acquisitions of a released lock were refused while {spawned} processes spawned"
        );
    }

    #[test]
    fn a_held_lock_is_refused_and_freed_by_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let held = ExclusiveFileLock::try_lock(open(&path)).unwrap().unwrap();
        assert!(ExclusiveFileLock::try_lock(open(&path)).unwrap().is_none());
        drop(held);
        assert!(ExclusiveFileLock::try_lock(open(&path)).unwrap().is_some());
    }
}
