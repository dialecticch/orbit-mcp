//! A paired browser's life after pairing (plan part 6): listed and ended by the
//! agent or on the owner page, swept when it expires, and its inbox at the relay
//! closed whenever it ends. Its owner is read again on chain at every snapshot
//! and every pause (an owner who controls no Safe ends it: `portal_refresh`,
//! `portal_pauses_of`).

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::Service;
use super::relay_wake::unix_now;
use crate::portal::pairing::StoredPairing;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortalPairingsArgs {
    /// A pairing's `id` from this tool's list, to end it. Leave out to list only.
    #[serde(default)]
    pub end: Option<String>,
}

/// The pairings the agent may see: never the secret, the inbox or its tokens.
pub(crate) fn listing(
    rows: &[crate::owner::portal_pairings::Pairing],
    now: i64,
) -> serde_json::Value {
    let rows: Vec<_> = rows
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "owner": p.owner,
                "paired_at": p.created_unix,
                "until": p.expires_unix,
                "last_used": p.last_used_unix,
                "expired": p.expires_unix <= now,
            })
        })
        .collect();
    json!({ "pairings": rows })
}

/// Rows whose time is up (ended at the next sweep).
pub(crate) fn expired_ids(
    rows: &[crate::owner::portal_pairings::Pairing],
    now: i64,
) -> Vec<String> {
    rows.iter()
        .filter(|p| p.expires_unix <= now)
        .map(|p| p.id.clone())
        .collect()
}

/// Who ended a pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndedBy {
    /// The agent, on the owner's word (`portal_pairings`).
    Agent,
    /// The owner, on the owner page: they see it there, no Activity row.
    OwnerPage,
    /// Its time ran out.
    Expired,
}

impl EndedBy {
    /// The Activity row's code, `None` when the owner ended it themselves.
    pub(crate) fn activity_code(self) -> Option<&'static str> {
        match self {
            EndedBy::Agent => Some("agent"),
            EndedBy::OwnerPage => None,
            EndedBy::Expired => Some("expired"),
        }
    }
}

impl Service {
    /// Close an ended pairing's inbox at the relay and forget its seq (the row is
    /// already gone or going). Best effort: the relay drops it at its expiry anyway.
    pub(crate) async fn portal_close_inbox(&self, row: &serde_json::Value) {
        let state = self.settings().state_dir();
        let Ok(p) = serde_json::from_value::<StoredPairing>(row.clone()) else {
            return;
        };
        if let Some(setup) = self.relay_setup() {
            let _ = setup.client().close_portal(&p.inbox).await;
        }
        let _ = crate::portal::snapshot::forget_seq(&state, &p.id);
    }

    /// End one pairing by id: its pending pauses first (Security F3), then the row, then its
    /// inbox. Ended by the agent or by expiry, Activity says so: the owner's remote pause is gone.
    /// `Ok(false)`: no such pairing.
    pub(crate) async fn portal_end_by_id(&self, id: &str, by: EndedBy) -> std::io::Result<bool> {
        let state = self.settings().state_dir();
        self.portal_take_before_end(id).await;
        let row = crate::owner::portal_pairings::raw(&state, id)?;
        let ended = crate::owner::portal_pairings::end(&state, id)?;
        if ended && let Some(row) = row {
            if let Some(code) = by.activity_code() {
                self.portal_end_activity(id, &row, code);
            }
            self.portal_close_inbox(&row).await;
        }
        Ok(ended)
    }

    /// The Activity row of a pairing the agent or its expiry ended.
    fn portal_end_activity(&self, id: &str, row: &serde_json::Value, code: &str) {
        let now = chrono::Utc::now().timestamp();
        let op = crate::indexer::store::OperationRow {
            id: format!("portal-end-{id}"),
            machine: "all".into(),
            kind: crate::owner::activity_feed::PORTAL_END_KIND.into(),
            status: crate::reliability::status::EXECUTED.into(),
            reason_code: Some(code.into()),
            reason: row["owner"].as_str().map(str::to_owned),
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: now,
            updated_unix: now,
        };
        if let Ok(g) = self.pipeline().indexer.lock() {
            let _ = g.record_operation(&op);
        }
    }

    /// End every expired pairing (a wake does this before refreshing).
    pub(crate) async fn portal_sweep(&self) {
        let state = self.settings().state_dir();
        let Ok(rows) = crate::owner::portal_pairings::list(&state) else {
            return;
        };
        for id in expired_ids(&rows, unix_now() as i64) {
            let _ = self.portal_end_by_id(&id, EndedBy::Expired).await;
            tracing::info!("portal: an expired pairing was ended");
        }
    }
}

#[tool_router(router = portal_lifecycle_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "Browsers paired to see Orbit (from portal_link): each with its owner's address, when it was paired, until when it works, and when it was last used. `last_link` says what became of the last link: `open`, `paired`, `ended` with a `reason`, or `other_process` with a `note`. Pass `end` with a pairing's id to end it now; that browser then sees nothing new and can't pause. Only when the person asks about or wants to end a paired browser, or a link doesn't connect."
    )]
    pub(crate) async fn portal_pairings(
        &self,
        Parameters(args): Parameters<PortalPairingsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.settings().state_dir();
        let unreadable = || {
            McpError::internal_error(
                "Orbit couldn't read its paired browsers just now. Try again in a moment.",
                Some(json!({"code": "pairings_unreadable"})),
            )
        };
        let mut out = json!({});
        if let Some(id) = args.end.as_deref().map(str::trim) {
            match self.portal_end_by_id(id, EndedBy::Agent).await {
                Ok(true) => out["ended"] = json!(id),
                Ok(false) => {
                    return Err(McpError::invalid_params(
                        "No paired browser has this id. Call portal_pairings without `end` for the list.",
                        Some(json!({"code": "pairing_not_found"})),
                    ));
                }
                Err(_) => return Err(unreadable()),
            }
        }
        let rows = crate::owner::portal_pairings::list(&state).map_err(|_| unreadable())?;
        let list = listing(&rows, unix_now() as i64);
        out["pairings"] = list["pairings"].clone();
        if let Some(link) = super::portal_link::last_link(&state) {
            out["last_link"] = link;
        }
        Ok(CallToolResult::success(vec![Content::text(
            out.to_string(),
        )]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::portal_pairings::Pairing;

    fn p(id: &str, until: i64) -> Pairing {
        serde_json::from_value(
            json!({"id": id, "owner": "0x0000000000000000000000000000000000000001",
            "created_unix": 1, "expires_unix": until, "last_used_unix": null, "secret": "s"}),
        )
        .unwrap()
    }

    #[test]
    fn the_agent_sees_only_the_listed_fields_and_expiry() {
        let v = listing(&[p("a", 100), p("b", 50)], 60);
        let a = &v["pairings"][0];
        let mut keys: Vec<_> = a.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["expired", "id", "last_used", "owner", "paired_at", "until"]
        );
        assert_eq!(
            (
                a["expired"].as_bool(),
                v["pairings"][1]["expired"].as_bool()
            ),
            (Some(false), Some(true))
        );
        assert!(!v.to_string().contains("secret"));
    }

    #[test]
    fn a_pairing_ends_when_its_time_is_up() {
        assert_eq!(
            expired_ids(&[p("a", 100), p("b", 50), p("c", 60)], 60),
            ["b", "c"]
        );
    }
}
