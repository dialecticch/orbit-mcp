//! The NAV a policy decision divides by, recomputed at the action's facts
//! block from answers confirmed against Orbit's reference connection
//! ([`VerifiedFacts`]).
//!
//! The stored snapshot is read through the agent-configurable connection and
//! is never compared with a reference, so policy values exactly what the
//! snapshot values, by the same rules, but only from confirmed answers:
//!
//! - idle balances over the same scan universe (rootfile tokens, feed-route
//!   tokens, and the tokens the last snapshot read);
//! - the accounting batch (`accountForPositionBatch`, read from the operator);
//! - tracked receipt-token positions without an accounting instruction;
//! - in-flight bridge sends from Orbit's own ledger, priced at the block.
//!
//! Anything the snapshot would call unverifiable is unknown here too. A
//! difference between the two connections, a one-sided answer, or no
//! reference refuses the action earlier, in the action check itself, so a
//! connection can never turn a known NAV into an unknown one. Displays keep
//! the stored snapshot.
use alloy::{
    primitives::{Address, U256},
    sol_types::SolCall as _,
};
use std::sync::Mutex;

use crate::{
    indexer::IndexerStore,
    instructions::library::{ActionKind, InstructionLibrary},
    onboard::reference_rpc::{PositionValuesRead, VerifiedFacts},
    portfolio::Signed,
    settings::MachineConfig,
};

/// A tracked receipt-token position (no accounting instruction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracked {
    pub token: Address,
    pub is_debt: bool,
}

/// What the NAV is made of, from local state only (rootfile, config, the
/// feed-route inventory, the last snapshot's token list, the bridge ledger).
/// No chain value is in here: every amount and price comes from the facts.
#[derive(Debug, Clone, Default)]
pub struct NavInputs {
    /// The idle-balance scan universe.
    pub idle: Vec<Address>,
    /// `false` when the feed-route inventory could not be read (the snapshot
    /// calls NAV unverifiable then).
    pub idle_complete: bool,
    pub tracked: Vec<Tracked>,
    /// `isDebt` per accounting instruction, in batch order.
    pub accounting: Vec<bool>,
    /// The accounting batch read; `None` when there is no accounting position.
    pub batch: Option<PositionValuesRead>,
    /// In-flight sends the ledger would credit. Only those whose source
    /// receipt a reference confirmed ([`NavInputs::confirm_in_flight`]) count.
    /// `None` when the ledger could not be read or a send cannot be valued.
    pub in_flight: Option<Vec<InFlightSend>>,
}

/// One bridge send the ledger lists as in flight, as Orbit recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightSend {
    pub token: Address,
    pub amount: U256,
    pub source_tx: Option<String>,
    pub sent_block: Option<u64>,
    /// The route's bridge contract, from local configuration only.
    pub entry: Option<BridgeEntry>,
    /// The Across fill deadline the ledger recorded.
    pub fill_deadline_unix: Option<i64>,
    /// Set only by [`NavInputs::confirm_in_flight`].
    pub confirmed: bool,
}

impl NavInputs {
    /// Gather the inputs for `machine`. `operator` is the `from` of the
    /// accounting batch (the snapshot's own `read_operator`).
    pub fn gather(
        store: &Mutex<IndexerStore>,
        machine: &str,
        cfg: &MachineConfig,
        lib: &InstructionLibrary,
        operator: Option<Address>,
        settings: &crate::settings::Settings,
    ) -> Self {
        let mut ignored = Vec::new();
        let (acct_actions, _) = super::accounting_batch(lib, &mut ignored);
        let accounting: Vec<bool> = acct_actions.iter().map(|(_, i)| i.isDebt).collect();
        let batch = (!acct_actions.is_empty()).then(|| {
            let insts: Vec<_> = acct_actions.iter().map(|(_, i)| i.clone()).collect();
            let group_ids: Vec<U256> = insts.iter().map(|i| i.groupId).collect();
            PositionValuesRead {
                caller: operator,
                data: crate::chain::module::IMakinaXModule::accountForPositionBatchCall {
                    instructions: insts,
                    groupIds: group_ids,
                }
                .abi_encode(),
            }
        });

        let tracked = cfg
            .tracked_positions
            .iter()
            .filter(|(pid, _)| {
                !lib.iter().any(|a| {
                    a.kind == ActionKind::Accounting
                        && a.instruction.position_id.to_string() == **pid
                })
            })
            .map(|(_, tp)| Tracked {
                token: tp.token,
                is_debt: tp.is_debt,
            })
            .collect();

        let rootfile: std::collections::BTreeSet<Address> =
            crate::reads::balances::registered_tokens(lib)
                .into_iter()
                .collect();
        let (feed, idle_complete, saved) = {
            let guard = store.lock().unwrap();
            let (feed, complete) = match guard.feed_registered_tokens(machine) {
                Ok(v) => (v.iter().filter_map(|a| a.parse().ok()).collect(), true),
                Err(_) => (Default::default(), false),
            };
            let saved = guard
                .latest_snapshot(machine)
                .ok()
                .flatten()
                .map(|row| {
                    crate::onboard::reference_rpc::tokens_from_balances_json(&row.balances_json)
                })
                .unwrap_or_default();
            (feed, complete, saved)
        };
        let mut idle: Vec<Address> = crate::reads::balances::scan_universe(&rootfile, &feed)
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        for t in saved {
            if !idle.contains(&t) {
                idle.push(t);
            }
        }

        Self {
            idle,
            idle_complete,
            tracked,
            accounting,
            batch,
            in_flight: in_flight(store, machine, settings),
        }
    }

