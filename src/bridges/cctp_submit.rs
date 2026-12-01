//! Submitting the CCTP claim: Circle `receiveMessage`, unattended.
//!
//! A claim chooses nothing: the recipient is fixed inside Circle's signed message,
//! `destinationCaller` is `bytes32(0)` so anyone may submit it, and the submitter contributes
//! only gas. This module builds one call, `receiveMessage(message, attestation)`, to one
//! address (Circle's `MessageTransmitterV2`, code-verified per chain), and takes no target,
//! calldata or amount from a caller. It is the only sanctioned CCTP claim path.
//!
//! A failed claim costs gas and retries next pass; one that never succeeds is escalated with
//! the calldata for a human to send. Other operator-key signatures live in
//! `signing_inventory`.

use alloy::{
    consensus::{Transaction, TxEnvelope, transaction::SignerRecoverable},
    eips::{Decodable2718, Encodable2718},
    network::{EthereumWallet, TransactionBuilder},
    primitives::{Address, B256, Bytes, TxKind, U256, keccak256},
    providers::{Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
};

use crate::{bridges::cctp, settings::Settings};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    chain_id: u64,
    operator: Address,
    transmitter: Address,
    message_hash: B256,
    nonce: u64,
    raw: Bytes,
    hash: B256,
    broadcasts: u8,
}
pub struct Submission {
    pub hash: String,
    pub acknowledged: bool,
}
fn validate(
    attempt: &Attempt,
    chain: u64,
    operator: Address,
    transmitter: Address,
    message: &Bytes,
) -> Result<(), String> {
    if attempt.chain_id != chain
        || attempt.operator != operator
        || attempt.transmitter != transmitter
        || attempt.message_hash != keccak256(message)
        || attempt.hash != keccak256(&attempt.raw)
    {
        return Err("Claim journal identity mismatch; recover the original attempt".into());
    }
    let mut raw = attempt.raw.as_ref();
    let tx =
        TxEnvelope::decode_2718(&mut raw).map_err(|_| "Claim journal transaction is corrupt")?;
    // Decode both arguments: a later attestation may change, but this journal must contain a
    // claim for precisely the original Circle message. The same interface `cctp::claim_calldata`
    // encodes with, so the "same message" check cannot drift from what is sent.
    use alloy::sol_types::SolCall;
    let call = cctp::IMessageTransmitterV2::receiveMessageCall::abi_decode(tx.input())
        .map_err(|_| "Claim journal call invalid")?;
    if !raw.is_empty()
        || tx.chain_id() != Some(chain)
        || tx.recover_signer().ok() != Some(operator)
        || tx.to() != Some(transmitter)
        || tx.value() != U256::ZERO
        || tx.nonce() != attempt.nonce
        || call.message != *message
        || call.attestation.is_empty()
    {
        return Err("Claim journal transaction differs from the original claim".into());
    }
    Ok(())
}
fn persist(path: &std::path::Path, attempt: &Attempt) -> Result<(), String> {
    crate::watchdog_config::save(
        path,
        &serde_json::to_vec(attempt).map_err(|_| "Claim journal encode failed")?,
    )?;
    std::fs::File::open(path.parent().ok_or("Claim journal path invalid")?)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Claim journal sync failed".into())
}

/// Holds the operator wallet and turns an attested message into a submitted
/// transaction. Constructed only where a wallet already exists.
pub struct Claimer<'a> {
    wallet: &'a EthereumWallet,
    settings: &'a Settings,
}

impl<'a> Claimer<'a> {
    pub fn new(wallet: &'a EthereumWallet, settings: &'a Settings) -> Self {
        Self { wallet, settings }
    }

