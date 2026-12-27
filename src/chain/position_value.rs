//! A position's value just before a transaction, as the module itself values it.
//!
//! The loss check on a deposit or withdrawal compares the position's change in value with the
//! Safe's token flows. The "before" side must be the value immediately before the transaction: the
//! last value Orbit recorded includes every price move since, which would read as loss (or hide
//! one).
//!
//! Generic over the provider and free of pipeline types, so the pipeline and the watchdog read the
//! same number the same way.

use alloy::{
    eips::BlockId,
    network::Ethereum,
    primitives::{Address, U256},
    providers::Provider,
    sol_types::SolCall,
};

use crate::{
    chain::module::IMakinaXModule,
    error::{Error, Result},
};

/// What a `managePosition` call's own accounting instruction values.
#[derive(Clone)]
pub enum ManageAccounting {
    /// It values the same position the call manages (same position id, debt
    /// flag and group) — the only case a loss can be measured from.
    Matched(IMakinaXModule::Instruction),
    /// The call carries no accounting: nothing values the position.
    Empty,
    /// It values a different position than the one managed. A value read
    /// with it says nothing about the managed position.
    Mismatched { managed: U256, accounted: U256 },
}

impl std::fmt::Debug for ManageAccounting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Matched(a) => write!(f, "Matched(position {})", a.positionId),
            Self::Empty => write!(f, "Empty"),
            Self::Mismatched { managed, accounted } => {
                write!(f, "Mismatched(managed {managed}, accounted {accounted})")
            }
        }
    }
}

/// Classify the accounting instruction inside a `managePosition` call's
/// calldata against the management instruction it travels with. `None` when
/// the calldata is not a `managePosition` call.
pub fn manage_accounting(calldata: &[u8]) -> Option<ManageAccounting> {
    let call = IMakinaXModule::managePositionCall::abi_decode(calldata).ok()?;
    let (mgmt, acct) = (call.mgmt, call.acct);
    Some(if acct.commands.is_empty() {
        ManageAccounting::Empty
    } else if acct.positionId != mgmt.positionId
        || acct.isDebt != mgmt.isDebt
        || acct.groupId != mgmt.groupId
    {
        ManageAccounting::Mismatched {
            managed: mgmt.positionId,
            accounted: acct.positionId,
        }
    } else {
        ManageAccounting::Matched(acct)
    })
}

/// Whether `calldata` is a `managePosition` call in its one exact encoding: validated words and
/// nothing after them, byte for byte what encoding the decoded call gives back. Lenient decodings
/// (trailing bytes, dirty bits, a non-standard layout) could be read differently by the module, so
/// nothing read from them is trusted. `None` when it is not a `managePosition` call.
pub fn manage_call_is_exact(calldata: &[u8]) -> Option<bool> {
    IMakinaXModule::managePositionCall::abi_decode(calldata).ok()?;
    Some(
        IMakinaXModule::managePositionCall::abi_decode_validate(calldata)
            .is_ok_and(|call| call.abi_encode() == calldata),
    )
}

/// The contracts an exact, matched `managePosition` call's management instruction calls: the
/// targets of its weiroll `CALL` and `VALUECALL` commands, the only commands that can pay the Safe
/// from the target itself. Empty unless the calldata is one exact `managePosition` call whose
/// accounting is [`ManageAccounting::Matched`], and empty when a command cannot be decoded.
///
/// A claim ticket is valued by its issuer's payout only when the ticket's own contract is one of
/// these ([`safe_transfer_tokens`]). The management instruction's commands are part of its leaf,
/// which the module checks against the signed root, so the operator cannot add a target. Anything
/// else (a batch, an inexact or unmatched call, any other entry point) gets no issuers and stays
/// fail-closed.
pub fn redemption_issuers(calldata: &[u8]) -> Vec<Address> {
    if manage_call_is_exact(calldata) != Some(true)
        || !matches!(
            manage_accounting(calldata),
            Some(ManageAccounting::Matched(_))
        )
    {
        return Vec::new();
    }
    let Ok(call) = IMakinaXModule::managePositionCall::abi_decode(calldata) else {
        return Vec::new();
    };
    weiroll_call_targets(&call.mgmt.commands).unwrap_or_default()
}

/// The `CALL` and `VALUECALL` targets of weiroll `commands`, as the module's weiroll VM reads them:
/// each command word is selector (bytes 0..4), flags (byte 4), six input indices, output (byte 11)
/// and target (the low 20 bytes). The flags' low two bits are the call type (1 call, 2 static call,
/// 3 call with value; 0 is refused by the VM); flag `0x40` marks an extended command, whose indices
/// fill the NEXT word, which is skipped and never read as a command. `None` (fail closed) for a
/// call type the VM refuses or an extended command with no indices word after it.
fn weiroll_call_targets(commands: &[alloy::primitives::B256]) -> Option<Vec<Address>> {
    const CALL_TYPE: u8 = 0x03;
    const CALL: u8 = 0x01;
    const STATICCALL: u8 = 0x02;
    const VALUECALL: u8 = 0x03;
    const EXTENDED: u8 = 0x40;
    let mut targets = Vec::new();
    let mut words = commands.iter();
    while let Some(word) = words.next() {
        let flags = word[4];
        match flags & CALL_TYPE {
            CALL | VALUECALL => {
                let target = Address::from_slice(&word[12..]);
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
            STATICCALL => {}
            _ => return None,
        }
        if flags & EXTENDED != 0 {
            words.next()?;
        }
    }
    Some(targets)
}

/// The tokens whose Safe balance a `managePosition` call may move: the
/// management and accounting instructions' `affectedTokens`. Position tokens
/// (vault shares, receipt tokens) are not among them — their value is the
/// position's value, not a flow.
pub fn manage_affected_tokens(calldata: &[u8]) -> Option<Vec<Address>> {
    let call = IMakinaXModule::managePositionCall::abi_decode(calldata).ok()?;
    let mut tokens: Vec<Address> = call
        .mgmt
        .affectedTokens
        .into_iter()
        .chain(call.acct.affectedTokens)
        .collect();
    tokens.sort();
    tokens.dedup();
    Some(tokens)
}

/// The Safe's net token flows in an EXECUTED transaction, from its receipt's
/// ERC-20 `Transfer` logs, restricted to `tokens`: `(token, received, sent)`
/// per token, netted (a token both sent and received counts once, on the side
/// it ended on). Tokens with no net movement are left out. This is what
/// actually happened on chain, not a simulation's estimate.
pub fn safe_token_flows(
    logs: &[alloy::rpc::types::Log],
    safe: Address,
    tokens: &[Address],
) -> Vec<(Address, U256, U256)> {
    use crate::chain::module::IERC20;
    let mut net: std::collections::BTreeMap<Address, (U256, U256)> =
        std::collections::BTreeMap::new();
    for log in logs {
        if !tokens.contains(&log.address()) {
            continue;
        }
        let Ok(ev) = log.log_decode::<IERC20::Transfer>() else {
            continue;
        };
        let d = ev.inner.data;
        if d.from == d.to {
            continue;
        }
        let entry = net.entry(log.address()).or_default();
        if d.to == safe {
            entry.0 += d.value;
        } else if d.from == safe {
            entry.1 += d.value;
        }
    }
    net.into_iter()
        .filter_map(|(token, (received, sent))| {
            if received > sent {
                Some((token, received - sent, U256::ZERO))
            } else if sent > received {
                Some((token, U256::ZERO, sent - received))
            } else {
                None
            }
        })
        .collect()
}

/// The module's valuation of the position that `acct` accounts for, at the
/// end of block `tx_block − 1` — the state the transaction in `tx_block`
/// started from. `accountForPosition` is operator-gated and non-view, so it
/// is an `eth_call` from `operator`, pinned to that block. Needs the RPC to
/// serve that (recent) block's state; any failure is returned, never a guess.
pub async fn position_value_before<P: Provider<Ethereum>>(
    provider: &P,
    module: Address,
    operator: Address,
    acct: &IMakinaXModule::Instruction,
    tx_block: u64,
) -> Result<U256> {
    let at = tx_block.checked_sub(1).ok_or_else(|| {
        Error::InvalidParams("a transaction in block 0 has no earlier state".into())
    })?;
    position_value_at(provider, module, operator, acct, at)
        .await
        .map_err(|e| Error::Rpc(format!("accountForPosition at block {at}: {e}")))
}

/// The same read as [`position_value_before`], at the end of block `at`, keeping the transport's
/// own error so a caller can tell a node's answer (state unavailable, a revert) from a request that
/// never got one (a rate limit, a timeout).
pub async fn position_value_at<P: Provider<Ethereum>>(
    provider: &P,
    module: Address,
    operator: Address,
    acct: &IMakinaXModule::Instruction,
    at: u64,
) -> std::result::Result<U256, alloy::contract::Error> {
    IMakinaXModule::new(module, provider)
        .accountForPosition(acct.clone())
        .from(operator)
        .block(BlockId::number(at))
        .call()
        .await
}

/// The position tokens a `managePosition` call declares (vault shares,
/// receipt tokens): their balance IS the position's value, not a flow.
pub fn manage_position_tokens(calldata: &[u8]) -> Option<Vec<Address>> {
    let call = IMakinaXModule::managePositionCall::abi_decode(calldata).ok()?;
    let mut tokens: Vec<Address> = call
        .mgmt
        .positionTokens
        .into_iter()
        .chain(call.acct.positionTokens)
        .collect();
    tokens.sort();
    tokens.dedup();
    Some(tokens)
}

/// The native coin in balance lists ([`balances_around`], [`reconcile_flows`]).
pub const NATIVE: Address = Address::ZERO;

/// `holder`'s balance of each token, and of the native coin ([`NATIVE`]), at
/// the end of `tx_block − 1` and at the end of `tx_block`: what the block that
/// carried the transaction actually did to it. Any failed read is returned.
pub async fn balances_around<P: Provider<Ethereum>>(
    provider: &P,
    holder: Address,
    tokens: &[Address],
    tx_block: u64,
) -> Result<Vec<(Address, U256, U256)>> {
    use crate::chain::module::IERC20;
    let before_block = tx_block.checked_sub(1).ok_or_else(|| {
        Error::InvalidParams("a transaction in block 0 has no earlier state".into())
    })?;
    let mut out = Vec::with_capacity(tokens.len() + 1);
    let native = |b: u64| async move {
        provider
            .get_balance(holder)
            .block_id(BlockId::number(b))
            .await
            .map_err(|e| Error::Rpc(format!("native balance at block {b}: {e}")))
    };
    out.push((NATIVE, native(before_block).await?, native(tx_block).await?));
    for &token in tokens {
        let erc20 = IERC20::new(token, provider);
        let at = |b: u64| {
            let erc20 = &erc20;
            async move {
                erc20
                    .balanceOf(holder)
                    .block(BlockId::number(b))
                    .call()
                    .await
                    .map_err(|e| Error::Rpc(format!("balanceOf({token}) at block {b}: {e}")))
            }
        };
        out.push((token, at(before_block).await?, at(tx_block).await?));
    }
    Ok(out)
}

/// Cross-check receipt flows against what the balances did. Logs can be
/// incomplete (a token the call did not declare, the native coin) or false (a
/// token emitting a Transfer it did not make); balances cannot. For every
/// non-position token in `balances`: if the balance ended LOWER than the
/// counted flows explain — exact comparison, no tolerance — the drop is
/// returned as an error naming the token. Otherwise the counted (log) flows
/// stand: they are the conservative side, since a balance that rose more than
/// the logs say (accrual, an unrelated transfer in) is never counted as
/// received.
pub fn reconcile_flows(
    log_flows: &[(Address, U256, U256)],
    balances: &[(Address, U256, U256)],
    position_tokens: &[Address],
) -> std::result::Result<(), Address> {
    for &(token, before, after) in balances {
        if position_tokens.contains(&token) {
            continue;
        }
        let (received, sent) = log_flows
            .iter()
            .find(|(t, ..)| *t == token)
            .map(|&(_, r, s)| (r, s))
            .unwrap_or((U256::ZERO, U256::ZERO));
        // after − before < received − sent, without signed arithmetic.
        if after.saturating_add(sent) < before.saturating_add(received) {
            return Err(token);
        }
    }
    Ok(())
}

/// The Safe's net flows of `tokens` in every other transaction of the same block: the `Transfer`
/// logs of `logs` (a block's logs, see [`block_safe_transfers`]) not emitted by `tx`, netted as
/// [`safe_token_flows`] does. A balance read over a block sees every transaction in it; these
/// explain the part that was not the checked call. Every log must be attributable to its
/// transaction: `None` if any names none (or was removed), because such a log could be this
/// transaction's own and counting it again would explain away a real drop.
pub fn other_tx_flows(
    logs: &[alloy::rpc::types::Log],
    tx: alloy::primitives::B256,
    holder: Address,
    tokens: &[Address],
) -> Option<Vec<(Address, U256, U256)>> {
    if logs
        .iter()
        .any(|l| l.removed || l.transaction_hash.is_none())
    {
        return None;
    }
    let others: Vec<_> = logs
        .iter()
        .filter(|l| l.transaction_hash != Some(tx))
        .cloned()
        .collect();
    Some(safe_token_flows(&others, holder, tokens))
}

/// Every ERC-20 `Transfer` log of `tokens` to or from `holder` in the block
/// `block_hash` (pinned by hash, so a reorged block is never mixed in). Any
/// failed read is returned. No tokens, no read: an empty address list would
/// match every contract.
pub async fn block_safe_transfers<P: Provider<Ethereum>>(
    provider: &P,
    block_hash: alloy::primitives::B256,
    holder: Address,
    tokens: &[Address],
) -> Result<Vec<alloy::rpc::types::Log>> {
    use crate::chain::module::IERC20;
    use alloy::{rpc::types::Filter, sol_types::SolEvent};
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let base = Filter::new()
        .at_block_hash(block_hash)
        .address(tokens.to_vec())
        .event_signature(IERC20::Transfer::SIGNATURE_HASH);
    let mut logs = Vec::new();
    for filter in [base.clone().topic1(holder), base.topic2(holder)] {
        let got = provider
            .get_logs(&filter)
            .await
            .map_err(|e| Error::Rpc(format!("Transfer logs in block {block_hash}: {e}")))?;
        logs.extend(got);
    }
    // A log matching both filters (from == to == holder) is one log.
    logs.sort_by_key(|l| (l.transaction_index, l.log_index));
    logs.dedup_by_key(|l| (l.transaction_hash, l.log_index));
    Ok(logs)
}

/// What the block's balances did that no transfer explains: for every non-position entry of
/// `balances` (`(token, before, after)` over the block), the amount by which it ended LOWER than
/// this transaction's flows (`this`) plus the block's other transactions' flows (`others`) explain,
/// exact with no tolerance. The native coin has no `Transfer` logs, so any native drop is
/// unexplained. A balance that rose more than explained (accrual, a transfer in) is never counted.
/// Empty when everything is explained.
pub fn unexplained_drops(
    this: &[(Address, U256, U256)],
    others: &[(Address, U256, U256)],
    balances: &[(Address, U256, U256)],
    position_tokens: &[Address],
) -> Vec<(Address, U256)> {
    let flow = |flows: &[(Address, U256, U256)], token: Address| {
        flows
            .iter()
            .find(|(t, ..)| *t == token)
            .map(|&(_, r, s)| (r, s))
            .unwrap_or((U256::ZERO, U256::ZERO))
    };
    let mut out = Vec::new();
    for &(token, before, after) in balances {
        if position_tokens.contains(&token) {
            continue;
        }
        let (r1, s1) = flow(this, token);
        let (r2, s2) = flow(others, token);
        // Explained: after = before + received − sent. The drop is how far
        // below that the balance ended, without signed arithmetic.
        let explained = before.saturating_add(r1).saturating_add(r2);
        let ended = after.saturating_add(s1).saturating_add(s2);
        if ended < explained {
            out.push((token, explained - ended));
        }
    }
    out
}

/// A raw token amount priced into accounting-currency raw units by the
/// module's own oracle AS OF `block` — so a measurement taken later still
/// prices at the transaction's prices. `acct_ccy` zero = the oracle's USD
/// reference. Any failure (including a node without that block's state) is
/// returned, never a guess.
pub async fn price_at<P: Provider<Ethereum>>(
    provider: &P,
    module: Address,
    acct_ccy: Address,
    token: Address,
    amount: U256,
    block: u64,
) -> Result<U256> {
    use crate::chain::module::{IERC20, IOracleRegistry};
    if token == acct_ccy {
        return Ok(amount);
    }
    let at = BlockId::number(block);
    let decimals = IERC20::new(token, provider)
        .decimals()
        .block(at)
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("decimals() for {token} at block {block}: {e}")))?;
    let oracle = IOracleRegistry::new(module, provider);
    let price = if acct_ccy == Address::ZERO {
        oracle.getReferencePrice(token).block(at).call().await
    } else {
        oracle.getPrice(token, acct_ccy).block(at).call().await
    }
    .map_err(|e| Error::Rpc(format!("price of {token} at block {block}: {e}")))?;
    if price.is_zero() {
        return Err(Error::Rpc(format!(
            "price of {token} at block {block} is zero"
        )));
    }
    let scale = U256::from(10u64)
        .checked_pow(U256::from(decimals))
        .ok_or_else(|| Error::Rpc(format!("{token} reports {decimals} decimals")))?;
    amount
        .checked_mul(price)
        .map(|v| v / scale)
        .ok_or_else(|| Error::Rpc(format!("{token} amount overflows when priced")))
}

