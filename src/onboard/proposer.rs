//! `PROPOSER_SET` and the owner's approval of Orbit's propose-only key, on Safe's
//! Queue Service (`{host}/queue/api/v1/delegates`). The EIP-712 domain carries
//! `name`, `version`, `chainId` and the Safe (`safe`), never `verifyingContract`.
//! Indexing is checked first; an unindexed Safe is not signed against.
//!
//! One host (`ORBIT_TX_SERVICE_URL`) serves both of Safe's services: the Queue
//! Service for delegates and proposals, the Transaction Service only for the
//! Safe-details read. The URL and the typed data live in this one module, so
//! they cannot drift apart.

use alloy::primitives::{Address, B256, U256, keccak256};
use alloy::sol_types::{SolStruct, SolValue};
use serde::{Deserialize, Serialize};

/// EIP-712 domain `name` of Safe's Queue Service.
pub const DELEGATE_DOMAIN_NAME: &str = "Safe Queue Service";
/// EIP-712 domain `version`.
pub const DELEGATE_DOMAIN_VERSION: &str = "1.0";
/// The domain type. `safe` is not a standard EIP-712 domain field, so the
/// separator is built here by hand rather than with alloy's `Eip712Domain`.
pub const DELEGATE_DOMAIN_TYPE: &str =
    "EIP712Domain(string name,string version,uint256 chainId,address safe)";
/// The message's `action` for a new delegate (`POST`). `edit` and `delete` are
/// never signed by Orbit.
pub const DELEGATE_ACTION_ADD: &str = "add";

/// The TOTP step, in seconds: the service's hour counter (`time // 3600`).
pub const TOTP_INTERVAL_SECS: u64 = 3600;

alloy::sol! {
    /// The signed struct. Field names and order are part of the type hash and
    /// must match the service's payload (`delegateAddress`, not `delegate`).
    #[allow(missing_docs)]
    struct Delegate {
        address delegateAddress;
        uint256 totp;
        string action;
    }
}

/// `int(time // 3600)`: the service's TOTP counter (`totp_t0 = 0`).
///
/// Takes a timestamp rather than reading the clock.
pub fn delegate_totp(unix_seconds: u64) -> u64 {
    unix_seconds / TOTP_INTERVAL_SECS
}

/// The domain separator of `{name, version, chainId, safe}`.
pub fn delegate_domain_separator(chain_id: u64, safe: Address) -> B256 {
    keccak256(
        (
            keccak256(DELEGATE_DOMAIN_TYPE.as_bytes()),
            keccak256(DELEGATE_DOMAIN_NAME.as_bytes()),
            keccak256(DELEGATE_DOMAIN_VERSION.as_bytes()),
            U256::from(chain_id),
            safe,
        )
            .abi_encode(),
    )
}

/// The hash the delegator signs: `Delegate{delegateAddress, totp, action: "add"}`
/// under the Queue Service domain for this one Safe on this one chain.
pub fn delegate_signing_hash(delegate: Address, chain_id: u64, safe: Address, totp: u64) -> B256 {
    let message = Delegate {
        delegateAddress: delegate,
        totp: U256::from(totp),
        action: DELEGATE_ACTION_ADD.to_string(),
    };
    let mut buf = Vec::with_capacity(66);
    buf.extend_from_slice(&[0x19, 0x01]);
    buf.extend_from_slice(delegate_domain_separator(chain_id, safe).as_slice());
    buf.extend_from_slice(message.eip712_hash_struct().as_slice());
    keccak256(buf)
}

/// The Safe-service chain slugs (`eth`, `base`); `mainnet` and `ethereum` do not exist.
/// A slug also means "Safe's services are verified on this network"; the Queue
/// Service itself takes only the chain id.
pub fn tx_service_slug(chain_id: u64) -> Option<&'static str> {
    makinax::ext::chains::tx_service_slug(chain_id)
}

/// The Queue Service base, `{host}/queue/api/v1`, on a network whose Safe
/// services are verified. Every proposal, pending read and delegate call goes
/// here.
pub fn queue_base(chain_id: u64) -> Option<String> {
    queue_base_on(&tx_service_host(), chain_id)
}

/// [`queue_base`] against a named host, so the override is testable without
/// mutating process-global env.
pub fn queue_base_on(host: &str, chain_id: u64) -> Option<String> {
    tx_service_slug(chain_id).map(|_| format!("{host}/queue/api/v1"))
}

/// The Transaction Service's Safe-details read, the one call that stays there:
/// `{host}/tx-service/{slug}/api/v1/safes/{safe}/` (indexing and the threshold).
pub fn safe_details_url_on(host: &str, chain_id: u64, safe: Address) -> Option<String> {
    tx_service_slug(chain_id).map(|slug| format!("{host}/tx-service/{slug}/api/v1/safes/{safe}/"))
}

/// The delegate endpoint on the Queue Service.
pub fn delegates_url(chain_id: u64) -> Option<String> {
    delegates_url_on(&tx_service_host(), chain_id)
}

fn delegates_url_on(host: &str, chain_id: u64) -> Option<String> {
    queue_base_on(host, chain_id).map(|base| format!("{base}/delegates"))
}

/// The Safe API host: `https://api.safe.global` unless `ORBIT_TX_SERVICE_URL`
/// overrides it. Both services hang off it, so one override moves both.
///
/// An env override rather than a config field, so a stale config line cannot
/// redirect real proposals. Read per call; trailing slashes are trimmed.
pub fn tx_service_host() -> String {
    host_from(std::env::var("ORBIT_TX_SERVICE_URL").ok())
}

/// A test build's (acceptance-fixtures) Safe service without a loopback value: a closed port on
/// this computer, so a lane that forgot `ORBIT_TX_SERVICE_URL` fails here, loudly, instead of
/// reading the real service's answer for a fork Safe.
pub const FIXTURES_NO_TX_SERVICE: &str = "http://127.0.0.1:9";

/// Absent or blank means the default; a set value is trimmed of trailing slashes. In a test build
/// (acceptance-fixtures) only a loopback value is followed, and the default is a closed local port
/// ([`FIXTURES_NO_TX_SERVICE`]), never the real service.
fn host_from(var: Option<String>) -> String {
    match var {
        Some(v)
            if !v.trim().is_empty()
                && (!cfg!(feature = "acceptance-fixtures") || is_loopback(v.trim())) =>
        {
            v.trim().trim_end_matches('/').to_string()
        }
        _ if cfg!(feature = "acceptance-fixtures") => FIXTURES_NO_TX_SERVICE.to_string(),
        _ => "https://api.safe.global".to_string(),
    }
}

/// Whether `url`'s host is this computer (`localhost` or a loopback IP). Kept here, not imported,
/// so this setup code depends only on makinax (tests/import_boundary.rs).
fn is_loopback(url: &str) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|u| {
        u.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
    })
}

/// The same wait as [`owner_redelegate_instruction`], worded for the owner page.
pub const OWNER_ADDS_PROPOSER_ON: &str = "You approve Orbit's proposal key once in your wallet, from the setup page or the link your agent gives you. It can only put changes in your Safe app queue; it can never sign, approve or execute them. This page checks until Safe confirms it; nothing is sent until then.";

pub fn owner_redelegate_instruction() -> &'static str {
    "the operator is no longer a Safe owner, so the tx-service dropped its \
     proposer registration. An owner approves it again once in their wallet: \
     call present_proposer_registration and paste its signing_link in chat, complete \
     including everything after the # (or they use the owner page), then submit_proposer_signature with what \
     they paste back. Then propose_reviewed_batch. No Safe Sign message."
}

