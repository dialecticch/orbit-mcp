//! The facts behind the owner's Rules page, gathered from Orbit's own stores and
//! shaped in plain words by `owner::rules_read`. Read only.
use super::Service;
use crate::owner::rules_read as words;
use serde_json::{Value, json};

impl Service {
    /// The Rules page for the configured Safe `machine`.
    pub(crate) fn owner_rules(&self, machine: &str) -> Result<Value, String> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(machine)
            .filter(|c| !c.safe.is_zero())
            .ok_or("This Safe isn't set up yet.")?;
        let chain = crate::kit_chain::canonicalize(&cfg.chain);
        let chain_id = crate::chain::chain_id_for(&chain).ok_or("Unknown network")?;
        let state = settings.state_dir();
        let ctx = self.pipeline();
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let used: Vec<words::UsedPackage<'_>> = installed
            .iter()
            .map(|p| words::UsedPackage {
                name: &p.manifest.metadata.name,
                strategy_type: p.manifest.metadata.strategy_type.as_deref(),
            })
            .collect();
        let name_of = |id: &str| {
            installed
                .iter()
                .find(|p| p.package_id == id)
                .map(|p| p.manifest.metadata.name.clone())
                .unwrap_or_else(|| "a package".to_string())
        };
        let scope = crate::owner::checkout_drafts::Scope {
            safe: machine.to_string(),
            expected_safe: cfg.safe,
            expected_chain_id: chain_id,
            module: cfg.module,
        };
        let pending = match crate::owner::checkout_drafts::load(&ctx, &scope) {
            Ok(draft) => json!({
                "count": draft.items.len(),
                "lines": draft.items.iter().map(|i| words::pending_line(&i.intent, &name_of)).collect::<Vec<_>>(),
            }),
            Err(_) => json!({"count": null, "lines": []}),
        };
        let perp = crate::perp_markets::load(&state, cfg.safe).ok().flatten();
        let targets = self.owner_targets().list(machine).unwrap_or_default();
        Ok(json!({
            "safe": machine,
            "network": crate::kit_chain::display_name(&chain),
            "style": crate::onboard::layers::recorded_style_words(&state),
            "limits": crate::owner::agent_state::limits(&ctx),
            "wait_between_trades": words::wait_words(crate::setup::cooldowns::load(&state, chain_id)),
            "uses": words::uses(&used),
            "perp_markets": words::perp_words(perp.as_ref()),
            "transfer_destinations": {
                "enabled": settings.owner_targets.enabled,
                "labels": targets.iter().map(|t| t.label.clone()).collect::<Vec<_>>(),
            },
            "pending": pending,
        }))
    }
}

impl Service {
    /// The plan layout for the configured Safe `machine`: the
    /// layers a move to the next plan (or to the new layout) adds, from the
    /// pinned catalog, its recorded style and plan. Read only.
    pub(crate) async fn owner_plan_layout(&self, machine: &str) -> Result<Value, String> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(machine)
            .filter(|c| !c.safe.is_zero())
            .ok_or("This Safe isn't set up yet.")?;
        let chain = crate::kit_chain::canonicalize(&cfg.chain);
        let chain_id = crate::chain::chain_id_for(&chain).ok_or("Unknown network")?;
        let installed: Vec<String> = self
            .inner
            .packages
            .list(machine)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.package_id)
            .collect();
        let catalog = self
            .fetch_catalog(&settings)
            .await
            .map_err(|_| "The package list couldn't be read just now.".to_string())?;
        // Only pinned curators' packages are offered.
        let pinned: Vec<crate::packages::PackageManifest> = catalog
            .packages
            .into_iter()
            .filter(|m| {
                !catalog
                    .unpinned
                    .iter()
                    .any(|w| w.starts_with(&format!("{} ", m.package_id)))
            })
            .collect();
        // What counts is what the Safe's permissions carry (the persisted
        // caliber), not what is installed locally: a part installed by a move
        // that stopped halfway is still offered.
        let in_root = in_permissions(
            &installed,
            crate::compose::load_caliber(&settings.state_dir(), machine).as_ref(),
        );
        let recorded =
            crate::onboard::quick_setup::recorded_tier(&self.quick_setup_store(), &chain);
        // The plan shown is the plan paid for, from the layers' curators'
        // verified access for this Safe; the layer-based reading only when
        // billing can't be read.
        let layer_curators: Vec<String> = pinned
            .iter()
            .filter(|m| crate::onboard::layers::LAYERS.contains(&m.package_id.as_str()))
            .map(|m| m.curator.id.clone())
            .collect();
        let paid = self.paid_rank(machine, &layer_curators).await;
        let mut v = crate::onboard::layers::plan_layout_paid(
            paid,
            &in_root,
            recorded.as_deref(),
            crate::onboard::layers::recorded_style(&settings.state_dir()),
            &pinned,
            chain_id,
        );
        v["safe"] = json!(machine);
        // Parts already installed are marked, so a move installs only the
        // rest and still stages every part.
        mark_installed_adds(&mut v, &installed);
        Ok(v)
    }
}

