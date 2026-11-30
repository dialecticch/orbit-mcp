//! Opt-in controller-driven acceptance against real Circle contracts on local forks.
//! Only this test can inject Iris; deployed builds always use Circle's fixed URL.
use super::*;
use crate::{
    bridges::{cctp_discover, metadata, metadata_rpc},
    chain::module::IERC20,
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    packages::{
        PackageManifest,
        registry::{InstalledPackage, PackageRegistry},
    },
    writes::build::{self, BridgeOrderArgs, CallSpec},
};
use alloy::{network::EthereumWallet, primitives::Bytes, signers::local::PrivateKeySigner};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cases {
    test_only: bool,
    manifest_path: PathBuf,
    cases: Vec<Case>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    source: Endpoint,
    destination: Endpoint,
    input_amount: String,
    min_output_amount: String,
    finality: String,
    output_dir: PathBuf,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    chain_id: u64,
    chain: String,
    rpc: String,
    safe: Address,
    module: Address,
    #[serde(default)]
    operator: Option<Address>,
}
fn private(path: &Path) {
    let path = path.canonicalize().expect("existing fixture path");
    assert!(path.starts_with("/private/tmp") || path.starts_with("/tmp"));
}
fn read(path: &Path) -> Value {
    private(path);
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn write(path: &Path, value: &Value) {
    private(path.parent().unwrap());
    crate::perms::write_private(path, &serde_json::to_vec_pretty(value).unwrap()).unwrap();
}
fn local(raw: &str) {
    let url = reqwest::Url::parse(raw).unwrap();
    assert_eq!(url.scheme(), "http");
    assert!(
        url.host_str()
            .and_then(|s| s.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
    );
    assert!(url.username().is_empty() && url.password().is_none());
}
async fn fixture_provider(endpoint: &Endpoint, providers: &Providers) {
    local(&endpoint.rpc);
    assert_eq!(
        crate::chain::chain_id_for(&endpoint.chain),
        Some(endpoint.chain_id)
    );
    let provider = providers.get(&endpoint.chain).unwrap();
    assert_eq!(provider.get_chain_id().await.unwrap(), endpoint.chain_id);
    let client: String = provider
        .raw_request("web3_clientVersion".into(), ())
        .await
        .unwrap();
    assert!(
        client.to_ascii_lowercase().contains("anvil"),
        "only explicit Anvil fixtures"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires explicit local Anvil cases, real Circle contracts and a fork-only attester"]
async fn six_direction_consumer_lifecycle() {
    let path = PathBuf::from(std::env::var("ORBIT_CCTP_CASES").expect("case manifest required"));
    private(&path);
    let cases: Cases = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(cases.test_only);
    private(&cases.manifest_path);
    let mut fixture = read(&cases.manifest_path);
    // Explicit unsigned fixture normalization, in memory only. This harness
    // does not test trusted-curator installation or rewrite the source file.
    assert!(
        fixture["verification"]["manifest_sig"].is_null()
            || fixture["verification"]["manifest_sig"] == ""
    );
    fixture["verification"]["manifest_sig"] = json!("");
    // A send takes its deployment facts only from a pinned install, so the in-memory copy is
    // signed by a disposable test curator that this harness pins. The bridge data stays the fixture's.
    fixture["curator"]["pubkey"] = json!(crate::packages::test_support::VECTORS_ADDR);
    crate::packages::test_support::sign_manifest(
        &mut fixture,
        crate::packages::test_support::VECTORS_KEY,
    );
    let manifest: PackageManifest = crate::packages::verify_manifest(&fixture).unwrap();
    let signed_manifest = serde_json::to_string(&fixture).unwrap();
    metadata::validate_manifest(&manifest).unwrap();
    let mode = std::env::var("ORBIT_CCTP_MODE").unwrap();
    assert!(mode == "build" || mode == "claim");
    let selected = std::env::var("ORBIT_CCTP_CASE").ok();
    let mut count = 0;
    for case in cases.cases {
        if selected.as_ref().is_some_and(|id| id != &case.id) {
            continue;
        }
        count += 1;
        private(&case.output_dir);
        local(&case.source.rpc);
        local(&case.destination.rpc);
        assert_ne!(case.source.chain_id, case.destination.chain_id);
        assert!(
            matches!(case.source.chain_id, 1 | 8453 | 999)
                && matches!(case.destination.chain_id, 1 | 8453 | 999)
        );
        let state = tempfile::Builder::new()
            .prefix("orbit-cctp-consumer-")
            .tempdir_in(&case.output_dir)
            .unwrap();
        let mut settings:Settings=serde_json::from_value(json!({
            "state_dir":state.path(),"mcp":{"mode":"read-write","event_chunk_size":100},
            "rpc_urls":{case.source.chain.clone():case.source.rpc,case.destination.chain.clone():case.destination.rpc},
            "safes":{"source":{"chain":case.source.chain,"safe":case.source.safe,"module":case.source.module,"operator_address":case.source.operator},
                     "destination":{"chain":case.destination.chain,"safe":case.destination.safe,"module":case.destination.module}}
        })).unwrap();
        settings.state_dir = Some(state.path().to_path_buf());
        settings
            .packages
            .trusted_curators
            .insert(manifest.curator.id.clone(), manifest.curator.pubkey);
        // Test-signed deployment fixture, never a claim about the curator's signature.
        PackageRegistry::new(settings.registry_dir())
            .install(
                "source",
                InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: None,
                    manifest: manifest.clone(),
                    content_hash: None,
                    signed_manifest: Some(signed_manifest.clone()),
                },
            )
            .unwrap();
        let providers = Providers::from_settings(&settings).await.unwrap();
        fixture_provider(&case.source, &providers).await;
        fixture_provider(&case.destination, &providers).await;
        let cfg = &settings.machines["source"];
        let route = metadata::route_for_machine(
            &settings,
            "source",
            &crate::bridges::selection::BridgeScope::Published,
            case.destination.chain_id,
        )
        .unwrap();
        let source = providers.get(&case.source.chain).unwrap();
        let destination = providers.get(&case.destination.chain).unwrap();
        let (source_block, dest_block) =
            metadata_rpc::verify_route(source, destination, Some(cfg.module), &route)
                .await
                .unwrap();
        let amount: U256 = case.input_amount.parse().unwrap();
        let minimum: U256 = case.min_output_amount.parse().unwrap();
        assert!(
            amount > U256::ZERO && amount <= U256::from(100_000_000u64),
            "bounded test amount"
        );
        metadata_rpc::verify_encoding(
            source,
            source_block,
            &route,
            case.destination.safe,
            amount,
            minimum,
        )
        .await
        .unwrap();
        if mode == "build" {
            let call = CallSpec::Bridge {
                order: BridgeOrderArgs {
                    bridge_id: 3,
                    dest_chain: case.destination.chain.clone(),
                    recipient: Some(format!("{:?}", case.destination.safe)),
                    input_token: format!("{:?}", route.source.usdc),
                    output_token: format!("{:?}", route.destination.usdc),
                    input_amount: case.input_amount.clone(),
                    min_output_amount: case.min_output_amount.clone(),
                    amounts: Default::default(),
                    fill_deadline_offset_s: None,
                    cctp_finality: Some(case.finality.clone()),
                },
            };
            let built = build::build_call_with_cctp(
                cfg,
                &InstructionLibrary::empty("local CCTP fixture"),
                &call,
                Some(&route),
            )
            .unwrap();
            write(
                &case.output_dir.join("packet.json"),
                &json!({"test_only":true,"id":case.id,"to":built.to,"data":built.data,
                "value":built.value.to_string(),"route":route,"call":call,"summary":serde_json::from_str::<Value>(&built.summary_json).unwrap(),
                "source_block":source_block,"destination_block":dest_block}),
            );
            continue;
        }
        let burn = read(&case.output_dir.join("burn.json"));
        let hash: B256 = burn["tx_hash"].as_str().unwrap().parse().unwrap();
        let receipt = source.get_transaction_receipt(hash).await.unwrap().unwrap();
        assert!(receipt.status());
        let block = receipt.block_number.unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&state.path().join("ops.db")).unwrap(),
        ));
        store
            .lock()
            .unwrap()
            .set_checkpoint(&cctp_discover::cursor_key("source"), block)
            .unwrap();
        let (burns, scanned) =
            cctp_discover::scan("source", cfg, &store, &providers, &settings, &route.source).await;
        assert!(scanned.is_some());
        let matching: Vec<_> = burns
            .iter()
            .filter(|b| b.source_tx == format!("{hash:?}"))
            .collect();
        assert_eq!(matching.len(), 1);
        let discovered = matching[0];
        assert_eq!(discovered.amount, amount);
        assert_eq!(discovered.mint_recipient, case.destination.safe);
        let mut pending = discovered.to_pending_with_route(
            &case.source.chain,
            &case.destination.chain,
            Some(route.clone()),
        );
        assert_eq!(pending.min_output_amount, case.min_output_amount);
        let op = OperationRow {
            id: discovered.op_id(),
            machine: "source".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(format!("{hash:?}")),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: discovered.burn_unix,
            updated_unix: discovered.burn_unix,
        };
        store.lock().unwrap().record_operation(&op).unwrap();
        let (again, _) =
            cctp_discover::scan("source", cfg, &store, &providers, &settings, &route.source).await;
        assert!(
            !again.iter().any(|b| b.source_tx == discovered.source_tx),
            "durable discovery deduplication"
        );
        let attested = read(&case.output_dir.join("attestation.json"));
        assert_eq!(attested["test_only"], true);
        let message: Bytes = attested["message"].as_str().unwrap().parse().unwrap();
        let attestation: Bytes = attested["attestation"].as_str().unwrap().parse().unwrap();
        metadata::verify_pending_message(&pending, &message).unwrap();
        let nonce = cctp::nonce_from_message(&message).unwrap();
        let checkpoint_path = case.output_dir.join("claim-checkpoint.json");
        let recovery_path = case.output_dir.join("claim-recovery.json");
        if !checkpoint_path.exists() && recovery_path.exists() {
            let recovery = read(&recovery_path);
            let claim: B256 = recovery["claim_tx"].as_str().unwrap().parse().unwrap();
            let receipt = destination
                .get_transaction_receipt(claim)
                .await
                .unwrap()
                .unwrap();
            assert!(receipt.status());
            let tx: Value = destination
                .raw_request("eth_getTransactionByHash".into(), (claim,))
                .await
                .unwrap();
            assert_eq!(
                tx["to"].as_str().unwrap().parse::<Address>().unwrap(),
                route.destination.message_transmitter
            );
            assert_eq!(
                tx["input"].as_str().unwrap().parse::<Bytes>().unwrap(),
                cctp::claim_calldata(&message, &attestation)
            );
            assert_eq!(nonce_used(&pending, &providers, nonce).await, Some(true));
            let claim_block = receipt.block_number.unwrap();
            let before = IERC20::new(route.destination.usdc, destination)
                .balanceOf(case.destination.safe)
                .block(claim_block.checked_sub(1).unwrap().into())
                .call()
                .await
                .unwrap();
            let block = destination
                .get_block_by_number(claim_block.into())
                .await
                .unwrap()
                .unwrap();
            pending.claim_tx = Some(format!("{claim:?}"));
            pending.claim_submitted_unix = Some(block.header.timestamp as i64);
            write(
                &checkpoint_path,
                &json!({"test_only":true,"source_tx":hash,"message":message,
                "pending":pending,"destination_before":before.to_string(),"recovered_from_actual_chain":true}),
            );
        }
        let checkpoint = checkpoint_path.exists().then(|| read(&checkpoint_path));
        if checkpoint.is_none() {
            assert_eq!(nonce_used(&pending, &providers, nonce).await, Some(false));
        }
        let body =
            json!({"messages":[{"status":"complete","message":message,"attestation":attestation}]})
                .to_string();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 8192];
                let _ = socket.read(&mut request).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        // Public Anvil test account; never loads a user's keystore or environment key.
        let signer: PrivateKeySigner =
            "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
                .parse()
                .unwrap();
        let wallet = EthereumWallet::from(signer);
        let claimer = crate::bridges::cctp_submit::Claimer::new(&wallet, &settings);
        let token = IERC20::new(route.destination.usdc, destination);
        let now = chrono::Utc::now().timestamp();
        let before = if let Some(checkpoint) = checkpoint {
            assert_eq!(checkpoint["source_tx"], json!(hash));
            assert_eq!(checkpoint["message"], json!(message));
            let restored: PendingBridge =
                serde_json::from_value(checkpoint["pending"].clone()).unwrap();
            assert_eq!(
                serde_json::to_value(&restored.cctp_route).unwrap(),
                serde_json::to_value(&pending.cctp_route).unwrap()
            );
            assert_eq!(restored.recipient, pending.recipient);
            assert_eq!(restored.source_tx, pending.source_tx);
            pending = restored;
            checkpoint["destination_before"]
                .as_str()
                .unwrap()
                .parse::<U256>()
                .unwrap()
        } else {
            let before = token.balanceOf(case.destination.safe).call().await.unwrap();
            let (first, _) = resolve_cctp_with_iris(
                &op,
                pending.clone(),
                &providers,
                &settings,
                Some(&claimer),
                now,
                &url,
            )
            .await;
            let first = first.expect("claim update");
            assert_eq!(first.0, status::PENDING);
            pending = serde_json::from_str(first.2.as_ref().unwrap()).unwrap();
            assert!(
                pending.claim_tx.is_some(),
                "actual claimer must submit: {:?}",
                first.1
            );
            write(
                &checkpoint_path,
                &json!({"test_only":true,"source_tx":hash,"message":message,
                "pending":pending,"destination_before":before.to_string()}),
            );
            before
        };
        let claim: B256 = pending
            .claim_tx
            .as_ref()
            .expect("actual claimer submitted")
            .parse()
            .unwrap();
        // Reconcile this exact hash; a delayed receipt never triggers another send.
        let claim_receipt = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if let Ok(Some(receipt)) = destination.get_transaction_receipt(claim).await {
                    break receipt;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("claim receipt timeout; resume the saved exact-hash checkpoint");
        assert!(claim_receipt.status());
        // Provider head caches and log visibility can lag the mined receipt.
        // Exercise repeated real resolver passes, preserving their cursor/state.
        let settled = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let (update, _) = resolve_cctp_with_iris(
                    &op,
                    pending.clone(),
                    &providers,
                    &settings,
                    Some(&claimer),
                    chrono::Utc::now().timestamp(),
                    &url,
                )
                .await;
                if let Some((status, _, detail)) = update {
                    if let Some(detail) = detail {
                        pending = serde_json::from_str(&detail).unwrap();
                    }
                    if status == status::EXECUTED {
                        break pending.clone();
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        })
        .await
        .expect("settlement not observed within 30s; preserve checkpoint, never resubmit");
        let claim_block = claim_receipt.block_number.unwrap();
        let before_at_block = token
            .balanceOf(case.destination.safe)
            .block(claim_block.checked_sub(1).unwrap().into())
            .call()
            .await
            .unwrap();
        let after = token
            .balanceOf(case.destination.safe)
            .block(claim_block.into())
            .call()
            .await
            .unwrap();
        assert_eq!(
            before, before_at_block,
            "recorded pre-claim balance agrees with chain history"
        );
        let current = token.balanceOf(case.destination.safe).call().await.unwrap();
        let received: U256 = settled.received_amount.as_ref().unwrap().parse().unwrap();
        assert!(received >= minimum && received <= amount);
        assert_eq!(after - before, received);
        assert_eq!(nonce_used(&settled, &providers, nonce).await, Some(true));
        let replay = claimer.submit(&settled, &message, &attestation).await;
        assert!(replay.is_err(), "real transmitter must refuse replay");
        let (third, _) = resolve_cctp_with_iris(
            &op,
            settled.clone(),
            &providers,
            &settings,
            Some(&claimer),
            now + 2,
            &url,
        )
        .await;
        let third = third.expect("repeated resolution result");
        assert_eq!(third.0, status::EXECUTED, "repeated resolution: {third:?}");
        assert_eq!(
            token.balanceOf(case.destination.safe).call().await.unwrap(),
            current
        );
        server.abort();
        write(
            &case.output_dir.join("consumer-result.json"),
            &json!({"test_only":true,"id":case.id,"passed":true,
            "unsigned_fixture":true,"production_iris":false,"real_circle_contracts":true,"source_tx":hash,"claim_tx":claim,
            "claim_receipt":claim_receipt,"pending":settled,"destination_before":before.to_string(),"destination_after":after.to_string(),"balance_observation_block":claim_block,"destination_current":current.to_string(),
            "discovery_deduplicated":true,"replay_refused":true,"repeated_resolution_no_second_credit":true}),
        );
        println!("{} {mode} PASS", case.id);
    }
    assert!(count > 0, "selected case exists");
}
