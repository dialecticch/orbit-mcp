//! Exact, block-pinned Core margin observations; not portfolio NAV or permission.
//!
//! Wire source: the official L1Read.sol from Hyperliquid's
//! `for-developers/hyperevm/interacting-with-hypercore` docs. Account mode, collateral
//! denomination, all-DEX coverage, spot/borrow balances, pending transfers and open orders require
//! separate reconciliation; this observation must never be added to unified spot collateral.
use crate::error::{Error, Result};
use alloy::{
    primitives::{Address, B256, Bytes},
    providers::Provider,
    sol,
    sol_types::SolValue,
};
use std::time::Duration;

sol! {
    struct AccountMarginSummary {
        int64 accountValue;
        uint64 marginUsed;
        uint64 ntlPos;
        int64 rawUsd;
    }
}

/// Raw protocol units deliberately carry no inferred USD or NAV conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarginAmounts {
    pub account_value: i64,
    pub margin_used: u64,
    pub gross_position_notional: u64,
    pub raw_usd: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarginObservation {
    pub account: Address,
    pub perp_dex_index: u32,
    pub evm_block: u64,
    pub evm_block_hash: B256,
    pub evm_block_timestamp: u64,
    pub observed_at: u64,
    pub amounts: MarginAmounts,
}

fn bad(reason: &str) -> Error {
    Error::InvalidParams(format!("Core margin observation unavailable: {reason}"))
}

/// Two answers to one account summary as the limits must count it: the lower account value, the
/// higher margin in use and the higher position total, so neither connection can loosen a limit.
/// `rawUsd` reaches no limit and stays the configured connection's (`ours`). `None` when either
/// answer is unreadable.
pub(crate) fn stricter(ours: &[u8], theirs: &[u8]) -> Option<Bytes> {
    let (a, b) = (decode(ours).ok()?, decode(theirs).ok()?);
    let wire = AccountMarginSummary {
        accountValue: a.account_value.min(b.account_value),
        marginUsed: a.margin_used.max(b.margin_used),
        ntlPos: a.gross_position_notional.max(b.gross_position_notional),
        rawUsd: a.raw_usd,
    };
    Some(Bytes::from(wire.abi_encode()))
}

pub(crate) fn decode(bytes: &[u8]) -> Result<MarginAmounts> {
    let wire = AccountMarginSummary::abi_decode(bytes).map_err(|_| bad("invalid ABI"))?;
    if wire.abi_encode() != bytes {
        return Err(bad("noncanonical ABI"));
    }
    Ok(MarginAmounts {
        account_value: wire.accountValue,
        margin_used: wire.marginUsed,
        gross_position_notional: wire.ntlPos,
        raw_usd: wire.rawUsd,
    })
}

fn fresh(timestamp: u64, now: u64) -> Result<()> {
    if timestamp == 0 || timestamp > now || now - timestamp > 60 {
        return Err(bad("source block is stale or has an invalid timestamp"));
    }
    Ok(())
}

fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0)
}

/// L1Read `accountMarginSummary`: the read an order's limits check makes.
pub const MARGIN_SUMMARY: Address =
    alloy::primitives::address!("000000000000000000000000000000000000080f");

/// The `accountMarginSummary(dex, account)` call data, as an order reads it.
pub fn summary_input(perp_dex_index: u32, account: Address) -> Bytes {
    Bytes::from((perp_dex_index, account).abi_encode())
}

