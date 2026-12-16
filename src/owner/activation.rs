//! Mandate activation requires an EIP-191 signature over the mandate hash
//! by a Safe owner. The owner token is a read-convenience credential only.
//! EOA: ecrecover must be in the PINNED owner set. Contract owner:
//! EIP-1271 via `signer_address`, which must itself be a pinned owner.

use alloy::primitives::{Address, B256, keccak256};

use crate::{
    chain::{RootProvider, module::ISafe},
    error::{Error, Result},
};

/// EIP-1271 magic value for a valid signature.
const EIP1271_MAGIC: [u8; 4] = [0x16, 0x26, 0xba, 0x7e];

/// The exact message the owner signs (personal_sign / EIP-191). Binds the
/// machine AND the byte-exact mandate document: any tampering changes the
/// hash and invalidates the signature.
pub fn activation_message(machine: &str, mandate_toml: &str) -> String {
    // Orbit-generated prose the owner reads and signs, NOT the on-chain MakinaXModule contract
    // identifier. Changing it moves the signed digest, so earlier signatures stop verifying.
    format!(
        "makinaX mandate activation\nmachine: {}\nmandate_keccak: {:?}",
        machine,
        mandate_hash(mandate_toml)
    )
}

/// The message an owner signs to activate a **G1 (global)** mandate.
///
/// A separate domain from the pinned per-chain one: the two documents mean different things,
/// so their signatures must not be interchangeable. A distinct first line guarantees that even
/// though both hash the same way.
///
/// It binds the SAFE SET rather than one machine: adding a safe to a G1 mandate changes which
/// funds the caps govern and must invalidate the old signature. The safes are sorted so the
/// same fleet always produces the same message regardless of config ordering.
///
/// This is the text WITHOUT the readable limits: the domain line, the safes and the hash. What an
/// owner is asked to sign is [`global_activation_message_with_limits`], built in one place
/// (`owner::message_for_proposal`); this form stays for the tests of the domain itself.
pub fn global_activation_message(safes: &[String], mandate_toml: &str) -> String {
    global_activation_message_with_limits(safes, &[], mandate_toml)
}

/// The message an owner signs to activate a G1 mandate, with the limits in plain words.
///
/// Same domain (first line) and same last line as [`global_activation_message`]; between the
/// safes and the hash it carries `limits`, one line each: the rows the owner page and the present
/// tool show (`owner::rows::signed_limit_lines`). So a wallet shows the limits themselves, not
/// only a hash, and an agent can't describe other limits than the ones being signed.
///
/// Every verifier rebuilds this text from the stored proposal, so a signature made over other
/// lines doesn't verify.
pub fn global_activation_message_with_limits(
    safes: &[String],
    limits: &[String],
    mandate_toml: &str,
) -> String {
    let mut sorted: Vec<&str> = safes.iter().map(|s| s.as_str()).collect();
    sorted.sort_unstable();
    let mut lines = vec![
        "makinaX GLOBAL mandate activation".to_string(),
        format!("safes: {}", sorted.join(",")),
    ];
    lines.extend(limits.iter().cloned());
    lines.push(format!("mandate_keccak: {:?}", mandate_hash(mandate_toml)));
    lines.join("\n")
}

/// The message an owner signs to **roll a G1 mandate back** to the per-chain schema.
///
/// A THIRD domain: rollback is a loosening (it removes every global-NAV cap at once), so it
/// needs the same rail activation has and must not be reachable by replaying a signature made
/// for anything else.
///
/// It binds the document being REMOVED, by hash, so an old rollback signature cannot apply to
/// a mandate the owner never saw. A bare "deactivate G1" signature would be a standing,
/// reusable authorization to remove whatever caps are in force.
pub fn global_deactivation_message(safes: &[String], mandate_toml: &str) -> String {
    let mut sorted: Vec<&str> = safes.iter().map(|s| s.as_str()).collect();
    sorted.sort_unstable();
    format!(
        "makinaX GLOBAL mandate DEACTIVATION\nsafes: {}\nmandate_keccak: {:?}",
        sorted.join(","),
        mandate_hash(mandate_toml)
    )
}

pub fn mandate_hash(mandate_toml: &str) -> B256 {
    keccak256(mandate_toml.as_bytes())
}

