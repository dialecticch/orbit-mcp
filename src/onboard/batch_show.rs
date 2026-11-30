//! Headless batch show-moment: one preimage, two derivations. The decoded
//! call list the user reads and the digest they sign both come from
//! [`BatchPreimage`]. [`fold`] is the same batch→SafeTx fold the proposal path
//! uses, so show and submit hash the same transaction.

use alloy::primitives::{Address, U256};

use super::propose::{SafeTx, safe_tx_hash};
use super::transfer as tr;

/// Everything the show-moment is about, serialized as the presentation's
/// preimage. `data` fields are hex strings so the preimage is stable JSON —
/// the digest and rendering both parse THIS, never the live batch again.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BatchPreimage {
    pub safe: Address,
    pub chain_id: u64,
    /// The Safe nonce this signature is for — part of the SafeTx hash, so a
    /// signature can never replay onto a later transaction.
    pub nonce: u64,
    /// The INNER calls, decoded — what the user is shown, one row each.
    pub calls: Vec<ShownCall>,
    /// Only the Core HYPE route builds a preimage that may carry native value; every other
    /// preimage refuses it at fold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub value_route: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ShownCall {
    pub to: Address,
    /// Full calldata, hex. Shown as selector + length; carried in full so
    /// the digest derives from what is shown, not a summary of it.
    pub data: String,
    /// Native value the call sends, in base units. Absent means zero.
    #[serde(default, skip_serializing_if = "value_is_zero")]
    pub value: U256,
}
fn value_is_zero(v: &U256) -> bool {
    v.is_zero()
}

/// The batch→SafeTx fold, shared with the propose path. A
/// single call carries its value on the SafeTx; MultiSend carries each
/// inner value in its packed encoding and the SafeTx sends none.
pub fn fold(calls: &[ShownCall]) -> Result<(Address, U256, Vec<u8>, u8), String> {
    fold_with(calls, false)
}

/// `allow_value` is true only for a preimage the Core HYPE route built; a
/// setup or checkout batch carrying value is refused here, not by equality.
pub fn fold_with(
    calls: &[ShownCall],
    allow_value: bool,
) -> Result<(Address, U256, Vec<u8>, u8), String> {
    if calls.is_empty() {
        return Err("the batch is empty — nothing to sign".into());
    }
    if !allow_value && let Some((i, c)) = calls.iter().enumerate().find(|(_, c)| !c.value.is_zero())
    {
        return Err(format!(
            "call {i} carries {} base units of native value, which this batch may not send",
            c.value
        ));
    }
    let mut inner: Vec<tr::InnerCall> = Vec::with_capacity(calls.len());
    for (i, c) in calls.iter().enumerate() {
        let data = alloy::primitives::hex::decode(c.data.trim_start_matches("0x"))
            .map_err(|e| format!("call {i}: data is not hex: {e}"))?;
        inner.push(tr::InnerCall {
            to: c.to,
            data,
            value: c.value,
        });
    }
    Ok(if inner.len() == 1 {
        (
            inner[0].to,
            inner[0].value,
            inner[0].data.clone(),
            tr::Operation::Call as u8,
        )
    } else {
        use alloy::sol_types::SolCall;
        let packed = tr::encode_multisend(&inner);
        let call = tr::multiSendCall {
            transactions: packed.into(),
        };
        (
            tr::MULTISEND_CALL_ONLY,
            U256::ZERO,
            call.abi_encode(),
            tr::BATCH_OPERATION as u8,
        )
    })
}

/// The SafeTx this preimage describes — zero gas fields, like every batch
/// Orbit proposes.
pub fn safe_tx(p: &BatchPreimage) -> Result<SafeTx, String> {
    let (to, value, data, operation) = fold_with(&p.calls, p.value_route)?;
    Ok(SafeTx {
        to,
        value,
        data: data.into(),
        operation,
        safeTxGas: U256::ZERO,
        baseGas: U256::ZERO,
        gasPrice: U256::ZERO,
        gasToken: Address::ZERO,
        refundReceiver: Address::ZERO,
        nonce: U256::from(p.nonce),
    })
}

/// The digest the user signs — the Safe's own SafeTx hash, from the preimage
/// and nothing else.
pub fn digest(p: &BatchPreimage) -> Result<alloy::primitives::B256, String> {
    Ok(safe_tx_hash(p.safe, p.chain_id, &safe_tx(p)?))
}