/// The position tokens a matched `managePosition` call declares that are not also among its
/// affected tokens: the only flows a loss check leaves out, priced or not. This is safe because the
/// module verifies each instruction's leaf against the signed root, and the leaf preimage includes
/// `position_tokens_hash()` (transpiler `MakinaInstruction::hash`), so an operator cannot choose
/// them. Their balance is the position's value, so counting them as flows too would count the same
/// value twice. A token that is also affected is a flow and is counted.
pub fn flow_exempt_tokens(calldata: &[u8]) -> Vec<Address> {
    let (Some(position), Some(affected)) = (
        manage_position_tokens(calldata),
        manage_affected_tokens(calldata),
    ) else {
        return Vec::new();
    };
    position
        .into_iter()
        .filter(|t| !affected.contains(t))
        .collect()
}

/// Every token with an ERC-20 `Transfer` to or from `safe` in `logs`, and, apart, every token that
/// left `safe` in a transfer with no amount that can be priced: an ERC-721 `Transfer` (the id
/// indexed), an ERC-1155 `TransferSingle`/`TransferBatch`, or any other shape of `Transfer` out of
/// the Safe. Both loss checks start from this one list, so no Safe transfer is left out by either.
///
/// One shape is valued, not refused: a claim ticket redeemed by its own issuer. An ERC-721 that the
/// Safe's ticket burns (`Transfer` from the Safe to the zero address) is valued by what that same
/// contract paid the Safe in the same transaction (a nonzero ERC-20 `Transfer` from the ticket
/// contract to the Safe, which is in the fungible list and counted as an inflow like any other).
/// This is how an async redeem queue (a Makina redeem queue's `claimAssets`, for one) settles a
/// matured request: the ticket is the claim on exactly those assets, and the position's value
/// before the claim already carries the pending redemption, so its drop against the payout is the
/// loss. The ticket's contract must also be one of `issuers`: a contract the executed call's own
/// management instruction calls ([`redemption_issuers`]). A ticket sent anywhere but the zero
/// address, a ticket contract the call does not call, a burn with no payout from the ticket
/// contract, or a payout from any other contract stays amount-less and is refused as before.
pub fn safe_transfer_tokens(
    logs: &[alloy::rpc::types::Log],
    safe: Address,
    issuers: &[Address],
) -> (Vec<Address>, Vec<Address>) {
    use crate::chain::module::IERC20;
    use alloy::sol_types::SolEvent as _;
    let (mut fungible, mut no_amount_out) = (Vec::new(), Vec::new());
    let safe_word = safe.into_word();
    let single =
        alloy::primitives::keccak256("TransferSingle(address,address,address,uint256,uint256)");
    let batch =
        alloy::primitives::keccak256("TransferBatch(address,address,address,uint256[],uint256[])");
    for log in logs {
        // ERC-1155: (operator, from, to) indexed; `from` is the second.
        if (log.topic0() == Some(&single) || log.topic0() == Some(&batch))
            && log.topics().get(2) == Some(&safe.into_word())
        {
            if !no_amount_out.contains(&log.address()) {
                no_amount_out.push(log.address());
            }
            continue;
        }
        if log.topic0() != Some(&IERC20::Transfer::SIGNATURE_HASH) {
            continue;
        }
        let topics = log.topics();
        let token = log.address();
        if topics.len() == 3 && log.data().data.len() == 32 {
            if (topics[1] == safe_word || topics[2] == safe_word) && !fungible.contains(&token) {
                fungible.push(token);
            }
        } else if topics.get(1) == Some(&safe_word) && !no_amount_out.contains(&token) {
            if redeemed_by_issuer(logs, log, safe_word, issuers) {
                continue;
            }
            no_amount_out.push(token);
        }
    }
    (fungible, no_amount_out)
}

