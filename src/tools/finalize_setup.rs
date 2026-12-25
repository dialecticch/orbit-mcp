//! Local activation of the exact initial or replacement root whose owner batch was reviewed.
//! Status reads never mutate config. `run_quick_setup` resumes this final step.
use super::Service;
mod batch_nonce;
pub(crate) use batch_nonce::handoff_safe_nonce;
pub(crate) mod discard;
mod owner_change;
mod root_update_handoff;
#[cfg(test)]
pub(crate) use root_update_handoff::tests::save_update_between;
mod settings_adoption;
mod simulation;
pub(crate) mod withdraw;
mod zero_root_update;
use crate::onboard::batch_show::{BatchPreimage, ShownCall};
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    providers::Provider,
    rpc::types::Filter,
};
pub(crate) use owner_change::OwnerChangeReview;
use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, Content},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

alloy::sol! {
    #[sol(rpc)]
    interface FinalizationSafe { function nonce() external view returns (uint256); }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Binding {
    machine: String,
    chain: String,
    chain_id: u64,
    safe: Address,
    module: Address,
    rootfile: PathBuf,
    file_hash: B256,
    root: B256,
    from_block: u64,
    preimage: BatchPreimage,
    #[serde(default)]
    previous: Option<PreviousRoot>,
    #[serde(default)]
    finalized: bool,
    /// What the reviewed batch does. Serialized only when it is not a root install, so existing
    /// bindings keep their exact bytes.
    #[serde(default, skip_serializing_if = "ReviewKind::is_root")]
    kind: ReviewKind,
    /// The settings this batch carries for the owner to approve with its signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<crate::settings_consent::Snapshot>,
}
impl Binding {
    /// The Safe's first permissions, not a later update or another owner change.
    fn is_first_setup(&self) -> bool {
        self.kind.is_root() && self.previous.is_none()
    }
}
/// What a reviewed batch's status says to do next, from what was observed.
struct BatchOutcome {
    /// It ran, and the Safe is in the state it was to leave.
    confirmed: bool,
    postconditions_met: bool,
    local_active: bool,
    reverted: bool,
    /// A first setup that can never run: set aside, then prepared again.
    prepare_again: bool,
    nonce_advanced: bool,
    first_setup: bool,
}
fn reviewed_batch_next(o: &BatchOutcome) -> &'static str {
    if o.confirmed && !o.postconditions_met {
        "This batch executed, but its required current state is not present. Review the changed state before continuing."
    } else if o.confirmed && o.local_active {
        "This reviewed root is active locally. Check funding and protection."
    } else if o.confirmed && o.first_setup {
        "The owner's setup ran. Call run_quick_setup for this chain with this safe to finish it, then verify_setup. Nothing new to approve."
    } else if o.confirmed {
        "Finalize this exact reviewed batch locally, then check funding and protection."
    } else if o.reverted && o.prepare_again {
        "This setup ran but failed, so it changed nothing and can't run again. Set it aside with discard_setup_batch, then prepare setup again for the owner to review."
    } else if o.reverted {
        "This batch ran and reverted. Inspect the Safe transaction history; do not submit another transaction automatically."
    } else if o.prepare_again {
        "This setup batch can never run: the Safe moved past it (rejected in the Safe app). Set it aside with discard_setup_batch for this chain, then prepare setup again; nothing was sent."
    } else if o.nonce_advanced {
        "Safe nonce advanced without this exact execution being observed. Inspect the Safe transaction history; do not submit another transaction automatically."
    } else {
        "Wait for Safe owner execution, then check this same transaction again."
    }
}
/// The kinds of reviewed owner batch this store holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReviewKind {
    /// An initial setup or a replacement root: the batch installs `root`,
    /// whose rootfile snapshot is `rootfile`.
    #[default]
    Root,
    /// One owner function call chosen by the owner (`propose_owner_change`).
    /// It installs no root: `rootfile`, `file_hash` and `root` are empty, and
    /// nothing may finalize or activate it locally.
    OwnerChange,
}
impl ReviewKind {
    fn is_root(&self) -> bool {
        *self == ReviewKind::Root
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PreviousRoot {
    source: String,
    root: B256,
    file_hash: B256,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupArtifactArgs {
    pub chain: String,
    pub setup_scope: Option<crate::onboard::setup_scope::Scope>,
    pub reviewed_batch: Option<ReviewedBatchStatusArgs>,
}
#[derive(Serialize, Deserialize)]
struct SavedArtifact {
    binding: Binding,
    body: String,
    tx_builder_json: String,
}
fn artifact_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    state
        .join("onboarding-reviewed-artifacts")
        .join(hex::encode(machine))
        .join(format!("{digest:x}.json"))
}

/// The owner-read sentence Orbit composed for one reviewed batch (#367), beside that batch's saved
/// artifact and named by its digest. A saved artifact never changes (a different batch is a
/// different digest), so the sentence can't show for another batch. Not `.json`: the readers of
/// this folder take only artifacts.
fn owner_sentence_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    artifact_path(state, machine, digest).with_extension("owner-sentence")
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerSentence {
    safe_tx_hash: B256,
    sentence: String,
}

/// Every sentence a waiting update may carry: the removal's two.
const OWNER_SENTENCES: [&str; 2] = [
    crate::owner::hyperliquid_signer::REMOVAL_PREPARED,
    crate::owner::hyperliquid_signer::REMOVAL_PREPARED_STEP_ONLY,
];

/// Save the sentence for the reviewed batch `digest`, only beside its saved artifact. `sentence` is
/// one of Orbit's own fixed sentences (`'static`): never text an agent supplies.
pub(crate) fn save_owner_sentence(
    state: &Path,
    machine: &str,
    digest: B256,
    sentence: &'static str,
) -> Result<(), String> {
    if !OWNER_SENTENCES.contains(&sentence) {
        return Err("not one of Orbit's update sentences".into());
    }
    if !std::fs::symlink_metadata(artifact_path(state, machine, digest)).is_ok_and(|m| m.is_file())
    {
        return Err("no saved review for this batch".into());
    }
    let record = OwnerSentence {
        safe_tx_hash: digest,
        sentence: sentence.to_owned(),
    };
    crate::perms::write_private(
        &owner_sentence_path(state, machine, digest),
        &serde_json::to_vec(&record).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// The sentence saved for the reviewed batch `digest`, if any, and only if it names that batch.
pub(crate) fn owner_sentence_for(state: &Path, machine: &str, digest: B256) -> Option<String> {
    let path = owner_sentence_path(state, machine, digest);
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let record: OwnerSentence = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    // Only a sentence Orbit can write: a hand-edited or future-format file never puts other text
    // on the signing card.
    (record.safe_tx_hash == digest && OWNER_SENTENCES.contains(&record.sentence.as_str()))
        .then_some(record.sentence)
}

/// A reviewed setup batch the module re-plan replaced. Its `enableModule` names the old planned
/// address, so it must never be approved; the marker makes every reader say so (and stop treating
/// it as this Safe's review).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Superseded {
    pub machine: String,
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    pub safe_tx_hash: B256,
    pub reviewed_nonce: u64,
    pub old_module: Address,
    pub new_module: Address,
}

/// The owner- and agent-facing answer for a superseded review whose Safe
/// nonce is still the Safe's current one. Every setup review is bound at the
/// Safe's current on-chain nonce (`bind_initial_setup_batch`), so the new
/// setup takes this same nonce, and approving it cancels this one.
pub(crate) const REVIEW_SUPERSEDED: &str = "This setup was replaced by a newer one. Don't approve it; approve the new setup instead, which cancels this one.";

/// The same answer when the shared nonce can't be confirmed (the Safe's
/// nonce couldn't be read, or moved past this review, which then can't run
/// anyway): no claim that the new setup cancels it.
pub(crate) const REVIEW_SUPERSEDED_UNSHARED: &str =
    "This setup was replaced by a newer one. Don't approve it; approve the new setup instead.";

/// The same answer when no replacement setup has been prepared yet (its generation may have refused).
pub(crate) const REVIEW_SUPERSEDED_NOT_PREPARED: &str = "This setup was replaced by a newer one that isn't prepared yet. Don't approve it; prepare setup again.";

/// "cancels" only when a replacement setup is actually bound at this review's nonce
/// (`replacement_nonce`) and that nonce is still the Safe's current one.
pub(crate) fn superseded_sentence(
    reviewed_nonce: u64,
    current: Option<u64>,
    replacement_nonce: Option<u64>,
) -> &'static str {
    match replacement_nonce {
        None => REVIEW_SUPERSEDED_NOT_PREPARED,
        Some(r) if r == reviewed_nonce && current == Some(reviewed_nonce) => REVIEW_SUPERSEDED,
        Some(_) => REVIEW_SUPERSEDED_UNSHARED,
    }
}

/// The nonce of the setup that replaced `s`: this Safe's current, unfinalized setup binding, when
/// it is another review that nothing superseded.
fn replacement_nonce(state: &Path, s: &Superseded) -> Option<u64> {
    let b: Binding =
        serde_json::from_slice(&std::fs::read(binding_path(state, &s.machine)).ok()?).ok()?;
    let digest = crate::onboard::batch_show::digest(&b.preimage).ok()?;
    (digest != s.safe_tx_hash
        && !b.finalized
        && b.machine == s.machine
        && b.safe == s.safe
        && b.chain_id == s.chain_id
        && b.module == s.new_module
        && read_superseded(state, &s.machine, digest).is_none())
    .then_some(b.preimage.nonce)
}

fn superseded_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    state
        .join("onboarding-superseded")
        .join(hex::encode(machine))
        .join(format!("{digest:x}.json"))
}

/// The marker for this exact review, when the re-plan replaced it.
pub(crate) fn read_superseded(state: &Path, machine: &str, digest: B256) -> Option<Superseded> {
    let bytes = std::fs::read(superseded_path(state, machine, digest)).ok()?;
    serde_json::from_slice::<Superseded>(&bytes)
        .ok()
        .filter(|s| s.machine == machine && s.safe_tx_hash == digest)
}

/// Mark every unfinalized setup review of `machine` whose batch was built for `old_module` as
/// superseded by the re-plan to `new_module`: the finalization pointer and each saved review
/// artifact. Idempotent. Returns the digests marked.
pub(crate) fn mark_reviews_superseded(
    state: &Path,
    machine: &str,
    old_module: Address,
    new_module: Address,
) -> Result<Vec<B256>, String> {
    let mut found: Vec<Binding> = Vec::new();
    match std::fs::read(binding_path(state, machine)) {
        Ok(bytes) => {
            if let Ok(b) = serde_json::from_slice::<Binding>(&bytes) {
                found.push(b);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let directory = state
        .join("onboarding-reviewed-artifacts")
        .join(hex::encode(machine));
    match std::fs::read_dir(&directory) {
        Ok(entries) => {
            for entry in entries.flatten() {
                if entry.path().extension().is_none_or(|e| e != "json") {
                    continue;
                }
                if let Ok(saved) = std::fs::read(entry.path())
                    .map_err(|e| e.to_string())
                    .and_then(|b| {
                        serde_json::from_slice::<SavedArtifact>(&b).map_err(|e| e.to_string())
                    })
                {
                    found.push(saved.binding);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut marked = Vec::new();
    for b in found {
        if b.machine != machine || b.module != old_module || b.finalized {
            continue;
        }
        let digest = crate::onboard::batch_show::digest(&b.preimage)?;
        if marked.contains(&digest) {
            continue;
        }
        let marker = Superseded {
            machine: machine.into(),
            chain: b.chain.clone(),
            chain_id: b.chain_id,
            safe: b.safe,
            safe_tx_hash: digest,
            reviewed_nonce: b.preimage.nonce,
            old_module,
            new_module,
        };
        let path = superseded_path(state, machine, digest);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        crate::perms::write_private(
            &path,
            &serde_json::to_vec(&marker).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        marked.push(digest);
    }
    Ok(marked)
}

/// Whether this Safe's first setup approval is prepared and not finished here yet, whether or not
/// the owner has run it. Read from this computer only.
pub(crate) fn first_setup_prepared(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
) -> bool {
    std::fs::read(binding_path(state, machine))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Binding>(&bytes).ok())
        .is_some_and(|b| {
            b.is_first_setup()
                && !b.finalized
                && b.machine == machine
                && b.chain == cfg.chain
                && b.safe == cfg.safe
                && b.module == cfg.module
        })
}

/// Test support: write an unfinalized setup binding for `module` as the
/// machine's finalization pointer; returns its digest.
#[cfg(test)]
pub(crate) fn write_test_setup_binding(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    module: Address,
) -> B256 {
    let mut b = tests::binding_for_tests();
    let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap();
    b.machine = machine.into();
    b.chain = cfg.chain.clone();
    b.chain_id = chain_id;
    b.safe = cfg.safe;
    b.module = module;
    b.preimage.safe = cfg.safe;
    b.preimage.chain_id = chain_id;
    crate::perms::write_private(
        &binding_path(state, machine),
        &serde_json::to_vec(&b).unwrap(),
    )
    .unwrap();
    crate::onboard::batch_show::digest(&b.preimage).unwrap()
}

/// The status answer for a superseded review: replaced, don't approve it.
/// `current_nonce`: the Safe's nonce now (`None` when unread);
/// `replacement`: the replacing setup's nonce, if one is bound.
fn superseded_status(
    s: &Superseded,
    current_nonce: Option<u64>,
    replacement: Option<u64>,
) -> serde_json::Value {
    serde_json::json!({
        "safe": s.machine, "safe_address": s.safe, "module": s.old_module,
        "chain": s.chain, "chain_id": s.chain_id, "safe_tx_hash": s.safe_tx_hash,
        "reviewed_nonce": s.reviewed_nonce,
        "execution_status": "superseded",
        "superseded": true,
        "replaced_by_module": s.new_module,
        "next": superseded_sentence(s.reviewed_nonce, current_nonce, replacement),
    })
}

fn initial_artifact(saved: &SavedArtifact) -> Result<bool, McpError> {
    let body: serde_json::Value = serde_json::from_str(&saved.body).map_err(err)?;
    Ok(body["installs_root"] == true && body["checkout_review"].is_null())
}

/// Resolve only the original artifact kind, never convert a later checkout
/// into an initial setup response. Ambiguous history requires an exact reference.
pub(crate) fn initial_artifact_digest(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
) -> Result<Option<B256>, McpError> {
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown setup chain"))?;
    let validate = |saved: &SavedArtifact, digest| {
        validate_identity(
            &saved.binding,
            machine,
            &cfg.chain,
            chain_id,
            cfg.safe,
            cfg.module,
        )
        .map_err(err)?;
        validate_saved_artifact(
            saved,
            &ReviewedBatchStatusArgs {
                safe: machine.into(),
                expected_safe: cfg.safe,
                expected_chain_id: chain_id,
                safe_tx_hash: digest,
            },
        )
        .map_err(err)
    };
    match std::fs::read(binding_path(state, machine)) {
        // A review the module re-plan replaced is not this Safe's review any more.
        Ok(bytes)
            if serde_json::from_slice::<Binding>(&bytes)
                .ok()
                .and_then(|b| crate::onboard::batch_show::digest(&b.preimage).ok())
                .is_some_and(|d| read_superseded(state, machine, d).is_some()) => {}
        Ok(bytes) => {
            let binding: Binding = serde_json::from_slice(&bytes).map_err(err)?;
            validate_identity(
                &binding, machine, &cfg.chain, chain_id, cfg.safe, cfg.module,
            )
            .map_err(err)?;
            let digest = crate::onboard::batch_show::digest(&binding.preimage).map_err(err)?;
            let path = artifact_path(state, machine, digest);
            let saved: SavedArtifact =
                serde_json::from_slice(&std::fs::read(path).map_err(err)?).map_err(err)?;
            validate(&saved, digest)?;
            if initial_artifact(&saved)? {
                return Ok(Some(digest));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(err(e)),
    }
    let directory = state
        .join("onboarding-reviewed-artifacts")
        .join(hex::encode(machine));
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e)),
    };
    let mut found = None;
    for entry in entries {
        let entry = entry.map_err(err)?;
        if entry.path().extension().is_none_or(|e| e != "json") {
            continue;
        }
        if !entry.file_type().map_err(err)?.is_file() {
            return Err(err("Invalid reviewed artifact file"));
        }
        let saved: SavedArtifact =
            serde_json::from_slice(&std::fs::read(entry.path()).map_err(err)?).map_err(err)?;
        if !initial_artifact(&saved)? {
            continue;
        }
        let digest = crate::onboard::batch_show::digest(&saved.binding.preimage).map_err(err)?;
        if read_superseded(state, machine, digest).is_some() {
            continue;
        }
        if entry.path() != artifact_path(state, machine, digest) {
            return Err(err(
                "Reviewed artifact filename differs from its exact transaction",
            ));
        }
        validate(&saved, digest)?;
        if found.replace(digest).is_some() {
            return Err(err(
                "Multiple initial setup reviews are saved; select the exact original reviewed transaction. Later checkouts were not substituted.",
            ));
        }
    }
    Ok(found)
}

fn read_status_binding(
    state: &Path,
    cfg: &crate::settings::MachineConfig,
    args: &ReviewedBatchStatusArgs,
) -> Result<(Binding, PathBuf, Vec<u8>), McpError> {
    // A generic owner change never takes the finalization pointer, so it is
    // read from its own immutable artifact first: a setup pointer (stale,
    // corrupt or for another digest) must not stand in its way. Every other
    // review kind gets `None` here and keeps the exact path below.
    if let Some(found) = owner_change::saved_status_binding(state, cfg, args)? {
        return Ok(found);
    }
    let mut path = binding_path(state, &args.safe);
    let mut bytes = std::fs::read(&path).map_err(|_| {
        err("Exact reviewed batch binding is unavailable; recover the reviewed artifact")
    })?;
    let mut b: Binding = serde_json::from_slice(&bytes)
        .map_err(|_| err("Exact reviewed batch binding is invalid"))?;
    validate_identity(
        &b,
        &args.safe,
        &cfg.chain,
        crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown configured chain"))?,
        cfg.safe,
        cfg.module,
    )
    .map_err(err)?;
    if crate::onboard::batch_show::digest(&b.preimage).map_err(err)? != args.safe_tx_hash {
        // A later prepared checkout may own the mutable finalization pointer.
        // Status of an exact earlier review uses its immutable binding only;
        // this never replaces that pointer or activates the old root.
        path = artifact_path(state, &args.safe, args.safe_tx_hash);
        bytes = std::fs::read(&path)
            .map_err(|_| err("Exact historical reviewed artifact is unavailable"))?;
        let saved: SavedArtifact = serde_json::from_slice(&bytes).map_err(err)?;
        validate_saved_artifact(&saved, args).map_err(err)?;
        b = saved.binding;
    }
    validate_status_identity(&b, args).map_err(err)?;
    Ok((b, path, bytes))
}

/// Whether anything Orbit saved could be the review of this hash: its immutable artifact, or a
/// finalization binding that is this digest or can't be read (then it might be). Only `false`
/// lets the plain unsaved answer speak.
fn saved_review_exists(state: &Path, args: &ReviewedBatchStatusArgs) -> bool {
    if std::fs::symlink_metadata(artifact_path(state, &args.safe, args.safe_tx_hash)).is_ok() {
        return true;
    }
    match std::fs::read(binding_path(state, &args.safe)) {
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        Ok(bytes) => serde_json::from_slice::<Binding>(&bytes)
            .ok()
            .and_then(|b| crate::onboard::batch_show::digest(&b.preimage).ok())
            .is_none_or(|digest| digest == args.safe_tx_hash),
    }
}

/// The `no_active_root` refusal's next step: finish setup on this network.
#[cfg(test)]
pub(crate) fn no_active_root_next_action(chain: &str) -> serde_json::Value {
    serde_json::json!({"tool": "run_quick_setup", "args": {"chain": chain}})
}

/// The same step scoped to this Safe. Once a Safe exists on the
/// network, an unscoped `run_quick_setup` refuses (`safe_required`).
pub(crate) fn no_active_root_next_action_for(
    chain: &str,
    machine: &str,
    safe: alloy::primitives::Address,
) -> serde_json::Value {
    serde_json::json!({"tool": "run_quick_setup", "args": {"chain": chain, "setup_scope": {
        "destination_safe": machine, "expected_destination_safe": safe,
        "expected_destination_chain_id": crate::chain::chain_id_for(chain)}}})
}

/// The `review_exists` refusal hands back the original artifact's owner handoff: its
/// `primary_action` (the Safe app link and how to use it) and its exact `tx_builder_json` (the
/// file the owner imports), both from the saved artifact, never rebuilt. The artifact is
/// validated again on read (as `owner_change` does); one that fails, or does not parse, gets the
/// plain refusal with no handoff.
///
/// The Safe app links in that handoff are rebuilt from the chain profile at handback time
/// ([`refreshed_safe_links`]), since a saved link may use an outdated prefix. The links are not
/// part of the reviewed bytes or the digest; the saved file and `tx_builder_json` are untouched.
fn review_exists_data(prior: &SavedArtifact, id: &ReviewedBatchStatusArgs) -> serde_json::Value {
    let plain =
        serde_json::json!({"code": "review_exists", "next_action": review_exists_next_action(id)});
    if validate_saved_artifact(prior, id).is_err() {
        return plain;
    }
    let (Ok(body), Ok(tx_builder_json)) = (
        serde_json::from_str::<serde_json::Value>(&prior.body),
        serde_json::from_str::<serde_json::Value>(&prior.tx_builder_json),
    ) else {
        return plain;
    };
    let primary_action = refreshed_safe_links(
        &body["primary_action"],
        &prior.binding.chain,
        prior.binding.safe,
    );
    serde_json::json!({
        "code": "review_exists",
        "reviewed_batch": body["reviewed_batch"],
        "safe_nonce": prior.binding.preimage.nonce,
        "primary_action": primary_action,
        "tx_builder_json": tx_builder_json,
        "settings_review": body["settings_review"],
        "delivery": "Paste the Safe app link from primary_action (its url) in chat, complete, as plain text, and attach tx_builder_json; the owner imports that file in the Safe app. Do not generate it again.",
        "next_action": review_exists_next_action(id),
    })
}

/// A saved `primary_action` with its Safe app links (`url`,
/// `owner_export_url`) rebuilt for `chain`/`safe` from today's chain profile:
/// a Transaction Builder link stays one, a queue link stays one. Any other
/// value is kept as saved, and a link this chain cannot build is kept too.
fn refreshed_safe_links(
    action: &serde_json::Value,
    chain: &str,
    safe: Address,
) -> serde_json::Value {
    let mut action = action.clone();
    for key in ["url", "owner_export_url"] {
        let Some(saved) = action.get(key).and_then(|u| u.as_str()) else {
            continue;
        };
        let rebuilt = if saved.starts_with("https://app.safe.global/apps/open?") {
            crate::kit_chain::safe_builder_url(chain, safe)
        } else if saved.starts_with("https://app.safe.global/transactions/queue?") {
            crate::kit_chain::safe_queue_url(chain, safe)
        } else {
            None
        };
        if let Some(url) = rebuilt {
            action[key] = serde_json::Value::String(url);
        }
    }
    action
}

/// The `review_exists` refusal's next step: read the saved review's status.
/// Shared with the next-step table test so its arguments cannot drift.
pub(crate) fn review_exists_next_action(id: &ReviewedBatchStatusArgs) -> serde_json::Value {
    serde_json::json!({
        "tool": "get_reviewed_batch_status",
        "args": {"safe": id.safe, "expected_safe": id.expected_safe,
                 "expected_chain_id": id.expected_chain_id, "safe_tx_hash": id.safe_tx_hash},
    })
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FinalizeRootUpdateArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    // This doc ships in the tool schema.
    /// Optional: the safe_tx_hash from propose_reviewed_batch or
    /// get_reviewed_batch_status. If given, it must match the saved update. Not needed.
    #[serde(default)]
    #[schemars(with = "Option<crate::tools::arg_schema::Bytes32>")]
    pub safe_tx_hash: Option<B256>,
}

/// finalize_root_update's optional `safe_tx_hash` (#76): when a reviewed update is saved for
/// this Safe, the hash must be that update's, or nothing runs. With none saved (an update
/// reviewed elsewhere) there is nothing to compare it with; finalize then proves itself
/// against the live root as without the hash.
pub(crate) fn check_saved_update_hash(
    state: &Path,
    machine: &str,
    hash: B256,
) -> Result<(), McpError> {
    let bytes = match std::fs::read(binding_path(state, machine)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(err(e)),
    };
    let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
    let saved = crate::onboard::batch_show::digest(&b.preimage).map_err(err)?;
    if saved == hash {
        return Ok(());
    }
    Err(err(format!(
        "This safe_tx_hash is not the permission update saved for this wallet (saved: {saved}). \
         Nothing was activated. Call finalize_root_update with safe only: it finds the saved \
         update itself."
    )))
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedBatchStatusArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // This doc ships in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub safe_tx_hash: B256,
}

/// Which store a reviewed owner batch came from. Every kind is proposable by
/// its reviewed digest; none is ever rebuilt from caller input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReviewedKind {
    Setup,
    RootUpdate,
    OwnerChange,
    CoreHypeTopUp,
    HyperliquidSigner,
}
impl ReviewedKind {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            ReviewedKind::Setup => "setup",
            ReviewedKind::RootUpdate => "root_update",
            ReviewedKind::OwnerChange => "owner_change",
            ReviewedKind::CoreHypeTopUp => "core_hype_top_up",
            ReviewedKind::HyperliquidSigner => "hyperliquid_signer",
        }
    }
}

/// One reviewed owner batch, loaded from the store that owns its digest and
/// re-validated by that store's own checks.
#[derive(Debug, Clone)]
pub(crate) struct ReviewedTarget {
    pub(crate) machine: String,
    pub(crate) chain: String,
    pub(crate) chain_id: u64,
    pub(crate) safe: Address,
    pub(crate) safe_tx_hash: B256,
    pub(crate) preimage: BatchPreimage,
    pub(crate) kind: ReviewedKind,
    /// The exact Transaction Builder bytes saved with the review, when the
    /// store kept them: the only thing an owner export may hand out.
    pub(crate) tx_builder_json: Option<String>,
    /// The block the review was taken at: on-chain execution of this exact
    /// digest is looked for from here.
    pub(crate) from_block: u64,
    /// The saved review's settings `owner_text`, relayed with every
    /// queue or file hand-off. `Null` when the change carries none.
    pub(crate) settings: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ExecutedBatch {
    transaction_hash: B256,
    block_number: u64,
    block_hash: B256,
    /// Its block is at or below the settled ceiling ([`settled_ceiling`]: every configured
    /// endpoint's own `safe`, else `finalized`, block) read before the block was checked canonical,
    /// so a reorg cannot remove it. Local evidence only; not on the wire.
    #[serde(skip)]
    settled: bool,
}

/// What the chain says about one reviewed Safe transaction.
///
/// An advanced nonce alone distinguishes nothing: the reviewed batch may have
/// run and reverted (the Safe emits `ExecutionFailure` and still spends the
/// nonce), another transaction may have consumed the nonce, or Orbit may
/// simply not have been able to read the logs. Those three lead to opposite
/// sentences — "it ran and failed", "it was never sent", "we cannot tell" —
/// and only the last is safe to say when a read did not answer. So the
/// observation is a value with all of them in it, and a caller may claim a
/// transaction was never sent ONLY from [`Observed::NeverRan`], which is
/// reached only when both event reads answered over a span Orbit covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Observed {
    /// The nonce has not reached this transaction yet: it can still run.
    Pending,
    /// `ExecutionSuccess` for this exact digest, with its receipt and block verified.
    Executed(ExecutedBatch),
    /// `ExecutionFailure` for this exact digest: the owners ran it, an inner
    /// call reverted, and the nonce is spent, so it can never run again.
    Reverted(ExecutedBatch),
    /// The nonce moved, both event reads answered over a covered span, and
    /// neither event exists for this digest: another transaction took the
    /// nonce and the reviewed batch never ran.
    NeverRan,
    /// A read failed, or answered over a range Orbit cannot prove it
    /// covered. Whether the batch ran is unknown; nothing may say it was not
    /// sent, and no replacement may be unlocked by it.
    ///
    /// `why` is what a person is told, and it says what to DO — every one of
    /// these is recoverable by reading again or reading somewhere current,
    /// which is unusual for an unknown and worth saying. Block numbers,
    /// endpoint errors and ranges go in `detail`, which belongs behind a
    /// technical disclosure.
    Unknown { why: String, detail: Option<String> },
}

impl Observed {
    /// The wire value every surface reports.
    pub(crate) fn wire(&self) -> &'static str {
        match self {
            Observed::Pending => "pending",
            Observed::Executed(_) => "confirmed",
            Observed::Reverted(_) => "reverted",
            Observed::NeverRan => "not_observed",
            Observed::Unknown { .. } => "unknown",
        }
    }
    /// The execution evidence, for a batch that ran (whether or not it reverted).
    pub(crate) fn execution(&self) -> Option<&ExecutedBatch> {
        match self {
            Observed::Executed(b) | Observed::Reverted(b) => Some(b),
            _ => None,
        }
    }
    /// Succeeded on chain. The only state whose postconditions mean anything.
    pub(crate) fn confirmed(&self) -> bool {
        matches!(self, Observed::Executed(_))
    }
    /// Succeeded on chain in a block the chain's own safe block
    /// covers. The only state a lasting local "it ran" mark may be written
    /// from: a confirmed execution above it can still be reorganised away.
    pub(crate) fn settled_success(&self) -> bool {
        matches!(self, Observed::Executed(b) if b.settled)
    }
}

/// Write the lasting "this checkout ran" mark only once the chain's own safe block covers the run
/// (the settled ceiling, no block count of Orbit's own). The evidence for "ran" is:
///
/// - the Safe's execution of that exact transaction (its digest), whoever
///   submitted it, in a block at or below the ceiling
///   ([`Observed::settled_success`]); or
/// - the reviewed outcome live with the nonce moved, as finalize
///   accepts it, recorded at block `settling.block`, once the ceiling
///   covers that block and the Safe's nonce has moved at the ceiling
///   (`settled_nonce`), and the outcome is still live (`outcome_live`).
///
/// A run seen but not settled is recorded as settling (Orbit reads it
/// again in the background). Returns whether it is marked now.
#[cfg(feature = "write")]
pub(crate) fn mark_ran_if_settled(
    state: &std::path::Path,
    scope: &crate::owner::checkout_drafts::Scope,
    id: B256,
    observed: &Observed,
    outcome_live: bool,
    settled_nonce: Option<(u64, bool)>,
) -> bool {
    use crate::owner::pending_changes::{
        RunMark, Settling, clear_settling, mark_executed, mark_settling, run_mark, settling,
    };
    if run_mark(state, scope, id) != RunMark::None {
        return true;
    }
    let live_settled = settling(state, scope, id).is_some_and(|s| {
        s.live_outcome
            && outcome_live
            && settled_nonce.is_some_and(|(ceiling, moved)| moved && s.block <= ceiling)
    });
    if observed.settled_success() || live_settled {
        let _ = mark_executed(state, scope, id);
    } else if let Some(b) = observed.execution().filter(|_| observed.confirmed()) {
        let _ = mark_settling(
            state,
            scope,
            id,
            Settling {
                block: b.block_number,
                live_outcome: false,
                finalize_due: false,
            },
        );
    }
    let marked = run_mark(state, scope, id) != RunMark::None;
    if marked && !settling(state, scope, id).is_some_and(|s| s.finalize_due) {
        clear_settling(state, scope, id);
    }
    // The run resolved as not having run (the Safe's nonce moved past it on
    // settled blocks: NeverRan, or a revert in a settled block): nothing is
    // left to settle. An owner-run record (whose normal state is
    // NeverRan) only once its outcome is no longer live either.
    let resolved = matches!(observed, Observed::NeverRan)
        || matches!(observed, Observed::Reverted(b) if b.settled);
    if !marked
        && resolved
        && settling(state, scope, id).is_some_and(|s| !s.live_outcome || !outcome_live)
    {
        clear_settling(state, scope, id);
    }
    marked
}

impl Observed {
    /// The nonce has moved past this transaction, whatever consumed it. Whether it can be
    /// replaced is decided in `Service::review_unusable`, which carries the reason with the answer.
    pub(crate) fn nonce_advanced(&self) -> bool {
        !matches!(self, Observed::Pending)
    }
    pub(crate) fn why(&self) -> Option<&str> {
        match self {
            Observed::Unknown { why, .. } => Some(why.as_str()),
            _ => None,
        }
    }
    /// The numbers and endpoint text behind `why`, for a technical disclosure.
    pub(crate) fn unreadable_detail(&self) -> Option<&str> {
        match self {
            Observed::Unknown { detail, .. } => detail.as_deref(),
            _ => None,
        }
    }
}

/// Wire value `get_reviewed_batch_status` reports. Must not go through
/// `observe_owner_batch`, which drops `Reverted` to `None` and then prints
/// `not_observed`.
pub(crate) fn reviewed_execution_status(observed: &Observed) -> &'static str {
    observed.wire()
}

/// Core HYPE / signer-registration settled status. A revert is not a
/// superseded (never-ran) batch.
pub(crate) fn owner_batch_settled_status(observed: &Observed) -> &'static str {
    match observed {
        Observed::Executed(_) => "executed",
        Observed::Reverted(_) => "reverted",
        Observed::NeverRan => "superseded",
        Observed::Pending => "awaiting_owner_execution",
        Observed::Unknown { .. } => "unknown",
    }
}

fn validate_status_identity(b: &Binding, args: &ReviewedBatchStatusArgs) -> Result<(), String> {
    if b.machine != args.safe
        || b.safe != args.expected_safe
        || b.chain_id != args.expected_chain_id
        || crate::onboard::batch_show::digest(&b.preimage)? != args.safe_tx_hash
    {
        return Err("The saved review differs from the requested Safe, chain or transaction. Reopen the exact review.".into());
    }
    Ok(())
}

/// The same exact-digest observation is used by read-only status and activation.
#[cfg(test)]
async fn observed_execution(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    b: &Binding,
) -> Result<(bool, Option<ExecutedBatch>), McpError> {
    observe_owner_batch(provider, endpoints, &b.preimage, b.from_block).await
}

async fn reviewed_nonce_matches(
    provider: &crate::chain::provider::RootProvider,
    preimage: &BatchPreimage,
) -> Result<bool, McpError> {
    Ok(FinalizationSafe::new(preimage.safe, provider)
        .nonce()
        .call()
        .await
        .map_err(err)?
        == U256::from(preimage.nonce))
}

/// The Safe's nonce, at block `at` when given (the block the status's
/// postconditions were read at), else at the latest block.
async fn safe_nonce_at(
    provider: &crate::chain::provider::RootProvider,
    safe: Address,
    at: Option<u64>,
) -> Result<U256, McpError> {
    let contract = FinalizationSafe::new(safe, provider);
    let call = contract.nonce();
    match at {
        Some(block) => call.block(block.into()).call().await,
        None => call.call().await,
    }
    .map_err(err)
}

/// Where the reviewed batch stands on the Safe's nonce, in one word the
/// caller can act on. Unlike `nonce_matches` (the Safe's nonce still equals
/// the reviewed one, false by construction once the batch ran), this answers
/// the question for every stage:
/// - `pending`: the nonce is the reviewed one; the batch can still run;
/// - `consumed_by_this_batch`: this batch ran (or ran and reverted);
/// - `consumed_by_another_transaction`: the nonce moved and this batch never
///   ran, which needs a person;
/// - `ahead`: earlier Safe transactions still have to run first;
/// - `unknown`: Orbit could not tell.
pub(crate) fn nonce_state(observed: &Observed, current: U256, reviewed: u64) -> &'static str {
    match observed {
        Observed::Executed(_) | Observed::Reverted(_) => "consumed_by_this_batch",
        Observed::NeverRan => "consumed_by_another_transaction",
        Observed::Pending if current == U256::from(reviewed) => "pending",
        Observed::Pending if current < U256::from(reviewed) => "ahead",
        Observed::Pending | Observed::Unknown { .. } => "unknown",
    }
}