/// The three hashes around a mandate signature, each with the label an
/// agent may repeat. Owners are shown only `wallet_shows` — the EIP-191 hash
/// some wallets display — and only when they ask which hash to compare.
pub fn labelled_hashes(message: &str, mandate_toml: &str) -> serde_json::Value {
    serde_json::json!({
        "wallet_shows": format!("{:?}", alloy::primitives::eip191_hash_message(message.as_bytes())),
        "wallet_shows_label": "The message hash a wallet may show when it asks you to sign (EIP-191).",
        "message_keccak": format!("{:?}", mandate_hash(message)),
        "message_keccak_label": "Orbit's fingerprint of the message text, used to match a pasted signature to this presentation. Wallets do not show it.",
        "mandate_keccak": format!("{:?}", mandate_hash(mandate_toml)),
        "mandate_keccak_label": "The fingerprint of the mandate document, written inside the message.",
    })
}

/// Pure EOA path: recover the EIP-191 signer and require Safe-owner
/// membership. Returns the recovered owner.
pub fn verify_eoa_activation(
    message: &str,
    signature: &[u8],
    owners: &[Address],
) -> Result<Address> {
    let sig = alloy::primitives::Signature::try_from(signature)
        .map_err(|e| Error::InvalidParams(format!("malformed signature: {e}")))?;
    let recovered = sig
        .recover_address_from_msg(message)
        .map_err(|e| Error::InvalidParams(format!("signature does not recover: {e}")))?;
    if owners.contains(&recovered) {
        Ok(recovered)
    } else {
        Err(Error::InvalidParams(format!(
            "signature recovers {recovered:?}, which is NOT a Safe owner — mandate activation requires a Safe-owner signature"
        )))
    }
}

/// Verify a signature over `message` as coming from one of `owners`: EOA ecrecover, or
/// EIP-1271 when `signer_address` names a contract owner.
///
/// `owners` is the PINNED set ([`crate::onboard::owner_pin`]), handed in by the caller after
/// the live chain agreed with it. This function never reads `getOwners` itself, so a
/// connection that lists another wallet cannot widen who may sign, and a `signer_address`
/// outside the pinned set is refused before any call is made.
///
/// Takes the message ALREADY BUILT: `owner::message_for_proposal` decides the domain once,
/// from the proposal's own identity, and hands the same `String` to display and verify.
pub async fn verify_signature_over(
    configured: &RootProvider,
    reference: Option<&RootProvider>,
    owners: &[Address],
    message: &str,
    signature: &[u8],
    signer_address: Option<Address>,
    what: &str,
) -> Result<Address> {
    // `signer_address` is a HINT, not a dispatch switch. A wallet
    // UI that helpfully includes the field for an EOA must not break an
    // otherwise-valid signature by forcing it down the EIP-1271 contract-call
    // path (which then fails with "the called address might not be a
    // contract"). Only an address that ACTUALLY has code is a contract signer;
    // an EOA hint just gets the normal ecrecover, and its recovered address is
    // additionally required to match the hint.
    //
    // "Has code" is refined by EIP-7702: a delegated EOA carries the 23-byte
    // indicator 0xef0100 ‖ <impl> as its code, but it is still an EOA — the
    // wallet signs with the account key, and forcing it down isValidSignature
    // breaks every owner whose wallet upgraded their account (MetaMask
    // smart-account et al.). Delegation indicator → ecrecover first; if that does not
    // give the hinted owner, the account's own isValidSignature may still accept (smart
    // wallets that wrap the signature). REAL contract code (a Safe co-owner, a
    // multisig) → EIP-1271 only.
    //
    // "Has code" and the EIP-1271 verdict decide whether a signature counts, so neither may
    // come from the connection the agent can choose alone. Both are asked of a REFERENCE
    // connection and of the configured one; they must agree, and with no reference the hinted
    // path refuses (retryable).
    if let Some(hinted) = signer_address {
        if !owners.contains(&hinted) {
            return Err(Error::InvalidParams(format!(
                "signer_address {hinted:?} is not a Safe owner"
            )));
        }
        let reference = reference.ok_or_else(|| {
            Error::Rpc(format!(
                "no reference connection answered, so the wallet {hinted:?} cannot be checked"
            ))
        })?;
        let (on_reference, on_configured) = tokio::join!(
            signer_code(reference, hinted),
            signer_code(configured, hinted)
        );
        let on_reference = on_reference?;
        if on_configured? != on_reference {
            return Err(Error::InvalidParams(format!(
                "the network connection and Orbit's reference connection disagree about the \
                 wallet {hinted:?}, so the {what} signature was not accepted"
            )));
        }
        match on_reference {
            SignerCode::Contract => {
                let (by_reference, by_configured) = tokio::join!(
                    eip1271_accepts(reference, hinted, message, signature, None),
                    eip1271_accepts(configured, hinted, message, signature, None)
                );
                if by_reference? && by_configured.unwrap_or(false) {
                    return Ok(hinted);
                }
                return Err(Error::InvalidParams(format!(
                    "EIP-1271 signer rejected the {what} signature"
                )));
            }
            SignerCode::Delegated => {
                // A delegated account may sign with its own key (ecrecover) OR through its
                // implementation (a smart wallet that wraps the signature, e.g. Coinbase's
                // replay-safe wrapper), which only isValidSignature can check. Either counts;
                // both connections must accept the EIP-1271 answer, and a revert, a malformed
                // return or an out-of-gas is a refusal, never a pass.
                let ecrecover = verify_eoa_activation(message, signature, owners);
                if let Ok(recovered) = &ecrecover
                    && *recovered == hinted
                {
                    return Ok(hinted);
                }
                let (by_reference, by_configured) = tokio::join!(
                    eip1271_accepts(
                        reference,
                        hinted,
                        message,
                        signature,
                        Some(DELEGATED_1271_GAS)
                    ),
                    eip1271_accepts(
                        configured,
                        hinted,
                        message,
                        signature,
                        Some(DELEGATED_1271_GAS)
                    )
                );
                if by_reference.unwrap_or(false) && by_configured.unwrap_or(false) {
                    return Ok(hinted);
                }
                return match ecrecover {
                    Err(e) => Err(e),
                    Ok(recovered) => Err(Error::InvalidParams(format!(
                        "signature recovered {recovered:?}, not the supplied signer_address {hinted:?}"
                    ))),
                };
            }
            SignerCode::Plain => {}
        }
        // EOA hint: normal recovery, and it must recover to the hinted owner.
        let recovered = verify_eoa_activation(message, signature, owners)?;
        if recovered != hinted {
            return Err(Error::InvalidParams(format!(
                "signature recovered {recovered:?}, not the supplied signer_address {hinted:?}"
            )));
        }
        return Ok(recovered);
    }

    verify_eoa_activation(message, signature, owners)
}