/// Read one explicitly identified DEX at a caller-selected EVM block, allowing
/// other risk inputs to use the same block. Never falls back to latest.
/// The bounded request verifies chain identity and the block hash again after
/// the call; no observation is returned on timeout, reorg or stale data.
pub async fn read_at(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    account: Address,
    perp_dex_index: u32,
    block_number: u64,
) -> Result<MarginObservation> {
    let provider = ep.primary;
    if account.is_zero() {
        return Err(bad("missing account identity"));
    }
    tokio::time::timeout(Duration::from_secs(8), async {
        if provider
            .get_chain_id()
            .await
            .map_err(|_| bad("chain unreadable"))?
            != 999
        {
            return Err(bad("expected HyperEVM chain 999"));
        }
        let block = provider
            .get_block_by_number(block_number.into())
            .await
            .map_err(|_| bad("block unreadable"))?
            .ok_or_else(|| bad("block missing"))?;
        if block.header.number != block_number || block.header.hash.is_zero() {
            return Err(bad("source block identity mismatch"));
        }
        fresh(block.header.timestamp, now())?;
        let bytes = crate::reads::pinned_call::pinned_call(
            ep,
            MARGIN_SUMMARY,
            summary_input(perp_dex_index, account),
            block_number,
        )
        .await
        .map_err(|e| {
            // Marks whether the node could not serve the read (both passes), as opposed to bad
            // data.
            let mark = if e.node_side {
                crate::reads::pinned_call::NODE_SIDE_MARK
            } else {
                ""
            };
            bad(&format!("{mark}precompile failed: {e}"))
        })?;
        let amounts = decode(&bytes)?;
        let after = provider
            .get_block_by_number(block_number.into())
            .await
            .map_err(|_| bad("block recheck failed"))?
            .ok_or_else(|| bad("block disappeared"))?;
        let observed_at = now();
        fresh(block.header.timestamp, observed_at)?;
        if block.header.hash != after.header.hash
            || after.header.number != block_number
            || after.header.timestamp != block.header.timestamp
        {
            return Err(bad("source block changed"));
        }
        Ok(MarginObservation {
            account,
            perp_dex_index,
            evm_block: block_number,
            evm_block_hash: block.header.hash,
            evm_block_timestamp: block.header.timestamp,
            observed_at,
            amounts,
        })
    })
    .await
    .map_err(|_| bad("read timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binds_rpc_reads_to_block_account_and_dex_and_refuses_reorg() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        use std::sync::{
            Arc,
            atomic::{AtomicU8, AtomicUsize, Ordering},
        };
        let mode = Arc::new(AtomicU8::new(0));
        let blocks = Arc::new(AtomicUsize::new(0));
        let account = Address::repeat_byte(7);
        let timestamp = now();
        let app = Router::new().route("/", post({
            let mode = mode.clone();
            let blocks = blocks.clone();
            move |Json(req): Json<Value>| {
                let mode = mode.clone();
                let blocks = blocks.clone();
                async move {
                    let mode = mode.load(Ordering::SeqCst);
                    let result = match req["method"].as_str().unwrap() {
                        "eth_chainId" => json!(if mode == 2 { "0x1" } else { "0x3e7" }),
                        "eth_getBlockByNumber" => {
                            assert_eq!(req["params"][0], "0x64");
                            let second = blocks.fetch_add(1, Ordering::SeqCst) > 0;
                            let hash = B256::repeat_byte(if mode == 1 && second { 2 } else { 1 });
                            json!({"number":"0x64","hash":hash,"parentHash":B256::ZERO,
                                "sha3Uncles":B256::ZERO,"miner":Address::ZERO,"stateRoot":B256::ZERO,
                                "transactionsRoot":B256::ZERO,"receiptsRoot":B256::ZERO,
                                "logsBloom":format!("0x{}", "00".repeat(256)),"difficulty":"0x0",
                                "gasLimit":"0x100000","gasUsed":"0x0","timestamp":format!("{timestamp:#x}"),
                                "extraData":"0x","mixHash":B256::ZERO,"nonce":"0x0000000000000000",
                                "transactions":[],"uncles":[]})
                        }
                        // A node without HyperCore state.
                        "eth_call" if mode == 3 => {
                            return Json(json!({"jsonrpc":"2.0","id":req["id"],
                                "error":{"code":-32000,"message":"out of gas: gas exhausted during precompiled contract execution: 50000000"}}));
                        }
                        "eth_call" => {
                            assert_eq!(req["params"][1], "0x64");
                            let call = &req["params"][0];
                            assert_eq!(call["to"], "0x000000000000000000000000000000000000080f");
                            let data = call.get("input").or_else(|| call.get("data")).unwrap();
                            assert_eq!(*data, json!(Bytes::from((0u32, account).abi_encode())));
                            json!(Bytes::from(AccountMarginSummary {
                                accountValue: -1, marginUsed: 2, ntlPos: 3, rawUsd: -4,
                            }.abi_encode()))
                        }
                        other => panic!("unexpected read {other}"),
                    };
                    Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http(endpoint.parse().unwrap())
            .erased();
        let ep = crate::reads::pinned_call::PinnedEndpoints {
            primary: &provider,
            urls: &[],
            cooldown_dir: None,
        };
        let observed = read_at(&ep, account, 0, 100).await.unwrap();
        assert_eq!(observed.account, account);
        assert_eq!(observed.perp_dex_index, 0);
        assert_eq!(observed.evm_block, 100);
        assert_eq!(observed.amounts.account_value, -1);
        mode.store(1, Ordering::SeqCst);
        blocks.store(0, Ordering::SeqCst);
        assert!(
            read_at(&ep, account, 0, 100)
                .await
                .unwrap_err()
                .to_string()
                .contains("source block changed")
        );
        mode.store(2, Ordering::SeqCst);
        assert!(
            read_at(&ep, account, 0, 100)
                .await
                .unwrap_err()
                .to_string()
                .contains("chain 999")
        );
        // Out of gas on both passes is marked node-side.
        mode.store(3, Ordering::SeqCst);
        blocks.store(0, Ordering::SeqCst);
        let why = read_at(&ep, account, 0, 100).await.unwrap_err().to_string();
        assert!(crate::reads::pinned_call::node_side_text(&why), "{why}");
        server.abort();
    }

    /// A live read at a fixed block: the known 1.0 USDC perp state decodes to accountValue
    /// 1_000_000, so the field is 6-decimal USDC, and `hypercore::units_6` renders it as "1".
    #[test]
    fn captured_precompile_answer_is_six_decimal_usdc() {
        let raw = alloy::hex::decode("00000000000000000000000000000000000000000000000000000000000f42400000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f4240").unwrap();
        let amounts = decode(&raw).unwrap();
        assert_eq!(amounts.account_value, 1_000_000);
        assert_eq!(amounts.raw_usd, 1_000_000);
        assert_eq!(
            (amounts.margin_used, amounts.gross_position_notional),
            (0, 0)
        );
        assert_eq!(super::super::hypercore::units_6(1_000_000), "1");
        assert_ne!(
            super::super::hypercore::units_6(1_000_000),
            "0.01",
            "not 8 decimals"
        );
    }
    #[test]
    fn signed_equity_and_raw_balance_are_not_notional_or_margin() {
        let wire = AccountMarginSummary {
            accountValue: -17,
            marginUsed: 25,
            ntlPos: 500,
            rawUsd: -517,
        };
        assert_eq!(
            decode(&wire.abi_encode()).unwrap(),
            MarginAmounts {
                account_value: -17,
                margin_used: 25,
                gross_position_notional: 500,
                raw_usd: -517,
            }
        );
    }

    #[test]
    fn refuses_truncated_extended_and_noncanonical_signed_response() {
        let wire = AccountMarginSummary {
            accountValue: -1,
            marginUsed: 0,
            ntlPos: 0,
            rawUsd: i64::MIN,
        }
        .abi_encode();
        assert!(decode(&wire[..127]).is_err());
        let mut extended = wire.clone();
        extended.extend_from_slice(&[0; 32]);
        assert!(decode(&extended).is_err());
        let mut malformed = wire;
        malformed[0] = 0;
        assert!(decode(&malformed).is_err());
    }

    #[test]
    fn refuses_unknown_future_and_expired_source_time() {
        assert!(fresh(0, 100).is_err());
        assert!(fresh(101, 100).is_err());
        assert!(fresh(39, 100).is_err());
        assert!(fresh(40, 100).is_ok());
        assert!(fresh(100, 100).is_ok());
    }
}
