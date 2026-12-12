//! The owner page's "Set aside and start fresh", for a saved agent wallet
//! Orbit cannot unlock. The decision and the move live in
//! `crate::onboard::unused_wallets`; this file reads the configuration and
//! the chain.
//!
//! The READ is a tool (`check_unused_wallets`). The MOVE is not: it is an
//! owner-page action only (`POST /api/onboarding/set-aside-wallets`, owner
//! token and same origin), served by
//! [`Service::set_aside_unused_wallets_for_owner`], and audited.

use super::{Service, json_pretty};
use crate::onboard::unused_wallets::{self as uw, Bindings, Usage, Verdict};
use alloy::{
    primitives::{Address, U256},
    providers::Provider as _,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;

/// No arguments: the wallets are the ones saved on this computer.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnusedWalletsArgs {}

const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A refused owner set-aside: its typed code, the owner's words, and, when
/// files could not be put back, where they are.
#[derive(Debug)]
pub struct SetAsideRefused {
    pub code: &'static str,
    pub message: String,
    pub folder: Option<String>,
}

impl Service {
    /// Every network Orbit has configured: each `[rpc_urls]` and
    /// `[dev_rpc_urls]` entry and each Safe's network.
    fn configured_networks(&self) -> Vec<String> {
        let settings = self.settings();
        let mut all: std::collections::BTreeSet<String> =
            settings.rpc_urls.keys().cloned().collect();
        all.extend(settings.dev_rpc_urls.keys().cloned());
        all.extend(settings.machines.values().map(|m| m.chain.clone()));
        all.into_iter().collect()
    }

    /// A wallet any configured Safe names is in
    /// use, and so is every wallet once any configured Safe finished its
    /// first setup. A setup record that can't be read counts as finished.
    fn wallet_bindings(&self) -> Bindings {
        let settings = self.settings();
        let mut b = Bindings::default();
        for (name, cfg) in &settings.machines {
            b.named.extend(cfg.operator_address);
            b.named.extend(cfg.guardian_address);
            if self.first_setup_complete(name, cfg)
                || matches!(
                    self.setup_record(name),
                    crate::onboard::root_update::SetupRecord::Unreadable
                )
            {
                b.setup_finished = true;
            }
        }
        b
    }

    /// The saved wallet's signer state, as `get_onboarding_status` reports it.
    pub(crate) fn operator_signer_state(&self) -> &'static str {
        let settings = self.settings();
        crate::onboard::operator_signer::state(
            &settings.state_dir(),
            &settings.signer,
            self.signer_state().wallet.is_some(),
        )
    }

    /// Native balance, transactions sent (pending included), and the USDC
    /// and WETH Orbit names for the network. Any failure is a failure,
    /// never a zero.
    async fn wallet_usage(&self, network: String, address: Address) -> Result<Usage, String> {
        use crate::chain::module::IERC20;
        let providers = self.providers();
        let provider = providers
            .get(&network)
            .map_err(|e| format!("no connection for {network}: {e}"))?;
        let tokens: Vec<Address> = crate::chain::chain_id_for(&network)
            .map(|id| {
                [
                    crate::chain::assets::usdc_for(id),
                    crate::weth::weth_for(id),
                ]
                .into_iter()
                .flatten()
                .collect()
            })
            .unwrap_or_default();
        let read = async {
            let balance = provider
                .get_balance(address)
                .await
                .map_err(|e| e.to_string())?;
            let nonce = provider
                .get_transaction_count(address)
                .pending()
                .await
                .map_err(|e| e.to_string())?;
            let mut held = U256::ZERO;
            for token in tokens {
                let b = IERC20::new(token, &provider)
                    .balanceOf(address)
                    .call()
                    .await
                    .map_err(|e| e.to_string())?;
                held = held.saturating_add(b);
            }
            Ok::<_, String>(Usage {
                balance,
                nonce,
                tokens: held,
            })
        };
        tokio::time::timeout(READ_TIMEOUT, read)
            .await
            .map_err(|_| format!("{network} did not answer in time"))?
    }

    /// The owner page's set-aside. NOT an MCP tool: only the owner route
    /// calls it. Re-checks everything under a lock, moves exactly the
    /// checked wallets' files, and records the outcome in the audit log.
    /// Without signed facts (tests, and a page with no owner wallet yet).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn set_aside_unused_wallets_for_owner(
        &self,
    ) -> Result<serde_json::Value, SetAsideRefused> {
        self.set_aside_unused_wallets_as_signed(None).await
    }

    /// Review LOW 3: with the owner's signed facts, only while the wallets saved here are still
    /// the ones they list (checked under the set-aside lock). `None`: no signature was needed.
    pub(crate) async fn set_aside_unused_wallets_as_signed(
        &self,
        signed: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, SetAsideRefused> {
        let state_dir = self.settings().state_dir();
        let networks = self.configured_networks();
        let still_signed = || {
            signed.is_none_or(|facts| {
                facts["wallets"]
                    == serde_json::json!(super::owner_chat_steps::set_aside_wallet_list(&state_dir))
            })
        };
        let result = uw::set_aside_as_signed(
            &state_dir,
            &networks,
            || self.wallet_bindings(),
            || self.operator_signer_state() == "locked",
            still_signed,
            |n, a| self.wallet_usage(n, a),
            chrono::Utc::now(),
            &uw::RealFiles,
        )
        .await;
        let audit = |outcome, detail: serde_json::Value| {
            self.pipeline().audit.record(
                "set_aside_unused_wallets",
                "",
                "local",
                outcome,
                &detail.to_string(),
                None,
                None,
                None,
                None,
            );
        };
        match result {
            Ok((check, done)) => {
                let wallets = wallets_json(&check);
                audit(
                    crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
                    serde_json::json!({
                        "wallets_set_aside": true, "by": "owner",
                        "folder": done.folder.display().to_string(),
                        "files": done.files, "wallets": wallets, "networks": check.networks,
                    }),
                );
                Ok(serde_json::json!({
                    "set_aside": true,
                    // Exact location, for the agent and support; the owner
                    // reads `message`, which says it in plain words.
                    "folder": done.folder.display().to_string(),
                    "files": done.files,
                    "wallets": wallets,
                    "networks": check.networks,
                    "deleted": false, "signed": false, "sent": false,
                    "message": uw::DONE,
                }))
            }
            Err(refusal) => {
                let folder = match &refusal {
                    uw::Refusal::Stranded {
                        folder,
                        moved,
                        failed,
                    } => {
                        let f = folder.display().to_string();
                        let failed: Vec<String> =
                            failed.iter().map(|e| crate::redact::scrub(e)).collect();
                        tracing::error!(folder = %f, ?moved, ?failed, "set-aside could not put wallet files back");
                        audit(
                            crate::safety::audit_log::AuditOutcome::Errored,
                            serde_json::json!({
                                "wallets_set_aside": "incomplete", "by": "owner", "code": refusal.code(),
                                "folder": f, "moved": moved, "restore_failed": failed,
                            }),
                        );
                        Some(f)
                    }
                    uw::Refusal::Move(detail) => {
                        let detail = crate::redact::scrub(detail);
                        tracing::warn!(error = %detail, "set-aside did not move the wallet files");
                        audit(
                            crate::safety::audit_log::AuditOutcome::Errored,
                            serde_json::json!({"wallets_set_aside": false, "by": "owner", "code": refusal.code(), "error": detail}),
                        );
                        None
                    }
                    // Every refused attempt is on record too (not
                    // locked, busy, used, unconfirmed).
                    _ => {
                        audit(
                            crate::safety::audit_log::AuditOutcome::Refused,
                            serde_json::json!({"wallets_set_aside": false, "by": "owner", "code": refusal.code()}),
                        );
                        None
                    }
                };
                Err(SetAsideRefused {
                    code: refusal.code(),
                    message: refusal.message(),
                    folder,
                })
            }
        }
    }
}

