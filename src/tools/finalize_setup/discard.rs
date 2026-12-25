//! Set aside a waiting, unexecuted first setup batch so the owner can choose again and approve once.
//!
//! The batch is unsigned and nothing on chain refers to it, so discarding it only moves the
//! review artifact out of the way: the finalization pointer and the saved artifact go to
//! `onboarding-discarded-reviews/<hex(machine)>/`, and any open signing presentation for it is
//! closed. Nothing is sent and no on-chain state changes.
//!
//! Refused when the batch could still run or may have run: it was proposed to the Safe app's
//! queue, it ran, the Safe's nonce moved and Orbit cannot tell what happened, a root is active,
//! or the review is not a first setup.
//!
//! A discarded batch can still be approved from an earlier file. Its binding stays in the
//! discarded folder and its rootfile snapshot is content-addressed and never removed, so when
//! the live root is a discarded batch's root, [`Service::finish_from_discarded_setup`] puts that
//! binding back and finishes setup from its kept snapshot.
use super::*;
use crate::tools::proposal_journal::{Remote, ReviewedAttempt, Status};

/// What the discard set aside.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Discarded {
    pub digest: B256,
    pub nonce: u64,
    /// The owner downloaded the earlier file from the owner page.
    pub exported: bool,
}

/// What the chain said, read by the caller just before the discard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum NonceState {
    /// The Safe's nonce still equals the batch's: it has not run.
    Waiting,
    /// The nonce moved and the batch can never run (another transaction took
    /// the nonce, or it ran and reverted).
    CannotRun,
    /// The nonce moved and the batch ran, or Orbit cannot tell.
    RanOrUnknown,
}

pub(super) fn refuse(code: &str, message: &str) -> McpError {
    McpError::invalid_params(
        message.to_owned(),
        Some(serde_json::json!({"code": code, "nothing_changed": true})),
    )
}

pub(crate) fn discarded_dir(state: &Path, machine: &str) -> PathBuf {
    state
        .join("onboarding-discarded-reviews")
        .join(hex::encode(machine))
}

/// The waiting first setup batch for this Safe, validated, or a plain refusal.
fn waiting_binding(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
) -> Result<(Binding, B256), McpError> {
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown setup chain"))?;
    let bytes = match std::fs::read(binding_path(state, machine)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(refuse(
                "no_waiting_setup_batch",
                "There is no setup batch waiting for this network, so there is nothing to discard.",
            ));
        }
        Err(e) => return Err(err(e)),
    };
    let binding: Binding = serde_json::from_slice(&bytes).map_err(|_| {
        refuse(
            "setup_batch_unreadable",
            "Orbit couldn't read the waiting setup batch, so it left it as it is. Nothing was changed.",
        )
    })?;
    validate_identity(
        &binding, machine, &cfg.chain, chain_id, cfg.safe, cfg.module,
    )
    .map_err(|_| {
        refuse(
            "setup_batch_mismatch",
            "The waiting setup batch doesn't match this Safe, so Orbit left it as it is. Nothing was changed.",
        )
    })?;
    if binding.kind != ReviewKind::Root
        || binding.previous.is_some()
        || binding.finalized
        || cfg.rootfile.is_some()
    {
        return Err(refuse(
            "not_first_setup_batch",
            "Only a first setup batch that hasn't run can be discarded here. Change packages on this Safe as an update you approve.",
        ));
    }
    let digest = crate::onboard::batch_show::digest(&binding.preimage).map_err(err)?;
    Ok((binding, digest))
}

/// Whether the batch is in the Safe app's queue, from Orbit's own proposal record and, when that
/// record is unsure, the Safe service's answer for this transaction (`remote`). Only a proposal
/// the service took, or one Orbit can't rule out, blocks a discard.
pub(crate) fn in_safe_app(
    attempt: &Result<Option<ReviewedAttempt>, String>,
    remote: Option<Remote>,
) -> bool {
    match attempt {
        Ok(None) => false,
        Ok(Some(a)) => match a.status {
            Status::Refused => false,
            Status::Proposed => true,
            Status::Unknown => remote != Some(Remote::Absent),
        },
        // An unreadable record could be a proposal: fail closed.
        Err(_) => true,
    }
}

