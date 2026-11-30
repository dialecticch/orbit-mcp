//! Safe-direct Core HYPE top-up: an owner-reviewed batch the Safe executes itself, so
//! HyperCore credits the Safe's own Core account. Orbit prepares, simulates and records;
//! owners execute. Nothing here sends.
use std::path::{Path, PathBuf};

use alloy::{
    primitives::{Address, B256, U256},
    sol_types::SolCall,
};
use serde::{Deserialize, Serialize};

use crate::{
    onboard::batch_show::{BatchPreimage, ShownCall},
    owner_tx::{TxBuilderBatch, ValueCall},
};

pub const ROUTE: &str = "core_hype_top_up";
/// Hyperliquid publishes no per-withdraw figure and no Orbit tool shows a current cost, so no
/// amount is stated.
pub const USED_FOR: &str = "Core gas for withdrawals to HyperEVM (a small amount of HYPE each)";
/// WHYPE on HyperEVM: symbol "WHYPE", with `deposit()` and `withdraw(uint256)` selectors.
pub const HYPEREVM_WRAPPED_NATIVE: Address =
    alloy::primitives::address!("5555555555555555555555555555555555555555");

alloy::sol! {
    #[allow(missing_docs)]
    function withdraw(uint256 wad);
}

/// The one chain with a measured wrapper and a Core deposit address.
pub fn wrapped_native_for(chain: &str) -> Option<Address> {
    (crate::kit_chain::canonicalize(chain) == "hyperevm").then_some(HYPEREVM_WRAPPED_NATIVE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Funding {
    pub native: U256,
    pub wrapped: U256,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    ChainWithoutRoute(String),
    ZeroAmount,
    Insufficient {
        amount: U256,
        native: U256,
        wrapped: U256,
    },
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ChainWithoutRoute(chain) => write!(
                f,
                "Core HYPE lives on HyperCore; this wallet is on {}, which has no Core account to top up.",
                crate::kit_chain::display_name(chain)
            ),
            Self::ZeroAmount => write!(f, "Enter an amount of HYPE above zero."),
            Self::Insufficient {
                amount,
                native,
                wrapped,
            } => write!(
                f,
                "Your wallet holds {} HYPE and {} WHYPE on HyperEVM, less than the {} HYPE requested. Nothing was prepared.",
                crate::reads::hypercore::units_18(*native),
                crate::reads::hypercore::units_18(*wrapped),
                crate::reads::hypercore::units_18(*amount)
            ),
        }
    }
}

/// The batch: a WHYPE unwrap for the shortfall when the Safe's native HYPE
/// does not cover the amount, then one native send to HyperCore.
pub fn route_calls(
    chain: &str,
    amount: U256,
    funding: Funding,
) -> Result<Vec<ValueCall>, RouteError> {
    let wrapper =
        wrapped_native_for(chain).ok_or_else(|| RouteError::ChainWithoutRoute(chain.into()))?;
    if amount.is_zero() {
        return Err(RouteError::ZeroAmount);
    }
    let mut calls = Vec::with_capacity(2);
    if funding.native < amount {
        let shortfall = amount - funding.native;
        if funding.wrapped < shortfall {
            return Err(RouteError::Insufficient {
                amount,
                native: funding.native,
                wrapped: funding.wrapped,
            });
        }
        calls.push(ValueCall {
            to: wrapper,
            value: U256::ZERO,
            data: withdrawCall { wad: shortfall }.abi_encode(),
            summary: format!(
                "unwrap {} WHYPE to the Safe",
                crate::reads::hypercore::units_18(shortfall)
            ),
        });
    }
    calls.push(ValueCall {
        to: crate::gas_top_up::CORE_DEPOSIT_ADDRESS,
        value: amount,
        data: Vec::new(),
        summary: format!(
            "send {} HYPE from the Safe to HyperCore",
            crate::reads::hypercore::units_18(amount)
        ),
    });
    Ok(calls)
}

