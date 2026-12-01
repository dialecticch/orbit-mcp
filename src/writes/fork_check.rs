//! A configured practice endpoint (`dev_rpc_urls.<chain>`) must prove it is a test copy before Orbit sends to it.
//! Uses three generic test-node methods, with no provider names or thresholds.

const FORK_METHODS: [&str; 3] = ["anvil_nodeInfo", "hardhat_metadata", "evm_snapshot"];

pub async fn verify_is_fork(url: &str) -> Result<(), String> {
    let refused = || {
        "the configured practice endpoint is not a test copy, so nothing was sent; check \
         `dev_rpc_urls` for this chain"
            .to_string()
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| refused())?;
    for method in FORK_METHODS {
        let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":[]});
        crate::chain::pacing::wait_turn(url).await;
        let Ok(resp) = client
            .post(url)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
        else {
            continue;
        };
        let Ok(bytes) = resp.bytes().await else {
            continue;
        };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if v.get("error").is_none() && v.get("result").is_some_and(|r| !r.is_null()) {
            return Ok(());
        }
    }
    Err(refused())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A JSON-RPC stand-in that answers only the methods in `known`.
    async fn stub(known: &'static [&'static str]) -> String {
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| async move {
                let m = req["method"].as_str().unwrap_or_default().to_string();
                let body = if known.contains(&m.as_str()) {
                    serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":{"ok":true}})
                } else {
                    serde_json::json!({"jsonrpc":"2.0","id":req["id"],
                        "error":{"code":-32601,"message":"the method does not exist/is not available"}})
                };
                axum::Json(body)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    #[tokio::test]
    async fn an_anvil_hardhat_or_virtual_testnet_is_a_fork() {
        for m in [
            &["anvil_nodeInfo"][..],
            &["hardhat_metadata"][..],
            &["evm_snapshot"][..],
        ] {
            verify_is_fork(&stub(m).await).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_live_rpc_is_refused_and_the_reason_has_no_url() {
        let url = stub(&["eth_chainId"]).await;
        let why = verify_is_fork(&url).await.unwrap_err();
        assert!(why.contains("not a test copy"), "{why}");
        assert!(!why.contains("127.0.0.1"), "{why}");
    }

    #[tokio::test]
    async fn an_unreachable_endpoint_is_refused_not_assumed() {
        assert!(verify_is_fork("http://127.0.0.1:1").await.is_err());
    }
}