    /// Every token whose balance, decimals and price the NAV reads: the
    /// action check must confirm all of them.
    pub fn tokens(&self) -> Vec<Address> {
        let mut out: Vec<Address> = self
            .idle
            .iter()
            .copied()
            .chain(self.tracked.iter().map(|t| t.token))
            .chain(self.in_flight.iter().flatten().map(|s| s.token))
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

impl NavInputs {
    /// The source transactions of the sends in flight; the references are
    /// asked about exactly these.
    pub fn in_flight_hashes(&self) -> Vec<alloy::primitives::B256> {
        self.in_flight
            .iter()
            .flatten()
            .filter_map(|s| s.source_tx.as_deref()?.parse().ok())
            .collect()
    }

    /// An in-flight send counts toward the NAV only when
    /// `reference` returns its source receipt, and that receipt:
    /// - succeeded, in the block the ledger recorded (a send without a
    ///   recorded block never counts), at or before the facts block `at`;
    /// - moves exactly the recorded amount of the recorded token out of
    ///   `safe`, to the `module` or straight to the route's bridge contract;
    /// - shows that amount entering the route's bridge contract, as Orbit
    ///   knows it locally ([`BridgeEntry`]): a `Transfer` of the token to the
    ///   Across spoke pool, or a `DepositForBurn` of it by the CCTP token
    ///   messenger.
    ///
    /// An Across send also needs the spoke pool's deposit event in the same
    /// receipt, whose fill deadline must equal the ledger's; it is no longer
    /// credited once the facts block's time (read on the reference) is past
    /// that deadline plus the resolver's `TIMEOUT_GRACE_S`: it may have been
    /// refunded to the Safe, and only the agent's connection would say so.
    ///
    /// A CCTP send has no deadline. It is credited for `ESCALATE_AFTER_S` after its own
    /// block, both times read on the reference, and not once its message was received
    /// ([`crate::bridges::RECEIVED_MINT_UNREAD`]).
    ///
    /// Each log confirms one send only: two ledger rows pointing at the same
    /// receipt need two distinct pairs of logs. The ledger's block came from
    /// the agent's connection, so a send that connection invented (the tokens
    /// still idle in the Safe) would otherwise be counted twice. A send that
    /// does not check out is not counted (the NAV can only shrink); a
    /// reference that cannot be asked refuses.
    pub async fn confirm_in_flight(
        &mut self,
        reference: &crate::chain::RootProvider,
        safe: Address,
        module: Address,
        at: u64,
    ) -> Result<(), String> {
        use alloy::providers::Provider as _;
        let Some(sends) = self.in_flight.as_mut() else {
            return Ok(());
        };
        let mut used: std::collections::BTreeSet<(alloy::primitives::B256, u64)> =
            Default::default();
        // The facts block's time, read on the reference once.
        let mut facts_time: Option<u64> = None;
        for send in sends.iter_mut() {
            send.confirmed = false;
            let (Some(hash), Some(sent_block), Some(entry)) = (
                send.source_tx
                    .as_deref()
                    .and_then(|h| h.parse::<alloy::primitives::B256>().ok()),
                send.sent_block,
                send.entry,
            ) else {
                continue;
            };
            let receipt = tokio::time::timeout(
                std::time::Duration::from_secs(
                    crate::onboard::reference_rpc::REFERENCE_READ_TIMEOUT_S,
                ),
                reference.get_transaction_receipt(hash),
            )
            .await
            .map_err(|_| crate::onboard::reference_rpc::receipt_unconfirmed())?
            .map_err(|_| crate::onboard::reference_rpc::receipt_unconfirmed())?;
            let Some(receipt) = receipt else {
                continue;
            };
            if !receipt.status() || receipt.block_number != Some(sent_block) || sent_block > at {
                continue;
            }
            // Each log, keyed by (transaction, log index), confirms one send.
            let logs: Vec<_> = receipt
                .inner
                .logs()
                .iter()
                .filter_map(|l| Some(((hash, l.log_index?), l)))
                .filter(|(key, _)| !used.contains(key))
                .collect();
            let transfer = |l: &alloy::rpc::types::Log| {
                (l.address() == send.token)
                    .then(|| {
                        l.log_decode::<crate::chain::module::IERC20::Transfer>()
                            .ok()
                    })
                    .flatten()
                    .map(|t| t.inner.data)
                    .filter(|t| t.value == send.amount)
            };
            let bridge = match entry {
                BridgeEntry::Spoke(spoke) => spoke,
                BridgeEntry::CctpMessenger(messenger) => messenger,
            };
            let Some((out_key, out_to)) = logs.iter().find_map(|(key, l)| {
                transfer(l)
                    .filter(|t| t.from == safe && (t.to == module || t.to == bridge))
                    .map(|t| (*key, t.to))
            }) else {
                continue;
            };
            let entered = match entry {
                BridgeEntry::Spoke(spoke) if out_to == spoke => Some(out_key),
                BridgeEntry::Spoke(spoke) => logs.iter().find_map(|(key, l)| {
                    transfer(l)
                        .filter(|t| t.to == spoke && t.from == module)
                        .map(|_| *key)
                }),
                BridgeEntry::CctpMessenger(messenger) => logs.iter().find_map(|(key, l)| {
                    (l.address() == messenger)
                        .then(|| {
                            <crate::bridges::cctp_discover::DepositForBurn as alloy::sol_types::SolEvent>::decode_log(&l.inner).ok()
                        })
                        .flatten()
                        .filter(|e| e.burnToken == send.token && e.amount == send.amount)
                        .map(|_| *key)
                }),
            };
            let Some(in_key) = entered else {
                continue;
            };
            // An Across deposit carries its own fill deadline. It is
            // taken from the deposit event the shipped spoke pool emitted in
            // this receipt (never the ledger's copy, which came through the
            // agent's connection), must equal the ledger's, and the send stops
            // counting once the facts block's time, read on the reference, is
            // past it plus the resolver's grace: a refund to the Safe would
            // show only through the agent's connection.
            let mut deposit_key = None;
            if let BridgeEntry::Spoke(spoke) = entry {
                // Bound to this send: this token and amount, deposited by the
                // Safe or the module. The event next to the transfer into the
                // spoke pool wins; otherwise exactly one may match.
                let matches: Vec<((alloy::primitives::B256, u64), i64)> = logs
                    .iter()
                    .filter(|(_, l)| l.address() == spoke)
                    .filter_map(|(key, l)| Some((*key, across_deposit(l)?)))
                    .filter(|(_, d)| {
                        d.input_token == send.token
                            && d.input_amount == send.amount
                            && (d.depositor == safe || d.depositor == module)
                    })
                    .map(|(key, d)| (key, d.fill_deadline_unix))
                    .collect();
                let adjacent: Vec<_> = matches
                    .iter()
                    .filter(|(key, _)| key.1.abs_diff(in_key.1) == 1)
                    .collect();
                let chosen = match (adjacent.as_slice(), matches.as_slice()) {
                    ([one], _) => Some(**one),
                    ([], [one]) => Some(*one),
                    _ => None,
                };
                let Some((key, deadline)) = chosen else {
                    continue;
                };
                if send.fill_deadline_unix != Some(deadline) {
                    continue;
                }
                let now = match facts_time {
                    Some(t) => t,
                    None => *facts_time.insert(block_time(reference, at).await?),
                };
                if i64::try_from(now).unwrap_or(i64::MAX)
                    > deadline.saturating_add(crate::bridges::resolve::TIMEOUT_GRACE_S)
                {
                    continue;
                }
                deposit_key = Some(key);
            } else {
                // A CCTP burn carries no deadline: it counts for the time a transfer is
                // expected to take, measured between its own block and the facts block.
                let now = match facts_time {
                    Some(t) => t,
                    None => *facts_time.insert(block_time(reference, at).await?),
                };
                let sent = block_time(reference, sent_block).await?;
                if now.saturating_sub(sent)
                    > crate::bridges::cctp_claim::ESCALATE_AFTER_S.unsigned_abs()
                {
                    continue;
                }
            }
            used.insert(out_key);
            used.insert(in_key);
            used.extend(deposit_key);
            send.confirmed = true;
        }
        Ok(())
    }
}

/// A block's time, read on `reference`. One that cannot be read refuses (retryable).
async fn block_time(reference: &crate::chain::RootProvider, number: u64) -> Result<u64, String> {
    use alloy::providers::Provider as _;
    tokio::time::timeout(
        std::time::Duration::from_secs(crate::onboard::reference_rpc::REFERENCE_READ_TIMEOUT_S),
        reference.get_block_by_number(number.into()),
    )
    .await
    .ok()
    .and_then(|r| r.ok().flatten())
    .map(|b| b.header.timestamp)
    .ok_or_else(crate::onboard::reference_rpc::receipt_unconfirmed)
}

/// An Across deposit event, as far as the in-flight credit binds it to a
/// send.
struct AcrossDeposit {
    input_token: Address,
    input_amount: U256,
    depositor: Address,
    fill_deadline_unix: i64,
}

alloy::sol! {
    // The spoke pool's deposit events, both generations (makinax
    // `bridges::across`), decoded here with the fields a send is bound by.
    event V3FundsDeposited(
        address inputToken, address outputToken,
        uint256 inputAmount, uint256 outputAmount,
        uint256 indexed destinationChainId, uint32 indexed depositId,
        uint32 quoteTimestamp, uint32 fillDeadline, uint32 exclusivityDeadline,
        address indexed depositor, address recipient, address exclusiveRelayer,
        bytes message
    );
    event FundsDeposited(
        bytes32 inputToken, bytes32 outputToken,
        uint256 inputAmount, uint256 outputAmount,
        uint256 indexed destinationChainId, uint256 indexed depositId,
        uint32 quoteTimestamp, uint32 fillDeadline, uint32 exclusivityDeadline,
        bytes32 indexed depositor, bytes32 recipient, bytes32 exclusiveRelayer,
        bytes message
    );
}

/// An address carried as a bytes32 (Across V4): only when the upper 12 bytes
/// are zero.
fn word_address(w: alloy::primitives::B256) -> Option<Address> {
    w[..12]
        .iter()
        .all(|b| *b == 0)
        .then(|| Address::from_word(w))
}

fn across_deposit(l: &alloy::rpc::types::Log) -> Option<AcrossDeposit> {
    if let Ok(ev) = l.log_decode::<V3FundsDeposited>() {
        let d = ev.inner.data;
        return Some(AcrossDeposit {
            input_token: d.inputToken,
            input_amount: d.inputAmount,
            depositor: d.depositor,
            fill_deadline_unix: i64::from(d.fillDeadline),
        });
    }
    let d = l.log_decode::<FundsDeposited>().ok()?.inner.data;
    Some(AcrossDeposit {
        input_token: word_address(d.inputToken)?,
        input_amount: d.inputAmount,
        depositor: word_address(d.depositor)?,
        fill_deadline_unix: i64::from(d.fillDeadline),
    })
}

/// Where a send's tokens enter its bridge, from Orbit's own configuration
/// (the shipped Across spoke pool, the curator-signed CCTP
/// deployment captured with the send), never from a network answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeEntry {
    Spoke(Address),
    CctpMessenger(Address),
}

impl BridgeEntry {
    /// `None` when the route's bridge contract cannot be told locally; such a
    /// send is never counted.
    fn of(
        settings: &crate::settings::Settings,
        machine: &str,
        p: &crate::bridges::PendingBridge,
    ) -> Option<Self> {
        match crate::bridges::BridgeKind::from_id(p.bridge_id)? {
            // The shipped spoke pool only, never a config override: the credit
            // trusts nothing the agent can edit.
            crate::bridges::BridgeKind::AcrossV4 => {
                let id = crate::chain::chain_id_for(&p.source_chain)?;
                crate::bridges::across::SPOKE_POOLS
                    .iter()
                    .find(|(chain, _)| *chain == id)
                    .and_then(|(_, a)| a.parse::<Address>().ok())
                    .map(Self::Spoke)
            }
            crate::bridges::BridgeKind::CctpV2 => p
                .cctp_route
                .as_ref()
                .map(|r| r.source.token_messenger)
                .or_else(|| {
                    settings
                        .machines
                        .get(machine)
                        .and_then(|cfg| {
                            crate::bridges::metadata::route_for_machine(
                                settings,
                                machine,
                                &crate::bridges::selection::BridgeScope::cached(cfg),
                                p.dest_chain_id,
                            )
                            .ok()
                        })
                        .map(|r| r.source.token_messenger)
                })
                .map(Self::CctpMessenger),
            _ => None,
        }
    }
}

/// The in-flight credit's inputs, by the snapshot's rules: non-terminal sends
/// with proof they left the Safe; an unreadable ledger, or a credited send
/// whose amount or token cannot be read, makes it unknown.
fn in_flight(
    store: &Mutex<IndexerStore>,
    machine: &str,
    settings: &crate::settings::Settings,
) -> Option<Vec<InFlightSend>> {
    let (parsed, _, complete) = super::parsed_pending_bridges(store, machine);
    if !complete {
        return None;
    }
    let mut out = Vec::new();
    for (id, p) in parsed {
        if p.state.is_terminal()
            || (p.sent_block.is_none() && p.deposit_id.is_none())
            || crate::bridges::arrived_mint_unread(&p)
            || crate::bridges::found_later_may_have_arrived(&id, &p)
        {
            continue;
        }
        let amount = p.input_amount.parse::<U256>().ok()?;
        if amount.is_zero() {
            continue;
        }
        out.push(InFlightSend {
            token: p.input_token.parse::<Address>().ok()?,
            amount,
            source_tx: p.source_tx.clone(),
            sent_block: p.sent_block,
            entry: BridgeEntry::of(settings, machine, &p),
            fill_deadline_unix: p.fill_deadline_unix,
            confirmed: false,
        });
    }
    Some(out)
}

/// NAV in the accounting currency's raw units at the facts block, from
/// confirmed answers only. `None` exactly where the snapshot would say
/// unverifiable: a holding that cannot be priced or scaled, an unreadable
/// balance, an incomplete accounting batch, an incomplete inventory.
pub fn nav_at(
    facts: &VerifiedFacts,
    module: Address,
    safe: Address,
    inputs: &NavInputs,
) -> Option<Signed> {
    if !inputs.idle_complete {
        return None;
    }
    let acct = facts.accounting(module)?;
    // The snapshot's own rule: identity for the accounting currency, else
    // amount × oracle price ÷ 10^decimals. A zero amount needs no price.
    let value = |token: Address, amount: U256| -> Option<U256> {
        if amount.is_zero() {
            return Some(U256::ZERO);
        }
        if token == acct {
            return Some(amount);
        }
        let decimals = facts.decimals(token)?;
        let price = facts.price(module, acct, token)?;
        amount
            .checked_mul(price)?
            .checked_div(U256::from(10u64).checked_pow(U256::from(decimals))?)
    };
    let mut credit = U256::ZERO;
    let mut debt = U256::ZERO;
    for &token in &inputs.idle {
        credit = credit.checked_add(value(token, facts.balance(token, safe)?)?)?;
    }
    for t in &inputs.tracked {
        let v = value(t.token, facts.balance(t.token, safe)?)?;
        if t.is_debt {
            debt = debt.checked_add(v)?;
        } else {
            credit = credit.checked_add(v)?;
        }
    }
    if let Some(batch) = &inputs.batch {
        let values = facts.position_values(module, &batch.data)?;
        if values.len() != inputs.accounting.len() {
            return None;
        }
        for (v, is_debt) in values.into_iter().zip(&inputs.accounting) {
            if *is_debt {
                debt = debt.checked_add(v)?;
            } else {
                credit = credit.checked_add(v)?;
            }
        }
    } else if !inputs.accounting.is_empty() {
        return None;
    }
    for send in inputs.in_flight.as_ref()?.iter().filter(|s| s.confirmed) {
        credit = credit.checked_add(value(send.token, send.amount)?)?;
    }
    Some(Signed::from_credit_debt(credit, debt))
}

#[cfg(test)]
#[path = "confirmed_nav_tests.rs"]
mod tests;
