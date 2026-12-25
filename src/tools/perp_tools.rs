//! Installed Hyperliquid markets and capabilities, attributed to the observed root.
use super::{Service, json_pretty};
use alloy::primitives::B256;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(test)]
const PACKAGE: &str = crate::perp_markets::PACKAGE;
#[cfg(test)]
const SOURCE: &str = crate::perp_markets::SOURCE;
use crate::packages::registry::InstalledPackage;
use crate::perp_markets::{is_template_package, is_template_source};

/// The one installed perps template package; two ids side by side are refused.
pub(crate) fn installed_template(
    installed: &[InstalledPackage],
) -> std::result::Result<Option<&InstalledPackage>, &'static str> {
    let mut found = installed
        .iter()
        .filter(|p| is_template_package(&p.package_id));
    let first = found.next();
    if found.next().is_some() {
        return Err(
            "Two Hyperliquid perps packages are installed on this Safe; keep only one before changing markets.",
        );
    }
    Ok(first)
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerpPermissionsArgs {
    pub safe: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchPerpMarketsArgs {
    /// Optional. Without it, or for a Safe on another network, the search
    /// still runs and `addable` says whether each market can be added later.
    #[serde(default)]
    pub safe: Option<String>,
    /// Exact DEX name; empty is native DEX 0.
    #[serde(default)]
    pub dex: String,
    /// Symbol text or exact numeric asset ID in the selected namespace.
    #[serde(default)]
    pub query: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavePerpMarketsArgs {
    pub safe: String,
    /// Exact verified active.root from which this complete list was derived.
    pub baseline_root: String,
    pub markets: Vec<crate::perp_markets::MarketRef>,
    /// #162: true (the default) keeps Orbit's signer, so Orbit can set
    /// stop-loss and take-profit orders; false leaves it out, and those
    /// orders are unavailable. Omitted: the saved choice, else true.
    #[serde(default)]
    pub with_signer: Option<bool>,
}
fn error(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}
use crate::settings_consent::DRAFT_LOCK;
impl Service {
    async fn perp_observed_root(&self, safe: &str) -> Result<B256, McpError> {
        let (name, _) = self.resolve_machine(Some(safe.into()))?;
        let cfg = self.machine_cfg(&name)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(error)?;
        let root = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if crate::chain::read_cache::chain_id(provider)
                .await
                .map_err(error)?
                != 999
            {
                return Err(error("HyperEVM mainnet chain identity mismatch"));
            }
            crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                .await
                .map_err(error)
        })
        .await
        .map_err(error)??;
        if !root.is_zero() {
            let libs = self.libraries();
            if libs.get(&name).is_none_or(|l| l.root() != root)
                || crate::compose::load_caliber_for_root(
                    &self.settings().state_dir(),
                    &name,
                    &format!("{root:?}"),
                )
                .is_none()
            {
                return Err(error(
                    "Active root provenance is unavailable; refresh the matching root before reviewing markets",
                ));
            }
        }
        Ok(root)
    }
    fn perp_binding_context(
        &self,
        safe: &str,
    ) -> Result<(alloy::primitives::Address, String, String), McpError> {
        let (name, _) = self.resolve_machine(Some(safe.into()))?;
        let cfg = self.machine_cfg(&name)?;
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return Err(error("Native perp selection requires HyperEVM mainnet"));
        }
        let installed = self.inner.packages.list(&name).map_err(error)?;
        let p = installed_template(&installed)
            .map_err(error)?
            .ok_or_else(|| error("Install the signed native perp template first"))?;
        if !matches!(
            p.manifest
                .metadata
                .permission_template
                .as_ref()
                .map(|t| &t.kind),
            Some(crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1)
        ) {
            return Err(error(
                "New markets require a newly signed hyperliquid_native_perps_v1 package; existing versions cannot expand",
            ));
        }
        crate::packages::validate_permission_template(&p.manifest).map_err(error)?;
        Ok((
            cfg.safe,
            p.content_hash.clone().ok_or_else(|| {
                error("Installed manifest content hash is unavailable; reinstall before review")
            })?,
            p.package_id.clone(),
        ))
    }
}

fn action_group(action: &str) -> Option<&'static str> {
    match action {
        "deposit_usdc_for_perp" | "transfer_usdc_spot_to_perp" => Some("deposit"),
        "withdraw_usdc_to_evm" | "transfer_usdc_perp_to_spot" => Some("withdraw"),
        "place_limit_order" | "cancel_order" | "cancel_order_by_oid" | "close_position" => {
            Some("trade")
        }
        _ => None,
    }
}

