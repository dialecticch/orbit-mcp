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
    /// Claims for this message that were mined and reverted; each one cost gas.
    #[serde(default, skip_serializing_if = "is_zero")]
    reverts: u8,
    /// When a node last refused these bytes, so the next try waits [`RESEND_AFTER_S`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused_unix: Option<i64>,
    /// That refusal was for missing gas.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    refused_for_gas: bool,
}
fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Seconds between two tries of a claim the node refused. A refused claim was never mined and cost
/// nothing, so the tries themselves have no limit.
const RESEND_AFTER_S: i64 = 120;
/// Mined claims that reverted before Orbit stops signing new ones; the escalation carries on.
const MAX_REVERTS: u8 = 3;

/// What became of the claim transaction on this pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// A node accepted it, already holds it, or it is mined.
    Sent,
    /// No clear answer: it may or may not be out.
    Unknown,
    /// The node refused it; nothing is out.
    Refused { no_gas: bool },
}
#[derive(Debug)]
pub struct Submission {
    pub hash: String,
    pub delivery: Delivery,
}

/// What a saved attempt needs now, from the destination chain.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Mined, or in the node's pool: nothing to send.
    Out,
    /// Send the same signed bytes again: same nonce, same hash, so at most one is ever mined.
    Resend,
    /// These bytes can never deliver the message; a new claim may be signed.
    Replace { reverted: bool },
}

/// Reads where a saved attempt stands. Every failed read is an error, never "not there". The caller
/// holds the send lock.
async fn reconcile(
    plain: &crate::chain::RootProvider,
    attempt: &Attempt,
    message: &Bytes,
) -> Result<Next, String> {
    let unread = |what: &str| format!("could not read {what}; nothing was sent, it is tried again");
    // The confirmed nonce before the receipt: a claim mined between the two reads shows its receipt.
    let confirmed = plain
        .get_transaction_count(attempt.operator)
        .latest()
        .await
        .map_err(|_| unread("the claim wallet's confirmed nonce"))?;
    let receipt = plain
        .get_transaction_receipt(attempt.hash)
        .await
        .map_err(|_| unread("the claim's receipt"))?;
    let reverted = match receipt {
        Some(r) if r.status() => return Ok(Next::Out),
        Some(_) => true,
        None => false,
    };
    if reverted || confirmed > attempt.nonce {
        let nonce = super::cctp::nonce_from_message(message)
            .ok_or("claim message is too short to carry a nonce")?;
        let used = cctp::IMessageTransmitterV2::new(attempt.transmitter, plain)
            .usedNonces(nonce)
            .call()
            .await
            .map_err(|_| unread("whether the message was already claimed"))?;
        return Ok(if used.is_zero() {
            Next::Replace { reverted }
        } else {
            Next::Out
        });
    }
    if plain
        .get_transaction_by_hash(attempt.hash)
        .await
        .map_err(|_| unread("whether the claim is waiting"))?
        .is_some()
    {
        return Ok(Next::Out);
    }
    let pending = plain
        .get_transaction_count(attempt.operator)
        .pending()
        .await
        .map_err(|_| unread("the claim wallet's pending nonce"))?;
    if pending > attempt.nonce {
        // Resending could push that other transaction out of the pool.
        return Err(
            "another transaction of the claim wallet is waiting in this claim's place; \
                    the claim waits for it"
                .into(),
        );
    }
    Ok(Next::Resend)
}

