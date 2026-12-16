// The proposer-key flow end to end, through the real tools
// (`present_proposer_registration`, `submit_proposer_signature`,
// `propose_reviewed_batch`) against a loopback double that is both the RPC
// and Safe's services: the Queue Service (`/queue/api/v1/...`, delegates and
// proposals) and the Transaction Service's Safe-details read, the only call
// that stays there.
//
// - Base and HyperEVM hold one Safe address. An approval shown
//   for HyperEVM queues HyperEVM's reviewed batch, and when Safe's service
//   refuses, it hands over HyperEVM's exact saved file, never Base's.
// - The queued proposal is signed by the approved proposer key: the service
//   recovers the proposer from the one signature, and it is the key.
// - The delegate typed data is the Queue Service's: the double recovers the
//   delegator over Orbit's own hash with the body's chain and Safe, as the
//   service does, and refuses a self-delegation.
// - A key shown but never approved leaves an older Safe's
//   working operator route alone.
// - An approval Safe already holds (copied over from the Transaction Service)
//   asks the owner for nothing; a duplicate (409) delegate or proposal reads
//   back as success.
// - No request reaches a Transaction Service path other than Safe details.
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

const MODES: [&str; 5] = ["registered", "refused", "legacy", "carried", "duplicate"];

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
    /// Accepted delegate rows, as the service lists them (`chainId` a string).
    delegates: Vec<serde_json::Value>,
    delegate_posts: Vec<serde_json::Value>,
    /// `(path, body, safeTxHash)` per proposal POST.
    proposals: Vec<(String, serde_json::Value, B256)>,
    /// Every request outside the Queue Service and the Safe-details read.
    strays: Vec<String>,
    /// Safe service requests per `METHOD path` (hex ids folded), to check
    /// how many calls a flow spends.
    calls: std::collections::BTreeMap<String, u32>,
}

/// `GET /queue/api/v1/multisig-transactions/0xab…` → `GET /queue/api/v1/multisig-transactions/{id}`.
fn call_key(method: &Method, path: &str) -> String {
    let folded: Vec<&str> = path
        .split('/')
        .map(|seg| if seg.starts_with("0x") { "{id}" } else { seg })
        .collect();
    format!("{method} {}", folded.join("/"))
}

type Shared = Arc<Mutex<Double>>;

fn query(uri: &Uri, key: &str) -> Option<String> {
    uri.query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
        .map(str::to_owned)
}
fn query_address(uri: &Uri, key: &str) -> Option<Address> {
    query(uri, key)?.parse().ok()
}

fn detail(status: StatusCode, why: &str) -> axum::response::Response {
    (status, axum::Json(serde_json::json!({ "detail": why }))).into_response()
}

