//! Batch-tool steps for the module waits. All decisions are in `crate::setup::cooldowns`.
use crate::settings_consent::{self as consent, Snapshot};
use crate::setup::cooldowns;
use alloy::primitives::{Address, B256};
use rmcp::ErrorData as McpError;

/// A batch that allows a bridge recipient never allows one of
/// Orbit's own wallets. An unreadable wallet list refuses.
pub(crate) fn refuse_held_bridge_calls(
    settings: &crate::settings::Settings,
    live_operator: Option<Address>,
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
) -> Result<(), McpError> {
    crate::held_addresses::HeldAddresses::collect(settings, live_operator)
        .and_then(|held| crate::held_addresses::refuse_bridge_calls(&held, calls, module))
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))
}

/// The plain question a batch stops on when no wait has been chosen.
pub(crate) fn choice_refusal(chain: &str) -> McpError {
    McpError::invalid_params(
        cooldowns::QUESTION,
        Some(cooldowns::choice_needed_data(chain)),
    )
}

/// Record a choice passed through setup inputs or compose_root.
/// `None` leaves any earlier choice as it is.
pub(crate) fn record_choice(
    state: &std::path::Path,
    chain: &str,
    seconds: Option<u64>,
) -> Result<(), McpError> {
    let Some(seconds) = seconds else {
        return Ok(());
    };
    let chain_id = crate::chain::chain_id_for(chain)
        .ok_or_else(|| McpError::invalid_params("Unknown network", None))?;
    cooldowns::save(state, chain_id, seconds).map_err(|e| {
        McpError::invalid_params(
            crate::redact::scrub(&e),
            Some(cooldowns::choice_needed_data(chain)),
        )
    })
}

/// The settings review for a batch that sets the waits: the batch's own
/// setter values, shown beside the other settings its signature approves.
/// Recorded for the root, so the binding and the review read the same sealed
/// snapshot. Unchanged when the batch carries no setter or installs no root.
pub(crate) fn with_settings(
    state: &std::path::Path,
    machine: &str,
    chain: &str,
    snapshot: Option<Snapshot>,
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
    root: Option<B256>,
) -> Result<Option<Snapshot>, McpError> {
    let invalid =
        |e: crate::Error| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None);
    let planned = cooldowns::planned_waits(calls, module)
        .map_err(|why| McpError::invalid_params(why, None))?;
    match (planned, root) {
        (Some(planned), Some(root)) => {
            let chain_id = crate::chain::chain_id_for(chain);
            let origin = cooldowns::Origin::of(state, chain_id, &planned);
            let section = cooldowns::settings_section(&planned, origin);
            let sealed = consent::with_section(snapshot, root, section).map_err(invalid)?;
            consent::record_for_root(state, machine, &sealed).map_err(invalid)?;
            Ok(Some(sealed))
        }
        _ => Ok(snapshot),
    }
}

/// The settings review of a first batch that installs no root but sets
/// the waits. Not recorded for any root: such a batch binds none.
pub(crate) fn configuration_only_settings(
    state: &std::path::Path,
    chain: &str,
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
) -> Result<Option<Snapshot>, McpError> {
    let chain_id = crate::chain::chain_id_for(chain);
    let origin =
        |planned: &cooldowns::PlannedWaits| cooldowns::Origin::of(state, chain_id, planned);
    cooldowns::settings_only_snapshot(calls, module, None, origin)
        .transpose()
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))
}

/// Whether an update is the removal-only flow that never waits on the wait question.
/// The flow says so (`removal_flow`, set only by the Hyperliquid signer removal), and
/// the update must add nothing and remove something: a flag alone never exempts a change that adds leaves.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) fn removal_only(removal_flow: bool, args: &super::ComposeRootArgs) -> bool {
    removal_flow
        && args.add_packages.as_ref().is_none_or(Vec::is_empty)
        && args
            .remove_position_ids
            .as_ref()
            .is_some_and(|ids| !ids.is_empty())
}

/// The plain refusal for an unread wait on a live module.
pub(crate) fn unreadable_refusal(chain: &str) -> McpError {
    McpError::invalid_params(
        cooldowns::UNREADABLE_SENTENCE,
        Some(serde_json::json!({
            "code": cooldowns::UNREADABLE,
            "chain": chain,
            "next_action": "Try again when the network answers. Nothing was prepared.",
        })),
    )
}

