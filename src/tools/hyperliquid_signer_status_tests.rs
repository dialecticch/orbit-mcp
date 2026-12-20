//! The signer status finishes from what Hyperliquid lists, without reading the
//! Safe's history from a stale batch's block onwards.
use super::*;
use crate::tools::finalize_setup::Observed;

fn signer(byte: u8, name: &str) -> route::Signer {
    route::Signer {
        address: Address::repeat_byte(byte),
        name: name.into(),
    }
}

fn artifact(signers: Vec<route::Signer>) -> route::Artifact {
    route::Artifact {
        machine: "hyper".into(),
        chain: "hyperevm".into(),
        chain_id: 999,
        safe: Address::repeat_byte(9),
        signers,
        preimage: crate::onboard::batch_show::BatchPreimage {
            safe: Address::repeat_byte(9),
            chain_id: 999,
            nonce: 4,
            calls: vec![],
            value_route: true,
        },
        safe_tx_hash: Default::default(),
        tx_builder_json: "{}".into(),
        from_block: 1,
        created_at_ms: 1,
        simulation: "test".into(),
        replaces: None,
        after_decline: false,
        resumes_line: false,
    }
}

fn unknown() -> Observed {
    Observed::Unknown {
        why: "Orbit cannot confirm yet what became of this review: this connection serves only a little of the Safe's history at a time. Read this review again in a moment and Orbit will continue where it stopped.".into(),
        detail: Some("stopped after 500 history reads".into()),
    }
}

fn standing(operator: Option<Address>) -> Standing {
    Standing {
        lapsed: vec![],
        operator,
        stopped: false,
        everyone: false,
        step_approved: false,
    }
}

#[test]
fn an_unreadable_outcome_is_stale_never_an_error_and_never_waiting() {
    assert_eq!(signer_batch_status(&unknown()), "stale");
    assert_eq!(
        signer_batch_status(&Observed::Pending),
        "awaiting_owner_execution"
    );
    assert_eq!(signer_batch_status(&Observed::NeverRan), "superseded");
}

#[test]
fn a_batch_hyperliquid_already_lists_needs_no_history() {
    let a = artifact(vec![
        signer(1, "dialectic-safe"),
        signer(2, "dialectic-safe-2"),
    ]);
    let both = [signer(1, "dialectic-safe"), signer(2, "dialectic-safe-2")];
    assert!(batch_fully_listed(&a, Some(&both)));
    // One wallet still missing: the outcome still matters.
    assert!(!batch_fully_listed(&a, Some(&both[..1])));
    // Hyperliquid unread: nothing is known to be listed.
    assert!(!batch_fully_listed(&a, None));
}

/// Hyperliquid lists Orbit's signer and the latest recorded batch is an old one
/// the Safe moved past: the status is registered, whatever that batch's outcome.
#[test]
fn the_testers_safe_reads_registered() {
    let operator = Address::repeat_byte(7);
    let owners = [Address::repeat_byte(1)];
    let listed = [signer(7, route::OPERATOR_NAME)];
    for (batch, status) in [
        (artifact(vec![signer(7, route::OPERATOR_NAME)]), "listed"),
        (artifact(vec![signer(1, "dialectic-safe")]), "stale"),
    ] {
        let (state, rows, summary) = decide_with(
            Some(&listed),
            &owners,
            Some((&batch, status, None)),
            10_000,
            false,
            &standing(Some(operator)),
        );
        assert_eq!(state, "registered", "{status}: {summary}");
        assert!(
            rows.iter()
                .all(|r| r["state"] != "registering" && r["state"] != "approved_waiting"),
            "{status}: {rows:?}"
        );
        assert_eq!(stale_batch_summary(status, &state, false), None);
    }
}

