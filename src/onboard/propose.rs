//! Push the setup batch to the tx-service for the user to sign in the Safe app.
//! The operator proposes as a delegate and cannot execute. The signature is
//! required: an unsigned proposal is accepted but hidden from the queue.

use alloy::primitives::{Address, B256, Bytes, U256};
use alloy::sol_types::{Eip712Domain, SolStruct};
use serde::{Deserialize, Serialize};

alloy::sol! {
    /// Safe's `SafeTx` EIP-712 struct. Field names and order are part of the
    /// type hash.
    #[allow(missing_docs)]
    struct SafeTx {
        address to;
        uint256 value;
        bytes data;
        uint8 operation;
        uint256 safeTxGas;
        uint256 baseGas;
        uint256 gasPrice;
        address gasToken;
        address refundReceiver;
        uint256 nonce;
    }
}

/// The hash a Safe owner signs, and the one the tx-service recomputes.
///
/// The domain is `{chainId, verifyingContract: safe}` with no `name` and no
/// `version`, unlike the delegate-registration domain in [`crate::onboard::proposer`].
pub fn safe_tx_hash(safe: Address, chain_id: u64, tx: &SafeTx) -> B256 {
    let domain = Eip712Domain::new(
        None, // name: absent for Safe 1.4.1
        None, // version: absent
        Some(U256::from(chain_id)),
        Some(safe),
        None,
    );
    tx.eip712_signing_hash(&domain)
}

/// The batch, as the tx-service wants it.
///
/// Numeric fields are strings on the wire; the API rejects JSON numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    #[serde(serialize_with = "crate::onboard::wire::checksummed")]
    pub to: Address,
    pub value: String,
    pub data: Option<Bytes>,
    pub operation: u8,
    #[serde(rename = "safeTxGas")]
    pub safe_tx_gas: String,
    #[serde(rename = "baseGas")]
    pub base_gas: String,
    #[serde(rename = "gasPrice")]
    pub gas_price: String,
    #[serde(rename = "gasToken")]
    #[serde(serialize_with = "crate::onboard::wire::checksummed_opt")]
    pub gas_token: Option<Address>,
    #[serde(rename = "refundReceiver")]
    #[serde(serialize_with = "crate::onboard::wire::checksummed_opt")]
    pub refund_receiver: Option<Address>,
    pub nonce: String,
    #[serde(rename = "contractTransactionHash")]
    pub contract_transaction_hash: B256,
    /// The proposer — an owner or a registered delegate.
    #[serde(serialize_with = "crate::onboard::wire::checksummed")]
    pub sender: Address,
    /// Deliberately not optional: unsigned proposals are accepted and then
    /// hidden from the user.
    pub signature: String,
}

/// Build the proposal for a `SafeTx`, computing the hash from the transaction.
///
/// The hash is derived, not supplied, so it always describes the transaction in
/// the same struct.
pub fn proposal_for(
    safe: Address,
    chain_id: u64,
    tx: &SafeTx,
    sender: Address,
    signature: String,
) -> Proposal {
    Proposal {
        to: tx.to,
        value: tx.value.to_string(),
        data: if tx.data.is_empty() {
            None
        } else {
            Some(tx.data.clone())
        },
        operation: tx.operation,
        safe_tx_gas: tx.safeTxGas.to_string(),
        base_gas: tx.baseGas.to_string(),
        gas_price: tx.gasPrice.to_string(),
        gas_token: (tx.gasToken != Address::ZERO).then_some(tx.gasToken),
        refund_receiver: (tx.refundReceiver != Address::ZERO).then_some(tx.refundReceiver),
        nonce: tx.nonce.to_string(),
        contract_transaction_hash: safe_tx_hash(safe, chain_id, tx),
        sender,
        signature,
    }
}

/// Whether the tx-service has caught up with a Safe that exists on chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafeIndexing {
    /// The service knows this Safe and will accept proposals for it.
    Indexed,
    /// A wait, not a no: the Safe was mined recently and the indexer has not
    /// reached it. Callers poll; nobody re-deploys.
    NotYet,
    /// Could not ask.
    Unasked(String),
}

/// Classify `GET v1/safes/{address}/`.
///
/// 404 means indexing lag for a Safe that was mined, never evidence the Safe is
/// absent: the chain is the authority.
pub fn classify_safe_lookup(status: u16, body: &str) -> SafeIndexing {
    classify_safe_lookup_with(status, body, None)
}

