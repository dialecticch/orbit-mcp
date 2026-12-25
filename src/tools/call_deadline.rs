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

/// Kept free at the end of a call that sent something: the receipt is looked for once more, the
/// network is asked about the transaction, and the answer still has to get out.
#[cfg(feature = "write")]
const ANSWER_RESERVE: Duration = Duration::from_secs(30);
/// A send is always waited for this long, however little of the call is left.
#[cfg(feature = "write")]
const SHORTEST_WAIT: Duration = Duration::from_secs(5);

#[cfg(feature = "write")]
tokio::task_local! {
    static CALL: CallDeadline;
}

/// Runs `work` as part of the call that ends at `deadline`, so a wait inside it can stop in time.
#[cfg(feature = "write")]
pub(crate) async fn within<F: std::future::Future>(deadline: CallDeadline, work: F) -> F::Output {
    CALL.scope(deadline, work).await
}

/// How long a receipt may be waited for: `longest`, or less when the call around it ends sooner.
/// Outside a call (the owner page, the review loop) it is `longest`.
#[cfg(feature = "write")]
pub(crate) fn receipt_wait(longest: Duration) -> Duration {
    CALL.try_with(|d| {
        d.remaining()
            .saturating_sub(ANSWER_RESERVE)
            .max(SHORTEST_WAIT)
            .min(longest)
    })
    .unwrap_or(longest)
}

#[cfg(test)]
#[path = "call_deadline_tests.rs"]
mod tests;
