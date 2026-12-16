//! Removing or updating a package from Pending changes.
//!
//! A removal takes out of the root every position that only the removed
//! packages govern (a position another package still governs stays). A removed
//! position that still holds any non-zero value is refused
//! (`positions_hold_value`) unless the owner confirmed that exact position; an
//! update that changes an existing position is refused (`positions_changed`)
//! unless the owner confirmed that position. A confirm is the list of position
//! ids the owner was shown, so a position that starts holding value, or a
//! change the owner never saw, is refused again with the full current list.
//! Checked at `update_checkout_draft` and again at `prepare_checkout`.

use super::Service;
#[cfg(test)]
use super::package_tools::InstalledLeaves;
pub(crate) use super::package_tools::{removal_needs_root_record, root_removal_set};
use crate::owner::checkout_drafts::{Intent, Scope};
use rmcp::ErrorData as McpError;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// One removed position that still holds value (or whose value Orbit could
/// not read), as the `positions_hold_value` refusal lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PositionWithValue {
    /// The Safe's name (machine key).
    pub safe: String,
    pub position_id: String,
    /// The position's plain name from the portfolio (its display or holding
    /// label), else "Position <id>"; never an instruction name.
    pub label: String,
    /// From the latest saved portfolio; any non-zero amount counts, no
    /// minimum. `"unknown"` when the value could not be read.
    pub value: String,
    /// The currency `value` is in (the row's own unit, else the accounting
    /// currency); null when the value is unknown.
    pub currency: Option<String>,
    pub package_ids: Vec<String>,
}

/// Which of `positions` may hold value, from the latest saved portfolio.
/// Any non-zero amount counts, no minimum, and when unsure the position
/// is listed: only a known, read zero (`state: "zero"`) lets a position
/// through. A position missing from the saved portfolio, one the portfolio
/// marks unknown (an accounting zero included), or a saved portfolio that is
/// absent, unreadable or stale (`fresh == false`), lists it as `"unknown"`.
pub(crate) fn holding_value(
    safe: &str,
    positions: &[(String, Vec<String>)],
    snapshot: Option<&crate::indexer::SnapshotRow>,
    fresh: bool,
) -> Vec<PositionWithValue> {
    let rows: Option<Vec<crate::portfolio::PositionEntry>> = snapshot
        .filter(|_| fresh)
        .and_then(|row| serde_json::from_str(&row.positions_json).ok());
    let rows: BTreeMap<&str, &crate::portfolio::PositionEntry> = rows
        .iter()
        .flatten()
        .map(|p| (p.position_id.as_str(), p))
        .collect();
    let plain = |id: &str| format!("Position {id}");
    positions
        .iter()
        .filter_map(|(position_id, package_ids)| {
            let (label, value, currency) = match rows.get(position_id.as_str()) {
                None => (plain(position_id), "unknown".to_string(), None),
                Some(p) => {
                    let label = p
                        .display
                        .display_label
                        .clone()
                        .or(p.display.holding_label.clone())
                        .filter(|l| !l.is_empty())
                        .unwrap_or_else(|| plain(position_id));
                    let evidence = p.display.holding_evidence.as_ref();
                    let nonzero = p.value.chars().any(|c| ('1'..='9').contains(&c))
                        || evidence.is_some_and(|e| e.state == "nonzero");
                    let read_zero = evidence.is_some_and(|e| e.state == "zero");
                    if nonzero {
                        let currency = p.unit.clone().or(snapshot.map(|s| s.nav_currency.clone()));
                        (label, p.value.clone(), currency)
                    } else if read_zero {
                        return None;
                    } else {
                        (label, "unknown".to_string(), None)
                    }
                }
            };
            Some(PositionWithValue {
                safe: safe.to_string(),
                position_id: position_id.clone(),
                label,
                value,
                currency,
                package_ids: package_ids.clone(),
            })
        })
        .collect()
}

/// Whether a saved portfolio can stand for the Safe now: within the refresh
/// window, with no execution since it was taken, and taken after every
/// package being removed was installed.
/// Whether a change removes a package or updates one (the changes
/// [`Service::check_package_removals`] checks).
pub(crate) fn removes_or_updates(intent: &Intent) -> bool {
    matches!(
        intent,
        Intent::PermissionRoot { remove_package_ids, update, .. }
            if remove_package_ids.as_ref().is_some_and(|r| !r.is_empty()) || *update == Some(true)
    )
}

pub(crate) fn snapshot_fresh(
    snapshot_unix: i64,
    now: i64,
    poll_interval_s: u64,
    executions_since: Option<u64>,
    newest_install_unix: i64,
) -> bool {
    now.saturating_sub(snapshot_unix) <= crate::portfolio::stale_after_s(poll_interval_s)
        && executions_since == Some(0)
        && snapshot_unix >= newest_install_unix
}

/// Whether the owner's confirmed list covers every current id. Extra ids in
/// the confirm are harmless.
pub(crate) fn covered<'a>(
    current: impl IntoIterator<Item = &'a String>,
    confirmed: Option<&Vec<String>>,
) -> bool {
    current
        .into_iter()
        .all(|id| confirmed.is_some_and(|c| c.contains(id)))
}

pub(crate) fn positions_hold_value(positions: Vec<PositionWithValue>) -> McpError {
    let n = positions.len();
    McpError::invalid_params(
        format!(
            "{n} of the positions this removes may still hold money. After this runs, your agent can't touch them, not even to exit. Close them first, or confirm you'll handle them yourself."
        ),
        Some(serde_json::json!({"code": "positions_hold_value", "positions": positions})),
    )
}

pub(crate) fn positions_changed(changed: &[(String, String)]) -> McpError {
    McpError::invalid_params(
        format!(
            "This update changes {} of your existing positions. Look at what changes and confirm to continue.",
            changed.len()
        ),
        Some(serde_json::json!({
            "code": "positions_changed",
            "changed": changed
                .iter()
                .map(|(position_id, what)| {
                    // Composition's hint names compose_root's parameter; this
                    // path takes confirm_changed_positions (below).
                    let what = what
                        .strip_suffix(crate::compose::CHANGED_HINT)
                        .unwrap_or(what);
                    serde_json::json!({"position_id": position_id, "what": what})
                })
                .collect::<Vec<_>>(),
            "confirm_with": {
                "parameter": "confirm_changed_positions",
                "position_ids": changed.iter().map(|(id, _)| id).collect::<Vec<_>>(),
            },
        })),
    )
}

/// Whether the owner confirmed every changed position, on an update item of
/// this checkout. Only update items count: a plain add keeps the outright
/// refusal. Checked inside composition, at the proof.
pub(crate) fn changes_confirmed(
    draft: &crate::owner::checkout_drafts::Draft,
    changed: &[(String, String)],
) -> bool {
    let mut confirmed: Vec<String> = Vec::new();
    for item in &draft.items {
        if let Intent::PermissionRoot {
            gas_top_up_revision: _,
            erc20_allowlist_revision: _,
            package_ids: _,
            perp_market_revision: _,
            module_cooldown_seconds: _,
            remove_package_ids: _,
            update: Some(true),
            confirm_positions_with_value: _,
            confirm_changed_positions: Some(list),
        } = &item.intent
        {
            confirmed.extend(list.iter().cloned());
        }
    }
    covered(changed.iter().map(|(id, _)| id), Some(&confirmed))
}

pub(crate) fn root_changed() -> McpError {
    McpError::invalid_params(
        "Your Safe's permissions changed while this was being prepared. Prepare the change again.",
        Some(serde_json::json!({"code": "root_changed"})),
    )
}

pub(crate) fn package_in_both_lists() -> McpError {
    McpError::invalid_params(
        crate::owner::checkout_drafts::PACKAGE_IN_BOTH_LISTS,
        Some(serde_json::json!({"code": "package_in_both_lists"})),
    )
}

/// A removal whose packages have no position in the Safe's permissions, with
/// nothing else in the change: there is nothing to sign, and Orbit never
/// composes it as a no-op.
pub(crate) fn removal_needs_no_signature() -> McpError {
    McpError::invalid_params(
        "None of these packages' positions are in your Safe's permissions, so there is nothing to sign. Remove the package from Orbit directly instead.",
        Some(serde_json::json!({"code": "removal_needs_no_signature", "next": "remove_package"})),
    )
}

/// The changed positions a composition refused over (`positions_changed`).
pub(crate) fn changed_in(e: &McpError) -> Option<Vec<(String, String)>> {
    let data = e.data.as_ref()?;
    if data["code"] != "positions_changed" {
        return None;
    }
    data["changed"]
        .as_array()?
        .iter()
        .map(|c| {
            Some((
                c["position_id"].as_str()?.to_string(),
                c["what"].as_str()?.to_string(),
            ))
        })
        .collect()
}