/// The deprecated `nonce_matches` field, kept so the owner page needs no change: true while the
/// batch can still run or after it ran, false when it is queued behind others, was displaced or is
/// unknown.
pub(crate) fn nonce_matches_alias(state: &str) -> bool {
    matches!(state, "pending" | "consumed_by_this_batch")
}

/// The widest block span asked for in one `eth_getLogs`.
///
/// Public endpoints cap the range, and the dangerous ones answer an oversized
/// ask with an EMPTY ARRAY rather than an error — which reads as proven
/// absence. Asking in bounded pages is what makes an empty answer evidence:
/// every page is a range Orbit knows it covered.
const LOG_PAGE_BLOCKS: u64 = 5_000;

/// Most `eth_getLogs` calls one owner-review read makes. A provider that
/// serves a few blocks per call can need hundreds; past this the answer is
/// "cannot confirm yet", never absence. A resource bound, not a money one.
const MAX_LOG_CALLS: usize = crate::watchdog_runtime::MAX_LOG_CALLS;

/// Settled blocks already scanned with no match, per review (Safe, digest,
/// starting block), with the endpoint set that answered them. The digest
/// commits to the chain id, so one Safe address on two chains never shares an
/// entry.
///
/// A remembered span is skipped
/// by every later read, so it must be positive evidence. A page is remembered
/// only when it ends at or below the settled ceiling ([`settled_ceiling`]):
/// a block every configured endpoint, asked on its own, calls settled by the
/// chain's own finality signal, so whichever endpoint answered the page had
/// those blocks. An entry made under another endpoint set is dropped, and an
/// entry is dropped once its review's outcome is settled.
static SCANNED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(Address, B256, u64), (B256, u64)>>,
> = std::sync::LazyLock::new(Default::default);

fn scanned()
-> std::sync::MutexGuard<'static, std::collections::HashMap<(Address, B256, u64), (B256, u64)>> {
    SCANNED.lock().unwrap_or_else(|p| p.into_inner())
}

/// Identifies an endpoint set without keeping its URLs.
pub(crate) fn endpoint_set_id(endpoints: &[String]) -> B256 {
    keccak256(endpoints.join("\n").as_bytes())
}

/// The settled ceiling, the block up to which Orbit treats the chain as settled: for the lasting
/// "ran" mark, for claiming that something did NOT happen, and for history it does not read
/// again. Each configured endpoint is asked on its own for its settled block (its `safe` block, or
/// its `finalized` block when `safe` gives no answer), never above `latest`. See [`settled_vote`]
/// for who counts. `None`: not settled; [`settled_why`] says why.
///
/// An endpoint can only call a block settled once it has it, so an empty page at or below the
/// ceiling is that endpoint's real answer, and a settled block does not reorganise away. URLs
/// never leave this function. Production reads go through [`settled_vote`] directly, which also
/// gives the voters (for [`EvidenceReader`]); this is its ceiling alone.
#[cfg(test)]
pub(crate) async fn settled_ceiling(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    latest: u64,
) -> Option<u64> {
    settled_ceiling_within(provider, endpoints, latest, SETTLED_READ_BUDGET).await
}

/// The whole settled-block read gets this long, the same bound as the
/// approvals read (`APPROVALS_READ_BUDGET`). Past it the ceiling is not
/// known, which callers already treat as "not settled yet" (never as an
/// answer), so a slow endpoint costs seconds, not half a minute. Each
/// endpoint gets it on its own: one that does not answer in time does not
/// vote, and does not cost the others theirs.
pub(crate) const SETTLED_READ_BUDGET: std::time::Duration =
    super::proposal_journal::APPROVALS_READ_BUDGET;

/// Owner words for a change that ran but is not settled yet, by reason.
pub(crate) const SETTLED_NONE_ANSWERED: &str = "None of your network connections has said yet which blocks are settled. Orbit checks again in a moment.";
pub(crate) const SETTLED_ONLY_ONE_PUBLIC: &str = "Only one network connection answered, so Orbit can't confirm this on its own word. Add a second connection or your own: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page.";
pub(crate) const SETTLED_DISAGREE: &str = "Your network connections disagree about the settled part of the chain, so Orbit is waiting until they agree. If this lasts, check your connections: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page.";

/// Who said what about the settled block, for one endpoint set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettledVote {
    /// The settled ceiling (before `latest` is applied); `None`: not settled.
    pub(crate) block: Option<u64>,
    /// Indexes (into the configured endpoints) of those that named a
    /// settled block in time. With one endpoint or none listed, `[0]` is the
    /// provider itself.
    pub(crate) voters: Vec<usize>,
    /// Why it is not settled, in owner words; `None` when it is.
    pub(crate) why: Option<&'static str>,
}

tokio::task_local! {
    /// One status read asks each endpoint for its settled block once,
    /// however many checks in that read need the ceiling.
    static SETTLED_MEMO: std::sync::Arc<tokio::sync::Mutex<std::collections::HashMap<B256, SettledVote>>>;
    /// The same, per single endpoint ([`settled_each`]).
    static EACH_MEMO: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<B256, Option<(u64, B256)>>>>;
}

/// Run `work` so every settled-ceiling read inside it shares one read per
/// endpoint set. Scoped to the one call: a later read asks again.
pub(crate) async fn with_settled_memo<F: std::future::Future>(work: F) -> F::Output {
    SETTLED_MEMO
        .scope(
            Default::default(),
            EACH_MEMO.scope(Default::default(), work),
        )
        .await
}

#[cfg(test)]
async fn settled_ceiling_within(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    latest: u64,
    budget: std::time::Duration,
) -> Option<u64> {
    Some(
        settled_vote_within(provider, endpoints, budget)
            .await
            .block?
            .min(latest),
    )
}

/// Why the chain is not settled for this endpoint set, in owner words
/// (shared with the read that needed the ceiling inside a status read).
pub(crate) async fn settled_why(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
) -> Option<&'static str> {
    settled_vote(provider, endpoints).await.why
}

/// Whose settled block counts:
///
/// 1. Only endpoints that name a settled block within the budget vote; one
///    that does not answer (a rate limit, a timeout) does not.
/// 2. Two or more voters double-check each other: the ceiling is the lowest,
///    and every voter must show the same block (number and hash) at that
///    height. Different heights are normal (endpoints settle at their own
///    pace); a different block at the same height is a disagreement: not
///    settled, said as such. No spread in blocks is assumed (no protocol,
///    module or owner number gives one), so none is allowed beyond identity.
/// 3. Exactly one voter counts only when it is the owner's own connection,
///    not one of Orbit's free public defaults ([`crate::kit_chain::is_public_default`]).
///    With no list, the provider itself counts (it is not a listed default).
pub(crate) async fn settled_vote(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
) -> SettledVote {
    settled_vote_within(provider, endpoints, SETTLED_READ_BUDGET).await
}

async fn settled_vote_within(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    budget: std::time::Duration,
) -> SettledVote {
    let key = endpoint_set_id(endpoints);
    match SETTLED_MEMO.try_with(std::sync::Arc::clone) {
        Ok(memo) => {
            let mut seen = memo.lock().await;
            if let Some(known) = seen.get(&key) {
                return known.clone();
            }
            let got = count_votes(provider, endpoints, budget).await;
            seen.insert(key, got.clone());
            got
        }
        Err(_) => count_votes(provider, endpoints, budget).await,
    }
}

async fn count_votes(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    budget: std::time::Duration,
) -> SettledVote {
    use alloy::providers::Provider;
    let each = settled_each(provider, endpoints, Some(budget)).await;
    let voters: Vec<usize> = (0..each.len()).filter(|i| each[*i].is_some()).collect();
    let not = |why| SettledVote {
        block: None,
        voters: voters.clone(),
        why: Some(why),
    };
    match voters.as_slice() {
        [] => not(SETTLED_NONE_ANSWERED),
        [one] => {
            let public = endpoints
                .get(*one)
                .is_some_and(|url| crate::kit_chain::is_public_default(url));
            if public {
                not(SETTLED_ONLY_ONE_PUBLIC)
            } else {
                SettledVote {
                    block: each[*one].map(|(n, _)| n),
                    voters: voters.clone(),
                    why: None,
                }
            }
        }
        _ => {
            let (lowest, hash) = voters
                .iter()
                .filter_map(|i| each[*i])
                .min_by_key(|(n, _)| *n)
                .expect("voters named a block");
            // Every voter shows the same block at the lowest height.
            let agree = futures::future::join_all(voters.iter().map(|i| {
                let url = &endpoints[*i];
                let own = each[*i];
                async move {
                    if own.is_some_and(|(n, h)| n == lowest && h == hash) {
                        return true;
                    }
                    let Ok(single) = crate::chain::provider_from_endpoints(
                        std::slice::from_ref(url),
                        "endpoint settled block",
                    ) else {
                        return false;
                    };
                    matches!(
                        tokio::time::timeout(budget, single.get_block_by_number(lowest.into())).await,
                        Ok(Ok(Some(b))) if b.header.number == lowest && b.header.hash == hash
                    )
                }
            }))
            .await;
            if agree.into_iter().all(|a| a) {
                SettledVote {
                    block: Some(lowest),
                    voters: voters.clone(),
                    why: None,
                }
            } else {
                not(SETTLED_DISAGREE)
            }
        }
    }
}

/// Where evidence counted against a vote's ceiling is read. With every endpoint voting, the
/// configured provider; with a partial vote, a provider built from the voters only, so an
/// endpoint that did not vote never supplies a receipt, block hash or pinned read that is then
/// judged against a ceiling it did not vote for.
pub(crate) enum EvidenceReader {
    All,
    Voters(crate::chain::provider::RootProvider),
    /// The voters' provider could not be built: nothing counts as settled.
    Unavailable,
}

impl EvidenceReader {
    pub(crate) fn of(endpoints: &[String], vote: &SettledVote) -> Self {
        if endpoints.len() <= 1 || vote.voters.len() == endpoints.len() {
            return EvidenceReader::All;
        }
        let urls: Vec<String> = vote.voters.iter().map(|i| endpoints[*i].clone()).collect();
        match crate::chain::provider_from_endpoints(&urls, "settled evidence") {
            Ok(p) => EvidenceReader::Voters(p),
            Err(_) => EvidenceReader::Unavailable,
        }
    }
    /// The provider to read settled evidence from, `None` when there is none.
    pub(crate) fn provider<'a>(
        &'a self,
        all: &'a crate::chain::provider::RootProvider,
    ) -> Option<&'a crate::chain::provider::RootProvider> {
        match self {
            EvidenceReader::All => Some(all),
            EvidenceReader::Voters(p) => Some(p),
            EvidenceReader::Unavailable => None,
        }
    }
}

/// Whether the execution `p` is settled under `ceiling`: at or below it, and,
/// with a partial vote, shown again by the voters themselves (receipt, event
/// and the block hash at its height).
#[allow(clippy::too_many_arguments)] // the execution's exact identity, field by field
async fn settled_by_voters(
    provider: &crate::chain::provider::RootProvider,
    reader: &EvidenceReader,
    ceiling: Option<u64>,
    safe: Address,
    digest: B256,
    tx: B256,
    number: u64,
    hash: B256,
    kind: ExecutionEvent,
) -> bool {
    if !ceiling.is_some_and(|c| number <= c) {
        return false;
    }
    match reader {
        EvidenceReader::All => true,
        EvidenceReader::Unavailable => false,
        EvidenceReader::Voters(_) => match reader.provider(provider) {
            Some(voters) => verified_execution(voters, safe, digest, tx, number, hash, Some(kind))
                .await
                .is_ok(),
            None => false,
        },
    }
}

/// Each endpoint's own settled block and its hash (its `safe` block,
/// else its `finalized` block), asked at the same time, in `endpoints`
/// order; one entry (the provider's) when one endpoint or none is listed.
/// `None` for an endpoint that gives neither tag, or (with `budget`) not
/// within it. Inside [`with_settled_memo`] each endpoint is asked once per
/// call.
pub(crate) async fn settled_each(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    budget: Option<std::time::Duration>,
) -> Vec<Option<(u64, B256)>> {
    use alloy::eips::BlockNumberOrTag;
    use alloy::providers::Provider;
    async fn settled(p: &crate::chain::provider::RootProvider) -> Option<(u64, B256)> {
        for tag in [BlockNumberOrTag::Safe, BlockNumberOrTag::Finalized] {
            if let Ok(Some(b)) = p.get_block_by_number(tag).await {
                return Some((b.header.number, b.header.hash));
            }
        }
        None
    }
    async fn within(
        budget: Option<std::time::Duration>,
        read: impl std::future::Future<Output = Option<(u64, B256)>>,
    ) -> Option<(u64, B256)> {
        match budget {
            Some(b) => tokio::time::timeout(b, read).await.ok().flatten(),
            None => read.await,
        }
    }
    let memo = EACH_MEMO.try_with(std::sync::Arc::clone).ok();
    let remembered = |key: &B256| {
        memo.as_ref().and_then(|m| {
            m.lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(key)
                .copied()
        })
    };
    let remember = |key: B256, got: Option<(u64, B256)>| {
        if let Some(m) = &memo {
            m.lock().unwrap_or_else(|p| p.into_inner()).insert(key, got);
        }
    };
    if endpoints.len() <= 1 {
        let key = endpoint_set_id(endpoints);
        if let Some(known) = remembered(&key) {
            return vec![known];
        }
        let got = within(budget, settled(provider)).await;
        remember(key, got);
        return vec![got];
    }
    futures::future::join_all(endpoints.iter().map(|url| async move {
        let key = endpoint_set_id(std::slice::from_ref(url));
        if let Some(known) = remembered(&key) {
            return known;
        }
        let got = within(budget, async {
            let single = crate::chain::provider_from_endpoints(
                std::slice::from_ref(url),
                "endpoint settled block",
            )
            .ok()?;
            settled(&single).await
        })
        .await;
        remember(key, got);
        got
    }))
    .await
}

/// Whether the Safe's nonce has moved past this review's at
/// the settled ceiling ([`settled_ceiling`]), with that ceiling. `None`
/// when the ceiling or the pinned nonce cannot be read: then nothing is
/// called settled.
pub(crate) async fn settled_nonce_moved(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    preimage: &BatchPreimage,
) -> Option<(u64, bool)> {
    use alloy::providers::Provider;
    let latest = provider.get_block_number().await.ok()?;
    let vote = settled_vote(provider, endpoints).await;
    let ceiling = vote.block?.min(latest);
    let reader = EvidenceReader::of(endpoints, &vote);
    let nonce = FinalizationSafe::new(preimage.safe, reader.provider(provider)?)
        .nonce()
        .block(ceiling.into())
        .call()
        .await
        .ok()?;
    Some((ceiling, nonce_has_executed(preimage.nonce, nonce)))
}

/// One page of the Safe's execution events, read from
/// `url` together with block `to` in ONE JSON-RPC batch, so the endpoint (or
/// backend) that answered the page shows, with that block's number and hash,
/// that it had the page's last block. An endpoint without it ("I don't have
/// that block": `null`, an error) has proven nothing. `Ok(true)`: the digest's
/// event is on this page.
async fn proven_page(
    url: &str,
    safe: Address,
    digest: B256,
    from: u64,
    to: u64,
) -> Result<bool, String> {
    let client = reqwest::Client::builder()
        // Never follow a redirect away from a configured URL.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(
            crate::onboard::reference_rpc::REFERENCE_READ_TIMEOUT_S,
        ))
        .build()
        .map_err(|_| "no HTTP client".to_string())?;
    let topics = [
        keccak256("ExecutionSuccess(bytes32,uint256)"),
        keccak256("ExecutionFailure(bytes32,uint256)"),
    ];
    let body = serde_json::json!([
        {"jsonrpc": "2.0", "id": 1, "method": "eth_getLogs", "params": [{
            "address": format!("{safe:?}"),
            "fromBlock": format!("{from:#x}"),
            "toBlock": format!("{to:#x}"),
            "topics": [[format!("{:?}", topics[0]), format!("{:?}", topics[1])]],
        }]},
        {"jsonrpc": "2.0", "id": 2, "method": "eth_getBlockByNumber",
            "params": [format!("{to:#x}"), false]},
    ]);
    let answers: Vec<serde_json::Value> = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|e| crate::redact::url(&e.to_string()))?
        .json()
        .await
        .map_err(|_| "the batch answer could not be read".to_string())?;
    let by_id = |id: u64| {
        answers
            .iter()
            .find(|a| a["id"].as_u64() == Some(id))
            .and_then(|a| a.get("result"))
            .filter(|r| !r.is_null())
    };
    let block = by_id(2).ok_or_else(|| format!("the endpoint did not show block {to}"))?;
    let number = block["number"]
        .as_str()
        .and_then(|n| u64::from_str_radix(n.trim_start_matches("0x"), 16).ok());
    let hashed = block["hash"]
        .as_str()
        .is_some_and(|h| h.parse::<B256>().is_ok());
    if number != Some(to) || !hashed {
        return Err(format!("the endpoint did not show block {to}"));
    }
    let logs: Vec<alloy::rpc::types::Log> = serde_json::from_value(
        by_id(1)
            .cloned()
            .ok_or_else(|| format!("no history answer for blocks {from}-{to}"))?,
    )
    .map_err(|_| "the history answer could not be read".to_string())?;
    Ok(logs.iter().any(|log| {
        !log.removed
            && log.address() == safe
            && execution_event(log.inner.data.topics(), &log.inner.data.data, digest).is_some()
    }))
}

/// Blocks already proven to hold no match, per review, with
/// the endpoint set that proved them, so a provider that serves a few blocks
/// per call resumes where it stopped (as [`SCANNED`] does for the scan).
static PROVEN: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(Address, B256, u64), (B256, u64)>>,
> = std::sync::LazyLock::new(Default::default);

fn proven()
-> std::sync::MutexGuard<'static, std::collections::HashMap<(Address, B256, u64), (B256, u64)>> {
    PROVEN.lock().unwrap_or_else(|p| p.into_inner())
}

/// Which in-memory range a saved range belongs to.
#[derive(Debug, Clone, Copy)]
enum Coverage {
    /// [`SCANNED`]: settled history pages read with no match.
    Scanned,
    /// [`PROVEN`]: pages proven to hold no match.
    Proven,
}

type CoverageKey = (Address, B256, u64);

impl Coverage {
    fn dir(self) -> &'static str {
        match self {
            Coverage::Scanned => "scan-coverage",
            Coverage::Proven => "proof-coverage",
        }
    }
    fn memo(
        self,
    ) -> std::sync::MutexGuard<'static, std::collections::HashMap<CoverageKey, (B256, u64)>> {
        match self {
            Coverage::Scanned => scanned(),
            Coverage::Proven => proven(),
        }
    }
}

/// A range kept across restarts. Exactly what the memo
/// holds (the same positive evidence, made under the same endpoint set),
/// with its key, so a file for another review is never read as this one's.
/// The endpoint set is its hash; no URL is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct SavedRange {
    safe: Address,
    digest: B256,
    from_block: u64,
    set: B256,
    done: u64,
}

/// The saved range's file beside the execution pointers, named like them.
fn coverage_path(state: &Path, kind: Coverage, key: CoverageKey) -> PathBuf {
    let (safe, digest, from_block) = key;
    let name = keccak256(format!("{safe:#x}:{digest:#x}:{from_block}").as_bytes());
    state.join(kind.dir()).join(format!("{name:x}.json"))
}

/// A new process: the memo for `key` is empty, so the saved range (when
/// there is one and it parses as this review's) is loaded into it. Every
/// later read uses it exactly as the memo, so an entry from another endpoint
/// set is dropped by the same rule.
fn load_coverage(state: Option<&Path>, kind: Coverage, key: CoverageKey) {
    let Some(state) = state else { return };
    if kind.memo().contains_key(&key) {
        return;
    }
    let path = coverage_path(state, kind, key);
    let regular =
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink());
    if !regular {
        return;
    }
    let Some(saved) = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedRange>(&bytes).ok())
    else {
        return;
    };
    if (saved.safe, saved.digest, saved.from_block) == key {
        kind.memo().insert(key, (saved.set, saved.done));
    }
}

