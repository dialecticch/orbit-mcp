//! The instruction library, builder, proofs and root check live in makinax
//! and are re-exported here from `makinax::ext`, so every
//! `crate::instructions::…` path keeps compiling unchanged.
//!
//! What stays in the product:
//! - `library`: the product's `InstructionLibrary`, a thin newtype over
//!   makinax's that adds the loader's refusal of rejected compose artifacts,
//!   the product's own wording for an unsupported `github:` source, and the
//!   `Rootedness` truth fact (which only this module may affirm);
//! - `verify`: the `RootOnChain` truth fact and `root_on_chain`;
//! - `builder::build_instruction` and `verify::fetch_onchain_root`, returning
//!   this crate's `Error` so every call site keeps its types and text;
//! - `direction` (depends on `packages::provenance`), `operational` (gas
//!   top-up, ERC20 and Hyperliquid deposit shapes, and NAV membership: product
//!   concerns makinax excludes) and `feed_required_tokens` (feed logic).

#[cfg(test)]
pub(crate) mod cooldown_fixture;
pub mod direction;
pub mod operational;

pub use library::{Action, ActionKind, ActionParam, InstructionLibrary};

pub mod proofs {
    //! makinax's proofs, unchanged.
    pub use makinax::ext::{ProofBundle, check_root, proof_for};
}

pub mod library {
    //! The product's instruction library: makinax's, plus the product's
    //! loader refusals and the `Rootedness` fact.

    use std::path::Path;

    pub use makinax::ext::{Action, ActionKind, ActionParam};

    use crate::{
        error::{Error, Result},
        settings::RootfileSource,
    };

    /// makinax's [`makinax::ext::InstructionLibrary`], loaded through
    /// the product's refusals. Its whole API is restated as inherent methods
    /// (so paths like `InstructionLibrary::root` keep working, and `get` and
    /// `paired_accounting` keep returning this crate's `Error`); `Deref`
    /// hands the makinax library to makinax functions such as
    /// `proofs::proof_for`.
    pub struct InstructionLibrary(makinax::ext::InstructionLibrary);

    impl std::ops::Deref for InstructionLibrary {
        type Target = makinax::ext::InstructionLibrary;
        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    crate::produced_fact!(
        /// Does this safe have a real instruction whitelist? Only
        /// [`InstructionLibrary::rootedness`] can affirm it, so no surface can
        /// answer "is it rooted" with its own notion of what a placeholder is.
        Rootedness,
        absent = "rootedness was never derived for this safe"
    );

    impl InstructionLibrary {
        /// Load a rootfile from the given source and build the merkle tree.
        pub async fn load(src: &RootfileSource) -> Result<Self> {
            match src {
                RootfileSource::Local(p) => refuse_rejected_artifact(p)?,
                RootfileSource::Github(g) => {
                    return Err(Error::Rootfile(format!(
                        "github: rootfile sources not yet supported in Phase 1 (got `{}`); use `local:` for now",
                        g
                    )));
                }
            }
            Ok(Self(makinax::ext::InstructionLibrary::load(src).await?))
        }

        /// The library an unrooted safe carries: valid, and permitting nothing.
        ///
        /// It lets tools such as `compose_root`, which produces the rootfile,
        /// look a library up for a safe that has none yet.
        pub fn empty(source_label: impl Into<String>) -> Self {
            Self(makinax::ext::InstructionLibrary::empty(source_label))
        }

        /// Is this safe rooted, as a fact only this module can affirm?
        ///
        /// A missing library is `Known(false)` and not `unknown`: "there is no
        /// library for this safe" is a determined answer, and the state a newly
        /// provisioned Safe is genuinely in.
        pub fn rootedness(lib: Option<&Self>) -> Rootedness {
            Rootedness(crate::truth::Tri::Known(
                lib.is_some_and(|l| !l.is_placeholder()),
            ))
        }

        /// Is this the stand-in for a safe with no rootfile?
        pub fn is_placeholder(&self) -> bool {
            self.0.is_placeholder()
        }

        pub fn root(&self) -> alloy::primitives::B256 {
            self.0.root()
        }

        pub fn source_label(&self) -> &str {
            self.0.source_label()
        }

        pub fn count(&self) -> usize {
            self.0.count()
        }

        pub fn iter(&self) -> impl Iterator<Item = &Action> {
            self.0.iter()
        }

        /// Every position with an ACCOUNTING instruction in this root, the
        /// positions the module can value — the coverage set the curator data
        /// feed is expected to serve (data-feed spec v1 §7.3). Not every
        /// position the root governs: see [`Self::rooted_position_ids`].
        pub fn position_ids(&self) -> Vec<String> {
            self.0.position_ids()
        }

