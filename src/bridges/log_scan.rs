//! Bounded log-range negotiation. Only successful windows advance a checkpoint.
use alloy::{
    providers::Provider,
    rpc::types::{Filter, Log},
};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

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
/// again. The refused request doesn't count towards the pass, and later passes leave that size alone
/// for a while ([`LargerSteps`]). A rate limit on a size that worked ends the pass as always.
pub(super) struct Scan {
    window: u64,
    step: u64,
    max: u64,
    asked: u64,
    at_head: bool,
    refused: bool,
    /// Something was answered in this pass.
    any_answer: bool,
    /// The server that answers was behind the head in this pass.
    behind: bool,
    requests: usize,
    started: Instant,
    asked_at: Instant,
    /// Whose refusals to remember between passes; `None` remembers nothing.
    connection: Option<String>,
    /// What was known about the connection before the larger step now asked.
    before: Option<LargerSteps>,
}

/// What larger steps showed about one connection. Some connections refuse them every time, and each
/// refusal costs several requests and a slower pace after it, so a refused size is asked again only
/// after [`FIRST_WAIT`], then twice as long each time, up to [`LONGEST_WAIT`]. Forgotten once that
/// size is answered. Kept in memory only.
#[derive(Clone, Copy)]
struct LargerSteps {
    /// The smallest size that was refused, or whose answer never came.
    refused: u64,
    /// No size from `refused` up is tried before this.
    until: Instant,
    times: u32,
    /// The smallest size that was reached by trying a larger step.
    reached: u64,
}
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(3600);
static LARGER_STEPS: LazyLock<Mutex<HashMap<String, LargerSteps>>> =
    LazyLock::new(Default::default);

