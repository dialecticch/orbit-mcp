//! The package activation steps, wired to the chain and the pipeline.
//! All decisions are in `crate::activation`; this file only supplies the
//! chain reads, the pause gate and the send (simulate, then
//! `execute_with_policy`), and the tool `run_activation_steps`.
use super::Service;
use crate::activation;
#[cfg(feature = "write")]
use crate::activation::{Candidate, Mode, Outcome};
#[cfg(feature = "write")]
use alloy::primitives::{Address, B256};
#[cfg(feature = "write")]
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde_json::{Value, json};

#[cfg(feature = "write")]
fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

/// The chain as the runner sees it, for one machine.
#[cfg(feature = "write")]
struct LiveChain {
    service: Service,
    machine: String,
    chain: String,
    root: B256,
}

#[cfg(feature = "write")]
#[async_trait::async_trait]
impl activation::Chain for LiveChain {
    async fn head(&self) -> Option<u64> {
        use alloy::providers::Provider;
        let providers = self.service.providers();
        providers
            .get(&self.chain)
            .ok()?
            .get_block_number()
            .await
            .ok()
    }

    async fn call(&self, target: Address, data: Vec<u8>, block: u64) -> Option<Vec<u8>> {
        let providers = self.service.providers();
        let provider = providers.get(&self.chain).ok()?;
        let state_dir = self.service.settings().state_dir();
        let ep = crate::reads::pinned_call::PinnedEndpoints {
            primary: provider,
            urls: providers.endpoints(&self.chain).unwrap_or(&[]),
            cooldown_dir: Some(&state_dir),
        };
        crate::reads::pinned_call::pinned_call(
            &ep,
            target,
            alloy::primitives::Bytes::from(data),
            block,
        )
        .await
        .ok()
        .map(|b| b.to_vec())
    }

    fn paused(&self) -> bool {
        let ctx = self.service.pipeline();
        let paused = ctx
            .indexer
            .lock()
            .map(|i| i.execution_paused(ctx.settings.mcp.execution_paused))
            .ok();
        // Unreadable is paused: the question is "may I send".
        !matches!(paused, Some(Ok(false)))
    }

    async fn send(&self, action: &str, idempotency_key: &str) -> activation::Sent {
        use crate::{
            instructions::builder::ParamMap,
            pipeline,
            writes::{CallSpec, ExecTarget, ExecuteArgsCore},
        };
        let svc = &self.service;
        let health = svc
            .gas_health(&self.machine, Some(&format!("{:?}", self.root)))
            .await;
        if health["operator"]["sufficient"] == false {
            return activation::Sent::NoGas;
        }
        let Some(from) = svc.signer_state().operator_address else {
            return activation::Sent::Refused {
                reason: activation::NOT_THE_OPERATOR.into(),
            };
        };
        let call = CallSpec::Harvest {
            action: action.into(),
            params: ParamMap::new(),
            swap_orders: Vec::new(),
        };
        svc.ensure_feeds_fresh(&self.machine).await;
        svc.ensure_nav_fresh(&self.machine).await;
        let ctx = svc.pipeline();
        let stall = crate::writes::timings::StallMarker::new();
        let sim = match pipeline::simulate_with_policy(
            &ctx,
            &self.machine,
            &call,
            None,
            from,
            ExecTarget::Mainnet,
            &stall,
        )
        .await
        {
            Ok(sim) => sim,
            Err(e) => {
                return activation::Sent::Refused {
                    reason: crate::redact::scrub(&e.to_string()),
                };
            }
        };
        if !sim.success {
            return activation::Sent::Refused {
                reason: sim
                    .error
                    .as_ref()
                    .map(|e| e.explanation.clone())
                    .unwrap_or_else(|| "The step didn't pass its simulation.".into()),
            };
        }
        let core = ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: idempotency_key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        match pipeline::execute_with_policy(&ctx, &self.machine, &call, core, &stall).await {
            Ok(pipeline::ExecOutcome::Executed(result)) => {
                let tx = result
                    .tx_hash
                    .as_deref()
                    .and_then(|t| t.parse::<B256>().ok());
                match (result.status.as_str(), tx, result.block) {
                    ("success", Some(tx), Some(block)) => activation::Sent::Landed { tx, block },
                    (status, tx, block) => activation::Sent::Failed {
                        tx,
                        block,
                        error: result
                            .error
                            .as_ref()
                            .map(|e| e.explanation.clone())
                            .unwrap_or_else(|| format!("The transaction ended as {status}.")),
                    },
                }
            }
            Ok(pipeline::ExecOutcome::PendingConfirmation { reason, .. }) => {
                activation::Sent::Refused { reason }
            }
            Err(e) => activation::Sent::Refused {
                reason: crate::redact::scrub(&e.to_string()),
            },
        }
    }

    fn now_ms(&self) -> u64 {
        chrono::Utc::now().timestamp_millis().max(0) as u64
    }