        /// Every position any instruction in this root names, of any kind
        /// (decimal strings, sorted, once each).
        ///
        /// A root can govern a position through non-accounting instructions
        /// alone (a perps root holds only harvest instructions), so "is this
        /// position in the root" is answered here, and "can the module value
        /// it" by [`Self::position_ids`].
        pub fn rooted_position_ids(&self) -> Vec<String> {
            let ids: std::collections::BTreeSet<String> = self
                .0
                .iter()
                .map(|a| a.instruction.position_id.to_string())
                .collect();
            ids.into_iter().collect()
        }

        pub fn get(&self, qualified_name: &str) -> Result<&Action> {
            Ok(self.0.get(qualified_name)?)
        }

        pub fn paired_accounting(&self, position_id_decimal: &str) -> Result<&Action> {
            Ok(self.0.paired_accounting(position_id_decimal)?)
        }
    }

    /// Marks a composed rootfile whose proof failed. The loader refuses it, so
    /// a rejected root can never be activated by pointing config at it.
    pub const REJECTED_ROOTFILE_MARKER: &str = ".rejected.";

    fn refuse_rejected_artifact(p: &Path) -> Result<()> {
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.contains(REJECTED_ROOTFILE_MARKER))
        {
            return Err(Error::Rootfile(format!(
                "REFUSED to load {}: this artifact is a composition whose on-fork proof FAILED. The \
                 file records a root Orbit rejected — the reason is in its header comment. Re-run \
                 compose_root and point config at the artifact it produces on success.",
                p.display()
            )));
        }
        Ok(())
    }

    #[cfg(test)]
    mod rejected_artifact_tests {
        use super::*;

        /// A rejected composition artifact is refused by the loader.
        #[tokio::test]
        async fn a_rejected_composition_artifact_is_refused_by_the_loader() {
            let dir = tempfile::tempdir().unwrap();
            // Identical content under both names: the refusal is about the name.
            let good = dir.path().join("m-123.rootfile.toml");
            let bad = dir.path().join("m-123.rejected.toml");
            let body = std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/base_rootfile.toml"
            ))
            .unwrap();
            std::fs::write(&good, &body).unwrap();
            std::fs::write(&bad, &body).unwrap();

            let loaded = InstructionLibrary::load(&RootfileSource::Local(good)).await;
            assert!(
                loaded.is_ok(),
                "the promoted name still loads: {:?}",
                loaded.err()
            );

            let refused = InstructionLibrary::load(&RootfileSource::Local(bad.clone())).await;
            let err = refused
                .err()
                .expect("a rejected artifact must NOT load")
                .to_string();
            assert!(err.contains("REFUSED"), "{err}");
            assert!(
                err.contains("proof FAILED"),
                "the reason must be stated: {err}"
            );
            assert_eq!(
                err,
                format!(
                    "rootfile: REFUSED to load {}: this artifact is a composition whose on-fork \
                     proof FAILED. The file records a root Orbit rejected — the reason is in its \
                     header comment. Re-run compose_root and point config at the artifact it \
                     produces on success.",
                    bad.display()
                )
            );
        }

        // The guard that no other product file reaches makinax's loader lives in
        // `tests/import_boundary.rs` (`no_product_code_bypasses_the_wrapper_loader`).

        /// The product's own wording for a `github:` source; makinax's is neutral.
        #[tokio::test]
        async fn a_github_source_keeps_the_product_wording() {
            let err = InstructionLibrary::load(&RootfileSource::Github("o/r/f.toml".into()))
                .await
                .err()
                .expect("refused")
                .to_string();
            assert_eq!(
                err,
                "rootfile: github: rootfile sources not yet supported in Phase 1 (got `o/r/f.toml`); use `local:` for now"
            );
        }

        /// The restated lookups return this crate's errors with the same text.
        #[tokio::test]
        async fn lookups_keep_their_errors_and_text() {
            let lib = InstructionLibrary::load(&RootfileSource::Local(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/base_rootfile.toml"
                )
                .into(),
            ))
            .await
            .unwrap();
            match lib.get("nope.nope") {
                Err(Error::UnknownAction(n)) => assert_eq!(n, "nope.nope"),
                other => panic!(
                    "expected UnknownAction, got {:?}",
                    other.map(|a| &a.qualified_name)
                ),
            }
            let e = lib.paired_accounting("7").expect_err("absent").to_string();
            assert_eq!(e, "rootfile: no accounting instruction for position_id 7");
            assert!(InstructionLibrary::rootedness(Some(&lib)).is_true());
            assert!(
                !InstructionLibrary::rootedness(Some(&InstructionLibrary::empty("x"))).is_true()
            );
            assert!(!InstructionLibrary::rootedness(None).is_true());
        }
    }
}

