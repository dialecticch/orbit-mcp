//! Generic owner changes in the reviewed-batch store.
//!
//! `propose_owner_change` registers its batch here, as the same
//! [`SavedArtifact`] every setup and root-update review uses, with
//! [`ReviewKind::OwnerChange`] on its binding. It is saved only at its
//! immutable, digest-named artifact path: it never takes the finalization
//! pointer a pending setup owns, installs no root, and nothing may finalize
//! or activate it. `get_reviewed_batch_status` reads it by the same identity
//! as every other review.
use super::*;

/// This path's own refusal voice. Shadows `finalize_setup::err` (glob
/// import): an owner change is not a setup, and its errors never say
/// "Setup finalization".
fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(
        crate::redact::url(&format!("Owner change review: {e}")),
        None,
    )
}

/// Errors from the shared observation helpers carry the setup prefix; an
/// owner change re-voices them with its own, keeping the rest verbatim.
fn revoice(e: McpError) -> McpError {
    match e.message.strip_prefix("Setup finalization: ") {
        Some(rest) => err(rest),
        None => e,
    }
}

const DIFFERENT_REVIEW: &str =
    "this exact transaction is already saved as a different review; its original was kept.";
const UNREADABLE: &str = "the saved review for this exact transaction is unreadable. It was left as it is; nothing was replaced.";

/// `Some(kind)` when `bytes` is a saved review at all, whatever its kind.
fn saved_kind(bytes: &[u8]) -> Option<ReviewKind> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let binding = v.get("binding")?;
    Some(match binding.get("kind") {
        None => ReviewKind::Root,
        Some(kind) => serde_json::from_value(kind.clone()).ok()?,
    })
}

/// The identity a caller passes back to `get_reviewed_batch_status`.
fn identity(machine: &str, b: &Binding, digest: B256) -> ReviewedBatchStatusArgs {
    ReviewedBatchStatusArgs {
        safe: machine.into(),
        expected_safe: b.safe,
        expected_chain_id: b.chain_id,
        safe_tx_hash: digest,
    }
}

/// An owner change's immutable artifact, when `args` names one. `None` for
/// a missing artifact or a review of any other kind, so the caller keeps its
/// own refusal for those.
pub(super) fn saved_status_binding(
    state: &Path,
    cfg: &crate::settings::MachineConfig,
    args: &ReviewedBatchStatusArgs,
) -> Result<Option<(Binding, PathBuf, Vec<u8>)>, McpError> {
    let path = artifact_path(state, &args.safe, args.safe_tx_hash);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(None),
    };
    // Only a file that says it is an owner change is this path's to judge.
    // Anything else, unreadable files included, is left to the existing
    // setup path, which keeps its exact behaviour for them.
    if saved_kind(&bytes) != Some(ReviewKind::OwnerChange) {
        return Ok(None);
    }
    let saved: SavedArtifact = serde_json::from_slice(&bytes).map_err(|_| err(UNREADABLE))?;
    validate_saved_artifact(&saved, args).map_err(err)?;
    validate_identity(
        &saved.binding,
        &args.safe,
        &cfg.chain,
        crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown configured chain"))?,
        cfg.safe,
        cfg.module,
    )
    .map_err(err)?;
    Ok(Some((saved.binding, path, bytes)))
}

/// What the store needs to register one owner change.
pub(crate) struct OwnerChangeReview<'a> {
    pub machine: &'a str,
    pub cfg: &'a crate::settings::MachineConfig,
    pub chain_id: u64,
    /// The Safe nonce the owners will sign for.
    pub nonce: u64,
    /// The block the review was taken at: execution is looked for from here.
    pub from_block: u64,
    /// The exact Transaction Builder batch the owners import.
    pub tx_builder_json: serde_json::Value,
    /// Everything else the review shows (the change, the simulation, the
    /// note). Saved verbatim with the batch.
    pub fields: serde_json::Map<String, serde_json::Value>,
}

