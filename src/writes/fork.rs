//! Root override of `makinax::ext::sim::fork` (the warm anvil fork lifecycle).
//!
//! Everything `makinax::ext::sim::fork` exports reaches callers through the re-exports below; the items shadowed here keep call-site syntax unchanged:
//!
//! - [`ForkManager`]: a thin wrapper that constructs makinax's manager with this product's spawn options (its canonical keystore-passphrase env names scrubbed from every anvil child, its bundled Base anvil paths), keeps taking `&Settings` (bridging through [`Settings::makinax_config`], which also carries `dev_rpc_urls` and `[mcp] fork_hardfork`), and folds makinax's errors into this crate's own (`From<makinax::ext::Error>`). Every other method reaches makinax's manager through `Deref`.
//! - [`resolve_anvil_path`]: the same, taking `&Settings` and bridging through [`Settings::makinax_config`] (which adds the bundled stock anvil).

use std::path::PathBuf;

pub use makinax::ext::sim::fork::*;
pub use makinax::ext::{ExecTarget, ForkReadiness, ForkStats, SpawnOptions};

use crate::{error::Result, settings::Settings};

#[path = "fork_start.rs"]
mod start;

/// Where this product's installers put the Base-capable anvil, relative to the running executable's directory, in the order tried. Homebrew installs the payload under `share/`; older updaters copied `share/` but only knew the original executable names.
pub const BUNDLED_BASE_ANVIL: &[&str] = &[
    "orbit-base-anvil",
    "../share/orbit-mcp/base-anvil/orbit-base-anvil",
    "share/base-anvil/orbit-base-anvil",
];

/// The spawn options every fork this product spawns runs with.
pub fn product_spawn_options() -> SpawnOptions {
    SpawnOptions {
        scrub_env: crate::secrets::PASSPHRASE_ENV_NAMES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        bundled_base_anvil: BUNDLED_BASE_ANVIL.iter().map(PathBuf::from).collect(),
        // This product owns its host's forks and reaps the orphans an earlier run left, once, at manager construction.
        sweep_orphans_on_start: true,
    }
}

/// One turn per chain on the warm fork.
///
/// Every fork user snapshots, acts and reverts, and two users interleaving on one chain corrupt each other (a revert erases the other user's transaction). So every path that snapshots, reverts, sends to or respawns the warm fork holds its chain's turn for the whole of that work: [`crate::writes::simulate::simulate`], [`crate::owner_tx::sim::SafeForkSession`], a dev-target execute, and the readiness probe (`fork_readiness::probe`, which never waits: it answers `not_checked`).
///
/// Held per manager, which owns the forks it spawns. Not reentrant: a holder must never ask again.
///
/// **Lock order, for every Orbit path:** the policy gate (`policy.lock`, execute_with_policy and run_confirmed only), then the in-process `send_lock`, then the cross-process `send_gate`, then this fork turn, always last. A path may skip any of them but never take an earlier one while holding a later one. Nothing that holds a turn takes any of the other locks.
///
/// The value under each turn is whether the last holder left the fork dirty (a revert or teardown that failed or ran out of time). Taking the turn then kills the warm forks first, so the next user spawns a fresh one.
type ForkTurns =
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<bool>>>>;

/// A held turn on one chain's warm fork; released on drop. Set it to `true`
/// (see [`mark_dirty`]) when the fork's state could not be restored.
pub type ForkTurn = tokio::sync::OwnedMutexGuard<bool>;

/// Record that this turn's fork could not be restored: the next turn on the
/// chain starts from a fresh fork.
pub fn mark_dirty(turn: &mut ForkTurn) {
    **turn = true;
}

/// This product's warm fork manager: makinax's, spawned with
/// [`product_spawn_options`]. See the module docs.
pub struct ForkManager(
    makinax::ext::ForkManager,
    ForkTurns,
    std::sync::atomic::AtomicU32,
    ForkVerdicts,
);

/// The last thing Orbit saw each chain's fork do, from a simulation or from `health_check`'s readiness check, and how many real-path checks that check has run.
#[derive(Default)]
struct ForkVerdicts {
    last: std::sync::Mutex<std::collections::HashMap<String, ForkVerdict>>,
    checks: std::sync::atomic::AtomicU32,
    /// When, and why, each chain's fork last failed to start.
    start_failed: std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, String)>>,
}

