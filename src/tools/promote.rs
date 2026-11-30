//! Self-promotion out of diagnostic mode.
//!
//! With no config the server boots diagnostic-only. The wrapper starts as the diagnostic surface
//! and promotes itself to the full [`Service`] once a valid config appears, checked on every
//! incoming request and by a background watcher, with `tools/list_changed` notified on the
//! transition.
//!
//! Promotion performs the normal startup (instance lock, poller, owner endpoint) and holds the
//! acquired role for the life of the process. A config that does not load, or a service that
//! fails to start, leaves the wrapper in diagnostic mode reporting the original problem; the
//! next appearance is tried again.

use std::sync::{Arc, RwLock};

use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResult, ListToolsResult, PaginatedRequestParams, ServerInfo,
        Tool,
    },
    service::RequestContext,
};

use super::Service;
use super::diagnostic::DiagnosticService;

enum State {
    Diagnostic(DiagnosticService),
    Promoted {
        service: Service,
        /// The single-instance role, held for the life of the process —
        /// promotion must not seat a second acting Orbit.
        _role: crate::single_instance::Role,
    },
}

/// What a promotion attempt concluded.
#[derive(PartialEq)]
pub enum Promotion {
    /// Promoted on THIS attempt — the caller should notify list_changed.
    Now,
    /// Already promoted earlier.
    Already,
    /// Still diagnostic (no config, or it did not load/start).
    No,
}

#[derive(Clone)]
pub struct PromotableService {
    state: Arc<RwLock<State>>,
    /// Serializes promotion attempts so two concurrent requests cannot both
    /// acquire the instance lock and spawn pollers.
    promoting: Arc<tokio::sync::Mutex<()>>,
    dev_mode: bool,
    notification_delivered: Arc<RwLock<Option<bool>>>,
}

enum Snapshot {
    D(DiagnosticService),
    P(Service),
}

impl PromotableService {
    pub fn new(problem: String, dev_mode: bool) -> Self {
        Self {
            state: Arc::new(RwLock::new(State::Diagnostic(DiagnosticService::new(
                problem,
            )))),
            promoting: Arc::new(tokio::sync::Mutex::new(())),
            dev_mode,
            notification_delivered: Arc::new(RwLock::new(None)),
        }
    }

    fn snapshot(&self) -> Snapshot {
        match &*self.state.read().unwrap() {
            State::Diagnostic(d) => Snapshot::D(d.clone()),
            State::Promoted { service, .. } => Snapshot::P(service.clone()),
        }
    }

    fn is_promoted(&self) -> bool {
        matches!(&*self.state.read().unwrap(), State::Promoted { .. })
    }

    /// The promoted service's fork manager, for the shutdown path main runs
    /// on transport close (Drop does not kill warm anvil children).
    #[cfg(feature = "write")]
    pub fn promoted_fork_manager(&self) -> Option<Arc<crate::writes::ForkManager>> {
        match &*self.state.read().unwrap() {
            State::Promoted { service, .. } => Some(service.fork_manager()),
            State::Diagnostic(_) => None,
        }
    }

