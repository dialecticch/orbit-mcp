//! "Top up Core HYPE": prepare an owner batch the Safe executes
//! itself, and read whether it was executed. Nothing here sends.
use super::Service;
use crate::owner::core_hype_top_up as route;
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

alloy::sol! {
    #[sol(rpc)]
    interface CoreHypeSafe { function nonce() external view returns (uint256); }
    #[sol(rpc)]
    interface CoreHypeWrapper { function balanceOf(address owner) external view returns (uint256); }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareCoreHypeTopUpArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// HYPE, decimal string, at most 18 fractional digits.
    pub amount_hype: String,
}

/// HYPE sent to HyperCore for a Safe with no HyperCore account is held in escrow,
/// not credited. The top-up is refused until the account exists; the first USDC
/// deposit creates it.
pub const NO_CORE_ACCOUNT_FOR_TOP_UP: &str = "Your wallet has no Hyperliquid account yet; the first USDC deposit creates it. Nothing was sent.";
pub const CORE_ACCOUNT_UNKNOWN_FOR_TOP_UP: &str = "Orbit couldn't check whether your wallet has a Hyperliquid account, so nothing was sent. Try again in a moment.";
/// L1Read `coreUserExists(address)`, the read the signer step uses.
const CORE_USER_EXISTS: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000810");

/// The decision on the account-exists read: only a confirmed `true` passes.
/// An unreadable answer fails closed.
pub(crate) fn top_up_account_gate(exists: Option<bool>) -> Result<(), McpError> {
    match exists {
        Some(true) => Ok(()),
        Some(false) => Err(McpError::invalid_params(
            NO_CORE_ACCOUNT_FOR_TOP_UP,
            Some(json!({
                "code": "core_account_missing",
                "next": "Deposit USDC to the Safe's Hyperliquid account first; that creates it. Then prepare the Core HYPE top-up again."
            })),
        )),
        None => Err(McpError::invalid_params(
            CORE_ACCOUNT_UNKNOWN_FOR_TOP_UP,
            Some(json!({"code": "core_account_unconfirmed"})),
        )),
    }
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

fn output(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        serde_json::to_string_pretty(&value).map_err(err)?,
    )]))
}

fn nonce_has_executed(reviewed: u64, current: U256) -> bool {
    current >= U256::from(reviewed) + U256::from(1)
}

fn batch_view(a: &route::Artifact) -> Value {
    json!({
        "safe_tx_hash": a.safe_tx_hash,
        "nonce": a.preimage.nonce,
        "amount_hype": crate::reads::hypercore::units_18(a.amount_base_units),
        "amount_base_units": a.amount_base_units.to_string(),
        "unwrap_hype": crate::reads::hypercore::units_18(a.unwrap_base_units),
        "before_core_hype_units": a.before_core_hype_units,
        "steps": route::steps_sentence(a.amount_base_units, a.unwrap_base_units),
        "calls": crate::onboard::batch_show::render(&a.preimage),
        "tx_builder_json": a.tx_builder_json,
        "simulation": a.simulation,
        "created_at_ms": a.created_at_ms,
    })
}

impl Service {
    fn core_hype_identity(
        &self,
        safe: &str,
        expected_safe: Address,
        expected_chain_id: u64,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        let cfg = self.machine_cfg(safe)?;
        if cfg.safe != expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(expected_chain_id)
        {
            return Err(err(
                "The Safe address or chain differs from the configured Safe. Reopen the exact Safe.",
            ));
        }
        Ok(cfg)
    }