/// Whether the waiting setup batch was sent anywhere it can be approved (proposed to the Safe
/// app, or an unsure attempt), downloaded, or signed by any owner here. An unreadable record
/// counts as sent (fail closed).
pub(crate) fn batch_left_orbit(
    attempt: &Result<Option<ReviewedAttempt>, String>,
    exported: bool,
    signed: bool,
) -> bool {
    in_safe_app(attempt, None) || exported || signed
}

/// The refusal when changed settings meet a setup batch that was already sent or signed.
pub(crate) fn changed_after_send() -> McpError {
    McpError::invalid_params(
        "Your settings changed after this setup approval was sent for signing, so Orbit didn't replace it. Nothing was changed. Reject the waiting change in your Safe app, or set this setup aside and choose again.",
        Some(serde_json::json!({
            "code": "settings_changed_after_send",
            "retry": false,
            "next_action": {"tool": "discard_setup_batch"},
        })),
    )
}

impl Service {
    /// `Ok` only when `machine` has no waiting setup batch, or its batch never left this Orbit
    /// unsigned and unsent; that local batch alone may be prepared again.
    ///
    /// Owner signatures collected through `submit_batch_signature` live in this process only, so
    /// after a restart a partly signed batch reads as unsigned; a proposal to the Safe app or a
    /// download is on disk and still refuses.
    ///
    /// `nonce` is what the caller read just now ([`Service::waiting_setup_batch_nonce`]). A batch
    /// whose nonce can no longer run is replaced whatever happened to it. `None` (no read) keeps
    /// every refusal.
    pub(crate) fn waiting_setup_batch_untouched(
        &self,
        machine: &str,
        nonce: Option<NonceState>,
    ) -> Result<(), McpError> {
        let state = self.settings().state_dir();
        let bytes = match std::fs::read(binding_path(&state, machine)) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(changed_after_send()),
        };
        let binding: Binding = serde_json::from_slice(&bytes).map_err(|_| changed_after_send())?;
        if nonce == Some(NonceState::CannotRun) {
            return Ok(());
        }
        let digest = crate::onboard::batch_show::digest(&binding.preimage)
            .map_err(|_| changed_after_send())?;
        let attempt = crate::tools::proposal_journal::read_reviewed_attempt(
            &state,
            &binding.preimage,
            digest,
        );
        let exported = crate::tools::proposal_journal::owner_exported(
            &state,
            binding.preimage.chain_id,
            binding.preimage.safe,
            digest,
        );
        let signed = self.presentations().has_signatures_for(digest);
        if batch_left_orbit(&attempt, exported, signed) {
            return Err(changed_after_send());
        }
        Ok(())
    }
}

/// A new first setup takes the place of `old`, whose signed transaction may still run: its binding is
/// kept with the discarded ones, so Orbit can finish setup with it if it is the one that ran.
pub(super) fn keep_replaced(
    state: &Path,
    machine: &str,
    old: &Binding,
    bytes: &[u8],
) -> Result<(), McpError> {
    let digest = crate::onboard::batch_show::digest(&old.preimage).map_err(err)?;
    if !old.is_first_setup()
        || old.finalized
        || !crate::onboard::setup_send::may_run(
            state,
            old.chain_id,
            old.safe,
            old.preimage.nonce,
            digest,
        )
    {
        return Ok(());
    }
    let aside = discarded_dir(state, machine);
    std::fs::create_dir_all(&aside).map_err(err)?;
    let _ = crate::perms::harden_dir(&aside);
    crate::perms::write_private(&aside.join(format!("{digest:x}.binding.json")), bytes).map_err(err)
}

/// Move one file into the discarded folder; absent is fine.
fn set_aside(from: &Path, to: &Path) -> Result<(), McpError> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(e)),
    }
}

