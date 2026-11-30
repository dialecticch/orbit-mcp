//! Approvals from chat — inside the signed limits, one per Safe,
//! after the signed window, bound to the exact call and limits, audited
//! `by: agent_chat`.
use super::*;
use crate::policy::mandate::ReviewMode;

const WINDOW: u64 = 3_600;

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
        expires_unix: now + 6 * WINDOW as i64,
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

fn seed(fx: &Fx, p: &PendingConfirmation) {
    fx.ctx.indexer.lock().unwrap().insert_pending(p).unwrap();
}

fn bound(p: &PendingConfirmation) -> String {
    binding(&p.call_spec_json, None)
}

fn said() -> Attestation {
    Attestation {
        user_message_quote: "yes, go ahead".into(),
        channel: "telegram:@owner".into(),
        timestamp: "2026-10-20T10:00:00Z".into(),
    }
}

fn entry(p: &PendingConfirmation) -> Waiting {
    Waiting {
        pending_id: p.id.clone(),
        machine: p.machine.clone(),
        recorded_at: 0,
        execute_after: 0,
        in_call: false,
        user_message_quote: "y".into(),
        channel: "c".into(),
        timestamp: "t".into(),
        binding: bound(p),
    }
}

async fn inside(p: PendingConfirmation) -> std::result::Result<(Option<u64>, String), Refusal> {
    Ok((Some(WINDOW), bound(&p)))
}

/// Inside the signed limits, with the signed window: recorded and waiting.
#[tokio::test]
async fn an_approval_inside_the_limits_is_recorded_and_waits() {
    let fx = fixture().await;
    seed(&fx, &pending("pc_in", "demo"));
    let v = approve_with(&fx.ctx, "pc_in", said(), inside)
        .await
        .unwrap();
    assert_eq!(v["recorded"], "approved", "{v}");
    assert_eq!(v["by"], BY, "{v}");
    assert_eq!(v["status"], "waiting", "{v}");
    let waiting = load(&fx.dir).unwrap();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].execute_after >= waiting[0].recorded_at + WINDOW as i64);
    assert_eq!(waiting[0].binding, bound(&pending("pc_in", "demo")));
}

/// Beyond the signed limits: refused, pointed at the owner page, nothing
/// recorded.
#[tokio::test]
async fn an_approval_beyond_the_limits_is_refused() {
    let fx = fixture().await;
    seed(&fx, &pending("pc_out", "demo"));
    let (r, _) = approve_with(&fx.ctx, "pc_out", said(), |_| async {
        within_signed_limits(&Verdict::Deny {
            rule: "caps.per_tx".into(),
            explanation: "notional 500 exceeds per_tx 100".into(),
            remediation: None,
        })
        .map(|_| (Some(WINDOW), String::new()))
    })
    .await
    .unwrap_err();
    assert_eq!(r.code(), "beyond_signed_limits");
    let words = r.sentence();
    assert!(
        words.contains("owner page") && words.contains("per_tx 100"),
        "{words}"
    );
    assert!(load(&fx.dir).unwrap().is_empty());
}

#[test]
fn a_review_threshold_is_not_a_hard_limit() {
    assert!(
        within_signed_limits(&Verdict::NeedsReview {
            mode: ReviewMode::ExplicitApproval,
            reason: "above review threshold".into(),
        })
        .is_ok()
    );
    assert!(within_signed_limits(&Verdict::Allow).is_ok());
}

/// One approval from chat may wait per Safe; another Safe is independent.
#[tokio::test]
async fn a_second_approval_on_the_same_safe_is_refused() {
    let fx = fixture().await;
    seed(&fx, &pending("pc_a", "demo"));
    seed(&fx, &pending("pc_b", "demo"));
    approve_with(&fx.ctx, "pc_a", said(), inside).await.unwrap();
    let (r, _) = approve_with(&fx.ctx, "pc_b", said(), inside)
        .await
        .unwrap_err();
    assert_eq!(r, Refusal::AnotherWaiting("pc_a".into()));
    assert!(r.sentence().contains("owner page"));
    let w = vec![entry(&pending("pc_a", "demo"))];
    assert!(plan(0, &pending("pc_c", "other"), false, Some(WINDOW), &w).is_ok());
}

