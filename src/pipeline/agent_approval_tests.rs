//! DIA-3422: an approval the agent relays from chat is a request, never
//! authority. Only the owner page, the signed veto window and a verified
//! owner signature execute a review.
use super::*;

fn pending(id: &str, machine: &str) -> PendingConfirmation {
    let now = chrono::Utc::now().timestamp();
    PendingConfirmation {
        id: id.into(),
        machine: machine.into(),
        call_spec_json: "{}".into(),
        summary_json: "{}".into(),
        sim_json: "{}".into(),
        reason: "notional exceeds the review threshold".into(),
        initiator: "agent".into(),
        created_unix: now,
        expires_unix: now + 3600,
        status: "pending".into(),
        result_json: None,
        mode: "explicit_approval".into(),
        resolve_after: None,
        target: "mainnet".into(),
    }
}

struct Fx {
    ctx: PipelineCtx,
    dir: std::path::PathBuf,
}

async fn fixture() -> Fx {
    let mut s = crate::setup::requirements::tests_support::demo_settings(false);
    let dir = tempfile::tempdir().unwrap().keep();
    s.state_dir = Some(dir.clone());
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
    ctx.audit = std::sync::Arc::new(
        crate::safety::audit_log::AuditLog::open(&dir.join("audit.jsonl")).unwrap(),
    );
    Fx { ctx, dir }
}

fn said() -> Attestation {
    Attestation {
        user_message_quote: "yes, go ahead".into(),
        channel: "telegram:@owner".into(),
        timestamp: "2026-10-20T10:00:00Z".into(),
    }
}

fn agent_chat() -> ReviewResolution {
    ReviewResolution {
        source: BY.into(),
        outcome: "approved".into(),
        user_message_quote: Some("yes".into()),
        channel: Some("chat".into()),
        timestamp: Some("now".into()),
        signed_call_digest: None,
    }
}

fn status(fx: &Fx, id: &str) -> String {
    fx.ctx
        .indexer
        .lock()
        .unwrap()
        .get_pending(id)
        .unwrap()
        .unwrap()
        .status
}

/// A waiting approval as Orbit before 0.1.16 wrote it, due long ago.
fn legacy_waiting(fx: &Fx, p: &PendingConfirmation) {
    let call = alloy::primitives::keccak256(p.call_spec_json.as_bytes());
    std::fs::write(
        fx.dir.join("agent-approvals.json"),
        serde_json::to_vec(&serde_json::json!([{
            "pending_id": p.id, "machine": p.machine, "recorded_at": 0, "execute_after": 0,
            "in_call": false, "user_message_quote": "yes do it", "channel": "telegram",
            "timestamp": "t", "binding": format!("{call:?}|none")
        }]))
        .unwrap(),
    )
    .unwrap();
}

/// THE POINT: the agent's quote never executes a review, whatever is on disk.
#[tokio::test]
async fn the_agents_word_is_never_authority() {
    let fx = fixture().await;
    let p = pending("pc_t", "demo");
    fx.ctx.indexer.lock().unwrap().insert_pending(&p).unwrap();
    request(&fx.ctx, &p, said(), chrono::Utc::now().timestamp()).unwrap();
    legacy_waiting(&fx, &p);
    for raw in [
        agent_chat(),
        ReviewResolution {
            source: "record_review_outcome".into(),
            ..agent_chat()
        },
    ] {
        assert!(require_known_source(&raw).is_err());
        assert!(require_authority(Some(&p), &raw).is_err());
        let err = super::super::run_confirmed(&fx.ctx, &p.id, &raw)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("owner page"), "{err}");
    }
    assert_eq!(
        status(&fx, &p.id),
        "pending",
        "nothing ran; the owner decides"
    );
    // Positive control: the owner's own sources are authority.
    for ok in [
        ReviewResolution::owner_page("approved"),
        ReviewResolution::veto_elapsed(),
    ] {
        assert!(require_known_source(&ok).is_ok());
        assert!(require_authority(Some(&p), &ok).is_ok());
    }
}

