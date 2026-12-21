//! Read-only, Safe-scoped owner settings. On-chain owners/threshold and off-chain
//! proposer observations are separate truth domains. No edits or transactions.
use crate::{
    chain::module::{IMakinaXModule, ISafe},
    pipeline::PipelineCtx,
};
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use serde::Serialize;

#[derive(Serialize)]
pub struct Observation<T> {
    pub status: &'static str,
    pub value: Option<T>,
    pub reason: Option<&'static str>,
}
impl<T> Observation<T> {
    fn known(value: T) -> Self {
        Self {
            status: "observed",
            value: Some(value),
            reason: None,
        }
    }
    fn unknown(reason: &'static str) -> Self {
        Self {
            status: "unknown",
            value: None,
            reason: Some(reason),
        }
    }
}

#[derive(Serialize)]
pub struct RoleWallet {
    pub address: Option<Address>,
    pub registered: Observation<bool>,
    /// Native base units. Never label these as ETH on a non-ETH chain.
    pub native_balance_wei: Observation<String>,
}
impl RoleWallet {
    fn pending(address: Option<Address>) -> Self {
        let reason = if address.is_some() {
            "Chain status has not been verified"
        } else {
            "Wallet is not configured"
        };
        Self {
            address,
            registered: Observation::unknown(reason),
            native_balance_wei: Observation::unknown(reason),
        }
    }
}

#[derive(Serialize)]
pub struct ChainSnapshot {
    pub block: Option<u64>,
    pub owners: Observation<Vec<Address>>,
    pub threshold: Observation<u64>,
    pub module_enabled: Observation<bool>,
    pub operator: RoleWallet,
    pub guardian: RoleWallet,
}

#[derive(Serialize)]
pub struct SafeSettings {
    pub display_name: Option<String>,
    pub machine: String,
    pub kit_version: &'static str,
    pub chain: String,
    pub chain_id: Option<u64>,
    pub safe: Address,
    pub module: Address,
    pub safe_url: Option<String>,
    pub explorer_url: Option<String>,
    pub settings_url: Option<String>,
    pub native_symbol: Option<&'static str>,
    pub observed_at: String,
    pub onchain: ChainSnapshot,
    pub proposers: crate::onboard::proposer::DelegatePage,
    pub queried_delegator: Option<Address>,
    pub proposer_owner_check: &'static str,
    pub watchdog: Observation<bool>,
    /// "confirmed" when the wallets read now are the ones recorded for
    /// this Safe; "needs_confirmation" offers the one-click confirmation;
    /// "unknown" when the chain could not be read.
    pub owners_record: &'static str,
    /// The Safe was connected and Orbit can't confirm it is the user's: the page shows no address
    /// to copy.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ownership_not_confirmed: bool,
    /// DIA-3421: where this Safe's protection wallet is kept ("this_computer" or "another_device");
    /// `None` when it has none.
    pub guardian_kept: Option<crate::settings::GuardianKept>,
    /// DIA-3421: the last protection wallet move and whether the Safe has agreed to it; absent
    /// without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guardian_move: Option<serde_json::Value>,
}

fn valid_owners(owners: &[Address], threshold: U256) -> bool {
    !owners.is_empty()
        && owners.len() <= 1000
        && !owners.iter().any(|a| a.is_zero())
        && owners
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == owners.len()
        && threshold > U256::ZERO
        && threshold <= U256::from(owners.len())
}

