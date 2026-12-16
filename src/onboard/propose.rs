//! Push a reviewed batch to Safe's Queue Service for the owners to sign in the
//! Safe app. Orbit proposes as a delegate and cannot execute. The signature is
//! required: the Queue Service refuses an unsigned proposal.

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

/// The hash a Safe owner signs, and the one Safe's service computes itself.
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

/// The batch, as the Queue Service's `POST /api/v1/multisig-transactions`
/// wants it: the Safe and the network in the body, one proposer signature.
///
/// The service computes the Safe transaction hash itself and takes none from
/// the client; Orbit keeps its own (`safe_tx_hash`, never sent) to compare
/// with the service's answer. Amounts and gas stay decimal strings (above
/// 2^53 a JSON number loses digits).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    #[serde(rename = "chainId")]
    pub chain_id: u64,
    #[serde(serialize_with = "crate::onboard::wire::checksummed")]
    pub safe: Address,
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
    /// Exactly one: the proposer's 65-byte signature over the Safe transaction
    /// hash. Not optional: the service refuses an unsigned proposal.
    pub signatures: Vec<String>,
    /// Orbit's own hash of this transaction. Never sent.
    #[serde(skip)]
    pub safe_tx_hash: B256,
}

/// Build the proposal for a `SafeTx`, computing the hash from the transaction.
///
/// The hash is derived, not supplied, so it always describes the transaction in
/// the same struct.
pub fn proposal_for(safe: Address, chain_id: u64, tx: &SafeTx, signature: String) -> Proposal {
    Proposal {
        chain_id,
        safe,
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
        signatures: vec![signature],
        safe_tx_hash: safe_tx_hash(safe, chain_id, tx),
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
    /// The service does not know the Safe on this network yet — retry, do not
    /// re-deploy.
    NotIndexedYet(String),
    /// A real no: bad signature, proposer not an owner or delegate, a hash
    /// that is not Orbit's, a malformed request.
    Refused(String),
    /// Could not be reached, or answered something unrecognised.
    Unreachable(String),
}

/// The marker on a 201 whose `safeTxHash` is not the hash Orbit signed.
pub const HASH_MISMATCH: &str =
    "Safe's service stored a different transaction hash than the one Orbit signed";

/// Classify a response from the Queue Service's `POST multisig-transactions`.
///
/// On status, plus the `detail` shape, never on prose except one phrase:
/// 2xx proposed; 409 the same transaction is already there (proposed: the
/// caller reads it back by hash); 422 "does not exist on the selected chain"
/// waits; any other 422 (a signature or authorization refusal, a used nonce, a
/// malformed body) and every other 4xx is refused; 5xx (503: Safe or chain
/// information unavailable) is unreachable.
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
    if (200..300).contains(&status) || status == 409 {
        return ProposalOutcome::Proposed;
    }
    if (400..500).contains(&status) && crate::onboard::proposer::not_on_chain_yet(body) {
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

/// The service's own hash on an accepted proposal must be Orbit's. A 2xx body
/// naming another `safeTxHash` is a hard stop, never "proposed". A body that
/// names none is left to the caller's read-back by hash.
pub fn check_created(outcome: ProposalOutcome, body: &str, ours: B256) -> ProposalOutcome {
    if outcome != ProposalOutcome::Proposed {
        return outcome;
    }
    let theirs = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("safeTxHash")
                .and_then(|h| h.as_str().map(str::to_owned))
        });
    match theirs {
        Some(h) if h.parse::<B256>().ok() != Some(ours) => {
            ProposalOutcome::Refused(format!("{HASH_MISMATCH}: {h}"))
        }
        _ => outcome,
    }
}

/// A refusal's typed code: `bad_request` (Orbit sent a malformed request),
/// `hash_mismatch` (the service stored another hash), `signature_refused` (the
/// signature or the proposer's right to propose was refused; check the
/// proposal key approval), or `refused` for any other no.
pub fn refusal_code(body: &str) -> &'static str {
    if body.starts_with(HASH_MISMATCH) {
        return "hash_mismatch";
    }
    if crate::onboard::proposer::malformed_request(422, body) {
        return "bad_request";
    }
    let lower = body.to_ascii_lowercase();
    if ["signature", "delegate", "owner", "proposer", "signer"]
        .iter()
        .any(|w| lower.contains(w))
    {
        "signature_refused"
    } else {
        "refused"
    }
}

