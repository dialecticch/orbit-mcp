//! The single pipeline for owner-destined transactions.
//!
//! Rule: a user never receives an owner tx Orbit hasn't proven executable. Every producer of Tx-Builder JSON / owner calldata
//! (migration batches, verify_setup/package-requirement fixes, onboarding batches) builds through this module: ordered call
//! list → fork-simulation as the Safe (write builds) → optional producer-supplied post-state assertions →
//! `{tx_builder_json, per-call summary, sim_verdict}`.
//!
//! `OwnerCall`, `TxBuilderBatch`, `TxEntry`, `ValueCall`, `build_batch`, `build_value_batch` and `single_call` live in
//! `makinax::ext::owner` and are re-exported below so `crate::owner_tx::X` call sites keep compiling. `TxBuilderBatch`'s fields
//! are private, so it can only be constructed there; the source-scan test below watches both source trees for that.
//!
//! `sim` is a root shadow of `makinax::ext::SafeForkSession` (the anvil fork session that proves a batch before delivery) and
//! keeps `SafeForkSession::acquire(&settings, &forks, chain, safe)` working at every call site.

pub use makinax::ext::owner::*;
pub use makinax::ext::{OwnerCall, TxBuilderBatch, TxEntry, build_batch};

#[cfg(feature = "write")]
pub mod sim;

/// Read-build verdict for artifacts that could not be simulated (no fork backend compiled in); write builds use
/// `sim::CallsOutcome`.
///
/// It names the remedy (install the read-write build), not just the limitation.
pub const NOT_SIMULATED_READONLY: &str = "NOT verified — this is the READ-ONLY build, which has no fork backend and cannot prove operability or execute anything. To operate a machine, install the read-write build (`brew install orbit-mcp`) and re-run; otherwise verify on-chain state manually after signing.";

#[cfg(test)]
mod tests {
    /// The architectural guard: no module other than `makinax::owner::batch` (the `TxBuilderBatch` constructor) may emit the
    /// Tx-Builder batch shape. Walks both source trees (this product's `src/` and the pinned `makinax` checkout's `src/`), since the
    /// constructor lives in the latter.
    #[test]
    fn no_module_emits_tx_builder_json_outside_owner_batch() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        // Per tree: the source root to walk, and the legitimate paths to exempt: the makinax constructor's own directory, plus (root
        // tree only) this file itself, which contains the marker strings as literals.
        let roots: [(std::path::PathBuf, Vec<std::path::PathBuf>); 3] = [
            (
                manifest_dir.join("src"),
                vec![
                    manifest_dir.join("src/owner_tx"),
                    manifest_dir.join("src/owner_tx.rs"),
                ],
            ),
            // makinax is a pinned git dependency; its sources are read from
            // cargo's checkout of that rev.
            (
                crate::dep_sources::makinax_src(),
                vec![crate::dep_sources::makinax_src().join("owner")],
            ),
            // The neutral server builds batches only through
            // makinax::owner::batch, so nothing in it is exempt.
            (crate::dep_sources::server_src(), vec![]),
        ];
        let mut offenders = Vec::new();
        for (src, legit) in &roots {
            let mut stack = vec![src.clone()];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        // The owner page bundle is generated frontend, not Rust.
                        if path.ends_with("owner/web") {
                            continue;
                        }
                        stack.push(path);
                        continue;
                    }
                    if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                        continue;
                    }
                    if legit.iter().any(|l| path.starts_with(l)) {
                        continue;
                    }
                    let body = std::fs::read_to_string(&path).unwrap_or_default();
                    // The discriminating markers of the Tx-Builder shape.
                    for marker in ["txBuilderVersion", "tx_builder_version", "\"1.16.5\""] {
                        if body.contains(marker) {
                            offenders.push(format!("{}: emits `{marker}`", path.display()));
                        }
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "Tx-Builder JSON may ONLY be produced by makinax::owner::batch (the universal \
             simulate-before-delivery rule):\n{}",
            offenders.join("\n")
        );
    }
}