    fn core_hype_base(&self, safe: &str, cfg: &crate::settings::MachineConfig) -> Value {
        json!({
            "route": route::ROUTE,
            "safe": safe,
            "safe_address": cfg.safe,
            "chain": cfg.chain,
            "chain_id": crate::chain::chain_id_for(&cfg.chain),
            "route_available": route::wrapped_native_for(&cfg.chain).is_some(),
            "wrapped_native": route::wrapped_native_for(&cfg.chain),
            "used_for": route::USED_FOR,
            "executes": "owners",
            "safe_url": crate::kit_chain::safe_builder_url(&cfg.chain, cfg.safe),
            "import_hint": "Import the batch file in your Safe app's Transaction Builder, review both the calls and the value, then approve and execute it.",
        })
    }

    /// Latest recorded top-up and what the chain says about it.
    async fn core_hype_observe(
        &self,
        cfg: &crate::settings::MachineConfig,
        artifact: &route::Artifact,
    ) -> Result<(String, Value), McpError> {
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let nonce = CoreHypeSafe::new(cfg.safe, provider)
            .nonce()
            .call()
            .await
            .map_err(|e| err(format!("Safe nonce read failed: {e}")))?;
        if !nonce_has_executed(artifact.preimage.nonce, nonce) {
            return Ok(("awaiting_owner_execution".into(), Value::Null));
        }
        let observed = super::finalize_setup::observe_owner_outcome(
            provider,
            providers.endpoints(&cfg.chain).unwrap_or_default(),
            &artifact.preimage,
            artifact.from_block,
        )
        .await?;
        if let Some(why) = observed.why() {
            return Err(err(why));
        }
        let status = super::finalize_setup::owner_batch_settled_status(&observed);
        Ok(match (status, observed.execution()) {
            ("executed", Some(seen)) => {
                ("executed".into(), serde_json::to_value(seen).map_err(err)?)
            }
            ("reverted", Some(seen)) => {
                ("reverted".into(), serde_json::to_value(seen).map_err(err)?)
            }
            (other, _) => (other.into(), Value::Null),
        })
    }