fn wallets_json(check: &uw::Check) -> serde_json::Value {
    serde_json::json!(
        check
            .wallets
            .iter()
            .map(|w| serde_json::json!({"role": w.role, "address": w.address.to_checksum(None)}))
            .collect::<Vec<_>>()
    )
}

#[tool_router(router = unused_wallet_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ chain. Whether the agent wallets saved on this computer can be set aside so setup starts fresh. Applies only when operator_signer.state is locked (a saved agent wallet Orbit cannot unlock). offer is true only when every saved wallet (the agent wallet, and the guardian when saved) has zero balance, zero transactions and no USDC or WETH on every configured network, no configured Safe names it, and no configured Safe has finished setup. A failed read is never a zero, so offer is false and message says Orbit could not confirm. Relay message as is. Setting the wallets aside is the owner's choice on the owner page's setup screen; there is no tool for it. Nothing is moved, signed or sent."
    )]
    pub(crate) async fn check_unused_wallets(
        &self,
        Parameters(_): Parameters<UnusedWalletsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.operator_signer_state();
        let networks = self.configured_networks();
        let not_locked = |networks: Vec<String>| {
            serde_json::json!({
                "offer": false, "verdict": null, "operator_signer": state,
                "wallets": [], "networks": networks,
                "message": uw::Refusal::NotLocked.message(),
            })
        };
        let body = if state != "locked" {
            not_locked(networks)
        } else {
            let state_dir = self.settings().state_dir();
            let bindings = self.wallet_bindings();
            match uw::check(&state_dir, &networks, &bindings, |n, a| {
                self.wallet_usage(n, a)
            })
            .await
            {
                Some(check) => serde_json::json!({
                    "offer": check.verdict == Verdict::NeverUsed,
                    "verdict": check.verdict,
                    "operator_signer": state,
                    "wallets": wallets_json(&check),
                    "networks": check.networks,
                    "message": uw::message(check.verdict),
                }),
                None => not_locked(networks),
            }
        };
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }
}

#[cfg(test)]
#[path = "unused_wallet_tools_tests.rs"]
mod tests;
