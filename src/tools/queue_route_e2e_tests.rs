// The proposer-key flow end to end, through the real tools
// (`present_proposer_registration`, `submit_proposer_signature`,
// `propose_reviewed_batch`) against a loopback double that is both the RPC
// and Safe's transaction service.
//
// - Base and HyperEVM hold one Safe address. An approval shown
//   for HyperEVM queues HyperEVM's reviewed batch, and when Safe's service
//   refuses, it hands over HyperEVM's exact saved file, never Base's.
// - The queued proposal is signed by the approved proposer key: the sender is
//   the key, and its signature over the reviewed digest recovers to it.
// - A key shown but never approved leaves an older Safe's
//   working operator route alone.
//
// The service host is an env seam (`ORBIT_TX_SERVICE_URL`), so the flow runs
// in a child process, never in this parallel test process.
use alloy::signers::{Signer, local::PrivateKeySigner};
use axum::{
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::IntoResponse,
};
use std::sync::{Arc, Mutex};

const MODES: [&str; 3] = ["registered", "refused", "legacy"];

/// Test-only keys, used only against this test's loopback double.
fn owner() -> PrivateKeySigner {
    PrivateKeySigner::from_bytes(&B256::repeat_byte(0x22)).unwrap()
}
fn operator() -> PrivateKeySigner {
    PrivateKeySigner::from_bytes(&B256::repeat_byte(0x33)).unwrap()
}

#[derive(Default)]
struct Double {
    mode: String,
    /// `(slug, row)` per accepted delegate registration.
    delegates: Vec<(String, serde_json::Value)>,
    delegate_posts: Vec<String>,
    /// `(path, body)` per proposal POST.
    proposals: Vec<(String, serde_json::Value)>,
}

type Shared = Arc<Mutex<Double>>;

fn slug_of(path: &str) -> String {
    path.split('/').nth(2).unwrap_or_default().to_owned()
}

fn query_address(uri: &Uri, key: &str) -> Option<Address> {
    uri.query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))?
        .parse()
        .ok()
}

async fn double(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    bytes: Bytes,
) -> axum::response::Response {
    let path = uri.path().to_owned();
    if path.starts_with("/rpc/") {
        return rpc(&path, &bytes);
    }
    let mut d = shared.lock().unwrap();
    if path == "/_test/log" {
        return axum::Json(serde_json::json!({
            "delegate_posts": d.delegate_posts,
            "proposals": d.proposals.iter().map(|(p, b)| serde_json::json!({"path": p, "body": b})).collect::<Vec<_>>(),
        }))
        .into_response();
    }
    let slug = slug_of(&path);
    if path.ends_with("/api/v2/delegates/") {
        if method == Method::POST {
            d.delegate_posts.push(path.clone());
            if d.mode == "refused" {
                return (
                    StatusCode::BAD_REQUEST,
                    "{\"nonFieldErrors\":[\"Signature is not valid\"]}",
                )
                    .into_response();
            }
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            d.delegates.push((slug, body));
            return (StatusCode::CREATED, axum::Json(serde_json::json!({}))).into_response();
        }
        let safe = query_address(&uri, "safe");
        let delegate = query_address(&uri, "delegate");
        let rows: Vec<serde_json::Value> = d
            .delegates
            .iter()
            .filter(|(s, row)| {
                *s == slug
                    && row["safe"].as_str().and_then(|a| a.parse().ok()) == safe
                    && row["delegate"].as_str().and_then(|a| a.parse().ok()) == delegate
            })
            .map(|(_, row)| {
                serde_json::json!({"safe": row["safe"], "delegate": row["delegate"], "delegator": row["delegator"], "label": row["label"]})
            })
            .collect();
        return axum::Json(serde_json::json!({"count": rows.len(), "next": null, "previous": null, "results": rows}))
            .into_response();
    }
    if path.ends_with("/multisig-transactions/") && path.contains("/v1/safes/") {
        if method == Method::POST {
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            d.proposals.push((path.clone(), body));
            return (StatusCode::CREATED, axum::Json(serde_json::json!({}))).into_response();
        }
        return axum::Json(serde_json::json!({"count": 0, "next": null, "previous": null, "results": []}))
            .into_response();
    }
    if let Some(rest) = path.split("/v1/multisig-transactions/").nth(1) {
        let hash = rest.trim_end_matches('/').to_lowercase();
        let found = d.proposals.iter().find(|(p, b)| {
            slug_of(p) == slug
                && b["contractTransactionHash"].as_str().map(str::to_lowercase) == Some(hash.clone())
        });
        return match found {
            Some((p, b)) => {
                let safe = p.split("/v1/safes/").nth(1).unwrap().split('/').next().unwrap();
                let mut record = b.clone();
                record["safe"] = serde_json::json!(safe);
                record["safeTxHash"] = b["contractTransactionHash"].clone();
                axum::Json(record).into_response()
            }
            None => (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({}))).into_response(),
        };
    }
    // `GET v1/safes/{safe}/`: indexed.
    axum::Json(serde_json::json!({"address": "indexed"})).into_response()
}

