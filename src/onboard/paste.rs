//! Paste boundary for headless signatures: accept what listed tools emit,
//! refuse naming the defect. Safe `v + 4` encoding is Orbit's job
//! ([`to_safe_eth_sign`]), never the user's.

use alloy::primitives::{Address, B256};

/// A pasted signature, normalized: 65 bytes, v ∈ {27, 28}.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastedSig(pub [u8; 65]);

/// Parse what a human pasted, or refuse naming the defect.
pub fn parse_pasted_signature(raw: &str) -> Result<PastedSig, String> {
    let s = raw.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if s.is_empty() {
        return Err("the paste is empty — expected a 65-byte signature in hex".into());
    }
    let bytes = match alloy::hex::decode(s) {
        Ok(b) => b,
        Err(e) => {
            return Err(format!(
                "the paste is not hex ({e}) — expected the signature exactly as your signing \
                 tool printed it, a 130-character hex string (with or without 0x)"
            ));
        }
    };
    if bytes.len() != 65 {
        return Err(format!(
            "the paste decodes to {} bytes, not the 65 of an r‖s‖v signature — check that the \
             whole line was copied (cast and Orbit's signing page both give one unbroken hex string)",
            bytes.len()
        ));
    }
    let mut sig = [0u8; 65];
    sig.copy_from_slice(&bytes);
    sig[64] = match sig[64] {
        // The wallet/hardware family: recovery id bare.
        0 => 27,
        1 => 28,
        // The cast/Etherscan family: already Ethereum-shaped.
        27 | 28 => sig[64],
        v => {
            return Err(format!(
                "the signature's final byte (v) is {v}, which none of the supported tools emit \
                 — expected 27/28 (cast, Orbit's signing page) or 0/1 (some wallets and hardware). If this \
                 came from a Safe-app SIGNED MESSAGE it may be a contract signature, which this \
                 paste loop cannot verify — sign with an owner key instead"
            ));
        }
    };
    Ok(PastedSig(sig))
}

/// Recover the EIP-191 signer of a human-readable message (the mandate path: every listed tool
/// signs strings with the personal-message prefix).
pub fn recover_message_signer(message: &str, sig: &PastedSig) -> Result<Address, String> {
    let s = alloy::primitives::Signature::try_from(&sig.0[..])
        .map_err(|e| format!("the signature does not parse ({e})"))?;
    s.recover_address_from_msg(message)
        .map_err(|e| format!("the signature does not recover a signer ({e})"))
}

/// Recover the EIP-191 signer of a 32-byte digest signed as a personal message (the batch path:
/// `cast wallet sign 0x<hash>` and wallet `personal_sign` both hex-decode the 0x string and prefix
/// the 32 raw bytes; signing the 66-character hex string is a different, wrong reading).
pub fn recover_digest_signer(digest: B256, sig: &PastedSig) -> Result<Address, String> {
    let s = alloy::primitives::Signature::try_from(&sig.0[..])
        .map_err(|e| format!("the signature does not parse ({e})"))?;
    s.recover_address_from_msg(digest.as_slice())
        .map_err(|e| format!("the signature does not recover a signer ({e})"))
}