/// The local half: every refusal that needs no chain read has already been
/// given by [`waiting_binding`]; `live_root_zero` and `nonce` are what the
/// caller read just now, and `remote` the Safe service's answer for this
/// transaction when Orbit's own proposal record is unsure. Callers hold the
/// setup mutation and send locks.
pub(crate) fn discard_waiting_setup(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    live_root_zero: bool,
    nonce: NonceState,
    remote: Option<Remote>,
    presentations: &crate::onboard::headless::PresentationStore,
) -> Result<Discarded, McpError> {
    let (binding, digest) = waiting_binding(state, machine, cfg)?;
    if !live_root_zero {
        return Err(refuse(
            "setup_batch_already_active",
            "This Safe already has package permissions, so the setup batch has done its job. Change packages as an update you approve.",
        ));
    }
    match nonce {
        NonceState::Waiting => {
            let attempt = crate::tools::proposal_journal::read_reviewed_attempt(
                state,
                &binding.preimage,
                digest,
            );
            if in_safe_app(&attempt, remote) {
                return Err(refuse(
                    "setup_batch_in_safe_app",
                    "This setup batch is already in your Safe app. To choose again, reject it there first (your Safe asks for a signature to cancel it), then come back here. Nothing was changed.",
                ));
            }
        }
        NonceState::CannotRun => {}
        NonceState::RanOrUnknown => {
            return Err(refuse(
                "setup_batch_may_have_run",
                "Your Safe has approved a transaction since this setup batch was prepared, and Orbit can't confirm it wasn't this one. Check your Safe app, then try again. Nothing was changed.",
            ));
        }
    }
    let exported = crate::tools::proposal_journal::owner_exported(
        state,
        binding.preimage.chain_id,
        binding.preimage.safe,
        digest,
    );
    let aside = discarded_dir(state, machine);
    std::fs::create_dir_all(&aside).map_err(err)?;
    let _ = crate::perms::harden_dir(&aside);
    // The pointer is copied first and removed last, so an interruption leaves
    // the batch still waiting rather than half discarded.
    let pointer = binding_path(state, machine);
    let bytes = std::fs::read(&pointer).map_err(err)?;
    crate::perms::write_private(&aside.join(format!("{digest:x}.binding.json")), &bytes)
        .map_err(err)?;
    set_aside(
        &artifact_path(state, machine, digest),
        &aside.join(format!("{digest:x}.json")),
    )?;
    presentations.retire_digest(digest);
    std::fs::remove_file(&pointer).map_err(err)?;
    crate::onboard::setup_send::forget_fee(state, binding.chain_id);
    Ok(Discarded {
        digest,
        nonce: binding.preimage.nonce,
        exported,
    })
}

/// The module's live root. Before the owner's batch creates the module its predicted address has
/// no code, which is root zero, as every other root read treats it; any other failed read keeps
/// its error.
pub(crate) async fn live_module_root<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
) -> Result<B256, McpError> {
    // The root and, when it fails, the code are read at one block, so a lagging backend can't
    // pair a failed call with empty code from an older height.
    let block = provider.get_block_number().await.map_err(err)?;
    crate::instructions::verify::root_at(provider, module, Some(block))
        .await
        .map_err(err)
}

/// The waiting batch's nonce, read now: still waiting, can never run, or may
/// have run. Shared by the discard and by the re-prepare check.
pub(super) async fn read_nonce_state(
    providers: &crate::chain::Providers,
    cfg: &crate::settings::MachineConfig,
    binding: &Binding,
) -> Result<NonceState, McpError> {
    let provider = providers.get(&cfg.chain).map_err(err)?;
    let live_nonce: u64 = FinalizationSafe::new(cfg.safe, &provider)
        .nonce()
        .call()
        .await
        .map_err(err)?
        .try_into()
        .map_err(|_| err("Safe nonce out of range"))?;
    Ok(if live_nonce == binding.preimage.nonce {
        NonceState::Waiting
    } else if live_nonce < binding.preimage.nonce {
        NonceState::RanOrUnknown
    } else {
        nonce_state_after(
            &observe_owner_outcome(
                provider,
                providers.endpoints(&cfg.chain).unwrap_or_default(),
                &binding.preimage,
                binding.from_block,
            )
            .await,
        )
    })
}