#[test]
fn a_stale_batch_is_never_reported_as_waiting() {
    let owners = [Address::repeat_byte(1)];
    let batch = artifact(vec![signer(1, "dialectic-safe")]);
    for status in ["stale", "superseded", "reverted"] {
        let (state, rows, _) = decide_with(
            Some(&[]),
            &owners,
            Some((&batch, status, None)),
            10_000,
            false,
            &standing(None),
        );
        assert_eq!(state, "not_registered", "{status}");
        assert!(rows.is_empty(), "{status}: {rows:?}");
        let summary = stale_batch_summary(status, &state, false).unwrap();
        assert_eq!(summary, route::REGISTRATION_STALE);
        assert!(!summary.contains("0x") && !summary.contains("nonce"));
        assert!(!summary.contains("co-owner"));
    }
    // Hyperliquid unread and the batch stale: the plain "busy" answer, not
    // "registering".
    let (state, _, _) = decide_with(
        None,
        &owners,
        Some((&batch, "stale", None)),
        10_000,
        false,
        &standing(None),
    );
    assert_eq!(state, "read_failed");
    // A batch that can still run keeps its waiting state.
    let (state, _, _) = decide_with(
        Some(&[]),
        &owners,
        Some((&batch, "awaiting_owner_execution", None)),
        10_000,
        false,
        &standing(None),
    );
    assert_eq!(state, "registering");
    assert_eq!(
        stale_batch_summary("awaiting_owner_execution", &state, false),
        None
    );
}

#[test]
fn a_removal_the_safe_moved_past_is_not_waiting() {
    // Still listed: say so and prepare it again.
    assert_eq!(
        removal_summary("superseded", true, true, true),
        Some(route::REMOVAL_SUPERSEDED)
    );
    assert!(removal_redo("superseded", true, true, true).is_some());
    // Not listed (or unread): nothing to redo, the usual state stands.
    assert_eq!(removal_summary("superseded", true, true, false), None);
    assert_eq!(removal_summary("superseded", true, false, true), None);
    assert!(removal_redo("superseded", true, true, false).is_none());
    assert!(!route::REMOVAL_SUPERSEDED.contains("co-owner"));
}

#[test]
fn a_refusal_is_a_tool_result_with_its_plain_message() {
    let result = refusal_result(err(
        "The Safe address or chain differs from the configured Safe.",
    ));
    assert_eq!(result.is_error, Some(true));
    let text = result.content[0].as_text().unwrap().text.clone();
    assert_eq!(
        text,
        "The Safe address or chain differs from the configured Safe."
    );
}

/// Through the tool itself: an identity that doesn't match answers as a
/// tool result (`isError`), not a JSON-RPC protocol error.
#[tokio::test]
async fn the_status_tool_never_answers_a_protocol_error() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let cfg = service.machine_cfg("demo").unwrap();
    let args = crate::watchdog_settings::Identity {
        safe: "demo".into(),
        expected_safe: Address::repeat_byte(0xee),
        expected_chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap_or(1),
    };
    let result = service
        .get_hyperliquid_signer_status(rmcp::handler::server::wrapper::Parameters(args))
        .await
        .expect("a tool result, not a protocol error");
    assert_eq!(result.is_error, Some(true));
    let text = result.content[0].as_text().unwrap().text.clone();
    assert!(text.contains("differs from the configured Safe"), "{text}");
}

/// A batch with no wallets never counts as fully listed.
#[test]
fn an_empty_batch_is_never_fully_listed() {
    let empty = artifact(vec![]);
    assert!(!batch_fully_listed(&empty, Some(&[])));
    assert!(!batch_fully_listed(
        &empty,
        Some(&[signer(1, "dialectic-safe")])
    ));
    assert!(!batch_fully_listed(&empty, None));
}