impl Service {
    /// Register a simulated owner change. Returns the saved review body and
    /// whether this call created it: the same change for the same Safe nonce
    /// is one review, and asking again returns the original, never a
    /// replacement.
    pub(crate) fn register_owner_change(
        &self,
        review: OwnerChangeReview<'_>,
    ) -> Result<(serde_json::Value, bool), McpError> {
        let calls = review.tx_builder_json["transactions"]
            .as_array()
            .ok_or_else(|| err("batch calls absent"))?
            .iter()
            .map(|v| {
                if v["value"].as_str() != Some("0") {
                    return Err(err("nonzero configuration call"));
                }
                Ok(ShownCall {
                    value: U256::ZERO,
                    to: v["to"]
                        .as_str()
                        .ok_or_else(|| err("call target absent"))?
                        .parse()
                        .map_err(err)?,
                    data: v["data"]
                        .as_str()
                        .ok_or_else(|| err("call data absent"))?
                        .to_string(),
                })
            })
            .collect::<Result<Vec<_>, McpError>>()?;
        let binding = Binding {
            machine: review.machine.into(),
            chain: review.cfg.chain.clone(),
            chain_id: review.chain_id,
            safe: review.cfg.safe,
            module: review.cfg.module,
            rootfile: PathBuf::new(),
            file_hash: B256::ZERO,
            root: B256::ZERO,
            from_block: review.from_block,
            preimage: BatchPreimage {
                safe: review.cfg.safe,
                chain_id: review.chain_id,
                nonce: review.nonce,
                calls,
                value_route: false,
            },
            previous: None,
            finalized: false,
            kind: ReviewKind::OwnerChange,
            settings: None,
        };
        let digest = crate::onboard::batch_show::digest(&binding.preimage).map_err(err)?;
        let id = identity(review.machine, &binding, digest);
        let mut body = review.fields;
        body.insert(
            "reviewed_batch".into(),
            serde_json::json!({"safe":id.safe,"expected_safe":id.expected_safe,"expected_chain_id":id.expected_chain_id,"safe_tx_hash":id.safe_tx_hash}),
        );
        body.insert("tx_builder_json".into(), review.tx_builder_json);
        let body = serde_json::to_string(&body).map_err(err)?;
        let fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(&body).map_err(err)?;
        let tx_builder_json = fields
            .get("tx_builder_json")
            .ok_or_else(|| err("Executable batch bytes missing"))?
            .get()
            .to_owned();
        let saved = SavedArtifact {
            binding,
            body,
            tx_builder_json,
        };
        validate_saved_artifact(&saved, &id).map_err(err)?;
        let path = artifact_path(&self.settings().state_dir(), review.machine, digest);
        let prior = |bytes: &[u8]| -> Result<(serde_json::Value, bool), McpError> {
            match saved_kind(bytes) {
                Some(ReviewKind::OwnerChange) => {}
                Some(_) => return Err(err(DIFFERENT_REVIEW)),
                None => return Err(err(UNREADABLE)),
            }
            let prior: SavedArtifact =
                serde_json::from_slice(bytes).map_err(|_| err(UNREADABLE))?;
            validate_saved_artifact(&prior, &id).map_err(err)?;
            Ok((
                serde_json::from_str(&prior.body).map_err(|_| err(UNREADABLE))?,
                false,
            ))
        };
        match std::fs::read(&path) {
            Ok(existing) => return prior(&existing),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
        use std::io::Write;
        let parent = path
            .parent()
            .ok_or_else(|| err("Missing artifact directory"))?;
        std::fs::create_dir_all(parent).map_err(err)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(err)?;
        temp.write_all(&serde_json::to_vec(&saved).map_err(err)?)
            .map_err(err)?;
        temp.as_file().sync_all().map_err(err)?;
        match temp.persist_noclobber(&path) {
            Ok(_) => {
                std::fs::File::open(parent)
                    .and_then(|f| f.sync_all())
                    .map_err(err)?;
                Ok((serde_json::from_str(&saved.body).map_err(err)?, true))
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                prior(&std::fs::read(&path).map_err(err)?)
            }
            Err(e) => Err(err(e)),
        }
    }

    /// `get_reviewed_batch_status` for an owner change: the exact Safe
    /// transaction's outcome, read the same way as every other review. There
    /// is no root to compare and nothing to activate locally.
    pub(super) async fn owner_change_status(
        &self,
        b: Binding,
        path: PathBuf,
        bytes: Vec<u8>,
        args: &ReviewedBatchStatusArgs,
    ) -> Result<serde_json::Value, McpError> {
        let saved: SavedArtifact = serde_json::from_slice(&bytes).map_err(|_| err(UNREADABLE))?;
        let body: serde_json::Value =
            serde_json::from_str(&saved.body).map_err(|_| err(UNREADABLE))?;
        let providers = self.providers();
        let provider = providers.get(&b.chain).map_err(err)?;
        if provider.get_chain_id().await.map_err(err)? != b.chain_id {
            return Err(err("RPC chain identity changed"));
        }
        let observed = observe_owner_outcome(
            provider,
            providers.endpoints(&b.chain).unwrap_or_default(),
            &b.preimage,
            b.from_block,
        )
        .await
        .map_err(revoice)?;
        if let Some(why) = observed.why() {
            return Err(err(why));
        }
        let nonce_state = nonce_state(
            &observed,
            safe_nonce_at(provider, b.preimage.safe, None)
                .await
                .map_err(revoice)?,
            b.preimage.nonce,
        );
        if std::fs::read(&path).map_err(err)? != bytes {
            return Err(err("Review changed during execution check; retry"));
        }
        let status = match &observed {
            Observed::Pending => "awaiting owner signatures",
            other => owner_batch_settled_status(other),
        };
        Ok(serde_json::json!({
            "safe":args.safe,"safe_address":b.safe,"module":b.module,"chain":b.chain,"chain_id":b.chain_id,
            "safe_tx_hash":args.safe_tx_hash,"kind":"owner_change","change":body["change"],"note":body["note"],
            "reviewed_nonce":b.preimage.nonce,"nonce_state":nonce_state,"nonce_matches":nonce_matches_alias(nonce_state),"simulation":body["simulation"],
            "execution_status":reviewed_execution_status(&observed),"execution":observed.execution(),"status":status,
            "next":match &observed {
                Observed::Executed(_) => "This change ran on chain. Nothing else is needed.",
                Observed::Reverted(_) => "This batch ran and reverted. Inspect the Safe transaction history; do not submit another transaction automatically.",
                Observed::NeverRan => "Safe nonce advanced without this exact execution being observed. Inspect the Safe transaction history; do not submit another transaction automatically.",
                _ => "Waiting for you to approve and execute this change in your Safe app. Check this same review again afterwards.",
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFFERENT: &str = "Owner change review: this exact transaction is already saved as a different review; its original was kept.";
    const CORRUPT: &str = "Owner change review: the saved review for this exact transaction is unreadable. It was left as it is; nothing was replaced.";

    /// The offline demo Safe (mainnet, dead RPC), an `addOperator` batch at
    /// nonce 7, and the identity it is registered under.
    fn change(
        svc: &Service,
    ) -> (
        crate::settings::MachineConfig,
        serde_json::Value,
        ReviewedBatchStatusArgs,
    ) {
        let cfg = svc.machine_cfg("demo").unwrap();
        let call = makinax::ext::encode_owner_call(
            cfg.module,
            "addOperator(address)",
            &[format!("{:?}", Address::repeat_byte(0x24))],
        )
        .unwrap();
        let (batch, _) = crate::owner_tx::build_batch("t", "t", 1, cfg.safe, 0, &[call]).unwrap();
        let tx = serde_json::to_value(&batch).unwrap();
        let preimage = BatchPreimage {
            safe: cfg.safe,
            chain_id: 1,
            nonce: 7,
            calls: vec![ShownCall {
                value: U256::ZERO,
                to: cfg.module,
                data: tx["transactions"][0]["data"].as_str().unwrap().into(),
            }],
            value_route: false,
        };
        let id = ReviewedBatchStatusArgs {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            safe_tx_hash: crate::onboard::batch_show::digest(&preimage).unwrap(),
        };
        (cfg, tx, id)
    }

    fn register(
        svc: &Service,
        cfg: &crate::settings::MachineConfig,
        tx: &serde_json::Value,
    ) -> Result<(serde_json::Value, bool), McpError> {
        svc.register_owner_change(OwnerChangeReview {
            machine: "demo",
            cfg,
            chain_id: 1,
            nonce: 7,
            from_block: 1,
            tx_builder_json: tx.clone(),
            fields: serde_json::Map::new(),
        })
    }

    /// A root review saved at `id`'s digest path (same preimage).
    fn root_artifact(svc: &Service, id: &ReviewedBatchStatusArgs) -> Vec<u8> {
        let (cfg, tx, _) = change(svc);
        let saved = SavedArtifact {
            binding: Binding {
                machine: "demo".into(),
                chain: cfg.chain.clone(),
                chain_id: 1,
                safe: cfg.safe,
                module: cfg.module,
                rootfile: "/tmp/calibers/x.toml".into(),
                file_hash: B256::repeat_byte(3),
                root: B256::repeat_byte(4),
                from_block: 1,
                preimage: BatchPreimage {
                    safe: cfg.safe,
                    chain_id: 1,
                    nonce: 7,
                    calls: vec![ShownCall {
                        value: U256::ZERO,
                        to: cfg.module,
                        data: tx["transactions"][0]["data"].as_str().unwrap().into(),
                    }],
                    value_route: false,
                },
                previous: None,
                finalized: false,
                settings: None,
                kind: ReviewKind::Root,
            },
            body: serde_json::to_string(&serde_json::json!({"reviewed_batch":{"safe":"demo","expected_safe":id.expected_safe,"expected_chain_id":1,"safe_tx_hash":id.safe_tx_hash},"tx_builder_json":tx,"installs_root":true})).unwrap(),
            tx_builder_json: serde_json::to_string(&tx).unwrap(),
        };
        let bytes = serde_json::to_vec(&saved).unwrap();
        let path = artifact_path(&svc.settings().state_dir(), "demo", id.safe_tx_hash);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        bytes
    }

    /// A Safe that went through setup always has a pointer. Stale, corrupt or naming another
    /// digest, it never blocks an owner change looked up by its own digest.
    #[tokio::test]
    async fn an_owner_change_is_found_past_any_setup_pointer_and_setup_lookups_are_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, tx, id) = change(&svc);
        let (_, created) = register(&svc, &cfg, &tx).unwrap();
        assert!(created);
        let state = svc.settings().state_dir();
        let pointer = binding_path(&state, "demo");
        let found = || {
            let (b, path, _) = read_status_binding(&state, &cfg, &id).unwrap();
            assert_eq!(b.kind, ReviewKind::OwnerChange);
            assert_eq!(path, artifact_path(&state, "demo", id.safe_tx_hash));
        };
        // No pointer.
        found();
        // A corrupt pointer.
        crate::perms::write_private(&pointer, b"{").unwrap();
        found();
        // A stale pointer for a different Safe.
        let mut stale = super::super::tests::binding_for_tests();
        crate::perms::write_private(&pointer, &serde_json::to_vec(&stale).unwrap()).unwrap();
        found();
        // A valid setup pointer of this Safe, for another digest.
        stale.machine = "demo".into();
        stale.chain = cfg.chain.clone();
        stale.chain_id = 1;
        stale.safe = cfg.safe;
        stale.module = cfg.module;
        stale.preimage.safe = cfg.safe;
        stale.preimage.chain_id = 1;
        crate::perms::write_private(&pointer, &serde_json::to_vec(&stale).unwrap()).unwrap();
        found();

        // The setup path keeps its exact behaviour for its own digest...
        let setup_id = ReviewedBatchStatusArgs {
            safe_tx_hash: crate::onboard::batch_show::digest(&stale.preimage).unwrap(),
            ..ReviewedBatchStatusArgs {
                safe: "demo".into(),
                expected_safe: cfg.safe,
                expected_chain_id: 1,
                safe_tx_hash: B256::ZERO,
            }
        };
        let (b, path, _) = read_status_binding(&state, &cfg, &setup_id).unwrap();
        assert_eq!(b.kind, ReviewKind::Root);
        assert_eq!(path, pointer);
        // ...and its exact refusals.
        crate::perms::write_private(&pointer, b"{").unwrap();
        let e = read_status_binding(&state, &cfg, &setup_id).unwrap_err();
        assert_eq!(
            e.message,
            "Setup finalization: Exact reviewed batch binding is invalid"
        );
        std::fs::remove_file(&pointer).unwrap();
        let e = read_status_binding(&state, &cfg, &setup_id).unwrap_err();
        assert_eq!(
            e.message,
            "Setup finalization: Exact reviewed batch binding is unavailable; recover the reviewed artifact"
        );
    }

    /// The status path speaks as an owner change, never as setup finalization.
    #[tokio::test]
    async fn owner_change_status_errors_are_not_setup_errors() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, tx, id) = change(&svc);
        register(&svc, &cfg, &tx).unwrap();
        let e = svc.reviewed_batch_status(id).await.unwrap_err();
        assert!(
            e.message.starts_with("Owner change review: "),
            "{}",
            e.message
        );
        assert!(!e.message.contains("Setup finalization"), "{}", e.message);
    }

    #[tokio::test]
    async fn a_digest_saved_as_a_root_review_is_never_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, tx, id) = change(&svc);
        let original = root_artifact(&svc, &id);
        let state = svc.settings().state_dir();
        assert!(saved_status_binding(&state, &cfg, &id).unwrap().is_none());
        assert_eq!(register(&svc, &cfg, &tx).unwrap_err().message, DIFFERENT);
        assert_eq!(
            std::fs::read(artifact_path(&state, "demo", id.safe_tx_hash)).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn an_unreadable_owner_change_review_says_so_and_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, tx, id) = change(&svc);
        let state = svc.settings().state_dir();
        let path = artifact_path(&state, "demo", id.safe_tx_hash);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = br#"{"binding":{"kind":"owner_change"}}"#;
        std::fs::write(&path, broken).unwrap();
        assert_eq!(
            saved_status_binding(&state, &cfg, &id).unwrap_err().message,
            CORRUPT
        );
        assert_eq!(register(&svc, &cfg, &tx).unwrap_err().message, CORRUPT);
        assert_eq!(std::fs::read(&path).unwrap(), broken);
        // Not JSON at all: not claimed here; the setup path judges it.
        std::fs::write(&path, b"{").unwrap();
        assert!(saved_status_binding(&state, &cfg, &id).unwrap().is_none());
        assert_eq!(register(&svc, &cfg, &tx).unwrap_err().message, CORRUPT);
    }