/// The only shapes this route signs: value rides exactly one empty-calldata
/// send to the deposit address; any calldata call sends nothing and is the
/// wrapper's `withdraw`.
pub fn verify_route(calls: &[ValueCall]) -> Result<(), String> {
    if calls.is_empty() || calls.len() > 2 {
        return Err("a Core HYPE top-up is one or two calls".into());
    }
    let mut sends = 0;
    for call in calls {
        if call.data.is_empty() {
            if call.to != crate::gas_top_up::CORE_DEPOSIT_ADDRESS || call.value.is_zero() {
                return Err(
                    "the native send must carry value to the HyperCore deposit address".into(),
                );
            }
            sends += 1;
        } else {
            if !call.value.is_zero() {
                return Err("a call with calldata must not send native value".into());
            }
            if call.to != HYPEREVM_WRAPPED_NATIVE || call.data[..4] != withdrawCall::SELECTOR {
                return Err("the only calldata call is the wrapper's withdraw".into());
            }
        }
    }
    if sends != 1 || calls.last().is_some_and(|c| !c.data.is_empty()) {
        return Err("exactly one native send, last".into());
    }
    Ok(())
}

/// The show-moment preimage of a value-bearing batch.
pub fn preimage_from_batch(
    safe: Address,
    chain_id: u64,
    nonce: u64,
    batch: &TxBuilderBatch,
) -> Result<BatchPreimage, String> {
    if batch.chain_id() != chain_id.to_string() {
        return Err("owner batch chain changed".into());
    }
    let calls = batch
        .transactions()
        .iter()
        .map(|t| {
            Ok(ShownCall {
                to: t.to.parse().map_err(|_| "owner call target invalid")?,
                data: t.data.clone(),
                value: t.value.parse().map_err(|_| "owner call value invalid")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(BatchPreimage {
        safe,
        chain_id,
        nonce,
        calls,
        value_route: true,
    })
}

/// A saved preimage must still describe the saved batch, value included.
pub fn preimage_matches_batch(
    preimage: &BatchPreimage,
    batch: &TxBuilderBatch,
) -> Result<(), String> {
    let again = preimage_from_batch(preimage.safe, preimage.chain_id, preimage.nonce, batch)?;
    if again != *preimage {
        return Err("the saved preimage differs from the saved batch".into());
    }
    Ok(())
}

/// One prepared top-up, immutable once written; the Safe transaction hash
/// names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub machine: String,
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    pub amount_base_units: U256,
    pub unwrap_base_units: U256,
    pub before_core_hype_units: Option<String>,
    pub preimage: BatchPreimage,
    pub safe_tx_hash: B256,
    pub tx_builder_json: String,
    pub from_block: u64,
    pub created_at_ms: u64,
    pub simulation: String,
}

pub fn artifact_dir(state: &Path, machine: &str) -> PathBuf {
    state
        .join("core-hype-top-up")
        .join(alloy::hex::encode(machine))
}

pub fn save(state: &Path, artifact: &Artifact) -> Result<PathBuf, String> {
    use std::io::Write;
    preimage_matches_batch(
        &artifact.preimage,
        &serde_json::from_str(&artifact.tx_builder_json).map_err(|e| e.to_string())?,
    )?;
    let dir = artifact_dir(state, &artifact.machine);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{:x}.json", artifact.safe_tx_hash));
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    temp.write_all(&serde_json::to_vec(artifact).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist_noclobber(&path)
        .map_err(|_| "this exact batch is already recorded".to_string())?;
    Ok(path)
}

/// Every recorded top-up for a Safe, newest first. Unreadable files are
/// skipped, never guessed at.
pub fn load_all(state: &Path, machine: &str) -> Vec<Artifact> {
    // Never through a symlink: neither the directory nor a file in it.
    let dir = artifact_dir(state, machine);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<Artifact> = entries
        .filter_map(|e| crate::watchdog_config::read(&e.ok()?.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<Artifact>(&bytes).ok())
        .filter(|a| {
            a.machine == machine
                && serde_json::from_str::<TxBuilderBatch>(&a.tx_builder_json)
                    .ok()
                    .is_some_and(|b| preimage_matches_batch(&a.preimage, &b).is_ok())
                && crate::onboard::batch_show::digest(&a.preimage).ok() == Some(a.safe_tx_hash)
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
    out
}

/// The sentence the owner reads for the batch's shape.
pub fn steps_sentence(amount: U256, unwrap: U256) -> String {
    let amount = crate::reads::hypercore::units_18(amount);
    if unwrap.is_zero() {
        format!("One step in one owner batch: send {amount} HYPE from your wallet to HyperCore.")
    } else {
        format!(
            "Two steps in one owner batch: unwrap {} WHYPE to your wallet, then send {amount} HYPE from your wallet to HyperCore.",
            crate::reads::hypercore::units_18(unwrap)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No unsourced HYPE figure in what owners read.
    #[test]
    fn used_for_states_no_amount() {
        assert!(!USED_FOR.bytes().any(|b| b.is_ascii_digit()), "{USED_FOR}");
        assert!(USED_FOR.contains("a small amount of HYPE"));
    }
    use crate::onboard::{
        batch_show::{digest, fold_with},
        propose::{SafeTx, safe_tx_hash},
        transfer as tr,
    };

    const SAFE: Address = Address::repeat_byte(0x11);
    const HYPE: u128 = 1_000_000_000_000_000_000;

    fn batch(amount: U256, funding: Funding) -> (Vec<ValueCall>, TxBuilderBatch, BatchPreimage) {
        let calls = route_calls("hyperevm", amount, funding).unwrap();
        let (batch, _) =
            crate::owner_tx::build_value_batch("t", "d", 999, SAFE, 1, &calls).unwrap();
        let preimage = preimage_from_batch(SAFE, 999, 7, &batch).unwrap();
        (calls, batch, preimage)
    }

    fn packed(calls: &[ValueCall]) -> Vec<u8> {
        let mut out = Vec::new();
        for c in calls {
            out.push(0u8);
            out.extend_from_slice(c.to.as_slice());
            out.extend_from_slice(&c.value.to_be_bytes::<32>());
            let mut len = [0u8; 32];
            len[24..].copy_from_slice(&(c.data.len() as u64).to_be_bytes());
            out.extend_from_slice(&len);
            out.extend_from_slice(&c.data);
        }
        out
    }

    /// Value rides exactly once: on the send in the batch, in the preimage,
    /// in the packed MultiSend call, and the digest is the reference SafeTx
    /// hash of that packing.
    #[test]
    fn value_is_carried_once_and_the_digest_matches_a_reference_encoding() {
        let amount = U256::from(HYPE / 20);
        let funding = Funding {
            native: U256::from(HYPE / 100),
            wrapped: U256::from(HYPE),
        };
        let (calls, batch, preimage) = batch(amount, funding);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].to, HYPEREVM_WRAPPED_NATIVE);
        assert!(calls[0].value.is_zero());
        assert_eq!(
            withdrawCall::abi_decode(&calls[0].data).unwrap().wad,
            amount - funding.native
        );
        assert_eq!(calls[1].to, crate::gas_top_up::CORE_DEPOSIT_ADDRESS);
        assert_eq!(calls[1].value, amount);
        assert!(calls[1].data.is_empty());
        verify_route(&calls).unwrap();
        assert_eq!(batch.transactions()[0].value, "0");
        assert_eq!(batch.transactions()[1].value, amount.to_string());
        assert_eq!(preimage.calls[0].value, U256::ZERO);
        assert_eq!(preimage.calls[1].value, amount);
        let inner: Vec<tr::InnerCall> = calls
            .iter()
            .map(|c| tr::InnerCall {
                to: c.to,
                data: c.data.clone(),
                value: c.value,
            })
            .collect();
        let expected = packed(&calls);
        assert_eq!(tr::encode_multisend(&inner), expected);
        assert_eq!(
            expected.iter().filter(|_| true).count(),
            2 * (1 + 20 + 32 + 32) + calls[0].data.len()
        );
        let (to, value, data, op) = fold_with(&preimage.calls, true).unwrap();
        assert_eq!(
            (to, value, op),
            (
                tr::MULTISEND_CALL_ONLY,
                U256::ZERO,
                tr::BATCH_OPERATION as u8
            )
        );
        let reference = SafeTx {
            to: tr::MULTISEND_CALL_ONLY,
            value: U256::ZERO,
            data: tr::multiSendCall {
                transactions: expected.into(),
            }
            .abi_encode()
            .into(),
            operation: tr::BATCH_OPERATION as u8,
            safeTxGas: U256::ZERO,
            baseGas: U256::ZERO,
            gasPrice: U256::ZERO,
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            nonce: U256::from(7),
        };
        assert_eq!(data, reference.data.to_vec());
        assert_eq!(
            digest(&preimage).unwrap(),
            safe_tx_hash(SAFE, 999, &reference)
        );
        assert_eq!(
            steps_sentence(amount, amount - funding.native),
            "Two steps in one owner batch: unwrap 0.04 WHYPE to your wallet, then send 0.05 HYPE from your wallet to HyperCore."
        );
    }

    /// Enough native HYPE: one call, value on the SafeTx itself.
    #[test]
    fn a_funded_safe_signs_one_native_send_with_value_on_the_safe_tx() {
        let amount = U256::from(HYPE / 20);
        let (calls, _, preimage) = batch(
            amount,
            Funding {
                native: U256::from(HYPE),
                wrapped: U256::ZERO,
            },
        );
        assert_eq!(calls.len(), 1);
        let (to, value, data, op) = fold_with(&preimage.calls, true).unwrap();
        assert_eq!(
            (to, value, data.len(), op),
            (crate::gas_top_up::CORE_DEPOSIT_ADDRESS, amount, 0, 0)
        );
        let reference = SafeTx {
            to: crate::gas_top_up::CORE_DEPOSIT_ADDRESS,
            value: amount,
            data: Vec::new().into(),
            operation: 0,
            safeTxGas: U256::ZERO,
            baseGas: U256::ZERO,
            gasPrice: U256::ZERO,
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            nonce: U256::from(7),
        };
        assert_eq!(
            digest(&preimage).unwrap(),
            safe_tx_hash(SAFE, 999, &reference)
        );
        assert_eq!(
            steps_sentence(amount, U256::ZERO),
            "One step in one owner batch: send 0.05 HYPE from your wallet to HyperCore."
        );
    }

    #[test]
    fn value_on_a_calldata_call_a_foreign_chain_or_a_second_send_is_refused() {
        let amount = U256::from(HYPE / 20);
        let funding = Funding {
            native: U256::ZERO,
            wrapped: U256::from(HYPE),
        };
        let (mut calls, _, _) = batch(amount, funding);
        calls[0].value = U256::from(1);
        assert!(verify_route(&calls).unwrap_err().contains("calldata"));
        let (mut calls, _, _) = batch(amount, funding);
        calls[1].to = Address::repeat_byte(0x99);
        assert!(verify_route(&calls).is_err());
        let (mut calls, _, _) = batch(amount, funding);
        calls.push(calls[1].clone());
        assert!(verify_route(&calls).is_err());
        let (mut calls, _, _) = batch(amount, funding);
        calls[0].to = Address::repeat_byte(0x99);
        assert!(verify_route(&calls).unwrap_err().contains("withdraw"));
        for chain in ["base", "mainnet", "optimism"] {
            assert!(matches!(
                route_calls(chain, amount, funding).unwrap_err(),
                RouteError::ChainWithoutRoute(_)
            ));
            assert!(wrapped_native_for(chain).is_none());
        }
        assert_eq!(
            route_calls("hyperevm", U256::ZERO, funding).unwrap_err(),
            RouteError::ZeroAmount
        );
        let short = route_calls(
            "hyperevm",
            amount,
            Funding {
                native: U256::from(1),
                wrapped: U256::from(2),
            },
        )
        .unwrap_err();
        assert!(
            short
                .to_string()
                .contains("less than the 0.05 HYPE requested"),
            "{short}"
        );
    }

    #[test]
    fn a_preimage_whose_value_differs_from_the_batch_is_refused_and_never_saved() {
        let amount = U256::from(HYPE / 20);
        let (_, batch, mut preimage) = batch(
            amount,
            Funding {
                native: U256::from(HYPE),
                wrapped: U256::ZERO,
            },
        );
        preimage_matches_batch(&preimage, &batch).unwrap();
        preimage.calls[0].value = amount - U256::from(1);
        assert!(preimage_matches_batch(&preimage, &batch).is_err());
        let dir = tempfile::tempdir().unwrap();
        let artifact = Artifact {
            machine: "hyper".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: SAFE,
            amount_base_units: amount,
            unwrap_base_units: U256::ZERO,
            before_core_hype_units: Some("0.001".into()),
            preimage: preimage.clone(),
            safe_tx_hash: digest(&preimage).unwrap(),
            tx_builder_json: serde_json::to_string(&batch).unwrap(),
            from_block: 1,
            created_at_ms: 5,
            simulation: "not simulated".into(),
        };
        assert!(save(dir.path(), &artifact).is_err());
        assert!(load_all(dir.path(), "hyper").is_empty());
        let honest = Artifact {
            preimage: preimage_from_batch(SAFE, 999, 7, &batch).unwrap(),
            safe_tx_hash: digest(&preimage_from_batch(SAFE, 999, 7, &batch).unwrap()).unwrap(),
            ..artifact
        };
        save(dir.path(), &honest).unwrap();
        assert!(save(dir.path(), &honest).is_err(), "immutable once written");
        assert_eq!(load_all(dir.path(), "hyper"), vec![honest.clone()]);
        assert!(load_all(dir.path(), "other").is_empty());
    }

    /// Zero value is thirty-two zero bytes, and a zero-value preimage serializes without the
    /// field, so stored digests are unchanged.
    #[test]
    fn zero_value_calls_pack_serialize_and_hash_exactly_as_before() {
        let call = tr::InnerCall {
            to: Address::repeat_byte(0x22),
            data: vec![0xde, 0xad],
            value: U256::ZERO,
        };
        let mut legacy = vec![0u8];
        legacy.extend_from_slice(call.to.as_slice());
        legacy.extend_from_slice(&[0u8; 32]);
        let mut len = [0u8; 32];
        len[31] = 2;
        legacy.extend_from_slice(&len);
        legacy.extend_from_slice(&[0xde, 0xad]);
        assert_eq!(tr::encode_multisend(std::slice::from_ref(&call)), legacy);
        let shown = ShownCall {
            to: call.to,
            data: "0xdead".into(),
            value: U256::ZERO,
        };
        let json = serde_json::to_string(&shown).unwrap();
        assert!(!json.contains("value"), "{json}");
        let parsed: ShownCall = serde_json::from_str(
            r#"{"to":"0x2222222222222222222222222222222222222222","data":"0xdead"}"#,
        )
        .unwrap();
        assert_eq!(parsed, shown);
        let preimage = BatchPreimage {
            safe: SAFE,
            chain_id: 8453,
            nonce: 3,
            calls: vec![shown],
            value_route: true,
        };
        let reference = SafeTx {
            to: call.to,
            value: U256::ZERO,
            data: vec![0xde, 0xad].into(),
            operation: 0,
            safeTxGas: U256::ZERO,
            baseGas: U256::ZERO,
            gasPrice: U256::ZERO,
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            nonce: U256::from(3),
        };
        assert_eq!(
            digest(&preimage).unwrap(),
            safe_tx_hash(SAFE, 8453, &reference)
        );
    }
}