    /// Try to leave diagnostic mode. Cheap when already promoted; a failed
    /// attempt changes nothing and will be retried on the next call.
    pub async fn try_promote(&self) -> Promotion {
        if self.is_promoted() {
            return Promotion::Already;
        }
        let _guard = self.promoting.lock().await;
        if self.is_promoted() {
            return Promotion::Already;
        }
        let Ok(mut settings) = crate::settings::Settings::load() else {
            return Promotion::No;
        };
        if self.dev_mode {
            settings.mcp.dev_mode = true;
            settings.forced_dev_mode = true;
        }
        // The same startup the normal path performs (main.rs): role first,
        // then the service, pollers and owner endpoint only when acting.
        let state_dir = crate::settings::state_dir();
        let role = crate::single_instance::acquire_as(
            &state_dir,
            Some(crate::single_instance::HolderKind::McpHost),
        );
        if let Some(note) = role.boot_note() {
            tracing::warn!("{note}");
        }
        let acting = role.is_acting();
        let role_for_service = role.clone();
        let service = match Service::new(settings).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "a config appeared but the service could not start — staying in \
                     diagnostic mode; will retry"
                );
                return Promotion::No;
            }
        };
        // This wrapper is long-lived, so the role it took is one it stays alive to honour; recording
        // it lets it promote itself later if the holder exits.
        service.record_role(role_for_service);
        // This Service's only config watcher (the in-Service promotion starts none).
        service.spawn_config_watch();
        if acting {
            service.spawn_poller();
        }
        #[cfg(feature = "write")]
        if acting {
            match service.spawn_owner_endpoint().await {
                Ok(Some(port)) => {
                    tracing::info!(port, "owner endpoint listening (127.0.0.1 only)")
                }
                Ok(None) => tracing::info!("owner endpoint disabled by config"),
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        "OWNER ENDPOINT DOWN — no confirmation can be approved until this is \
                         fixed; above-threshold actions will queue and never resolve"
                    );
                    service.record_owner_endpoint_failure(e.to_string());
                }
            }
        }
        *self.state.write().unwrap() = State::Promoted {
            service,
            _role: role,
        };
        tracing::info!(
            "configuration loaded; full server tool catalog is available for tools/list"
        );
        Promotion::Now
    }

    async fn promote_and_notify(&self, ctx: &RequestContext<RoleServer>) {
        if self.try_promote().await == Promotion::Now {
            self.record_notification_result(ctx.peer.notify_tool_list_changed().await.is_ok());
        }
    }

    pub fn record_notification_result(&self, delivered: bool) {
        *self.notification_delivered.write().unwrap() = Some(delivered);
        if !delivered {
            tracing::warn!(
                "tool-list notification failed; the host must refresh tools/list or reconnect"
            );
        }
    }

    fn configured_status(&self, tool_count: usize) -> serde_json::Value {
        serde_json::json!({
            "state": "configured",
            "version": crate::BUILD_IDENTITY,
            "server_tool_count": tool_count,
            "tool_list_notification_delivered": *self.notification_delivered.read().unwrap(),
            "host_tool_catalog": "unverified",
            "next": "Refresh the host's MCP tool catalog with tools/list, then call health_check. If the host still exposes only orbit_status, reconnect this MCP connection. Do not start a second server or remove a live kit.lock.",
            "note": "The server loaded its configuration. Notification delivery does not prove that the host refreshed its cached tools.",
        })
    }
}

impl ServerHandler for PromotableService {
    fn get_info(&self) -> ServerInfo {
        match self.snapshot() {
            Snapshot::D(d) => d.get_info(),
            Snapshot::P(s) => s.get_info(),
        }
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        match self.snapshot() {
            Snapshot::D(d) => d.get_tool(name),
            Snapshot::P(s) => s.get_tool(name),
        }
    }

    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, McpError> {
        Ok(crate::guides::list_resources())
    }

    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResult, McpError> {
        crate::guides::read_resource(&request.uri)
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        self.promote_and_notify(&context).await;
        match self.snapshot() {
            Snapshot::D(d) => ServerHandler::list_tools(&d, request, context).await,
            Snapshot::P(s) => ServerHandler::list_tools(&s, request, context).await,
        }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        self.promote_and_notify(&context).await;
        // Both inner servers scrub their own answers; the status answered
        // here goes through the same exit.
        super::scrub_tool_outcome(match self.snapshot() {
            Snapshot::D(d) => ServerHandler::call_tool(&d, request, context).await,
            // The diagnostic remedy says "call `orbit_status` again", so the promoted wrapper still
            // answers that name. It is not in the promoted tools/list.
            Snapshot::P(s) if request.name == "orbit_status" => {
                Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                    super::json_pretty(&self.configured_status(s.tool_router.list_all().len())),
                )]))
            }
            Snapshot::P(s) => ServerHandler::call_tool(&s, request, context).await,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotion_status_never_claims_host_catalog_refresh() {
        let service = PromotableService::new("no config".into(), false);
        assert!(service.configured_status(100)["tool_list_notification_delivered"].is_null());
        for delivered in [false, true] {
            service.record_notification_result(delivered);
            let status = service.configured_status(100);
            assert_eq!(status["tool_list_notification_delivered"], delivered);
            assert_eq!(status["host_tool_catalog"], "unverified");
            assert_eq!(status["server_tool_count"], 100);
            assert!(status["next"].as_str().unwrap().contains("tools/list"));
        }
    }
}