/// What a node's answer to the broadcast means.
fn delivery_of(e: &alloy::transports::TransportError) -> Delivery {
    let Some(answer) = e.as_error_resp() else {
        return Delivery::Unknown;
    };
    let text = answer.message.to_ascii_lowercase();
    if text.contains("already known") || text.contains("known transaction") {
        return Delivery::Sent;
    }
    // Only answers that plainly mean "not accepted". A provider can say "timeout" or "internal
    // error" after it took the transaction, and "nonce too low" can mean this claim was just mined.
    const NOT_ACCEPTED: &[&str] = &[
        "insufficient funds",
        "underpriced",
        "less than block base fee",
        "intrinsic gas too low",
        "exceeds block gas limit",
    ];
    if NOT_ACCEPTED.iter().any(|m| text.contains(m)) {
        Delivery::Refused {
            no_gas: says_no_gas(&text),
        }
    } else {
        Delivery::Unknown
    }
}
fn says_no_gas(text: &str) -> bool {
    text.to_ascii_lowercase().contains("insufficient funds")
}
fn refused_recently(attempt: &Attempt, now: i64) -> bool {
    attempt
        .refused_unix
        .is_some_and(|at| (0..RESEND_AFTER_S).contains(&(now - at)))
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
            false,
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
        let journal = self.settings.state_dir().join("cctp-claims").join(format!(
            "{}-{:x}.json",
            route.to_chain,
            keccak256(message)
        ));
        // A claim the node just refused waits its turn before any network call.
        if let Ok(Some(saved)) = saved_attempt(&journal)
            && refused_recently(&saved, chrono::Utc::now().timestamp())
        {
            return Ok(Submission {
                hash: format!("{:?}", saved.hash),
                delivery: Delivery::Refused {
                    no_gas: saved.refused_for_gas,
                },
            });
        }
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

        // The claim is signed by the operator key, so it takes the same cross-process gate as
        // every other send (the kernel lock is shared; a CLI one-shot beside this poller waits).
        let send_gate =
            crate::writes::send_gate::SendGate::in_state_dir(&self.settings.state_dir())
                .lock()
                .await
                .map_err(|e| e.to_string())?;
        // On the heap: one more async level inline is too deep for the callers' layout.
        crate::heap_future::on_heap(|| {
            send_or_replace(
                self.wallet,
                plain,
                parsed,
                (route.to_chain, transmitter),
                (message, attestation),
                &journal,
                send_gate,
            )
        })
        .await
    }
}

/// Under the send lock and after every network check: sends the saved claim again, leaves one that
/// is out, or signs a new one where the saved one can never land.
async fn send_or_replace(
    wallet: &EthereumWallet,
    plain: crate::chain::RootProvider,
    endpoint: reqwest::Url,
    (to_chain, transmitter): (u64, Address),
    (message, attestation): (&Bytes, &Bytes),
    journal: &std::path::Path,
    send_gate: crate::writes::send_gate::SendGuard,
) -> Result<Submission, String> {
    let operator = wallet.default_signer().address();
    let saved = saved_attempt(journal)?;
    let mut reverts = 0;
    if let Some(saved) = saved {
        validate(&saved, to_chain, operator, transmitter, message)?;
        let next = if saved.broadcasts == 0 {
            Next::Resend
        } else {
            reconcile(&plain, &saved, message).await?
        };
        match next {
            Next::Out => {
                return Ok(Submission {
                    hash: format!("{:?}", saved.hash),
                    delivery: Delivery::Sent,
                });
            }
            Next::Resend => {
                return broadcast_attempt(plain, saved, journal, send_gate).await;
            }
            Next::Replace { reverted } => {
                reverts = saved.reverts.saturating_add(reverted.into());
                if reverts >= MAX_REVERTS {
                    return Err(format!(
                        "the claim was mined and refused {MAX_REVERTS} times; {}",
                        super::claim_pass::NO_MORE_CLAIMS
                    ));
                }
            }
        }
    }
    // The first claim, or a new one with today's attestation where the saved one can't land.
    let nonce = plain
        .get_transaction_count(operator)
        .pending()
        .await
        .map_err(|_| "Claim operator nonce unavailable")?;
    let signing = ProviderBuilder::new()
        .wallet(wallet.clone())
        .connect_client(crate::chain::pacing::client(endpoint));
    let tx = TransactionRequest::default()
        .with_from(operator)
        .with_chain_id(to_chain)
        .with_nonce(nonce)
        .with_kind(TxKind::Call(transmitter))
        .with_value(U256::ZERO)
        .with_input(cctp::claim_calldata(message, attestation));
    let signed = signing.fill(tx).await.map_err(|e| {
        if says_no_gas(&e.to_string()) {
            super::claim_pass::NO_GAS_CLAIM.to_string()
        } else {
            "Claim could not be signed; nothing broadcast".to_string()
        }
    })?;
    let raw: Bytes = signed
        .as_envelope()
        .ok_or("Claim signature unavailable")?
        .encoded_2718()
        .into();
    let attempt = Attempt {
        chain_id: to_chain,
        operator,
        transmitter,
        message_hash: keccak256(message),
        nonce,
        hash: keccak256(&raw),
        raw,
        broadcasts: 0,
        reverts,
        refused_unix: None,
        refused_for_gas: false,
    };
    validate(&attempt, to_chain, operator, transmitter, message)?;
    broadcast_attempt(plain, attempt, journal, send_gate).await
}