/// Wallet-shaped EIP-712 typed data for the delegate registration, for signing
/// off-device. The domain type list is explicit: a wallet library that infers
/// it drops the non-standard `safe` field and signs another message.
pub fn delegate_typed_data(
    delegate: Address,
    chain_id: u64,
    safe: Address,
    totp: u64,
) -> serde_json::Value {
    serde_json::json!({
        "types": {
            "EIP712Domain": [
                {"name": "name", "type": "string"},
                {"name": "version", "type": "string"},
                {"name": "chainId", "type": "uint256"},
                {"name": "safe", "type": "address"}
            ],
            "Delegate": [
                {"name": "delegateAddress", "type": "address"},
                {"name": "totp", "type": "uint256"},
                {"name": "action", "type": "string"}
            ]
        },
        "primaryType": "Delegate",
        "domain": {
            "name": DELEGATE_DOMAIN_NAME,
            "version": DELEGATE_DOMAIN_VERSION,
            "chainId": chain_id,
            "safe": safe.to_checksum(None),
        },
        "message": {
            "delegateAddress": delegate.to_checksum(None),
            "totp": totp.to_string(),
            "action": DELEGATE_ACTION_ADD,
        }
    })
}

/// Recover the delegator from a 65-byte EIP-712 signature over
/// [`delegate_signing_hash`]. `v` must be 27/28 (not eth_sign 31/32).
pub fn recover_delegator(
    delegate: Address,
    chain_id: u64,
    safe: Address,
    totp: u64,
    signature_hex: &str,
) -> Result<Address, String> {
    let raw = alloy::hex::decode(signature_hex.trim().trim_start_matches("0x"))
        .map_err(|e| format!("signature is not hex: {e}"))?;
    if raw.len() != 65 {
        return Err(format!("signature must be 65 bytes, got {}", raw.len()));
    }
    if raw[64] != 27 && raw[64] != 28 {
        return Err(format!(
            "signature v is {} — the Safe service wants EIP-712 v=27/28, not eth_sign 31/32",
            raw[64]
        ));
    }
    let parsed = alloy::primitives::Signature::try_from(raw.as_slice())
        .map_err(|e| format!("signature could not be parsed: {e}"))?;
    let hash = delegate_signing_hash(delegate, chain_id, safe, totp);
    parsed
        .recover_address_from_prehash(&hash)
        .map_err(|e| format!("signature does not recover over the delegate hash: {e}"))
}

/// The service accepts a delegate signature for the current or the previous
/// hour, so recover against both; the caller keeps the one that is a current owner.
pub fn delegate_candidates(
    delegate: Address,
    chain_id: u64,
    safe: Address,
    now_unix: u64,
    signature_hex: &str,
) -> Result<Vec<(u64, Address)>, String> {
    let now = delegate_totp(now_unix);
    let mut out = Vec::with_capacity(2);
    for totp in [now, now.saturating_sub(1)] {
        out.push((
            totp,
            recover_delegator(delegate, chain_id, safe, totp, signature_hex)?,
        ));
    }
    Ok(out)
}

/// The POST body for the Queue Service's `delegates`.
///
/// `safe` and `chainId` are always sent: without `safe` the delegate applies to
/// every Safe the delegator owns, and without `chainId` to every chain. Both
/// must equal the signed domain's. Addresses are serialized EIP-55 via
/// `onboard::wire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegateRegistration {
    #[serde(rename = "chainId")]
    pub chain_id: u64,
    #[serde(serialize_with = "crate::onboard::wire::checksummed")]
    pub safe: Address,
    #[serde(serialize_with = "crate::onboard::wire::checksummed")]
    pub delegate: Address,
    #[serde(serialize_with = "crate::onboard::wire::checksummed")]
    pub delegator: Address,
    /// Hex, `0x`-prefixed, 65 bytes.
    pub signature: String,
    pub label: String,
}

/// What the service said, classified, separate from the HTTP call so it is testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposerRegistration {
    /// The service accepted it, or already held it (409, read back).
    Registered,
    /// The Safe exists on chain but the service has not indexed it yet.
    ///
    /// A wait, not a failure: the caller maps this to `StepVerdict::Unknown` and polls.
    NotIndexedYet(String),
    /// A real no: the signature did not verify, or the delegator is not an
    /// owner. Retrying unchanged will not help.
    Refused(String),
    /// The service could not be reached or answered something unrecognised.
    Unreachable(String),
}

/// The Queue Service's "this Safe is not known on this chain" (a 422 with a
/// string `detail`): a wait, like the Transaction Service's indexing lag.
pub(crate) fn not_on_chain_yet(body: &str) -> bool {
    body.contains("does not exist on the selected chain")
}

/// A 422 whose `detail` is a list of field errors: Orbit sent a malformed
/// request. Never the owner's to fix.
pub(crate) fn malformed_request(status: u16, body: &str) -> bool {
    status == 422
        && serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .is_some_and(|v| v.get("detail").is_some_and(serde_json::Value::is_array))
}