/// Many approvals recorded at once for one Safe: exactly one is accepted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_approvals_for_one_safe_admit_exactly_one() {
    let fx = fixture().await;
    let ids: Vec<String> = (0..8).map(|i| format!("pc_race_{i}")).collect();
    for id in &ids {
        seed(&fx, &pending(id, "demo"));
    }
    let ctx = std::sync::Arc::new(fx.ctx.clone());
    let mut tasks = Vec::new();
    for id in ids {
        let ctx = ctx.clone();
        tasks.push(tokio::spawn(async move {
            approve_with(&ctx, &id, said(), |p| async move {
                tokio::task::yield_now().await;
                Ok((Some(WINDOW), bound(&p)))
            })
            .await
            .is_ok()
        }));
    }
    let mut accepted = 0;
    for t in tasks {
        if t.await.unwrap() {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 1, "one approval from chat per Safe");
    assert_eq!(load(&fx.dir).unwrap().len(), 1);
}

/// The delay is the signed window: nothing is due or authorized before it.
#[tokio::test]
async fn the_signed_window_is_honoured() {
    let fx = fixture().await;
    let p = pending("pc_d", "demo");
    seed(&fx, &p);
    approve_with(&fx.ctx, "pc_d", said(), inside).await.unwrap();
    let w = load(&fx.dir).unwrap().remove(0);
    assert!(
        take_due(&fx.dir, w.execute_after - 1).is_empty(),
        "not before the window"
    );
    assert!(require_authority(&fx.dir, Some(&p), &w.resolution(), w.execute_after - 1).is_err());
    let due = take_due(&fx.dir, w.execute_after);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].resolution().source, BY);
    assert!(require_authority(&fx.dir, Some(&p), &w.resolution(), w.execute_after).is_ok());
    // The poller forgets it once run; its slot is free again.
    forget(&fx.dir, "pc_d").unwrap();
    assert!(
        take_due(&fx.dir, w.execute_after + 1).is_empty(),
        "run once"
    );
    assert!(load(&fx.dir).unwrap().is_empty());
}

#[test]
fn the_window_comes_only_from_the_mandate() {
    let p = pending("pc_e", "demo");
    assert_eq!(
        plan(1_000, &p, false, Some(WINDOW), &[]),
        Ok(1_000 + WINDOW as i64)
    );
    // No review rail in the mandate: no delay.
    assert_eq!(plan(1_000, &p, false, None, &[]), Ok(1_000));
    // A window longer than the review's own life can never run: refused.
    let mut short = p.clone();
    short.expires_unix = 1_000 + WINDOW as i64 - 1;
    assert_eq!(
        plan(1_000, &short, false, Some(WINDOW), &[]),
        Err(Refusal::WouldExpire)
    );
}

#[test]
fn protected_and_settled_reviews_stay_with_the_owner() {
    let p = pending("pc_f", "demo");
    assert_eq!(plan(0, &p, true, None, &[]), Err(Refusal::Protected));
    let mut done = p;
    done.status = "objected".into();
    assert_eq!(
        plan(0, &done, false, None, &[]),
        Err(Refusal::NotPending("objected".into()))
    );
}

/// Every approval from chat is audited `by: agent_chat` and shows on the
/// owner page's activity view as such.
#[tokio::test]
async fn the_approval_is_audited_by_agent_chat() {
    let fx = fixture().await;
    seed(&fx, &pending("pc_g", "demo"));
    approve_with(&fx.ctx, "pc_g", said(), inside).await.unwrap();
    let audit = std::fs::read_to_string(fx.dir.join("audit.jsonl")).unwrap();
    assert!(audit.contains("agent_chat"), "{audit}");
    assert!(audit.contains("yes, go ahead"), "{audit}");
    let events = fx
        .ctx
        .indexer
        .lock()
        .unwrap()
        .events_for_review("demo", "pc_g")
        .unwrap();
    let row = events
        .iter()
        .find(|e| e.kind == "AgentChatApproval")
        .expect("an activity row");
    assert_eq!(row.initiator, BY);
    let shown = crate::activity::describe_event(&row.kind, &serde_json::json!({}), "");
    assert_eq!(shown["category"], "safe_events");
    assert!(
        shown["label"].as_str().unwrap().contains("in chat"),
        "{shown}"
    );
}

