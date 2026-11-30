//! A Safe's reading taken in the background.
//!
//! Started when a Safe's setup is activated (its first reading, so the fleet's total is known
//! before the owner's first increase), and when a limit cannot be checked because a governed Safe
//! has never been read (the refusal says Orbit is reading it, so a reading must be running). Each
//! reading has the activation budget ([`super::ACTIVATION_SNAPSHOT_READ_TIMEOUT_S`]) and goes
//! through [`super::snapshot_governed_safes`]. A caller that waits less (the write path's
//! self-heal) stops waiting; the reading goes on, and a later caller joins it instead of starting
//! another one. Never takes `send_lock`; never fails its caller.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::FutureExt as _;

use crate::pipeline::PipelineCtx;

/// One reading's outcome, shared by everyone waiting for it: the per-Safe row
/// [`super::snapshot_governed_safes`] answers.
pub(crate) type Reading =
    futures::future::Shared<futures::future::BoxFuture<'static, serde_json::Value>>;

/// A reading is the same reading for the same Safe in the same ledger. The ledger is named by its
/// handle, so separate pipelines (and tests) never join each other's readings.
type Key = (usize, String);

struct Running {
    generation: u64,
    task: tokio::task::AbortHandle,
    reading: Reading,
}

static RUNNING: LazyLock<Mutex<BTreeMap<Key, Running>>> = LazyLock::new(Default::default);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn key(ctx: &PipelineCtx, safe: &str) -> Key {
    (
        Arc::as_ptr(&ctx.indexer) as *const () as usize,
        safe.to_string(),
    )
}

fn running() -> std::sync::MutexGuard<'static, BTreeMap<Key, Running>> {
    RUNNING.lock().unwrap_or_else(|p| p.into_inner())
}

/// Takes a finished reading out of [`RUNNING`], however its task ended (done, or dropped with its
/// runtime). Only its own entry: a newer reading of the same Safe is left alone.
struct Finished(Key, u64);

impl Drop for Finished {
    fn drop(&mut self) {
        let mut map = running();
        if map.get(&self.0).is_some_and(|r| r.generation == self.1) {
            map.remove(&self.0);
        }
    }
}

/// Start a background reading of each Safe, or join the one already running. Returns at once,
/// with each Safe's reading to wait on (or not: dropping it leaves the reading running).
pub(crate) fn start(ctx: &PipelineCtx, safes: &[String]) -> Vec<(String, Reading)> {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return safes
            .iter()
            .map(|safe| {
                let row = super::not_recorded_row(safe, "the read could not be started");
                (safe.clone(), futures::future::ready(row).boxed().shared())
            })
            .collect();
    };
    let mut map = running();
    safes
        .iter()
        .map(|safe| {
            let key = key(ctx, safe);
            if let Some(r) = map.get(&key).filter(|r| !r.task.is_finished()) {
                return (safe.clone(), r.reading.clone());
            }
            let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
            let (task_ctx, name, done) = (ctx.clone(), safe.clone(), key.clone());
            // The entry is removed from inside the task, so it is created there: a task dropped
            // before it ever ran leaves a finished handle behind, which the next start replaces.
            let task = runtime.spawn(async move {
                let _finished = Finished(done, generation);
                let rows = super::snapshot_governed_safes(
                    &task_ctx,
                    std::slice::from_ref(&name),
                    super::ACTIVATION_SNAPSHOT_READ_TIMEOUT_S,
                )
                .await;
                let row = rows.get(0).cloned().unwrap_or_else(|| {
                    super::not_recorded_row(&name, "the read could not be started")
                });
                if row["snapshot"] == "recorded" {
                    tracing::info!(safe = %name, "background reading recorded");
                } else {
                    tracing::warn!(safe = %name, reason = %row["reason"], "background reading not recorded; the write path reads it again when needed");
                }
                row
            });
            let abort = task.abort_handle();
            let owner = safe.clone();
            let reading = async move {
                task.await.unwrap_or_else(|_| {
                    super::not_recorded_row(&owner, "the read was stopped")
                })
            }
            .boxed()
            .shared();
            map.insert(
                key,
                Running {
                    generation,
                    task: abort,
                    reading: reading.clone(),
                },
            );
            (safe.clone(), reading)
        })
        .collect()
}

/// Wait up to `wait` for each reading: one row per Safe, as [`super::snapshot_governed_safes`]
/// answers. A reading still running past `wait` is reported as taking too long, and goes on.
pub(crate) async fn wait(readings: Vec<(String, Reading)>, wait: Duration) -> serde_json::Value {
    let rows = readings.into_iter().map(|(safe, reading)| async move {
        tokio::time::timeout(wait, reading)
            .await
            .unwrap_or_else(|_| super::not_recorded_row(&safe, "the read took too long"))
    });
    serde_json::Value::Array(futures::future::join_all(rows).await)
}

/// Whether a background reading of this Safe is running now.
#[cfg(test)]
pub(crate) fn in_flight(ctx: &PipelineCtx, safe: &str) -> bool {
    running()
        .get(&key(ctx, safe))
        .is_some_and(|r| !r.task.is_finished())
}

/// A Safe's setup was just activated: start its first reading when it has none yet (none at all,
/// or none with the accounting scale the limits need). Returns at once; `true` when a reading was
/// started or joined. A reading that fails is logged, and the write path's self-heal still applies.
pub(crate) fn after_activation(ctx: &PipelineCtx, safe: &str) -> bool {
    let read = matches!(
        ctx.indexer.lock().unwrap().latest_snapshot(safe),
        Ok(Some(row)) if row.nav_decimals.is_some()
    );
    if read {
        return false;
    }
    drop(start(ctx, &[safe.to_string()]));
    true
}

#[cfg(test)]
#[path = "first_reading_tests.rs"]
mod tests;