fn market(position: &crate::packages::PackagePosition) -> Option<Value> {
    if position.instruction_key != "hyperliquid-perp" {
        return None;
    }
    let label = position.vars.get("label")?.as_str()?.trim();
    let asset = position.vars.get("asset")?.as_str()?.parse::<u32>().ok()?;
    let scale = position
        .vars
        .get("sz_scale_factor")?
        .as_str()?
        .parse::<u64>()
        .ok()?;
    if label.is_empty() || scale == 0 {
        return None;
    }
    Some(
        json!({"position_id":position.position_id,"label":label,"asset":asset,"size_scale_factor":scale,
            // The perp dex the asset id encodes (0 is the default dex).
            "dex":crate::packages::dex_of_asset(asset)}),
    )
}

fn active_actions(
    lib: &crate::instructions::InstructionLibrary,
    doc: &crate::compose::CaliberDoc,
) -> Vec<Value> {
    lib.iter().filter_map(|action| {
        if action.protocol != "hyperliquid" { return None; }
        let id = action.instruction.position_id.to_string();
        let position = doc.positions.iter().find(|p| p.position_id == id && is_template_source(&p.source))?;
        let group = action_group(&action.action)?;
        // Group labels never confer permission: rows come only from actual leaves
        // in a library already matched to the observed chain root.
        Some(json!({"position_id":id,"action":action.action,"name":action.qualified_name,
            "label":position.description,"group":group,"leaf_hash":format!("{:?}",action.leaf_hash)}))
    }).collect()
}

fn verified_active(
    lib: &crate::instructions::InstructionLibrary,
    stored: &crate::compose::StoredCaliber,
    root: B256,
    installed: bool,
) -> Value {
    if root.is_zero()
        || lib.root() != root
        || stored.produced_root.parse::<B256>().ok() != Some(root)
    {
        return json!({"status":"unknown","actions":[],"market_position_ids":[]});
    }
    let actions = if installed {
        active_actions(lib, &stored.doc)
    } else {
        vec![]
    };
    let ids: Vec<_> = if installed {
        stored
            .doc
            .positions
            .iter()
            .filter(|p| is_template_source(&p.source) && p.instruction_key == "hyperliquid-perp")
            .map(|p| p.position_id.clone())
            .collect()
    } else {
        vec![]
    };
    let markets: Vec<_> = stored.doc.positions.iter().filter(|p| installed && is_template_source(&p.source) && p.instruction_key=="hyperliquid-perp")
        .map(|p| json!({"position_id":p.position_id,"label":p.description,"asset":p.vars.get("asset").and_then(|s|s.parse::<u32>().ok()),"size_scale_factor":p.vars.get("sz_scale_factor").and_then(|s|s.parse::<u64>().ok())})).collect();
    json!({"status":"verified","root":format!("{root:?}"),"actions":actions,"market_position_ids":ids,"markets":markets})
}

/// Where the "can this market be added" answer comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemplateSource {
    Installed,
    Catalog,
    /// The installed package predates the native template.
    Legacy,
    /// Every published version predates the native template.
    PublishedLegacy,
    Unknown,
}