/// The call list the user reads — from the preimage and nothing else. Each
/// row: index, target, selector, byte length. The full calldata rides the
/// preimage (and therefore the digest); the row is how a human scans it, and
/// the addresses are complete because an ellipsis omits the part that
/// distinguishes.
pub fn render(p: &BatchPreimage) -> Vec<String> {
    p.calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let raw = c.data.trim_start_matches("0x");
            let selector = if raw.len() >= 8 { &raw[..8] } else { raw };
            let value = if c.value.is_zero() {
                String::new()
            } else {
                format!(", {} base units of native value", c.value)
            };
            format!(
                "{i}: call {} — selector 0x{selector}, {} bytes of calldata{value}",
                c.to.to_checksum(None),
                raw.len() / 2,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preimage() -> BatchPreimage {
        BatchPreimage {
            safe: Address::repeat_byte(0x11),
            chain_id: 8453,
            nonce: 7,
            calls: vec![
                ShownCall {
                    to: Address::repeat_byte(0x22),
                    data: "0xdeadbeef0001".into(),
                    value: U256::ZERO,
                },
                ShownCall {
                    to: Address::repeat_byte(0x33),
                    data: "0xfeedface".into(),
                    value: U256::ZERO,
                },
            ],
            value_route: false,
        }
    }

    /// Mutating one call moves the rendering line and the digest together, because both derive
    /// from the one preimage.
    #[test]
    fn mutating_one_call_moves_the_rendering_and_the_digest_together() {
        let a = preimage();
        let mut b = preimage();
        b.calls[1].data = "0xfeedfacf".into(); // one nibble

        let (ra, rb) = (render(&a), render(&b));
        assert_ne!(ra[1], rb[1], "the mutated call's row must move");
        assert_eq!(ra[0], rb[0], "the untouched call's row must not");
        assert_ne!(
            digest(&a).unwrap(),
            digest(&b).unwrap(),
            "and the digest moves with it"
        );
        // The same, other direction: nonce is part of the hash, so the same
        // calls at a different nonce are a different signature ask…
        let mut c = preimage();
        c.nonce = 8;
        assert_ne!(digest(&a).unwrap(), digest(&c).unwrap());
        // …though the rows read the same — the digest covers MORE than the
        // rows, never less.
        assert_eq!(render(&a), render(&c));
    }

    /// A generic preimage refuses native value at fold, so its digest never exists; only a
    /// route-built preimage folds it.
    #[test]
    fn value_is_refused_at_fold_unless_the_preimage_is_route_built() {
        let mut p = preimage();
        p.calls[0].value = U256::from(5);
        let why = digest(&p).unwrap_err();
        assert!(
            why.contains("native value") && why.contains("call 0"),
            "{why}"
        );
        assert!(fold(&p.calls).is_err());
        p.value_route = true;
        assert!(digest(&p).is_ok());
        let (_, value, _, _) = fold_with(&p.calls[..1], true).unwrap();
        assert_eq!(value, U256::from(5));
        let round: BatchPreimage =
            serde_json::from_str(&serde_json::to_string(&preimage()).unwrap()).unwrap();
        assert!(
            !round.value_route,
            "absent means false, as every stored preimage reads"
        );
    }

    /// One call passes through; many fold through the measured MultiSend —
    /// same shapes the propose path emits.
    #[test]
    fn the_fold_matches_the_propose_paths_shapes() {
        let single = BatchPreimage {
            calls: vec![preimage().calls[0].clone()],
            ..preimage()
        };
        let (to, _, _, op) = fold(&single.calls).unwrap();
        assert_eq!(to, single.calls[0].to);
        assert_eq!(op, tr::Operation::Call as u8);

        let (to, _, _, op) = fold(&preimage().calls).unwrap();
        assert_eq!(to, tr::MULTISEND_CALL_ONLY);
        assert_eq!(op, tr::BATCH_OPERATION as u8);

        assert!(fold(&[]).unwrap_err().contains("empty"));
    }

    /// The preimage round-trips as JSON — what the store carries is what the
    /// renderer and digest read back, byte-stable.
    #[test]
    fn the_preimage_round_trips() {
        let p = preimage();
        let bytes = serde_json::to_vec(&p).unwrap();
        let back: BatchPreimage = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, p);
        assert_eq!(digest(&back).unwrap(), digest(&p).unwrap());
    }
}

alloy::sol! {
    /// The minimal Safe surface the headless batch loop reads and, at
    /// threshold, executes through. Declared here beside the preimage so the
    /// loop's chain surface is one screenful.
    #[sol(rpc)]
    interface ISafeHeadless {
        function getOwners() external view returns (address[] memory);
        function getThreshold() external view returns (uint256);
        function nonce() external view returns (uint256);
        function execTransaction(
            address to,
            uint256 value,
            bytes calldata data,
            uint8 operation,
            uint256 safeTxGas,
            uint256 baseGas,
            uint256 gasPrice,
            address gasToken,
            address payable refundReceiver,
            bytes memory signatures
        ) external payable returns (bool);
    }
}