    /// A claim runs while actions are paused, like an exit, because it only brings the money
    /// home to the owner's own Safe. It waits while the receiving network is paused, through the
    /// same clearing gate every other send takes (`confirm_unless_checked_clearing`). Only a
    /// configured Safe on that network can carry such a pause; with none there, nothing holds
    /// the claim.
    async fn refuse_if_network_held(
        &self,
        chain: &str,
        recipient: Option<Address>,
        provider: &crate::chain::RootProvider,
    ) -> std::result::Result<(), String> {
        use crate::onboard::reference_rpc as reference;
        let held = |why: &str| format!("{}: {why}", super::claim_pass::NETWORK_HELD_CLAIM);
        let state_dir = self.settings.state_dir();
        let configured = reference::configured_safe_addresses(self.settings, chain);
        if configured.is_empty() {
            // No configured Safe on that network: none of the checks that
            // pause a network can apply, but a standing record still holds.
            return reference::refuse_if_paused_among(&state_dir, chain, Some(&configured))
                .map_err(|e| held(&e.to_string()));
        }
        // Matched by chain id, the way the configured list and the pause
        // records are keyed, so an alias ("ethereum" / "mainnet") resolves.
        let id = crate::chain::chain_id_for(chain);
        let on_chain = |m: &&crate::settings::MachineConfig| {
            id.is_some() && crate::chain::chain_id_for(&m.chain) == id
        };
        let machine = self
            .settings
            .machines
            .values()
            .filter(on_chain)
            .find(|m| Some(m.safe) == recipient)
            .or_else(|| self.settings.machines.values().find(on_chain));
        let Some(machine) = machine else {
            // Fail closed: Safes are configured there but none resolves, so
            // the network check cannot be run for this claim.
            return Err(held(
                "Orbit could not match the receiving network to your Safe there, so it cannot check that network yet",
            ));
        };
        let endpoints = self
            .settings
            .rpc_urls
            .get(&machine.chain)
            .or_else(|| self.settings.rpc_urls.get(chain))
            .map(|e| e.list())
            .unwrap_or_default();
        match reference::confirm_unless_checked_clearing(
            &state_dir,
            &machine.chain,
            Some((provider, endpoints.as_slice())),
            machine.safe,
            machine.module,
            None,
            &configured,
            crate::onboard::reference_reads::Tuning::from_fork(&self.settings.fork),
            true,
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(crate::Error::NetworkPaused { sentence, .. }) => Err(held(&sentence)),
            Err(crate::Error::PolicyDenied { explanation, .. }) => Err(held(&explanation)),
            Err(e) => Err(held(&e.to_string())),
        }
    }

