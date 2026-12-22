use super::super::{BatchPreimage, Binding, PreviousRoot, ReviewKind, ShownCall, binding_path};
use alloy::primitives::{B256, U256};

/// Write a reviewed root update for `demo`: its binding and the saved review.
fn save_update(svc: &crate::tools::Service, previous: bool) -> B256 {
    save_update_at(svc, previous, 4)
}

/// [`save_update`] with the batch's nonce: another nonce is another batch.
fn save_update_at(svc: &crate::tools::Service, previous: bool, nonce: u64) -> B256 {
    let previous = previous.then(|| B256::repeat_byte(1));
    save_update_between(svc, previous, B256::repeat_byte(3), nonce)
}

/// [`save_update_at`] from the permissions `previous` to `root`; no `previous` is a first setup, and a
/// zero one is a finished setup without permissions.
pub(crate) fn save_update_between(
    svc: &crate::tools::Service,
    previous: Option<B256>,
    root: B256,
    nonce: u64,
) -> B256 {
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
        root,
        from_block: 0,
        preimage: BatchPreimage {
            safe: cfg.safe,
            chain_id,
            nonce,
            calls: vec![call.clone()],
            value_route: false,
        },
        previous: previous.map(|root| match root {
            B256::ZERO => PreviousRoot::none_yet(),
            root => PreviousRoot {
                source: "s".into(),
                root,
                file_hash: B256::ZERO,
            },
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

/// #367: the waiting update carries the sentence Orbit composed for that batch (the removal's), and
/// only for it. None without one; a later batch gets none of the earlier one's; a record naming
/// another batch is never shown; nothing is kept without the batch's saved review.
#[tokio::test]
async fn a_waiting_update_says_what_it_does_for_its_own_batch_only() {
    use super::super::{owner_sentence_for, owner_sentence_path, save_owner_sentence};
    use crate::owner::hyperliquid_signer::{REMOVAL_PREPARED, REMOVAL_PREPARED_STEP_ONLY};
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    // Nothing saved yet: no batch, no sentence.
    assert!(save_owner_sentence(&state, "demo", B256::repeat_byte(7), REMOVAL_PREPARED).is_err());
    let first = save_update_at(&svc, true, 4);
    // A batch without a sentence: the handoff has none.
    let h = svc.pending_root_update_handoff("demo").unwrap();
    assert!(h.get("owner_sentence").is_none(), "{h}");
    // The removal's own sentence, for its own batch.
    save_owner_sentence(&state, "demo", first, REMOVAL_PREPARED).unwrap();
    let h = svc.pending_root_update_handoff("demo").unwrap();
    assert_eq!(h["owner_sentence"], REMOVAL_PREPARED);
    // A new prepare is a new batch: the earlier sentence doesn't follow it.
    let second = save_update_at(&svc, true, 5);
    assert_ne!(first, second);
    let h = svc.pending_root_update_handoff("demo").unwrap();
    assert_eq!(
        h["reviewed_batch"]["safe_tx_hash"],
        serde_json::json!(second)
    );
    assert!(h.get("owner_sentence").is_none(), "{h}");
    // Its own sentence replaces nothing of the other's.
    save_owner_sentence(&state, "demo", second, REMOVAL_PREPARED_STEP_ONLY).unwrap();
    assert_eq!(
        svc.pending_root_update_handoff("demo").unwrap()["owner_sentence"],
        REMOVAL_PREPARED_STEP_ONLY
    );
    assert_eq!(
        owner_sentence_for(&state, "demo", first).as_deref(),
        Some(REMOVAL_PREPARED)
    );
    // A record that names another batch is never shown for this one.
    std::fs::write(
        owner_sentence_path(&state, "demo", second),
        serde_json::to_vec(&serde_json::json!({"safe_tx_hash": first, "sentence": "x"})).unwrap(),
    )
    .unwrap();
    assert!(owner_sentence_for(&state, "demo", second).is_none());
    // Its own digest but text Orbit never writes: not shown either.
    std::fs::write(
        owner_sentence_path(&state, "demo", second),
        serde_json::to_vec(
            &serde_json::json!({"safe_tx_hash": second, "sentence": "Approve now."}),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(owner_sentence_for(&state, "demo", second).is_none());
    assert!(save_owner_sentence(&state, "demo", second, "Approve now.").is_err());
    assert!(
        svc.pending_root_update_handoff("demo")
            .unwrap()
            .get("owner_sentence")
            .is_none()
    );
}

/// Item 100: an update the Safe's nonce has moved past can never run: no file, no link, only
/// that it can't run. At or before its nonce, or with the nonce unread, the handoff stands.
#[test]
fn an_update_past_its_nonce_shows_no_file_only_that_it_cant_run() {
    use super::{UPDATE_CANNOT_RUN, card_for};
    let handoff = serde_json::json!({"state": "waiting", "reviewed_batch": {"safe": "demo"},
        "primary_action": {"url": "x"}, "tx_builder_json": {"t": 1}, "owner_sentence": "s"});
    for (live, kept) in [
        (Some(4), true),
        (Some(3), true),
        (None, true),
        (Some(5), false),
    ] {
        let card = card_for(handoff.clone(), live, 4, false);
        if kept {
            assert_eq!(card, handoff, "{live:?}");
        } else {
            assert_eq!(card["state"], "cannot_run");
            assert!(card["tx_builder_json"].is_null() && card["primary_action"].is_null());
            assert!(card.get("owner_sentence").is_none());
            assert_eq!(card["tell_the_user"], UPDATE_CANNOT_RUN);
        }
    }
}

/// Item 100: a finalized update waits for nothing.
#[tokio::test]
async fn a_finalized_update_has_no_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    save_update(&svc, true);
    assert!(svc.pending_root_update_handoff("demo").is_some());
    let state = svc.settings().state_dir();
    let path = binding_path(&state, "demo");
    let mut b: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    b["finalized"] = serde_json::json!(true);
    std::fs::write(&path, serde_json::to_vec(&b).unwrap()).unwrap();
    assert!(svc.pending_root_update_handoff("demo").is_none());
}

/// Security F4: without the live root read, a moved nonce can't tell "never ran" from "ran", so
/// the waiting update keeps its handoff and is never called one that can't run.
#[tokio::test]
async fn without_the_root_read_the_handoff_stands() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    save_update(&svc, true);
    let handoff = svc.pending_root_update_handoff("demo").unwrap();
    let card = svc.pending_root_update_card("demo", false).await.unwrap();
    assert_eq!(card, handoff);
    assert_eq!(card["state"], "waiting");
}

/// A withdrawn update is not waiting: no file and no link, with or without a chain read, and it
/// isn't proposed again. One the nonce has moved past still reads as unable to run.
#[tokio::test]
async fn a_withdrawn_update_no_longer_shows_as_waiting() {
    use super::super::discard::NonceState;
    use super::super::withdraw::{UPDATE_WITHDRAWN, withdraw_update};
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let digest = save_update(&svc, true);
    let state = svc.settings().state_dir();
    svc.refuse_withdrawn("demo", digest).unwrap();
    withdraw_update(
        &state,
        "demo",
        &svc.machine_cfg("demo").unwrap(),
        NonceState::Waiting,
        None,
        svc.presentations(),
    )
    .unwrap();
    let card = svc.pending_root_update_card("demo", false).await.unwrap();
    assert_eq!(card["state"], "withdrawn");
    assert_eq!(card["tell_the_user"], UPDATE_WITHDRAWN);
    assert!(card["tx_builder_json"].is_null() && card["primary_action"].is_null());
    let e = svc.refuse_withdrawn("demo", digest).unwrap_err();
    assert_eq!(e.data.unwrap()["code"], "permission_update_withdrawn");
    let handoff = svc.pending_root_update_handoff("demo").unwrap();
    let at = |live| super::card_for(handoff.clone(), live, 4, true)["state"].clone();
    assert_eq!(at(Some(4)), "withdrawn");
    assert_eq!(at(Some(5)), "cannot_run");
    // The next update is another batch and waits.
    save_update_at(&svc, true, 5);
    let card = svc.pending_root_update_card("demo", false).await.unwrap();
    assert_eq!(card["state"], "waiting");
}