impl Service {
    /// The plan the owner pays for on `machine`: the highest verified
    /// access rank any of `curators` reports for this Safe, as
    /// get_billing_status gives it (a passive read). None when it can't be
    /// read or nothing is verified.
    pub(crate) async fn paid_rank(&self, machine: &str, curators: &[String]) -> Option<usize> {
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            self.billing_status(
                super::BillingStatusArgs {
                    machine: Some(machine.to_string()),
                    refresh_index: Some(false),
                },
                false,
            ),
        )
        .await
        .ok()?
        .ok()?;
        let body: Value = read
            .content
            .first()
            .and_then(|c| c.as_text())
            .and_then(|t| serde_json::from_str(&t.text).ok())?;
        paid_rank_from(&body, curators)
    }
}

/// The highest verified access rank among `curators` in a billing
/// read. Unverified or other curators' entries don't count.
pub(crate) fn paid_rank_from(body: &Value, curators: &[String]) -> Option<usize> {
    body["curators"]
        .as_array()?
        .iter()
        .filter(|e| {
            e["curator"]
                .as_str()
                .is_some_and(|c| curators.iter().any(|x| x == c))
        })
        .filter(|e| e["package_access"]["status"] == "verified")
        .filter_map(|e| e["package_access"]["rank"].as_u64())
        .map(|r| r as usize)
        .max()
}

/// Marks each part a move adds with whether it is already installed. Reads
/// through `get_mut` only, so a null or missing `upgrade` / `layout_move` stays
/// exactly as it was.
pub(crate) fn mark_installed_adds(v: &mut Value, installed: &[String]) {
    for key in ["upgrade", "layout_move"] {
        let Some(adds) = v
            .get_mut(key)
            .and_then(|m| m.get_mut("adds"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for a in adds {
            let id = a
                .get("package_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(obj) = a.as_object_mut() {
                obj.insert("installed".into(), json!(installed.contains(&id)));
            }
        }
    }
}

#[cfg(test)]
#[path = "owner_rules_tests.rs"]
mod tests;

/// The installed packages the Safe's permissions carry (sources in
/// the persisted caliber). With no persisted caliber, every installed one.
pub(crate) fn in_permissions(
    installed: &[String],
    stored: Option<&crate::compose::StoredCaliber>,
) -> Vec<String> {
    let Some(stored) = stored else {
        return installed.to_vec();
    };
    let sources: std::collections::BTreeSet<&str> = stored
        .doc
        .positions
        .iter()
        .flat_map(|p| std::iter::once(&p.source).chain(p.also_from.iter()))
        .filter_map(|s| s.strip_prefix("package:"))
        .collect();
    installed
        .iter()
        .filter(|id| sources.contains(id.as_str()))
        .cloned()
        .collect()
}