impl Service {
    /// The waiting first setup batch's nonce state for [`Service::waiting_setup_batch_untouched`].
    /// `None` when there is no readable batch or the chain did not answer for this network.
    pub(crate) async fn waiting_setup_batch_nonce(&self, machine: &str) -> Option<NonceState> {
        let cfg = self.machine_cfg(machine).ok()?;
        let state = self.settings().state_dir();
        let binding: Binding =
            serde_json::from_slice(&std::fs::read(binding_path(&state, machine)).ok()?).ok()?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).ok()?;
        let chain_id = provider.get_chain_id().await.ok()?;
        if Some(chain_id) != crate::chain::chain_id_for(&cfg.chain) {
            return None;
        }
        read_nonce_state(&providers, &cfg, &binding).await.ok()
    }

    /// An unsure proposal record is settled by asking the Safe service about this exact
    /// transaction; `None` when the record is sure or the batch's nonce has moved.
    pub(super) async fn remote_of_unsure_attempt(
        &self,
        state: &Path,
        binding: &Binding,
        digest: B256,
        nonce: NonceState,
    ) -> Option<Remote> {
        match crate::tools::proposal_journal::read_reviewed_attempt(
            state,
            &binding.preimage,
            digest,
        ) {
            Ok(Some(a)) if nonce == NonceState::Waiting && a.status == Status::Unknown => Some(
                crate::tools::proposal_journal::Transport::new(state)
                    .lookup(&binding.preimage, digest)
                    .await,
            ),
            _ => None,
        }
    }

    /// Read the chain, then discard. Callers hold the setup mutation and send
    /// locks so no selection, composition or proposal runs in between.
    pub(crate) async fn discard_waiting_setup_batch(
        &self,
        machine: &str,
    ) -> Result<Discarded, McpError> {
        let cfg = self.machine_cfg(machine)?;
        let state = self.settings().state_dir();
        // Local refusals first: no chain read for a batch that isn't there.
        let (binding, digest) = waiting_binding(&state, machine, &cfg)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let chain_id = provider.get_chain_id().await.map_err(err)?;
        if Some(chain_id) != crate::chain::chain_id_for(&cfg.chain) {
            return Err(err("The network connection answers for a different chain"));
        }
        let root = live_module_root(&provider, cfg.module).await?;
        let nonce = read_nonce_state(&providers, &cfg, &binding).await?;
        let remote = self
            .remote_of_unsure_attempt(&state, &binding, digest, nonce)
            .await;
        discard_waiting_setup(
            &state,
            machine,
            &cfg,
            root == B256::ZERO,
            nonce,
            remote,
            self.presentations(),
        )
    }

    /// The live root is a discarded first setup batch's root: put that batch's binding back and
    /// finish setup from its kept rootfile snapshot, with the same proof every finalization uses.
    /// The newer batch at the same nonce can then never run; its signing requests are closed and
    /// its saved review stays, read as superseded.
    ///
    /// `Ok(None)` when no discarded batch matches, or the waiting batch (whose root is
    /// `pending_root`) is the one that ran. No chain read unless a discarded batch exists.
    pub(crate) async fn finish_from_discarded_setup(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        live_root: Option<B256>,
        pending_root: Option<B256>,
    ) -> Result<Option<CallToolResult>, McpError> {
        let state = self.settings().state_dir();
        if cfg.rootfile.is_some() || !has_discarded(&state, machine) {
            return Ok(None);
        }
        let live = match live_root {
            Some(root) => root,
            None => {
                let providers = self.providers();
                let provider = providers.get(&cfg.chain).map_err(err)?;
                live_module_root(&provider, cfg.module).await?
            }
        };
        let waiting = if pending_root == Some(live) {
            let Ok(bytes) = std::fs::read(binding_path(&state, machine)) else {
                return Ok(None);
            };
            Some(serde_json::from_slice::<Binding>(&bytes).map_err(err)?)
        } else {
            None
        };
        let Some((digest, bytes)) = self
            .earlier_setup_that_ran(machine, cfg, live, waiting.as_ref())
            .await?
        else {
            return Ok(None);
        };
        restore_discarded(&state, machine, digest, &bytes, self.presentations())?;
        let Some(done) = self.finalize_bound_root(machine, bytes).await? else {
            return Ok(None);
        };
        // The row says it ran and finished only once it did.
        self.pipeline().audit.record(
            "finalize_initial_setup",
            machine,
            "local",
            crate::safety::audit_log::AuditOutcome::DiscardedSetupBatchRan,
            &serde_json::json!({"safe_tx_hash": format!("{digest:?}"), "root": format!("{live:?}")})
                .to_string(),
            None,
            None,
            None,
            None,
        );
        Ok(Some(with_earlier_setup_note(done)))
    }
}

