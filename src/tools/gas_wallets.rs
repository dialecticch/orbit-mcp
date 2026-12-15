//! The gas wallets beside a portfolio: the agent key and the protection key
//! on each network, with their native-coin balance and its dollar value.
//! Reads only; a wallet whose balance can't be read in time is left out.
use super::Service;
use crate::settings::MachineConfig;
use alloy::primitives::{Address, U256};
use alloy::providers::Provider;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Which key a gas wallet belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GasRole {
    Agent,
    Protection,
}

impl GasRole {
    fn as_str(self) -> &'static str {
        match self {
            GasRole::Agent => "agent",
            GasRole::Protection => "protection",
        }
    }
}

/// One gas wallet to read: its network (config key), address and role.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct GasWallet {
    pub(crate) chain: String,
    pub(crate) address: Address,
    pub(crate) role: GasRole,
}

/// The gas wallets of `cfgs`, each listed once per network, agent key first.
/// A missing or zero address has no row.
pub(crate) fn gas_wallets_of<'a>(
    cfgs: impl IntoIterator<Item = (&'a MachineConfig, Option<Address>, Option<Address>)>,
) -> Vec<GasWallet> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (cfg, agent, protection) in cfgs {
        let network = crate::chain::chain_id_for(&cfg.chain)
            .map(|id| id.to_string())
            .unwrap_or_else(|| crate::kit_chain::canonicalize(&cfg.chain));
        for (role, address) in [(GasRole::Agent, agent), (GasRole::Protection, protection)] {
            let Some(address) = address.filter(|a| !a.is_zero()) else {
                continue;
            };
            if seen.insert((network.clone(), address, role)) {
                out.push(GasWallet {
                    chain: cfg.chain.clone(),
                    address,
                    role,
                });
            }
        }
    }
    out
}

/// A native-coin amount in whole coins, trailing fraction zeros trimmed
/// (`12000000000000000` wei -> `"0.012"`).
pub(crate) fn native_amount(wei: U256) -> String {
    let text = alloy::primitives::utils::format_units(wei, 18).unwrap_or_else(|_| "0".into());
    if !text.contains('.') {
        return text;
    }
    let trimmed = text.trim_end_matches('0');
    trimmed.strip_suffix('.').unwrap_or(trimmed).to_string()
}

/// One gas wallet's row.
pub(crate) fn gas_wallet_row(wallet: &GasWallet, wei: U256, value: Option<String>) -> Value {
    json!({
        "chain": wallet.chain,
        "address": wallet.address,
        "role": wallet.role.as_str(),
        "native": {
            "symbol": crate::kit_chain::network_by_key(&wallet.chain).map(|n| n.native_symbol),
            "amount": native_amount(wei),
        },
        "value": value,
    })
}

impl Service {
    /// The gas wallets of these Safes' configs.
    pub(crate) fn gas_wallets_for<'a>(
        &self,
        cfgs: impl IntoIterator<Item = &'a MachineConfig>,
    ) -> Vec<GasWallet> {
        let state_dir = self.settings().state_dir();
        let signer = self.signer_operator();
        gas_wallets_of(cfgs.into_iter().map(|cfg| {
            (
                cfg,
                cfg.read_operator(signer),
                crate::settings::guardian_address_for(cfg, &state_dir).map(|g| g.address),
            )
        }))
    }

    /// Each wallet's row, all read at once within `bound`. A wallet whose
    /// balance isn't read in time is left out; a balance with no price has
    /// `value: null`.
    pub(crate) async fn gas_wallet_rows(
        &self,
        wallets: Vec<GasWallet>,
        bound: std::time::Duration,
    ) -> Vec<Value> {
        use futures::FutureExt;
        let providers = self.providers();
        // One price read per network, shared by its wallets and started only
        // when a wallet there holds something.
        let mut prices = std::collections::HashMap::new();
        for wallet in &wallets {
            prices.entry(wallet.chain.clone()).or_insert_with(|| {
                let chain = wallet.chain.clone();
                async move { self.native_price(&chain).await }
                    .boxed()
                    .shared()
            });
        }
        let reads = wallets.into_iter().map(|wallet| {
            let provider = providers.get(&wallet.chain).ok();
            let price = prices[&wallet.chain].clone();
            async move {
                let wei = provider?.get_balance(wallet.address).await.ok()?;
                let value = if wei.is_zero() {
                    Some("0.00".to_string())
                } else {
                    price
                        .await
                        .and_then(|p| super::operator_funding::usd_figure(wei, p))
                };
                Some(gas_wallet_row(&wallet, wei, value))
            }
        });
        let all = futures::future::join_all(
            reads.map(|read| async move { tokio::time::timeout(bound, read).await.ok().flatten() }),
        );
        all.await.into_iter().flatten().collect()
    }
}
