//! Needs you: an action that was not carried out because an earlier transfer from the same wallet
//! used its number (`reliability::instead_of`). A close among them may leave a position open.
//!
//! The item goes once the action is asked for again, the same action went through later, or its row
//! is cleared in Activity. Rows also settle by themselves, so none stays for good.
use serde_json::{Value, json};

use super::needs_you::NeedItem;
use crate::indexer::store::OperationRow;
use crate::pipeline::PipelineCtx;
use crate::reliability::{instead_of, status as st};

/// Orbit hasn't read the position here, so the title doesn't say whether it is still open: a
/// stop-loss may have closed it meanwhile.
pub const CLOSE_TITLE: &str = "A close was not carried out";
pub const TITLE: &str = "An action was not carried out";

/// What the action was, to know it again under another key.
fn action(row: &OperationRow) -> Option<(Value, Value)> {
    let detail: Value = serde_json::from_str(&row.detail_json).ok()?;
    let a = crate::activity::describe(None, Some(&detail), None);
    (!a["label"].is_null()).then(|| (a["kind"].clone(), a["label"].clone()))
}

fn items(rows: &[OperationRow], network_of: impl Fn(&str) -> Option<String>) -> Vec<NeedItem> {
    rows.iter()
        .filter_map(|row| {
            let told = instead_of::told(&row.detail_json, &row.status)
                .filter(|t| t.not_carried_out && row.status != st::SETTLED)?;
            let what = action(row);
            let done_since = what.is_some()
                && rows.iter().any(|later| {
                    later.machine == row.machine
                        && later.id != row.id
                        && later.created_unix >= row.created_unix
                        && matches!(later.status.as_str(), st::EXECUTED | st::EXECUTED_ATTESTED)
                        && action(later) == what
                });
            (!done_since).then(|| NeedItem {
                id: format!("not-carried-out:{}", row.id),
                kind: "notice",
                title: if told.closes { CLOSE_TITLE } else { TITLE }.to_string(),
                detail: Some(told.line),
                network: network_of(&row.machine),
                since: row.updated_unix,
                review: None,
                proposal_id: None,
                reset_safe: None,
                batch: None,
                open: Some("activity"),
                open_safe: None,
                technical: json!({"operation": row.id, "code": row.reason_code}),
                sign_return: None,
                title_at: None,
            })
        })
        .collect()
}

pub fn from_store(ctx: &PipelineCtx) -> Vec<NeedItem> {
    let since = chrono::Utc::now().timestamp() - 14 * 86_400;
    let Ok(store) = ctx.indexer.lock() else {
        return Vec::new();
    };
    let rows = store.operations_page(crate::indexer::store::OperationQuery {
        since,
        limit: 500,
        ..Default::default()
    });
    items(&rows.unwrap_or_default(), |machine| {
        let cfg = ctx.settings.machines.get(machine)?;
        Some(crate::kit_chain::canonicalize(&cfg.chain))
    })
}

#[cfg(test)]
#[path = "needs_not_carried_out_tests.rs"]
mod tests;
