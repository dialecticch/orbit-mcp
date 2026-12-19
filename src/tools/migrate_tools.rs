//! Module-migration tools: export snapshot, generate batch, complete cutover.
//!
//! Beside the tool Service because export and generate need providers, the
//! indexer, packages, and this Service's state dir. Migration types stay in
//! `crate::migrate`.

#[cfg(feature = "write")]
use alloy::primitives::Address;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

use super::{
    CompleteMigrationArgs, ExportModuleStateArgs, GenerateMigrationArgs, Service, VerifySetupArgs,
    migration_requirements,
};

#[tool_router(router = migrate_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Export the safe's CURRENT module configuration to a versioned local snapshot (<state dir>/migrations): scalars via getters; operators/swappers/feed routes via an event scan cross-checked with getters; guardians/bridge recipients/loss caps via config+package candidates point-verified on-chain. Funds never move in a module migration — assets live in the SAFE; the module is pure config + permissions. Run this first, then generate_migration."
    )]
    pub(crate) async fn export_module_state(
        &self,
        Parameters(args): Parameters<ExportModuleStateArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let settings = self.settings();
        let cfg = self.machine_cfg(&machine)?;
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let libs = self.library_map(&machine)?;
        let installed = self.inner.packages.list(&machine).unwrap_or_default();
        let (snap, scan_start) = crate::migrate::export::export(
            provider,
            &settings,
            &machine,
            &cfg,
            libs.get(machine.as_str()),
            &installed,
            &self.inner.indexer,
            chrono::Utc::now().timestamp(),
        )
        .await
        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let path =
            crate::migrate::persist(&crate::migrate::snapshot_dir_in(&self.state_dir()), &snap)
                .map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &serde_json::json!({
                "snapshot_file": path.display().to_string(),
                "funds_note": crate::migrate::FUNDS_NEVER_MOVE,
                "summary": {
                    "module": format!("{:?}", snap.module),
                    "operating_mode": snap.scalars.operating_mode_label,
                    "operators": snap.operators.len(),
                    "guardians": snap.guardians.len(),
                    "swappers": snap.swappers.len(),
                    "feed_routes": snap.feed_routes.len(),
                    "bridge_recipients": snap.bridge_recipients.len(),
                    "bridge_loss_caps": snap.bridge_loss_caps.len(),
                    "scanned_blocks": [snap.scanned_from_block, snap.scanned_to_block],
                    // Where the scan start came from: pinned | cached | discovered.
                    // An unpinned module with no archive RPC refuses before scanning.
                    "scan_start_source": scan_start.source.label(),
                },
                "snapshot": snap,
                "next": "generate_migration(machine, new_module, new_root?) — staged batches by default",
            }),
            &machine,
            machine_source,
        ))]))
    }

    #[tool(
        description = "READ+local-files. Generate Safe Tx-Builder batch JSON migrating this safe's module config to `new_module` (the NEW module's address, on the SAME chain): diff-based (only what the new module lacks), dependency-ordered (feed routes before setAccountingCurrency; operating mode last), staged by default (batch A = enable+configure with the old module still active; batch B = disableModule alone, run after verify_setup passes — not running B is the rollback). The merkle root is NEVER copied: pass new_root from a Safe-app re-transpile or set it separately. Refuses while a bridge transfer is in flight, and REFUSES functionally-incomplete batches (feed routes, swapper targets, accounting currency, carried operators/guardians, bridge recipient+cap) unless allow_incomplete — dropping a carried operator/guardian needs an explicit drop acknowledgment. Write builds SIMULATE the batch on a fork as the Safe before presenting it (revert = hard failure naming the call; post-state proven with verify_setup checks + valuation probes). Batch JSON is returned inline — ATTACH it in chat for the owner (a local path is useless on a phone). Orbit signs nothing — the OWNER imports the JSON into the Safe Tx Builder."
    )]
    pub(crate) async fn generate_migration(
        &self,
        Parameters(args): Parameters<GenerateMigrationArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        // Only the write build's simulation arm reads this.
        #[cfg_attr(not(feature = "write"), allow(unused_variables))]
        let settings = self.settings();
        let cfg = self.machine_cfg(&machine)?;
        let mode = crate::migrate::batch::Mode::parse(args.mode.as_deref())
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let new_module: alloy::primitives::Address = args.new_module.parse().map_err(|e| {
            McpError::invalid_params(crate::redact::scrub(&format!("new_module: {e}")), None)
        })?;
        let new_root: Option<alloy::primitives::B256> = match &args.new_root {
            Some(r) => Some(r.parse().map_err(|e| {
                McpError::invalid_params(crate::redact::scrub(&format!("new_root: {e}")), None)
            })?),
            None => None,
        };
        if new_module == cfg.module {
            return Err(McpError::invalid_params(
                "new_module equals the machine's CURRENT module — nothing to migrate to",
                None,
            ));
        }

        // Settle in-flight bridges first (the destination listener and NAV credit are keyed to the current config).
        let (in_flight, _, complete) =
            crate::portfolio::in_flight_entries(&self.inner.indexer, &machine);
        if !complete {
            return Err(McpError::invalid_params(
                "Bridge tracking is unavailable or incomplete; verify outstanding transfers before migrating",
                None,
            ));
        }
        if !in_flight.is_empty() {
            return Err(McpError::invalid_params(
                format!(
                    "REFUSED: {} bridge transfer(s) in flight on `{machine}` — settle them first (the destination listener and NAV credit are keyed to the current module config); re-run when the pending-bridge tracker is clear",
                    in_flight.len()
                ),
                None,
            ));
        }

        let snap = crate::migrate::load_latest(
            &crate::migrate::snapshot_dir_in(&self.state_dir()),
            &machine,
        )
        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
        .ok_or_else(|| {
            McpError::invalid_params(
                "no snapshot for this machine — run export_module_state first",
                None,
            )
        })?;
        if snap.module != cfg.module {
            return Err(McpError::invalid_params(
                format!(
                    "snapshot was taken from module {:?} but the machine now points at {:?} — re-run export_module_state",
                    snap.module, cfg.module
                ),
                None,
            ));
        }

        // Functional requirements, computed independently of the snapshot (rootfile + packages
        // + config) so an export miss surfaces as a gap, not a smaller batch. Computed first: the
        // diff baseline point-checks the same union the emission covers.
        let libs = self.library_map(&machine)?;
        let installed = self.inner.packages.list(&machine).unwrap_or_default();
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        // The NEW module's registry picks each package's bridge sections.
        let registry = crate::bridges::selection::BridgeScope::read(
            provider, &cfg.chain, new_module, &installed,
        )
        .await;
        // No migration batch while a package's lanes for the new module are unestablished.
        if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
            let sections: Vec<_> = installed
                .iter()
                .filter(|p| crate::bridges::selection::declares_lane_from(&p.manifest, chain_id))
                .map(|p| crate::bridges::selection::select(&p.manifest, &registry))
                .filter(|s| s.unverified().is_some())
                .collect();
            if !sections.is_empty() {
                let (sentence, code) = if sections.iter().all(|s| s.temporary()) {
                    (
                        crate::setup::requirements::BRIDGE_LANES_UNCHECKED,
                        "bridge_lanes_unverified",
                    )
                } else {
                    (
                        crate::setup::requirements::BRIDGE_LANES_NOT_COVERED,
                        "bridge_lanes_not_covered",
                    )
                };
                return Err(McpError::invalid_params(
                    sentence,
                    Some(crate::onboard::setup_batch::refusal_data(code)),
                ));
            }
        }
        let reqs = migration_requirements(
            &cfg,
            libs.get(machine.as_str()),
            &installed,
            &snap,
            self.signer_operator(),
            &registry,
        );

        let st = crate::migrate::batch::read_new_module_state(provider, &snap, new_module, &reqs)
            .await
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        // Same chain: the new module must have code on this machine's chain.
        if !st.code_present {
            return Err(McpError::invalid_params(
                format!(
                    "REFUSED: {new_module:?} has no code on chain `{}` — wrong chain or not deployed; old module, new module and Safe must live on the same chain",
                    cfg.chain
                ),
                None,
            ));
        }
        // The target must be a module one of this network's sources created for this Safe, as
        // Orbit's reference connection reads it: the batch opens with enableModule(new_module).
        let (genuine, _) = check_new_module_on_reference(&cfg.chain, new_module, cfg.safe).await;
        if let Err((sentence, code)) = genuine.refusal() {
            return Err(McpError::invalid_params(
                sentence,
                Some(serde_json::json!({"code": code})),
            ));
        }
        // Root-portability detection and live-read carry.
        let mut portability_line: Option<String> = None;
        let carry_root_value: Option<alloy::primitives::B256> = if args.carry_root.unwrap_or(false)
        {
            let Some(lib) = libs.get(machine.as_str()) else {
                return Err(McpError::invalid_params(
                    "carry_root requires the machine's rootfile to be loaded (portability scan + fork probes need it)",
                    None,
                ));
            };
            match crate::migrate::root_portability(lib, cfg.module) {
                crate::migrate::RootPortability::EmbedsModule { occurrences } => {
                    return Err(McpError::invalid_params(
                        format!(
                            "carry_root REFUSED: the old module address appears at {occurrences} position(s) in the rootfile's instruction data — the root is NOT module-independent; re-transpile against the new module and pass new_root"
                        ),
                        None,
                    ));
                }
                crate::migrate::RootPortability::Independent => {
                    // Read the root live from the old module, never from
                    // config, memory, or the snapshot (roots rotate).
                    let provider = self
                        .providers()
                        .get(&cfg.chain)
                        .map_err(|e| {
                            McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                        })?
                        .clone();
                    let live = crate::chain::module::IMakinaXModule::new(cfg.module, &provider)
                        .allowedInstrRoot()
                        .call()
                        .await
                        .map_err(|e| {
                            McpError::internal_error(
                                crate::redact::scrub(&format!("live allowedInstrRoot() read failed (required for carry_root): {e}")),
                                None,
                            )
                        })?;
                    portability_line = Some(format!(
                        "root portability: old module address NOT found in the rootfile's instruction data → root is module-independent; carrying live-read {live:?} (fork proof required)"
                    ));
                    Some(live)
                }
            }
        } else {
            if args.carry_root.is_none()
                && new_root.is_none()
                && let Some(lib) = libs.get(machine.as_str())
                && matches!(
                    crate::migrate::root_portability(lib, cfg.module),
                    crate::migrate::RootPortability::Independent
                )
            {
                portability_line = Some(
                    "root portability: old module address NOT found in the rootfile's instruction data — the root is a candidate for carry_root=true (skips the Safe-app re-transpile; the fork proof still applies)".into(),
                );
            }
            None
        };
        let opts = crate::migrate::batch::GenerateOpts {
            new_root,
            carry_root: carry_root_value,
            drop: args.drop.clone().unwrap_or_default(),
            allow_incomplete: args.allow_incomplete.unwrap_or(false),
        };
        let now_ms = chrono::Utc::now().timestamp_millis() as u64;
        let mut plan =
            crate::migrate::batch::generate(&snap, new_module, &st, mode, &opts, &reqs, now_ms)
                .map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;

        // Simulate the batch on a fork as the Safe before presenting it. A genuine revert fails
        // generation; an infra failure is reported as not verified.
        #[cfg(feature = "write")]
        let sim_verdict = {
            let pipeline = self.pipeline();
            let verdict = crate::migrate::simulate::simulate_plan(
                &settings,
                &pipeline.forks,
                &machine,
                &cfg,
                libs.get(machine.as_str()),
                &installed,
                crate::setup::ADVISORY_REQUIREMENTS,
                &snap,
                new_module,
                &plan,
                cfg.read_operator(self.signer_operator()),
                opts.new_root.or(opts.carry_root),
            )
            .await;
            // A carried root ships only under the fork proof: every valuation probe green plus
            // the root check; address absence alone proves nothing about this module version.
            if opts.carry_root.is_some() {
                match &verdict {
                    crate::migrate::simulate::SimVerdict::Verified {
                        valuation_probes, ..
                    } if !valuation_probes.is_empty() => {}
                    crate::migrate::simulate::SimVerdict::Verified { .. } => {
                        return Err(McpError::invalid_params(
                            "carry_root: no valuation probes ran (no param-less accounting actions found) — cannot prove the carried root against this module version; re-transpile and pass new_root",
                            None,
                        ));
                    }
                    crate::migrate::simulate::SimVerdict::Incomplete { missing, .. } => {
                        // Only root/probe evidence with an otherwise-complete post-state
                        // disproves portability; any other gap is unproven.
                        return Err(McpError::invalid_params(
                            crate::migrate::simulate::carry_root_incomplete_refusal(missing),
                            None,
                        ));
                    }
                    crate::migrate::simulate::SimVerdict::NotVerified { reason } => {
                        if !args.allow_unproven_root.unwrap_or(false) {
                            return Err(McpError::invalid_params(
                                format!(
                                    "carry_root BLOCKED: cannot prove portability (fork unavailable: {reason}). A carried root without the probe is a guess — retry when the fork is healthy, or pass allow_unproven_root=true to emit with a BLOCKING warning"
                                ),
                                None,
                            ));
                        }
                        plan.warnings.push(format!(
                            "BLOCKING (allow_unproven_root): carried root NOT proven against the new module version (fork unavailable: {reason}) — do not sign until verify_setup passes against the new module"
                        ));
                    }
                    crate::migrate::simulate::SimVerdict::Failed { .. } => {}
                }
            }
            if let crate::migrate::simulate::SimVerdict::Failed { .. } = &verdict {
                return Err(McpError::invalid_params(
                    format!(
                        "generation FAILED — the batch does not survive fork simulation. {}",
                        verdict.summary_line()
                    ),
                    None,
                ));
            }
            if let Some(line) = &portability_line {
                plan.summary.insert(0, line.clone());
            }
            plan.summary.insert(0, verdict.summary_line());
            // Not verified (the fork was unavailable, or the post-state has gaps) goes into
            // `warnings` too, not only the summary.
            if let Some(warning) = verdict.warning() {
                plan.warnings.push(warning);
            }
            serde_json::to_value(&verdict).unwrap_or_default()
        };
        #[cfg(not(feature = "write"))]
        let sim_verdict = {
            if opts.carry_root.is_some() && !args.allow_unproven_root.unwrap_or(false) {
                return Err(McpError::invalid_params(
                    "carry_root BLOCKED: the read-only build cannot run the required fork proof — generate from a read-write build (or pass allow_unproven_root=true, accepting an unproven root)",
                    None,
                ));
            }
            if let Some(line) = &portability_line {
                plan.summary.insert(0, line.clone());
            }
            let w = "NOT simulated: the read-only build has no fork backend — the batch was NOT executed against a fork; verify on-chain state manually after signing (or generate from a read-write build)".to_string();
            plan.summary.insert(0, w.clone());
            plan.warnings.push(w);
            serde_json::json!({ "verdict": "not_simulated_readonly_build" })
        };

        // Persist the batch files next to the snapshot.
        let dir = crate::migrate::snapshot_dir_in(&self.state_dir());
        let mut files = serde_json::Map::new();
        if !plan.batch_a.is_empty() {
            let p = dir.join(format!("{machine}-batch-a.json"));
            std::fs::create_dir_all(&dir).ok();
            std::fs::write(
                &p,
                serde_json::to_string_pretty(&plan.batch_a).unwrap_or_default(),
            )
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
            files.insert("batch_a".into(), serde_json::json!(p.display().to_string()));
        }
        if let Some(b) = &plan.batch_b {
            let p = dir.join(format!("{machine}-batch-b.json"));
            std::fs::write(&p, serde_json::to_string_pretty(b).unwrap_or_default()).map_err(
                |e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None),
            )?;
            files.insert("batch_b".into(), serde_json::json!(p.display().to_string()));
        }

        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &serde_json::json!({
                "funds_note": crate::migrate::FUNDS_NEVER_MOVE,
                "mode": if matches!(mode, crate::migrate::batch::Mode::Staged) { "staged" } else { "single" },
                "nothing_to_do": plan.nothing_to_do,
                "simulation": sim_verdict,
                "files": files,
                "batch_a": plan.batch_a,
                "batch_b": plan.batch_b,
                "summary": plan.summary,
                "warnings": plan.warnings,
                "next": "OWNER imports batch A into the Safe Tx Builder and executes; run verify_setup against the new module; only then batch B (staged); finish with complete_migration",
            }),
            &machine,
            machine_source,
        ))]))
    }

    #[tool(
        description = "READ+local-config. Orbit-side cutover AFTER the owner executed the migration batch(es): verifies `new_module` — the address the owner enabled — is live on the Safe, updates the safe's module address in ~/.config/orbit/config.toml (timestamped backup; pass apply_config=false to print the edit instead), hot-reloads state, and re-runs verify_setup against the new module. The old snapshot stays archived for rollback reference. The watchdog has its own config — re-point [safes.<m>].module there and restart it manually."
    )]
    pub(crate) async fn complete_migration(
        &self,
        Parameters(args): Parameters<CompleteMigrationArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let new_module: alloy::primitives::Address = args.new_module.parse().map_err(|e| {
            McpError::invalid_params(crate::redact::scrub(&format!("new_module: {e}")), None)
        })?;

        // The address Orbit is about to act through must be this Safe's module as a reference
        // connection reads it, whatever the configured connection answers below.
        let (genuine, enabled_on_reference) =
            check_new_module_on_reference(&cfg.chain, new_module, cfg.safe).await;
        if let Err((sentence, code)) = genuine.refusal() {
            return Err(McpError::invalid_params(
                sentence,
                Some(serde_json::json!({"code": code})),
            ));
        }
        let not_enabled = || {
            McpError::invalid_params(
                format!(
                    "REFUSED: {new_module:?} is NOT enabled on the Safe — execute migration batch A first (Orbit cannot enable it; only the owner can)"
                ),
                None,
            )
        };
        if enabled_on_reference == Some(false) {
            return Err(not_enabled());
        }

        // On-chain sanity BEFORE touching config.
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let safe = crate::chain::module::ISafe::new(cfg.safe, provider);
        let mut warnings: Vec<String> = Vec::new();
        match safe.isModuleEnabled(new_module).call().await {
            Ok(true) => {}
            Ok(false) => return Err(not_enabled()),
            // The configured connection didn't answer. Orbit goes on only when the reference
            // connection read the module as enabled; otherwise nothing is changed.
            Err(e) if enabled_on_reference == Some(true) => warnings.push(format!(
                "could not verify enableModule state (RPC: {e}) — proceeding on your instruction; verify_setup below is the backstop"
            )),
            Err(_) => {
                let (sentence, code) = (
                    crate::migrate::batch::NEW_MODULE_UNCHECKED,
                    "new_module_unchecked",
                );
                return Err(McpError::invalid_params(
                    sentence,
                    Some(serde_json::json!({"code": code})),
                ));
            }
        }
        if let Ok(true) = safe.isModuleEnabled(cfg.module).call().await {
            warnings.push(format!(
                "the OLD module {:?} is still enabled (batch B not yet run) — fine during staged verification; disable it once verify_setup passes",
                cfg.module
            ));
        }

        // Config cutover (local, backed up, reversible).
        let config_path = self.settings().config_path();
        let mut config_report = serde_json::json!({ "applied": false });
        // No watcher reload between this write and its own refresh.
        let config_write = self.config_write_guard().await;
        if args.apply_config.unwrap_or(true) {
            let backup = crate::migrate::update_module_in_config(
                &config_path,
                &machine,
                new_module,
                chrono::Utc::now().timestamp(),
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
            config_report = serde_json::json!({
                "applied": true,
                "config": config_path.display().to_string(),
                "backup": backup.display().to_string(),
            });
        } else {
            config_report = serde_json::json!({
                "applied": false,
                "edit_manually": format!(
                    "in {}: under [safes.{machine}] set module = \"{new_module:?}\"",
                    config_path.display()
                ),
            });
        }

        // Hot-reload and readiness against the new module. Also drop the machine's
        // interface-detection cache row (keyed by machine, it would keep reporting the old
        // module); the next health/portfolio pass re-detects.
        let _ = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .delete_interface(&machine);
        let refresh = self.apply_refresh().await;
        // The newest block at the switch, read before the history is cleared: Stop for good reads
        // the new module's roles up to here directly from the chain, so a sync still running on
        // the old config can't hide them (PR 164 R1). Unknown: the reader uses its own head.
        let switch_at = {
            use alloy::providers::Provider as _;
            provider.get_block_number().await.ok()
        };
        // The saved history (checkpoint and synced events) is keyed by machine name and was read
        // from the OLD module. Forget it once the config points at the new one, so the next sync
        // reads the new module from its deploy block and nothing set on it before the switch is
        // missed (the Stop for good list reads roles from this history).
        if config_report["applied"] == true
            && let Err(e) = crate::indexer::event_sync::forget_module_history(
                &self.inner.indexer.lock().unwrap(),
                &machine,
            )
        {
            warnings.push(crate::redact::scrub(&format!(
                "could not clear the saved history for {machine}: {e}; run a rebuild before Stop for good"
            )));
        }
        if config_report["applied"] == true
            && let Err(e) = crate::indexer::event_sync::record_module_switch(
                &self.inner.indexer.lock().unwrap(),
                &machine,
                new_module,
                switch_at,
            )
        {
            warnings.push(crate::redact::scrub(&format!(
                "could not record the module switch for {machine}: {e}; run a rebuild before Stop for good"
            )));
        }
        drop(config_write);
        let readiness = self
            .verify_setup(Parameters(VerifySetupArgs {
                machine: Some(machine.clone()),
            }))
            .await
            .ok()
            .and_then(|r| match &r.content[0].raw {
                rmcp::model::RawContent::Text(t) => {
                    serde_json::from_str::<serde_json::Value>(&t.text).ok()
                }
                _ => None,
            })
            .unwrap_or_else(|| serde_json::json!({ "error": "verify_setup did not run" }));

        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &serde_json::json!({
                "funds_note": crate::migrate::FUNDS_NEVER_MOVE,
                "config": config_report,
                "refresh": refresh,
                "verify_setup": readiness,
                "warnings": warnings,
                "watchdog_note": "the watchdog reads its OWN config (deliberate isolation): update [safes.<m>].module in watchdog.toml and restart the process — its event cursor resets to the new module",
                "rollback_note": "old-module snapshots stay archived under <state dir>/migrations; the config backup restores the old address; re-enabling the old module is an owner action",
            }),
            &machine,
            machine_source,
        ))]))
    }

    /// Simulates every Missing check's fix on a fork as the Safe, then re-runs the requirement's
    /// own generic `check` against the forked state. A fix that reverts or does not fix itself is
    /// refused (tx_builder removed, reason attached); fork infra failure labels it not verified.
    #[cfg(feature = "write")]
    pub(crate) async fn simulate_fixes(
        &self,
        // Unused; kept so the signature matches sibling helpers.
        #[allow(unused_variables)] machine: &str,
        cfg: &crate::settings::MachineConfig,
        report: &mut crate::setup::SetupReport,
    ) {
        use crate::owner_tx::sim::{ApplyFailure, SafeForkSession};
        let fixable: Vec<usize> = report
            .checks
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.status == crate::setup::CheckStatus::Missing
                    && c.fix
                        .as_ref()
                        .is_some_and(|f| f.params.get("tx_builder").is_some())
            })
            .map(|(i, _)| i)
            .collect();
        if fixable.is_empty() {
            return;
        }
        let settings = self.settings();
        let pipeline = self.pipeline();
        let session = match SafeForkSession::acquire(
            &settings,
            &pipeline.forks,
            &cfg.chain,
            cfg.safe,
        )
        .await
        {
            Ok(s) => s,
            Err(reason) => {
                for i in fixable {
                    if let Some(fix) = report.checks[i].fix.as_mut() {
                        fix.params["sim"] = serde_json::json!(format!(
                            "NOT verified (simulation unavailable: {reason}) — the fix was not proven executable; verify manually after signing"
                        ));
                    }
                }
                return;
            }
        };
        let fork_provider = match session.url().parse::<reqwest::Url>() {
            Ok(u) => {
                use alloy::providers::Provider as _;
                alloy::providers::ProviderBuilder::new()
                    .connect_client(crate::chain::pacing::client(u))
                    .erased()
            }
            Err(_) => {
                session.teardown().await;
                return;
            }
        };
        for i in fixable {
            let Some(fix) = report.checks[i].fix.as_mut() else {
                continue;
            };
            let (to, data) = match (
                fix.params["tx_builder"]["to"].as_str(),
                fix.params["tx_builder"]["data"].as_str(),
            ) {
                (Some(t), Some(d)) => (t.to_string(), d.to_string()),
                _ => continue,
            };
            let cp = match session.checkpoint().await {
                Ok(c) => c,
                Err(reason) => {
                    fix.params["sim"] = serde_json::json!(format!("NOT verified ({reason})"));
                    continue;
                }
            };
            let applied = session.apply_single(&to, &data).await;
            let verdict = match applied {
                Err(ApplyFailure::Reverted { decoded, .. }) => {
                    // The fix itself reverts: REFUSE the artifact.
                    let refusal = format!(
                        "REFUSED: the fix call reverts on a fork of current state — {decoded}. Not delivered; investigate before touching the Safe"
                    );
                    fix.params["tx_builder_refused"] = serde_json::json!(refusal.clone());
                    fix.params.as_object_mut().map(|o| o.remove("tx_builder"));
                    serde_json::json!(refusal)
                }
                Err(ApplyFailure::Infra(reason)) => serde_json::json!(format!(
                    "NOT verified (simulation unavailable: {reason}) — verify manually after signing"
                )),
                Ok(()) => {
                    // The requirement's own check must pass on the forked post-state;
                    // a fix that doesn't fix itself is refused.
                    let recheck = match (
                        fix.params["check"]["target"].as_str(),
                        fix.params["check"]["fn"].as_str(),
                    ) {
                        (Some(target), Some(fn_sig)) => {
                            let args: Vec<String> = fix.params["check"]["args"]
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|v| v.as_str().map(str::to_string))
                                        .collect()
                                })
                                .unwrap_or_default();
                            let expect = fix.params["check"]["expect"].as_str();
                            match target.parse::<Address>() {
                                Ok(t) => Some(
                                    crate::setup::dyn_call::run_check(
                                        &fork_provider,
                                        t,
                                        fn_sig,
                                        &args,
                                        expect,
                                    )
                                    .await,
                                ),
                                Err(_) => None,
                            }
                        }
                        _ => None,
                    };
                    match recheck {
                        Some(Ok(crate::setup::dyn_call::CheckOutcome::Pass)) => {
                            // Executing and registering proves the call works, not that it is
                            // correct: a suspect vault-share route is never a clean verified fix.
                            match fix.params.get("suspect_route").and_then(|w| w.as_str()) {
                                Some(w) => serde_json::json!(format!(
                                    "SUSPECT (the call executes and the check passes on a fork, but it is semantically dangerous): {w}"
                                )),
                                None => serde_json::json!(
                                    "verified: the fix call succeeds on a fork AND the requirement's own check passes on the forked state"
                                ),
                            }
                        }
                        Some(Ok(crate::setup::dyn_call::CheckOutcome::Fail { got })) => {
                            let refusal = format!(
                                "REFUSED: the fix call succeeds but the requirement's own check STILL fails on the forked state (got {got}) — a fix that doesn't fix itself is not delivered; the manifest's set-call is wrong or insufficient"
                            );
                            fix.params["tx_builder_refused"] = serde_json::json!(refusal.clone());
                            fix.params.as_object_mut().map(|o| o.remove("tx_builder"));
                            serde_json::json!(refusal)
                        }
                        Some(Err(e)) => serde_json::json!(format!(
                            "call verified executable; post-fix check NOT verified ({e})"
                        )),
                        // No generic check params (inferred fixes): the call
                        // itself was proven executable — say exactly that.
                        None => serde_json::json!(
                            "verified: the fix call succeeds on a fork (no generic re-check available for this requirement type)"
                        ),
                    }
                }
            };
            fix.params["sim"] = verdict;
            session.revert_to(cp).await;
        }
        session.teardown().await;
    }
}

/// The migration target's check ([`crate::migrate::batch::check_new_module`]) on one of Orbit's
/// built-in reference connections, never the configured connection.
async fn check_new_module_on_reference(
    chain: &str,
    new_module: alloy::primitives::Address,
    safe: alloy::primitives::Address,
) -> (crate::migrate::batch::NewModuleCheck, Option<bool>) {
    let reference = crate::onboard::reference_rpc::reference_provider(chain).await;
    crate::migrate::batch::check_new_module(reference.as_ref(), chain, new_module, safe).await
}

#[cfg(test)]
#[path = "migrate_new_module_tests.rs"]
mod new_module_check_tests;
