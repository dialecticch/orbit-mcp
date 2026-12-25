pub use makinax::ext::chain::{
    RecentHeadError, clock_now_s, endpoint_is_local, head_floor_admits, head_is_recent,
    parse_chain_filter, recent_head, reset_head_floor,
};
pub use makinax::ext::{ProviderMode, RootProvider, chain_id_for};
pub use paced_providers::{Providers, provider_from_endpoints};

/// The contract bindings re-exported from `makinax::ext::bindings`.
pub mod module {
    pub use makinax::ext::bindings::{
        IAggregatorV3, IBridgeEncoder, IBridgeEncoderRegistry, IERC20, IERC4626, IMakinaXModule,
        IMultiSend, IOracleRegistry, ISafe,
    };
}

pub mod provider {
    pub use super::paced_providers::{Providers, provider_from_endpoints};
    pub use makinax::ext::chain::http_client;
    pub use makinax::ext::{ProviderMode, RootProvider};
}

/// makinax's providers, put at Orbit's shared per-endpoint pace ([`pacing`]). [`Providers`] asks one
/// connection of a list first for a plain read; [`provider_from_endpoints`] asks all of them. Same
/// receipt cadence, same errors; every request waits for its endpoint's slot, and a read the
/// endpoint answered "too many requests" is asked again.
mod paced_providers {
    use super::pacing;
    use makinax::ext::{ProviderMode, RootProvider};
    use std::{collections::HashMap, sync::Arc};

    /// One paced provider per configured chain, over makinax's own [`makinax::ext::Providers`].
    /// Cheap to clone.
    #[derive(Clone)]
    pub struct Providers {
        inner: makinax::ext::Providers,
        mainnet: Arc<HashMap<String, RootProvider>>,
    }

    impl Providers {
        /// Same as makinax's `from_endpoint_maps`, with every mainnet provider paced.
        pub async fn from_endpoint_maps(
            mainnet: impl Iterator<Item = (String, Vec<String>)>,
            dev: impl Iterator<Item = (String, Vec<String>)>,
        ) -> makinax::ext::Result<Self> {
            let mainnet: Vec<(String, Vec<String>)> = mainnet.collect();
            let inner =
                makinax::ext::Providers::from_endpoint_maps(mainnet.clone().into_iter(), dev)
                    .await?;
            let mut paced = HashMap::with_capacity(mainnet.len());
            for (chain, urls) in &mainnet {
                let raw = inner.get(chain)?;
                paced.insert(chain.clone(), pacing::one_first_provider(raw, urls));
            }
            Ok(Self {
                inner,
                mainnet: Arc::new(paced),
            })
        }

        /// The configured endpoints for a chain (primary first).
        pub fn endpoints(&self, chain: &str) -> Option<&[String]> {
            self.inner.endpoints(chain)
        }

        /// The paced mainnet provider for the chain. Reads always use this.
        pub fn get(&self, chain: &str) -> makinax::ext::Result<&RootProvider> {
            match self.mainnet.get(chain) {
                Some(p) => Ok(p),
                // makinax's own "not configured" error, word for word.
                None => self.inner.get(chain),
            }
        }

        /// The same providers, with `provider` answering the reads of `chain`.
        pub(crate) fn with_provider(&self, chain: &str, provider: RootProvider) -> Self {
            let mut mainnet = (*self.mainnet).clone();
            mainnet.insert(chain.to_string(), provider);
            Self {
                inner: self.inner.clone(),
                mainnet: Arc::new(mainnet),
            }
        }

        /// Raw RPC URL string for a given (chain, mode).
        pub fn url_for_mode(&self, chain: &str, mode: ProviderMode) -> makinax::ext::Result<&str> {
            self.inner.url_for_mode(chain, mode)
        }

        pub fn has_dev_rpc(&self, chain: &str) -> bool {
            self.inner.has_dev_rpc(chain)
        }

        /// makinax's own providers, for the makinax calls that take them (`simulate`). They are
        /// NOT paced: keep their use to those calls.
        pub fn makinax(&self) -> &makinax::ext::Providers {
            &self.inner
        }
    }

