//! Owner-added transfer targets: list, add, remove.
//!
//! Beside the tool Service because the store lives in this Service's state dir
//! and compose reads the same store. Types stay in `crate::owner_targets`.

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

use super::{AddOwnerTargetArgs, OwnerTargetArgs, Service, json_pretty};

#[tool_router(router = owner_tool_router, vis = "pub(crate)")]
impl Service {
    /// The owner-targets store for THIS Orbit (its own state dir).
    pub(crate) fn owner_targets(&self) -> crate::owner_targets::OwnerTargets {
        crate::owner_targets::OwnerTargets::at(&self.settings().state_dir())
    }

    #[tool(
        description = "READ. The owner-added transfer targets recorded for a safe — recipients the OWNER named, that Orbit composes as its own egress leaves (source `owner:<label>`) when [owner_targets] enabled = true. Each entry: label, recipient (full address), kind, token, when, via. Recording a target changes nothing on chain: the leaf enters the root only at the next compose the owner SIGNS. Also reports the flag state and the closed set of egress verbs Orbit will compose."
    )]
    pub(crate) async fn list_owner_targets(
        &self,
        Parameters(args): Parameters<OwnerTargetArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        // A name that is not configured is refused, not answered with "no
        // targets": a typo must never read as an empty store.
        self.machine_cfg(&machine)?;
        let store = self.owner_targets();
        let targets = store
            .list(&machine)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let enabled = self.settings().owner_targets.enabled;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe": machine,
                "safe_source": machine_source,
                "enabled": enabled,
                "flag_note": if enabled {
                    "owner targets are ENABLED: compose_root reads this store and refuses to drop any of these"
                } else {
                    "owner targets are DISABLED ([owner_targets] enabled = false): the store can be read, add_owner_target refuses, and compose_root does not read it — nothing here reaches a root until the flag is on"
                },
                "count": targets.len(),
                "targets": targets,
                "egress_verbs": crate::owner_targets::KIT_EGRESS_VERBS,
                // The consent section's title, verbatim — the console renders
                // THIS string above the targets, not a copy of its own.
                "section": crate::owner_targets::OWNER_TARGETS_SECTION,
                "note": "inert until signed: a target becomes a leaf only when compose_root (flag on) emits it and the OWNER signs the resulting root batch; the batch review shows every owner target under 'MONEY LEAVING THE SAFE — targets you added' with the address in full",
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE. Record an owner-added transfer target for a safe: label + recipient (FULL 0x + 40-hex, CHECKSUM case exactly as the wallet shows it — no ENS, no truncation) + kind ('erc20' with `token`; 'native' is refused in this build, naming why) + who typed it. Refuses a recipient equal to the Safe or the module, a duplicate label, and everything while [owner_targets] enabled = false. Writes an audit line with the address IN FULL. Nothing is live: the leaf enters the root only at the next compose_root the OWNER signs, and its transfers are governed as INCREASES (per_tx, per_target, daily, review) — an owner target with no `caps.per_target` entry in the mandate is refused at execution, fail-closed."
    )]
    pub(crate) async fn add_owner_target(
        &self,
        Parameters(args): Parameters<AddOwnerTargetArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let settings = self.settings();
        if !settings.owner_targets.enabled {
            return Err(McpError::invalid_params(
                "owner-added targets are DISABLED in this build ([owner_targets] enabled = false): \
                 nothing was recorded. The flag is flipped by a config-default change once the \
                 whole unit (compose, policy, consent surface, console) is live — not per install",
                None,
            ));
        }
        let recipient = crate::owner_targets::parse_checksummed("recipient", &args.recipient)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let kind = match args.kind.as_str() {
            "erc20" => crate::owner_targets::TargetKind::Erc20,
            "native" => crate::owner_targets::TargetKind::Native,
            other => {
                return Err(McpError::invalid_params(
                    format!("kind must be `erc20` or `native`, got `{other}`"),
                    None,
                ));
            }
        };
        let token =
            match &args.token {
                Some(t) => Some(crate::owner_targets::parse_checksummed("token", t).map_err(
                    |e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None),
                )?),
                None => None,
            };
        let target = crate::owner_targets::OwnerTarget {
            safe: machine.clone(),
            label: args.label.trim().to_string(),
            recipient,
            kind,
            token,
            added_unix: chrono::Utc::now().timestamp(),
            added_via: args.added_via.unwrap_or_else(|| "agent".into()),
        };
        // Never one of Orbit's own wallets; unreadable refuses.
        crate::held_addresses::HeldAddresses::collect(&self.settings(), self.signer_operator())
            .and_then(|held| held.refuse(target.recipient))
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        self.owner_targets()
            .add(target.clone(), cfg.safe, cfg.module)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        #[cfg(feature = "write")]
        self.pipeline().audit.record(
            "add_owner_target",
            &machine,
            "local",
            crate::safety::audit_log::AuditOutcome::OwnerTargetAdded,
            &serde_json::json!({
                "label": target.label,
                "recipient": target.recipient.to_checksum(None),
                "kind": target.kind,
                "token": target.token.map(|t| t.to_checksum(None)),
                "added_via": target.added_via,
            })
            .to_string(),
            None,
            None,
            None,
            None,
        );
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe": machine,
                "safe_source": machine_source,
                "recorded": target,
                "live": false,
                "next": "the target is recorded, not live. compose_root (with the flag on) will emit it as an egress leaf under `owner:<label>`; the batch review names it under 'MONEY LEAVING THE SAFE — targets you added' with the address in full, and the OWNER's signature on that root is the consent. Before it can move funds, the mandate needs a `caps.per_target` entry for this recipient (propose_global_mandate) — without one, execution is refused",
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE. Remove an owner-added transfer target (by label) from a safe's store. The leaf leaves the root only at the next compose the OWNER signs; until then the current root is unchanged. Writes an audit line."
    )]
    pub(crate) async fn remove_owner_target(
        &self,
        Parameters(args): Parameters<OwnerTargetArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        self.machine_cfg(&machine)?;
        let Some(label) = args
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        else {
            return Err(McpError::invalid_params(
                "remove_owner_target needs `label`",
                None,
            ));
        };
        let removed = self
            .owner_targets()
            .remove(&machine, label)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        #[cfg(feature = "write")]
        if let Some(t) = &removed {
            self.pipeline().audit.record(
                "remove_owner_target",
                &machine,
                "local",
                crate::safety::audit_log::AuditOutcome::OwnerTargetRemoved,
                &serde_json::json!({
                    "label": t.label,
                    "recipient": t.recipient.to_checksum(None),
                })
                .to_string(),
                None,
                None,
                None,
                None,
            );
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe": machine,
                "safe_source": machine_source,
                "removed": removed,
                "note": match removed.is_some() {
                    true => "removed from the store; the leaf leaves the root at the next compose the OWNER signs — the current root is unchanged",
                    false => "no target with that label was recorded for this safe — nothing to remove",
                },
            }),
        ))]))
    }
}
