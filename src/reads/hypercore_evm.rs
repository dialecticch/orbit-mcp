//! Bounded read-only Core token linkage and module-oracle USD display values.
//! Linking is identity/decimal evidence, not fungibility or settlement proof.
//! Wire ABI: https://github.com/emo-eth/hyperevm-tools/blob/main/src/L1Read.sol
//! Protocol semantics: Hyperliquid Docs / HyperCore <> HyperEVM transfers.
use super::{
    hypercore::ManagedCore,
    hypercore_account::{AccountMode, CoreSnapshot, Freshness},
    hypercore_prices::{SpotPrices, Token, USDC_ID, parts, product, signed, truncate_scale},
};
use crate::chain::{
    RootProvider,
    module::{IERC20, IMakinaXModule, IOracleRegistry},
};
use alloy::{
    primitives::{Address, B256, Bytes, TxKind, U256, address, keccak256},
    providers::Provider,
    rpc::types::TransactionRequest,
    sol,
    sol_types::SolValue,
};
use futures::{StreamExt, stream};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
const TOKEN_INFO: Address = address!("000000000000000000000000000000000000080c");
const HYPE_ID: u128 = 0x0d01dc56dcaaca66ad901c959b4011ec;
const MAX_TOKENS: usize = 32;
/// The decimals of the USD basis the NAV counts in.
pub(super) const USD_DECIMALS: usize = 18;
sol! {
    struct CoreTokenInfo {
        string name;
        uint64[] spots;
        uint64 deployerTradingFeeShare;
        address deployer;
        address evmContract;
        uint8 szDecimals;
        uint8 weiDecimals;
        int8 evmExtraWeiDecimals;
    }
}
pub struct EvmScope {
    pub provider: RootProvider,
    pub module: Address,
    /// Every configured endpoint, for same-block failover of pinned reads.
    pub endpoints: Vec<String>,
    /// Where a server-sent Retry-After is shared between processes.
    pub state_dir: Option<std::path::PathBuf>,
    /// The signed quote reference for this Safe's installed packages; `Err` when two of them
    /// disagree.
    pub quote_ref: Result<Option<crate::packages::CoreQuoteRef>, &'static str>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TokenLink {
    pub core_token: u64,
    pub core_token_id: String,
    pub chain_id: u64,
    pub asset_kind: &'static str,
    pub contract: Option<Address>,
    pub system_address: Address,
    pub core_decimals: u8,
    pub evm_decimals: u8,
    pub block: u64,
    pub block_hash: B256,
    pub code_hash: Option<B256>,
    pub status: &'static str,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct QuoteUsd {
    pub quote_token: u64,
    pub quote_token_id: String,
    pub quote_contract: Address,
    pub module: Address,
    pub usd_per_quote_unit: String,
    pub block: u64,
    pub block_hash: B256,
    pub observed_at_ms: u64,
    pub source: &'static str,
    /// Which contract priced the quote: `core_linked_contract` or `package_declared_reference`.
    pub basis: &'static str,
}
/// A link or quote issue attributed to the Core token it concerns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TokenIssue {
    pub token: u64,
    pub coin: Option<String>,
    pub issue: &'static str,
}
fn token_issue(prices: &SpotPrices, token: u64, issue: &'static str) -> TokenIssue {
    TokenIssue {
        token,
        coin: prices.identities.get(&token).map(|t| t.name.clone()),
        issue,
    }
}
struct Captured {
    links: BTreeMap<u64, TokenLink>,
    quote: Option<QuoteUsd>,
    issues: Vec<&'static str>,
    token_issues: Vec<TokenIssue>,
}
fn decode_info(raw: &[u8], token: &Token) -> Result<CoreTokenInfo, &'static str> {
    if raw.len() > 16 * 1024 {
        return Err("core_token_info_oversized");
    }
    let info = CoreTokenInfo::abi_decode(raw).map_err(|_| "core_token_info_invalid")?;
    if info.name != token.name
        || Some(u64::from(info.weiDecimals)) != token.details["weiDecimals"].as_u64()
        || Some(u64::from(info.szDecimals)) != token.details["szDecimals"].as_u64()
    {
        return Err("core_token_info_metadata_mismatch");
    }
    if info.weiDecimals > 36
        || info.szDecimals > info.weiDecimals
        || !(-2..=18).contains(&info.evmExtraWeiDecimals)
    {
        return Err("core_token_decimals_invalid");
    }
    Ok(info)
}
fn system_address(index: u64) -> Address {
    let mut bytes = [0u8; 20];
    bytes[0] = 0x20;
    bytes[12..].copy_from_slice(&index.to_be_bytes());
    Address::from(bytes)
}
/// The token-info precompile for one Core token.
///
/// Read first through the same-block failover reader on every configured endpoint; only when no
/// endpoint serves the pinned block is it asked at `latest`. That is sound because the result is
/// fixed token metadata (name, decimals, linked contract), used only when it equals Hyperliquid's
/// `spotMeta` entry (`decode_info`) and, for the link, the declared contract, whose code and
/// `decimals()` are read at the pinned block.
async fn token_info(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    index: u64,
    token: &Token,
    block: u64,
) -> Result<CoreTokenInfo, &'static str> {
    let index32 = u32::try_from(index).map_err(|_| "core_token_index_unsupported")?;
    let input = Bytes::from(index32.abi_encode());
    let raw =
        // No second pass: a node that can't serve the pinned read falls back to `latest` below,
        // inside a 3 s budget.
        match crate::reads::pinned_call::pinned_call_single_pass(ep, TOKEN_INFO, input.clone(), block)
            .await
        {
            Ok(raw) if !raw.is_empty() => raw,
            _ => {
                let request = TransactionRequest {
                    to: Some(TxKind::Call(TOKEN_INFO)),
                    input: input.into(),
                    gas: Some(1_200_000),
                    ..Default::default()
                };
                ep.primary
                    .call(request)
                    .block(alloy::eips::BlockId::latest())
                    .await
                    .map_err(|_| "core_token_info_unavailable")?
            }
        };
    decode_info(&raw, token)
}
async fn link(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    index: u64,
    token: &Token,
    block: u64,
    hash: B256,
) -> Result<TokenLink, &'static str> {
    let provider = ep.primary;
    let info = token_info(ep, index, token, block).await?;
    let native = token.id == HYPE_ID && index == 150 && token.name == "HYPE";
    let mut fallback = false;
    let (contract, evm_decimals, code_hash, system) = if native {
        if !info.evmContract.is_zero() || !token.details["evmContract"].is_null() {
            return Err("core_native_identity_mismatch");
        }
        (None, 18, None, Address::repeat_byte(0x22))
    } else {
        let declaration = &token.details["evmContract"];
        let address = declaration["address"]
            .as_str()
            .and_then(|s| s.parse::<Address>().ok())
            .filter(|a| !a.is_zero())
            .ok_or("core_token_link_unavailable")?;
        if address != info.evmContract
            || declaration["evm_extra_wei_decimals"].as_i64()
                != Some(i64::from(info.evmExtraWeiDecimals))
        {
            return Err("core_token_link_metadata_mismatch");
        }
        let expected = i16::from(info.weiDecimals) + i16::from(info.evmExtraWeiDecimals);
        if !(0..=36).contains(&expected) {
            return Err("core_token_decimals_invalid");
        }
        let code = provider
            .get_code_at(address)
            .block_id(block.into())
            .await
            .map_err(|_| "core_linked_code_unavailable")?;
        if code.is_empty() || code.len() > 128 * 1024 {
            return Err("core_linked_code_invalid");
        }
        let answer = IERC20::new(address, provider)
            .decimals()
            .block(block.into())
            .call()
            .await;
        let decimals = match answer {
            Ok(decimals) => {
                if i16::from(decimals) != expected {
                    return Err("core_linked_decimals_mismatch");
                }
                decimals
            }
            // The linked contract was reached and can't answer `decimals()` (e.g. Hyperliquid's
            // USDC, token 0, reverts); Hyperliquid's own token metadata gives the decimals.
            Err(e) if contract_cannot_answer(&e) => {
                fallback = true;
                core_metadata_decimals(token, &info)?
            }
            // A failed read (busy, down, timed out) stays unconfirmed.
            Err(_) => return Err("core_linked_decimals_unavailable"),
        };
        (
            Some(address),
            decimals,
            Some(keccak256(&code)),
            system_address(index),
        )
    };
    Ok(TokenLink {
        core_token: index,
        core_token_id: format!("{:#034x}", token.id),
        chain_id: 999,
        asset_kind: if native { "native" } else { "erc20" },
        contract,
        system_address: system,
        core_decimals: info.weiDecimals,
        evm_decimals,
        block,
        block_hash: hash,
        code_hash,
        status: if fallback {
            "verified_identity_decimals_from_core_metadata_not_fungibility"
        } else {
            "verified_identity_and_decimals_not_fungibility"
        },
    })
}

