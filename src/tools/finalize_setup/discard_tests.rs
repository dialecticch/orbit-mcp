//! Discarding a waiting first setup batch.
use super::*;

fn cfg() -> crate::settings::MachineConfig {
    serde_json::from_value(serde_json::json!({
        "chain": "mainnet",
        "safe": Address::repeat_byte(0x5a),
        "module": Address::repeat_byte(0x6b),
    }))
    .unwrap()
}

fn store(dir: &Path) -> crate::onboard::headless::PresentationStore {
    crate::onboard::headless::PresentationStore::open(dir)
}

#[test]
fn a_waiting_batch_is_set_aside_and_its_signing_request_closed() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let cfg = cfg();
    let digest = write_test_setup_review(dir.path(), "demo", &cfg, 4);
    let presentations = store(dir.path());
    let shown = presentations.present(
        crate::onboard::headless::Subject::Batch {
            safe: cfg.safe,
            nonce: 4,
        },
        digest,
        vec![],
    );
    let out = discard_waiting_setup(
        dir.path(),
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        &presentations,
    )
    .unwrap();
    assert_eq!(out.digest, digest);
    assert_eq!(out.nonce, 4);
    assert!(!out.exported);
    assert!(!binding_path(dir.path(), "demo").exists());
    assert!(!artifact_path(dir.path(), "demo", digest).exists());
    let aside = discarded_dir(dir.path(), "demo");
    assert!(aside.join(format!("{digest:x}.json")).is_file());
    assert!(aside.join(format!("{digest:x}.binding.json")).is_file());
    // Nothing points at the old review any more.
    assert!(
        initial_artifact_digest(dir.path(), "demo", &cfg)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        presentations.recall(&shown).unwrap_err(),
        crate::onboard::headless::PasteRefusal::ConsumedPresentation
    );
    // A second discard has nothing to discard.
    let again = discard_waiting_setup(
        dir.path(),
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        &presentations,
    )
    .unwrap_err();
    assert_eq!(again.data.unwrap()["code"], "no_waiting_setup_batch");
}

#[test]
fn a_batch_that_may_still_run_or_has_run_is_kept() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let cfg = cfg();
    let digest = write_test_setup_review(dir.path(), "demo", &cfg, 0);
    let presentations = store(dir.path());
    for (root_zero, nonce, code) in [
        (false, NonceState::Waiting, "setup_batch_already_active"),
        (true, NonceState::RanOrUnknown, "setup_batch_may_have_run"),
    ] {
        let e = discard_waiting_setup(
            dir.path(),
            "demo",
            &cfg,
            root_zero,
            nonce,
            None,
            &presentations,
        )
        .unwrap_err();
        assert_eq!(e.data.unwrap()["code"], code);
        assert!(!e.message.contains('_'), "plain words: {}", e.message);
        assert!(binding_path(dir.path(), "demo").is_file());
        assert!(artifact_path(dir.path(), "demo", digest).is_file());
    }
    // A batch whose nonce another transaction took can never run.
    discard_waiting_setup(
        dir.path(),
        "demo",
        &cfg,
        true,
        NonceState::CannotRun,
        None,
        &presentations,
    )
    .unwrap();
    assert!(!binding_path(dir.path(), "demo").exists());
}

#[test]
fn a_root_update_or_finalized_review_is_not_a_waiting_setup_batch() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let cfg = cfg();
    write_test_setup_review(dir.path(), "demo", &cfg, 0);
    let pointer = binding_path(dir.path(), "demo");
    let mut b: Binding = serde_json::from_slice(&std::fs::read(&pointer).unwrap()).unwrap();
    b.finalized = true;
    std::fs::write(&pointer, serde_json::to_vec(&b).unwrap()).unwrap();
    let e = discard_waiting_setup(
        dir.path(),
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        &store(dir.path()),
    )
    .unwrap_err();
    assert_eq!(e.data.unwrap()["code"], "not_first_setup_batch");
    assert!(pointer.is_file());
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

fn pointer(dir: &Path) -> Binding {
    serde_json::from_slice(&std::fs::read(binding_path(dir, "demo")).unwrap()).unwrap()
}

fn record_attempt(dir: &Path, status: Status) {
    let b = pointer(dir);
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    crate::tools::proposal_journal::persist_reviewed_attempt(
        dir,
        &ReviewedAttempt {
            schema_version: 1,
            machine: "demo".into(),
            kind: "setup".into(),
            safe_tx_hash: digest,
            preimage: b.preimage,
            sender: Address::with_last_byte(5),
            service_host: "https://api.safe.global".into(),
            created_at: 0,
            status,
            rate_limited: false,
        },
        false,
    )
    .unwrap();
}