/// One observation of a chain's fork.
#[derive(Debug, Clone)]
pub struct ForkVerdict {
    /// The fork started, re-anchored or ran a simulation.
    pub ok: bool,
    /// The fork's own reason when it did not.
    pub error: Option<String>,
    pub latency_ms: Option<u64>,
    pub checked_unix: i64,
    /// The forks this manager held right after the observation. makinax
    /// does not say which child belongs to which chain, so a fork counts as
    /// still up only while every one of these is.
    pub forks_up: Vec<u32>,
}

impl Default for ForkManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Deref for ForkManager {
    type Target = makinax::ext::ForkManager;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl ForkManager {
    /// Construct the manager with this product's spawn options, and reap
    /// anything an earlier run leaked (see makinax's `ForkManager::new`).
    pub fn new() -> Self {
        Self(
            makinax::ext::ForkManager::with_options(product_spawn_options()),
            ForkTurns::default(),
            std::sync::atomic::AtomicU32::new(0),
            ForkVerdicts::default(),
        )
    }

    /// The last observation of `chain`'s fork, if any.
    pub fn last_verdict(&self, chain: &str) -> Option<ForkVerdict> {
        self.3
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(chain)
            .cloned()
    }

    /// Keep `verdict` as the last observation of `chain`'s fork.
    pub fn record_verdict(&self, chain: &str, verdict: ForkVerdict) {
        self.3
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chain.to_string(), verdict);
    }

    /// Record what a simulation on `chain` saw of its fork.
    pub fn record_simulation(&self, chain: &str, ok: bool, error: Option<String>) {
        self.record_verdict(
            chain,
            ForkVerdict {
                ok,
                error,
                latency_ms: None,
                checked_unix: chrono::Utc::now().timestamp(),
                forks_up: self.0.child_pids(),
            },
        );
    }

    /// Whether the forks up when `verdict` was seen are all still up.
    pub fn still_warm(&self, verdict: &ForkVerdict) -> bool {
        let now = self.0.child_pids();
        !verdict.forks_up.is_empty() && verdict.forks_up.iter().all(|p| now.contains(p))
    }