/// As above, saying whether the request carried a key when the caller knows.
pub fn classify_safe_lookup_with(
    status: u16,
    body: &str,
    authenticated: Option<bool>,
) -> SafeIndexing {
    if super::service_reads::monthly_quota_exceeded(status, body) {
        return SafeIndexing::Unasked(match authenticated {
            Some(auth) => super::service_reads::quota_sentence(auth),
            None => super::service_reads::MONTHLY_QUOTA_REASON.into(),
        });
    }
    match status {
        200..=299 => SafeIndexing::Indexed,
        404 => SafeIndexing::NotYet,
        429 => SafeIndexing::Unasked(super::service_reads::RATE_LIMIT_REASON.into()),
        _ => SafeIndexing::Unasked(format!(
            "{}{status} when asked about this Safe: {body}",
            super::service_reads::SERVICE_ERROR_PREFIX
        )),
    }
}

/// What happened to a proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalOutcome {
    /// Queued, and visible to the owners.
    Proposed,
    /// The service has not indexed the Safe yet — retry, do not re-deploy.
    ///
    /// Defensive: the current service checks owners on chain and does not answer
    /// "not indexed" for an existing Safe, and Orbit proposes only after
    /// [`safe_is_indexed`] answered 200. Kept so a service that does answer this
    /// way reads as a wait, never as a refusal.
    NotIndexedYet(String),
    /// A real no: bad hash, sender not an owner or delegate, bad signature.
    Refused(String),
    /// Could not be reached, or answered something unrecognised.
    Unreachable(String),
}

/// Classify a response from `POST v1/safes/{address}/multisig-transactions/`.
///
/// Matches service error fragments such as "still not indexed", "does not match
/// provided contract-tx-hash" and "is not an owner or delegate".
pub fn classify_proposal(status: u16, body: &str) -> ProposalOutcome {
    classify_proposal_with(status, body, None)
}

/// As above, saying whether the request carried a key when the caller knows.
pub fn classify_proposal_with(
    status: u16,
    body: &str,
    authenticated: Option<bool>,
) -> ProposalOutcome {
    if super::service_reads::monthly_quota_exceeded(status, body) {
        return ProposalOutcome::Unreachable(match authenticated {
            Some(auth) => super::service_reads::quota_sentence(auth),
            None => super::service_reads::MONTHLY_QUOTA_REASON.into(),
        });
    }
    if status == 429 {
        return ProposalOutcome::Unreachable(super::service_reads::RATE_LIMIT_REASON.into());
    }
    if (200..300).contains(&status) {
        return ProposalOutcome::Proposed;
    }
    // Not expected from the current service (see `NotIndexedYet`); never a refusal.
    if body.contains("still not indexed") || body.contains("does not exist") {
        return ProposalOutcome::NotIndexedYet(format!(
            "{}this Safe yet — a wait, not a refusal: {body}",
            super::service_reads::NOT_INDEXED_PREFIX
        ));
    }
    match status {
        400..=499 => ProposalOutcome::Refused(body.to_string()),
        _ => ProposalOutcome::Unreachable(format!(
            "{}{status}: {body}",
            super::service_reads::SERVICE_ERROR_PREFIX
        )),
    }
}

/// A refusal's typed code: `not_proposer` (sender is not an owner or delegate),
/// `hash_mismatch`, or `refused` for any other no.
pub fn refusal_code(body: &str) -> &'static str {
    if body.contains("is not an owner or delegate") {
        "not_proposer"
    } else if body.contains("does not match provided contract-tx-hash") {
        "hash_mismatch"
    } else {
        "refused"
    }
}

/// `GET v1/safes/{address}/` — has the service caught up?
pub async fn safe_is_indexed(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
) -> SafeIndexing {
    let Some(slug) = crate::onboard::proposer::tx_service_slug(chain_id) else {
        return SafeIndexing::Unasked(format!(
            "no tx-service slug has been measured for chain {chain_id}"
        ));
    };
    let url = format!(
        "{}/tx-service/{slug}/api/v1/safes/{safe}/",
        crate::onboard::proposer::tx_service_host()
    );
    let authenticated = Some(super::service_reads::credential_attached(http, &url));
    match super::service_reads::get(http, &url).await {
        Ok(resp) => classify_safe_lookup_with(resp.status, &resp.body, authenticated),
        Err(e) => SafeIndexing::Unasked(format!("{}{e}", super::service_reads::UNREACHABLE_PREFIX)),
    }
}

