//! Exact Safe identity and conservative legacy migration for optional drafts.
use alloy::primitives::Address;
use rmcp::{ErrorData as McpError, schemars};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeatureStatusArgs {
    pub chain: String,
    /// Configured Safe name. Required when multiple Safes share this chain.
    pub safe: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct FeatureScope {
    pub chain: String,
    pub chain_id: u64,
    pub safe: Option<String>,
    pub safe_address: Option<Address>,
    pub module: Option<Address>,
    pub draft_scope: &'static str,
    pub draft_editable: bool,
    #[serde(skip)]
    legacy_unambiguous: bool,
}

pub(super) fn resolve(
    settings: &crate::settings::Settings,
    chain: &str,
    requested: Option<&str>,
) -> Result<FeatureScope, McpError> {
    let fail = |s: &str| McpError::invalid_params(s.to_string(), None);
    let network =
        crate::gas_top_up::feature_network(chain).ok_or_else(|| fail("Unknown feature chain"))?;
    let candidates: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, cfg)| {
            !cfg.safe.is_zero() && crate::chain::chain_id_for(&cfg.chain) == Some(network.chain_id)
        })
        .collect();
    let selected = match requested {
        Some(name) => Some(
            candidates
                .iter()
                .copied()
                .find(|(n, _)| n.as_str() == name)
                .ok_or_else(|| fail("Selected Safe is not configured on the requested chain"))?,
        ),
        None if candidates.len() > 1 => {
            return Err(fail(
                "Specify safe: more than one Safe is configured on this chain",
            ));
        }
        None => candidates.first().copied(),
    };
    Ok(FeatureScope {
        chain: network.key.into(),
        chain_id: network.chain_id,
        safe: selected.map(|(name, _)| name.clone()),
        safe_address: selected.map(|(_, cfg)| cfg.safe),
        module: selected.map(|(_, cfg)| cfg.module),
        draft_scope: if selected.is_some() { "safe" } else { "chain" },
        draft_editable: true,
        legacy_unambiguous: candidates
            .iter()
            .map(|(_, c)| c.safe)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == 1,
    })
}