/// The bare tool source can no longer execute a review.
#[tokio::test]
async fn only_the_guarded_sources_may_execute_a_review() {
    let fx = fixture().await;
    let raw = ReviewResolution {
        source: "record_review_outcome".into(),
        outcome: "approved".into(),
        user_message_quote: Some("yes".into()),
        channel: Some("chat".into()),
        timestamp: Some("now".into()),
        signed_call_digest: None,
    };
    let err = super::super::run_confirmed(&fx.ctx, "pc_missing", &raw)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("owner page"), "{err}");
    for ok in [
        ReviewResolution::owner_page("approved"),
        ReviewResolution::veto_elapsed(),
    ] {
        assert!(require_known_source(&ok).is_ok());
        assert!(require_authority(&fx.dir, None, &ok, 0).is_ok());
    }
    assert_eq!(
        initiator(&ReviewResolution::owner_page("approved")),
        "human"
    );
    let chat = entry(&pending("x", "demo")).resolution();
    assert_eq!(initiator(&chat), BY);
}

/// `agent_chat` is authority only through the record this module wrote, for
/// that review, bound to its exact call. The string alone is nothing.
#[tokio::test]
async fn agent_chat_without_a_matching_record_is_not_authority() {
    let fx = fixture().await;
    let p = pending("pc_t", "demo");
    let forged = entry(&p);
    let write = |w: Vec<Waiting>| {
        std::fs::write(
            fx.dir.join("agent-approvals.json"),
            serde_json::to_vec(&w).unwrap(),
        )
        .unwrap()
    };
    // No record at all.
    assert!(require_authority(&fx.dir, Some(&p), &forged.resolution(), 10).is_err());
    // A corrupt record is "nothing approved".
    std::fs::write(fx.dir.join("agent-approvals.json"), b"{not json").unwrap();
    assert!(require_authority(&fx.dir, Some(&p), &forged.resolution(), 10).is_err());
    assert!(take_due(&fx.dir, i64::MAX).is_empty());
    // A record bound to another call refuses.
    let mut other = forged.clone();
    other.binding = binding("{\"other\":true}", None);
    write(vec![other]);
    assert!(require_authority(&fx.dir, Some(&p), &forged.resolution(), 10).is_err());
    // A record for another Safe refuses.
    let mut elsewhere = forged.clone();
    elsewhere.machine = "other".into();
    write(vec![elsewhere]);
    assert!(require_authority(&fx.dir, Some(&p), &forged.resolution(), 10).is_err());
    // The matching record, once due, is accepted.
    write(vec![forged.clone()]);
    assert!(require_authority(&fx.dir, Some(&p), &forged.resolution(), 10).is_ok());
}

/// At execution: a different call or different signed limits refuse; so
/// does a fresh verdict outside the limits.
#[test]
fn execution_refuses_when_the_call_or_the_limits_changed() {
    let p = pending("pc_x", "demo");
    let e = entry(&p);
    let review = Verdict::NeedsReview {
        mode: ReviewMode::ExplicitApproval,
        reason: "r".into(),
    };
    assert!(check_execution(&e, &bound(&p), &review).is_ok());
    assert_eq!(
        check_execution(&e, &binding("{\"x\":1}", None), &review),
        Err(Refusal::Changed)
    );
    let doc = crate::policy::mandate::parse_mandate(
        "[mandate]\nversion = 1\nmachine = \"demo\"\n\n[caps]\nper_tx = \"10\"\ndaily_deployment = \"20\"\n\n[cadence]\nmax_actions_per_hour = 2\nmax_actions_per_day = 4\n\n[review]\nmode = \"explicit_approval\"\nabove_per_tx = \"5\"\nabove_daily = \"10\"\n",
    )
    .unwrap();
    assert_eq!(
        check_execution(&e, &binding(&p.call_spec_json, Some(&doc)), &review),
        Err(Refusal::Changed)
    );
    assert!(matches!(
        check_execution(
            &e,
            &bound(&p),
            &Verdict::Deny {
                rule: "caps.daily".into(),
                explanation: "over".into(),
                remediation: None
            }
        ),
        Err(Refusal::BeyondLimits(_))
    ));
}

