//! A connected wallet that isn't set up with Orbit: the total doesn't include it. Whether it holds
//! anything is looked at now and then beside the poll, so the total can say what it misses.

use alloy::{
    primitives::{Address, U256},
    providers::{DynProvider, Provider},
    rpc::types::TransactionRequest,
    sol_types::SolCall,
};
use serde::Serialize;

use crate::{
    chain::module::IERC20,
    onboard::reference_reads::{MULTICALL3, batch_answers, batch_calldata, eth_balance_read},
    settings::MachineConfig,
};

/// How long one look counts. Each look is one request, plus two to Hyperliquid on HyperEVM.
const LOOK_EVERY_S: i64 = 6 * 3_600;
const LOOK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// What the wallet holds of the network's own coin and the tokens Orbit knows there. A token or a
/// position Orbit doesn't know isn't seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Holds {
    Something,
    /// Everything asked for was answered, and is zero. Not a promise that the wallet is empty.
    NothingFound,
    Unknown,
}

/// One look, for the wallet it was made at: a name can pass to another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub chain: String,
    pub safe: Address,
    pub at: i64,
    pub holds: Holds,
}

impl Look {
    fn is_of(&self, cfg: &MachineConfig) -> bool {
        self.chain == cfg.chain && self.safe == cfg.safe
    }
}

/// A wallet the total leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    /// Its name here, as `safe` is everywhere in the portfolio answer.
    pub safe: String,
    pub display_name: Option<String>,
    pub address: String,
    pub chain: String,
    pub reason: &'static str,
    pub holds: Holds,
}

impl LeftOut {
    pub fn not_set_up(
        name: &str,
        display_name: Option<String>,
        cfg: &MachineConfig,
        look: Option<&Look>,
    ) -> Self {
        Self {
            safe: name.to_owned(),
            display_name,
            address: format!("{:#x}", cfg.safe),
            chain: cfg.chain.clone(),
            reason: "not_set_up",
            holds: look
                .filter(|l| l.is_of(cfg))
                .map_or(Holds::Unknown, |l| l.holds),
        }
    }

    /// Whether a total without this wallet misses something, or may.
    pub fn leaves_a_gap(&self) -> bool {
        self.holds != Holds::NothingFound
    }

    /// The summary sentence for a wallet that leaves a gap.
    pub fn sentence(&self) -> String {
        let name = self.display_name.as_ref().unwrap_or(&self.safe);
        let holds = if self.holds == Holds::Something {
            "Orbit found funds in it."
        } else {
            "Orbit doesn't know yet whether it holds anything."
        };
        format!("{name} isn't set up with Orbit, so the total leaves it out. {holds}")
    }
}

/// Said instead of a total when every connected wallet is left out.
pub const NO_TOTAL: &str =
    "None of your connected wallets is set up with Orbit, so there is no total.";

/// Whether the wallet is looked at again. A look without an answer waits as long as any other, so
/// a connection that refuses isn't asked more often.
pub fn due(last: Option<&Look>, cfg: &MachineConfig, now: i64) -> bool {
    last.filter(|l| l.is_of(cfg))
        .is_none_or(|l| now < l.at || now - l.at >= LOOK_EVERY_S)
}

pub async fn look(provider: &DynProvider, cfg: &MachineConfig, now: i64) -> Look {
    let on_hyperevm = crate::chain::chain_id_for(&cfg.chain) == Some(999);
    let holds = tokio::time::timeout(LOOK_TIMEOUT, async {
        match on_network(provider, cfg).await {
            Holds::Something => Holds::Something,
            here if on_hyperevm => both(here, crate::reads::hypercore::holds(cfg.safe).await),
            here => here,
        }
    })
    .await
    .unwrap_or(Holds::Unknown);
    Look {
        chain: cfg.chain.clone(),
        safe: cfg.safe,
        at: now,
        holds,
    }
}

/// `there`: whether the Hyperliquid account holds anything, `None` when that wasn't answered.
fn both(here: Holds, there: Option<bool>) -> Holds {
    match (here, there) {
        (Holds::Something, _) | (_, Some(true)) => Holds::Something,
        (Holds::NothingFound, Some(false)) => Holds::NothingFound,
        _ => Holds::Unknown,
    }
}

async fn on_network(provider: &DynProvider, cfg: &MachineConfig) -> Holds {
    let tokens = crate::chain::chain_id_for(&cfg.chain)
        .map(crate::erc20_allowlist::known_tokens)
        .unwrap_or_default();
    let mut calls = vec![eth_balance_read(cfg.safe)];
    calls.extend(tokens.iter().map(|(token, _)| {
        let data = IERC20::balanceOfCall { account: cfg.safe }.abi_encode();
        (*token, data)
    }));
    let tx = TransactionRequest::default()
        .to(MULTICALL3)
        .input(batch_calldata(&calls).into());
    let Some(answers) = provider
        .call(tx)
        .await
        .ok()
        .and_then(|ret| batch_answers(&ret, calls.len()))
    else {
        return Holds::Unknown;
    };
    // Every answer is one uint256.
    let amounts: Vec<Option<U256>> = answers
        .iter()
        .map(|a| {
            a.as_ref()
                .filter(|b| b.len() == 32)
                .map(|b| U256::from_be_slice(b))
        })
        .collect();
    if amounts.iter().flatten().any(|v| !v.is_zero()) {
        Holds::Something
    } else if tokens.is_empty() || amounts.iter().any(Option::is_none) {
        Holds::Unknown
    } else {
        Holds::NothingFound
    }
}

#[cfg(test)]
#[path = "left_out_tests.rs"]
mod tests;