/// Classify a response from `POST queue/api/v1/delegates`.
///
/// On status, plus the `detail` shape: 2xx registered; 409 means a delegate
/// already exists for this scope, which only the caller's read-back can turn
/// into [`ProposerRegistration::Registered`] (here it is not yet known);
/// 422 "does not exist on the selected chain" waits; any other 4xx (422 is a
/// signature or authorization refusal) is refused; 5xx (503: Safe or chain
/// information unavailable) is unreachable.
pub fn classify_registration(status: u16, body: &str) -> ProposerRegistration {
    if super::service_reads::monthly_quota_exceeded(status, body) {
        return ProposerRegistration::Unreachable(
            super::service_reads::MONTHLY_QUOTA_REASON.into(),
        );
    }
    if status == 429 {
        return ProposerRegistration::Unreachable(super::service_reads::RATE_LIMIT_REASON.into());
    }
    if (200..300).contains(&status) {
        return ProposerRegistration::Registered;
    }
    if status == 409 {
        return ProposerRegistration::Unreachable(format!(
            "{}409: the service already holds a delegate for this Safe and network; it is read \
             back before anything is said",
            super::service_reads::SERVICE_ERROR_PREFIX
        ));
    }
    // The chain precondition is checked before the signature, so it can mask
    // a bad signature; the next attempt checks it.
    if (400..500).contains(&status) && not_on_chain_yet(body) {
        return ProposerRegistration::NotIndexedYet(format!(
            "the tx-service has not indexed this Safe yet, so it cannot accept a delegate for it \
             — this is a wait, not a refusal: {body}"
        ));
    }
    match status {
        400..=499 => ProposerRegistration::Refused(body.to_string()),
        _ => {
            // The shared prefix routes a 5xx to the Safe-service card.
            ProposerRegistration::Unreachable(format!(
                "{}{status}: {body}",
                super::service_reads::SERVICE_ERROR_PREFIX
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    const DELEGATE: Address = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
    const SAFE: Address = address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");

    /// The signing hash against a vector computed outside Rust (Foundry's `cast
    /// keccak` and `cast abi-encode` over the type strings), independent of alloy.
    #[test]
    fn the_signing_hash_matches_a_hand_computed_vector() {
        assert_eq!(
            delegate_domain_separator(8453, SAFE),
            "0x64e885134e81a2ab9c84e793cdda5312313f207204fa9d443c81e763cdf525b5"
                .parse::<B256>()
                .unwrap()
        );
        assert_eq!(
            Delegate {
                delegateAddress: DELEGATE,
                totp: U256::from(496_385u64),
                action: "add".into(),
            }
            .eip712_hash_struct(),
            "0x91cac10d5b089782472f66f24711811ddb555c731ac2815ed95543c83eb7994b"
                .parse::<B256>()
                .unwrap()
        );
        let expected: B256 = "0x6a6c5a61fb2986e66c5369342243b6ebf5127b8d3bebf5a4a471d39c0ba5d2f4"
            .parse()
            .unwrap();
        assert_eq!(
            delegate_signing_hash(DELEGATE, 8453, SAFE, 496_385),
            expected
        );
    }

    /// The Transaction Service's domain (no `safe`, its own name) yields a
    /// well-formed signature over a different message, which the Queue Service
    /// rejects: never built here.
    #[test]
    fn the_old_transaction_service_domain_is_a_different_message() {
        let old = alloy::sol_types::Eip712Domain::new(
            Some(std::borrow::Cow::Borrowed("Safe Transaction Service")),
            Some(std::borrow::Cow::Borrowed("1.0")),
            Some(U256::from(8453u64)),
            None,
            None,
        );
        let msg = Delegate {
            delegateAddress: DELEGATE,
            totp: U256::from(496_385u64),
            action: "add".into(),
        };
        assert_ne!(
            msg.eip712_signing_hash(&old),
            delegate_signing_hash(DELEGATE, 8453, SAFE, 496_385)
        );
        assert_eq!(DELEGATE_DOMAIN_NAME, "Safe Queue Service");
    }

    #[test]
    fn the_hash_is_bound_to_the_chain_the_safe_and_the_interval() {
        let base = delegate_signing_hash(DELEGATE, 8453, SAFE, 496_385);
        assert_ne!(base, delegate_signing_hash(DELEGATE, 1, SAFE, 496_385));
        assert_ne!(base, delegate_signing_hash(DELEGATE, 8453, SAFE, 496_386));
        assert_ne!(
            base,
            delegate_signing_hash(DELEGATE, 8453, Address::repeat_byte(1), 496_385)
        );
    }

    /// The service also accepts the previous interval, so the validity window is one
    /// to two hours.
    #[test]
    fn the_totp_counter_is_the_hour_number() {
        assert_eq!(delegate_totp(0), 0);
        assert_eq!(delegate_totp(3599), 0);
        assert_eq!(delegate_totp(3600), 1);
        assert_eq!(delegate_totp(1_786_987_777), 496_385);
    }

    /// The resolution rule and the override's reach, tested purely without touching
    /// process env. One host serves both services.
    #[test]
    fn the_host_override_resolution_rule_and_its_reach() {
        // A remote override: a normal build follows it (unchanged). A test build refuses it, and
        // its default is a closed local port: no value, a blank one or a remote one never reaches
        // the real service there.
        let remote = host_from(Some("https://tx.example.org/".into()));
        let default = if cfg!(feature = "acceptance-fixtures") {
            assert_eq!(remote, FIXTURES_NO_TX_SERVICE);
            FIXTURES_NO_TX_SERVICE
        } else {
            assert_eq!(remote, "https://tx.example.org");
            "https://api.safe.global"
        };
        assert_eq!(host_from(None), default);
        assert_eq!(host_from(Some("  ".into())), default);
        assert_eq!(
            host_from(Some("http://127.0.0.1:9999/".into())),
            "http://127.0.0.1:9999"
        );
        assert_eq!(
            delegates_url_on("http://127.0.0.1:9999", 8453).unwrap(),
            "http://127.0.0.1:9999/queue/api/v1/delegates"
        );
        assert_eq!(
            safe_details_url_on("http://127.0.0.1:9999", 8453, SAFE).unwrap(),
            format!("http://127.0.0.1:9999/tx-service/base/api/v1/safes/{SAFE}/")
        );
    }

    #[test]
    fn the_measured_slugs_are_used_and_the_obvious_guesses_are_not() {
        assert_eq!(tx_service_slug(1), Some("eth"));
        assert_eq!(tx_service_slug(8453), Some("base"));
        assert_eq!(
            tx_service_slug(137),
            None,
            "an unmeasured chain has no slug"
        );
        assert_eq!(queue_base(137), None, "nor a Queue Service route");
        let url = delegates_url(8453).unwrap();
        // A test build's default host is a closed local port, never the real service.
        let host = if cfg!(feature = "acceptance-fixtures") {
            FIXTURES_NO_TX_SERVICE
        } else {
            "https://api.safe.global"
        };
        assert_eq!(url, format!("{host}/queue/api/v1/delegates"));
    }

    /// The Transaction Service's delegate and proposal paths are gone for good:
    /// no URL this module builds points at them.
    #[test]
    fn no_built_url_reaches_a_removed_transaction_service_path() {
        for chain in [1u64, 8453, 999] {
            for url in [
                delegates_url_on("https://api.safe.global", chain).unwrap(),
                queue_base_on("https://api.safe.global", chain).unwrap(),
            ] {
                assert!(!url.contains("/tx-service/"), "{url}");
                assert!(
                    url.starts_with("https://api.safe.global/queue/api/v1"),
                    "{url}"
                );
            }
            let details = safe_details_url_on("https://api.safe.global", chain, SAFE).unwrap();
            assert!(
                details.ends_with(&format!("/api/v1/safes/{SAFE}/")),
                "{details}"
            );
        }
    }

    /// An unknown Safe on this chain is a wait.
    #[test]
    fn an_unindexed_safe_is_a_wait_and_not_a_refusal() {
        let body = r#"{"detail":"Safe 0xAC56 does not exist on the selected chain"}"#;
        match classify_registration(422, body) {
            ProposerRegistration::NotIndexedYet(why) => {
                assert!(why.contains("wait"), "{why}")
            }
            other => panic!("a freshly deployed Safe was classified {other:?}"),
        }
    }

    #[test]
    fn a_bad_signature_is_a_refusal_not_a_wait() {
        for body in [
            r#"{"detail":"Signature is not valid"}"#,
            r#"{"detail":"delegate equal to the delegator"}"#,
            r#"{"detail":[{"loc":["body","chainId"],"msg":"field required","type":"missing"}]}"#,
        ] {
            assert!(
                matches!(
                    classify_registration(422, body),
                    ProposerRegistration::Refused(_)
                ),
                "{body}"
            );
        }
        assert!(malformed_request(
            422,
            r#"{"detail":[{"loc":["body"],"msg":"x","type":"y"}]}"#
        ));
        assert!(!malformed_request(
            422,
            r#"{"detail":"Signature is not valid"}"#
        ));
    }

    /// A 409 alone is never "registered" nor "refused": the caller reads the
    /// row back first.
    #[test]
    fn a_duplicate_is_neither_registered_nor_refused_before_the_read_back() {
        assert!(matches!(
            classify_registration(409, r#"{"detail":"Delegate already exists"}"#),
            ProposerRegistration::Unreachable(_)
        ));
    }

    #[test]
    fn a_server_error_is_unreachable_rather_than_a_refusal() {
        // 5xx must not read as "the service said no" — the remedy is to retry.
        assert!(matches!(
            classify_registration(503, "Chain 8453 not found"),
            ProposerRegistration::Unreachable(_)
        ));
    }

    #[tokio::test]
    async fn a_signature_from_the_previous_hour_recovers_and_two_hours_back_does_not() {
        use alloy::signers::{Signer, local::PrivateKeySigner};
        let owner = PrivateKeySigner::random();
        let delegate = Address::repeat_byte(0x22);
        // hh:00:01: the owner signed at hh-1:59:59 on the page.
        let now = 490_000 * TOTP_INTERVAL_SECS + 1;
        let sign_at = |totp: u64| {
            let owner = owner.clone();
            async move {
                let sig = owner
                    .sign_hash(&delegate_signing_hash(delegate, 8453, SAFE, totp))
                    .await
                    .unwrap();
                format!("0x{}", alloy::hex::encode(sig.as_bytes()))
            }
        };
        let previous =
            delegate_candidates(delegate, 8453, SAFE, now, &sign_at(489_999).await).unwrap();
        assert_eq!(previous.len(), 2);
        assert!(
            previous
                .iter()
                .any(|(t, a)| *t == 489_999 && *a == owner.address())
        );
        let current =
            delegate_candidates(delegate, 8453, SAFE, now, &sign_at(490_000).await).unwrap();
        assert_eq!(
            current[0],
            (490_000, owner.address()),
            "current hour is tried first"
        );
        let stale =
            delegate_candidates(delegate, 8453, SAFE, now, &sign_at(489_998).await).unwrap();
        assert!(
            !stale.iter().any(|(_, a)| *a == owner.address()),
            "two hours back never recovers to the owner"
        );
        // Signed for another Safe: never this Safe's owner.
        let other = delegate_candidates(
            delegate,
            8453,
            Address::repeat_byte(1),
            now,
            &sign_at(490_000).await,
        )
        .unwrap();
        assert!(!other.iter().any(|(_, a)| *a == owner.address()));
        assert!(delegate_candidates(delegate, 8453, SAFE, now, "0x1234").is_err());
    }

    #[test]
    fn proposer_copy_names_the_wallet_approval_never_safe_settings() {
        for s in [OWNER_ADDS_PROPOSER_ON, owner_redelegate_instruction()] {
            for gone in [
                "Settings → Setup",
                "Add Proposer",
                "Safe settings",
                "Safe Settings",
                "etherscan",
                "Etherscan",
            ] {
                assert!(!s.contains(gone), "{gone} in {s}");
            }
        }
        assert!(owner_redelegate_instruction().contains("present_proposer_registration"));
        assert!(
            !OWNER_ADDS_PROPOSER_ON.contains('_'),
            "owner text names no tool: {OWNER_ADDS_PROPOSER_ON}"
        );
        assert!(OWNER_ADDS_PROPOSER_ON.contains("wallet"));
    }

    #[test]
    fn success_is_any_2xx() {
        assert_eq!(
            classify_registration(201, ""),
            ProposerRegistration::Registered
        );
        assert_eq!(
            classify_registration(200, ""),
            ProposerRegistration::Registered
        );
    }
}

/// What the live owner read said, beside the delegate answer. The rail and the
/// status decide from these; a receipt on disk alone never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerFacts {
    pub operator_is_owner: bool,
    pub human_owner_count: usize,
}

/// The delegate answer plus the owner facts it was judged against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentOwnerPresence {
    pub presence: DelegatePresence,
    pub owners: Option<OwnerFacts>,
}

/// A human owner must re-add the proposer once the chain shows the operator gone
/// and a human owner present. `settled` is the ownership receipt for a Safe Orbit
/// deployed, or adoption for one it did not.
pub fn waiting_on_new_owner(settled: bool, owners: Option<OwnerFacts>) -> bool {
    settled && owners.is_some_and(|f| !f.operator_is_owner && f.human_owner_count >= 1)
}

/// Adoption is the absence of Orbit's own inputs receipt for that chain.
pub fn ownership_settled(receipt: bool, adopted: bool) -> bool {
    receipt || adopted
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegatePresence {
    /// Listed, with this delegator.
    Registered,
    /// The service answered, and this delegate is not in the list.
    Absent,
    /// Could not ask. Never collapse into `Absent`: the remedy for one is to
    /// wait, and for the other is to sign and POST.
    Unasked(String),
}

/// Classify the delegate list response.
///
/// The list is filtered server-side by `safe` and `delegate`, so a non-empty
/// `results` means this exact pair is registered.
pub fn classify_delegate_list(status: u16, body: &str) -> DelegatePresence {
    if super::service_reads::monthly_quota_exceeded(status, body) {
        return DelegatePresence::Unasked(super::service_reads::MONTHLY_QUOTA_REASON.into());
    }
    if status == 429 {
        return DelegatePresence::Unasked(super::service_reads::RATE_LIMIT_REASON.into());
    }
    if !(200..300).contains(&status) {
        return DelegatePresence::Unasked(format!(
            "{}{status} when asked for the delegate list: {body}",
            super::service_reads::SERVICE_ERROR_PREFIX
        ));
    }
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(v) => match v.get("results").and_then(|r| r.as_array()) {
            Some(results) if !results.is_empty() => DelegatePresence::Registered,
            Some(_) => DelegatePresence::Absent,
            None => DelegatePresence::Unasked(
                "the delegate list had no `results` array, so it was not the answer to the \
                 question that was asked"
                    .into(),
            ),
        },
        Err(e) => DelegatePresence::Unasked(format!("the delegate list was not JSON: {e}")),
    }
}

/// Ask the Queue Service whether `delegate` is registered for `safe` on `chain_id`.
///
/// The transport half. Every failure is [`DelegatePresence::Unasked`].
pub async fn delegate_is_registered(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
    delegate: Address,
) -> DelegatePresence {
    let Some(base) = delegates_url(chain_id) else {
        return DelegatePresence::Unasked(format!(
            "no tx-service slug has been measured for chain {chain_id}, so the delegate list \
             cannot be asked for — this is 'not asked', not 'not registered'"
        ));
    };
    let url = format!("{base}?safe={safe}&delegate={delegate}&chainId={chain_id}");
    match super::service_reads::get(http, &url).await {
        Ok(resp) => classify_delegate_list(resp.status, &resp.body),
        Err(e) => {
            DelegatePresence::Unasked(format!("{}{e}", super::service_reads::UNREACHABLE_PREFIX))
        }
    }
}

alloy::sol! {
    #[sol(rpc)]
    interface IProposerOwners {
        function getOwners() external view returns (address[]);
    }
}

/// Onboarding readiness must survive removal of the bootstrap owner. Service
/// rows can lag that handoff, so qualify their delegator against live ownership.
pub async fn delegate_is_registered_by_current_owner<P: alloy::providers::Provider + Clone>(
    provider: &P,
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
    delegate: Address,
) -> CurrentOwnerPresence {
    let Some(base) = delegates_url(chain_id) else {
        return CurrentOwnerPresence {
            presence: DelegatePresence::Unasked(
                "Proposer service is not configured for this network".into(),
            ),
            owners: None,
        };
    };
    let url =
        format!("{base}?safe={safe}&delegate={delegate}&chainId={chain_id}&limit=100&offset=0");
    current_owner_presence(provider, http, chain_id, safe, delegate, &url).await
}

async fn current_owner_presence<P: alloy::providers::Provider + Clone>(
    provider: &P,
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
    delegate: Address,
    url: &str,
) -> CurrentOwnerPresence {
    let unknown = |why: &str, owners: Option<OwnerFacts>| CurrentOwnerPresence {
        presence: DelegatePresence::Unasked(why.into()),
        owners,
    };
    if safe.is_zero() || delegate.is_zero() || provider.get_chain_id().await.ok() != Some(chain_id)
    {
        return unknown(
            "Current proposer ownership could not be verified on this network",
            None,
        );
    }
    let contract = IProposerOwners::new(safe, provider);
    let Ok(owners) = contract.getOwners().call().await else {
        return unknown(
            "Who controls the Safe could not be read; proposer access is unknown",
            None,
        );
    };
    if owners.is_empty() || owners.iter().any(|owner| owner.is_zero()) {
        return unknown(
            "Who controls the Safe is unavailable; proposer access is unknown",
            None,
        );
    }
    let facts = OwnerFacts {
        operator_is_owner: owners.contains(&delegate),
        human_owner_count: owners.iter().filter(|o| **o != delegate).count(),
    };
    let answer = match super::service_reads::get(http, url).await {
        Ok(answer) => answer,
        // The transport's words ride behind the unreachable marker, so the rail
        // types this as the service's fault.
        Err(e) => {
            return CurrentOwnerPresence {
                presence: DelegatePresence::Unasked(format!(
                    "{}{e}; proposer access is unknown",
                    super::service_reads::UNREACHABLE_PREFIX
                )),
                owners: Some(facts),
            };
        }
    };
    let page = parse_delegate_page(answer.status, &answer.body, safe, chain_id, 0);
    if page.status != "observed" || !page.complete {
        return unknown(
            page.reason
                .as_deref()
                .unwrap_or("The proposer list is incomplete; access is unknown"),
            Some(facts),
        );
    }
    if page.rows.iter().any(|row| row.delegate != delegate) {
        return unknown(
            "Safe service returned a different proposer; access is unknown",
            Some(facts),
        );
    }
    let Ok(after) = contract.getOwners().call().await else {
        return unknown(
            "Who controls the Safe could not be rechecked; proposer access is unknown",
            None,
        );
    };
    let before: std::collections::BTreeSet<_> = owners.into_iter().collect();
    if before != after.into_iter().collect() {
        return unknown(
            "The wallets that control the Safe changed during the proposer check; refresh before continuing",
            None,
        );
    }
    let presence = if page.rows.iter().any(|row| before.contains(&row.delegator)) {
        DelegatePresence::Registered
    } else {
        DelegatePresence::Absent
    };
    CurrentOwnerPresence {
        presence,
        owners: Some(facts),
    }
}

/// A bounded page of off-chain Safe-service registrations, not a chain authority.
/// `complete` refers to the entire result only when offset is zero and no more
/// pages exist. Null `safe` rows are global delegator registrations and must be
/// checked against current owners by the caller before presenting applicability.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DelegateRow {
    pub safe: Option<Address>,
    pub delegate: Address,
    pub delegator: Address,
    pub label: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DelegatePage {
    pub status: &'static str,
    pub rows: Vec<DelegateRow>,
    pub total: Option<u64>,
    pub offset: usize,
    pub next_offset: Option<usize>,
    pub complete: bool,
    pub reason: Option<String>,
}

impl DelegatePage {
    pub fn unknown(reason: impl Into<String>, offset: usize) -> Self {
        Self {
            status: "unknown",
            rows: Vec::new(),
            total: None,
            offset,
            next_offset: None,
            complete: false,
            reason: Some(reason.into()),
        }
    }
}

fn parse_delegate_page(
    status: u16,
    body: &str,
    safe: Address,
    chain_id: u64,
    offset: usize,
) -> DelegatePage {
    parse_scoped_delegate_page(status, body, safe, chain_id, offset, None)
}

/// A row's `chainId`: `None` for an all-chains delegate (null) or a row that
/// does not say, `Some(id)` otherwise. The Queue Service sends a decimal string.
fn row_chain(row: &serde_json::Value) -> Result<Option<u64>, ()> {
    match row.get("chainId") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => s.parse().map(Some).map_err(|_| ()),
        Some(serde_json::Value::Number(n)) => n.as_u64().map(Some).ok_or(()),
        Some(_) => Err(()),
    }
}

fn parse_scoped_delegate_page(
    status: u16,
    body: &str,
    safe: Address,
    chain_id: u64,
    offset: usize,
    owner: Option<Address>,
) -> DelegatePage {
    let bad = || DelegatePage::unknown("Safe service returned an invalid proposer list", offset);
    if super::service_reads::monthly_quota_exceeded(status, body) {
        return DelegatePage::unknown(super::service_reads::MONTHLY_QUOTA_REASON, offset);
    }
    if status == 429 {
        return DelegatePage::unknown(super::service_reads::RATE_LIMIT_REASON, offset);
    }
    if !(200..300).contains(&status) {
        // Typed as the service's error, like every other non-2xx answer.
        return DelegatePage::unknown(
            format!(
                "{}{status} for the proposer list; Safe service could not verify proposers",
                super::service_reads::SERVICE_ERROR_PREFIX
            ),
            offset,
        );
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return bad();
    };
    let Some(total) = v.get("count").and_then(serde_json::Value::as_u64) else {
        return bad();
    };
    let Some(results) = v.get("results").and_then(serde_json::Value::as_array) else {
        return bad();
    };
    if results.len() > 100 || total < offset as u64 + results.len() as u64 {
        return bad();
    }
    let mut rows = Vec::new();
    for row in results {
        let parse_address = |key| {
            row.get(key)
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse::<Address>().ok())
                .filter(|a| !a.is_zero())
        };
        let (Some(delegate), Some(delegator)) =
            (parse_address("delegate"), parse_address("delegator"))
        else {
            return bad();
        };
        let row_safe = match row.get("safe") {
            Some(serde_json::Value::Null) => None,
            Some(_) => match parse_address("safe") {
                Some(a) if a == safe || owner.is_some() => Some(a),
                _ => return bad(),
            },
            None => return bad(),
        };
        if owner.is_some_and(|expected| expected != delegator) {
            return bad();
        }
        // A per-owner read is asked without `chainId` (a chain filter would hide
        // all-chain delegates), so another chain's row is skipped there. A read
        // asked for this chain that answers another is not this answer.
        match row_chain(row) {
            Err(()) => return bad(),
            Ok(Some(other)) if other != chain_id => {
                if owner.is_some() {
                    continue;
                }
                return bad();
            }
            Ok(_) => {}
        }
        // Delegator queries also return other Safes: never expose those rows.
        if row_safe.is_some_and(|value| value != safe) {
            continue;
        }
        let label = row
            .get("label")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        rows.push(DelegateRow {
            safe: row_safe,
            delegate,
            delegator,
            label,
        });
    }
    let end = offset + results.len();
    let more = total > end as u64;
    // Never follow a server-provided pagination URL (it could change origin or
    // Safe); the next query is built locally from a bounded offset.
    if more && (results.is_empty() || end > 10_000) {
        return bad();
    }
    if !more && v.get("next").is_some_and(|v| !v.is_null()) {
        return bad();
    }
    let mut seen = std::collections::BTreeSet::new();
    rows.retain(|row| seen.insert((row.delegate, row.delegator, row.safe)));
    DelegatePage {
        status: "observed",
        rows,
        total: Some(total),
        offset,
        next_offset: more.then_some(end),
        complete: offset == 0 && !more,
        reason: None,
    }
}

/// Read one page, explicitly Safe-filtered. Caller may request next_offset, never
/// a supplied URL. Uses the shared origin-bound auth/quota/coalescing transport.
pub async fn delegate_page(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
    offset: usize,
) -> DelegatePage {
    if safe.is_zero() || offset > 10_000 {
        return DelegatePage::unknown("Invalid Safe or proposer page", offset);
    }
    let Some(base) = delegates_url(chain_id) else {
        return DelegatePage::unknown(
            "Proposer service is not configured for this network",
            offset,
        );
    };
    let url = format!("{base}?safe={safe}&chainId={chain_id}&limit=100&offset={offset}");
    match super::service_reads::get(http, &url).await {
        Ok(resp) => parse_delegate_page(resp.status, &resp.body, safe, chain_id, offset),
        Err(_) => DelegatePage::unknown(
            "Safe service is unavailable; proposer status is unknown",
            offset,
        ),
    }
}

/// Explicit per-owner query discovers global registrations excluded by the
/// service's exact Safe filter. The caller verifies current owner membership.
/// Asked without `chainId`: the service's chain filter drops all-chain rows, so
/// rows are filtered here (null or this chain kept, other chains skipped).
pub async fn delegate_page_for_owner(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    safe: Address,
    owner: Address,
    offset: usize,
) -> DelegatePage {
    if safe.is_zero() || owner.is_zero() || offset > 10_000 {
        return DelegatePage::unknown("Invalid owner or proposer page", offset);
    }
    let Some(base) = delegates_url(chain_id) else {
        return DelegatePage::unknown(
            "Proposer service is not configured for this network",
            offset,
        );
    };
    let url = format!("{base}?delegator={owner}&limit=100&offset={offset}");
    match super::service_reads::get(http, &url).await {
        Ok(resp) => {
            parse_scoped_delegate_page(resp.status, &resp.body, safe, chain_id, offset, Some(owner))
        }
        Err(_) => DelegatePage::unknown(
            "Safe service is unavailable; proposer status is unknown",
            offset,
        ),
    }
}

#[cfg(test)]
mod settings_delegate_pages {
    use super::*;
    use alloy::primitives::address;
    const SAFE: Address = address!("1111111111111111111111111111111111111111");
    fn row() -> serde_json::Value {
        serde_json::json!({"safe":SAFE,"delegate":"0x2222222222222222222222222222222222222222","delegator":"0x3333333333333333333333333333333333333333","label":"Operator"})
    }
    #[test]
    fn owner_pages_include_global_but_never_other_safe_registrations() {
        let owner: Address = "0x3333333333333333333333333333333333333333"
            .parse()
            .unwrap();
        let mut global = row();
        global["safe"] = serde_json::Value::Null;
        let mut foreign = row();
        foreign["safe"] = serde_json::json!("0x4444444444444444444444444444444444444444");
        let body = serde_json::json!({"count":4,"next":null,"results":[row(),global.clone(),foreign,global]}).to_string();
        let page = parse_scoped_delegate_page(200, &body, SAFE, 8453, 0, Some(owner));
        assert!(page.complete);
        assert_eq!(page.rows.len(), 2);
        assert!(page.rows.iter().any(|r| r.safe.is_none()));
        assert_eq!(
            parse_scoped_delegate_page(200, &body, SAFE, 8453, 0, Some(SAFE)).status,
            "unknown"
        );
        let body = serde_json::json!({"count":2,"results":[{"safe":"0x4444444444444444444444444444444444444444","delegate":SAFE,"delegator":owner}]}).to_string();
        let page = parse_scoped_delegate_page(200, &body, SAFE, 8453, 0, Some(owner));
        assert_eq!(page.next_offset, Some(1));
        assert!(page.rows.is_empty());
    }
    /// The per-owner read is asked without `chainId`: all-chain rows stay, another
    /// chain's rows are dropped, and a chain-scoped read that answers another
    /// chain is not an answer.
    #[test]
    fn owner_pages_keep_all_chain_rows_and_drop_other_chains() {
        let owner: Address = "0x3333333333333333333333333333333333333333"
            .parse()
            .unwrap();
        let mut here = row();
        here["chainId"] = serde_json::json!("8453");
        let mut every = row();
        every["chainId"] = serde_json::Value::Null;
        let mut there = row();
        there["chainId"] = serde_json::json!("1");
        let body =
            serde_json::json!({"count":3,"next":null,"results":[here.clone(),every,there.clone()]})
                .to_string();
        let page = parse_scoped_delegate_page(200, &body, SAFE, 8453, 0, Some(owner));
        assert_eq!(page.status, "observed");
        assert_eq!(
            page.rows.len(),
            1,
            "the two kept rows are the same pair: {:?}",
            page.rows
        );
        let body = serde_json::json!({"count":1,"next":null,"results":[there]}).to_string();
        assert!(
            parse_scoped_delegate_page(200, &body, SAFE, 8453, 0, Some(owner))
                .rows
                .is_empty()
        );
        assert_eq!(
            parse_delegate_page(200, &body, SAFE, 8453, 0).status,
            "unknown"
        );
        let body = serde_json::json!({"count":1,"next":null,"results":[here]}).to_string();
        assert!(parse_delegate_page(200, &body, SAFE, 8453, 0).complete);
    }
    #[test]
    fn complete_and_partial_are_distinct() {
        let body = serde_json::json!({"count":1,"next":null,"results":[row()]}).to_string();
        assert!(parse_delegate_page(200, &body, SAFE, 8453, 0).complete);
        let body =
            serde_json::json!({"count":2,"next":"https://untrusted.invalid","results":[row()]})
                .to_string();
        let page = parse_delegate_page(200, &body, SAFE, 8453, 0);
        assert_eq!(page.next_offset, Some(1));
        assert!(!page.complete);
        assert!(
            !serde_json::to_string(&page)
                .unwrap()
                .contains("untrusted.invalid")
        );
    }
    #[test]
    fn rejects_malformed_and_foreign_rows_without_false_absence() {
        for row in [
            serde_json::json!({"safe":SAFE,"delegate":"bad","delegator":SAFE}),
            serde_json::json!({"safe":"0x4444444444444444444444444444444444444444","delegate":SAFE,"delegator":SAFE}),
            serde_json::json!({"delegate":SAFE,"delegator":SAFE}),
        ] {
            let body = serde_json::json!({"count":1,"next":null,"results":[row]}).to_string();
            let p = parse_delegate_page(200, &body, SAFE, 8453, 0);
            assert_eq!(p.status, "unknown");
            assert!(!p.complete);
        }
        assert_eq!(
            parse_delegate_page(429, "Monthly quota exceeded", SAFE, 8453, 0).status,
            "unknown"
        );
        assert_eq!(
            parse_delegate_page(200, r#"{"count":2,"results":[]}"#, SAFE, 8453, 0).status,
            "unknown"
        );
    }
}

#[cfg(test)]
mod reading_the_delegate_list {
    use super::*;

    #[test]
    fn a_listed_delegate_is_registered() {
        let body = r#"{"count":1,"results":[{"delegate":"0x7099","delegator":"0xf39F","label":"operator"}]}"#;
        assert_eq!(
            classify_delegate_list(200, body),
            DelegatePresence::Registered
        );
    }

    #[test]
    fn an_empty_list_is_absent_because_the_query_is_filtered_server_side() {
        assert_eq!(
            classify_delegate_list(200, r#"{"count":0,"results":[]}"#),
            DelegatePresence::Absent
        );
    }

    /// A service that did not answer has not told us the operator is unregistered.
    #[test]
    fn a_service_that_did_not_answer_is_never_absent() {
        for (status, body) in [(503, "gateway"), (429, "slow down"), (500, "boom")] {
            match classify_delegate_list(status, body) {
                DelegatePresence::Unasked(_) => {}
                other => panic!("HTTP {status} was classified {other:?}"),
            }
        }
        // And a 200 that is not the answer to this question is also not "no".
        assert!(matches!(
            classify_delegate_list(200, r#"{"detail":"something else"}"#),
            DelegatePresence::Unasked(_)
        ));
        assert!(matches!(
            classify_delegate_list(200, "<html>maintenance</html>"),
            DelegatePresence::Unasked(_)
        ));
    }

    #[test]
    fn an_unmeasured_chain_has_no_url_to_ask() {
        assert_eq!(delegates_url(137), None);
    }
}

/// Build the signed registration body.
///
/// `unix_seconds` is passed in rather than read from the clock. The signature is
/// over [`delegate_signing_hash`], so `v` is 27/28, not the `eth_sign` 31/32.
/// A key never delegates to itself: the Queue Service refuses that, and nothing
/// is signed.
pub async fn signed_registration<S: alloy::signers::Signer + Sync>(
    delegator: &S,
    safe: Address,
    delegate: Address,
    chain_id: u64,
    unix_seconds: u64,
    label: &str,
) -> Result<DelegateRegistration, String> {
    if delegate == delegator.address() {
        return Err(SELF_DELEGATION.into());
    }
    let totp = delegate_totp(unix_seconds);
    let hash = delegate_signing_hash(delegate, chain_id, safe, totp);
    let signature = delegator
        .sign_hash(&hash)
        .await
        .map_err(|e| format!("could not sign the delegate registration: {e}"))?;
    Ok(DelegateRegistration {
        chain_id,
        safe,
        delegate,
        delegator: delegator.address(),
        signature: format!("0x{}", alloy::hex::encode(signature.as_bytes())),
        label: label.to_string(),
    })
}

/// Why a self-delegation is never signed nor sent.
pub const SELF_DELEGATION: &str = "a key cannot be registered as its own proposer: Safe's \
     service refuses a delegate equal to its delegator, so nothing was signed or sent";

/// Register a delegate via [`delegates_url`].
///
/// The verdict comes from [`classify_registration`]; a transport failure is
/// [`ProposerRegistration::Unreachable`], never a refusal. A 409 (already held
/// for this Safe and network) is read back: listed is
/// [`ProposerRegistration::Registered`], anything else stays unknown.
pub async fn register_delegate(
    http: &impl super::service_reads::CredentialSource,
    chain_id: u64,
    body: &DelegateRegistration,
) -> ProposerRegistration {
    if body.delegate == body.delegator {
        return ProposerRegistration::Refused(SELF_DELEGATION.into());
    }
    if body.chain_id != chain_id {
        return ProposerRegistration::Refused(
            "the registration was signed for another network; nothing was sent".into(),
        );
    }
    let Some(url) = delegates_url(chain_id) else {
        return ProposerRegistration::Unreachable(format!(
            "no Safe service has been verified for chain {chain_id}"
        ));
    };
    let sent = super::service_reads::post(http, &url, body).await;
    // Whatever it answered, a list read from before this write is stale.
    super::service_reads::forget_reads(&url, &format!("delegate={}", body.delegate));
    match sent {
        Ok(resp) if resp.status == 409 => {
            match delegate_is_registered(http, chain_id, body.safe, body.delegate).await {
                DelegatePresence::Registered => ProposerRegistration::Registered,
                _ => classify_registration(resp.status, &resp.body),
            }
        }
        Ok(resp) => classify_registration(resp.status, &resp.body),
        // A transport failure is the service not answering.
        Err(e) => ProposerRegistration::Unreachable(format!(
            "{}{e}",
            super::service_reads::UNREACHABLE_PREFIX
        )),
    }
}

#[cfg(test)]
mod signing_the_registration {
    use super::*;
    use alloy::signers::local::PrivateKeySigner;

    /// The signature must recover to the delegator over the hash the service
    /// recomputes, which catches a `v` encoded as `0/1` or `31/32`.
    #[tokio::test]
    async fn the_signature_recovers_to_the_delegator_over_the_service_hash() {
        let signer = PrivateKeySigner::random();
        let delegate = alloy::primitives::address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
        let safe = alloy::primitives::address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");

        let body = signed_registration(&signer, safe, delegate, 8453, 1_786_987_777, "operator")
            .await
            .unwrap();

        assert_eq!(body.delegator, signer.address());
        assert_eq!(body.chain_id, 8453);
        let raw = alloy::hex::decode(body.signature.trim_start_matches("0x")).unwrap();
        assert_eq!(raw.len(), 65, "the service requires 65 bytes");
        assert!(
            raw[64] == 27 || raw[64] == 28,
            "v was {} — an EIP-712 signing hash is signed with 27/28; 31/32 is eth_sign and the \
             service parses it as a different signature type",
            raw[64]
        );

        let parsed = alloy::primitives::Signature::try_from(raw.as_slice()).unwrap();
        let hash = delegate_signing_hash(delegate, 8453, safe, delegate_totp(1_786_987_777));
        assert_eq!(
            parsed.recover_address_from_prehash(&hash).unwrap(),
            signer.address(),
            "the signature does not recover to the delegator over the hash the service builds"
        );
        assert_eq!(
            recover_delegator(
                delegate,
                8453,
                safe,
                delegate_totp(1_786_987_777),
                &body.signature
            )
            .unwrap(),
            signer.address()
        );
    }

    /// The Safe and the network are always sent. Without `safe` the key would
    /// propose for every Safe its delegator owns; without `chainId`, on every
    /// network.
    #[tokio::test]
    async fn the_registration_is_scoped_to_one_safe_on_one_network() {
        let signer = PrivateKeySigner::random();
        let safe = alloy::primitives::address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
        let key = Address::repeat_byte(0x44);
        let body = signed_registration(&signer, safe, key, 8453, 1_786_987_777, "op")
            .await
            .unwrap();
        assert_eq!(body.safe, safe);
        let json = serde_json::to_value(&body).unwrap();
        assert!(json.get("safe").is_some(), "safe must be in the POST body");
        assert_eq!(json["chainId"], serde_json::json!(8453), "a JSON integer");
        for gone in ["expiryDate", "chain_id"] {
            assert!(json.get(gone).is_none(), "{gone} in {json}");
        }
    }

    /// A key is never its own delegate: nothing is signed, nothing is sent.
    #[tokio::test]
    async fn a_self_delegation_is_never_signed_or_sent() {
        let signer = PrivateKeySigner::random();
        let safe = Address::repeat_byte(0x11);
        assert_eq!(
            signed_registration(&signer, safe, signer.address(), 8453, 1, "op")
                .await
                .unwrap_err(),
            SELF_DELEGATION
        );
        let body = DelegateRegistration {
            chain_id: 8453,
            safe,
            delegate: signer.address(),
            delegator: signer.address(),
            signature: "0x".into(),
            label: "op".into(),
        };
        // No host is reachable at all: a refusal here proves nothing was sent.
        assert_eq!(
            register_delegate(&reqwest::Client::new(), 8453, &body).await,
            ProposerRegistration::Refused(SELF_DELEGATION.into())
        );
    }

    /// Every address in the POST body is EIP-55 checksummed: `Display` emits
    /// EIP-55 but `Serialize` emits lowercase, and the service rejects lowercase.
    #[tokio::test]
    async fn every_address_goes_out_eip55_checksummed_not_lowercase() {
        // A fixed key (Anvil's first dev key) whose address checksums to mixed case.
        let signer: PrivateKeySigner =
            "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
                .parse()
                .unwrap();
        // Letters in both cases make the `assert_ne!` below discriminating.
        let safe = alloy::primitives::address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
        let delegate = alloy::primitives::address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
        let body = signed_registration(&signer, safe, delegate, 8453, 1_786_987_777, "op")
            .await
            .unwrap();
        let json = serde_json::to_value(&body).unwrap();

        let expected = [
            ("safe", body.safe),
            ("delegate", body.delegate),
            ("delegator", body.delegator),
        ];
        for (field, addr) in expected {
            let sent = json[field]
                .as_str()
                .unwrap_or_else(|| panic!("`{field}` must be a string in the POST body"));
            assert_eq!(
                sent,
                addr.to_checksum(None),
                "`{field}` must go out EIP-55 checksummed — Safe's service \
                 rejects anything else"
            );
            assert_ne!(
                sent,
                sent.to_lowercase(),
                "`{field}` went out lowercase; the service answers \
                 \"Address … is not checksumed\" and the run halts BEFORE ownership transfer"
            );
        }

        // The fixtures must be able to tell the two forms apart.
        for fixture in [safe, signer.address(), delegate] {
            assert_ne!(
                fixture.to_checksum(None),
                fixture.to_checksum(None).to_lowercase(),
                "a fixture address checksums to all lowercase, so it cannot \
                 distinguish checksummed from lowercase — pick another"
            );
        }
    }
}

#[cfg(test)]
mod current_owner_tests {
    use super::*;
    use axum::{
        Json, Router,
        body::Bytes,
        extract::State,
        http::{Method, Uri},
        routing::any,
    };
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Fixture {
        owners: Vec<Vec<Address>>,
        reads: Arc<Mutex<usize>>,
        rows: serde_json::Value,
        chain_id: u64,
        requests: Arc<Mutex<Vec<String>>>,
    }
    async fn handler(
        State(f): State<Fixture>,
        method: Method,
        uri: Uri,
        body: Bytes,
    ) -> Json<serde_json::Value> {
        f.requests
            .lock()
            .unwrap()
            .push(format!("{method} {}", uri.path()));
        if method == Method::GET {
            assert_eq!(uri.path(), "/delegates");
            return Json(f.rows);
        }
        assert_eq!(uri.path(), "/rpc");
        let rpc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let result = match rpc["method"].as_str().unwrap() {
            "eth_chainId" => format!("0x{:x}", f.chain_id),
            "eth_call" => {
                let mut n = f.reads.lock().unwrap();
                let owners = &f.owners[(*n).min(f.owners.len() - 1)];
                *n += 1;
                format!(
                    "0x{:064x}{:064x}{}",
                    32,
                    owners.len(),
                    owners
                        .iter()
                        .map(|a| format!("{:0>64}", alloy::hex::encode(a)))
                        .collect::<String>()
                )
            }
            other => panic!("unexpected RPC {other}; no signing or broadcast permitted"),
        };
        Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
    }
    async fn observe(
        owners: Vec<Vec<Address>>,
        rows: serde_json::Value,
        chain_id: u64,
    ) -> DelegatePresence {
        observe_facts(owners, rows, chain_id).await.presence
    }
    async fn observe_facts(
        owners: Vec<Vec<Address>>,
        rows: serde_json::Value,
        chain_id: u64,
    ) -> CurrentOwnerPresence {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fixture = Fixture {
            owners,
            reads: Arc::new(Mutex::new(0)),
            rows,
            chain_id,
            requests: requests.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().fallback(any(handler)).with_state(fixture),
            )
            .await
            .unwrap()
        });
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http(format!("{origin}/rpc").parse().unwrap());
        let result = current_owner_presence(
            &provider,
            &reqwest::Client::new(),
            8453,
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &delegates_at(&origin),
        )
        .await;
        server.abort();
        assert!(
            requests
                .lock()
                .unwrap()
                .iter()
                .all(|s| s == "GET /delegates" || s == "POST /rpc")
        );
        result
    }
    /// The delegate-list URL on `origin`, unique to this call. Safe-service
    /// reads are cached for the whole process by URL (`service_reads::get`, 5 s
    /// for a failure, 10 s for an answer), and the OS hands a freed loopback
    /// port to the next test that binds one: with a bare `{origin}/delegates`
    /// a test could be served another test's cached answer, e.g. the
    /// unreachable one the transport-failure test below leaves for a port it
    /// frees.
    fn delegates_at(origin: &str) -> String {
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{origin}/delegates?current-owner-test-call={call}")
    }
    fn row(delegator: Address) -> serde_json::Value {
        serde_json::json!({"count":1,"next":null,"results":[{"safe":Address::repeat_byte(1),"delegate":Address::repeat_byte(2),"delegator":delegator,"label":"fixture"}]})
    }
    #[tokio::test]
    async fn stale_bootstrap_delegate_cannot_advance_post_handoff_onboarding() {
        let removed = Address::repeat_byte(2);
        let owner = Address::repeat_byte(3);
        assert_eq!(
            observe(vec![vec![owner]], row(removed), 8453).await,
            DelegatePresence::Absent
        );
    }
    #[tokio::test]
    async fn retained_owner_delegation_is_ready_without_registration_or_signing() {
        let owner = Address::repeat_byte(3);
        assert_eq!(
            observe(vec![vec![owner]], row(owner), 8453).await,
            DelegatePresence::Registered
        );
    }
    #[tokio::test]
    async fn changed_owner_and_incomplete_or_foreign_evidence_remain_unknown() {
        let owner = Address::repeat_byte(3);
        let other = Address::repeat_byte(4);
        assert!(matches!(
            observe(vec![vec![owner], vec![other]], row(owner), 8453).await,
            DelegatePresence::Unasked(_)
        ));
        assert!(matches!(
            observe(vec![vec![]], row(owner), 8453).await,
            DelegatePresence::Unasked(_)
        ));
        assert!(matches!(
            observe(vec![vec![owner]], row(owner), 1).await,
            DelegatePresence::Unasked(_)
        ));
        let mut partial = row(owner);
        partial["count"] = serde_json::json!(2);
        let mut foreign_safe = row(owner);
        foreign_safe["results"][0]["safe"] = serde_json::json!(other);
        let mut foreign_delegate = row(owner);
        foreign_delegate["results"][0]["delegate"] = serde_json::json!(other);
        let mut missing = row(owner);
        missing["results"][0]
            .as_object_mut()
            .unwrap()
            .remove("delegator");
        for body in [partial, foreign_safe, foreign_delegate, missing] {
            assert!(matches!(
                observe(vec![vec![owner]], body, 8453).await,
                DelegatePresence::Unasked(_)
            ));
        }
    }

    /// Every Safe-service failure on the check path carries a typed marker, from a
    /// non-2xx delegate page or a transport failure.
    #[tokio::test]
    async fn check_path_service_failures_carry_a_typed_code() {
        use crate::onboard::service_reads::service_fault_code;
        let page = parse_delegate_page(503, "gateway", Address::repeat_byte(1), 8453, 0);
        assert_eq!(page.status, "unknown");
        assert_eq!(
            service_fault_code(page.reason.as_deref().unwrap()),
            Some("service_error")
        );
        let page = parse_delegate_page(429, "slow down", Address::repeat_byte(1), 8453, 0);
        assert_eq!(
            service_fault_code(page.reason.as_deref().unwrap()),
            Some("rate_limited")
        );
        // Transport failure: the owners read fine on the fixture RPC, the
        // delegate list lives on a port that drops every connection before
        // answering.
        let owner = Address::repeat_byte(3);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fixture = Fixture {
            owners: vec![vec![owner]],
            reads: Arc::new(Mutex::new(0)),
            rows: row(owner),
            chain_id: 8453,
            requests: requests.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().fallback(any(handler)).with_state(fixture),
            )
            .await
            .unwrap()
        });
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http(format!("{origin}/rpc").parse().unwrap());
        // The port stays this test's for the whole read. A port bound and then
        // freed (nothing listening) can be handed by the OS to another test's
        // stub before the read, which then answers it.
        let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_origin = format!("http://{}", dead.local_addr().unwrap());
        let dropper = tokio::spawn(async move {
            loop {
                let (connection, _) = dead.accept().await.unwrap();
                drop(connection);
            }
        });
        let out = current_owner_presence(
            &provider,
            &reqwest::Client::new(),
            8453,
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            &delegates_at(&dead_origin),
        )
        .await;
        server.abort();
        dropper.abort();
        match &out.presence {
            DelegatePresence::Unasked(why) => {
                assert_eq!(service_fault_code(why), Some("unreachable"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        assert!(out.owners.is_some(), "owner facts survive a service outage");
    }

    /// Owners flipping between the two reads of one check yield an unknown verdict
    /// and no owner facts.
    #[tokio::test]
    async fn zz_acceptance_owner_flip_between_reads_yields_no_owner_facts() {
        let operator = Address::repeat_byte(2);
        let human_a = Address::repeat_byte(0xa1);
        let human_b = Address::repeat_byte(0xb1);
        let out = observe_facts(
            vec![vec![operator, human_a], vec![human_a, human_b]],
            row(operator),
            8453,
        )
        .await;
        assert!(
            matches!(&out.presence, DelegatePresence::Unasked(why) if why.contains("changed")),
            "{:?}",
            out.presence
        );
        assert!(
            out.owners.is_none(),
            "facts from a contradicted read must not survive"
        );
        assert!(!waiting_on_new_owner(true, out.owners));
    }

    /// An unreadable owner read (empty ABI answer) carries no owner facts.
    #[tokio::test]
    async fn zz_acceptance_unreadable_owners_carry_no_facts() {
        let operator = Address::repeat_byte(2);
        let out = observe_facts(vec![vec![]], row(operator), 8453).await;
        assert!(matches!(out.presence, DelegatePresence::Unasked(_)));
        assert!(out.owners.is_none());
    }
}

#[cfg(test)]
mod waiting_on_new_owner_tests {
    use super::{OwnerFacts, waiting_on_new_owner};

    #[test]
    fn a_receipt_alone_never_sends_a_human_to_safe_settings() {
        let humans = OwnerFacts {
            operator_is_owner: false,
            human_owner_count: 2,
        };
        let operator = OwnerFacts {
            operator_is_owner: true,
            human_owner_count: 0,
        };
        assert!(waiting_on_new_owner(true, Some(humans)));
        assert!(!waiting_on_new_owner(false, Some(humans)));
        assert!(!waiting_on_new_owner(true, Some(operator)));
        assert!(!waiting_on_new_owner(true, None));
        assert!(!waiting_on_new_owner(
            true,
            Some(OwnerFacts {
                operator_is_owner: false,
                human_owner_count: 0
            })
        ));
    }

    #[test]
    fn an_adopted_safe_is_settled_without_a_receipt_and_a_deployed_one_is_not() {
        use super::ownership_settled;
        let humans = OwnerFacts {
            operator_is_owner: false,
            human_owner_count: 2,
        };
        assert!(waiting_on_new_owner(
            ownership_settled(false, true),
            Some(humans)
        ));
        assert!(!waiting_on_new_owner(
            ownership_settled(false, false),
            Some(humans)
        ));
        assert!(waiting_on_new_owner(
            ownership_settled(true, false),
            Some(humans)
        ));
    }
}
