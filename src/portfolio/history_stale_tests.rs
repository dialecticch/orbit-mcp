//! A fresh portfolio read with stuck activity history stays live and marks the
//! parts that need the activity record as stale.
use super::history_stale::{ago, doc_marker, health_detail, health_entry, portfolio_warning};
use super::*;
use crate::indexer::sync_stuck::{self, StuckRange};

const NOW: i64 = 1_793_016_000;

fn stuck(read_up_to: Option<i64>) -> StuckRange {
    StuckRange {
        from: 49_475_130,
        to: 49_475_139,
        reason: "server returned an error response: error code -32602: invalid block range".into(),
        since_unix: NOW - 3 * 3600,
        last_unix: NOW,
        read_up_to_unix: read_up_to,
        endpoints: 1,
    }
}

fn tool_names() -> Vec<String> {
    ["health_check", "record_rpc_profile", "get_portfolio"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[test]
fn ages_read_plainly() {
    assert_eq!(ago(120), "a few minutes");
    assert_eq!(ago(3_700), "about an hour");
    assert_eq!(ago(3 * 3600 + 5), "about 3 hours");
    assert_eq!(ago(2 * 86_400 + 20 * 3600), "about 2 days");
}

/// The owner sees plain words: what is live, what may be missing, how old,
/// what fixes it; no block number, tool name or endpoint.
#[test]
fn the_portfolio_warning_is_plain_and_names_no_tool() {
    let w = portfolio_warning(&stuck(Some(NOW - 2 * 86_400 - 18 * 3600)), NOW);
    assert!(
        w.starts_with("Balances and positions are up to date."),
        "{w}"
    );
    assert!(
        w.contains("23 Oct 2026, 18:00 UTC (about 2 days ago)"),
        "{w}"
    );
    assert!(w.contains("keeps older activity fixes this"), "{w}");
    assert!(
        crate::onboard::owner_words::jargon(&w, &tool_names()).is_empty(),
        "{w}"
    );
    assert!(!w.contains("http"), "{w}");
}

#[test]
fn the_doc_marker_says_what_is_live_and_what_is_stale_with_its_age() {
    let m = doc_marker(&stuck(Some(NOW - 7_200)), NOW);
    assert_eq!(m["status"], "stuck");
    assert_eq!(m["live"], serde_json::json!(["balances", "positions"]));
    assert_eq!(m["stale"], serde_json::json!(["token_list", "activity"]));
    assert_eq!(m["read_up_to_block"], 49_475_129);
    assert_eq!(m["age_seconds"], 7_200);
    assert_eq!(m["read_up_to"], "2026-10-26T10:00:00Z");
    // Unknown block time: the age runs from when it got stuck.
    let m = doc_marker(&stuck(None), NOW);
    assert_eq!(m["age_seconds"], 3 * 3600);
    assert!(m["read_up_to"].is_null());
}

/// health_check: "stuck at block X for N hours", the reason, a remedy for the
/// agent that names the tool and a connection that serves the history, and
/// an owner note with no tool names.
#[test]
fn health_check_names_the_stuck_block_the_reason_and_a_fix_that_works() {
    let rec = stuck(Some(NOW - 4 * 3600));
    let d = health_detail(&rec, NOW);
    assert_eq!(d["stuck_at_block"], 49_475_130);
    assert_eq!(d["stuck_for_hours"], 3);
    assert_eq!(d["history_age_hours"], 4);
    assert!(
        d["reason"]
            .as_str()
            .unwrap()
            .contains("invalid block range")
    );

    let publicnode = vec!["https://hyperliquid-rpc.publicnode.com".to_string()];
    let e = health_entry("hyperevm-safe", "hyperevm", &rec, &publicnode, NOW);
    assert_eq!(e["what"], "past_activity");
    assert_eq!(e["status"], "blocking");
    let consequence = e["consequence"].as_str().unwrap();
    assert!(
        consequence.contains("stuck at block 49475130 for about 3 hours"),
        "{consequence}"
    );
    assert!(consequence.contains("invalid block range"), "{consequence}");
    assert!(consequence.contains("still update live"), "{consequence}");
    let remedy = e["remedy"].as_str().unwrap();
    assert!(remedy.contains("record_rpc_profile"), "{remedy}");
    assert!(remedy.contains("chain=hyperevm, kind=private"), "{remedy}");
    assert!(
        remedy.contains("https://rpc.hyperliquid.xyz/evm"),
        "{remedy}"
    );
    assert!(
        !e.to_string().contains("publicnode"),
        "no configured endpoint echoed"
    );
    let owner = e["owner_note"].as_str().unwrap();
    assert!(
        crate::onboard::owner_words::jargon(owner, &tool_names()).is_empty(),
        "{owner}"
    );

    // Already configured: the hint is not offered again.
    let both = vec![
        "https://rpc.hyperliquid.xyz/evm/".to_string(),
        publicnode[0].clone(),
    ];
    let e = health_entry("hyperevm-safe", "hyperevm", &rec, &both, NOW);
    let remedy = e["remedy"].as_str().unwrap();
    assert!(!remedy.contains("rpc.hyperliquid.xyz"), "{remedy}");
    assert!(remedy.contains("paid provider"), "{remedy}");
}

/// A fresh read with stuck history: the sync gives up at once (the range is
/// already recorded), and the read goes on to live balances at the head. The
/// token list learned from the activity record is used as far as it goes,
/// and the doc and its warning say it is stale. The reading is saved.
#[tokio::test(start_paused = true)]
async fn a_fresh_read_with_stuck_history_is_live_and_marks_history_stale() {
    use alloy::{
        primitives::Bytes,
        providers::{Provider, ProviderBuilder},
        sol_types::SolValue,
        transports::mock::Asserter,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = Mutex::new(IndexerStore::open(&dir.path().join("positions.db")).unwrap());
    let cfg = crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
        .clone();
    let token = Address::repeat_byte(4);
    let lib = InstructionLibrary::empty("no-token-instructions");
    {
        let g = store.lock().unwrap();
        // The activity record reached block 0 and learned one feed token.
        g.insert_event(&crate::indexer::EventRow {
            machine: "demo".into(),
            block: 0,
            tx_hash: format!("{:?}", alloy::primitives::B256::repeat_byte(2)),
            log_index: 0,
            kind: "FeedRouteRegistered".into(),
            initiator: "external".into(),
            payload_json: serde_json::json!({"token": format!("{token:?}")}).to_string(),
            ts_unix: None,
        })
        .unwrap();
        g.set_checkpoint("demo", 0).unwrap();
        sync_stuck::record(
            &g,
            "demo",
            StuckRange {
                from: 1,
                to: 2,
                reason: "error code -32602: invalid block range".into(),
                since_unix: chrono::Utc::now().timestamp() - 3 * 3600,
                last_unix: chrono::Utc::now().timestamp(),
                read_up_to_unix: Some(chrono::Utc::now().timestamp() - 5 * 3600),
                endpoints: 1,
            },
        )
        .unwrap();
    }
    let responses = Asserter::new();
    responses.push_success(&format!(
        "0x{:x}",
        crate::chain::chain_id_for(&cfg.chain).unwrap()
    ));
    responses.push_success(&"0x2"); // sync head
    responses.push_failure_msg("error code -32602: invalid block range"); // [1, 2]
    responses.push_success(&"0x2"); // snapshot head
    // Multicall3 has no code on this mock ("0x"), so the getters are read one
    // by one at the reading's block.
    responses.push_success(&Bytes::new());
    responses.push_success(&Bytes::from(U256::from(2).abi_encode()));
    responses.push_failure_msg("execution reverted");
    for value in [0, 0, 0, 50, 50, 50, 0, 0] {
        responses.push_success(&Bytes::from(U256::from(value).abi_encode()));
    }
    // No Multicall3 either, so the idle balances are read one by one.
    responses.push_success(&Bytes::new());
    responses.push_success(&Bytes::from(
        U256::from(10_000_000_000_000_000u64).abi_encode(),
    ));
    responses.push_success(&Bytes::from("WETH".abi_encode()));
    responses.push_success(&Bytes::from(U256::from(18).abi_encode()));
    responses.push_success(&Bytes::from(
        (U256::from(2000) * U256::from(10).pow(U256::from(18))).abi_encode(),
    ));
    let provider = ProviderBuilder::new()
        .connect_mocked_client(responses.clone())
        .erased();
    let doc = refresh_snapshot("demo", &cfg, &lib, &provider, None, &store, 60)
        .await
        .expect("a stuck history does not stop the live read");
    assert!(
        responses.read_q().is_empty(),
        "every scripted answer was used"
    );
    // Live: read at the head, now.
    assert_eq!(doc.block, 2);
    assert_eq!(doc.data_age_seconds, 0);
    assert_eq!(doc.idle_balances.len(), 1);
    assert_eq!(doc.idle_balances[0].amount, "0.01");
    assert_eq!(doc.nav.amount, "20.00");
    // Stale: the parts that need the activity record, with their age.
    let h = doc.history.as_ref().expect("marked");
    assert_eq!(h["status"], "stuck");
    assert_eq!(h["stale"], serde_json::json!(["token_list", "activity"]));
    assert_eq!(h["read_up_to_block"], 0);
    let age = h["age_seconds"].as_i64().unwrap();
    assert!((5 * 3600..5 * 3600 + 60).contains(&age), "{age}");
    let w = doc
        .warnings
        .iter()
        .find(|w| w.starts_with("Balances and positions are up to date."))
        .expect("the stale history is said");
    assert!(w.contains("about 5 hours ago"), "{w}");
    assert!(doc.warnings.iter().all(|w| !w.contains("health_check")));
    // Saved, and a cached read of it carries the marker too.
    let row = store
        .lock()
        .unwrap()
        .latest_snapshot("demo")
        .unwrap()
        .unwrap();
    assert_eq!(row.block, 2);
    let cached = doc_from_snapshot(&row, &cfg.chain, row.ts_unix + 5, 60, &[], &store);
    assert_eq!(cached.history.as_ref().unwrap()["status"], "stuck");
    // The record is still where the sync stands.
    assert!(sync_stuck::current(&store.lock().unwrap(), "demo").is_some());
}
