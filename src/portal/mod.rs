//! The remote portal, Orbit's side (DIA-5421; relay-protocol-v1 §4): a browser
//! the owner pairs by a one-time link can see a summary of this Orbit and
//! pause it, through the relay, end to end encrypted. View and pause only:
//! nothing that arrives through the relay can move money, approve, change a
//! rule or resume.
//!
//! - [`cpace`]: the password-authenticated key exchange (draft-21, ristretto255).
//! - [`keys`]: the key schedule, sealing and opening.
//! - [`pairing`]: pairing a browser by a one-time link.

pub mod cpace;
pub mod keys;
pub mod pairing;
pub mod pause;
pub mod snapshot;

/// HyperEVM: Orbit trades Hyperliquid for the Safe on this chain.
pub const HYPEREVM_CHAIN_ID: u64 = 999;
