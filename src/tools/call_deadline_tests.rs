//! A tool call's inline refresh can never outlive its deadline.
use super::*;

/// A refresh that never ends (a 429 backoff loop) is abandoned at the
/// deadline, and the evaluation is left with nothing rather than waiting.
#[tokio::test]
async fn a_refresh_that_never_ends_is_abandoned_at_the_deadline() {
    let d = CallDeadline::starting_now(Duration::from_millis(300));
    let started = Instant::now();
    assert!(!d.best_effort(std::future::pending()).await);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(d.remaining(), Duration::ZERO);
    // A timeout on what is left fires at once.
    assert!(
        tokio::time::timeout(d.remaining(), std::future::pending::<()>())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn quick_work_finishes_and_leaves_the_rest() {
    let d = CallDeadline::starting_now(Duration::from_secs(60));
    assert!(d.best_effort(async {}).await);
    assert!(d.remaining() > Duration::from_secs(50));
}

/// Source guard: simulate and execute refresh inside the call's deadline and
/// evaluate with what is left; the inline NAV refresh has its own bound.
#[test]
fn simulate_and_execute_refresh_inside_their_deadline() {
    const WRITE: &str = include_str!("write_tools.rs");
    for tool in ["async fn simulate_action(", "async fn execute_action("] {
        let body = &WRITE[WRITE.find(tool).unwrap()..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        let deadline = body
            .find("CallDeadline::starting_now(EVALUATION_DEADLINE)")
            .unwrap_or_else(|| panic!("{tool}: no call deadline"));
        let refresh = body
            .find(".best_effort(async {")
            .unwrap_or_else(|| panic!("{tool}: refresh not bounded"));
        let eval = body
            .find("deadline.remaining(),")
            .unwrap_or_else(|| panic!("{tool}: evaluation not on what is left"));
        assert!(deadline < refresh && refresh < eval, "{tool}");
        assert!(!body.contains("self.ensure_nav_fresh(&machine).await;\n        let ctx"));
    }
    const MOD: &str = include_str!("mod.rs");
    let nav = &MOD[MOD.find("async fn ensure_nav_fresh(").unwrap()..];
    let nav = &nav[..nav.find("\n    }\n").unwrap()];
    assert!(
        nav.contains("reread_within("),
        "the inline NAV refresh is bounded"
    );
}

/// The wait for a receipt ends while the call can still answer, and is never skipped.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_receipt_is_waited_for_only_as_long_as_the_call_can_still_answer() {
    let longest = Duration::from_secs(120);
    assert_eq!(receipt_wait(longest), longest, "no call around it");
    let fresh = CallDeadline::starting_now(Duration::from_secs(120));
    let wait = within(fresh, async { receipt_wait(longest) }).await;
    assert!(wait <= Duration::from_secs(90) && wait > Duration::from_secs(80));
    let nearly_over = CallDeadline::starting_now(Duration::from_secs(10));
    let wait = within(nearly_over, async { receipt_wait(longest) }).await;
    assert_eq!(wait, SHORTEST_WAIT);
}

/// `execute_action` runs inside its own deadline, so the wait knows when it ends.
#[test]
fn execute_action_passes_its_deadline_on() {
    const WRITE: &str = include_str!("write_tools.rs");
    let body = &WRITE[WRITE.find("async fn execute_action(").unwrap()..];
    let body = &body[..body.find("\n    }\n").unwrap()];
    assert!(body.contains("call_deadline::within("));
}