    async fn core_hype_status_for(
        &self,
        safe: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Result<Value, McpError> {
        let mut body = self.core_hype_base(safe, cfg);
        if route::wrapped_native_for(&cfg.chain).is_none() {
            body["status"] = json!("none");
            body["message"] =
                json!(route::RouteError::ChainWithoutRoute(cfg.chain.clone()).to_string());
            return Ok(body);
        }
        let core = crate::reads::hypercore::safe_core_hype_units(cfg.safe).await;
        body["core_hype"] = json!(
            core.as_ref()
                .map(|(units, at)| json!({"units": units, "observed_at_ms": at}))
        );
        let Some(latest) = route::load_all(&self.settings().state_dir(), safe)
            .into_iter()
            .next()
        else {
            body["status"] = json!("none");
            body["message"] = json!("No Core HYPE top-up batch is prepared for this Safe.");
            return Ok(body);
        };
        let (status, execution) = self.core_hype_observe(cfg, &latest).await?;
        body["batch"] = batch_view(&latest);
        body["execution"] = execution;
        body["status"] = json!(status);
        body["message"] = json!(match status.as_str() {
            "awaiting_owner_execution" => format!(
                "A Core HYPE top-up batch is awaiting owner execution (nonce {}). Execute or discard it in the Safe before preparing another.",
                latest.preimage.nonce
            ),
            "executed" => match (&latest.before_core_hype_units, core.as_ref().map(|c| c.0.as_str())) {
                (Some(before), Some(after)) if crate::reads::hypercore::units_gt(after, before) =>
                    format!("Core HYPE topped up: {before} → {after} HYPE."),
                (_, Some(after)) => format!(
                    "The batch executed on HyperEVM. HyperCore has not reported a higher balance yet ({after} HYPE now); check again."
                ),
                (_, None) => "The batch executed on HyperEVM. The Safe's Core HYPE balance could not be read just now; check again.".into(),
            },
            "reverted" => "The prepared batch ran and reverted. The Safe's nonce moved past it. Prepare a new batch.".into(),
            _ => "The prepared batch was not executed; the Safe's nonce moved past it. Prepare a new batch.".into(),
        });
        Ok(body)
    }
}

impl Service {
    /// The Safe's HyperCore account existence at the head, through the
    /// same-block failover reader. `None` when it could not be read.
    pub(crate) async fn core_hype_account_exists(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<bool> {
        use alloy::sol_types::SolValue;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).ok()?;
        let block = provider.get_block_number().await.ok()?;
        let state_dir = self.settings().state_dir();
        let ep = crate::reads::pinned_call::PinnedEndpoints {
            primary: provider,
            urls: providers.endpoints(&cfg.chain).unwrap_or(&[]),
            cooldown_dir: Some(&state_dir),
        };
        let raw = crate::reads::pinned_call::pinned_call(
            &ep,
            CORE_USER_EXISTS,
            alloy::primitives::Bytes::from(cfg.safe.abi_encode()),
            block,
        )
        .await
        .ok()?;
        bool::abi_decode(&raw).ok()
    }
}

#[tool_router(router = core_hype_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "LOCAL FILES + fork simulation. Prepare the Safe-direct Core HYPE top-up for a HyperEVM Safe: an owner batch (unwrap WHYPE to the Safe when native HYPE is short, then send HYPE from the Safe to HyperCore) that the user reviews and executes in the Safe app. Orbit never executes it. Refuses while an earlier batch for this Safe awaits execution, and when the Safe has no Hyperliquid account yet (code core_account_missing; the first USDC deposit creates it) or Orbit can't confirm one (core_account_unconfirmed). Pass safe, expected_safe, expected_chain_id and amount_hype."
    )]
    pub(crate) async fn prepare_core_hype_top_up(
        &self,
        Parameters(args): Parameters<PrepareCoreHypeTopUpArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg =
            self.core_hype_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        route::wrapped_native_for(&cfg.chain)
            .ok_or_else(|| err(route::RouteError::ChainWithoutRoute(cfg.chain.clone())))?;
        let amount: U256 =
            crate::gas_top_up::native_amount_to_base_units(&cfg.chain, "HYPE", &args.amount_hype)
                .map_err(err)?
                .parse()
                .map_err(err)?;
        let settings = self.settings();
        let state = settings.state_dir();
        if let Some(latest) = route::load_all(&state, &args.safe).into_iter().next() {
            let (status, _) = self.core_hype_observe(&cfg, &latest).await?;
            if status == "awaiting_owner_execution" {
                let mut body = self.core_hype_status_for(&args.safe, &cfg).await?;
                body["prepared"] = json!(false);
                return output(body);
            }
        }
        // Never toward a Safe with no HyperCore account (or unknown).
        top_up_account_gate(self.core_hype_account_exists(&cfg).await)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?.clone();
        let wrapper = route::wrapped_native_for(&cfg.chain).expect("checked above");
        let wrapper_contract = CoreHypeWrapper::new(wrapper, provider.clone());
        let safe_contract = CoreHypeSafe::new(cfg.safe, provider.clone());
        let wrapped_read = wrapper_contract.balanceOf(cfg.safe);
        let nonce_read = safe_contract.nonce();
        let (native, wrapped, nonce, block) = tokio::join!(
            provider.get_balance(cfg.safe),
            wrapped_read.call(),
            nonce_read.call(),
            provider.get_block_number()
        );
        let funding = route::Funding {
            native: native.map_err(|e| err(format!("Safe native balance read failed: {e}")))?,
            wrapped: wrapped.map_err(|e| err(format!("Safe WHYPE balance read failed: {e}")))?,
        };
        let nonce = nonce.map_err(|e| err(format!("Safe nonce read failed: {e}")))?;
        let nonce = u64::try_from(nonce).map_err(|_| err("Safe nonce out of range"))?;
        let from_block = block.map_err(|e| err(format!("Block read failed: {e}")))?;
        let calls = route::route_calls(&cfg.chain, amount, funding).map_err(err)?;
        route::verify_route(&calls).map_err(err)?;
        let unwrap = calls
            .iter()
            .find(|c| !c.data.is_empty())
            .map(|_| amount - funding.native)
            .unwrap_or(U256::ZERO);
        let (batch, _) = crate::owner_tx::build_value_batch(
            "makina-core-hype-top-up",
            "Top up Core HYPE from the Safe itself",
            args.expected_chain_id,
            cfg.safe,
            chrono::Utc::now().timestamp_millis() as u64,
            &calls,
        )
        .map_err(err)?;
        let preimage = route::preimage_from_batch(cfg.safe, args.expected_chain_id, nonce, &batch)
            .map_err(err)?;
        let safe_tx_hash = crate::onboard::batch_show::digest(&preimage).map_err(err)?;
        let simulation = {
            let pipeline = self.pipeline();
            let session = crate::owner_tx::sim::SafeForkSession::acquire(
                &pipeline.settings,
                &pipeline.forks,
                &cfg.chain,
                cfg.safe,
            )
            .await
            .map_err(err)?;
            let applied = session.apply(&batch, 0).await;
            session.teardown().await;
            match applied {
                Ok(n) => {
                    format!("verified on a fork of HyperEVM: all {n} calls succeed from the Safe")
                }
                Err(e) => {
                    return Err(err(format!(
                        "The batch fails on a fork of HyperEVM, so it was not prepared: {e:?}"
                    )));
                }
            }
        };
        let before = crate::reads::hypercore::safe_core_hype_units(cfg.safe)
            .await
            .map(|(units, _)| units);
        let artifact = route::Artifact {
            machine: args.safe.clone(),
            chain: cfg.chain.clone(),
            chain_id: args.expected_chain_id,
            safe: cfg.safe,
            amount_base_units: amount,
            unwrap_base_units: unwrap,
            before_core_hype_units: before,
            preimage,
            safe_tx_hash,
            tx_builder_json: serde_json::to_string(&batch).map_err(err)?,
            from_block,
            created_at_ms: chrono::Utc::now().timestamp_millis() as u64,
            simulation,
        };
        route::save(&state, &artifact).map_err(err)?;
        let mut body = self.core_hype_status_for(&args.safe, &cfg).await?;
        body["prepared"] = json!(true);
        output(body)
    }

    #[tool(
        description = "READ. The Safe-direct Core HYPE top-up for a HyperEVM Safe: the Safe's current Core HYPE, the latest prepared owner batch and whether it was executed (confirmed from the Safe's ExecutionSuccess event, never from a proposal). Pass safe, expected_safe and expected_chain_id."
    )]
    pub(crate) async fn get_core_hype_top_up_status(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let cfg =
            self.core_hype_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        output(self.core_hype_status_for(&args.safe, &cfg).await?)
    }
}

#[cfg(test)]
mod v18m_account_gate_tests {
    use super::*;

    /// No account refuses with the owner sentence, an unreadable answer refuses as
    /// unknown, an existing account passes.
    #[test]
    fn the_top_up_needs_a_confirmed_hypercore_account() {
        assert!(top_up_account_gate(Some(true)).is_ok());
        let missing = top_up_account_gate(Some(false)).unwrap_err();
        assert_eq!(missing.message, NO_CORE_ACCOUNT_FOR_TOP_UP);
        assert_eq!(missing.data.unwrap()["code"], "core_account_missing");
        let unknown = top_up_account_gate(None).unwrap_err();
        assert_eq!(unknown.message, CORE_ACCOUNT_UNKNOWN_FOR_TOP_UP);
        assert_eq!(unknown.data.unwrap()["code"], "core_account_unconfirmed");
        assert!(!NO_CORE_ACCOUNT_FOR_TOP_UP.contains("Safe"));
        assert!(!CORE_ACCOUNT_UNKNOWN_FOR_TOP_UP.contains("Safe"));
    }
}