    /// Submits `receiveMessage(message, attestation)` on `chain`'s transmitter.
    ///
    /// Returns the tx hash. Broadcast only: it does not wait for the receipt or report
    /// settlement; the destination `MintAndWithdraw` settles, and the resolver reads it later.
    ///
    /// The transmitter must have code on this chain, so an unrecognised chain is never handed a
    /// plausible address with nothing behind it.
    pub async fn submit(
        &self,
        pending: &crate::bridges::PendingBridge,
        message: &Bytes,
        attestation: &Bytes,
    ) -> std::result::Result<Submission, String> {
        let chain = &pending.dest_chain;
        let route = pending
            .cctp_route
            .as_ref()
            .ok_or("claim requires recorded CCTP deployment metadata")?;
        if crate::chain::chain_id_for(chain) != Some(route.to_chain) {
            return Err("claim chain differs from recorded deployment".into());
        }
        super::metadata::verify_pending_message(pending, message)?;
        let url = self
            .settings
            .rpc_urls
            .get(chain)
            .and_then(|e| e.primary())
            .ok_or_else(|| format!("no rpc_urls.{chain} for the claim"))?
            .to_string();
        let parsed = url
            .parse::<reqwest::Url>()
            .map_err(|e| format!("claim endpoint url: {e}"))?;

        let transmitter = route.destination.message_transmitter;
        let plain = ProviderBuilder::new()
            .connect_client(crate::chain::pacing::client(parsed.clone()))
            .erased();
        self.refuse_if_network_held(chain, pending.recipient.parse().ok(), &plain)
            .await?;
        super::metadata_rpc::verify_destination(&plain, route)
            .await
            .map_err(|error| error.to_string())?;
        match plain.get_code_at(transmitter).await {
            Ok(code) if code.is_empty() => {
                return Err(format!(
                    "MessageTransmitterV2 {transmitter:?} has NO CODE on {chain} — refusing to \
                     submit a claim to an empty account"
                ));
            }
            Ok(_) => {}
            Err(e) => return Err(format!("could not verify the transmitter has code: {e}")),
        }

        let data = cctp::claim_calldata(message, attestation);
        // The claim is signed by the operator key, so it takes the same cross-process gate as
        // every other send (the kernel lock is shared; a CLI one-shot beside this poller waits).
        let send_gate =
            crate::writes::send_gate::SendGate::in_state_dir(&self.settings.state_dir())
                .lock()
                .await
                .map_err(|e| e.to_string())?;
        let operator = self.wallet.default_signer().address();
        let journal = self.settings.state_dir().join("cctp-claims").join(format!(
            "{}-{:x}.json",
            route.to_chain,
            keccak256(message)
        ));
        let attempt = match std::fs::symlink_metadata(&journal) {
            Ok(_) => serde_json::from_slice::<Attempt>(&crate::watchdog_config::read(&journal)?)
                .map_err(|_| "Claim journal is unreadable; no replacement send is authorized")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let nonce = plain
                    .get_transaction_count(operator)
                    .pending()
                    .await
                    .map_err(|_| "Claim operator nonce unavailable")?;
                let signing = ProviderBuilder::new()
                    .wallet(self.wallet.clone())
                    .connect_client(crate::chain::pacing::client(parsed));
                let tx = TransactionRequest::default()
                    .with_from(operator)
                    .with_chain_id(route.to_chain)
                    .with_nonce(nonce)
                    .with_kind(TxKind::Call(transmitter))
                    .with_value(U256::ZERO)
                    .with_input(data);
                let signed = signing
                    .fill(tx)
                    .await
                    .map_err(|_| "Claim could not be signed; nothing broadcast")?;
                let raw: Bytes = signed
                    .as_envelope()
                    .ok_or("Claim signature unavailable")?
                    .encoded_2718()
                    .into();
                Attempt {
                    chain_id: route.to_chain,
                    operator,
                    transmitter,
                    message_hash: keccak256(message),
                    nonce,
                    hash: keccak256(&raw),
                    raw,
                    broadcasts: 0,
                }
            }
            Err(_) => {
                return Err(
                    "Claim journal cannot be read; no replacement send is authorized".into(),
                );
            }
        };
        validate(&attempt, route.to_chain, operator, transmitter, message)?;
        broadcast_attempt(plain, attempt, &journal, send_gate).await
    }
}