/// The request keeps the quote as the audit record and changes nothing.
#[tokio::test]
async fn a_request_is_recorded_for_the_exact_review_and_changes_nothing() {
    let fx = fixture().await;
    let p = pending("pc_r", "demo");
    fx.ctx.indexer.lock().unwrap().insert_pending(&p).unwrap();
    let r = request(&fx.ctx, &p, said(), 100).unwrap();
    assert_eq!(r.user_message_quote, "yes, go ahead");
    assert_eq!(requested_for(&fx.dir, &p), Some(r));
    // Bound to the call: the same id with another call shows no request.
    let mut changed = p.clone();
    changed.call_spec_json = r#"{"other":true}"#.into();
    assert_eq!(requested_for(&fx.dir, &changed), None);
    let audit = std::fs::read_to_string(fx.dir.join("audit.jsonl")).unwrap();
    assert!(audit.contains("agent_chat_approval_requested"), "{audit}");
    assert!(!audit.contains("confirmation_approved"), "{audit}");
    assert_eq!(status(&fx, &p.id), "pending");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(fx.dir.join("chat-approval-requests.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "the owner's words stay private");
    }
}

#[tokio::test]
async fn a_closed_review_takes_no_request() {
    let fx = fixture().await;
    let mut p = pending("pc_c", "demo");
    p.status = "objected".into();
    let r = request(&fx.ctx, &p, said(), 100).unwrap_err();
    assert_eq!(r.code(), "review_not_pending");
    assert!(r.sentence().contains("owner page"));
}

/// At upgrade: a waiting approval from before 0.1.16 does not run; it becomes
/// a request (a Needs you line) and the old file is renamed aside.
#[tokio::test]
async fn approvals_waiting_from_before_the_upgrade_become_requests_and_never_run() {
    let fx = fixture().await;
    let p = pending("pc_old", "demo");
    let mut gone = pending("pc_gone", "demo");
    gone.status = "executed".into();
    for row in [&p, &gone] {
        fx.ctx.indexer.lock().unwrap().insert_pending(row).unwrap();
    }
    legacy_waiting(&fx, &p);
    let now = chrono::Utc::now().timestamp();
    assert_eq!(retire_waiting_approvals(&fx.dir, &fx.ctx.indexer, now), 1);
    assert!(!fx.dir.join("agent-approvals.json").exists());
    assert!(std::fs::read_dir(&fx.dir).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("agent-approvals.retired-")
    }));
    let r = requested_for(&fx.dir, &p).expect("shown in Needs you");
    assert_eq!(r.user_message_quote, "yes do it");
    assert_eq!(status(&fx, &p.id), "pending", "it did not run");
    // Once is enough: nothing left to carry over.
    assert_eq!(retire_waiting_approvals(&fx.dir, &fx.ctx.indexer, now), 0);
}

/// An unreadable old record is set aside too, and nothing in it runs.
#[tokio::test]
async fn an_unreadable_old_record_is_set_aside() {
    let fx = fixture().await;
    std::fs::write(fx.dir.join("agent-approvals.json"), b"{not json").unwrap();
    let now = chrono::Utc::now().timestamp();
    assert_eq!(retire_waiting_approvals(&fx.dir, &fx.ctx.indexer, now), 0);
    assert!(!fx.dir.join("agent-approvals.json").exists());
}

/// An outcome relayed from chat never reads as the owner's.
#[test]
fn a_relayed_outcome_is_labelled_as_the_agents() {
    let relayed = crate::activity::describe_event(
        "ReviewOutcomeRecorded",
        &serde_json::json!({"source": "record_review_outcome"}),
        "",
    );
    assert!(
        !relayed["label"].as_str().unwrap().contains("Owner"),
        "{relayed}"
    );
    let owner = crate::activity::describe_event(
        "ReviewOutcomeRecorded",
        &serde_json::json!({"source": "owner_page"}),
        "",
    );
    assert_eq!(owner["label"], "Owner review recorded");
}

/// `owner_signature` is authority only for the exact call the owner signed
/// for; a changed call is refused next to the claim.
#[test]
fn an_owner_signature_is_authority_only_for_the_signed_call() {
    let mut p = pending("pc_sig", "demo");
    p.call_spec_json = r#"{"kind":"raw","to":"0x01","data":"0x"}"#.into();
    let signed = |digest: Option<String>| ReviewResolution {
        source: "owner_signature".into(),
        outcome: "approved".into(),
        user_message_quote: None,
        channel: Some("chat, owner wallet signature".into()),
        timestamp: None,
        signed_call_digest: digest,
    };
    let ok = signed(Some(call_digest(&p.call_spec_json)));
    require_known_source(&ok).unwrap();
    require_authority(Some(&p), &ok).unwrap();
    assert!(require_authority(Some(&p), &signed(None)).is_err());
    let mut changed = p.clone();
    changed.call_spec_json = r#"{"kind":"raw","to":"0x02","data":"0x"}"#.into();
    assert!(require_authority(Some(&changed), &ok).is_err());
    assert!(require_authority(None, &ok).is_err());
}