    /// The fork for `chain` failed to start (it did not come up within `[fork] timeout_ms`, or failed outright).
    pub fn note_start_failure(&self, chain: &str, why: &str) {
        self.3
            .start_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                chain.to_string(),
                (std::time::Instant::now(), why.to_string()),
            );
    }

    /// The fork for `chain` started: an earlier failure answers nobody now.
    pub fn clear_start_failure(&self, chain: &str) {
        self.3
            .start_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(chain);
    }

    /// Why `chain`'s fork failed to start, when that happened after `asked` (while this caller waited for its turn). A caller already waiting gets that attempt as its answer instead of a second full wait; a later caller tries afresh.
    pub fn start_failed_since(&self, chain: &str, asked: std::time::Instant) -> Option<String> {
        self.3
            .start_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(chain)
            .filter(|(at, _)| *at > asked)
            .map(|(_, why)| why.clone())
    }

    /// Count one real-path readiness check (for tests and diagnostics).
    pub fn count_check(&self) {
        self.3
            .checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many real-path readiness checks ran.
    pub fn checks_run(&self) -> u32 {
        self.3.checks.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Wait for, then hold, `chain`'s turn on the warm fork. See [`ForkTurns`].
    pub async fn exclusive(&self, chain: &str) -> ForkTurn {
        self.clean(self.turn(chain).lock_owned().await)
    }

    /// `chain`'s turn only if it is free right now.
    pub fn try_exclusive(&self, chain: &str) -> Option<ForkTurn> {
        self.turn(chain)
            .try_lock_owned()
            .ok()
            .map(|t| self.clean(t))
    }

    /// A turn the last holder left dirty: kill the warm forks (dropping a
    /// handle kills its child) so the next fork use spawns afresh. Never
    /// hands on a fork whose revert did not succeed.
    fn clean(&self, mut turn: ForkTurn) -> ForkTurn {
        if *turn {
            self.0.shutdown();
            self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *turn = false;
        }
        turn
    }

    /// How many dirty turns were cleaned (killed forks), for tests and
    /// diagnostics.
    pub fn dirty_resets(&self) -> u32 {
        self.2.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn turn(&self, chain: &str) -> std::sync::Arc<tokio::sync::Mutex<bool>> {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(chain.to_string())
            .or_default()
            .clone()
    }

    /// makinax's manager itself, for APIs that take it directly.
    pub fn inner(&self) -> &makinax::ext::ForkManager {
        &self.0
    }

    /// Dev/fork endpoint for a chain: `[dev_rpc_urls.<chain>]` if configured
    /// (attach), else the warm spawned anvil fork (spawned lazily, cached).
    pub async fn endpoint(&self, chain: &str, settings: &Settings) -> Result<String> {
        let cfg = settings.makinax_config();
        let url = start::watched(chain, &cfg, self.0.endpoint(chain, &cfg)).await;
        self.report_children();
        Ok(url?)
    }

    /// Hand the watch the pid of every fork this manager holds; call it
    /// after anything that may have spawned one.
    pub fn report_children(&self) {
        report_fork_children(std::ptr::from_ref(&self.0) as usize, self.0.child_pids());
    }

    /// Endpoint for a NEW facts-sim (health-ping, respawn, re-anchor); a
    /// MAINNET-targeted request never receives a dev target.
    pub async fn fresh_endpoint(
        &self,
        chain: &str,
        settings: &Settings,
        target: ExecTarget,
    ) -> Result<String> {
        let cfg = settings.makinax_config();
        let url = start::watched(chain, &cfg, self.0.fresh_endpoint(chain, &cfg, target)).await;
        self.report_children();
        Ok(url?)
    }
}

/// The parent watch, as a POSIX shell script. `$1` is orbit-mcp's pid, `$2` the liveness bound in seconds.
///
/// Its stdin is the read end of a pipe whose only write end orbit-mcp holds (close-on-exec). orbit-mcp writes the pid of each warm fork it spawns, once, and `-<pid>` when that fork has exited, so a reused pid is never a target. The write end closes only when orbit-mcp dies, however it dies, and the watch then sees end of file.
///
/// Should another process ever inherit the write end, end of file would never come; so the pipe is read through `cat`, and a guard checks every `$2` seconds whether orbit-mcp is alive and stops `cat` (with SIGKILL, since this script ignores SIGTERM and ignored signals are inherited) once it is gone.
///
/// For each pid still listed it sends SIGTERM only to a process that is still one of ours: its command names anvil and makinax's exact marker, and it is orphaned (its parent is no longer orbit-mcp and is the same process this watch was handed to when orbit-mcp died). A process whose parent is any other live process is never touched. While orbit-mcp is still being torn down it waits up to five seconds for the handover, then exits.
///
/// "anvil" and the marker are spelled in pieces so this script's own command line never matches makinax's orphan sweep.
const PARENT_WATCH_SCRIPT: &str = r#"trap '' HUP INT TERM
p="$1"
w="${2:-60}"
a="anv""il"
m="--fork-retry-""backoff"
exec 3<&0
{ cat <&3 & echo "cat $!"; } | {
  kids=""
  g=""
  while IFS= read -r k; do
    case "$k" in
      "cat "*)
        c="${k#cat }"
        ( while kill -0 "$p" 2>/dev/null; do sleep "$w"; done; kill -KILL "$c" 2>/dev/null ) </dev/null >/dev/null 2>&1 &
        g=$! ;;
      -*)
        n="${k#-}"
        rest=""
        for x in $kids; do [ "$x" = "$n" ] || rest="$rest $x"; done
        kids="$rest" ;;
      *) kids="$kids $k" ;;
    esac
  done
  [ -n "$g" ] && kill -KILL "$g" 2>/dev/null
  for k in $kids; do
    i=0
    while [ "$i" -lt 50 ]; do
      pp=$(ps -o ppid= -p "$k" 2>/dev/null | tr -d ' ')
      [ -z "$pp" ] && break
      cmd=$(ps -o command= -p "$k" 2>/dev/null)
      case "$cmd" in *"$a"*) ;; *) break ;; esac
      case "$cmd" in *"$m"*) ;; *) break ;; esac
      me=$(ps -o ppid= -p $$ 2>/dev/null | tr -d ' ')
      if [ "$pp" != "$p" ] && [ -n "$me" ] && [ "$me" != "$p" ]; then
        [ "$pp" = "$me" ] && kill -TERM "$k" 2>/dev/null
        break
      fi
      i=$((i+1))
      sleep 0.1
    done
  done
}
"#;

/// How often the watch checks that orbit-mcp is still alive, as a bound for the case where end of file never comes. Tests shorten it.
#[cfg(unix)]
static WATCH_LIVENESS_SECS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(60);

/// The watch's pipe, and the pids reported to it that are still running.
#[cfg(unix)]
struct ForkWatch {
    /// The read end, until the watch process is started and takes it.
    reader: Option<std::io::PipeReader>,
    writer: std::io::PipeWriter,
    started: bool,
    /// Running forks reported by each manager (keyed by its address).
    live: std::collections::BTreeMap<usize, std::collections::BTreeSet<u32>>,
}

#[cfg(unix)]
static FORK_WATCH: std::sync::Mutex<Option<ForkWatch>> = std::sync::Mutex::new(None);