/// Whether `ticket` is an ERC-721 burn from the Safe (`Transfer(safe, 0, id)`) paid for in the same
/// receipt by the ticket's own contract: a nonzero ERC-20 `Transfer` from that contract to the
/// Safe, at least one for every ticket of that contract the Safe burns in the receipt, and the
/// contract one of `issuers`. See [`safe_transfer_tokens`].
fn redeemed_by_issuer(
    logs: &[alloy::rpc::types::Log],
    ticket: &alloy::rpc::types::Log,
    safe_word: alloy::primitives::B256,
    issuers: &[Address],
) -> bool {
    use crate::chain::module::IERC20;
    use alloy::sol_types::SolEvent as _;
    let topics = ticket.topics();
    let is_burn = topics.len() == 4
        && ticket.data().data.is_empty()
        && topics[2] == alloy::primitives::B256::ZERO;
    if !is_burn {
        return false;
    }
    let contract = ticket.address();
    if !issuers.contains(&contract) {
        return false;
    }
    let issuer = contract.into_word();
    let is_safe_burn = |log: &alloy::rpc::types::Log| {
        let t = log.topics();
        log.address() == contract
            && log.topic0() == Some(&IERC20::Transfer::SIGNATURE_HASH)
            && t.len() == 4
            && log.data().data.is_empty()
            && t[1] == safe_word
            && t[2] == alloy::primitives::B256::ZERO
    };
    let is_payout = |log: &alloy::rpc::types::Log| {
        let t = log.topics();
        log.topic0() == Some(&IERC20::Transfer::SIGNATURE_HASH)
            && t.len() == 3
            && log.data().data.len() == 32
            && t[1] == issuer
            && t[2] == safe_word
            && U256::from_be_slice(&log.data().data) > U256::ZERO
    };
    // One payout per burn: a single payout never covers several tickets.
    let burns = logs.iter().filter(|log| is_safe_burn(log)).count();
    let payouts = logs.iter().filter(|log| is_payout(log)).count();
    burns > 0 && payouts >= burns
}

/// The first token that left `safe` in a transfer with no amount that can be priced (see
/// [`safe_transfer_tokens`]) and is not one of `exempt`. Both loss checks refuse to value such a
/// transaction unless it is a declared, non-affected position token of the executed (or rooted)
/// instruction, an LP-position NFT for example. `issuers` as in [`safe_transfer_tokens`].
pub fn unpriceable_outflow(
    logs: &[alloy::rpc::types::Log],
    safe: Address,
    exempt: &[Address],
    issuers: &[Address],
) -> Option<Address> {
    safe_transfer_tokens(logs, safe, issuers)
        .1
        .into_iter()
        .find(|token| !exempt.contains(token))
}

/// The leaf the module verifies for an instruction: `keccak256` of the
/// transpiler's instruction hash (`MakinaInstruction::hash`), whose preimage
/// is the commands hash, the state hash (the bitmap's fixed entries), the
/// bitmap, the position id, the debt flag, the group, the affected tokens'
/// hash, the POSITION TOKENS' hash and the instruction type. Recomputed here
/// from the call's own instruction, with the same packed encodings.
pub fn instruction_leaf(ix: &IMakinaXModule::Instruction) -> alloy::primitives::B256 {
    use alloy::primitives::{B256, U128, keccak256};
    use alloy::sol_types::SolValue as _;
    let commands_hash = keccak256(ix.commands.abi_encode_packed());
    let bitmap = U128::from(ix.stateBitmap);
    let state_hash = if bitmap.is_zero() {
        B256::ZERO
    } else {
        let top = U128::from(1u128 << 127);
        let fixed: Vec<B256> = ix
            .state
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < 128 && bitmap & (top >> *i) != U128::ZERO)
            .map(|(_, state)| keccak256(state.abi_encode_packed()))
            .collect();
        keccak256(fixed.abi_encode_packed())
    };
    let preimage = (
        commands_hash,
        state_hash,
        U256::from(bitmap),
        ix.positionId,
        ix.isDebt,
        ix.groupId,
        keccak256(ix.affectedTokens.abi_encode_packed()),
        keccak256(ix.positionTokens.abi_encode_packed()),
        U256::from(ix.instructionType),
    );
    keccak256(keccak256(preimage.abi_encode()))
}

/// Fold `proof` onto `leaf` with sorted-pair `keccak256` (the transpiler's
/// `MerkleTree`) and compare to `root`.
pub fn folds_to_root(
    leaf: alloy::primitives::B256,
    proof: &[alloy::primitives::B256],
    root: alloy::primitives::B256,
) -> bool {
    let mut node = leaf;
    for sibling in proof {
        let (a, b) = if node < *sibling {
            (node, *sibling)
        } else {
            (*sibling, node)
        };
        let mut buf = [0u8; 64];
        buf[..32].copy_from_slice(a.as_slice());
        buf[32..].copy_from_slice(b.as_slice());
        node = alloy::primitives::keccak256(buf);
    }
    node == root
}

/// What proves that a call's instruction is the signed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proven {
    /// An executed, successful, direct `managePosition` call to the module: the module verified
    /// each instruction's leaf against the root in force at that block. A later root change does
    /// not undo that, so the loaded rootfile is not consulted.
    Executed,
    /// Before sending (a simulation): the proof must fold to this root, the
    /// loaded rootfile's, current by definition.
    Simulated(alloy::primitives::B256),
}

/// The one predicate both loss checks use for the position-token exemption: the declared,
/// non-affected position tokens of the call, only when `proven` holds. The caller asserts
/// `Executed` only for a call it matched to the module, byte for byte, with a successful receipt.
pub fn exempt_position_tokens(calldata: &[u8], proven: Proven) -> Vec<Address> {
    if manage_call_is_exact(calldata) != Some(true) {
        return Vec::new();
    }
    match proven {
        Proven::Executed => {
            let mut out = flow_exempt_tokens(calldata);
            out.sort();
            out.dedup();
            out
        }
        Proven::Simulated(root) => rooted_exempt_tokens(calldata, root),
    }
}

/// The transaction-time check's exempt tokens: the position tokens of the call's instructions
/// whose leaf ([`instruction_leaf`]) folds with the call's own proof to `root`, the loaded
/// rootfile's root, minus every affected token of the call. An instruction whose proof does not
/// fold contributes nothing; a zero root (no rootfile) exempts nothing.
pub fn rooted_exempt_tokens(calldata: &[u8], root: alloy::primitives::B256) -> Vec<Address> {
    if root.is_zero() || manage_call_is_exact(calldata) != Some(true) {
        return Vec::new();
    }
    let Ok(call) = IMakinaXModule::managePositionCall::abi_decode(calldata) else {
        return Vec::new();
    };
    let affected: Vec<Address> = call
        .mgmt
        .affectedTokens
        .iter()
        .chain(&call.acct.affectedTokens)
        .copied()
        .collect();
    let mut out = Vec::new();
    for ix in [&call.mgmt, &call.acct] {
        if !folds_to_root(instruction_leaf(ix), &ix.merkleProof, root) {
            continue;
        }
        for token in &ix.positionTokens {
            if !affected.contains(token) && !out.contains(token) {
                out.push(*token);
            }
        }
    }
    out.sort();
    out
}

/// Why a flow could not be priced.
#[derive(Debug)]
pub enum Unpriced {
    /// The module's oracle answered with a revert: it has no price route.
    NoRoute,
    /// The request got no answer (a rate limit, a timeout, no connection):
    /// worth asking again, never a fact about the token.
    Unanswered(String),
    /// The node cannot serve that block's state (pruned history): ask at
    /// the latest block, or again later. Never a fact about the token.
    Unserved(String),
    /// Anything else the node answered (unreadable decimals, a zero or
    /// unusable price).
    Other(String),
}

impl Unpriced {
    /// The plain reason.
    pub fn reason(&self) -> String {
        match self {
            Self::NoRoute => "the oracle has no price for it".into(),
            Self::Unanswered(why) | Self::Unserved(why) | Self::Other(why) => why.clone(),
        }
    }
}

/// How a failed call ended.
///
/// "No answer" is an allowlist of provider unavailability, never a default,
/// because a contract can make a node fail in ways no list foresees (out of
/// gas, an invalid opcode):
/// 1. no error object (a transport failure, a timeout, an HTTP status such
///    as 429 or 5xx): unanswered;
/// 2. a provider's rate-limit or server code (429, -32005, -32029, -32016,
///    -32012, -32007, 5xx):
///    unanswered, even with a data payload (Infura's backoff). The node sets
///    the code; a contract cannot;
///    unanswered too: a node that doesn't have that block yet (`NOT_YET`);
/// 3. a node that cannot serve that block's state: a documented
///    pruned-history (code, message) pair, and no revert data: unserved;
/// 4. everything else, including any revert, is answered: the action
///    cannot be valued and counts toward a pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallFailure {
    /// No answer: worth asking again, never a fact about the call.
    Unanswered,
    /// The node cannot serve that block's state (pruned history).
    Unserved,
    /// The node or the contract answered.
    Answered,
}

/// See [`CallFailure`].
pub fn call_failure(e: &alloy::contract::Error) -> CallFailure {
    let alloy::contract::Error::TransportError(t) = e else {
        return CallFailure::Answered;
    };
    let Some(p) = t.as_error_resp() else {
        return CallFailure::Unanswered;
    };
    // Providers' rate-limit codes: Infura (-32005), Alchemy (429, -32016),
    // QuickNode (-32012, -32007), and -32029; and server errors.
    if matches!(p.code, 429 | -32005 | -32029 | -32016 | -32012 | -32007)
        || (500..=599).contains(&p.code)
    {
        return CallFailure::Unanswered;
    }
    // A node that keeps no history for that block: the code first, then its documented message,
    // never with revert data.
    const UNSERVED: [(i64, &str); 6] = [
        (-32000, "missing trie node"),
        (-32000, "header not found"),
        (-32000, "historical state"),
        (-32000, "state is not available"),
        (-32000, "required historical state unavailable"),
        (-32602, "archive requests require a personal token"),
    ];
    // A node that doesn't have a block yet, never with revert data. The same call can have an answer a
    // moment later, or from another connection.
    const NOT_YET: (i64, &str) = (-32001, "block not found");
    let message = p.message.trim().to_lowercase();
    if p.data.is_none() && p.code == NOT_YET.0 && message.starts_with(NOT_YET.1) {
        return CallFailure::Unanswered;
    }
    if p.data.is_none()
        && UNSERVED
            .iter()
            .any(|(code, m)| p.code == *code && message.starts_with(m))
    {
        return CallFailure::Unserved;
    }
    CallFailure::Answered
}

fn unanswered(e: &alloy::contract::Error) -> bool {
    call_failure(e) == CallFailure::Unanswered
}

/// What the Safe's flows in one transaction add up to, priced.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CountedFlows {
    pub outflow: U256,
    pub inflow: U256,
    /// Flows left out by the position-token exemption only: a declared position token that is not
    /// an affected token ([`flow_exempt_tokens`]).
    pub left_out: Vec<Address>,
}

/// Price every netted flow (`(token, received, sent)`, see [`safe_token_flows`]) the loss formula
/// uses with `price` and add it up: every outflow, and inflows only when `use_inflow` (a reduction
/// in value; [`manage_loss`] never credits an inflow on a gain). The only flows left out are those
/// of `exempt` ([`flow_exempt_tokens`]), without pricing them; any other flow that cannot be priced
/// is returned as an error (token, why), never counted as zero. The transaction-time check and the
/// watchdog both count through here.
pub async fn count_flows<F, Fut>(
    flows: &[(Address, U256, U256)],
    exempt: &[Address],
    use_inflow: bool,
    mut price: F,
) -> std::result::Result<CountedFlows, (Address, Unpriced)>
where
    F: FnMut(Address, U256) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<U256, Unpriced>>,
{
    let mut out = CountedFlows::default();
    for &(token, received, sent) in flows {
        if exempt.contains(&token) {
            out.left_out.push(token);
            continue;
        }
        // Price only what the formula uses: a deposit never credits what came in, so an inflow is
        // neither priced nor counted.
        if !received.is_zero() && !use_inflow {
            continue;
        }
        let amount = if received.is_zero() { sent } else { received };
        match price(token, amount).await {
            Ok(v) if received.is_zero() => out.outflow = out.outflow.saturating_add(v),
            Ok(v) => out.inflow = out.inflow.saturating_add(v),
            Err(why) => return Err((token, why)),
        }
    }
    Ok(out)
}

