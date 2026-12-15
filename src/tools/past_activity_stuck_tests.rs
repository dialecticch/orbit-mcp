//! A connection that always refuses a range of past activity. The sync gives up
//! within its budget and records why; `health_check` then says the Safe is
//! stuck, since when, why, and how to fix it, even when its own one-read probe
//! can't tell.
use super::*;
use crate::indexer::sync_stuck;
use alloy::{
    primitives::U64,
    providers::{Provider, ProviderBuilder},
    transports::mock::Asserter,
};

const REFUSAL: &str = "server returned an error response: error code -32602: invalid block range";

fn text_of(res: &rmcp::model::CallToolResult) -> serde_json::Value {
    let text = match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => t.text.clone(),
        _ => panic!("expected text"),
    };
    serde_json::from_str(&text).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn an_rpc_that_always_refuses_gives_up_in_time_and_health_check_says_stuck() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service_with(dir.path(), |s| {
        for m in s.machines.values_mut() {
            m.chain = "hyperevm".into();
        }
        s.rpc_urls.clear();
        s.rpc_urls
            .insert("hyperevm".into(), "http://127.0.0.1:1".into());
    })
    .await;
    let cfg = svc.settings().machines["demo"].clone();
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .set_checkpoint("demo", 99)
        .unwrap();

    // The sync, on a connection that refuses every log range: virtual time,
    // so the budget is measured without waiting it out.
    tokio::time::pause();
    let mock = Asserter::new();
    mock.push_success(&U64::from(5_000));
    for _ in 0..4 {
        mock.push_failure_msg(REFUSAL);
    }
    mock.push_failure_msg("block unavailable"); // the last read block's time
    let provider = ProviderBuilder::new()
        .connect_mocked_client(mock.clone())
        .erased();
    let started = tokio::time::Instant::now();
    let err =
        crate::indexer::event_sync::sync_machine(&provider, "demo", &cfg, &svc.inner.indexer, 10)
            .await
            .unwrap_err();
    assert!(
        started.elapsed() <= sync_stuck::STUCK_RETRY_BUDGET,
        "{:?}",
        started.elapsed()
    );
    assert!(sync_stuck::is_stuck_error(&err), "{err}");
    assert!(mock.read_q().is_empty());
    tokio::time::resume();

    let v = text_of(
        &svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
            .await
            .unwrap(),
    );
    let row = v["machines"]
        .as_array()
        .expect("machines")
        .iter()
        .find(|m| m["name"] == "demo")
        .expect("the Safe's row")
        .clone();
    assert_eq!(row["past_activity"], "stuck", "{row}");
    let detail = &row["past_activity_stuck"];
    assert_eq!(detail["stuck_at_block"], 100, "{detail}");
    assert!(
        detail["reason"]
            .as_str()
            .unwrap()
            .contains("invalid block range"),
        "{detail}"
    );
    let entry = v["blocking"]
        .as_array()
        .expect("blocking")
        .iter()
        .find(|b| b["what"] == "past_activity")
        .expect("a blocking entry")
        .clone();
    assert_eq!(entry["chain"], "hyperevm");
    assert!(
        entry["remedy"]
            .as_str()
            .unwrap()
            .contains("record_rpc_profile"),
        "{entry}"
    );
    assert!(
        entry["remedy"]
            .as_str()
            .unwrap()
            .contains("https://rpc.hyperliquid.xyz/evm"),
        "{entry}"
    );
    let owner = entry["owner_note"].as_str().unwrap();
    assert!(
        !owner.contains("record_rpc_profile") && !owner.contains("health_check"),
        "{owner}"
    );
    assert!(
        !entry.to_string().contains("127.0.0.1"),
        "no endpoint echoed"
    );
    // Not also reported as the older "refused" gap.
    assert!(
        !v["blocking"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["what"] == "network_connection" && b["chain"] == "hyperevm"),
        "{}",
        v["blocking"]
    );
}