/// While an approval waits, the owner page still decides: a rejection wins.
#[tokio::test]
async fn the_owner_page_still_decides_while_an_approval_waits() {
    let fx = fixture().await;
    seed(&fx, &pending("pc_h", "demo"));
    approve_with(&fx.ctx, "pc_h", said(), inside).await.unwrap();
    fx.ctx
        .indexer
        .lock()
        .unwrap()
        .set_pending_status("pc_h", "objected", None)
        .unwrap();
    let w = load(&fx.dir).unwrap().remove(0);
    let due = take_due(&fx.dir, w.execute_after);
    let err = super::super::run_confirmed(&fx.ctx, &due[0].pending_id, &due[0].resolution())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("objected"), "{err}");
}

/// A slot never outlives its review. A closed review frees the
/// Safe's slot, and a slot left running by a dead process is cleared at boot.
#[tokio::test]
async fn a_stale_slot_expires_with_its_review() {
    let fx = fixture().await;
    seed(&fx, &pending("pc_s1", "demo"));
    seed(&fx, &pending("pc_s2", "demo"));
    approve_with(&fx.ctx, "pc_s1", said(), inside)
        .await
        .unwrap();
    // pc_s1 is rejected on the page: its slot frees for the next one.
    fx.ctx
        .indexer
        .lock()
        .unwrap()
        .set_pending_status("pc_s1", "objected", None)
        .unwrap();
    approve_with(&fx.ctx, "pc_s2", said(), inside)
        .await
        .unwrap();
    assert_eq!(load(&fx.dir).unwrap().len(), 1);
    assert_eq!(load(&fx.dir).unwrap()[0].pending_id, "pc_s2");

    // An in-call slot left by a process that died: cleared at boot.
    let mut stuck = entry(&pending("pc_s2", "demo"));
    stuck.in_call = true;
    std::fs::write(
        fx.dir.join("agent-approvals.json"),
        serde_json::to_vec(&vec![stuck]).unwrap(),
    )
    .unwrap();
    sweep_at_boot(&fx.ctx);
    assert!(load(&fx.dir).unwrap().is_empty());
}

/// A refused approval is logged as refused with its reason, and
/// nothing records it as approved.
#[tokio::test]
async fn a_refused_approval_is_never_logged_as_approved() {
    let fx = fixture().await;
    let p = pending("pc_r", "demo");
    seed(&fx, &p);
    let (r, e) = approve_with(&fx.ctx, "pc_r", said(), |_| async {
        Err(Refusal::BeyondLimits("over per_tx".into()))
    })
    .await
    .unwrap_err();
    record_refusal(&fx.ctx, &p, &r, e.as_ref());
    let audit = std::fs::read_to_string(fx.dir.join("audit.jsonl")).unwrap();
    assert!(audit.contains("agent_chat_refused"), "{audit}");
    assert!(audit.contains("beyond_signed_limits"), "{audit}");
    assert!(!audit.contains("agent_chat_approved"), "{audit}");
    let events = fx
        .ctx
        .indexer
        .lock()
        .unwrap()
        .events_for_review("demo", "pc_r")
        .unwrap();
    assert!(events.iter().all(|e| e.kind != "AgentChatApproval"));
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
    let chat = crate::activity::describe_event(
        "ReviewOutcomeRecorded",
        &serde_json::json!({"source": BY}),
        "",
    );
    assert!(chat["label"].as_str().unwrap().contains("agent"), "{chat}");
    let owner = crate::activity::describe_event(
        "ReviewOutcomeRecorded",
        &serde_json::json!({"source": "owner_page"}),
        "",
    );
    assert_eq!(owner["label"], "Owner review recorded");
}

/// `owner_signature` is authority only for the exact call the
/// owner signed for; a changed call is refused next to the claim.
#[test]
fn an_owner_signature_is_authority_only_for_the_signed_call() {
    let dir = tempfile::tempdir().unwrap();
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
    let now = chrono::Utc::now().timestamp();
    let ok = signed(Some(call_digest(&p.call_spec_json)));
    require_known_source(&ok).unwrap();
    require_authority(dir.path(), Some(&p), &ok, now).unwrap();
    // No digest, or the digest of another call: refused.
    assert!(require_authority(dir.path(), Some(&p), &signed(None), now).is_err());
    let mut changed = p.clone();
    changed.call_spec_json = r#"{"kind":"raw","to":"0x02","data":"0x"}"#.into();
    assert!(require_authority(dir.path(), Some(&changed), &ok, now).is_err());
    assert!(require_authority(dir.path(), None, &ok, now).is_err());
}
