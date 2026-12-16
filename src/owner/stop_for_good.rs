//! Stop for good: one owner-approved Safe step that takes Orbit's keys off one network.
//!
//! The step removes this install's operator and guardian from the network's module and, on
//! HyperEVM, Orbit's Hyperliquid signer (CoreWriter action 9, the zero address under each name
//! Hyperliquid lists for it). After it runs, Orbit can't act there, can't pause there and can't
//! lift a pause there. The owner's own pause from the Safe stays: the Safe is always a guardian
//! and is never part of the step.
//!
//! Everything here is data. The caller reads the roles on chain at render time (the module has
//! no role getters, so its role events are folded and each address is confirmed with
//! `isOperator` / `isGuardian`) and Hyperliquid's `extraAgents` list; this module turns those
//! reads into the calls, and checks a batch against them before it is shown or approved.
//! Nothing here sends, signs or reads the network.

use std::collections::BTreeSet;

use alloy::{
    primitives::{Address, U256},
    sol_types::SolCall,
};
use serde::{Deserialize, Serialize};

use crate::{
    chain::module::IMakinaXModule,
    owner::hyperliquid_signer::{self as hl, Signer},
    owner_tx::ValueCall,
};

/// Which role a key holds on the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Operator,
    Guardian,
}

/// One key the module lists, and whether it is this install's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub address: Address,
    pub role: Role,
    /// This computer's key (the operator Orbit signs with, or its watchdog's guardian).
    pub own: bool,
}

/// What the module lists now, read on chain at render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnChainRoles {
    pub operators: BTreeSet<Address>,
    pub guardians: BTreeSet<Address>,
}

/// Hyperliquid's side, on HyperEVM only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HyperliquidRead {
    /// `extraAgents` for the Safe, as Hyperliquid lists it now.
    pub listed: Vec<Signer>,
    /// The agent address this install registered (its operator wallet).
    pub own_agent: Address,
}

/// Everything the plan is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub safe: Address,
    pub module: Address,
    pub own_operator: Option<Address>,
    pub own_guardian: Option<Address>,
    pub roles: OnChainRoles,
    /// The person chose to remove keys that aren't this computer's too. Off unless they ask.
    pub include_others: bool,
    pub hyperliquid: Option<HyperliquidRead>,
    /// Packages that still hold money. Shown as "close positions first"; never blocks.
    pub packages_with_money: Vec<String>,
}

/// The prepared step.
#[derive(Clone, Debug)]
pub struct Plan {
    /// In order: Hyperliquid removals, then operators, then guardians.
    pub calls: Vec<ValueCall>,
    /// The module keys the step removes.
    pub removed: Vec<Key>,
    /// Keys that stay and can still act after the step (never the Safe itself).
    pub still_able: Vec<Key>,
    /// The Hyperliquid names the step removes (empty off HyperEVM or when none is listed).
    pub hyperliquid_names: Vec<String>,
    /// Packages to offer "close positions first" for.
    pub close_first: Vec<String>,
}

/// Why no step is prepared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoStep {
    /// The module lists none of this computer's keys, and Hyperliquid lists no signer of
    /// Orbit's: there is nothing to remove.
    NothingToRemove { still_able: Vec<Key> },
}

/// Build the step from on-chain reads. The Safe address is never removed: the module keeps it as
/// a guardian for the owner's own pause, and refuses to remove it.
pub fn plan(inputs: &Inputs) -> Result<Plan, NoStep> {
    let own = |a: &Address, role: Role| match role {
        Role::Operator => inputs.own_operator == Some(*a),
        Role::Guardian => inputs.own_guardian == Some(*a),
    };
    let mut removed = Vec::new();
    let mut still_able = Vec::new();
    for (set, role) in [
        (&inputs.roles.operators, Role::Operator),
        (&inputs.roles.guardians, Role::Guardian),
    ] {
        for address in set {
            if *address == inputs.safe || address.is_zero() {
                continue;
            }
            let key = Key {
                address: *address,
                role,
                own: own(address, role),
            };
            if key.own || inputs.include_others {
                removed.push(key);
            } else {
                still_able.push(key);
            }
        }
    }

    let hyperliquid_names = inputs
        .hyperliquid
        .as_ref()
        .map(|h| hl::listed_names(&h.listed, h.own_agent))
        .unwrap_or_default();

    if removed.is_empty() && hyperliquid_names.is_empty() {
        return Err(NoStep::NothingToRemove { still_able });
    }

    let mut calls = if hyperliquid_names.is_empty() {
        Vec::new()
    } else {
        hl::removal_calls(&hyperliquid_names).map_err(|_| NoStep::NothingToRemove {
            still_able: still_able.clone(),
        })?
    };
    calls.extend(removed.iter().map(|k| module_call(inputs.module, k)));

    Ok(Plan {
        calls,
        removed,
        still_able,
        hyperliquid_names,
        close_first: inputs.packages_with_money.clone(),
    })
}

