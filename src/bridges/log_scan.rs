//! Bounded log-range negotiation. Only successful windows advance a checkpoint.
use alloy::{
    providers::Provider,
    rpc::types::{Filter, Log},
};
use std::time::{Duration, Instant};

/// One pass over a block range, in steps the connection answers.
///
/// Two sizes, because a refusal says one of two things. `window` is what the connection is known to
/// allow and what callers save. `step` is what this pass asks. A range that is too large lowers both.
/// A range past the newest block of the server that answered lowers only the step: the size was
/// never the problem, and the next pass starts from the saved window again.
///
/// Every answered full step doubles the step, up to the configured size, so a saved window of 1 is
/// back to normal within one pass. Only a size that was answered is saved. If the larger step is
/// refused, for whatever reason, the pass goes on with the last size that worked and doesn't grow
/// again; a rate limit ends the pass as always.
pub(super) struct Scan {
    window: u64,
    step: u64,
    max: u64,
    asked: u64,
    at_head: bool,
    refused: bool,
    /// The server that answers was behind the head in this pass.
    behind: bool,
    requests: usize,
    started: Instant,
}
impl Scan {
    /// `saved` is the window an earlier pass learned, `max` the configured size.
    pub(super) fn new(saved: Option<u64>, max: u64) -> Self {
        let max = max.max(1);
        let window = saved.unwrap_or(max).clamp(1, max);
        Self {
            window,
            step: window,
            max,
            asked: 0,
            at_head: false,
            refused: false,
            behind: false,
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
        let to = cursor.saturating_add(self.step - 1).min(head);
        self.asked = (to - cursor).saturating_add(1);
        self.at_head = to == head;
        Some(to)
    }
    /// The window to save for the next pass.
    pub(super) fn window(&self) -> u64 {
        self.window
    }
    /// The range just asked was answered. A read that ended at the head says nothing about larger
    /// ranges, so only a full step counts. True when the window to save changed.
    pub(super) fn answered(&mut self) -> bool {
        if self.refused || self.asked < self.step || self.at_head {
            return false;
        }
        let before = self.window;
        self.window = self.window.max(self.asked);
        self.step = self.step.saturating_mul(2).min(self.max);
        self.window != before
    }
    pub(super) fn retry_smaller(&mut self, error: &str) -> bool {
        // One block can't be too many: whatever the text says, a smaller range doesn't exist.
        if self.asked <= 1 {
            return false;
        }
        // Range-too-large / result-limit vs. everything else (rate limits, an unauthenticated
        // endpoint, a dead transport, ...) is classified by the same shared check
        // `makinax::ext::read_module_events` uses for its own RPC errors.
        let grown = self.asked > self.window;
        if !makinax::ext::is_range_error(error) && (!grown || is_rate_limit(error)) {
            return false;
        }
        let past_head = match past_the_newest_block(error) {
            Position::Yes => true,
            // Only trusted for a range that ends at the head, and for the rest of that pass.
            Position::Maybe => self.at_head || self.behind,
            Position::No => false,
        };
        self.behind |= past_head;
        self.step = if grown { self.window } else { self.asked / 2 };
        tracing::info!(
            asked = self.asked,
            step = self.step,
            past_head,
            error = %crate::redact::url(error),
            "log search: the connection refused this block range; asking for a smaller one"
        );
        if !past_head {
            self.window = self.step;
        }
        self.refused = true;
        true
    }
}

fn is_rate_limit(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    ["429", "rate limit", "too many requests", "request limit"]
        .iter()
        .any(|text| e.contains(text))
}

/// Whether a refusal is about where the range lies, not how large it is: past the newest block of
/// the server that answered (two servers behind one address can be a few blocks apart).
enum Position {
    Yes,
    Maybe,
    No,
}

fn past_the_newest_block(error: &str) -> Position {
    let e = error.to_ascii_lowercase();
    if e.contains("beyond current head") || e.contains("beyond the current head") {
        Position::Yes
    } else if e.contains("invalid block range") {
        Position::Maybe
    } else {
        Position::No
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
        let mut scan = Scan::new(None, 1000);
        let mut cursor = 100;
        let mut covered = Vec::new();
        while let Some(end) = scan.end(cursor, 160) {
            if end - cursor + 1 > 10 {
                assert!(scan.retry_smaller("maximum block range is 10"));
                continue;
            }
            scan.answered();
            covered.extend(cursor..=end);
            cursor = end + 1;
        }
        assert_eq!(covered, (100..=160).collect::<Vec<_>>());
    }
    #[test]
    fn limits_requests_and_never_retries_rate_or_transport_errors() {
        let mut scan = Scan::new(Some(1), 1);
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
            let mut scan = Scan::new(None, 1000);
            scan.end(0, 5000);
            assert!(!scan.retry_smaller(error));
            assert_eq!(scan.window(), 1000);
        }
        assert!(!scan.retry_smaller("maximum block range"));
    }
    #[test]
    fn handles_terminal_block_without_overflow() {
        assert_eq!(
            Scan::new(None, u64::MAX).end(u64::MAX, u64::MAX),
            Some(u64::MAX)
        );
    }