/// Only a proposal the Safe service took (or one Orbit can't rule out) refuses, and the
/// refusal says the cancel costs a signature. A proposal the service refused never blocks.
#[test]
fn only_a_batch_actually_in_the_safe_app_refuses_the_discard() {
    let cfg = cfg();
    for (status, remote, refused) in [
        (Status::Proposed, None, true),
        (Status::Unknown, None, true),
        (Status::Unknown, Some(Remote::Unknown), true),
        (Status::Unknown, Some(Remote::Found), true),
        (Status::Unknown, Some(Remote::Absent), false),
        (Status::Refused, None, false),
    ] {
        let dir = tmp();
        let digest = write_test_setup_review(dir.path(), "demo", &cfg, 3);
        record_attempt(dir.path(), status);
        let out = discard_waiting_setup(
            dir.path(),
            "demo",
            &cfg,
            true,
            NonceState::Waiting,
            remote,
            &store(dir.path()),
        );
        if refused {
            let e = out.unwrap_err();
            assert_eq!(
                e.data.clone().unwrap()["code"],
                "setup_batch_in_safe_app",
                "{status:?} {remote:?}"
            );
            assert!(
                e.message.contains("reject it there")
                    && e.message.contains("asks for a signature to cancel it"),
                "{}",
                e.message
            );
            assert!(!e.message.contains('_'), "plain words: {}", e.message);
            assert!(binding_path(dir.path(), "demo").is_file());
            assert!(artifact_path(dir.path(), "demo", digest).is_file());
        } else {
            assert_eq!(out.unwrap().digest, digest, "{status:?} {remote:?}");
            assert!(!binding_path(dir.path(), "demo").exists());
        }
    }
}

#[test]
fn an_unreadable_proposal_record_is_treated_as_in_the_safe_app() {
    assert!(in_safe_app(&Err("unreadable".into()), Some(Remote::Absent)));
    assert!(!in_safe_app(&Ok(None), None));
}

/// What the chain said about a batch whose nonce moved, mapped to
/// keep or discard. Only "never ran" and "ran and reverted" can be discarded.
#[test]
fn chain_outcomes_map_to_keep_or_discard() {
    let batch = ExecutedBatch {
        transaction_hash: B256::repeat_byte(9),
        block_number: 7,
        block_hash: B256::repeat_byte(8),
        settled: false,
    };
    for (observed, want) in [
        (Ok(Observed::NeverRan), NonceState::CannotRun),
        (Ok(Observed::Reverted(batch.clone())), NonceState::CannotRun),
        (Ok(Observed::Executed(batch)), NonceState::RanOrUnknown),
        (Ok(Observed::Pending), NonceState::RanOrUnknown),
        (
            Ok(Observed::Unknown {
                why: "read again".into(),
                detail: None,
            }),
            NonceState::RanOrUnknown,
        ),
        (
            Err(err("the network did not answer")),
            NonceState::RanOrUnknown,
        ),
    ] {
        assert_eq!(nonce_state_after(&observed), want, "{observed:?}");
    }
}

/// Retiring a digest closes every batch presentation of it, drops
/// the signatures collected against them, and leaves other presentations,
/// including a non-batch one for the same digest, alone.
#[test]
fn retiring_a_digest_drops_its_collected_signatures_and_nothing_else() {
    use crate::onboard::headless::{PasteRefusal, Subject};
    let dir = tmp();
    let presentations = store(dir.path());
    let safe = Address::repeat_byte(0x5a);
    let digest = B256::repeat_byte(4);
    let other = B256::repeat_byte(5);
    let shown = presentations.present(Subject::Batch { safe, nonce: 1 }, digest, vec![]);
    let kept = presentations.present(Subject::Batch { safe, nonce: 1 }, other, vec![]);
    let mandate = presentations.present(
        Subject::Mandate {
            proposal_id: "p".into(),
        },
        digest,
        vec![],
    );
    let signer = Address::with_last_byte(1);
    presentations.add_signature(&shown, signer, [1; 65]);
    presentations.add_signature(&kept, signer, [2; 65]);
    assert_eq!(presentations.retire_digest(digest), 1);
    assert_eq!(
        presentations.recall(&shown).unwrap_err(),
        PasteRefusal::ConsumedPresentation
    );
    assert!(presentations.recall(&kept).is_ok());
    assert!(presentations.recall(&mandate).is_ok());
    // A new signature on the retired presentation starts from nothing: the
    // earlier one is gone. The other batch keeps its own.
    assert_eq!(
        presentations
            .add_signature(&shown, Address::with_last_byte(2), [3; 65])
            .len(),
        1
    );
    assert_eq!(
        presentations
            .add_signature(&kept, Address::with_last_byte(2), [3; 65])
            .len(),
        2
    );
    // Retired on disk too: a store reopened from the same folder agrees.
    assert_eq!(
        store(dir.path()).recall(&shown).unwrap_err(),
        PasteRefusal::ConsumedPresentation
    );
}

