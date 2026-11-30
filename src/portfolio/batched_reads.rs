//! A portfolio reading's plain contract reads, at one block.
//!
//! Module getters, idle `balanceOf` and token `symbol`/`decimals` go out as one
//! Multicall3 `aggregate3` per group, pinned to the reading's block (so every
//! figure is from the same block). Where Multicall3 has no code, or the node
//! refuses the batch, each read goes out on its own, at the same block, one
//! after another.
//!
//! Reads that need `msg.sender` to be the operator (`accountForPositionBatch`)
//! and reads whose revert data a reading decodes (oracle prices) are NOT
//! batched: Multicall3 would change the sender, and its batch answer keeps
//! only success/failure.
//!
//! Also here: process-life caches for facts that never change for a
//! connection — the chain id an endpoint set answers — and the accounting
//! currency's symbol/decimals, kept in the indexer's token metadata (the same
//! persisted table the idle balances already use).

use std::{
    collections::BTreeSet,
    sync::{Mutex, OnceLock},
};

use alloy::{
    primitives::{Address, B256, Bytes, U256},
    providers::Provider,
    rpc::types::TransactionRequest,
    sol_types::SolCall,
    transports::{RpcError, TransportErrorKind},
};

use crate::{
    chain::RootProvider,
    chain::module::{IERC20, IMakinaXModule},
    onboard::reference_reads::{MULTICALL3, batch_answers, batch_calldata},
    reads::balances::{self, TokenBalance},
};

/// The connection could not be asked at all (a transport failure: a refused
/// or reset connection, an HTTP error, a timeout). Never "the read reverted".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unasked(pub String);

fn transport(e: &RpcError<TransportErrorKind>) -> bool {
    !matches!(e, RpcError::ErrorResp(_))
}

async fn eth_call_at(
    provider: &RootProvider,
    to: Address,
    data: Vec<u8>,
    block: u64,
) -> Result<Option<Bytes>, Unasked> {
    let tx = TransactionRequest::default().to(to).input(data.into());
    match provider.call(tx).block(block.into()).await {
        Ok(b) => Ok(Some(b)),
        Err(e) if transport(&e) => Err(Unasked(e.to_string())),
        // The node answered with an error (a revert, an unknown selector, a
        // pruned state): that one read has no value.
        Err(_) => Ok(None),
    }
}

/// One answer per call at `block`: `Some(bytes)` the call's return data,
/// `None` the call failed (reverted, or the node refused it).
///
/// One Multicall3 request when it answers; otherwise each call on its own.
pub(crate) async fn read_at(
    provider: &RootProvider,
    calls: &[(Address, Vec<u8>)],
    block: u64,
) -> Result<Vec<Option<Bytes>>, Unasked> {
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(ret) = eth_call_at(provider, MULTICALL3, batch_calldata(calls), block).await?
        && !ret.is_empty()
        && let Some(answers) = batch_answers(&ret, calls.len())
    {
        return Ok(answers);
    }
    // No Multicall3 here (empty code answers empty), or the batch itself was
    // refused: the reads one by one, never in parallel.
    let mut out = Vec::with_capacity(calls.len());
    for (to, data) in calls {
        out.push(eth_call_at(provider, *to, data.clone(), block).await?);
    }
    Ok(out)
}

/// The module's guardrail getters and accounting currency at one block.
/// `None`: that getter failed (or the module does not have it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ModuleFacts {
    pub operating_mode: Option<u8>,
    pub lockdown_mode: Option<bool>,
    pub paused: Option<bool>,
    pub suspended: Option<bool>,
    pub root: Option<B256>,
    pub max_swap_loss_bps: Option<U256>,
    pub max_increase_loss_bps: Option<U256>,
    pub max_decrease_loss_bps: Option<U256>,
    pub cooldown: Option<U256>,
    pub accounting_currency: Option<Address>,
}

fn decode<C: SolCall>(b: &Option<Bytes>) -> Option<C::Return> {
    b.as_ref().and_then(|b| C::abi_decode_returns(b).ok())
}

/// Every guardrail getter of `module` at `block`, in one request where
/// Multicall3 is deployed.
pub(crate) async fn module_facts(
    provider: &RootProvider,
    module: Address,
    block: u64,
) -> Result<ModuleFacts, Unasked> {
    use IMakinaXModule as M;
    let calls: Vec<(Address, Vec<u8>)> = vec![
        (module, M::operatingModeCall {}.abi_encode()),
        (module, M::lockdownModeCall {}.abi_encode()),
        (module, M::pausedCall {}.abi_encode()),
        (module, M::suspendedByProviderCall {}.abi_encode()),
        (module, M::allowedInstrRootCall {}.abi_encode()),
        (module, M::maxSwapLossBpsCall {}.abi_encode()),
        (module, M::maxPositionIncreaseLossBpsCall {}.abi_encode()),
        (module, M::maxPositionDecreaseLossBpsCall {}.abi_encode()),
        (module, M::instrCooldownDurationCall {}.abi_encode()),
        (module, M::accountingCurrencyCall {}.abi_encode()),
    ];
    let a = read_at(provider, &calls, block).await?;
    Ok(ModuleFacts {
        operating_mode: decode::<M::operatingModeCall>(&a[0]),
        lockdown_mode: decode::<M::lockdownModeCall>(&a[1]),
        paused: decode::<M::pausedCall>(&a[2]),
        suspended: decode::<M::suspendedByProviderCall>(&a[3]),
        root: decode::<M::allowedInstrRootCall>(&a[4]),
        max_swap_loss_bps: decode::<M::maxSwapLossBpsCall>(&a[5]),
        max_increase_loss_bps: decode::<M::maxPositionIncreaseLossBpsCall>(&a[6]),
        max_decrease_loss_bps: decode::<M::maxPositionDecreaseLossBpsCall>(&a[7]),
        cooldown: decode::<M::instrCooldownDurationCall>(&a[8]),
        accounting_currency: decode::<M::accountingCurrencyCall>(&a[9]),
    })
}