    /// Runs one pass against a server that answers at most `limit` blocks: the blocks it covered
    /// and the requests it took.
    fn pass(scan: &mut Scan, from: u64, head: u64, limit: u64, text: &str) -> (u64, usize) {
        let mut cursor = from;
        while let Some(end) = scan.end(cursor, head) {
            if end - cursor + 1 > limit {
                if scan.retry_smaller(text) {
                    continue;
                }
                break;
            }
            scan.answered();
            cursor = end + 1;
        }
        (cursor - from, scan.requests)
    }

    /// What HyperEVM's public server answers when asked for the newest block before it has it.
    /// The text names a range, but one block can't be too many.
    #[test]
    fn invalid_block_range_for_a_single_block_never_shrinks_the_window() {
        let mut scan = Scan::new(None, 10_000);
        assert_eq!(scan.end(48_615_246, 48_615_246), Some(48_615_246));
        assert!(!scan.retry_smaller(
            "server returned an error response: error code -32602: invalid block range"
        ));
        assert_eq!(scan.window(), 10_000);
    }

    /// A server a few blocks behind the head refuses the end of the range. The pass reads what is
    /// there; the saved window stays.
    #[test]
    fn a_server_behind_the_head_never_shrinks_the_saved_window() {
        for text in [
            "error code -32602: invalid block range",
            "block range extends beyond current head block: requested 160, head 157",
        ] {
            let mut scan = Scan::new(None, 10_000);
            let (mut cursor, mut last) = (100, None);
            while let Some(end) = scan.end(cursor, 160) {
                if end > 157 {
                    if scan.retry_smaller(text) {
                        continue;
                    }
                    break;
                }
                scan.answered();
                last = Some(end);
                cursor = end + 1;
            }
            assert_eq!(last, Some(157), "{text}");
            assert_eq!(scan.window(), 10_000, "{text}");
        }
    }

    /// The same words about a range in the middle of the chain are about its size.
    #[test]
    fn the_same_text_away_from_the_head_shrinks_the_window() {
        let mut scan = Scan::new(None, 10_000);
        scan.end(0, 1_000_000);
        assert!(scan.retry_smaller("invalid block range"));
        assert_eq!(scan.window(), 5_000);
    }

    /// A range that really is too large still shrinks the step, and the smaller one is saved.
    #[test]
    fn a_range_that_is_too_large_still_shrinks_the_saved_window() {
        for head in [9_999, 1_000_000] {
            let mut scan = Scan::new(None, 10_000);
            scan.end(0, head);
            assert!(scan.retry_smaller("query exceeds max block range 1000"));
            assert_eq!(scan.window(), 5_000);
            assert_eq!(scan.end(0, head), Some(4_999));
        }
    }

    /// An install whose window was saved as 1 heals by itself. Quiet HyperEVM makes about 60 blocks
    /// between passes: 60 requests a pass before, then 6, 3 and 2.
    #[test]
    fn a_saved_window_of_one_grows_back_and_a_quiet_pass_costs_two_requests() {
        let (mut saved, mut from) = (1, 0);
        for requests in [6, 3, 2, 2] {
            let mut scan = Scan::new(Some(saved), 10_000);
            assert_eq!(pass(&mut scan, from, from + 59, 10_000, ""), (60, requests));
            (saved, from) = (scan.window(), from + 60);
        }
        // Far behind, the configured size is reached within the first pass.
        let mut behind = Scan::new(Some(1), 10_000);
        let (covered, requests) = pass(&mut behind, 0, 5_500_000, 10_000, "");
        assert_eq!(behind.window(), 10_000);
        assert_eq!(requests, 64);
        assert_eq!(covered, 516_383, "14 growing steps, then 50 full ones");
    }

    /// A connection that allows 1,000 blocks and never says so: over many passes the step grows from
    /// 1, stays useful, and at most a few requests a pass are refused.
    #[test]
    fn an_unnamed_limit_is_not_run_into_over_and_over() {
        let (mut saved, mut from) = (1, 0);
        for round in 0..20 {
            let mut scan = Scan::new(Some(saved), 10_000);
            let mut refused = 0;
            while let Some(end) = scan.end(from, 5_500_000) {
                if end - from + 1 > 1_000 {
                    refused += 1;
                    assert!(scan.retry_smaller("block range is too large"));
                    continue;
                }
                scan.answered();
                from = end + 1;
            }
            assert_eq!(scan.requests, 64);
            assert_eq!(refused, 1, "round {round}");
            saved = scan.window();
            assert_eq!(saved, 512, "round {round}");
        }
        assert!(from > 600_000, "{from}");
    }

    /// A connection that refuses larger ranges with words that say nothing about ranges: only a
    /// size that was answered is ever saved, and every pass moves on.
    #[test]
    fn a_step_nobody_answered_is_never_saved() {
        for text in ["403 Forbidden", "Log read timed out", "429 rate limit"] {
            let (mut saved, mut from) = (1, 0);
            for round in 0..6 {
                let mut scan = Scan::new(Some(saved), 10_000);
                let (covered, _) = pass(&mut scan, from, 1_000_000, 16, text);
                assert!(covered >= 16, "{text}, round {round}: {covered}");
                assert_eq!(scan.window(), 16, "{text}, round {round}");
                (saved, from) = (scan.window(), from + covered);
            }
            // All but a rate limit go on with the size that worked, within the same pass.
            assert_eq!(from > 5_000, !text.contains("429"), "{text}: {from}");
        }
    }
}
