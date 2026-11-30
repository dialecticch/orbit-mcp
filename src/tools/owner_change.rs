//! `propose_owner_change`: any owner function of a Safe's module, only through review.
//!
//! One owner call, named by the owner, is encoded by
//! `makinax::ext::encode_owner_call` (which refuses anything that is not an
//! owner function), built into a Transaction Builder batch, and executed AS
//! the Safe on a fresh fork. Only a batch whose simulation succeeds is
//! registered, in the same reviewed-batch store as setup and root updates,
//! and `get_reviewed_batch_status` reports it by the same identity. A revert
//! or an unavailable simulation registers nothing. Nothing is ever signed or
//! sent here: the result waits for the Safe owners.

use alloy::{
    primitives::{B256, U256},
    providers::Provider as _,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    schemars, tool, tool_router,
};
use serde::Deserialize;

use super::{Service, json_pretty};
use crate::chain::ProvidersExt as _;

alloy::sol! {
    #[sol(rpc)]
    interface OwnerChangeSafe { function nonce() external view returns (uint256); }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposeOwnerChangeArgs {
    /// The Safe's name in `[safes.<name>]`.
    pub safe: String,
    /// The owner function, by name (`addOperator`) or full signature
    /// (`addOperator(address)`). `list_owner_functions` lists them.
    pub function: String,
    /// The function's arguments, in order, as text (addresses in full,
    /// numbers in base units).
    #[serde(default)]
    pub args: Vec<String>,
    /// A short note for the owners, shown with the change.
    #[serde(default)]
    pub note: Option<String>,
}

fn refuse(message: impl Into<String>) -> McpError {
    McpError::invalid_params(crate::redact::url(&message.into()), None)
}

/// The module's owner function that sets the allowed-instructions root.
const ROOT_SETTER: &str = "setAllowedInstrRoot";

/// The refusal for [`ROOT_SETTER`] as an owner change.
const ROOT_NOT_PROPOSED_HERE: &str = "`setAllowedInstrRoot` cannot be proposed as an owner change: permissions are changed with compose_root, which shows the owner what the new root allows.";

fn bare_name(function: &str) -> &str {
    function.split('(').next().unwrap_or(function).trim()
}

/// The owner function `function` names, as the full signature
/// `encode_owner_call` accepts. A refusal names what was asked for.
fn owner_signature(function: &str) -> Result<&'static str, McpError> {
    let asked = function.trim();
    let owner = makinax::ext::owner_function_names();
    let found: Vec<&'static str> = if asked.contains('(') {
        owner.iter().copied().filter(|sig| *sig == asked).collect()
    } else {
        owner
            .iter()
            .copied()
            .filter(|sig| bare_name(sig) == asked)
            .collect()
    };
    if let [sig] = found.as_slice() {
        // The permissions root is set only through compose_root and its finalize step,
        // which bind the root to a rootfile the owner reviews. A bare root given here
        // would be a hash nobody can read.
        if bare_name(sig) == ROOT_SETTER {
            return Err(refuse(ROOT_NOT_PROPOSED_HERE));
        }
        return Ok(sig);
    }
    let on_module = makinax::ext::bindings::IMakinaXModule::IMakinaXModuleCalls::SIGNATURES
        .iter()
        .any(|sig| *sig == asked || bare_name(sig) == bare_name(asked));
    Err(refuse(if on_module {
        format!(
            "`{asked}` is not an owner function, so it cannot be proposed as an owner change. \
             Call list_owner_functions to see the ones that can."
        )
    } else {
        format!(
            "`{asked}` is not a function of this module. Call list_owner_functions to see the \
             owner functions."
        )
    }))
}

