//! The event sync on a connection that refuses a small log range with "invalid block range".
use super::IndexerStore;
use super::event_sync::{sync_machine, sync_machine_with_endpoints};
use super::sync_stuck::{self, STUCK_RETRY_BUDGET, StuckRange};
use crate::onboard::rpc_stub_tests_support::{self as rpc};
use crate::settings::MachineConfig;
use alloy::{
    primitives::{Address, U64},
    providers::{Provider, ProviderBuilder},
    rpc::types::Log,
    transports::mock::Asserter,
};
use std::sync::Mutex;

const REFUSAL: &str = "server returned an error response: error code -32602: invalid block range";

fn temp_store() -> (tempfile::TempDir, Mutex<IndexerStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("idx.sqlite3")).unwrap();
    (dir, Mutex::new(store))
}

fn hyperevm_cfg() -> MachineConfig {
    toml::from_str(&format!(
        "chain = \"hyperevm\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
        Address::repeat_byte(0x11),
        Address::repeat_byte(0x12)
    ))
    .unwrap()
}

#[test]
fn invalid_block_range_is_a_range_refusal_and_a_rate_limit_is_not() {
    assert!(sync_stuck::is_range_refusal(REFUSAL));
    assert!(sync_stuck::is_range_refusal(
        "query exceeds max block range 1000"
    ));
    assert!(!sync_stuck::is_range_refusal("HTTP 429 Too Many Requests"));
    assert!(!sync_stuck::is_range_refusal("rate limit exceeded"));
    assert!(!sync_stuck::is_range_refusal("connection refused"));
}

/// The budget is the poll limit minus one request's limit, so a poll that
/// gives up still has time to read the live balances.
#[test]
fn the_retry_budget_leaves_a_poll_time_for_the_live_read() {
    assert_eq!(STUCK_RETRY_BUDGET.as_secs(), 15);
    assert!(STUCK_RETRY_BUDGET.as_secs() < crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S);
}

/// Two configured connections: the first is missing the blocks and always
/// refuses, the second has them. Whichever answer the hedge takes first,
/// the refused range is asked of each connection on its own, and the sync
/// advances to the head without waiting and without a stuck record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_range_one_connection_refuses_is_read_from_the_other() {
    let missing = rpc::state(129, 0x01);
    {
        let mut st = missing.lock().unwrap();
        st.chain_id = 999;
        st.logs_always_refuse = true;
    }
    let has = rpc::state(129, 0x01);
    has.lock().unwrap().chain_id = 999;
    let urls = vec![
        rpc::serve(missing.clone()).await,
        rpc::serve(has.clone()).await,
    ];
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    store.lock().unwrap().set_checkpoint("hl", 99).unwrap();
    let started = std::time::Instant::now();
    sync_machine_with_endpoints(&provider, &urls, "hl", &hyperevm_cfg(), &store, 10)
        .await
        .expect("the second connection answers");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "no backoff was needed: {:?}",
        started.elapsed()
    );
    let g = store.lock().unwrap();
    assert_eq!(g.checkpoint("hl").unwrap(), Some(129));
    assert!(sync_stuck::current(&g, "hl").is_none());
    assert!(
        has.lock().unwrap().logs_requests >= 3,
        "each chunk was read"
    );
}

/// One connection behind a balancer that answers the same range
/// inconsistently: refused, then answered. The sync asks again after a short
/// wait and advances.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_intermittent_refusal_advances_once_the_connection_answers() {
    let flaky = rpc::state(109, 0x01);
    {
        let mut st = flaky.lock().unwrap();
        st.chain_id = 999;
        st.logs_refuse_for = 1;
    }
    let urls = vec![rpc::serve(flaky.clone()).await];
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    store.lock().unwrap().set_checkpoint("hl", 99).unwrap();
    sync_machine_with_endpoints(&provider, &urls, "hl", &hyperevm_cfg(), &store, 10)
        .await
        .expect("advances once the connection answers");
    let g = store.lock().unwrap();
    assert_eq!(g.checkpoint("hl").unwrap(), Some(109));
    assert!(sync_stuck::current(&g, "hl").is_none());
    assert_eq!(
        flaky.lock().unwrap().logs_requests,
        2,
        "refused once, then read"
    );
}

fn always_refusing(
    head: u64,
    refusals: usize,
    block_time: Option<u64>,
) -> (Asserter, crate::chain::RootProvider) {
    let mock = Asserter::new();
    mock.push_success(&U64::from(head));
    for _ in 0..refusals {
        mock.push_failure_msg(REFUSAL);
    }
    if let Some(ts) = block_time {
        mock.push_success(&serde_json::json!({
            "hash": format!("{:?}", alloy::primitives::B256::repeat_byte(1)),
            "parentHash": format!("{:?}", alloy::primitives::B256::ZERO),
            "sha3Uncles": format!("{:?}", alloy::primitives::B256::ZERO),
            "miner": format!("{:?}", Address::ZERO),
            "stateRoot": format!("{:?}", alloy::primitives::B256::ZERO),
            "transactionsRoot": format!("{:?}", alloy::primitives::B256::ZERO),
            "receiptsRoot": format!("{:?}", alloy::primitives::B256::ZERO),
            "logsBloom": format!("0x{}", "00".repeat(256)),
            "difficulty": "0x0",
            "number": format!("{:#x}", 99),
            "gasLimit": "0x0",
            "gasUsed": "0x0",
            "timestamp": format!("{ts:#x}"),
            "extraData": "0x",
            "mixHash": format!("{:?}", alloy::primitives::B256::ZERO),
            "nonce": "0x0000000000000000",
            "baseFeePerGas": "0x0",
            "size": "0x0",
            "uncles": [],
            "transactions": [],
        }));
    }
    let provider = ProviderBuilder::new()
        .connect_mocked_client(mock.clone())
        .erased();
    (mock, provider)
}