/// Before a permissions update writes anything, stop it when the module's waits are 0
/// and no wait has been chosen, or when they cannot be read. First setup (live root 0)
/// asks in the setup batch instead. Each read is bounded by an existing deadline.
pub(crate) async fn preflight<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    settings: &crate::settings::Settings,
    cfg: &crate::settings::MachineConfig,
    provider: &P,
    live_root: B256,
    seconds: Option<u64>,
) -> Result<(), McpError> {
    if let Some(seconds) = seconds {
        cooldowns::validate(seconds).map_err(|e| {
            McpError::invalid_params(
                crate::redact::scrub(&e),
                Some(cooldowns::choice_needed_data(&cfg.chain)),
            )
        })?;
        return Ok(());
    }
    if live_root.is_zero() || cooldowns::chosen_seconds(&settings.state_dir(), &cfg.chain).is_some()
    {
        return Ok(());
    }
    let module = crate::chain::module::IMakinaXModule::new(cfg.module, provider);
    let read = async {
        let swap = module.swapCooldownDuration().call().await.ok()?;
        let instruction = module.instrCooldownDuration().call().await.ok()?;
        Some((swap, instruction))
    };
    match tokio::time::timeout(crate::onboard::first_swap::PROBE_DEADLINE, read).await {
        Ok(Some((swap, instruction))) if swap.is_zero() || instruction.is_zero() => {
            Err(choice_refusal(&cfg.chain))
        }
        Ok(Some(_)) => Ok(()),
        _ => Err(unreadable_refusal(&cfg.chain)),
    }
}

/// The wait a new network copies from the source Safe's module, read on chain within
/// the probe deadline. `None` when it can't be read, or when the two waits differ or
/// are not an offered choice.
pub(crate) async fn source_wait<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
) -> Option<u64> {
    read_source_wait(provider, module).await.ok().flatten()
}

/// [`source_wait`], telling a wait that couldn't be read (`Err`) from one that can't be copied.
async fn read_source_wait<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
) -> Result<Option<u64>, ()> {
    if module.is_zero() {
        return Ok(None);
    }
    let module = crate::chain::module::IMakinaXModule::new(module, provider);
    let read = async {
        let swap = module.swapCooldownDuration().call().await.ok()?;
        let instruction = module.instrCooldownDuration().call().await.ok()?;
        Some((u64::try_from(swap).ok()?, u64::try_from(instruction).ok()?))
    };
    let (swap, instruction) =
        tokio::time::timeout(crate::onboard::first_swap::PROBE_DEADLINE, read)
            .await
            .ok()
            .flatten()
            .ok_or(())?;
    Ok(cooldowns::copyable_wait(swap, instruction))
}

/// The pause before a source Safe's wait is read again: after a failed read, and after one that
/// can't be copied (two different waits), which only its owner changes.
const AGAIN_AFTER_FAILURE: std::time::Duration = std::time::Duration::from_secs(20);
const AGAIN_AFTER_ANSWER: std::time::Duration = std::time::Duration::from_secs(300);
/// The most a status answer waits for that read.
const LATER_READ: std::time::Duration = std::time::Duration::from_secs(4);

/// When the source's wait may be read again, per state folder and network.
type NextReads = std::collections::BTreeMap<(std::path::PathBuf, u64), std::time::Instant>;
static NEXT_READ: std::sync::Mutex<NextReads> = std::sync::Mutex::new(NextReads::new());

/// Reads the wait of the source Safe `from` again and saves it for `chain_id`, while none is saved
/// there. A wait chosen meanwhile stays. At most one read in [`AGAIN_AFTER_FAILURE`].
pub(crate) async fn copy_wait_later<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    state: &std::path::Path,
    chain_id: u64,
    source: &P,
    module: Address,
    from: cooldowns::CopiedFrom,
) {
    if cooldowns::load(state, chain_id).is_some() {
        return;
    }
    let key = (state.to_path_buf(), chain_id);
    let again = |after| {
        let mut next = NEXT_READ.lock().unwrap_or_else(|e| e.into_inner());
        next.insert(key.clone(), std::time::Instant::now() + after);
    };
    {
        let mut next = NEXT_READ.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        if next.get(&key).is_some_and(|at| now < *at) {
            return;
        }
        next.insert(key.clone(), now + AGAIN_AFTER_FAILURE);
    }
    match tokio::time::timeout(LATER_READ, read_source_wait(source, module)).await {
        Ok(Ok(Some(seconds))) => {
            if let Err(e) = cooldowns::save_unless_chosen(state, chain_id, seconds, Some(from)) {
                tracing::warn!(error = %e, "the copied wait could not be saved");
            }
        }
        Ok(Ok(None)) => again(AGAIN_AFTER_ANSWER),
        Ok(Err(())) | Err(_) => {}
    }
}

/// The cooldown stop for a planned batch, if any: an unread wait first, then
/// a missing choice. Immediate: neither waits on anything.
pub(crate) fn stop(plan: &crate::onboard::PlannedCalls, chain: &str) -> Option<McpError> {
    if plan.cooldown_unreadable {
        return Some(unreadable_refusal(chain));
    }
    plan.cooldown_choice_needed.then(|| choice_refusal(chain))
}

#[cfg(test)]
#[path = "cooldown_tools_tests.rs"]
mod tests;