/// Loss and allowed loss for one deposit or withdrawal, in accounting units, against the module's
/// own limits. A gain in value is set against what the Safe paid out (what came in is never
/// credited on a deposit: a priced share would count twice). A reduction counts what the Safe paid
/// out on top, and is set against what it received (an outflow on a withdrawal is never ignored).
pub fn manage_loss(
    value_prev: U256,
    value_new: U256,
    outflow: U256,
    inflow: U256,
    inc_bps: U256,
    dec_bps: U256,
) -> (U256, U256, &'static str) {
    if value_new >= value_prev {
        let gained = value_new - value_prev;
        (
            outflow.saturating_sub(gained),
            outflow * inc_bps / U256::from(10_000u64),
            "increase",
        )
    } else {
        let reduced = value_prev - value_new;
        (
            reduced.saturating_add(outflow).saturating_sub(inflow),
            reduced * dec_bps / U256::from(10_000u64),
            "decrease",
        )
    }
}

/// [`manage_loss`] for a position whose debt flag is known. The flag must come from the executed
/// call's own instruction (`isDebt`, bound by its signed leaf and checked by the module); where it
/// can't be read, callers pass `false` and the asset formula applies (it over-counts a repay).
///
/// A debt position's value is the magnitude owed, so its change counts the other way round:
/// `loss = (value_new − value_prev) + outflow − inflow`.
///
/// - A repay (the debt falls, or stays) nets what the Safe paid against the fall:
///   `outflow − repaid`, never crediting what came in. It is read so only while the debt fell by no
///   more than the Safe paid, within the module's decrease tolerance
///   (`repaid ≤ outflow × (1 + dec_bps)`). A larger fall is not a repay the Safe paid for (a
///   withdrawal mislabelled as debt whose funds never came, a repay from collateral inside the
///   protocol), the module checks nothing there, so the asset formula applies and counts the fall
///   as loss.
/// - A borrow (the debt rises) is netted only by what came in: `borrowed + outflow − inflow`, so a
///   rise the inflow does not match is loss, in full.
///
/// The allowance follows the module's own check for the direction of the value: a repay is allowed
/// `outflow × dec_bps` (its min-delta basis), a borrow `inflow × inc_bps` (its max-delta basis). An
/// unchanged debt is "decrease" (the module uses the decrease tolerance at zero change), where an
/// unchanged asset is "increase" in [`manage_loss`]; the difference is deliberate.
pub fn manage_loss_for(
    value_prev: U256,
    value_new: U256,
    outflow: U256,
    inflow: U256,
    inc_bps: U256,
    dec_bps: U256,
    is_debt: bool,
) -> (U256, U256, &'static str) {
    let max_bps = U256::from(10_000u64);
    if !is_debt {
        return manage_loss(value_prev, value_new, outflow, inflow, inc_bps, dec_bps);
    }
    if value_new <= value_prev {
        let repaid = value_prev - value_new;
        if repaid > outflow.saturating_mul(max_bps.saturating_add(dec_bps)) / max_bps {
            return manage_loss(value_prev, value_new, outflow, inflow, inc_bps, dec_bps);
        }
        (
            outflow.saturating_sub(repaid),
            outflow * dec_bps / max_bps,
            "decrease",
        )
    } else {
        let borrowed = value_new - value_prev;
        (
            borrowed.saturating_add(outflow).saturating_sub(inflow),
            inflow * inc_bps / max_bps,
            "increase",
        )
    }
}

/// Whether [`manage_loss_for`] may set what came in against the change, so whether inflows need
/// pricing ([`count_flows`]): an asset's reduction; for a debt, any change (a borrow nets its
/// inflow, and a fall the Safe did not pay for is read with the asset formula, which does).
pub fn manage_uses_inflow(value_prev: U256, value_new: U256, is_debt: bool) -> bool {
    if is_debt {
        value_new != value_prev
    } else {
        value_new < value_prev
    }
}

/// One position's move inside a deposit or withdrawal checked against the last value seen: its
/// value then (the last value seen, or its own new value when never seen), its value now, and its
/// debt flag where a verified instruction for it is known (else `false`, the asset sign).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PositionMove {
    pub before: U256,
    pub after: U256,
    #[serde(default)]
    pub is_debt: bool,
}

/// The moves as one asset-like `(value_prev, value_new)` pair for [`manage_loss`], read
/// conservatively. A debt counts the other way round, as [`manage_loss_for`]: its rise is a loss,
/// its fall a gain, but debt falls count as a gain only while they add up to no more than the Safe
/// paid within the module's decrease tolerance (`fallen ≤ outflow × (1 + dec_bps)`); beyond it they
/// are read with the asset sign and count as loss. A debt that rose always counts as a debt. No net
/// gain is ever credited (`value_prev` is at least `value_new`).
pub fn conservative_values(moves: &[PositionMove], outflow: U256, dec_bps: U256) -> (U256, U256) {
    let max_bps = U256::from(10_000u64);
    let fallen = moves
        .iter()
        .filter(|m| m.is_debt)
        .fold(U256::ZERO, |sum, m| {
            sum.saturating_add(m.before.saturating_sub(m.after))
        });
    // A decrease tolerance of 100% or more bounds nothing (the module's unbounded caps): no debt
    // fall is read as paid for.
    let paid_for = dec_bps < max_bps
        && fallen <= outflow.saturating_mul(max_bps.saturating_add(dec_bps)) / max_bps;
    let (prev, new) = moves.iter().fold((U256::ZERO, U256::ZERO), |(p, n), m| {
        if m.is_debt && (m.after > m.before || paid_for) {
            (p.saturating_add(m.after), n.saturating_add(m.before))
        } else {
            (p.saturating_add(m.before), n.saturating_add(m.after))
        }
    });
    (prev.max(new), new)
}

/// One summed move whose sign is unknown (a several-events or waiting entry saved without one),
/// read conservatively both as an asset and as a debt: the larger loss against the smaller
/// allowance, so neither the strike ratio nor the window total can come out lower than under either
/// sign. The kind is the larger loss's.
pub fn either_sign_loss(
    m: PositionMove,
    outflow: U256,
    inflow: U256,
    inc_bps: U256,
    dec_bps: U256,
) -> (U256, U256, &'static str) {
    let read = |is_debt| {
        let (prev, new) = conservative_values(&[PositionMove { is_debt, ..m }], outflow, dec_bps);
        manage_loss(prev, new, outflow, inflow, inc_bps, dec_bps)
    };
    let (asset, debt) = (read(false), read(true));
    let kind = if debt.0 > asset.0 { debt.2 } else { asset.2 };
    (asset.0.max(debt.0), asset.1.min(debt.1), kind)
}

/// Whether [`conservative_values`] may need what came in (so whether inflows are priced): any debt
/// that moved, as [`manage_uses_inflow`], or a fall of the summed values.
pub fn conservative_uses_inflow(moves: &[PositionMove]) -> bool {
    let sum =
        |f: fn(&PositionMove) -> U256| moves.iter().fold(U256::ZERO, |s, m| s.saturating_add(f(m)));
    moves.iter().any(|m| m.is_debt && m.before != m.after) || sum(|m| m.after) < sum(|m| m.before)
}

/// Whether a contract call error is the node's answer that the call
/// reverted (with or without its data); never a request that got no answer,
/// nor a retryable error answer.
pub fn reverted(e: &alloy::contract::Error) -> bool {
    match e {
        alloy::contract::Error::TransportError(t) => t.as_error_resp().is_some_and(|p| {
            call_failure(e) == CallFailure::Answered
                && (p.code == 3
                    || p.as_revert_data().is_some()
                    || p.message
                        .trim_start()
                        .to_lowercase()
                        .starts_with("execution reverted"))
        }),
        _ => false,
    }
}

/// `amount` of `token` priced by the module's oracle, telling a missing price route (a revert:
/// [`Unpriced::NoRoute`]) from every other failure. `quote` zero asks the oracle's reference price,
/// otherwise the price in `quote`; `acct_ccy` itself is worth its own amount. `block` pins the read
/// (`None`: latest). Unreadable decimals, no answer, or a price of zero are never a number: a zero
/// price would count a real flow as nothing.
pub async fn price_flow<P: Provider<Ethereum>>(
    provider: &P,
    module: Address,
    quote: Address,
    acct_ccy: Address,
    token: Address,
    amount: U256,
    block: Option<u64>,
) -> std::result::Result<U256, Unpriced> {
    use crate::chain::module::{IERC20, IOracleRegistry};
    if amount.is_zero() {
        return Ok(U256::ZERO);
    }
    if token == acct_ccy {
        return Ok(amount);
    }
    let at = block.map_or(BlockId::latest(), BlockId::number);
    let decimals = IERC20::new(token, provider)
        .decimals()
        .block(at)
        .call()
        .await
        .map_err(|e| {
            let why = format!("decimals() for {token}: {e}");
            match call_failure(&e) {
                CallFailure::Unanswered => Unpriced::Unanswered(why),
                CallFailure::Unserved => Unpriced::Unserved(why),
                CallFailure::Answered => Unpriced::Other(why),
            }
        })?;
    let oracle = IOracleRegistry::new(module, provider);
    let answer = if quote == Address::ZERO {
        oracle.getReferencePrice(token).block(at).call().await
    } else {
        oracle.getPrice(token, quote).block(at).call().await
    };
    let price = match answer {
        Ok(p) => p,
        Err(e) if reverted(&e) => return Err(Unpriced::NoRoute),
        Err(e) if unanswered(&e) => {
            return Err(Unpriced::Unanswered(format!("price of {token}: {e}")));
        }
        Err(e) if call_failure(&e) == CallFailure::Unserved => {
            return Err(Unpriced::Unserved(format!("price of {token}: {e}")));
        }
        Err(e) => return Err(Unpriced::Other(format!("price of {token}: {e}"))),
    };
    if price.is_zero() {
        return Err(Unpriced::Other(format!("the price of {token} is zero")));
    }
    let scale = U256::from(10u64)
        .checked_pow(U256::from(decimals))
        .ok_or_else(|| Unpriced::Other(format!("{token} reports {decimals} decimals")))?;
    amount
        .checked_mul(price)
        .map(|v| v / scale)
        .ok_or_else(|| Unpriced::Other(format!("{token} amount overflows when priced")))
}

/// What a deposit or withdrawal the module checked on chain still shows in its own receipt. Shared
/// by Orbit's check and the watchdog: the module's in-transaction check covers only the tokens the
/// instruction declares as affected; everything else that left the Safe in the receipt is counted
/// here, priced now.
#[derive(Debug, Clone)]
pub struct CheckedOnChain {
    /// Undeclared tokens that left the Safe in the receipt, priced at the
    /// latest block: a loss the module did not see.
    pub outside_loss: U256,
    /// The module's position loss caps (bps), read at the latest block.
    pub increase_bps: U256,
    pub decrease_bps: U256,
}