/// The per-position diff for one package update, from the root diff
/// composition returned. Positions are matched to the package by the sources
/// they were composed from (`package:<id>`).
pub(crate) fn package_update_diff(
    package_id: &str,
    root_diff: &serde_json::Value,
    from_version: Option<String>,
    to_version: Option<String>,
) -> serde_json::Value {
    let source = format!("package:{package_id}");
    let was_from = |id: &str| {
        root_diff["previous_sources"][id]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s == source.as_str()))
    };
    let ids = |key: &str| -> Vec<String> {
        root_diff[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .filter(|id| was_from(id))
            .map(str::to_owned)
            .collect()
    };
    let added: Vec<String> = root_diff["added"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|pair| pair[1] == source.as_str() || pair[1] == package_id)
        .filter_map(|pair| pair[0].as_str().map(str::to_owned))
        .collect();
    let changed: Vec<serde_json::Value> = root_diff["changed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["position_id"].as_str().is_some_and(&was_from))
        .cloned()
        .collect();
    serde_json::json!({
        "package_id": package_id,
        "from_version": from_version,
        "to_version": to_version,
        "added": added,
        "removed": ids("removed"),
        "kept": ids("kept"),
        "changed": changed,
    })
}

/// The installed-package refusal for a removal naming a package this Safe
/// doesn't have.
fn not_installed(id: &str) -> McpError {
    McpError::invalid_params(
        format!("`{id}` isn't installed on this Safe, so there is nothing to remove."),
        Some(serde_json::json!({"code": "package_not_installed", "package_id": id})),
    )
}

impl Service {
    /// The console's `remove_package`: the MCP tool exactly (same arguments,
    /// answer and refusals), plus an audit line naming the owner page as the
    /// surface.
    pub(crate) async fn remove_package_from_owner_page(
        &self,
        args: super::RemovePackageArgs,
    ) -> Result<rmcp::model::CallToolResult, McpError> {
        let package_id = args.package_id.clone();
        let (machine, _) = self.resolve_machine(args.machine.clone())?;
        let out = self
            .remove_package(rmcp::handler::server::wrapper::Parameters(args))
            .await?;
        self.audit_package_removed(&machine, &package_id, "owner_page");
        Ok(out)
    }

    fn audit_package_removed(&self, machine: &str, package_id: &str, surface: &str) {
        self.pipeline().audit.record(
            "remove_package",
            machine,
            "local",
            crate::safety::audit_log::AuditOutcome::PackageRemoved,
            &serde_json::json!({"by": "owner", "surface": surface, "package_id": package_id})
                .to_string(),
            None,
            None,
            None,
            None,
        );
    }

    /// Once a checkout that removes packages has run and its root is active,
    /// take those packages out of this Orbit (the local `remove_package`: no
    /// signature, nothing on-chain). Only the install this checkout removed (id,
    /// version and content as frozen in the review, `reviewed`) goes: a different
    /// install since is left alone, and one already gone is skipped.
    /// Returns the ids removed now.
    pub(crate) async fn finish_package_removals(
        &self,
        safe: &str,
        draft: &crate::owner::checkout_drafts::Draft,
        reviewed: &[crate::owner::checkout_review::PackagePin],
    ) -> Vec<String> {
        let mut removed = Vec::new();
        for item in &draft.items {
            let ids = match &item.intent {
                Intent::PermissionRoot {
                    gas_top_up_revision: _,
                    erc20_allowlist_revision: _,
                    package_ids: _,
                    perp_market_revision: _,
                    module_cooldown_seconds: _,
                    remove_package_ids,
                    update: _,
                    confirm_positions_with_value: _,
                    confirm_changed_positions: _,
                } => remove_package_ids.clone().unwrap_or_default(),
                Intent::ModuleControl { .. } | Intent::Subscription { .. } => continue,
            };
            for id in ids {
                // The exact install frozen at review: id, version and content.
                let same_install = self.inner.packages.list(safe).is_ok_and(|l| {
                    l.iter().any(|p| {
                        p.package_id == id
                            && reviewed.iter().any(|pin| {
                                pin.id == p.package_id
                                    && pin.version == p.version
                                    && pin.content_hash == p.content_hash
                            })
                    })
                });
                if same_install
                    && self
                        .remove_package(rmcp::handler::server::wrapper::Parameters(
                            super::RemovePackageArgs {
                                machine: Some(safe.to_string()),
                                package_id: id.clone(),
                            },
                        ))
                        .await
                        .is_ok()
                {
                    self.audit_package_removed(safe, &id, "checkout");
                    removed.push(id);
                }
            }
        }
        removed
    }

    /// Inside composition, under its lock and against the record of the root it
    /// just proved live: the removal set the draft implies must be exactly the
    /// one prepare checked (`requested`); otherwise refused `root_changed`.
    pub(crate) fn removal_set_is_current(
        &self,
        safe: &str,
        draft: &crate::owner::checkout_drafts::Draft,
        record: &crate::compose::CaliberDoc,
        integrations_ref: Option<&str>,
        requested: Option<&Vec<String>>,
    ) -> Result<(), McpError> {
        let mut remove = BTreeSet::new();
        let mut updated = BTreeSet::new();
        for item in &draft.items {
            if let Intent::PermissionRoot {
                gas_top_up_revision: _,
                erc20_allowlist_revision: _,
                package_ids,
                perp_market_revision: _,
                module_cooldown_seconds: _,
                remove_package_ids,
                update,
                confirm_positions_with_value: _,
                confirm_changed_positions: _,
            } = &item.intent
            {
                remove.extend(remove_package_ids.iter().flatten().cloned());
                if *update == Some(true) {
                    updated.extend(package_ids.iter().cloned());
                }
            }
        }
        let governed_by: BTreeMap<String, Vec<String>> = self
            .inner
            .provenance
            .read()
            .ok()
            .and_then(|g| {
                g.get(safe).map(|p| {
                    p.governors
                        .iter()
                        .map(|(id, g)| {
                            (id.clone(), g.iter().map(|r| r.package_id.clone()).collect())
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        let declares = |pkg: &str, position: &str| {
            governed_by
                .get(position)
                .is_some_and(|g| g.iter().any(|p| p == pkg))
        };
        let installed = self
            .removal_leaves(safe, Some(record), integrations_ref)
            .ok_or_else(root_changed)?;
        let expected: BTreeSet<String> = root_removal_set(
            Some(record),
            &remove,
            &updated,
            &declares,
            &governed_by,
            &installed,
        )?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
        let requested: BTreeSet<String> = requested.into_iter().flatten().cloned().collect();
        if expected == requested {
            Ok(())
        } else {
            Err(root_changed())
        }
    }

    /// Add `package_update_diffs` (one per updated package) to a prepare answer.
    /// `from_version` is the one the current root was composed with (null when
    /// Orbit has no record of it), `to_version` the installed one.
    pub(crate) fn with_package_update_diff(
        &self,
        safe: &str,
        updates: &BTreeSet<String>,
        result: rmcp::model::CallToolResult,
    ) -> Result<rmcp::model::CallToolResult, McpError> {
        if updates.is_empty() {
            return Ok(result);
        }
        let Some(mut value) = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t.text).ok())
        else {
            return Ok(result);
        };
        let root_diff = value["root_diff"].clone();
        let composed = root_diff["old_root"]
            .as_str()
            .and_then(|r| r.parse::<alloy::primitives::B256>().ok())
            .and_then(|root| {
                crate::packages::root_provenance::load_for_root(
                    &self.settings().registry_dir(),
                    safe,
                    Some(root),
                )
            });
        let installed = self.inner.packages.list(safe).unwrap_or_default();
        let diffs: Vec<serde_json::Value> = updates
            .iter()
            .map(|id| {
                let from = composed.as_ref().and_then(|p| {
                    p.packages
                        .iter()
                        .find(|c| &c.package_id == id)
                        .map(|c| c.version.clone())
                });
                let to = installed
                    .iter()
                    .find(|p| &p.package_id == id)
                    .map(|p| p.version.clone());
                package_update_diff(id, &root_diff, from, to)
            })
            .collect();
        value["package_update_diffs"] = serde_json::json!(diffs);
        Ok(rmcp::model::CallToolResult::success(vec![
            rmcp::model::Content::text(super::json_pretty(&value)),
        ]))
    }

    /// The removal check below trusts the saved reading only while it is fresh
    /// (`snapshot_fresh`). A set that removes or updates a package reads the Safe
    /// first when its reading is old (`ensure_nav_fresh`, the bounded read every
    /// action makes).
    pub(crate) async fn read_for_removal_check<'a>(
        &self,
        scope: &Scope,
        intents: impl IntoIterator<Item = &'a Intent>,
    ) {
        if intents.into_iter().any(removes_or_updates) {
            self.ensure_nav_fresh(&scope.safe).await;
        }
    }

    /// For the Safe's whole set of permission changes (every item, pooled), the
    /// position ids the removed packages take out of the root; refused when a
    /// package is both added and removed anywhere in the set
    /// (`package_in_both_lists`), or while a removed position may hold value that
    /// no confirm list in the set covers (`positions_hold_value`).
    pub(crate) fn check_package_removals<'a>(
        &self,
        scope: &Scope,
        intents: impl IntoIterator<Item = &'a Intent>,
    ) -> Result<Vec<String>, McpError> {
        let mut adds = BTreeSet::new();
        let mut remove = BTreeSet::new();
        let mut updated = BTreeSet::new();
        let mut confirmed: Vec<String> = Vec::new();
        for intent in intents {
            // Every field named, so a new one fails to compile until handled.
            let Intent::PermissionRoot {
                gas_top_up_revision: _,
                erc20_allowlist_revision: _,
                package_ids,
                perp_market_revision: _,
                module_cooldown_seconds: _,
                remove_package_ids,
                update,
                confirm_positions_with_value,
                confirm_changed_positions: _, // checked inside composition
            } = intent
            else {
                continue;
            };
            adds.extend(package_ids.iter().cloned());
            if *update == Some(true) {
                updated.extend(package_ids.iter().cloned());
            }
            remove.extend(remove_package_ids.iter().flatten().cloned());
            confirmed.extend(confirm_positions_with_value.iter().flatten().cloned());
        }
        if !adds.is_disjoint(&remove) {
            return Err(package_in_both_lists());
        }
        if remove.is_empty() && updated.is_empty() {
            return Ok(Vec::new());
        }
        let confirm_positions_with_value = Some(confirmed);
        let packages = self.inner.packages.list(&scope.safe).map_err(|_| {
            McpError::invalid_params(
                "Orbit can't read this Safe's packages right now. Try again in a moment.",
                None,
            )
        })?;
        let installed: BTreeMap<String, i64> = packages
            .iter()
            .map(|p| (p.package_id.clone(), p.installed_at_unix))
            .collect();
        if let Some(id) = remove.iter().find(|id| !installed.contains_key(*id)) {
            return Err(not_installed(id));
        }
        let newest_install = remove
            .iter()
            .chain(updated.iter())
            .filter_map(|id| installed.get(id))
            .copied()
            .max()
            .unwrap_or(0);
        let unreadable = || {
            McpError::invalid_params(
                "Orbit can't tell which positions belong to these packages right now. Try again in a moment.",
                None,
            )
        };
        // What the installed manifests govern now (for an update: what the
        // newer version still declares).
        let governed_by: BTreeMap<String, Vec<String>> = {
            let guard = self.inner.provenance.read().map_err(|_| unreadable())?;
            let prov = guard.get(&scope.safe).ok_or_else(unreadable)?;
            if prov.records_unreadable.is_some() {
                return Err(unreadable());
            }
            prov.governors
                .iter()
                .map(|(id, g)| (id.clone(), g.iter().map(|r| r.package_id.clone()).collect()))
                .collect()
        };
        // The record of the loaded root (composition verifies it equals the
        // live root before anything is signed). An unrooted Safe has nothing
        // in its root to remove.
        let root = self
            .libraries()
            .get(&scope.safe)
            .map(|l| l.root())
            .ok_or_else(removal_needs_root_record)?;
        let stored = if root == alloy::primitives::B256::ZERO {
            Some(crate::compose::StoredCaliber {
                produced_root: String::new(),
                integrations_ref: String::new(),
                doc: crate::compose::CaliberDoc {
                    chain_id: 0,
                    caliber_address: String::new(),
                    positions: Vec::new(),
                    package_config: Default::default(),
                },
            })
        } else {
            crate::compose::load_caliber_for_root(
                &self.settings().state_dir(),
                &scope.safe,
                &format!("{root:?}"),
            )
        };
        let record = stored.as_ref().map(|sc| sc.doc.clone());
        let declares = |pkg: &str, position: &str| {
            governed_by
                .get(position)
                .is_some_and(|g| g.iter().any(|p| p == pkg))
        };
        let leaves = self
            .removal_leaves(
                &scope.safe,
                record.as_ref(),
                stored.as_ref().map(|sc| sc.integrations_ref.as_str()),
            )
            .ok_or_else(unreadable)?;
        let positions = root_removal_set(
            record.as_ref(),
            &remove,
            &updated,
            &declares,
            &governed_by,
            &leaves,
        )?;
        let ctx = self.pipeline();
        let (snapshot, executions) = {
            let store = ctx.indexer.lock().unwrap();
            let snapshot = store.latest_snapshot(&scope.safe).ok().flatten();
            let executions = snapshot
                .as_ref()
                .and_then(|s| store.executions_since(&scope.safe, s.ts_unix).ok());
            (snapshot, executions)
        };
        let fresh = snapshot.as_ref().is_some_and(|s| {
            snapshot_fresh(
                s.ts_unix,
                chrono::Utc::now().timestamp(),
                ctx.settings.mcp.poll_interval_s,
                executions,
                newest_install,
            )
        });
        let holding = holding_value(&scope.safe, &positions, snapshot.as_ref(), fresh);
        if !covered(
            holding.iter().map(|p| &p.position_id),
            confirm_positions_with_value.as_ref(),
        ) {
            return Err(positions_hold_value(holding));
        }
        Ok(positions.into_iter().map(|(id, _)| id).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::provenance::{MachineProvenance, PackageRef};

    fn gov(ids: &[&str]) -> Vec<PackageRef> {
        ids.iter()
            .map(|id| PackageRef {
                package_id: id.to_string(),
                has_feed: false,
                directions: Default::default(),
                egress: Vec::new(),
            })
            .collect()
    }
    fn pos(id: &str, sources: &[&str]) -> crate::compose::CaliberPosition {
        crate::compose::CaliberPosition {
            position_id: id.into(),
            group_id: "0".into(),
            description: String::new(),
            instruction_key: "k".into(),
            vars: Default::default(),
            position_tokens: Vec::new(),
            tags: Vec::new(),
            source: sources[0].into(),
            also_from: sources[1..].iter().map(|s| s.to_string()).collect(),
        }
    }
    pub(super) fn doc(positions: &[(&str, &[&str])]) -> crate::compose::CaliberDoc {
        crate::compose::CaliberDoc {
            chain_id: 1,
            caliber_address: "0x1".into(),
            positions: positions.iter().map(|(id, s)| pos(id, s)).collect(),
            package_config: Default::default(),
        }
    }
    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }
    fn governed(rows: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        rows.iter()
            .map(|(id, g)| (id.to_string(), g.iter().map(|s| s.to_string()).collect()))
            .collect()
    }
    /// The packages these unit cases name are installed, declaring nothing
    /// beyond what the record says.
    fn on() -> InstalledLeaves {
        InstalledLeaves::ids(&["a/x", "b/y"])
    }
    fn ids(v: &[(String, Vec<String>)]) -> Vec<&str> {
        v.iter().map(|(id, _)| id.as_str()).collect()
    }

    /// A market the owner added is in no manifest. Updating the perps package keeps it; removing the
    /// package takes it away. A position of another kind that the new version drops still leaves.
    #[test]
    fn an_update_keeps_the_markets_the_owner_added() {
        let perps = "dialectic/hyperliquid-perps";
        let source = format!("package:{perps}");
        let mut root = doc(&[
            ("1101", &[source.as_str()]),
            ("1150", &[source.as_str()]),
            ("1104", &[source.as_str()]),
        ]);
        for p in &mut root.positions {
            if p.position_id != "1104" {
                p.instruction_key = "hyperliquid-perp".into();
            }
        }
        let now = governed(&[("1101", &[perps])]);
        let declares =
            |pkg: &str, id: &str| now.get(id).is_some_and(|g| g.iter().any(|p| p == pkg));
        let on = InstalledLeaves::ids(&[perps]);
        let set_for = |removed: &[&str], updated: &[&str]| {
            root_removal_set(
                Some(&root),
                &set(removed),
                &set(updated),
                &declares,
                &now,
                &on,
            )
            .unwrap()
        };
        assert_eq!(ids(&set_for(&[], &[perps])), ["1104"]);
        assert_eq!(ids(&set_for(&[perps], &[])), ["1101", "1150", "1104"]);
    }

    /// The removal set is the live root's record, from any version. v1 put 1 and
    /// 2 in the root; v2 declares only 1. Updating removes 2; removing afterwards
    /// removes 1, so nothing is left. Shared positions and owner targets stay.
    #[test]
    fn b10_removal_and_update_follow_the_root_record_so_nothing_is_left() {
        let v1_root = doc(&[
            ("1", &["package:a/x"]),
            ("2", &["package:a/x"]),
            ("3", &["package:a/x", "package:b/y"]),
            ("9", &["owner:rent"]),
        ]);
        // Installed now: v2 of a/x declares 1 and 3 only.
        let now = governed(&[("1", &["a/x"]), ("3", &["a/x", "b/y"])]);
        let declares =
            |pkg: &str, id: &str| now.get(id).is_some_and(|g| g.iter().any(|p| p == pkg));
        let update = root_removal_set(
            Some(&v1_root),
            &set(&[]),
            &set(&["a/x"]),
            &declares,
            &now,
            &on(),
        )
        .unwrap();
        assert_eq!(ids(&update), ["2"]);
        assert_eq!(update[0].1, ["a/x"]);
        // After the update the root holds 1, 3 (shared) and 9.
        let v2_root = doc(&[
            ("1", &["package:a/x"]),
            ("3", &["package:a/x", "package:b/y"]),
            ("9", &["owner:rent"]),
        ]);
        let removal = root_removal_set(
            Some(&v2_root),
            &set(&["a/x"]),
            &set(&[]),
            &declares,
            &now,
            &on(),
        )
        .unwrap();
        assert_eq!(ids(&removal), ["1"]);
        // Removing straight from the v1 root (v2 installed) leaves nothing
        // of a/x behind, including 2, which v2 no longer declares.
        let removal = root_removal_set(
            Some(&v1_root),
            &set(&["a/x"]),
            &set(&[]),
            &declares,
            &now,
            &on(),
        )
        .unwrap();
        assert_eq!(ids(&removal), ["1", "2"]);
        let both = root_removal_set(
            Some(&v1_root),
            &set(&["a/x", "b/y"]),
            &set(&[]),
            &declares,
            &now,
            &on(),
        )
        .unwrap();
        assert_eq!(ids(&both), ["1", "2", "3"]);
    }

    /// A source no longer installed speaks for nothing. Removing the last
    /// installed source takes the position out; a position only departed
    /// packages name is not this removal's to take.
    #[test]
    fn v18n_327_a_departed_source_does_not_keep_a_position() {
        let root = doc(&[
            ("1", &["package:gone/old", "package:a/x"]),
            ("2", &["package:gone/old"]),
        ]);
        let now = governed(&[("1", &["a/x"])]);
        let declares = |_: &str, _: &str| true;
        let removal = root_removal_set(
            Some(&root),
            &set(&["a/x"]),
            &set(&[]),
            &declares,
            &now,
            &on(),
        )
        .unwrap();
        assert_eq!(ids(&removal), ["1"]);
        assert_eq!(removal[0].1, ["a/x"]);
    }

    /// No record for the root, a legacy position a leaving package governs,
    /// or a governed position the record doesn't hold: refused, typed.
    #[test]
    fn b10_unattributable_root_positions_refuse_the_removal() {
        let now = governed(&[("1", &["a/x"])]);
        let declares = |_: &str, _: &str| true;
        let code = |r: Result<Vec<(String, Vec<String>)>, McpError>| {
            r.unwrap_err().data.unwrap()["code"].clone()
        };
        assert_eq!(
            code(root_removal_set(
                None,
                &set(&["a/x"]),
                &set(&[]),
                &declares,
                &now,
                &on()
            )),
            "removal_needs_root_record"
        );
        let legacy = doc(&[("1", &["existing"])]);
        assert_eq!(
            code(root_removal_set(
                Some(&legacy),
                &set(&["a/x"]),
                &set(&[]),
                &declares,
                &now,
                &on()
            )),
            "removal_needs_root_record"
        );
        // A manifest lists positions never composed; one the record doesn't
        // hold is simply not in the root, not a reason to refuse.
        let missing = doc(&[("5", &["package:c/z"])]);
        assert!(
            root_removal_set(
                Some(&missing),
                &set(&["a/x"]),
                &set(&[]),
                &declares,
                &now,
                &on()
            )
            .unwrap()
            .is_empty()
        );
        // Nothing leaving: no record needed.
        assert!(
            root_removal_set(None, &set(&[]), &set(&[]), &declares, &now, &on())
                .unwrap()
                .is_empty()
        );
        // A legacy position no leaving package governs is simply kept.
        let other = doc(&[("1", &["package:a/x"]), ("8", &["existing"])]);
        assert_eq!(
            ids(&root_removal_set(
                Some(&other),
                &set(&["a/x"]),
                &set(&[]),
                &declares,
                &now,
                &on()
            )
            .unwrap()),
            ["1"]
        );
    }

    fn entry(id: &str, value: &str, state: &str, source: &str) -> serde_json::Value {
        serde_json::json!({"position_id": id, "label": format!("venue.account.{id}"),
            "description": "", "value": value, "valuation_source": "accounting_instruction",
            "is_debt": false, "group_id": "0", "last_accounted_block": 7,
            "holding_evidence": {"state": state, "source": source, "block": 7}})
    }
    fn snapshot(rows: Vec<serde_json::Value>) -> crate::indexer::SnapshotRow {
        crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 7,
            ts_unix: 1,
            nav: "0".into(),
            nav_currency: "USDC".into(),
            positions_json: serde_json::Value::Array(rows).to_string(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        }
    }

    /// Any non-zero amount counts (no minimum); only a positive read of zero is
    /// left out; an unread value or a missing row is "unknown".
    #[test]
    fn b10_any_nonzero_value_counts_and_only_a_read_zero_passes() {
        let positions: Vec<(String, Vec<String>)> = ["1", "2", "3", "4", "5", "6", "7"]
            .iter()
            .map(|id| (id.to_string(), vec!["a/x".to_string()]))
            .collect();
        let mut no_evidence = entry("7", "0", "x", "x");
        no_evidence
            .as_object_mut()
            .unwrap()
            .remove("holding_evidence");
        let snap = snapshot(vec![
            entry("1", "0.000001", "nonzero", "accounting_exposure"),
            entry("2", "0.00", "unknown", "zero_accounting_value"),
            entry("3", "0", "unknown", "accounting_read_failed"),
            entry("4", "12.5", "nonzero", "accounting_exposure"),
            entry("6", "0", "zero", "receipt_token_balance"),
            no_evidence,
        ]);
        let got = holding_value("demo", &positions, Some(&snap), true);
        let ids: Vec<_> = got
            .iter()
            .map(|p| (p.position_id.as_str(), p.value.as_str()))
            .collect();
        // 2 is an accounting zero the portfolio marks unknown; 5 is missing
        // from the saved portfolio; 7 has no read of zero. Only 6 passes.
        assert_eq!(
            ids,
            [
                ("1", "0.000001"),
                ("2", "unknown"),
                ("3", "unknown"),
                ("4", "12.5"),
                ("5", "unknown"),
                ("7", "unknown")
            ]
        );
        // Plain names only: the display label, else "Position <id>".
        assert_eq!(got[0].label, "Position 1");
        assert_eq!(got[1].label, "Position 2");
        assert_eq!(got[0].currency.as_deref(), Some("USDC"));
        assert_eq!(got[1].currency, None);
        assert_eq!(got[0].safe, "demo");
        assert_eq!(got[0].package_ids, ["a/x"]);
    }

    /// No saved portfolio, an unreadable one, or a stale one: every position
    /// is listed as "unknown", even one the saved reading says is zero.
    #[test]
    fn b10_a_missing_unreadable_or_stale_snapshot_lists_every_position() {
        let positions = vec![("2".to_string(), vec!["a/x".to_string()])];
        let zero = snapshot(vec![entry("2", "0", "zero", "receipt_token_balance")]);
        assert!(holding_value("demo", &positions, Some(&zero), true).is_empty());
        let mut garbled = zero.clone();
        garbled.positions_json = "not json".into();
        for (snap, fresh) in [(None, true), (Some(&garbled), true), (Some(&zero), false)] {
            let got = holding_value("demo", &positions, snap, fresh);
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].value, "unknown");
        }
        // Stale: too old, an execution since, unknown executions, or a
        // package installed after the reading.
        assert!(snapshot_fresh(1_000, 1_100, 60, Some(0), 900));
        assert!(!snapshot_fresh(1_000, 1_181, 60, Some(0), 900));
        assert!(!snapshot_fresh(1_000, 1_100, 60, Some(1), 900));
        assert!(!snapshot_fresh(1_000, 1_100, 60, None, 900));
        assert!(!snapshot_fresh(1_000, 1_100, 60, Some(0), 1_001));
    }

    /// A confirm covers what the owner was shown; a new position is not.
    #[test]
    fn b10_a_confirm_covers_only_the_positions_it_lists() {
        let current = vec!["1".to_string(), "4".to_string()];
        assert!(covered(
            &current,
            Some(&vec!["1".into(), "4".into(), "9".into()])
        ));
        assert!(!covered(&current, Some(&vec!["1".into()])));
        assert!(!covered(&current, None));
        assert!(covered(&Vec::new(), None));
    }

    #[test]
    fn b10_refusals_are_typed_and_plain() {
        let e = positions_hold_value(vec![PositionWithValue {
            safe: "demo".into(),
            position_id: "1".into(),
            label: "l".into(),
            value: "3".into(),
            currency: Some("USDC".into()),
            package_ids: vec!["a/x".into()],
        }]);
        assert_eq!(e.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        let d = e.data.unwrap();
        assert_eq!(d["code"], "positions_hold_value");
        assert_eq!(
            d["positions"][0],
            serde_json::json!({"safe":"demo","position_id":"1","label":"l","value":"3","currency":"USDC","package_ids":["a/x"]})
        );
        let e = positions_changed(&[("2".into(), "commands differ".into())]);
        assert_eq!(e.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        let d = e.data.unwrap();
        assert_eq!(d["code"], "positions_changed");
        assert_eq!(
            d["changed"],
            serde_json::json!([{"position_id":"2","what":"commands differ"}])
        );
        assert!(!e.message.contains("0x"));
        assert_eq!(
            d["confirm_with"],
            serde_json::json!({"parameter":"confirm_changed_positions","position_ids":["2"]})
        );
        // Composition's hint names compose_root's parameter, which this path
        // does not take: it never reaches the agent here.
        let what = format!("commands differ{}", crate::compose::CHANGED_HINT);
        let d = positions_changed(&[("2".into(), what)]).data.unwrap();
        assert_eq!(d["changed"][0]["what"], "commands differ");
        assert!(!d.to_string().contains("accept_changed_existing"));
        assert_eq!(
            package_in_both_lists().data.unwrap()["code"],
            "package_in_both_lists"
        );
        assert_eq!(
            removal_needs_no_signature().data.unwrap()["code"],
            "removal_needs_no_signature"
        );
        let e = positions_changed(&[("2".into(), "w".into())]);
        assert_eq!(
            changed_in(&e).unwrap(),
            vec![("2".to_string(), "w".to_string())]
        );
        assert!(changed_in(&package_in_both_lists()).is_none());
    }

    mod service {
        use super::*;
        use crate::tools::checkout_tools::{Change, PrepareArgs, UpdateArgs};
        use rmcp::handler::server::wrapper::Parameters;

        const PKG: &str = "dialectic/selected-prices";

        async fn fixture(dir: &std::path::Path) -> Service {
            use crate::packages::{registry::InstalledPackage, test_support::*};
            let svc = crate::tools::tests::offline_service(dir).await;
            let mut raw = demo_manifest(PKG, Some("https://example.invalid/feed"));
            let section = raw["chains"]["8453"].clone();
            raw["chains"] = serde_json::json!({"1": section});
            sign_manifest(&mut raw, VECTORS_KEY);
            svc.inner
                .packages
                .install(
                    "demo",
                    InstalledPackage {
                        package_id: PKG.into(),
                        version: "1.0.0".into(),
                        installed_at_unix: 0,
                        api_key: None,
                        manifest: crate::packages::verify_manifest(&raw).unwrap(),
                        content_hash: crate::packages::raw_manifest_content_hash(&raw),
                        signed_manifest: None,
                    },
                )
                .unwrap();
            svc
        }
        const PKG2: &str = "dialectic/second";
        fn install_second(svc: &Service) {
            use crate::packages::{registry::InstalledPackage, test_support::*};
            let mut raw = demo_manifest(PKG2, Some("https://example.invalid/feed"));
            let section = raw["chains"]["8453"].clone();
            raw["chains"] = serde_json::json!({"1": section});
            sign_manifest(&mut raw, VECTORS_KEY);
            svc.inner
                .packages
                .install(
                    "demo",
                    InstalledPackage {
                        package_id: PKG2.into(),
                        version: "1.0.0".into(),
                        installed_at_unix: 0,
                        api_key: None,
                        manifest: crate::packages::verify_manifest(&raw).unwrap(),
                        content_hash: crate::packages::raw_manifest_content_hash(&raw),
                        signed_manifest: None,
                    },
                )
                .unwrap();
        }
        fn remove_one(id: &str, confirm: Option<&[&str]>) -> Intent {
            serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[],
                "remove_package_ids":[id],
                "confirm_positions_with_value": confirm.map(|c| c.to_vec())}))
            .unwrap()
        }
        /// The loaded root's composition record, plus what the installed
        /// manifests govern now.
        fn record(svc: &Service, root: &[(&str, &[&str])], governed: &[(&str, &[&str])]) {
            let produced = format!("{:?}", svc.libraries()["demo"].root());
            crate::compose::store_caliber(
                &svc.settings().state_dir(),
                "demo",
                &crate::compose::StoredCaliber {
                    produced_root: produced,
                    integrations_ref: "test".into(),
                    doc: super::doc(root),
                },
            )
            .unwrap();
            let mut p = MachineProvenance::default();
            for (id, g) in governed {
                p.governors.insert(id.to_string(), gov(g));
            }
            svc.inner
                .provenance
                .write()
                .unwrap()
                .insert("demo".into(), p);
        }
        fn govern(svc: &Service, positions: &[&str]) {
            let rows: Vec<(&str, &[&str])> = positions
                .iter()
                .map(|id| (*id, &["package:dialectic/selected-prices"][..]))
                .collect();
            let gov: Vec<(&str, &[&str])> = positions.iter().map(|id| (*id, &[PKG][..])).collect();
            record(svc, &rows, &gov);
        }
        fn save(svc: &Service, rows: Vec<serde_json::Value>) {
            let mut row = snapshot(rows);
            row.ts_unix = chrono::Utc::now().timestamp();
            svc.pipeline()
                .indexer
                .lock()
                .unwrap()
                .insert_snapshot(&row)
                .unwrap();
        }
        fn scope() -> Scope {
            Scope {
                safe: "demo".into(),
                expected_safe: alloy::primitives::Address::with_last_byte(1),
                expected_chain_id: 1,
                module: alloy::primitives::Address::with_last_byte(2),
            }
        }
        fn removal(confirm: Option<&[&str]>) -> Intent {
            serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[],
                "remove_package_ids":[PKG],
                "confirm_positions_with_value": confirm.map(|c| c.to_vec())}))
            .unwrap()
        }
        async fn stage(
            svc: &Service,
            rev: u64,
            change: Change,
        ) -> Result<serde_json::Value, McpError> {
            let r = svc
                .update_checkout_draft(Parameters(UpdateArgs {
                    scope: scope(),
                    expected_revision: rev,
                    change,
                }))
                .await?;
            Ok(serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap())
        }
        fn listed(e: &McpError) -> Vec<String> {
            let d = e.data.as_ref().unwrap();
            assert_eq!(d["code"], "positions_hold_value", "{e:?}");
            d["positions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["position_id"].as_str().unwrap().to_string())
                .collect()
        }
        async fn prepare(svc: &Service, draft: &serde_json::Value) -> McpError {
            svc.prepare_checkout(Parameters(PrepareArgs {
                scope: scope(),
                revision: draft["revision"].as_u64().unwrap(),
                digest: draft["digest"].as_str().unwrap().into(),
            }))
            .await
            .unwrap_err()
        }

        /// Refused with the list, a confirm that covers it passes, a position that
        /// starts holding value is refused again with the new list (at prepare and
        /// at a re-stage), and a replace that covers it is accepted with a new
        /// digest.
        #[tokio::test]
        async fn b10_a_confirm_covers_what_was_shown_and_nothing_more() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &["7", "8"]);
            save(
                &svc,
                vec![
                    entry("7", "5.00", "nonzero", "accounting_exposure"),
                    entry("8", "0", "zero", "accounting_exposure"),
                ],
            );
            let e = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(e.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert_eq!(listed(&e), ["7"]);
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(Some(&["7"])),
                },
            )
            .await
            .unwrap();
            assert_eq!(draft["revision"], 1);
            // Values moved: 8 now holds value too. Prepare re-checks.
            save(
                &svc,
                vec![
                    entry("7", "5.00", "nonzero", "accounting_exposure"),
                    entry("8", "0.01", "nonzero", "accounting_exposure"),
                ],
            );
            assert_eq!(listed(&prepare(&svc, &draft).await), ["7", "8"]);
            let item = draft["items"][0]["id"].as_str().unwrap().to_string();
            let e = stage(
                &svc,
                1,
                Change::Replace {
                    item_id: item.clone(),
                    intent: removal(Some(&["7"])),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(listed(&e), ["7", "8"]);
            let replaced = stage(
                &svc,
                1,
                Change::Replace {
                    item_id: item,
                    intent: removal(Some(&["7", "8", "99"])),
                },
            )
            .await
            .unwrap();
            assert_eq!(replaced["revision"], 2);
            assert_ne!(replaced["digest"], draft["digest"]);
            // Confirmed: prepare goes on to composition (which, offline,
            // cannot read the live root), never back to the value refusal.
            let e = prepare(&svc, &replaced).await;
            assert!(
                e.data
                    .as_ref()
                    .is_none_or(|d| d["code"] != "positions_hold_value"),
                "{e:?}"
            );
        }

        /// A position missing from the saved portfolio needs confirming.
        #[tokio::test]
        async fn b10_a_position_missing_from_the_saved_portfolio_is_listed() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &["7"]);
            save(&svc, vec![]);
            let e = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(listed(&e), ["7"]);
            assert_eq!(e.data.unwrap()["positions"][0]["value"], "unknown");
        }

        /// A remove-only item never composes as a no-op or an add-only change:
        /// with no rooted position it is refused before composition; with one, the
        /// compose arguments remove it and add nothing.
        #[tokio::test]
        async fn b10_a_remove_only_item_never_composes_as_a_noop_or_an_add() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &[]);
            save(&svc, vec![]);
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap();
            let e = prepare(&svc, &draft).await;
            assert_eq!(e.data.unwrap()["code"], "removal_needs_no_signature");
            let args = crate::tools::checkout_tools::checkout_compose_args(
                "demo",
                None,
                None,
                None,
                None,
                Vec::new(),
                vec!["7".into()],
                false,
            )
            .unwrap();
            assert_eq!(args.remove_position_ids, Some(vec!["7".to_string()]));
            assert_eq!(args.add_packages.map(|a| a.len()), Some(0));
            assert!(args.accept_changed_existing.is_none());
            let args = crate::tools::checkout_tools::checkout_compose_args(
                "demo",
                None,
                None,
                None,
                None,
                Vec::new(),
                Vec::new(),
                true,
            )
            .unwrap();
            assert_eq!(args.accept_changed_existing, Some(true));
        }

        /// After the change ran, the removed package leaves this Orbit;
        /// a second finish does nothing.
        #[tokio::test]
        async fn b10_a_finished_removal_takes_the_package_out_of_orbit() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &[]);
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap();
            let draft: crate::owner::checkout_drafts::Draft =
                serde_json::from_value(draft).unwrap();
            // The review froze a different install (another version): finalizing
            // that checkout leaves the current install alone.
            let installed = &svc.inner.packages.list("demo").unwrap()[0];
            let pin = |version: &str| crate::owner::checkout_review::PackagePin {
                id: PKG.into(),
                version: version.into(),
                content_hash: installed.content_hash.clone(),
                manifest_digest: Default::default(),
            };
            assert!(
                svc.finish_package_removals("demo", &draft, &[pin("0.9.0")])
                    .await
                    .is_empty()
            );
            assert!(
                svc.finish_package_removals("demo", &draft, &[])
                    .await
                    .is_empty()
            );
            assert_eq!(svc.inner.packages.list("demo").unwrap().len(), 1);
            assert_eq!(
                svc.finish_package_removals("demo", &draft, &[pin("1.0.0")])
                    .await,
                [PKG]
            );
            assert!(svc.inner.packages.list("demo").unwrap().is_empty());
            assert!(
                svc.finish_package_removals("demo", &draft, &[pin("1.0.0")])
                    .await
                    .is_empty()
            );
            let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
            assert!(
                audit.contains("package_removed") && audit.contains("checkout"),
                "{audit}"
            );
        }

        /// Two items, each removing one of the two packages that share a
        /// position: pooled, the position is removed and value-checked.
        #[tokio::test]
        async fn b10_removals_split_across_items_are_pooled() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            install_second(&svc);
            record(
                &svc,
                &[(
                    "5",
                    &[
                        "package:dialectic/selected-prices",
                        "package:dialectic/second",
                    ],
                )],
                &[("5", &[PKG, PKG2])],
            );
            save(
                &svc,
                vec![entry("5", "1.00", "nonzero", "accounting_exposure")],
            );
            let one = remove_one(PKG, None);
            let two = remove_one(PKG2, None);
            assert!(
                svc.check_package_removals(&scope(), [&one])
                    .unwrap()
                    .is_empty()
            );
            let e = svc
                .check_package_removals(&scope(), [&one, &two])
                .unwrap_err();
            assert_eq!(listed(&e), ["5"]);
            let two = remove_one(PKG2, Some(&["5"]));
            assert_eq!(
                svc.check_package_removals(&scope(), [&one, &two]).unwrap(),
                ["5"]
            );
        }

        /// One item adds a package another removes: refused at staging (the
        /// whole draft is pooled) and at prepare.
        #[tokio::test]
        async fn b10_add_and_remove_across_items_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &[]);
            let add: Intent = serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[PKG],
                "module_cooldown_seconds": 86400}))
            .unwrap();
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: add.clone(),
                },
            )
            .await
            .unwrap();
            let e = stage(
                &svc,
                1,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "package_in_both_lists");
            assert_eq!(draft["revision"], 1);
            let e = svc
                .check_package_removals(&scope(), [&add, &removal(None)])
                .unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "package_in_both_lists");
        }

        /// With no composition record for the loaded root, a removal is refused
        /// rather than leave permissions behind.
        #[tokio::test]
        async fn b10_a_removal_without_a_root_record_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            let mut p = MachineProvenance::default();
            p.governors.insert("7".into(), gov(&[PKG]));
            svc.inner
                .provenance
                .write()
                .unwrap()
                .insert("demo".into(), p);
            let e = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "removal_needs_root_record");
            assert!(!e.message.contains("0x"));
        }

        /// Update: a position the newer version no longer declares leaves the root
        /// with the update, through the same value check and confirm list (at
        /// staging and at prepare).
        #[tokio::test]
        async fn b10_an_update_removes_dropped_positions_through_the_value_check() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            // The root (v1) holds 7 and 8; the installed v2 declares only 8.
            record(
                &svc,
                &[
                    ("7", &["package:dialectic/selected-prices"]),
                    ("8", &["package:dialectic/selected-prices"]),
                ],
                &[("8", &[PKG])],
            );
            save(
                &svc,
                vec![
                    entry("7", "2.00", "nonzero", "accounting_exposure"),
                    entry("8", "9.00", "nonzero", "accounting_exposure"),
                ],
            );
            let update = |confirm: Option<&[&str]>| -> Intent {
                serde_json::from_value(serde_json::json!({"kind":"permission_root",
                    "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[PKG],
                    "update": true, "confirm_positions_with_value": confirm.map(|c| c.to_vec())}))
                .unwrap()
            };
            let e = stage(
                &svc,
                0,
                Change::Add {
                    intent: update(None),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(listed(&e), ["7"]);
            assert_eq!(
                svc.check_package_removals(&scope(), [&update(Some(&["7"]))])
                    .unwrap(),
                ["7"]
            );
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: update(Some(&["7"])),
                },
            )
            .await
            .unwrap();
            let e = prepare(&svc, &draft).await;
            assert!(
                e.data
                    .as_ref()
                    .is_none_or(|d| d["code"] != "positions_hold_value"),
                "{e:?}"
            );
        }

        /// The console's remove_package answers like the tool and records
        /// the owner page as the surface.
        #[tokio::test]
        async fn b10_the_console_removal_is_the_tool_plus_an_owner_page_audit() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &[]);
            let args = || crate::tools::RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: PKG.into(),
            };
            let out = svc.remove_package_from_owner_page(args()).await.unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&out.content[0].as_text().unwrap().text).unwrap();
            assert_eq!(body["removed"]["package_id"], PKG);
            let wire = svc.remove_package(Parameters(args())).await.unwrap_err();
            let page = svc
                .remove_package_from_owner_page(args())
                .await
                .unwrap_err();
            assert_eq!(wire.message, page.message);
            let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
            assert!(audit.contains("owner_page"), "{audit}");
        }

        /// A package whose manifest lists positions that were never composed has
        /// nothing in the root: nothing to sign.
        #[tokio::test]
        async fn b10_a_never_composed_package_needs_no_signature() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            // The manifest declares 7 and 8; the root's record holds neither.
            record(
                &svc,
                &[("1", &["package:other/pkg"])],
                &[("7", &[PKG]), ("8", &[PKG])],
            );
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap();
            let e = prepare(&svc, &draft).await;
            assert_eq!(e.data.unwrap()["code"], "removal_needs_no_signature");
            // And the local removal is allowed for it.
            svc.package_root_guard("demo", PKG).unwrap();
        }

        /// The change plan as prepare_checkout sees the draft.
        #[cfg(feature = "write")]
        async fn plan(svc: &Service) -> serde_json::Value {
            let r = svc
                .get_change_plan(Parameters(crate::tools::EmptyArgs {}))
                .await
                .unwrap();
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        }
        #[cfg(feature = "write")]
        fn plan_step(plan: &serde_json::Value, id: &str) -> serde_json::Value {
            plan["steps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .cloned()
                .unwrap_or_else(|| panic!("no {id} in {plan:#}"))
        }

        /// A removal with nothing to sign, which prepare refuses
        /// (`removal_needs_no_signature`), is `blocked` in the plan with that code,
        /// beside a local `remove:<safe>` step the tray offers now.
        #[cfg(feature = "write")]
        #[tokio::test]
        async fn b10_b11_a_removal_with_nothing_to_sign_is_blocked_with_remove_now() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            record(
                &svc,
                &[("1", &["package:other/pkg"])],
                &[("7", &[PKG]), ("8", &[PKG])],
            );
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap();
            let e = prepare(&svc, &draft).await;
            assert_eq!(e.data.unwrap()["code"], "removal_needs_no_signature");
            let p = plan(&svc).await;
            let tx = plan_step(&p, "safe_transaction:demo");
            assert_eq!(tx["state"], "blocked", "{p:#}");
            assert_eq!(tx["reason_code"], "removal_needs_no_signature");
            let remove = plan_step(&p, "remove:demo");
            assert_eq!(remove["kind"], "local");
            assert_eq!(remove["reason_code"], "remove_package");
            assert_eq!(remove["state"], "active");
        }

        /// A staged removal whose root record is gone by prepare is refused there
        /// (`removal_needs_root_record`), and `blocked` with that code in the
        /// plan, never `active`.
        #[cfg(feature = "write")]
        #[tokio::test]
        async fn b10_b11_a_removal_without_a_root_record_is_blocked() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &["7"]);
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(Some(&["7"])),
                },
            )
            .await
            .unwrap();
            let p = plan(&svc).await;
            assert_ne!(
                plan_step(&p, "safe_transaction:demo")["state"],
                "blocked",
                "{p:#}"
            );
            std::fs::remove_dir_all(svc.settings().state_dir().join("calibers")).unwrap();
            let e = prepare(&svc, &draft).await;
            assert_eq!(e.data.unwrap()["code"], "removal_needs_root_record");
            let p = plan(&svc).await;
            let tx = plan_step(&p, "safe_transaction:demo");
            assert_eq!(tx["state"], "blocked", "{p:#}");
            assert_eq!(tx["reason_code"], "removal_needs_root_record");
            assert!(
                p["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|s| s["id"] != "remove:demo")
            );
        }

        /// The local remove_package (tool and console) refuses while the
        /// root still holds the package's positions, and with no record.
        #[tokio::test]
        async fn b10_a_local_uninstall_never_orphans_root_permissions() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            let args = || crate::tools::RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: PKG.into(),
            };
            // No record for a non-zero root: refused.
            let e = svc.remove_package(Parameters(args())).await.unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "removal_needs_root_record");
            // In the root: refused for both surfaces, pointing to checkout.
            govern(&svc, &["7"]);
            for e in [
                svc.remove_package(Parameters(args())).await.unwrap_err(),
                svc.remove_package_from_owner_page(args())
                    .await
                    .unwrap_err(),
            ] {
                let d = e.data.unwrap();
                assert_eq!(d["code"], "package_in_root");
                assert_eq!(d["positions"], serde_json::json!(["7"]));
                assert!(!e.message.contains("0x"));
            }
            assert_eq!(svc.inner.packages.list("demo").unwrap().len(), 1);
            // Shared with a package that stays (installed): nothing
            // orphaned, allowed.
            install_second(&svc);
            record(
                &svc,
                &[(
                    "7",
                    &[
                        "package:dialectic/selected-prices",
                        "package:dialectic/second",
                    ],
                )],
                &[("7", &[PKG, PKG2])],
            );
            svc.remove_package(Parameters(args())).await.unwrap();
            let left = svc.inner.packages.list("demo").unwrap();
            assert!(left.iter().all(|p| p.package_id != PKG), "{left:?}");
        }

        const TWIN: &str = "dialectic/twin";
        const MATH: &str = "unsigned_math_helper_address";
        /// The pin a record composed at the reviewed ref carries.
        fn pinned_ref() -> String {
            format!(
                "{}@{}",
                crate::compose::default_source(),
                crate::compose::REVIEWED_INTEGRATIONS_REF
            )
        }

        /// PKG installed on a Safe whose network answers the loaded root as the live
        /// root, and whose templates are the reviewed compose fixture tree, read
        /// offline (`morpho-vault-v1` reads only
        /// `${config.unsigned_math_helper_address}` of the package config).
        async fn fixture_live(dir: &std::path::Path) -> Service {
            let probe = fixture(dir).await;
            let root: &'static str =
                Box::leak(format!("{:?}", probe.libraries()["demo"].root()).into_boxed_str());
            drop(probe);
            let (url, _task) = crate::tools::tests::package_tools::live_root_rpc(root).await;
            crate::tools::tests::offline_service_with(dir, |s| {
                s.rpc_urls
                    .insert("mainnet".into(), crate::settings::Endpoints::One(url));
                s.compose = Some(crate::settings::ComposeSection {
                    integrations_dir: concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/fixtures/compose-integrations"
                    )
                    .into(),
                    integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.into(),
                    integrations_repo: None,
                });
            })
            .await
        }

        /// Install `id`, declaring exactly the positions (and leaves) `PKG`
        /// declares, with `config` as its chain config. Returns the shared ids.
        fn install_twin_as(svc: &Service, id: &str, config: serde_json::Value) -> Vec<String> {
            use crate::packages::{registry::InstalledPackage, test_support::*};
            let mut raw = demo_manifest(id, Some("https://example.invalid/feed"));
            let pkg = demo_manifest(PKG, None);
            raw["chains"] = serde_json::json!({"1": pkg["chains"]["8453"].clone()});
            raw["chains"]["1"]["feed"] =
                demo_manifest(id, Some("https://example.invalid/feed"))["chains"]["8453"]["feed"]
                    .clone();
            raw["chains"]["1"]["config"] = config;
            sign_manifest(&mut raw, VECTORS_KEY);
            let twin = InstalledPackage {
                package_id: id.into(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: crate::packages::verify_manifest(&raw).unwrap(),
                content_hash: crate::packages::raw_manifest_content_hash(&raw),
                signed_manifest: None,
            };
            let ids = twin.manifest.chain_section(1).unwrap().positions.iter();
            let ids = ids.map(|p| p.position_id.clone()).collect();
            svc.inner.packages.install("demo", twin).unwrap();
            svc.rebuild_provenance();
            ids
        }
        fn install_twin(svc: &Service) -> Vec<String> {
            install_twin_as(svc, TWIN, serde_json::json!({}))
        }
        /// The loaded root's record as composition wrote it from the installed
        /// `from` package alone (its real leaves, one source each), with `config`
        /// as the record's package config.
        fn record_from_with(svc: &Service, from: &str, config: BTreeMap<String, String>) {
            let installed = svc.inner.packages.list("demo").unwrap();
            let pkg = installed.iter().find(|p| p.package_id == from).unwrap();
            let section = pkg.manifest.chain_section(1).unwrap();
            let doc = crate::compose::CaliberDoc {
                chain_id: 1,
                caliber_address: "0x1".into(),
                positions: section
                    .positions
                    .iter()
                    .map(|p| crate::compose::package_leaf(from, p))
                    .collect(),
                package_config: config,
            };
            let produced = format!("{:?}", svc.libraries()["demo"].root());
            crate::compose::store_caliber(
                &svc.settings().state_dir(),
                "demo",
                &crate::compose::StoredCaliber {
                    produced_root: produced,
                    integrations_ref: pinned_ref(),
                    doc,
                },
            )
            .unwrap();
            svc.rebuild_provenance();
        }
        fn record_from(svc: &Service, from: &str) {
            record_from_with(svc, from, BTreeMap::new());
        }
        fn stored(svc: &Service) -> crate::compose::StoredCaliber {
            let produced = format!("{:?}", svc.libraries()["demo"].root());
            crate::compose::load_caliber_for_root(&svc.settings().state_dir(), "demo", &produced)
                .unwrap()
        }
        fn remove_args(id: &str) -> crate::tools::RemovePackageArgs {
            crate::tools::RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: id.into(),
            }
        }

        /// The new package declares the same leaves and its add left the root
        /// unchanged, so the root's record still names only the old package. The
        /// positions stay (the new package keeps them), nothing is signed, the local
        /// removal is allowed, and the record names the new package, proven against
        /// the live root.
        #[tokio::test]
        async fn v18n_327_a_package_declaring_the_same_leaves_keeps_them_on_removal() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            let shared = install_twin(&svc);
            record_from(&svc, PKG);
            save(
                &svc,
                shared
                    .iter()
                    .map(|id| entry(id, "5.00", "nonzero", "accounting_exposure"))
                    .collect(),
            );
            assert!(
                svc.check_package_removals(&scope(), [&removal(None)])
                    .unwrap()
                    .is_empty()
            );
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap();
            let e = prepare(&svc, &draft).await;
            assert_eq!(e.data.unwrap()["code"], "removal_needs_no_signature");
            let out = svc
                .remove_package(Parameters(remove_args(PKG)))
                .await
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&out.content[0].as_text().unwrap().text).unwrap();
            assert!(body.get("next").is_none(), "{body}");
            // The record now names the twin beside the departed package.
            for p in &stored(&svc).doc.positions {
                assert!(p.sources().any(|s| s == format!("package:{TWIN}")), "{p:?}");
            }
            // Removing the twin in turn takes them out through the signed,
            // value-checked path.
            let e = svc
                .check_package_removals(&scope(), [&remove_one(TWIN, None)])
                .unwrap_err();
            assert_eq!(listed(&e), shared);
            let e = svc
                .remove_package(Parameters(remove_args(TWIN)))
                .await
                .unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "package_in_root");
        }

        /// The twin case through the sync. The CLI removes the package; the
        /// gateway's tick stops only the removed package's poller and cache, keeps
        /// the twin's, and the claim on a shared position lifts only on the twin's
        /// verified data after the removal, read through the policy's own severity
        /// source.
        #[tokio::test]
        async fn v18p_330_a_removal_elsewhere_keeps_the_327_twin_in_the_gateway() {
            use crate::policy::Severity;
            let dir = tempfile::tempdir().unwrap();
            let gateway = fixture_live(dir.path()).await;
            let shared = install_twin(&gateway);
            record_from(&gateway, PKG);
            save(
                &gateway,
                shared
                    .iter()
                    .map(|id| entry(id, "5.00", "nonzero", "accounting_exposure"))
                    .collect(),
            );
            gateway.record_role(crate::single_instance::Role::Acting {
                lock_path: dir.path().join("kit.lock"),
            });
            gateway.sync_installed_packages().await;
            let pkg_key = ("demo".to_string(), PKG.to_string());
            let twin_key = ("demo".to_string(), TWIN.to_string());
            let fresh = |at: i64| {
                let mut f = crate::feed::MachineFeed::default();
                for id in &shared {
                    f.positions.insert(
                        id.clone(),
                        serde_json::from_value(serde_json::json!({
                            "schema_version": "1", "position_id": id, "chain_id": 1u64,
                            "as_of": "2026-07-22T00:00:00Z", "ttl_s": 900,
                            "risk_status": "normal",
                        }))
                        .unwrap(),
                    );
                    f.severities
                        .insert(id.clone(), crate::feed::Severity::Normal);
                }
                f.last_success_unix = Some(at);
                f
            };
            let now = chrono::Utc::now().timestamp();
            gateway
                .inner
                .feed
                .insert_package_for_test("demo", PKG, fresh(now - 10));

            let cli = fixture_live(dir.path()).await;
            cli.rebuild_provenance();
            cli.remove_package(Parameters(remove_args(PKG)))
                .await
                .unwrap();

            let tick = gateway.sync_installed_packages().await;
            assert_eq!(tick.stopped, vec![pkg_key.clone()]);
            assert_eq!(tick.dropped, vec![pkg_key]);
            assert!(
                gateway
                    .inner
                    .feed_pollers
                    .lock()
                    .unwrap()
                    .contains_key(&twin_key)
            );
            let answer = |svc: &Service| {
                let severity = svc.pipeline().severity;
                shared
                    .iter()
                    .map(|id| severity.severity_resolution("demo", Some(id)).level())
                    .collect::<Vec<_>>()
            };
            // No twin data since the removal: held, as in the CLI.
            assert!(answer(&gateway).iter().all(|l| *l != Severity::Normal));
            assert_eq!(answer(&gateway), answer(&cli));
            // Twin data from before the removal lifts nothing.
            gateway
                .inner
                .feed
                .insert_package_for_test("demo", TWIN, fresh(now - 3600));
            assert!(answer(&gateway).iter().all(|l| *l != Severity::Normal));
            // The twin's verified answer after the removal lifts it.
            gateway
                .inner
                .feed
                .insert_package_for_test("demo", TWIN, fresh(now + 60));
            assert!(gateway.inner.feed.get("demo", TWIN).is_some());
            assert!(answer(&gateway).iter().all(|l| *l == Severity::Normal));
        }

        /// A twin whose leaf differs (another vault) does not keep it.
        #[tokio::test]
        async fn v18n_327_a_different_leaf_does_not_keep_the_position() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            let shared = install_twin(&svc);
            record_from(&svc, PKG);
            let mut sc = stored(&svc);
            sc.doc.positions[0].vars.insert(
                "vault_address".into(),
                "0x0000000000000000000000000000000000000ccc".into(),
            );
            crate::compose::store_caliber(&svc.settings().state_dir(), "demo", &sc).unwrap();
            save(&svc, vec![]);
            let e = svc
                .check_package_removals(&scope(), [&removal(None)])
                .unwrap_err();
            assert_eq!(listed(&e), [shared[0].clone()]);
        }

        /// Kept by the twin, then the twin updated to a version without the
        /// positions: the update takes them out through the signed, value-checked
        /// path, never leaving the leaf behind.
        #[tokio::test]
        async fn v18n_327_a_twin_updated_without_the_positions_goes_through_the_value_check() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            let shared = install_twin(&svc);
            record_from(&svc, PKG);
            svc.remove_package(Parameters(remove_args(PKG)))
                .await
                .unwrap();
            // v2 of the twin declares none of them.
            let mut raw =
                serde_json::to_value(&svc.inner.packages.list("demo").unwrap()[0]).unwrap();
            assert_eq!(raw["package_id"], TWIN);
            raw["version"] = serde_json::json!("2.0.0");
            raw["manifest"]["chains"]["1"]["positions"] = serde_json::json!([]);
            svc.inner
                .packages
                .install("demo", serde_json::from_value(raw).unwrap())
                .unwrap();
            svc.rebuild_provenance();
            save(
                &svc,
                shared
                    .iter()
                    .map(|id| entry(id, "5.00", "nonzero", "accounting_exposure"))
                    .collect(),
            );
            let update: Intent =
                serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[TWIN],
                "update": true}))
                .unwrap();
            let e = svc.check_package_removals(&scope(), [&update]).unwrap_err();
            assert_eq!(listed(&e), shared);
        }

        /// With the live root unproven (no network), a removal that relies on a
        /// twin is refused to be retried, never done unrecorded.
        #[tokio::test]
        async fn v18n_327_a_twin_removal_waits_for_a_proven_live_root() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            install_twin(&svc);
            record_from(&svc, PKG);
            let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
                s.compose = Some(crate::settings::ComposeSection {
                    integrations_dir: concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/fixtures/compose-integrations"
                    )
                    .into(),
                    integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.into(),
                    integrations_repo: None,
                });
            })
            .await;
            let e = svc
                .remove_package(Parameters(remove_args(PKG)))
                .await
                .unwrap_err();
            let d = e.data.unwrap();
            assert_eq!(d["code"], "network_busy");
            assert_eq!(d["retry"], true);
            assert_eq!(svc.inner.packages.list("demo").unwrap().len(), 2);
        }

        /// Strict on the keys the leaf reads, and only those (the usd-yield to
        /// orbit-pro shape). The record holds four config keys; `morpho-vault-v1`
        /// reads only the math helper.
        #[tokio::test]
        async fn v18n_327_only_the_keys_the_leaf_reads_must_match() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            let math = "0x00000000000000000000000000000000000000aa";
            let lens = "0x00000000000000000000000000000000000000dd";
            let config: BTreeMap<String, String> = [
                (
                    "caliber_helper_address",
                    "0x00000000000000000000000000000000000000c0",
                ),
                (
                    "morpho_address",
                    "0x00000000000000000000000000000000000000c1",
                ),
                ("morpho_v2_liquidity_lens_address", lens),
                (MATH, math),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
            save(&svc, vec![]);
            for (twin, kept) in [
                (
                    serde_json::json!({ "morpho_v2_liquidity_lens_address": lens, MATH: math }),
                    true,
                ),
                (
                    serde_json::json!({ "morpho_v2_liquidity_lens_address": lens }),
                    false,
                ),
                (
                    serde_json::json!({ "morpho_v2_liquidity_lens_address": lens,
                        MATH: "0x00000000000000000000000000000000000000bb" }),
                    false,
                ),
            ] {
                let shared = install_twin_as(&svc, TWIN, twin.clone());
                record_from_with(&svc, PKG, config.clone());
                let got = svc.check_package_removals(&scope(), [&removal(None)]);
                if kept {
                    assert!(got.unwrap().is_empty(), "{twin}");
                } else {
                    assert_eq!(listed(&got.unwrap_err()), shared, "{twin}");
                }
            }
            // A leaf whose template can't be found offline: not the same.
            let shared = install_twin_as(
                &svc,
                TWIN,
                serde_json::json!({ "morpho_v2_liquidity_lens_address": lens, MATH: math }),
            );
            record_from_with(&svc, PKG, config.clone());
            let mut sc = stored(&svc);
            for p in sc.doc.positions.iter_mut() {
                p.instruction_key = "not-in-the-tree".into();
            }
            crate::compose::store_caliber(&svc.settings().state_dir(), "demo", &sc).unwrap();
            let e = svc
                .check_package_removals(&scope(), [&removal(None)])
                .unwrap_err();
            assert_eq!(listed(&e), shared);
        }

        /// A key the record took from the compiled-in seed (no package config
        /// names it) matches a twin that leaves it out too, or names the same seed
        /// value, and nothing else.
        #[tokio::test]
        async fn v18n_327_a_seed_resolved_key_is_equal_by_construction() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            save(&svc, vec![]);
            let seed = crate::compose::helper_default(1, MATH).unwrap();
            for (twin, kept) in [
                (serde_json::json!({}), true),
                (
                    serde_json::json!({ MATH: seed.to_ascii_uppercase().replacen("0X", "0x", 1) }),
                    true,
                ),
                (
                    serde_json::json!({ MATH: "0x00000000000000000000000000000000000000bb" }),
                    false,
                ),
            ] {
                let shared = install_twin_as(&svc, TWIN, twin.clone());
                record_from(&svc, PKG);
                let got = svc.check_package_removals(&scope(), [&removal(None)]);
                if kept {
                    assert!(got.unwrap().is_empty(), "{twin}");
                } else {
                    assert_eq!(listed(&got.unwrap_err()), shared, "{twin}");
                }
            }
        }

        /// Two named installed packages with conflicting config. The reference is
        /// the record's own config (what the leaf was composed with), never a merge
        /// of the named packages' configs.
        #[tokio::test]
        async fn v18n_327_the_reference_config_is_the_records_own() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            let aa = "0x00000000000000000000000000000000000000aa";
            let bb = "0x00000000000000000000000000000000000000bb";
            install_twin_as(&svc, PKG2, serde_json::json!({ MATH: bb }));
            let mut config = BTreeMap::new();
            config.insert(MATH.to_string(), aa.to_string());
            save(&svc, vec![]);
            for (twin, kept) in [(aa, true), (bb, false)] {
                let shared = install_twin_as(&svc, TWIN, serde_json::json!({ MATH: twin }));
                record_from_with(&svc, PKG, config.clone());
                // The record names PKG and PKG2 for every position.
                let mut sc = stored(&svc);
                for p in sc.doc.positions.iter_mut() {
                    p.also_from = vec![format!("package:{PKG2}")];
                }
                crate::compose::store_caliber(&svc.settings().state_dir(), "demo", &sc).unwrap();
                let both = remove_many(&[PKG, PKG2]);
                let got = svc.check_package_removals(&scope(), [&both]);
                if kept {
                    assert!(got.unwrap().is_empty(), "{twin}");
                } else {
                    assert_eq!(listed(&got.unwrap_err()), shared, "{twin}");
                }
            }
        }
        fn remove_many(ids: &[&str]) -> Intent {
            serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[],
                "remove_package_ids": ids}))
            .unwrap()
        }

        /// A twin the owner's style would not compose for a position does not keep
        /// it.
        #[tokio::test]
        async fn v18n_327_a_twin_narrowed_out_by_the_style_does_not_keep_the_position() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            save(&svc, vec![]);
            let layer = crate::onboard::layers::LAYERS[0];
            let shared = install_twin_as(&svc, layer, serde_json::json!({}));
            // The twin's positions are of a class the recorded style leaves out.
            let mut raw = serde_json::to_value(
                svc.inner
                    .packages
                    .list("demo")
                    .unwrap()
                    .iter()
                    .find(|p| p.package_id == layer)
                    .unwrap(),
            )
            .unwrap();
            for p in raw["manifest"]["chains"]["1"]["positions"]
                .as_array_mut()
                .unwrap()
            {
                p["asset_class"] = serde_json::json!("stock");
            }
            svc.inner
                .packages
                .install("demo", serde_json::from_value(raw).unwrap())
                .unwrap();
            record_from(&svc, PKG);
            assert!(
                svc.check_package_removals(&scope(), [&removal(None)])
                    .unwrap()
                    .is_empty(),
                "with no recorded style, every class is composed"
            );
            crate::onboard::layers::record_style(
                &svc.settings().state_dir(),
                crate::onboard::layers::Style::Saving,
            )
            .unwrap();
            let e = svc
                .check_package_removals(&scope(), [&removal(None)])
                .unwrap_err();
            assert_eq!(listed(&e), shared);
        }

        /// A removal next to another curator's twin goes through with nothing
        /// signed; the answer says, in the existing re-compose words, that adds
        /// stay held until a new root.
        #[tokio::test]
        async fn v18n_327_another_curators_twin_leaves_adds_held_and_says_so() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture_live(dir.path()).await;
            use crate::packages::{registry::InstalledPackage, test_support::*};
            let mut raw = demo_manifest(TWIN, Some("https://example.invalid/feed"));
            let pkg = demo_manifest(PKG, None);
            raw["chains"] = serde_json::json!({"1": pkg["chains"]["8453"].clone()});
            raw["chains"]["1"]["feed"] = raw_feed();
            raw["curator"]["id"] = serde_json::json!("othercurator");
            sign_manifest(&mut raw, VECTORS_KEY);
            let other = InstalledPackage {
                package_id: TWIN.into(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: serde_json::from_value(raw).unwrap(),
                content_hash: None,
                signed_manifest: None,
            };
            svc.inner.packages.install("demo", other).unwrap();
            record_from(&svc, PKG);
            let out = svc
                .remove_package(Parameters(remove_args(PKG)))
                .await
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&out.content[0].as_text().unwrap().text).unwrap();
            assert_eq!(
                body["next"],
                crate::tools::package_tools::HELD_AFTER_REMOVAL_NEXT,
                "{body}"
            );
            assert!(!body["held_positions"].as_array().unwrap().is_empty());
        }
        fn raw_feed() -> serde_json::Value {
            crate::packages::test_support::demo_manifest(TWIN, Some("https://example.invalid/feed"))
                ["chains"]["8453"]["feed"]
                .clone()
        }

        /// Inside composition the removal set must match the proven-live root's
        /// record; a root that moved since prepare is refused.
        #[tokio::test]
        async fn b10_a_removal_set_from_a_stale_root_is_refused_in_composition() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &["7"]);
            save(&svc, vec![entry("7", "0", "zero", "receipt_token_balance")]);
            let draft = stage(
                &svc,
                0,
                Change::Add {
                    intent: removal(None),
                },
            )
            .await
            .unwrap();
            let draft: crate::owner::checkout_drafts::Draft =
                serde_json::from_value(draft).unwrap();
            let held = super::doc(&[("7", &["package:dialectic/selected-prices"])]);
            let moved = super::doc(&[
                ("7", &["package:dialectic/selected-prices"]),
                ("9", &["package:dialectic/selected-prices"]),
            ]);
            let seven = vec!["7".to_string()];
            svc.removal_set_is_current("demo", &draft, &held, None, Some(&seven))
                .unwrap();
            for (record, requested) in [(&moved, Some(&seven)), (&held, None)] {
                let e = svc
                    .removal_set_is_current("demo", &draft, record, None, requested)
                    .unwrap_err();
                assert_eq!(e.data.unwrap()["code"], "root_changed");
            }
        }

        /// A package in both lists is a typed refusal; a package that isn't
        /// installed cannot be removed.
        #[tokio::test]
        async fn b10_both_lists_and_not_installed_are_typed() {
            let dir = tempfile::tempdir().unwrap();
            let svc = fixture(dir.path()).await;
            govern(&svc, &[]);
            let both: Intent = serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[PKG],
                "remove_package_ids":[PKG]}))
            .unwrap();
            let e = stage(&svc, 0, Change::Add { intent: both })
                .await
                .unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "package_in_both_lists");
            let other: Intent =
                serde_json::from_value(serde_json::json!({"kind":"permission_root",
                "gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[],
                "remove_package_ids":["nobody/none"]}))
                .unwrap();
            let e = stage(&svc, 0, Change::Add { intent: other })
                .await
                .unwrap_err();
            assert_eq!(e.data.unwrap()["code"], "package_not_installed");
        }
    }

    /// Only an update's confirm list covers changed positions, and only every
    /// one of them.
    #[test]
    fn b10_changed_positions_are_accepted_only_as_confirmed_on_an_update() {
        let draft = |update: Option<bool>, confirm: Option<Vec<&str>>| {
            let intent = Intent::PermissionRoot {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                package_ids: vec!["a/x".into()],
                perp_market_revision: None,
                module_cooldown_seconds: None,
                remove_package_ids: None,
                update,
                confirm_positions_with_value: None,
                confirm_changed_positions: confirm
                    .map(|c| c.iter().map(|s| s.to_string()).collect()),
            };
            crate::owner::checkout_drafts::Draft {
                schema_version: 1,
                scope: crate::owner::checkout_drafts::Scope {
                    safe: "demo".into(),
                    expected_safe: alloy::primitives::Address::with_last_byte(1),
                    expected_chain_id: 1,
                    module: alloy::primitives::Address::with_last_byte(2),
                },
                revision: 1,
                items: vec![crate::owner::checkout_drafts::Item {
                    id: "x".into(),
                    intent,
                }],
                digest: String::new(),
            }
        };
        let changed = vec![
            ("1".to_string(), "w".to_string()),
            ("2".to_string(), "w".to_string()),
        ];
        assert!(changes_confirmed(
            &draft(Some(true), Some(vec!["1", "2", "9"])),
            &changed
        ));
        assert!(!changes_confirmed(
            &draft(Some(true), Some(vec!["1"])),
            &changed
        ));
        assert!(!changes_confirmed(&draft(Some(true), None), &changed));
        // A plain add never accepts, even carrying a list.
        assert!(!changes_confirmed(
            &draft(None, Some(vec!["1", "2"])),
            &changed
        ));
        assert!(changes_confirmed(&draft(None, None), &[]));
    }

    /// An update's diff lists only the package's own positions.
    #[test]
    fn b10_the_update_diff_is_per_package() {
        let root_diff = serde_json::json!({
            "added": [["10", "package:a/x"], ["11", "package:b/y"]],
            "removed": ["1", "3"],
            "kept": ["2", "4", "5"],
            "changed": [{"position_id": "2", "what": "commands differ"}, {"position_id": "5", "what": "w"}],
            "previous_sources": {"1": ["package:a/x"], "2": ["package:a/x", "package:b/y"],
                "3": ["package:b/y"], "4": ["package:a/x"], "5": ["package:b/y"]},
        });
        let d = package_update_diff(
            "a/x",
            &root_diff,
            Some("1.0.0".into()),
            Some("1.1.0".into()),
        );
        assert_eq!(
            d,
            serde_json::json!({"package_id": "a/x", "from_version": "1.0.0", "to_version": "1.1.0",
                "added": ["10"], "removed": ["1"], "kept": ["2", "4"],
                "changed": [{"position_id": "2", "what": "commands differ"}]})
        );
    }
}