async fn broadcast_attempt(
    plain: crate::chain::RootProvider,
    mut attempt: Attempt,
    journal: &std::path::Path,
    send_gate: crate::writes::send_gate::SendGuard,
) -> Result<Submission, String> {
    if attempt.broadcasts > 0 {
        if let Ok(Some(_)) = plain.get_transaction_receipt(attempt.hash).await {
            return Ok(Submission {
                hash: format!("{:?}", attempt.hash),
                acknowledged: true,
            });
        }
        // Exhaustion preserves the original hash for receipt/mint recovery.
        // Never choose a new nonce, even after the inflight window expires.
        if attempt.broadcasts >= 3 {
            return Ok(Submission {
                hash: format!("{:?}", attempt.hash),
                acknowledged: false,
            });
        }
    }
    attempt.broadcasts += 1;
    persist(journal, &attempt)?; // durable signed bytes BEFORE broadcast
    // Cancellation of a poll caller cannot release an ongoing sender's gate.
    tokio::spawn(async move {
        let _guard = send_gate;
        let acknowledged = plain
            .send_raw_transaction(&attempt.raw)
            .await
            .is_ok_and(|p| *p.tx_hash() == attempt.hash);
        Submission {
            hash: format!("{:?}", attempt.hash),
            acknowledged,
        }
    })
    .await
    .map_err(|_| "Claim sender interrupted; recover its original journal".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::bridges::cctp;

    #[tokio::test]
    async fn lost_claim_responses_reuse_durable_signed_bytes_with_a_bounded_retry_count() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = seen.clone();
        let app = Router::new().route("/", post(move |Json(request): Json<Value>| {
            let captured = captured.clone();
            async move {
                if request["method"] == "eth_sendRawTransaction" {
                    // Emulate acceptance with a lost acknowledgement. Every
                    // retry must be identical, even after reopening the journal.
                    captured.lock().unwrap().push(request["params"][0].as_str().unwrap().into());
                    Json(json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":"response lost after acceptance"}}))
                } else {
                    Json(json!({"jsonrpc":"2.0","id":request["id"],"result":null}))
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = ProviderBuilder::new()
            .connect_http(
                format!("http://{}", listener.local_addr().unwrap())
                    .parse()
                    .unwrap(),
            )
            .erased();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let operator = wallet.default_signer().address();
        let message = Bytes::from(vec![1; 248]);
        let transmitter = cctp::message_transmitter();
        let tx = TransactionRequest::default()
            .with_chain_id(8453)
            .with_from(operator)
            .with_to(transmitter)
            .with_input(cctp::claim_calldata(&message, &Bytes::from(vec![2; 65])))
            .with_nonce(7)
            .with_gas_limit(100_000)
            .with_gas_price(1)
            .with_value(U256::ZERO);
        let envelope = tx.build(&wallet).await.unwrap();
        let raw: Bytes = envelope.encoded_2718().into();
        let mut attempt = Attempt {
            chain_id: 8453,
            operator,
            transmitter,
            message_hash: keccak256(&message),
            nonce: 7,
            hash: keccak256(&raw),
            raw: raw.clone(),
            broadcasts: 0,
        };
        validate(&attempt, 8453, operator, transmitter, &message).unwrap();
        assert!(validate(&attempt, 1, operator, transmitter, &message).is_err());
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("claims/one.json");
        for index in 0..4 {
            let guard = crate::writes::send_gate::SendGate::in_state_dir(dir.path())
                .lock()
                .await
                .unwrap();
            let result = broadcast_attempt(provider.clone(), attempt, &journal, guard)
                .await
                .unwrap();
            assert!(!result.acknowledged);
            assert_eq!(result.hash, format!("{:?}", keccak256(&raw)));
            attempt =
                serde_json::from_slice(&crate::watchdog_config::read(&journal).unwrap()).unwrap();
            validate(&attempt, 8453, operator, transmitter, &message).unwrap();
            assert_eq!(attempt.broadcasts, (index + 1).min(3));
        }
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|r| r == &format!("{raw}")));
        server.abort();
    }

    /// The claim targets exactly one address and one function, and both are the measured ones.
    #[test]
    fn the_claim_is_one_call_to_one_measured_address() {
        let data = cctp::claim_calldata(
            &alloy::primitives::Bytes::from(vec![1u8; 248]),
            &alloy::primitives::Bytes::from(vec![2u8; 65]),
        );
        assert_eq!(
            &data[0..4],
            // receiveMessage(bytes,bytes) — the selector a real successful claim
            // was observed to use.
            &alloy::primitives::hex::decode("57ecfd28").unwrap()[..],
            "the claim selector must be receiveMessage(bytes,bytes)"
        );
        assert_eq!(
            format!("{:?}", cctp::message_transmitter()).to_lowercase(),
            "0x81d40f21f12a8f0e3252bccb954d722d4c464b64",
            "the transmitter is the address derived from TokenMessengerV2.localMessageTransmitter()"
        );
    }
}
