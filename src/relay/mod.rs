//! Orbit's side of the signature return (`sdd/security/relay-protocol-v1.md`,
//! section 1). `client`, `envelope`, `link`, `transport` and the test `fake`
//! are vendored from the orbit-relay client crate (relay-protocol-v1 §1.3):
//! open a mailbox with a pass, build the `&r=` link part, collect and decrypt
//! answers, write the receipt, delete. They log nothing, touch no files and
//! read no clock.
//!
//! [`returns`] is Orbit's own part: the 0600 store of pending returns in the
//! state dir, attaching `&r=` to a signing link, and collecting on wake.
//! An answer collected here is only a candidate: Orbit checks it exactly as
//! a pasted signature (O4) and uses the first valid one.
//!
//! [`orbit`] picks the relay and the curator key for passes. Passes are
//! minted on demand; when minting fails (passes off, key refused, no
//! network) the link goes out without `&r=` and the owner pastes.
//!
//! [`portal`] (vendored) addresses the remote portal's `code` and `inbox`
//! mailboxes (relay-protocol-v1 4.1a(c), 4.2): bytes only; `crate::portal`
//! seals and opens them.
//!
//! Provenance: the vendored files are copied from the orbit-relay client
//! at commit 0dcefa7 (module paths and `Nonce::from` aside; `client.rs` keeps
//! Orbit's `refused` list). The shared
//! vectors in `relay/tests/vectors.rs` catch drift; there is no automatic sync,
//! and the relay team says when the client changes.

pub mod client;
pub mod envelope;
/// In-memory relay and curator for tests. Not in release builds.
#[cfg(test)]
pub mod fake;
pub mod link;
pub mod orbit;
pub mod portal;
pub mod returns;
pub mod transport;

pub use client::{
    Answer, Client, Collected, Error, PassCache, PassGrant, PendingReturn, Receipt, open_answer,
};
pub use portal::{PageTokens, PortalKind, PortalMailbox, Read, Written};
pub use transport::{HttpRequest, HttpResponse, Method, Transport};

#[cfg(test)]
mod tests {
    mod flow;
    mod hardening;
    mod portal_vectors;
    mod vectors;
}