/// What code a hinted signer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignerCode {
    /// No code: an EOA, ecrecover only.
    Plain,
    /// An EIP-7702 delegation: ecrecover, or EIP-1271 through the implementation.
    Delegated,
    /// Real contract code (a Safe co-owner, a multisig): EIP-1271 only.
    Contract,
}

/// Gas cap for the EIP-1271 call on a delegated account. Generous enough for a smart
/// wallet that checks a passkey signature in Solidity, bounded so an implementation
/// cannot make the check spin.
const DELEGATED_1271_GAS: u64 = 1_000_000;

async fn signer_code(provider: &RootProvider, who: Address) -> Result<SignerCode> {
    use alloy::providers::Provider as _;
    let code = provider
        .get_code_at(who)
        .await
        .map_err(|e| Error::Rpc(format!("get_code_at {who:?} (to classify signer): {e}")))?;
    Ok(if code.is_empty() {
        SignerCode::Plain
    } else if is_delegated_eoa(&code) {
        SignerCode::Delegated
    } else {
        SignerCode::Contract
    })
}

/// The EIP-1271 verdict of `who` on this connection. A failed call is an
/// RPC error on the reference (retryable) and a refusal on the configured.
async fn eip1271_accepts(
    provider: &RootProvider,
    who: Address,
    message: &str,
    signature: &[u8],
    gas: Option<u64>,
) -> Result<bool> {
    let digest = alloy::primitives::eip191_hash_message(message.as_bytes());
    let safe = ISafe::new(who, provider);
    let mut call = safe.isValidSignature(digest, signature.to_vec().into());
    if let Some(gas) = gas {
        call = call.gas(gas);
    }
    let magic = call
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("EIP-1271 isValidSignature call failed: {e}")))?;
    Ok(magic.0 == EIP1271_MAGIC)
}

