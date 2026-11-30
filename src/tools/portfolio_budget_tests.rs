//! In a whole-portfolio read each Safe has its own budget; a Safe whose network doesn't answer
//! in time is named and left out, and the others are reported.
use super::read_tools::{SAFE_READ_BUDGET_S, SAFE_READ_STALLED, stalled_line};

#[test]
fn the_budget_is_the_polls_own_and_stalled_safes_are_named() {
    assert_eq!(
        SAFE_READ_BUDGET_S,
        crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S
    );
    assert_eq!(
        stalled_line(&["hyperevm-safe".into()]),
        "hyperevm-safe didn't answer in time, so the totals leave it out; the other Safes are complete."
    );
    assert!(
        stalled_line(&["a".into(), "b".into()])
            .contains("a, b didn't answer in time, so the totals leave them out")
    );
    assert!(!SAFE_READ_STALLED.contains("timeout") && !SAFE_READ_STALLED.contains("RPC"));
}

#[test]
fn a_timed_out_core_read_reads_no_accounts_and_says_so() {
    let c = crate::reads::hypercore::timed_out(
        "hyperevm-safe",
        alloy::primitives::Address::repeat_byte(1),
    );
    assert!(c.accounts.is_empty());
    assert!(c.issues.contains(&crate::reads::hypercore::READ_TIMED_OUT));
}

#[tokio::test]
async fn one_slow_safe_never_holds_the_others() {
    // The fleet read shape: each Safe's read under its own bound, all at once.
    let budget = std::time::Duration::from_millis(50);
    let slow = async { std::future::pending::<Result<u8, &str>>().await };
    let quick = async { Ok::<u8, &str>(7) };
    let started = std::time::Instant::now();
    let (s, q) = tokio::join!(
        async {
            tokio::time::timeout(budget, slow)
                .await
                .unwrap_or(Err(SAFE_READ_STALLED))
        },
        async {
            tokio::time::timeout(budget, quick)
                .await
                .unwrap_or(Err(SAFE_READ_STALLED))
        },
    );
    assert_eq!(q, Ok(7));
    assert_eq!(s, Err(SAFE_READ_STALLED));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    // And the fleet read is wired that way.
    const SRC: &str = include_str!("read_tools.rs");
    assert!(SRC.contains("tokio::time::timeout(budget, read)"));
    assert!(SRC.contains("Err(McpError::internal_error(SAFE_READ_STALLED, None))"));
    assert!(SRC.contains(".unwrap_or_else(|_| crate::reads::hypercore::timed_out(name, *safe))"));
    assert!(SRC.contains("global[\"stalled_safes\"] = serde_json::json!(late);"));
}
