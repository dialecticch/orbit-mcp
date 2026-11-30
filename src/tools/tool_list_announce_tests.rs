//! Over a real MCP pipe, the server declares `tools.listChanged` and sends
//! `notifications/tools/list_changed` exactly once after `initialized`,
//! however many times the host sends it.

use crate::tools::tests::offline_service;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const LIST_CHANGED: &str = "notifications/tools/list_changed";

#[tokio::test]
async fn the_tool_list_change_is_announced_once_after_initialized() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let (client, server) = tokio::io::duplex(1 << 20);
    let (srv_rx, srv_tx) = tokio::io::split(server);
    tokio::spawn(async move {
        if let Ok(running) = rmcp::ServiceExt::serve(svc, (srv_rx, srv_tx)).await {
            let _ = running.waiting().await;
        }
    });
    let (rx, mut tx) = tokio::io::split(client);
    let mut lines = BufReader::new(rx).lines();
    let mut send = async |frame: serde_json::Value| {
        tx.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
        tx.flush().await.unwrap();
    };
    let mut announced = 0;
    // The next frame with `id`, counting announcements on the way.
    let mut answer = async |id: u64, announced: &mut u32| -> serde_json::Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
                .await
                .expect("the server answers")
                .unwrap()
                .expect("the pipe stays open");
            let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
            if msg["method"] == LIST_CHANGED {
                *announced += 1;
            } else if msg["id"] == id {
                return msg;
            }
        }
    };

    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2024-11-05", "capabilities": {},
        "clientInfo": {"name": "t", "version": "0"}}}),
    )
    .await;
    let init = answer(1, &mut announced).await;
    assert_eq!(
        init["result"]["capabilities"]["tools"]["listChanged"], true,
        "{init}"
    );
    assert_eq!(announced, 0, "nothing is announced before initialized");

    for _ in 0..2 {
        send(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    }
    for id in 2..=4 {
        send(serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"})).await;
        let list = answer(id, &mut announced).await;
        assert!(
            list["result"]["tools"]
                .as_array()
                .is_some_and(|t| !t.is_empty()),
            "{list}"
        );
    }
    // Anything still on its way arrives before a later answer.
    tokio::time::sleep(Duration::from_millis(200)).await;
    send(serde_json::json!({"jsonrpc": "2.0", "id": 5, "method": "ping"})).await;
    answer(5, &mut announced).await;
    assert_eq!(announced, 1, "announced exactly once");
}