/// The saved-review body `generate_onboarding_batch` writes, for `b`.
fn review_body(b: &Binding, label: &str) -> String {
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    let id = serde_json::json!({"safe": "demo", "expected_safe": b.safe,
        "expected_chain_id": b.chain_id, "safe_tx_hash": digest});
    let calls: Vec<_> = b
        .preimage
        .calls
        .iter()
        .map(|c| serde_json::json!({"to": c.to, "value": "0", "data": c.data}))
        .collect();
    let tx = serde_json::json!({"chainId": b.chain_id.to_string(), "transactions": calls,
        "meta": {"name": label}});
    serde_json::to_string_pretty(&serde_json::json!({"reviewed_batch": id,
        "tx_builder_json": tx, "installs_root": true, "review": [label]}))
    .unwrap()
}

/// After a discard, preparing the batch again gives a fresh review rather than re-serving or
/// refusing the discarded one, both for a new choice and for the same choice made again.
#[tokio::test]
async fn preparing_again_after_a_discard_gives_a_fresh_review() {
    let dir = tmp();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let mut cfg = svc.settings().machines["demo"].clone();
    cfg.rootfile = None;
    let first = write_test_setup_review(&state, "demo", &cfg, 2);
    let b = pointer(&state);
    // The discarded batch's own review, as generation saved it.
    let saved =
        SavedArtifact {
            body: review_body(&b, "first"),
            tx_builder_json:
                serde_json::to_string(
                    &serde_json::from_str::<serde_json::Value>(&review_body(&b, "first")).unwrap()
                        ["tx_builder_json"],
                )
                .unwrap(),
            binding: b.clone(),
        };
    std::fs::write(
        artifact_path(&state, "demo", first),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    discard_waiting_setup(
        &state,
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        svc.presentations(),
    )
    .unwrap();
    assert!(
        initial_artifact_digest(&state, "demo", &cfg)
            .unwrap()
            .is_none()
    );

    // The same choice again: the same transaction, a newly written review.
    crate::perms::write_private(
        &binding_path(&state, "demo"),
        &serde_json::to_vec(&b).unwrap(),
    )
    .unwrap();
    svc.save_reviewed_setup_artifact("demo", &review_body(&b, "again"))
        .expect("the same transaction is reviewed afresh, not refused as existing");
    assert_eq!(
        initial_artifact_digest(&state, "demo", &cfg).unwrap(),
        Some(first)
    );

    // A wider choice: a different transaction at the same nonce.
    discard_waiting_setup(
        &state,
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        svc.presentations(),
    )
    .unwrap();
    let mut wider = b.clone();
    wider.root = B256::repeat_byte(3);
    wider.preimage.calls[0].data = "0x02".into();
    let second = crate::onboard::batch_show::digest(&wider.preimage).unwrap();
    assert_ne!(second, first);
    crate::perms::write_private(
        &binding_path(&state, "demo"),
        &serde_json::to_vec(&wider).unwrap(),
    )
    .unwrap();
    svc.save_reviewed_setup_artifact("demo", &review_body(&wider, "wider"))
        .expect("the new transaction gets its own review");
    assert_eq!(
        initial_artifact_digest(&state, "demo", &cfg).unwrap(),
        Some(second)
    );
}

/// The discard step offered by the "batch waiting" refusal carries
/// the same setup scope as the rest of the remedy.
#[test]
fn the_offered_discard_keeps_the_setup_scope() {
    let identity = serde_json::json!({"safe": "demo"});
    let remedy = crate::onboard::setup_plan::stage_remedy_for(
        crate::onboard::setup_plan::SetupStage::BoundInitialBatch,
        "mainnet",
        Some(&crate::onboard::setup_plan::StageWho {
            safe: Some("demo".into()),
            identity: identity.as_object().cloned(),
        }),
    );
    assert_eq!(remedy.next_action["or"]["tool"], "discard_setup_batch");
    assert_eq!(remedy.next_action["or"]["args"]["safe"], "demo");
    assert_eq!(remedy.next_action["or"]["args"]["chain"], "mainnet");
}

/// The owners approve the discarded earlier file after a newer batch was prepared at the same
/// nonce. The discarded batch whose root is live is recognised and put back (pointer and saved
/// review), the newer batch's signing requests are closed and its saved review is kept; nothing
/// matches for any other root.
#[test]
fn a_discarded_batch_whose_root_is_live_is_recognised_and_put_back() {
    let dir = tmp();
    let cfg = cfg();
    let presentations = store(dir.path());
    let earlier = write_test_setup_review(dir.path(), "demo", &cfg, 4);
    let old = pointer(dir.path());
    discard_waiting_setup(
        dir.path(),
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        &presentations,
    )
    .unwrap();
    assert!(has_discarded(dir.path(), "demo"));
    // The newer batch at the same nonce, waiting, with a signing request.
    let mut newer = old.clone();
    newer.root = B256::repeat_byte(3);
    newer.preimage.calls[0].data = "0x02".into();
    let newer_digest = crate::onboard::batch_show::digest(&newer.preimage).unwrap();
    std::fs::write(
        binding_path(dir.path(), "demo"),
        serde_json::to_vec(&newer).unwrap(),
    )
    .unwrap();
    std::fs::write(artifact_path(dir.path(), "demo", newer_digest), b"{}").unwrap();
    let shown = presentations.present(
        crate::onboard::headless::Subject::Batch {
            safe: cfg.safe,
            nonce: 4,
        },
        newer_digest,
        vec![],
    );

    // Neither the newer root nor no root is a discarded batch's.
    for live in [newer.root, B256::ZERO, B256::repeat_byte(7)] {
        assert!(
            discarded_with_root(dir.path(), "demo", &cfg, live)
                .unwrap()
                .is_empty()
        );
    }
    // Another Safe's discarded batch is never taken for this one's.
    let mut elsewhere = cfg.clone();
    elsewhere.safe = Address::repeat_byte(0x77);
    assert!(
        discarded_with_root(dir.path(), "demo", &elsewhere, old.root)
            .unwrap()
            .is_empty()
    );

    let (digest, bytes) = discarded_with_root(dir.path(), "demo", &cfg, old.root)
        .unwrap()
        .pop()
        .expect("the earlier batch's root is live");
    assert_eq!(digest, earlier);
    restore_discarded(dir.path(), "demo", digest, &bytes, &presentations).unwrap();
    let restored = pointer(dir.path());
    assert_eq!(
        crate::onboard::batch_show::digest(&restored.preimage).unwrap(),
        earlier
    );
    assert_eq!(restored.root, old.root);
    assert!(artifact_path(dir.path(), "demo", earlier).is_file());
    assert!(
        artifact_path(dir.path(), "demo", newer_digest).is_file(),
        "the newer review is kept and reads as superseded"
    );
    assert_eq!(
        presentations.recall(&shown).unwrap_err(),
        crate::onboard::headless::PasteRefusal::ConsumedPresentation
    );
    // The kept record of the discard is still there.
    assert!(
        discarded_dir(dir.path(), "demo")
            .join(format!("{earlier:x}.binding.json"))
            .is_file()
    );
}

/// With nothing discarded, or with the waiting batch's own root
/// live, finalization carries on unchanged (and reads nothing).
#[tokio::test]
async fn finishing_from_a_discarded_batch_stays_out_of_the_normal_path() {
    let dir = tmp();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let mut cfg = svc.settings().machines["demo"].clone();
    cfg.rootfile = None;
    let root = B256::repeat_byte(1);
    // Nothing discarded: no read, nothing to do.
    assert!(
        svc.finish_from_discarded_setup("demo", &cfg, None, None)
            .await
            .unwrap()
            .is_none()
    );
    write_test_setup_review(&state, "demo", &cfg, 0);
    discard_waiting_setup(
        &state,
        "demo",
        &cfg,
        true,
        NonceState::Waiting,
        None,
        svc.presentations(),
    )
    .unwrap();
    // Regenerated identically: the live root is the waiting batch's own.
    assert!(
        svc.finish_from_discarded_setup("demo", &cfg, Some(root), Some(root))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !binding_path(&state, "demo").exists(),
        "nothing was put back"
    );
    // A root nobody discarded is not recognised.
    assert!(
        svc.finish_from_discarded_setup("demo", &cfg, Some(B256::repeat_byte(6)), None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!binding_path(&state, "demo").exists());
}

#[test]
fn the_earlier_setup_sentence_is_plain() {
    assert!(!EARLIER_SETUP_RAN.contains('_'));
    assert!(EARLIER_SETUP_RAN.contains("Your earlier setup ran"));
}

/// A first setup batch is refused, in plain words, once the Safe already has permissions, so no
/// second valid setup transaction is ever prepared beside them.
#[tokio::test]
async fn no_first_setup_batch_is_bound_for_a_safe_that_already_has_permissions() {
    let dir = tmp();
    let base = crate::tools::tests::offline_service(dir.path()).await;
    let mut settings = base.settings();
    settings.machines.get_mut("demo").unwrap().rootfile = None;
    // Every read answers 1: nonce 1, and a non-zero live root.
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(|axum::Json(v): axum::Json<serde_json::Value>| async move {
            let result = match v["method"].as_str().unwrap() {
                "eth_chainId" => serde_json::json!("0x1"),
                "eth_call" => serde_json::json!(format!("0x{}01", "00".repeat(31))),
                other => panic!("Unexpected RPC method {other}"),
            };
            axum::Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":result}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    settings
        .rpc_urls
        .insert("mainnet".into(), crate::settings::Endpoints::One(url));
    let svc = Service::new(settings).await.unwrap();
    let state = svc.settings().state_dir();
    let e = svc
        .bind_initial_setup_batch(
            "demo",
            &state.join("calibers/unused.rootfile.toml"),
            B256::repeat_byte(1),
            &serde_json::json!({"transactions": []}),
            false,
        )
        .await
        .unwrap_err();
    server.abort();
    let data = e.data.clone().unwrap();
    assert_eq!(data["code"], "setup_already_ran");
    assert!(data["next"].as_str().unwrap().contains("run_quick_setup"));
    assert!(!e.message.contains('_'), "plain words: {}", e.message);
    assert!(e.message.contains("already has package permissions"));
    assert!(!binding_path(&state, "demo").exists(), "nothing was bound");
}

/// Before the owner's batch creates the module, the predicted module address has no code. The
/// root read there is root zero, not a "Setup finalization" decode error, so a first setup batch
/// can be set aside.
#[tokio::test]
async fn a_module_with_no_code_yet_reads_as_root_zero() {
    let a = alloy::providers::mock::Asserter::new();
    // The block both reads are pinned to.
    a.push_success(&"0x10");
    // allowedInstrRoot() at an address with no code answers "0x".
    a.push_success(&"0x");
    // eth_getCode at that address: no code.
    a.push_success(&"0x");
    let provider = alloy::providers::ProviderBuilder::new().connect_mocked_client(a);
    let root = live_module_root(&provider, Address::repeat_byte(0x6b))
        .await
        .unwrap();
    assert_eq!(root, B256::ZERO);
}

/// A failed root read at a module that HAS code keeps its error: unreadable
/// is never "nothing allowed".
#[tokio::test]
async fn a_failed_read_at_a_module_with_code_stays_an_error() {
    let a = alloy::providers::mock::Asserter::new();
    a.push_success(&"0x10");
    a.push_success(&"0x");
    a.push_success(&"0x6080");
    let provider = alloy::providers::ProviderBuilder::new().connect_mocked_client(a);
    assert!(
        live_module_root(&provider, Address::repeat_byte(0x6b))
            .await
            .is_err()
    );
}

/// Changed settings never replace a setup batch that left this
/// Orbit: proposed to the Safe app (or unsure), downloaded, or signed here.
/// Only a never-sent, unsigned local batch may be prepared again.
#[test]
fn only_a_never_sent_unsigned_batch_may_be_replaced() {
    use crate::tools::proposal_journal::ReviewedAttempt;
    let none: Result<Option<ReviewedAttempt>, String> = Ok(None);
    assert!(!batch_left_orbit(&none, false, false));
    assert!(batch_left_orbit(&none, true, false), "downloaded");
    assert!(batch_left_orbit(&none, false, true), "signed here");
    let unreadable: Result<Option<ReviewedAttempt>, String> = Err("x".into());
    assert!(batch_left_orbit(&unreadable, false, false), "fail closed");
    let e = changed_after_send();
    assert_eq!(e.data.unwrap()["code"], "settings_changed_after_send");
    assert!(!e.message.contains('_'), "{}", e.message);
}

/// A signature collected here against the batch's digest is
/// seen; one against another digest is not.
#[test]
fn a_collected_signature_marks_its_batch() {
    let store = crate::onboard::headless::PresentationStore::default();
    let digest = B256::repeat_byte(0x31);
    let id = store.present(
        crate::onboard::headless::Subject::Batch {
            safe: Address::repeat_byte(1),
            nonce: 0,
        },
        digest,
        vec![],
    );
    assert!(!store.has_signatures_for(digest));
    store.add_signature(&id, Address::repeat_byte(2), [7; 65]);
    assert!(store.has_signatures_for(digest));
    assert!(!store.has_signatures_for(B256::repeat_byte(0x32)));
}

/// The call site the automatic re-prepare uses. A waiting
/// batch only this Orbit holds may be replaced; once proposed to the Safe
/// app, downloaded, or signed here, it refuses with its code.
#[tokio::test]
async fn the_untouched_check_reads_the_real_records() {
    let dir = tmp();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let mut cfg = svc.settings().machines["demo"].clone();
    cfg.rootfile = None;
    assert!(
        svc.waiting_setup_batch_untouched("demo", None).is_ok(),
        "no batch"
    );
    let digest = write_test_setup_review(&state, "demo", &cfg, 2);
    assert!(
        svc.waiting_setup_batch_untouched("demo", None).is_ok(),
        "local only"
    );
    // Signed here.
    let id = svc.presentations().present(
        crate::onboard::headless::Subject::Batch {
            safe: cfg.safe,
            nonce: 2,
        },
        digest,
        vec![],
    );
    svc.presentations()
        .add_signature(&id, Address::repeat_byte(2), [7; 65]);
    let e = svc.waiting_setup_batch_untouched("demo", None).unwrap_err();
    assert_eq!(e.data.unwrap()["code"], "settings_changed_after_send");
    svc.presentations().retire_digest(digest);
    assert!(svc.waiting_setup_batch_untouched("demo", None).is_ok());
    // Proposed to the Safe app.
    record_attempt(&state, Status::Proposed);
    assert!(svc.waiting_setup_batch_untouched("demo", None).is_err());
    // A refused proposal never reached the Safe app.
    record_attempt(&state, Status::Refused);
    assert!(svc.waiting_setup_batch_untouched("demo", None).is_ok());
    // Downloaded.
    let b = pointer(&state);
    crate::tools::proposal_journal::record_owner_export(
        &state,
        b.preimage.chain_id,
        b.preimage.safe,
        digest,
    )
    .unwrap();
    assert!(svc.waiting_setup_batch_untouched("demo", None).is_err());
}

/// A batch the Safe app rejected (another transaction
/// took its nonce, or it reverted) can never run, so changed settings may
/// replace it even though it was proposed, downloaded or signed. A batch whose
/// nonce is still waiting, may have run, or could not be read still refuses.
#[tokio::test]
async fn a_batch_that_can_no_longer_run_may_be_replaced() {
    let dir = tmp();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let mut cfg = svc.settings().machines["demo"].clone();
    cfg.rootfile = None;
    let digest = write_test_setup_review(&state, "demo", &cfg, 2);
    record_attempt(&state, Status::Proposed);
    let b = pointer(&state);
    crate::tools::proposal_journal::record_owner_export(
        &state,
        b.preimage.chain_id,
        b.preimage.safe,
        digest,
    )
    .unwrap();
    let id = svc.presentations().present(
        crate::onboard::headless::Subject::Batch {
            safe: cfg.safe,
            nonce: 2,
        },
        digest,
        vec![],
    );
    svc.presentations()
        .add_signature(&id, Address::repeat_byte(2), [7; 65]);
    assert!(
        svc.waiting_setup_batch_untouched("demo", Some(NonceState::CannotRun))
            .is_ok(),
        "rejected in the Safe app: it can never run"
    );
    for still in [
        None,
        Some(NonceState::Waiting),
        Some(NonceState::RanOrUnknown),
    ] {
        let e = svc
            .waiting_setup_batch_untouched("demo", still)
            .unwrap_err();
        assert_eq!(
            e.data.unwrap()["code"],
            "settings_changed_after_send",
            "{still:?}"
        );
    }
}