#[tool_router(router = owner_change_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "LOCAL FORK SIMULATION + LOCAL FILES. Propose one owner change to a Safe's module. Pass safe (the configured Safe name), function (any owner function, by name or full signature; list_owner_functions lists them) and its args in order, plus an optional note shown with the change. Builds the Safe Transaction Builder batch, executes it as the Safe on a fresh local fork, and registers it for review only when that simulation succeeds; a revert returns the decoded reason and registers nothing. Returns reviewed_batch (the identity get_reviewed_batch_status takes), the decoded change, the simulation and tx_builder_json for the user to import. Signs, proposes and sends nothing: the change waits for the user's approval in the Safe app. Asking again for the same change at the same Safe nonce returns the original review, with its original note."
    )]
    pub(crate) async fn propose_owner_change(
        &self,
        Parameters(args): Parameters<ProposeOwnerChangeArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::owner_tx::sim::{ApplyFailure, SafeForkSession};
        let cfg = self.machine_cfg(&args.safe)?;
        let sig = owner_signature(&args.function)?;
        let call = makinax::ext::encode_owner_call(cfg.module, sig, &args.args).map_err(|e| {
            let why = match e {
                makinax::ext::Error::ArgCount {
                    expected, supplied, ..
                } => format!("it needs {expected} and got {supplied}"),
                makinax::ext::Error::InvalidParams(why) => why,
                other => other
                    .to_string()
                    .trim_start_matches("config: ")
                    .trim_start_matches("declared requirement: ")
                    .to_string(),
            };
            refuse(format!(
                "The values given for `{}` do not fit: {}.",
                bare_name(sig),
                why.trim_end_matches('.')
            ))
        })?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| {
            refuse(format!(
                "The Safe `{}` is on a network Orbit does not know.",
                args.safe
            ))
        })?;
        let note = args
            .note
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let (batch, summary) = crate::owner_tx::build_batch(
            &format!("Owner change: {}", bare_name(sig)),
            note.unwrap_or("One owner change, reviewed and simulated before signing."),
            chain_id,
            cfg.safe,
            chrono::Utc::now().timestamp_millis().max(0) as u64,
            std::slice::from_ref(&call),
        )
        .map_err(|e| refuse(e.to_string()))?;

        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        let settings = self.settings();
        let unreachable = |e: &dyn std::fmt::Display| {
            refuse(format!(
                "Orbit could not reach the network for `{}`, so the change was not simulated and nothing was registered. Check the connection, then try again. ({e})",
                args.safe
            ))
        };
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(|e| unreachable(&e))?;
        if provider.get_chain_id().await.map_err(|e| unreachable(&e))? != chain_id {
            return Err(refuse(
                "The connection for this Safe answers for a different network; nothing was registered.",
            ));
        }
        let nonce: u64 = OwnerChangeSafe::new(cfg.safe, provider)
            .nonce()
            .call()
            .await
            .map_err(|e| unreachable(&e))?
            .try_into()
            .map_err(|_| refuse("The Safe's nonce is out of range; nothing was registered."))?;
        let from_block = provider
            .get_block_number()
            .await
            .map_err(|e| unreachable(&e))?;

        let not_simulated = |reason: &str| {
            refuse(format!(
                "The change could not be simulated, so nothing was registered: an owner change is registered only after it succeeds on a fork. Try again once simulation is available. ({reason})"
            ))
        };
        let session = SafeForkSession::acquire(&settings, &pipeline.forks, &cfg.chain, cfg.safe)
            .await
            .map_err(|reason| not_simulated(&reason))?;
        let run = async {
            let mut forked = settings.clone();
            forked.rpc_urls.insert(
                cfg.chain.clone(),
                crate::settings::Endpoints::One(session.url().into()),
            );
            let fork_providers = crate::chain::Providers::from_settings(&forked)
                .await
                .map_err(|e| e.to_string())?;
            let fork = fork_providers.get(&cfg.chain).map_err(|e| e.to_string())?;
            let fork_nonce = OwnerChangeSafe::new(cfg.safe, fork)
                .nonce()
                .call()
                .await
                .map_err(|e| e.to_string())?;
            if fork.get_chain_id().await.map_err(|e| e.to_string())? != chain_id
                || fork_nonce != U256::from(nonce)
            {
                return Err("the fork's network or Safe nonce differs from the live Safe".into());
            }
            let block = fork
                .get_block_by_number(alloy::eips::BlockNumberOrTag::Latest)
                .await
                .map_err(|e| e.to_string())?
                .ok_or("fork block unavailable")?;
            let applied = session.apply(&batch, 0).await;
            Ok::<_, String>((block.header.inner.number, block.header.hash, applied))
        }
        .await;
        session.teardown().await;
        let (block_number, block_hash, applied): (u64, B256, _) =
            run.map_err(|reason| not_simulated(&reason))?;
        match applied {
            Err(ApplyFailure::Reverted { decoded, .. }) => {
                return Err(refuse(format!(
                    "This change fails when run as the Safe, so it was not registered: {decoded}"
                )));
            }
            Err(ApplyFailure::Infra(reason)) => return Err(not_simulated(&reason)),
            Ok(_) => {}
        }

        let tx_builder_json = serde_json::to_value(&batch).map_err(|e| refuse(e.to_string()))?;
        let mut fields = serde_json::Map::new();
        fields.insert(
            "change".into(),
            serde_json::json!({
                "function": sig,
                "args": call.args,
                "summary": call.summary,
                "module": cfg.module,
                "calls": summary,
            }),
        );
        fields.insert("note".into(), serde_json::json!(note));
        fields.insert(
            "simulation".into(),
            serde_json::json!({
                "status": "verified",
                "simulation_kind": "calls_as_safe_on_fork",
                "block_number": block_number,
                "block_hash": block_hash,
                "calls_executed": batch.len(),
            }),
        );
        fields.insert(
            "status".into(),
            serde_json::json!("awaiting owner signatures"),
        );
        fields.insert(
            "next".into(),
            serde_json::json!(
                "Import tx_builder_json in the Safe app's Transaction Builder to approve it. Check progress with get_reviewed_batch_status and reviewed_batch. Proposing the same change again at this Safe nonce returns this review as it is, including its original note."
            ),
        );
        let (mut body, created) =
            self.register_owner_change(super::finalize_setup::OwnerChangeReview {
                machine: &args.safe,
                cfg: &cfg,
                chain_id,
                nonce,
                from_block,
                tx_builder_json,
                fields,
            })?;
        body["already_registered"] = serde_json::json!(!created);
        body["safe"] = serde_json::json!(args.safe);
        body["safe_address"] = serde_json::json!(cfg.safe);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_signatures_resolve_to_the_owner_signature() {
        assert_eq!(
            owner_signature("addOperator").unwrap(),
            "addOperator(address)"
        );
        assert_eq!(
            owner_signature(" addOperator(address) ").unwrap(),
            "addOperator(address)"
        );
        assert_eq!(owner_signature("pause").unwrap(), "pause()");
    }

    /// The root goes only through compose and finalize: by name or by full signature
    /// it is refused here, before anything is encoded or simulated. Every other owner
    /// function still resolves.
    #[test]
    fn the_root_setter_is_refused_and_every_other_owner_function_still_resolves() {
        for asked in [
            "setAllowedInstrRoot",
            "setAllowedInstrRoot(bytes32)",
            " setAllowedInstrRoot ",
        ] {
            assert_eq!(
                owner_signature(asked).unwrap_err().message,
                ROOT_NOT_PROPOSED_HERE,
                "{asked}"
            );
        }
        // The name refused is the one the pinned module library lists.
        let listed = makinax::ext::owner_function_names();
        assert!(listed.contains(&"setAllowedInstrRoot(bytes32)"));
        for sig in listed {
            if bare_name(sig) == ROOT_SETTER {
                continue;
            }
            assert_eq!(owner_signature(sig).unwrap(), *sig);
        }
    }

    #[test]
    fn unknown_and_operator_only_functions_are_refused_by_name() {
        let unknown = owner_signature("stealEverything").unwrap_err();
        assert_eq!(
            unknown.message,
            "`stealEverything` is not a function of this module. Call list_owner_functions to see the owner functions."
        );
        let operator_only = owner_signature("managePosition").unwrap_err();
        assert_eq!(
            operator_only.message,
            "`managePosition` is not an owner function, so it cannot be proposed as an owner change. Call list_owner_functions to see the ones that can."
        );
        // A wrong signature of an owner function is not that function.
        assert!(
            owner_signature("addOperator(uint256)")
                .unwrap_err()
                .message
                .contains("`addOperator(uint256)` is not an owner function")
        );
    }
}
