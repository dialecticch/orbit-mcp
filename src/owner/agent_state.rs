//! Whether the agent is running or paused, for the owner page, and the owner's Pause.
//!
//! Both the page and the `set_execution_paused` tool use the same runtime flag: a pause pauses
//! new positions only; exits and signed limits are untouched. The on-chain guardian pause is separate.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};

use super::{AppState, authed};
use crate::indexer::IndexerStore;

/// The route, `GET` to read and `POST {"paused": bool}` to change.
pub const ROUTE: &str = "/api/owner/agent";

/// What the page may say about the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Running,
    Paused,
    /// The flag could not be read. Never shown as running: "we could not
    /// check" is not "all is well".
    Unknown,
}

/// The agent's state from the runtime flag, falling back to the config's
/// `mcp.execution_paused` when the owner or agent never set it.
pub fn read_state(indexer: &std::sync::Mutex<IndexerStore>, config_default: bool) -> AgentState {
    match indexer
        .lock()
        .ok()
        .map(|i| i.execution_paused(config_default))
    {
        Some(Ok(true)) => AgentState::Paused,
        Some(Ok(false)) => AgentState::Running,
        _ => AgentState::Unknown,
    }
}

/// Set the same flag `set_execution_paused` sets.
pub fn set_paused(indexer: &std::sync::Mutex<IndexerStore>, paused: bool) -> Result<(), String> {
    indexer
        .lock()
        .map_err(|_| "the state store is busy".to_string())?
        .set_flag("execution_paused", if paused { "true" } else { "false" })
        .map_err(|e| crate::redact::scrub(&e.to_string()))
}

/// Actions in the last 24 hours against the signed daily limit, when one
/// governance covers every Safe (G1: the limit is fleet-wide, so the count
/// is too). `None` when there is no single signed limit to measure against.
pub fn actions_today(ctx: &crate::pipeline::PipelineCtx, now: i64) -> Option<serde_json::Value> {
    crate::pipeline::fleet_governance(ctx)?;
    // Only a Safe whose setup has started counts.
    let first = ctx.mandates.coverage().first()?.clone();
    let mode = crate::pipeline::operating_mode_for(ctx, &first);
    let (m, _) = crate::pipeline::governing_mandate(ctx, &first, &mode)?;
    let used = ctx
        .indexer
        .lock()
        .ok()?
        .executions_since_all(now - 86_400)
        .ok()?;
    Some(meter(used, m.cadence.max_actions_per_day))
}

/// "What it may do" on the Agent page, from the one signed governance that covers the fleet;
/// `None` without one. The daily loss limit is a value here, not a headline.
pub fn limits(ctx: &crate::pipeline::PipelineCtx) -> Option<serde_json::Value> {
    crate::pipeline::fleet_governance(ctx)?;
    // Only a Safe whose setup has started counts.
    let first = ctx.mandates.coverage().first()?.clone();
    let mode = crate::pipeline::operating_mode_for(ctx, &first);
    let (m, _) = crate::pipeline::governing_mandate(ctx, &first, &mode)?;
    Some(limits_of(&m))
}

/// The plain values, amounts as the mandate states them (accounting units).
pub fn limits_of(m: &crate::policy::mandate::Mandate) -> serde_json::Value {
    let text = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    serde_json::json!({
        "per_action": text(&m.caps.per_tx),
        "per_day": text(&m.caps.daily_deployment),
        "ask_above": m.review.as_ref().and_then(|r| text(&r.above_per_tx)),
        // The loss limit: the share of the portfolio the loss check allows
        // over its window before it pauses new positions.
        "loss_limit_pct": m.circuit_breaker.as_ref().map(|c| format!("{}", c.max_window_loss_bps_of_nav as f64 / 100.0)),
        "actions_per_day": m.cadence.max_actions_per_day,
    })
}

/// `{used, limit}`, the shape the page's meter reads.
pub fn meter(used: u64, limit: u32) -> serde_json::Value {
    serde_json::json!({ "used": used, "limit": limit })
}

/// The only body the POST accepts.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseBody {
    pub paused: bool,
}

fn answer(state: AgentState) -> axum::response::Response {
    Json(serde_json::json!({ "state": state })).into_response()
}

pub(super) async fn agent_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let ctx = state.ctx();
    let now = chrono::Utc::now().timestamp();
    Json(serde_json::json!({
        "state": read_state(&ctx.indexer, ctx.settings.mcp.execution_paused),
        "actions_today": actions_today(&ctx, now),
        "limits": limits(&ctx),
        "readiness": readiness_now(&ctx, now),
    }))
    .into_response()
}

/// Whether the wallets are ready, from their last saved readiness (no network read here; Home and
/// Needs you refresh it).
pub fn readiness_now(ctx: &crate::pipeline::PipelineCtx, now: i64) -> serde_json::Value {
    let machines: Vec<String> = ctx.settings.machines.keys().cloned().collect();
    super::readiness::overall(
        &super::readiness::load_saved(&ctx.settings.state_dir()),
        &machines,
        now,
    )
}

pub(super) async fn agent_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<PauseBody>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    // Owner token AND same origin, like every owner write.
    if !super::owner_origin_matches(&headers) {
        return super::wrong_origin();
    }
    let Ok(Json(PauseBody { paused })) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "Nothing changed. The request was not understood."})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    // The owner's resume: a paired browser's pause made before it is not applied (§4.4).
    if !paused && let Ok(g) = ctx.indexer.lock() {
        let _ = g.set_flag(
            crate::portal::pause::RESUMED_AT_FLAG,
            &chrono::Utc::now().timestamp().to_string(),
        );
    }
    if let Err(e) = set_paused(&ctx.indexer, paused) {
        tracing::warn!(error = %e, "owner pause could not be saved");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "Nothing changed. Orbit couldn't save that just now; try again.",
                "state": read_state(&ctx.indexer, ctx.settings.mcp.execution_paused),
            })),
        )
            .into_response();
    }
    ctx.audit.record(
        "owner_endpoint",
        "all",
        "n/a",
        crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
        &serde_json::json!({ "execution_paused": paused, "by": "owner" }).to_string(),
        None,
        None,
        None,
        None,
    );
    tracing::warn!(paused, "execution pause set by the owner page");
    answer(read_state(&ctx.indexer, ctx.settings.mcp.execution_paused))
}

#[cfg(test)]
#[path = "agent_state_tests.rs"]
mod tests;