/// Configured-Safe mutations require the identity and revision returned by GET.
/// Predeployment chain-only callers retain their existing revision contract.
pub(super) fn guard(
    scope: &FeatureScope,
    expected_safe: Option<Address>,
    expected_revision: Option<&str>,
    current_revision: &str,
) -> Result<(), McpError> {
    if expected_safe != scope.safe_address {
        return Err(fail(
            "Safe identity changed or expected_safe is missing; refresh the draft",
        ));
    }
    if (scope.safe_address.is_some() && expected_revision.is_none())
        || expected_revision.is_some_and(|r| r != current_revision)
    {
        return Err(fail(
            "Draft revision changed or expected_revision is missing; refresh the draft",
        ));
    }
    Ok(())
}
fn fail(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}
impl FeatureScope {
    pub(super) fn draft_origin(
        &self,
        state: &std::path::Path,
        family: &str,
    ) -> Result<&'static str, McpError> {
        let chain = crate::gas_top_up::canonical_chain(&self.chain).map_err(fail)?;
        let legacy = state.join(family).join(format!("{chain}.json"));
        let Some(safe) = self.safe_address else {
            return Ok("chain");
        };
        if legacy
            .with_extension("")
            .join(format!("{safe:x}.json"))
            .try_exists()
            .map_err(fail)?
        {
            return Ok("safe");
        }
        if legacy.try_exists().map_err(fail)? {
            return Ok(if self.can_inherit(state, family)? {
                "legacy_values_require_confirmation"
            } else {
                "legacy_unassigned"
            });
        }
        Ok("defaults")
    }
    fn claim_path(
        &self,
        state: &std::path::Path,
        family: &str,
    ) -> Result<std::path::PathBuf, McpError> {
        Ok(state.join(family).join(format!(
            "{}.legacy-owner.json",
            crate::gas_top_up::canonical_chain(&self.chain).map_err(fail)?
        )))
    }
    /// A null claim permanently leaves an ambiguous legacy draft unassigned.
    fn can_inherit(&self, state: &std::path::Path, family: &str) -> Result<bool, McpError> {
        match std::fs::read(self.claim_path(state, family)?) {
            Ok(raw) => {
                let owner: Option<Address> = serde_json::from_slice(&raw).map_err(fail)?;
                Ok(owner.is_some() && owner == self.safe_address)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(self.legacy_unambiguous),
            Err(e) => Err(fail(e)),
        }
    }
    fn claim(&self, state: &std::path::Path, family: &str) -> Result<(), McpError> {
        let path = self.claim_path(state, family)?;
        if !path.try_exists().map_err(fail)? {
            let owner = if self.legacy_unambiguous {
                self.safe_address
            } else {
                None
            };
            crate::perms::write_private(&path, &serde_json::to_vec(&owner).map_err(fail)?)
                .map_err(fail)?;
        }
        Ok(())
    }
    pub(super) fn gas_draft(
        &self,
        state: &std::path::Path,
    ) -> Result<crate::gas_top_up::GasTopUpDraft, McpError> {
        if let Some(safe) = self.safe_address
            && !crate::gas_top_up::scoped_exists(state, &self.chain, safe).map_err(fail)?
            && self.can_inherit(state, "gas-top-up-drafts")?
        {
            return crate::gas_top_up::inherit_legacy(state, &self.chain, safe).map_err(fail);
        }
        crate::gas_top_up::load_scoped(state, &self.chain, self.safe_address).map_err(fail)
    }
    pub(super) fn allowlist_draft(
        &self,
        state: &std::path::Path,
    ) -> Result<crate::erc20_allowlist::Erc20AllowlistDraft, McpError> {
        if let Some(safe) = self.safe_address
            && !crate::erc20_allowlist::scoped_exists(state, &self.chain, safe).map_err(fail)?
            && self.can_inherit(state, "erc20-allowlist-drafts")?
        {
            return crate::erc20_allowlist::inherit_legacy(state, &self.chain, safe).map_err(fail);
        }
        crate::erc20_allowlist::load_scoped(state, &self.chain, self.safe_address).map_err(fail)
    }
    // Caller holds the family draft lock and (in write builds) the send lock.
    pub(super) fn migrate_gas(&self, state: &std::path::Path) -> Result<(), McpError> {
        if let Some(safe) = self.safe_address
            && !crate::gas_top_up::scoped_exists(state, &self.chain, safe).map_err(fail)?
        {
            let draft = self.gas_draft(state)?;
            self.claim(state, "gas-top-up-drafts")?;
            crate::gas_top_up::persist_migration(state, &draft).map_err(fail)?;
        }
        Ok(())
    }
    pub(super) fn migrate_allowlist(&self, state: &std::path::Path) -> Result<(), McpError> {
        if let Some(safe) = self.safe_address
            && !crate::erc20_allowlist::scoped_exists(state, &self.chain, safe).map_err(fail)?
        {
            let draft = self.allowlist_draft(state)?;
            self.claim(state, "erc20-allowlist-drafts")?;
            crate::erc20_allowlist::persist_migration(state, &draft).map_err(fail)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::handler::server::wrapper::Parameters;

    fn body(result: rmcp::model::CallToolResult) -> serde_json::Value {
        result
            .content
            .iter()
            .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
            .unwrap()
    }

    #[tokio::test]
    async fn feature_status_is_bound_to_safe_with_separate_editable_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        {
            let mut settings = service.inner.settings.write().unwrap();
            let mut second = settings.machines["demo"].clone();
            second.safe = Address::repeat_byte(0x33);
            second.module = Address::repeat_byte(0x44);
            second.default_context = false;
            settings.machines.insert("second".into(), second);
        }
        let args = |safe: Option<&str>| FeatureStatusArgs {
            chain: "ethereum".into(),
            safe: safe.map(str::to_string),
        };
        assert!(
            service
                .get_gas_top_up(Parameters(args(None)))
                .await
                .is_err()
        );
        assert!(
            service
                .get_erc20_allowlist(Parameters(args(None)))
                .await
                .is_err()
        );
        assert!(
            service
                .get_gas_top_up(Parameters(args(Some("missing"))))
                .await
                .is_err()
        );
        assert!(
            service
                .get_erc20_allowlist(Parameters(FeatureStatusArgs {
                    chain: "base".into(),
                    safe: Some("demo".into())
                }))
                .await
                .is_err()
        );
        for value in [
            body(
                service
                    .get_gas_top_up(Parameters(args(Some("second"))))
                    .await
                    .unwrap(),
            ),
            body(
                service
                    .get_erc20_allowlist(Parameters(args(Some("second"))))
                    .await
                    .unwrap(),
            ),
        ] {
            assert_eq!(value["chain"], "mainnet");
            assert_eq!(value["scope"]["chain_id"], 1);
            assert_eq!(value["safe"], "second");
            assert_eq!(
                value["safe_address"],
                serde_json::json!(Address::repeat_byte(0x33))
            );
            assert_eq!(
                value["scope"]["module"],
                serde_json::json!(Address::repeat_byte(0x44))
            );
            assert_eq!(value["scope"]["draft_editable"], true);
            assert_eq!(value["scope"]["draft_scope"], "safe");
            assert_eq!(value["draft"]["safe_address"], value["safe_address"]);
            assert_eq!(value["package_status"], "not_installed");
        }
        // A legacy chain-only mutation must refuse before touching shared files.
        let before =
            serde_json::to_value(crate::gas_top_up::load(dir.path(), "mainnet").unwrap()).unwrap();
        assert!(
            service
                .skip_gas_top_up(Parameters(crate::tools::gas_tools::GasTopUpArgs {
                    chain: "mainnet".into(),
                    safe: None,
                    expected_safe: None,
                    expected_revision: None,
                }))
                .await
                .is_err()
        );
        assert_eq!(
            serde_json::to_value(crate::gas_top_up::load(dir.path(), "mainnet").unwrap()).unwrap(),
            before
        );
        let before =
            serde_json::to_value(crate::erc20_allowlist::load(dir.path(), "mainnet").unwrap())
                .unwrap();
        assert!(
            service
                .skip_erc20_allowlist(Parameters(crate::tools::erc20_tools::AllowlistArgs {
                    chain: "mainnet".into(),
                    safe: None,
                    expected_safe: None,
                    expected_revision: None,
                }))
                .await
                .is_err()
        );
        assert_eq!(
            serde_json::to_value(crate::erc20_allowlist::load(dir.path(), "mainnet").unwrap())
                .unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn feature_status_preserves_unknown_and_registry_failures() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let args = || FeatureStatusArgs {
            chain: "mainnet".into(),
            safe: Some("demo".into()),
        };
        let known = body(service.get_gas_top_up(Parameters(args())).await.unwrap());
        assert_eq!(known["scope"]["draft_editable"], true);
        assert!(!known["draft"].is_null());
        assert_eq!(known["active_permission"]["status"], "unknown");
        let registry = service.settings().registry_dir();
        std::fs::create_dir_all(&registry).unwrap();
        std::fs::write(registry.join("demo.json"), "{").unwrap();
        assert!(service.get_gas_top_up(Parameters(args())).await.is_err());
        assert!(
            service
                .get_erc20_allowlist(Parameters(args()))
                .await
                .is_err()
        );
        service.inner.settings.write().unwrap().machines.clear();
        let absent = body(
            service
                .get_gas_top_up(Parameters(FeatureStatusArgs {
                    chain: "mainnet".into(),
                    safe: None,
                }))
                .await
                .unwrap(),
        );
        assert_eq!(absent["package_status"], "unknown");
        assert!(absent["safe_address"].is_null());
    }
    fn args<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Parameters<T> {
        Parameters(serde_json::from_value(value).unwrap())
    }

    #[tokio::test]
    async fn scoped_drafts_migrate_values_once_and_require_new_confirmation() {
        use crate::{erc20_allowlist as erc20, gas_top_up as gas};
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let safe = service.settings().machines["demo"].safe;
        let op = Address::repeat_byte(0x11);
        let guardian = Address::repeat_byte(0x22);
        {
            let mut settings = service.inner.settings.write().unwrap();
            let cfg = settings.machines.get_mut("demo").unwrap();
            cfg.operator_address = Some(op);
            cfg.guardian_address = Some(guardian);
        }
        let mut values = gas::defaults("mainnet").unwrap();
        values.operator_amount = "0.0009".into();
        let legacy = gas::save(dir.path(), "mainnet", values.clone()).unwrap();
        let legacy = gas::confirm(
            dir.path(),
            "eth",
            &op.to_string(),
            &guardian.to_string(),
            &legacy.revision,
        )
        .unwrap();
        let entry = erc20::Erc20AllowlistEntry {
            token_address: Address::repeat_byte(0x44).to_checksum(None),
            recipient: Address::repeat_byte(0x55).to_checksum(None),
        };
        let old_erc20 = erc20::save(dir.path(), "eth", vec![entry.clone()]).unwrap();
        let old_erc20 = erc20::confirm(dir.path(), "eth", &old_erc20.revision).unwrap();
        let scope = resolve(&service.settings(), "ethereum", Some("demo")).unwrap();
        let draft = scope.gas_draft(dir.path()).unwrap();
        let transfer = scope.allowlist_draft(dir.path()).unwrap();
        assert_eq!(draft.values, legacy.values);
        assert_eq!(transfer.entries, old_erc20.entries);
        assert_ne!(draft.revision, legacy.revision);
        assert_ne!(transfer.revision, old_erc20.revision);
        assert!(draft.confirmed.is_none() && transfer.confirmed.is_none());
        // A read does not create migration or claim files.
        assert!(!gas::scoped_exists(dir.path(), "eth", safe).unwrap());
        assert!(!erc20::scoped_exists(dir.path(), "eth", safe).unwrap());
        assert!(
            !scope
                .claim_path(dir.path(), "gas-top-up-drafts")
                .unwrap()
                .exists()
        );
        // A scoped save migrates the legacy draft into this Safe's own.
        service
            .save_gas_top_up_draft(args(serde_json::json!({"chain":"ethereum","safe":"demo",
            "expected_safe":safe,"expected_revision":draft.revision,"values":draft.values})))
            .await
            .unwrap();
        let bound = gas::load_scoped(dir.path(), "eth", Some(safe)).unwrap();
        assert_eq!(bound.values.operator_amount, legacy.values.operator_amount);
        service
            .save_erc20_allowlist(args(serde_json::json!({"chain":"mainnet","safe":"demo",
            "expected_safe":safe,"expected_revision":transfer.revision,"entries":[entry]})))
            .await
            .unwrap();
        assert_eq!(
            erc20::load_scoped(dir.path(), "eth", Some(safe))
                .unwrap()
                .entries,
            old_erc20.entries
        );
        assert_eq!(gas::load(dir.path(), "eth").unwrap(), legacy);
        assert_eq!(erc20::load(dir.path(), "eth").unwrap(), old_erc20);
        // Replacing/removing the original config cannot give another Safe its legacy values.
        service
            .inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .safe = Address::repeat_byte(0x66);
        let replacement = resolve(&service.settings(), "eth", Some("demo")).unwrap();
        assert_eq!(
            replacement.gas_draft(dir.path()).unwrap().values,
            gas::defaults("eth").unwrap()
        );
        assert!(
            replacement
                .allowlist_draft(dir.path())
                .unwrap()
                .entries
                .is_empty()
        );
        // A stale UI retaining the old expected identity cannot mutate the replacement.
        assert!(
            service
                .skip_gas_top_up(args(serde_json::json!({"chain":"eth","safe":"demo",
            "expected_safe":safe,"expected_revision":draft.revision})))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn scoped_mutations_isolate_safes_refuse_stale_edits_and_keep_ambiguous_legacy() {
        use crate::{erc20_allowlist as erc20, gas_top_up as gas};
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let safe_a = service.settings().machines["demo"].safe;
        let safe_b = Address::repeat_byte(0x33);
        {
            let mut settings = service.inner.settings.write().unwrap();
            let mut second = settings.machines["demo"].clone();
            second.safe = safe_b;
            settings.machines.insert("second".into(), second);
        }
        let mut values = gas::defaults("eth").unwrap();
        values.operator_amount = "0.123".into();
        let legacy = gas::save(dir.path(), "eth", values).unwrap();
        let a = resolve(&service.settings(), "eth", Some("demo")).unwrap();
        let b = resolve(&service.settings(), "mainnet", Some("second")).unwrap();
        let before_a = a.gas_draft(dir.path()).unwrap();
        let before_b = b.gas_draft(dir.path()).unwrap();
        assert_ne!(before_a.revision, before_b.revision);
        assert_ne!(before_b.values, legacy.values);
        let mut values = before_b.values.clone();
        values.guardian_amount = "0.0001".into();
        let save = serde_json::json!({"chain":"eth","safe":"second","expected_safe":safe_b,
            "expected_revision":before_b.revision,"values":values});
        service
            .save_gas_top_up_draft(args(save.clone()))
            .await
            .unwrap();
        assert!(service.save_gas_top_up_draft(args(save)).await.is_err());
        assert_eq!(a.gas_draft(dir.path()).unwrap(), before_a);
        assert_eq!(gas::load(dir.path(), "eth").unwrap(), legacy);
        assert!(!gas::scoped_exists(dir.path(), "eth", safe_a).unwrap());
        let changed_b = b.gas_draft(dir.path()).unwrap();
        let skip = serde_json::json!({"chain":"eth","safe":"second","expected_safe":safe_b,
            "expected_revision":changed_b.revision});
        service.skip_gas_top_up(args(skip.clone())).await.unwrap();
        assert!(service.skip_gas_top_up(args(skip)).await.is_err());
        let skipped = b.gas_draft(dir.path()).unwrap();
        assert!(skipped.skipped && skipped.confirmed.is_none());
        assert_ne!(changed_b.revision, skipped.revision);
        let allow_b = b.allowlist_draft(dir.path()).unwrap();
        let entry = erc20::Erc20AllowlistEntry {
            token_address: Address::repeat_byte(0x44).to_checksum(None),
            recipient: Address::repeat_byte(0x55).to_checksum(None),
        };
        let save = serde_json::json!({"chain":"eth","safe":"second","expected_safe":safe_b,
            "expected_revision":allow_b.revision,"entries":[entry]});
        service
            .save_erc20_allowlist(args(save.clone()))
            .await
            .unwrap();
        assert!(service.save_erc20_allowlist(args(save)).await.is_err());
        assert!(a.allowlist_draft(dir.path()).unwrap().entries.is_empty());
        let current = b.allowlist_draft(dir.path()).unwrap();
        service
            .skip_erc20_allowlist(args(serde_json::json!({"chain":"eth","safe":"second",
            "expected_safe":safe_b,"expected_revision":current.revision})))
            .await
            .unwrap();
        assert!(b.allowlist_draft(dir.path()).unwrap().skipped);
        // An ambiguous migration claim stays unassigned even if only one config remains.
        service
            .inner
            .settings
            .write()
            .unwrap()
            .machines
            .remove("second");
        let a = resolve(&service.settings(), "eth", Some("demo")).unwrap();
        assert_eq!(
            a.gas_draft(dir.path()).unwrap().values,
            gas::defaults("eth").unwrap()
        );
    }

    #[test]
    fn scoped_storage_rejects_cross_safe_confirmation_and_tampered_scope() {
        use crate::{erc20_allowlist as erc20, gas_top_up as gas};
        let dir = tempfile::tempdir().unwrap();
        let a = Address::repeat_byte(1);
        let b = Address::repeat_byte(2);
        let op = Address::repeat_byte(3).to_string();
        let guardian = Address::repeat_byte(4).to_string();
        let ga = gas::load_scoped(dir.path(), "base", Some(a)).unwrap();
        assert!(
            gas::confirm_scoped(dir.path(), "base", &op, &guardian, &ga.revision, Some(b)).is_err()
        );
        let ga =
            gas::confirm_scoped(dir.path(), "base", &op, &guardian, &ga.revision, Some(a)).unwrap();
        let mut forged = ga.clone();
        forged.safe_address = Some(b);
        assert!(gas::require_confirmed(&forged, "base", &op, &guardian).is_err());
        let ea = erc20::load_scoped(dir.path(), "base", Some(a)).unwrap();
        assert!(erc20::confirm_scoped(dir.path(), "base", &ea.revision, Some(b)).is_err());
        let ea = erc20::confirm_scoped(dir.path(), "base", &ea.revision, Some(a)).unwrap();
        assert!(
            erc20::compose_positions(
                &ea,
                "base",
                "other",
                b,
                Address::repeat_byte(6),
                "unused",
                &Default::default()
            )
            .is_err()
        );
        for (family, data) in [
            ("gas-top-up-drafts", serde_json::to_vec(&ga).unwrap()),
            ("erc20-allowlist-drafts", serde_json::to_vec(&ea).unwrap()),
        ] {
            std::fs::write(
                dir.path()
                    .join(family)
                    .join("base")
                    .join(format!("{b:x}.json")),
                data,
            )
            .unwrap();
        }
        assert!(gas::load_scoped(dir.path(), "base", Some(b)).is_err());
        assert!(erc20::load_scoped(dir.path(), "base", Some(b)).is_err());
    }

    #[tokio::test]
    async fn installed_inventory_failure_is_scoped_and_not_an_empty_debt_inventory() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        assert!(
            service
                .installed_index(&service.settings())
                .unwrap()
                .is_empty()
        );
        let registry = service.settings().registry_dir();
        std::fs::create_dir_all(&registry).unwrap();
        std::fs::write(registry.join("demo.json"), "{").unwrap();
        let failure = service.installed_index(&service.settings()).unwrap_err();
        let data = failure.data.unwrap();
        assert_eq!(data["code"], "installed_inventory_unavailable");
        assert_eq!(data["safe"], "demo");
        assert_eq!(data["retryable"], true);
        #[cfg(feature = "write")]
        {
            let (known, unknown) = service.installed_debt_positions();
            assert!(known.is_empty());
            assert_eq!(unknown.len(), 1);
            assert!(unknown[0].error.contains("inventory"));
        }
    }
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn queued_scope_change_refuses_before_any_draft_is_written() {
        use std::{future::Future, task::Poll};
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let scope = resolve(&service.settings(), "mainnet", Some("demo")).unwrap();
        let draft = scope.gas_draft(dir.path()).unwrap();
        let pipeline = service.pipeline();
        let lock = pipeline.send_lock.lock().await;
        let mut pending = std::pin::pin!(service.skip_gas_top_up(args(serde_json::json!({
            "chain":"mainnet", "safe":"demo", "expected_safe":scope.safe_address,
            "expected_revision":draft.revision
        }))));
        std::future::poll_fn(|cx| {
            assert!(pending.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        let new_safe = Address::repeat_byte(0x77);
        service
            .inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .safe = new_safe;
        drop(lock);
        assert!(pending.await.is_err());
        assert!(
            !crate::gas_top_up::scoped_exists(dir.path(), "mainnet", scope.safe_address.unwrap())
                .unwrap()
        );
        assert!(!crate::gas_top_up::scoped_exists(dir.path(), "mainnet", new_safe).unwrap());
        assert!(
            !scope
                .claim_path(dir.path(), "gas-top-up-drafts")
                .unwrap()
                .exists()
        );
    }
}