pub mod verify {
    //! makinax's root check, plus the product's `RootOnChain` fact.

    use alloy::{
        network::Ethereum,
        primitives::{Address, B256},
        providers::Provider,
    };

    pub use makinax::ext::instructions::matches;

    /// Reads `allowedInstrRoot()` from the on-chain module.
    ///
    /// A module that does not exist yet permits nothing, so a failed root read
    /// is root zero only when a successful code read finds no code at the
    /// address. When the module has code, the root read keeps its error; when
    /// the code read fails, that error is the answer, so a lost connection is
    /// said as one. Unreadable is never turned into "nothing allowed".
    pub async fn fetch_onchain_root<P: Provider<Ethereum>>(
        provider: &P,
        module: Address,
    ) -> crate::error::Result<B256> {
        match makinax::ext::instructions::fetch_onchain_root(provider, module).await {
            Ok(root) => Ok(root),
            Err(e) => match provider.get_code_at(module).await {
                Ok(code) if code.is_empty() => Ok(B256::ZERO),
                Ok(_) => Err(e.into()),
                Err(unread) => Err(crate::error::Error::Rpc(code_unread(&unread))),
            },
        }
    }

    /// The root read failed, and so did the read of whether the module exists.
    fn code_unread(e: &impl std::fmt::Display) -> String {
        format!("allowedInstrRoot: could not read whether the module exists: {e}")
    }

    /// [`fetch_onchain_root`] at a block (`None` = latest). The same rule
    /// applies, with the code read at the same height.
    pub async fn root_at<P: Provider<Ethereum>>(
        provider: &P,
        module: Address,
        block: Option<u64>,
    ) -> Result<B256, String> {
        let contract = crate::chain::module::IMakinaXModule::new(module, provider);
        let call = contract.allowedInstrRoot();
        let call = match block {
            Some(b) => call.block(b.into()),
            None => call,
        };
        match call.call().await {
            Ok(root) => Ok(root),
            Err(e) => {
                let code = provider.get_code_at(module);
                let code = match block {
                    Some(b) => code.block_id(b.into()),
                    None => code,
                };
                match code.await {
                    Ok(code) if code.is_empty() => Ok(B256::ZERO),
                    Ok(_) => Err(e.to_string()),
                    Err(unread) => Err(code_unread(&unread)),
                }
            }
        }
    }

    crate::produced_fact!(
        /// Does the module enforce the root we loaded? Only [`root_on_chain`] can
        /// affirm it, so the onboarding surface cannot re-derive the comparison
        /// with its own zero-handling — which is the whole reason [`matches`] was
        /// centralised in the first place.
        RootOnChain,
        absent = "the on-chain root was never compared against the loaded rootfile"
    );

