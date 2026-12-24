//! Withdraw a reviewed permission update the owner no longer wants.
//!
//! Only a mark is written, naming the exact batch: the update no longer shows as waiting, its
//! file is no longer offered and its open signing requests are closed. The binding, the saved
//! review and the rootfile stay as they are, because the owner may still hold the earlier file:
//! if that batch runs after all, it is finished like any other update. Nothing is sent and
//! nothing changes on chain.
//!
//! Refused when the batch is in the Safe app (it is rejected there), or when Orbit can't tell
//! whether it ran. Composing again, even the same change, takes the mark away.
use super::discard::{NonceState, in_safe_app, read_nonce_state, refuse};
use super::*;
use crate::tools::proposal_journal::Remote;

/// The owner's sentence after a withdrawal.
pub(crate) const UPDATE_WITHDRAWN: &str = "The permission update was withdrawn. Nothing was sent and nothing changed in your wallet. If you already have its file, don't approve it. If it's already in your Safe app, reject it there.";
/// The agent's instruction for a withdrawn update.
pub(crate) const UPDATE_WITHDRAWN_NEXT: &str = "The permission update prepared earlier was withdrawn, so nothing waits for the owner. If they want a change, compose_root again and hand them the new batch; never the withdrawn one.";

#[derive(Serialize, Deserialize)]
struct Mark {
    safe_tx_hash: B256,
}

fn mark_path(state: &Path, machine: &str) -> PathBuf {
    state
        .join("withdrawn-permission-updates")
        .join(format!("{}.json", hex::encode(machine)))
}

/// Whether this exact batch was withdrawn. A mark that can't be read withdraws nothing.
pub(crate) fn is_withdrawn(state: &Path, machine: &str, digest: B256) -> bool {
    std::fs::read(mark_path(state, machine))
        .ok()
        .and_then(|b| serde_json::from_slice::<Mark>(&b).ok())
        .is_some_and(|m| m.safe_tx_hash == digest)
}

/// Take the mark away: the update was prepared again.
pub(super) fn forget(state: &Path, machine: &str) -> Result<(), McpError> {
    match std::fs::remove_file(mark_path(state, machine)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(e)),
    }
}

/// The unfinished permission update bound for this Safe; `None` when what is bound is not one.
fn waiting_update(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
) -> Result<Option<(Binding, B256)>, McpError> {
    let Ok(bytes) = std::fs::read(binding_path(state, machine)) else {
        return Ok(None);
    };
    let Ok(binding) = serde_json::from_slice::<Binding>(&bytes) else {
        return Ok(None);
    };
    if binding.previous.is_none() || binding.kind != ReviewKind::Root || binding.finalized {
        return Ok(None);
    }
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| err("Unknown setup chain"))?;
    validate_identity(
        &binding, machine, &cfg.chain, chain_id, cfg.safe, cfg.module,
    )
    .map_err(|_| {
        refuse(
            "permission_update_mismatch",
            "The waiting permission update doesn't match this wallet, so Orbit left it as it is. Nothing was changed.",
        )
    })?;
    let digest = crate::onboard::batch_show::digest(&binding.preimage).map_err(err)?;
    Ok(Some((binding, digest)))
}

