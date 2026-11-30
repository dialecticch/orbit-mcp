//! Session-scoped cache for SATISFIED setup checks.
//!
//! Every simulate and every execute re-probes its gate set, and a full
//! `verify_setup` takes ~170-210 sequential reads. This cuts the reads, but
//! only in the one direction where being wrong is harmless.
//!
//! THE ASYMMETRY IS THE WHOLE DESIGN.
//!
//! - **A satisfied requirement is cached.** These facts change only when an
//!   owner, the curator, or Makina sends a transaction. A stale "satisfied"
//!   means an action proceeds to a simulation and, if the requirement really did
//!   disappear, the on-chain revert catches it — the same backstop the gate
//!   already relies on for `unverified`.
//! - **A MISSING requirement is NEVER cached.** Not for a second. An operator
//!   who fixes a gap in the Safe UI — outside Orbit's view, which is the
//!   normal way these get fixed — must see the next action succeed immediately.
//!   Caching a miss would make Orbit insist a requirement is unmet after it
//!   was met, and the operator has no way to know they must wait. That failure
//!   mode is worse than every read this cache saves.
//! - **`Unverified` is never cached either.** It is not an answer.
//!
//! Invalidated whenever Orbit itself executes anything, because Orbit's own
//! transactions are exactly the ones that can change these facts under it.
//! `verify_setup` bypasses the cache entirely: it is the troubleshooting tool,
//! and a troubleshooting tool that reads its own memory is useless.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::setup::{Check, CheckStatus};

/// How long a satisfied answer stays good.
///
/// 90 seconds: long enough that a simulate→execute pair and the retries around
/// it read the chain once, short enough that a human doing something in the Safe
/// UI does not out-wait it while wondering why nothing changed. These facts move
/// only by transaction, so the bound is about human patience, not about
/// volatility.
pub const TTL: Duration = Duration::from_secs(90);

struct Entry {
    check: Check,
    at: Instant,
}

/// Keyed by `(chain id, requirement label)`. The label carries the full
/// requirement identity — including the bridge lane, so two lanes
/// of one package cannot share an entry.
#[derive(Default)]
pub struct VerificationCache {
    inner: Mutex<HashMap<(u64, String), Entry>>,
    /// Every hit and miss, for the cost line `verify_setup` prints.
    hits: Mutex<(u64, u64)>,
}

impl VerificationCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// A cached SATISFIED check for this requirement, if one is still fresh.
    pub fn get(&self, chain_id: u64, label: &str) -> Option<Check> {
        let mut map = self.inner.lock().expect("cache mutex");
        let key = (chain_id, label.to_string());
        let hit = match map.get(&key) {
            Some(e) if e.at.elapsed() < TTL => Some(e.check.clone()),
            Some(_) => {
                map.remove(&key);
                None
            }
            None => None,
        };
        let mut h = self.hits.lock().expect("hits mutex");
        if hit.is_some() {
            h.0 += 1;
        } else {
            h.1 += 1;
        }
        hit
    }

    /// Remember a check — SILENTLY IGNORED unless it is `Ok`.
    ///
    /// The filter lives here rather than at the call sites so that adding a new
    /// caller cannot accidentally cache a miss. There is no `put_any`.
    pub fn put(&self, chain_id: u64, check: &Check) {
        if check.status != CheckStatus::Ok {
            return;
        }
        self.inner.lock().expect("cache mutex").insert(
            (chain_id, check.requirement.clone()),
            Entry {
                check: check.clone(),
                at: Instant::now(),
            },
        );
    }

    /// Drop everything. Called when Orbit executes — its own transactions are
    /// the ones most likely to have changed these facts — and after ingesting a
    /// setup batch.
    pub fn invalidate_all(&self) {
        self.inner.lock().expect("cache mutex").clear();
    }

    /// `(hits, misses)` since the process started.
    pub fn counters(&self) -> (u64, u64) {
        *self.hits.lock().expect("hits mutex")
    }

    pub fn len(&self) -> usize {
        self.inner.lock().expect("cache mutex").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{Check, CheckStatus, Fix, Fixer};

    fn check(label: &str, status: CheckStatus) -> Check {
        Check {
            requirement: label.to_string(),
            status,
            detail: "d".into(),
            fix: (status == CheckStatus::Missing).then(|| Fix {
                owner: Fixer::SafeOwner,
                action: "a".into(),
                params: serde_json::json!({}),
                where_: "config.toml".into(),
            }),
            out_of_scope: None,
        }
    }

    /// THE RULE. A missing requirement is never cached, so an operator who fixes
    /// a gap in the Safe UI — outside Orbit's view — is never told to wait.
    #[test]
    fn a_missing_requirement_is_never_cached() {
        let c = VerificationCache::new();
        c.put(1, &check("feed_route:0xabc", CheckStatus::Missing));
        c.put(1, &check("feed_route:0xdef", CheckStatus::Unverified));
        assert!(c.is_empty(), "only satisfied checks may be remembered");
        assert!(c.get(1, "feed_route:0xabc").is_none());

        c.put(1, &check("feed_route:0xabc", CheckStatus::Ok));
        assert_eq!(c.len(), 1);
        assert_eq!(
            c.get(1, "feed_route:0xabc").map(|x| x.status),
            Some(CheckStatus::Ok)
        );
    }

    /// A satisfied answer for chain 1 is not an answer for chain 8453. The same
    /// requirement label exists on both chains and means different things.
    #[test]
    fn the_chain_is_part_of_the_key() {
        let c = VerificationCache::new();
        c.put(1, &check("bridge_encoder:1", CheckStatus::Ok));
        assert!(c.get(1, "bridge_encoder:1").is_some());
        assert!(
            c.get(8453, "bridge_encoder:1").is_none(),
            "a mainnet answer must never satisfy a Base check"
        );
    }

    /// Orbit's own execution is the event most likely to have changed a setup
    /// fact, so it drops everything.
    #[test]
    fn executing_invalidates_everything() {
        let c = VerificationCache::new();
        c.put(1, &check("a", CheckStatus::Ok));
        c.put(1, &check("b", CheckStatus::Ok));
        assert_eq!(c.len(), 2);
        c.invalidate_all();
        assert!(c.is_empty());
    }

    #[test]
    fn counters_track_both_sides() {
        let c = VerificationCache::new();
        c.put(1, &check("a", CheckStatus::Ok));
        let _ = c.get(1, "a");
        let _ = c.get(1, "missing-entry");
        assert_eq!(c.counters(), (1, 1));
    }
}
