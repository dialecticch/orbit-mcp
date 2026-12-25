//! While the past-activity record is readable but still catching up,
//! `health_check` says `catching_up` and how far behind in plain words, and
//! still blocks nothing.
use super::*;

/// An RPC that answers a head of 5,000 and an empty log range, and zero to
/// anything else.
async fn readable_rpc() -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(
            |axum::Json(rpc): axum::Json<serde_json::Value>| async move {
                let result = match rpc["method"].as_str().unwrap_or_default() {
                    "eth_blockNumber" => serde_json::json!("0x1388"),
                    "eth_chainId" => serde_json::json!("0x1"),
                    "eth_getLogs" => serde_json::json!([]),
                    _ => serde_json::json!(format!("0x{:064x}", 0)),
                };
                axum::Json(serde_json::json!({"jsonrpc": "2.0", "id": rpc["id"], "result": result}))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, server)
}

async fn past_activity_row(checkpoint: u64, head: u64) -> serde_json::Value {
    past_activity_row_with(checkpoint, head, 0).await
}

/// `refused`: how often in a row the older USDC transfers' blocks were refused.
async fn past_activity_row_with(checkpoint: u64, head: u64, refused: u64) -> serde_json::Value {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = readable_rpc().await;
    let svc = super::tests::offline_service_with(dir.path(), move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
        // No warm fork is started for this read.
        s.fork.probe = "off".into();
    })
    .await;
    {
        let g = svc.inner.indexer.lock().unwrap();
        g.set_checkpoint("demo", checkpoint).unwrap();
        g.set_flag(
            &crate::indexer::event_sync::sync_head_key("demo"),
            &head.to_string(),
        )
        .unwrap();
        crate::bridges::cctp_discover::set_older_refused(&g, "demo", refused, 1_800_000_000);
    }
    let res = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let v: serde_json::Value = match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
        _ => panic!("expected text"),
    };
    server.abort();
    let row = v["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "demo")
        .unwrap()
        .clone();
    assert!(
        !v["blocking"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|b| b["what"] == "past_activity"),
        "catching up never blocks: {}",
        v["blocking"]
    );
    row
}

#[tokio::test(flavor = "multi_thread")]
async fn a_readable_record_still_catching_up_says_so_with_how_far() {
    let row = past_activity_row(1_000, 5_000).await;
    assert_eq!(row["past_activity"], "catching_up", "{row}");
    let d = &row["past_activity_catch_up"];
    assert_eq!(d["blocks_behind"], 4_000, "{d}");
    assert_eq!(d["blocking"], false, "{d}");
    assert!(
        d["note"]
            .as_str()
            .unwrap()
            .contains("about 4,000 blocks to go"),
        "{d}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_at_its_head_stays_readable() {
    let row = past_activity_row(5_000, 5_000).await;
    assert_eq!(row["past_activity"], "readable", "{row}");
    assert!(row.get("past_activity_catch_up").is_none(), "{row}");
}

/// When Orbit could not confirm the block this Safe's module was created at,
/// `health_check` says so (`history_start: "could_not_check"`) and still blocks
/// nothing; once confirmed, the field is gone.
#[tokio::test(flavor = "multi_thread")]
async fn an_unchecked_history_start_says_could_not_check() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = readable_rpc().await;
    let svc = super::tests::offline_service_with(dir.path(), move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
        s.fork.probe = "off".into();
    })
    .await;
    let row = |v: &serde_json::Value| {
        v["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "demo")
            .unwrap()
            .clone()
    };
    let read = |res: rmcp::model::CallToolResult| -> serde_json::Value {
        match &res.content[0].raw {
            rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
            _ => panic!("expected text"),
        }
    };
    {
        let g = svc.inner.indexer.lock().unwrap();
        g.set_checkpoint("demo", 1_000).unwrap();
        g.set_flag(
            &crate::indexer::event_sync::deploy_unchecked_key("demo"),
            "1700000000",
        )
        .unwrap();
    }
    let v = read(
        svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
            .await
            .unwrap(),
    );
    assert_eq!(row(&v)["history_start"], "could_not_check", "{}", row(&v));
    assert!(
        !v["blocking"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|b| b["what"] == "past_activity"),
        "{}",
        v["blocking"]
    );
    {
        let g = svc.inner.indexer.lock().unwrap();
        g.set_flag("deploy_block_checked:demo", "900").unwrap();
    }
    let v = read(
        svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
            .await
            .unwrap(),
    );
    assert!(row(&v).get("history_start").is_none(), "{}", row(&v));
    server.abort();
}

