//! EIP-55 on the WIRE, for every body posted to the Safe transaction service.
//!
//! An alloy `Address` prints checksummed through `Display` but serializes **lowercase**
//! through serde. `DelegateSerializerV2` (and its multisig-tx sibling) require EIP-55 and
//! answer `"Address … is not checksumed"`. The read paths build queries with `format!` and so
//! use `Display`; the wire form is not visible in logs.
//!
//! ONE serializer, shared, applied to every `Address` field of every tx-service body.

use alloy::primitives::Address;

pub fn checksummed<S>(addr: &Address, s: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    s.serialize_str(&addr.to_checksum(None))
}

/// `None` stays `null` — the service distinguishes "no gas token" from the
/// zero address, and `proposal_for` maps `Address::ZERO` to `None` on
/// purpose. Serializing it as an address instead would change the request.
pub fn checksummed_opt<S>(addr: &Option<Address>, s: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match addr {
        Some(a) => checksummed(a, s),
        None => s.serialize_none(),
    }
}