/// Write the memo's entry for `key` to disk when it changed from `before`;
/// remove the file when the memo dropped it. Best effort: without the file
/// the next process reads the range once more.
fn save_coverage(
    state: Option<&Path>,
    kind: Coverage,
    key: CoverageKey,
    before: Option<(B256, u64)>,
) {
    let Some(state) = state else { return };
    let now = kind.memo().get(&key).copied();
    if now == before {
        return;
    }
    let path = coverage_path(state, kind, key);
    match now {
        Some((set, done)) => {
            let (safe, digest, from_block) = key;
            let saved = SavedRange {
                safe,
                digest,
                from_block,
                set,
                done,
            };
            if let Ok(bytes) = serde_json::to_vec(&saved) {
                let _ = crate::watchdog_config::save(&path, &bytes);
            }
        }
        None => {
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Forget a review's range, in memory and on disk (its outcome settled).
fn forget_coverage(state: Option<&Path>, kind: Coverage, key: CoverageKey) {
    let before = kind.memo().remove(&key);
    if before.is_some() {
        save_coverage(state, kind, key, before);
    } else if let Some(state) = state {
        let path = coverage_path(state, kind, key);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// [`proven_absent_in_memory`], resuming from and keeping its range under `state`.
async fn proven_absent(
    state: Option<&Path>,
    endpoints: &[String],
    safe: Address,
    digest: B256,
    from_block: u64,
    ceiling: u64,
) -> Result<(), String> {
    let key = (safe, digest, from_block);
    load_coverage(state, Coverage::Proven, key);
    let before = proven().get(&key).copied();
    let result = proven_absent_in_memory(endpoints, safe, digest, from_block, ceiling).await;
    save_coverage(state, Coverage::Proven, key, before);
    result
}

/// The digest's execution event is absent from
/// [from_block, ceiling], on pages each answered with proof
/// ([`proven_page`]) by `endpoints` (asked at once). Any endpoint with
/// proof showing the event makes it present; absence needs every configured
/// endpoint to show the page's last block and no event, so one
/// endpoint down or behind keeps the answer unknown.
/// Pages shrink on refusals as the scan's do, within the same read budget.
/// No endpoint list, no proof for a page, or the event found: `Err`.
async fn proven_absent_in_memory(
    endpoints: &[String],
    safe: Address,
    digest: B256,
    from_block: u64,
    ceiling: u64,
) -> Result<(), String> {
    if endpoints.is_empty() {
        return Err("no endpoint to read the proof from".into());
    }
    let key = (safe, digest, from_block);
    let set = endpoint_set_id(endpoints);
    let resume = match proven().get(&key).copied() {
        Some((same, done)) if same == set => Some(done),
        _ => None,
    };
    let mut from = resume
        .map(|done| done.saturating_add(1))
        .unwrap_or(from_block)
        .max(from_block);
    let mut span = LOG_PAGE_BLOCKS;
    let mut calls = 0usize;
    while from <= ceiling {
        if calls == MAX_LOG_CALLS {
            return Err(format!(
                "stopped after {MAX_LOG_CALLS} proof reads at block {from}"
            ));
        }
        calls += 1;
        let to = from.saturating_add(span - 1).min(ceiling);
        let pages = futures::future::join_all(
            endpoints
                .iter()
                .map(|url| proven_page(url, safe, digest, from, to)),
        )
        .await;
        // Any endpoint that shows the page's last block and the execution decides "present".
        // Absence needs EVERY configured endpoint to show the block and no event; one that
        // failed or did not show the block leaves the page unknown (shrink and retry), never absent.
        let verdict = if pages.iter().any(|p| matches!(p, Ok(true))) {
            Some(true)
        } else if pages.iter().all(|p| matches!(p, Ok(false))) {
            Some(false)
        } else {
            None
        };
        match verdict {
            Some(true) => return Err("the execution is there; read again".into()),
            Some(false) => {
                proven().insert(key, (set, to));
                from = to.saturating_add(1);
            }
            None if span > 1 => span = (span / 2).max(1),
            None => {
                return Err(pages
                    .into_iter()
                    .find_map(|p| p.err())
                    .unwrap_or_else(|| format!("no proof for blocks {from}-{to}")));
            }
        }
    }
    Ok(())
}

/// Where a review's execution was found: its transaction, block and
/// block hash. A pointer to evidence, never evidence itself: every read
/// re-proves it from the chain ([`verified_execution`]), and a pointer that
/// no longer checks out is dropped and the history is read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct ExecutionPointer {
    safe: Address,
    digest: B256,
    from_block: u64,
    transaction_hash: B256,
    block_number: u64,
    block_hash: B256,
}

/// Execution pointers found in this process, keyed like [`SCANNED`].
static FOUND: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(Address, B256, u64), ExecutionPointer>>,
> = std::sync::LazyLock::new(Default::default);

fn found()
-> std::sync::MutexGuard<'static, std::collections::HashMap<(Address, B256, u64), ExecutionPointer>>
{
    FOUND.lock().unwrap_or_else(|p| p.into_inner())
}

/// The pointer's file beside Orbit's other local records, named by the
/// memo key (the digest commits to the chain id).
fn pointer_path(state: &Path, key: (Address, B256, u64)) -> PathBuf {
    let (safe, digest, from_block) = key;
    let name = keccak256(format!("{safe:#x}:{digest:#x}:{from_block}").as_bytes());
    state
        .join("execution-pointers")
        .join(format!("{name:x}.json"))
}

/// The pointer for `key`, from this process or from disk. A file that
/// is not a regular file, does not parse, or names another review is ignored.
fn saved_pointer(state: Option<&Path>, key: (Address, B256, u64)) -> Option<ExecutionPointer> {
    if let Some(p) = found().get(&key).copied() {
        return Some(p);
    }
    let path = pointer_path(state?, key);
    let regular =
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink());
    if !regular {
        return None;
    }
    let p: ExecutionPointer = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    ((p.safe, p.digest, p.from_block) == key).then_some(p)
}

/// Test-only: forget this process's pointer for one review (a new process).
#[cfg(test)]
pub(crate) fn forget_pointer_in_memory(preimage: &BatchPreimage, from_block: u64) {
    if let Ok(digest) = crate::onboard::batch_show::digest(preimage) {
        found().remove(&(preimage.safe, digest, from_block));
    }
}

fn keep_pointer(state: Option<&Path>, p: ExecutionPointer) {
    let key = (p.safe, p.digest, p.from_block);
    found().insert(key, p);
    if let (Some(state), Ok(bytes)) = (state, serde_json::to_vec(&p)) {
        // Best effort: without the file the next process scans once more.
        let _ = crate::watchdog_config::save(&pointer_path(state, key), &bytes);
    }
}

fn drop_pointer(state: Option<&Path>, key: (Address, B256, u64)) {
    found().remove(&key);
    if let Some(state) = state {
        let path = pointer_path(state, key);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The exact Safe execution of `digest` in transaction `tx` at block
/// `number` with hash `hash`, proven from the chain: the receipt succeeded
/// and carries the Safe's own event for this digest (not removed, same
/// transaction and block), and the block at `number` is still `hash`. Returns
/// which outcome the Safe emitted; `expected` must match when given.
async fn verified_execution(
    provider: &crate::chain::provider::RootProvider,
    safe: Address,
    digest: B256,
    tx: B256,
    number: u64,
    hash: B256,
    expected: Option<ExecutionEvent>,
) -> Result<ExecutionEvent, Recheck> {
    let read =
        |e: alloy::transports::TransportError| Recheck::Unread(crate::redact::url(&e.to_string()));
    let receipt = provider
        .get_transaction_receipt(tx)
        .await
        .map_err(read)?
        .ok_or(Recheck::Absent("Exact execution receipt unavailable"))?;
    let header = provider
        .get_block_by_number(number.into())
        .await
        .map_err(read)?
        .ok_or(Recheck::Absent("Execution block unavailable"))?;
    // The Safe's own transaction succeeded in both cases — `ExecutionFailure`
    // is how a Safe reports that an INNER call reverted — so the receipt
    // status is checked the same way for both, and the receipt must carry the
    // same event this observation matched.
    let kind = receipt
        .inner
        .logs()
        .iter()
        .filter(|entry| {
            !entry.removed
                && entry.address() == safe
                && entry.transaction_hash == Some(tx)
                && entry.block_hash == Some(hash)
        })
        .find_map(|entry| {
            execution_event(entry.inner.data.topics(), &entry.inner.data.data, digest)
        });
    match kind {
        Some(kind)
            if receipt.status()
                && receipt.transaction_hash == tx
                && receipt.block_number == Some(number)
                && receipt.block_hash == Some(hash)
                && header.header.hash == hash
                && expected.is_none_or(|e| e == kind) =>
        {
            Ok(kind)
        }
        _ => Err(Recheck::Differs),
    }
}

/// Why [`verified_execution`] did not prove the execution.
#[derive(Debug)]
enum Recheck {
    /// A read failed (transport error, rate limit, timeout): nothing was
    /// learned about the execution.
    Unread(String),
    /// The endpoint has no receipt or no block for it: it may lag, prune,
    /// or the block may have been reorganised away.
    Absent(&'static str),
    /// The chain answered and it does not match: another block hash, the
    /// event missing or removed, another digest or Safe, a failed status.
    Differs,
}

impl std::fmt::Display for Recheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Recheck::Unread(why) => f.write_str(why),
            Recheck::Absent(why) => f.write_str(why),
            Recheck::Differs => {
                f.write_str("Exact Safe execution receipt or canonical block does not match")
            }
        }
    }
}

enum ScanStop {
    /// Even a single-block page failed.
    Unanswered { from: u64, to: u64, why: String },
    /// The call budget ran out; blocks up to `covered_to` were read.
    Budget { covered_to: u64 },
}

/// Read [from_block, latest] in pages that shrink until the endpoint answers:
/// halve on an error and keep the span that worked.
/// No page size is assumed beyond `LOG_PAGE_BLOCKS`; the endpoint's own
/// refusals set it. With several endpoints each page is hedged across all of
/// them, so a page one endpoint refuses is answered by another, and a page
/// that only a limited endpoint wins the race for shrinks to its limit.
///
/// Coverage is resumed only from an entry made under the same endpoint set
/// (`set`), and recorded only for pages ending at or below `record_up_to`.
async fn scan_execution_logs(
    state: Option<&Path>,
    provider: &crate::chain::provider::RootProvider,
    safe: Address,
    digest: B256,
    from_block: u64,
    latest: u64,
    set: B256,
    record_up_to: Option<u64>,
) -> Result<Option<(ExecutionEvent, alloy::rpc::types::Log)>, ScanStop> {
    // A new process resumes from the range the last one kept, so a restart does not page again
    // from the review's start.
    let key = (safe, digest, from_block);
    load_coverage(state, Coverage::Scanned, key);
    let before = scanned().get(&key).copied();
    let result = scan_execution_logs_in_memory(
        provider,
        safe,
        digest,
        from_block,
        latest,
        set,
        record_up_to,
    )
    .await;
    save_coverage(state, Coverage::Scanned, key, before);
    result
}

async fn scan_execution_logs_in_memory(
    provider: &crate::chain::provider::RootProvider,
    safe: Address,
    digest: B256,
    from_block: u64,
    latest: u64,
    set: B256,
    record_up_to: Option<u64>,
) -> Result<Option<(ExecutionEvent, alloy::rpc::types::Log)>, ScanStop> {
    let key = (safe, digest, from_block);
    let resume = {
        let mut memo = scanned();
        match memo.get(&key).copied() {
            Some((same, done)) if same == set => Some(done),
            Some(_) => {
                memo.remove(&key);
                None
            }
            None => None,
        }
    };
    let mut from = resume
        .map(|done| done.saturating_add(1))
        .unwrap_or(from_block)
        .max(from_block);
    let mut span = LOG_PAGE_BLOCKS;
    let mut calls = 0usize;
    let mut asked_again = false;
    let mut waited = std::time::Duration::ZERO;
    while from <= latest {
        if calls == MAX_LOG_CALLS {
            return Err(ScanStop::Budget {
                covered_to: from.saturating_sub(1),
            });
        }
        calls += 1;
        let to = from.saturating_add(span - 1).min(latest);
        let answer = execution_logs_page(provider, safe, from, to).await;
        // "Slow down" says nothing about the range, so it never shrinks the page. The same page is
        // asked once more, after the provider's own wait when it names one that fits the read
        // budget (Orbit adds no number of its own). A second refusal in a row halves the page.
        if let Err(e) = &answer
            && !asked_again
            && logs_rate_limited(e)
        {
            let wait = crate::watchdog_runtime::provider_retry_hint(e);
            // All waits in one read together stay within the read budget.
            if wait.is_none_or(|w| waited + w <= SETTLED_READ_BUDGET) {
                asked_again = true;
                if let Some(w) = wait {
                    waited += w;
                    tokio::time::sleep(w).await;
                }
                continue;
            }
        }
        asked_again = false;
        match answer.map_err(|e| crate::redact::url(&e.to_string())) {
            Ok(logs) => {
                for log in logs {
                    if log.removed || log.address() != safe {
                        continue;
                    }
                    // A Safe cannot emit both for one transaction, and the
                    // nonce is spent either way; the first exact match is the
                    // outcome.
                    if let Some(kind) =
                        execution_event(log.inner.data.topics(), &log.inner.data.data, digest)
                    {
                        return Ok(Some((kind, log)));
                    }
                }
                if record_up_to.is_some_and(|ceiling| to <= ceiling) {
                    scanned().insert(key, (set, to));
                }
                from = to.saturating_add(1);
            }
            Err(_) if span > 1 => span = (span / 2).max(1),
            Err(why) => return Err(ScanStop::Unanswered { from, to, why }),
        }
    }
    Ok(None)
}

/// A history page refused with "slow down", not for its range.
///
/// Two shapes: the endpoint's own error (one endpoint, a plain transport:
/// [`crate::watchdog_runtime::rate_limited`]), or, with two or more
/// endpoints, the hedged transport's typed refusal ([`CannotAnswer`]), which
/// carries each endpoint's `JSON-RPC <code>: <message>`; it counts only when
/// every refusal in it is a rate limit. Only the endpoint's code and words
/// are read, never a URL or host. Words that name a range or a result count
/// (Infura's -32005 "query returned more than 10000 results", "block range")
/// are a range limit: those pages are halved.
///
/// [`CannotAnswer`]: crate::chain::hedge::CannotAnswer
pub(crate) fn logs_rate_limited(e: &alloy::transports::TransportError) -> bool {
    fn ranged(message: &str) -> bool {
        let m = message.to_ascii_lowercase();
        m.contains("range") || m.contains("results")
    }
    if let Some(refused) = crate::chain::hedge::cannot_answer_error(e) {
        return !refused.refusals.is_empty()
            && refused.refusals.iter().all(|(_, _, said)| {
                let Some((code, message)) = said
                    .strip_prefix("JSON-RPC ")
                    .and_then(|rest| rest.split_once(": "))
                else {
                    return false;
                };
                let m = message.to_ascii_lowercase();
                !ranged(message)
                    && (code.trim() == "429"
                        || m.contains("rate limit")
                        || m.contains("too many requests"))
            });
    }
    if let Some(p) = e.as_error_resp()
        && ranged(&p.message)
    {
        return false;
    }
    crate::watchdog_runtime::rate_limited(e)
}

/// Read one bounded page of Safe execution events. `Err` means the endpoint
/// did not answer for this range, never that the range was empty.
async fn execution_logs_page(
    provider: &crate::chain::provider::RootProvider,
    safe: Address,
    from: u64,
    to: u64,
) -> alloy::transports::TransportResult<Vec<alloy::rpc::types::Log>> {
    provider
        .get_logs(
            &Filter::new()
                .address(safe)
                .from_block(from)
                .to_block(to)
                .event_signature(vec![
                    keccak256("ExecutionSuccess(bytes32,uint256)"),
                    keccak256("ExecutionFailure(bytes32,uint256)"),
                ]),
        )
        .await
}

/// Exact Safe digest observation shared by root activation and combined checkout.
/// A later nonce or matching current settings alone is never an execution receipt.
///
/// Both of the Safe's own outcomes are matched by the exact digest,
/// over a span read in bounded pages, so "neither event is here" is a fact
/// about a range Orbit covered rather than about one an endpoint declined
/// to serve. A read that does not answer yields [`Observed::Unknown`]; it is
/// never collapsed into "never ran".
///
/// `endpoints` are the configured endpoints behind `provider`
/// (`Providers::endpoints`); empty means the provider is a single endpoint.
pub(crate) async fn observe_owner_outcome(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    preimage: &BatchPreimage,
    from_block: u64,
) -> Result<Observed, McpError> {
    observe_owner_outcome_kept(None, provider, endpoints, preimage, from_block).await
}

/// [`observe_owner_outcome`], also keeping where the execution was found
/// under `state`, so a later process re-proves it from one receipt
/// read instead of paging the history again. `None` keeps it for this
/// process only.
pub(crate) async fn observe_owner_outcome_kept(
    state: Option<&Path>,
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    preimage: &BatchPreimage,
    from_block: u64,
) -> Result<Observed, McpError> {
    let nonce = FinalizationSafe::new(preimage.safe, provider)
        .nonce()
        .call()
        .await
        .map_err(err)?;
    if !nonce_has_executed(preimage.nonce, nonce) {
        return Ok(Observed::Pending);
    }
    let digest = crate::onboard::batch_show::digest(preimage).map_err(err)?;
    let latest = match provider.get_block_number().await {
        Ok(latest) => latest,
        Err(e) => {
            return Ok(Observed::Unknown {
                why: "Orbit could not reach the network to check this review. Check the connection, then read this review again."
                    .into(),
                detail: Some(format!(
                    "eth_blockNumber failed: {}",
                    crate::redact::url(&e.to_string())
                )),
            });
        }
    };
    // A head below this review's starting block would make the loop ask for nothing, and the
    // empty result would read as proven absence, which this function must not conclude without
    // evidence. It is reachable because the nonce and the head are separate calls that the
    // hedged transport can answer from different endpoints; a fork restarted at an earlier block
    // does too.
    if latest < from_block {
        return Ok(Observed::Unknown {
            why: "Orbit could not check this review because the endpoint it is reading is behind the point the review was taken from, so none of the Safe's history since then exists there yet. Read this review again once that endpoint catches up, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page, and the check will answer."
                .into(),
            detail: Some(format!(
                "reported head {latest} is below the review's starting block {from_block}"
            )),
        });
    }
    let vote = settled_vote(provider, endpoints).await;
    let record_up_to = vote.block.map(|b| b.min(latest));
    // The ceiling counts the endpoints that named a settled block. History pages are read
    // through every configured endpoint, so the scan remembers empty pages only when every
    // endpoint voted: one that did not vote may have answered a page.
    let memo_up_to = record_up_to.filter(|_| vote.voters.len() == endpoints.len().max(1));
    let memo_key = (preimage.safe, digest, from_block);
    let reader = EvidenceReader::of(endpoints, &vote);
    // A change already seen to run is re-proven from its own receipt and block, from the chain,
    // every read. Anything that does not check out (no receipt, another block, a reorg, a failed
    // read) drops the pointer and the history is read again.
    if let Some(p) = saved_pointer(state, memo_key) {
        match verified_execution(
            provider,
            preimage.safe,
            digest,
            p.transaction_hash,
            p.block_number,
            p.block_hash,
            None,
        )
        .await
        {
            Ok(kind) => {
                let settled = settled_by_voters(
                    provider,
                    &reader,
                    record_up_to,
                    preimage.safe,
                    digest,
                    p.transaction_hash,
                    p.block_number,
                    p.block_hash,
                    kind,
                )
                .await;
                let batch = ExecutedBatch {
                    transaction_hash: p.transaction_hash,
                    block_number: p.block_number,
                    block_hash: p.block_hash,
                    settled,
                };
                // A pointer only in memory (found before a state dir was
                // given) is written now.
                if state.is_some_and(|s| !pointer_path(s, memo_key).is_file()) {
                    keep_pointer(state, p);
                }
                return Ok(match kind {
                    ExecutionEvent::Success => {
                        // It may have changed the owners or threshold.
                        crate::onboard::service_reads::forget_safe_details(preimage.safe);
                        Observed::Executed(batch)
                    }
                    ExecutionEvent::Failure => Observed::Reverted(batch),
                });
            }
            // A failed read proves nothing either way: the pointer is kept
            // and this read says it could not check, as any failed read does.
            Err(Recheck::Unread(why)) => {
                return Ok(Observed::Unknown {
                    why: "Orbit could not reach the network to check this review. Check the connection, then read this review again."
                        .into(),
                    detail: Some(format!(
                        "re-reading the recorded execution's receipt failed: {why}"
                    )),
                });
            }
            // No receipt or block from this endpoint: kept, and the history
            // is read for this read only (a new match replaces it).
            Err(Recheck::Absent(_)) => {}
            // The chain answered differently: the pointer is wrong now.
            Err(Recheck::Differs) => drop_pointer(state, memo_key),
        }
    }
    let matched = match scan_execution_logs(
        state,
        provider,
        preimage.safe,
        digest,
        from_block,
        latest,
        endpoint_set_id(endpoints),
        memo_up_to,
    )
    .await
    {
        Ok(found) => found,
        Err(ScanStop::Unanswered { from, to, why }) => {
            return Ok(Observed::Unknown {
                why: "Orbit could not read the Safe's own history, so it cannot say what became of this review. Read this review again in a moment, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page."
                    .into(),
                detail: Some(format!(
                    "eth_getLogs failed for blocks {from}-{to}, even one block at a time: {why}"
                )),
            });
        }
        Err(ScanStop::Budget { covered_to }) => {
            return Ok(Observed::Unknown {
                why: "Orbit cannot confirm yet what became of this review: this connection serves only a little of the Safe's history at a time. Read this review again in a moment and Orbit will continue where it stopped."
                    .into(),
                detail: Some(format!(
                    "stopped after {MAX_LOG_CALLS} history reads at block {covered_to} of {latest}"
                )),
            });
        }
    };
    let Some((kind, log)) = matched else {
        // Finding the event is safe from any endpoint: the match below is verified against its own
        // receipt and block hash. Not finding it is the claim that needs an argument: each page is a
        // separate hedged call, so a page near the head can be served by an endpoint that does not
        // have those blocks yet and answers with nothing, and the union of pages is then a gap that
        // reads as proof of absence.
        //
        // So absence is claimed only from a height Orbit can name. The nonce is read again, pinned
        // to a confirmed ceiling below the head: if it was already spent at that block, whatever
        // consumed it did so at or below the ceiling, the scan covered that span, and "something
        // else took the nonce" follows. If the advance is not visible there, it happened in blocks
        // treated as unsettled, and the answer is unknown. The pinned read fails outright on an
        // endpoint that lacks the ceiling, so an answer shows that at least one endpoint stands
        // behind that height.
        //
        // This does not claim that a load-balanced endpoint whose backends disagree about which
        // blocks are settled cannot answer a mid-range page with nothing: the ceiling is each
        // endpoint's own finality signal; it does not pin the pages themselves.
        let Some(ceiling) = record_up_to else {
            // "Never ran" needs positive evidence, and an empty page may be an endpoint's answer
            // for blocks it does not have.
            return Ok(Observed::Unknown {
                why: "Orbit cannot confirm yet what became of this review: one of this Safe's connection endpoints did not say which blocks are settled, so an empty answer from it proves nothing. Read this review again in a moment, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page."
                    .into(),
                detail: Some(format!(
                    "no execution event for this digest in blocks {from_block}-{latest}; an endpoint did not report a safe or finalized block, so absence is not claimed"
                )),
            });
        };
        let ceiling = ceiling.max(from_block);
        // The pinned read is judged against the voters' ceiling, so it is
        // read from the voters.
        let Some(pinned) = reader.provider(provider) else {
            return Ok(Observed::Unknown {
                why: "Orbit could not confirm the Safe's own position at a settled block, so it cannot say what became of this review. Read this review again in a moment."
                    .into(),
                detail: Some("no connection that named a settled block could be read".into()),
            });
        };
        return Ok(
            match FinalizationSafe::new(preimage.safe, pinned)
                .nonce()
                .block(ceiling.into())
                .call()
                .await
            {
                Ok(settled) if nonce_has_executed(preimage.nonce, settled) => {
                    // "never ran" only from pages whose own
                    // answering endpoint shows it had their last block.
                    match proven_absent(
                        state,
                        endpoints,
                        preimage.safe,
                        digest,
                        from_block,
                        ceiling,
                    )
                    .await
                    {
                        Ok(()) => {
                            forget_coverage(state, Coverage::Scanned, memo_key);
                            forget_coverage(state, Coverage::Proven, memo_key);
                            Observed::NeverRan
                        }
                        Err(why) => Observed::Unknown {
                            why: "Orbit cannot confirm yet what became of this review: its connection could not show that it had all of the Safe's recent history. Read this review again in a moment and the answer will be there."
                                .into(),
                            detail: Some(format!(
                                "no execution event for this digest in blocks {from_block}-{latest}, but absence up to {ceiling} was not proven: {why}"
                            )),
                        },
                    }
                }
                Ok(_) => Observed::Unknown {
                    why: "Orbit cannot yet say what became of this review: the Safe moved past it only in blocks that are too recent to be settled. Read this review again in a moment and the answer will be there."
                        .into(),
                    detail: Some(format!(
                        "no execution event for this digest in blocks {from_block}-{latest}, and the Safe's nonce had not moved past {} at the confirmed ceiling {ceiling}",
                        preimage.nonce
                    )),
                },
                Err(e) => Observed::Unknown {
                    why: "Orbit could not confirm the Safe's own position at a settled block, so it cannot say what became of this review. Read this review again in a moment, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page."
                        .into(),
                    detail: Some(format!(
                        "nonce() at block {ceiling} failed: {}",
                        crate::redact::url(&e.to_string())
                    )),
                },
            },
        );
    };
    let transaction_hash = log
        .transaction_hash
        .ok_or_else(|| err("Execution event has no transaction hash"))?;
    let block_number = log
        .block_number
        .ok_or_else(|| err("Execution event has no block number"))?;
    let block_hash = log
        .block_hash
        .ok_or_else(|| err("Execution event has no block hash"))?;
    verified_execution(
        provider,
        preimage.safe,
        digest,
        transaction_hash,
        block_number,
        block_hash,
        Some(kind),
    )
    .await
    .map_err(err)?;
    let settled = settled_by_voters(
        provider,
        &reader,
        record_up_to,
        preimage.safe,
        digest,
        transaction_hash,
        block_number,
        block_hash,
        kind,
    )
    .await;
    let batch = ExecutedBatch {
        transaction_hash,
        block_number,
        block_hash,
        settled,
    };
    // Found: the history is not paged again; later reads re-prove this
    // pointer from its receipt.
    forget_coverage(state, Coverage::Scanned, memo_key);
    keep_pointer(
        state,
        ExecutionPointer {
            safe: preimage.safe,
            digest,
            from_block,
            transaction_hash,
            block_number,
            block_hash,
        },
    );
    Ok(match kind {
        ExecutionEvent::Success => {
            // It may have changed the owners or threshold.
            crate::onboard::service_reads::forget_safe_details(preimage.safe);
            Observed::Executed(batch)
        }
        ExecutionEvent::Failure => Observed::Reverted(batch),
    })
}

/// The older shape: "did the nonce move" and "is there a successful
/// execution". Kept for tests that still assert that collapse; production
/// status uses [`observe_owner_outcome`].
#[cfg(test)]
pub(crate) async fn observe_owner_batch(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    preimage: &BatchPreimage,
    from_block: u64,
) -> Result<(bool, Option<ExecutedBatch>), McpError> {
    let observed = observe_owner_outcome(provider, endpoints, preimage, from_block).await?;
    if let Some(why) = observed.why() {
        return Err(err(why));
    }
    Ok((
        observed.nonce_advanced(),
        match &observed {
            Observed::Executed(b) => Some(b.clone()),
            _ => None,
        },
    ))
}
/// The same file the coverage predicate reads
/// (`root_update::setup_record_absent`): one path, so they cannot drift.
fn binding_path(state: &Path, machine: &str) -> PathBuf {
    crate::onboard::zero_root_update::binding_path(state, machine)
}
/// With the previous root still live at the first read, the root
/// to finalize against once the reviewed transaction's outcome is known. An
/// execution continues finalization with the root at its own block when that
/// root moved; everything else is an unfinished update.
fn root_after_outcome(
    observed: &Observed,
    roots: Option<(B256, B256)>,
    previous: B256,
) -> Result<B256, McpError> {
    // (root at the execution's block, root at the current head): the update
    // must have moved the root at its own block; finalization then judges the
    // CURRENT root, so one set back afterwards is refused by the caller.
    match (observed, roots) {
        (Observed::Executed(_), Some((at_execution, now))) if at_execution != previous => Ok(now),
        _ => Err(unfinished_root_update(observed)),
    }
}

/// The live root is neither the previous nor the reviewed one.
/// With an observed execution the update ran and the root moved on since;
/// without one, what happened is unknown, and the update may still be queued.
fn root_update_differs(executed_seen: bool) -> McpError {
    if executed_seen {
        return root_update_moved();
    }
    McpError::invalid_params(
        "Setup finalization: the Safe's permissions are neither the previous ones nor this update's, and Orbit has not seen this update run. It may still be waiting for you to approve it. Nothing was sent",
        Some(serde_json::json!({
            "code": "root_update_unknown",
            "outcome": "not_observed",
            "next": "Check the Safe's queued transactions and read verify_setup. Do not prepare this change again until this update has run or been rejected.",
        })),
    )
}

/// The differing-root answer from what the chain reports for the
/// reviewed update. Only an observed execution means it ran and moved on;
/// a revert, a nonce taken by another transaction, or no answer is unknown.
fn root_update_differs_after(observed: &Observed) -> McpError {
    root_update_differs(observed.confirmed())
}

/// The reviewed root update ran, but the module's root has
/// since moved to something else (set back, or replaced by a later change).
fn root_update_moved() -> McpError {
    McpError::invalid_params(
        "Setup finalization: this root update ran, but the Safe's permissions have changed again since, so the reviewed update is no longer the active one. Nothing was sent",
        Some(serde_json::json!({
            "code": "root_update_moved",
            "outcome": "executed",
            "next": "Read verify_setup for this Safe to see its current permissions, then prepare the change again if it is still wanted.",
        })),
    )
}

/// Why a root update whose previous root is still live has not
/// finished, typed by what the chain says about the reviewed transaction.
fn unfinished_root_update(observed: &Observed) -> McpError {
    let (code, message, next) = match observed {
        Observed::Pending => (
            "root_update_pending",
            "owner root-update execution is still pending; the Safe's current permissions (none, if it has none yet) remain active and no transaction was sent",
            "Wait until you execute the reviewed update in your Safe app, then call finalize_root_update again.",
        ),
        Observed::NeverRan => (
            "root_update_superseded",
            "this root update did not run: the Safe's nonce for it was used by a different transaction, so the reviewed update can never run. Previous permissions remain active and no transaction was sent",
            "Tell the user this update was rejected or replaced in their Safe. To change permissions, prepare the change again for a fresh review; do not wait for this one.",
        ),
        Observed::Reverted(_) => (
            "root_update_reverted",
            "this root update ran and reverted, so it changed nothing and can never run again. The Safe's current permissions (none, if it has none yet) remain active",
            "Prepare the change again for a fresh review.",
        ),
        Observed::Executed(_) => (
            "root_update_mismatch",
            "the reviewed root update executed but the module still reports the previous root; nothing was changed here",
            "Read verify_setup for this Safe before preparing anything else.",
        ),
        Observed::Unknown { why, .. } => (
            "root_update_unknown",
            why.as_str(),
            "Read the status again once the network answers; do not prepare a replacement until then.",
        ),
    };
    McpError::invalid_params(
        crate::redact::url(&format!("Setup finalization: {message}")),
        Some(
            serde_json::json!({"code": code, "outcome": owner_batch_settled_status(observed), "next": next}),
        ),
    )
}

/// Whether the reviewed batch has not created its module,
/// and never will by itself: it still waits for the owners (`Pending`), or it
/// is proven never to have run (rejected in the Safe app: another transaction
/// took its nonce) or to have run and reverted. Then a module that batch was
/// to create has no code, which is "not yet", never a failed read. An
/// executed batch or an unknown outcome is not covered.
pub(crate) fn batch_left_module_uncreated(observed: &Observed) -> bool {
    matches!(
        observed,
        Observed::Pending | Observed::NeverRan | Observed::Reverted(_)
    )
}

/// The reviewed batch's `operator_active` postcondition at `at`.
///
/// Before the owner executes the setup batch, the module it creates
/// has no code, so it has no operator: that is "not yet", never a failed
/// check that strands the owner's review of the one batch that creates it.
/// Only while the batch has not run (`batch_pending`: the Safe's nonce has
/// not advanced past it, or the batch is proven never to have created
/// anything: [`batch_left_module_uncreated`]) and the module is pending at the same height
/// ([`crate::onboard::quick_setup::module_pending_in_owner_batch`]: recorded
/// as created by that batch, not enabled on the Safe, no code). Once the
/// batch ran, a read at a lagging height fails (retryable), never
/// "executed, but the required state is not present"; a module recorded as
/// deployed with no code, a wrong address, or an unreadable chain still
/// fails.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn operator_active_at<P>(
    provider: &P,
    state_dir: &std::path::Path,
    chain: &str,
    safe: Address,
    module: Address,
    operator: Address,
    at: u64,
    batch_pending: bool,
) -> Result<bool, McpError>
where
    P: alloy::providers::Provider<alloy::network::Ethereum>,
{
    let contract = crate::chain::module::IMakinaXModule::new(module, provider);
    match contract.isOperator(operator).block(at.into()).call().await {
        Ok(active) => Ok(active),
        Err(e) => {
            if batch_pending
                && crate::onboard::quick_setup::module_pending_in_owner_batch(
                    provider,
                    state_dir,
                    chain,
                    safe,
                    module,
                    Some(at),
                )
                .await
            {
                Ok(false)
            } else {
                Err(err(e))
            }
        }
    }
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(
        crate::redact::url(&format!("Setup finalization: {e}")),
        None,
    )
}
/// The reviewed batch's outcome can't be told yet (the network didn't answer, or the blocks since
/// are not settled), typed: `retry` because reading again later is the remedy, and nothing about
/// the batch is concluded (fail closed: never "never ran").
fn review_outcome_unknown(why: &str) -> McpError {
    McpError::invalid_params(
        crate::redact::url(&format!("Setup finalization: {why}")),
        Some(serde_json::json!({"code": "review_outcome_unknown", "retry": true})),
    )
}
/// A chain read for a review's status that didn't come back (issue 248): the outcome is unknown,
/// never a failed step, so the owner page keeps its "couldn't confirm yet" state and reads again.
/// Nothing about the batch is concluded from it.
fn status_read_unknown(what: &str, e: impl std::fmt::Display) -> McpError {
    review_outcome_unknown(&format!(
        "Orbit couldn't read {what} from the network just now. Read this review again in a moment. ({e})"
    ))
}
/// The remedy text for a stale head: makinax's own `RecentHeadError::Behind` renders a neutral
/// "change the configured endpoint", and this owner page has a specific place for that.
fn recent_head_err(e: makinax::ext::chain::RecentHeadError) -> McpError {
    match e {
        makinax::ext::chain::RecentHeadError::Behind { head_block } => err(format!(
            "the endpoint answering for this chain is behind: its latest block ({head_block}) is too old to judge this Safe's current state. Read again, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page"
        )),
        other => err(other),
    }
}
fn validate_identity(
    b: &Binding,
    machine: &str,
    chain: &str,
    chain_id: u64,
    safe: Address,
    module: Address,
) -> Result<(), String> {
    if b.machine != machine
        || b.chain != chain
        || b.chain_id != chain_id
        || b.safe != safe
        || b.module != module
        || b.preimage.safe != safe
        || b.preimage.chain_id != chain_id
        || (b.kind == ReviewKind::Root && b.root == B256::ZERO)
    {
        return Err("reviewed batch does not match this Safe, module and chain".into());
    }
    Ok(())
}
fn read_initial_proposal_binding(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    digest: Option<B256>,
) -> Result<Binding, String> {
    let bytes = std::fs::read(binding_path(state, machine)).map_err(|e| format!(
        "Initial proposal requires its generated batch binding: {e}. Preserve any pending proposal and recover the exact reviewed artifact."
    ))?;
    let b: Binding = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid generated batch binding: {e}"))?;
    let digest = digest
        .map(Ok)
        .unwrap_or_else(|| crate::onboard::batch_show::digest(&b.preimage))?;
    validate_initial_proposal_binding(&b, machine, cfg, digest)?;
    if keccak256(std::fs::read(&b.rootfile).map_err(|e| e.to_string())?) != b.file_hash {
        return Err("Reviewed rootfile changed; proposal refused".into());
    }
    Ok(b)
}

fn validate_initial_proposal_binding(
    b: &Binding,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    digest: B256,
) -> Result<(), String> {
    let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or("Unknown proposal chain")?;
    validate_identity(b, machine, &cfg.chain, chain_id, cfg.safe, cfg.module)?;
    if b.finalized || b.previous.is_some() {
        return Err("Initial proposal cannot reuse an activated or replacement binding".into());
    }
    if crate::onboard::batch_show::digest(&b.preimage)? != digest {
        return Err("Safe nonce or batch changed after review; proposal refused".into());
    }
    Ok(())
}

#[cfg(test)]
fn link_config(
    raw: &str,
    machine: &str,
    safe: Address,
    module: Address,
    chain: &str,
    source: &str,
) -> Result<String, String> {
    link_config_expected(raw, machine, safe, module, chain, source, None)
}
fn link_config_expected(
    raw: &str,
    machine: &str,
    safe: Address,
    module: Address,
    chain: &str,
    source: &str,
    previous: Option<&str>,
) -> Result<String, String> {
    let doc: toml::Value = toml::from_str(raw).map_err(|e| format!("invalid config: {e}"))?;
    let block = doc
        .get("safes")
        .and_then(|v| v.get(machine))
        .ok_or("Safe config block is absent")?;
    let address_matches = |key| {
        block
            .get(key)
            .and_then(toml::Value::as_str)
            .and_then(|v| v.parse::<Address>().ok())
    };
    if address_matches("safe") != Some(safe)
        || address_matches("module") != Some(module)
        || block.get("chain").and_then(toml::Value::as_str) != Some(chain)
    {
        return Err("Safe config identity changed".into());
    }
    let existing = block.get("rootfile").and_then(toml::Value::as_str);
    if existing == Some(source) {
        return Ok(raw.to_string());
    }
    if existing != previous {
        return Err("configured rootfile differs from the reviewed previous source".into());
    }
    if existing.is_some() {
        let header = format!("[safes.{machine}]");
        let mut inside = false;
        let mut replaced = false;
        let mut out = String::new();
        for line in raw.split_inclusive('\n') {
            if line.trim().starts_with('[') {
                inside = line.trim() == header;
            }
            if inside
                && line
                    .split_once('=')
                    .is_some_and(|(key, _)| key.trim() == "rootfile")
            {
                if replaced {
                    return Err("duplicate rootfile key".into());
                }
                out.push_str(&format!(
                    "rootfile = {}\n",
                    toml::Value::String(source.to_string())
                ));
                replaced = true;
            } else {
                out.push_str(line);
            }
        }
        if !replaced {
            return Err("rootfile key cannot be safely updated".into());
        }
        let parsed: toml::Value =
            toml::from_str(&out).map_err(|e| format!("updated config invalid: {e}"))?;
        let mut expected = doc.clone();
        expected["safes"][machine]["rootfile"] = toml::Value::String(source.into());
        if parsed != expected {
            return Err("rootfile replacement changed unrelated config".into());
        }
        return Ok(out);
    }
    // Preserve comments and unrelated sections. Only the generated bare-key
    // Safe blocks are eligible; arbitrary TOML/header rewriting is not needed.
    let header = format!("[safes.{machine}]");
    let mut out = String::new();
    let mut found = false;
    for line in raw.split_inclusive('\n') {
        out.push_str(line);
        if line.trim() == header {
            if found {
                return Err("duplicate Safe block".into());
            }
            if !line.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!(
                "rootfile = {}\n",
                toml::Value::String(source.to_string())
            ));
            found = true;
        }
    }
    if !found {
        return Err("Safe block header cannot be safely updated".into());
    }
    let _: toml::Value =
        toml::from_str(&out).map_err(|e| format!("updated config invalid: {e}"))?;
    Ok(out)
}
fn validate_previous(
    previous: &PreviousRoot,
    source: &str,
    bytes: &[u8],
    loaded: Option<B256>,
) -> Result<(), String> {
    if source != previous.source
        || keccak256(bytes) != previous.file_hash
        || loaded != Some(previous.root)
    {
        return Err(
            "previous rootfile source, bytes or loaded permissions changed after review".into(),
        );
    }
    Ok(())
}

fn replacement_is_active(
    b: &Binding,
    source: Option<&str>,
    loaded_root: Option<B256>,
    unrooted: bool,
) -> bool {
    b.previous.is_some()
        && source == Some(format!("local:{}", b.rootfile.display()).as_str())
        && loaded_root == Some(b.root)
        && !unrooted
}
fn nonce_has_executed(reviewed_nonce: u64, current: U256) -> bool {
    current >= U256::from(reviewed_nonce) + U256::from(1)
}

/// The two outcomes a Safe reports for one of its own transactions. Both
/// consume the nonce; only the first means the change took effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutionEvent {
    Success,
    Failure,
}

// Safe versions differ only in whether txHash is indexed. Require the exact
// event layout; never interpret payment bytes as a transaction hash.
//
// `ExecutionFailure` is matched with the same discipline, because a
// batch that ran and reverted is the one case that must never be reported as
// never sent.
fn execution_event(topics: &[B256], data: &[u8], digest: B256) -> Option<ExecutionEvent> {
    let kind = match topics.first() {
        Some(t) if *t == keccak256("ExecutionSuccess(bytes32,uint256)") => ExecutionEvent::Success,
        Some(t) if *t == keccak256("ExecutionFailure(bytes32,uint256)") => ExecutionEvent::Failure,
        _ => return None,
    };
    let matches = match (topics.len(), data.len()) {
        (2, 32) => topics[1] == digest,
        (1, 64) => data[..32] == digest[..],
        _ => false,
    };
    matches.then_some(kind)
}

impl Service {
    /// Orbit's setup record for `machine`, for `root_update::first_setup_complete`.
    pub(crate) fn setup_record(&self, machine: &str) -> crate::onboard::root_update::SetupRecord {
        use crate::onboard::root_update::SetupRecord;
        match std::fs::read(binding_path(&self.settings().state_dir(), machine)) {
            Ok(bytes) => match serde_json::from_slice::<Binding>(&bytes) {
                Ok(b) => SetupRecord::Binding {
                    finalized: b.finalized,
                    update: b.previous.is_some(),
                },
                Err(_) => SetupRecord::Unreadable,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => SetupRecord::Absent,
            Err(_) => SetupRecord::Unreadable,
        }
    }

    /// Whether a reviewed setup artifact for this exact digest was
    /// already saved (an earlier review, maybe already signed).
    pub(crate) fn reviewed_artifact_exists(&self, machine: &str, digest: B256) -> bool {
        artifact_path(&self.settings().state_dir(), machine, digest)
            .try_exists()
            .unwrap_or(true)
    }

    /// The digest of `machine`'s first setup batch once it executed and
    /// its root was activated (a finalized binding that is not an update).
    /// `None` otherwise, or when the record can't be read.
    pub(crate) fn executed_first_setup_digest(&self, machine: &str) -> Option<B256> {
        let bytes = std::fs::read(binding_path(&self.settings().state_dir(), machine)).ok()?;
        let b: Binding = serde_json::from_slice(&bytes).ok()?;
        (b.finalized && b.previous.is_none() && b.kind.is_root())
            .then(|| crate::onboard::batch_show::digest(&b.preimage).ok())
            .flatten()
    }

    pub(crate) fn root_update_pending(&self, machine: &str) -> bool {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return false;
        };
        let Ok(bytes) = std::fs::read(binding_path(&self.settings().state_dir(), machine)) else {
            return false;
        };
        let Ok(b) = serde_json::from_slice::<Binding>(&bytes) else {
            return false;
        };
        b.previous.is_some()
            && !replacement_is_active(
                &b,
                cfg.rootfile.as_ref().map(ToString::to_string).as_deref(),
                self.library_map(machine)
                    .ok()
                    .and_then(|l| l.get(machine).map(|l| l.root())),
                self.inner.unrooted.read().unwrap().contains_key(machine),
            )
    }