    #[tokio::test]
    async fn reviewed_target_resolves_every_store_by_digest_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, tx, id) = change(&svc);
        register(&svc, &cfg, &tx).unwrap();
        let t = svc.reviewed_target("demo", id.safe_tx_hash).unwrap();
        assert_eq!(t.kind, ReviewedKind::OwnerChange);
        assert_eq!((t.safe, t.chain_id, t.preimage.nonce), (cfg.safe, 1, 7));
        assert!(t.tx_builder_json.is_some());

        // An unreviewed digest is refused; nothing is generated.
        let e = svc
            .reviewed_target("demo", B256::repeat_byte(9))
            .unwrap_err();
        assert!(e.message.contains("no reviewed change"), "{}", e.message);

        let state = svc.settings().state_dir();
        let batch_for = |byte: u8| {
            let call = makinax::ext::encode_owner_call(
                cfg.module,
                "addOperator(address)",
                &[format!("{:?}", Address::repeat_byte(byte))],
            )
            .unwrap();
            crate::owner_tx::build_batch("t", "t", 1, cfg.safe, 0, &[call])
                .unwrap()
                .0
        };
        // Core HYPE top-up artifact, nonce 8.
        let batch = batch_for(0x31);
        let preimage =
            crate::owner::core_hype_top_up::preimage_from_batch(cfg.safe, 1, 8, &batch).unwrap();
        let digest = crate::onboard::batch_show::digest(&preimage).unwrap();
        crate::owner::core_hype_top_up::save(
            &state,
            &crate::owner::core_hype_top_up::Artifact {
                machine: "demo".into(),
                chain: cfg.chain.clone(),
                chain_id: 1,
                safe: cfg.safe,
                amount_base_units: U256::ZERO,
                unwrap_base_units: U256::ZERO,
                before_core_hype_units: None,
                preimage,
                safe_tx_hash: digest,
                tx_builder_json: serde_json::to_string(&batch).unwrap(),
                from_block: 1,
                created_at_ms: 1,
                simulation: "fixture".into(),
            },
        )
        .unwrap();
        assert_eq!(
            svc.reviewed_target("demo", digest).unwrap().kind,
            ReviewedKind::CoreHypeTopUp
        );
        // Hyperliquid signer artifact, nonce 9.
        let batch = batch_for(0x32);
        let preimage =
            crate::owner::core_hype_top_up::preimage_from_batch(cfg.safe, 1, 9, &batch).unwrap();
        let digest = crate::onboard::batch_show::digest(&preimage).unwrap();
        crate::owner::hyperliquid_signer::save(
            &state,
            &crate::owner::hyperliquid_signer::Artifact {
                machine: "demo".into(),
                chain: cfg.chain.clone(),
                chain_id: 1,
                safe: cfg.safe,
                signers: vec![],
                preimage,
                safe_tx_hash: digest,
                tx_builder_json: serde_json::to_string(&batch).unwrap(),
                from_block: 1,
                created_at_ms: 1,
                simulation: "fixture".into(),
                replaces: None,
                after_decline: false,
                resumes_line: false,
            },
        )
        .unwrap();
        let t = svc.reviewed_target("demo", digest).unwrap();
        assert_eq!(t.kind, ReviewedKind::HyperliquidSigner);
        assert_eq!(t.preimage.nonce, 9);

        // No binding yet: the alias names the generate step, not a guess.
        let e = svc.current_reviewed_digest("demo").unwrap_err();
        assert!(
            e.message.contains("generate_onboarding_batch"),
            "{}",
            e.message
        );
    }

    /// What `reviewed_target` cannot prove, it refuses.
    #[tokio::test]
    async fn reviewed_target_refuses_what_it_cannot_prove() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, _tx, id) = change(&svc);
        let state = svc.settings().state_dir();
        let path = artifact_path(&state, "demo", id.safe_tx_hash);
        let pointer = binding_path(&state, "demo");

        // A saved review that cannot be read says so; it never
        // turns into "no reviewed change".
        root_artifact(&svc, &id);
        let e = svc.reviewed_target("demo", id.safe_tx_hash).unwrap_err();
        assert!(!e.message.contains("no reviewed change"), "{}", e.message);

        // The pointer path resolves with its validated export bytes...
        let saved: SavedArtifact = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        crate::perms::write_private(&pointer, &serde_json::to_vec(&saved.binding).unwrap())
            .unwrap();
        let t = svc.reviewed_target("demo", id.safe_tx_hash).unwrap();
        assert_eq!(t.kind, ReviewedKind::Setup);
        assert_eq!(
            t.tx_builder_json.as_deref(),
            Some(saved.tx_builder_json.as_str())
        );
        // ...and never with bytes it did not check.
        let good = std::fs::read(&path).unwrap();
        let mut changed: SavedArtifact = serde_json::from_slice(&good).unwrap();
        changed.tx_builder_json = "{\"transactions\":[]}".into();
        std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(svc.reviewed_target("demo", id.safe_tx_hash).is_err());
        #[cfg(unix)]
        {
            let elsewhere = dir.path().join("elsewhere.json");
            std::fs::write(&elsewhere, &good).unwrap();
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
            assert!(
                svc.reviewed_target("demo", id.safe_tx_hash).is_err(),
                "a symlink is refused"
            );
        }
        std::fs::remove_file(&path).unwrap();
        let e = svc.reviewed_target("demo", id.safe_tx_hash).unwrap_err();
        assert!(!e.message.contains("no reviewed change"), "{}", e.message);
        std::fs::write(&path, &good).unwrap();
        // A finalized binding is never sent again.
        let mut done = saved.binding.clone();
        done.finalized = true;
        crate::perms::write_private(&pointer, &serde_json::to_vec(&done).unwrap()).unwrap();
        let e = svc.reviewed_target("demo", id.safe_tx_hash).unwrap_err();
        assert!(e.message.contains("already active"), "{}", e.message);
        std::fs::remove_file(&pointer).unwrap();

        let batch_for = |byte: u8| {
            let call = makinax::ext::encode_owner_call(
                cfg.module,
                "addOperator(address)",
                &[format!("{:?}", Address::repeat_byte(byte))],
            )
            .unwrap();
            crate::owner_tx::build_batch("t", "t", 1, cfg.safe, 0, &[call])
                .unwrap()
                .0
        };
        let core = |safe: Address, chain: &str, nonce: u64, byte: u8| {
            let batch = batch_for(byte);
            let preimage =
                crate::owner::core_hype_top_up::preimage_from_batch(safe, 1, nonce, &batch)
                    .unwrap();
            crate::owner::core_hype_top_up::Artifact {
                machine: "demo".into(),
                chain: chain.into(),
                chain_id: 1,
                safe: cfg.safe,
                amount_base_units: U256::ZERO,
                unwrap_base_units: U256::ZERO,
                before_core_hype_units: None,
                safe_tx_hash: crate::onboard::batch_show::digest(&preimage).unwrap(),
                preimage,
                tx_builder_json: serde_json::to_string(&batch).unwrap(),
                from_block: 1,
                created_at_ms: 1,
                simulation: "fixture".into(),
            }
        };
        // The preimage is for another Safe, though the artifact
        // names this one.
        let other = core(Address::repeat_byte(0x77), &cfg.chain, 8, 0x41);
        crate::owner::core_hype_top_up::save(&state, &other).unwrap();
        let e = svc.reviewed_target("demo", other.safe_tx_hash).unwrap_err();
        assert!(e.message.contains("no reviewed change"), "{}", e.message);
        // ...or it names another network.
        let elsewhere = core(cfg.safe, "base", 8, 0x42);
        crate::owner::core_hype_top_up::save(&state, &elsewhere).unwrap();
        let e = svc
            .reviewed_target("demo", elsewhere.safe_tx_hash)
            .unwrap_err();
        assert!(e.message.contains("no reviewed change"), "{}", e.message);

        // One digest held by two stores is refused, not guessed.
        let twice = core(cfg.safe, &cfg.chain, 9, 0x43);
        crate::owner::core_hype_top_up::save(&state, &twice).unwrap();
        assert_eq!(
            svc.reviewed_target("demo", twice.safe_tx_hash)
                .unwrap()
                .kind,
            ReviewedKind::CoreHypeTopUp
        );
        crate::owner::hyperliquid_signer::save(
            &state,
            &crate::owner::hyperliquid_signer::Artifact {
                machine: "demo".into(),
                chain: cfg.chain.clone(),
                chain_id: 1,
                safe: cfg.safe,
                signers: vec![],
                preimage: twice.preimage.clone(),
                safe_tx_hash: twice.safe_tx_hash,
                tx_builder_json: twice.tx_builder_json.clone(),
                from_block: 1,
                created_at_ms: 1,
                simulation: "fixture".into(),
                replaces: None,
                after_decline: false,
                resumes_line: false,
            },
        )
        .unwrap();
        let e = svc.reviewed_target("demo", twice.safe_tx_hash).unwrap_err();
        assert!(e.message.contains("more than one"), "{}", e.message);
    }

    /// A Core HYPE or Hyperliquid signer review is read
    /// only from a regular file in a real directory; a symlink is never followed.
    #[cfg(unix)]
    #[tokio::test]
    async fn reviewed_stores_never_follow_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let (cfg, _tx, _id) = change(&svc);
        let state = svc.settings().state_dir();
        let call = makinax::ext::encode_owner_call(
            cfg.module,
            "addOperator(address)",
            &[format!("{:?}", Address::repeat_byte(0x51))],
        )
        .unwrap();
        let batch = crate::owner_tx::build_batch("t", "t", 1, cfg.safe, 0, &[call])
            .unwrap()
            .0;
        let preimage =
            crate::owner::core_hype_top_up::preimage_from_batch(cfg.safe, 1, 8, &batch).unwrap();
        let digest = crate::onboard::batch_show::digest(&preimage).unwrap();
        let core = crate::owner::core_hype_top_up::save(
            &state,
            &crate::owner::core_hype_top_up::Artifact {
                machine: "demo".into(),
                chain: cfg.chain.clone(),
                chain_id: 1,
                safe: cfg.safe,
                amount_base_units: U256::ZERO,
                unwrap_base_units: U256::ZERO,
                before_core_hype_units: None,
                preimage: preimage.clone(),
                safe_tx_hash: digest,
                tx_builder_json: serde_json::to_string(&batch).unwrap(),
                from_block: 1,
                created_at_ms: 1,
                simulation: "fixture".into(),
            },
        )
        .unwrap();
        assert!(svc.reviewed_target("demo", digest).is_ok());
        // A symlinked file.
        let moved = dir.path().join("moved-core.json");
        std::fs::rename(&core, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &core).unwrap();
        assert!(crate::owner::core_hype_top_up::load_all(&state, "demo").is_empty());
        assert!(svc.reviewed_target("demo", digest).is_err());
        // A symlinked directory holding a regular file.
        std::fs::remove_file(&core).unwrap();
        let real = dir.path().join("moved-core-dir");
        std::fs::create_dir(&real).unwrap();
        std::fs::rename(&moved, real.join(core.file_name().unwrap())).unwrap();
        std::fs::remove_dir(core.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, core.parent().unwrap()).unwrap();
        assert!(crate::owner::core_hype_top_up::load_all(&state, "demo").is_empty());

        let signer = crate::owner::hyperliquid_signer::save(
            &state,
            &crate::owner::hyperliquid_signer::Artifact {
                machine: "demo".into(),
                chain: cfg.chain.clone(),
                chain_id: 1,
                safe: cfg.safe,
                signers: vec![],
                preimage,
                safe_tx_hash: digest,
                tx_builder_json: serde_json::to_string(&batch).unwrap(),
                from_block: 1,
                created_at_ms: 1,
                simulation: "fixture".into(),
                replaces: None,
                after_decline: false,
                resumes_line: false,
            },
        )
        .unwrap();
        assert_eq!(
            svc.reviewed_target("demo", digest).unwrap().kind,
            ReviewedKind::HyperliquidSigner
        );
        let moved = dir.path().join("moved-signer.json");
        std::fs::rename(&signer, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &signer).unwrap();
        assert!(crate::owner::hyperliquid_signer::load_all(&state, "demo").is_empty());
        assert!(svc.reviewed_target("demo", digest).is_err());
        std::fs::remove_file(&signer).unwrap();
        let real = dir.path().join("moved-signer-dir");
        std::fs::create_dir(&real).unwrap();
        std::fs::rename(&moved, real.join(signer.file_name().unwrap())).unwrap();
        std::fs::remove_dir(signer.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, signer.parent().unwrap()).unwrap();
        assert!(crate::owner::hyperliquid_signer::load_all(&state, "demo").is_empty());
    }
}
