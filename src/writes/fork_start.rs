//! Notices a fork that stops while it starts.
//!
//! anvil exits when a first read of its start fails. makinax starts it through alloy, which then keeps waiting for its
//! "Listening on" line until `[fork] timeout_ms` is over, two minutes by default. So while a start runs, Orbit looks at its
//! own child processes, and ends the wait once the fork it started has stopped.
//!
//! alloy's abandoned wait still ends by itself at its own timeout; its result is dropped. Without a readable process list the
//! start is waited for as before.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Between two looks at the process list. A fork counts as stopped on the second look in a row, so a fork that is just being
/// replaced isn't mistaken for one that stopped.
const LOOK_EVERY: Duration = Duration::from_millis(400);

/// Starts running now in this process, over all managers.
static STARTS: AtomicUsize = AtomicUsize::new(0);

struct Running;

impl Running {
    fn new() -> Self {
        STARTS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        STARTS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `start`, or an error as soon as the fork it started for `chain` has stopped.
pub(super) async fn watched(
    chain: &str,
    cfg: &makinax::ext::MakinaxConfig,
    start: impl Future<Output = makinax::ext::Result<String>>,
) -> makinax::ext::Result<String> {
    // A dev endpoint is attached to, never started.
    let source = match makinax::ext::sim::fork::fork_source(chain, cfg) {
        Ok(source) if !cfg.dev_rpc_urls.contains_key(chain) => source,
        _ => return start.await,
    };
    let _running = Running::new();
    let Some(before) = children().await else {
        return start.await;
    };
    let mut watch = Watch {
        known: before.iter().map(|c| c.pid).collect(),
        source: source.clone(),
        seen: None,
    };
    let stopped = async {
        let mut in_a_row = 0;
        while in_a_row < 2 {
            tokio::time::sleep(LOOK_EVERY).await;
            let Some(now) = children().await else {
                return std::future::pending().await;
            };
            let alone = STARTS.load(Ordering::SeqCst) == 1;
            in_a_row = if watch.stopped(&now, alone) {
                in_a_row + 1
            } else {
                0
            };
        }
    };
    tokio::select! {
        biased;
        url = start => url,
        () = stopped => Err(makinax::ext::Error::ForkBackend {
            chain: chain.to_string(),
            phase: "spawn".into(),
            fork_source: crate::redact::url(&source),
            detail: "the node stopped while it was starting".into(),
        }),
    }
}

/// One child process of this one.
#[derive(Debug, PartialEq)]
struct Child {
    pid: u32,
    /// It has exited and nobody has collected it yet.
    exited: bool,
    command: String,
}

struct Watch {
    /// The children from before this start: none of them is the fork being started.
    known: HashSet<u32>,
    /// The fork's upstream address, as on its command line.
    source: String,
    /// The fork being started, once it was seen running.
    seen: Option<u32>,
}

impl Watch {
    /// Whether the fork being started is known to have stopped. An exited process shows only its name, on Linux cut to 15
    /// characters (`orbit-base-anvi`), and no longer its command line, so one
    /// that was never seen running counts only while this is the only start (`alone`).
    fn stopped(&mut self, now: &[Child], alone: bool) -> bool {
        let new = || now.iter().filter(|c| !self.known.contains(&c.pid));
        if let Some(c) = new().find(|c| !c.exited && c.command.contains(&self.source)) {
            self.seen = Some(c.pid);
            return false;
        }
        match self.seen {
            Some(pid) => !now.iter().any(|c| c.pid == pid && !c.exited),
            None => alone && new().any(|c| c.exited && c.command.contains("anvi")),
        }
    }
}

/// This process's children, or `None` when the process list can't be read.
async fn children() -> Option<Vec<Child>> {
    #[cfg(unix)]
    {
        let read = tokio::task::spawn_blocking(|| {
            std::process::Command::new("ps")
                .args(["-A", "-ww", "-o", "pid=,ppid=,stat=,command="])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
        });
        let out = read.await.ok()?.ok()?;
        out.status
            .success()
            .then(|| parse(&String::from_utf8_lossy(&out.stdout), std::process::id()))
    }
    #[cfg(not(unix))]
    None
}

/// The rows of `ps -o pid=,ppid=,stat=,command=` whose parent is `parent`.
fn parse(ps: &str, parent: u32) -> Vec<Child> {
    ps.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let of: u32 = words.next()?.parse().ok()?;
            let exited = words.next()?.starts_with('Z');
            (of == parent).then(|| Child {
                pid,
                exited,
                command: words.collect::<Vec<_>>().join(" "),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "fork_start_tests.rs"]
mod tests;
