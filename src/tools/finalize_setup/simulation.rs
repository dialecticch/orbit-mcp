//! Independent simulation history for immutable saved setup transactions.
use super::*;
use crate::chain::ProvidersExt as _;
use crate::owner_tx::{
    TxBuilderBatch,
    sim::{ApplyFailure, SafeForkSession},
};

fn directory(state: &Path, id: &ReviewedBatchStatusArgs) -> PathBuf {
    state
        .join("onboarding-reviewed-simulations")
        .join(hex::encode(&id.safe))
        .join(format!("{:x}", id.safe_tx_hash))
}

fn context_hash(
    settings: &crate::settings::Settings,
    cfg: &crate::settings::MachineConfig,
    installed: &[crate::packages::registry::InstalledPackage],
    signer: Option<Address>,
) -> Result<B256, McpError> {
    let guardian =
        crate::settings::guardian_address_for(cfg, &settings.state_dir()).map(|g| g.address);
    Ok(keccak256(
        serde_json::to_vec(&serde_json::json!({
            "settings": settings, "state_dir": settings.state_dir(), "safe_config": cfg,
            "packages": installed, "operator": cfg.read_operator(signer), "guardian": guardian,
        }))
        .map_err(err)?,
    ))
}

fn append_evidence(
    state: &Path,
    id: &ReviewedBatchStatusArgs,
    evidence: &serde_json::Value,
) -> Result<(), McpError> {
    use std::io::Write;
    let dir = directory(state, id);
    std::fs::create_dir_all(&dir).map_err(err)?;
    crate::perms::harden_dir(&dir).map_err(err)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(err)?;
    temp.write_all(&serde_json::to_vec_pretty(evidence).map_err(err)?)
        .map_err(err)?;
    temp.as_file().sync_all().map_err(err)?;
    let name = format!(
        "{:020}-{:016x}.json",
        chrono::Utc::now().timestamp_micros(),
        rand::random::<u64>()
    );
    temp.persist_noclobber(dir.join(name)).map_err(err)?;
    std::fs::File::open(&dir)
        .and_then(|f| f.sync_all())
        .map_err(err)?;
    Ok(())
}

pub(super) fn latest(
    service: &Service,
    state: &Path,
    cfg: &crate::settings::MachineConfig,
    id: &ReviewedBatchStatusArgs,
) -> serde_json::Value {
    let read = || -> Result<Option<serde_json::Value>, String> {
        let entries = match std::fs::read_dir(directory(state, id)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_type().map_err(|e| e.to_string())?.is_file()
                && entry.path().extension().is_some_and(|ext| ext == "json")
            {
                paths.push(entry.path());
            }
        }
        paths.sort();
        let Some(path) = paths.last() else {
            return Ok(None);
        };
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let bytes = std::fs::read(artifact_path(state, &id.safe, id.safe_tx_hash))
            .map_err(|e| e.to_string())?;
        let saved: SavedArtifact = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        validate_saved_artifact(&saved, id)?;
        if value["safe"] != id.safe
            || value["safe_address"] != serde_json::json!(id.expected_safe)
            || value["chain_id"] != id.expected_chain_id
            || value["safe_tx_hash"] != serde_json::json!(id.safe_tx_hash)
            || value["artifact_hash"] != serde_json::json!(keccak256(&bytes))
            || value["rootfile_hash"] != serde_json::json!(saved.binding.file_hash)
        {
            return Err("Saved simulation belongs to a different review".into());
        }
        if value["schema_version"] != 1
            || !matches!(
                value["status"].as_str(),
                Some("verified" | "unverified" | "failed")
            )
        {
            return Err("Saved simulation format is unavailable".into());
        }
        if value["status"] == "verified"
            && (value["block_number"].as_u64().is_none()
                || value["block_hash"]
                    .as_str()
                    .and_then(|s| s.parse::<B256>().ok())
                    .is_none()
                || value["calls_executed"].as_u64()
                    != Some(saved.binding.preimage.calls.len() as u64)
                || value["checks_total"]
                    .as_u64()
                    .is_none_or(|count| count == 0)
                || value["checks_passed"] != value["checks_total"]
                || value["module_enabled"] != true)
        {
            return Err(
                "Saved simulation has no complete execution and postcondition evidence".into(),
            );
        }
        if value["context_hash"]
            != serde_json::json!(
                context_hash(
                    &service.settings(),
                    cfg,
                    &service
                        .inner
                        .packages
                        .list(&id.safe)
                        .map_err(|e| e.to_string())?,
                    service.signer_operator()
                )
                .map_err(|e| e.message.to_string())?
            )
        {
            value["status"] = serde_json::json!("unverified");
            value["reason"] = serde_json::json!(
                "Setup inputs changed since this simulation. Retry the exact saved batch."
            );
        }
        value["historical"] = serde_json::json!(true);
        Ok(Some(value))
    };
    match read() {
        Ok(Some(value)) => value,
        Ok(None) => serde_json::Value::Null,
        Err(reason) => serde_json::json!({"status":"unverified","reason":reason}),
    }
}