/// Create the watch's pipe now. On macOS a pipe cannot be created close-on-exec in one step, so a process spawned by another thread in between could inherit the write end; called first thing in `main`, that window cannot open. Without the call the pipe is created with the first fork, and the liveness bound still ends the watch.
pub fn prepare_fork_watch() {
    #[cfg(unix)]
    {
        let Ok(mut watch) = FORK_WATCH.lock() else {
            return;
        };
        if watch.is_none()
            && let Ok((reader, writer)) = std::io::pipe()
        {
            *watch = Some(ForkWatch {
                reader: Some(reader),
                writer,
                started: false,
                live: Default::default(),
            });
        }
    }
}

/// The lines that bring the watch's list up to date with one manager's
/// `current` children: a new pid as itself, and one that is no longer that
/// manager's child as `-<pid>`, unless another manager still holds it.
/// Updates `live`.
fn watch_updates(
    live: &mut std::collections::BTreeMap<usize, std::collections::BTreeSet<u32>>,
    owner: usize,
    current: &[u32],
) -> Vec<String> {
    use std::collections::BTreeSet;
    let current: BTreeSet<u32> = current.iter().copied().collect();
    let before = live.remove(&owner).unwrap_or_default();
    let others: BTreeSet<u32> = live.values().flatten().copied().collect();
    let mut lines: Vec<String> = before
        .difference(&current)
        .filter(|p| !others.contains(p))
        .map(|p| format!("-{p}"))
        .collect();
    lines.extend(
        current
            .difference(&before)
            .filter(|p| !others.contains(p))
            .map(u32::to_string),
    );
    if !current.is_empty() {
        live.insert(owner, current);
    }
    lines
}

/// Make every warm simulation anvil this process spawns die with it.
///
/// makinax's manager kills its anvils on an orderly `shutdown()` and sweeps orphans at the next start; a process killed outright runs neither. A small watch process ([`PARENT_WATCH_SCRIPT`]) covers that, started with the first fork this process spawns.
///
/// Call it right after any call that may spawn a fork, with the manager's identity and all its current child pids: new pids are reported, and pids that are no longer its children are withdrawn.
pub fn report_fork_children(owner: usize, pids: impl IntoIterator<Item = u32>) {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        let pids: Vec<u32> = pids.into_iter().collect();
        prepare_fork_watch();
        let Ok(mut guard) = FORK_WATCH.lock() else {
            return;
        };
        let Some(watch) = guard.as_mut() else {
            return;
        };
        if !watch.started {
            if pids.is_empty() {
                return;
            }
            let Some(reader) = watch.reader.take() else {
                return;
            };
            let bound = WATCH_LIVENESS_SECS
                .load(std::sync::atomic::Ordering::Relaxed)
                .max(1);
            let started = std::process::Command::new("/bin/sh")
                .args(["-c", PARENT_WATCH_SCRIPT, "orbit-fork-watch"])
                .arg(std::process::id().to_string())
                .arg(bound.to_string())
                .stdin(reader)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            if let Err(error) = started {
                tracing::warn!(%error, "could not start the simulation fork watch; a crash may leave a fork running until the next start");
                *guard = None;
                return;
            }
            watch.started = true;
        }
        for line in watch_updates(&mut watch.live, owner, &pids) {
            let _ = writeln!(watch.writer, "{line}");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (owner, pids.into_iter().count());
    }
}

/// Resolve the anvil binary: explicit config, then the bundled pinned stock anvil, then $PATH, then ~/.foundry/bin/anvil.
pub fn resolve_anvil_path(settings: &Settings) -> Result<PathBuf> {
    // Through the one bridge, so the bundled binary is seen here too.
    Ok(makinax::ext::sim::fork::resolve_anvil_path(
        &settings.makinax_config().fork,
    )?)
}

