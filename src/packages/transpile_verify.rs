//! Stub: local re-transpile root verification.
//!
//! Not yet available: it needs the transpiler to be published under a usable
//! license. Until then Orbit records installed packages and cross-checks their
//! position_ids against the on-chain-rooted rootfile.

use crate::{Error, Result};

pub fn verify_root_against_composition(_machine: &str) -> Result<()> {
    Err(Error::Config(
        "local re-transpile root verification (K5) is not available yet — blocked on the transpiler license (M7)"
            .into(),
    ))
}