async fn chain_snapshot(
    ctx: &PipelineCtx,
    chain: &str,
    safe: Address,
    module: Address,
    operator: Option<Address>,
    guardian: Option<Address>,
) -> ChainSnapshot {
    let mut snapshot = ChainSnapshot {
        block: None,
        owners: Observation::unknown("The wallets that control the Safe could not be verified"),
        threshold: Observation::unknown("Safe threshold could not be verified"),
        module_enabled: Observation::unknown("Module status could not be verified"),
        operator: RoleWallet::pending(operator),
        guardian: RoleWallet::pending(guardian),
    };
    let Ok(provider) = ctx.providers.get(chain) else {
        return snapshot;
    };
    let Some(expected) = crate::chain::chain_id_for(chain) else {
        return snapshot;
    };
    let read = async {
        if crate::chain::read_cache::chain_id(&provider).await.ok() != Some(expected) {
            return None;
        }
        let block = provider.get_block_number().await.ok()?;
        let wallet = ISafe::new(safe, provider);
        let owners_call = wallet.getOwners().block(block.into());
        let threshold_call = wallet.getThreshold().block(block.into());
        let enabled_call = wallet.isModuleEnabled(module).block(block.into());
        let (owners, threshold, enabled) = tokio::join!(
            owners_call.call(),
            threshold_call.call(),
            enabled_call.call()
        );
        Some((block, owners.ok(), threshold.ok(), enabled.ok()))
    };
    let Ok(Some((block, owners, threshold, enabled))) =
        tokio::time::timeout(std::time::Duration::from_secs(10), read).await
    else {
        return snapshot;
    };
    snapshot.block = Some(block);
    if let (Some(owners), Some(threshold)) = (owners, threshold)
        && valid_owners(&owners, threshold)
    {
        snapshot.owners = Observation::known(owners);
        snapshot.threshold = Observation::known(threshold.to::<u64>());
    }
    if let Some(enabled) = enabled {
        snapshot.module_enabled = Observation::known(enabled);
    }
    let contract = IMakinaXModule::new(module, provider);
    for (role, is_guardian) in [
        (&mut snapshot.operator, false),
        (&mut snapshot.guardian, true),
    ] {
        let Some(address) = role.address else {
            continue;
        };
        let read = async {
            let registered = if is_guardian {
                contract
                    .isGuardian(address)
                    .block(block.into())
                    .call()
                    .await
                    .ok()
            } else {
                contract
                    .isOperator(address)
                    .block(block.into())
                    .call()
                    .await
                    .ok()
            };
            let balance = provider
                .get_balance(address)
                .block_id(block.into())
                .await
                .ok();
            (registered, balance)
        };
        if let Ok((registered, balance)) =
            tokio::time::timeout(std::time::Duration::from_secs(5), read).await
        {
            if let Some(value) = registered {
                role.registered = Observation::known(value);
            }
            if let Some(value) = balance {
                role.native_balance_wei = Observation::known(value.to_string());
            }
        }
    }
    snapshot
}