impl Service {
    pub(crate) async fn simulate_reviewed_setup_batch(
        &self,
        id: ReviewedBatchStatusArgs,
    ) -> Result<serde_json::Value, McpError> {
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        let settings = self.settings();
        let cfg = self.machine_cfg(&id.safe)?;
        let path = artifact_path(&settings.state_dir(), &id.safe, id.safe_tx_hash);
        let original = std::fs::read(&path).map_err(err)?;
        let saved: SavedArtifact = serde_json::from_slice(&original).map_err(err)?;
        validate_saved_artifact(&saved, &id).map_err(err)?;
        let b = &saved.binding;
        validate_identity(
            b,
            &id.safe,
            &cfg.chain,
            crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown setup chain"))?,
            cfg.safe,
            cfg.module,
        )
        .map_err(err)?;
        if !initial_artifact(&saved)? {
            return Err(err("This artifact is not an initial setup review"));
        }
        let rootfile = b.rootfile.canonicalize().map_err(err)?;
        if rootfile != b.rootfile
            || !rootfile.starts_with(
                settings
                    .state_dir()
                    .join("calibers")
                    .canonicalize()
                    .map_err(err)?,
            )
            || keccak256(std::fs::read(&rootfile).map_err(err)?) != b.file_hash
        {
            return Err(err("Reviewed rootfile bytes or location changed"));
        }
        let lib = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(rootfile.clone()),
        )
        .await
        .map_err(err)?;
        if lib.root() != b.root {
            return Err(err(
                "Saved instruction library differs from the reviewed root",
            ));
        }
        let batch: TxBuilderBatch = serde_json::from_str(&saved.tx_builder_json).map_err(err)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        if provider.get_chain_id().await.map_err(err)? != id.expected_chain_id {
            return Err(err("RPC chain differs from this review"));
        }
        if !reviewed_nonce_matches(provider, &b.preimage).await? {
            return Err(err(
                "The reviewed nonce is no longer current. Check exact execution instead of replaying this batch.",
            ));
        }
        let installed = self.inner.packages.list(&id.safe).map_err(err)?;
        let initial_context = context_hash(&settings, &cfg, &installed, self.signer_operator())?;
        let body: serde_json::Value = serde_json::from_str(&saved.body).map_err(err)?;
        let installed: Vec<_> = if let Some(packages) = body["effect_review"]["packages"].as_array()
        {
            let mut selected = Vec::new();
            for expected in packages {
                let package = installed.iter().find(|p| expected["id"] == p.package_id && expected["version"] == p.version)
                    .ok_or_else(|| err("Reviewed package versions are no longer installed. Restore them before retrying this review."))?;
                selected.push(package.clone());
            }
            selected
        } else {
            installed
        };
        let mut requirements = crate::setup::requirements::derive(
            &id.safe,
            &cfg,
            &lib,
            &settings,
            self.signer_operator(),
        );
        let registry = crate::bridges::selection::BridgeScope::read(
            provider, &cfg.chain, cfg.module, &installed,
        )
        .await;
        let tokens = crate::setup::requirements::intended_tokens(
            crate::instructions::feed_required_tokens(lib.iter()),
            &installed,
            id.expected_chain_id,
            &registry,
        );
        requirements.extend(crate::setup::requirements::derive_declared(
            id.expected_chain_id,
            &installed,
            Some(&tokens),
            &registry,
        ));
        crate::setup::requirements::drop_inferred_routes_that_are_declared(&mut requirements);
        requirements.extend(crate::setup::requirements::derive_bridge_recipients(
            &cfg,
            &settings,
            &installed,
            id.expected_chain_id,
            &requirements,
            &registry,
        ));
        let mut result = serde_json::json!({
            "schema_version":1,"safe":id.safe,"safe_address":id.expected_safe,"chain_id":id.expected_chain_id,"safe_tx_hash":id.safe_tx_hash,
            "artifact_hash":keccak256(&original),"rootfile_hash":b.file_hash,"context_hash":initial_context,
            "reviewed_nonce":b.preimage.nonce,"observed_at":chrono::Utc::now().to_rfc3339(),
            "status":"unverified","historical":true,"simulation_kind":"sequential_calls_as_safe","reason":null,"block_number":null,"block_hash":null,"calls_executed":0,"checks":[],
            "requirements_scope":if body["effect_review"]["packages"].is_array() { "Current setup requirements for the exact saved root and saved package versions." } else { "Current setup requirements for the exact saved root and current installed packages; this older review has no saved package-version snapshot." },
            "scope":"Sequential calls on a local fork at the recorded source block, not atomic Safe execution, current readiness, or proof of owner execution."
        });
        match SafeForkSession::acquire(&settings, &pipeline.forks, &cfg.chain, cfg.safe).await {
            Err(reason) => result["reason"] = serde_json::json!(reason),
            Ok(session) => {
                let run = async {
                    let mut forked = settings.clone();
                    forked.rpc_urls.insert(cfg.chain.clone(), crate::settings::Endpoints::One(session.url().into()));
                    let fork_providers = crate::chain::Providers::from_settings(&forked).await.map_err(|e| e.to_string())?;
                    let fork = fork_providers.get(&cfg.chain).map_err(|e| e.to_string())?;
                    if fork.get_chain_id().await.map_err(|e| e.to_string())? != id.expected_chain_id
                        || !reviewed_nonce_matches(fork, &b.preimage).await.map_err(|e| e.message.to_string())? {
                        return Err("Fork chain or nonce differs from the reviewed transaction".into());
                    }
                    let block = fork.get_block_by_number(alloy::eips::BlockNumberOrTag::Latest).await.map_err(|e| e.to_string())?.ok_or("Fork block unavailable")?;
                    let canonical = provider.get_block_by_number(block.header.inner.number.into()).await.map_err(|e| e.to_string())?.ok_or("Source block unavailable")?;
                    if canonical.header.hash != block.header.hash { return Err("Fork block does not match the source chain".into()); }
                    result["block_number"] = serde_json::json!(block.header.inner.number);
                    result["block_hash"] = serde_json::json!(block.header.hash);
                    match session.apply(&batch, 0).await {
                        Err(ApplyFailure::Reverted { call_index, decoded, .. }) => {
                            result["status"] = serde_json::json!("failed");
                            result["calls_executed"] = serde_json::json!(call_index.saturating_sub(1));
                            return Err(format!("Saved call #{call_index} reverted: {decoded}"));
                        }
                        Err(ApplyFailure::Infra(reason)) => { result["calls_executed"] = serde_json::Value::Null; return Err(reason); },
                        Ok(count) => result["calls_executed"] = serde_json::json!(count),
                    }
                    let checks = crate::setup::probe::run_checks(&fork_providers, &forked, &id.safe, &cfg, &lib, &requirements).await;
                    let enabled = crate::chain::module::ISafe::new(cfg.safe, fork).isModuleEnabled(cfg.module).call().await.map_err(|e| e.to_string())?;
                    // Advisory checks (Safe health) are reported in `checks` but never
                    // scored, so a missing one cannot turn a reviewed batch "unverified".
                    let (passed, scored) = crate::setup::postcondition_tally(&checks);
                    result["checks_passed"] = serde_json::json!(passed + usize::from(enabled));
                    result["checks_total"] = serde_json::json!(scored + 1);
                    result["module_enabled"] = serde_json::json!(enabled);
                    result["checks"] = serde_json::to_value(&checks).map_err(|e| e.to_string())?;
                    if !enabled || passed != scored { return Err("The exact calls executed, but current setup postconditions are missing or unverified. Review the check results.".into()); }
                    result["status"] = serde_json::json!("verified");
                    Ok::<(), String>(())
                }.await;
                session.teardown().await;
                if let Err(reason) = run {
                    result["reason"] = serde_json::json!(reason);
                }
            }
        }
        if std::fs::read(&path).map_err(err)? != original
            || keccak256(std::fs::read(&rootfile).map_err(err)?) != b.file_hash
            || context_hash(
                &self.settings(),
                &self.machine_cfg(&id.safe)?,
                &self.inner.packages.list(&id.safe).map_err(err)?,
                self.signer_operator(),
            )? != initial_context
            || self.settings().state_dir() != settings.state_dir()
        {
            return Err(err(
                "Review or configuration changed during simulation; no evidence saved",
            ));
        }
        if !reviewed_nonce_matches(provider, &b.preimage).await? {
            result["status"] = serde_json::json!("unverified");
            result["reason"] = serde_json::json!(
                "Safe nonce changed during simulation. Check exact execution; keep the original review."
            );
        }
        if let Some(number) = result["block_number"].as_u64() {
            let canonical = provider
                .get_block_by_number(number.into())
                .await
                .map_err(err)?;
            if canonical
                .is_none_or(|block| result["block_hash"] != serde_json::json!(block.header.hash))
            {
                result["status"] = serde_json::json!("unverified");
                result["reason"] = serde_json::json!(
                    "Source block changed during simulation. Retry the original review."
                );
            }
        }
        // An unverified run says why and what to do, typed.
        if result["status"] == "unverified"
            && let Some(reason) = result["reason"].as_str()
        {
            result["unverified"] = serde_json::json!(crate::onboard::review::sim_unverified(
                &format!("NOT verified ({reason})")
            ));
        }
        append_evidence(&settings.state_dir(), &id, &result)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_fixture(service: &Service) -> (ReviewedBatchStatusArgs, Vec<u8>, serde_json::Value) {
        let settings = service.settings();
        let cfg = service.machine_cfg("demo").unwrap();
        let preimage = BatchPreimage {
            safe: cfg.safe,
            chain_id: 1,
            nonce: 2,
            calls: vec![ShownCall {
                value: alloy::primitives::U256::ZERO,
                to: cfg.module,
                data: "0x12345678".into(),
            }],
            value_route: false,
        };
        let digest = crate::onboard::batch_show::digest(&preimage).unwrap();
        let id = ReviewedBatchStatusArgs {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            safe_tx_hash: digest,
        };
        let tx = serde_json::json!({"chainId":"1","transactions":[{"to":cfg.module,"value":"0","data":"0x12345678"}]});
        let binding = Binding {
            machine: "demo".into(),
            chain: cfg.chain.clone(),
            chain_id: 1,
            safe: cfg.safe,
            module: cfg.module,
            rootfile: settings.state_dir().join("calibers/test.toml"),
            file_hash: B256::repeat_byte(5),
            root: B256::repeat_byte(6),
            from_block: 0,
            preimage,
            previous: None,
            finalized: false,
            kind: ReviewKind::Root,
            settings: None,
        };
        let body = serde_json::to_string(&serde_json::json!({"reviewed_batch":{
            "safe":"demo","expected_safe":cfg.safe,"expected_chain_id":1,"safe_tx_hash":digest},
            "tx_builder_json":tx,"installs_root":true,"sim":"NOT verified: original attempt"}))
        .unwrap();
        let saved = SavedArtifact {
            binding,
            body,
            tx_builder_json: serde_json::to_string(&tx).unwrap(),
        };
        validate_saved_artifact(&saved, &id).unwrap();
        let original = serde_json::to_vec(&saved).unwrap();
        crate::perms::write_private(
            &artifact_path(&settings.state_dir(), "demo", digest),
            &original,
        )
        .unwrap();
        let evidence = serde_json::json!({"schema_version":1,"safe":"demo","safe_address":cfg.safe,
            "chain_id":1,"safe_tx_hash":digest,"artifact_hash":keccak256(&original),"rootfile_hash":saved.binding.file_hash,
            "context_hash":context_hash(&settings, &cfg, &service.inner.packages.list("demo").unwrap(), service.signer_operator()).unwrap(),
            "status":"verified","block_number":100,"block_hash":B256::repeat_byte(7),
            "calls_executed":1,"checks_total":2,"checks_passed":2,"module_enabled":true});
        (id, original, evidence)
    }