fn module_call(module: Address, key: &Key) -> ValueCall {
    let (data, summary) = match key.role {
        Role::Operator => (
            IMakinaXModule::removeOperatorCall {
                operator: key.address,
            }
            .abi_encode(),
            format!("removeOperator({})", key.address),
        ),
        Role::Guardian => (
            IMakinaXModule::removeGuardianCall {
                guardian: key.address,
            }
            .abi_encode(),
            format!("removeGuardian({})", key.address),
        ),
    };
    ValueCall {
        to: module,
        value: U256::ZERO,
        data,
        summary,
    }
}

/// Check a batch before it is shown or approved: it must be exactly a plan built from fresh
/// reads. Every call has value 0 and is either `removeOperator` / `removeGuardian` on the module
/// for a key the module lists now (never the Safe), or the CoreWriter removal for a name
/// Hyperliquid lists now for this install. Anything else, or anything that changed since the
/// batch was built, is refused, and the step is reviewed again from the top.
pub fn verify(calls: &[ValueCall], fresh: &Inputs) -> Result<(), String> {
    let expected = plan(fresh).map_err(|_| "nothing to remove any more".to_string())?;
    if calls.len() != expected.calls.len() {
        return Err("the step changed since it was prepared".into());
    }
    for (c, e) in calls.iter().zip(&expected.calls) {
        if !c.value.is_zero() {
            return Err("a call in the step carries value".into());
        }
        if c.to != e.to || c.data != e.data {
            return Err("the step changed since it was prepared".into());
        }
        if c.to == fresh.module {
            check_module_call(&c.data, fresh)?;
        } else if c.to != hl::CORE_WRITER {
            return Err("a call in the step goes somewhere else".into());
        }
    }
    if !expected.hyperliquid_names.is_empty() {
        let hl_calls: Vec<ValueCall> = calls
            .iter()
            .filter(|c| c.to == hl::CORE_WRITER)
            .cloned()
            .collect();
        hl::verify_removal(&hl_calls, &expected.hyperliquid_names)?;
    }
    Ok(())
}

fn check_module_call(data: &[u8], fresh: &Inputs) -> Result<(), String> {
    let (address, listed) = if let Ok(c) = IMakinaXModule::removeOperatorCall::abi_decode(data) {
        (c.operator, fresh.roles.operators.contains(&c.operator))
    } else if let Ok(c) = IMakinaXModule::removeGuardianCall::abi_decode(data) {
        (c.guardian, fresh.roles.guardians.contains(&c.guardian))
    } else {
        return Err("a module call in the step is not a key removal".into());
    };
    if address == fresh.safe {
        return Err("the step may not remove the Safe's own guardian".into());
    }
    if !listed {
        return Err("the step removes a key the module no longer lists".into());
    }
    Ok(())
}

/// After execution: is every key the step removed gone? `roles` and `listed` are read again on
/// chain and at Hyperliquid. CoreWriter runs later and can fail after the Safe transaction
/// succeeds, so a Hyperliquid name counts as removed only once `extraAgents` no longer lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfterStep {
    pub module_keys_gone: bool,
    /// Names Hyperliquid still lists for this install's agent.
    pub hyperliquid_still_listed: Vec<String>,
}

pub fn after_step(
    plan: &Plan,
    roles: &OnChainRoles,
    listed: Option<&HyperliquidRead>,
) -> AfterStep {
    let module_keys_gone = plan.removed.iter().all(|k| match k.role {
        Role::Operator => !roles.operators.contains(&k.address),
        Role::Guardian => !roles.guardians.contains(&k.address),
    });
    let hyperliquid_still_listed = listed
        .map(|h| {
            hl::listed_names(&h.listed, h.own_agent)
                .into_iter()
                .filter(|n| {
                    plan.hyperliquid_names
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(n))
                })
                .collect()
        })
        .unwrap_or_default();
    AfterStep {
        module_keys_gone,
        hyperliquid_still_listed,
    }
}

#[cfg(test)]
#[path = "stop_for_good_tests.rs"]
mod tests;