impl Service {
    /// The discarded or replaced setup that made `live` the Safe's permissions. `None`: there is
    /// none, or `waiting` ran.
    ///
    /// Two setups can carry the same permissions and differ in their other calls. Then the
    /// permissions don't say which one ran, only the Safe's own record of the executed approval
    /// does. Without that record nothing is activated.
    pub(super) async fn earlier_setup_that_ran(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        live: B256,
        waiting: Option<&Binding>,
    ) -> Result<Option<(B256, Vec<u8>)>, McpError> {
        let state = self.settings().state_dir();
        let waiting = waiting.filter(|b| b.root == live && b.is_first_setup());
        let own = waiting
            .map(|b| crate::onboard::batch_show::digest(&b.preimage).map_err(err))
            .transpose()?;
        let mut earlier = discarded_with_root(&state, machine, cfg, live)?;
        earlier.retain(|(digest, _)| Some(*digest) != own);
        if earlier.is_empty() || (own.is_none() && earlier.len() == 1) {
            return Ok(earlier.pop());
        }
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let endpoints = providers.endpoints(&cfg.chain).unwrap_or_default();
        // The newer one first: it may have run after an earlier one.
        let mut unread_nonce = None;
        // Whether another read can still name the one that ran.
        let mut may_change = false;
        if let Some(b) = waiting {
            match observe_owner_outcome_kept(
                Some(&state),
                provider,
                endpoints,
                &b.preimage,
                b.from_block,
            )
            .await?
            {
                Observed::Executed(_) => return Ok(None),
                Observed::Unknown { .. } => unread_nonce = Some(b.preimage.nonce),
                // The permissions are live, so a nonce that hasn't moved is an old answer.
                Observed::Pending => may_change = true,
                Observed::NeverRan | Observed::Reverted(_) => {}
            }
        }
        let mut ran: Option<(u64, (B256, Vec<u8>))> = None;
        for (digest, bytes) in earlier {
            let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
            let observed = observe_owner_outcome_kept(
                Some(&state),
                provider,
                endpoints,
                &b.preimage,
                b.from_block,
            )
            .await?;
            may_change |= matches!(observed, Observed::Unknown { .. } | Observed::Pending);
            // One approval at most runs at a Safe nonce, so this one's run also answers for an
            // unread waiting one at the same nonce, and for no other.
            if let Observed::Executed(run) = observed
                && unread_nonce.is_none_or(|n| n == b.preimage.nonce)
                && ran.as_ref().is_none_or(|(at, _)| run.block_number > *at)
            {
                ran = Some((run.block_number, (digest, bytes)));
            }
        }
        match ran {
            Some((_, found)) => Ok(Some(found)),
            None if !may_change && unread_nonce.is_none() => Err(McpError::invalid_params(
                WHICH_SETUP_UNKNOWN,
                Some(serde_json::json!({
                    "code": "which_setup_ran_unknown",
                    "retry": false,
                    "nothing_changed": true,
                    "owner_words": WHICH_SETUP_UNKNOWN,
                    "next": "Tell the owner exactly that. Never say that waiting or trying again helps, and never name one of the two setups as active.",
                })),
            )),
            None => Err(McpError::internal_error(
                WHICH_SETUP_UNCONFIRMED,
                Some(serde_json::json!({
                    "code": "which_setup_ran_unconfirmed",
                    "retry": true,
                    "nothing_changed": true,
                    "owner_words": WHICH_SETUP_UNCONFIRMED,
                    "next": "Call run_quick_setup for this network with this Safe again in a minute. Never tell the owner which setup is active until then.",
                })),
            )),
        }
    }
}