    /// Save the exact response and original nested TxBuilder bytes delivered to
    /// the caller, not a later reconstruction from root/catalog/current nonce.
    pub(crate) fn save_reviewed_setup_artifact(
        &self,
        machine: &str,
        body: &str,
    ) -> Result<(), McpError> {
        let fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(body).map_err(err)?;
        let Some(raw_id) = fields.get("reviewed_batch") else {
            return Ok(());
        };
        if raw_id.get() == "null" {
            return Ok(());
        }
        let id: ReviewedBatchStatusArgs = serde_json::from_str(raw_id.get()).map_err(err)?;
        let binding: Binding = serde_json::from_slice(
            &std::fs::read(binding_path(&self.settings().state_dir(), machine)).map_err(err)?,
        )
        .map_err(err)?;
        validate_status_identity(&binding, &id).map_err(err)?;
        let tx_builder_json = fields
            .get("tx_builder_json")
            .ok_or_else(|| err("Executable batch bytes missing"))?
            .get()
            .to_owned();
        let saved = SavedArtifact {
            binding,
            body: body.into(),
            tx_builder_json,
        };
        validate_saved_artifact(&saved, &id).map_err(err)?;
        let path = artifact_path(&self.settings().state_dir(), machine, id.safe_tx_hash);
        match std::fs::read(&path) {
            Ok(existing) => {
                let prior: SavedArtifact = serde_json::from_slice(&existing).map_err(err)?;
                if prior.body != body {
                    let mut refusal = err(
                        "This exact review already exists; recover its original artifact instead of regenerating it. Nothing new was made; the original review is still the one to approve.",
                    );
                    refusal.data = Some(review_exists_data(&prior, &id));
                    return Err(refusal);
                }
                return Ok(());
            }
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
            Ok(_) => std::fs::File::open(parent)
                .and_then(|f| f.sync_all())
                .map_err(err),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                self.save_reviewed_setup_artifact(machine, body)
            }
            Err(e) => Err(err(e)),
        }
    }

    pub(crate) fn recover_setup_artifact(
        &self,
        args: &SetupArtifactArgs,
    ) -> Result<serde_json::Value, McpError> {
        let identity = crate::onboard::setup_scope::validate_artifact(
            &self.settings(),
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(err)?;
        let machine = identity.safe.clone().ok_or_else(|| {
            err("A configured destination Safe is required for artifact recovery")
        })?;
        let cfg = self.machine_cfg(&machine)?;
        let digest = if let Some(id) = &args.reviewed_batch {
            if id.safe != machine
                || id.expected_safe != cfg.safe
                || Some(id.expected_chain_id) != crate::chain::chain_id_for(&cfg.chain)
            {
                return Err(err("Reviewed artifact scope changed"));
            }
            id.safe_tx_hash
        } else {
            match initial_artifact_digest(&self.settings().state_dir(), &machine, &cfg)? {
                Some(digest) => digest,
                None => return Ok(serde_json::json!({"artifact":null,"setup_scope":identity})),
            }
        };
        let raw = std::fs::read(artifact_path(
            &self.settings().state_dir(),
            &machine,
            digest,
        ))
        .map_err(|e| {
            err(format!(
                "Original reviewed artifact unavailable: {e}; no replacement was generated"
            ))
        })?;
        let saved: SavedArtifact = serde_json::from_slice(&raw).map_err(err)?;
        let id = ReviewedBatchStatusArgs {
            safe: machine,
            expected_safe: cfg.safe,
            expected_chain_id: identity.chain_id,
            safe_tx_hash: digest,
        };
        validate_saved_artifact(&saved, &id).map_err(err)?;
        if !initial_artifact(&saved)? {
            return Err(err(
                "The exact requested artifact is a later checkout, not an initial setup review; its identity and bytes were preserved.",
            ));
        }
        if saved.binding.module != cfg.module || saved.binding.chain != cfg.chain {
            return Err(err("Artifact module identity changed"));
        }
        let mut body: serde_json::Value = serde_json::from_str(&saved.body).map_err(err)?;
        // The Safe app links in this response are rebuilt from today's chain profile, as the
        // review_exists handback does. The saved file, `json` and the digest binding are untouched.
        if body.get("primary_action").is_some() {
            body["primary_action"] = refreshed_safe_links(
                &body["primary_action"],
                &saved.binding.chain,
                saved.binding.safe,
            );
        }
        Ok(
            serde_json::json!({"setup_scope":identity,"artifact":{"identity":body["reviewed_batch"],"json":saved.tx_builder_json,"body":body}}),
        )
    }

    pub(crate) async fn finalize_setup_artifact(
        &self,
        args: &SetupArtifactArgs,
    ) -> Result<CallToolResult, McpError> {
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        let ctx = self.pipeline();
        let _send_guard = ctx.send_lock.lock().await;
        let id = args
            .reviewed_batch
            .as_ref()
            .ok_or_else(|| err("Exact reviewed batch identity is required"))?;
        if let Some(done) = self.finalize_earlier_setup(args, id).await? {
            self.spawn_activation(&id.safe, &done);
            return Ok(done);
        }
        self.recover_setup_artifact(args)?;
        let bytes =
            std::fs::read(binding_path(&self.settings().state_dir(), &id.safe)).map_err(err)?;
        validate_status_identity(&serde_json::from_slice(&bytes).map_err(err)?, id).map_err(err)?;
        let answer = self
            .finalize_bound_root(&id.safe, bytes)
            .await?
            .ok_or_else(|| err("Exact execution is not confirmed; no local root was activated"))?;
        // Package steps run off this path.
        self.spawn_activation(&id.safe, &answer);
        Ok(answer)
    }

    /// `id` names an earlier first setup that was replaced and ran all the same: setup is finished
    /// with that one. `None`: `id` is the current review, or no such setup is active.
    async fn finalize_earlier_setup(
        &self,
        args: &SetupArtifactArgs,
        id: &ReviewedBatchStatusArgs,
    ) -> Result<Option<CallToolResult>, McpError> {
        let settings = self.settings();
        let state = settings.state_dir();
        let identity = crate::onboard::setup_scope::validate_artifact(
            &settings,
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(err)?;
        let kept = discard::discarded_dir(&state, &id.safe)
            .join(format!("{:x}.binding.json", id.safe_tx_hash));
        if identity.safe.as_deref() != Some(id.safe.as_str())
            || identity.address != Some(id.expected_safe)
            || identity.chain_id != id.expected_chain_id
            || self.current_reviewed_digest(&id.safe).ok() == Some(id.safe_tx_hash)
            || !kept.is_file()
        {
            return Ok(None);
        }
        let cfg = self.machine_cfg(&id.safe)?;
        let waiting = std::fs::read(binding_path(&state, &id.safe))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Binding>(&bytes).ok());
        self.finish_from_discarded_setup(&id.safe, &cfg, None, waiting.map(|b| b.root))
            .await
    }

    pub(crate) async fn bind_initial_setup_batch(
        &self,
        machine: &str,
        rootfile: &Path,
        root: B256,
        batch: &serde_json::Value,
        // Setup finished with no permissions; this is an update.
        from_zero: bool,
    ) -> Result<serde_json::Value, McpError> {
        let settings = self.settings();
        let cfg = self.machine_cfg(machine)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let chain_id = provider.get_chain_id().await.map_err(err)?;
        if Some(chain_id) != crate::chain::chain_id_for(&cfg.chain) {
            return Err(err("RPC chain identity changed"));
        }
        let nonce: u64 = FinalizationSafe::new(cfg.safe, &provider)
            .nonce()
            .call()
            .await
            .map_err(err)?
            .try_into()
            .map_err(err)?;
        // A first setup batch only for a Safe with no root.
        if cfg.rootfile.is_none()
            && crate::instructions::verify::root_at(&provider, cfg.module, None)
                .await
                .map_err(err)?
                != B256::ZERO
        {
            return Err(discard::first_setup_already_live());
        }
        let calls = batch["transactions"]
            .as_array()
            .ok_or_else(|| err("batch calls absent"))?
            .iter()
            .map(|v| {
                if v["value"].as_str() != Some("0") {
                    return Err(err("nonzero configuration call"));
                }
                Ok(ShownCall {
                    value: alloy::primitives::U256::ZERO,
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
        let path = rootfile.canonicalize().map_err(err)?;
        if !path.starts_with(
            settings
                .state_dir()
                .join("calibers")
                .canonicalize()
                .map_err(err)?,
        ) {
            return Err(err("rootfile is outside Orbit's composition artifacts"));
        }
        let content = std::fs::read(&path).map_err(err)?;
        let file_hash = keccak256(&content);
        let snapshot = settings
            .state_dir()
            .join("calibers/onboarding-reviewed")
            .join(format!("{file_hash:x}.rootfile.toml"));
        if snapshot.exists() {
            if std::fs::read(&snapshot).map_err(err)? != content {
                return Err(err("reviewed snapshot was modified"));
            }
        } else {
            crate::perms::write_private(&snapshot, &content).map_err(err)?;
        }
        let previous = if let Some(src) = &cfg.rootfile {
            let previous_path = match src {
                crate::settings::RootfileSource::Local(p) => p,
                _ => return Err(err("root update requires a local previous rootfile")),
            };
            let previous_bytes = std::fs::read(previous_path).map_err(err)?;
            let old = crate::instructions::InstructionLibrary::load(src)
                .await
                .map_err(err)?;
            let loaded_root = self.library_map(machine)?.get(machine).map(|l| l.root());
            if loaded_root != Some(old.root()) {
                return Err(McpError::invalid_params(
                    "The permissions loaded in this Orbit changed while the update was being prepared. Prepare it again.",
                    Some(serde_json::json!({"code": "loaded_root_changed"})),
                ));
            }
            if old.root() == B256::ZERO || self.inner.unrooted.read().unwrap().contains_key(machine)
            {
                return Err(McpError::invalid_params(
                    "This Orbit has no active permissions loaded for this Safe yet. Finish setup first.",
                    Some(
                        serde_json::json!({"code": "no_active_root", "next_action": no_active_root_next_action_for(&cfg.chain, machine, cfg.safe)}),
                    ),
                ));
            }
            if old.root() == root {
                return Err(McpError::invalid_params(
                    "These permissions are already active; there is nothing for you to sign.",
                    Some(serde_json::json!({"code": "root_unchanged"})),
                ));
            }
            let live_previous = crate::instructions::verify::root_at(&provider, cfg.module, None)
                .await
                .map_err(err)?;
            if live_previous != old.root() {
                return Err(err(
                    "live permissions no longer match the previous loaded root; recheck before composing an update",
                ));
            }
            if std::fs::read(previous_path).map_err(err)? != previous_bytes {
                return Err(err("previous rootfile changed during review"));
            }
            Some(PreviousRoot {
                source: src.to_string(),
                root: old.root(),
                file_hash: keccak256(previous_bytes),
            })
        } else {
            zero_root_update::previous_without_rootfile(self, machine, from_zero)?
        };
        let b = Binding {
            settings: settings_adoption::composed_settings(
                &settings.state_dir(),
                machine,
                root,
                cfg.safe,
                chain_id,
            )?,
            previous,
            finalized: false,
            kind: ReviewKind::Root,
            machine: machine.into(),
            chain: cfg.chain.clone(),
            chain_id,
            safe: cfg.safe,
            module: cfg.module,
            file_hash,
            rootfile: snapshot.canonicalize().map_err(err)?,
            root,
            from_block: provider.get_block_number().await.map_err(err)?,
            preimage: BatchPreimage {
                safe: cfg.safe,
                chain_id,
                nonce,
                calls,
                value_route: false,
            },
        };
        let safe_tx_hash = crate::onboard::batch_show::digest(&b.preimage).map_err(err)?;
        let target = binding_path(&settings.state_dir(), machine);
        match std::fs::read(&target) {
            Ok(bytes) => {
                let previous: Binding = serde_json::from_slice(&bytes).map_err(err)?;
                zero_root_update::refuse_setup_over_update(&previous, &b)?;
                if crate::onboard::batch_show::digest(&previous.preimage).map_err(err)?
                    == safe_tx_hash
                {
                    if previous.machine != b.machine
                        || previous.previous.is_some() != b.previous.is_some()
                        || previous.safe != b.safe
                        || previous.chain_id != b.chain_id
                        || previous.module != b.module
                        || previous.file_hash != b.file_hash
                        || previous.root != b.root
                    {
                        return Err(err(
                            "Existing reviewed binding changed; no original artifact was replaced",
                        ));
                    }
                    withdraw::forget(&settings.state_dir(), machine)?;
                    return Ok(
                        serde_json::json!({"safe":machine,"expected_safe":previous.safe,"expected_chain_id":previous.chain_id,"safe_tx_hash":safe_tx_hash}),
                    );
                }
                discard::keep_replaced(&settings.state_dir(), machine, &previous, &bytes)?;
                crate::onboard::setup_send::forget_fee(&settings.state_dir(), chain_id);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
        crate::perms::write_private(
            &binding_path(&settings.state_dir(), machine),
            &serde_json::to_vec(&b).map_err(err)?,
        )
        .map_err(err)?;
        Ok(
            serde_json::json!({"safe":machine,"expected_safe":b.safe,"expected_chain_id":b.chain_id,"safe_tx_hash":safe_tx_hash}),
        )
    }

    pub(crate) fn check_initial_setup_digest(
        &self,
        machine: &str,
        digest: B256,
    ) -> Result<(), McpError> {
        let cfg = self.machine_cfg(machine)?;
        let path = binding_path(&self.settings().state_dir(), machine);
        match std::fs::read(path) {
            Ok(bytes) => {
                let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
                if (cfg.rootfile.is_some() && b.previous.is_none())
                    || (b.finalized
                        && replacement_is_active(
                            &b,
                            cfg.rootfile.as_ref().map(ToString::to_string).as_deref(),
                            self.library_map(machine)?.get(machine).map(|l| l.root()),
                            self.inner.unrooted.read().unwrap().contains_key(machine),
                        ))
                {
                    return Ok(());
                }
                if crate::onboard::batch_show::digest(&b.preimage).map_err(err)? != digest {
                    return Err(err(
                        "Safe nonce or batch changed after review; regenerate the onboarding batch before proposing or presenting it",
                    ));
                }
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(err(e)),
        }
    }

    /// The reviewed batch behind `digest` for this Safe, or a plain
    /// refusal. Order: setup/root/owner-change store (one artifact
    /// namespace), then Core HYPE, then the Hyperliquid signer. A digest no
    /// store holds is refused; nothing is generated here.
    pub(crate) fn reviewed_target(
        &self,
        machine: &str,
        digest: B256,
    ) -> Result<ReviewedTarget, McpError> {
        let cfg = self.machine_cfg(machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain)
            .ok_or_else(|| err("Unknown configured chain"))?;
        let state = self.settings().state_dir();
        let args = ReviewedBatchStatusArgs {
            safe: machine.into(),
            expected_safe: cfg.safe,
            expected_chain_id: chain_id,
            safe_tx_hash: digest,
        };
        let target = |preimage: BatchPreimage, kind, tx_builder_json, from_block| ReviewedTarget {
            machine: machine.into(),
            chain: cfg.chain.clone(),
            chain_id,
            safe: cfg.safe,
            safe_tx_hash: digest,
            preimage,
            kind,
            tx_builder_json,
            from_block,
            settings: serde_json::Value::Null,
        };
        // One digest, one store: a digest more than one store holds is
        // refused, never resolved by search order.
        let mut found: Vec<ReviewedTarget> = Vec::new();
        match read_status_binding(&state, &cfg, &args) {
            Ok((b, _, _)) => {
                if b.finalized {
                    return Err(err(
                        "This change is already active; there is nothing to send to the Safe app.",
                    ));
                }
                let kind = match (b.kind, b.previous.is_some()) {
                    (ReviewKind::OwnerChange, _) => ReviewedKind::OwnerChange,
                    (ReviewKind::Root, false) => ReviewedKind::Setup,
                    (ReviewKind::Root, true) => ReviewedKind::RootUpdate,
                };
                if kind == ReviewedKind::Setup && cfg.rootfile.is_none() {
                    // The initial batch keeps its package and permission checks.
                    self.check_onboarding_proposal_digest(machine, digest)?;
                }
                // The export bytes are handed out only after the same checks
                // every other reader runs; anything less is a refusal.
                let saved = read_saved_artifact(&state, &args)?;
                if saved.binding.preimage != b.preimage {
                    return Err(err(
                        "The saved review for this change does not match it; nothing was sent.",
                    ));
                }
                let mut t = target(
                    b.preimage,
                    kind,
                    Some(saved.tx_builder_json.clone()),
                    b.from_block,
                );
                t.settings = settings_adoption::saved_owner_text(&saved);
                found.push(t);
            }
            // A saved review for this digest exists but cannot be proven:
            // say so rather than "no reviewed change".
            Err(e) if std::fs::symlink_metadata(artifact_path(&state, machine, digest)).is_ok() => {
                return Err(e);
            }
            Err(_) => {}
        }
        // The artifact's own Safe and network AND the preimage the digest is
        // computed over must all be this Safe's.
        let same = |safe: Address, id: u64, chain: &str, p: &BatchPreimage| {
            safe == cfg.safe
                && id == chain_id
                && chain == cfg.chain
                && p.safe == cfg.safe
                && p.chain_id == chain_id
        };
        found.extend(
            crate::owner::core_hype_top_up::load_all(&state, machine)
                .into_iter()
                .filter(|a| {
                    a.safe_tx_hash == digest && same(a.safe, a.chain_id, &a.chain, &a.preimage)
                })
                .map(|a| {
                    target(
                        a.preimage,
                        ReviewedKind::CoreHypeTopUp,
                        Some(a.tx_builder_json),
                        a.from_block,
                    )
                }),
        );
        found.extend(
            crate::owner::hyperliquid_signer::load_all(&state, machine)
                .into_iter()
                .filter(|a| {
                    a.safe_tx_hash == digest && same(a.safe, a.chain_id, &a.chain, &a.preimage)
                })
                .map(|a| {
                    target(
                        a.preimage,
                        ReviewedKind::HyperliquidSigner,
                        Some(a.tx_builder_json),
                        a.from_block,
                    )
                }),
        );
        if found.len() > 1 {
            return Err(err(
                "Orbit holds more than one saved review for this reference, so it will not guess which to send. Nothing was sent.",
            ));
        }
        if let Some(t) = found.pop() {
            return Ok(t);
        }
        Err(err(
            "Orbit has no reviewed change with this reference for this Safe. Prepare and review the change first; nothing was sent.",
        ))
    }

    /// The digest the setup/root finalization pointer holds: what
    /// `propose_onboarding_batch` means by "this Safe's owner batch".
    pub(crate) fn current_reviewed_digest(&self, machine: &str) -> Result<B256, McpError> {
        let cfg = self.machine_cfg(machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain)
            .ok_or_else(|| err("Unknown configured chain"))?;
        let bytes = std::fs::read(binding_path(&self.settings().state_dir(), machine)).map_err(|_| {
            err("No owner batch has been prepared for this Safe yet. Call generate_onboarding_batch first; nothing was sent.")
        })?;
        let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
        validate_identity(&b, machine, &cfg.chain, chain_id, cfg.safe, cfg.module).map_err(err)?;
        crate::onboard::batch_show::digest(&b.preimage).map_err(err)
    }

    /// The reviewed change Orbit may still send for this Safe: the current one,
    /// never one that is already active, was replaced by a later plan or was
    /// withdrawn. `None` when there is no such change (nothing to send).
    pub(crate) fn open_reviewed_digest(&self, machine: &str) -> Option<B256> {
        let digest = self.current_reviewed_digest(machine).ok()?;
        let state = self.settings().state_dir();
        let b: Binding =
            serde_json::from_slice(&std::fs::read(binding_path(&state, machine)).ok()?).ok()?;
        (!b.finalized
            && crate::onboard::batch_show::digest(&b.preimage).ok()? == digest
            && read_superseded(&state, machine, digest).is_none()
            && !withdraw::is_withdrawn(&state, machine, digest))
        .then_some(digest)
    }

    /// Initial proposals may reuse only a successfully generated artifact.
    /// Keep legacy/general digest checking separate: its callers include
    /// established-root transactions with no initial setup binding.
    pub(crate) fn check_onboarding_proposal_digest(
        &self,
        machine: &str,
        digest: B256,
    ) -> Result<(), McpError> {
        self.check_initial_setup_digest(machine, digest)?;
        let cfg = self.machine_cfg(machine)?;
        if cfg.rootfile.is_some() {
            return Ok(());
        }
        let state = self.settings().state_dir();
        let b = read_initial_proposal_binding(&state, machine, &cfg, Some(digest)).map_err(err)?;
        let plan = crate::onboard::setup_plan::resolve(&state, &cfg.chain)
            .map_err(err)?
            .ok_or_else(|| err("setup package selection is absent"))?;
        let preimage =
            crate::compose::load_caliber_for_root(&state, machine, &format!("{:?}", b.root))
                .ok_or_else(|| err("reviewed root has no stored composition preimage"))?;
        crate::onboard::initial_permissions::validate(
            &state,
            &cfg.chain,
            &plan,
            &preimage.doc,
            cfg.safe,
            cfg.read_operator(self.signer_operator()),
            crate::settings::guardian_address_for(&cfg, &state).map(|g| g.address),
        )
        .map_err(err)?;
        if let Some(error) = self.onboarding_package_readiness(machine)?.error {
            return Err(err(error));
        }
        Ok(())
    }

    pub(crate) async fn reviewed_batch_status(
        &self,
        args: ReviewedBatchStatusArgs,
    ) -> Result<serde_json::Value, McpError> {
        let settings = self.settings();
        let cfg = self.machine_cfg(&args.safe)?;
        // A review the module re-plan replaced: never approve it.
        if let Some(s) = read_superseded(&settings.state_dir(), &args.safe, args.safe_tx_hash)
            && s.safe == args.expected_safe
            && s.safe == cfg.safe
            && s.chain_id == args.expected_chain_id
            && s.chain == cfg.chain
        {
            let current = match self.providers().get(&cfg.chain) {
                Ok(p) => FinalizationSafe::new(cfg.safe, p)
                    .nonce()
                    .call()
                    .await
                    .ok()
                    .and_then(|n| u64::try_from(n).ok()),
                Err(_) => None,
            };
            let replacement = replacement_nonce(&settings.state_dir(), &s);
            return Ok(superseded_status(&s, current, replacement));
        }
        let (b, path, bytes) = match read_status_binding(&settings.state_dir(), &cfg, &args) {
            Ok(found) => found,
            // A transaction Orbit never saved a review for gets a plain
            // answer about it, never a protocol error.
            Err(_) if !saved_review_exists(&settings.state_dir(), &args) => {
                return self.unsaved_batch_status(&cfg, &args).await;
            }
            Err(e) => return Err(e),
        };
        if b.kind == ReviewKind::OwnerChange {
            return self.owner_change_status(b, path, bytes, &args).await;
        }
        let configured_chain_id = crate::chain::chain_id_for(&cfg.chain)
            .ok_or_else(|| err("Unknown configured chain"))?;
        validate_identity(
            &b,
            &args.safe,
            &cfg.chain,
            configured_chain_id,
            cfg.safe,
            cfg.module,
        )
        .map_err(err)?;
        let actual_path = b.rootfile.canonicalize().map_err(err)?;
        let caliber_dir = settings
            .state_dir()
            .join("calibers")
            .canonicalize()
            .map_err(err)?;
        if actual_path != b.rootfile
            || !actual_path.starts_with(caliber_dir)
            || keccak256(std::fs::read(&actual_path).map_err(err)?) != b.file_hash
        {
            return Err(err("Reviewed rootfile bytes or location changed"));
        }
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let actual_chain = provider
            .get_chain_id()
            .await
            .map_err(|e| status_read_unknown("the network's chain id", e))?;
        validate_identity(
            &b,
            &args.safe,
            &cfg.chain,
            actual_chain,
            cfg.safe,
            cfg.module,
        )
        .map_err(err)?;
        let observed = observe_owner_outcome_kept(
            Some(&settings.state_dir()),
            provider,
            providers.endpoints(&cfg.chain).unwrap_or_default(),
            &b.preimage,
            b.from_block,
        )
        .await
        .map_err(|e| status_read_unknown("the Safe's nonce", e.message))?;
        if let Some(why) = observed.why() {
            return Err(review_outcome_unknown(why));
        }
        let nonce_advanced = observed.nonce_advanced();
        let execution = observed.execution();
        // The three postconditions are one observation of one moment, and that moment is bounded.
        // Unpinned, the root could come from a lagging endpoint while the module check came from a
        // current one, and "is the module enabled?" is compared against a fixed `true`, so a stale
        // yes has nothing to disagree with and passes on its own.
        let local_chain = self
            .providers()
            .url_for_mode(&cfg.chain, crate::chain::ProviderMode::Mainnet)
            .map(crate::chain::endpoint_is_local)
            .unwrap_or(false);
        let at = match crate::chain::recent_head(provider, local_chain).await {
            Ok(at) => at,
            Err(e @ makinax::ext::chain::RecentHeadError::Behind { .. }) => {
                return Err(recent_head_err(e));
            }
            Err(e) => return Err(status_read_unknown("the newest block", e)),
        };
        let root = crate::instructions::verify::root_at(&provider, cfg.module, Some(at))
            .await
            .map_err(|e| status_read_unknown("the module's permissions", e))?;
        let enabled = crate::chain::module::ISafe::new(cfg.safe, provider)
            .isModuleEnabled(cfg.module)
            .block(at.into())
            .call()
            .await
            .map_err(|e| status_read_unknown("whether the module is enabled", e))?;
        let operator = cfg
            .read_operator(self.signer_operator())
            .ok_or_else(|| err("Operator identity unavailable"))?;
        let operator_active = operator_active_at(
            provider,
            &settings.state_dir(),
            &cfg.chain,
            cfg.safe,
            cfg.module,
            operator,
            at,
            batch_left_module_uncreated(&observed),
        )
        .await
        .map_err(|e| status_read_unknown("the operator's role", e.message))?;
        let nonce_state = nonce_state(
            &observed,
            safe_nonce_at(provider, b.preimage.safe, Some(at))
                .await
                .map_err(|e| status_read_unknown("the Safe's nonce", e.message))?,
            b.preimage.nonce,
        );
        let current = self.machine_cfg(&args.safe)?;
        validate_identity(
            &b,
            &args.safe,
            &current.chain,
            crate::chain::chain_id_for(&current.chain).unwrap_or(0),
            current.safe,
            current.module,
        )
        .map_err(err)?;
        if self.settings().state_dir() != settings.state_dir()
            || current.read_operator(self.signer_operator()) != Some(operator)
            || std::fs::read(&path).map_err(err)? != bytes
            || keccak256(std::fs::read(&actual_path).map_err(err)?) != b.file_hash
        {
            return Err(err("Review changed during execution check; retry"));
        }
        let local_active = current.rootfile.as_ref().map(ToString::to_string)
            == Some(format!("local:{}", b.rootfile.display()))
            && self
                .libraries()
                .get(&args.safe)
                .is_some_and(|lib| lib.root() == b.root)
            && !self.inner.unrooted.read().unwrap().contains_key(&args.safe);
        let confirmed = observed.confirmed();
        // A batch still waiting for the owners whose module creation no longer lands where it
        // enables (Makina updated its module) must not be approved. Cheap: only for a module this
        // install planned that doesn't exist yet. An unanswered read says nothing here; the
        // post-execution check stays.
        let module_updated = !confirmed
            && !nonce_advanced
            && match crate::onboard::quick_setup::recorded_module_creation_for(
                &settings.state_dir(),
                &cfg.chain,
                cfg.module,
            ) {
                // OrbitProvider receipts only.
                Some(Ok(creation))
                    if !enabled
                        && matches!(
                            creation.source,
                            crate::chain::module_factory::ModuleSource::OrbitProvider { .. }
                        ) =>
                {
                    crate::onboard::quick_setup::module_creation_still_lands(
                        provider, &creation, cfg.safe, cfg.module,
                    )
                    .await
                    .is_err_and(|why| why == crate::chain::module_factory::MODULE_UPDATED)
                }
                _ => false,
            };
        if module_updated {
            return Ok(serde_json::json!({
                "safe":args.safe,"safe_address":b.safe,"module":b.module,"chain":b.chain,"chain_id":b.chain_id,
                "safe_tx_hash":args.safe_tx_hash,"reviewed_nonce":b.preimage.nonce,"nonce_state":nonce_state,"nonce_matches":nonce_matches_alias(nonce_state),
                "execution_status":reviewed_execution_status(&observed),"execution":execution,
                "module_updated":true,
                "next":crate::chain::module_factory::MODULE_UPDATED,
            }));
        }
        // A first setup batch rejected in the Safe app (or run and reverted) can never run; the one
        // way on is to set it aside and prepare setup again.
        let prepare_again = matches!(observed, Observed::NeverRan | Observed::Reverted(_))
            && b.kind == ReviewKind::Root
            && b.previous.is_none()
            && !b.finalized;
        let mut answer = serde_json::json!({
            "safe":args.safe,"safe_address":b.safe,"module":b.module,"chain":b.chain,"chain_id":b.chain_id,
            "safe_tx_hash":args.safe_tx_hash,"reviewed_nonce":b.preimage.nonce,"nonce_state":nonce_state,"nonce_matches":nonce_matches_alias(nonce_state),"reviewed_root":b.root,
            "simulation":simulation::latest(self, &settings.state_dir(), &current, &args),
            "execution_status":reviewed_execution_status(&observed),"execution":execution,
            // The proposal engine's last answer for this change, so
            // a reloaded page never offers a file the engine refused.
            "proposal_answer":super::proposal_journal::saved_answer(&settings.state_dir(),&b.preimage,args.safe_tx_hash),
            "owner_exported":super::proposal_journal::owner_exported(&settings.state_dir(),b.chain_id,b.safe,args.safe_tx_hash),
            "postconditions":{"root_matches":root==b.root,"module_enabled":enabled,"operator_active":operator_active,"observed_at_block":at},
            "local_root_active":local_active,"execution_postconditions_met":confirmed&&root==b.root&&enabled&&operator_active,
            "settings":settings_adoption::status(&settings.state_dir(), b.settings.as_ref()),
            "next":reviewed_batch_next(&BatchOutcome {
                confirmed,
                postconditions_met: root == b.root && enabled && operator_active,
                local_active,
                reverted: reviewed_execution_status(&observed) == "reverted",
                prepare_again,
                nonce_advanced,
                first_setup: b.is_first_setup(),
            }),
        });
        if prepare_again {
            answer["next_action"] = serde_json::json!({"tool": "discard_setup_batch", "args": {"chain": b.chain, "safe": args.safe}});
        }
        // An earlier setup ran instead and isn't finished here yet: said on every read until it is,
        // so a reloaded page finds it again.
        if b.is_first_setup()
            && !b.finalized
            && !confirmed
            && current.rootfile.is_none()
            && let Some((ran, _)) = self
                .earlier_setup_that_ran(&args.safe, &current, root, Some(&b))
                .await?
        {
            answer["earlier_setup"] =
                self.setups_compared(Some(args.safe.as_str()), ran, args.safe_tx_hash);
            answer["next"] = discard::EARLIER_SETUP_ACTIVE.into();
            answer["next_action"] =
                serde_json::json!({"tool": "run_quick_setup", "args": {"chain": b.chain}});
        }
        Ok(answer)
    }

    pub(crate) async fn finalize_initial_setup_scoped(
        &self,
        chain: &str,
        destination: Option<&str>,
    ) -> Result<Option<CallToolResult>, McpError> {
        let settings = self.settings();
        if crate::onboard::setup_plan::resolve(&settings.state_dir(), chain)
            .map_err(err)?
            .is_none()
        {
            return Ok(None);
        }
        let candidates: Vec<_> = settings
            .machines
            .iter()
            .filter(|(name, c)| {
                c.chain == chain
                    && c.safe != Address::ZERO
                    && destination.is_none_or(|wanted| name.as_str() == wanted)
            })
            .collect();
        if candidates.len() != 1 {
            return Ok(None);
        }
        let (machine, cfg) = candidates[0];
        if cfg.module == Address::ZERO {
            return Ok(None);
        }
        let path = binding_path(&settings.state_dir(), machine);
        let bytes = match std::fs::read(&path) {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let providers = self.providers();
                let provider = providers.get(chain).map_err(err)?;
                if provider
                    .get_code_at(cfg.module)
                    .await
                    .map_err(|e| status_read_unknown("the module", e))?
                    .is_empty()
                {
                    return Ok(None);
                }
                let live = crate::instructions::verify::root_at(&provider, cfg.module, None)
                    .await
                    .map_err(|e| status_read_unknown("the module's permissions", e))?;
                // A discarded first setup batch that ran.
                if let Some(done) = self
                    .finish_from_discarded_setup(machine, cfg, Some(live), None)
                    .await?
                {
                    return Ok(Some(done));
                }
                if live != B256::ZERO && cfg.rootfile.is_none() {
                    return Err(err(
                        "this executed setup predates its reviewed batch binding. Automatic rootfile attachment is refused; recover the original reviewed batch and rootfile for explicit verification. No transaction was repeated",
                    ));
                }
                return Ok(None);
            }
            Err(e) => return Err(err(e)),
        };
        let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
        if b.previous.is_some()
            && !replacement_is_active(
                &b,
                cfg.rootfile.as_ref().map(ToString::to_string).as_deref(),
                self.library_map(machine)?.get(machine).map(|l| l.root()),
                self.inner.unrooted.read().unwrap().contains_key(machine),
            )
        {
            return Err(err(
                "a reviewed root update is pending; use finalize_root_update for this machine, not run_quick_setup",
            ));
        }
        // The owners approved the discarded earlier batch.
        if b.previous.is_none()
            && !b.finalized
            && let Some(done) = self
                .finish_from_discarded_setup(machine, cfg, None, Some(b.root))
                .await?
        {
            return Ok(Some(done));
        }
        self.finalize_bound_root(machine, bytes).await
    }

    pub(crate) fn checkout_root_binding(
        &self,
        scope: &crate::owner::checkout_drafts::Scope,
        preimage: &BatchPreimage,
    ) -> Result<serde_json::Value, McpError> {
        let bytes =
            crate::watchdog_config::read(&binding_path(&self.settings().state_dir(), &scope.safe))
                .map_err(err)?;
        let binding: Binding = serde_json::from_slice(&bytes).map_err(err)?;
        if binding.preimage != *preimage
            || binding.module != scope.module
            || binding.previous.is_none()
        {
            return Err(err(
                "Current root binding differs from this immutable checkout",
            ));
        }
        serde_json::to_value(binding).map_err(err)
    }
    /// Is the live root one Orbit prepared?
    ///
    /// "Prepared" means an artifact Orbit composed or had reviewed: the latest composed rootfile,
    /// or the root recorded in a finalization binding. An unrecognised live root stays unknown,
    /// because the difference between "your Orbit is behind" and "we cannot account for this" is
    /// the point of asking.
    pub(crate) async fn live_root_is_reviewed(&self, machine: &str, live: &str) -> bool {
        let Ok(live) = live.parse::<B256>() else {
            return false;
        };
        if live == B256::ZERO {
            return false;
        }
        let state = self.settings().state_dir();
        if crate::onboard::latest_composed_root(&state, machine)
            .await
            .is_some_and(|(_, root)| root == live)
        {
            return true;
        }
        std::fs::read(binding_path(&state, machine))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Binding>(&bytes).ok())
            .is_some_and(|b| b.root == live)
    }

    pub(crate) fn checkout_root_active(
        &self,
        f: &crate::owner::checkout_review::Frozen,
    ) -> Result<bool, McpError> {
        let Some(value) = &f.root_binding else {
            return Ok(false);
        };
        let binding: Binding = serde_json::from_value(value.clone()).map_err(err)?;
        if binding.preimage != f.preimage
            || Some(binding.root) != f.root
            || binding.module != f.scope.module
        {
            return Err(err("Frozen root binding mismatch"));
        }
        let cfg = self.machine_cfg(&f.scope.safe)?;
        Ok(cfg.rootfile.as_ref().map(ToString::to_string)
            == Some(format!("local:{}", binding.rootfile.display()))
            && self
                .libraries()
                .get(&f.scope.safe)
                .is_some_and(|l| l.root() == binding.root)
            && !self
                .inner
                .unrooted
                .read()
                .unwrap()
                .contains_key(&f.scope.safe)
            && keccak256(crate::watchdog_config::read(&binding.rootfile).map_err(err)?)
                == binding.file_hash)
    }
    pub(crate) async fn finalize_checkout_root(
        &self,
        f: &crate::owner::checkout_review::Frozen,
    ) -> Result<CallToolResult, McpError> {
        let mut binding: Binding = serde_json::from_value(
            f.root_binding
                .clone()
                .ok_or_else(|| err("Frozen root binding absent"))?,
        )
        .map_err(err)?;
        if binding.preimage != f.preimage
            || binding.module != f.scope.module
            || Some(binding.root) != f.root
            || binding.previous.is_none()
        {
            return Err(err("Frozen root binding mismatch"));
        }
        let path = self
            .settings()
            .state_dir()
            .join("checkout-activations")
            .join(format!("{:x}.json", f.id));
        let bytes = match crate::watchdog_config::read(&path) {
            Ok(bytes) => {
                let mut old: Binding = serde_json::from_slice(&bytes).map_err(err)?;
                old.finalized = false;
                binding.finalized = false;
                if serde_json::to_value(old).map_err(err)?
                    != serde_json::to_value(&binding).map_err(err)?
                {
                    return Err(err("Checkout activation binding changed"));
                }
                bytes
            }
            Err(_) if !path.exists() => {
                let bytes = serde_json::to_vec(&binding).map_err(err)?;
                crate::watchdog_config::save(&path, &bytes).map_err(err)?;
                bytes
            }
            Err(e) => return Err(err(e)),
        };
        self.finalize_bound_root_at(&f.scope.safe, bytes, path)
            .await?
            .ok_or_else(|| err("Exact checkout execution is still pending"))
    }

    pub(crate) async fn finalize_reviewed_root_update(
        &self,
        machine: &str,
    ) -> Result<CallToolResult, McpError> {
        let bytes = match std::fs::read(binding_path(&self.settings().state_dir(), machine)) {
            Ok(bytes) => bytes,
            // No binding at all means the review was completed elsewhere. The rootfile Orbit already
            // wrote is still on disk; adopting it is the repair, and it proves itself by recomposing to
            // the live root.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return self.adopt_live_root(machine).await;
            }
            Err(e) => return Err(err(e)),
        };
        let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
        if b.previous.is_none() {
            return Err(err("no reviewed root update exists for this machine"));
        }
        let answer = self
            .finalize_bound_root(machine, bytes)
            .await?
            .ok_or_else(|| err("owner execution is still pending; no transaction was sent"))?;
        // Package steps run off this path.
        self.spawn_activation(machine, &answer);
        Ok(answer)
    }

    /// Point Orbit at the instructions its Safe is already running.
    ///
    /// Signs nothing, sends nothing, and changes nothing on chain: it rewrites Orbit's own
    /// configuration to the rootfile it had written, once that file proves itself. The rootfile is
    /// loaded and its root recomputed from its own bytes, and adoption happens only if that
    /// equals the live root; a live root Orbit cannot rebuild is refused with the value shown. The
    /// module and operator checks are kept because, with the delivering transaction unknown, they
    /// are the only evidence that the reviewed configuration, and not merely the reviewed value,
    /// is what is live.
    pub(crate) async fn adopt_live_root(&self, machine: &str) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let cfg = self.machine_cfg(machine)?;
        let providers = self.providers();
        let provider = providers.get(cfg.chain.as_str()).map_err(err)?;
        use crate::chain::module::{IMakinaXModule, ISafe};
        let module = IMakinaXModule::new(cfg.module, &provider);
        // Every fact this repair writes comes from one named block. Unpinned, the hedged transport
        // can answer the root from a lagging endpoint while the module and operator checks come from
        // a current one: a stale live root that a rootfile still recomposes to would be adopted,
        // pinning Orbit to instructions the Safe no longer runs.
        let head = alloy::providers::Provider::get_block_by_number(
            &provider,
            alloy::eips::BlockNumberOrTag::Latest,
        )
        .await
        .map_err(err)?
        .ok_or_else(|| err("the current block could not be read"))?;
        // The height itself is hedged, so a lagging endpoint can name it and every pinned read then
        // answers faithfully for the past. A stale live root that a rootfile still recomposes to is
        // the value this repair must never adopt.
        if !crate::chain::head_is_recent(head.header.timestamp, crate::chain::clock_now_s()) {
            return Err(err(
                "the endpoint answering for this chain is behind, so the Safe's current instructions cannot be read. Read again, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page",
            ));
        }
        let at = head.header.number;
        let live_root = crate::instructions::verify::root_at(&provider, cfg.module, Some(at))
            .await
            .map_err(err)?;
        if live_root == B256::ZERO {
            return Err(err(
                "this Safe authorizes no instructions yet, so there is nothing for Orbit to adopt; finish setup first",
            ));
        }
        let Some((rootfile, composed)) =
            crate::onboard::latest_composed_root(&settings.state_dir(), machine).await
        else {
            return Err(err(format!(
                "the Safe's instructions ({live_root:?}) don't match anything Orbit prepared, and Orbit has no composed rootfile to adopt. Check your Safe before changing Orbit"
            )));
        };
        if composed != live_root {
            return Err(err(format!(
                "the Safe's instructions ({live_root:?}) don't match anything Orbit prepared (its most recent composition is {composed:?}). Check your Safe before changing Orbit"
            )));
        }
        let actual_path = rootfile.canonicalize().map_err(err)?;
        if !actual_path.starts_with(
            settings
                .state_dir()
                .join("calibers")
                .canonicalize()
                .map_err(err)?,
        ) {
            return Err(err("the composed rootfile is outside Orbit's own store"));
        }
        // The proof: this file's own bytes must rebuild the live root. Root equality implies the two
        // leaf sets are the same because the tree is second-preimage resistant: producing a
        // different leaf set with this root is as hard as breaking the hash. It is not a licence to
        // adopt anything that composes to the live value: the file above is Orbit's own most recent
        // composition, from its own store, and nothing else is eligible.
        let lib = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(actual_path.clone()),
        )
        .await
        .map_err(err)?;
        if lib.root() != live_root {
            return Err(err(
                "Orbit's rootfile does not recompose to the Safe's instructions, so it cannot be adopted. Check your Safe before changing Orbit",
            ));
        }
        let operator = cfg
            .read_operator(self.signer_operator())
            .ok_or_else(|| err("operator is absent"))?;
        if !ISafe::new(cfg.safe, &provider)
            .isModuleEnabled(cfg.module)
            .block(at.into())
            .call()
            .await
            .map_err(err)?
            || !module
                .isOperator(operator)
                .block(at.into())
                .call()
                .await
                .map_err(err)?
        {
            return Err(err(
                "this Safe's module or operator is not active, so its instructions are not in force; check the Safe before updating Orbit",
            ));
        }
        let source = format!("local:{}", actual_path.display());
        let raw = std::fs::read_to_string(settings.config_path()).map_err(err)?;
        let updated = link_config_expected(
            &raw,
            machine,
            cfg.safe,
            cfg.module,
            cfg.chain.as_str(),
            &source,
            cfg.rootfile.as_ref().map(ToString::to_string).as_deref(),
        )
        .map_err(err)?;
        // Re-read after the awaited chain and library work: the file Orbit
        // is about to rewrite must be the one it read, and the Safe must still
        // be where it was. Pinned as well, at a block at or after the one every
        // decision above was taken at, so "unchanged" is a claim about a later
        // height rather than about whichever endpoint happened to answer.
        let now = alloy::providers::Provider::get_block_number(&provider)
            .await
            .map_err(err)?;
        if now < at {
            return Err(err(
                "the network moved backwards while this was read. Read it again, then update",
            ));
        }
        if std::fs::read_to_string(settings.config_path()).map_err(err)? != raw
            || crate::instructions::verify::root_at(&provider, cfg.module, Some(now))
                .await
                .map_err(err)?
                != live_root
        {
            return Err(err(
                "the Safe changed while updating. Read it again, then update",
            ));
        }
        // No watcher reload between this write and its own refresh.
        let config_write = self.config_write_guard().await;
        if updated != raw {
            let backup = settings.config_path().with_extension(format!(
                "toml.before-adoption-{}",
                chrono::Utc::now().timestamp_millis()
            ));
            crate::perms::write_private(&backup, raw.as_bytes()).map_err(err)?;
            crate::perms::write_private(&settings.config_path(), updated.as_bytes())
                .map_err(err)?;
        }
        let refresh = self.apply_refresh().await;
        drop(config_write);
        let adopted = self
            .library_map(machine)
            .ok()
            .and_then(|m| m.get(machine).map(|l| l.root()))
            == Some(live_root)
            && !self.inner.unrooted.read().unwrap().contains_key(machine);
        // As at finalization: the Safe's first reading, started and not awaited.
        if adopted {
            crate::owner::first_reading::after_activation(&self.pipeline(), machine);
        }
        Ok(CallToolResult::success(vec![Content::text(
            super::json_pretty(&serde_json::json!({
                "chain": cfg.chain, "machine": machine, "safe": cfg.safe,
                "adoption": {"adopted": adopted, "config_changed": updated != raw, "root": live_root, "rootfile": source, "observed_at_block": at, "refresh": refresh},
                "signed": false, "sent": false,
                "summary": if adopted {"Orbit is up to date. Your permissions read from the Safe again."} else {"Orbit's configuration was saved, but its instructions have not loaded yet."},
                "next": if adopted {"Read verify_setup for this Safe. Nothing was signed and nothing was sent."} else {"Restart Orbit to finish loading the new instructions, then read verify_setup. Nothing was signed and nothing was sent."}
            })),
        )]))
    }

    async fn finalize_bound_root(
        &self,
        machine: &str,
        bytes: Vec<u8>,
    ) -> Result<Option<CallToolResult>, McpError> {
        self.finalize_bound_root_at(
            machine,
            bytes,
            binding_path(&self.settings().state_dir(), machine),
        )
        .await
    }
    async fn finalize_bound_root_at(
        &self,
        machine: &str,
        bytes: Vec<u8>,
        path: PathBuf,
    ) -> Result<Option<CallToolResult>, McpError> {
        let settings = self.settings();
        let cfg = self.machine_cfg(machine)?;
        let chain = cfg.chain.as_str();
        let b: Binding = serde_json::from_slice(&bytes).map_err(err)?;
        let providers = self.providers();
        let provider = providers.get(chain).map_err(err)?;
        let chain_id = provider
            .get_chain_id()
            .await
            .map_err(|e| status_read_unknown("the network's chain id", e))?;
        validate_identity(&b, machine, chain, chain_id, cfg.safe, cfg.module).map_err(err)?;
        use crate::chain::module::{IMakinaXModule, ISafe};
        let module = IMakinaXModule::new(cfg.module, &provider);
        let mut live_root = crate::instructions::verify::root_at(&provider, cfg.module, None)
            .await
            .map_err(|e| status_read_unknown("the module's permissions", e))?;
        // Whether an execution of the reviewed update was observed.
        let mut executed_seen = false;
        if let Some(previous) = &b.previous {
            if !previous.well_formed() || previous.root == b.root {
                return Err(err("invalid previous root binding"));
            }
            if live_root == previous.root {
                // The old root still being live is not proof the update is still to come. If the
                // reviewed nonce was taken by another transaction (the owners rejected it), it can never
                // run, and saying "pending" keeps an agent waiting forever.
                let observed = observe_owner_outcome_kept(
                    Some(&settings.state_dir()),
                    provider,
                    providers.endpoints(chain).unwrap_or_default(),
                    &b.preimage,
                    b.from_block,
                )
                .await?;
                // An execution that landed after the root read (or a root read answered by a lagging
                // endpoint) is judged on the root AT the execution's own block, never on the earlier
                // read.
                let roots = match observed.execution() {
                    Some(batch) if observed.confirmed() => {
                        let at_execution = crate::instructions::verify::root_at(
                            &provider,
                            cfg.module,
                            Some(batch.block_number),
                        )
                        .await
                        .map_err(|e| status_read_unknown("the module's permissions", e))?;
                        // And at the current head (never before the execution), so a root set back
                        // after the execution is caught by the check below.
                        let head = provider
                            .get_block_number()
                            .await
                            .map_err(|e| status_read_unknown("the newest block", e))?;
                        let now = crate::instructions::verify::root_at(
                            &provider,
                            cfg.module,
                            Some(head.max(batch.block_number)),
                        )
                        .await
                        .map_err(|e| status_read_unknown("the module's permissions", e))?;
                        Some((at_execution, now))
                    }
                    _ => None,
                };
                live_root = root_after_outcome(&observed, roots, previous.root)?;
                executed_seen = true;
            }
        } else if live_root == B256::ZERO {
            return Ok(None);
        } // still awaiting owner execution
        if live_root != b.root {
            // A root update whose root has moved on (set back or replaced after the execution) gets
            // its own typed answer.
            if b.previous.is_none() {
                return Err(err("live root differs from the reviewed initial batch"));
            }
            // "Moved on" only when an execution of the reviewed update was observed. The first read
            // showed neither the previous root nor the reviewed one: ask the chain what happened to it.
            if executed_seen {
                return Err(root_update_differs(true));
            }
            let observed = observe_owner_outcome_kept(
                Some(&settings.state_dir()),
                provider,
                providers.endpoints(chain).unwrap_or_default(),
                &b.preimage,
                b.from_block,
            )
            .await?;
            return Err(root_update_differs_after(&observed));
        }
        // An earlier setup with these same permissions may be the one that ran.
        if b.is_first_setup()
            && !b.finalized
            && cfg.rootfile.is_none()
            && self
                .earlier_setup_that_ran(machine, &cfg, live_root, Some(&b))
                .await?
                .is_some()
        {
            return Err(discard::another_setup_ran());
        }
        // Finalization identifies an outcome, not the transaction that delivered it: an owner who
        // executes the reviewed calldata from their own wallet produces the reviewed state at a nonce
        // Orbit never saw. So the equality carrying the proof is checked three ways: the root
        // recomputed from the rootfile's own bytes, the root recorded in the binding, and the root
        // the module reports. A 32-byte match is only meaningful over a tree Orbit can rebuild; a
        // rootfile that is missing, altered, or no longer recomposes refuses here rather than falling
        // back to the recorded field.
        // Zero is not a root: with a previous binding present, a cleared module root and a cleared
        // recorded root would otherwise satisfy every equality below, and a rootfile that recomposes
        // to zero would "prove" it. Refused explicitly because this is the comparison that grants
        // adoption.
        if b.root == B256::ZERO || live_root == B256::ZERO {
            return Err(err(
                "a cleared instruction root cannot be finalized: this Safe would authorize no instructions",
            ));
        }
        if keccak256(std::fs::read(&b.rootfile).map_err(err)?) != b.file_hash {
            return Err(err(
                "the reviewed rootfile changed on disk; its root cannot be recomputed, so finalization is refused",
            ));
        }
        let recomposed = crate::instructions::library::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(b.rootfile.clone()),
        )
        .await
        .map_err(err)?;
        if recomposed.root() != b.root || recomposed.root() != live_root {
            return Err(err(
                "the reviewed rootfile does not recompose to the live root; finalization is refused",
            ));
        }
        let operator = cfg
            .read_operator(self.signer_operator())
            .ok_or_else(|| err("operator is absent"))?;
        // One pinned, bounded moment for both, as above.
        let local_chain = self
            .providers()
            .url_for_mode(&cfg.chain, crate::chain::ProviderMode::Mainnet)
            .map(crate::chain::endpoint_is_local)
            .unwrap_or(false);
        let at = crate::chain::recent_head(provider, local_chain)
            .await
            .map_err(|e| match e {
                makinax::ext::chain::RecentHeadError::Behind { .. } => recent_head_err(e),
                e => status_read_unknown("the newest block", e),
            })?;
        if !ISafe::new(cfg.safe, &provider)
            .isModuleEnabled(cfg.module)
            .block(at.into())
            .call()
            .await
            .map_err(|e| status_read_unknown("whether the module is enabled", e))?
            || !module
                .isOperator(operator)
                .block(at.into())
                .call()
                .await
                .map_err(|e| status_read_unknown("the operator's role", e))?
        {
            return Err(err("reviewed module/operator configuration is not active"));
        }
        let source = format!("local:{}", b.rootfile.display());
        let raw = std::fs::read_to_string(settings.config_path()).map_err(err)?;
        let updated = link_config_expected(
            &raw,
            machine,
            cfg.safe,
            cfg.module,
            chain,
            &source,
            b.previous
                .as_ref()
                .and_then(PreviousRoot::configured_source),
        )
        .map_err(err)?;
        if let Some(previous) = b.previous.as_ref().filter(|p| !p.is_zero())
            && cfg.rootfile.as_ref().map(ToString::to_string).as_deref() != Some(source.as_str())
        {
            let src = cfg
                .rootfile
                .as_ref()
                .ok_or_else(|| err("previous rootfile is no longer configured"))?;
            let old_path = match src {
                crate::settings::RootfileSource::Local(p) => p,
                _ => return Err(err("previous rootfile source is no longer local")),
            };
            validate_previous(
                previous,
                &src.to_string(),
                &std::fs::read(old_path).map_err(err)?,
                self.library_map(machine)?.get(machine).map(|l| l.root()),
            )
            .map_err(err)?;
        }
        // The outcome is proven by the checks above: the live root equals the recorded root, the
        // rootfile recomposes to both, the module is enabled and the operator is active. An
        // `ExecutionSuccess` for Orbit's own Safe transaction is not required, since an owner may
        // execute the reviewed calldata from their own wallet at a nonce Orbit never saw.
        let actual_path = b.rootfile.canonicalize().map_err(err)?;
        if actual_path != b.rootfile
            || !actual_path.starts_with(
                settings
                    .state_dir()
                    .join("calibers")
                    .canonicalize()
                    .map_err(err)?,
            )
            || keccak256(std::fs::read(&actual_path).map_err(err)?) != b.file_hash
        {
            return Err(err("reviewed rootfile bytes or location changed"));
        }
        let lib = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(actual_path),
        )
        .await
        .map_err(err)?;
        if lib.root() != live_root {
            return Err(err("recomputed rootfile does not match the executed root"));
        }
        // Recheck both local inputs after awaited chain/library reads.
        if std::fs::read(&path).map_err(err)? != bytes
            || std::fs::read_to_string(settings.config_path()).map_err(err)? != raw
        {
            return Err(err("local setup state changed during verification; retry"));
        }
        // No watcher reload between this write and its own refresh.
        let config_write = self.config_write_guard().await;
        let changed = updated != raw;
        if changed {
            let backup = settings.config_path().with_extension(format!(
                "toml.before-finalization-{}",
                chrono::Utc::now().timestamp_millis()
            ));
            crate::perms::write_private(&backup, raw.as_bytes()).map_err(err)?;
            crate::perms::write_private(&settings.config_path(), updated.as_bytes())
                .map_err(err)?;
        }
        let refresh = self.apply_refresh().await;
        drop(config_write);
        let finalized = self
            .library_map(machine)
            .ok()
            .and_then(|m| m.get(machine).map(|l| l.root()))
            == Some(live_root)
            && !self.inner.unrooted.read().unwrap().contains_key(machine);
        // Settings the owner signed with this live root: adopt only after the same "binding changed"
        // re-check the completion write below makes, so a retry never follows adoption.
        if finalized && !b.finalized && std::fs::read(&path).map_err(err)? != bytes {
            return Err(err("reviewed binding changed during refresh; retry"));
        }
        let settings_adoption = if finalized {
            self.adopt_bound_settings(machine, &b, &lib)
        } else {
            Vec::new()
        };
        if finalized && !b.finalized {
            if std::fs::read(&path).map_err(err)? != bytes {
                return Err(err("reviewed binding changed during refresh; retry"));
            }
            let initial = b.previous.is_none();
            let mut completed = b;
            completed.finalized = true;
            crate::perms::write_private(&path, &serde_json::to_vec(&completed).map_err(err)?)
                .map_err(err)?;
            // The first root is live, so the initial selection is spent.
            if initial
                && crate::onboard::setup_plan::retire_pending_marker(&settings.state_dir(), machine)
                    .map_err(err)?
            {
                self.pipeline().audit.record(
                    "finalize_initial_setup",
                    machine,
                    "local",
                    crate::safety::audit_log::AuditOutcome::SelectionMarkerRetired,
                    &serde_json::json!({"reason": crate::onboard::setup_plan::MarkerRetirement::InitialRootActivated.as_str()})
                        .to_string(),
                    None,
                    None,
                    None,
                    None,
                );
            }
        }
        // The Safe's first reading, so the fleet's total is known before the owner's first increase.
        // Started, never awaited: the send lock may be held, and a failed reading is the self-heal's.
        if finalized {
            crate::owner::first_reading::after_activation(&self.pipeline(), machine);
        }
        let mut answer = serde_json::json!({
            "chain":chain,"finalization":{"finalized":finalized,"config_changed":changed,"root":live_root,"safe":cfg.safe,"refresh":refresh},
            "next":if finalized {crate::onboard::root_update::FINALIZED} else {"Rootfile configuration was saved but refresh did not activate it. Resolve the refresh result and resume; no transaction is repeated."}
        });
        super::settings_review::with_adoption(&mut answer, &settings_adoption);
        Ok(Some(CallToolResult::success(vec![Content::text(
            super::json_pretty(&answer),
        )])))
    }
}

