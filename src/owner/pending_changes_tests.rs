//! Pending changes from local records.

use super::*;
use crate::indexer::MandateProposal;

async fn context(dir: &std::path::Path) -> PipelineCtx {
    let mut ctx = crate::tools::tests::offline_service(dir)
        .await
        .pipeline_snapshot();
    ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
    ctx
}

fn root(packages: &[&str]) -> Intent {
    Intent::PermissionRoot {
        gas_top_up_revision: None,
        erc20_allowlist_revision: None,
        package_ids: packages.iter().map(|s| s.to_string()).collect(),
        perp_market_revision: None,
        module_cooldown_seconds: None,
        remove_package_ids: None,
        update: None,
        confirm_positions_with_value: None,
        confirm_changed_positions: None,
    }
}

fn proposal(id: &str, diff: Value, now: i64) -> MandateProposal {
    MandateProposal {
        id: id.into(),
        machine: "demo".into(),
        mandate_toml: String::new(),
        diff_json: diff.to_string(),
        created_unix: now - 10,
        expires_unix: now + 3600,
        status: "pending".into(),
    }
}

/// The mandate proposals and every Safe's checkout draft, with the badge
/// total, and one Needs-you notice for the Safe with an unfinished checkout.
#[tokio::test]
async fn pending_changes_and_the_needs_you_notice_come_from_local_records() {
    let t = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let ctx = context(t.path()).await;
    let now = chrono::Utc::now().timestamp();

    // Nothing pending: an empty answer, total 0, no notice.
    let empty = read(&ctx, now, |_| "not_submitted").unwrap();
    assert_eq!(empty.total, 0);
    assert!(empty.mandate.is_empty() && empty.checkouts.is_empty());
    assert!(needs_items(&ctx, now).is_empty());

    let scope = scope_of(&ctx, "demo").unwrap();
    let draft = drafts::add(&ctx, &scope, 0, root(&["test/package"])).unwrap();
    {
        let store = ctx.indexer.lock().unwrap();
        store
            .insert_scoped_proposal(
                &proposal(
                    "p-agent",
                    json!({"changes":[{"field":"a"},{"field":"b"}]}),
                    now,
                ),
                "agent_mcp",
                "{}",
            )
            .unwrap();
    }

    let got = read(&ctx, now, |_| "submitted").unwrap();
    assert_eq!(got.total, 2, "one proposal plus one checkout item");
    assert_eq!(
        got.mandate,
        vec![PendingMandateProposal {
            proposal_id: "p-agent".into(),
            created_unix: now - 10,
            expires_unix: now + 3600,
            origin: Some("agent_mcp".into()),
            change_count: 2,
        }]
    );
    let c = &got.checkouts[0];
    assert_eq!(c.safe, "demo");
    assert_eq!(c.network, "base");
    assert_eq!(c.chain_id, 8453);
    assert_eq!(c.revision, draft.revision);
    assert_eq!(c.digest, draft.digest);
    assert_eq!(c.items[0].kind, "permission_root");
    assert_eq!(c.items[0].item_id, draft.items[0].id);
    // No prepared review: no review id and no proposal status.
    assert_eq!((c.review_id.clone(), c.proposal_status), (None, None));
    let wire = serde_json::to_value(&got).unwrap();
    assert!(wire["checkouts"][0].get("prepared_at").is_none());
    assert_eq!(wire["checkouts"][0]["review_id"], Value::Null);
    assert_eq!(wire["unreadable_safes"], json!([]));

    let items = needs_items(&ctx, now);
    assert_eq!(items.len(), 1);
    let n = &items[0];
    assert_eq!(n.id, "checkout_pending:demo");
    assert_eq!(n.kind, "notice");
    assert_eq!(n.title, "Finish approving your changes");
    assert_eq!(n.open, Some("changes"));
    assert_eq!(n.open_safe.as_deref(), Some("demo"));
    assert_eq!(n.network.as_deref(), Some("base"));
    assert_eq!(
        n.technical,
        json!({"revision": draft.revision, "item_count": 1})
    );
    let detail = n.detail.as_deref().unwrap();
    assert!(
        detail.contains("your approval keys") && !detail.contains('_'),
        "{detail}"
    );
    // Not sent to the Safe app yet: no waiting Activity entry.
    assert!(waiting_entry(c).is_none());
}

/// A checkout sent to the Safe app is a `waiting` Activity entry, id
/// `checkout:<review_id>`, with the local attempt word; not-sent is none.
#[test]
fn a_sent_checkout_is_a_waiting_activity_entry() {
    let review_id = format!("0x{}", "ab".repeat(32));
    let hash = format!("0x{}", "cd".repeat(32));
    let mut c = PendingCheckout {
        safe: "base-safe".into(),
        network: "base".into(),
        chain_id: 8453,
        revision: 3,
        digest: "d".into(),
        items: vec![PendingCheckoutItem {
            item_id: "i".into(),
            kind: "permission_root",
        }],
        review_id: Some(review_id.clone()),
        safe_tx_hash: Some(hash.clone()),
        proposal_status: Some("submitted"),
        executed: false,
        prepared_at: Some(100),
    };
    let e = waiting_entry(&c).unwrap();
    assert_eq!(e.id, format!("checkout:{review_id}"));
    assert_eq!(e.category, "waiting");
    assert_eq!(e.review_id.as_deref(), Some(review_id.as_str()));
    assert_eq!(e.time, 100);
    assert_eq!(
        e.technical,
        json!({"safe":"base-safe","safe_tx_hash":hash,"proposal_status":"submitted"})
    );
    assert!(e.line.contains("your approval keys"));
    for status in ["refused", "unknown"] {
        c.proposal_status = Some(status);
        assert_eq!(
            waiting_entry(&c).unwrap().technical["proposal_status"],
            status
        );
    }
    c.proposal_status = Some("not_submitted");
    assert!(waiting_entry(&c).is_none());
    // A run checkout that is finishing is never "waiting".
    c.proposal_status = Some("submitted");
    c.executed = true;
    assert!(waiting_entry(&c).is_none());
    c.executed = false;
    // The notice carries the prepared review's id.
    assert_eq!(needs_item(&c, 5).technical["review_id"], json!(review_id));
}

/// The MCP tool and the console action give the same answer.
#[tokio::test]
async fn get_pending_changes_is_a_tool_and_a_console_action() {
    use super::super::console::{ConsoleAction, ConsoleOutcome, console_dispatch};
    use rmcp::handler::server::wrapper::Parameters;
    let t = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let svc = crate::tools::tests::offline_service(t.path()).await;
    let res = svc
        .get_pending_changes(Parameters(crate::tools::EmptyArgs {}))
        .await
        .unwrap();
    let text = res.content[0].as_text().unwrap().text.clone();
    let tool: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        tool,
        json!({"mandate": [], "checkouts": [], "total": 0, "unreadable_safes": []})
    );
    assert_eq!(
        ConsoleAction::from_name("get_pending_changes"),
        Some(ConsoleAction::PendingChanges)
    );
    match console_dispatch(&svc, ConsoleAction::PendingChanges, json!({})).await {
        ConsoleOutcome::Ok(v) => assert_eq!(v, tool),
        other => panic!("{other:?}"),
    }
}
