//! Circle's attestation service ("Iris"). The client lives in `makinax::ext::fetch` and is
//! re-exported here; this module binds an attested message to this product's recorded burn
//! ([`super::PendingBridge`], via [`super::metadata::verify_pending_message`]).

pub use makinax::ext::fetch::{
    EXPECTED_ATTESTATION_S, fetch_attestation_matching, interpret_matching,
};
pub use makinax::ext::{Attestation, IRIS_BASE_URL, fetch_attestation};

use alloy::primitives::B256;

/// Choose the unique message bound to this recorded burn (see
/// `makinax::ext::fetch::interpret_matching`).
pub fn interpret_for_pending(
    status: u16,
    body: &str,
    pending: &super::PendingBridge,
) -> Attestation {
    interpret_matching(status, body, |message| {
        super::metadata::verify_pending_message(pending, message).is_ok()
    })
}

/// Ask Iris about one recorded burn, once.
pub async fn fetch_for_pending(
    base_url: &str,
    source_domain: u32,
    tx_hash: B256,
    pending: &super::PendingBridge,
) -> Attestation {
    fetch_attestation_matching(base_url, source_domain, tx_hash, |message| {
        super::metadata::verify_pending_message(pending, message).is_ok()
    })
    .await
}
