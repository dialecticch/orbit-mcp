//! Under the signed limits the hourly cadence counts actions across every
//! Safe; get_portfolio's per-Safe policy block shows that count and its scope.
use super::*;

fn settings(dir: &std::path::Path) -> Settings {
    let mut s: Settings = toml::from_str(
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"
hyperevm = "http://127.0.0.1:1"

[safes.b]
chain = "base"
safe = "0x00000000000000000000000000000000000000b1"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"

[safes.h]
chain = "hyperevm"
safe = "0x00000000000000000000000000000000000000e1"
module = "0x0000000000000000000000000000000000000003"
rootfile = "local:/tmp/x.toml"
"#,
    )
    .unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s
}

fn g1() -> crate::policy::global::GlobalMandate {
    crate::policy::global::parse_global(
        r#"
[mandate]
schema = "g1"
version = 1
safes = ["b", "h"]

[global.cadence]
max_actions_per_hour = 12
max_actions_per_day = 50

[global.caps]
per_tx = "125"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "100"
above_daily = "400"
"#,
    )
    .unwrap()
}

fn execution(key: &str, machine: &str, ts: i64) -> crate::indexer::ExecutionRow {
    crate::indexer::ExecutionRow {
        idempotency_key: key.into(),
        machine: machine.into(),
        initiator: "agent".into(),
        sim_receipt_id: "sim".into(),
        tx_hash: Some(format!("0x{key}")),
        status: "success".into(),
        gas_used: None,
        block: None,
        decoded_events_json: "[]".into(),
        result_json: "{}".into(),
        ts_unix: ts,
        policy_json: None,
    }
}

#[tokio::test]
async fn the_portfolio_cadence_is_the_scope_the_check_enforces() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
        &s,
        dir.path().join("g/global.toml"),
    )
    .await;
    ctx.mandates.activate_global(&g1()).unwrap();
    assert!(cadence_is_fleet_wide(&ctx));
    let now = chrono::Utc::now().timestamp();
    {
        let g = ctx.indexer.lock().unwrap();
        g.insert_execution(&execution("b1", "b", now - 60)).unwrap();
        for i in 0..3 {
            g.insert_execution(&execution(&format!("h{i}"), "h", now - 60))
                .unwrap();
        }
    }
    let cfg = ctx.cfg("b").unwrap().clone();
    let block = portfolio_policy_block(
        &ctx,
        "b",
        &cfg,
        "OPEN",
        Some(std::time::Duration::from_millis(50)),
    )
    .await;
    let cadence = &block["derived"]["cadence"];
    // The Base Safe shows all four actions, as the hourly check counts them.
    assert_eq!(cadence["hour_used"], 4, "{block}");
    assert_eq!(cadence["hour_max"], 12, "{block}");
    assert_eq!(cadence["scope"], "all_safes", "{block}");
    assert_eq!(cadence["scope_note"], CADENCE_ALL_SAFES_NOTE, "{block}");
}
