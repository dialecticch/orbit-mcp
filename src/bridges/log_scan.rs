//! Bounded log-range negotiation. Only successful windows advance a checkpoint.
use alloy::{
    providers::Provider,
    rpc::types::{Filter, Log},
};
use std::time::{Duration, Instant};

pub(super) struct Scan {
    window: u64,
    requests: usize,
    started: Instant,
}
impl Scan {
    pub(super) fn new(window: u64) -> Self {
        Self {
            window: window.max(1),
            requests: 0,
            started: Instant::now(),
        }
    }
    pub(super) fn end(&mut self, cursor: u64, head: u64) -> Option<u64> {
        if cursor > head || self.requests >= 64 || self.started.elapsed() >= Duration::from_secs(20)
        {
            return None;
        }
        self.requests += 1;
        Some(cursor.saturating_add(self.window - 1).min(head))
    }
    pub(super) fn window(&self) -> u64 {
        self.window
    }
    pub(super) fn retry_smaller(&mut self, error: &str) -> bool {
        // The window floor is this scanner's own backoff policy (a window already at 1 needs a
        // later poll, not more immediate requests), so it is checked first and unconditionally.
        if self.window == 1 {
            return false;
        }
        // Range-too-large / result-limit vs. everything else (rate limits, an unauthenticated
        // endpoint, a dead transport, ...) is classified by the same shared check
        // `makinax::ext::read_module_events` uses for its own RPC errors.
        let range_limit = makinax::ext::is_range_error(error);
        if range_limit {
            self.window = (self.window / 2).max(1);
        }
        range_limit
    }
}
/// One log read gets the chain transport's own per-request limit (makinax
/// `chain::http_client`, 30 s), the same limit every other chain read in Orbit has
/// (`indexer::sync_stuck`). No number of Orbit's own.
pub(super) const LOG_READ_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn read(
    provider: &crate::chain::RootProvider,
    filter: &Filter,
) -> Result<Vec<Log>, String> {
    tokio::time::timeout(LOG_READ_TIMEOUT, provider.get_logs(filter))
        .await
        .map_err(|_| "Log read timed out".to_string())?
        .map_err(|e| e.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrictive_provider_retries_same_start_then_advances_without_gaps() {
        let mut scan = Scan::new(1000);
        let mut cursor = 100;
        let mut covered = Vec::new();
        while let Some(end) = scan.end(cursor, 160) {
            if end - cursor + 1 > 10 {
                assert!(scan.retry_smaller("maximum block range is 10"));
                continue;
            }
            covered.extend(cursor..=end);
            cursor = end + 1;
        }
        assert_eq!(covered, (100..=160).collect::<Vec<_>>());
    }
    #[test]
    fn limits_requests_and_never_retries_rate_or_transport_errors() {
        let mut scan = Scan::new(1);
        let mut cursor = 0;
        while let Some(end) = scan.end(cursor, 1000) {
            cursor = end + 1;
        }
        assert_eq!(cursor, 64);
        for error in [
            "429 rate limit",
            "too many requests",
            "Unauthorized",
            "connection refused",
            "Log read timed out",
        ] {
            assert!(!Scan::new(1000).retry_smaller(error));
        }
        assert!(!scan.retry_smaller("maximum block range"));
    }
    #[test]
    fn handles_terminal_block_without_overflow() {
        assert_eq!(Scan::new(u64::MAX).end(u64::MAX, u64::MAX), Some(u64::MAX));
    }
}