/// Which simulator binary a fork on `chain` would use, resolved on disk without spawning anything. Base follows makinax's `chain_backend` order: explicit `base_anvil_path`, the bundled Base Anvil, `base-anvil` on `$PATH` or in `~/.foundry/bin`, then `anvil_path`. Every other chain uses makinax's own `resolve_anvil_path`.
pub fn backend_path(
    chain: &str,
    fork: &makinax::ext::ForkConfig,
) -> std::result::Result<PathBuf, String> {
    if crate::chain::chain_id_for(chain) != Some(8453) {
        return makinax::ext::sim::fork::resolve_anvil_path(fork).map_err(|e| e.to_string());
    }
    if let Some(p) = &fork.base_anvil_path {
        return if p.is_file() {
            Ok(p.clone())
        } else {
            Err(format!("Base Anvil binary {} does not exist", p.display()))
        };
    }
    let candidates: Vec<PathBuf> = BUNDLED_BASE_ANVIL.iter().map(PathBuf::from).collect();
    makinax::ext::sim::fork::bundled_base_anvil(
        std::env::current_exe().ok().as_deref(),
        &candidates,
    )
    .or_else(|| {
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .map(|d| d.join("base-anvil"))
            .chain(dirs::home_dir().map(|h| h.join(".foundry/bin/base-anvil")))
            .find(|p| p.is_file())
    })
    .or_else(|| fork.anvil_path.clone().filter(|p| p.is_file()))
    .ok_or_else(|| "binary-resolution: no Base simulator was found".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fork that didn't start is the answer for every caller already waiting for the chain while it was tried, and for no caller that came later.
    #[test]
    fn a_failed_start_answers_only_the_callers_already_waiting() {
        let forks = ForkManager::new();
        let before = std::time::Instant::now();
        assert!(forks.start_failed_since("base", before).is_none());
        forks.note_start_failure("base", "the fork did not start");
        assert_eq!(
            forks.start_failed_since("base", before).as_deref(),
            Some("the fork did not start")
        );
        assert!(forks.start_failed_since("mainnet", before).is_none());
        let after = std::time::Instant::now();
        assert!(forks.start_failed_since("base", after).is_none());
        forks.note_start_failure("base", "again");
        forks.clear_start_failure("base");
        assert!(forks.start_failed_since("base", before).is_none());
    }

    #[test]
    fn the_backend_for_each_chain_is_resolved_without_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let anvil = dir.path().join("anvil");
        std::fs::write(&anvil, "x").unwrap();
        let stock = makinax::ext::ForkConfig {
            anvil_path: Some(anvil.clone()),
            ..Default::default()
        };
        assert_eq!(backend_path("mainnet", &stock).unwrap(), anvil);
        let missing = makinax::ext::ForkConfig {
            anvil_path: Some(dir.path().join("nope")),
            ..Default::default()
        };
        assert!(backend_path("mainnet", &missing).is_err());
        let base = makinax::ext::ForkConfig {
            base_anvil_path: Some(anvil.clone()),
            ..Default::default()
        };
        assert_eq!(backend_path("base", &base).unwrap(), anvil);
        let base_missing = makinax::ext::ForkConfig {
            base_anvil_path: Some(dir.path().join("nope")),
            ..Default::default()
        };
        assert!(backend_path("base", &base_missing).is_err());
    }

    /// Fork users on one chain run one at a time; other chains are not held up.
    #[tokio::test]
    async fn fork_users_on_one_chain_take_turns() {
        let forks = std::sync::Arc::new(ForkManager::new());
        let held = forks.exclusive("serial-test-chain").await;
        let shared = forks.clone();
        let waiter = tokio::spawn(async move {
            let _g = shared.exclusive("serial-test-chain").await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            !waiter.is_finished(),
            "a second user of the same chain must wait"
        );
        // Another chain is free.
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            forks.exclusive("serial-test-other-chain"),
        )
        .await
        .expect("another chain is not held");
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("the waiter runs once the chain is released")
            .unwrap();
    }

    /// The anvil command line is the same flags in the same order, with the hardfork from `[mcp] fork_hardfork`, plus `--no-storage-caching` first: no fork, practice or live, reloads storage another upstream left in anvil's on-disk cache.
    #[test]
    fn the_product_spawns_anvil_with_its_historical_arguments() {
        let s: Settings = toml::from_str(
            r#"
[mcp]
fork_hardfork = "prague"

[fork]
timeout_ms = 45000
retries = 9
retry_backoff_ms = 2500
compute_units_per_second = 750
"#,
        )
        .unwrap();
        let mc = s.makinax_config();
        assert_eq!(
            anvil_fork_args(&mc.fork, &mc.fork.hardfork),
            [
                "--no-storage-caching",
                "--hardfork",
                "prague",
                "--timeout",
                "45000",
                "--retries",
                "9",
                "--fork-retry-backoff",
                "2500",
                "--compute-units-per-second",
                "750",
            ]
        );
        let d: Settings = toml::from_str("").unwrap();
        let mc = d.makinax_config();
        assert_eq!(
            anvil_fork_args(&mc.fork, &mc.fork.hardfork),
            [
                "--no-storage-caching",
                "--hardfork",
                "osaka",
                "--timeout",
                "120000",
                "--retries",
                "5",
                "--fork-retry-backoff",
                "1000",
            ]
        );
    }

    /// Every anvil this product spawns has this product's canonical passphrase names and the configured signer's `passphrase_env` shadowed empty (`crate::secrets::empty_overrides(configured_passphrase_env(settings))`).
    #[test]
    fn the_product_scrubs_its_passphrase_names_from_every_anvil() {
        let s: Settings = toml::from_str(
            r#"
[signer]
type = "keystore"
path = "/tmp/k.json"
passphrase_env = "MY_CONFIGURED_PASS"
"#,
        )
        .unwrap();
        let got = anvil_env_overrides(&product_spawn_options(), &s.makinax_config());
        assert_eq!(
            got,
            crate::secrets::empty_overrides(crate::secrets::configured_passphrase_env(&s)),
            "the spawn env must equal the pre-move scrub"
        );
        assert_eq!(
            got,
            [
                ("ORBIT_KEYSTORE_PASSPHRASE", ""),
                ("ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE", ""),
                ("ORBIT_CURATOR_KEYSTORE_PASSPHRASE", ""),
                ("MY_CONFIGURED_PASS", ""),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string()))
        );
        // And the wrapper actually constructs makinax's manager with them.
        let m = ForkManager::new();
        assert_eq!(
            anvil_env_overrides(m.inner().options(), &s.makinax_config()),
            got
        );
    }

    /// The orphan sweep is opt-in in makinax; this product opts in, so its manager reaps orphaned forks at construction.
    #[test]
    fn the_product_manager_sweeps_orphans_on_start() {
        assert!(product_spawn_options().sweep_orphans_on_start);
        assert!(ForkManager::new().inner().options().sweep_orphans_on_start);
        assert!(
            !SpawnOptions::default().sweep_orphans_on_start,
            "makinax's own default never signals other processes"
        );
    }

    /// This product's bundled Base anvil is found beside the real executable, through a symlink, and at the legacy `share/` payload path older updaters leave behind.
    #[test]
    fn bundled_base_is_resolved_beside_the_real_kit_executable() {
        let candidates = product_spawn_options().bundled_base_anvil;
        let bundled_base_anvil = |exe: Option<&std::path::Path>| {
            makinax::ext::sim::fork::bundled_base_anvil(exe, &candidates)
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let kit = root.join("orbit-mcp");
        std::fs::write(&kit, "kit").unwrap();
        assert!(bundled_base_anvil(Some(&kit)).is_none());
        let base = root.join("orbit-base-anvil");
        std::fs::write(&base, "Base binary").unwrap();
        assert_eq!(bundled_base_anvil(Some(&kit)), Some(base.clone()));
        #[cfg(unix)]
        {
            let alias_dir = tempfile::tempdir().unwrap();
            let alias = alias_dir.path().join("orbit");
            std::os::unix::fs::symlink(&kit, &alias).unwrap();
            assert_eq!(bundled_base_anvil(Some(&alias)), Some(base));
        }
        // Older updaters copy share/ but know only the original executable names.
        let legacy = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(legacy.path().join("bin")).unwrap();
        let kit = legacy.path().join("bin/orbit-mcp");
        std::fs::write(&kit, "kit").unwrap();
        let payload = legacy.path().join("share/orbit-mcp/base-anvil");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("orbit-base-anvil"), "Base binary").unwrap();
        assert_eq!(
            bundled_base_anvil(Some(&kit))
                .unwrap()
                .canonicalize()
                .unwrap(),
            payload.join("orbit-base-anvil").canonicalize().unwrap()
        );
    }

    /// The mainnet-on-dev refusals render through the root wrapper, including the "Restart the MCP server" remedy makinax's own text cannot name.
    #[tokio::test]
    async fn the_mainnet_on_dev_refusals_keep_their_exact_text() {
        let s: Settings = toml::from_str(
            r#"
[dev_rpc_urls]
base = "http://127.0.0.1:1/dev"
"#,
        )
        .unwrap();
        let m = ForkManager::new();
        assert_eq!(
            m.fresh_endpoint("base", &s, ExecTarget::Mainnet)
                .await
                .unwrap_err()
                .to_string(),
            "refusing to run a MAINNET-targeted simulation on chain `base`'s dev endpoint: `dev_rpc_urls.base` is configured and every facts sim resolves to it, so the answer would describe dev state while the transaction goes to the live chain. Remove `dev_rpc_urls.base` for mainnet operation, or configure [tenderly] as the facts-sim backend."
        );
        m.mark_dev_write("base");
        let clean: Settings = toml::from_str("").unwrap();
        assert_eq!(
            m.fresh_endpoint("base", &clean, ExecTarget::Mainnet)
                .await
                .unwrap_err()
                .to_string(),
            "refusing to run a MAINNET-targeted simulation on chain `base`'s warm fork: it has taken 1 dev execution(s), so it no longer re-anchors and is frozen with dev state applied. Restart the MCP server for a clean fork (dev-write marks are in-memory), or configure [tenderly] as the facts-sim backend."
        );
    }

    /// `ExecTarget` is part of this product's tool input schemas; its schema has no description and lowercase variants.
    #[test]
    fn exec_target_schema_is_unchanged() {
        let schema = serde_json::to_value(schemars::schema_for!(ExecTarget)).unwrap();
        assert_eq!(
            schema,
            serde_json::json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "title": "ExecTarget",
                "type": "string",
                "enum": ["dev", "mainnet"]
            })
        );
    }

    /// The parent half of [`a_killed_parent_takes_its_sim_anvil_with_it`]. Run only as a child process of that test: it starts the parent watch the way `ForkManager::new` does, spawns a stand-in warm fork carrying the anvil marker, prints its pid, and waits to be killed.
    #[cfg(unix)]
    #[test]
    #[ignore = "helper process for a_killed_parent_takes_its_sim_anvil_with_it"]
    // The stand-in fork is deliberately never waited on: this process is
    // SIGKILLed while it runs, which is the case under test.
    #[allow(clippy::zombie_processes)]
    fn orphan_parent_helper() {
        use std::io::Write as _;
        if std::env::var_os("ORBIT_TEST_ORPHAN_PARENT").is_none() {
            return;
        }
        let child = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "while :; do sleep 1; done",
                "orbit-base-anvil",
                OUR_ANVIL_MARKER,
                "1000",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        report_fork_children(1, [child.id()]);
        println!("CHILD {}", child.id());
        std::io::stdout().flush().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    /// When orbit-mcp dies without running its shutdown (a crash, a SIGKILL), its warm simulation anvil must not live on: the anvil must be gone within a few seconds.
    #[cfg(unix)]
    #[test]
    fn a_killed_parent_takes_its_sim_anvil_with_it() {
        let _serial = one_at_a_time();
        use std::io::BufRead as _;
        let alive = |pid: i32| unsafe { libc::kill(pid, 0) } == 0;
        let mut parent = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "writes::fork::tests::orphan_parent_helper",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("ORBIT_TEST_ORPHAN_PARENT", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let stdout = parent.stdout.take().unwrap();
        let line = std::io::BufReader::new(stdout)
            .lines()
            .map_while(std::result::Result::ok)
            .find_map(|l| {
                l.split_once("CHILD ")
                    .map(|(_, pid)| pid.trim().to_string())
            })
            .expect("the helper reports its stand-in fork");
        let child: i32 = line.parse().unwrap();
        assert!(alive(child), "the stand-in fork is running");
        // Let the watch see the fork before the parent dies.
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(
            alive(child),
            "the watch never touches a fork while its parent lives"
        );
        unsafe { libc::kill(parent.id() as i32, libc::SIGKILL) };
        parent.wait().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while alive(child) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let survived = alive(child);
        if survived {
            unsafe { libc::kill(child, libc::SIGKILL) };
        }
        assert!(!survived, "the sim anvil outlived its killed parent");
    }

    /// The watch is told when a fork exits, so a reused pid is never a target; a pid another manager still holds is not withdrawn.
    #[test]
    fn exited_forks_are_withdrawn_from_the_watch() {
        let mut live = std::collections::BTreeMap::new();
        assert_eq!(watch_updates(&mut live, 1, &[10, 11]), ["10", "11"]);
        assert!(watch_updates(&mut live, 1, &[10, 11]).is_empty());
        assert_eq!(watch_updates(&mut live, 1, &[11, 12]), ["-10", "12"]);
        // Another manager's fork is its own; a shared pid is withdrawn only
        // when no manager holds it.
        assert_eq!(watch_updates(&mut live, 2, &[20, 12]), ["20"]);
        assert_eq!(watch_updates(&mut live, 1, &[]), ["-11"]);
        assert_eq!(watch_updates(&mut live, 2, &[]), ["-12", "-20"]);
        assert!(live.is_empty());
    }

    /// A stand-in fork: a process whose command line names anvil and carries
    /// makinax's marker, as the watch requires.
    #[cfg(unix)]
    fn stand_in_fork() -> std::process::Child {
        std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "while :; do sleep 1; done",
                "orbit-base-anvil",
                OUR_ANVIL_MARKER,
                "1000",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Run the watch script as the given parent's watch, hand it `lines`, then let the parent die. With `eof` the input ends as it does when orbit-mcp dies; without it the write end stays open and only the liveness bound can end the watch. Returns once the watch has exited.
    #[cfg(unix)]
    fn run_watch(lines: &[String], eof: bool) {
        use std::io::Write as _;
        let mut parent = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 60"])
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut watch = std::process::Command::new("/bin/sh")
            .args(["-c", PARENT_WATCH_SCRIPT, "orbit-fork-watch"])
            .arg(parent.id().to_string())
            .arg("1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut input = watch.stdin.take().unwrap();
        for line in lines {
            writeln!(input, "{line}").unwrap();
        }
        input.flush().unwrap();
        // Give the watch time to read its input before the parent dies; three seconds leave margin under load.
        std::thread::sleep(std::time::Duration::from_millis(3000));
        parent.kill().unwrap();
        parent.wait().unwrap();
        let held = if eof {
            drop(input);
            None
        } else {
            Some(input)
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while watch.try_wait().unwrap().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the watch never finished (eof: {eof})"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(held);
    }

    /// The subprocess-heavy watch tests run one at a time, since sibling contention skews their wall-clock assumptions.
    #[cfg(unix)]
    static SUBPROCESS_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(unix)]
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        SUBPROCESS_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The watch's documented worst case to reap an orphan once the parent is
    /// gone: one liveness poll (1 s in these tests) plus the orphan-match loop
    /// (50 × 100 ms), with margin. A watch that does not reap is still caught.
    #[cfg(unix)]
    const REAP_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

    #[cfg(unix)]
    fn exited(child: &mut std::process::Child) -> bool {
        let deadline = std::time::Instant::now() + REAP_BOUND;
        loop {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// The watch stops only its own orphaned forks. A marked anvil-like process whose parent is another live process survives, and so does a fork that was withdrawn because it exited.
    #[cfg(unix)]
    #[test]
    fn the_watch_never_stops_a_strangers_fork() {
        let _serial = one_at_a_time();
        use std::io::BufRead as _;
        let alive = |pid: i32| unsafe { libc::kill(pid, 0) } == 0;
        // A stranger: a marked fork whose parent is a live process that is
        // not the watch's parent.
        let script = format!(
            "/bin/sh -c 'while :; do sleep 1; done' orbit-base-anvil {OUR_ANVIL_MARKER} 1000 & echo $!; wait"
        );
        let mut other_orbit = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut first = String::new();
        std::io::BufReader::new(other_orbit.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        let stranger: i32 = first.trim().parse().unwrap();
        let mut ours = stand_in_fork();
        let mut withdrawn = stand_in_fork();
        run_watch(
            &[
                ours.id().to_string(),
                stranger.to_string(),
                withdrawn.id().to_string(),
                format!("-{}", withdrawn.id()),
            ],
            true,
        );
        let ours_stopped = exited(&mut ours);
        let stranger_alive = alive(stranger);
        let withdrawn_stopped = exited(&mut withdrawn);
        for pid in [stranger, other_orbit.id() as i32] {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = other_orbit.wait();
        for child in [&mut ours, &mut withdrawn] {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(ours_stopped, "our orphaned fork is stopped");
        assert!(stranger_alive, "a stranger's fork survives");
        assert!(!withdrawn_stopped, "a withdrawn pid is never a target");
    }

    /// If another process held the write end, end of file would never come; the watch still acts within its liveness bound once the parent is gone.
    #[cfg(unix)]
    #[test]
    fn the_watch_acts_without_end_of_file_once_the_parent_is_gone() {
        let _serial = one_at_a_time();
        let mut ours = stand_in_fork();
        run_watch(&[ours.id().to_string()], false);
        let stopped = exited(&mut ours);
        let _ = ours.kill();
        let _ = ours.wait();
        assert!(stopped, "the fork is stopped within the liveness bound");
    }

    /// `health_check`'s `anvil_path` field renders a missing explicit path as before.
    #[test]
    fn a_missing_explicit_anvil_path_keeps_its_exact_text() {
        let mut s: Settings = toml::from_str("").unwrap();
        s.fork.anvil_path = Some("/definitely/not/here/anvil".into());
        assert_eq!(
            resolve_anvil_path(&s).unwrap_err().to_string(),
            "fork backend failed for chain `*` during binary-resolution (fork source: -): fork.anvil_path /definitely/not/here/anvil does not exist. Tune [fork] (timeout_ms/retries/retry_backoff_ms/compute_units_per_second), point fork.source_rpc_urls.* at a faster endpoint, or configure [tenderly] as the facts-sim backend"
        );
    }
}