fn rpc(path: &str, bytes: &Bytes) -> axum::response::Response {
    let call: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let name = call["method"].as_str().unwrap_or_default();
    assert!(
        !name.contains("send") && !name.contains("sign"),
        "unexpected mutation {name}"
    );
    let result: String = match name {
        "eth_chainId" => match path.trim_start_matches("/rpc/") {
            "base" => "0x2105".into(),
            "hyperevm" => "0x3e7".into(),
            _ => "0x1".into(),
        },
        "eth_getCode" => "0x01".into(),
        "eth_blockNumber" => "0x10".into(),
        "eth_call" => {
            let input = call["params"][0]["input"]
                .as_str()
                .or_else(|| call["params"][0]["data"].as_str())
                .unwrap_or("");
            if input.starts_with("0xa0e67e2b") {
                // getOwners(): one owner.
                format!(
                    "0x{:064x}{:064x}{:0>64}",
                    32,
                    1,
                    alloy::hex::encode(owner().address())
                )
            } else if input.starts_with("0xaffed0e0") {
                // nonce(): the reviewed batch's nonce.
                format!("0x{:064x}", binding().preimage.nonce)
            } else {
                format!("0x{:064x}", 0)
            }
        }
        _ => "0x0".into(),
    };
    axum::Json(serde_json::json!({"jsonrpc": "2.0", "id": call["id"], "result": result}))
        .into_response()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_proposer_key_flow_end_to_end_on_one_safe_address_across_networks() {
    for mode in MODES {
        let shared: Shared = Arc::new(Mutex::new(Double {
            mode: mode.into(),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new()
                    .fallback(axum::routing::any(double))
                    .with_state(shared),
            )
            .await
            .unwrap();
        });
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::finalize_setup::tests::queue_route_fallback::e2e::proposer_key_flow_probe",
                    "--ignored",
                    "--nocapture",
                ])
                .env("ORBIT_TX_SERVICE_URL", &origin)
                .env("ORBIT_TEST_QUEUE_MODE", mode)
                .env(
                    "ORBIT_TEST_QUEUE_OPERATOR_KEY",
                    alloy::hex::encode(operator().to_bytes()),
                )
                .env_remove("ORBIT_SAFE_SERVICE_TOKEN_FILE")
                .env_remove("ORBIT_SAFE_SERVICE_ORIGIN")
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        server.abort();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{mode}: {stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn answer(r: &rmcp::model::CallToolResult) -> serde_json::Value {
    serde_json::from_str(&crate::tools::tests::tool_text(r)).unwrap()
}

#[tokio::test]
#[ignore = "invoked in an isolated process by the_proposer_key_flow_end_to_end_on_one_safe_address_across_networks"]
async fn proposer_key_flow_probe() {
    use crate::onboard::setup_plan::{ProposalTransport, SetupPlan};
    use crate::tools::write_tools::{
        PresentProposerRegistrationArgs, ProposeReviewedBatchArgs, SubmitProposerSignatureArgs,
    };
    use rmcp::handler::server::wrapper::Parameters;
    let origin = std::env::var("ORBIT_TX_SERVICE_URL").unwrap();
    let mode = std::env::var("ORBIT_TEST_QUEUE_MODE").unwrap();
    let dir = temporary();
    // One Safe address on Base and on HyperEVM. Base sorts first, so a lookup
    // by address alone would pick it.
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        for chain in ["base", "hyperevm"] {
            s.rpc_urls.insert(
                chain.into(),
                crate::settings::Endpoints::One(format!("{origin}/rpc/{chain}")),
            );
            let mut cfg = s.machines["demo"].clone();
            cfg.chain = chain.into();
            cfg.default_context = false;
            s.machines.insert(format!("{chain}-safe"), cfg);
        }
        s.signer =
            crate::settings::SignerConfig::PrivateKey(crate::settings::PrivateKeySignerConfig {
                env: "ORBIT_TEST_QUEUE_OPERATOR_KEY".into(),
            });
        s.mcp.dev_mode = true;
    })
    .await;
    let settings = svc.settings();
    let state = settings.state_dir();
    let safe = settings.machines["hyperevm-safe"].safe;
    assert_eq!(settings.machines["base-safe"].safe, safe);
    // HyperEVM's setup is on owner export when its owner approves
    // the proposal key; the approval moves it to the Safe app queue.
    for (chain, transport) in [
        ("base", ProposalTransport::OwnerExport),
        ("hyperevm", ProposalTransport::OwnerExport),
    ] {
        crate::onboard::setup_plan::record(
            &state,
            chain,
            &SetupPlan {
                package_ids: vec!["dialectic/starter-kit".into()],
                proposal_transport: transport,
            },
        )
        .unwrap();
    }
    let transport = |chain: &str| {
        crate::onboard::setup_plan::load(&state, chain)
            .unwrap()
            .unwrap()
            .proposal_transport
    };
    let (base_digest, base_file) = save_waiting(&svc, "base-safe", 8453);
    let (hyper_digest, hyper_file) = save_waiting(&svc, "hyperevm-safe", 999);
    assert_ne!(base_digest, hyper_digest);
    assert_ne!(base_file, hyper_file);
    let log = || async {
        reqwest::get(format!("{origin}/_test/log"))
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()
    };

    if mode == "legacy" {
        // A Safe approved earlier: the operator is its delegate.
        let delegates_url = format!("{origin}/tx-service/hyper/api/v2/delegates/");
        reqwest::Client::new()
            .post(&delegates_url)
            .json(&serde_json::json!({"safe": safe, "delegate": operator().address(), "delegator": owner().address(), "signature": "0x", "label": "Orbit operator"}))
            .send()
            .await
            .unwrap();
        // The approval is shown (the key is created), but never submitted.
        let shown = answer(
            &svc.present_proposer_registration(Parameters(PresentProposerRegistrationArgs {
                machine: Some("hyperevm-safe".into()),
            }))
            .await
            .unwrap(),
        );
        let key: Address = shown["delegate"].as_str().unwrap().parse().unwrap();
        assert_ne!(key, operator().address());
        assert_eq!(
            crate::onboard::proposer_key::delegate_for(&state, 999, safe, operator().address()),
            operator().address(),
            "an unapproved key changes nothing"
        );
        let v = answer(
            &svc.propose_reviewed_batch(Parameters(ProposeReviewedBatchArgs {
                safe: "hyperevm-safe".into(),
                safe_tx_hash: hyper_digest,
            }))
            .await
            .unwrap(),
        );
        assert_eq!(v["outcome"], "proposed", "{v}");
        let posted = log().await;
        let proposals = posted["proposals"].as_array().unwrap();
        assert_eq!(proposals.len(), 1, "{posted}");
        let sender: Address = proposals[0]["body"]["sender"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(sender, operator().address(), "the working operator route");
        return;
    }

    // The owner is shown the approval for HyperEVM and signs it.
    let shown = answer(
        &svc.present_proposer_registration(Parameters(PresentProposerRegistrationArgs {
            machine: Some("hyperevm-safe".into()),
        }))
        .await
        .unwrap(),
    );
    let key: Address = shown["delegate"].as_str().unwrap().parse().unwrap();
    let digest: B256 = shown["digest"].as_str().unwrap().parse().unwrap();
    let signature = owner().sign_hash(&digest).await.unwrap();
    let v = answer(
        &svc.submit_proposer_signature(Parameters(SubmitProposerSignatureArgs {
            presentation_id: shown["presentation_id"].as_str().unwrap().into(),
            signature: format!("0x{}", alloy::hex::encode(signature.as_bytes())),
        }))
        .await
        .unwrap(),
    );
    let posted = log().await;
    let delegate_posts = posted["delegate_posts"].as_array().unwrap();
    assert_eq!(delegate_posts.len(), 1, "{posted}");
    assert!(
        delegate_posts[0].as_str().unwrap().contains("/tx-service/hyper/"),
        "{posted}"
    );
    let proposals = posted["proposals"].as_array().unwrap();

    if mode == "refused" {
        // HyperEVM's exact saved file and HyperEVM's link; never Base's.
        assert_eq!(v["outcome"], "registration_refused", "{v}");
        assert_eq!(v["route"], "owner_export");
        assert_eq!(v["tx_builder_json"].as_str(), Some(hyper_file.as_str()));
        assert_eq!(v["reviewed_batch"]["safe_tx_hash"], serde_json::json!(hyper_digest));
        let url = v["primary_action"]["url"].as_str().unwrap();
        assert!(url.contains("safe=hyper-evm:"), "{url}");
        assert!(proposals.is_empty(), "nothing is queued: {posted}");
        assert_eq!(
            transport("hyperevm"),
            ProposalTransport::OwnerExport,
            "a refused approval keeps the file route"
        );
        assert_eq!(
            crate::onboard::proposer_key::delegate_for(&state, 999, safe, operator().address()),
            operator().address(),
            "a refused approval leaves the key unused"
        );
        return;
    }

    // Registered: HyperEVM's reviewed batch is queued at once, signed by the
    // approved proposer key; Base's is not touched.
    assert_eq!(v["outcome"], "registered", "{v}");
    assert_eq!(
        transport("hyperevm"),
        ProposalTransport::SafeService,
        "the approval moves owner export to the queue"
    );
    assert_eq!(
        transport("base"),
        ProposalTransport::OwnerExport,
        "another network's plan is untouched"
    );
    assert_eq!(v["proposal"]["outcome"], "proposed", "{v}");
    let queue = crate::kit_chain::safe_queue_url("hyperevm", safe).unwrap();
    assert_eq!(v["primary_action"]["url"], queue.as_str(), "{v}");
    assert_eq!(proposals.len(), 1, "{posted}");
    let proposal = &proposals[0];
    assert!(
        proposal["path"].as_str().unwrap().starts_with("/tx-service/hyper/"),
        "{posted}"
    );
    let body = &proposal["body"];
    let hash: B256 = body["contractTransactionHash"].as_str().unwrap().parse().unwrap();
    assert_eq!(hash, hyper_digest);
    let sender: Address = body["sender"].as_str().unwrap().parse().unwrap();
    assert_eq!(sender, key, "the proposer key proposes, not the operator");
    assert_ne!(sender, operator().address());
    let sig: alloy::primitives::Signature = body["signature"].as_str().unwrap().parse().unwrap();
    assert_eq!(sig.recover_address_from_prehash(&hyper_digest).unwrap(), key);
    // The receipt and the key's approval belong to HyperEVM alone.
    let store = crate::onboard::quick_setup::Store::new(state.join("quick-setup"));
    let receipt = store
        .get(
            "hyperevm",
            crate::onboard::quick_setup::QuickSetupState::ProposerSet,
        )
        .unwrap()
        .unwrap();
    assert_eq!(receipt.actual, Some(key));
    assert!(
        store
            .get("base", crate::onboard::quick_setup::QuickSetupState::ProposerSet)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        crate::onboard::proposer_key::delegate_for(&state, 999, safe, operator().address()),
        key
    );
    assert_eq!(
        crate::onboard::proposer_key::delegate_for(&state, 8453, safe, operator().address()),
        operator().address()
    );
}