/// Two setups with the same permissions, and the Safe ran neither approval: the same calls came
/// from somewhere else, and no later read can tell the two apart.
pub(crate) const WHICH_SETUP_UNKNOWN: &str = "Your Safe has the permissions of two setups you prepared, but it carried out neither approval, so Orbit can't tell which one is active. It hasn't turned on either, and waiting won't change that.";

/// Two setups with the same permissions, and no proof yet which one ran.
pub(crate) const WHICH_SETUP_UNCONFIRMED: &str = "One of your setups went through, but Orbit couldn't confirm yet which one, so it hasn't turned on either. Try again in a minute.";

/// The status of a newer review while the earlier setup is the active one.
pub(crate) const EARLIER_SETUP_ACTIVE: &str = "Your earlier setup went through, not this one. Show the owner `earlier_setup`: how the two differ. Then run_quick_setup for this network finishes setup with the one that ran.";

/// The setup asked for isn't the one that ran.
pub(super) fn another_setup_ran() -> McpError {
    refuse(
        "earlier_setup_ran",
        "Your earlier setup went through, not this one. Continue setup, and Orbit finishes with the one that ran.",
    )
}

/// A first setup batch is never prepared for a Safe that already has permissions: it would sit
/// beside them as a second, valid transaction.
pub(crate) fn first_setup_already_live() -> McpError {
    McpError::invalid_params(
        "This Safe already has package permissions, so Orbit didn't prepare a new setup batch. Finish setup first; then change packages as an update you approve.",
        Some(serde_json::json!({
            "code": "setup_already_ran",
            "nothing_changed": true,
            "next": "Call run_quick_setup for this chain with this safe to finish setup.",
        })),
    )
}

/// What the chain said about a batch whose nonce moved on.
pub(crate) fn nonce_state_after(observed: &Result<Observed, McpError>) -> NonceState {
    match observed {
        Ok(Observed::NeverRan | Observed::Reverted(_)) => NonceState::CannotRun,
        // Executed, pending, unknown, or a failed read: it may have run.
        _ => NonceState::RanOrUnknown,
    }
}

/// The owner sentence when the earlier, discarded setup is the one that ran.
pub(crate) const EARLIER_SETUP_RAN: &str = "Your earlier setup ran, so Orbit finished setup with that choice. Add or remove packages as an update you approve.";

fn with_earlier_setup_note(done: CallToolResult) -> CallToolResult {
    let Some(mut value) = done.content.iter().find_map(|c| {
        c.as_text()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t.text).ok())
    }) else {
        return done;
    };
    value["earlier_setup_ran"] = true.into();
    // Plus the settings line when a draft moved on after that batch.
    value["owner_summary"] = if value["settings_adoption"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|r| r["outcome"] == "draft_changed_since"))
    {
        format!(
            "{EARLIER_SETUP_RAN} {}",
            crate::settings_consent::CHANGES_AFTER_THAT
        )
        .into()
    } else {
        EARLIER_SETUP_RAN.into()
    };
    CallToolResult::success(vec![Content::text(super::super::json_pretty(&value))])
}

fn has_discarded(state: &Path, machine: &str) -> bool {
    std::fs::read_dir(discarded_dir(state, machine)).is_ok_and(|mut entries| {
        entries.any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".binding.json")))
    })
}