/// A token's `(symbol, decimals)` read at `block` (both best-effort).
pub(crate) async fn token_meta(
    provider: &RootProvider,
    token: Address,
    block: u64,
) -> Result<(Option<String>, Option<u8>), Unasked> {
    let calls = vec![
        (token, IERC20::symbolCall {}.abi_encode()),
        (token, IERC20::decimalsCall {}.abi_encode()),
    ];
    let a = read_at(provider, &calls, block).await?;
    Ok((
        decode::<IERC20::symbolCall>(&a[0]),
        decode::<IERC20::decimalsCall>(&a[1]),
    ))
}

/// The Safe's balance of every token at `block`, in one request where
/// Multicall3 is deployed: a token with metadata already known costs one
/// entry (`balanceOf`), one without three (`balanceOf`, `symbol`,
/// `decimals`). Every balance must answer (a failed one fails the reading);
/// metadata stays best-effort.
pub(crate) async fn balances_at(
    provider: &RootProvider,
    safe: Address,
    tokens: &[(Address, Option<(Option<String>, Option<u8>)>)],
    block: u64,
) -> crate::Result<Vec<TokenBalance>> {
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let mut calls = Vec::new();
    for (token, meta) in tokens {
        calls.push((*token, IERC20::balanceOfCall { account: safe }.abi_encode()));
        if meta.is_none() {
            calls.push((*token, IERC20::symbolCall {}.abi_encode()));
            calls.push((*token, IERC20::decimalsCall {}.abi_encode()));
        }
    }
    let tx = TransactionRequest::default()
        .to(MULTICALL3)
        .input(batch_calldata(&calls).into());
    let batch = match provider.call(tx).block(block.into()).await {
        Ok(ret) if !ret.is_empty() => batch_answers(&ret, calls.len()),
        Ok(_) => None,
        Err(e) if transport(&e) => {
            return Err(crate::Error::Rpc(format!("balanceOf batch: {e}")));
        }
        Err(_) => None,
    };
    let Some(answers) = batch else {
        // No Multicall3: the existing one-by-one reads, at the same block.
        return balances::read_balances_cached_at(provider, safe, tokens, Some(block))
            .await
            .map_err(Into::into);
    };
    let mut at = answers.into_iter();
    let mut out = Vec::with_capacity(tokens.len());
    for (token, meta) in tokens {
        let bal = at
            .next()
            .flatten()
            .and_then(|b| IERC20::balanceOfCall::abi_decode_returns(&b).ok())
            .ok_or_else(|| {
                crate::Error::Rpc(format!("balanceOf({token}): no answer at block {block}"))
            })?;
        let (symbol, decimals) = match meta {
            Some((s, d)) => (s.clone(), *d),
            None => {
                let s = at.next().flatten();
                let d = at.next().flatten();
                (
                    decode::<IERC20::symbolCall>(&s),
                    decode::<IERC20::decimalsCall>(&d),
                )
            }
        };
        out.push(TokenBalance {
            token: *token,
            symbol,
            decimals,
            balance: bal.to_string(),
            balance_hex: format!("0x{bal:x}"),
        });
    }
    Ok(out)
}

/// The endpoint sets whose chain id has been read and matched this process.
fn chain_checked() -> &'static Mutex<BTreeSet<(u64, u64)>> {
    static SEEN: OnceLock<Mutex<BTreeSet<(u64, u64)>>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// A key for one endpoint set; never the URLs themselves (they can carry keys).
fn endpoints_key(endpoints: &[String]) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    if endpoints.is_empty() {
        return None;
    }
    let mut sorted: Vec<&String> = endpoints.iter().collect();
    sorted.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    sorted.hash(&mut h);
    Some(h.finish())
}

/// Whether this endpoint set already answered `expected` this process.
pub(crate) fn chain_known(endpoints: &[String], expected: u64) -> bool {
    endpoints_key(endpoints).is_some_and(|k| {
        chain_checked()
            .lock()
            .is_ok_and(|s| s.contains(&(expected, k)))
    })
}

/// Remember a MATCHING chain id for this endpoint set (a mismatch or an
/// unanswered read is never remembered). A provider built without its
/// endpoint list is never cached.
pub(crate) fn remember_chain(endpoints: &[String], expected: u64) {
    if let Some(k) = endpoints_key(endpoints)
        && let Ok(mut s) = chain_checked().lock()
    {
        s.insert((expected, k));
    }
}

#[cfg(test)]
#[path = "batched_reads_tests.rs"]
mod tests;