/// The saved review at `args`' digest: a regular file (never a symlink),
/// whose identity and export bytes pass `validate_saved_artifact`.
fn read_saved_artifact(
    state: &Path,
    args: &ReviewedBatchStatusArgs,
) -> Result<SavedArtifact, McpError> {
    let path = artifact_path(state, &args.safe, args.safe_tx_hash);
    match std::fs::symlink_metadata(&path) {
        Ok(md) if md.is_file() && !md.file_type().is_symlink() => {}
        _ => {
            return Err(err(
                "The saved review for this change is unavailable; nothing was sent.",
            ));
        }
    }
    let raw = crate::watchdog_config::read(&path)
        .map_err(|_| err("The saved review for this change is unreadable; nothing was sent."))?;
    let saved: SavedArtifact = serde_json::from_slice(&raw)
        .map_err(|_| err("The saved review for this change is invalid; nothing was sent."))?;
    validate_saved_artifact(&saved, args).map_err(err)?;
    Ok(saved)
}

fn validate_saved_artifact(
    saved: &SavedArtifact,
    id: &ReviewedBatchStatusArgs,
) -> Result<(), String> {
    validate_status_identity(&saved.binding, id)?;
    let fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str(&saved.body).map_err(|e| e.to_string())?;
    if fields.get("tx_builder_json").map(|v| v.get()) != Some(saved.tx_builder_json.as_str()) {
        return Err("Original export bytes changed".into());
    }
    let returned: ReviewedBatchStatusArgs = serde_json::from_str(
        fields
            .get("reviewed_batch")
            .ok_or("Reviewed identity missing")?
            .get(),
    )
    .map_err(|e| e.to_string())?;
    validate_status_identity(&saved.binding, &returned)?;
    settings_adoption::validate_review(
        fields.get("settings_review").map(|v| v.get()),
        saved.binding.settings.as_ref(),
    )?;
    let batch: serde_json::Value =
        serde_json::from_str(&saved.tx_builder_json).map_err(|e| e.to_string())?;
    if batch["chainId"].as_str() != Some(&id.expected_chain_id.to_string()) {
        return Err("Export chain changed".into());
    }
    let calls = batch["transactions"]
        .as_array()
        .ok_or("Export calls missing")?;
    if calls.len() != saved.binding.preimage.calls.len()
        || calls
            .iter()
            .zip(&saved.binding.preimage.calls)
            .any(|(v, c)| {
                v["to"].as_str().and_then(|s| s.parse::<Address>().ok()) != Some(c.to)
                    || v["data"].as_str() != Some(c.data.as_str())
                    || v["value"].as_str() != Some("0")
            })
    {
        return Err("Export calls differ from reviewed transaction".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// The status of a reviewed batch names the step that works for that batch: a first setup is
    /// finished by the setup run, an update by its own finalize, and a failed first setup is set
    /// aside rather than "do not submit another".
    #[test]
    fn a_reviewed_batch_names_the_step_that_works_for_it() {
        let ran = |first_setup| BatchOutcome {
            confirmed: true,
            postconditions_met: true,
            local_active: false,
            reverted: false,
            prepare_again: false,
            nonce_advanced: true,
            first_setup,
        };
        assert!(
            reviewed_batch_next(&ran(true))
                .starts_with("The owner's setup ran. Call run_quick_setup for this chain")
        );
        assert!(reviewed_batch_next(&ran(false)).starts_with("Finalize this exact reviewed batch"));
        let failed = |prepare_again| BatchOutcome {
            confirmed: false,
            postconditions_met: false,
            reverted: true,
            prepare_again,
            ..ran(true)
        };
        assert!(reviewed_batch_next(&failed(true)).contains("discard_setup_batch"));
        assert!(reviewed_batch_next(&failed(false)).contains("do not submit another"));
        // Ran, but the Safe isn't in the state it was to leave: nothing is finished.
        let changed = BatchOutcome {
            postconditions_met: false,
            ..ran(true)
        };
        assert!(reviewed_batch_next(&changed).contains("Review the changed state"));
    }

    /// Right after a rejection in the Safe app the outcome is unknown until the block is settled.
    /// That read is "not yet", typed so the page waits quietly instead of saying a step failed.
    #[test]
    fn an_unknown_review_outcome_is_typed_and_retryable() {
        let e = review_outcome_unknown("Read this review again in a moment.");
        assert_eq!(
            e.message,
            "Setup finalization: Read this review again in a moment."
        );
        let data = e.data.expect("typed");
        assert_eq!(data["code"], "review_outcome_unknown");
        assert_eq!(data["retry"], true);
    }

    /// One word per stage, so an executed batch reads as an executed batch and not a
    /// nonce failure; the old field is kept and agrees before execution.
    #[test]
    fn nonce_state_names_every_stage_and_the_alias_agrees() {
        let ran = ExecutedBatch {
            transaction_hash: B256::repeat_byte(1),
            block_number: 1,
            block_hash: B256::repeat_byte(2),
            settled: false,
        };
        let at = |o: &Observed, current: u64| nonce_state(o, U256::from(current), 3);
        assert_eq!(at(&Observed::Pending, 3), "pending");
        assert_eq!(at(&Observed::Pending, 1), "ahead");
        assert_eq!(
            at(&Observed::Executed(ran.clone()), 4),
            "consumed_by_this_batch"
        );
        assert_eq!(at(&Observed::Reverted(ran), 4), "consumed_by_this_batch");
        assert_eq!(
            at(&Observed::NeverRan, 4),
            "consumed_by_another_transaction"
        );
        assert_eq!(at(&Observed::Pending, 5), "unknown");
        let unknown = Observed::Unknown {
            why: "x".into(),
            detail: None,
        };
        assert_eq!(at(&unknown, 3), "unknown");
        for (state, alias) in [
            ("pending", true),
            ("consumed_by_this_batch", true),
            ("ahead", false),
            ("consumed_by_another_transaction", false),
            ("unknown", false),
        ] {
            assert_eq!(nonce_matches_alias(state), alias, "{state}");
        }
    }

    use super::*;

    /// The "finish setup" step names this Safe, so run_quick_setup is
    /// scoped (an unscoped call refuses once a Safe exists).
    #[test]
    fn no_active_root_next_names_the_safe() {
        let safe = alloy::primitives::Address::repeat_byte(4);
        let next = no_active_root_next_action_for("base", "base-safe", safe);
        assert_eq!(next["tool"], "run_quick_setup");
        let scope: crate::onboard::setup_scope::Scope =
            serde_json::from_value(next["args"]["setup_scope"].clone()).unwrap();
        assert_eq!(scope.destination_safe.as_deref(), Some("base-safe"));
        assert_eq!(scope.expected_destination_safe, Some(safe));
        assert_eq!(scope.expected_destination_chain_id, 8453);
    }
    mod queue_route_fallback {
        include!("queue_route_fallback_tests.rs");
    }

    /// makinax's `RecentHeadError::Behind` is a neutral structured error (naming no owner-page
    /// surface); this product's remedy text is restored, verbatim, by `recent_head_err`.
    #[test]
    fn recent_head_err_restores_the_exact_owner_page_remedy() {
        let mcp_err =
            recent_head_err(makinax::ext::chain::RecentHeadError::Behind { head_block: 12345 });
        let message = mcp_err.message.to_string();
        assert_eq!(
            message,
            "Setup finalization: the endpoint answering for this chain is behind: its latest block (12345) is too old to judge this Safe's current state. Read again, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page"
        );
    }

    /// The owner page's wizard reads a recovered setup review and opens its stored link first. A
    /// HyperEVM review saved with the old `hyper:` prefix is recovered with `hyper-evm:`; the saved
    /// file and the reviewed `json` are unchanged.
    #[tokio::test]
    async fn a_recovered_hyperevm_review_links_with_hyper_evm() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let endpoints = s.rpc_urls["mainnet"].clone();
            s.rpc_urls.insert("hyperevm".into(), endpoints);
            s.machines.get_mut("demo").unwrap().chain = "hyperevm".into();
        })
        .await;
        let settings = svc.settings();
        let cfg = &settings.machines["demo"];
        let mut b = binding();
        b.machine = "demo".into();
        b.chain = "hyperevm".into();
        b.chain_id = 999;
        b.safe = cfg.safe;
        b.module = cfg.module;
        b.preimage.safe = cfg.safe;
        b.preimage.chain_id = 999;
        b.preimage.calls[0].to = cfg.module;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        crate::perms::write_private(
            &binding_path(&settings.state_dir(), "demo"),
            &serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        let id = serde_json::json!({"safe":"demo","expected_safe":cfg.safe,"expected_chain_id":999,"safe_tx_hash":digest});
        let tx = serde_json::json!({"chainId":"999","transactions":[{"to":cfg.module,"value":"0","data":"0x12345678"}],"meta":{"name":"Saved review"}});
        let old = format!(
            "https://app.safe.global/apps/open?safe=hyper:{}&appUrl=https%3A%2F%2Fapps-portal.safe.global%2Ftx-builder",
            cfg.safe.to_checksum(None)
        );
        let action = serde_json::json!({"label":"Review and execute setup","url":old,"owner_export_url":old});
        let body = serde_json::to_string_pretty(&serde_json::json!({"reviewed_batch":id,"tx_builder_json":tx,"primary_action":action,"installs_root":true,"review":["Saved effects"]})).unwrap();
        svc.save_reviewed_setup_artifact("demo", &body).unwrap();
        let path = artifact_path(&settings.state_dir(), "demo", digest);
        let original = std::fs::read(&path).unwrap();
        let args = SetupArtifactArgs {
            chain: "hyperevm".into(),
            setup_scope: Some(
                crate::onboard::setup_scope::for_configured(&settings, "hyperevm", "demo").unwrap(),
            ),
            reviewed_batch: Some(serde_json::from_value(id.clone()).unwrap()),
        };
        let response = svc.recover_setup_artifact(&args).unwrap();
        for key in ["url", "owner_export_url"] {
            let url = response["artifact"]["body"]["primary_action"][key]
                .as_str()
                .unwrap();
            assert!(
                url.starts_with("https://app.safe.global/apps/open?safe=hyper-evm:"),
                "{key}: {url}"
            );
        }
        let fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(&body).unwrap();
        assert_eq!(
            response["artifact"]["json"],
            fields["tx_builder_json"].get()
        );
        assert_eq!(response["artifact"]["identity"], id);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original,
            "the saved file is untouched"
        );
    }

    #[tokio::test]
    async fn setup_artifact_roundtrip_preserves_original_bytes_and_refuses_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.settings();
        let cfg = &settings.machines["demo"];
        // Imported/previously managed Safes recover their own named artifact
        // without claiming any chain-keyed deployment receipt.
        let mut b = binding();
        b.machine = "demo".into();
        b.chain = cfg.chain.clone();
        b.chain_id = 1;
        b.safe = cfg.safe;
        b.module = cfg.module;
        b.preimage.safe = cfg.safe;
        b.preimage.chain_id = 1;
        b.preimage.calls[0].to = cfg.module;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        crate::perms::write_private(
            &binding_path(&settings.state_dir(), "demo"),
            &serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        let id = serde_json::json!({"safe":"demo","expected_safe":cfg.safe,"expected_chain_id":1,"safe_tx_hash":digest});
        let tx = serde_json::json!({"chainId":"1","transactions":[{"to":cfg.module,"value":"0","data":"0x12345678"}],"meta":{"name":"Original review"}});
        let action = serde_json::json!({"label":"Review and execute setup","url":"https://app.safe.global/apps/open?safe=eth:0x01"});
        let body=serde_json::to_string_pretty(&serde_json::json!({"reviewed_batch":id,"tx_builder_json":tx,"primary_action":action,"installs_root":true,"review":["Original effects"]})).unwrap();
        svc.save_reviewed_setup_artifact("demo", &body).unwrap();
        svc.save_reviewed_setup_artifact("demo", &body).unwrap();
        let path = artifact_path(&settings.state_dir(), "demo", digest);
        let original = std::fs::read(&path).unwrap();
        let args = SetupArtifactArgs {
            chain: "mainnet".into(),
            setup_scope: Some(
                crate::onboard::setup_scope::for_configured(&settings, "mainnet", "demo").unwrap(),
            ),
            reviewed_batch: Some(serde_json::from_value(id.clone()).unwrap()),
        };
        let response = svc.recover_setup_artifact(&args).unwrap();
        let fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(&body).unwrap();
        assert_eq!(
            response["artifact"]["json"],
            fields["tx_builder_json"].get()
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original,
            "read cannot rewrite artifact"
        );
        let refusal = svc
            .save_reviewed_setup_artifact(
                "demo",
                &body.replace("Original effects", "Changed effects"),
            )
            .unwrap_err();
        // The refusal hands back the ORIGINAL link and file, not the
        // regenerated ones, so nobody reads state files by hand.
        let data = refusal.data.expect("typed refusal");
        assert_eq!(data["code"], "review_exists");
        // The Safe app link is rebuilt from today's chain profile; the
        // rest of the saved action is handed back as saved.
        let mut expected = action.clone();
        expected["url"] = crate::kit_chain::safe_builder_url(&cfg.chain, cfg.safe)
            .unwrap()
            .into();
        assert_eq!(data["primary_action"], expected);
        assert_eq!(data["tx_builder_json"], tx);
        assert_eq!(data["reviewed_batch"], id);
        assert_eq!(data["next_action"]["tool"], "get_reviewed_batch_status");
        assert!(
            refusal.message.contains("Nothing new was made"),
            "{}",
            refusal.message
        );
        // A saved artifact edited after it was saved is validated
        // again on read; it gets the plain refusal and hands nothing back.
        let mut edited: serde_json::Value = serde_json::from_slice(&original).unwrap();
        edited["tx_builder_json"] = serde_json::json!(
            serde_json::to_string(&serde_json::json!({"chainId":"1","transactions":[]})).unwrap()
        );
        std::fs::write(&path, serde_json::to_vec(&edited).unwrap()).unwrap();
        let refusal = svc
            .save_reviewed_setup_artifact(
                "demo",
                &body.replace("Original effects", "Changed effects"),
            )
            .unwrap_err();
        let data = refusal.data.expect("typed refusal");
        assert_eq!(data["code"], "review_exists");
        assert!(data["primary_action"].is_null(), "{data}");
        assert!(data["tx_builder_json"].is_null(), "{data}");
        std::fs::write(&path, &original).unwrap();
        // A later checkout takes the mutable pointer, whether only prepared
        // or subsequently finalized. Neither changes the initial artifact kind.
        let mut later = b.clone();
        later.preimage.nonce += 1;
        later.root = B256::repeat_byte(9);
        later.previous = Some(PreviousRoot {
            source: "previous".into(),
            root: b.root,
            file_hash: b.file_hash,
        });
        let later_digest = crate::onboard::batch_show::digest(&later.preimage).unwrap();
        let later_id = serde_json::json!({"safe":"demo","expected_safe":cfg.safe,"expected_chain_id":1,"safe_tx_hash":later_digest});
        let later_body = serde_json::to_string(&serde_json::json!({"reviewed_batch":later_id,"tx_builder_json":tx,"checkout_review":{"id":"later"},"installation":{"root":later.root}})).unwrap();
        crate::perms::write_private(
            &binding_path(&settings.state_dir(), "demo"),
            &serde_json::to_vec(&later).unwrap(),
        )
        .unwrap();
        svc.save_reviewed_setup_artifact("demo", &later_body)
            .unwrap();
        for finalized in [false, true] {
            later.finalized = finalized;
            let pointer = serde_json::to_vec(&later).unwrap();
            crate::perms::write_private(&binding_path(&settings.state_dir(), "demo"), &pointer)
                .unwrap();
            let default_args = SetupArtifactArgs {
                chain: args.chain.clone(),
                setup_scope: args.setup_scope.clone(),
                reviewed_batch: None,
            };
            let recovered = svc.recover_setup_artifact(&default_args).unwrap();
            assert_eq!(
                recovered["artifact"]["identity"]["safe_tx_hash"],
                serde_json::json!(digest)
            );
            assert_eq!(recovered["artifact"]["json"], response["artifact"]["json"]);
            let exact: ReviewedBatchStatusArgs = serde_json::from_value(id.clone()).unwrap();
            let (historic, selected_path, _) =
                read_status_binding(&settings.state_dir(), cfg, &exact).unwrap();
            assert_eq!(
                historic.root, b.root,
                "historical status must not borrow the later root"
            );
            assert_eq!(historic.preimage.nonce, b.preimage.nonce);
            assert_eq!(selected_path, path);
            assert!(
                !historic.finalized,
                "saved pre-execution binding is not an execution receipt"
            );
            assert_eq!(
                std::fs::read(binding_path(&settings.state_dir(), "demo")).unwrap(),
                pointer
            );
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        let explicit_later = SetupArtifactArgs {
            chain: args.chain.clone(),
            setup_scope: args.setup_scope.clone(),
            reviewed_batch: Some(serde_json::from_value(later_id).unwrap()),
        };
        assert!(
            svc.recover_setup_artifact(&explicit_later).is_err(),
            "initial resume must not relabel a specifically requested checkout"
        );
        let mut wrong = args;
        wrong.reviewed_batch.as_mut().unwrap().safe_tx_hash = B256::repeat_byte(7);
        assert!(svc.recover_setup_artifact(&wrong).is_err());
        assert_eq!(std::fs::read(path).unwrap(), original);
        let mut corrupted: SavedArtifact = serde_json::from_slice(&original).unwrap();
        corrupted.tx_builder_json.push(' ');
        assert!(
            validate_saved_artifact(
                &corrupted,
                &serde_json::from_value(response["artifact"]["identity"].clone()).unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn reviewed_status_requires_the_exact_requested_scope_and_digest() {
        let b = binding();
        let make = || ReviewedBatchStatusArgs {
            safe: b.machine.clone(),
            expected_safe: b.safe,
            expected_chain_id: b.chain_id,
            safe_tx_hash: crate::onboard::batch_show::digest(&b.preimage).unwrap(),
        };
        assert!(validate_status_identity(&b, &make()).is_ok());
        for field in 0..4 {
            let mut request = make();
            match field {
                0 => request.safe = "another-safe".into(),
                1 => request.expected_safe = Address::repeat_byte(9),
                2 => request.expected_chain_id += 1,
                _ => request.safe_tx_hash = B256::ZERO,
            }
            assert!(validate_status_identity(&b, &request).is_err());
        }
    }

    #[tokio::test]
    async fn reviewed_execution_read_requires_nonce_and_exact_receipt_identity() {
        use axum::{Json, Router, routing::post};
        let b = binding();
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let fixture = std::sync::Arc::new(std::sync::Mutex::new((
            b.preimage.nonce,
            serde_json::json!([]),
            false,
        )));
        let shared = fixture.clone();
        let app = Router::new().route("/", post(move |Json(request): Json<serde_json::Value>| {
            let shared = shared.clone();
            async move {
                let fixture = shared.lock().unwrap();
                if fixture.2 { return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":"isolated read failure"}})); }
                let result = match request["method"].as_str().unwrap() {
                    "eth_call" => serde_json::json!(format!("0x{:064x}", fixture.0)),
                    "eth_getLogs" => fixture.1.clone(),
                    "eth_getTransactionReceipt" => serde_json::json!({
                        "type":"0x0", "status":"0x1", "cumulativeGasUsed":"0x5208",
                        "logs":fixture.1, "logsBloom":format!("0x{}", "00".repeat(256)),
                        "transactionHash":B256::repeat_byte(8), "transactionIndex":"0x0",
                        "blockHash":B256::repeat_byte(7), "blockNumber":"0x64",
                        "gasUsed":"0x5208", "effectiveGasPrice":"0x1",
                        "from":Address::repeat_byte(3), "to":Address::repeat_byte(1),
                        "contractAddress":null
                    }),
                    // The observation pages the log span, so it
                    // asks for the head first. The fixture's single block is
                    // 100, which is also where its execution log sits.
                    "eth_blockNumber" => serde_json::json!("0x64"),
                    "eth_getBlockByNumber" => {
                        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                        block.header.inner.number = 100;
                        block.header.hash = B256::repeat_byte(7);
                        serde_json::to_value(block).unwrap()
                    },
                    other => panic!("unexpected RPC method {other}"),
                };
                Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                crate::onboard::rpc_stub_tests_support::answering_batches(app),
            )
            .await
            .unwrap()
        });
        let provider =
            crate::chain::provider_from_endpoints(std::slice::from_ref(&endpoint), "isolated test")
                .unwrap();
        assert!(
            reviewed_nonce_matches(&provider, &b.preimage)
                .await
                .unwrap()
        );
        let pending = observed_execution(&provider, std::slice::from_ref(&endpoint), &b)
            .await
            .unwrap();
        assert!(!pending.0 && pending.1.is_none());
        fixture.lock().unwrap().0 += 1;
        assert!(
            !reviewed_nonce_matches(&provider, &b.preimage)
                .await
                .unwrap()
        );
        let unobserved = observed_execution(&provider, std::slice::from_ref(&endpoint), &b)
            .await
            .unwrap();
        assert!(unobserved.0 && unobserved.1.is_none());
        let tx = B256::repeat_byte(8);
        let log = serde_json::json!({"address":b.safe,"topics":[keccak256("ExecutionSuccess(bytes32,uint256)")],
            "data":format!("{digest:?}{}", "00".repeat(32)),"blockHash":B256::repeat_byte(7),"blockNumber":"0x64",
            "transactionHash":tx,"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        fixture.lock().unwrap().1 = serde_json::json!([log.clone()]);
        let confirmed = observed_execution(&provider, std::slice::from_ref(&endpoint), &b)
            .await
            .unwrap()
            .1
            .unwrap();
        assert_eq!(confirmed.transaction_hash, tx);
        assert_eq!(confirmed.block_number, 100);
        let failure_log = serde_json::json!({"address":b.safe,"topics":[keccak256("ExecutionFailure(bytes32,uint256)")],
            "data":format!("{digest:?}{}", "00".repeat(32)),"blockHash":B256::repeat_byte(7),"blockNumber":"0x64",
            "transactionHash":tx,"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        fixture.lock().unwrap().1 = serde_json::json!([failure_log]);
        let reverted = observe_owner_outcome(&provider, &[], &b.preimage, b.from_block)
            .await
            .unwrap();
        assert_eq!(
            reverted.wire(),
            "reverted",
            "ExecutionFailure is a ran-and-reverted batch, not an unsent one: {reverted:?}"
        );
        assert!(reverted.execution().is_some());
        assert!(!reverted.confirmed());
        for altered in ["removed", "wrong_safe", "wrong_digest", "missing_hash"] {
            let mut changed = log.clone();
            match altered {
                "removed" => changed["removed"] = true.into(),
                "wrong_safe" => changed["address"] = serde_json::json!(Address::repeat_byte(9)),
                "wrong_digest" => changed["data"] = format!("0x{}", "00".repeat(64)).into(),
                _ => changed["transactionHash"] = serde_json::Value::Null,
            }
            fixture.lock().unwrap().1 = serde_json::json!([changed]);
            let result = observed_execution(&provider, std::slice::from_ref(&endpoint), &b).await;
            if altered == "missing_hash" {
                assert!(result.is_err());
            } else {
                assert!(result.unwrap().1.is_none());
            }
        }
        fixture.lock().unwrap().2 = true;
        assert!(
            observed_execution(&provider, std::slice::from_ref(&endpoint), &b)
                .await
                .is_err()
        );
        assert!(
            reviewed_nonce_matches(&provider, &b.preimage)
                .await
                .is_err()
        );
        server.abort();
    }

    /// After the owners rejected a root update by spending its nonce on another transaction,
    /// finalize_root_update answers with that outcome, not "execution is still pending".
    #[test]
    fn an_unfinished_root_update_says_what_happened_to_it() {
        let code = |o: &Observed| unfinished_root_update(o).data.unwrap()["code"].clone();
        assert_eq!(code(&Observed::Pending), "root_update_pending");
        let rejected = unfinished_root_update(&Observed::NeverRan);
        let data = rejected.data.clone().unwrap();
        assert_eq!(data["code"], "root_update_superseded");
        assert_eq!(data["outcome"], "superseded");
        assert!(
            !rejected.message.contains("still pending"),
            "{}",
            rejected.message
        );
        assert!(
            rejected.message.contains("can never run"),
            "{}",
            rejected.message
        );
        assert!(
            data["next"]
                .as_str()
                .unwrap()
                .contains("prepare the change again")
        );
        let unknown = Observed::Unknown {
            why: "Orbit could not reach the network.".into(),
            detail: None,
        };
        assert_eq!(code(&unknown), "root_update_unknown");
        // The finalizer asks the chain before answering "pending".
        let src = include_str!("finalize_setup.rs");
        let at = src.find("if live_root == previous.root {").unwrap();
        let branch = &src[at..at + 2600];
        // Read with the state dir, so its range is kept.
        assert!(branch.contains("observe_owner_outcome_kept("));
        assert!(branch.contains("&b.preimage,\n"));
        // The root AT the execution block (through `root_at`, which
        // reads a module not created yet as root zero).
        assert!(branch.contains("Some(batch.block_number)"));
        assert!(branch.contains("root_after_outcome(&observed, roots, previous.root)"));
    }

    /// A root update set back after its execution is
    /// refused with its own typed code and root-update wording.
    #[test]
    fn a_root_update_that_moved_on_is_typed() {
        let e = root_update_moved();
        assert_eq!(e.data.as_ref().unwrap()["code"], "root_update_moved");
        assert!(!e.message.contains("initial batch"), "{}", e.message);
        assert!(e.message.contains("root update"), "{}", e.message);
        let src = include_str!("finalize_setup.rs");
        assert!(src.contains("return Err(root_update_differs_after(&observed));"));
    }

    /// "Moved on" needs an observed execution; without one the
    /// state is unknown, the copy never says the update ran, and it never
    /// advises preparing the change again.
    #[test]
    fn a_differing_root_without_an_observed_execution_is_unknown() {
        let moved = root_update_differs(true);
        assert_eq!(moved.data.as_ref().unwrap()["code"], "root_update_moved");
        let unknown = root_update_differs(false);
        let data = unknown.data.clone().unwrap();
        assert_eq!(data["code"], "root_update_unknown");
        assert!(!unknown.message.contains("ran,"), "{}", unknown.message);
        assert!(
            unknown.message.contains("has not seen this update run"),
            "{}",
            unknown.message
        );
        let next = data["next"].as_str().unwrap();
        assert!(next.contains("Do not prepare this change again"), "{next}");
    }

    /// The differing-root branch driven by what the chain reports
    /// for the reviewed update. Only an observed execution is "moved"; a
    /// revert or a nonce taken by another transaction is unknown.
    #[test]
    fn a_differing_root_is_judged_by_the_observed_outcome() {
        let batch = ExecutedBatch {
            transaction_hash: B256::repeat_byte(8),
            block_number: 100,
            block_hash: B256::repeat_byte(7),
            settled: false,
        };
        let moved = root_update_differs_after(&Observed::Executed(batch.clone()));
        assert_eq!(moved.data.as_ref().unwrap()["code"], "root_update_moved");
        for observed in [Observed::Reverted(batch), Observed::NeverRan] {
            let e = root_update_differs_after(&observed);
            assert_eq!(e.data.as_ref().unwrap()["code"], "root_update_unknown");
            assert!(
                e.message.contains("has not seen this update run"),
                "{}",
                e.message
            );
        }
    }

    /// An execution that landed after the first root read
    /// is judged on the root at its own block: no transient mismatch.
    #[test]
    fn an_execution_after_the_root_read_is_judged_at_its_own_block() {
        let previous = B256::repeat_byte(1);
        let reviewed = B256::repeat_byte(2);
        let executed = Observed::Executed(ExecutedBatch {
            transaction_hash: B256::repeat_byte(8),
            block_number: 100,
            block_hash: B256::repeat_byte(7),
            settled: false,
        });
        assert_eq!(
            root_after_outcome(&executed, Some((reviewed, reviewed)), previous).unwrap(),
            reviewed
        );
        // Set back after the execution: the CURRENT root is
        // what finalization judges, so the caller refuses it.
        assert_eq!(
            root_after_outcome(&executed, Some((reviewed, previous)), previous).unwrap(),
            previous
        );
        // Still the previous root at the execution's own block: a real mismatch.
        let code = |r: Result<B256, McpError>| r.unwrap_err().data.unwrap()["code"].clone();
        assert_eq!(
            code(root_after_outcome(
                &executed,
                Some((previous, previous)),
                previous
            )),
            "root_update_mismatch"
        );
        assert_eq!(
            code(root_after_outcome(&Observed::NeverRan, None, previous)),
            "root_update_superseded"
        );
        assert_eq!(
            code(root_after_outcome(&Observed::Pending, None, previous)),
            "root_update_pending"
        );
    }

    #[tokio::test]
    async fn reviewed_status_missing_corrupt_and_stale_binding_never_write() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let cfg = service.machine_cfg("demo").unwrap();
        let make = || ReviewedBatchStatusArgs {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            safe_tx_hash: B256::ZERO,
        };
        let path = binding_path(dir.path(), "demo");
        // No saved review for this hash is a plain answer, not an
        // error, and still writes nothing.
        let unsaved = service.reviewed_batch_status(make()).await.unwrap();
        assert_eq!(unsaved["reviewed_by_orbit"], false, "{unsaved}");
        assert!(!path.exists());
        // A binding that can't be read might be this hash's: still refused.
        crate::perms::write_private(&path, b"{").unwrap();
        assert!(service.reviewed_batch_status(make()).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        // A binding for another review: this hash has none, answered plainly.
        let before = serde_json::to_vec(&binding()).unwrap();
        crate::perms::write_private(&path, &before).unwrap();
        let unsaved = service.reviewed_batch_status(make()).await.unwrap();
        assert_eq!(unsaved["reviewed_by_orbit"], false, "{unsaved}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!dir.path().join("watchdog-runtime").exists());
    }

    /// Issue 248 (rc.3 row d): a chain read for a saved review's status that doesn't come back is
    /// "outcome unknown, read again", never a plain error the owner page shows as a failed step.
    #[tokio::test]
    async fn a_status_read_the_network_did_not_answer_is_outcome_unknown() {
        let dir = tempfile::tempdir().unwrap();
        // The fixture's network is a closed port: every chain read fails.
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.settings();
        let cfg = settings.machines["demo"].clone();
        let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap();
        let calibers = settings.state_dir().join("calibers");
        std::fs::create_dir_all(&calibers).unwrap();
        let rootfile = calibers.join("demo-1.rootfile.toml");
        std::fs::write(&rootfile, b"# reviewed").unwrap();
        let mut b = binding();
        b.machine = "demo".into();
        b.chain = cfg.chain.clone();
        b.chain_id = chain_id;
        b.safe = cfg.safe;
        b.module = cfg.module;
        b.rootfile = rootfile.canonicalize().unwrap();
        b.file_hash = keccak256(std::fs::read(&rootfile).unwrap());
        b.preimage.safe = cfg.safe;
        b.preimage.chain_id = chain_id;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        crate::perms::write_private(
            &binding_path(&settings.state_dir(), "demo"),
            &serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        let e = svc
            .reviewed_batch_status(ReviewedBatchStatusArgs {
                safe: "demo".into(),
                expected_safe: cfg.safe,
                expected_chain_id: chain_id,
                safe_tx_hash: digest,
            })
            .await
            .unwrap_err();
        let data = e.data.clone().unwrap_or_default();
        assert_eq!(data["code"], "review_outcome_unknown", "{}", e.message);
        assert_eq!(data["retry"], true);
        assert!(
            e.message.contains("Read this review again"),
            "{}",
            e.message
        );
    }

    /// After the module re-plan, the review built for the old
    /// address answers "replaced, don't approve it; reject it in the Safe
    /// app", and it no longer blocks recovering this Safe's review.
    #[tokio::test]
    async fn a_review_the_replan_replaced_is_superseded() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.settings();
        let cfg = settings.machines["demo"].clone();
        let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap();
        let old_module = Address::repeat_byte(0x0a);
        let mut b = binding();
        b.machine = "demo".into();
        b.chain = cfg.chain.clone();
        b.chain_id = chain_id;
        b.safe = cfg.safe;
        b.module = old_module;
        b.preimage.safe = cfg.safe;
        b.preimage.chain_id = chain_id;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        crate::perms::write_private(
            &binding_path(&settings.state_dir(), "demo"),
            &serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        let args = ReviewedBatchStatusArgs {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: chain_id,
            safe_tx_hash: digest,
        };
        let again = || ReviewedBatchStatusArgs {
            safe: args.safe.clone(),
            ..args
        };
        // NON-VACUITY: before the mark, the old review is a mismatch.
        assert!(svc.reviewed_batch_status(again()).await.is_err());
        assert!(initial_artifact_digest(&settings.state_dir(), "demo", &cfg).is_err());

        let marked =
            mark_reviews_superseded(&settings.state_dir(), "demo", old_module, cfg.module).unwrap();
        assert_eq!(marked, vec![digest]);
        // Idempotent, and a review for another module isn't touched.
        assert_eq!(
            mark_reviews_superseded(
                &settings.state_dir(),
                "demo",
                Address::repeat_byte(7),
                cfg.module
            )
            .unwrap(),
            Vec::<B256>::new()
        );
        let v = svc.reviewed_batch_status(again()).await.unwrap();
        assert_eq!(v["superseded"], true, "{v}");
        assert_eq!(v["execution_status"], "superseded", "{v}");
        // No replacement prepared yet: no "cancels" claim.
        assert_eq!(v["next"], REVIEW_SUPERSEDED_NOT_PREPARED, "{v}");
        assert_eq!(v["safe_tx_hash"], serde_json::json!(digest), "{v}");
        assert!(!REVIEW_SUPERSEDED.contains("reject"));
        assert_eq!(superseded_sentence(2, Some(2), Some(2)), REVIEW_SUPERSEDED);
        assert_eq!(
            superseded_sentence(2, Some(2), None),
            REVIEW_SUPERSEDED_NOT_PREPARED
        );
        assert_eq!(
            superseded_sentence(2, Some(3), Some(3)),
            REVIEW_SUPERSEDED_UNSHARED
        );
        assert_eq!(
            superseded_sentence(2, None, Some(2)),
            REVIEW_SUPERSEDED_UNSHARED
        );
        assert_eq!(
            initial_artifact_digest(&settings.state_dir(), "demo", &cfg).unwrap(),
            None
        );
    }

    pub(super) fn binding_for_tests() -> Binding {
        binding()
    }

    fn binding() -> Binding {
        let safe = Address::repeat_byte(1);
        let module = Address::repeat_byte(2);
        Binding {
            machine: "base-safe".into(),
            chain: "base".into(),
            chain_id: 8453,
            safe,
            module,
            rootfile: "/tmp/calibers/base-safe-1.rootfile.toml".into(),
            file_hash: B256::repeat_byte(3),
            root: B256::repeat_byte(4),
            from_block: 1,
            previous: None,
            finalized: false,
            kind: ReviewKind::Root,
            settings: None,
            preimage: BatchPreimage {
                safe,
                chain_id: 8453,
                nonce: 2,
                calls: vec![ShownCall {
                    value: alloy::primitives::U256::ZERO,
                    to: module,
                    data: "0x12345678".into(),
                }],
                value_route: false,
            },
        }
    }
    #[test]
    fn binding_refuses_different_safe_module_chain_and_machine() {
        let b = binding();
        assert!(validate_identity(&b, "base-safe", "base", 8453, b.safe, b.module).is_ok());
        for (machine, chain, id, safe, module) in [
            ("other", "base", 8453, b.safe, b.module),
            ("base-safe", "mainnet", 1, b.safe, b.module),
            ("base-safe", "base", 1, b.safe, b.module),
            ("base-safe", "base", 8453, Address::repeat_byte(9), b.module),
            ("base-safe", "base", 8453, b.safe, Address::repeat_byte(9)),
        ] {
            assert!(validate_identity(&b, machine, chain, id, safe, module).is_err());
        }
        let mut forged = b.clone();
        forged.preimage.chain_id = 1;
        assert!(validate_identity(&forged, "base-safe", "base", 8453, b.safe, b.module).is_err());
        let mut forged = b.clone();
        forged.root = B256::ZERO;
        assert!(validate_identity(&forged, "base-safe", "base", 8453, b.safe, b.module).is_err());
    }
    #[test]
    fn initial_proposal_requires_intact_bound_artifact_and_exact_retry() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = binding();
        b.rootfile = dir.path().join("reviewed.toml");
        std::fs::write(&b.rootfile, b"reviewed root").unwrap();
        b.file_hash = keccak256(b"reviewed root");
        let cfg: crate::settings::MachineConfig = serde_json::from_value(serde_json::json!({
            "chain": b.chain, "safe": b.safe, "module": b.module,
        }))
        .unwrap();
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let read = || read_initial_proposal_binding(dir.path(), &b.machine, &cfg, Some(digest));
        assert!(
            read()
                .unwrap_err()
                .contains("requires its generated batch binding")
        );
        let path = binding_path(dir.path(), &b.machine);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"invalid json").unwrap();
        assert!(
            read()
                .unwrap_err()
                .contains("Invalid generated batch binding")
        );
        let store = |candidate: &Binding| {
            std::fs::write(&path, serde_json::to_vec(candidate).unwrap()).unwrap()
        };
        store(&b);
        assert!(read().is_ok());
        assert!(read().is_ok(), "exact retry remains valid");
        for mutated in 0..6 {
            let mut changed = b.clone();
            match mutated {
                0 => changed.preimage.nonce += 1,
                1 => changed.safe = Address::repeat_byte(9),
                2 => changed.chain_id = 1,
                3 => changed.finalized = true,
                4 => changed.machine = "another-safe".into(),
                _ => changed.module = Address::repeat_byte(9),
            }
            store(&changed);
            assert!(read().is_err());
        }
        store(&b);
        std::fs::write(&b.rootfile, b"changed root").unwrap();
        assert!(read().unwrap_err().contains("rootfile changed"));
    }

    #[test]
    fn config_activation_is_exact_and_idempotent_without_erasing_unrelated_fields() {
        let b = binding();
        let raw = format!(
            "# keep\n[safes.base-safe]\nchain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\n# keep too\n[safes.base-safe.swappers]\nkyber = 1\n[other]\nvalue = 42\n",
            b.safe, b.module
        );
        let source = "local:/tmp/quoted \"root\".toml";
        let out = link_config(&raw, "base-safe", b.safe, b.module, "base", source).unwrap();
        assert!(
            out.contains("# keep too\n[safes.base-safe.swappers]\nkyber = 1\n[other]\nvalue = 42")
        );
        assert_eq!(
            link_config(&out, "base-safe", b.safe, b.module, "base", source).unwrap(),
            out
        );
        assert!(
            link_config(
                &out,
                "base-safe",
                b.safe,
                b.module,
                "base",
                "local:/different.toml"
            )
            .is_err()
        );
        assert!(
            link_config(
                &raw,
                "base-safe",
                Address::repeat_byte(7),
                b.module,
                "base",
                source
            )
            .is_err()
        );
        assert!(link_config(&raw, "base-safe", b.safe, b.module, "mainnet", source).is_err());
    }
    #[test]
    fn update_replaces_only_reviewed_source_and_is_idempotent() {
        let b = binding();
        let raw = format!(
            "# keep\n[safes.base-safe]\nchain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\nrootfile = \"local:/old.toml\" # prior\n[safes.base-safe.swappers]\nkyber = 1\n",
            b.safe, b.module
        );
        let update = |text: &str, prior| {
            link_config_expected(
                text,
                "base-safe",
                b.safe,
                b.module,
                "base",
                "local:/new.toml",
                prior,
            )
        };
        let out = update(&raw, Some("local:/old.toml")).unwrap();
        assert!(out.contains("# keep"));
        assert!(out.contains("[safes.base-safe.swappers]\nkyber = 1"));
        assert_eq!(update(&out, Some("local:/old.toml")).unwrap(), out);
        assert!(update(&raw, Some("local:/unrelated.toml")).is_err());
        assert!(update(&raw, None).is_err());
        assert!(
            update(
                &raw.replace("rootfile = \"local:/old.toml\" # prior\n", ""),
                Some("local:/old.toml")
            )
            .is_err()
        );
    }
    #[test]
    fn update_previous_source_bytes_and_loaded_root_must_all_match() {
        let previous = PreviousRoot {
            source: "local:/old.toml".into(),
            root: B256::repeat_byte(3),
            file_hash: keccak256(b"reviewed bytes"),
        };
        assert!(
            validate_previous(
                &previous,
                &previous.source,
                b"reviewed bytes",
                Some(previous.root)
            )
            .is_ok()
        );
        assert!(
            validate_previous(
                &previous,
                "local:/other.toml",
                b"reviewed bytes",
                Some(previous.root)
            )
            .is_err()
        );
        assert!(
            validate_previous(
                &previous,
                &previous.source,
                b"changed bytes",
                Some(previous.root)
            )
            .is_err()
        );
        assert!(
            validate_previous(
                &previous,
                &previous.source,
                b"reviewed bytes",
                Some(B256::repeat_byte(4))
            )
            .is_err()
        );
        assert!(validate_previous(&previous, &previous.source, b"reviewed bytes", None).is_err());
    }
    #[test]
    fn later_owner_nonces_preserve_execution_eligibility() {
        assert!(!nonce_has_executed(7, U256::from(7)));
        assert!(!nonce_has_executed(7, U256::from(6)));
        assert!(nonce_has_executed(7, U256::from(8)));
        assert!(nonce_has_executed(7, U256::from(19)));
        assert!(nonce_has_executed(
            u64::MAX,
            U256::from(u64::MAX) + U256::from(1)
        ));
    }
    #[test]
    fn completed_update_requires_exact_active_snapshot() {
        let mut b = binding();
        b.previous = Some(PreviousRoot {
            source: "local:/old.toml".into(),
            root: B256::repeat_byte(8),
            file_hash: B256::ZERO,
        });
        let source = format!("local:{}", b.rootfile.display());
        assert!(replacement_is_active(
            &b,
            Some(&source),
            Some(b.root),
            false
        ));
        assert!(!replacement_is_active(
            &b,
            Some("local:/old.toml"),
            Some(b.root),
            false
        ));
        assert!(!replacement_is_active(
            &b,
            Some(&source),
            Some(B256::repeat_byte(8)),
            false
        ));
        assert!(!replacement_is_active(
            &b,
            Some(&source),
            Some(b.root),
            true
        ));
        assert!(!replacement_is_active(&b, None, Some(b.root), false));
    }
    #[test]
    fn legacy_binding_without_previous_remains_initial() {
        let mut json = serde_json::to_value(binding()).unwrap();
        json.as_object_mut().unwrap().remove("previous");
        json.as_object_mut().unwrap().remove("finalized");
        assert!(
            serde_json::from_value::<Binding>(json)
                .unwrap()
                .previous
                .is_none()
        );
    }
    #[test]
    fn executed_digest_binds_nonce_chain_safe_and_every_call() {
        let b = binding();
        let expected = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        for changed in 0..4 {
            let mut p = b.preimage.clone();
            match changed {
                0 => p.nonce += 1,
                1 => p.chain_id = 1,
                2 => p.safe = Address::repeat_byte(8),
                _ => p.calls[0].data = "0x87654321".into(),
            };
            assert_ne!(crate::onboard::batch_show::digest(&p).unwrap(), expected);
        }
    }
    /// The status wire, not the success-only collapse: `observe_owner_batch` drops `Reverted` to
    /// `None`, which would print `not_observed` ("never sent") for a digest that has an
    /// `ExecutionFailure`.
    #[test]
    fn a_reverted_owner_batch_is_reverted_on_the_wire_not_unsent() {
        let batch = ExecutedBatch {
            transaction_hash: B256::repeat_byte(8),
            block_number: 100,
            block_hash: B256::repeat_byte(7),
            settled: false,
        };
        let reverted = Observed::Reverted(batch.clone());
        assert_eq!(reverted.wire(), "reverted");
        assert_eq!(reviewed_execution_status(&reverted), "reverted");
        assert!(reverted.execution().is_some());
        assert!(!reverted.confirmed());
        assert_eq!(Observed::NeverRan.wire(), "not_observed");
        assert_eq!(
            reviewed_execution_status(&Observed::NeverRan),
            "not_observed"
        );
        assert_eq!(Observed::Executed(batch.clone()).wire(), "confirmed");
        assert_eq!(
            reviewed_execution_status(&Observed::Executed(batch)),
            "confirmed"
        );
        assert_eq!(Observed::Pending.wire(), "pending");
        assert_eq!(
            owner_batch_settled_status(&reverted),
            "reverted",
            "Core HYPE / signer registration must not collapse a revert into superseded"
        );
        assert_eq!(
            owner_batch_settled_status(&Observed::NeverRan),
            "superseded"
        );
        assert_eq!(
            owner_batch_settled_status(&Observed::Executed(ExecutedBatch {
                transaction_hash: B256::repeat_byte(8),
                block_number: 100,
                block_hash: B256::repeat_byte(7),
                settled: false,
            })),
            "executed"
        );
    }

    /// Both of the Safe's outcomes are matched with the same exact
    /// layout discipline, and they are told apart — a batch that RAN and
    /// reverted must never be read as one that was never sent.
    #[test]
    fn safe_events_accept_both_versions_and_both_outcomes_but_reject_other_hashes_and_layouts() {
        let success = keccak256("ExecutionSuccess(bytes32,uint256)");
        let failure = keccak256("ExecutionFailure(bytes32,uint256)");
        let digest = B256::repeat_byte(7);
        let payment = [0u8; 32];
        let mut legacy = digest.to_vec();
        legacy.extend(payment);
        // Indexed (2 topics) and legacy (1 topic, 64 bytes) layouts, per outcome.
        assert_eq!(
            execution_event(&[success, digest], &payment, digest),
            Some(ExecutionEvent::Success)
        );
        assert_eq!(
            execution_event(&[success], &legacy, digest),
            Some(ExecutionEvent::Success)
        );
        assert_eq!(
            execution_event(&[failure, digest], &payment, digest),
            Some(ExecutionEvent::Failure)
        );
        assert_eq!(
            execution_event(&[failure], &legacy, digest),
            Some(ExecutionEvent::Failure)
        );
        // Another transaction's hash, a truncated or padded payload, a mixed
        // layout and an unrelated signature are all not this transaction.
        for (topics, data) in [
            (vec![success, B256::ZERO], payment.to_vec()),
            (vec![failure, B256::ZERO], payment.to_vec()),
            (vec![success], vec![0u8; 64]),
            (vec![success], digest.to_vec()),
            (vec![success, digest], legacy.clone()),
            (vec![B256::ZERO, digest], payment.to_vec()),
        ] {
            assert_eq!(execution_event(&topics, &data, digest), None, "{topics:?}");
        }
    }

    /// The initial activation retires the Safe's pending marker, so a
    /// later rooted composition never meets a leftover first selection.
    #[test]
    fn initial_activation_retires_the_pending_marker() {
        let src = include_str!("finalize_setup.rs");
        let at = src.find("if finalized && !b.finalized {").unwrap();
        let branch = &src[at..at + 1600];
        assert!(
            branch.contains("let initial = b.previous.is_none();"),
            "{branch}"
        );
        assert!(
            branch.contains("retire_pending_marker(&settings.state_dir(), machine)"),
            "{branch}"
        );
        assert!(
            branch.contains("MarkerRetirement::InitialRootActivated"),
            "{branch}"
        );
    }

    /// Every local activation of a Safe's instructions (an initial setup, an update, a checkout, an
    /// adoption) starts the Safe's first reading once the new configuration is loaded, so the fleet
    /// total is known before the owner's first increase. Started, never awaited: the activation
    /// holds the send lock and must not wait for, or fail on, the reading.
    #[test]
    fn every_local_activation_starts_the_first_reading_after_its_refresh() {
        let src = include_str!("finalize_setup.rs");
        let call = "crate::owner::first_reading::after_activation(&self.pipeline(), machine)";
        for (start, done) in [
            ("    async fn finalize_bound_root_at(", "if finalized {"),
            ("    pub(crate) async fn adopt_live_root(", "if adopted {"),
        ] {
            let at = src.find(start).expect(start);
            let body = &src[at..at + src[at..].find("\n    }\n").expect("fn end")];
            let refresh = body.find("self.apply_refresh().await").expect("refresh");
            let read = body
                .find(call)
                .unwrap_or_else(|| panic!("{start} starts no first reading"));
            assert!(refresh < read, "{start}: read before the refresh");
            assert!(
                body[..read].rfind(done).is_some_and(|g| g > refresh),
                "{start}: only once the activation is in force"
            );
            assert!(
                !body[read + call.len()..].starts_with(".await"),
                "{start}: never awaited"
            );
        }
    }

    /// A JSON-RPC mock with a provider-style range limit on eth_getLogs.
    async fn ranged_rpc(
        nonce_after: u64,
        head: u64,
        limit: u64,
        log: Option<serde_json::Value>,
    ) -> (
        String,
        tokio::task::JoinHandle<()>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use axum::{Json, Router, routing::post};
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let app = Router::new().route("/", post(move |Json(request): Json<serde_json::Value>| {
            let log = log.clone();
            let counted = counted.clone();
            async move {
                let hex = |s: &serde_json::Value| u64::from_str_radix(s.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "eth_call" => serde_json::json!(format!("0x{:064x}", nonce_after)),
                    "eth_blockNumber" => serde_json::json!(format!("0x{head:x}")),
                    "eth_getLogs" => {
                        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let (from, to) = (hex(&request["params"][0]["fromBlock"]), hex(&request["params"][0]["toBlock"]));
                        if to - from + 1 > limit {
                            return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],
                                "error":{"code":-32000,"message":format!("eth_getLogs is limited to a {limit} range")}}));
                        }
                        match &log {
                            Some(l) if (from..=to).contains(&hex(&l["blockNumber"])) => serde_json::json!([l]),
                            _ => serde_json::json!([]),
                        }
                    }
                    "eth_getTransactionReceipt" => serde_json::json!({
                        "type":"0x0","status":"0x1","cumulativeGasUsed":"0x5208","logs":[log.clone().unwrap()],
                        "logsBloom":format!("0x{}", "00".repeat(256)),"transactionHash":B256::repeat_byte(8),
                        "transactionIndex":"0x0","blockHash":B256::repeat_byte(7),"blockNumber":log.as_ref().unwrap()["blockNumber"],
                        "gasUsed":"0x5208","effectiveGasPrice":"0x1","from":Address::repeat_byte(3),
                        "to":Address::repeat_byte(1),"contractAddress":null}),
                    "eth_getBlockByNumber" => {
                        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                        // The `safe` / `finalized` tag answers the head.
                        block.header.inner.number = match request["params"][0].as_str() {
                            Some("safe") | Some("finalized") => head,
                            Some(n) if log.is_none() => u64::from_str_radix(n.trim_start_matches("0x"), 16).unwrap(),
                            _ => hex(&log.as_ref().unwrap()["blockNumber"]),
                        };
                        block.header.hash = B256::repeat_byte(7);
                        serde_json::to_value(block).unwrap()
                    }
                    other => panic!("unexpected RPC method {other}"),
                };
                Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    crate::onboard::rpc_stub_tests_support::answering_batches(app),
                )
                .await
                .unwrap()
            }),
            calls,
        )
    }

    /// An endpoint whose `safe` block is its head (as on
    /// HyperEVM) and whose history and block reads come from a backend that
    /// has blocks only up to `backend_head` (a load-balanced URL). The nonce
    /// has moved; there is no execution log.
    async fn backend_rpc(
        head: u64,
        backend_head: u64,
        nonce: u64,
    ) -> (String, tokio::task::JoinHandle<()>) {
        backend_rpc_logs(head, backend_head, nonce, None, 0).await
    }

    /// [`backend_rpc`] whose log index holds `log` (answered after
    /// `logs_delay_ms`).
    async fn backend_rpc_logs(
        head: u64,
        backend_head: u64,
        nonce: u64,
        log: Option<serde_json::Value>,
        logs_delay_ms: u64,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use axum::{Json, Router, routing::post};
        let app = Router::new().route(
            "/",
            post(move |Json(request): Json<serde_json::Value>| {
                let log = log.clone();
                async move {
                    let result = match request["method"].as_str().unwrap() {
                        "eth_call" => serde_json::json!(format!("0x{nonce:064x}")),
                        "eth_blockNumber" => serde_json::json!(format!("0x{head:x}")),
                        "eth_getLogs" => {
                            tokio::time::sleep(std::time::Duration::from_millis(logs_delay_ms))
                                .await;
                            let hex = |v: &serde_json::Value| {
                                u64::from_str_radix(
                                    v.as_str().unwrap().trim_start_matches("0x"),
                                    16,
                                )
                                .unwrap()
                            };
                            let (from, to) = (
                                hex(&request["params"][0]["fromBlock"]),
                                hex(&request["params"][0]["toBlock"]),
                            );
                            match &log {
                                Some(l) if (from..=to).contains(&hex(&l["blockNumber"])) => {
                                    serde_json::json!([l])
                                }
                                _ => serde_json::json!([]),
                            }
                        }
                        "eth_getBlockByNumber" => {
                            let n = match request["params"][0].as_str().unwrap() {
                                "safe" | "finalized" | "latest" => head,
                                n => u64::from_str_radix(n.trim_start_matches("0x"), 16).unwrap(),
                            };
                            if n > backend_head
                                && request["params"][0].as_str().unwrap().starts_with("0x")
                            {
                                serde_json::Value::Null
                            } else {
                                let mut block = alloy::rpc::types::Block::<
                                    alloy::rpc::types::Transaction,
                                >::default();
                                block.header.inner.number = n;
                                block.header.hash = B256::repeat_byte(7);
                                serde_json::to_value(block).unwrap()
                            }
                        }
                        other => panic!("unexpected RPC method {other}"),
                    };
                    Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    crate::onboard::rpc_stub_tests_support::answering_batches(app),
                )
                .await
                .unwrap()
            }),
        )
    }

    /// "Never ran" only when the endpoint that answered
    /// the history shows, in the same request, that it had the page's last
    /// block. A backend one block behind the settled head (here the head
    /// itself, as on HyperEVM) answers the last page with nothing and no
    /// block: unknown, the checkout guard stays. With the block there, it
    /// is proven.
    #[tokio::test]
    async fn never_ran_needs_the_answering_backend_to_show_the_last_block() {
        let b = isolated_binding(0x67);
        let head = b.from_block + 40;
        let (url, s1) = backend_rpc(head, head - 1, b.preimage.nonce + 1).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let lagging = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(lagging, Observed::Unknown { .. }), "{lagging:?}");
        s1.abort();
        let b = isolated_binding(0x68);
        let head = b.from_block + 40;
        let (url, s2) = backend_rpc(head, head, b.preimage.nonce + 1).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let proven = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(proven, Observed::NeverRan), "{proven:?}");
        s2.abort();
    }

    /// Both endpoints show the page's last block, but the first
    /// one's log index lags (it answers the history first, with nothing) and
    /// the second has the execution. The execution is there: never
    /// "never ran".
    #[tokio::test]
    async fn an_endpoint_that_shows_the_execution_makes_it_present() {
        let b = isolated_binding(0x6a);
        let head = b.from_block + 40;
        let log = execution_log_at(&b, b.from_block + 5);
        let (lagging_index, s1) = backend_rpc(head, head, b.preimage.nonce + 1).await;
        let (indexed, s2) =
            backend_rpc_logs(head, head, b.preimage.nonce + 1, Some(log), 300).await;
        let endpoints = [lagging_index, indexed];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(!matches!(observed, Observed::NeverRan), "{observed:?}");
        s1.abort();
        s2.abort();
    }

    /// Absence needs every
    /// configured endpoint to show the page's last block. One endpoint
    /// behind (no block) or down (an error) leaves it unknown, so the
    /// checkout guard stays; with both showing the block and no event it is
    /// proven.
    #[tokio::test]
    async fn never_ran_needs_every_endpoint_to_show_the_block_and_no_event() {
        let b = isolated_binding(0x69);
        let head = b.from_block + 40;
        let (lagging, s1) = backend_rpc(head, b.from_block, b.preimage.nonce + 1).await;
        let (current, s2) = backend_rpc(head, head, b.preimage.nonce + 1).await;
        let endpoints = [lagging, current.clone()];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let behind = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(behind, Observed::Unknown { .. }), "{behind:?}");
        // Endpoint A answers with proof and no event; endpoint B is down.
        let b = isolated_binding(0x6b);
        let endpoints = [current.clone(), "http://127.0.0.1:1/".to_string()];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let down = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(down, Observed::Unknown { .. }), "{down:?}");
        // Both show the block and no event: proven.
        let b = isolated_binding(0x6c);
        let (other, s3) = backend_rpc(head, head, b.preimage.nonce + 1).await;
        let endpoints = [current, other];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let proven = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(proven, Observed::NeverRan), "{proven:?}");
        // With no endpoint list there is nothing to prove it with: unknown.
        let none = observe_owner_outcome(&provider, &[], &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(!matches!(none, Observed::NeverRan), "{none:?}");
        s1.abort();
        s2.abort();
        s3.abort();
    }

    /// A binding whose Safe no other test uses, so the in-memory scan memo
    /// cannot leak between parallel tests.
    fn isolated_binding(byte: u8) -> Binding {
        let mut b = binding();
        b.safe = Address::repeat_byte(byte);
        b.preimage.safe = Address::repeat_byte(byte);
        b
    }

    fn execution_log_at(b: &Binding, at: u64) -> serde_json::Value {
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        serde_json::json!({"address":b.preimage.safe,"topics":[keccak256("ExecutionSuccess(bytes32,uint256)")],
            "data":format!("{digest:?}{}", "00".repeat(32)),"blockHash":B256::repeat_byte(7),"blockNumber":format!("0x{at:x}"),
            "transactionHash":B256::repeat_byte(8),"transactionIndex":"0x0","logIndex":"0x0","removed":false})
    }

    /// A 5-block provider still finds the execution.
    #[tokio::test]
    async fn a_five_block_provider_still_finds_the_owner_execution() {
        let b = isolated_binding(0x61);
        let log = execution_log_at(&b, b.from_block + 33);
        let (url, server, _) =
            ranged_rpc(b.preimage.nonce + 1, b.from_block + 40, 5, Some(log)).await;
        let provider = crate::chain::provider_from_endpoints(&[url], "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &[], &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(observed.execution().is_some(), "{observed:?}");
        server.abort();
    }

    /// With two endpoints, one of them limited to 5 blocks, the read
    /// finds the execution whichever endpoint answers each page first.
    #[tokio::test]
    async fn a_limited_endpoint_beside_a_full_one_still_finds_the_owner_execution() {
        let b = isolated_binding(0x64);
        let log = execution_log_at(&b, b.from_block + 33);
        let (limited, s1, _) = ranged_rpc(
            b.preimage.nonce + 1,
            b.from_block + 40,
            5,
            Some(log.clone()),
        )
        .await;
        let (full, s2, _) =
            ranged_rpc(b.preimage.nonce + 1, b.from_block + 40, u64::MAX, Some(log)).await;
        let endpoints = [limited, full];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(observed.execution().is_some(), "{observed:?}");
        s1.abort();
        s2.abort();
    }

    /// Running out of budget is "cannot confirm yet",
    /// never "never ran"; the next read resumes from the settled blocks.
    #[tokio::test]
    async fn a_lookup_that_runs_out_of_budget_says_unknown_and_resumes() {
        let b = isolated_binding(0x62);
        let head = b.from_block + 3_000;
        let (url, server, calls) = ranged_rpc(b.preimage.nonce + 1, head, 5, None).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let first = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(first, Observed::Unknown { .. }), "{first:?}");
        assert!(
            calls.load(std::sync::atomic::Ordering::SeqCst) <= MAX_LOG_CALLS,
            "one read stays inside its call budget"
        );
        let mut last = first;
        for _ in 0..4 {
            last = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
                .await
                .unwrap();
            if !matches!(last, Observed::Unknown { .. }) {
                break;
            }
        }
        assert!(
            matches!(last, Observed::NeverRan),
            "settled coverage eventually proves absence: {last:?}"
        );
        assert!(
            calls.load(std::sync::atomic::Ordering::SeqCst) < 4 * MAX_LOG_CALLS,
            "no rescans from the start"
        );
        server.abort();
    }

    /// A failed history read is never "nothing there".
    #[tokio::test]
    async fn a_provider_that_never_answers_stays_unknown() {
        let b = isolated_binding(0x63);
        let (url, server, _) = ranged_rpc(b.preimage.nonce + 1, b.from_block + 40, 0, None).await;
        let provider = crate::chain::provider_from_endpoints(&[url], "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &[], &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(observed, Observed::Unknown { .. }), "{observed:?}");
        let Observed::Unknown { detail, .. } = &observed else {
            unreachable!()
        };
        assert!(
            !detail.as_deref().unwrap_or_default().contains("127.0.0.1"),
            "no endpoint address in the detail: {detail:?}"
        );
        server.abort();
    }

    /// One endpoint of a hedged pair, with its own head, its own copy of the
    /// Safe's history and its own answer delay, all changeable between reads.
    #[derive(Clone)]
    struct Endpoint {
        head: u64,
        /// The endpoint's `safe`/`finalized` block; `None` is its head.
        safe: Option<u64>,
        /// Who submitted the execution (its receipt's `from`).
        from: Address,
        nonce: u64,
        log: Option<serde_json::Value>,
        delay_ms: u64,
        logs_delay_ms: u64,
    }

    async fn endpoint_rpc(
        state: std::sync::Arc<std::sync::Mutex<Endpoint>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use axum::{Json, Router, routing::post};
        let app = Router::new().route("/", post(move |Json(request): Json<serde_json::Value>| {
            let state = state.clone();
            async move {
                let e = state.lock().unwrap().clone();
                let method = request["method"].as_str().unwrap().to_string();
                let wait = if method == "eth_getLogs" { e.logs_delay_ms } else { e.delay_ms };
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                let hex = |s: &serde_json::Value| u64::from_str_radix(s.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
                let at = e.log.as_ref().map(|l| hex(&l["blockNumber"]));
                let result = match method.as_str() {
                    // A pinned nonce read below the execution block
                    // answers the nonce before it, as a real Safe does.
                    "eth_call" => {
                        let pinned = request["params"].get(1).and_then(|b| b.as_str())
                            .and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                        let nonce = match (pinned, at) {
                            (Some(b), Some(n)) if b < n => e.nonce.saturating_sub(1),
                            _ => e.nonce,
                        };
                        serde_json::json!(format!("0x{:064x}", nonce))
                    }
                    "eth_blockNumber" => serde_json::json!(format!("0x{:x}", e.head)),
                    "eth_getLogs" => {
                        let (from, to) = (hex(&request["params"][0]["fromBlock"]), hex(&request["params"][0]["toBlock"]));
                        // An endpoint answers for blocks it does not have
                        // with an empty list, not an error.
                        match (&e.log, at) {
                            (Some(l), Some(n)) if (from..=to).contains(&n) && n <= e.head => serde_json::json!([l]),
                            _ => serde_json::json!([]),
                        }
                    }
                    "eth_getTransactionReceipt" => match &e.log {
                        Some(l) if at.unwrap() <= e.head => serde_json::json!({
                            "type":"0x0","status":"0x1","cumulativeGasUsed":"0x5208","logs":[l],
                            "logsBloom":format!("0x{}", "00".repeat(256)),"transactionHash":B256::repeat_byte(8),
                            "transactionIndex":"0x0","blockHash":B256::repeat_byte(7),"blockNumber":l["blockNumber"],
                            "gasUsed":"0x5208","effectiveGasPrice":"0x1","from":e.from,
                            "to":Address::repeat_byte(1),"contractAddress":null}),
                        _ => serde_json::Value::Null,
                    },
                    "eth_getBlockByNumber" => {
                        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                        // The `safe` / `finalized` tag answers this
                        // endpoint's own head.
                        block.header.inner.number = match request["params"][0].as_str() {
                            Some("safe") | Some("finalized") => e.safe.unwrap_or(e.head),
                            _ => at.unwrap_or(e.head),
                        };
                        block.header.hash = B256::repeat_byte(7);
                        serde_json::to_value(block).unwrap()
                    }
                    other => panic!("unexpected RPC method {other}"),
                };
                Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    crate::onboard::rpc_stub_tests_support::answering_batches(app),
                )
                .await
                .unwrap()
            }),
        )
    }

    /// An execution counts as settled (so the "checkout ran" mark may
    /// be written) only once every configured endpoint's own safe block
    /// covers its block. Seen above it, it is confirmed but not settled.
    #[tokio::test]
    async fn an_execution_is_settled_only_once_the_safe_block_covers_it() {
        let endpoint = |b: &Binding, safe: u64| Endpoint {
            head: b.from_block + 60,
            safe: Some(b.from_block + safe),
            from: Address::repeat_byte(3),
            nonce: b.preimage.nonce + 1,
            log: Some(execution_log_at(b, b.from_block + 50)),
            delay_ms: 0,
            logs_delay_ms: 0,
        };
        for (byte, safe, settled) in [
            (0x71u8, 40u64, false),
            (0x72, 49, false),
            (0x73, 50, true),
            (0x74, 60, true),
        ] {
            let b = isolated_binding(byte);
            let (url, server) = endpoint_rpc(std::sync::Arc::new(std::sync::Mutex::new(endpoint(
                &b, safe,
            ))))
            .await;
            let endpoints = [url];
            let provider =
                crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
            let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
                .await
                .unwrap();
            assert!(observed.confirmed(), "safe +{safe}: {observed:?}");
            assert_eq!(observed.settled_success(), settled, "safe +{safe}");
            server.abort();
        }
        // Every endpoint: one covering it and one not is not settled.
        let b = isolated_binding(0x75);
        let (a, s1) =
            endpoint_rpc(std::sync::Arc::new(std::sync::Mutex::new(endpoint(&b, 60)))).await;
        let (c, s2) =
            endpoint_rpc(std::sync::Arc::new(std::sync::Mutex::new(endpoint(&b, 45)))).await;
        let endpoints = [a, c];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(
            observed.confirmed() && !observed.settled_success(),
            "{observed:?}"
        );
        s1.abort();
        s2.abort();
        // Never settled without an execution.
        assert!(!Observed::Pending.settled_success());
        assert!(!Observed::NeverRan.settled_success());
    }

    /// The "checkout ran" mark is written once the safe block covers
    /// the Safe's execution of that exact transaction, whoever submitted it
    /// (Orbit's operator or the owner's own wallet). An execution seen
    /// above the safe block and then reorganised away is never marked.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_ran_mark_waits_for_the_safe_block_whoever_sent_it() {
        use crate::owner::pending_changes::{RunMark, run_mark};
        let tmp = tempfile::tempdir().unwrap();
        // The checkout state's directory rule refuses a symlinked path
        // (macOS /var), as the state dir is resolved in Orbit.
        let state = tmp.path().canonicalize().unwrap();
        let dir = Dir(state);
        struct Dir(std::path::PathBuf);
        impl Dir {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        async fn read(e: std::sync::Arc<std::sync::Mutex<Endpoint>>, b: &Binding) -> Observed {
            let (url, server) = endpoint_rpc(e).await;
            let endpoints = [url];
            let provider =
                crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
            let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
                .await
                .unwrap();
            server.abort();
            observed
        }
        let scope_of = |b: &Binding| crate::owner::checkout_drafts::Scope {
            safe: "demo".into(),
            expected_safe: b.preimage.safe,
            expected_chain_id: 1,
            module: Address::repeat_byte(0x12),
        };
        let at = |b: &Binding, from: Address| {
            std::sync::Arc::new(std::sync::Mutex::new(Endpoint {
                head: b.from_block + 60,
                safe: Some(b.from_block + 40),
                from,
                nonce: b.preimage.nonce + 1,
                log: Some(execution_log_at(b, b.from_block + 50)),
                delay_ms: 0,
                logs_delay_ms: 0,
            }))
        };
        // Orbit-sent and owner-sent: marked once the safe block covers it.
        for (byte, from) in [
            (0x76u8, Address::repeat_byte(3)),
            (0x77, Address::repeat_byte(0xaa)),
        ] {
            let b = isolated_binding(byte);
            let id = B256::repeat_byte(byte);
            let e = at(&b, from);
            let seen = read(e.clone(), &b).await;
            assert!(seen.confirmed(), "{from}: {seen:?}");
            assert!(
                !mark_ran_if_settled(dir.path(), &scope_of(&b), id, &seen, false, None),
                "{from}"
            );
            assert_eq!(run_mark(dir.path(), &scope_of(&b), id), RunMark::None);
            e.lock().unwrap().safe = Some(b.from_block + 50);
            let settled = read(e, &b).await;
            assert!(settled.settled_success(), "{from}: {settled:?}");
            assert!(
                mark_ran_if_settled(dir.path(), &scope_of(&b), id, &settled, false, None),
                "{from}"
            );
            assert_eq!(run_mark(dir.path(), &scope_of(&b), id), RunMark::Ran);
        }
        // Seen above the safe block, then reorganised away before the safe
        // block reached it: the Safe's nonce is back and the event is gone.
        let b = isolated_binding(0x78);
        let id = B256::repeat_byte(0x78);
        let e = at(&b, Address::repeat_byte(3));
        let seen = read(e.clone(), &b).await;
        assert!(seen.confirmed(), "{seen:?}");
        assert!(!mark_ran_if_settled(
            dir.path(),
            &scope_of(&b),
            id,
            &seen,
            false,
            None
        ));
        {
            let mut e = e.lock().unwrap();
            e.log = None;
            e.nonce = b.preimage.nonce;
            e.head = b.from_block + 70;
            e.safe = Some(b.from_block + 60);
        }
        let after = read(e, &b).await;
        assert!(!after.confirmed(), "{after:?}");
        assert!(!mark_ran_if_settled(
            dir.path(),
            &scope_of(&b),
            id,
            &after,
            false,
            None
        ));
        assert_eq!(run_mark(dir.path(), &scope_of(&b), id), RunMark::None);
    }

    /// "Superseded" needs positive evidence. A second endpoint far behind the head (it does not
    /// have the execution's block yet) answers the history pages first, with nothing; the batch
    /// did execute. The settled ceiling is the lowest endpoint's own settled block, below the
    /// execution, so that read must not say NeverRan, and must not remember pages above it, so the
    /// next read, answered by the current endpoint, finds the execution.
    #[tokio::test]
    async fn a_lagging_endpoint_never_makes_an_executed_batch_read_as_never_ran() {
        let b = isolated_binding(0x66);
        let head = b.from_block + 6_000;
        let current = std::sync::Arc::new(std::sync::Mutex::new(Endpoint {
            head,
            safe: None,
            from: Address::repeat_byte(3),
            nonce: b.preimage.nonce + 1,
            log: Some(execution_log_at(&b, b.from_block + 50)),
            delay_ms: 0,
            logs_delay_ms: 400,
        }));
        let lagging = std::sync::Arc::new(std::sync::Mutex::new(Endpoint {
            head: b.from_block + 10,
            safe: None,
            from: Address::repeat_byte(3),
            nonce: b.preimage.nonce + 1,
            log: None,
            delay_ms: 400,
            logs_delay_ms: 0,
        }));
        let (a, s1) = endpoint_rpc(current.clone()).await;
        let (l, s2) = endpoint_rpc(lagging.clone()).await;
        let endpoints = [a, l];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let first = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(first, Observed::Unknown { .. }), "{first:?}");
        // The lagging endpoint stops winning; it is still behind.
        current.lock().unwrap().logs_delay_ms = 0;
        lagging.lock().unwrap().logs_delay_ms = 400;
        let second = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(second.execution().is_some(), "{second:?}");
        s1.abort();
        s2.abort();
    }

    /// The memo of read history starts over when the
    /// endpoints change, and is dropped once the outcome is settled.
    #[tokio::test]
    async fn the_scan_memo_is_dropped_when_the_endpoints_change_or_the_outcome_settles() {
        let b = isolated_binding(0x65);
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let key = (b.preimage.safe, digest, b.from_block);
        let head = b.from_block + 3_000;
        let (one, s1, _) = ranged_rpc(b.preimage.nonce + 1, head, 5, None).await;
        let (two, s2, _) = ranged_rpc(b.preimage.nonce + 1, head, 5, None).await;
        let single = [one.clone()];
        let provider = crate::chain::provider_from_endpoints(&single, "isolated test").unwrap();
        let first = observe_owner_outcome(&provider, &single, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(matches!(first, Observed::Unknown { .. }), "{first:?}");
        assert!(
            SCANNED.lock().unwrap().contains_key(&key),
            "coverage is remembered"
        );

        // Another endpoint set: the remembered coverage is not reused, so this
        // read starts over and cannot finish within its budget.
        let pair = [one, two];
        let provider = crate::chain::provider_from_endpoints(&pair, "isolated test").unwrap();
        let restarted = observe_owner_outcome(&provider, &pair, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(
            matches!(restarted, Observed::Unknown { .. }),
            "{restarted:?}"
        );
        // The proof of absence is read in pages too, within
        // the same budget per read, and resumes where it stopped.
        let mut settled = observe_owner_outcome(&provider, &pair, &b.preimage, b.from_block)
            .await
            .unwrap();
        for _ in 0..10 {
            if matches!(settled, Observed::NeverRan) {
                break;
            }
            settled = observe_owner_outcome(&provider, &pair, &b.preimage, b.from_block)
                .await
                .unwrap();
        }
        assert!(matches!(settled, Observed::NeverRan), "{settled:?}");
        assert!(
            !SCANNED.lock().unwrap().contains_key(&key),
            "a settled outcome drops its memo"
        );
        s1.abort();
        s2.abort();
    }

    /// The Safe's nonce gates the history read. While the
    /// nonce has not moved past the review's, nothing can have executed, so
    /// no `eth_getLogs` is asked; an unreadable nonce is an error (unknown),
    /// never "pending".
    #[tokio::test]
    async fn rpc_scans_the_nonce_gate_skips_the_history_read() {
        let b = isolated_binding(0x91);
        let head = b.from_block + 3_000;
        for nonce in [b.preimage.nonce.saturating_sub(1), b.preimage.nonce] {
            let (url, server, logs) = ranged_rpc(nonce, head, 5, None).await;
            let endpoints = [url];
            let provider =
                crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
            let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
                .await
                .unwrap();
            assert_eq!(observed, Observed::Pending);
            assert_eq!(
                logs.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "no history read below the review's nonce"
            );
            server.abort();
        }
        let closed = ["http://127.0.0.1:1/".to_string()];
        let provider = crate::chain::provider_from_endpoints(&closed, "isolated test").unwrap();
        assert!(
            observe_owner_outcome(&provider, &closed, &b.preimage, b.from_block)
                .await
                .is_err(),
            "an unreadable nonce is never read as pending"
        );
    }

    /// Settled history already read for a review is kept on
    /// disk, so a new process resumes where the last one stopped instead of
    /// paging again from the review's starting block.
    #[tokio::test]
    async fn rpc_scans_a_restart_resumes_the_history_read_from_the_saved_range() {
        let b = isolated_binding(0x92);
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let key = (b.preimage.safe, digest, b.from_block);
        let head = b.from_block + 3_000;
        let state = tempfile::tempdir().unwrap();
        let (url, server, logs) = ranged_rpc(b.preimage.nonce + 1, head, 5, None).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let first = observe_owner_outcome_kept(
            Some(state.path()),
            &provider,
            &endpoints,
            &b.preimage,
            b.from_block,
        )
        .await
        .unwrap();
        assert!(matches!(first, Observed::Unknown { .. }), "{first:?}");
        let first_calls = logs.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(first_calls, MAX_LOG_CALLS, "the first read uses its budget");
        let covered = SCANNED.lock().unwrap().get(&key).copied().unwrap().1;

        // A new process: nothing in memory.
        SCANNED.lock().unwrap().remove(&key);
        let second = observe_owner_outcome_kept(
            Some(state.path()),
            &provider,
            &endpoints,
            &b.preimage,
            b.from_block,
        )
        .await
        .unwrap();
        // Without the saved range this read pages from the review's start
        // again and stops at the same block; with it, it reaches the head.
        assert_eq!(
            SCANNED.lock().unwrap().get(&key).map(|c| c.1),
            Some(head),
            "resumed after block {covered}: {second:?}"
        );
        let after_scan = logs.load(std::sync::atomic::Ordering::SeqCst);

        // The proof of absence resumes the same way.
        let proven_to = PROVEN.lock().unwrap().get(&key).map(|c| c.1);
        assert!(proven_to.is_some(), "{second:?}");
        SCANNED.lock().unwrap().remove(&key);
        PROVEN.lock().unwrap().remove(&key);
        let mut third = second;
        for _ in 0..4 {
            if matches!(third, Observed::NeverRan) {
                break;
            }
            third = observe_owner_outcome_kept(
                Some(state.path()),
                &provider,
                &endpoints,
                &b.preimage,
                b.from_block,
            )
            .await
            .unwrap();
        }
        assert!(matches!(third, Observed::NeverRan), "{third:?}");
        assert!(
            logs.load(std::sync::atomic::Ordering::SeqCst) - after_scan < MAX_LOG_CALLS,
            "the proof did not start over"
        );
        // Settled: the saved ranges are gone with the memo.
        assert!(!SCANNED.lock().unwrap().contains_key(&key));
        assert!(
            std::fs::read_dir(state.path().join("scan-coverage"))
                .map(|d| d.count())
                .unwrap_or(0)
                == 0
        );
        server.abort();
    }
}

#[cfg(test)]
mod saved_link_refresh {
    use super::*;

    /// A review saved with HyperEVM's old `hyper:` link is handed back
    /// with `hyper-evm:`, a queue link stays a queue link, and the reviewed
    /// file is untouched.
    #[test]
    fn a_saved_hyper_link_is_handed_back_with_hyper_evm() {
        let safe: Address = "0x00000000000000000000000000000000000000a1"
            .parse()
            .unwrap();
        let old = format!(
            "https://app.safe.global/apps/open?safe=hyper:{}&appUrl=https%3A%2F%2Fapps-portal.safe.global%2Ftx-builder",
            safe.to_checksum(None)
        );
        // One reviewed call, carried identically in the export file.
        let call = ShownCall {
            to: Address::repeat_byte(2),
            data: "0x1234".into(),
            value: U256::ZERO,
        };
        let tx = serde_json::json!({"chainId":"999","transactions":[
            {"to": format!("{:?}", call.to), "value":"0", "data": call.data}],"meta":{"name":"Saved"}});
        let binding = Binding {
            machine: "hyper".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe,
            module: Address::repeat_byte(2),
            rootfile: "r".into(),
            file_hash: B256::ZERO,
            root: B256::ZERO,
            from_block: 0,
            previous: None,
            finalized: false,
            settings: None,
            kind: ReviewKind::Root,
            preimage: BatchPreimage {
                safe,
                chain_id: 999,
                nonce: 0,
                calls: vec![call],
                value_route: false,
            },
        };
        // A saved artifact that passes the re-check: its reviewed
        // identity is this binding's, digest included, and its export file
        // is the one it saved.
        let digest = crate::onboard::batch_show::digest(&binding.preimage).unwrap();
        let body = serde_json::json!({
            "reviewed_batch": {"safe":"hyper","expected_safe":safe,"expected_chain_id":999,
                "safe_tx_hash":digest},
            "primary_action": {"label":"Review and execute setup","url":old,"owner_export_url":old,
                "navigation":"n","completion":"c"},
            "tx_builder_json": tx,
        });
        let prior = SavedArtifact {
            binding,
            body: body.to_string(),
            tx_builder_json: tx.to_string(),
        };
        let id = ReviewedBatchStatusArgs {
            safe: "hyper".into(),
            expected_safe: safe,
            expected_chain_id: 999,
            safe_tx_hash: digest,
        };
        assert!(
            validate_saved_artifact(&prior, &id).is_ok(),
            "the fixture is a valid saved artifact"
        );
        let data = review_exists_data(&prior, &id);
        for key in ["url", "owner_export_url"] {
            let url = data["primary_action"][key].as_str().unwrap();
            assert!(
                url.starts_with("https://app.safe.global/apps/open?safe=hyper-evm:"),
                "{key}: {url}"
            );
        }
        assert_eq!(data["primary_action"]["navigation"], "n");
        assert_eq!(
            data["tx_builder_json"], tx,
            "the reviewed file is untouched"
        );
        let queue = refreshed_safe_links(
            &serde_json::json!({"url": format!("https://app.safe.global/transactions/queue?safe=hyper:{safe}")}),
            "hyperevm",
            safe,
        );
        assert!(
            queue["url"]
                .as_str()
                .unwrap()
                .starts_with("https://app.safe.global/transactions/queue?safe=hyper-evm:")
        );
    }

    /// A mock that answers only the settled-block tags, after `delay_ms`,
    /// counting how often it was asked.
    async fn settled_rpc(
        head: u64,
        delay_ms: u64,
    ) -> (
        String,
        tokio::task::JoinHandle<()>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use axum::{Json, Router, routing::post};
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let app = Router::new().route(
            "/",
            post(move |Json(request): Json<serde_json::Value>| {
                let counted = counted.clone();
                async move {
                    // The settled-tag reads are counted; a block asked for by
                    // number (the voters' cross-check) answers that block.
                    let asked = request["params"][0]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let number = u64::from_str_radix(asked.trim_start_matches("0x"), 16)
                        .ok()
                        .filter(|_| asked.starts_with("0x"));
                    if number.is_none() {
                        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    let mut block =
                        alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                    block.header.inner.number = number.unwrap_or(head);
                    Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],
                        "result":serde_json::to_value(block).unwrap()}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    crate::onboard::rpc_stub_tests_support::answering_batches(app),
                )
                .await
                .unwrap()
            }),
            calls,
        )
    }

    /// Two endpoints that each take 600 ms are read at the same time, and a read that overruns its
    /// budget gives "not known" in about the budget, never a number. The voters then cross-check the
    /// lowest block, also at the same time, so the read is two round trips (about 1200 ms here),
    /// not one per endpoint per step.
    #[tokio::test]
    async fn the_settled_ceiling_is_read_at_once_and_within_a_budget() {
        let (a, sa, _) = settled_rpc(90, 600).await;
        let (b, sb, _) = settled_rpc(80, 600).await;
        let endpoints = [a, b];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let started = std::time::Instant::now();
        let ceiling = settled_ceiling_within(
            &provider,
            &endpoints,
            100,
            std::time::Duration::from_secs(5),
        )
        .await;
        let at_once = started.elapsed();
        assert_eq!(ceiling, Some(80));
        assert!(
            at_once < std::time::Duration::from_millis(1700),
            "{at_once:?}"
        );

        let started = std::time::Instant::now();
        let ceiling = settled_ceiling_within(
            &provider,
            &endpoints,
            100,
            std::time::Duration::from_millis(200),
        )
        .await;
        let within = started.elapsed();
        assert_eq!(ceiling, None, "an unknown settled block is never a number");
        assert!(within < std::time::Duration::from_millis(500), "{within:?}");
        sa.abort();
        sb.abort();
    }

    /// Inside one status read each endpoint is asked for its settled
    /// block once, however many checks need the ceiling; a later read asks
    /// again.
    #[tokio::test]
    async fn one_status_read_asks_each_endpoint_for_its_settled_block_once() {
        let (a, sa, calls_a) = settled_rpc(90, 0).await;
        let (b, sb, calls_b) = settled_rpc(80, 0).await;
        let endpoints = [a, b];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let both = with_settled_memo(async {
            let first = settled_ceiling(&provider, &endpoints, 100).await;
            let second = settled_ceiling(&provider, &endpoints, 100).await;
            (first, second)
        })
        .await;
        assert_eq!(both, (Some(80), Some(80)));
        let asked = |c: &std::sync::Arc<std::sync::atomic::AtomicUsize>| {
            c.load(std::sync::atomic::Ordering::SeqCst)
        };
        assert_eq!((asked(&calls_a), asked(&calls_b)), (1, 1));
        assert_eq!(settled_ceiling(&provider, &endpoints, 100).await, Some(80));
        assert_eq!(
            (asked(&calls_a), asked(&calls_b)),
            (2, 2),
            "not kept across reads"
        );
        sa.abort();
        sb.abort();
    }
}

/// A change that already ran is re-proven from its own receipt, not by
/// paging the Safe's history again.
#[cfg(test)]
mod ran_change_read {
    use super::tests::binding_for_tests;
    use super::*;

    /// What the counting endpoint does with a receipt read.
    #[derive(Clone, Copy, PartialEq)]
    enum Receipt {
        Ok,
        Fails,
        Missing,
        OtherBlock,
    }

    struct Chain {
        head: u64,
        nonce: u64,
        log: serde_json::Value,
        receipt: Receipt,
        /// Answer this many `eth_getLogs` asks with a JSON-RPC 429 first.
        rate_limited: usize,
        logs: usize,
        receipts: usize,
        spans: Vec<u64>,
    }

    type Shared = std::sync::Arc<std::sync::Mutex<Chain>>;

    async fn counting_rpc(chain: Shared) -> (String, tokio::task::JoinHandle<()>) {
        use axum::{Json, Router, routing::post};
        let app = Router::new().route("/", post(move |Json(request): Json<serde_json::Value>| {
            let chain = chain.clone();
            async move {
                let mut c = chain.lock().unwrap();
                let hex = |s: &serde_json::Value| u64::from_str_radix(s.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
                let at = hex(&c.log["blockNumber"]);
                let result = match request["method"].as_str().unwrap() {
                    "eth_call" => serde_json::json!(format!("0x{:064x}", c.nonce)),
                    "eth_blockNumber" => serde_json::json!(format!("0x{:x}", c.head)),
                    "eth_getLogs" => {
                        c.logs += 1;
                        let (from, to) = (hex(&request["params"][0]["fromBlock"]), hex(&request["params"][0]["toBlock"]));
                        c.spans.push(to - from + 1);
                        if c.rate_limited > 0 {
                            c.rate_limited -= 1;
                            return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],
                                "error":{"code":429,"message":"Too Many Requests"}}));
                        }
                        if (from..=to).contains(&at) { serde_json::json!([c.log]) } else { serde_json::json!([]) }
                    }
                    "eth_getTransactionReceipt" => {
                        c.receipts += 1;
                        let block_hash = match c.receipt {
                            Receipt::Fails => return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],
                                "error":{"code":-32000,"message":"isolated receipt failure"}})),
                            Receipt::Missing => return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":null})),
                            Receipt::OtherBlock => B256::repeat_byte(0x99),
                            Receipt::Ok => B256::repeat_byte(7),
                        };
                        let mut log = c.log.clone();
                        log["blockHash"] = serde_json::json!(block_hash);
                        serde_json::json!({
                            "type":"0x0","status":"0x1","cumulativeGasUsed":"0x5208","logs":[log],
                            "logsBloom":format!("0x{}", "00".repeat(256)),"transactionHash":B256::repeat_byte(8),
                            "transactionIndex":"0x0","blockHash":block_hash,"blockNumber":c.log["blockNumber"],
                            "gasUsed":"0x5208","effectiveGasPrice":"0x1","from":Address::repeat_byte(3),
                            "to":Address::repeat_byte(1),"contractAddress":null})
                    }
                    "eth_getBlockByNumber" => {
                        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                        block.header.inner.number = match request["params"][0].as_str() {
                            Some("safe") | Some("finalized") | Some("latest") => c.head,
                            Some(n) => u64::from_str_radix(n.trim_start_matches("0x"), 16).unwrap(),
                            None => c.head,
                        };
                        block.header.hash = B256::repeat_byte(7);
                        serde_json::to_value(block).unwrap()
                    }
                    other => panic!("unexpected RPC method {other}"),
                };
                Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        (
            url,
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    crate::onboard::rpc_stub_tests_support::answering_batches(app),
                )
                .await
                .unwrap()
            }),
        )
    }

    /// N full pages of the Safe's history before the block that ran it.
    const PAGES: u64 = 12;

    fn ran_chain(byte: u8) -> (Binding, Shared) {
        let mut b = binding_for_tests();
        b.safe = Address::repeat_byte(byte);
        b.preimage.safe = Address::repeat_byte(byte);
        let at = b.from_block + PAGES * LOG_PAGE_BLOCKS + 7;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let log = serde_json::json!({"address":b.preimage.safe,"topics":[keccak256("ExecutionSuccess(bytes32,uint256)")],
            "data":format!("{digest:?}{}", "00".repeat(32)),"blockHash":B256::repeat_byte(7),"blockNumber":format!("0x{at:x}"),
            "transactionHash":B256::repeat_byte(8),"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        let chain = std::sync::Arc::new(std::sync::Mutex::new(Chain {
            head: at + 100,
            nonce: b.preimage.nonce + 1,
            log,
            receipt: Receipt::Ok,
            rate_limited: 0,
            logs: 0,
            receipts: 0,
            spans: Vec::new(),
        }));
        (b, chain)
    }

    fn counts(c: &Shared) -> (usize, usize) {
        let mut c = c.lock().unwrap();
        let out = (c.logs, c.receipts);
        c.logs = 0;
        c.receipts = 0;
        out
    }

    /// The first read pages the history (at least
    /// N getLogs); the second makes no getLogs and one receipt read.
    #[tokio::test]
    async fn a_second_read_of_a_change_that_ran_is_one_receipt_read() {
        let (b, chain) = ran_chain(0xb1);
        let (url, server) = counting_rpc(chain.clone()).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let first = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(first.settled_success(), "{first:?}");
        let (logs, receipts) = counts(&chain);
        eprintln!("#313 first read: {logs} getLogs, {receipts} receipts");
        assert!(logs as u64 > PAGES, "{logs}");
        let second = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        let (logs, receipts) = counts(&chain);
        eprintln!("#313 second read: {logs} getLogs, {receipts} receipts");
        assert_eq!(second, first);
        assert_eq!((logs, receipts), (0, 1));
        server.abort();
    }

    /// A new process (nothing in memory) re-proves the run from the pointer
    /// kept under the state dir: no getLogs, one receipt read.
    #[tokio::test]
    async fn a_kept_pointer_answers_a_new_process_from_one_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        let (b, chain) = ran_chain(0xb2);
        let (url, server) = counting_rpc(chain.clone()).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let read = || {
            observe_owner_outcome_kept(
                Some(state),
                &provider,
                &endpoints,
                &b.preimage,
                b.from_block,
            )
        };
        let first = read().await.unwrap();
        assert!(first.settled_success(), "{first:?}");
        assert!(counts(&chain).0 as u64 > PAGES);
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        found().remove(&(b.preimage.safe, digest, b.from_block));
        let again = read().await.unwrap();
        assert_eq!(again, first);
        assert_eq!(counts(&chain), (0, 1));
        server.abort();
    }

    /// Only a definite mismatch (a receipt in another block, a
    /// reorg) drops the pointer and reads the history again. A receipt read
    /// that fails keeps it and says "could not check" for this read, without
    /// paging; a receipt the endpoint does not have keeps it and reads the
    /// history for this read only. None of them is ever "ran" from the
    /// record alone.
    #[tokio::test]
    async fn only_a_mismatching_receipt_drops_the_pointer() {
        for (byte, mode) in [
            (0xb3u8, Receipt::Fails),
            (0xb7, Receipt::Missing),
            (0xb4, Receipt::OtherBlock),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let (b, chain) = ran_chain(byte);
            let (url, server) = counting_rpc(chain.clone()).await;
            let endpoints = [url];
            let provider =
                crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
            let read = || {
                observe_owner_outcome_kept(
                    Some(tmp.path()),
                    &provider,
                    &endpoints,
                    &b.preimage,
                    b.from_block,
                )
            };
            assert!(read().await.unwrap().settled_success());
            counts(&chain);
            chain.lock().unwrap().receipt = mode;
            let after = read().await;
            let (logs, receipts) = counts(&chain);
            assert!(
                after.as_ref().map_or(true, |o| !o.confirmed()),
                "never ran from the record alone: {after:?}"
            );
            let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
            let key = (b.preimage.safe, digest, b.from_block);
            let kept = found().contains_key(&key) && pointer_path(tmp.path(), key).is_file();
            match mode {
                Receipt::Fails => {
                    assert!(
                        matches!(after, Ok(Observed::Unknown { .. })),
                        "a failed read says it could not check: {after:?}"
                    );
                    assert_eq!((logs, receipts), (0, 1), "no paging on a failed read");
                    assert!(kept, "a failed read keeps the pointer");
                }
                Receipt::Missing => {
                    assert!(logs as u64 > PAGES, "history read this time: {logs}");
                    assert!(kept, "a missing receipt keeps the pointer");
                }
                _ => {
                    assert!(logs as u64 > PAGES, "scanned again: {logs}");
                    assert_eq!(receipts, 2, "pointer check, then the scan's own check");
                    assert!(!found().contains_key(&key));
                    assert!(!pointer_path(tmp.path(), key).exists());
                }
            }
            // The chain answers properly again: proven, pointer kept.
            chain.lock().unwrap().receipt = Receipt::Ok;
            assert!(read().await.unwrap().settled_success());
            assert!(pointer_path(tmp.path(), key).is_file());
            server.abort();
        }
    }

    /// With two endpoints (the default Base setup) the hedged
    /// transport wraps a JSON-RPC 429 in its own refusal; that is still a
    /// rate limit, so the page is asked again at the same size.
    #[tokio::test]
    async fn a_rate_limit_through_two_endpoints_retries_the_same_page() {
        let (b, one) = ran_chain(0xb8);
        let (head, nonce, log) = {
            let c = one.lock().unwrap();
            (c.head, c.nonce, c.log.clone())
        };
        let two = std::sync::Arc::new(std::sync::Mutex::new(Chain {
            head,
            nonce,
            log,
            receipt: Receipt::Ok,
            rate_limited: 1,
            logs: 0,
            receipts: 0,
            spans: Vec::new(),
        }));
        one.lock().unwrap().rate_limited = 1;
        let (a, s1) = counting_rpc(one.clone()).await;
        let (c, s2) = counting_rpc(two.clone()).await;
        let endpoints = [a, c];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(observed.settled_success(), "{observed:?}");
        for chain in [&one, &two] {
            let spans = chain.lock().unwrap().spans.clone();
            assert!(
                spans.iter().all(|s| *s == LOG_PAGE_BLOCKS || *s == 108),
                "no page shrank: {spans:?}"
            );
        }
        s1.abort();
        s2.abort();
    }

    /// A refusal that names a range or a result count is a range
    /// limit, not a rate limit, even with a "retry" code.
    #[test]
    fn a_range_refusal_is_not_a_rate_limit() {
        let resp = |code: i64, message: &str| {
            alloy::transports::TransportError::ErrorResp(alloy::rpc::json_rpc::ErrorPayload {
                code,
                message: message.to_string().into(),
                data: None,
            })
        };
        let wrapped = |said: &str| {
            alloy::transports::TransportErrorKind::custom(crate::chain::hedge::CannotAnswer {
                method: "eth_getLogs".into(),
                refusals: vec![
                    (String::new(), "a".into(), said.into()),
                    (
                        String::new(),
                        "b".into(),
                        "JSON-RPC 429: Too Many Requests".into(),
                    ),
                ],
            })
        };
        assert!(logs_rate_limited(&resp(429, "Too Many Requests")));
        assert!(!logs_rate_limited(&resp(
            -32005,
            "query returned more than 10000 results"
        )));
        assert!(logs_rate_limited(&wrapped(
            "JSON-RPC 429: Too Many Requests"
        )));
        assert!(logs_rate_limited(&wrapped(
            "JSON-RPC -32016: rate limit exceeded"
        )));
        assert!(!logs_rate_limited(&wrapped(
            "JSON-RPC -32005: block range too large"
        )));
        assert!(!logs_rate_limited(&wrapped(
            "JSON-RPC -32601: method not found"
        )));
    }

    /// A rate limit asks the same page again instead of halving it.
    #[tokio::test]
    async fn a_rate_limit_retries_the_same_page() {
        let (b, chain) = ran_chain(0xb5);
        chain.lock().unwrap().rate_limited = 1;
        let (url, server) = counting_rpc(chain.clone()).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(observed.settled_success(), "{observed:?}");
        let spans = chain.lock().unwrap().spans.clone();
        assert!(
            spans[..spans.len() - 1]
                .iter()
                .all(|s| *s == LOG_PAGE_BLOCKS),
            "no page shrank: {spans:?}"
        );
        assert_eq!(spans.len() as u64, PAGES + 1 + 1);
        // Refused twice in a row: the page is halved.
        let (b, chain) = ran_chain(0xb6);
        chain.lock().unwrap().rate_limited = 2;
        let (url, s2) = counting_rpc(chain.clone()).await;
        let endpoints = [url];
        let provider = crate::chain::provider_from_endpoints(&endpoints, "isolated test").unwrap();
        let observed = observe_owner_outcome(&provider, &endpoints, &b.preimage, b.from_block)
            .await
            .unwrap();
        assert!(observed.settled_success(), "{observed:?}");
        let spans = chain.lock().unwrap().spans.clone();
        assert_eq!(
            &spans[..3],
            &[LOG_PAGE_BLOCKS, LOG_PAGE_BLOCKS, LOG_PAGE_BLOCKS / 2]
        );
        server.abort();
        s2.abort();
    }

    /// An endpoint with a settled block
    /// whose hashes come from `salt` (two endpoints on the same chain share
    /// it; a different salt is a different chain at the same height).
    #[derive(Clone)]
    struct Voter {
        head: u64,
        safe: u64,
        salt: u8,
        nonce: u64,
        log: serde_json::Value,
        /// Answers the settled tags (`false`: does not vote).
        tags: bool,
        /// Has the execution in its chain (`false`: no log, no receipt, and
        /// its block at that height is its own).
        executed: bool,
        /// Answers everything but the settled tags this late (so another
        /// endpoint wins the hedged reads).
        slow_ms: u64,
    }

    async fn voter_rpc(v: Voter) -> (String, tokio::task::JoinHandle<()>) {
        use axum::{Json, Router, routing::post};
        let app = Router::new().route("/", post(move |Json(request): Json<serde_json::Value>| {
            let v = v.clone();
            async move {
                let hex = |s: &serde_json::Value| u64::from_str_radix(s.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
                let at = hex(&v.log["blockNumber"]);
                let tag = matches!(request["params"][0].as_str(), Some("safe" | "finalized"));
                if !tag {
                    tokio::time::sleep(std::time::Duration::from_millis(v.slow_ms)).await;
                }
                let hash = |n: u64| if n == at && v.executed { B256::repeat_byte(7) } else { keccak256(format!("{}:{n}", v.salt)) };
                let result = match request["method"].as_str().unwrap() {
                    "eth_call" => {
                        let pinned = request["params"].get(1).and_then(|b| b.as_str())
                            .and_then(|b| u64::from_str_radix(b.trim_start_matches("0x"), 16).ok());
                        let nonce = if pinned.is_some_and(|b| b < at) { v.nonce - 1 } else { v.nonce };
                        serde_json::json!(format!("0x{nonce:064x}"))
                    }
                    "eth_blockNumber" => serde_json::json!(format!("0x{:x}", v.head)),
                    "eth_getLogs" => {
                        let (from, to) = (hex(&request["params"][0]["fromBlock"]), hex(&request["params"][0]["toBlock"]));
                        if v.executed && (from..=to).contains(&at) { serde_json::json!([v.log]) } else { serde_json::json!([]) }
                    }
                    "eth_getTransactionReceipt" if !v.executed => serde_json::Value::Null,
                    "eth_getTransactionReceipt" => serde_json::json!({
                        "type":"0x0","status":"0x1","cumulativeGasUsed":"0x5208","logs":[v.log],
                        "logsBloom":format!("0x{}", "00".repeat(256)),"transactionHash":B256::repeat_byte(8),
                        "transactionIndex":"0x0","blockHash":B256::repeat_byte(7),"blockNumber":v.log["blockNumber"],
                        "gasUsed":"0x5208","effectiveGasPrice":"0x1","from":Address::repeat_byte(3),
                        "to":Address::repeat_byte(1),"contractAddress":null}),
                    "eth_getBlockByNumber" => {
                        let n = match request["params"][0].as_str().unwrap() {
                            "safe" | "finalized" if !v.tags => {
                                return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":null}));
                            }
                            "safe" | "finalized" => v.safe,
                            "latest" => v.head,
                            n => u64::from_str_radix(n.trim_start_matches("0x"), 16).unwrap(),
                        };
                        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                        block.header.inner.number = n;
                        block.header.hash = hash(n);
                        serde_json::to_value(block).unwrap()
                    }
                    other => panic!("unexpected RPC method {other}"),
                };
                Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    crate::onboard::rpc_stub_tests_support::answering_batches(app),
                )
                .await
                .unwrap()
            }),
        )
    }

    /// An endpoint that answers every request with HTTP 429.
    async fn always_busy() -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    "Too Many Requests",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
        )
    }

    /// One case of the voting rule: these endpoints (`Some(voter)` or a
    /// busy one), read once; whether the "ran" mark is written, and why not.
    async fn ran_mark_with(
        byte: u8,
        endpoints: Vec<Option<(u64, u8)>>,
        public: &[usize],
    ) -> (bool, Option<&'static str>) {
        let mut b = binding_for_tests();
        b.safe = Address::repeat_byte(byte);
        b.preimage.safe = Address::repeat_byte(byte);
        let at = b.from_block + 50;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let log = serde_json::json!({"address":b.preimage.safe,"topics":[keccak256("ExecutionSuccess(bytes32,uint256)")],
            "data":format!("{digest:?}{}", "00".repeat(32)),"blockHash":B256::repeat_byte(7),"blockNumber":format!("0x{at:x}"),
            "transactionHash":B256::repeat_byte(8),"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        let mut urls = Vec::new();
        let mut servers = Vec::new();
        for e in endpoints {
            let (url, server) = match e {
                Some((safe, salt)) => {
                    voter_rpc(Voter {
                        head: b.from_block + 200,
                        safe: b.from_block + safe,
                        salt,
                        nonce: b.preimage.nonce + 1,
                        log: log.clone(),
                        tags: true,
                        executed: true,
                        slow_ms: 0,
                    })
                    .await
                }
                None => always_busy().await,
            };
            urls.push(url);
            servers.push(server);
        }
        for i in public {
            crate::kit_chain::PUBLIC_FOR_TESTS
                .lock()
                .unwrap()
                .push(urls[*i].clone());
        }
        let provider = crate::chain::provider_from_endpoints(&urls, "isolated test").unwrap();
        let (observed, why) = with_settled_memo(async {
            let observed = observe_owner_outcome(&provider, &urls, &b.preimage, b.from_block)
                .await
                .unwrap();
            (observed, settled_why(&provider, &urls).await)
        })
        .await;
        assert!(observed.confirmed(), "it ran either way: {observed:?}");
        for s in servers {
            s.abort();
        }
        (observed.settled_success(), why)
    }

    #[tokio::test]
    async fn three_endpoints_one_always_busy_marks_ran() {
        let got = ran_mark_with(0xc1, vec![Some((150, 1)), Some((140, 1)), None], &[]).await;
        assert_eq!(got, (true, None));
    }

    #[tokio::test]
    async fn two_agreeing_endpoints_mark_ran() {
        let got = ran_mark_with(0xc2, vec![Some((150, 1)), Some((120, 1))], &[]).await;
        assert_eq!(got, (true, None));
    }

    #[tokio::test]
    async fn only_one_public_default_answering_stays_settling_and_says_why() {
        let got = ran_mark_with(0xc3, vec![Some((150, 1)), None], &[0]).await;
        assert_eq!(got, (false, Some(SETTLED_ONLY_ONE_PUBLIC)));
        assert!(SETTLED_ONLY_ONE_PUBLIC.contains("Add a second connection or your own"));
    }

    #[tokio::test]
    async fn only_one_private_connection_answering_marks_ran() {
        let got = ran_mark_with(0xc4, vec![Some((150, 1)), None], &[]).await;
        assert_eq!(got, (true, None));
    }

    #[tokio::test]
    async fn two_disagreeing_endpoints_do_not_mark_ran() {
        let got = ran_mark_with(0xc5, vec![Some((150, 1)), Some((120, 2))], &[]).await;
        assert_eq!(got, (false, Some(SETTLED_DISAGREE)));
    }

    /// With a partial vote, an endpoint that
    /// did not vote never supplies the evidence judged against the voters'
    /// ceiling. Here it claims the execution (its own receipt, log and block
    /// hash at that height) while the only voter's chain has a different
    /// block there and no such receipt: the change is never marked ran.
    #[tokio::test]
    async fn a_non_voting_endpoint_cannot_make_a_change_settled() {
        let mut b = binding_for_tests();
        b.safe = Address::repeat_byte(0xc6);
        b.preimage.safe = Address::repeat_byte(0xc6);
        let at = b.from_block + 50;
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let log = serde_json::json!({"address":b.preimage.safe,"topics":[keccak256("ExecutionSuccess(bytes32,uint256)")],
            "data":format!("{digest:?}{}", "00".repeat(32)),"blockHash":B256::repeat_byte(7),"blockNumber":format!("0x{at:x}"),
            "transactionHash":B256::repeat_byte(8),"transactionIndex":"0x0","logIndex":"0x0","removed":false});
        let voter = Voter {
            head: b.from_block + 200,
            safe: b.from_block + 150,
            salt: 1,
            nonce: b.preimage.nonce + 1,
            log: log.clone(),
            tags: true,
            executed: false,
            slow_ms: 300,
        };
        let liar = Voter {
            salt: 9,
            tags: false,
            executed: true,
            slow_ms: 0,
            ..voter.clone()
        };
        let (a, s1) = voter_rpc(voter).await;
        let (x, s2) = voter_rpc(liar).await;
        let urls = [a, x];
        let provider = crate::chain::provider_from_endpoints(&urls, "isolated test").unwrap();
        let vote = settled_vote(&provider, &urls).await;
        assert_eq!(vote.voters, vec![0], "only the first voted");
        assert!(vote.block.is_some(), "a private voter alone counts");
        for _ in 0..3 {
            let got = observe_owner_outcome(&provider, &urls, &b.preimage, b.from_block).await;
            // The hedged reads take the non-voter's answers: it ran there.
            assert!(
                got.as_ref().is_ok_and(|o| o.confirmed()),
                "the non-voter's claim is what the hedged read sees: {got:?}"
            );
            assert!(
                !got.as_ref().is_ok_and(|o| o.settled_success()),
                "never settled on the non-voter's word: {got:?}"
            );
            assert!(
                !got.as_ref().is_ok_and(|o| matches!(o, Observed::NeverRan)),
                "and never 'never ran' either: {got:?}"
            );
        }
        let moved = settled_nonce_moved(&provider, &urls, &b.preimage).await;
        assert!(moved.is_some(), "the pinned read comes from the voter");
        s1.abort();
        s2.abort();
    }

    #[test]
    fn orbit_public_defaults_are_recognised_and_owner_urls_are_not() {
        assert!(crate::kit_chain::is_public_default(
            "https://base-rpc.publicnode.com/"
        ));
        assert!(crate::kit_chain::is_public_default(
            "https://mainnet.base.org"
        ));
        assert!(
            crate::kit_chain::is_public_default("https://base.drpc.org"),
            "a retired default is still Orbit's, not the owner's"
        );
        assert!(!crate::kit_chain::is_public_default(
            "https://base-mainnet.g.alchemy.com/v2/owner-key"
        ));
    }
}

#[cfg(test)]
mod settled_each_tests {
    use super::settled_each;
    use crate::onboard::rpc_stub_tests_support as rpc;
    use alloy::primitives::B256;

    /// Every connection gives its own settled block, in the order of the list.
    #[tokio::test]
    async fn every_connection_is_asked_for_its_own_settled_block() {
        let urls = [
            rpc::serve(rpc::state(100, 0x11)).await,
            rpc::serve(rpc::state(200, 0x22)).await,
        ];
        let p = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
        assert_eq!(
            settled_each(&p, &urls, None).await,
            [
                Some((100, B256::repeat_byte(0x11))),
                Some((200, B256::repeat_byte(0x22))),
            ]
        );
    }
}