/// While Orbit's own signer step is pending (status other than `not_registered`),
/// a stale batch never asks to approve a new registration: `next` points at the step.
#[test]
fn a_pending_signer_step_keeps_the_stale_sentence_away() {
    use crate::activation::store::Status;
    let operator = Address::repeat_byte(7);
    let owners = [Address::repeat_byte(1)];
    let batch = artifact(vec![signer(1, "dialectic-safe")]);
    for status in [Status::WaitingForGas, Status::Failed] {
        let decided = decide_with(
            Some(&[]),
            &owners,
            Some((&batch, "stale", None)),
            10_000,
            false,
            &standing(Some(operator)),
        );
        let facts = StepFacts {
            status,
            sent_at_ms: None,
            ignored_for_no_account: false,
        };
        let (state, _, summary) =
            with_step(decided, Some(&facts), Some(operator), Some(&[]), 10_000);
        assert_eq!(state, "not_registered", "{status:?}");
        assert_eq!(
            stale_batch_summary("stale", &state, true),
            None,
            "{status:?}"
        );
        assert_ne!(summary, route::REGISTRATION_STALE);
    }
    // Without a step the plain sentence applies.
    assert_eq!(
        stale_batch_summary("stale", "not_registered", false),
        Some(route::REGISTRATION_STALE)
    );
}

/// Bench S2 triage item 1: a registered signer's answer leads with the state and the sentence; the
/// old batch is a small `previous_batch`, with no import hint and no calls to import.
#[test]
fn a_registered_answer_leads_with_the_state_and_keeps_only_a_small_previous_batch() {
    let body = json!({
        "batch": {"safe_tx_hash": "0xabc", "created_at_ms": 7, "calls": ["c"], "tx_builder_json": "{}", "items": ["i"]},
        "batch_status": "listed",
        "execution": null,
        "import_hint": "Import the batch file …",
        "route": "r",
        "state": "registered",
        "summary": "Registered: …",
    });
    let view = registered_view(body);
    assert!(view.get("import_hint").is_none());
    assert!(view.get("batch").is_none() && view.get("batch_status").is_none());
    assert_eq!(
        view["previous_batch"],
        json!({"id": "0xabc", "created_at_ms": 7, "status": "listed"})
    );
    let text = lead_first(&view, &["state", "summary"]).unwrap();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed, view, "still the same JSON");
    let state = text.find("\"state\"").unwrap();
    let summary = text.find("\"summary\"").unwrap();
    let previous = text.find("\"previous_batch\"").unwrap();
    assert!(state < summary && summary < previous, "{text}");
    assert!(text.trim_start().starts_with("{\n  \"state\""), "{text}");
}

/// While registering, the batch and the import hint stay: they are the step to take.
#[test]
fn a_registering_answer_keeps_the_batch_and_the_hint() {
    let body = json!({
        "batch": {"safe_tx_hash": "0xabc", "calls": ["c"]},
        "batch_status": "pending",
        "import_hint": "Import the batch file …",
        "state": "registering",
        "summary": "s",
    });
    assert_eq!(registered_view(body.clone()), body);
}

/// Right after the owner approved Orbit's signer step, before it ran, the status says so instead
/// of "No signer yet".
#[test]
fn an_approved_step_that_has_not_run_says_approved() {
    let mut s = standing(None);
    let (state, _, summary) = decide_with(Some(&[][..]), &[], None, 0, false, &s);
    assert_eq!(state, "not_registered");
    assert!(summary.starts_with("No signer yet."));
    s.step_approved = true;
    let (state, _, summary) = decide_with(Some(&[][..]), &[], None, 0, false, &s);
    assert_eq!(state, "not_registered");
    assert_eq!(
        summary,
        "Approved. Orbit registers its own key on Hyperliquid the next time it needs it."
    );
}

/// Hyperliquid not answering gets its own sentence; any other reason keeps the old one.
#[test]
fn a_busy_hyperliquid_says_so_when_nothing_was_prepared() {
    assert_eq!(
        key_not_made(HL_BUSY),
        "Hyperliquid is busy right now, so nothing was prepared. Try again."
    );
    assert!(
        key_not_made("disk full")
            .starts_with("Orbit couldn't create its Hyperliquid key on this computer")
    );
}