    /// The canonical comparison, as a fact nobody else can mint.
    ///
    /// [`matches`] is public and stays public — plenty of callers legitimately need
    /// the boolean. What this adds is that the `StageFacts` FIELD cannot be filled
    /// from anything else, so a caller cannot quietly answer "is the root active"
    /// with a different comparison and have it look identical downstream.
    pub fn root_on_chain(loaded: B256, onchain: B256) -> RootOnChain {
        RootOnChain(crate::truth::Tri::Known(matches(loaded, onchain)))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use alloy::providers::{ProviderBuilder, mock::Asserter};

        #[test]
        fn root_on_chain_routes_through_the_zero_guarded_predicate() {
            let real = B256::repeat_byte(0xab);
            assert!(root_on_chain(real, real).is_true());
            assert!(!root_on_chain(B256::ZERO, B256::ZERO).is_true());
            assert!(!root_on_chain(real, B256::ZERO).is_true());
        }

        /// No code at the module's address (not created yet) is root zero; the
        /// code read must succeed and say so.
        #[tokio::test]
        async fn a_module_not_created_yet_permits_nothing() {
            let a = Asserter::new();
            a.push_success(&"0x");
            a.push_success(&"0x");
            let p = ProviderBuilder::new().connect_mocked_client(a);
            assert_eq!(
                fetch_onchain_root(&p, Address::ZERO).await.unwrap(),
                B256::ZERO
            );
        }

        /// The root read answers empty, as it does before the module exists, and the read of the
        /// module's code is lost: the answer is the lost connection, never "no data" (which would
        /// read as final) and never root zero.
        #[tokio::test]
        async fn a_lost_code_read_is_the_answer() {
            let lost = "HTTP error 429 with body: rate limited";
            let mocked = || {
                let a = Asserter::new();
                a.push_success(&"0x");
                a.push_failure_msg(lost);
                ProviderBuilder::new().connect_mocked_client(a)
            };
            let one = match fetch_onchain_root(&mocked(), Address::ZERO).await {
                Err(crate::error::Error::Rpc(m)) => m,
                other => panic!("expected Rpc, got {other:?}"),
            };
            let two = root_at(&mocked(), Address::ZERO, None).await.unwrap_err();
            let three = root_at(&mocked(), Address::ZERO, Some(7))
                .await
                .unwrap_err();
            for m in [one, two, three] {
                assert!(m.starts_with("allowedInstrRoot: "), "{m}");
                assert!(m.contains(lost), "{m}");
                assert!(!m.contains("returned no data"), "{m}");
            }
        }

        /// Both reads lost: still the lost connection.
        #[tokio::test]
        async fn two_lost_reads_are_a_lost_connection() {
            let mocked = || {
                let a = Asserter::new();
                a.push_failure_msg("request timed out");
                a.push_failure_msg("connection reset by peer");
                ProviderBuilder::new().connect_mocked_client(a)
            };
            match fetch_onchain_root(&mocked(), Address::ZERO).await {
                Err(crate::error::Error::Rpc(m)) => {
                    assert!(m.starts_with("allowedInstrRoot: "), "{m}");
                    assert!(m.contains("connection reset by peer"), "{m}");
                }
                other => panic!("expected Rpc, got {other:?}"),
            }
            let m = root_at(&mocked(), Address::ZERO, None).await.unwrap_err();
            assert!(m.contains("connection reset by peer"), "{m}");
        }

        /// A module that has code keeps the root read's own error.
        #[tokio::test]
        async fn a_module_with_code_keeps_the_root_reads_error() {
            let mocked = || {
                let a = Asserter::new();
                a.push_success(&"0x");
                a.push_success(&"0x6001");
                ProviderBuilder::new().connect_mocked_client(a)
            };
            match fetch_onchain_root(&mocked(), Address::ZERO).await {
                Err(crate::error::Error::Rpc(m)) => assert!(m.contains("returned no data"), "{m}"),
                other => panic!("expected Rpc, got {other:?}"),
            }
            let m = root_at(&mocked(), Address::ZERO, None).await.unwrap_err();
            assert!(m.contains("returned no data"), "{m}");
        }
    }
}

pub mod builder {
    //! makinax's builder, with `build_instruction` returning this crate's
    //! `Error` (and so the product's wording for a meta-type slot).

    pub use makinax::ext::instructions::{
        ParamMap, ParamValue, PreviewedInstruction, PreviewedRawInstruction,
    };

    use crate::chain::module::IMakinaXModule;

    /// Resolve a single action with runtime params into the on-chain Instruction struct.
    pub fn build_instruction(
        action: &super::Action,
        params: &ParamMap,
    ) -> crate::error::Result<IMakinaXModule::Instruction> {
        Ok(makinax::ext::instructions::build_instruction(
            action, params,
        )?)
    }

    #[cfg(test)]
    mod tests {
        /// Through the product's wrapper, an unknown param renders the product's wording.
        #[tokio::test]
        async fn an_unknown_param_keeps_the_product_wording() {
            let lib =
                super::super::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/fixtures/base_rootfile.toml"
                    )
                    .into(),
                ))
                .await
                .unwrap();
            let action = lib.iter().next().unwrap();
            let mut params = super::ParamMap::new();
            params.insert("bogus".into(), super::ParamValue::Num(1.0));
            let e = super::build_instruction(action, &params)
                .err()
                .expect("refused")
                .to_string();
            assert_eq!(
                e,
                format!(
                    "invalid params: action `{}` has no runtime param `bogus`; fixed values require a newly composed root",
                    action.qualified_name
                )
            );
        }
    }
}

/// The single home of "which tokens require a direct feed route", consumed by
/// `verify_setup` inference (`setup::requirements::derive`), the execute-time
/// preflight, migration requirements and export enrichment. Only
/// affected/underlying tokens qualify: instruction-valued position tokens
/// (aTokens, ERC-4626 shares, LP tokens) are valued through their accounting
/// instruction and never require direct routes by inference. Package-declared
/// `feed_route` requirements are a separate channel.
pub fn feed_required_tokens<'a>(
    actions: impl IntoIterator<Item = &'a Action>,
) -> std::collections::BTreeSet<alloy::primitives::Address> {
    makinax::ext::reads::root_tokens(actions, operational::measurement_tokens)
}

// Kept last as a one-line `#[cfg(test)] mod x;` so source scanners that strip test modules stay correct.
#[cfg(test)]
mod preview_tests;
