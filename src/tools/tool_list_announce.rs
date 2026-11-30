//! Declares `tools.listChanged` and sends `notifications/tools/list_changed`
//! once after the host's `initialized`, so the host re-lists tools. A repeated
//! `initialized` sends nothing.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Default)]
pub(crate) struct ToolListAnnouncement(AtomicBool);

impl ToolListAnnouncement {
    /// True exactly once.
    fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }

    pub(crate) async fn announce(&self, peer: &rmcp::service::Peer<rmcp::RoleServer>) {
        if !self.claim() {
            return;
        }
        if let Err(e) = peer.notify_tool_list_changed().await {
            tracing::warn!(
                error = %e,
                "tool-list notification failed; the host must refresh tools/list or reconnect"
            );
        }
    }
}

#[cfg(test)]
#[path = "tool_list_announce_tests.rs"]
mod tests;
