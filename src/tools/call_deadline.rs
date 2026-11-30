//! One deadline for a whole simulate/execute call.
//!
//! The inline feed-cache and NAV refreshes before evaluation are part of the
//! call's own deadline ([`EVALUATION_DEADLINE`](super::write_tools)),
//! best-effort, and the evaluation gets what is left, so the call always
//! answers in time.

use std::time::{Duration, Instant};

/// The time left of a tool call's deadline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CallDeadline {
    ends: Option<Instant>,
}

impl CallDeadline {
    /// A deadline `budget` from now.
    pub(crate) fn starting_now(budget: Duration) -> Self {
        Self {
            ends: Instant::now().checked_add(budget),
        }
    }

    /// What is left (zero once it has passed).
    pub(crate) fn remaining(&self) -> Duration {
        match self.ends {
            Some(ends) => ends.saturating_duration_since(Instant::now()),
            None => Duration::MAX,
        }
    }

    /// Best-effort work (an inline refresh): run it inside what is left, and
    /// abandon it when the deadline passes. `false`: it was abandoned.
    pub(crate) async fn best_effort(&self, work: impl std::future::Future<Output = ()>) -> bool {
        tokio::time::timeout(self.remaining(), work).await.is_ok()
    }
}

#[cfg(test)]
#[path = "call_deadline_tests.rs"]
mod tests;