/// Why the on-chain check cannot stand for an action.
#[derive(Debug, Clone)]
pub enum NotCheckedOnChain {
    /// A read got no answer, or the caps could not be read: ask again.
    Unanswered(String),
    /// A loss limit of 100% or more: the module does not limit losses.
    Unbounded {
        increase_bps: U256,
        decrease_bps: U256,
    },
    /// Something left the Safe that cannot be priced (no amount, no price):
    /// never counted as zero.
    Cannot(String),
}

/// The user's words for a loss limit of 100% or more: fixed sentences, so no outside text can ever
/// reach a note through them.
pub const UNBOUNDED_CAP_NOTES: [&str; 3] = [
    "Your loss limit for deposits and withdrawals is 100% or more, so your module doesn't limit losses on it.",
    "Your loss limit for deposits is 100% or more, so your module doesn't limit losses on it.",
    "Your loss limit for withdrawals is 100% or more, so your module doesn't limit losses on it.",
];

/// Which of [`UNBOUNDED_CAP_NOTES`] applies, from the caps alone.
pub fn unbounded_cap_note(increase_bps: U256, decrease_bps: U256) -> Option<String> {
    // 10,000 bps is 100%: the module's own definition, not a threshold.
    let full = U256::from(10_000u64);
    let note = match (increase_bps >= full, decrease_bps >= full) {
        (true, true) => UNBOUNDED_CAP_NOTES[0],
        (true, false) => UNBOUNDED_CAP_NOTES[1],
        (false, true) => UNBOUNDED_CAP_NOTES[2],
        (false, false) => return None,
    };
    Some(note.to_string())
}

/// The module's limits in the user's words: "X%", or "X% (deposits) and Y% (withdrawals)" when
/// they differ.
pub fn cap_percent(increase_bps: U256, decrease_bps: U256) -> String {
    let pct = |bps: U256| {
        let bps = u64::try_from(bps).unwrap_or(u64::MAX);
        if bps % 100 == 0 {
            format!("{}%", bps / 100)
        } else {
            format!("{}.{:02}%", bps / 100, bps % 100)
        }
    };
    if increase_bps == decrease_bps {
        pct(increase_bps)
    } else {
        format!(
            "{} (deposits) and {} (withdrawals)",
            pct(increase_bps),
            pct(decrease_bps)
        )
    }
}

