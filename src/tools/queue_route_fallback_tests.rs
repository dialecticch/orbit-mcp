// When Safe's service refuses or cannot take Orbit's proposal-key approval,
// the exact saved file of the waiting reviewed batch is handed over with where
// to open it, and its link is rebuilt for the chain. Wired from
// `finalize_setup`'s test module for its fixtures.
use super::*;

/// A root update waiting for the owner of `machine` on `chain_id`, saved the
/// way `generate_onboarding_batch` saves it. Answers its digest and the
/// exact `tx_builder_json` text the saved review holds.
fn save_waiting(svc: &crate::tools::Service, machine: &str, chain_id: u64) -> (B256, String) {
    let settings = svc.settings();
    let cfg = &settings.machines[machine];
    let mut b = binding();
    b.machine = machine.into();
    b.chain = cfg.chain.clone();
    b.chain_id = chain_id;
    b.safe = cfg.safe;
    b.module = cfg.module;
    b.preimage.safe = cfg.safe;
    b.preimage.chain_id = chain_id;
    b.preimage.calls[0].to = cfg.module;
    b.previous = Some(PreviousRoot {
        source: "previous".into(),
        root: B256::repeat_byte(7),
        file_hash: B256::repeat_byte(8),
    });
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    crate::perms::write_private(
        &binding_path(&settings.state_dir(), machine),
        &serde_json::to_vec(&b).unwrap(),
    )
    .unwrap();
    let id = serde_json::json!({"safe":machine,"expected_safe":cfg.safe,"expected_chain_id":chain_id,"safe_tx_hash":digest});
    let tx = serde_json::json!({"chainId":chain_id.to_string(),"transactions":[{"to":cfg.module,"value":"0","data":"0x12345678"}],"meta":{"name":format!("Saved update for {machine}")}});
    let body = serde_json::to_string_pretty(&serde_json::json!({"reviewed_batch":id,"tx_builder_json":tx,"installs_root":true,"review":["Saved effects"]})).unwrap();
    svc.save_reviewed_setup_artifact(machine, &body).unwrap();
    // The exact bytes the saved review holds for the file, read back from
    // the saved artifact itself.
    let saved =
        std::fs::read_to_string(artifact_path(&settings.state_dir(), machine, digest)).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    (digest, saved["tx_builder_json"].as_str().unwrap().to_owned())
}

/// A state dir with no symlink above it, as the proposal journal requires
/// (macOS puts the default temp dir behind one).
fn temporary() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

/// A HyperEVM root update waiting for the owner.
async fn waiting_root_update(dir: &std::path::Path) -> (crate::tools::Service, String) {
    let svc = crate::tools::tests::offline_service_with(dir, |s| {
        let endpoints = s.rpc_urls["mainnet"].clone();
        s.rpc_urls.insert("hyperevm".into(), endpoints);
        s.machines.get_mut("demo").unwrap().chain = "hyperevm".into();
    })
    .await;
    let (_, file) = save_waiting(&svc, "demo", 999);
    (svc, file)
}