fn larger_steps() -> std::sync::MutexGuard<'static, HashMap<String, LargerSteps>> {
    LARGER_STEPS.lock().unwrap_or_else(|e| e.into_inner())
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
            any_answer: false,
            behind: false,
            requests: 0,
            started: Instant::now(),
            asked_at: Instant::now(),
            connection: None,
            before: None,
        }
    }
    /// Remembers refused larger steps for these endpoints. The URLs can carry keys: they are a key
    /// in memory only and never logged.
    pub(super) fn on(mut self, endpoints: Option<&[String]>) -> Self {
        self.connection = endpoints.map(|urls| urls.join(","));
        self
    }
    fn known(&self) -> Option<LargerSteps> {
        larger_steps().get(self.connection.as_ref()?).copied()
    }
    fn remember(&self, known: Option<LargerSteps>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        match known {
            Some(known) => larger_steps().insert(connection, known),
            None => larger_steps().remove(&connection),
        };
    }
    /// Counted as refused before the answer: a pass that is cut off while it waits must not ask
    /// again next time. An answer takes it back.
    fn larger_step_asked(&mut self) {
        self.before = self.known();
        let times = self.before.map_or(0, |k| k.times);
        let wait = FIRST_WAIT
            .saturating_mul(1u32.checked_shl(times).unwrap_or(u32::MAX))
            .min(LONGEST_WAIT);
        self.remember(Some(LargerSteps {
            refused: self.before.map_or(u64::MAX, |k| k.refused).min(self.asked),
            until: Instant::now() + wait,
            times: times.saturating_add(1),
            reached: self.before.map_or(u64::MAX, |k| k.reached),
        }));
    }
    fn larger_step_answered(&self) {
        if self.asked >= self.max {
            return self.remember(None);
        }
        let mut known = self.before.unwrap_or(LargerSteps {
            refused: u64::MAX,
            until: Instant::now(),
            times: 0,
            reached: u64::MAX,
        });
        if self.asked >= known.refused {
            // The refusal was not about the size.
            known.refused = u64::MAX;
            known.times = 0;
        }
        known.reached = known.reached.min(self.asked);
        self.remember(Some(known));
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
        self.asked_at = Instant::now();
        if self.asked > self.window {
            self.larger_step_asked();
        }
        Some(to)
    }
    /// The window to save for the next pass.
    pub(super) fn window(&self) -> u64 {
        self.window
    }
    /// The range just asked was answered. A read that ended at the head says nothing about larger
    /// ranges, so only a full step counts. True when the window to save changed.
    pub(super) fn answered(&mut self) -> bool {
        self.any_answer = true;
        if self.asked > self.window {
            self.larger_step_answered();
        }
        if self.refused || self.asked < self.step || self.at_head {
            return false;
        }
        let before = self.window;
        self.window = self.window.max(self.asked);
        let larger = self.step.saturating_mul(2).min(self.max);
        let wait = |k: LargerSteps| larger >= k.refused && Instant::now() < k.until;
        if !self.known().is_some_and(wait) {
            self.step = larger;
        }
        self.window != before
    }
    fn is_past_head(&self, error: &str) -> bool {
        match past_the_newest_block(error) {
            Position::Yes => true,
            // Only trusted for a range that ends at the head, and for the rest of that pass.
            Position::Maybe => self.at_head || self.behind,
            Position::No => false,
        }
    }
    /// The window to save when a read ended the pass. Normally the same as before. But when nothing
    /// was answered in the pass, the size itself may be what the connection doesn't answer, whether
    /// it says so, says something else or stays silent, and the same size would fail every time: the
    /// next pass starts much smaller, because failed passes are minutes apart. If the size was not
    /// the reason (the connection was down, say), it grows back within one pass. A refusal about the
    /// newest block is never about the size.
    pub(super) fn window_after(&self, error: &str) -> u64 {
        if self.any_answer || self.is_past_head(error) {
            return self.window;
        }
        if self.asked < self.window {
            // A short read up to the head: the saved size wasn't asked, so go on from this one.
            return self.asked;
        }
        (self.asked / 32).max(1)
    }
    pub(super) fn retry_smaller(&mut self, error: &str) -> bool {
        // One block can't be too many: whatever the text says, a smaller range doesn't exist.
        if self.asked <= 1 {
            return false;
        }
        // Range-too-large / result-limit vs. everything else (rate limits, an unauthenticated
        // endpoint, a dead transport, ...) is classified by the same shared check
        // `makinax::ext::read_module_events` uses for its own RPC errors.
        // A larger step than the one that worked is given up whatever the text says: some
        // connections answer a range they find too large with "too many requests". The same goes,
        // once a pass, for a size that only trying larger steps led to: servers behind one address
        // can differ. A real rate limit refuses the smaller range too, and that ends the pass.
        let grown = self.asked > self.window;
        let grew_earlier = !self.refused && self.known().is_some_and(|k| self.asked >= k.reached);
        if !makinax::ext::is_range_error(error) && !grown && !grew_earlier {
            return false;
        }
        let past_head = self.is_past_head(error);
        self.behind |= past_head;
        if grown {
            // Trying a larger step never makes the pass itself shorter.
            self.requests -= 1;
            self.started += self.asked_at.elapsed();
            if past_head {
                self.remember(self.before);
            }
        }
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

/// The error of a log read that got no answer in time.
pub(super) const NO_ANSWER: &str = "Log read timed out";

pub(super) async fn read(
    provider: &crate::chain::RootProvider,
    filter: &Filter,
) -> Result<Vec<Log>, String> {
    tokio::time::timeout(LOG_READ_TIMEOUT, provider.get_logs(filter))
        .await
        .map_err(|_| NO_ANSWER.to_string())?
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
            // Every pass goes on with the size that worked.
            assert!(from > 5_000, "{text}: {from}");
        }
    }

    /// The refusals a public Base server gives a range of 76 blocks while it answers 38.
    const REFUSALS: [&str; 3] = [
        r#"HTTP error 429 with body: {"jsonrpc":"2.0","id":19,"error":{"code":-32011,"message":"request limit reached"}}"#,
        r#"HTTP error 403 with body: {"jsonrpc":"2.0","error":{"code":-32602,"message":"Archive requests require a personal token"},"id":106}"#,
        "Log read timed out",
    ];

    fn connection(name: &str) -> [String; 1] {
        [format!("http://{name}.invalid")]
    }
    fn wait_is_over(connection: &[String]) {
        if let Some(known) = larger_steps().get_mut(&connection.join(",")) {
            known.until = Instant::now();
        }
    }

    /// The main condition: where every larger range is refused, each pass covers what 0.1.18
    /// covered (64 requests of the saved size), also in the passes that try the larger size.
    #[test]
    fn a_connection_that_always_refuses_the_larger_step_is_as_fast_as_before() {
        for (n, text) in REFUSALS.into_iter().enumerate() {
            let urls = connection(&format!("always-{n}"));
            let (mut saved, mut from, mut tries) = (38, 0, 0);
            for round in 0..40 {
                if round % 10 == 9 {
                    wait_is_over(&urls);
                }
                let start = from;
                let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
                while let Some(end) = scan.end(from, 5_500_000) {
                    if end - from + 1 > 38 {
                        tries += 1;
                        assert!(scan.retry_smaller(text), "{text}, round {round}");
                        continue;
                    }
                    scan.answered();
                    from = end + 1;
                }
                saved = scan.window();
                assert_eq!(saved, 38, "{text}, round {round}");
                assert_eq!(from - start, 64 * 38, "{text}, round {round}");
            }
            assert_eq!(tries, 5, "{text}: once, then once after each wait");
        }
    }

    /// The same over HTTP, through the connection layer with its own retries: the larger range costs
    /// one bounded round of requests, and the next pass doesn't ask it at all.
    #[tokio::test]
    async fn a_larger_range_answered_with_429_is_asked_once_not_every_pass() {
        use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        let asked = Arc::new(Mutex::new(Vec::<u64>::new()));
        let seen = asked.clone();
        let app = Router::new().route(
            "/",
            post(move |Json(request): Json<Value>| {
                let seen = seen.clone();
                async move {
                    assert_eq!(request["method"], "eth_getLogs");
                    let block = |k: &str| {
                        let hex = request["params"][0][k].as_str().unwrap();
                        u64::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap()
                    };
                    let size = block("toBlock") - block("fromBlock") + 1;
                    seen.lock().unwrap().push(size);
                    let id = &request["id"];
                    if size > 38 {
                        let error = json!({"code": -32011, "message": "request limit reached"});
                        let body = json!({"jsonrpc": "2.0", "id": id, "error": error});
                        return (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
                    }
                    Json(json!({"jsonrpc": "2.0", "id": id, "result": []})).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_client(crate::chain::pacing::timed_client(url.parse().unwrap()))
            .erased();
        let urls = [url];
        let retries = crate::chain::pacing::MAX_RETRIES as usize;
        for larger in [1 + retries, 0] {
            asked.lock().unwrap().clear();
            let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
            let mut from = 0;
            while let Some(to) = scan.end(from, 5_500_000) {
                let filter = Filter::new().from_block(from).to_block(to);
                match read(&provider, &filter).await {
                    Ok(_) => {
                        scan.answered();
                        from = to + 1;
                    }
                    Err(e) => assert!(scan.retry_smaller(&e), "{e}"),
                }
            }
            assert_eq!(from, 64 * 38);
            let asked = asked.lock().unwrap().clone();
            assert_eq!(asked.iter().filter(|s| **s > 38).count(), larger);
            assert_eq!(asked.len(), 64 + larger);
        }
        server.abort();
    }

    /// A real rate limit refuses the smaller range too: one more request, then the pass ends.
    #[test]
    fn a_rate_limit_on_everything_ends_the_pass_after_one_more_request() {
        let urls = connection("busy");
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        assert_eq!(scan.end(0, 1_000_000), Some(37));
        scan.answered();
        assert_eq!(scan.end(38, 1_000_000), Some(113));
        assert!(scan.retry_smaller(REFUSALS[0]));
        assert_eq!(scan.end(38, 1_000_000), Some(75));
        assert!(!scan.retry_smaller(REFUSALS[0]));
        assert_eq!(scan.window(), 38);
        // The next pass asks once and stops.
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        assert_eq!(scan.end(38, 1_000_000), Some(75));
        assert!(!scan.retry_smaller(REFUSALS[0]));
    }

    /// Once the connection answers larger ranges again, the search is back at full size in the
    /// first pass after the wait, and nothing is remembered.
    #[test]
    fn a_connection_that_recovers_gets_full_steps_again() {
        let urls = connection("recovers");
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        assert_eq!(pass(&mut scan, 0, 5_500_000, 38, REFUSALS[0]).0, 64 * 38);
        // Within the wait the larger size isn't asked, even though it would be answered.
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        assert_eq!(pass(&mut scan, 0, 5_500_000, 10_000, "").0, 64 * 38);
        wait_is_over(&urls);
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        assert!(pass(&mut scan, 0, 5_500_000, 10_000, "").0 > 500_000);
        assert_eq!(scan.window(), 10_000);
        assert!(!larger_steps().contains_key(&urls.join(",")));
    }

    /// The waits get longer, up to an hour.
    #[test]
    fn the_wait_doubles_up_to_an_hour() {
        let urls = connection("waits");
        for minutes in [1, 2, 4, 8, 16, 32, 60, 60] {
            wait_is_over(&urls);
            let before = Instant::now();
            let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
            pass(&mut scan, 0, 5_500_000, 38, REFUSALS[0]);
            let wait = larger_steps()[&urls.join(",")].until - before;
            let expected = Duration::from_secs(minutes * 60);
            assert!(
                wait >= expected && wait < expected + Duration::from_secs(30),
                "{minutes}: {wait:?}"
            );
        }
    }

    /// The caller's time limit can cut a pass off while the larger step is unanswered.
    #[test]
    fn a_larger_step_that_was_cut_off_is_not_asked_again_at_once() {
        let urls = connection("cut-off");
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        scan.end(0, 1_000_000);
        scan.answered();
        assert_eq!(scan.end(38, 1_000_000), Some(113));
        drop(scan);
        let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
        assert_eq!(pass(&mut scan, 38, 1_000_000, 38, "").0, 64 * 38);
    }

    /// Servers behind one address can differ: a size answered once and then refused again goes back
    /// to the smaller one instead of ending every pass.
    #[test]
    fn a_size_that_is_refused_again_goes_back_to_the_smaller_one() {
        for refused_first in [true, false] {
            let urls = connection(&format!("differs-{refused_first}"));
            if refused_first {
                let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
                pass(&mut scan, 0, 5_500_000, 38, REFUSALS[0]);
                wait_is_over(&urls);
            }
            let mut scan = Scan::new(Some(38), 10_000).on(Some(&urls));
            pass(&mut scan, 0, 5_500_000, 76, REFUSALS[0]);
            assert_eq!(scan.window(), 76);
            let mut scan = Scan::new(Some(76), 10_000).on(Some(&urls));
            assert_eq!(
                pass(&mut scan, 0, 5_500_000, 38, REFUSALS[0]).0,
                63 * 38,
                "refused first: {refused_first}"
            );
            assert_eq!(scan.window(), 38);
        }
    }

    /// A rate limit that happened to hit a small step says nothing about that size: once it is
    /// answered, a later refusal of a large step holds back only the large ones.
    #[test]
    fn a_chance_refusal_of_a_small_step_does_not_hold_back_later_growth() {
        let urls = connection("chance");
        let mut scan = Scan::new(Some(1), 10_000).on(Some(&urls));
        assert_eq!(pass(&mut scan, 0, 5_500_000, 1, REFUSALS[0]).0, 64);
        wait_is_over(&urls);
        let mut scan = Scan::new(Some(1), 10_000).on(Some(&urls));
        pass(&mut scan, 0, 5_500_000, 5_000, REFUSALS[0]);
        assert_eq!(scan.window(), 4_096);
        let known = larger_steps()[&urls.join(",")];
        assert_eq!((known.refused, known.times), (8_192, 1));
        // Within that wait, a search whose window became small grows again at once.
        let mut scan = Scan::new(Some(1), 10_000).on(Some(&urls));
        pass(&mut scan, 0, 5_500_000, 5_000, REFUSALS[0]);
        assert_eq!(scan.window(), 4_096);
    }

    /// Two searches use one connection at the same time: one is refused the larger step while the
    /// other gets its answer. Neither pass ends early and neither skips a block.
    #[test]
    fn two_searches_on_one_connection_do_not_disturb_each_other() {
        let urls = connection("shared");
        let new = || Scan::new(Some(38), 10_000).on(Some(&urls));
        // The scan, the size its server answers, its position, and whether the pass is over.
        let mut searches = [(new(), 38, 0, false), (new(), 76, 0, false)];
        while searches.iter().any(|s| !s.3) {
            // Both ask before either is answered.
            let asked: Vec<Option<u64>> = searches
                .iter_mut()
                .map(|(scan, _, from, over)| (!*over).then(|| scan.end(*from, 5_500_000)).flatten())
                .collect();
            for ((scan, limit, from, over), end) in searches.iter_mut().zip(asked) {
                match end {
                    None => *over = true,
                    Some(end) if end - *from + 1 > *limit => {
                        assert!(scan.retry_smaller(REFUSALS[0]));
                    }
                    Some(end) => {
                        scan.answered();
                        *from = end + 1;
                    }
                }
            }
        }
        assert_eq!(searches[0].2, 64 * 38);
        assert!(searches[1].2 > 64 * 38);
        assert!(searches.iter().all(|s| s.0.requests == 64));
    }

    /// A size nobody answered yet (a new install, or a saved size after a restart), refused with
    /// "too many requests", refused in other words, or not answered at all: the pass ends after one
    /// request, and the third one moves on at the latest.
    #[test]
    fn a_first_size_that_is_never_answered_gets_smaller_from_pass_to_pass() {
        for (first, text) in [None, Some(76)]
            .into_iter()
            .flat_map(|f| REFUSALS.map(|t| (f, t)))
        {
            let urls = connection(&format!("first-{first:?}-{}", text.len()));
            let (mut saved, mut from, mut stopped) = (first, 0, 0);
            for _ in 0..6 {
                let mut scan = Scan::new(saved, 10_000).on(Some(&urls));
                let start = from;
                loop {
                    let Some(end) = scan.end(from, 5_500_000) else {
                        saved = Some(scan.window());
                        break;
                    };
                    if end - from < 38 {
                        scan.answered();
                        from = end + 1;
                    } else if !scan.retry_smaller(text) {
                        assert_eq!(scan.requests, 1);
                        saved = Some(scan.window_after(text));
                        stopped += 1;
                        break;
                    }
                }
                assert!(from > start || stopped <= 2, "{first:?}, {text}: {saved:?}");
            }
            assert!(stopped >= 1);
            assert!(from > 3 * 1_024, "{first:?}, {text}: {from}");
        }
    }

    /// A search that has caught up asks a few blocks. One rate limit there costs the next pass a
    /// request or two, not a start from one block.
    #[test]
    fn a_rate_limit_at_the_head_hardly_changes_the_next_pass() {
        let urls = connection("caught-up");
        let mut scan = Scan::new(Some(10_000), 10_000).on(Some(&urls));
        assert_eq!(scan.end(100, 129), Some(129));
        assert!(!scan.retry_smaller(REFUSALS[0]));
        let saved = scan.window_after(REFUSALS[0]);
        assert_eq!(saved, 30);
        // Thirty more blocks by the next pass: one request before, two now, from the same start.
        let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
        assert_eq!(pass(&mut scan, 100, 159, 10_000, ""), (60, 2));
        // The same size refused as a full step is cut down.
        let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
        scan.end(100, 159);
        assert!(!scan.retry_smaller(REFUSALS[0]));
        assert_eq!(scan.window_after(REFUSALS[0]), 1);
    }

    /// A connection that is down makes the saved size small, but not for long: the first pass it
    /// answers again is back at full size.
    #[test]
    fn a_connection_that_was_down_is_back_at_full_size_in_one_pass() {
        let urls = connection("down");
        let mut saved = 10_000;
        for _ in 0..5 {
            let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
            scan.end(0, 5_500_000);
            let error = "error sending request for url (http://down.invalid/)";
            assert!(!scan.retry_smaller(error));
            saved = scan.window_after(error);
        }
        assert_eq!(saved, 1);
        let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
        assert!(pass(&mut scan, 0, 5_500_000, 10_000, "").0 > 500_000);
        assert_eq!(scan.window(), 10_000);
    }

    /// Two failures that say nothing about the size: one after an answer in the same pass, and one
    /// about the newest block.
    #[test]
    fn a_failure_that_is_not_about_the_size_leaves_the_saved_size() {
        let mut scan = Scan::new(None, 10_000);
        scan.end(0, 1_000_000);
        scan.answered();
        scan.end(10_000, 1_000_000);
        for text in REFUSALS {
            assert_eq!(scan.window_after(text), 10_000, "{text}");
        }
        for text in [
            "error code -32602: invalid block range",
            "block range extends beyond current head block",
        ] {
            let mut scan = Scan::new(None, 10_000);
            assert_eq!(scan.end(160, 160), Some(160));
            assert!(!scan.retry_smaller(text));
            assert_eq!(scan.window_after(text), 10_000, "{text}");
        }
    }

    /// Two servers behind one address, one of them three blocks behind, five passes in a row. Each
    /// pass reads up to that server's newest block. The saved size stays, or grows from 1, and
    /// nothing is remembered as too large. 0.1.18 took this answer for a size and went down to 1.
    #[test]
    fn a_server_behind_the_head_in_every_pass_never_makes_the_size_smaller() {
        for text in [
            "block range extends beyond current head block",
            "error code -32602: invalid block range",
        ] {
            for first in [10_000, 1] {
                let urls = connection(&format!("lags-{first}-{}", text.len()));
                let (mut saved, mut from) = (first, 0);
                for round in 1..=5 {
                    let head = 60 * round;
                    let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
                    while let Some(end) = scan.end(from, head) {
                        if end <= head - 3 {
                            scan.answered();
                            from = end + 1;
                        } else if !scan.retry_smaller(text) {
                            assert_eq!(scan.window_after(text), scan.window());
                            break;
                        }
                    }
                    assert_eq!(from, head - 2, "{text}, from {first}, round {round}");
                    assert!(scan.window() >= saved.max(16), "{text}: {}", scan.window());
                    saved = scan.window();
                }
                let known = larger_steps().get(&urls.join(",")).copied();
                assert!(known.is_none_or(|k| k.refused == u64::MAX), "{text}");
            }
        }
    }

    /// An up-to-date wallet on HyperEVM (a block a second) that comes from 0.1.18 with a saved size
    /// of 1: one request per block before, two per pass from the third pass on, whether a pass runs
    /// every 30 or every 60 seconds, and also where 1,000 blocks are the most allowed.
    #[test]
    fn an_up_to_date_wallet_gets_away_from_one_request_per_block() {
        for (blocks, requests) in [(30, [5, 3, 2, 2, 2]), (60, [6, 3, 2, 2, 2])] {
            let urls = connection(&format!("quiet-{blocks}"));
            let (mut saved, mut from) = (1, 0);
            for expected in requests {
                let mut scan = Scan::new(Some(saved), 10_000).on(Some(&urls));
                let text = "query exceeds max block range 1000";
                let head = from + blocks - 1;
                assert_eq!(pass(&mut scan, from, head, 1_000, text), (blocks, expected));
                (saved, from) = (scan.window(), from + blocks);
            }
        }
    }

    /// HyperEVM: a server behind the head says nothing about size, so nothing is remembered and
    /// the next pass grows as before.
    #[test]
    fn a_server_behind_the_head_is_not_remembered_as_a_size() {
        let urls = connection("behind");
        let mut scan = Scan::new(Some(1), 10_000).on(Some(&urls));
        assert_eq!(scan.end(0, 2), Some(0));
        scan.answered();
        assert_eq!(scan.end(1, 2), Some(2));
        assert!(scan.retry_smaller("error code -32602: invalid block range"));
        assert!(!larger_steps().contains_key(&urls.join(",")));
    }
}
