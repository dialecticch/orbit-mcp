//! DIA-3418 test support: the owner's wallet signature for an owner-page request.
//!
//! The test owner is a fixed throwaway key that controls the test Safe on a stub chain connection.
//! A signed request is confirmed exactly as the page does it: ask for the question, sign the text
//! Orbit returns, send the answer in the signature header with the same body.

#![allow(dead_code)]

use alloy::primitives::Address;
use alloy::signers::{SignerSync as _, local::PrivateKeySigner};
use base64::Engine as _;

/// The header the page sends the owner's answer in.
pub const HEADER: &str = "x-orbit-owner-signature";

/// A throwaway test key. Never funded, never used outside tests.
pub fn owner_signer() -> PrivateKeySigner {
    PrivateKeySigner::from_slice(&[0x11; 32]).expect("a valid test key")
}

pub fn owner() -> Address {
    owner_signer().address()
}

/// A JSON-RPC stand-in whose Safe owner list is exactly `owners`, threshold 1.
pub async fn owners_rpc(owners: Vec<Address>) -> String {
    owners_rpc_on(owners, "0x1").await
}

/// [`owners_rpc`] answering `eth_chainId` with `chain_id` (hex).
pub async fn owners_rpc_on(owners: Vec<Address>, chain_id: &'static str) -> String {
    use alloy::sol_types::SolValue as _;
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
            let owners = owners.clone();
            async move {
                let id = req["id"].clone();
                let data = req["params"][0]["input"]
                    .as_str()
                    .or(req["params"][0]["data"].as_str())
                    .unwrap_or_default()
                    .to_string();
                let result = match req["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => serde_json::json!(chain_id),
                    "eth_blockNumber" => serde_json::json!("0x10"),
                    "eth_call" if data.starts_with("0xe75235b8") => serde_json::json!(format!(
                        "0x{}",
                        alloy::hex::encode(alloy::primitives::U256::from(1).abi_encode())
                    )),
                    "eth_call" => serde_json::json!(format!(
                        "0x{}",
                        alloy::hex::encode((owners,).abi_encode_params())
                    )),
                    _ => serde_json::Value::Null,
                };
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":id,"result":result}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://127.0.0.1:{port}")
}

/// The question the page gets for `path` + `body` (the exact body text), or the refusal body.
pub async fn begin(
    client: &reqwest::Client,
    origin: &str,
    token: &str,
    path: &str,
    body: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let r = client
        .post(format!("{origin}/api/owner-sign/begin"))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({"path": path, "body": body}))
        .send()
        .await
        .unwrap();
    let ok = r.status().is_success();
    let v: serde_json::Value = r.json().await.unwrap_or_default();
    if ok { Ok(v) } else { Err(v) }
}

/// The header value answering `question` with `signer`.
pub fn answer(question: &serde_json::Value, signer: &PrivateKeySigner) -> String {
    let message = question["message_to_sign"]
        .as_str()
        .expect("a text to sign");
    let sig = signer.sign_message_sync(message.as_bytes()).unwrap();
    let proof = serde_json::json!({
        "confirm": question["confirm"],
        "signature": format!("0x{}", alloy::hex::encode(sig.as_bytes())),
    });
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&proof).unwrap())
}

/// Ask for the question for `path` + `body` and answer it with `signer`.
pub async fn header_signed_by(
    client: &reqwest::Client,
    origin: &str,
    token: &str,
    path: &str,
    body: &str,
    signer: &PrivateKeySigner,
) -> Result<String, serde_json::Value> {
    let q = begin(client, origin, token, path, body).await?;
    Ok(answer(&q, signer))
}

/// [`header_signed_by`] with the test owner; panics on a refusal.
pub async fn header(
    client: &reqwest::Client,
    origin: &str,
    token: &str,
    path: &str,
    body: &str,
) -> String {
    header_signed_by(client, origin, token, path, body, &owner_signer())
        .await
        .unwrap_or_else(|refused| panic!("the test owner's question was refused: {refused}"))
}

/// POST `body` to `path` as the owner on the page: same origin, and the owner's signature when the
/// route asks for one for this request (none when it says none is needed).
pub async fn post_as_owner(
    client: &reqwest::Client,
    origin: &str,
    token: &str,
    path: &str,
    body: &str,
) -> reqwest::Response {
    let mut r = client
        .post(format!("{origin}{path}"))
        .bearer_auth(token.trim())
        .header("origin", origin)
        .header("content-type", "application/json")
        .body(body.to_string());
    match begin(client, origin, token, path, body).await {
        Ok(q) => r = r.header(HEADER, answer(&q, &owner_signer())),
        Err(v) if v["code"] == "owner_signature_not_needed" => {}
        Err(v) => panic!("the test owner's question was refused: {v}"),
    }
    r.send().await.unwrap()
}