/// The discarded first setup bindings for this Safe whose root is `live`, with
/// their bytes. Every candidate must be this Safe's own unfinished first setup
/// and be filed under its own transaction hash; anything else is skipped.
fn discarded_with_root(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    live: B256,
) -> Result<Vec<(B256, Vec<u8>)>, McpError> {
    if live == B256::ZERO {
        return Ok(vec![]);
    }
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown setup chain"))?;
    let mut entries: Vec<PathBuf> = match std::fs::read_dir(discarded_dir(state, machine)) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(err(e)),
    };
    entries.sort();
    let mut found = Vec::new();
    for path in entries {
        let Some(stem) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".binding.json"))
        else {
            continue;
        };
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_file() || md.file_type().is_symlink() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(b) = serde_json::from_slice::<Binding>(&bytes) else {
            continue;
        };
        let Ok(digest) = crate::onboard::batch_show::digest(&b.preimage) else {
            continue;
        };
        if format!("{digest:x}") != stem
            || validate_identity(&b, machine, &cfg.chain, chain_id, cfg.safe, cfg.module).is_err()
            || b.kind != ReviewKind::Root
            || b.previous.is_some()
            || b.finalized
            || b.root != live
        {
            continue;
        }
        found.push((digest, bytes));
    }
    Ok(found)
}

/// Put a discarded binding back as the finalization pointer and its saved
/// review back in place. A newer waiting batch keeps its saved review (it
/// reads as superseded) and its signing requests are closed. The pointer is
/// written last, so an interruption leaves the newer batch pointed at and the
/// next read recognises the earlier one again.
fn restore_discarded(
    state: &Path,
    machine: &str,
    digest: B256,
    bytes: &[u8],
    presentations: &crate::onboard::headless::PresentationStore,
) -> Result<(), McpError> {
    let pointer = binding_path(state, machine);
    match std::fs::read(&pointer) {
        Ok(current) => {
            if let Ok(newer) = serde_json::from_slice::<Binding>(&current)
                && let Ok(newer) = crate::onboard::batch_show::digest(&newer.preimage)
                && newer != digest
            {
                presentations.retire_digest(newer);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    let saved = artifact_path(state, machine, digest);
    if !saved.exists() {
        std::fs::create_dir_all(
            saved
                .parent()
                .ok_or_else(|| err("Missing artifact directory"))?,
        )
        .map_err(err)?;
        set_aside(
            &discarded_dir(state, machine).join(format!("{digest:x}.json")),
            &saved,
        )?;
    }
    std::fs::create_dir_all(
        pointer
            .parent()
            .ok_or_else(|| err("Missing setup directory"))?,
    )
    .map_err(err)?;
    crate::perms::write_private(&pointer, bytes).map_err(err)
}

/// A first-setup pointer and artifact for tests outside this module.
#[cfg(test)]
pub(crate) fn write_test_setup_review(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    nonce: u64,
) -> B256 {
    let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap();
    let b = Binding {
        machine: machine.into(),
        chain: cfg.chain.clone(),
        chain_id,
        safe: cfg.safe,
        module: cfg.module,
        rootfile: state.join("rootfile.toml"),
        file_hash: B256::repeat_byte(2),
        root: B256::repeat_byte(1),
        from_block: 1,
        preimage: BatchPreimage {
            safe: cfg.safe,
            chain_id,
            nonce,
            calls: vec![ShownCall {
                to: cfg.module,
                data: "0x01".into(),
                value: U256::ZERO,
            }],
            value_route: false,
        },
        previous: None,
        finalized: false,
        kind: ReviewKind::Root,
        settings: None,
    };
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    let pointer = binding_path(state, machine);
    std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
    std::fs::write(&pointer, serde_json::to_vec(&b).unwrap()).unwrap();
    let saved = SavedArtifact {
        binding: b,
        body: serde_json::json!({"installs_root": true}).to_string(),
        tx_builder_json: "{}".into(),
    };
    let path = artifact_path(state, machine, digest);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    digest
}

#[cfg(test)]
pub(crate) fn test_artifact_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    artifact_path(state, machine, digest)
}

#[cfg(test)]
#[path = "discard_tests.rs"]
mod discard_tests;