/// The receipt-only part of the loss check for an action the module checked on chain: both caps
/// readable and below 100%; no amount-less outflow that is not exempt; every other token that left
/// the Safe and is neither affected (the module checked it) nor exempt is priced now and counted.
/// Native coin cannot be seen here (no transfer log, no past block). `issuers` as in
/// [`safe_transfer_tokens`]: empty unless the action is one exact, matched `managePosition` call.
#[allow(clippy::too_many_arguments)]
pub async fn check_receipt_on_chain<P: Provider<Ethereum>>(
    provider: &P,
    module: Address,
    safe: Address,
    quote: Address,
    acct_ccy: Address,
    logs: &[alloy::rpc::types::Log],
    affected: &[Address],
    exempt: &[Address],
    issuers: &[Address],
) -> std::result::Result<CheckedOnChain, NotCheckedOnChain> {
    let m = IMakinaXModule::new(module, provider);
    let unread = |e: alloy::contract::Error| {
        NotCheckedOnChain::Unanswered(format!("the module's loss caps could not be read: {e}"))
    };
    let increase_bps = m
        .maxPositionIncreaseLossBps()
        .call()
        .await
        .map_err(unread)?;
    let decrease_bps = m
        .maxPositionDecreaseLossBps()
        .call()
        .await
        .map_err(unread)?;
    if unbounded_cap_note(increase_bps, decrease_bps).is_some() {
        return Err(NotCheckedOnChain::Unbounded {
            increase_bps,
            decrease_bps,
        });
    }
    if let Some(token) = unpriceable_outflow(logs, safe, exempt, issuers) {
        return Err(NotCheckedOnChain::Cannot(format!(
            "{token} left the Safe without an amount that can be priced"
        )));
    }
    let (tokens, _) = safe_transfer_tokens(logs, safe, issuers);
    let mut outside_loss = U256::ZERO;
    for (token, received, sent) in safe_token_flows(logs, safe, &tokens) {
        if affected.contains(&token) || exempt.contains(&token) || sent <= received {
            continue;
        }
        let priced = price_flow(
            provider,
            module,
            quote,
            acct_ccy,
            token,
            sent - received,
            None,
        )
        .await
        .map_err(|e| match e {
            Unpriced::Unanswered(why) => NotCheckedOnChain::Unanswered(why),
            other => NotCheckedOnChain::Cannot(format!("{token}: {}", other.reason())),
        })?;
        outside_loss += priced;
    }
    Ok(CheckedOnChain {
        outside_loss,
        increase_bps,
        decrease_bps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which node errors are "no answer", "not served" or an answer.
    #[test]
    fn call_failure_is_an_allowlist() {
        let resp = |code: i64, message: &str, data: Option<&str>| {
            alloy::contract::Error::TransportError(alloy::transports::RpcError::ErrorResp(
                alloy::rpc::json_rpc::ErrorPayload {
                    code,
                    message: message.to_string().into(),
                    data: data.map(|d| serde_json::value::RawValue::from_string(d.into()).unwrap()),
                },
            ))
        };
        use CallFailure::*;
        for (code, message, data, want) in [
            (429, "Too Many Requests", None, Unanswered),
            (
                -32005,
                "project rate limit",
                Some(r#"{"rate":{"backoff_seconds":1}}"#),
                Unanswered,
            ),
            (-32029, "rate limited", None, Unanswered),
            (
                -32016,
                "Your app has exceeded its compute units per second capacity",
                None,
                Unanswered,
            ),
            (-32012, "credits limited to 6000/sec", None, Unanswered),
            (-32007, "100/second request limit reached", None, Unanswered),
            (503, "service unavailable", None, Unanswered),
            (-32000, "missing trie node 0xabc (path )", None, Unserved),
            (-32000, "header not found", None, Unserved),
            (
                -32602,
                "Archive requests require a personal token. Get one at: https://www.allnodes.com/publicnode",
                None,
                Unserved,
            ),
            (
                3,
                "execution reverted: rate limited",
                Some(r#""0x08c379a0""#),
                Answered,
            ),
            (-32000, "out of gas", None, Answered),
            (
                -32602,
                "invalid argument 0: hex string has length 3",
                None,
                Answered,
            ),
            (-31999, "something nobody listed", None, Answered),
        ] {
            assert_eq!(
                call_failure(&resp(code, message, data)),
                want,
                "{code} {message}"
            );
        }
    }
    use alloy::primitives::{B256, Bytes};

    fn instruction(commands: usize) -> IMakinaXModule::Instruction {
        IMakinaXModule::Instruction {
            positionId: U256::from(7u64),
            isDebt: false,
            groupId: U256::ZERO,
            instructionType: 1,
            affectedTokens: vec![],
            positionTokens: vec![],
            commands: vec![B256::repeat_byte(1); commands],
            state: vec![Bytes::new()],
            stateBitmap: 0,
            merkleProof: vec![],
        }
    }

    fn encode(mgmt: IMakinaXModule::Instruction, acct: IMakinaXModule::Instruction) -> Vec<u8> {
        IMakinaXModule::managePositionCall { mgmt, acct }.abi_encode()
    }

    #[test]
    fn the_accounting_instruction_for_the_managed_position_is_matched() {
        let got = manage_accounting(&encode(instruction(2), instruction(1)));
        let Some(ManageAccounting::Matched(acct)) = got else {
            panic!("{got:?}")
        };
        assert_eq!(acct.positionId, U256::from(7u64));
        assert_eq!(acct.commands.len(), 1);
    }

    /// An accounting instruction for another position (or the same id with a different debt flag
    /// or group) is never taken as the managed position's value.
    #[test]
    fn an_accounting_instruction_for_another_position_is_mismatched() {
        let mut other = instruction(1);
        other.positionId = U256::from(8u64);
        let mut debt = instruction(1);
        debt.isDebt = true;
        let mut group = instruction(1);
        group.groupId = U256::from(3u64);
        for acct in [other, debt, group] {
            let got = manage_accounting(&encode(instruction(2), acct));
            assert!(
                matches!(got, Some(ManageAccounting::Mismatched { .. })),
                "{got:?}"
            );
        }
    }

    #[test]
    fn no_accounting_or_another_call_is_said_so() {
        assert!(matches!(
            manage_accounting(&encode(instruction(2), instruction(0))),
            Some(ManageAccounting::Empty)
        ));
        assert!(manage_accounting(&[0u8; 4]).is_none());
    }

    fn transfer(token: Address, from: Address, to: Address, value: u64) -> alloy::rpc::types::Log {
        use crate::chain::module::IERC20;
        let data = IERC20::Transfer {
            from,
            to,
            value: U256::from(value),
        };
        alloy::rpc::types::Log {
            inner: alloy::primitives::Log {
                address: token,
                data: alloy::sol_types::SolEvent::encode_log_data(&data),
            },
            ..Default::default()
        }
    }

    /// Flows come from the executed receipt, in both directions.
    #[test]
    fn the_safes_flows_are_read_from_the_receipt_in_both_directions() {
        let safe = Address::repeat_byte(0x5a);
        let venue = Address::repeat_byte(0x77);
        let usdc = Address::repeat_byte(0x01);
        let shares = Address::repeat_byte(0x02);
        let other = Address::repeat_byte(0x03);
        // Deposit: 100 USDC out; shares minted to the Safe are the position,
        // not a flow; an unrelated transfer is ignored.
        let deposit = [
            transfer(usdc, safe, venue, 100),
            transfer(shares, Address::ZERO, safe, 99),
            transfer(other, venue, Address::repeat_byte(9), 5),
        ];
        assert_eq!(
            safe_token_flows(&deposit, safe, &[usdc]),
            vec![(usdc, U256::ZERO, U256::from(100u64))]
        );
        // Withdrawal: 98 USDC back in.
        let withdrawal = [transfer(usdc, venue, safe, 98)];
        assert_eq!(
            safe_token_flows(&withdrawal, safe, &[usdc]),
            vec![(usdc, U256::from(98u64), U256::ZERO)]
        );
        // Out and back in nets to what stayed moved.
        let both = [
            transfer(usdc, safe, venue, 10),
            transfer(usdc, venue, safe, 4),
        ];
        assert_eq!(
            safe_token_flows(&both, safe, &[usdc]),
            vec![(usdc, U256::ZERO, U256::from(6u64))]
        );
        assert!(safe_token_flows(&[], safe, &[usdc]).is_empty());
    }

    #[test]
    fn affected_tokens_come_from_both_instructions() {
        let mut mgmt = instruction(2);
        mgmt.affectedTokens = vec![Address::repeat_byte(2), Address::repeat_byte(1)];
        let mut acct = instruction(1);
        acct.affectedTokens = vec![Address::repeat_byte(1), Address::repeat_byte(3)];
        assert_eq!(
            manage_affected_tokens(&encode(mgmt, acct)).unwrap(),
            vec![
                Address::repeat_byte(1),
                Address::repeat_byte(2),
                Address::repeat_byte(3)
            ]
        );
    }

    /// Balances that dropped more than the counted flows explain are caught exactly; anything else
    /// keeps the counted flows.
    #[test]
    fn a_balance_drop_the_logs_do_not_explain_is_caught() {
        let usdc = Address::repeat_byte(1);
        let shares = Address::repeat_byte(2);
        let u = |v: u64| U256::from(v);
        let logs = [(usdc, u(0), u(100))];
        // Exactly what the logs say: fine. Shares burned: position, ignored.
        let ok = [
            (NATIVE, u(5), u(5)),
            (usdc, u(1000), u(900)),
            (shares, u(50), u(0)),
        ];
        assert_eq!(reconcile_flows(&logs, &ok, &[shares]), Ok(()));
        // One unit more left than the logs say: caught.
        let more = [(usdc, u(1000), u(899))];
        assert_eq!(reconcile_flows(&logs, &more, &[]), Err(usdc));
        // Native left with no log at all: caught.
        let native = [(NATIVE, u(5), u(4))];
        assert_eq!(reconcile_flows(&logs, &native, &[]), Err(NATIVE));
        // A false "received" log on a withdrawal: the balance did not rise.
        let fake = [(usdc, u(0), u(0))];
        assert_eq!(
            reconcile_flows(&[(usdc, u(100), u(0))], &fake, &[]),
            Err(usdc)
        );
        // A balance that rose more than logged (accrual): logs stand.
        let accrued = [(usdc, u(1000), u(905))];
        assert_eq!(reconcile_flows(&logs, &accrued, &[]), Ok(()));
    }

    /// The block's other transactions touching the Safe are read from their own logs; the checked
    /// transaction's logs are not counted twice.
    #[test]
    fn other_transactions_in_the_block_are_counted_apart_from_this_one() {
        let safe = Address::repeat_byte(0x5a);
        let venue = Address::repeat_byte(0x77);
        let owner_dest = Address::repeat_byte(0x99);
        let usdc = Address::repeat_byte(0x01);
        let undeclared = Address::repeat_byte(0x04);
        let (this, other) = (B256::repeat_byte(0xaa), B256::repeat_byte(0xbb));
        let in_tx = |mut l: alloy::rpc::types::Log, tx: B256| {
            l.transaction_hash = Some(tx);
            l
        };
        let block = [
            in_tx(transfer(usdc, safe, venue, 100), this),
            in_tx(transfer(usdc, safe, owner_dest, 30), other),
            in_tx(transfer(usdc, venue, safe, 5), other),
            in_tx(transfer(undeclared, safe, owner_dest, 7), other),
        ];
        assert_eq!(
            other_tx_flows(&block, this, safe, &[usdc]),
            Some(vec![(usdc, U256::ZERO, U256::from(25u64))])
        );
        // A log that names no transaction could be this one's own: counting
        // it as "other" would explain away a real drop. Nothing is assumed.
        let mut unnamed = block.to_vec();
        unnamed.push(transfer(usdc, safe, venue, 40));
        assert_eq!(other_tx_flows(&unnamed, this, safe, &[usdc]), None);
        let mut removed = block.to_vec();
        removed[1].removed = true;
        assert_eq!(other_tx_flows(&removed, this, safe, &[usdc]), None);
    }

    /// A block-level balance read is explained by this transaction's flows plus the block's other
    /// transactions'; only what is left is an unexplained drop, exact with no tolerance.
    #[test]
    fn only_a_drop_no_transfer_explains_is_unexplained() {
        let usdc = Address::repeat_byte(1);
        let steth = Address::repeat_byte(3);
        let shares = Address::repeat_byte(2);
        let u = |v: u64| U256::from(v);
        let this = [(usdc, u(0), u(100))];
        // 30 USDC left the Safe in the same block: explained.
        let others = [(usdc, u(0), u(30))];
        let owner_same_block = [(NATIVE, u(5), u(5)), (usdc, u(1000), u(870))];
        assert!(unexplained_drops(&this, &others, &owner_same_block, &[]).is_empty());
        // Without the other transaction's logs it would be a 30 drop.
        assert_eq!(
            unexplained_drops(&this, &[], &owner_same_block, &[]),
            vec![(usdc, u(30))]
        );
        // A rebasing token moving 1 wei less than its Transfer says.
        let st_this = [(steth, u(0), u(100))];
        let drift = [(steth, u(1000), u(899))];
        assert_eq!(
            unexplained_drops(&st_this, &[], &drift, &[]),
            vec![(steth, u(1))]
        );
        // Native left with no log at all; position tokens are ignored.
        let native = [(NATIVE, u(5), u(4)), (shares, u(50), u(0))];
        assert_eq!(
            unexplained_drops(&this, &[], &native, &[shares]),
            vec![(NATIVE, u(1))]
        );
        // A false "received" log: the shortfall is a drop.
        assert_eq!(
            unexplained_drops(&[(usdc, u(100), u(0))], &[], &[(usdc, u(0), u(0))], &[]),
            vec![(usdc, u(100))]
        );
        // More than explained arrived (accrual, a transfer in): nothing.
        let accrued = [(usdc, u(1000), u(905))];
        assert!(unexplained_drops(&this, &[], &accrued, &[]).is_empty());
    }

    /// A Morpho USDC repay of 1.448771 took the debt from 14.377212 to 12.928442 (18-dp accounting
    /// units). Booked as an asset it is a 2.897541 loss; as the debt it is, only the 0.000001
    /// rounding.
    #[test]
    fn a_debt_repay_nets_to_about_zero() {
        let e12 = U256::from(10u64).pow(U256::from(12u64));
        let prev = U256::from(14_377_212u64) * e12;
        let new = U256::from(12_928_442u64) * e12;
        let outflow = U256::from(1_448_771u64) * e12;
        let bps = U256::from(100u64);
        let (loss, allowed, kind) = manage_loss_for(prev, new, outflow, U256::ZERO, bps, bps, true);
        assert_eq!((loss, kind), (e12, "decrease"));
        assert_eq!(allowed, outflow / U256::from(100u64));
        assert!(
            loss * U256::from(1_000u64) < allowed,
            "far below its allowance"
        );
        // The asset formula books twice the repay.
        let (old, ..) = manage_loss_for(prev, new, outflow, U256::ZERO, bps, bps, false);
        assert_eq!(old, U256::from(2_897_541u64) * e12);
        // A repay the Safe paid for never credits what came in.
        let (with_in, ..) = manage_loss_for(prev, new, outflow, outflow, bps, bps, true);
        assert_eq!(with_in, e12);
        // Inflows are priced: a fall the Safe did not pay for needs them.
        assert!(manage_uses_inflow(prev, new, true));
    }

    /// A borrow (debt up, received) nets to about zero; received short of the new debt, the gap is
    /// loss.
    #[test]
    fn a_debt_borrow_nets_to_about_zero() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        assert!(manage_uses_inflow(u(1000), u(1500), true));
        let (loss, allowed, kind) = manage_loss_for(u(1000), u(1500), u(0), u(500), bps, bps, true);
        assert_eq!((loss, kind), (u(0), "increase"));
        assert_eq!(allowed, u(500) * bps / U256::from(10_000u64));
        let (short, allowed, _) = manage_loss_for(u(1000), u(1500), u(0), u(497), bps, bps, true);
        assert_eq!(short, u(3));
        // The allowance is on what came in, as the module's max-delta.
        assert_eq!(allowed, u(497) * bps / U256::from(10_000u64));
        // Borrowed with nothing received: the whole new debt is loss.
        let (nothing, ..) = manage_loss_for(u(1000), u(1500), u(0), u(0), bps, bps, true);
        assert_eq!(nothing, u(500));
        // Borrowed and paid out on top: every outflow counts.
        let (paid, ..) = manage_loss_for(u(1000), u(1500), u(20), u(500), bps, bps, true);
        assert_eq!(paid, u(20));
    }

    /// No free pass: what the Safe paid that the debt did not fall by is loss, in full.
    #[test]
    fn a_repay_the_debt_does_not_match_is_still_a_loss() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        // Paid 100, the debt did not move.
        let (loss, _, kind) = manage_loss_for(u(1000), u(1000), u(100), u(0), bps, bps, true);
        assert_eq!((loss, kind), (u(100), "decrease"));
        // Paid 100, the debt fell by 40.
        let (loss, ..) = manage_loss_for(u(1000), u(960), u(100), u(0), bps, bps, true);
        assert_eq!(loss, u(60));
        // Paid 100, the debt ROSE by 10: both count.
        let (loss, _, kind) = manage_loss_for(u(1000), u(1010), u(100), u(0), bps, bps, true);
        assert_eq!((loss, kind), (u(110), "increase"));
    }

    /// An asset position whose signed leaf says debt, withdrawn, its funds never reaching the Safe.
    /// The module checks nothing for a debt that falls with no outflow, so the loss check must: the
    /// asset formula, the whole fall. Dust paid out changes nothing; what did come in is set against
    /// it.
    #[test]
    fn a_debt_that_falls_by_more_than_was_paid_is_a_loss() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        let (loss, _, kind) = manage_loss_for(u(1000), u(900), u(0), u(0), bps, bps, true);
        assert_eq!((loss, kind), (u(100), "decrease"));
        let (loss, ..) = manage_loss_for(u(1000), u(900), U256::from(1u64), u(0), bps, bps, true);
        assert_eq!(loss, u(100) + U256::from(1u64));
        let (loss, ..) = manage_loss_for(u(1000), u(900), u(0), u(60), bps, bps, true);
        assert_eq!(loss, u(40));
        // Each equals the asset formula's reading.
        for (out, inn) in [(u(0), u(0)), (U256::from(1u64), u(0)), (u(0), u(60))] {
            assert_eq!(
                manage_loss_for(u(1000), u(900), out, inn, bps, bps, true),
                manage_loss(u(1000), u(900), out, inn, bps, bps),
            );
        }
    }

    /// A repay from collateral inside the protocol, with no Safe outflow, is a loss of the whole
    /// fall. The line is the module's own decrease tolerance: a fall within it of what was paid is
    /// a repay, one wei beyond it is not.
    #[test]
    fn a_repay_with_no_safe_outflow_is_a_loss() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        let (loss, ..) = manage_loss_for(u(1000), u(500), u(0), u(0), bps, bps, true);
        assert_eq!(loss, u(500));
        // Paid 100: a fall up to 100.5 (50 bps) is a repay, about nothing.
        let edge = u(100) * U256::from(10_050u64) / U256::from(10_000u64);
        let (loss, ..) = manage_loss_for(u(1000), u(1000) - edge, u(100), u(0), bps, bps, true);
        assert_eq!(loss, U256::ZERO);
        let past = edge + U256::from(1u64);
        let (loss, ..) = manage_loss_for(u(1000), u(1000) - past, u(100), u(0), bps, bps, true);
        assert_eq!(loss, past + u(100), "read as 0.1.4 did");
    }

    /// Several positions moved by one transaction Orbit can't match to one of its actions. A debt
    /// counts the other way round and the reading stays conservative: no net gain is ever
    /// credited.
    fn mv(before: u64, after: u64, is_debt: bool) -> PositionMove {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        PositionMove {
            before: u(before),
            after: u(after),
            is_debt,
        }
    }

    /// Borrow-like: collateral unchanged, the debt up by 100 and nothing received. Summed as one
    /// sign, the rise hid the loss (0); netted as a debt, the whole borrow is loss, less what came
    /// in.
    #[test]
    fn a_borrow_among_several_moves_is_a_loss_when_nothing_came_in() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        let moves = [mv(1000, 1000, false), mv(200, 300, true)];
        assert!(conservative_uses_inflow(&moves));
        let (prev, new) = conservative_values(&moves, U256::ZERO, bps);
        let (loss, _, kind) = manage_loss(prev, new, U256::ZERO, U256::ZERO, bps, bps);
        assert_eq!((loss, kind), (u(100), "decrease"));
        let (loss, ..) = manage_loss(prev, new, U256::ZERO, u(100), bps, bps);
        assert_eq!(loss, U256::ZERO, "received in full");
        // The asset fell by 100 while the debt rose by 100: both count.
        let moves = [mv(1000, 900, false), mv(200, 300, true)];
        let (prev, new) = conservative_values(&moves, U256::ZERO, bps);
        let (loss, ..) = manage_loss(prev, new, U256::ZERO, U256::ZERO, bps, bps);
        assert_eq!(loss, u(200));
        // An unknown flag (false) reads as before: the rise is not a loss.
        let moves = [mv(1000, 900, false), mv(200, 300, false)];
        let (prev, new) = conservative_values(&moves, U256::ZERO, bps);
        let (loss, ..) = manage_loss(prev, new, U256::ZERO, U256::ZERO, bps, bps);
        assert_eq!(loss, U256::ZERO, "as before");
    }

    /// Repay-like: the debt down by 100, the Safe paid 100. Netted as a debt it is no net change,
    /// and conservatively nothing is credited, so the payment counts as on any action Orbit can't
    /// match (100).
    #[test]
    fn a_repay_among_several_moves_is_not_counted_twice() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        let moves = [mv(1000, 1000, false), mv(300, 200, true)];
        let (prev, new) = conservative_values(&moves, u(100), bps);
        let (loss, ..) = manage_loss(prev, new, u(100), U256::ZERO, bps, bps);
        assert_eq!(loss, u(100));
        let old = [mv(1000, 1000, false), mv(300, 200, false)];
        let (prev, new) = conservative_values(&old, u(100), bps);
        let (loss, ..) = manage_loss(prev, new, u(100), U256::ZERO, bps, bps);
        assert_eq!(loss, u(200), "the unknown flag reads as before");
    }

    /// A debt that falls by more than the Safe paid (within the module's decrease tolerance) is
    /// read with the asset sign, so the fall counts as loss; a rise still counts as a debt.
    #[test]
    fn a_debt_fall_the_safe_did_not_pay_for_counts_among_several_moves() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        let moves = [mv(1000, 1000, false), mv(500, 0, true)];
        let (prev, new) = conservative_values(&moves, U256::ZERO, bps);
        let (loss, ..) = manage_loss(prev, new, U256::ZERO, U256::ZERO, bps, bps);
        assert_eq!(loss, u(500));
        // At the module's own tolerance it is a repay; one wei past it is not.
        let edge = u(100) * U256::from(10_050u64) / U256::from(10_000u64);
        let at = [PositionMove {
            before: u(1000),
            after: u(1000) - edge,
            is_debt: true,
        }];
        let (prev, new) = conservative_values(&at, u(100), bps);
        assert_eq!(
            manage_loss(prev, new, u(100), U256::ZERO, bps, bps).0,
            u(100)
        );
        let past = [PositionMove {
            before: u(1000),
            after: u(1000) - edge - U256::from(1u64),
            is_debt: true,
        }];
        let (prev, new) = conservative_values(&past, u(100), bps);
        assert_eq!(
            manage_loss(prev, new, u(100), U256::ZERO, bps, bps).0,
            edge + U256::from(1u64) + u(100)
        );
        // Two debts: the falls add up against what was paid, and a debt
        // that rose beside them still counts as a borrow.
        let moves = [mv(500, 400, true), mv(500, 400, true), mv(100, 150, true)];
        let (prev, new) = conservative_values(&moves, u(100), bps);
        let (loss, ..) = manage_loss(prev, new, u(100), U256::ZERO, bps, bps);
        assert_eq!(loss, u(200) + u(100) + u(50));
    }

    /// A decrease tolerance of 100% or more never lets a debt fall count as paid for.
    #[test]
    fn an_unbounded_decrease_tolerance_never_credits_a_debt_fall() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let moves = [mv(1000, 850, true)];
        // 150 fallen, 100 paid: within 2x the payment, but never paid for.
        for bps in [10_000u64, 20_000] {
            let bps = U256::from(bps);
            let (prev, new) = conservative_values(&moves, u(100), bps);
            let (loss, ..) = manage_loss(prev, new, u(100), U256::ZERO, bps, bps);
            assert_eq!(loss, u(250), "{bps}");
        }
        // Below 100% the guard is as before.
        let bps = U256::from(9_999u64);
        let (prev, new) = conservative_values(&moves, u(100), bps);
        assert_eq!(
            manage_loss(prev, new, u(100), U256::ZERO, bps, bps).0,
            u(100)
        );
    }

    /// A move of unknown sign takes the larger loss against the smaller allowance. Here the
    /// smaller loss (the asset reading, 0) has the smaller allowance, and that allowance is used.
    #[test]
    fn either_sign_takes_the_larger_loss_and_the_smaller_allowance() {
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let (inc, dec) = (U256::from(10u64), U256::from(50u64));
        let m = mv(1000, 1100, false);
        let read = |is_debt| {
            let (p, n) = conservative_values(&[PositionMove { is_debt, ..m }], u(50), dec);
            manage_loss(p, n, u(50), U256::ZERO, inc, dec)
        };
        let (asset, debt) = (read(false), read(true));
        assert!(asset.0 < debt.0 && asset.1 < debt.1, "{asset:?} {debt:?}");
        let (loss, allowed, kind) = either_sign_loss(m, u(50), U256::ZERO, inc, dec);
        assert_eq!((loss, allowed, kind), (debt.0, asset.1, debt.2));
    }

    /// With no debt among the moves the reading is exactly the summed values, never a net gain
    /// credited.
    #[test]
    fn assets_only_read_as_before() {
        let bps = U256::from(50u64);
        let moves = [mv(1000, 900, false), mv(50, 120, false)];
        assert_eq!(
            conservative_values(&moves, U256::ZERO, bps),
            (mv(1050, 0, false).before, mv(1020, 0, false).before)
        );
        assert!(conservative_uses_inflow(&moves));
        let up = [mv(1000, 1100, false)];
        assert_eq!(
            conservative_values(&up, U256::ZERO, bps),
            (mv(1100, 0, false).before, mv(1100, 0, false).before)
        );
        assert!(!conservative_uses_inflow(&up));
    }

    /// The asset formula, and so an unknown debt flag (callers pass `false`), is exactly
    /// `manage_loss`.
    #[test]
    fn the_asset_formula_is_unchanged() {
        let bps = [U256::ZERO, U256::from(50u64), U256::from(100u64)];
        let v = [0u64, 1, 500, 999, 1000, 1001, 1500];
        for prev in v {
            for new in v {
                for out in v {
                    for inn in v {
                        for (i, d) in bps.iter().zip(bps.iter().rev()) {
                            let a = (U256::from(prev), U256::from(new));
                            let f = (U256::from(out), U256::from(inn));
                            assert_eq!(
                                manage_loss_for(a.0, a.1, f.0, f.1, *i, *d, false),
                                manage_loss(a.0, a.1, f.0, f.1, *i, *d),
                            );
                        }
                    }
                }
                assert_eq!(
                    manage_uses_inflow(U256::from(prev), U256::from(new), false),
                    new < prev
                );
            }
        }
    }

    /// An ERC-721 `Transfer(from, to, id)`: all three indexed, no data.
    fn ticket(nft: Address, from: Address, to: Address, id: u64) -> alloy::rpc::types::Log {
        use crate::chain::module::IERC20;
        use alloy::sol_types::SolEvent as _;
        alloy::rpc::types::Log {
            inner: alloy::primitives::Log::new_unchecked(
                nft,
                vec![
                    IERC20::Transfer::SIGNATURE_HASH,
                    from.into_word(),
                    to.into_word(),
                    U256::from(id).into(),
                ],
                alloy::primitives::Bytes::new(),
            ),
            ..Default::default()
        }
    }

    /// A ticket the Safe burns is valued by what its own contract pays the Safe in the same
    /// transaction, when that contract is a call target of the managed instruction; every other
    /// amount-less outflow is still refused.
    #[test]
    fn a_burned_ticket_paid_out_by_its_issuer_is_valued_by_the_payout() {
        let safe = Address::repeat_byte(0x5a);
        let queue = Address::repeat_byte(0x2c);
        let stock = Address::repeat_byte(0xb2);
        let elsewhere = Address::repeat_byte(0x77);
        let burn = ticket(queue, safe, Address::ZERO, 7);
        let paid = transfer(stock, queue, safe, 1_009);

        let claim = [burn.clone(), paid.clone()];
        assert_eq!(unpriceable_outflow(&claim, safe, &[], &[queue]), None);
        assert_eq!(
            safe_transfer_tokens(&claim, safe, &[queue]),
            (vec![stock], vec![])
        );
        // The same claim when the ticket's contract is not a call target: refused.
        assert_eq!(unpriceable_outflow(&claim, safe, &[], &[]), Some(queue));
        assert_eq!(
            unpriceable_outflow(&claim, safe, &[], &[elsewhere]),
            Some(queue)
        );

        // No payout, a zero payout, or a payout from another contract: refused as before.
        for logs in [
            vec![burn.clone()],
            vec![burn.clone(), transfer(stock, queue, safe, 0)],
            vec![burn.clone(), transfer(stock, elsewhere, safe, 1_009)],
            vec![burn.clone(), transfer(stock, queue, elsewhere, 1_009)],
        ] {
            assert_eq!(
                unpriceable_outflow(&logs, safe, &[], &[queue]),
                Some(queue),
                "{logs:?}"
            );
        }
        // The ticket sent anywhere but the zero address is not a redemption.
        let sent = [ticket(queue, safe, elsewhere, 7), paid.clone()];
        assert_eq!(unpriceable_outflow(&sent, safe, &[], &[queue]), Some(queue));
    }

    /// One payout covers one burn: two tickets of the same contract burned against a single
    /// payout are refused; two payouts cover them.
    #[test]
    fn one_payout_never_covers_several_burned_tickets() {
        let safe = Address::repeat_byte(0x5a);
        let queue = Address::repeat_byte(0x2c);
        let stock = Address::repeat_byte(0xb2);
        let two_burns = [
            ticket(queue, safe, Address::ZERO, 7),
            ticket(queue, safe, Address::ZERO, 8),
        ];
        let one_paid = [
            two_burns[0].clone(),
            two_burns[1].clone(),
            transfer(stock, queue, safe, 1_009),
        ];
        assert_eq!(
            unpriceable_outflow(&one_paid, safe, &[], &[queue]),
            Some(queue)
        );
        let two_paid = [
            two_burns[0].clone(),
            two_burns[1].clone(),
            transfer(stock, queue, safe, 1_009),
            transfer(stock, queue, safe, 2_018),
        ];
        assert_eq!(unpriceable_outflow(&two_paid, safe, &[], &[queue]), None);
    }

    /// orbit-mcp#206: an early exit from a position whose NFT the valuation does not count (a
    /// vault that burns the Safe's receipt NFT and refunds part of the deposit) must not be
    /// valued by that refund; it stays unpriceable, as any amount-less outflow. The vault is not a
    /// call target of a matched claim instruction, so its burn is never a redemption.
    #[test]
    fn a_partial_refund_for_an_uncounted_position_nft_is_not_valued_by_the_refund() {
        let safe = Address::repeat_byte(0x5a);
        let vault = Address::repeat_byte(0x3d);
        let usdc = Address::repeat_byte(0xc0);
        // Deposited 1_000, refunded 600 on early exit.
        let logs = [
            ticket(vault, safe, Address::ZERO, 1),
            transfer(usdc, vault, safe, 600),
        ];
        assert_eq!(unpriceable_outflow(&logs, safe, &[], &[]), Some(vault));
    }

    /// orbit-mcp#201: three matured redeem-queue claims (representative amounts, at about 1.008,
    /// 1.009 and 1.010 assets per share). Each burns the claim ticket and pays the stock out; each
    /// is now valued by that payout, counted as an inflow, and so never reads as a loss.
    #[test]
    fn matured_redeem_queue_claims_are_valued_by_their_payout_not_counted_as_loss() {
        let safe = Address::repeat_byte(0x5a);
        let e18 = 1_000_000_000_000_000_000u64;
        let claims: [(u8, u64, u64); 3] = [
            (0x21, 4 * e18, 4_032_000_000_000_000_000),
            (0x22, 2 * e18, 2_018_000_000_000_000_000),
            (0x23, 3 * e18, 3_030_000_000_000_000_000),
        ];
        for (n, (byte, shares, assets)) in claims.into_iter().enumerate() {
            let queue = Address::repeat_byte(byte);
            let stock = Address::repeat_byte(byte ^ 0x80);
            let paid = transfer(stock, queue, safe, assets);
            let logs = [ticket(queue, safe, Address::ZERO, n as u64 + 1), paid];
            assert_eq!(
                unpriceable_outflow(&logs, safe, &[], &[queue]),
                None,
                "claim {n}"
            );
            let (tokens, refused) = safe_transfer_tokens(&logs, safe, &[queue]);
            assert!(refused.is_empty(), "claim {n}");
            let flows = safe_token_flows(&logs, safe, &tokens);
            assert_eq!(
                flows,
                vec![(stock, U256::from(assets), U256::ZERO)],
                "claim {n}"
            );
            // The pending redemption the position carried is what was paid: at or above par,
            // so the claim's drop in position value is covered by the inflow.
            assert!(assets >= shares, "claim {n}");
        }
    }

    /// The inner claim entry a redeem queue exposes (`claimAssets`).
    const CLAIM: [u8; 4] = [0x66, 0x16, 0x03, 0xe0];

    /// A weiroll command word: selector, flags, unused indices and output, then the target.
    fn command(selector: [u8; 4], flags: u8, target: Address) -> B256 {
        let mut word = [0xffu8; 32];
        word[..4].copy_from_slice(&selector);
        word[4] = flags;
        word[12..].copy_from_slice(target.as_slice());
        B256::from(word)
    }

    /// An exact `managePosition` call whose matched management instruction runs `commands`.
    fn claim_call(commands: Vec<B256>) -> Vec<u8> {
        let mut mgmt = instruction(0);
        mgmt.commands = commands;
        encode(mgmt, instruction(1))
    }

    /// orbit-mcp#206: only `CALL` and `VALUECALL` targets of an exact, matched call are issuers;
    /// a target the instruction only reads (`STATICCALL`) is not, and neither is a duplicate twice.
    #[test]
    fn issuers_are_the_call_and_valuecall_targets_of_the_management_instruction() {
        let queue = Address::repeat_byte(0x2c);
        let other = Address::repeat_byte(0x2d);
        let oracle = Address::repeat_byte(0x2e);
        let calldata = claim_call(vec![
            command(CLAIM, 0x01, queue),
            command(CLAIM, 0x03, other),
            command(CLAIM, 0x02, oracle),
            command(CLAIM, 0x81, queue),
        ]);
        assert_eq!(redemption_issuers(&calldata), vec![queue, other]);
    }

    /// A ticket whose contract the instruction only static-calls is refused.
    #[test]
    fn a_ticket_only_static_called_is_not_an_issuer_and_its_burn_is_refused() {
        let safe = Address::repeat_byte(0x5a);
        let queue = Address::repeat_byte(0x2c);
        let stock = Address::repeat_byte(0xb2);
        let issuers = redemption_issuers(&claim_call(vec![command(CLAIM, 0x02, queue)]));
        assert!(issuers.is_empty(), "{issuers:?}");
        let logs = [
            ticket(queue, safe, Address::ZERO, 7),
            transfer(stock, queue, safe, 1_009),
        ];
        assert_eq!(unpriceable_outflow(&logs, safe, &[], &issuers), Some(queue));
    }

    /// An extended command's indices word is skipped, never read as a command: a word whose low
    /// 20 bytes are the ticket's contract does not make it a target. An extended command with no
    /// indices word after it fails closed.
    #[test]
    fn an_extended_commands_indices_word_never_yields_a_target() {
        let safe = Address::repeat_byte(0x5a);
        let queue = Address::repeat_byte(0x2c);
        let router = Address::repeat_byte(0x3e);
        let stock = Address::repeat_byte(0xb2);
        // Read as a command, this indices word would be a CALL to the queue.
        let indices = command(CLAIM, 0x01, queue);
        let issuers = redemption_issuers(&claim_call(vec![command(CLAIM, 0x41, router), indices]));
        assert_eq!(issuers, vec![router]);
        let logs = [
            ticket(queue, safe, Address::ZERO, 7),
            transfer(stock, queue, safe, 1_009),
        ];
        assert_eq!(unpriceable_outflow(&logs, safe, &[], &issuers), Some(queue));
        // Extended on the last word: no indices to skip, nothing trusted.
        assert!(
            redemption_issuers(&claim_call(vec![
                command(CLAIM, 0x01, queue),
                command(CLAIM, 0x41, queue),
            ]))
            .is_empty()
        );
    }

    /// A command type the module's VM refuses (delegatecall) fails the whole decode closed.
    #[test]
    fn a_command_the_vm_refuses_gives_no_issuers() {
        let queue = Address::repeat_byte(0x2c);
        assert!(
            redemption_issuers(&claim_call(vec![
                command(CLAIM, 0x01, queue),
                command(CLAIM, 0x00, queue),
            ]))
            .is_empty()
        );
    }

    /// No issuers from a call that is not one exact, matched `managePosition`: no accounting, a
    /// mismatched accounting, trailing bytes, or another entry point.
    #[test]
    fn an_inexact_or_unmatched_call_gives_no_issuers() {
        let queue = Address::repeat_byte(0x2c);
        let mut mgmt = instruction(0);
        mgmt.commands = vec![command(CLAIM, 0x01, queue)];
        let mut other = instruction(1);
        other.positionId = U256::from(8u64);
        let mut trailing = claim_call(vec![command(CLAIM, 0x01, queue)]);
        trailing.push(0);
        for calldata in [
            encode(mgmt.clone(), instruction(0)),
            encode(mgmt.clone(), other),
            trailing,
            vec![0u8; 4],
        ] {
            assert!(redemption_issuers(&calldata).is_empty());
        }
        assert_eq!(
            redemption_issuers(&claim_call(vec![command(CLAIM, 0x01, queue)])),
            vec![queue]
        );
    }

    /// Two `managePosition` instructions in one transaction (a batch, or two calls back to back):
    /// the ticket's contract, a target of only one of them, is never an issuer for the other, so
    /// the whole transaction gets no issuers and the burn is refused.
    #[test]
    fn a_ticket_targeted_by_another_instruction_of_a_batch_is_refused() {
        use alloy::sol_types::SolValue as _;
        let safe = Address::repeat_byte(0x5a);
        let queue = Address::repeat_byte(0x2c);
        let router = Address::repeat_byte(0x3e);
        let stock = Address::repeat_byte(0xb2);
        let mut claim = instruction(0);
        claim.commands = vec![command(CLAIM, 0x01, queue)];
        let mut swap = instruction(0);
        swap.positionId = U256::from(9u64);
        swap.commands = vec![command([0x12, 0x34, 0x56, 0x78], 0x01, router)];
        let mut swap_acct = instruction(1);
        swap_acct.positionId = U256::from(9u64);

        let signature = IMakinaXModule::managePositionCall::SIGNATURE;
        let args = &signature["managePosition(".len()..signature.len() - 1];
        let tuple = &args[..(args.len() - 1) / 2];
        let selector =
            alloy::primitives::keccak256(format!("managePositionBatch({tuple}[],{tuple}[])"));
        let mut batch = selector[..4].to_vec();
        batch.extend(
            (
                vec![swap.clone(), claim.clone()],
                vec![swap_acct.clone(), instruction(1)],
            )
                .abi_encode_params(),
        );
        let mut back_to_back = encode(swap, swap_acct);
        back_to_back.extend(encode(claim, instruction(1)));

        let logs = [
            ticket(queue, safe, Address::ZERO, 7),
            transfer(stock, queue, safe, 1_009),
        ];
        for calldata in [batch, back_to_back] {
            let issuers = redemption_issuers(&calldata);
            assert!(issuers.is_empty(), "{issuers:?}");
            assert_eq!(unpriceable_outflow(&logs, safe, &[], &issuers), Some(queue));
        }
    }

    /// End to end: the claim's own calldata makes the queue an issuer, so its burned ticket is
    /// valued by the payout; the same receipt under a call that does not target the queue is not.
    #[test]
    fn a_claim_targeting_the_ticket_contract_is_valued_and_one_that_does_not_is_refused() {
        let safe = Address::repeat_byte(0x5a);
        let queue = Address::repeat_byte(0x2c);
        let router = Address::repeat_byte(0x3e);
        let stock = Address::repeat_byte(0xb2);
        let logs = [
            ticket(queue, safe, Address::ZERO, 7),
            transfer(stock, queue, safe, 1_009),
        ];
        let target = redemption_issuers(&claim_call(vec![command(CLAIM, 0x01, queue)]));
        assert_eq!(unpriceable_outflow(&logs, safe, &[], &target), None);
        let not_target = redemption_issuers(&claim_call(vec![command(CLAIM, 0x01, router)]));
        assert_eq!(
            unpriceable_outflow(&logs, safe, &[], &not_target),
            Some(queue)
        );
    }
}
