//! The hash of a module call, saved before the call can leave.
//!
//! The wallet the executor signs with is wrapped: once the call is signed, its hash goes onto the
//! operation row, and only then is the signature handed on. A hash that can't be saved gives no
//! signature, so nothing can be sent. The executor's order is unchanged: its hook decides first,
//! it signs once and sends exactly what was signed. (A key service may sign the same call
//! differently each time, so the hash can't be computed with a second signature.)
use std::sync::{Arc, Mutex, OnceLock};

use alloy::consensus::{SignableTransaction, TxEip1559, TxLegacy};
use alloy::network::{EthereumWallet, TxSigner};
use alloy::primitives::{Address, B256, Signature};

use crate::indexer::IndexerStore;
use crate::reliability::{first_send, status as st};

const NOT_SAVED: &str = "the transaction's hash couldn't be saved first, so it was not sent";
const UNKNOWN_FORM: &str = "the transaction has a form Orbit doesn't sign, so it was not sent";

/// The hash of the signature that was handed on. Empty: nothing signed has left the wallet.
pub(crate) type Released = Arc<OnceLock<B256>>;

struct SavesHash {
    wallet: EthereumWallet,
    operator: Address,
    save: Box<dyn Fn(B256) -> bool + Send + Sync>,
    released: Released,
}

/// `wallet` for one send of the operation `key`, and what tells afterwards whether a signature
/// was handed on. `then` writes down one more thing for the hash before that.
pub(crate) fn saving_then(
    wallet: &EthereumWallet,
    operator: Address,
    store: &Arc<Mutex<IndexerStore>>,
    key: &str,
    then: impl Fn(B256) -> bool + Send + Sync + 'static,
) -> (EthereumWallet, Released) {
    let (store, key) = (store.clone(), key.to_string());
    let released = Released::default();
    let signer = SavesHash {
        wallet: wallet.clone(),
        operator,
        save: Box::new(move |hash| save(&store, &key, hash) && then(hash)),
        released: released.clone(),
    };
    (EthereumWallet::new(signer), released)
}

/// `hash` onto the row of the send in flight. False when that row isn't there or changed.
fn save(store: &Mutex<IndexerStore>, key: &str, hash: B256) -> bool {
    let Ok(g) = store.lock() else { return false };
    let Ok(Some(old)) = g.get_operation(key) else {
        return false;
    };
    if old.status != st::SEND_UNCONFIRMED || old.tx_hash.is_some() {
        return false;
    }
    let Some(detail_json) = first_send::with_hash(&old.detail_json, hash) else {
        return false;
    };
    let new = crate::indexer::store::OperationRow {
        detail_json,
        ..old.clone()
    };
    matches!(g.replace_operation_if_unchanged(&old, &new), Ok(true))
}

/// The hash `tx` has once signed with `signature`. `None` for a form Orbit doesn't build, or when
/// the copy the hash is taken from isn't exactly `tx`.
pub(crate) fn hash_of(
    tx: &dyn SignableTransaction<Signature>,
    signature: Signature,
) -> Option<B256> {
    match tx.ty() {
        2 => {
            let copy = TxEip1559 {
                chain_id: tx.chain_id()?,
                nonce: tx.nonce(),
                gas_limit: tx.gas_limit(),
                max_fee_per_gas: tx.max_fee_per_gas(),
                max_priority_fee_per_gas: tx.max_priority_fee_per_gas()?,
                to: tx.kind(),
                value: tx.value(),
                access_list: tx.access_list().cloned().unwrap_or_default(),
                input: tx.input().clone(),
            };
            (copy.signature_hash() == tx.signature_hash())
                .then(|| *copy.into_signed(signature).hash())
        }
        0 => {
            let copy = TxLegacy {
                chain_id: tx.chain_id(),
                nonce: tx.nonce(),
                gas_price: tx.gas_price()?,
                gas_limit: tx.gas_limit(),
                to: tx.kind(),
                value: tx.value(),
                input: tx.input().clone(),
            };
            (copy.signature_hash() == tx.signature_hash())
                .then(|| *copy.into_signed(signature).hash())
        }
        _ => None,
    }
}

#[async_trait::async_trait]
impl TxSigner<Signature> for SavesHash {
    fn address(&self) -> Address {
        self.operator
    }

    async fn sign_transaction(
        &self,
        tx: &mut dyn SignableTransaction<Signature>,
    ) -> alloy::signers::Result<Signature> {
        let signer = self
            .wallet
            .signer_by_address(self.operator)
            .ok_or_else(|| alloy::signers::Error::message("Orbit's signer is not available"))?;
        let signature = signer.sign_transaction(tx).await?;
        let hash =
            hash_of(tx, signature).ok_or_else(|| alloy::signers::Error::message(UNKNOWN_FORM))?;
        if !(self.save)(hash) || self.released.set(hash).is_err() {
            return Err(alloy::signers::Error::message(NOT_SAVED));
        }
        Ok(signature)
    }
}
