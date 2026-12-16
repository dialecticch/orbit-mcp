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

use std::collections::{BTreeMap, BTreeSet};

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

/// Hyperliquid's side of the step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HyperliquidSide {
    /// The network is not HyperEVM: there is no Hyperliquid signer to remove.
    NotHyperEvm,
    /// HyperEVM, and Hyperliquid's list was read.
    Read(HyperliquidRead),
    /// HyperEVM, but the list could not be read. No step is prepared: without the list the step
    /// could leave a signer in place and still look complete.
    Unreadable,
}

/// Hyperliquid's list, on HyperEVM.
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
    pub hyperliquid: HyperliquidSide,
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
    /// Hyperliquid signers that stay and can still trade after the step: other wallets' names,
    /// unless the person chose to remove those too (a name Orbit can't remove itself stays here).
    pub hyperliquid_still_able: Vec<Signer>,
    /// Packages to offer "close positions first" for.
    pub close_first: Vec<String>,
}

/// Why no step is prepared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoStep {
    /// The module lists none of this computer's keys, and Hyperliquid lists no signer of
    /// Orbit's: there is nothing to remove.
    NothingToRemove {
        still_able: Vec<Key>,
        hyperliquid_still_able: Vec<Signer>,
    },
    /// HyperEVM, and Hyperliquid's list could not be read. Try again later.
    HyperliquidUnreadable,
    /// Hyperliquid lists a name for this install that one step can't remove (a name Hyperliquid
    /// accepts but the CoreWriter action can't carry, or more than eight names). The person
    /// removes it at Hyperliquid; nothing is prepared, so the screen never says the keys are gone.
    HyperliquidNameUnremovable {
        names: Vec<String>,
        removed: Vec<Key>,
    },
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

    let mut hyperliquid_names = Vec::new();
    let mut hyperliquid_still_able = Vec::new();
    match &inputs.hyperliquid {
        HyperliquidSide::NotHyperEvm => {}
        HyperliquidSide::Unreadable => return Err(NoStep::HyperliquidUnreadable),
        HyperliquidSide::Read(h) => {
            for signer in &h.listed {
                if signer.address == hl::REMOVED_AGENT {
                    continue;
                }
                if signer.address == h.own_agent
                    || (inputs.include_others && hl::valid_name(&signer.name))
                {
                    hyperliquid_names.push(signer.name.clone());
                } else {
                    hyperliquid_still_able.push(signer.clone());
                }
            }
        }
    }

    if removed.is_empty() && hyperliquid_names.is_empty() {
        return Err(NoStep::NothingToRemove {
            still_able,
            hyperliquid_still_able,
        });
    }

    let mut calls = if hyperliquid_names.is_empty() {
        Vec::new()
    } else {
        hl::removal_calls(&hyperliquid_names).map_err(|_| NoStep::HyperliquidNameUnremovable {
            names: hyperliquid_names.clone(),
            removed: removed.clone(),
        })?
    };
    calls.extend(removed.iter().map(|k| module_call(inputs.module, k)));

    Ok(Plan {
        calls,
        removed,
        still_able,
        hyperliquid_names,
        hyperliquid_still_able,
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
/// Hyperliquid lists now and the step removes. Anything else, or anything that changed since the
/// batch was built, is refused, and the step is reviewed again from the top.
/// Why a prepared step is not approved on the re-check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// A fresh plan has no step: show the matching message (nothing left, list unreadable,
    /// a name to remove at Hyperliquid), not a generic one.
    NoStep(NoStep),
    /// The prepared calls no longer match what the step should be.
    Mismatch(String),
}

impl From<String> for VerifyError {
    fn from(e: String) -> Self {
        VerifyError::Mismatch(e)
    }
}

impl From<&str> for VerifyError {
    fn from(e: &str) -> Self {
        VerifyError::Mismatch(e.to_string())
    }
}

pub fn verify(calls: &[ValueCall], fresh: &Inputs) -> Result<(), VerifyError> {
    let expected = plan(fresh).map_err(VerifyError::NoStep)?;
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
    /// Names the step removed that Hyperliquid still lists.
    pub hyperliquid_still_listed: Vec<String>,
    /// The step removed Hyperliquid names but the list could not be read again: show
    /// "checking Hyperliquid", never "removed".
    pub hyperliquid_unchecked: bool,
}

pub fn after_step(plan: &Plan, roles: &OnChainRoles, hyperliquid: &HyperliquidSide) -> AfterStep {
    let module_keys_gone = plan.removed.iter().all(|k| match k.role {
        Role::Operator => !roles.operators.contains(&k.address),
        Role::Guardian => !roles.guardians.contains(&k.address),
    });
    let (hyperliquid_still_listed, hyperliquid_unchecked) = match hyperliquid {
        HyperliquidSide::Read(h) => (
            h.listed
                .iter()
                .filter(|s| s.address != hl::REMOVED_AGENT)
                .map(|s| s.name.clone())
                .filter(|n| {
                    plan.hyperliquid_names
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(n))
                })
                .collect(),
            false,
        ),
        _ => (Vec::new(), !plan.hyperliquid_names.is_empty()),
    };
    AfterStep {
        module_keys_gone,
        hyperliquid_still_listed,
        hyperliquid_unchecked,
    }
}

/// Orders Orbit placed at Hyperliquid that are still on the book after the step.
///
/// The step does not cancel orders: an order a removed key placed can stay on the book until
/// it fills or is cancelled, and the owner screen lists it. `placed` is Orbit's record of the
/// orders it placed (market → order id → placement time), which keeps every order of every
/// stop generation, also of stops Orbit no longer tracks. `resting` is the order ids the
/// account's open-orders read returned. An order Orbit did not place is never listed.
pub fn orbit_orders_resting(
    placed: &BTreeMap<u32, BTreeMap<u64, u64>>,
    resting: &[u64],
) -> Vec<u64> {
    let ours: BTreeSet<u64> = placed.values().flat_map(|m| m.keys().copied()).collect();
    let mut out: Vec<u64> = resting
        .iter()
        .copied()
        .filter(|o| ours.contains(o))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
#[path = "stop_for_good_tests.rs"]
mod tests;