#[tokio::test]
async fn a_refused_approval_hands_over_the_exact_saved_file_and_where_to_open_it() {
    let dir = temporary();
    let (svc, saved) = waiting_root_update(dir.path()).await;
    for refused in [true, false] {
        let result = svc.registration_failed("demo", refused, "service said no");
        assert!(
            !result.is_error.unwrap_or(false),
            "a fallback, not an error"
        );
        let v: serde_json::Value =
            serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(v["route"], "owner_export", "{v}");
        assert_eq!(
            v["outcome"],
            if refused {
                "registration_refused"
            } else {
                "registration_unreachable"
            }
        );
        // The exact saved file, byte for byte, not a substring.
        let file = v["tx_builder_json"].as_str().unwrap();
        assert_eq!(file, saved);
        assert!(file.contains("Saved update for demo"), "{file}");
        let url = v["primary_action"]["url"].as_str().unwrap();
        assert!(
            url.starts_with("https://app.safe.global/apps/open?safe=hyper-evm:"),
            "{url}"
        );
        assert_eq!(
            v["owner_summary"],
            crate::tools::queue_route::fallback_summary(refused)
        );
        assert!(v["next"].as_str().unwrap().contains("tx_builder_json"));
        assert!(
            v["code"].is_null(),
            "no service fault code for a plain refusal: {v}"
        );
    }
    // A rate-limited or quota-exhausted approval carries the typed
    // code the page offers the Safe API key field on.
    for (why, code) in [
        (
            crate::onboard::service_reads::RATE_LIMIT_REASON,
            "rate_limited",
        ),
        (
            crate::onboard::service_reads::MONTHLY_QUOTA_REASON,
            "monthly_quota",
        ),
    ] {
        let result = svc.registration_failed("demo", false, why);
        let v: serde_json::Value =
            serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(v["code"], code, "{v}");
    }
}

#[tokio::test]
async fn without_a_prepared_batch_the_fallback_says_how_to_get_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let v = svc.registration_fallback("demo", true);
    assert_eq!(v["route"], "owner_export");
    assert!(v["tx_builder_json"].is_null());
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("use_owner_export_for_setup")
    );
}

#[tokio::test]
async fn nothing_is_proposed_after_approval_when_the_route_is_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = waiting_root_update(dir.path()).await;
    crate::onboard::setup_plan::record(
        &svc.settings().state_dir(),
        "hyperevm",
        &crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        },
    )
    .unwrap();
    assert!(svc.propose_after_registration("demo").await.is_null());
}

/// When the journal says this change may already be queued (an
/// earlier proposal's outcome is unknown, or it was proposed), a failed
/// approval hands over no file and never says "Nothing was queued".
#[tokio::test]
async fn a_failed_approval_after_an_earlier_proposal_offers_no_file() {
    use crate::tools::proposal_journal::{ReviewedAttempt, Status, persist_reviewed_attempt};
    for status in [Status::Unknown, Status::Proposed, Status::Refused] {
        let dir = temporary();
        let (svc, saved) = waiting_root_update(dir.path()).await;
        let digest = svc.current_reviewed_digest("demo").unwrap();
        let t = svc.reviewed_target("demo", digest).unwrap();
        persist_reviewed_attempt(
            &svc.settings().state_dir(),
            &ReviewedAttempt {
                schema_version: 1,
                machine: "demo".into(),
                kind: t.kind.wire().into(),
                safe_tx_hash: digest,
                preimage: t.preimage.clone(),
                sender: Address::with_last_byte(0xee),
                service_host: "http://127.0.0.1:1".into(),
                created_at: 1,
                status,
                rate_limited: false,
            },
            true,
        )
        .unwrap();
        for refused in [true, false] {
            let v = svc.registration_fallback("demo", refused);
            let summary = v["owner_summary"].as_str().unwrap();
            if status == Status::Refused {
                // A refused proposal queued nothing: the file is safe to use.
                assert_eq!(v["tx_builder_json"].as_str(), Some(saved.as_str()), "{v}");
                continue;
            }
            assert!(v["tx_builder_json"].is_null(), "{status:?}: {v}");
            assert_eq!(v["export_allowed"], false);
            assert!(!summary.contains("Nothing was queued"), "{summary}");
            assert_eq!(
                summary,
                crate::tools::queue_route::check_queue_summary(refused)
            );
            let queue = crate::kit_chain::safe_queue_url("hyperevm", t.safe).unwrap();
            assert_eq!(v["primary_action"]["url"], queue.as_str());
            assert_eq!(v["next"], crate::tools::queue_route::CHECK_QUEUE_NEXT);
        }
    }
}

mod e2e {
    use super::*;
    include!("queue_route_e2e_tests.rs");
}

