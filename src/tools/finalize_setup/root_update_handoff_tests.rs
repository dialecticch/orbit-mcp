use super::super::{BatchPreimage, Binding, PreviousRoot, ReviewKind, ShownCall, binding_path};
use alloy::primitives::{B256, U256};

/// Write a reviewed root update for `demo`: its binding and the saved review.
fn save_update(svc: &crate::tools::Service, previous: bool) -> B256 {
    let cfg = svc.machine_cfg("demo").unwrap();
    let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap();
    let call = ShownCall {
        to: cfg.module,
        data: "0x12345678".into(),
        value: U256::ZERO,
    };
    let binding = Binding {
        machine: "demo".into(),
        chain: cfg.chain.clone(),
        chain_id,
        safe: cfg.safe,
        module: cfg.module,
        rootfile: "r".into(),
        file_hash: B256::ZERO,
        root: B256::repeat_byte(3),
        from_block: 0,
        preimage: BatchPreimage {
            safe: cfg.safe,
            chain_id,
            nonce: 4,
            calls: vec![call.clone()],
            value_route: false,
        },
        previous: previous.then(|| PreviousRoot {
            source: "s".into(),
            root: B256::repeat_byte(1),
            file_hash: B256::ZERO,
        }),
        finalized: false,
        kind: ReviewKind::Root,
        settings: None,
    };
    let digest = crate::onboard::batch_show::digest(&binding.preimage).unwrap();
    let state = svc.settings().state_dir();
    let bpath = binding_path(&state, "demo");
    std::fs::create_dir_all(bpath.parent().unwrap()).unwrap();
    std::fs::write(bpath, serde_json::to_vec(&binding).unwrap()).unwrap();
    let tx = serde_json::json!({"chainId": chain_id.to_string(), "transactions": [
        {"to": call.to, "data": call.data, "value": "0"}]});
    let tx_text = serde_json::to_string(&tx).unwrap();
    let body = format!(
        r#"{{"reviewed_batch":{},"primary_action":{{"label":"Review","url":"https://app.safe.global/x"}},"tx_builder_json":{tx_text}}}"#,
        serde_json::json!({"safe": "demo", "expected_safe": cfg.safe,
            "expected_chain_id": chain_id, "safe_tx_hash": digest})
    );
    let saved = serde_json::json!({"binding": binding, "body": body, "tx_builder_json": tx_text});
    let path = super::super::artifact_path(&state, "demo", digest);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    digest
}

/// A saved, matching root-update review is handed back with its
/// link and file; a first-setup binding (no previous root) is not.
#[tokio::test]
async fn a_waiting_update_hands_back_its_link_and_file() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    assert!(svc.pending_root_update_handoff("demo").is_none());
    let digest = save_update(&svc, true);
    let handoff = svc.pending_root_update_handoff("demo").expect("a handoff");
    assert_eq!(handoff["state"], "waiting");
    assert_eq!(
        handoff["reviewed_batch"]["safe_tx_hash"],
        serde_json::json!(digest)
    );
    assert_eq!(
        handoff["tx_builder_json"]["transactions"][0]["data"],
        "0x12345678"
    );
    assert!(handoff["primary_action"].is_object(), "{handoff}");
    save_update(&svc, false);
    assert!(svc.pending_root_update_handoff("demo").is_none());
}