/// True when the node answered and the linked contract itself can't give `decimals()`: a revert, or
/// no or undecodable return data. A read that never reached the contract is false, so it stays
/// unconfirmed (fail closed).
fn contract_cannot_answer(e: &alloy::contract::Error) -> bool {
    match e {
        alloy::contract::Error::ZeroData(..) | alloy::contract::Error::AbiError(_) => true,
        alloy::contract::Error::TransportError(t) => t
            .as_error_resp()
            .is_some_and(|p| p.message.to_ascii_lowercase().contains("revert")),
        _ => false,
    }
}

/// A Core token's HyperEVM decimals from Hyperliquid's own token metadata (`spotMeta`, the first
/// half of the `spotMetaAndAssetCtxs` body): `weiDecimals + evm_extra_wei_decimals`. Used only when
/// the linked contract can't answer; it must be present and agree with the token-info precompile at
/// the pinned block, otherwise the token stays unconfirmed.
fn core_metadata_decimals(token: &Token, info: &CoreTokenInfo) -> Result<u8, &'static str> {
    let wei = token.details["weiDecimals"].as_u64();
    let sz = token.details["szDecimals"].as_u64();
    let extra = token.details["evmContract"]["evm_extra_wei_decimals"].as_i64();
    let (Some(wei), Some(sz), Some(extra)) = (wei, sz, extra) else {
        return Err("core_linked_decimals_unavailable");
    };
    if wei != u64::from(info.weiDecimals)
        || sz != u64::from(info.szDecimals)
        || extra != i64::from(info.evmExtraWeiDecimals)
    {
        return Err("core_token_info_metadata_mismatch");
    }
    u8::try_from(
        i64::try_from(wei)
            .ok()
            .and_then(|w| w.checked_add(extra))
            .unwrap_or(-1),
    )
    .ok()
    .filter(|d| *d <= 36)
    .ok_or("core_token_decimals_invalid")
}
/// The module oracle's USD price for one quote contract at the capture block.
async fn oracle_quote(
    scope: &EvmScope,
    index: u64,
    token_id: String,
    contract: Address,
    block: u64,
    hash: B256,
    basis: &'static str,
) -> Option<QuoteUsd> {
    let provider = &scope.provider;
    if scope.module.is_zero()
        || provider
            .get_code_at(scope.module)
            .block_id(block.into())
            .await
            .ok()?
            .is_empty()
    {
        return None;
    }
    let module = IMakinaXModule::new(scope.module, provider);
    if !module
        .accountingCurrency()
        .block(block.into())
        .call()
        .await
        .ok()?
        .is_zero()
    {
        return None;
    }
    let oracle = IOracleRegistry::new(scope.module, provider);
    if !oracle
        .isFeedRouteRegistered(contract)
        .block(block.into())
        .call()
        .await
        .ok()?
    {
        return None;
    }
    let price = oracle
        .getReferencePrice(contract)
        .block(block.into())
        .call()
        .await
        .ok()?;
    if price.is_zero() {
        return None;
    }
    let usd = product(&price.to_string(), "0.000000000000000001")?;
    Some(QuoteUsd {
        quote_token: index,
        quote_token_id: token_id,
        quote_contract: contract,
        module: scope.module,
        usd_per_quote_unit: usd,
        block,
        block_hash: hash,
        observed_at_ms: chrono::Utc::now().timestamp_millis().max(0) as u64,
        source: "configured_module_oracle_reference_usd",
        basis,
    })
}
/// Price Core quote units through the package-declared reference, with every fact read at the
/// capture block.
///
/// A `tokenInfo` miss here means the declared reference can never verify, so this read goes through
/// the same-block failover reader rather than the primary alone.
async fn declared_quote(
    scope: &EvmScope,
    declared: &crate::packages::CoreQuoteRef,
    token: &Token,
    block: u64,
    hash: B256,
) -> Result<QuoteUsd, &'static str> {
    let provider = &scope.provider;
    let index32 = u32::try_from(declared.core_token).map_err(|_| "core_token_index_unsupported")?;
    let ep = crate::reads::pinned_call::PinnedEndpoints {
        primary: provider,
        urls: &scope.endpoints,
        cooldown_dir: scope.state_dir.as_deref(),
    };
    let raw = crate::reads::pinned_call::pinned_call(
        &ep,
        TOKEN_INFO,
        Bytes::from(index32.abi_encode()),
        block,
    )
    .await
    .map_err(|_| "core_token_info_unavailable")?;
    let info = decode_info(&raw, token)?;
    let expected = i16::from(info.weiDecimals) + i16::from(info.evmExtraWeiDecimals);
    if expected != i16::from(declared.evm_decimals) {
        return Err("core_quote_reference_decimals_mismatch");
    }
    let code = provider
        .get_code_at(declared.price_reference)
        .block_id(block.into())
        .await
        .map_err(|_| "core_quote_reference_code_unavailable")?;
    if code.is_empty() {
        return Err("core_quote_reference_has_no_code");
    }
    let decimals = IERC20::new(declared.price_reference, provider)
        .decimals()
        .block(block.into())
        .call()
        .await
        .map_err(|_| "core_quote_reference_decimals_unavailable")?;
    if i16::from(decimals) != expected {
        return Err("core_quote_reference_decimals_mismatch");
    }
    oracle_quote(
        scope,
        declared.core_token,
        format!("{:#034x}", token.id),
        declared.price_reference,
        block,
        hash,
        "package_declared_reference",
    )
    .await
    .ok_or("core_quote_usd_oracle_unavailable")
}
async fn capture(
    scope: &EvmScope,
    prices: &SpotPrices,
    tokens: BTreeSet<u64>,
    now: u64,
) -> Result<Captured, &'static str> {
    let provider = &scope.provider;
    let (block, header) = tokio::time::timeout(Duration::from_secs(2), async {
        if provider
            .get_chain_id()
            .await
            .map_err(|_| "core_evm_chain_unavailable")?
            != 999
        {
            return Err("core_evm_chain_mismatch");
        }
        let block = provider
            .get_block_number()
            .await
            .map_err(|_| "core_evm_block_unavailable")?;
        let header = provider
            .get_block_by_number(block.into())
            .await
            .map_err(|_| "core_evm_block_unavailable")?
            .ok_or("core_evm_block_unavailable")?
            .header;
        Ok::<_, &'static str>((block, header))
    })
    .await
    .map_err(|_| "core_evm_anchor_timed_out")??;
    if header.hash.is_zero() || header.timestamp > now || now - header.timestamp > 120 {
        return Err("core_evm_block_not_fresh");
    }
    let hash = header.hash;
    let mut issues = vec![];
    let mut token_issues: Vec<TokenIssue> = vec![];
    if tokens.len() > MAX_TOKENS {
        issues.push("core_evm_token_limit_reached");
    }
    let quote_index = prices
        .identities
        .iter()
        .find(|(_, t)| t.id == USDC_ID)
        .map(|(&index, _)| index);
    let mut selected: Vec<_> = tokens.into_iter().collect();
    selected.sort_by_key(|index| {
        (
            if Some(*index) == quote_index {
                0
            } else if *index == 150
                && prices
                    .identities
                    .get(index)
                    .is_some_and(|t| t.id == HYPE_ID)
            {
                1
            } else {
                2
            },
            *index,
        )
    });
    let ep = crate::reads::pinned_call::PinnedEndpoints {
        primary: provider,
        urls: &scope.endpoints,
        cooldown_dir: scope.state_dir.as_deref(),
    };
    let ep = &ep;
    let reads = stream::iter(selected.into_iter().take(MAX_TOKENS))
        .map(|index| async move {
            let value = match prices.identities.get(&index) {
                Some(token) => tokio::time::timeout(
                    Duration::from_secs(3),
                    link(ep, index, token, block, hash),
                )
                .await
                .unwrap_or(Err("core_evm_token_read_timed_out")),
                None => Err("core_token_identity_unavailable"),
            };
            (index, value)
        })
        .buffer_unordered(4);
    futures::pin_mut!(reads);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut links = BTreeMap::new();
    loop {
        match tokio::time::timeout_at(deadline, reads.next()).await {
            Ok(Some((index, Ok(value)))) => {
                links.insert(index, value);
            }
            Ok(Some((index, Err(issue)))) => {
                issues.push(issue);
                token_issues.push(token_issue(prices, index, issue));
            }
            Ok(None) => break,
            Err(_) => {
                issues.push("core_optional_token_reads_incomplete");
                break;
            }
        }
    }
    // Two Core assets linked to one ERC20 cannot be silently treated as fungible.
    let mut addresses = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for link in links.values() {
        if let Some(address) = link.contract
            && !addresses.insert(address)
        {
            duplicates.insert(address);
        }
    }
    if !duplicates.is_empty() {
        issues.push("core_erc20_link_ambiguous");
        links.retain(|_, link| link.contract.is_none_or(|a| !duplicates.contains(&a)));
    }
    let quote_identity = prices.identities.iter().find(|(_, t)| t.id == USDC_ID);
    let quote_issue = |issues: &mut Vec<&'static str>,
                       token_issues: &mut Vec<TokenIssue>,
                       index: u64,
                       issue: &'static str| {
        issues.push(issue);
        token_issues.push(token_issue(prices, index, issue));
    };
    let quote = match (&scope.quote_ref, quote_identity) {
        (Err(conflict), Some((&index, _))) => {
            quote_issue(&mut issues, &mut token_issues, index, conflict);
            None
        }
        (Ok(Some(declared)), Some((&index, token))) if declared.core_token == index => {
            match tokio::time::timeout(
                Duration::from_secs(3),
                declared_quote(scope, declared, token, block, hash),
            )
            .await
            .unwrap_or(Err("core_quote_read_timed_out"))
            {
                Ok(q) => Some(q),
                Err(issue) => {
                    quote_issue(&mut issues, &mut token_issues, index, issue);
                    None
                }
            }
        }
        (Ok(Some(_)), Some((&index, _))) => {
            quote_issue(
                &mut issues,
                &mut token_issues,
                index,
                "core_quote_reference_token_mismatch",
            );
            None
        }
        _ => {
            if let Some((&index, _)) = quote_identity
                && let Some(link) = links.get(&index)
                && let Some(contract) = link.contract
            {
                let result = tokio::time::timeout(
                    Duration::from_secs(3),
                    oracle_quote(
                        scope,
                        index,
                        link.core_token_id.clone(),
                        contract,
                        block,
                        hash,
                        "core_linked_contract",
                    ),
                )
                .await
                .ok()
                .flatten();
                if result.is_none() {
                    quote_issue(
                        &mut issues,
                        &mut token_issues,
                        index,
                        "core_quote_usd_oracle_unavailable",
                    );
                }
                result
            } else {
                issues.push("core_quote_erc20_link_unverified");
                if let Some((&index, _)) = quote_identity {
                    token_issues.push(token_issue(
                        prices,
                        index,
                        "core_quote_erc20_link_unverified",
                    ));
                }
                None
            }
        }
    };
    let after = tokio::time::timeout(
        Duration::from_secs(1),
        provider.get_block_by_number(block.into()),
    )
    .await
    .map_err(|_| "core_evm_block_identity_unavailable")?
    .map_err(|_| "core_evm_block_identity_unavailable")?
    .ok_or("core_evm_block_identity_unavailable")?;
    if after.header.hash != hash {
        return Err("core_evm_block_identity_changed");
    }
    issues.sort_unstable();
    issues.dedup();
    token_issues.sort_by(|a, b| (a.token, a.issue).cmp(&(b.token, b.issue)));
    token_issues.dedup();
    Ok(Captured {
        links,
        quote,
        issues,
        token_issues,
    })
}
fn add(a: &str, b: &str) -> Option<String> {
    let (a, ad) = parts(a)?;
    let (b, bd) = parts(b)?;
    let scale = ad.max(bd);
    let a = a.checked_mul(U256::from(10).checked_pow(U256::from(scale - ad))?)?;
    let b = b.checked_mul(U256::from(10).checked_pow(U256::from(scale - bd))?)?;
    let factor = if scale == 0 {
        "1".into()
    } else {
        format!("0.{}1", "0".repeat(scale - 1))
    };
    product(&a.checked_add(b)?.to_string(), &factor)
}
fn apply(snapshot: &mut CoreSnapshot, captured: &Captured) {
    snapshot.spot_subtotal_usd = None;
    snapshot.combined_nav_usd = None;
    snapshot.quote_usd = captured.quote.clone();
    let fresh = snapshot
        .spot
        .provenance
        .as_ref()
        .is_some_and(|p| p.freshness == Freshness::Fresh);
    for row in &mut snapshot.spot.rows {
        row.evm_link = captured.links.get(&row.token).cloned();
        row.value_usd = None;
        row.usd_value_issue = Some("core_usd_conversion_unverified");
        if fresh
            && let Some(quote) = &captured.quote
            && let Some(value) = &row.valuation
            && value.observed_at_ms <= quote.observed_at_ms
            && quote.observed_at_ms - value.observed_at_ms <= 60_000
        {
            if value.quote_token != quote.quote_token
                || value.quote_token_id != quote.quote_token_id
            {
                row.usd_value_issue = Some("core_quote_identity_mismatch");
                continue;
            }
            // The NAV counts USD on an 18-decimal basis and refuses a value with more digits; every
            // value is put on the basis, rounded down, and the subtotal adds exactly these values.
            row.value_usd = signed(&value.amount_quote, |v| {
                product(v, &quote.usd_per_quote_unit).and_then(|v| truncate_scale(&v, USD_DECIMALS))
            });
            row.usd_value_issue = if row.value_usd.is_some() {
                None
            } else {
                Some("core_usd_value_precision_or_overflow")
            };
        }
    }
    if snapshot.spot.complete
        && snapshot
            .spot
            .provenance
            .as_ref()
            .is_some_and(|p| p.freshness == Freshness::Fresh)
        && captured.quote.is_some()
    {
        snapshot.spot_subtotal_usd = snapshot
            .spot
            .rows
            .iter()
            .try_fold("0".to_string(), |sum, row| {
                add(&sum, row.value_usd.as_deref()?)
            });
    }
    let mode_fresh = snapshot.mode_issues.is_empty()
        && snapshot
            .mode_provenance
            .as_ref()
            .is_some_and(|p| p.freshness == Freshness::Fresh);
    // A declared HIP-3 venue that holds anything, or wasn't read, keeps its own accounting.
    let flat = snapshot.native_perps.positions.complete
        && snapshot.native_perps.positions.rows.iter().all(|p| {
            parts(p.signed_size.trim_start_matches('-')).is_some_and(|(v, _)| v.is_zero())
        })
        && snapshot.venues.iter().all(|v| {
            v.perps.positions.source == "fresh" && !super::hypercore::holds_anything(&v.perps)
        });
    let separate_empty = matches!(snapshot.mode, AccountMode::Default | AccountMode::Disabled)
        && snapshot
            .native_perps
            .reported_equity_usd
            .as_deref()
            .and_then(parts)
            .is_some_and(|(v, _)| v.is_zero());
    if mode_fresh && flat && (snapshot.mode == AccountMode::UnifiedAccount || separate_empty) {
        snapshot.combined_nav_usd = snapshot.spot_subtotal_usd.clone();
        snapshot.aggregation_status = if snapshot.combined_nav_usd.is_some() {
            "indicative_spot_and_native_perps_only_no_open_positions"
        } else {
            "spot_usd_value_incomplete"
        };
    } else {
        snapshot.aggregation_status = "mode_or_open_positions_require_separate_accounting";
    }
}
/// [`apply`] with only a USD quote captured.
#[cfg(test)]
pub(super) fn apply_quote(snapshot: &mut CoreSnapshot, quote: QuoteUsd) {
    apply(
        snapshot,
        &Captured {
            links: BTreeMap::new(),
            quote: Some(quote),
            issues: vec![],
            token_issues: vec![],
        },
    );
}
pub async fn enrich(result: &mut ManagedCore, scope: Option<EvmScope>, prices: &SpotPrices) {
    let Some(scope) = scope else {
        result.issues.push("core_evm_rpc_unavailable");
        return;
    };
    let mut tokens: BTreeSet<u64> = result
        .accounts
        .iter()
        .flat_map(|a| a.spot.rows.iter().map(|r| r.token))
        .collect();
    if let Some((&index, _)) = prices.identities.iter().find(|(_, t)| t.id == USDC_ID) {
        tokens.insert(index);
    }
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    // Optional-token deadlines retain completed evidence and cannot consume
    // the reserved quote-oracle read window. Every phase is independently bounded.
    match capture(&scope, prices, tokens, now).await {
        Ok(captured) => {
            for account in &mut result.accounts {
                apply(account, &captured);
            }
            result.issues.extend(captured.issues);
            result.token_issues.extend(captured.token_issues);
        }
        Err(issue) => result.issues.push(issue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::{providers::ProviderBuilder, transports::mock::Asserter};
    use serde_json::{Value, json};
    fn usdc() -> Address {
        address!("6b9e773128f453f5c2c60935ee2de2cbc5390a24")
    }
    fn pinned(provider: &RootProvider) -> crate::reads::pinned_call::PinnedEndpoints<'_> {
        crate::reads::pinned_call::PinnedEndpoints {
            primary: provider,
            urls: &[],
            cooldown_dir: None,
        }
    }
    fn market() -> Value {
        let mut market = super::super::hypercore_prices::test_market();
        market[0]["tokens"][0]["weiDecimals"] = json!(8);
        market[0]["tokens"][0]["szDecimals"] = json!(8);
        market[0]["tokens"][0]["evmContract"] =
            json!({"address":usdc(),"evm_extra_wei_decimals":-2});
        market[0]["tokens"][1]["weiDecimals"] = json!(8);
        market[0]["tokens"][1]["szDecimals"] = json!(2);
        market[0]["tokens"][1]["evmContract"] = Value::Null;
        market
    }
    fn wire(hype: bool) -> Bytes {
        let captured: Value = serde_json::from_str(if hype {
            include_str!("../../tests/fixtures/hypercore-hype-token-info.json")
        } else {
            include_str!("../../tests/fixtures/hypercore-usdc-token-info.json")
        })
        .unwrap();
        assert_eq!(captured["chain_id"], 999);
        captured["response"].as_str().unwrap().parse().unwrap()
    }
    #[test]
    fn equity_reasons_name_why_a_check_is_unavailable() {
        use super::super::hypercore::equity_status;
        assert_eq!(equity_status(Some(true)), ("agrees", None));
        assert_eq!(equity_status(Some(false)), ("disagrees", None));
        assert_eq!(
            equity_status(None),
            ("unavailable", Some("equity_unparsable"))
        );
        let check = super::super::hypercore_account::EquityCheck {
            status: "unavailable",
            precompile_usd: None,
            block: None,
            reason: Some("quote_unavailable"),
        };
        assert_eq!(
            serde_json::to_value(&check).unwrap()["reason"],
            "quote_unavailable"
        );
        let ran = super::super::hypercore_account::EquityCheck {
            status: "agrees",
            precompile_usd: Some("1".into()),
            block: Some(1),
            reason: None,
        };
        assert!(serde_json::to_value(&ran).unwrap().get("reason").is_none());
    }

    /// The token-0 link fails at `decimals()` on a busy node while HYPE links cleanly; the issue
    /// names token 0 and only token 0.
    #[tokio::test]
    async fn a_link_failure_is_attributed_to_its_token_only() {
        use alloy::sol_types::SolCall;
        use axum::{Json, Router, routing::post};
        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
        block.header.inner.number = 100;
        block.header.inner.timestamp = 1000;
        block.header.hash = B256::repeat_byte(7);
        let app = Router::new().route(
            "/",
            post(move |Json(req): Json<Value>| {
                let block = block.clone();
                async move {
                    let ok = |result: Value| Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}));
                    match req["method"].as_str().unwrap() {
                        "eth_chainId" => ok(json!("0x3e7")),
                        "eth_blockNumber" => ok(json!("0x64")),
                        "eth_getBlockByNumber" => ok(json!(block)),
                        "eth_getCode" => ok(json!("0x6000")),
                        "eth_call" => {
                            let call = &req["params"][0];
                            let input = call.get("input").or_else(|| call.get("data")).and_then(Value::as_str).unwrap().to_owned();
                            if call["to"] == json!(TOKEN_INFO) {
                                let index = u64::from_str_radix(input.trim_start_matches("0x"), 16).unwrap();
                                ok(json!(wire(index == 150)))
                            } else if input.starts_with(&format!("0x{}", alloy::primitives::hex::encode(IERC20::decimalsCall::SELECTOR))) {
                                Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32005,"message":"request rate exceeded"}}))
                            } else {
                                ok(json!(Bytes::from(Address::ZERO.abi_encode())))
                            }
                        }
                        other => panic!("unexpected read {other}"),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let scope = EvmScope {
            provider: ProviderBuilder::new()
                .connect_http(format!("http://{address}").parse().unwrap())
                .erased(),
            module: Address::repeat_byte(2),
            endpoints: vec![],
            state_dir: None,
            quote_ref: Ok(None),
        };
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        let captured = capture(&scope, &prices, BTreeSet::from([0, 150]), 1001)
            .await
            .unwrap();
        server.abort();
        assert!(captured.links.contains_key(&150));
        assert!(!captured.links.contains_key(&0));
        assert!(captured.token_issues.contains(&TokenIssue {
            token: 0,
            coin: Some(prices.identities[&0].name.clone()),
            issue: "core_linked_decimals_unavailable",
        }));
        assert!(captured.token_issues.iter().all(|t| t.token != 150));
        assert!(
            captured
                .issues
                .contains(&"core_linked_decimals_unavailable")
        );
    }

    /// spotMeta's decimals stand in only when present and in agreement with the precompile; only a
    /// contract that was reached and couldn't answer triggers it.
    #[test]
    fn spot_meta_decimals_must_be_present_and_agree_with_token_info() {
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        let token = &prices.identities[&0];
        let info = decode_info(&wire(false), token).unwrap();
        assert_eq!(core_metadata_decimals(token, &info), Ok(6));
        for field in ["weiDecimals", "szDecimals"] {
            let mut t = token.clone();
            t.details.as_object_mut().unwrap().remove(field);
            assert_eq!(
                core_metadata_decimals(&t, &info),
                Err("core_linked_decimals_unavailable")
            );
        }
        let mut t = token.clone();
        t.details["evmContract"]["evm_extra_wei_decimals"] = Value::Null;
        assert_eq!(
            core_metadata_decimals(&t, &info),
            Err("core_linked_decimals_unavailable")
        );
        let mut t = token.clone();
        t.details["evmContract"]["evm_extra_wei_decimals"] = json!(0);
        assert_eq!(
            core_metadata_decimals(&t, &info),
            Err("core_token_info_metadata_mismatch")
        );
        let resp = |code: i64, message: &str| {
            alloy::contract::Error::TransportError(alloy::transports::RpcError::ErrorResp(
                alloy::rpc::json_rpc::ErrorPayload {
                    code,
                    message: message.to_owned().into(),
                    data: None,
                },
            ))
        };
        assert!(contract_cannot_answer(&resp(3, "execution reverted")));
        assert!(!contract_cannot_answer(&resp(
            -32005,
            "request rate exceeded"
        )));
        assert!(!contract_cannot_answer(
            &alloy::contract::Error::TransportError(
                alloy::transports::TransportErrorKind::backend_gone()
            )
        ));
    }

    #[tokio::test]
    async fn captured_token_info_binds_native_and_erc20_decimals_without_claiming_fungibility() {
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        for index in [0, 150] {
            let mock = Asserter::new();
            mock.push_success(&wire(index == 150));
            if index == 0 {
                mock.push_success(&Bytes::from_static(&[0x60, 0]));
                mock.push_success(&Bytes::from(U256::from(6).abi_encode()));
            }
            let provider = ProviderBuilder::new().connect_mocked_client(mock).erased();
            let link = link(
                &pinned(&provider),
                index,
                &prices.identities[&index],
                45837392,
                B256::repeat_byte(7),
            )
            .await
            .unwrap();
            assert_eq!(link.core_decimals, 8);
            assert_eq!(link.evm_decimals, if index == 0 { 6 } else { 18 });
            assert_eq!(link.contract, if index == 0 { Some(usdc()) } else { None });
            assert_eq!(
                link.system_address,
                if index == 0 {
                    system_address(0)
                } else {
                    Address::repeat_byte(0x22)
                }
            );
            assert_eq!(
                link.status,
                "verified_identity_and_decimals_not_fungibility"
            );
        }
        let mut token = prices.identities[&0].clone();
        token.details["weiDecimals"] = json!(18);
        assert!(decode_info(&wire(false), &token).is_err());
        assert!(decode_info(&[], &prices.identities[&0]).is_err());
        assert!(decode_info(&vec![0; 16385], &prices.identities[&0]).is_err());
    }
    #[tokio::test]
    async fn erc20_link_refuses_missing_code_changed_address_and_wrong_decimals() {
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        for case in 0..3 {
            let mut token = prices.identities[&0].clone();
            if case == 0 {
                token.details["evmContract"]["address"] = json!(Address::repeat_byte(9));
            }
            let mock = Asserter::new();
            mock.push_success(&wire(false));
            if case == 1 {
                mock.push_success(&Bytes::new());
            }
            if case == 2 {
                mock.push_success(&Bytes::from_static(&[0x60, 0]));
                mock.push_success(&Bytes::from(U256::from(18).abi_encode()));
            }
            let provider = ProviderBuilder::new().connect_mocked_client(mock).erased();
            assert!(
                link(&pinned(&provider), 0, &token, 100, B256::repeat_byte(7))
                    .await
                    .is_err()
            );
        }
    }
    #[tokio::test]
    async fn usd_oracle_uses_verified_chain_link_and_block_and_refuses_reorg_or_missing_feed() {
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        for case in 0..4 {
            let mock = Asserter::new();
            mock.push_success(&if case == 1 { "0x1" } else { "0x3e7" });
            let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
            block.header.inner.number = 100;
            block.header.inner.timestamp = 1000;
            block.header.hash = B256::repeat_byte(7);
            if case != 1 {
                mock.push_success(&"0x64");
                mock.push_success(&block);
                mock.push_success(&wire(false));
                mock.push_success(&Bytes::from_static(&[0x60, 0]));
                mock.push_success(&Bytes::from(U256::from(6).abi_encode()));
                mock.push_success(&Bytes::from_static(&[0x60, 0]));
                mock.push_success(&Bytes::from(Address::ZERO.abi_encode()));
                mock.push_success(&Bytes::from((case != 3).abi_encode()));
                if case != 3 {
                    mock.push_success(&Bytes::from(
                        U256::from(990_000_000_000_000_000u64).abi_encode(),
                    ));
                }
                if case == 2 {
                    block.header.hash = B256::repeat_byte(8);
                }
                mock.push_success(&block);
            }
            let scope = EvmScope {
                provider: ProviderBuilder::new().connect_mocked_client(mock).erased(),
                module: Address::repeat_byte(2),
                endpoints: vec![],
                state_dir: None,
                quote_ref: Ok(None),
            };
            let captured = capture(&scope, &prices, BTreeSet::from([0]), 1001).await;
            if case == 1 || case == 2 {
                assert!(captured.is_err());
                continue;
            }
            let captured = captured.unwrap();
            assert!(captured.links.contains_key(&0));
            if case == 3 {
                assert!(captured.quote.is_none());
            } else {
                let quote = captured.quote.unwrap();
                assert_eq!(quote.usd_per_quote_unit, "0.99");
                assert_eq!(quote.block, 100);
                assert_eq!(quote.quote_contract, usdc());
            }
        }
    }
    #[tokio::test]
    async fn slow_optional_tokens_do_not_discard_fast_links_or_quote_price() {
        use alloy::sol_types::SolCall;
        use axum::{Json, Router, routing::post};
        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
        block.header.inner.number = 100;
        block.header.inner.timestamp = 1000;
        block.header.hash = B256::repeat_byte(7);
        let app = Router::new().route(
            "/",
            post(move |Json(req): Json<Value>| {
                let block = block.clone();
                async move {
                    let result = match req["method"].as_str().unwrap() {
                        "eth_chainId" => json!("0x3e7"),
                        "eth_blockNumber" => json!("0x64"),
                        "eth_getBlockByNumber" => json!(block),
                        "eth_getCode" => {
                            assert_eq!(req["params"][1], "0x64");
                            json!("0x6000")
                        }
                        "eth_call" => {
                            assert_eq!(req["params"][1], "0x64");
                            let call = &req["params"][0];
                            let input = call
                                .get("input")
                                .or_else(|| call.get("data"))
                                .and_then(Value::as_str)
                                .unwrap();
                            if call["to"] == json!(TOKEN_INFO) {
                                let index = u64::from_str_radix(input.trim_start_matches("0x"), 16)
                                    .unwrap();
                                if index != 0 && index != 150 {
                                    tokio::time::sleep(Duration::from_secs(4)).await;
                                }
                                json!(wire(index == 150))
                            } else if input.starts_with(&format!(
                                "0x{}",
                                alloy::primitives::hex::encode(IERC20::decimalsCall::SELECTOR)
                            )) {
                                json!(Bytes::from(U256::from(6).abi_encode()))
                            } else if input.starts_with(&format!(
                                "0x{}",
                                alloy::primitives::hex::encode(
                                    IMakinaXModule::accountingCurrencyCall::SELECTOR
                                )
                            )) {
                                json!(Bytes::from(Address::ZERO.abi_encode()))
                            } else if input.starts_with(&format!(
                                "0x{}",
                                alloy::primitives::hex::encode(
                                    IOracleRegistry::isFeedRouteRegisteredCall::SELECTOR
                                )
                            )) {
                                json!(Bytes::from(true.abi_encode()))
                            } else {
                                json!(Bytes::from(
                                    U256::from(990_000_000_000_000_000u64).abi_encode()
                                ))
                            }
                        }
                        other => panic!("unexpected read {other}"),
                    };
                    Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let scope = EvmScope {
            provider: ProviderBuilder::new()
                .connect_http(format!("http://{address}").parse().unwrap())
                .erased(),
            module: Address::repeat_byte(2),
            endpoints: vec![],
            state_dir: None,
            quote_ref: Ok(None),
        };
        let mut prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        let mut tokens = BTreeSet::from([0, 150]);
        for index in 1..=6 {
            let mut token = prices.identities[&0].clone();
            token.id = 1000 + u128::from(index);
            prices.identities.insert(index, token);
            tokens.insert(index);
        }
        let start = std::time::Instant::now();
        let captured = capture(&scope, &prices, tokens, 1001).await.unwrap();
        server.abort();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(captured.links.contains_key(&0));
        assert!(captured.links.contains_key(&150));
        assert_eq!(captured.quote.unwrap().usd_per_quote_unit, "0.99");
        assert!(
            captured
                .issues
                .contains(&"core_optional_token_reads_incomplete")
                || captured.issues.contains(&"core_evm_token_read_timed_out")
        );
    }
    fn account() -> CoreSnapshot {
        use super::super::hypercore_account::{
            AccountIdentity, AccountKind, Observation, parse_account,
        };
        let address = "0x2222222222222222222222222222222222222222";
        let mode = json!("unifiedAccount");
        let spot = json!({"balances":[{"coin":"USDC","token":0,"total":"1","hold":"0"},{"coin":"HYPE","token":150,"total":"0.0005","hold":"0.0001"}]});
        let perp = json!({"time":1000,"marginSummary":{"accountValue":"12"},"assetPositions":[]});
        let obs = |body| Observation {
            queried_account: address,
            observed_at_ms: 1000,
            body,
        };
        let mut account = parse_account(
            AccountIdentity::configured(address, AccountKind::Master).unwrap(),
            Some(&obs(&mode)),
            Some(&obs(&spot)),
            Some(&obs(&perp)),
            1001,
            60000,
        );
        SpotPrices::parse(Some(&market()), 1000, 1001).apply(&mut account);
        account
    }
    #[test]
    fn quote_conversion_preserves_depeg_and_mode_boundaries_without_adding_shared_equity() {
        let captured = Captured {
            links: BTreeMap::new(),
            quote: Some(QuoteUsd {
                quote_token: 0,
                quote_token_id: format!("{USDC_ID:#034x}"),
                quote_contract: usdc(),
                module: Address::repeat_byte(2),
                usd_per_quote_unit: "0.99".into(),
                block: 100,
                block_hash: B256::repeat_byte(7),
                observed_at_ms: 1001,
                source: "configured_module_oracle_reference_usd",
                basis: "core_linked_contract",
            }),
            issues: vec![],
            token_issues: vec![],
        };
        let mut snapshot = account();
        apply(&mut snapshot, &captured);
        assert_eq!(snapshot.spot.rows[0].value_usd.as_deref(), Some("0.99"));
        assert_eq!(
            snapshot.spot.rows[1].value_usd.as_deref(),
            Some("0.038330325")
        );
        assert_eq!(snapshot.spot_subtotal_usd.as_deref(), Some("1.028330325"));
        assert_eq!(snapshot.combined_nav_usd.as_deref(), Some("1.028330325"));
        assert_eq!(
            snapshot.native_perps.reported_equity_usd.as_deref(),
            Some("12")
        );
        for mode in [
            AccountMode::Default,
            AccountMode::Disabled,
            AccountMode::DexAbstraction,
            AccountMode::PortfolioMargin,
            AccountMode::Unknown,
        ] {
            let mut snapshot = account();
            snapshot.mode = mode;
            apply(&mut snapshot, &captured);
            assert!(snapshot.combined_nav_usd.is_none());
            assert!(snapshot.spot_subtotal_usd.is_some());
        }
        let mut empty_perp = account();
        empty_perp.mode = AccountMode::Default;
        empty_perp.native_perps.reported_equity_usd = Some("0".into());
        apply(&mut empty_perp, &captured);
        assert_eq!(empty_perp.combined_nav_usd.as_deref(), Some("1.028330325"));
        let mut open = account();
        open.native_perps
            .positions
            .rows
            .push(super::super::hypercore_account::PerpPosition {
                coin: "ETH".into(),
                signed_size: "1".into(),
                notional_usd: Some("3000".into()),
                entry_price_usd: Some("3000".into()),
                unrealized_pnl_usd: None,
                liquidation_price_usd: None,
                mark_price_usd: None,
                leverage: None,
                margin_used_usd: None,
                funding_paid_usd: None,
                return_on_equity_pct: None,
                max_leverage: None,
                perp_index: None,
            });
        apply(&mut open, &captured);
        assert!(open.combined_nav_usd.is_none());
        let mut stale = account();
        stale.spot.provenance.as_mut().unwrap().freshness = Freshness::Stale;
        apply(&mut stale, &captured);
        assert!(stale.spot_subtotal_usd.is_none());
        assert!(stale.spot.rows.iter().all(|r| r.value_usd.is_none()));
        let mut missing = account();
        missing.spot.rows[1].valuation = None;
        apply(&mut missing, &captured);
        assert!(missing.spot_subtotal_usd.is_none());
        assert_eq!(missing.spot.rows[1].total_units, "0.0005");
    }

    async fn declared_quote_rpc(
        reference: Address,
        reference_decimals: u8,
    ) -> (String, tokio::task::JoinHandle<()>) {
        declared_quote_rpc_inner(reference, reference_decimals, false).await
    }

    /// A primary that cannot serve the `tokenInfo` precompile at all, while every other
    /// declared-quote read on it still succeeds.
    async fn declared_quote_rpc_bad_token_info(
        reference: Address,
        reference_decimals: u8,
    ) -> (String, tokio::task::JoinHandle<()>) {
        declared_quote_rpc_inner(reference, reference_decimals, true).await
    }

    async fn declared_quote_rpc_inner(
        reference: Address,
        reference_decimals: u8,
        token_info_fails: bool,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use alloy::sol_types::SolCall;
        use axum::{Json, Router, routing::post};
        let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
        block.header.inner.number = 100;
        block.header.inner.timestamp = 1000;
        block.header.hash = B256::repeat_byte(7);
        let selector = |s: [u8; 4]| format!("0x{}", alloy::primitives::hex::encode(s));
        let app = Router::new().route(
            "/",
            post(move |Json(req): Json<Value>| {
                let block = block.clone();
                async move {
                    let ok = |result: Value| Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}));
                    match req["method"].as_str().unwrap() {
                        "eth_chainId" => ok(json!("0x3e7")),
                        "eth_blockNumber" => ok(json!("0x64")),
                        "eth_getBlockByNumber" => ok(json!(block)),
                        "eth_getCode" => ok(json!("0x6000")),
                        "eth_call" => {
                            let call = &req["params"][0];
                            let input = call.get("input").or_else(|| call.get("data")).and_then(Value::as_str).unwrap().to_owned();
                            if call["to"] == json!(TOKEN_INFO) {
                                if token_info_fails {
                                    Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"PrecompileOutOfGas"}}))
                                } else {
                                    ok(json!(wire(false)))
                                }
                            } else if input.starts_with(&selector(IERC20::decimalsCall::SELECTOR)) {
                                if call["to"] == json!(reference) {
                                    ok(json!(Bytes::from(U256::from(reference_decimals).abi_encode())))
                                } else {
                                    Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32005,"message":"request rate exceeded"}}))
                                }
                            } else if input.starts_with(&selector(IMakinaXModule::accountingCurrencyCall::SELECTOR)) {
                                ok(json!(Bytes::from(Address::ZERO.abi_encode())))
                            } else if input.starts_with(&selector(IOracleRegistry::isFeedRouteRegisteredCall::SELECTOR)) {
                                ok(json!(Bytes::from(true.abi_encode())))
                            } else {
                                ok(json!(Bytes::from(U256::from(990_000_000_000_000_000u64).abi_encode())))
                            }
                        }
                        other => panic!("unexpected read {other}"),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, server)
    }

    fn declared_scope(url: &str, reference: Address) -> EvmScope {
        EvmScope {
            provider: ProviderBuilder::new()
                .connect_http(url.parse().unwrap())
                .erased(),
            module: Address::repeat_byte(2),
            endpoints: vec![],
            state_dir: None,
            quote_ref: Ok(Some(crate::packages::CoreQuoteRef {
                core_token: 0,
                price_reference: reference,
                evm_decimals: 6,
            })),
        }
    }

    /// A minimal secondary endpoint: everything `declared_quote`'s pinned
    /// `tokenInfo` failover asks of it, and nothing else (unlike the
    /// primary, it is never asked for code, decimals or an oracle price).
    async fn token_info_only_rpc() -> (String, tokio::task::JoinHandle<()>) {
        use axum::{Json, Router, routing::post};
        let app = Router::new().route(
            "/",
            post(move |Json(req): Json<Value>| async move {
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result": wire(false)}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, server)
    }

    #[tokio::test]
    async fn a_declared_reference_prices_the_quote_when_the_linked_contract_reverts() {
        let reference = Address::repeat_byte(0xb8);
        let (url, server) = declared_quote_rpc(reference, 6).await;
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        let captured = capture(
            &declared_scope(&url, reference),
            &prices,
            BTreeSet::from([0]),
            1001,
        )
        .await
        .unwrap();
        server.abort();
        let quote = captured
            .quote
            .expect("priced through the declared reference");
        assert_eq!(quote.quote_contract, reference);
        assert_eq!(quote.basis, "package_declared_reference");
        assert_eq!(quote.source, "configured_module_oracle_reference_usd");
        assert_eq!(quote.usd_per_quote_unit, "0.99");
        assert!(
            captured
                .token_issues
                .iter()
                .any(|t| t.token == 0 && t.issue == "core_linked_decimals_unavailable")
        );
    }

    #[tokio::test]
    async fn a_declared_reference_with_the_wrong_decimals_is_not_used() {
        let reference = Address::repeat_byte(0xb8);
        let (url, server) = declared_quote_rpc(reference, 18).await;
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        let captured = capture(
            &declared_scope(&url, reference),
            &prices,
            BTreeSet::from([0]),
            1001,
        )
        .await
        .unwrap();
        server.abort();
        assert!(captured.quote.is_none());
        assert!(
            captured
                .issues
                .contains(&"core_quote_reference_decimals_mismatch")
        );
        let mut conflict = declared_scope(&url, reference);
        conflict.quote_ref = Err("core_quote_reference_conflict");
        let (url, server) = declared_quote_rpc(reference, 6).await;
        conflict.provider = ProviderBuilder::new()
            .connect_http(url.parse().unwrap())
            .erased();
        let captured = capture(&conflict, &prices, BTreeSet::from([0]), 1001)
            .await
            .unwrap();
        server.abort();
        assert!(captured.quote.is_none());
        assert!(captured.issues.contains(&"core_quote_reference_conflict"));
    }

    /// `declared_quote`'s `tokenInfo` read goes through `pinned_call`, so a primary that cannot
    /// serve the precompile fails over to a configured endpoint at the same block.
    #[tokio::test]
    async fn a_declared_reference_fails_over_to_a_secondary_endpoint_for_token_info() {
        let reference = Address::repeat_byte(0xb8);
        let (primary_url, primary_server) = declared_quote_rpc_bad_token_info(reference, 6).await;
        let (secondary_url, secondary_server) = token_info_only_rpc().await;
        let prices = SpotPrices::parse(Some(&market()), 1000, 1001);
        let mut scope = declared_scope(&primary_url, reference);
        scope.endpoints = vec![secondary_url];
        let captured = capture(&scope, &prices, BTreeSet::from([0]), 1001)
            .await
            .unwrap();
        primary_server.abort();
        secondary_server.abort();
        let quote = captured.quote.expect(
            "the secondary endpoint served tokenInfo, so the declared reference still verifies",
        );
        assert_eq!(quote.quote_contract, reference);
        assert_eq!(quote.basis, "package_declared_reference");
    }
}