    /// makinax's `provider_from_endpoints` (same failover), paced.
    pub fn provider_from_endpoints(
        urls: &[String],
        label: &str,
    ) -> makinax::ext::Result<RootProvider> {
        let raw = makinax::ext::provider_from_endpoints(urls, label)?;
        Ok(pacing::pace_provider(&raw, urls))
    }
}

pub mod assets {
    pub use makinax::ext::chain::usdc_for;
}

pub mod hedge {
    pub use makinax::ext::chain::{CannotAnswer, cannot_answer_error};
}
pub mod block_tags;
pub mod module_factory;
pub mod pacing;
pub mod position_value;
pub mod read_cache;

/// The revert taxonomy. `decode_revert` and `decode_contract_error` wrap makinax's and restore this
/// product's `accounting_mandatory` remediation wording.
pub mod taxonomy {
    pub use makinax::ext::DecodedError;
    pub use makinax::ext::bindings::{IMakinaXErrors, IWeirollVMErrors};

    /// Matches on the exact neutral text makinax renders for `accounting_mandatory`, never on a
    /// substring.
    pub(crate) fn restore_product_wording(mut d: DecodedError) -> DecodedError {
        const NEUTRAL: &str = "Choose the matching accounting action. If it compiles to zero \
             commands, naming it is insufficient: obtain a corrected instruction set and \
             activate its new root. Keep WALLED mode enabled.";
        if d.code == "accounting_mandatory" && d.remediation.as_deref() == Some(NEUTRAL) {
            d.remediation = Some(
                "Choose the matching accounting action. If it compiles to zero commands, \
                 naming it is insufficient: obtain a corrected signed package and \
                 review/activate its new root. Keep WALLED mode enabled."
                    .to_string(),
            );
        }
        d
    }

    /// Module errors the deployed module raises that the pinned makinax error table does not list,
    /// by Solidity signature: `(signature, code, explanation, remediation)`.
    const MODULE_ERRORS_NOT_IN_MAKINAX: &[(&str, &str, &str, &str)] = &[(
        "OngoingCooldown()",
        "ongoing_cooldown",
        "The module's wait between guarded actions of this kind has not passed yet.",
        "Wait until the cooldown has passed, then simulate again.",
    )];

    /// Gives a revert makinax reported as `unknown` its code and words when its selector is one of
    /// the module's own errors.
    pub(crate) fn complete_module_error(mut d: DecodedError) -> DecodedError {
        if d.known || d.code != "unknown" {
            return d;
        }
        for (signature, code, explanation, remediation) in MODULE_ERRORS_NOT_IN_MAKINAX {
            let h = alloy::primitives::keccak256(signature.as_bytes());
            let selector = format!("0x{}", alloy::primitives::hex::encode(&h[..4]));
            if d.selector.eq_ignore_ascii_case(&selector) {
                d.code = (*code).to_string();
                d.explanation = (*explanation).to_string();
                d.remediation = Some((*remediation).to_string());
                d.known = true;
                break;
            }
        }
        d
    }

    /// Same signature as makinax's own `decode_revert`, with this product's wording applied.
    pub fn decode_revert(data: &[u8]) -> DecodedError {
        complete_module_error(restore_product_wording(makinax::ext::decode_revert(data)))
    }

