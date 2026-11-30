//! Permission meaning decoded from the exact libraries used by composition.
//! Stored inside the sealed checkout; read views never consult current drafts.
use alloy::primitives::{Address, B256};
use serde::{Deserialize, Serialize};

use crate::instructions::{InstructionLibrary, operational};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Transfer {
    NativeFixed {
        recipient: Address,
        role: Option<String>,
        wrapped_token: Address,
        forwarder: Address,
        amount_base_units: String,
        /// Seconds the Safe makes this wallet wait between two top-ups; absent for a
        /// top-up with no wait (and in reviews stored before this field existed).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_interval_seconds: Option<u64>,
    },
    Erc20 {
        recipient: Address,
        token: Address,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    root: B256,
    transfers: Vec<Transfer>,
    /// Candidate transfers the exact blueprint decoder could not interpret.
    unverified_actions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    before: Snapshot,
    requested: Snapshot,
    native_symbol: Option<String>,
    gas_revision: Option<String>,
    erc20_revision: Option<String>,
}

fn snapshot(
    lib: &InstructionLibrary,
    chain_id: u64,
    operator: Option<Address>,
    guardian: Option<Address>,
) -> Snapshot {
    let native_selector = alloy::primitives::keccak256("unwrapAndSend(address,uint256)");
    let token_selector = alloy::primitives::keccak256("transfer(address,uint256)");
    let mut transfers = Vec::new();
    let mut unverified_actions = Vec::new();
    for action in lib.iter() {
        // A wait whose store or helpers are not the ones accepted on this network is not
        // shown as a wait: the instruction is listed for review instead.
        let fixed = operational::decode_fixed(action)
            .ok()
            .filter(|t| t.cooldown.as_ref().is_none_or(|c| c.pinned_on(chain_id)));
        let decoded = if let Some(t) = fixed {
            Some(Transfer::NativeFixed {
                min_interval_seconds: t.cooldown.as_ref().map(|c| c.interval),
                recipient: t.recipient,
                role: if operator == Some(t.recipient) {
                    Some("Operator".into())
                } else if guardian == Some(t.recipient) {
                    Some("Guardian".into())
                } else {
                    None
                },
                wrapped_token: t.wrapped_token,
                forwarder: t.forwarder,
                amount_base_units: t.amount.to_string(),
            })
        } else if let Ok(t) = operational::decode_erc20(action) {
            Some(Transfer::Erc20 {
                recipient: t.recipient,
                token: t.token,
            })
        } else {
            None
        };
        if let Some(transfer) = decoded {
            if !transfers.contains(&transfer) {
                transfers.push(transfer);
            }
        } else if action
            .instruction
            .commands
            .iter()
            .any(|c| c[..4] == native_selector[..4] || c[..4] == token_selector[..4])
        {
            unverified_actions.push(action.qualified_name.clone());
        }
    }
    Snapshot {
        root: lib.root(),
        transfers,
        unverified_actions,
    }
}

impl Review {
    pub fn capture(
        before: &InstructionLibrary,
        requested: &InstructionLibrary,
        chain_id: u64,
        operator: Option<Address>,
        guardian: Option<Address>,
        gas_revision: Option<String>,
        erc20_revision: Option<String>,
    ) -> Self {
        let native_symbol = crate::kit_chain::SUPPORTED
            .iter()
            .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
            .find(|c| c.chain_id == chain_id)
            .map(|c| c.native_symbol.into());
        Self {
            before: snapshot(before, chain_id, operator, guardian),
            requested: snapshot(requested, chain_id, operator, guardian),
            native_symbol,
            gas_revision,
            erc20_revision,
        }
    }

    pub fn matches_roots(&self, before: B256, requested: Option<B256>) -> bool {
        self.before.root == before && Some(self.requested.root) == requested
    }
}