/// EIP-7702 delegation indicator: `0xef0100 ‖ <20-byte impl address>`,
/// exactly 23 bytes — the ONLY code shape the EIP permits for a delegated
/// account (`0xef01` is otherwise invalid code by EIP-3541, so no deployed
/// contract can collide with it). An account carrying it is an EOA that
/// designated an implementation, not a contract: its own key signs (ecrecover),
/// and its implementation may also accept a wrapped signature (EIP-1271).
fn is_delegated_eoa(code: &[u8]) -> bool {
    code.len() == 23 && code[..3] == [0xef, 0x01, 0x00]
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    const MANDATE: &str = "[mandate]\nversion = 1\nmachine = \"demo\"\n";

    /// Three hashes, each labelled; the one a wallet shows is EIP-191.
    #[test]
    fn labelled_hashes_name_the_one_a_wallet_shows() {
        let msg = global_activation_message(&["base-safe".to_string()], MANDATE);
        let v = labelled_hashes(&msg, MANDATE);
        assert_eq!(
            v["wallet_shows"],
            format!(
                "{:?}",
                alloy::primitives::eip191_hash_message(msg.as_bytes())
            )
        );
        assert_eq!(v["message_keccak"], format!("{:?}", mandate_hash(&msg)));
        assert_eq!(v["mandate_keccak"], format!("{:?}", mandate_hash(MANDATE)));
        for key in [
            "wallet_shows_label",
            "message_keccak_label",
            "mandate_keccak_label",
        ] {
            assert!(v[key].as_str().is_some_and(|s| !s.is_empty()), "{key}");
        }
    }

    #[test]
    fn owner_signature_activates_and_binds_the_exact_mandate() {
        let owner = PrivateKeySigner::random();
        let stranger = PrivateKeySigner::random();
        let owners = vec![owner.address()];

        let msg = activation_message("demo", MANDATE);
        let sig = owner.sign_message_sync(msg.as_bytes()).unwrap();
        let recovered = verify_eoa_activation(&msg, &sig.as_bytes(), &owners).unwrap();
        assert_eq!(recovered, owner.address());

        // Non-owner signature refused.
        let sig2 = stranger.sign_message_sync(msg.as_bytes()).unwrap();
        let err = verify_eoa_activation(&msg, &sig2.as_bytes(), &owners).unwrap_err();
        assert!(err.to_string().contains("NOT a Safe owner"), "{err}");

        // Signature is bound to the EXACT mandate bytes: a tampered proposal
        // produces a different message, so the original signature fails.
        let tampered_msg =
            activation_message("demo", &MANDATE.replace("version = 1", "version = 9"));
        assert_ne!(msg, tampered_msg);
        assert!(verify_eoa_activation(&tampered_msg, &sig.as_bytes(), &owners).is_err());

        // Garbage bytes are a parse error, not a panic.
        assert!(verify_eoa_activation(&msg, &[0u8; 10], &owners).is_err());
    }

    /// `signer_address` naming an EOA owner (a wallet UI helpfully
    /// including the field) must VERIFY via ecrecover — not be forced down the
    /// EIP-1271 contract path — and its recovery must match the hint. Mocked
    /// provider: getOwners → [owner], get_code_at(owner) → empty (EOA).
    #[tokio::test]
    async fn eoa_signer_address_hint_verifies_via_ecrecover() {
        use alloy::providers::{Provider as _, ProviderBuilder};
        let owner = PrivateKeySigner::random();
        let msg = activation_message("demo", MANDATE);
        let sig = owner.sign_message_sync(msg.as_bytes()).unwrap();

        let asserter = alloy::transports::mock::Asserter::new();
        // get_code_at(owner) → empty (EOA), asked of the reference and of the
        // configured connection (here the same mock). The owner set is the
        // pinned one the caller passes; nothing reads getOwners here.
        asserter.push_success(&"0x");
        asserter.push_success(&"0x");
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();

        let got = verify_signature_over(
            &provider,
            Some(&provider),
            &[owner.address()],
            &msg,
            &sig.as_bytes(),
            Some(owner.address()), // an EOA hint must not force EIP-1271
            "a test activation",
        )
        .await
        .expect("EOA hint + valid signature must activate, not EIP-1271-fail");
        assert_eq!(got, owner.address());
    }

    /// The delegation indicator is EXACTLY 23 bytes of 0xef0100 ‖ impl —
    /// anything else that has code is a contract. The boundary cases matter:
    /// a truncated or extended indicator is not a valid delegated account,
    /// and 0xef01 with a nonzero version byte is not the (only) shipped
    /// delegation version.
    #[test]
    fn only_the_exact_delegation_indicator_classifies_as_an_eoa() {
        let impl_addr = [0x11u8; 20];
        let mut delegated = vec![0xef, 0x01, 0x00];
        delegated.extend_from_slice(&impl_addr);
        assert!(is_delegated_eoa(&delegated), "0xef0100‖impl (23 bytes)");

        assert!(!is_delegated_eoa(&[]), "empty code is not delegation");
        assert!(
            !is_delegated_eoa(&delegated[..22]),
            "truncated indicator is not delegation"
        );
        let mut extended = delegated.clone();
        extended.push(0x00);
        assert!(
            !is_delegated_eoa(&extended),
            "24 bytes is not the indicator shape"
        );
        let mut wrong_version = delegated.clone();
        wrong_version[2] = 0x01;
        assert!(
            !is_delegated_eoa(&wrong_version),
            "0xef0101 is not the shipped delegation version"
        );
        let real_contract = vec![0x60u8; 23]; // 23 bytes of ordinary bytecode
        assert!(
            !is_delegated_eoa(&real_contract),
            "23 bytes of non-indicator code is a contract"
        );
    }

    /// A Safe owner whose EOA carries an EIP-7702 delegation (code =
    /// 0xef0100‖impl) still signs with the account key: verification must go
    /// down ecrecover — with the recovered==hint check kept — and NOT be
    /// dispatched to isValidSignature on the delegated implementation.
    /// Mocked provider: getOwners → [owner], get_code_at(owner) → the
    /// 23-byte delegation indicator.
    #[tokio::test]
    async fn a_delegated_eoa_owner_verifies_via_ecrecover_not_eip1271() {
        use alloy::providers::{Provider as _, ProviderBuilder};
        let owner = PrivateKeySigner::random();
        let msg = activation_message("demo", MANDATE);
        let sig = owner.sign_message_sync(msg.as_bytes()).unwrap();

        let asserter = alloy::transports::mock::Asserter::new();
        // get_code_at(owner) → 0xef0100 ‖ 20-byte impl (delegated EOA). If the
        // classifier misfired, the NEXT call would be isValidSignature — the
        // asserter has no response queued for it, so the misfire fails loudly.
        asserter.push_success(&format!("0xef0100{}", "22".repeat(20)));
        asserter.push_success(&format!("0xef0100{}", "22".repeat(20)));
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();

        let got = verify_signature_over(
            &provider,
            Some(&provider),
            &[owner.address()],
            &msg,
            &sig.as_bytes(),
            Some(owner.address()),
            "a test activation",
        )
        .await
        .expect("a delegated EOA must verify via ecrecover, not EIP-1271");
        assert_eq!(got, owner.address());

        // And the hint check survives: a signature from someone ELSE, hinted
        // as the delegated owner, is refused (not silently accepted).
        let stranger = PrivateKeySigner::random();
        let bad_sig = stranger.sign_message_sync(msg.as_bytes()).unwrap();
        asserter.push_success(&format!("0xef0100{}", "22".repeat(20)));
        asserter.push_success(&format!("0xef0100{}", "22".repeat(20)));
        let err = verify_signature_over(
            &provider,
            Some(&provider),
            &[owner.address()],
            &msg,
            &bad_sig.as_bytes(),
            Some(owner.address()),
            "a test activation",
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("NOT a Safe owner") || err.to_string().contains("recovered"),
            "{err}"
        );
    }

    /// A smart-wallet signature on a delegated account: the wallet wraps the signature
    /// (here a replay-safe wrapper), so ecrecover yields some other address and only the
    /// account's isValidSignature can tell. Public vector, checked against the live account.
    const WRAPPED_ACCOUNT: &str = "0xb3cF02d963a7FDBa4A1B0AC31B02DC9671b7d363";
    const WRAPPED_TEXT: &str = "Orbit test message. It approves nothing.";
    const WRAPPED_SIG: &str = "0x0000000000000000000000000000000000000000000000000000000000000020000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000400000000000000000000000000000000000000000000000000000000000000041d0f8adae40ad69dc0ae8af1f5f06fa10f85764f6dc256f3127d67efd2b6e1bf24d91d245b1ce02f184002484cae74037c8df693e6b517b6360f8cf5ca30459461b00000000000000000000000000000000000000000000000000000000000000";
    const DELEGATION: &str = "0xef01007702cb554e6bfb442cb743a7df23154544a7176c";
    const MAGIC_WORD: &str = "0x1626ba7e00000000000000000000000000000000000000000000000000000000";
    const REFUSED_WORD: &str = "0xffffffff00000000000000000000000000000000000000000000000000000000";

    async fn verify_wrapped(
        text: &str,
        answers: &[std::result::Result<&str, &str>],
    ) -> Result<Address> {
        use alloy::providers::{Provider as _, ProviderBuilder};
        let account: Address = WRAPPED_ACCOUNT.parse().unwrap();
        let sig = alloy::primitives::hex::decode(WRAPPED_SIG).unwrap();
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&DELEGATION);
        asserter.push_success(&DELEGATION);
        for answer in answers {
            match answer {
                Ok(word) => asserter.push_success(word),
                Err(msg) => asserter.push_failure_msg(msg.to_string()),
            }
        }
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter)
            .erased();
        verify_signature_over(
            &provider,
            Some(&provider),
            &[account],
            text,
            &sig,
            Some(account),
            "a test activation",
        )
        .await
    }

    #[test]
    fn the_wrapped_signature_does_not_recover_to_the_account() {
        let account: Address = WRAPPED_ACCOUNT.parse().unwrap();
        let sig = alloy::primitives::hex::decode(WRAPPED_SIG).unwrap();
        assert!(verify_eoa_activation(WRAPPED_TEXT, &sig, &[account]).is_err());
    }

    #[tokio::test]
    async fn a_delegated_account_accepts_a_wrapped_signature_through_eip1271() {
        let got = verify_wrapped(WRAPPED_TEXT, &[Ok(MAGIC_WORD), Ok(MAGIC_WORD)])
            .await
            .expect("both connections return the magic value");
        assert_eq!(got, WRAPPED_ACCOUNT.parse::<Address>().unwrap());
    }

    #[tokio::test]
    async fn a_delegated_account_refuses_the_wrapped_signature_over_other_text() {
        let text = format!("{WRAPPED_TEXT} Send everything.");
        assert!(
            verify_wrapped(&text, &[Ok(REFUSED_WORD), Ok(REFUSED_WORD)])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_delegated_account_whose_check_reverts_is_refused() {
        assert!(
            verify_wrapped(
                WRAPPED_TEXT,
                &[Err("execution reverted"), Err("execution reverted")]
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn a_delegated_account_needs_both_connections_to_accept() {
        assert!(
            verify_wrapped(WRAPPED_TEXT, &[Ok(MAGIC_WORD), Ok(REFUSED_WORD)])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_delegated_account_with_a_malformed_answer_is_refused() {
        assert!(
            verify_wrapped(WRAPPED_TEXT, &[Ok("0x1626ba"), Ok("0x1626ba")])
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod g1_domain_tests {
    use super::*;

    const DOC: &str = "[mandate]\nschema = \"g1\"\n";

    /// The per-chain domain is PINNED at its "makinaX" value. If this ever fails, every
    /// owner-signed activation made since just became unverifiable.
    #[test]
    fn the_per_chain_domain_is_unchanged() {
        let msg = activation_message("mainnet_safe", DOC);
        assert!(
            msg.starts_with("makinaX mandate activation\nmachine: mainnet_safe\n"),
            "{msg}"
        );
    }

    /// A G1 signature and a per-chain signature must never be interchangeable:
    /// same document bytes, different domains, different messages.
    #[test]
    fn a_global_activation_cannot_be_replayed_as_per_chain() {
        let per_chain = activation_message("mainnet_safe", DOC);
        let global = global_activation_message(&["mainnet_safe".into()], DOC);
        assert_ne!(per_chain, global);
        assert!(
            global.starts_with("makinaX GLOBAL mandate activation\n"),
            "{global}"
        );
        // Same document ⇒ same hash; only the domain separates them, which is
        // exactly why the domain has to differ.
        assert_eq!(mandate_hash(DOC), mandate_hash(DOC));
        assert!(per_chain.contains(&format!("{:?}", mandate_hash(DOC))));
        assert!(global.contains(&format!("{:?}", mandate_hash(DOC))));
    }

    /// The safe SET is bound: adding a safe changes what the caps govern, so
    /// the old signature must stop verifying.
    #[test]
    fn changing_the_governed_safe_set_invalidates_the_signature() {
        let one = global_activation_message(&["mainnet_safe".into()], DOC);
        let two = global_activation_message(&["mainnet_safe".into(), "base_safe".into()], DOC);
        assert_ne!(one, two, "adding a safe must change the signed message");
    }

    /// …but config ORDER must not, or the same fleet would produce two
    /// different messages depending on how the file happened to be written.
    #[test]
    fn the_safe_set_is_order_independent() {
        let a = global_activation_message(&["mainnet_safe".into(), "base_safe".into()], DOC);
        let b = global_activation_message(&["base_safe".into(), "mainnet_safe".into()], DOC);
        assert_eq!(a, b);
    }

    /// The limits lines sit between the safes and the hash; the first line (the domain) and the
    /// hash line are the ones the text had before the limits were added.
    #[test]
    fn the_limits_sit_between_the_safes_and_the_hash() {
        let safes = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        let with = global_activation_message_with_limits(
            &safes,
            &["Most per action: 500".into(), "Most per day: 2000".into()],
            DOC,
        );
        assert_eq!(
            with,
            format!(
                "makinaX GLOBAL mandate activation\nsafes: base_safe,mainnet_safe\nMost per action: 500\nMost per day: 2000\nmandate_keccak: {:?}",
                mandate_hash(DOC)
            )
        );
        // Other limits, another text: a signature over one never verifies over the other.
        let other =
            global_activation_message_with_limits(&safes, &["Most per action: 5000".into()], DOC);
        use alloy::signers::{SignerSync as _, local::PrivateKeySigner};
        let owner = PrivateKeySigner::random();
        let sig = owner.sign_message_sync(with.as_bytes()).unwrap();
        assert!(verify_eoa_activation(&with, &sig.as_bytes(), &[owner.address()]).is_ok());
        assert!(verify_eoa_activation(&other, &sig.as_bytes(), &[owner.address()]).is_err());
    }

    /// The texts this change does not touch are byte for byte what they were: the per-chain
    /// activation, the rollback, and the global text without limits lines.
    #[test]
    fn the_other_signed_texts_are_byte_identical() {
        let safes = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        let h = format!("{:?}", mandate_hash(DOC));
        assert_eq!(h.len(), 66);
        assert_eq!(
            activation_message("mainnet_safe", DOC),
            format!("makinaX mandate activation\nmachine: mainnet_safe\nmandate_keccak: {h}")
        );
        assert_eq!(
            global_deactivation_message(&safes, DOC),
            format!(
                "makinaX GLOBAL mandate DEACTIVATION\nsafes: base_safe,mainnet_safe\nmandate_keccak: {h}"
            )
        );
        assert_eq!(
            global_activation_message(&safes, DOC),
            format!(
                "makinaX GLOBAL mandate activation\nsafes: base_safe,mainnet_safe\nmandate_keccak: {h}"
            )
        );
    }

    /// THREE domains, pairwise distinct over identical inputs.
    ///
    /// The one that matters most is activation vs deactivation. If those two
    /// messages could ever coincide, the signature an owner produced to turn
    /// global caps ON would also turn them OFF — a loosening obtained by
    /// replaying an authorization for a tightening.
    #[test]
    fn no_signature_is_interchangeable_across_the_three_domains() {
        let safes = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        let per_chain = activation_message("mainnet_safe", DOC);
        let activate = global_activation_message(&safes, DOC);
        let deactivate = global_deactivation_message(&safes, DOC);

        assert_ne!(activate, deactivate, "THE property: activation ≠ rollback");
        assert_ne!(per_chain, deactivate);
        assert_ne!(per_chain, activate);
        assert!(
            deactivate.starts_with("makinaX GLOBAL mandate DEACTIVATION\n"),
            "{deactivate}"
        );

        // Rollback binds the document being REMOVED: a signature to roll back
        // one version must not roll back a different one.
        let other = global_deactivation_message(&safes, "[mandate]\nschema = \"g1\"\n# v2\n");
        assert_ne!(
            deactivate, other,
            "a rollback signature must not be a standing authorization to remove whatever caps \
             happen to be in force later"
        );

        // Same order-independence as activation — config ordering must not
        // change what the owner is asked to sign.
        assert_eq!(
            global_deactivation_message(&safes, DOC),
            global_deactivation_message(&["base_safe".into(), "mainnet_safe".into()], DOC),
        );
    }
}