    async fn next_block(&self) {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

impl Service {
    /// Is any package step declared for this machine's chain at all? Cheap,
    /// local: decides whether there is anything to run.
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    pub(crate) fn declares_activation_steps(&self, machine: &str) -> bool {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return false;
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return false;
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        !crate::packages::activation_steps::declarations_for(&installed, chain_id).is_empty()
    }

    /// The step ledger rows for this machine's live library (status reads:
    /// get_onboarding_status, verify_setup). Empty when no step is declared.
    pub(crate) fn activation_status(&self, machine: &str) -> Value {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return json!([]);
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return json!([]);
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let libs = self.libraries();
        let Some(lib) = libs.get(machine) else {
            return json!([]);
        };
        json!(activation::status_rows(
            &self.settings().state_dir(),
            cfg.safe,
            chain_id,
            &installed,
            lib,
        ))
    }

    /// Run the due steps for one machine. `Err` only when nothing could be
    /// looked at (no live library proven against the chain).
    #[cfg(feature = "write")]
    pub(crate) async fn run_activation(
        &self,
        machine: &str,
        mode: Mode,
    ) -> Result<Vec<Outcome>, String> {
        let cfg = self
            .machine_cfg(machine)
            .map_err(|e| e.message.to_string())?;
        let chain_id =
            crate::chain::chain_id_for(&cfg.chain).ok_or("This Safe's network is unknown.")?;
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let libs = self.libraries();
        let lib = libs
            .get(machine)
            .ok_or("Orbit has no permissions loaded for this Safe yet.")?;
        // The verified live library only: the loaded one must be the root
        // the module enforces right now.
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(|e| e.to_string())?;
        let root = crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
            .await
            .map_err(
                |_| "Orbit couldn't read your Safe's active permissions, so nothing was sent.",
            )?;
        if root != lib.root() {
            return Err("Orbit's copy of your Safe's permissions isn't the one your Safe runs yet, so nothing was sent. Finish the permissions update first.".into());
        }
        let candidates = activation::candidates(&installed, chain_id, lib);
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        // The features that own a step settle what they read first (the
        // Hyperliquid route: an executed signer removal, a confirmed signer).
        self.settle_signer_route(machine, &cfg).await;
        let state_dir = self.settings().state_dir();
        let ctx = activation::Ctx {
            state: &state_dir,
            safe: cfg.safe,
            chain_id,
            module: cfg.module,
            operator: cfg.read_operator(self.signer_operator()),
            signer: self.signer_state().operator_address,
            hyperliquid_key: crate::hl_key::current(&state_dir, cfg.safe),
            stopped: self.signer_stopped_keys(machine, &cfg),
        };
        let chain = LiveChain {
            service: self.clone(),
            machine: machine.to_string(),
            chain: cfg.chain.clone(),
            root,
        };
        let outcomes = activation::run_due(&ctx, &chain, &candidates, mode).await;
        for o in &outcomes {
            self.pipeline().audit.record(
                "run_activation_steps",
                machine,
                "local",
                match o.state {
                    "sent" => crate::safety::audit_log::AuditOutcome::Executed,
                    _ => crate::safety::audit_log::AuditOutcome::Refused,
                },
                &serde_json::to_string(o).unwrap_or_default(),
                None,
                None,
                None,
                o.reason.as_deref(),
            );
        }
        Ok(outcomes)
    }

    /// run_quick_setup, after finalize (and after `fund_guardian`): run the
    /// steps once, waiting up to `activation::WAIT`, and add the generic
    /// summary. Never blocks the setup answer: the root is already active.
    #[cfg(feature = "write")]
    pub(crate) async fn activation_after_setup(&self, machine: &str, value: &mut Value) {
        if !self.declares_activation_steps(machine) || !value.is_object() {
            return;
        }
        match self.run_activation(machine, Mode::AfterSetup).await {
            Ok(outcomes) if !outcomes.is_empty() => {
                let summary: Vec<String> = outcomes
                    .iter()
                    .filter_map(|o| match o.state {
                        "waiting_for_precondition" => {
                            Some(activation::waiting_sentence(&o.display_label()))
                        }
                        "sent" | "already_sent" | "waiting_for_gas" => {
                            Some(activation::finishing_sentence(&o.display_label()))
                        }
                        _ => None,
                    })
                    .collect();
                value["activation_steps"] = json!(outcomes);
                if !summary.is_empty() {
                    value["activation_summary"] = json!(summary.join(" "));
                }
            }
            Ok(_) => {}
            Err(reason) => {
                value["activation_steps"] = json!({"state": "not_run", "reason": reason})
            }
        }
    }

    /// After a root update finalizes: run the steps off the caller's path.
    #[cfg(feature = "write")]
    pub(crate) fn spawn_activation(&self, machine: &str, answer: &CallToolResult) {
        let finalized = answer.content.iter().any(|c| {
            c.as_text()
                .and_then(|t| serde_json::from_str::<Value>(&t.text).ok())
                .is_some_and(|v| v["finalization"]["finalized"] == true)
        });
        if !finalized || !self.declares_activation_steps(machine) {
            return;
        }
        let service = self.clone();
        let machine = machine.to_string();
        tokio::spawn(async move {
            let _ = service.run_activation(&machine, Mode::Background).await;
        });
    }

    /// The steps a change Orbit finished by itself
    /// owes, started on the agent's explicit finalize (the root is already
    /// active, so there is no fresh finalization answer to read).
    #[cfg(feature = "write")]
    pub(crate) fn spawn_owed_activation(&self, machine: &str) {
        if !self.declares_activation_steps(machine) {
            return;
        }
        let service = self.clone();
        let machine = machine.to_string();
        tokio::spawn(async move {
            let _ = service.run_activation(&machine, Mode::Background).await;
        });
    }

    /// The tool the "not registered" answers name when a step can still run:
    /// `Some("run_activation_steps")` when a live step for `instruction_key`
    /// was never sent, is waiting or failed, or was sent but provably dropped
    /// for a missing precondition (the retry rule: a `when` check false at
    /// M−1); `None` otherwise.
    #[cfg(feature = "write")]
    pub(crate) async fn activation_next(
        &self,
        machine: &str,
        instruction_key: &str,
    ) -> Option<&'static str> {
        let cfg = self.machine_cfg(machine).ok()?;
        // A step that must not run is never offered.
        if self
            .signer_stopped_keys(machine, &cfg)
            .contains(instruction_key)
        {
            return None;
        }
        let chain_id = crate::chain::chain_id_for(&cfg.chain)?;
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let libs = self.libraries();
        let lib = libs.get(machine)?;
        let state = self.settings().state_dir();
        let ctx = activation::Ctx {
            state: &state,
            safe: cfg.safe,
            chain_id,
            module: cfg.module,
            operator: cfg.read_operator(self.signer_operator()),
            signer: self.signer_state().operator_address,
            hyperliquid_key: crate::hl_key::current(&state, cfg.safe),
            stopped: Default::default(),
        };
        let chain = LiveChain {
            service: self.clone(),
            machine: machine.to_string(),
            chain: cfg.chain.clone(),
            root: lib.root(),
        };
        for c in activation::candidates(&installed, chain_id, lib) {
            let Candidate::Live {
                declared,
                digest,
                action,
                ..
            } = c
            else {
                continue;
            };
            // A step the runner would refuse (it names a replaced key) is never offered.
            if declared.instruction_key != instruction_key
                || !activation::sender_fits(&ctx, &declared, action)
            {
                continue;
            }
            match activation::store::load(&state, cfg.safe, chain_id, digest) {
                Ok(Some(r)) if r.status == activation::store::Status::Sent => {
                    if let Some(m) = r.block.filter(|m| *m > 0)
                        && activation::dropped_for_precondition(&chain, &ctx, &declared, m - 1)
                            .await
                    {
                        return Some("run_activation_steps");
                    }
                }
                Ok(_) => return Some("run_activation_steps"),
                Err(_) => {}
            }
        }
        None
    }
}

#[cfg(feature = "write")]
#[tool_router(router = activation_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "WRITE. Take the one-time steps an installed package declares for a Safe (its signed activation_steps), when they are due. Each step is a fixed permission already in the Safe's approved root: Orbit chooses nothing and the owner signs nothing more. Sends at most once per step; a step already sent is sent again only when the chain proves it was dropped for a missing precondition, otherwise the answer says it needs the owner's approval again. Waits for nothing: a step whose condition is not met yet reads waiting_for_precondition. state per step: sent|already_sent|waiting_for_precondition|waiting_for_gas|paused|failed|refused|not_in_root. `effect` says the step's result is reported by the feature that uses it. Pass safe, expected_safe and expected_chain_id."
    )]
    pub(crate) async fn run_activation_steps(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, _) = self.resolve_machine(Some(args.safe.clone()))?;
        let cfg = self.machine_cfg(&machine)?;
        if cfg.safe != args.expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(args.expected_chain_id)
        {
            return Err(err(
                "The Safe address or chain differs from the configured Safe. Reopen the exact Safe.",
            ));
        }
        let outcomes = self
            .run_activation(&machine, Mode::Explicit)
            .await
            .map_err(err)?;
        let body = json!({
            "safe": machine,
            "safe_address": cfg.safe,
            "chain": cfg.chain,
            "steps": outcomes,
            "effect": activation::EFFECT,
            "summary": if outcomes.is_empty() {
                "No package on this Safe declares a step to take."
            } else if outcomes.iter().any(|o| o.state == "sent") {
                "Sent. The feature that uses this step reports when it takes effect."
            } else {
                "Nothing was sent; each step says why."
            },
        });
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string_pretty(&body).map_err(err)?,
        )]))
    }
}