/// The Safe transaction hash the service computes from the body's own fields.
fn service_hash(b: &serde_json::Value) -> Option<B256> {
    let addr = |k: &str| -> Option<Address> {
        match &b[k] {
            serde_json::Value::Null => Some(Address::ZERO),
            v => v.as_str()?.parse().ok(),
        }
    };
    let uint = |k: &str| -> Option<U256> { b[k].as_str()?.parse().ok() };
    let data = match &b["data"] {
        serde_json::Value::Null => Vec::new(),
        v => alloy::hex::decode(v.as_str()?).ok()?,
    };
    let tx = crate::onboard::propose::SafeTx {
        to: addr("to")?,
        value: uint("value")?,
        data: data.into(),
        operation: u8::try_from(b["operation"].as_u64()?).ok()?,
        safeTxGas: uint("safeTxGas")?,
        baseGas: uint("baseGas")?,
        gasPrice: uint("gasPrice")?,
        gasToken: addr("gasToken")?,
        refundReceiver: addr("refundReceiver")?,
        nonce: uint("nonce")?,
    };
    Some(crate::onboard::propose::safe_tx_hash(
        b["safe"].as_str()?.parse().ok()?,
        b["chainId"].as_u64()?,
        &tx,
    ))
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
    if !path.starts_with("/_test/") {
        *d.calls.entry(call_key(&method, &path)).or_default() += 1;
    }
    if path == "/_test/log" {
        return axum::Json(serde_json::json!({
            "calls": d.calls,
            "delegate_posts": d.delegate_posts,
            "proposals": d.proposals.iter().map(|(p, b, _)| serde_json::json!({"path": p, "body": b})).collect::<Vec<_>>(),
            "strays": d.strays,
        }))
        .into_response();
    }
    if path == "/_test/seed_delegate" {
        let row: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        d.delegates.push(row);
        return StatusCode::NO_CONTENT.into_response();
    }
    if path == "/queue/api/v1/delegates" {
        if method == Method::POST {
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            d.delegate_posts.push(body.clone());
            if d.mode == "refused" {
                return detail(StatusCode::UNPROCESSABLE_ENTITY, "Signature is not valid");
            }
            let chain = body["chainId"].as_u64().expect("chainId is a JSON integer");
            let safe: Address = body["safe"].as_str().unwrap().parse().unwrap();
            let delegate: Address = body["delegate"].as_str().unwrap().parse().unwrap();
            let delegator: Address = body["delegator"].as_str().unwrap().parse().unwrap();
            if delegate == delegator {
                return detail(StatusCode::UNPROCESSABLE_ENTITY, "delegate equal to the delegator");
            }
            // As the service does: the signature is over the Queue Service domain
            // with this body's chain and Safe, for this hour or the last.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let signed = crate::onboard::proposer::delegate_candidates(
                delegate,
                chain,
                safe,
                now,
                body["signature"].as_str().unwrap(),
            )
            .unwrap()
            .iter()
            .any(|(_, a)| *a == delegator);
            if !signed {
                return detail(StatusCode::UNPROCESSABLE_ENTITY, "Signature is not valid");
            }
            let row = serde_json::json!({"safe": body["safe"], "delegate": body["delegate"],
                "delegator": body["delegator"], "label": body["label"], "chainId": chain.to_string()});
            d.delegates.push(row);
            if d.mode == "duplicate" {
                // Already there (a copy): the row exists and the POST says 409.
                return detail(StatusCode::CONFLICT, "Delegate already exists");
            }
            return (StatusCode::CREATED, axum::Json(serde_json::json!({}))).into_response();
        }
        let safe = query_address(&uri, "safe");
        let delegate = query_address(&uri, "delegate");
        let chain = query(&uri, "chainId");
        assert!(chain.is_some(), "a chain-scoped read carries chainId: {uri}");
        let rows: Vec<serde_json::Value> = d
            .delegates
            .iter()
            .filter(|row| {
                row["safe"].as_str().and_then(|a| a.parse().ok()) == safe
                    && row["delegate"].as_str().and_then(|a| a.parse().ok()) == delegate
                    && row["chainId"].as_str() == chain.as_deref()
            })
            .cloned()
            .collect();
        return axum::Json(serde_json::json!({"count": rows.len(), "next": null, "previous": null, "results": rows}))
            .into_response();
    }
    if path == "/queue/api/v1/multisig-transactions" && method == Method::POST {
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for gone in ["sender", "signature", "contractTransactionHash"] {
            assert!(body.get(gone).is_none(), "{gone} sent to the Queue Service: {body}");
        }
        let Some(hash) = service_hash(&body) else {
            return detail(StatusCode::UNPROCESSABLE_ENTITY, "malformed");
        };
        let sigs = body["signatures"].as_array().expect("signatures array");
        assert_eq!(sigs.len(), 1, "one proposer signature: {body}");
        let sig: alloy::primitives::Signature = sigs[0].as_str().unwrap().parse().unwrap();
        let proposer = sig.recover_address_from_prehash(&hash).unwrap();
        let chain = body["chainId"].as_u64().unwrap().to_string();
        let allowed = proposer == owner().address()
            || d.delegates.iter().any(|row| {
                row["delegate"].as_str().and_then(|a| a.parse::<Address>().ok()) == Some(proposer)
                    && row["delegator"].as_str().and_then(|a| a.parse::<Address>().ok())
                        == Some(owner().address())
                    && row["chainId"].as_str() == Some(chain.as_str())
            });
        if !allowed {
            return detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Signer is not an owner or a delegate",
            );
        }
        d.proposals.push((path.clone(), body, hash));
        if d.mode == "duplicate" {
            return detail(StatusCode::CONFLICT, "Transaction already exists");
        }
        return (
            StatusCode::CREATED,
            axum::Json(serde_json::json!({"safeTxHash": hash})),
        )
            .into_response();
    }
    if path.starts_with("/queue/api/v1/safes/") && path.ends_with("/multisig-transactions") {
        assert!(query(&uri, "chainId").is_some(), "{uri}");
        return axum::Json(serde_json::json!({"count": 0, "next": null, "previous": null, "results": []}))
            .into_response();
    }
    if let Some(rest) = path.strip_prefix("/queue/api/v1/multisig-transactions/") {
        let hash: B256 = rest.parse().unwrap();
        let found = d.proposals.iter().find(|(_, _, h)| *h == hash);
        return match found {
            Some((_, b, h)) => {
                let mut record = b.clone();
                record.as_object_mut().unwrap().remove("signatures");
                record["safeTxHash"] = serde_json::json!(h);
                record["chainId"] = serde_json::json!(b["chainId"].as_u64().unwrap().to_string());
                record["txHash"] = serde_json::Value::Null;
                record["failed"] = serde_json::Value::Null;
                record["confirmations"] = serde_json::json!([]);
                axum::Json(record).into_response()
            }
            None => detail(StatusCode::NOT_FOUND, "Not found"),
        };
    }
    // `GET /tx-service/{slug}/api/v1/safes/{safe}/`: indexed, with its threshold.
    if path.starts_with("/tx-service/") && path.contains("/api/v1/safes/") && path.ends_with('/')
        && path.matches('/').count() == 7
    {
        return axum::Json(serde_json::json!({"address": "indexed", "threshold": 1}))
            .into_response();
    }
    d.strays.push(format!("{method} {path}"));
    detail(StatusCode::NOT_FOUND, "removed")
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

    let seed = |delegate: Address| {
        let origin = origin.clone();
        async move {
            reqwest::Client::new()
                .post(format!("{origin}/_test/seed_delegate"))
                .json(&serde_json::json!({"safe": safe, "delegate": delegate,
                    "delegator": owner().address(), "label": "copied", "chainId": "999"}))
                .send()
                .await
                .unwrap();
        }
    };
    let no_strays = |posted: &serde_json::Value| {
        // Safe details are held, so one flow reads them at most once.
        let details: u64 = posted["calls"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(k, _)| k.starts_with("GET ") && k.ends_with("/api/v1/safes/{id}/"))
            .map(|(_, n)| n.as_u64().unwrap())
            .sum();
        assert!(details <= 1, "{mode}: Safe details read {details} times: {}", posted["calls"]);
        assert_eq!(
            posted["strays"],
            serde_json::json!([]),
            "a removed Transaction Service path was called"
        );
    };

    if mode == "legacy" {
        // A Safe approved earlier: the operator is its delegate (copied over
        // from the Transaction Service).
        seed(operator().address()).await;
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
        let sig: alloy::primitives::Signature = proposals[0]["body"]["signatures"][0]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            sig.recover_address_from_prehash(&hyper_digest).unwrap(),
            operator().address(),
            "the working operator route"
        );
        no_strays(&posted);
        return;
    }

    if mode == "carried" {
        // The owner approved the key on the Transaction Service, and Safe copied
        // it over: the key exists here, the approval is listed, nothing is asked.
        let key = crate::onboard::proposer_key::load_or_create(&state, 999, safe)
            .unwrap()
            .address();
        seed(key).await;
        let v = answer(
            &svc.present_proposer_registration(Parameters(PresentProposerRegistrationArgs {
                machine: Some("hyperevm-safe".into()),
            }))
            .await
            .unwrap(),
        );
        assert_eq!(v["outcome"], "registered", "{v}");
        assert_eq!(v["already_approved"], true, "{v}");
        assert!(v.get("presentation_id").is_none(), "nothing to sign: {v}");
        assert!(v.get("signing_link").is_none(), "nothing to sign: {v}");
        assert_eq!(v["proposal"]["outcome"], "proposed", "{v}");
        let posted = log().await;
        assert_eq!(posted["delegate_posts"], serde_json::json!([]), "{posted}");
        assert_eq!(posted["proposals"].as_array().unwrap().len(), 1, "{posted}");
        assert_eq!(
            crate::onboard::proposer_key::delegate_for(&state, 999, safe, operator().address()),
            key
        );
        no_strays(&posted);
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
    // What the owner signed is the Queue Service's typed data for this Safe.
    assert_eq!(shown["typed_data"]["domain"]["name"], "Safe Queue Service");
    assert_eq!(shown["typed_data"]["domain"]["chainId"], 999);
    let named: Address = shown["typed_data"]["domain"]["safe"].as_str().unwrap().parse().unwrap();
    assert_eq!(named, safe);
    assert_eq!(shown["typed_data"]["message"]["action"], "add");
    assert!(
        shown["signing_link"].as_str().unwrap().contains("#v=2&kind=delegate&chain=999&"),
        "{shown}"
    );
    let posted = log().await;
    no_strays(&posted);
    let delegate_posts = posted["delegate_posts"].as_array().unwrap();
    assert_eq!(delegate_posts.len(), 1, "{posted}");
    assert_eq!(delegate_posts[0]["chainId"], 999, "one-chain scope: {posted}");
    let delegator: Address = delegate_posts[0]["delegator"].as_str().unwrap().parse().unwrap();
    assert_eq!(delegator, owner().address());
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
    assert_eq!(proposal["path"], "/queue/api/v1/multisig-transactions", "{posted}");
    let body = &proposal["body"];
    assert_eq!(body["chainId"], 999, "{body}");
    let named: Address = body["safe"].as_str().unwrap().parse().unwrap();
    assert_eq!(named, safe);
    let sig: alloy::primitives::Signature =
        body["signatures"][0].as_str().unwrap().parse().unwrap();
    let sender = sig.recover_address_from_prehash(&hyper_digest).unwrap();
    assert_eq!(sender, key, "the proposer key proposes, not the operator");
    assert_ne!(sender, operator().address());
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