/// Endpoint order: with a connection that refuses the range and one that serves
/// it, in either order, the past-activity read is `readable`. A refusal never
/// beats an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusing_connection_never_beats_one_that_answers() {
    use crate::onboard::rpc_stub_tests_support as rpc;
    for refusing_first in [true, false] {
        let refuses = rpc::state(5_000, 0x01);
        refuses.lock().unwrap().logs_always_refuse = true;
        let answers = rpc::state(5_000, 0x01);
        let (a, b) = if refusing_first {
            (refuses, answers)
        } else {
            (answers, refuses)
        };
        let urls = vec![rpc::serve(a).await, rpc::serve(b).await];
        let p = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
        let got = super::setup_tools::probe_past_activity(
            &p,
            &urls,
            alloy::primitives::Address::repeat_byte(1),
            100,
        )
        .await;
        assert_eq!(got.label(), "readable", "refusing first: {refusing_first}");
    }
}

/// A configured `deploy_block` above the creation block Orbit's sources agreed
/// on is named in `health_check` (`history_start_check`), in plain words, with
/// the block reads start from; never blocking. No agreed block: no field.
#[tokio::test(flavor = "multi_thread")]
async fn a_configured_start_above_the_checked_creation_block_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = readable_rpc().await;
    let svc = super::tests::offline_service_with(dir.path(), move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
        s.fork.probe = "off".into();
        s.machines.get_mut("demo").unwrap().deploy_block = Some(51_448_400);
    })
    .await;
    let module = svc.settings().machines["demo"].module;
    let row = |svc: &Service| {
        let svc = svc.clone();
        async move {
            let res = svc
                .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
                .await
                .unwrap();
            let v: serde_json::Value = match &res.content[0].raw {
                rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
                _ => panic!("expected text"),
            };
            v["machines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"] == "demo")
                .unwrap()
                .clone()
        }
    };
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .set_checkpoint("demo", 4_999)
        .unwrap();
    assert!(row(&svc).await.get("history_start_check").is_none());
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .set_flag(
            &crate::indexer::event_sync::deploy_agreed_key("demo", module),
            "51444096",
        )
        .unwrap();
    let r = row(&svc).await;
    let check = &r["history_start_check"];
    assert_eq!(check["configured"], 51_448_400, "{r}");
    assert_eq!(check["checked"], 51_444_096, "{r}");
    assert_eq!(check["reading_from"], 51_444_096, "{r}");
    assert!(
        check["note"].as_str().unwrap().starts_with(
            "The start block in this Safe's settings (51448400) is later than the block its module was created at"
        ),
        "{check}"
    );
    server.abort();
}

/// A connection that keeps refusing older blocks: one line that isn't blocking, in the full and the
/// short answer, and nothing after only two refusals.
#[tokio::test(flavor = "multi_thread")]
async fn refused_older_transfers_are_said_without_blocking() {
    let row = past_activity_row_with(5_000, 5_000, 2).await;
    assert!(row.get("older_transfers").is_none(), "{row}");
    let row = past_activity_row_with(5_000, 5_000, 3).await;
    let d = &row["older_transfers"];
    assert_eq!(d["blocking"], false, "{row}");
    assert_eq!(
        d["note"],
        "Orbit can't look for older USDC transfers on Ethereum with this connection. New ones are \
         found. A network connection that keeps older activity fixes this."
    );
}