/// Push the batch to the tx-service.
///
/// Built against `api.safe.global` directly, so the per-chain host's 308 is
/// never involved — see [`crate::onboard::proposer::delegates_url`].
pub async fn propose_batch(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
    proposal: &Proposal,
) -> ProposalOutcome {
    let Some(slug) = crate::onboard::proposer::tx_service_slug(chain_id) else {
        return ProposalOutcome::Unreachable(format!(
            "no tx-service slug has been measured for chain {chain_id}"
        ));
    };
    let url = format!(
        "{}/tx-service/{slug}/api/v1/safes/{safe}/multisig-transactions/",
        crate::onboard::proposer::tx_service_host()
    );
    let authenticated = Some(super::service_reads::credential_attached(http, &url));
    match super::service_reads::post(http, &url, proposal).await {
        Ok(resp) => classify_proposal_with(resp.status, &resp.body, authenticated),
        Err(e) => {
            ProposalOutcome::Unreachable(format!("{}{e}", super::service_reads::UNREACHABLE_PREFIX))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    /// Both vectors come from the live service's own hash computation, with the
    /// Safe replaced by a placeholder and the values re-derived independently.
    /// The second vector has every field distinct and non-zero, so a swapped pair
    /// or wrong field order shows up.
    #[test]
    fn the_safe_tx_hash_matches_the_services_own_computation() {
        let safe = address!("9000000000000000000000000000000000000012");

        let empty = SafeTx {
            to: address!("0000000000000000000000000000000000000001"),
            value: U256::ZERO,
            data: Bytes::new(),
            operation: 0,
            safeTxGas: U256::ZERO,
            baseGas: U256::ZERO,
            gasPrice: U256::ZERO,
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            nonce: U256::ZERO,
        };
        assert_eq!(
            safe_tx_hash(safe, 8453, &empty),
            "0x5cffabfca5b3040c776a30c0d9505963795f17885a2df709a6a4679f11009cb5"
                .parse::<B256>()
                .unwrap()
        );

        let distinct = SafeTx {
            to: address!("1111111111111111111111111111111111111111"),
            value: U256::from(12345),
            data: Bytes::from(alloy::hex!("deadbeef").to_vec()),
            operation: 1,
            safeTxGas: U256::from(111),
            baseGas: U256::from(222),
            gasPrice: U256::from(333),
            gasToken: address!("2222222222222222222222222222222222222222"),
            refundReceiver: address!("3333333333333333333333333333333333333333"),
            nonce: U256::from(7),
        };
        assert_eq!(
            safe_tx_hash(safe, 8453, &distinct),
            "0xc272fe905b83a4e953e3064a59a39d7bf2cc272b8da94df353d0dbe4fb5e154f"
                .parse::<B256>()
                .unwrap(),
            "the service computed a different hash for this batch, so it would refuse it"
        );
    }

    /// The delegate domain has name+version and no verifyingContract; this one
    /// has verifyingContract and neither name nor version. Same flow, opposite
    /// shapes.
    #[test]
    fn the_safe_tx_domain_is_bound_to_the_safe_and_the_chain() {
        let tx = SafeTx {
            to: Address::ZERO,
            value: U256::ZERO,
            data: Bytes::new(),
            operation: 0,
            safeTxGas: U256::ZERO,
            baseGas: U256::ZERO,
            gasPrice: U256::ZERO,
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            nonce: U256::ZERO,
        };
        let a = address!("9000000000000000000000000000000000000012");
        let b = address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
        assert_ne!(safe_tx_hash(a, 8453, &tx), safe_tx_hash(b, 8453, &tx));
        assert_ne!(safe_tx_hash(a, 8453, &tx), safe_tx_hash(a, 1, &tx));
    }

    #[test]
    fn the_proposal_carries_the_hash_of_the_transaction_it_describes() {
        let safe = address!("9000000000000000000000000000000000000012");
        let tx = SafeTx {
            to: address!("1111111111111111111111111111111111111111"),
            value: U256::from(12345),
            data: Bytes::from(alloy::hex!("deadbeef").to_vec()),
            operation: 1,
            safeTxGas: U256::from(111),
            baseGas: U256::from(222),
            gasPrice: U256::from(333),
            gasToken: address!("2222222222222222222222222222222222222222"),
            refundReceiver: address!("3333333333333333333333333333333333333333"),
            nonce: U256::from(7),
        };
        let p = proposal_for(safe, 8453, &tx, Address::ZERO, "0xsig".into());
        assert_eq!(p.contract_transaction_hash, safe_tx_hash(safe, 8453, &tx));

        // Numeric fields must be strings on the wire.
        let json = serde_json::to_value(&p).unwrap();
        for field in ["value", "safeTxGas", "baseGas", "gasPrice", "nonce"] {
            assert!(
                json.get(field).unwrap().is_string(),
                "{field} was serialized as a number, which the tx-service rejects"
            );
        }
    }

    /// A 404 from the tx-service is an indexing lag, not "no such Safe".
    #[test]
    fn an_unknown_safe_is_a_wait_and_never_a_denial() {
        assert_eq!(classify_safe_lookup(404, ""), SafeIndexing::NotYet);
        assert_eq!(classify_safe_lookup(200, "{}"), SafeIndexing::Indexed);
        for status in [429, 500, 503] {
            assert!(
                matches!(classify_safe_lookup(status, ""), SafeIndexing::Unasked(_)),
                "HTTP {status} was not treated as 'could not ask'"
            );
        }
    }

    #[test]
    fn a_proposal_for_an_unindexed_safe_is_a_wait() {
        let body =
            "{\"nonFieldErrors\":[\"Safe=0xAC56 does not exist or it's still not indexed\"]}";
        assert!(matches!(
            classify_proposal(422, body),
            ProposalOutcome::NotIndexedYet(_)
        ));
    }

    /// A refusal carries a typed code, so the owner page words it without the service's text.
    #[test]
    fn a_refusal_is_typed_for_the_owner_page() {
        assert_eq!(
            refusal_code("Sender=0x7099 is not an owner or delegate."),
            "not_proposer"
        );
        assert_eq!(
            refusal_code(
                "Contract-transaction-hash=0xabc does not match provided contract-tx-hash=0xdef"
            ),
            "hash_mismatch"
        );
        assert_eq!(refusal_code("{\"nonce\":[\"too low\"]}"), "refused");
    }

    #[test]
    fn a_wrong_hash_or_an_unauthorised_sender_is_a_refusal() {
        assert!(matches!(
            classify_proposal(
                422,
                "Contract-transaction-hash=0xabc does not match provided contract-tx-hash=0xdef"
            ),
            ProposalOutcome::Refused(_)
        ));
        assert!(matches!(
            classify_proposal(422, "Sender=0x7099 is not an owner or delegate."),
            ProposalOutcome::Refused(_)
        ));
        assert!(matches!(
            classify_proposal(503, "bad gateway"),
            ProposalOutcome::Unreachable(_)
        ));
    }

    /// The type cannot express an unsigned proposal.
    #[test]
    fn the_signature_field_is_not_optional() {
        let json = serde_json::to_string(&Proposal {
            to: Address::ZERO,
            value: "0".into(),
            data: None,
            operation: 0,
            safe_tx_gas: "0".into(),
            base_gas: "0".into(),
            gas_price: "0".into(),
            gas_token: None,
            refund_receiver: None,
            nonce: "0".into(),
            contract_transaction_hash: B256::ZERO,
            sender: Address::ZERO,
            signature: "0xabc".into(),
        })
        .unwrap();
        assert!(json.contains("\"signature\""));
        // Compile-time: `signature: String` has no None to pass.
    }

    /// Every `Address` field in the POST body goes out EIP-55 checksummed.
    ///
    /// The fixtures contain letters in both cases: all-numeric addresses have identical
    /// checksummed and lowercase forms and would not discriminate.
    #[test]
    fn every_address_in_a_proposal_goes_out_eip55_checksummed() {
        let safe = address!("9000000000000000000000000000000000000012");
        let tx = SafeTx {
            to: address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658"),
            value: U256::from(1),
            data: Bytes::new(),
            operation: 0,
            safeTxGas: U256::ZERO,
            baseGas: U256::ZERO,
            gasPrice: U256::ZERO,
            gasToken: address!("dAC17F958D2ee523a2206206994597C13D831ec7"),
            refundReceiver: address!("A0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"),
            nonce: U256::ZERO,
        };
        let sender = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
        let p = proposal_for(safe, 8453, &tx, sender, "0xsig".into());
        let json = serde_json::to_value(&p).unwrap();

        for (field, addr) in [
            ("to", tx.to),
            ("gasToken", tx.gasToken),
            ("refundReceiver", tx.refundReceiver),
            ("sender", sender),
        ] {
            let sent = json[field]
                .as_str()
                .unwrap_or_else(|| panic!("`{field}` must be a string on the wire"));
            assert_eq!(
                sent,
                addr.to_checksum(None),
                "`{field}` must go out EIP-55 checksummed — the tx-service rejects \
                 anything else with \"Address … is not checksumed\""
            );
            // Discriminating half: lowercase would differ from the checksummed form.
            assert_ne!(sent, sent.to_lowercase(), "`{field}` went out lowercase");
        }

        // The fixtures must contain letters, or the `assert_ne!` above is vacuous.
        for (name, addr) in [
            ("to", tx.to),
            ("gasToken", tx.gasToken),
            ("refundReceiver", tx.refundReceiver),
            ("sender", sender),
        ] {
            assert_ne!(
                addr.to_checksum(None),
                addr.to_checksum(None).to_lowercase(),
                "the `{name}` fixture has no letters, so it cannot distinguish \
                 checksummed from lowercase — pick another"
            );
        }

        // Absent Option fields serialize as null, not the zero address: `proposal_for`
        // maps `Address::ZERO` to `None`.
        let none_tx = SafeTx {
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            ..tx.clone()
        };
        let jnone =
            serde_json::to_value(proposal_for(safe, 8453, &none_tx, sender, "0xsig".into()))
                .unwrap();
        assert!(
            jnone["gasToken"].is_null() && jnone["refundReceiver"].is_null(),
            "absent gasToken/refundReceiver must stay null, not become an address: {jnone}"
        );
    }
}