/// `GET v1/safes/{address}/` on the Transaction Service, which stays there —
/// has the service caught up?
pub async fn safe_is_indexed(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
) -> SafeIndexing {
    let Some(url) = crate::onboard::proposer::safe_details_url_on(
        &crate::onboard::proposer::tx_service_host(),
        chain_id,
        safe,
    ) else {
        return SafeIndexing::Unasked(format!(
            "no tx-service slug has been measured for chain {chain_id}"
        ));
    };
    let authenticated = Some(super::service_reads::credential_attached(http, &url));
    match super::service_reads::get_safe_details(http, &url).await {
        Ok(resp) => classify_safe_lookup_with(resp.status, &resp.body, authenticated),
        Err(e) => SafeIndexing::Unasked(format!("{}{e}", super::service_reads::UNREACHABLE_PREFIX)),
    }
}

/// Push the batch to the Queue Service. A 201 that names a hash is checked
/// against Orbit's own; a 409 (already there) is for the caller to read back
/// by hash before it says "proposed".
pub async fn propose_batch(
    http: &impl super::service_reads::CredentialSource,
    proposal: &Proposal,
) -> ProposalOutcome {
    let Some(base) = crate::onboard::proposer::queue_base(proposal.chain_id) else {
        return ProposalOutcome::Unreachable(format!(
            "no Safe service has been verified for chain {}",
            proposal.chain_id
        ));
    };
    let url = format!("{base}/multisig-transactions");
    let authenticated = Some(super::service_reads::credential_attached(http, &url));
    // Whatever the answer, this transaction may change the Safe's owners or threshold.
    super::service_reads::forget_safe_details(proposal.safe);
    match super::service_reads::post(http, &url, proposal).await {
        Ok(resp) => check_created(
            classify_proposal_with(resp.status, &resp.body, authenticated),
            &resp.body,
            proposal.safe_tx_hash,
        ),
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

    fn distinct_tx() -> SafeTx {
        SafeTx {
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
        }
    }

    /// The Queue Service body: the Safe and the network in the body, exactly one
    /// signature, no client hash, no sender, no single `signature`, decimal
    /// strings for amounts and gas.
    #[test]
    fn the_proposal_body_is_the_queue_services_shape() {
        let safe = address!("9000000000000000000000000000000000000012");
        let tx = distinct_tx();
        let sig = format!("0x{}", "ab".repeat(65));
        let p = proposal_for(safe, 8453, &tx, sig.clone());
        assert_eq!(p.safe_tx_hash, safe_tx_hash(safe, 8453, &tx));
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["chainId"], serde_json::json!(8453), "a JSON integer");
        assert_eq!(json["safe"], serde_json::json!(safe.to_checksum(None)));
        assert_eq!(json["signatures"], serde_json::json!([sig]));
        for gone in [
            "contractTransactionHash",
            "sender",
            "signature",
            "safeTxHash",
            "safe_tx_hash",
            "origin",
        ] {
            assert!(json.get(gone).is_none(), "{gone} is sent: {json}");
        }
        for field in ["value", "safeTxGas", "baseGas", "gasPrice", "nonce"] {
            let v = json.get(field).unwrap().as_str().unwrap_or_else(|| {
                panic!("{field} must be a decimal string, never a number or hex")
            });
            assert!(v.chars().all(|c| c.is_ascii_digit()), "{field}={v}");
        }
        for required in [
            "chainId",
            "safe",
            "to",
            "value",
            "data",
            "operation",
            "safeTxGas",
            "baseGas",
            "gasPrice",
            "gasToken",
            "refundReceiver",
            "nonce",
            "signatures",
        ] {
            assert!(json.get(required).is_some(), "{required} missing: {json}");
        }
    }

    /// A 404 from the Safe-details read is an indexing lag, not "no such Safe".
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
    fn a_proposal_for_a_safe_the_service_does_not_know_yet_is_a_wait() {
        let body = r#"{"detail":"Safe 0xAC56 does not exist on the selected chain"}"#;
        assert!(matches!(
            classify_proposal(422, body),
            ProposalOutcome::NotIndexedYet(_)
        ));
    }

    /// A refusal carries a typed code, so the owner page words it without the
    /// service's text. The Queue Service cannot tell "not a proposer" from "bad
    /// signature", so both are one code.
    #[test]
    fn a_refusal_is_typed_for_the_owner_page() {
        assert_eq!(
            refusal_code(r#"{"detail":"Signer 0x7099 is not an owner or delegate"}"#),
            "signature_refused"
        );
        assert_eq!(
            refusal_code(r#"{"detail":"Signature is not valid"}"#),
            "signature_refused"
        );
        assert_eq!(
            refusal_code(
                r#"{"detail":[{"loc":["body","chainId"],"msg":"field required","type":"missing"}]}"#
            ),
            "bad_request"
        );
        assert_eq!(
            refusal_code(&format!("{HASH_MISMATCH}: 0xabc")),
            "hash_mismatch"
        );
        assert_eq!(
            refusal_code(r#"{"detail":"Nonce 3 is below the current nonce"}"#),
            "refused"
        );
    }

    #[test]
    fn status_decides_and_never_the_old_service_wording() {
        for status in [422, 400, 403] {
            assert!(matches!(
                classify_proposal(status, r#"{"detail":"Signature is not valid"}"#),
                ProposalOutcome::Refused(_)
            ));
        }
        for status in [500, 502, 503] {
            assert!(matches!(
                classify_proposal(status, r#"{"detail":"Chain 8453 not found"}"#),
                ProposalOutcome::Unreachable(_)
            ));
        }
        assert_eq!(classify_proposal(201, "{}"), ProposalOutcome::Proposed);
        // A duplicate is the same transaction already there.
        assert_eq!(
            classify_proposal(409, r#"{"detail":"already exists"}"#),
            ProposalOutcome::Proposed
        );
    }

    /// A 201 naming another hash is a hard stop; Orbit's own hash or none
    /// stays "proposed" (the caller reads it back).
    #[test]
    fn an_accepted_proposal_under_another_hash_is_refused() {
        let ours = B256::repeat_byte(1);
        let theirs = format!("{:#x}", B256::repeat_byte(2));
        let body = serde_json::json!({ "safeTxHash": theirs }).to_string();
        match check_created(ProposalOutcome::Proposed, &body, ours) {
            ProposalOutcome::Refused(why) => assert_eq!(refusal_code(&why), "hash_mismatch"),
            other => panic!("{other:?}"),
        }
        let body = serde_json::json!({ "safeTxHash": format!("{ours:#x}") }).to_string();
        assert_eq!(
            check_created(ProposalOutcome::Proposed, &body, ours),
            ProposalOutcome::Proposed
        );
        assert_eq!(
            check_created(ProposalOutcome::Proposed, "{}", ours),
            ProposalOutcome::Proposed
        );
        assert!(matches!(
            check_created(ProposalOutcome::Unreachable("x".into()), &body, ours),
            ProposalOutcome::Unreachable(_)
        ));
    }

    /// Every `Address` field in the POST body goes out EIP-55 checksummed.
    ///
    /// The fixtures contain letters in both cases: all-numeric addresses have identical
    /// checksummed and lowercase forms and would not discriminate.
    #[test]
    fn every_address_in_a_proposal_goes_out_eip55_checksummed() {
        let safe = address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
        let tx = SafeTx {
            to: address!("70997970C51812dc3A010C7d01b50e0d17dc79C8"),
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
        let p = proposal_for(safe, 8453, &tx, "0xsig".into());
        let json = serde_json::to_value(&p).unwrap();

        for (field, addr) in [
            ("safe", safe),
            ("to", tx.to),
            ("gasToken", tx.gasToken),
            ("refundReceiver", tx.refundReceiver),
        ] {
            let sent = json[field]
                .as_str()
                .unwrap_or_else(|| panic!("`{field}` must be a string on the wire"));
            assert_eq!(
                sent,
                addr.to_checksum(None),
                "`{field}` must go out EIP-55 checksummed"
            );
            assert_ne!(sent, sent.to_lowercase(), "`{field}` went out lowercase");
            assert_ne!(
                addr.to_checksum(None),
                addr.to_checksum(None).to_lowercase(),
                "the `{field}` fixture has no letters, so it cannot distinguish \
                 checksummed from lowercase — pick another"
            );
        }

        // Absent Option fields serialize as null, not the zero address.
        let none_tx = SafeTx {
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            ..tx.clone()
        };
        let jnone =
            serde_json::to_value(proposal_for(safe, 8453, &none_tx, "0xsig".into())).unwrap();
        assert!(
            jnone["gasToken"].is_null() && jnone["refundReceiver"].is_null(),
            "absent gasToken/refundReceiver must stay null, not become an address: {jnone}"
        );
        assert!(jnone["data"].is_null(), "empty data is null");
    }
}