    /// Same signature as makinax's own `decode_contract_error`, with this product's wording applied.
    /// It does not delegate to `decode_revert` above because makinax calls its own internal one.
    pub fn decode_contract_error(e: &alloy::contract::Error) -> DecodedError {
        complete_module_error(restore_product_wording(
            makinax::ext::decode_contract_error(e),
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use alloy::sol_types::SolError;

        /// The module's cooldown error decodes as itself.
        #[test]
        fn the_cooldown_selector_is_a_known_module_error() {
            let data = alloy::primitives::hex::decode("5c418636").unwrap();
            let d = decode_revert(&data);
            assert_eq!(d.code, "ongoing_cooldown");
            assert!(d.known);
            assert!(!d.explanation.contains("Unrecognized"));
            let h = alloy::primitives::keccak256("OngoingCooldown()");
            assert_eq!(
                d.selector,
                format!("0x{}", alloy::primitives::hex::encode(&h[..4]))
            );
            // A genuinely unknown selector stays unknown.
            let d = decode_revert(&alloy::primitives::hex::decode("deadbeef").unwrap());
            assert_eq!(d.code, "unknown");
            assert!(!d.known);
        }

        /// Pins the exact rendered text byte-for-byte.
        #[test]
        fn accounting_mandatory_restores_the_exact_signed_package_wording() {
            let data = makinax::ext::bindings::IMakinaXErrors::AccountingMandatory {}.abi_encode();
            let d = decode_revert(&data);
            assert_eq!(d.code, "accounting_mandatory");
            assert_eq!(
                d.remediation.as_deref(),
                Some(
                    "Choose the matching accounting action. If it compiles to zero commands, \
                     naming it is insufficient: obtain a corrected signed package and \
                     review/activate its new root. Keep WALLED mode enabled."
                )
            );
        }
    }
}

/// Root override of makinax's swapper registry: `range_note` wraps `Scan::range_note` and restores
/// this product's "or a package" wording. Everything else reaches callers through the glob
/// re-export.
pub mod swappers {
    pub use makinax::ext::swappers::*;

    /// Free function because `Scan::range_note` is an inherent method on a foreign type and cannot
    /// be shadowed. Wraps makinax's own method and patches only its trailing clause.
    pub fn range_note(scan: &Scan) -> String {
        const NEUTRAL_TAIL: &str = "or declared some other way)";
        const PRODUCT_TAIL: &str = "or a package)";
        let neutral = scan.range_note();
        match neutral.strip_suffix(NEUTRAL_TAIL) {
            Some(head) => format!("{head}{PRODUCT_TAIL}"),
            None => neutral,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Pins the exact rendered text byte-for-byte.
        #[test]
        fn range_note_restores_the_exact_package_wording() {
            let scan = Scan {
                entries: Vec::new(),
                scanned: vec![0, 1, 2],
                unreadable: Vec::new(),
            };
            assert_eq!(
                range_note(&scan),
                "read 3 of 3 swapperIds on-chain (0..=2, plus every id named by config or a package)"
            );
        }
    }
}

/// Builds [`Providers`] from this product's [`crate::settings::Settings`]. A trait because
/// `Providers` is foreign; it also adds the `dev_rpc_urls` section.
pub trait ProvidersExt: Sized {
    fn from_settings(
        s: &crate::settings::Settings,
    ) -> impl std::future::Future<Output = makinax::ext::Result<Self>> + Send;
}

impl ProvidersExt for Providers {
    async fn from_settings(s: &crate::settings::Settings) -> makinax::ext::Result<Self> {
        pacing::apply_settings(s);
        Self::from_endpoint_maps(
            s.rpc_urls.iter().map(|(c, e)| (c.clone(), e.list())),
            s.dev_rpc_urls
                .iter()
                .map(|(c, u)| (c.clone(), vec![u.clone()])),
        )
        .await
    }
}

/// Root override of makinax's signer module: `build_wallet`, `build_hash_signer`,
/// `resolve_keystore_passphrase` and `describe` shadow the glob re-export. They add this product's
/// passphrase-env scrub (`crate::secrets::PASSPHRASE_ENV_NAMES`) and its user-facing wording.
#[cfg(feature = "write")]
pub mod signer {
    pub use makinax::ext::signer::*;

    /// Restores this product's wording for the two `makinax::ext::Error::Config` texts that name
    /// its CLI. Matches on the exact neutral constant, never on a substring.
    fn restore_product_wording(e: makinax::ext::Error) -> makinax::ext::Error {
        match e {
            makinax::ext::Error::Config(msg)
                if msg == makinax::ext::signer::PRIVATE_KEY_REFUSED =>
            {
                makinax::ext::Error::Config(
                    "raw private_key signer is refused outside dev mode: keys in env vars are \
                     unencrypted and easily exfiltrated. Use `type = \"keystore\"` \
                     (`create_operator_keystore`, or `orbit-mcp keystore-create` in your own \
                     terminal) or GCP KMS. If this is a disposable \
                     dev/test key, start the server with `--dev`."
                        .into(),
                )
            }
            makinax::ext::Error::Config(msg)
                if msg == makinax::ext::signer::KEYSTORE_PASSPHRASE_UNAVAILABLE =>
            {
                makinax::ext::Error::Config(
                    "keystore passphrase unavailable: set `passphrase_file` (0600, the \
                     headless default — `orbit-mcp keystore-create` writes one), \
                     `passphrase_env`, or `keychain_service` (macOS desktop only)"
                        .into(),
                )
            }
            other => other,
        }
    }

    /// Same as makinax's `build_wallet`, but scrubs this product's configured signers' passphrase
    /// names from a macOS Keychain lookup's environment, with this product's refusal wording.
    pub async fn build_wallet(
        cfg: &crate::settings::SignerConfig,
        allow_private_key: bool,
    ) -> makinax::ext::Result<Option<alloy::network::EthereumWallet>> {
        makinax::ext::signer::build_wallet_scrubbing(
            cfg,
            allow_private_key,
            crate::secrets::PASSPHRASE_ENV_NAMES,
        )
        .await
        .map_err(restore_product_wording)
    }

    /// Same as [`build_wallet`], for the raw-hash signer.
    pub async fn build_hash_signer(
        cfg: &crate::settings::SignerConfig,
        allow_private_key: bool,
    ) -> makinax::ext::Result<Option<Box<dyn alloy::signers::Signer + Send + Sync>>> {
        makinax::ext::signer::build_hash_signer_scrubbing(
            cfg,
            allow_private_key,
            crate::secrets::PASSPHRASE_ENV_NAMES,
        )
        .await
        .map_err(restore_product_wording)
    }

    /// Same as makinax's `resolve_keystore_passphrase`, scrubbing this product's passphrase-env
    /// names and restoring its "unavailable" wording.
    pub fn resolve_keystore_passphrase(
        k: &crate::settings::KeystoreSignerConfig,
    ) -> makinax::ext::Result<String> {
        makinax::ext::signer::resolve_keystore_passphrase(k, crate::secrets::PASSPHRASE_ENV_NAMES)
            .map_err(restore_product_wording)
    }

    /// Same as makinax's `describe`, with this product's "keystore file does NOT exist" note.
    pub fn describe(cfg: &crate::settings::SignerConfig) -> makinax::ext::signer::SignerInfo {
        let mut info = makinax::ext::signer::describe(cfg);
        if let crate::settings::SignerConfig::Keystore(k) = cfg
            && !k.path.exists()
        {
            info.note = format!(
                "keystore file {} does NOT exist (create it with `create_operator_keystore`, or `orbit-mcp keystore-create` in your own terminal)",
                k.path.display()
            );
        }
        info
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// This product's passphrase-env names reach the keychain lookup's scrub.
        #[test]
        fn the_wrapper_scrubs_every_canonical_passphrase_name() {
            let cmd = makinax::ext::signer::keychain_lookup_command(
                "root-wrapper-test-service",
                crate::secrets::PASSPHRASE_ENV_NAMES,
                Some("THIS_CONFIGS_OWN_PASSPHRASE_ENV"),
            );
            let removed: Vec<&str> = cmd
                .get_envs()
                .filter(|(_, v)| v.is_none())
                .map(|(k, _)| k.to_str().unwrap())
                .collect();
            for name in crate::secrets::PASSPHRASE_ENV_NAMES {
                assert!(removed.contains(name), "{name} not scrubbed: {removed:?}");
            }
            assert!(removed.contains(&"THIS_CONFIGS_OWN_PASSPHRASE_ENV"));
        }

        /// `describe`'s keystore-not-found note reads exactly as expected.
        #[test]
        fn describe_restores_the_exact_keystore_not_found_note() {
            let path: std::path::PathBuf = "/tmp/definitely-does-not-exist-signer-test.json".into();
            let cfg =
                crate::settings::SignerConfig::Keystore(crate::settings::KeystoreSignerConfig {
                    path: path.clone(),
                    passphrase_file: None,
                    passphrase_env: None,
                    keychain_service: None,
                });
            let info = describe(&cfg);
            assert_eq!(
                info.note,
                format!(
                    "keystore file {} does NOT exist (create it with `create_operator_keystore`, or `orbit-mcp keystore-create` in your own terminal)",
                    path.display()
                )
            );
        }

        /// `resolve_keystore_passphrase`'s "unavailable" error reads exactly as expected.
        #[test]
        fn resolve_keystore_passphrase_restores_the_exact_unavailable_text() {
            let k = crate::settings::KeystoreSignerConfig {
                path: "/tmp/x.json".into(),
                passphrase_file: None,
                passphrase_env: None,
                keychain_service: None,
            };
            let err = resolve_keystore_passphrase(&k).unwrap_err();
            assert_eq!(
                err.to_string(),
                "config: keystore passphrase unavailable: set `passphrase_file` (0600, the headless default — `orbit-mcp keystore-create` writes one), `passphrase_env`, or `keychain_service` (macOS desktop only)"
            );
        }

        /// `build_wallet` restores the product's private-key refusal text.
        #[tokio::test]
        async fn build_wallet_restores_the_exact_private_key_refusal_text() {
            let cfg = crate::settings::SignerConfig::PrivateKey(
                crate::settings::PrivateKeySignerConfig {
                    env: "ROOT_WRAPPER_PK_REFUSAL_TEST".into(),
                },
            );
            let err = build_wallet(&cfg, false).await.unwrap_err();
            assert_eq!(
                err.to_string(),
                "config: raw private_key signer is refused outside dev mode: keys in env vars are unencrypted and easily exfiltrated. Use `type = \"keystore\"` (`create_operator_keystore`, or `orbit-mcp keystore-create` in your own terminal) or GCP KMS. If this is a disposable dev/test key, start the server with `--dev`."
            );
        }
    }
}

#[cfg(test)]
mod tests {
    /// `chain_id_for` resolves every chain this product recognizes.
    #[test]
    fn chain_id_for_resolves_every_chain_this_product_recognizes() {
        assert_eq!(super::chain_id_for("mainnet"), Some(1));
        assert_eq!(super::chain_id_for("base"), Some(8453));
        assert_eq!(super::chain_id_for("optimism"), Some(10));
        assert_eq!(super::chain_id_for("op"), Some(10), "the optimism alias");
        assert_eq!(super::chain_id_for("hyperevm"), Some(999));
        assert_eq!(super::chain_id_for("robinhood"), Some(4663));
    }

    #[test]
    fn parse_chain_filter_resolves_a_name_recognized_only_by_kit_chains_existing_safe_set() {
        assert_eq!(
            super::parse_chain_filter(&serde_json::json!("robinhood")).unwrap(),
            Some(4663)
        );
        assert_eq!(
            super::parse_chain_filter(&serde_json::json!("hyperevm")).unwrap(),
            Some(999)
        );
    }
}

/// Whether `s` is a transaction hash: `0x` and 64 hex digits, nothing else
/// (no surrounding space). The one check every module uses.
pub fn is_tx_hash(s: &str) -> bool {
    s.len() == 66 && s.starts_with("0x") && s.as_bytes()[2..].iter().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tx_hash_tests {
    #[test]
    fn only_0x_and_64_hex_digits_is_a_tx_hash() {
        let h = format!("0x{}", "aB".repeat(32));
        assert!(super::is_tx_hash(&h));
        assert!(!super::is_tx_hash(&h[..65]));
        assert!(!super::is_tx_hash(&format!(" {h}")));
        assert!(!super::is_tx_hash(&format!("0x{}", "g".repeat(64))));
        assert!(!super::is_tx_hash(&"ab".repeat(33)));
    }
}