/// A connection that always refuses: the first run asks again only within
/// the budget, then records the range, the reason, the time of the last block
/// it did read, and gives up with an error that says it is stuck. The next
/// run asks once and gives up at once, keeping when it first got stuck. The
/// record clears as soon as the sync moves past the range.
#[tokio::test(start_paused = true)]
async fn a_connection_that_always_refuses_gives_up_within_the_budget_and_records_why() {
    let (_d, store) = temp_store();
    let cfg = hyperevm_cfg();
    store.lock().unwrap().set_checkpoint("hl", 99).unwrap();

    // Waits of 2, 4 and 8 s fit in 15 s; the fourth refusal gives up.
    let (mock, provider) = always_refusing(1_000, 4, Some(1_761_243_671));
    let started = tokio::time::Instant::now();
    let err = sync_machine(&provider, "hl", &cfg, &store, 10)
        .await
        .unwrap_err();
    let took = started.elapsed();
    assert!(
        took <= STUCK_RETRY_BUDGET,
        "gave up within the budget: {took:?}"
    );
    assert!(sync_stuck::is_stuck_error(&err), "{err}");
    assert!(err.to_string().contains("invalid block range"), "{err}");
    assert!(mock.read_q().is_empty(), "every scripted answer was used");
    let first = sync_stuck::current(&store.lock().unwrap(), "hl").expect("recorded");
    assert_eq!((first.from, first.to), (100, 109));
    assert!(first.reason.contains("invalid block range"), "{first:?}");
    assert_eq!(first.read_up_to_unix, Some(1_761_243_671));
    assert_eq!(first.endpoints, 1);
    assert_eq!(store.lock().unwrap().checkpoint("hl").unwrap(), Some(99));

    // Second run: one refusal, no wait, no block read; `since` is kept.
    let (mock, provider) = always_refusing(1_010, 1, None);
    let started = tokio::time::Instant::now();
    let err = sync_machine(&provider, "hl", &cfg, &store, 10)
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "no wait"
    );
    assert!(sync_stuck::is_stuck_error(&err), "{err}");
    assert!(mock.read_q().is_empty());
    let again = sync_stuck::current(&store.lock().unwrap(), "hl").unwrap();
    assert_eq!(again.since_unix, first.since_unix);
    assert_eq!(again.read_up_to_unix, Some(1_761_243_671));

    // The connection answers again: the sync advances and the record goes.
    let mock = Asserter::new();
    mock.push_success(&U64::from(109));
    mock.push_success(&Vec::<Log>::new());
    let provider = ProviderBuilder::new()
        .connect_mocked_client(mock.clone())
        .erased();
    sync_machine(&provider, "hl", &cfg, &store, 10)
        .await
        .unwrap();
    let g = store.lock().unwrap();
    assert_eq!(g.checkpoint("hl").unwrap(), Some(109));
    assert!(sync_stuck::current(&g, "hl").is_none());
}

/// A rate limit at the smallest range is not "stuck": it keeps the existing
/// backoff and records nothing.
#[tokio::test(start_paused = true)]
async fn a_rate_limit_is_never_recorded_as_stuck() {
    let (_d, store) = temp_store();
    store.lock().unwrap().set_checkpoint("hl", 99).unwrap();
    let mock = Asserter::new();
    mock.push_success(&U64::from(109));
    for _ in 0..6 {
        mock.push_failure_msg("HTTP 429 Too Many Requests");
    }
    let provider = ProviderBuilder::new()
        .connect_mocked_client(mock.clone())
        .erased();
    let err = sync_machine(&provider, "hl", &hyperevm_cfg(), &store, 10)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("after 5 retries"), "{err}");
    assert!(!sync_stuck::is_stuck_error(&err), "{err}");
    assert!(mock.read_q().is_empty());
    assert!(sync_stuck::current(&store.lock().unwrap(), "hl").is_none());
}

/// A record the checkpoint has moved past (or one from before an index
/// reset) is not current.
#[test]
fn a_record_is_current_only_where_the_sync_stands() {
    let (_d, store) = temp_store();
    let g = store.lock().unwrap();
    let rec = StuckRange {
        from: 100,
        to: 109,
        reason: "invalid block range".into(),
        since_unix: 10,
        last_unix: 10,
        read_up_to_unix: None,
        endpoints: 1,
    };
    sync_stuck::record(&g, "hl", rec.clone()).unwrap();
    assert!(sync_stuck::current(&g, "hl").is_none(), "no checkpoint");
    g.set_checkpoint("hl", 99).unwrap();
    assert_eq!(sync_stuck::current(&g, "hl"), Some(rec));
    g.set_checkpoint("hl", 150).unwrap();
    assert!(sync_stuck::current(&g, "hl").is_none(), "moved past it");
    sync_stuck::clear(&g, "hl").unwrap();
    g.set_checkpoint("hl", 99).unwrap();
    assert!(sync_stuck::current(&g, "hl").is_none(), "cleared");
}