/// Owner-route handler must authenticate and attach Cache-Control:no-store. Read
/// only the requested configured Safe, not every Safe on each settings refresh.
pub async fn overview(
    ctx: &PipelineCtx,
    machine: &str,
    proposer_offset: usize,
    queried_delegator: Option<Address>,
) -> Result<SafeSettings, &'static str> {
    let config = ctx
        .settings
        .machines
        .get(machine)
        .ok_or("Select a configured Safe")?;
    if config.safe.is_zero() {
        return Err("Complete Safe setup before opening its settings");
    }
    let chain_id = crate::chain::chain_id_for(&config.chain);
    let operator = config.read_operator(ctx.operator).filter(|a| !a.is_zero());
    let guardian = crate::settings::guardian_address_for(config, &ctx.settings.state_dir())
        .map(|resolved| resolved.address)
        .filter(|a| !a.is_zero());
    let watchdog = match (chain_id, guardian) {
        (Some(chain_id), Some(guardian)) => {
            let scope = crate::watchdog_runtime::Scope {
                chain_id,
                safe: config.safe,
                module: config.module,
                guardian,
            };
            if crate::watchdog_runtime::load(&ctx.settings.state_dir())
                .is_some_and(|cycle| cycle.matches(&scope, chrono::Utc::now().timestamp()))
            {
                Observation::known(true)
            } else {
                Observation::unknown("No recent healthy watchdog cycle verified for this Safe")
            }
        }
        _ => Observation::unknown("Watchdog scope is not configured"),
    };
    let client = crate::onboard::service_reads::Client::for_state(&ctx.settings.state_dir());
    let proposer_read = async {
        if queried_delegator.is_some() {
            return crate::onboard::proposer::DelegatePage::unknown(
                "Owner query pending",
                proposer_offset,
            );
        }
        match chain_id {
            Some(id) => {
                crate::onboard::proposer::delegate_page(&client, id, config.safe, proposer_offset)
                    .await
            }
            None => crate::onboard::proposer::DelegatePage::unknown(
                "Network identity is unavailable",
                proposer_offset,
            ),
        }
    };
    let (onchain, mut proposers) = tokio::join!(
        chain_snapshot(
            ctx,
            &config.chain,
            config.safe,
            config.module,
            operator,
            guardian
        ),
        proposer_read
    );
    if let Some(owner) = queried_delegator {
        if !onchain
            .owners
            .value
            .as_ref()
            .is_some_and(|owners| owners.contains(&owner))
        {
            return Err("Choose a verified current owner to inspect global registrations");
        }
        proposers = match chain_id {
            Some(id) => {
                crate::onboard::proposer::delegate_page_for_owner(
                    &client,
                    id,
                    config.safe,
                    owner,
                    proposer_offset,
                )
                .await
            }
            None => crate::onboard::proposer::DelegatePage::unknown(
                "Network identity is unavailable",
                proposer_offset,
            ),
        };
    }
    // A global delegation only applies through its current delegator. Do not
    // confidently display an ex-owner's service record as an active proposer.
    let proposer_owner_check = if let Some(owners) = &onchain.owners.value {
        proposers.rows.retain(|row| owners.contains(&row.delegator));
        "current_owners_verified"
    } else {
        "owner_membership_unknown"
    };
    let owners_record = super::owner_pin_gate::confirmation_status(
        ctx,
        machine,
        onchain.owners.value.as_deref().zip(onchain.threshold.value),
    );
    let guardian_move =
        crate::guardian_move::read_status(&ctx.settings, &ctx.providers, machine).await;
    Ok(SafeSettings {
        guardian_move,
        owners_record,
        ownership_not_confirmed: crate::onboard::connected_safe::not_confirmed(
            &ctx.settings,
            machine,
        ),
        guardian_kept: crate::settings::guardian_kept(config, &ctx.settings.state_dir()),
        machine: machine.into(),
        display_name: crate::safe_labels::get(&ctx.settings.state_dir(), config),
        kit_version: env!("CARGO_PKG_VERSION"),
        chain: config.chain.clone(),
        chain_id,
        safe: config.safe,
        module: config.module,
        safe_url: crate::kit_chain::safe_queue_url(&config.chain, config.safe),
        explorer_url: crate::kit_chain::contract_url(&config.chain, config.safe),
        settings_url: crate::kit_chain::proposer_settings_url(&config.chain, config.safe),
        native_symbol: crate::kit_chain::network_by_key(&config.chain).map(|n| n.native_symbol),
        observed_at: chrono::Utc::now().to_rfc3339(),
        onchain,
        proposers,
        proposer_owner_check,
        queried_delegator,
        watchdog,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;
    #[test]
    fn owner_threshold_consistency() {
        let a = address!("1111111111111111111111111111111111111111");
        let b = address!("2222222222222222222222222222222222222222");
        assert!(valid_owners(&[a, b], U256::from(2)));
        assert!(!valid_owners(&[a, a], U256::from(1)));
        assert!(!valid_owners(&[a], U256::ZERO));
        assert!(!valid_owners(&[a], U256::from(2)));
        assert!(!valid_owners(&[], U256::from(1)));
        assert!(!valid_owners(&[Address::ZERO], U256::from(1)));
    }
}