/// After a proposal-key approval, only the change in progress is sent or
/// offered: a change that is already active, or that a later plan replaced,
/// is never sent, handed over or named as the next step.
#[tokio::test]
async fn a_stale_setup_change_is_never_sent_or_offered_after_approval() {
    for stale in ["active", "replaced"] {
        let dir = temporary();
        let (svc, _) = waiting_root_update(dir.path()).await;
        let state = svc.settings().state_dir();
        crate::onboard::setup_plan::record(
            &state,
            "hyperevm",
            &crate::onboard::setup_plan::SetupPlan {
                package_ids: vec!["dialectic/starter-kit".into()],
                proposal_transport: crate::onboard::setup_plan::ProposalTransport::SafeService,
            },
        )
        .unwrap();
        assert!(svc.open_reviewed_digest("demo").is_some(), "{stale}");
        let path = binding_path(&state, "demo");
        if stale == "active" {
            let mut b: Binding = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            b.finalized = true;
            crate::perms::write_private(&path, &serde_json::to_vec(&b).unwrap()).unwrap();
        } else {
            let module = svc.settings().machines["demo"].module;
            let marked =
                mark_reviews_superseded(&state, "demo", module, Address::with_last_byte(0x77))
                    .unwrap();
            assert!(!marked.is_empty(), "{stale}");
        }
        assert!(svc.open_reviewed_digest("demo").is_none(), "{stale}");
        assert!(svc.propose_after_registration("demo").await.is_null(), "{stale}");
        for refused in [true, false] {
            let v = svc.registration_fallback("demo", refused);
            assert!(v["reviewed_batch"].is_null(), "{stale}: {v}");
            assert!(v["tx_builder_json"].is_null(), "{stale}: {v}");
        }
    }
}

/// A withdrawn update is not sent after a proposal-key approval, and a failed approval hands
/// over no file: it says the update was withdrawn.
#[tokio::test]
async fn a_withdrawn_update_is_never_sent_or_offered_after_approval() {
    use super::withdraw::{UPDATE_WITHDRAWN, UPDATE_WITHDRAWN_NEXT, withdraw_update};
    let dir = temporary();
    let (svc, saved) = waiting_root_update(dir.path()).await;
    let state = svc.settings().state_dir();
    crate::onboard::setup_plan::record(
        &state,
        "hyperevm",
        &crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::SafeService,
        },
    )
    .unwrap();
    let v = svc.registration_fallback("demo", true);
    assert_eq!(v["tx_builder_json"].as_str(), Some(saved.as_str()), "{v}");
    let withdrawn = withdraw_update(
        &state,
        "demo",
        &svc.settings().machines["demo"],
        super::discard::NonceState::Waiting,
        None,
        svc.presentations(),
    )
    .unwrap();
    assert!(withdrawn.is_some());
    assert!(svc.open_reviewed_digest("demo").is_none());
    assert!(svc.propose_after_registration("demo").await.is_null());
    for refused in [true, false] {
        let v = svc.registration_fallback("demo", refused);
        assert!(v["tx_builder_json"].is_null(), "{v}");
        assert!(v["reviewed_batch"].is_null(), "{v}");
        assert!(v["primary_action"].is_null(), "{v}");
        assert_eq!(v["owner_summary"], UPDATE_WITHDRAWN);
        assert_eq!(v["next"], UPDATE_WITHDRAWN_NEXT);
    }
}

#[test]
fn the_next_step_names_the_reviewed_change_only_when_it_is_current() {
    use crate::tools::queue_route::registered_next;
    for on_export in [true, false] {
        assert!(registered_next(on_export, true).contains("propose_reviewed_batch"));
        let next = registered_next(on_export, false);
        assert!(!next.contains("propose_reviewed_batch"), "{next}");
        assert!(!next.contains("safe_tx_hash"), "{next}");
        assert!(next.contains("run_quick_setup"), "{next}");
    }
}