impl TemplateSource {
    fn label(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Catalog => "catalog",
            Self::Legacy | Self::PublishedLegacy => "legacy",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether this installed manifest binds native perp markets.
pub(crate) fn binds_perp_markets(m: &crate::packages::PackageManifest) -> bool {
    is_native_template(m)
}

#[path = "perp_leverage.rs"]
pub(crate) mod perp_leverage;

fn is_native_template(m: &crate::packages::PackageManifest) -> bool {
    matches!(
        m.metadata.permission_template.as_ref().map(|t| &t.kind),
        Some(crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1)
    ) && crate::packages::validate_permission_template(m).is_ok()
}

/// The installed package decides when there is one; otherwise any published
/// version with the signed native template; otherwise nobody can say.
fn template_source(
    installed: Option<&crate::packages::PackageManifest>,
    catalog: &[crate::packages::PackageManifest],
) -> TemplateSource {
    match installed {
        Some(m) if is_native_template(m) => TemplateSource::Installed,
        Some(_) => TemplateSource::Legacy,
        None if catalog.iter().any(is_native_template) => TemplateSource::Catalog,
        None if !catalog.is_empty() => TemplateSource::PublishedLegacy,
        None => TemplateSource::Unknown,
    }
}

/// Published versions of the perps package whose curator is pinned. An
/// unpinned curator's manifest proves integrity only, not identity, so it
/// never says a market can be added (`select_setup_packages` refuses the same
/// packages); with none left the answer is unknown.
fn published_templates(
    catalog: crate::packages::catalog::Catalog,
) -> Vec<crate::packages::PackageManifest> {
    if catalog.unpinned.iter().any(|w| {
        crate::perp_markets::PERP_TEMPLATE_PACKAGES
            .iter()
            .any(|id| w.starts_with(&format!("{id} ")))
    }) {
        return vec![];
    }
    catalog
        .packages
        .into_iter()
        .filter(|m| is_template_package(&m.package_id))
        .collect()
}

/// `addable` and its one plain sentence. Never "enabled": adding a market
/// still needs your approval.
fn addable(compatible: bool, source: TemplateSource) -> (&'static str, &'static str) {
    match (source, compatible) {
        (TemplateSource::Unknown, _) => (
            "unknown",
            "Install the Hyperliquid perps package to check whether this market can be added.",
        ),
        (TemplateSource::Legacy, _) => (
            "no",
            "This version of the Hyperliquid perps package can't add new markets.",
        ),
        (TemplateSource::PublishedLegacy, _) => (
            "no",
            "The published versions of the Hyperliquid perps package can't add new markets.",
        ),
        (_, false) => ("no", "This market can't be added; see the reason."),
        (TemplateSource::Installed, true) => {
            ("yes", "Can be added to this Safe once you approve it.")
        }
        (TemplateSource::Catalog, true) => (
            "yes",
            "Can be added after setup on HyperEVM, once you approve it.",
        ),
    }
}

#[tool_router(router=perp_permissions_tool_router,vis="pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Get Hyperliquid permission status for safe. Top-level markets are installed prototypes, not active grants. Use verified active.markets as the retention baseline, resolving exact identities through search. Enabled Deposit, Withdraw and Trade rows require the loaded library and persisted caliber to match the observed chain root. Unknown roots never imply enabled actions. For legacy signed packages use explicit package position_ids. When market_binding_supported is true, search_perp_markets verifies identities; save_perp_markets takes the complete desired list, then whole-package compose_root with its revision, keep_existing:true and no position_ids or remove_position_ids; the owner approves the list when they sign the batch, and `approval` says where it stands. Empty lists remove markets, skip preserves active permissions. Owner execution and finalize_root_update activate the root. No signing or trading."
    )]
    pub(crate) async fn get_perp_permissions(
        &self,
        Parameters(args): Parameters<PerpPermissionsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (name, _) = self.resolve_machine(Some(args.safe))?;
        let cfg = self.machine_cfg(&name)?;
        let settings = self.settings();
        let installed =
            self.inner.packages.list(&name).map_err(|e| {
                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
            })?;
        let package = installed_template(&installed).map_err(error)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain);
        let section = package.and_then(|p| chain_id.and_then(|id| p.manifest.chain_section(id)));
        let markets: Vec<_> = section
            .into_iter()
            .flat_map(|s| s.positions.iter())
            .filter_map(market)
            .collect();
        let unsupported: Vec<_> = section
            .into_iter()
            .flat_map(|s| s.positions.iter())
            .filter(|p| p.instruction_key == "hyperliquid-perp" && market(p).is_none())
            .map(|p| p.position_id.clone())
            .collect();
        let held_ref = settings
            .compose
            .as_ref()
            .map(|c| c.integrations_ref.as_str())
            .unwrap_or(crate::compose::REVIEWED_INTEGRATIONS_REF);
        let source_issue = package.and_then(|p| {
            crate::packages::composable_against(
                &p.manifest,
                &crate::compose::configured_source(&settings),
                held_ref,
            )
        });
        let mut active = json!({"status":"unknown","reason":"Current root could not be verified","actions":[],"market_position_ids":[]});
        let providers = self.providers();
        if let Ok(provider) = providers.get(&cfg.chain) {
            let observed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                if Some(crate::chain::read_cache::chain_id(provider).await.ok()?) != chain_id {
                    return None;
                }
                crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                    .await
                    .ok()
            })
            .await
            .ok()
            .flatten();
            if let Some(root) = observed {
                if root == B256::ZERO {
                    active = json!({"status":"absent","root":format!("{root:?}"),"actions":[],"market_position_ids":[]});
                } else {
                    let libs = self.libraries();
                    if let Some(lib) = libs.get(&name).filter(|l| l.root() == root)
                        && let Some(stored) = crate::compose::load_caliber_for_root(
                            &settings.state_dir(),
                            &name,
                            &format!("{root:?}"),
                        )
                    {
                        active = verified_active(lib, &stored, root, package.is_some());
                    }
                }
            }
        }
        let market_binding_supported = self.perp_binding_context(&name).is_ok();
        let draft = if chain_id == Some(999) {
            crate::perp_markets::load(&settings.state_dir(), cfg.safe).map_err(error)?
        } else {
            None
        };
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &json!({
                "safe":name,"chain":cfg.chain,"package_installed":package.is_some(),"package_version":package.map(|p| &p.version),
                "market_binding_supported":market_binding_supported,"draft":draft,
                // The most markets save_perp_markets accepts for one wallet.
                "max_markets":crate::perp_markets::MAX_MARKETS,
                // The same sentence save_perp_markets returns, so the list can be shown with it.
                "leverage":package.is_some().then(|| self.perp_leverage_sentence(Some(&name))),"markets":markets,"unsupported_market_positions":unsupported,"source_issue":source_issue,
                "can_review":section.is_some() && source_issue.is_none() && unsupported.is_empty() && active["status"] == "verified",
                "active":active,"compiler_check":"Market changes must pass normal root compilation and preservation checks before owner review.",
                // The package's signer choice, when it declares the step.
                "signer_step": json!({
                    "declared": package.is_some_and(|p| crate::packages::activation_steps::declares_steps(&p.manifest, 999)),
                    "without_signer": draft.as_ref().is_some_and(|d| d.without_signer),
                    "with": crate::perp_markets::WITH_SIGNER_CHOICE,
                    "without": crate::perp_markets::WITHOUT_SIGNER_CHOICE,
                }),
                // How the saved list is approved; read-only.
                "approval":if chain_id == Some(999) {self.settings_approval(crate::settings_consent::Kind::PerpMarkets, crate::perp_markets::CHAIN, Some(&name), Some(cfg.safe))} else {Value::Null},
                "next":crate::settings_consent::READ_NEXT
            }),
        ))]))
    }
    #[tool(
        description = "READ. Search authoritative Hyperliquid mainnet perp metadata by symbol or asset ID in an explicit DEX namespace. Works with no safe, or a safe on another network: each row's addable (yes|no|unknown) says whether the market can be added later, from the installed package or else the published catalog. Returns verified identity, precision, collateral/action compatibility and rejection reasons. Discovery grants nothing. Builder DEXs are supported only where the installed package declares them; isolated-only and delisted markets are unsupported."
    )]
    pub(crate) async fn search_perp_markets(
        &self,
        Parameters(args): Parameters<SearchPerpMarketsArgs>,
    ) -> Result<CallToolResult, McpError> {
        if args.query.len() > 128 {
            return Err(error("Search text is too long"));
        }
        // Free checks first: bad input never costs a catalog call.
        crate::perp_markets::check_dex_name(&args.dex).map_err(error)?;
        let installed = match args.safe.as_deref() {
            Some(safe) => {
                let (name, _) = self.resolve_machine(Some(safe.into()))?;
                let cfg = self.machine_cfg(&name)?;
                if crate::chain::chain_id_for(&cfg.chain) == Some(999) {
                    self.inner
                        .packages
                        .list(&name)
                        .map_err(error)?
                        .into_iter()
                        .find(|p| is_template_package(&p.package_id))
                        .map(|p| p.manifest)
                } else {
                    None
                }
            }
            None => None,
        };
        let catalog: Vec<crate::packages::PackageManifest> = if installed.is_none() {
            let settings = self.settings();
            self.fetch_catalog(&settings)
                .await
                .map(published_templates)
                .unwrap_or_default()
        } else {
            vec![]
        };
        let source = template_source(installed.as_ref(), &catalog);
        // The installed template's signed block decides which HIP-3 markets can be added.
        let declared = installed
            .as_ref()
            .and_then(|m| m.chain_section(999))
            .and_then(|s| s.hyperliquid.clone());
        let (snapshot, declared_dexes) =
            crate::perp_markets::fetch_in_with_dexes(&args.dex, declared.as_ref())
                .await
                .map_err(error)?;
        let query = args.query.trim().to_ascii_lowercase();
        let rows: Vec<Value> = snapshot
            .candidates
            .iter()
            .filter(|c| {
                query.is_empty()
                    || c.market.name.to_ascii_lowercase().contains(&query)
                    || query.parse::<u32>().ok() == Some(c.market.asset_id)
            })
            .map(|c| {
                let (verdict, note) = addable(c.compatible, source);
                let mut row = serde_json::to_value(c).unwrap_or_default();
                row["addable"] = json!(verdict);
                row["addable_note"] = json!(note);
                row
            })
            .collect();
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &json!({"environment":"mainnet","dex":args.dex,"metadata_snapshot_digest":snapshot.digest,
                // The other dexes the installed package declares, by name; null when one of them
                // can't be named, so a reader stops instead of assuming there are none.
                "declared_dexes":declared_dexes,
                "template_source": source.label(),"markets":rows}),
        ))]))
    }
    #[tool(
        description = "WRITE local draft only. For safe, save the COMPLETE desired Hyperliquid markets list using exact MarketRef identities returned by search_perp_markets and baseline_root from the verified active.root used to construct the list. A changed root refuses the save; refresh and review all active markets again. Fresh metadata validates native namespace, status, precision and USDC action fit. Empty list proposes removal of all market permissions while preserving cash actions. Show the complete list and the leverage sentence (markets set no leverage; only the mandate limits it) to the user, then compose with the returned revision; the user approves the list when they sign the batch. with_signer (default true, the saved choice when omitted) keeps Orbit's signer so it can set stop-loss and take-profit orders; false leaves it out and those orders are unavailable; if Orbit's signer is already registered on the Hyperliquid account, false does not remove it and Orbit keeps using it: the reply then carries signer_still_registered and signer_next (its removal). Show signer_choice to the user. Saving does not grant root authority."
    )]
    pub(crate) async fn save_perp_markets(
        &self,
        Parameters(args): Parameters<SavePerpMarketsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (safe, hash, package_id) = self.perp_binding_context(&args.safe)?;
        let declared = {
            let (name, _) = self.resolve_machine(Some(args.safe.clone()))?;
            let installed = self.inner.packages.list(&name).map_err(error)?;
            installed_template(&installed)
                .map_err(error)?
                .and_then(|p| p.manifest.chain_section(999)?.hyperliquid.clone())
        };
        let snapshot = crate::perp_markets::fetch_declared(declared.as_ref())
            .await
            .map_err(error)?;
        let baseline_root = self.perp_observed_root(&args.safe).await?;
        let expected = args.baseline_root.parse::<B256>().map_err(error)?;
        crate::perp_markets::require_observed_baseline(expected, baseline_root).map_err(error)?;
        let _guard = DRAFT_LOCK.lock().map_err(error)?;
        let state = self.settings().state_dir();
        // An omitted choice keeps the saved one.
        let without_signer = match args.with_signer {
            Some(with) => !with,
            None => crate::perp_markets::load(&state, safe)
                .ok()
                .flatten()
                .is_some_and(|d| d.without_signer),
        };
        let draft = crate::perp_markets::save_at_root(
            &state,
            safe,
            hash,
            &args.markets,
            &snapshot,
            baseline_root,
            without_signer,
        )
        .map_err(error)?;
        // A decline remembers the Safe's next transaction number, so only a registration of
        // Orbit's key executed from then on clears it. Unreadable: nothing clears it.
        // Read after the save, so the number is never older than the choice. A read-only build
        // registers no key, so its declines are never cleared.
        drop(_guard);
        #[cfg(feature = "write")]
        if without_signer
            && let Ok(cfg) = self.machine_cfg(&args.safe)
            && let Some(nonce) = self.safe_nonce(&cfg).await
        {
            let _guard = DRAFT_LOCK.lock().map_err(error)?;
            crate::perp_markets::stamp_decline(&state, safe, &draft.revision, nonce)
                .map_err(error)?;
        }
        // "Without Orbit's signer" saved while Hyperliquid lists Orbit's key: the key stays
        // registered and Orbit keeps using it; the reply says so and offers the removal.
        #[cfg(feature = "write")]
        let still_registered: Option<&str> = if draft.without_signer
            && let Ok((machine, _)) = self.resolve_machine(Some(args.safe.clone()))
            && let Ok(cfg) = self.machine_cfg(&args.safe)
        {
            let orbit = self.orbit_hl_wallets(&cfg);
            match crate::reads::hypercore::extra_agents(cfg.safe).await {
                Ok((agents, _)) => {
                    let listed: Vec<alloy::primitives::Address> = agents
                        .iter()
                        .map(|a| a.address)
                        .filter(|a| orbit.contains(a))
                        .collect();
                    (!listed.is_empty()).then(|| {
                        if self.declined_key_listed_since(&machine, cfg.safe, listed) {
                            crate::owner::hyperliquid_signer::DECLINED_STILL_LISTED
                        } else {
                            crate::owner::hyperliquid_signer::DECLINED_STILL_REGISTERED
                        }
                    })
                }
                Err(_) => None,
            }
        } else {
            None
        };
        #[cfg(not(feature = "write"))]
        let still_registered: Option<&str> = None;
        let mut reply = json!({"revision":draft.revision,"draft":draft,"owner_execution_required":true,
                "next":format!("Call compose_root with perp_market_revision=\"{}\", add_packages only {} and keep_existing:true; the owner approves the list when they sign the batch.", draft.revision, package_id),
                "leverage":self.perp_leverage_sentence(Some(&args.safe)),
                "signer_choice": if draft.without_signer { crate::perp_markets::WITHOUT_SIGNER_CHOICE } else { crate::perp_markets::WITH_SIGNER_CHOICE }});
        if let Some(sentence) = still_registered {
            reply["signer_still_registered"] = json!(sentence);
            reply["signer_next"] = json!("prepare_hyperliquid_signer_removal");
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            // The revision compose_root's perp_market_revision takes. A compose that names
            // no package never binds a changed list, so the hint names the installed perps package.
            &reply,
        ))]))
    }
    #[tool(
        description = "WRITE local skip for safe only. Skip the Hyperliquid market draft, clearing its confirmation and preserving active permissions. This does not remove markets or execute an owner update."
    )]
    pub(crate) async fn skip_perp_markets(
        &self,
        Parameters(args): Parameters<PerpPermissionsArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.skip_perp_markets_by(args, false)
    }

    /// The owner page's Cancel changes: the owner's own skip, which may also cancel a "without
    /// Orbit's signer" choice the Safe never approved. The owner page exists only in the
    /// read-write build.
    #[cfg(feature = "write")]
    pub(crate) async fn skip_perp_markets_from_owner_page(
        &self,
        args: PerpPermissionsArgs,
    ) -> Result<CallToolResult, McpError> {
        self.skip_perp_markets_by(args, true)
    }

    fn skip_perp_markets_by(
        &self,
        args: PerpPermissionsArgs,
        by_owner: bool,
    ) -> Result<CallToolResult, McpError> {
        let (safe, hash, _) = self.perp_binding_context(&args.safe)?;
        let _guard = DRAFT_LOCK.lock().map_err(error)?;
        crate::perp_markets::skip(&self.settings().state_dir(), safe, hash, by_owner)
            .map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &json!({"skipped":true,"active_unchanged":true}),
        ))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn native(m: &mut crate::packages::PackageManifest) {
        m.metadata.permission_template = Some(crate::packages::PermissionTemplate {
            kind: crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1,
        });
    }

    fn prototype() -> crate::packages::PackageManifest {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap()
    }

    #[test]
    fn only_a_native_market_template_binds_perp_markets() {
        let mut signed = prototype();
        assert!(!binds_perp_markets(&signed));
        native(&mut signed);
        assert!(binds_perp_markets(&signed));
    }

    #[test]
    fn addable_comes_from_the_installed_template_then_the_catalog_then_unknown() {
        let legacy = prototype();
        let mut signed = prototype();
        native(&mut signed);
        assert_eq!(
            template_source(Some(&signed), &[]),
            TemplateSource::Installed
        );
        assert_eq!(
            template_source(Some(&legacy), &[signed.clone()]),
            TemplateSource::Legacy
        );
        assert_eq!(
            template_source(None, &[legacy.clone(), signed.clone()]),
            TemplateSource::Catalog
        );
        assert_eq!(
            template_source(None, &[legacy]),
            TemplateSource::PublishedLegacy
        );
        assert_eq!(template_source(None, &[]), TemplateSource::Unknown);
        assert_eq!(addable(true, TemplateSource::Catalog).0, "yes");
        assert!(
            addable(true, TemplateSource::Catalog)
                .1
                .contains("after setup")
        );
        assert_eq!(addable(false, TemplateSource::Installed).0, "no");
        assert_eq!(addable(true, TemplateSource::Legacy).0, "no");
        assert_eq!(addable(true, TemplateSource::Unknown).0, "unknown");
        for source in [
            TemplateSource::Installed,
            TemplateSource::Catalog,
            TemplateSource::Legacy,
            TemplateSource::Unknown,
        ] {
            for compatible in [true, false] {
                let (_, note) = addable(compatible, source);
                assert!(
                    !note.contains("enabled"),
                    "addable never reads as enabled: {note}"
                );
            }
        }
    }

    fn catalog_of(
        packages: Vec<crate::packages::PackageManifest>,
        unpinned: Vec<String>,
    ) -> crate::packages::catalog::Catalog {
        crate::packages::catalog::Catalog {
            packages,
            rejected: vec![],
            no_longer_offered: vec![],
            unpinned,
            content_hashes: Default::default(),
            generated_at: None,
            raw_manifests: Default::default(),
        }
    }

    #[test]
    fn an_unpinned_catalog_package_never_says_a_market_can_be_added() {
        let mut signed = prototype();
        native(&mut signed);
        assert_eq!(signed.package_id, PACKAGE);
        let pinned = published_templates(catalog_of(vec![signed.clone()], vec![]));
        assert_eq!(template_source(None, &pinned), TemplateSource::Catalog);
        let unpinned = published_templates(catalog_of(
            vec![signed],
            vec![format!(
                "{PACKAGE} (curator 'x', UNPINNED key 0x00 — signature proves integrity only)"
            )],
        ));
        assert!(unpinned.is_empty());
        assert_eq!(template_source(None, &unpinned), TemplateSource::Unknown);
        assert_eq!(addable(true, TemplateSource::Unknown).0, "unknown");
    }

    #[test]
    fn addable_notes_speak_to_you_and_name_published_versions() {
        assert!(
            addable(true, TemplateSource::Installed)
                .1
                .contains("once you approve it")
        );
        assert!(
            addable(true, TemplateSource::Catalog)
                .1
                .contains("once you approve it")
        );
        assert_eq!(addable(true, TemplateSource::PublishedLegacy).0, "no");
        assert!(
            addable(true, TemplateSource::PublishedLegacy)
                .1
                .contains("published versions")
        );
        assert_eq!(TemplateSource::PublishedLegacy.label(), "legacy");
        for source in [
            TemplateSource::Installed,
            TemplateSource::Catalog,
            TemplateSource::Legacy,
            TemplateSource::PublishedLegacy,
            TemplateSource::Unknown,
        ] {
            for compatible in [true, false] {
                assert!(!addable(compatible, source).1.contains("owners"));
            }
        }
    }

    fn files(dir: &std::path::Path) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
        let mut out = vec![];
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap().flatten() {
                let meta = entry.metadata().unwrap();
                if meta.is_dir() {
                    stack.push(entry.path());
                } else {
                    out.push((entry.path(), meta.len(), meta.modified().unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    /// With no Safe, or a Safe on another network, a bad DEX name is refused
    /// before any catalog call, and nothing is written.
    #[tokio::test]
    async fn a_search_with_no_safe_refuses_bad_input_before_any_catalog_call_and_writes_nothing() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let catalog = format!("http://{}/catalog.json", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                axum::Json(serde_json::json!({"schema_version":"1","packages":[]}))
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.packages.catalog_url = Some(catalog.clone());
        })
        .await;
        let before = files(dir.path());
        for safe in [None, Some("demo".to_string())] {
            let args: SearchPerpMarketsArgs = serde_json::from_value(
                serde_json::json!({"safe": safe, "dex": "not a dex!", "query": "BTC"}),
            )
            .unwrap();
            let err = svc
                .search_perp_markets(Parameters(args))
                .await
                .expect_err("a bad DEX name is refused");
            assert!(err.message.contains("Invalid DEX name"), "{}", err.message);
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "no catalog call on bad input"
        );
        assert_eq!(files(dir.path()), before, "the search writes nothing");
        // The counter is live: a real catalog read is observed.
        let _ = svc.fetch_catalog(&svc.settings()).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[test]
    fn the_search_safe_argument_is_optional() {
        let args: SearchPerpMarketsArgs =
            serde_json::from_value(serde_json::json!({"query": "BTC"})).unwrap();
        assert!(args.safe.is_none());
    }
    #[tokio::test]
    async fn pending_rejected_and_confirmed_roots_keep_exact_action_sets() {
        use crate::{
            compose::{CaliberDoc, CaliberPosition, StoredCaliber},
            instructions::InstructionLibrary,
            settings::RootfileSource,
        };
        let base: transpiler::types::Rootfile =
            toml::from_str(include_str!("../../tests/fixtures/base_rootfile.toml")).unwrap();
        let instruction = base.all_instructions()[0].inner.clone();
        let temp = tempfile::tempdir().unwrap();
        let mut roots = Vec::new();
        for include_market in [true, false] {
            let mut file = transpiler::types::Rootfile::default();
            let mut positions = vec![];
            for (id, action, key) in [
                ("1100", "deposit_usdc_for_perp", "hyperliquid-cash"),
                ("1101", "close_position", "hyperliquid-perp"),
            ] {
                if !include_market && id == "1101" {
                    continue;
                }
                let mut instruction = instruction.clone();
                instruction.position_id = id.parse().unwrap();
                file.instructions
                    .entry("hyperliquid".into())
                    .or_default()
                    .entry(action.into())
                    .or_default()
                    .insert(id.into(), instruction);
                positions.push(CaliberPosition {
                    position_id: id.into(),
                    group_id: "0".into(),
                    description: id.into(),
                    instruction_key: key.into(),
                    vars: Default::default(),
                    position_tokens: vec![],
                    tags: vec![],
                    source: SOURCE.into(),
                    also_from: Vec::new(),
                });
            }
            let path = temp.path().join(format!("{include_market}.toml"));
            std::fs::write(&path, toml::to_string(&file).unwrap()).unwrap();
            let lib = InstructionLibrary::load(&RootfileSource::Local(path))
                .await
                .unwrap();
            let stored = StoredCaliber {
                produced_root: format!("{:?}", lib.root()),
                integrations_ref: "test".into(),
                doc: CaliberDoc {
                    chain_id: 999,
                    caliber_address: String::new(),
                    positions,
                    package_config: Default::default(),
                },
            };
            roots.push((lib, stored));
        }
        let (old, old_doc) = &roots[0];
        let (new, new_doc) = &roots[1];
        // A prepared/rejected update has no bearing on the observed active root.
        for _phase in ["pending", "rejected"] {
            assert_eq!(
                verified_active(old, old_doc, old.root(), true)["actions"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(
                verified_active(new, new_doc, old.root(), true)["status"],
                "unknown"
            );
        }
        assert_eq!(
            verified_active(old, new_doc, old.root(), true)["status"],
            "unknown"
        );
        assert_eq!(
            verified_active(new, new_doc, new.root(), true)["actions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(new.get("hyperliquid.close_position.1101").is_err());
        assert_eq!(
            old.get("hyperliquid.deposit_usdc_for_perp.1100")
                .unwrap()
                .leaf_hash,
            new.get("hyperliquid.deposit_usdc_for_perp.1100")
                .unwrap()
                .leaf_hash
        );
        assert_ne!(old.root(), new.root());
        assert!(
            verified_active(new, new_doc, new.root(), false)["actions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn unsupported_actions_do_not_acquire_a_group() {
        // The signer step's verb is a package step, never a deposit, withdraw or trade permission.
        assert_eq!(action_group(crate::perp_markets::SIGNER_VERB), None);
        assert_eq!(action_group("add_api_wallet"), None);
        assert_eq!(action_group("deposit_usdc_for_perp"), Some("deposit"));
        assert_eq!(action_group("withdraw_usdc_to_evm"), Some("withdraw"));
        assert_eq!(action_group("close_position"), Some("trade"));
    }
    #[test]
    fn markets_require_signed_fixed_metadata() {
        let mut p: crate::packages::PackagePosition = serde_json::from_value(json!({"instructionKey":"hyperliquid-perp","positionId":"37","vars":{"label":"A declared market","asset":"123","sz_scale_factor":"1000"}})).unwrap();
        assert_eq!(market(&p).unwrap()["asset"], 123);
        p.vars.remove("asset");
        assert!(market(&p).is_none());
        p.vars.insert("asset".into(), json!("${runtime.asset}"));
        assert!(market(&p).is_none());
    }
}
