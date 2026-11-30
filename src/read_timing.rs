//! Per-sub-read timing for the slow status reads.
//!
//! `timed` wraps one sub-read, logs how long it took at debug level under the
//! `orbit_timing` target (`RUST_LOG=orbit_timing=debug` shows them on a live
//! host), and, inside [`collect`], hands the numbers back to a test. It never
//! changes what the wrapped read returns or when it runs.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// One timed sub-read: its label and how long it took, in milliseconds.
pub type Span = (String, u128);

tokio::task_local! {
    static SPANS: Arc<Mutex<Vec<Span>>>;
}

/// Run `fut`, recording how long it took under `label`.
///
/// A plain wrapper rather than an `async fn`: the wrapped read is boxed and
/// polled in place, so timing adds no stack frame holding a copy of it.
pub fn timed<'a, F: Future>(label: &'a str, fut: F) -> Timed<'a, F> {
    Timed {
        label,
        fut: Box::pin(fut),
        start: None,
    }
}

/// The future [`timed`] returns.
pub struct Timed<'a, F: Future> {
    label: &'a str,
    fut: std::pin::Pin<Box<F>>,
    start: Option<Instant>,
}

impl<F: Future> Future for Timed<'_, F> {
    type Output = F::Output;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        let start = *self.start.get_or_insert_with(Instant::now);
        let out = std::task::ready!(self.fut.as_mut().poll(cx));
        record(self.label, start.elapsed().as_millis());
        std::task::Poll::Ready(out)
    }
}

fn record(label: &str, ms: u128) {
    tracing::debug!(target: "orbit_timing", sub_read = label, ms, "timed sub-read");
    let _ = SPANS.try_with(|spans| {
        if let Ok(mut spans) = spans.lock() {
            spans.push((label.to_string(), ms));
        }
    });
}

/// Run `fut` and return every sub-read [`timed`] recorded while it ran on
/// this task, in completion order.
pub async fn collect<T>(fut: impl Future<Output = T>) -> (T, Vec<Span>) {
    let spans = Arc::new(Mutex::new(Vec::new()));
    let out = SPANS.scope(spans.clone(), fut).await;
    let spans = spans.lock().map(|s| s.clone()).unwrap_or_default();
    (out, spans)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn spans_are_collected_in_scope_and_ignored_outside_it() {
        let (v, spans) = super::collect(async {
            let (a, b) = tokio::join!(
                super::timed("a", async { 1 }),
                super::timed("b", async { 2 })
            );
            a + b
        })
        .await;
        assert_eq!(v, 3);
        let labels: Vec<_> = spans.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["a", "b"]);
        // Outside a scope it only logs.
        assert_eq!(super::timed("c", async { 4 }).await, 4);
    }
}