/// The Safe-side encoding of a paste-verified batch signature: `v + 4`, the contract's marker for
/// "eth_sign style" (hash the EIP-191 prefix in before ecrecover).
pub fn to_safe_eth_sign(sig: &PastedSig) -> [u8; 65] {
    let mut out = sig.0;
    out[64] += 4; // 27→31, 28→32 — parse guarantees the domain
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::signers::{Signer, local::PrivateKeySigner};

    /// One fixed key for every vector, so the expected signer is a constant
    /// the assertions can name.
    fn signer() -> PrivateKeySigner {
        // The canonical Anvil #0 key: a test vector, never a real wallet.
        "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
            .parse()
            .unwrap()
    }

    /// The cast / Etherscan family (0x-prefixed, v = 27/28) parses, recovers the signing key, and
    /// survives the paste-mangling a chat window applies (whitespace, case, dropped 0x).
    #[tokio::test]
    async fn the_cast_family_vector_recovers_through_every_paste_shape() {
        let s = signer();
        let msg = "makinaX mandate activation — vector";
        let sig = s.sign_message(msg.as_bytes()).await.unwrap();
        let hex = alloy::hex::encode(sig.as_bytes());
        assert!(
            matches!(sig.as_bytes()[64], 27 | 28),
            "alloy emits the Ethereum-shaped v this vector is about"
        );
        for paste in [
            format!("0x{hex}"),
            hex.clone(),
            format!("  0x{hex}  \n"),
            format!("0x{}", hex.to_uppercase()),
        ] {
            let parsed = parse_pasted_signature(&paste).expect("parses");
            let who = recover_message_signer(msg, &parsed).expect("recovers");
            assert_eq!(who, s.address(), "paste shape: {paste:?}");
        }
    }

    /// The wallet/hardware family (v = 0/1) folds to 27/28 and recovers the same signer.
    #[tokio::test]
    async fn the_bare_parity_family_folds_and_recovers() {
        let s = signer();
        let msg = "makinaX mandate activation — vector";
        let sig = s.sign_message(msg.as_bytes()).await.unwrap();
        let mut bytes = sig.as_bytes();
        bytes[64] -= 27; // re-emit as the 0/1 family
        let paste = format!("0x{}", alloy::hex::encode(bytes));
        let parsed = parse_pasted_signature(&paste).expect("parses");
        assert!(matches!(parsed.0[64], 27 | 28), "normalized to one shape");
        assert_eq!(recover_message_signer(msg, &parsed).unwrap(), s.address());
    }

    /// The batch path: `cast wallet sign 0x<hash>` hex-decodes and EIP-191-signs the 32 raw bytes.
    /// Signing the hex string must not recover the signer.
    #[tokio::test]
    async fn the_digest_vector_pins_the_raw_bytes_interpretation() {
        let s = signer();
        let digest = B256::repeat_byte(0x42);
        let over_bytes = s.sign_message(digest.as_slice()).await.unwrap();
        let parsed =
            parse_pasted_signature(&format!("0x{}", alloy::hex::encode(over_bytes.as_bytes())))
                .unwrap();
        assert_eq!(recover_digest_signer(digest, &parsed).unwrap(), s.address());

        // Signing the 66-char string recovers some address, but not the signer: the named-mismatch
        // refusal the caller then raises.
        let over_string = s
            .sign_message(format!("{digest}").as_bytes())
            .await
            .unwrap();
        let parsed2 =
            parse_pasted_signature(&format!("0x{}", alloy::hex::encode(over_string.as_bytes())))
                .unwrap();
        assert_ne!(
            recover_digest_signer(digest, &parsed2).unwrap(),
            s.address(),
            "the two readings must not collide, or the vector pins nothing"
        );
    }

    #[test]
    fn refusals_name_the_defect() {
        for (paste, needle) in [
            ("", "empty"),
            ("0xzz", "not hex"),
            ("0xabcd", "2 bytes, not the 65"),
            (
                // 65 bytes, v = 5 — outside both families.
                &format!("0x{}05", "11".repeat(64)),
                "final byte (v) is 5",
            ),
        ] {
            let e = parse_pasted_signature(paste).unwrap_err();
            assert!(e.contains(needle), "`{needle}` not in: {e}");
        }
    }

    /// The Safe encoding adjustment: 27 to 31, 28 to 32, nothing else touched.
    #[test]
    fn safe_eth_sign_adjusts_v_and_only_v() {
        let mut raw = [0x11u8; 65];
        raw[64] = 27;
        let adjusted = to_safe_eth_sign(&PastedSig(raw));
        assert_eq!(adjusted[64], 31);
        assert_eq!(&adjusted[..64], &raw[..64]);
    }
}