/// The saved attempt, `None` when there is none. An unreadable one is an error: no replacement is
/// signed over a claim that may be out.
fn saved_attempt(journal: &std::path::Path) -> Result<Option<Attempt>, String> {
    match std::fs::symlink_metadata(journal) {
        Ok(_) => serde_json::from_slice(&crate::watchdog_config::read(journal)?)
            .map(Some)
            .map_err(|_| "Claim journal is unreadable; no replacement send is authorized".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Claim journal cannot be read; no replacement send is authorized".into()),
    }
}

/// Saves the signed bytes, then sends exactly those.
async fn broadcast_attempt(
    plain: crate::chain::RootProvider,
    mut attempt: Attempt,
    journal: &std::path::Path,
    send_gate: crate::writes::send_gate::SendGuard,
) -> Result<Submission, String> {
    attempt.broadcasts = attempt.broadcasts.saturating_add(1);
    attempt.refused_unix = None;
    attempt.refused_for_gas = false;
    persist(journal, &attempt)?; // durable signed bytes BEFORE broadcast
    let journal = journal.to_path_buf();
    // Cancellation of a poll caller cannot release an ongoing sender's gate.
    tokio::spawn(async move {
        let _guard = send_gate;
        let delivery = match plain.send_raw_transaction(&attempt.raw).await {
            Ok(p) if *p.tx_hash() == attempt.hash => Delivery::Sent,
            Ok(_) => Delivery::Unknown,
            Err(e) => delivery_of(&e),
        };
        if let Delivery::Refused { no_gas } = delivery {
            attempt.refused_unix = Some(chrono::Utc::now().timestamp());
            attempt.refused_for_gas = no_gas;
            // Only the spacing depends on this; the signed bytes are already saved.
            let _ = persist(&journal, &attempt);
        }
        Submission {
            hash: format!("{:?}", attempt.hash),
            delivery,
        }
    })
    .await
    .map_err(|_| "Claim sender interrupted; recover its original journal".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::bridges::cctp;

    /// One JSON-RPC endpoint whose answers a test sets per method; every raw send is recorded.
    #[derive(Clone, Default)]
    struct Node {
        answers: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Value>>>,
        sent: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }
    use serde_json::{Value, json};
    impl Node {
        /// `Err(message)` answers with a JSON-RPC error.
        fn on(&self, method: &str, answer: std::result::Result<Value, &str>) {
            let body = match answer {
                Ok(v) => json!({"jsonrpc":"2.0","id":0,"result":v}),
                Err(m) => json!({"jsonrpc":"2.0","id":0,"error":{"code":-32000,"message":m}}),
            };
            self.answers.lock().unwrap().insert(method.into(), body);
        }
        async fn serve(&self) -> crate::chain::RootProvider {
            let url = self.serve_url().await;
            ProviderBuilder::new().connect_http(url).erased()
        }
        async fn serve_url(&self) -> reqwest::Url {
            use axum::{Json, Router, routing::post};
            let node = self.clone();
            let app = Router::new().route(
                "/",
                post(move |Json(request): Json<Value>| {
                    let node = node.clone();
                    async move {
                        let mut method = request["method"].as_str().unwrap().to_string();
                        if method == "eth_getTransactionCount" {
                            method = format!("{method}:{}", request["params"][1].as_str().unwrap());
                        }
                        if method == "eth_sendRawTransaction" {
                            let raw = request["params"][0].as_str().unwrap();
                            node.sent.lock().unwrap().push(raw.into());
                        }
                        let mut body = node
                            .answers
                            .lock()
                            .unwrap()
                            .get(&method)
                            .cloned()
                            .unwrap_or_else(|| panic!("unexpected {method}"));
                        body["id"] = request["id"].clone();
                        Json(body)
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            url.parse().unwrap()
        }
        /// The claim (nonce 7) is unknown everywhere and its place is free.
        fn nothing_known(&self) {
            self.on("eth_getTransactionCount:latest", Ok(json!("0x7")));
            self.on("eth_getTransactionCount:pending", Ok(json!("0x7")));
            self.on("eth_getTransactionReceipt", Ok(Value::Null));
            self.on("eth_getTransactionByHash", Ok(Value::Null));
            self.on("eth_call", Ok(json!(format!("{:#066x}", 0))));
        }
    }
    fn message() -> Bytes {
        Bytes::from(vec![1; 248])
    }
    fn wallet() -> EthereumWallet {
        EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random())
    }
    async fn signed_attempt() -> Attempt {
        signed_by(&wallet()).await
    }
    async fn signed_by(wallet: &EthereumWallet) -> Attempt {
        let operator = wallet.default_signer().address();
        let transmitter = cctp::message_transmitter();
        let tx = TransactionRequest::default()
            .with_chain_id(8453)
            .with_from(operator)
            .with_to(transmitter)
            .with_input(cctp::claim_calldata(&message(), &Bytes::from(vec![2; 65])))
            .with_nonce(7)
            .with_gas_limit(100_000)
            .with_gas_price(1)
            .with_value(U256::ZERO);
        let raw: Bytes = tx.build(wallet).await.unwrap().encoded_2718().into();
        Attempt {
            chain_id: 8453,
            operator,
            transmitter,
            message_hash: keccak256(message()),
            nonce: 7,
            hash: keccak256(&raw),
            raw,
            broadcasts: 0,
            reverts: 0,
            refused_unix: None,
            refused_for_gas: false,
        }
    }
    fn receipt(hash: B256, status: &str) -> Value {
        json!({"transactionHash":hash,"transactionIndex":"0x0","blockHash":B256::repeat_byte(3),
            "blockNumber":"0x10","from":Address::repeat_byte(1),"to":Address::repeat_byte(2),
            "cumulativeGasUsed":"0x1","gasUsed":"0x1","effectiveGasPrice":"0x1","contractAddress":null,
            "logs":[],"logsBloom":format!("0x{}","0".repeat(512)),"status":status,"type":"0x2"})
    }

    #[tokio::test]
    async fn a_refused_claim_is_sent_again_with_the_same_bytes_for_as_long_as_it_takes() {
        let node = Node::default();
        node.nothing_known();
        node.on(
            "eth_sendRawTransaction",
            Err("insufficient funds for gas * price + value"),
        );
        let provider = node.serve().await;
        let attempt = signed_attempt().await;
        let (raw, operator, transmitter) =
            (attempt.raw.clone(), attempt.operator, attempt.transmitter);
        validate(&attempt, 8453, operator, transmitter, &message()).unwrap();
        assert!(validate(&attempt, 1, operator, transmitter, &message()).is_err());
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("claims/one.json");
        let gate = crate::writes::send_gate::SendGate::in_state_dir(dir.path());
        let mut attempt = attempt;
        for round in 1..=5u8 {
            let out = broadcast_attempt(
                provider.clone(),
                attempt,
                &journal,
                gate.lock().await.unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(out.delivery, Delivery::Refused { no_gas: true });
            // Reopened from disk every time, as after a restart.
            attempt = saved_attempt(&journal).unwrap().unwrap();
            validate(&attempt, 8453, operator, transmitter, &message()).unwrap();
            assert_eq!(attempt.broadcasts, round);
            let at = attempt.refused_unix.unwrap();
            assert!(refused_recently(&attempt, at) && refused_recently(&attempt, at + 119));
            assert!(!refused_recently(&attempt, at + RESEND_AFTER_S));
            assert_eq!(
                reconcile(&provider, &attempt, &message()).await.unwrap(),
                Next::Resend
            );
        }
        // Gas arrives.
        node.on("eth_sendRawTransaction", Ok(json!(attempt.hash)));
        let out = broadcast_attempt(provider, attempt, &journal, gate.lock().await.unwrap())
            .await
            .unwrap();
        assert_eq!(out.delivery, Delivery::Sent);
        let saved = saved_attempt(&journal).unwrap().unwrap();
        assert!(saved.refused_unix.is_none() && !saved.refused_for_gas);
        let sent = node.sent.lock().unwrap();
        assert_eq!(sent.len(), 6);
        assert!(sent.iter().all(|r| *r == format!("{raw}")));
    }

    #[tokio::test]
    async fn a_saved_claim_is_replaced_only_when_it_can_never_land() {
        let node = Node::default();
        let provider = node.serve().await;
        let attempt = signed_attempt().await;
        let claim = message();
        let next = || reconcile(&provider, &attempt, &claim);
        let latest = "eth_getTransactionCount:latest";
        let pending = "eth_getTransactionCount:pending";

        // Mined and fine; waiting in the pool.
        node.nothing_known();
        node.on(
            "eth_getTransactionReceipt",
            Ok(receipt(attempt.hash, "0x1")),
        );
        assert_eq!(next().await.unwrap(), Next::Out);

        // Mined and reverted: a new claim, unless someone else's claim already delivered.
        node.on(
            "eth_getTransactionReceipt",
            Ok(receipt(attempt.hash, "0x0")),
        );
        assert_eq!(next().await.unwrap(), Next::Replace { reverted: true });
        node.on("eth_call", Ok(json!(format!("{:#066x}", 1))));
        assert_eq!(next().await.unwrap(), Next::Out);

        // Its nonce was used by another mined transaction.
        node.nothing_known();
        node.on(latest, Ok(json!("0x8")));
        assert_eq!(next().await.unwrap(), Next::Replace { reverted: false });

        // Another transaction waits in its place: sending could push that one out.
        node.nothing_known();
        node.on(pending, Ok(json!("0x8")));
        assert!(next().await.unwrap_err().contains("waits for it"));

        // A failed read is never "not there".
        for method in [
            latest,
            "eth_getTransactionReceipt",
            "eth_getTransactionByHash",
            pending,
        ] {
            node.nothing_known();
            node.on(method, Err("internal error"));
            assert!(
                next().await.unwrap_err().contains("could not read"),
                "{method}"
            );
        }
        node.nothing_known();
        node.on(latest, Ok(json!("0x8")));
        node.on("eth_call", Err("internal error"));
        assert!(next().await.unwrap_err().contains("could not read"));
        assert!(node.sent.lock().unwrap().is_empty(), "reading never sends");
    }

    #[test]
    fn the_nodes_answer_decides_whether_a_claim_is_out() {
        let answer = |m: &str| {
            delivery_of(&alloy::transports::TransportError::ErrorResp(
                serde_json::from_value(json!({"code":-32000,"message":m})).unwrap(),
            ))
        };
        assert_eq!(answer("already known"), Delivery::Sent);
        for refused in [
            "transaction underpriced",
            "max fee per gas less than block base fee: address 0x0",
            "intrinsic gas too low",
            "exceeds block gas limit",
        ] {
            assert_eq!(answer(refused), Delivery::Refused { no_gas: false });
        }
        for unclear in [
            "nonce too low",
            "timeout",
            "internal error",
            "response lost after acceptance",
        ] {
            assert_eq!(answer(unclear), Delivery::Unknown, "{unclear}");
        }
        assert_eq!(
            answer("INSUFFICIENT FUNDS for gas"),
            Delivery::Refused { no_gas: true }
        );
        assert_eq!(
            delivery_of(&alloy::transports::TransportErrorKind::custom_str(
                "timed out"
            )),
            Delivery::Unknown
        );
    }

    /// An answer lost after the node took the claim: unknown, its hash kept, never called refused.
    #[tokio::test]
    async fn a_lost_answer_keeps_the_claims_hash_and_resends_the_same_bytes() {
        let node = Node::default();
        node.nothing_known();
        node.on(
            "eth_sendRawTransaction",
            Err("response lost after acceptance"),
        );
        let provider = node.serve().await;
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("claims/one.json");
        let gate = crate::writes::send_gate::SendGate::in_state_dir(dir.path());
        let mut attempt = signed_attempt().await;
        let hash = format!("{:?}", attempt.hash);
        for _ in 0..2 {
            let guard = gate.lock().await.unwrap();
            let out = broadcast_attempt(provider.clone(), attempt, &journal, guard)
                .await
                .unwrap();
            assert_eq!((out.delivery, out.hash), (Delivery::Unknown, hash.clone()));
            attempt = saved_attempt(&journal).unwrap().unwrap();
            assert!(attempt.refused_unix.is_none());
        }
        let sent = node.sent.lock().unwrap();
        assert!(sent.len() == 2 && sent[0] == sent[1]);
    }

    /// A reverted claim is replaced with a new nonce and today's attestation. The count of reverts
    /// is on disk, and after the third nothing more is signed.
    #[tokio::test]
    async fn a_reverted_claim_is_signed_anew_and_the_third_revert_ends_it() {
        use alloy::sol_types::SolCall;
        let node = Node::default();
        node.nothing_known();
        node.on("eth_chainId", Ok(json!("0x2105")));
        node.on("eth_estimateGas", Ok(json!("0x186a0")));
        node.on("eth_gasPrice", Ok(json!("0x3b9aca00")));
        node.on("eth_maxPriorityFeePerGas", Ok(json!("0x1")));
        node.on(
            "eth_feeHistory",
            Ok(
                json!({"oldestBlock":"0x1","baseFeePerGas":["0x3b9aca00","0x3b9aca00"],
                "gasUsedRatio":[0.5],"reward":[["0x1"]]}),
            ),
        );
        // The answer's hash never matters here: an unclear answer keeps the saved one.
        node.on("eth_sendRawTransaction", Err("timeout"));
        let url = node.serve_url().await;
        let plain = ProviderBuilder::new().connect_http(url.clone()).erased();
        let wallet = wallet();
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("claims/one.json");
        let gate = crate::writes::send_gate::SendGate::in_state_dir(dir.path());
        let mut first = signed_by(&wallet).await;
        first.broadcasts = 1;
        persist(&journal, &first).unwrap();
        let transmitter = first.transmitter;

        for (reverts, nonce) in [(1u8, 8u64), (2, 9), (3, 10)] {
            // The saved claim was mined and reverted.
            let before = saved_attempt(&journal).unwrap().unwrap();
            node.on("eth_getTransactionReceipt", Ok(receipt(before.hash, "0x0")));
            for tag in ["latest", "pending"] {
                node.on(
                    &format!("eth_getTransactionCount:{tag}"),
                    Ok(json!(format!("{nonce:#x}"))),
                );
            }
            let attestation = Bytes::from(vec![reverts + 10; 65]);
            let message = message();
            let out = send_or_replace(
                &wallet,
                plain.clone(),
                url.clone(),
                (8453, transmitter),
                (&message, &attestation),
                &journal,
                gate.lock().await.unwrap(),
            )
            .await;
            let after = saved_attempt(&journal).unwrap().unwrap();
            if reverts == MAX_REVERTS {
                assert!(
                    out.unwrap_err()
                        .contains(crate::bridges::claim_pass::NO_MORE_CLAIMS)
                );
                assert_eq!(after.hash, before.hash, "the saved claim stays as it was");
                assert_eq!(node.sent.lock().unwrap().len(), 2, "nothing more is sent");
                continue;
            }
            assert_eq!(out.unwrap().hash, format!("{:?}", after.hash));
            assert_eq!((after.reverts, after.nonce), (reverts, nonce));
            assert_ne!(after.hash, before.hash);
            validate(
                &after,
                8453,
                wallet.default_signer().address(),
                transmitter,
                &message,
            )
            .unwrap();
            let tx = TxEnvelope::decode_2718(&mut after.raw.as_ref()).unwrap();
            let call = cctp::IMessageTransmitterV2::receiveMessageCall::abi_decode(tx.input());
            assert_eq!(call.unwrap().attestation, attestation);
            assert_eq!(
                node.sent.lock().unwrap().last().unwrap(),
                &format!("{}", after.raw)
            );
        }
    }

    /// A journal written before these fields existed, given up on after three tries, reads as one
    /// that may be sent again.
    #[tokio::test]
    async fn a_journal_from_an_earlier_version_is_picked_up_again() {
        let mut old = serde_json::to_value(signed_attempt().await).unwrap();
        assert!(old.get("reverts").is_none() && old.get("refused_unix").is_none());
        old["broadcasts"] = json!(3);
        let read: Attempt = serde_json::from_value(old).unwrap();
        assert!(!refused_recently(&read, chrono::Utc::now().timestamp()));
        let node = Node::default();
        node.nothing_known();
        let provider = node.serve().await;
        assert_eq!(
            reconcile(&provider, &read, &message()).await.unwrap(),
            Next::Resend
        );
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