/// The local half. `nonce` and `remote` are what the caller read just now; callers hold the
/// setup mutation and send locks. `Ok(None)` when no permission update waits.
pub(crate) fn withdraw_update(
    state: &Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    nonce: NonceState,
    remote: Option<Remote>,
    presentations: &crate::onboard::headless::PresentationStore,
) -> Result<Option<B256>, McpError> {
    let Some((binding, digest)) = waiting_update(state, machine, cfg)? else {
        return Ok(None);
    };
    match nonce {
        NonceState::Waiting => {
            let attempt = crate::tools::proposal_journal::read_reviewed_attempt(
                state,
                &binding.preimage,
                digest,
            );
            if in_safe_app(&attempt, remote) {
                return Err(refuse(
                    "permission_update_in_safe_app",
                    "This permission update is already in your Safe app. To withdraw it, reject it there (your wallet asks for a signature to cancel it). Nothing was changed.",
                ));
            }
        }
        NonceState::CannotRun => {}
        NonceState::RanOrUnknown => {
            return Err(refuse(
                "permission_update_may_have_run",
                "Your wallet has approved a transaction since this permission update was prepared, and Orbit can't confirm it wasn't this one. Check your Safe app, then try again. Nothing was changed.",
            ));
        }
    }
    let path = mark_path(state, machine);
    std::fs::create_dir_all(path.parent().expect("mark path has a parent")).map_err(err)?;
    let mark = serde_json::to_vec(&Mark {
        safe_tx_hash: digest,
    })
    .map_err(err)?;
    crate::perms::write_private(&path, &mark).map_err(err)?;
    presentations.retire_digest(digest);
    Ok(Some(digest))
}

impl Service {
    /// A withdrawn update is not put in front of the owner again: composing it again is.
    pub(crate) fn refuse_withdrawn(&self, machine: &str, digest: B256) -> Result<(), McpError> {
        if is_withdrawn(&self.settings().state_dir(), machine, digest) {
            return Err(refuse("permission_update_withdrawn", UPDATE_WITHDRAWN_NEXT));
        }
        Ok(())
    }

    /// Whether the unfinished permission update prepared for this Safe was withdrawn.
    pub(crate) fn waiting_update_withdrawn(&self, machine: &str) -> bool {
        let state = self.settings().state_dir();
        self.machine_cfg(machine)
            .and_then(|cfg| waiting_update(&state, machine, &cfg))
            .is_ok_and(|w| w.is_some_and(|(_, digest)| is_withdrawn(&state, machine, digest)))
    }

    /// The permissions a withdrawn update left in force: the ones it would have replaced, when they
    /// are still live on chain. `None` without a withdrawn update, and once its batch ran after all.
    pub(crate) fn root_kept_by_withdrawal(
        &self,
        machine: &str,
        live_root: Option<B256>,
    ) -> Option<B256> {
        let live = live_root.filter(|r| *r != B256::ZERO)?;
        self.withdrawal_left(machine, live).then_some(live)
    }

    /// The same for a withdrawn first update: the Safe finished its setup without permissions, and
    /// still has none. Its own answer, so that a zero root never passes for permissions in force.
    pub(crate) fn no_permissions_kept_by_withdrawal(
        &self,
        machine: &str,
        live_root: Option<B256>,
    ) -> bool {
        live_root == Some(B256::ZERO) && self.withdrawal_left(machine, B256::ZERO)
    }

    /// Whether the bound update was withdrawn and would have replaced exactly `live`.
    fn withdrawal_left(&self, machine: &str, live: B256) -> bool {
        let state = self.settings().state_dir();
        let Ok(cfg) = self.machine_cfg(machine) else {
            return false;
        };
        let Ok(Some((binding, digest))) = waiting_update(&state, machine, &cfg) else {
            return false;
        };
        is_withdrawn(&state, machine, digest)
            && binding.root != live
            && binding.previous.is_some_and(|p| p.root == live)
    }

    /// Read the chain, then withdraw the waiting permission update. `Ok(None)`, with no chain
    /// read, when none waits. Callers hold the setup mutation and send locks.
    pub(crate) async fn withdraw_waiting_update(
        &self,
        machine: &str,
    ) -> Result<Option<B256>, McpError> {
        let cfg = self.machine_cfg(machine)?;
        let state = self.settings().state_dir();
        let Some((binding, digest)) = waiting_update(&state, machine, &cfg)? else {
            return Ok(None);
        };
        let nonce = read_nonce_state(&self.providers(), &cfg, &binding).await?;
        let remote = self
            .remote_of_unsure_attempt(&state, &binding, digest, nonce)
            .await;
        withdraw_update(&state, machine, &cfg, nonce, remote, self.presentations())
    }
}

#[cfg(test)]
#[path = "withdraw_tests.rs"]
mod tests;