    #[tokio::test]
    async fn history_is_separate_and_global_input_changes_invalidate_its_use() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let (id, original, evidence) = saved_fixture(&service);
        let cfg = service.machine_cfg("demo").unwrap();
        append_evidence(dir.path(), &id, &evidence).unwrap();
        let first = latest(&service, dir.path(), &cfg, &id);
        assert_eq!(first["status"], "verified");
        assert_eq!(first["historical"], true);
        // Another Safe can change inferred bridge recipients. Bind the entire
        // settings snapshot, not just this Safe's MachineConfig.
        let mut changed = service.settings();
        let mut other = cfg.clone();
        other.safe = Address::repeat_byte(9);
        changed.machines.insert("another-safe".into(), other);
        *service.inner.settings.write().unwrap() = changed;
        assert_eq!(
            latest(&service, dir.path(), &cfg, &id)["status"],
            "unverified"
        );
        assert_eq!(
            std::fs::read(artifact_path(dir.path(), "demo", id.safe_tx_hash)).unwrap(),
            original
        );
        let records: Vec<_> = std::fs::read_dir(directory(dir.path(), &id))
            .unwrap()
            .collect();
        assert_eq!(records.len(), 1);
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(records[0].as_ref().unwrap().path()).unwrap())
                .unwrap();
        assert_eq!(
            stored["status"], "verified",
            "history itself is never rewritten"
        );
    }

    #[tokio::test]
    async fn history_rejects_mismatched_identity_and_incomplete_verified_records() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let (id, original, evidence) = saved_fixture(&service);
        let cfg = service.machine_cfg("demo").unwrap();
        for field in [
            "safe",
            "safe_address",
            "chain_id",
            "safe_tx_hash",
            "artifact_hash",
            "rootfile_hash",
            "checks_total",
            "block_hash",
        ] {
            let mut bad = evidence.clone();
            bad[field] = serde_json::Value::Null;
            append_evidence(dir.path(), &id, &bad).unwrap();
            assert_eq!(
                latest(&service, dir.path(), &cfg, &id)["status"],
                "unverified",
                "{field}"
            );
        }
        let mut failed = evidence.clone();
        failed["status"] = serde_json::json!("failed");
        failed["reason"] = serde_json::json!("exact call reverted");
        append_evidence(dir.path(), &id, &failed).unwrap();
        assert_eq!(latest(&service, dir.path(), &cfg, &id)["status"], "failed");
        assert_eq!(
            std::fs::read(artifact_path(dir.path(), "demo", id.safe_tx_hash)).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn a_foreign_simulation_request_cannot_change_the_saved_review() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let (mut id, original, _) = saved_fixture(&service);
        let digest = id.safe_tx_hash;
        id.expected_safe = Address::repeat_byte(9);
        assert!(service.simulate_reviewed_setup_batch(id).await.is_err());
        assert_eq!(
            std::fs::read(artifact_path(dir.path(), "demo", digest)).unwrap(),
            original
        );
        assert!(!dir.path().join("onboarding-reviewed-simulations").exists());
    }
}
