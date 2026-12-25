//! Marketplace package tools: catalog, audit, install, health, prices, remove.
//!
//! Beside the tool Service because install and audit need providers, the
//! registry, credentials and the feed cache. Package types stay in
//! `crate::packages`.

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

use super::{
    AuditPackageArgs, AuditRollup, GetPackageArgs, GetPackagePricesArgs, InstallPackageArgs,
    ListPackagesArgs, PackageHealthArgs, RemovePackageArgs, Service, json_pretty,
    spawn_package_poller, update_available,
};

/// When each token's symbol was last read on chain, this process.
static TOKEN_META_TRIED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(u64, String), std::time::Instant>>,
> = std::sync::LazyLock::new(Default::default);
/// How long an answer waits for symbol reads.
const TOKEN_META_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// The bound on one read (and on finding a reference connection).
const TOKEN_META_READ: std::time::Duration = std::time::Duration::from_secs(5);
/// A token whose read failed is tried again only after this.
const TOKEN_META_RETRY: std::time::Duration = std::time::Duration::from_secs(3600);

#[tool_router(router = package_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Browse the marketplace package catalog: curator-signed strategy packages (curated positions + optional data feed + declared runtime requirements + recommended mandate). Filter by strategy_type/asset/chain/tier. Every manifest's curator signature is verified at fetch time — the catalog host is untrusted; entries failing verification appear under `rejected` and can never be installed. Packages the curator retired (their latest version is not active) are left out of `packages` and listed under `no_longer_offered`: they are not rejections, they can't be newly installed, and Safes that already have them keep working."
    )]
    pub(crate) async fn list_packages(
        &self,
        Parameters(args): Parameters<ListPackagesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        // Before any Safe exists there is no access key yet, and setup gets one
        // as part of setup. Say so, instead of sending the owner to buy a key
        // before they have seen the packages.
        #[cfg(feature = "write")]
        if let Some(answer) = self.catalog_waits_for_setup(&settings) {
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &answer,
            ))]));
        }
        let cat = self.fetch_catalog(&settings).await?;
        let installed = self.installed_index(&settings)?;
        let filtered = crate::packages::catalog::filter(
            &cat.packages,
            &crate::packages::catalog::CatalogFilter {
                strategy_type: args.strategy_type.as_deref(),
                asset: args.asset.as_deref(),
                chain: args.chain,
                tier: args.tier.as_deref(),
            },
        );
        let packages: Vec<serde_json::Value> = filtered
            .iter()
            .map(|m| {
                let installed_on: Vec<&String> = installed
                    .iter()
                    .filter(|(_, p)| p.package_id == m.package_id)
                    .map(|(machine, _)| machine)
                    .collect();
                let update_available = installed
                    .iter()
                    .filter(|(_, p)| p.package_id == m.package_id)
                    .any(|(_, p)| update_available(m, p));
                // An earlier-Orbit install this catalog could not confirm
                // exactly (fetching it above already tried).
                let needs_recheck_on: Vec<&String> = installed
                    .iter()
                    .filter(|(_, p)| p.package_id == m.package_id)
                    .filter(|(_, p)| {
                        matches!(
                            p.pinned_trust(&settings.packages.trusted_curators),
                            crate::packages::registry::InstallTrust::NeedsReverification
                        )
                    })
                    .map(|(machine, _)| machine)
                    .collect();
                serde_json::json!({
                    "package_id": m.package_id,
                    "version": m.version,
                    "name": m.metadata.name,
                    "description": m.metadata.description,
                    "owner_summary": m.metadata.owner_summary,
                    "strategy_type": m.metadata.strategy_type,
                    "asset_universe": m.metadata.asset_universe,
                    "chains": m.chain_ids(),
                    "risk_profile": m.metadata.risk_profile,
                    "tier": m.metadata.tier,
                    "curator": { "id": m.curator.id, "pubkey": format!("{:?}", m.curator.pubkey) },
                    "content_only": m.is_content_only(),
                    "integrations_ref": m.metadata.integrations_ref,
                    // `min_tier: "free"` is a positive statement; null means
                    // the manifest does not declare a tier. Never fabricate
                    // "free" for a silent manifest, even though an absent
                    // `access` RESOLVES to free for entitlement.
                    "access_min_tier": crate::packages::declared_min_tier(m),
                    "requires_paid_entitlement": crate::packages::requires_paid_entitlement(m),
                    "installed_on": installed_on,
                    "update_available": update_available,
                    "needs_recheck_on": needs_recheck_on,
                })
            })
            .collect();
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "catalog": settings.packages.catalog_url,
                "packages": packages,
                "rejected": cat.rejected,
                // Retired by the curator; never counted as rejected.
                "no_longer_offered": cat
                    .no_longer_offered
                    .iter()
                    .map(|e| {
                        let installed_on: Vec<&String> = installed
                            .iter()
                            .filter(|(_, p)| p.package_id == e.package_id)
                            .map(|(machine, _)| machine)
                            .collect();
                        serde_json::json!({
                            "package_id": e.package_id,
                            "version": e.version,
                            "status": e.status,
                            "installed_on": installed_on,
                            "note": crate::packages::catalog::NO_LONGER_OFFERED,
                        })
                    })
                    .collect::<Vec<_>>(),
                "unpinned_curators": cat.unpinned,
                "needs_recheck": self.installs_needing_recheck(&settings),
                "note": "signatures verified against each manifest's curator key, and the key against its pin (config [packages.trusted_curators] outranks the shipped pins). Entries under `unpinned_curators` verified in INTEGRITY only — no pin exists for their curator, so identity is unproven. A newer version is only ever SURFACED — adopting it requires re-composition and an owner-signed root",
            }),
        ))]))
    }

    #[tool(
        description = "READ. Full verified manifest of one catalog package: per-chain curated positions, feed block, declared runtime_requirements (check + fix), bridges, subscription terms, recommended mandate. Takes `package_id` as `<curator>/<package>` — the id `list_packages` prints. Refuses (typed error) if the manifest fails curator-signature verification."
    )]
    pub(crate) async fn get_package(
        &self,
        Parameters(args): Parameters<GetPackageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let cat = self.fetch_catalog(&settings).await?;
        // The typed refusals carry their code (package_not_found,
        // package_no_longer_offered, catalog_busy), as install's do.
        let m = cat.find(&args.package_id).map_err(|e| {
            McpError::invalid_params(
                crate::redact::scrub(&e.to_string()),
                e.refusal_data().or_else(|| e.server_side_data()),
            )
        })?;
        let installed = self.installed_index(&settings)?;
        let installed_on: Vec<serde_json::Value> = installed
            .iter()
            .filter(|(_, p)| p.package_id == m.package_id)
            .map(|(machine, p)| {
                serde_json::json!({
                    "safe": machine,
                    "version": p.version,
                    "update_available": update_available(m, p),
                })
            })
            .collect();
        let declared_actions = crate::packages::action_preview::inspect(&settings, m).await;
        // The manifest's tokens per network.
        let mut tokens = self.package_tokens(&settings, m);
        // A token Orbit hasn't seen yet is read once on chain, bounded.
        self.fill_token_symbols(&settings, &mut tokens).await;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "tokens": tokens,
                "declared_actions": declared_actions,
                "manifest": m,
                "content_only": m.is_content_only(),
                "chain_capabilities": m.chains.iter().map(|(chain, section)| (chain, serde_json::json!({
                    "content_only": section.positions.is_empty(),
                    "positions": section.positions.len(),
                    "runtime_requirements": section.runtime_requirements.len(),
                    "manage_position": !section.positions.is_empty(),
                }))).collect::<std::collections::BTreeMap<_, _>>(),
                "installed_on": installed_on,
                "verification": "curator signature VERIFIED (EIP-191 over the JCS-canonical manifest)",
            }),
        ))]))
    }

    /// The manifest's tokens, each named from Orbit's token store under any
    /// chain key this install reads that network by.
    pub(crate) fn package_tokens(
        &self,
        settings: &crate::settings::Settings,
        m: &crate::packages::PackageManifest,
    ) -> Vec<crate::packages::manifest_tokens::PackageToken> {
        let mut keys: std::collections::BTreeMap<u64, Vec<String>> =
            std::collections::BTreeMap::new();
        for cfg in settings.machines.values() {
            if let Some(id) = crate::chain::chain_id_for(&cfg.chain) {
                keys.entry(id).or_default().push(cfg.chain.clone());
            }
        }
        let store = self.inner.indexer.lock().ok();
        crate::packages::manifest_tokens::tokens(m, |chain_id, address| {
            let store = store.as_ref()?;
            let mut names = keys.get(&chain_id).cloned().unwrap_or_default();
            names.extend(crate::kit_chain::network_by_id(chain_id).map(|c| c.key.to_string()));
            names
                .iter()
                .find_map(|chain| store.get_token_meta(chain, address).ok().flatten()?.0)
        })
    }

    /// A symbol for each token the store doesn't name yet, read from the token
    /// itself (`symbol()` and `decimals()`), on this Orbit's own connection to
    /// that network or, for a network not added yet, a reference connection. At
    /// most one read per token per process (a failed one may be tried again
    /// after [`TOKEN_META_RETRY`]); a symbol read is cached in the token store.
    /// The answer waits at most [`TOKEN_META_WAIT`]; reads still running then
    /// finish in the background and only fill the cache. A symbol that can't be
    /// read, or isn't a plain symbol, stays absent: never guessed.
    pub(crate) async fn fill_token_symbols(
        &self,
        settings: &crate::settings::Settings,
        tokens: &mut [crate::packages::manifest_tokens::PackageToken],
    ) {
        let now = std::time::Instant::now();
        let wanted: Vec<(usize, u64, String)> = {
            let Ok(mut tried) = TOKEN_META_TRIED.lock() else {
                return;
            };
            tokens
                .iter()
                .enumerate()
                .filter(|(_, t)| t.symbol.is_none())
                .filter_map(|(i, t)| {
                    let key = (t.chain_id, t.address.clone());
                    if tried
                        .get(&key)
                        .is_some_and(|at| now.duration_since(*at) < TOKEN_META_RETRY)
                    {
                        return None;
                    }
                    tried.insert(key, now);
                    Some((i, t.chain_id, t.address.clone()))
                })
                .collect()
        };
        if wanted.is_empty() {
            return;
        }
        let providers = self.providers();
        let mut reads = tokio::task::JoinSet::new();
        for (i, chain_id, address) in wanted {
            let Ok(token) = address.parse::<alloy::primitives::Address>() else {
                continue;
            };
            let configured = settings
                .rpc_urls
                .keys()
                .find(|name| crate::chain::chain_id_for(name) == Some(chain_id))
                .cloned();
            let reference = crate::kit_chain::network_by_id(chain_id).map(|c| c.key.to_string());
            // Cached under the network's own key when Orbit knows it (the
            // key `package_tokens` asks first), else the configured name.
            let Some(cache_key) = reference.clone().or_else(|| configured.clone()) else {
                continue;
            };
            let provider = configured.and_then(|n| providers.get(&n).ok().cloned());
            let indexer = self.inner.indexer.clone();
            reads.spawn(async move {
                let provider = match provider {
                    Some(p) => p,
                    None => match reference {
                        Some(r) => tokio::time::timeout(
                            TOKEN_META_READ,
                            crate::onboard::reference_rpc::reference_provider(&r),
                        )
                        .await
                        .ok()
                        .flatten()?,
                        None => return None,
                    },
                };
                let erc = crate::chain::module::IERC20::new(token, &provider);
                let (symbol, decimals) = tokio::join!(
                    tokio::time::timeout(TOKEN_META_READ, async { erc.symbol().call().await.ok() }),
                    tokio::time::timeout(TOKEN_META_READ, async {
                        erc.decimals().call().await.ok()
                    }),
                );
                let symbol = symbol
                    .ok()
                    .flatten()
                    .as_deref()
                    .and_then(crate::onboard::swap_exec::display_symbol)?;
                let decimals = decimals.ok().flatten();
                if let Ok(store) = indexer.lock() {
                    let _ = store.put_token_meta(&cache_key, &address, Some(&symbol), decimals);
                }
                Some((i, symbol))
            });
        }
        let _ = tokio::time::timeout(TOKEN_META_WAIT, async {
            while let Some(done) = reads.join_next().await {
                if let Ok(Some((i, symbol))) = done
                    && let Some(t) = tokens.get_mut(i)
                {
                    t.symbol = Some(symbol);
                }
            }
        })
        .await;
        // Reads still running finish on their own and only fill the cache.
        reads.detach_all();
    }

    /// Before a first setup is composed, every selected paid package's access
    /// is confirmed again, live, for this exact Safe and tier. A paid package a
    /// code holder chose before the curator showed the code's grant is recorded
    /// as waiting; this is where it must be confirmed. Unconfirmed access
    /// refuses (fail-closed) with `paid_access_pending`.
    pub(crate) async fn confirm_paid_setup_access(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        packages: &[(&str, &crate::packages::PackageManifest)],
    ) -> Result<(), McpError> {
        for (id, manifest) in packages {
            if crate::onboard::corridor::needs_paid_access(id, manifest)
                && !self
                    .billing_entitles_later_sitting(machine, cfg, manifest, None)
                    .await
            {
                let tier = crate::packages::declared_min_tier(manifest);
                // Only a code whose perk grants this tier waits, checked again
                // with the curator now (a perk can end or be revoked); anything
                // else is the plain refusal, never a retry loop.
                let state = self.settings().state_dir();
                if crate::access_code::perk_covers(&state, tier.as_deref())
                    && crate::access_code::recheck_perk_covers(
                        &crate::feed::http_client_15s(),
                        &crate::access_code::check_endpoint(),
                        &state,
                        tier.as_deref(),
                        Some(cfg.safe),
                    )
                    .await
                {
                    return Err(paid_access_pending(
                        id,
                        &manifest.metadata.name,
                        tier.as_deref(),
                    ));
                }
                return Err(paid_access_unconfirmed(
                    id,
                    &manifest.metadata.name,
                    tier.as_deref(),
                ));
            }
        }
        Ok(())
    }

    /// Paid packages persist only after fresh issuer access is verified for
    /// the exact Safe and required tier; unknown access never becomes unpaid.
    pub(super) async fn billing_entitles_later_sitting(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        installing: &crate::packages::PackageManifest,
        installing_key: Option<&str>,
    ) -> bool {
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let test_endpoint = if let Ok(url) = std::env::var("ORBIT_TEST_CURATOR_URL") {
            let settings = self.settings();
            match crate::packages::catalog::local_test_catalog_endpoint(
                Some(&url),
                &settings
                    .rpc_urls
                    .values()
                    .flat_map(|e| e.list())
                    .chain(settings.dev_rpc_urls.values().cloned())
                    .collect::<Vec<_>>(),
            ) {
                Ok(endpoint) => Some(endpoint),
                Err(_) => return false,
            }
        } else {
            None
        };
        // Each key is scoped to the origin it may go to: where it was accepted,
        // else the endpoint this package's signed manifest (or the loopback
        // test override) names. `billing::fetch` sends it only there.
        let mut endpoints: Vec<(String, String, crate::key_scope::ScopedKey)> = Vec::new();
        if let Some(feed) = installing.chains.values().find_map(|c| c.feed.as_ref()) {
            let endpoint = test_endpoint
                .as_deref()
                .unwrap_or(&feed.endpoint)
                .trim_end_matches('/')
                .to_string();
            let key = installing_key
                .map(|k| crate::key_scope::ScopedKey::new(k, &endpoint))
                .or_else(|| {
                    self.inner
                        .credentials
                        .key_for_safe(&installing.curator.id, cfg.safe)
                        .and_then(|r| r.scoped(Some(&endpoint)))
                });
            if let Some(key) = key {
                endpoints.push((installing.curator.id.clone(), endpoint, key));
            }
        }
        for p in &installed {
            if p.manifest.curator.id != installing.curator.id {
                continue;
            }
            let Some(feed) = p.manifest.chains.values().find_map(|c| c.feed.as_ref()) else {
                continue;
            };
            let endpoint = test_endpoint
                .as_deref()
                .unwrap_or(&feed.endpoint)
                .trim_end_matches('/')
                .to_string();
            let key = self
                .inner
                .credentials
                .resolve_for(p, cfg.safe)
                .and_then(|r| r.scoped(Some(&endpoint)));
            let Some(key) = key else {
                continue;
            };
            endpoints.push((p.manifest.curator.id.clone(), endpoint, key));
        }
        let manifest_endpoint_available = !endpoints.is_empty();
        // Feedless packages still have an issuer. Resolve only this curator's
        // explicitly Safe-bound credential and the origin that validated it.
        // A package on disk, a legacy unscoped key or another curator's key
        // cannot establish access; the fresh issuer response below still must.
        if endpoints.is_empty()
            && let Ok(Some((credential, crate::credentials::KeyScope::Exact))) = self
                .inner
                .credentials
                .get_for_safe(&installing.curator.id, cfg.safe)
            && credential.curator == installing.curator.id
            && credential.safe == Some(cfg.safe)
            && !credential.api_key.trim().is_empty()
            && let Some(validated) = credential.validated_against.as_deref()
        {
            let endpoint = crate::packages::catalog::feed_origin(validated);
            if let Ok(url) = reqwest::Url::parse(&endpoint)
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && (url.scheme() == "https"
                    || crate::acceptance_fixtures::is_allowed_loopback_curator(&url))
            {
                let key = crate::key_scope::ScopedKey::new(credential.api_key, validated);
                endpoints.push((credential.curator, endpoint, key));
            }
        }
        if endpoints.is_empty() {
            return false;
        }
        let http = if manifest_endpoint_available {
            crate::feed::curator_http_client()
        } else {
            // Access must be answered by the recorded issuer itself. Even a
            // same-host redirect is not a grant from that billing endpoint.
            match reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
            {
                Ok(client) => client,
                Err(_) => return false,
            }
        };
        let mut saw_picture = false;
        let mut all_loopback_unanswered = true;
        for (curator, endpoint, key) in endpoints {
            let loopback = endpoint.contains("127.0.0.1") || endpoint.contains("localhost");
            match crate::feed::billing::fetch(&http, &endpoint, &key).await {
                crate::feed::billing::BillingRead::Reported(v) => {
                    // This gate decides on the issuer's own fresh answer only,
                    // never on Orbit's kept record. The answer is still
                    // recorded, so billing reads keep the newest one; an older
                    // answer here simply refuses until the issuer catches up.
                    let _ = crate::onboard::billing_record::newest(
                        &self.settings().state_dir(),
                        cfg.safe,
                        &curator,
                        &endpoint,
                        v.clone(),
                        chrono::Utc::now().timestamp(),
                    );
                    saw_picture = true;
                    all_loopback_unanswered = false;
                    if crate::feed::billing::paid_package_entitled(
                        &v,
                        cfg.safe,
                        crate::packages::declared_min_tier(installing).as_deref(),
                    ) {
                        return true;
                    }
                }
                crate::feed::billing::BillingRead::Unanswered(_) if loopback => {}
                _ => {
                    all_loopback_unanswered = false;
                }
            }
        }
        // Only unit fixtures retain the legacy unanswered-local stub. Shipped
        // binaries need an explicit authenticated entitlement response, and so
        // does an `acceptance-fixtures` build: the fixture curator answers, so
        // this stays `cfg!(test)` alone.
        cfg!(test) && manifest_endpoint_available && !saw_picture && all_loopback_unanswered
    }

    async fn run_package_audit(
        &self,
        machine_ctx: Option<(&str, &crate::settings::MachineConfig)>,
        manifest: &crate::packages::PackageManifest,
        api_key: Option<&crate::credentials::ResolvedKey>,
        depth: crate::packages::audit::AuditDepth,
        audit_sources: Option<&crate::packages::audit_sources::AuditSources>,
    ) -> AuditRollup {
        use crate::packages::audit::{self, LayerOutcome};
        let settings = self.settings();
        let providers = self.providers();
        let machine_chain_id = machine_ctx
            .and_then(|(_, cfg)| crate::chain::chain_id_for(&cfg.chain))
            .unwrap_or(0);

        // L1 — pure.
        let l1 = audit::l1_hygiene(manifest);

        // Chain-name lookup per declared section (providers are keyed by
        // chain NAME; sections by decimal id).
        let name_for = |chain_id: u64| -> Option<String> {
            settings
                .rpc_urls
                .keys()
                .find(|name| crate::chain::chain_id_for(name) == Some(chain_id))
                .cloned()
        };

        // L2 + L3 per declared chain section.
        let mut l2 = LayerOutcome::default();
        let mut l3 = LayerOutcome::default();
        let mut compiled_sections = Vec::new();
        // Venues on a chain this Orbit has no connection to are never read, so
        // the `verified` summary must not count them.
        let mut venues_unread = 0usize;
        let now = chrono::Utc::now().timestamp();
        for (chain_key, section) in &manifest.chains {
            let Ok(chain_id) = chain_key.parse::<u64>() else {
                continue;
            };
            match name_for(chain_id).and_then(|n| providers.get(&n).ok()) {
                Some(provider) => {
                    let out =
                        audit::l2_venues(provider, chain_key, &section.positions, depth).await;
                    l2.issues.extend(out.issues);
                    l2.unverified.extend(out.unverified);
                    l2.evidence.extend(out.evidence);
                    l2.not_run.extend(out.not_run);
                    l2.no_identity_check.extend(out.no_identity_check);
                    l2.not_checked_here.extend(out.not_checked_here);
                }
                // This Orbit's own setup, not the package.
                None => {
                    venues_unread += section.positions.len();
                    l2.not_checked_here.push(format!(
                        "chain {chain_key}: this Orbit has no connection to it, so its positions were not read here. This is not a finding about the package"
                    ))
                }
            }
            // Dry-transpile this section against the pinned ref: the
            // reviewed-catalog boundary as a resolution + behavioural field
            // check, sharing compose's code path. Runs whenever the
            // integrations assets are staged; when absent, the section is
            // listed in `not_checked_here` (this Orbit's own setup), never
            // rejected.
            match audit_sources.map(|s| s.directory.clone()).or_else(|| self.present_integrations()) {
                Some(dir) => {
                    let dt = audit::dry_transpile_section(
                        &dir,
                        chain_id,
                        &section.positions,
                        &section.config,
                        &manifest.directions,
                    )
                    .await;
                    if !section.positions.is_empty() {
                        compiled_sections.push(serde_json::json!({
                            "chain_id": chain_key,
                            "passed": dry_transpile_passed(&dt),
                        }));
                    }
                    l2.issues.extend(dt.issues);
                    l2.unverified.extend(dt.unverified);
                    l2.evidence.extend(dt.evidence);
                    l2.not_run.extend(dt.not_run);
                    l2.no_identity_check.extend(dt.no_identity_check);
                    l2.not_checked_here.extend(dt.not_checked_here);
                }
                // This Orbit's own setup, not the package.
                None => l2.not_checked_here.push(format!(
                    "chain {chain_key}: this Orbit has no staged integrations copy (compose once, or set [compose]), so composability was not dry-checked here. This is not a finding about the package"
                )),
            }
            if let Some(feed) = &section.feed {
                // Scoping: positions the package declares on its OTHER chains
                // are legitimate multi-chain payloads.
                let declared_elsewhere: std::collections::BTreeMap<String, u64> = manifest
                    .chains
                    .iter()
                    .filter(|(k, _)| k.as_str() != chain_key.as_str())
                    .filter_map(|(k, s)| k.parse::<u64>().ok().map(|cid| (cid, s)))
                    .flat_map(|(cid, s)| {
                        s.positions
                            .iter()
                            .map(move |p| (p.position_id.clone(), cid))
                    })
                    .collect();
                // The key goes to this feed only if it was accepted there
                // (or, with no recorded acceptance, because the signed
                // manifest names this feed): the shared gate decides.
                let scoped = api_key.and_then(|k| k.scoped(Some(&feed.endpoint)));
                let mut probe =
                    audit::fetch_feed_probe(&feed.endpoint, &manifest.package_id, scoped.as_ref())
                        .await;
                // A key is held but the gate kept it from this feed: say so,
                // with the next step, rather than "no key was sent".
                let safe = machine_ctx.map(|(_, cfg)| format!("{:?}", cfg.safe));
                audit::note_withheld_key(
                    &mut probe,
                    api_key.is_some(),
                    &manifest.curator.id,
                    safe.as_deref(),
                );
                // Rotations count only when signed by this manifest's curator
                // key.
                let anchor =
                    crate::feed::keys::Anchor::new(&manifest.curator.id, manifest.curator.pubkey);
                // The audit never sees fewer retirements than the runtime.
                let stored = self.inner.feed.keys().rotations_fresh(&anchor);
                let out = audit::l3_evaluate_anchored(
                    chain_id,
                    Some((&anchor, stored.as_deref().map_err(String::as_str))),
                    feed,
                    &section.positions,
                    &declared_elsewhere,
                    &probe,
                    now,
                );
                l3.issues.extend(out.issues);
                l3.unverified.extend(out.unverified);
                l3.evidence.extend(out.evidence);
            }
        }
        if manifest.is_content_only() {
            l3.evidence
                .push("content-only package: no feed to audit".into());
        }

        // L4 — machine fit: dry-run the DECLARED requirements + root overlap.
        // No silent default: without a safe the fit checks are SKIPPED
        // explicitly; with one, a package/safe chain mismatch is a named issue,
        // never a vacuous 0/0.
        let mut l4 = LayerOutcome::default();
        if let Some((_, cfg)) = machine_ctx {
            if !manifest.chain_ids().is_empty() && !manifest.chain_ids().contains(&machine_chain_id)
            {
                l4.issues.push(crate::packages::audit::Issue {
                    layer: "L4",
                    severity: crate::packages::audit::AuditSeverity::Warn,
                    code: "chain_mismatch".into(),
                    detail: format!(
                        "package declares chain(s) {:?} but the audited safe is on `{}` (chain {machine_chain_id}) — fit checks are NOT meaningful for this safe",
                        manifest.chain_ids(), cfg.chain
                    ),
                });
            }
        } else {
            l4.unverified.push(
                "no safe supplied — machine-fit checks skipped (pass safe=<name> to run them)"
                    .into(),
            );
        }
        let libs = machine_ctx.and_then(|(m, _)| self.library_map(m).ok());
        let lib = machine_ctx.and_then(|(m, _)| libs.as_ref().and_then(|l| l.get(m)));
        if let (Some((machine, cfg)), Some(lib)) = (machine_ctx, lib) {
            let tmp = crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: now,
                api_key: api_key.map(|k| k.api_key.clone()),
                manifest: manifest.clone(),
                // Never persisted — an audit builds this to probe claims, so
                // there is no installed content for a hash to describe.
                content_hash: None,
                signed_manifest: None,
            };
            // Unscoped: an audit judges the PACKAGE's claims, not whether this
            // Safe happens to govern the positions behind them.
            let registry = crate::bridges::selection::BridgeScope::for_machine(
                &providers,
                cfg,
                std::slice::from_ref(&tmp),
            )
            .await;
            let reqs = crate::setup::requirements::derive_declared(
                machine_chain_id,
                std::slice::from_ref(&tmp),
                None,
                &registry,
            );
            // Probing every declared requirement is one chain read apiece, and
            // `verify_setup` — which install_package tells you to run next —
            // does exactly this over the same requirements. Deep only.
            let checks = if depth.is_deep() {
                crate::setup::probe::run_checks(&providers, &settings, machine, cfg, lib, &reqs)
                    .await
            } else {
                // Not a skipped deep check, a check done elsewhere. Stays
                // listed so nothing reads as covered here.
                if !reqs.is_empty() {
                    l4.not_run.push(format!(
                        "{} setup requirement(s) are checked by verify_setup against the live module, not here. Run verify_setup for their current state",
                        reqs.len(),
                    ));
                }
                Vec::new()
            };
            for c in &checks {
                match c.status {
                    crate::setup::CheckStatus::Ok => {
                        l4.evidence.push(format!("{}: satisfied", c.requirement))
                    }
                    crate::setup::CheckStatus::Missing => {
                        if let Some(w) = c
                            .fix
                            .as_ref()
                            .and_then(|f| f.params.get("suspect_route"))
                            .and_then(|w| w.as_str())
                        {
                            l4.issues.push(crate::packages::audit::Issue {
                                layer: "L4",
                                severity: crate::packages::audit::AuditSeverity::Warn,
                                code: "suspect_feed_route".into(),
                                detail: format!("{}: {w}", c.requirement),
                            });
                        }
                        l4.issues.push(crate::packages::audit::Issue {
                            layer: "L4",
                            severity: crate::packages::audit::AuditSeverity::Warn,
                            code: "requirement_unsatisfied".into(),
                            detail: format!(
                                "{}: {} — install/verify_setup renders the exact fix",
                                c.requirement, c.detail
                            ),
                        });
                    }
                    crate::setup::CheckStatus::Unverified => l4
                        .unverified
                        .push(format!("{}: {}", c.requirement, c.detail)),
                }
            }
            // In the root through any instruction kind, not only accounting (a
            // perps root holds harvest instructions alone).
            let rootfile_ids: std::collections::BTreeSet<String> =
                lib.rooted_position_ids().into_iter().collect();
            let section_positions: Vec<&str> = manifest
                .chain_section(machine_chain_id)
                .map(|s| s.positions.iter().map(|p| p.position_id.as_str()).collect())
                .unwrap_or_default();
            let in_root: Vec<&&str> = section_positions
                .iter()
                .filter(|p| rootfile_ids.contains(**p))
                .collect();
            l4.evidence.push(format!(
                "{} of {} package position(s) are in the machine's CURRENT root — the rest await composition (Safe app + owner-signed root)",
                in_root.len(),
                section_positions.len()
            ));
            if let Some(rm) = &manifest.recommended_mandate {
                l4.evidence.push(format!(
                    "recommended_mandate basis `{}` — values are scaled against NAV at interview time, never auto-applied",
                    rm.basis
                ));
            }
        } else {
            l4.unverified
                .push("no rootfile loaded — machine fit not assessed".into());
        }

        // L5 — accounting probes for positions ALREADY in the root (live
        // eth_call: identical code path to the fork probes on unmutated
        // state). Not-in-root positions: the L2 preview probes stand in;
        // module-path simulation awaits composition (stated, never faked).
        let mut l5 = LayerOutcome::default();
        if let (Some((_, cfg)), Some(lib)) = (machine_ctx, lib)
            && let Ok(provider) = providers.get(&cfg.chain)
        {
            let pkg_ids: std::collections::BTreeSet<&str> = manifest
                .chain_section(machine_chain_id)
                .map(|s| s.positions.iter().map(|p| p.position_id.as_str()).collect())
                .unwrap_or_default();
            let module = crate::chain::module::IMakinaXModule::new(cfg.module, &provider);
            let operator = cfg.read_operator(self.signer_operator());
            let mut probed = 0usize;
            for action in lib.iter().filter(|a| {
                a.kind == crate::instructions::library::ActionKind::Accounting
                    && a.params.is_empty()
                    && pkg_ids.contains(a.instruction.position_id.to_string().as_str())
            }) {
                let Ok(inst) =
                    crate::instructions::builder::build_instruction(action, &Default::default())
                else {
                    continue;
                };
                let pid = action.instruction.position_id.to_string();
                probed += 1;
                let call = crate::portfolio::apply_read_operator(
                    module.accountForPosition(inst),
                    operator,
                );
                match call.call().await {
                    Ok(v) => l5.evidence.push(format!(
                        "{pid}: accountForPosition = {v} (full module path works)"
                    )),
                    Err(e) => {
                        let d = crate::chain::taxonomy::decode_contract_error(&e);
                        l5.issues.push(crate::packages::audit::Issue {
                            layer: "L5",
                            severity: crate::packages::audit::AuditSeverity::Warn,
                            code: "accounting_probe_failed".into(),
                            detail: format!(
                                "{pid}: accountForPosition fails: [{}] {}",
                                d.code, d.explanation
                            ),
                        });
                    }
                }
            }
            let total = pkg_ids.len();
            if probed < total {
                l5.evidence.push(format!(
                    "{} of {total} package position(s) not in the current root: module-path simulation AWAITS COMPOSITION — the L2 venue previews stand in until then",
                    total - probed
                ));
            }
        }

        let all = [&l1, &l2, &l3, &l4, &l5];
        let hard = all
            .iter()
            .flat_map(|l| &l.issues)
            .filter(|i| i.severity == crate::packages::audit::AuditSeverity::Hard)
            .count();
        let warn = all
            .iter()
            .flat_map(|l| &l.issues)
            .filter(|i| i.severity == crate::packages::audit::AuditSeverity::Warn)
            .count();
        let unverified: Vec<&String> = all.iter().flat_map(|l| &l.unverified).collect();
        // Coverage is a liveness fact, which is what `package_health` answers.
        // `coverage_missing` stays INFO as an install gate (a signed artifact's
        // acceptability must not hinge on a live service that can change under
        // it), and a feed outage never blocks an exit. Rolling `healthy` up
        // from issue severity alone would read healthy during a total feed
        // outage, so the counts travel out of the audit as counts: severity is
        // untouched and the caller decides what liveness means.
        let uncovered = l3
            .issues
            .iter()
            .filter(|i| i.code == "coverage_missing")
            .count();
        // Positions declared without curator data are not counted.
        let feed_declared = crate::packages::audit::feed_declared_positions(manifest);
        // The verdict distinguishes verified from could-not-verify.
        // `partially_verified` means a check was attempted and could not
        // complete (`unverified`) or an info-severity check failed. Positions
        // with no extra identity check, optional deep checks and checks this
        // Orbit's own setup could not run are listed as information beside
        // `verified`; only `solid` means nothing was left out.
        let venues_total: usize = manifest.chains.values().map(|c| c.positions.len()).sum();
        let l2_unverified_items = l2.unverified.len();
        let not_run: Vec<&String> = all.iter().flat_map(|l| &l.not_run).collect();
        let no_identity: Vec<&String> = all.iter().flat_map(|l| &l.no_identity_check).collect();
        let not_here: Vec<&String> = all.iter().flat_map(|l| &l.not_checked_here).collect();
        // A cheaper audit never wears the thorough audit's verdict: `solid` is
        // reserved for a run that actually looked at everything. A run where
        // everything that ran passed is `verified`, with the optional skipped
        // checks kept as information. Info-severity failed checks
        // (`does_not_compose`, `item_malformed`, `coverage_missing`, …) keep
        // the audit partial.
        let info_failed = crate::packages::audit::info_failures(all.iter().flat_map(|l| &l.issues));
        let verdict = crate::packages::audit::verdict(
            all.iter().flat_map(|l| &l.issues),
            unverified.len(),
            not_run.len() + not_here.len(),
            no_identity.len(),
        );
        let report = serde_json::json!({
            "package_id": manifest.package_id,
            "version": manifest.version,
            "depth": depth.label(),
            "verdict": verdict,
            // L2 contains per-position checks and chain-level limitations.
            // Its item count is not a position-coverage numerator.
            "summary": if l2_unverified_items > 0 {
                format!("{l2_unverified_items} L2 audit checks or limitations remain unverified. The manifest declares {venues_total} positions. See the per-item reasons; this audit is not clean.")
            // AN EMPTY POPULATION SATISFIES EVERY CLEAN CONDITION TRIVIALLY:
            // `solid` needs hard==0, warn==0 and both lists empty, all true of
            // a manifest with no positions, so `venues_total == 0` must not
            // render as a clean bill of health over nothing examined.
            } else if venues_total == 0 {
                "this manifest declares NO positions, so nothing was examined — that is not a clean result, it is an empty one. Check you audited the package you meant".to_string()
            } else if verdict == "solid" {
                format!("all {venues_total} venue(s) independently verified; no issues")
            } else if verdict == "verified" {
                verified_summary(
                    venues_total.saturating_sub(venues_unread),
                    venues_total,
                    not_run.len(),
                    no_identity.len(),
                    not_here.len(),
                )
            } else if hard == 0 && warn == 0 && info_failed > 0 {
                format!("{info_failed} check(s) found a problem for {venues_total} venue(s) at depth={}; see the issues per layer. This audit is not clean", depth.label())
            } else if hard == 0 && warn == 0 {
                format!("nothing that ran failed for {venues_total} venue(s) at depth={}, but {} check(s) could not be completed; see `unverified` per layer", depth.label(), unverified.len())
            } else {
                format!("{hard} hard issue(s), {warn} warning(s) — review before consenting")
            },
            "not_run": if not_run.is_empty() { serde_json::Value::Null } else {
                serde_json::json!(format!("{} optional check(s) listed per layer as `not_run`: deep checks skipped at depth=`{}`, or setup requirements that verify_setup checks against the live module. They are not needed for use: the setup fork test opens and closes every position for real, which covers operability", not_run.len(), depth.label()))
            },
            "not_checked_here_note": if not_here.is_empty() { serde_json::Value::Null } else {
                serde_json::json!(format!("{} check(s) were not run because of this Orbit's own setup (a network it has no connection to, or no staged integrations copy), listed per layer as `not_checked_here`. Informational, not a finding about the package", not_here.len()))
            },
            "no_identity_check_note": if no_identity.is_empty() { serde_json::Value::Null } else {
                serde_json::json!(format!("{} position(s) are a kind of venue Orbit has no extra identity check for, listed per layer as `no_identity_check`. Informational, not a failure: the curator's signature and the module's on-chain limits still apply", no_identity.len()))
            },
            "hard_issues": hard,
            "warnings": warn,
            // Stated for `audit_package` too, not just `package_health`: the
            // same outage is the same fact whichever tool asked.
            "feed_coverage": if feed_declared == 0 { serde_json::Value::Null } else {
                serde_json::json!({
                    "declared": feed_declared,
                    "served": feed_declared.saturating_sub(uncovered),
                    "uncovered": uncovered,
                    "serving": uncovered < feed_declared,
                    "note": if uncovered == 0 {
                        format!("Orbit has current information for all {feed_declared} positions.")
                    } else if uncovered >= feed_declared {
                        format!("Orbit doesn't have current information for any of these {feed_declared} positions right now, so it won't add money to them. Taking money out still works.")
                    } else {
                        format!("Orbit has current information for {} of {feed_declared} positions. It won't add money to the other {uncovered} for now; taking money out still works.", feed_declared - uncovered)
                    },
                })
            },
            "unverified_note": if unverified.is_empty() { serde_json::Value::Null } else {
                serde_json::json!(format!("{} audit checks or limitations remain unverified. See per-item reasons for required verifier support, staged sources, context, or connectivity.", unverified.len()))
            },
            "layers": { "l1_hygiene": l1, "l2_venues": l2, "l3_feed": l3, "l4_machine_fit": l4, "l5_accounting": l5 },
        });
        let mut report = report;
        if manifest.metadata.permission_template.is_some() {
            report["permission_template"] = serde_json::json!({"kind":manifest.metadata.permission_template.as_ref().map(|t| &t.kind),"authority":"none until explicit owner-bound composition","requires_owner_binding":true,"operability_verified":false});
        }
        if let Some(staged) = audit_sources {
            let expected = manifest
                .chains
                .values()
                .filter(|s| !s.positions.is_empty())
                .count();
            let checked = compiled_sections
                .iter()
                .filter(|s| s["passed"] == true)
                .count();
            report["offline_composability"] = serde_json::json!({
                "sources": staged.provenance, "sections_expected": expected,
                "sections_transpiled": checked, "passed": checked == expected,
                "sections": compiled_sections,
                "scope": "local dry compilation; no claim of fork operability or live-chain execution"
            });
        }
        AuditRollup {
            report,
            hard,
            warn,
            uncovered,
            feed_declared,
        }
    }

    #[tool(
        description = "READ. Evidence-based audit of one catalog `package_id` (`<curator>/<package>`) and its CLAIMS (after the signature gate, which stays hard at fetch). Optional staged_sources: independent offline Git checkouts with exact source/revision/directory; needs the reviewed default plus the signed manifest source, snapshots immutable blobs, and reports offline_composability with per-chain pass counts; invalid staged sources refuse, never skip compilation. depth=\"standard\" (DEFAULT, about three chain reads per position): L1 manifest hygiene; L2 venue IDENTITY (code at the vault, vault.asset() == the declared asset); L3 feed health vs declaration (coverage of every declared position, per-item signatures against feed.signer_pubkey, the live endpoint's key vs the manifest's (a mismatch, a rotation without re-issued manifests, is hard), freshness vs declared cadence, 401-vs-402 auth discipline); L4 machine fit (chain match, root overlap, mandate preview); L5 accountForPosition probes for positions already in the root. depth=\"deep\" ALSO runs venue view-function heuristics (previews, limits, TVL, instruction-version lens) and probes every declared runtime requirement on-chain: minutes on a public RPC. It checks CLAIMS, not operability: the setup fork test, opening and closing every position on real bytecode, is the authority (a vault whose previews revert can still deposit and redeem). verdict `verified`: no check failed; `not_run`, `no_identity_check` and `not_checked_here` (checks this Orbit's setup could not run: a network with no connection, or no staged integrations copy) are information. `partially_verified`: a check couldn't complete (`unverified`, not a failure) OR an info-severity check failed (e.g. `does_not_compose`; a failure, see the issues per layer). install_package runs the standard tier (deep_audit=true for the full one). It GATES almost nothing: findings are informational unless a signature/pin failure, a manifest Orbit cannot parse, or a claim the chain flatly refutes; behaviour is proven at compose_root."
    )]
    pub(crate) async fn audit_package(
        &self,
        Parameters(args): Parameters<AuditPackageArgs>,
    ) -> Result<CallToolResult, McpError> {
        // No silent default-context safe. Omitting `safe` is a genuine
        // safe-less audit (L1/L2/L3; fit checks explicitly skipped).
        let resolved = match args.machine {
            Some(m) => {
                let (machine, machine_source) = self.resolve_machine(Some(m))?;
                let cfg = self.machine_cfg(&machine)?;
                Some((machine, machine_source, cfg))
            }
            None => None,
        };
        let settings = self.settings();
        let cat = self.fetch_catalog(&settings).await?;
        let manifest = cat
            .find(&args.package_id)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?
            .clone();
        // Explicit `api_key` on the call wins. Else THE resolver: store first,
        // leftover package-record key only when the store has nothing for this
        // curator+safe. A package not yet installed still falls through to the
        // store via the manifest curator id.
        let key = args
            .api_key
            .map(|k| crate::credentials::ResolvedKey {
                api_key: k,
                scope: crate::credentials::KeyScope::LegacyUnscoped,
                validated_against: None,
            })
            .or_else(|| {
                resolved.as_ref().and_then(|(machine, _, cfg)| {
                    let pkgs = self.inner.packages.list(machine).unwrap_or_default();
                    if let Some(p) = pkgs.iter().find(|p| p.package_id == args.package_id) {
                        self.inner.credentials.resolve_for(p, cfg.safe)
                    } else {
                        self.inner
                            .credentials
                            .key_for_manifest_on(&manifest, cfg.safe)
                    }
                })
            });
        let ctx = resolved.as_ref().map(|(m, _, cfg)| (m.as_str(), cfg));
        let depth = crate::packages::audit::AuditDepth::parse(args.depth.as_deref());
        let staged = args
            .staged_sources
            .as_ref()
            .map(|sources| {
                crate::packages::audit_sources::AuditSources::prepare(
                    sources,
                    manifest.metadata.integrations_ref.as_deref(),
                )
            })
            .transpose()
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let report = self
            .run_package_audit(ctx, &manifest, key.as_ref(), depth, staged.as_ref())
            .await
            .report;
        match resolved {
            Some((machine, machine_source, _)) => Ok(CallToolResult::success(vec![Content::text(
                Self::stamped(&report, &machine, machine_source),
            )])),
            None => {
                let mut v = report;
                v["safe"] = serde_json::Value::Null;
                v["note"] = serde_json::json!(
                    "safe-less audit: L1/L2/L3 only — machine-fit checks skipped, no default-context safe was assumed"
                );
                Ok(CallToolResult::success(vec![Content::text(json_pretty(
                    &v,
                ))]))
            }
        }
    }

    #[tool(
        description = "READ. ADVISORY prices for a safe, read locally from the on-chain oracle routes the installed packages DECLARE (each feed_route's setFeedRoute gives token → Chainlink aggregator → heartbeat; Orbit calls latestRoundData over its own RPC). This is how a FEED-LESS package (feed: none, e.g. the Starter Kit) provides price context — no curator feed is involved or required. Each entry reports fresh|stale (age vs the route's declared heartbeat)|unverified (the read failed — never a guessed number). NOT VALUATION: NAV, position values and exit sizing come from the caliber's on-chain oracle route (get_oracle_price / get_portfolio) and stay authoritative."
    )]
    async fn get_package_prices(
        &self,
        Parameters(args): Parameters<GetPackagePricesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| {
            McpError::invalid_params(format!("unknown chain `{}`", cfg.chain), None)
        })?;
        let installed = self.inner.packages.list(&machine).unwrap_or_default();
        let registry = crate::bridges::selection::BridgeScope::for_machine(
            &self.providers(),
            &cfg,
            &installed,
        )
        .await;
        let routes = crate::reads::package_prices::declared_routes(&installed, chain_id, &registry);
        if routes.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text(Self::stamped(
                &serde_json::json!({
                    "prices": [],
                    "note": "no installed package declares a feed_route on this chain — nothing to read",
                }),
                &machine,
                machine_source,
            ))]));
        }
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let now = chrono::Utc::now().timestamp();
        let prices =
            crate::reads::package_prices::read_advisory_prices(provider, &routes, now).await;
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &serde_json::json!({
                "prices": prices,
                "advisory": crate::reads::package_prices::ADVISORY_NOTE,
            }),
            &machine,
            machine_source,
        ))]))
    }

    #[tool(
        description = "READ. Ongoing health of every INSTALLED package on a safe: re-runs the feed audit (coverage, signatures, freshness, auth discipline) and the accountForPosition probes for package positions in the current root. The cheap 'is my subscription healthy' check — poll it, put it in digests."
    )]
    pub(crate) async fn package_health(
        &self,
        Parameters(args): Parameters<PackageHealthArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let installed = self.inner.packages.list(&machine).map_err(|_| {
            // Registry errors may contain private paths or serialized values.
            // Unknown installed state cannot be reported as an empty install.
            McpError::internal_error(
                "Installed-package registry is unavailable; package health could not be checked. Check that this Safe's local registry is readable and valid, then retry package_health.",
                None,
            )
        })?;
        let mut reports = Vec::new();
        let mut any_not_serving = false;
        for pkg in &installed {
            let r = self
                .run_package_audit(
                    Some((machine.as_str(), &cfg)),
                    &pkg.manifest,
                    // The SAME resolver the poller uses: reading only the
                    // record here would report a feed as unauthenticated while
                    // the poller authenticates it fine.
                    self.inner.credentials.resolve_for(pkg, cfg.safe).as_ref(),
                    crate::packages::audit::AuditDepth::Standard,
                    None,
                )
                .await;
            // `healthy` is not `hard == 0 && warn == 0`, which cannot see a
            // feed outage: `coverage_missing` is `info` by design. This is the
            // tool install_package points users at as the real liveness check,
            // so ANY uncovered position degrades `healthy`; the counts below
            // say which case it is. Nothing here blocks anything.
            if !r.serving() {
                any_not_serving = true;
            }
            reports.push(serde_json::json!({
                "package_id": pkg.package_id,
                "healthy": r.healthy(),
                "diagnostics": r.health_summary(),
                "serving": r.serving(),
                // The ratio at the TOP level, not only inside `report`: this is
                // a polled tool that goes into digests, and "19 of 19
                // uncovered" is the number a reader needs without walking into
                // a nested audit.
                "positions_served": format!(
                    "{} of {}",
                    r.feed_declared.saturating_sub(r.uncovered),
                    r.feed_declared
                ),
                "report": r.report,
            }));
        }
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &serde_json::json!({
                "packages": reports,
                "note": if installed.is_empty() {
                    "no packages installed on this safe".to_string()
                } else if any_not_serving {
                    "Orbit doesn't have current information for some positions, so it won't add money to them for now. Taking money out still works. Nothing needs fixing on your side.".to_string()
                } else {
                    "See each package’s diagnostics for separate feed and audit states; warnings can coexist with a serving feed. No payment or permission change is implied.".to_string()
                },
            }),
            &machine,
            machine_source,
        ))]))
    }

    #[tool(
        description = "READ+LOCAL STATE. Requires package_id. Install the selected curator-signed package on an explicit Safe, audit its identity and declared requirements, and start its data feed when supported. Nothing is installed on chain and nothing is paid. Reuse a privately stored credential; if this Safe has none, Orbit sets up its free package-access key by itself (one operator-signed request, no payment, no transaction, nothing for the owner to approve). No secret keys belong in tool arguments. Subscription payments remain a separate quoted choice. Composition, permission selection and owner execution remain separate gates; installation grants no on-chain authority. Signature/pin failures, invalid manifests and chain-refuted venue claims require their own remediation; accept_issues is never an implicit bypass. Run verify_setup and package_health after installation."
    )]
    pub(crate) async fn install_package(
        &self,
        Parameters(args): Parameters<InstallPackageArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.install_package_with_credential_policy(args).await
    }

    // The owner page and MCP share one install path; a missing package-access
    // key is minted silently (free, operator-signed).
    pub(crate) async fn install_package_with_credential_policy(
        &self,
        args: InstallPackageArgs,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let settings = self.settings();
        let cfg = self.machine_cfg(&machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| {
            McpError::invalid_params(format!("unknown chain `{}`", cfg.chain), None)
        })?;

        // Git catalog is not a source. Mint against the live Dialectic feed
        // first so `fetch_catalog` can GET /v1/catalog with a bearer. Keep
        // native ETH on the OPERATOR for the WETH wrap — the Safe cannot pay
        // this charge. Use the actual supported credential quote.
        let catalog_url = settings.packages.catalog_url.as_deref().unwrap_or("");
        let caller_supplied_key = args.api_key.as_deref().is_some_and(|k| !k.is_empty());
        if !caller_supplied_key
            && matches!(
                self.inner.credentials.read_for_safe("dialectic", cfg.safe),
                crate::credentials::CredentialRead::LegacyUnscoped
            )
        {
            return Err(McpError::invalid_params(
                format!(
                    "{} This install requested no payment.",
                    crate::credentials::LEGACY_UNSCOPED_NOTICE
                ),
                Some(
                    serde_json::json!({ "code": "credential_legacy_unscoped", "chain": cfg.chain }),
                ),
            ));
        }
        // A retired network refuses with its own code before package coverage
        // is consulted, so the reason is the retirement, not a manifest gap.
        if let Err(reason) = crate::kit_chain::new_setup_availability(&cfg.chain) {
            return Err(McpError::invalid_params(
                reason,
                Some(serde_json::json!({ "code": "chain_retired", "chain": cfg.chain })),
            ));
        }
        let mut catalog_charge = None;
        if crate::packages::catalog::install_needs_key_purchase(
            catalog_url,
            self.inner
                .credentials
                .curator_credential(crate::packages::catalog::FEED_CURATOR)
                .is_some(),
            caller_supplied_key,
        ) {
            // Free mint: the key is free, so an install sets it up silently.
            if let Some(notice) = crate::credentials::unavailable_on_chain_notice(&cfg.chain) {
                return Err(McpError::invalid_params(
                    format!("{notice} This install requested no payment."),
                    Some(
                        serde_json::json!({ "code": "credential_setup_required", "chain": cfg.chain }),
                    ),
                ));
            }
            match crate::credentials::curator_of(&args.package_id) {
                Some("dialectic") => {
                    let charge = self
                        .mint_dialectic_catalog_key(&cfg, chain_id, &args.package_id)
                        .await;
                    if !charge.allows_persist() {
                        return Err(McpError::invalid_params(
                            charge.install_refusal(&args.package_id),
                            charge.error_data(),
                        ));
                    }
                    catalog_charge = Some(charge);
                }
                _ => {
                    return Err(McpError::invalid_params(
                        format!(
                            "REFUSED: `{}` cannot be installed from this catalog without an access key. {}",
                            args.package_id,
                            crate::packages::catalog::git_hosted_catalog_refusal()
                        ),
                        None,
                    ));
                }
            }
        }

        let cat = self
            .fetch_catalog_with(&settings, args.api_key.as_deref())
            .await?;
        // The typed refusal carries its code (package_not_found, catalog_busy).
        cat.find(&args.package_id).map_err(|e| {
            McpError::invalid_params(
                crate::redact::scrub(&e.to_string()),
                e.refusal_data().or_else(|| e.server_side_data()),
            )
        })?;
        // An install is trusted only when the curator's signature is from the
        // key PINNED for that curator, not merely the key the manifest carries.
        // The manifest used from here on is the one parsed from the very bytes
        // that verified, and those bytes are stored so every later use can
        // check them against the pin again.
        let (manifest, signed_manifest) =
            pinned_catalog_manifest(&cat, &args.package_id, &settings.packages.trusted_curators)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        // A catalog can offer an older version than the one installed (a
        // curator rolling back, a stale mirror). Installing it silently would
        // leave the Safe's package behind what the owner approved, so it is
        // refused unless asked for.
        if args.allow_older_version != Some(true) {
            let installed = self
                .inner
                .packages
                .list(&machine)
                .unwrap_or_default()
                .into_iter()
                .find(|p| p.package_id == manifest.package_id);
            if let Some(installed) = installed
                && crate::packages::version_is_older(&manifest.version, &installed.version)
            {
                return Err(older_than_installed(
                    &args.package_id,
                    &installed.version,
                    &manifest.version,
                ));
            }
        }
        if !manifest.chain_ids().is_empty() && !manifest.chain_ids().contains(&chain_id) {
            let e = crate::Error::PackageChainMismatch {
                package_id: args.package_id.clone(),
                machine: machine.clone(),
                chain: cfg.chain.clone(),
            };
            return Err(McpError::invalid_params(
                crate::redact::scrub(&e.to_string()),
                e.refusal_data(),
            ));
        }

        // Install-time guard: a DEBT package under an ACTIVE no-debt mandate
        // refuses HERE, naming the mandate edit, rather than breaking
        // downstream. Write-gated with the pipeline it reads: the read-only
        // build has no mandate registry and nothing that could execute a debt
        // position; the write build that later serves this state re-runs the
        // guard on its own installs.
        #[cfg(feature = "write")]
        if let Some(active) = self.pipeline().mandates.active_global()
            && !active.global.scope.allow_debt_positions
            && let Ok((dir, _ref)) = self.staged_integrations()
        {
            let mut debt_keys: Vec<String> = Vec::new();
            if let Some(section) = manifest.chain_section(chain_id) {
                for p in &section.positions {
                    match crate::compose::package_template_declares_debt(
                        &settings.state_dir(),
                        &dir,
                        &crate::compose::configured_source(&settings),
                        &manifest,
                        &p.instruction_key,
                    ) {
                        Ok(true) => debt_keys.push(p.instruction_key.clone()),
                        Ok(false) => {}
                        // FAIL CLOSED. `template_declares_debt`'s own contract
                        // says an unresolvable key is an ERROR that must never
                        // collapse to "not debt" (`.unwrap_or(false)` would
                        // silently admit the package it could not classify).
                        Err(e) => {
                            return Err(McpError::invalid_params(
                                crate::redact::scrub(&format!(
                                    "REFUSED: `{}` position `{}` uses instruction \
                                     `{}`, which cannot be classified against the pinned \
                                     integrations ref ({e}). The active global mandate sets \
                                     `allow_debt_positions = no`, and a package this guard \
                                     cannot classify is not admitted under it — fail closed, \
                                     never fail open. Remedy: verify the staged integrations \
                                     checkout ([compose].integrations_dir) matches the ref the \
                                     catalog was published against, then install again.",
                                    args.package_id, p.position_id, p.instruction_key
                                )),
                                None,
                            ));
                        }
                    }
                }
            }
            if !debt_keys.is_empty() {
                return Err(McpError::invalid_params(
                    format!(
                        "REFUSED: `{}` holds debt positions ({}) and the ACTIVE global mandate \
                         sets `allow_debt_positions = no` — installing it would put a paid \
                         capability behind a document that forbids it, and the contradiction \
                         would surface downstream where nothing names it. Remedy: \
                         propose_global_mandate with `allow_debt: true` (a REVISION the owner \
                         signs), then install; or choose a package without debt legs.",
                        args.package_id,
                        debt_keys.join(", ")
                    ),
                    None,
                ));
            }
        }

        // Audit gate: a validly-signed package is not installable on claims
        // alone; the audit re-verifies them. Hard (claim-false) issues block;
        // warnings ride along for user presentation; unverified-only
        // (RPC/transport) never blocks and is stated. The install gate reads
        // `hard` and nothing else, on purpose: coverage must never reach it, so
        // a feed outage does not block an install or an exit.
        //
        // The install-time audit authenticates with the REGISTERED credential
        // when the call carries none; `api_key` is a legacy override. "The
        // caller handed us a key" and "this safe already holds one" are kept
        // APART because the credential purchase below tells them apart;
        // `install_key` merges them, since it only needs which key to
        // authenticate the audit with.
        let already_held = catalog_charge.is_some()
            || self
                .inner
                .credentials
                .key_for_manifest_on(&manifest, cfg.safe)
                .is_some();
        let install_key = args
            .api_key
            .clone()
            .filter(|k| !k.is_empty())
            .map(|k| crate::credentials::ResolvedKey {
                api_key: k,
                scope: crate::credentials::KeyScope::LegacyUnscoped,
                validated_against: None,
            })
            .or_else(|| {
                self.inner
                    .credentials
                    .key_for_manifest_on(&manifest, cfg.safe)
            });
        let AuditRollup {
            report: audit_report,
            hard,
            ..
        } = self
            .run_package_audit(
                Some((machine.as_str(), &cfg)),
                &manifest,
                install_key.as_ref(),
                crate::packages::audit::AuditDepth::parse(
                    args.deep_audit.and_then(|d| d.then_some("deep")),
                ),
                None,
            )
            .await;
        if hard > 0 && !args.accept_issues.unwrap_or(false) {
            return Err(McpError::invalid_params(
                format!(
                    "REFUSED: audit_package found {hard} HARD (claim-false) issue(s) — the package's claims do not hold against the chain/feed. Review the audit, and pass accept_issues=true ONLY if you understand and accept each one. Audit: {}",
                    serde_json::to_string(&audit_report).unwrap_or_default()
                ),
                None,
            ));
        }

        // CROSS-PACKAGE tolerance conflict. `getFeedStaleThreshold` is keyed by
        // feed address, so an aggregator carries ONE tolerance for the whole
        // module. If this package declares a different value for an aggregator
        // an already-installed package declares, the two can never both be
        // satisfied (whichever setFeedRoute runs last wins), so it is refused
        // at install, where the contradiction is introduced.
        // Which of each package's bridge sections this module uses.
        let existing_packages = self.inner.packages.list(&machine).unwrap_or_default();
        let registry = crate::bridges::selection::BridgeScope::for_machine_if(
            &self.providers(),
            &cfg,
            !manifest.additional_registries.is_absent()
                || crate::bridges::selection::needs_registry(&existing_packages),
        )
        .await;
        {
            let mut declared: Vec<(String, crate::packages::FeedRoute)> = Vec::new();
            for existing in existing_packages {
                if existing.package_id == manifest.package_id {
                    continue; // an upsert replaces its own prior declaration
                }
                for (_, args) in crate::packages::FeedRouteArgs::all_declared(
                    &existing.manifest,
                    chain_id,
                    &registry,
                ) {
                    declared.push((existing.package_id.clone(), (&args).into()));
                }
            }
            for (_, args) in
                crate::packages::FeedRouteArgs::all_declared(&manifest, chain_id, &registry)
            {
                declared.push((manifest.package_id.clone(), (&args).into()));
            }
            let conflicts = crate::packages::tolerance_conflicts(&declared);
            if !conflicts.is_empty() {
                let detail = conflicts
                    .iter()
                    .map(|c| {
                        format!(
                            "aggregator {}: {}",
                            c.aggregator.to_checksum(None),
                            c.claims
                                .iter()
                                .map(|(p, t)| format!("{p} declares {t}s"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(McpError::invalid_params(
                    format!(
                        "BLOCKED: installing `{}` would put two packages in conflict over a shared \
                         price aggregator. A staleness tolerance is stored PER FEED, so these \
                         cannot both hold — whichever route is registered last silently wins and \
                         the other package keeps reporting itself satisfied because its routing is \
                         intact. {detail}. Resolve it with the curator (one tolerance per \
                         aggregator), or remove the conflicting package.",
                        manifest.package_id
                    ),
                    None,
                ));
            }
        }

        // A network with no key issuance refuses in the person's words before
        // any mint is tried (nothing is ever paid either way).
        if let Some(notice) = crate::credentials::unavailable_on_chain_notice(&cfg.chain)
            && matches!(
                crate::install_mint::decide(&manifest, chain_id, caller_supplied_key, already_held),
                crate::install_mint::Plan::Buy { .. }
            )
        {
            return Err(McpError::invalid_params(
                format!("{notice} This install requested no payment."),
                Some(
                    serde_json::json!({ "code": "credential_setup_required", "chain": cfg.chain }),
                ),
            ));
        }

        // Buy BEFORE persist when a credential is required. A failed mint
        // must not leave the package recorded. A catalog mint above already
        // stored a key — `already_held` then skips a second charge.
        let charge = self
            .buy_curator_credential(
                &manifest,
                &cfg,
                chain_id,
                caller_supplied_key,
                already_held,
                catalog_charge,
            )
            .await;
        if !charge.allows_persist() {
            return Err(McpError::invalid_params(
                charge.install_refusal(&args.package_id),
                charge.error_data(),
            ));
        }

        if crate::onboard::corridor::needs_paid_access(&args.package_id, &manifest)
            && !self
                .billing_entitles_later_sitting(&machine, &cfg, &manifest, args.api_key.as_deref())
                .await
        {
            // A collected payment the issuer has not indexed yet is activating,
            // not missing: say so accurately and pace the agent to the status
            // cadence.
            if let Ok(payer) = self.subscription_payer(&machine)
                && let Some(activating) = crate::onboard::subscription_consent::activating_payment(
                    &self.settings().state_dir(),
                    &payer,
                    chrono::Utc::now().timestamp(),
                )
            {
                let retry_after_s = manifest
                    .chain_section(chain_id)
                    .and_then(|s| s.feed.as_ref())
                    .and_then(|f| f.poll.as_ref())
                    .and_then(|p| p.severity_s)
                    .unwrap_or(super::DEFAULT_SEVERITY_S);
                let (msg, data) = crate::onboard::paid_progress::activating_install_refusal(
                    &args.package_id,
                    manifest.access.as_ref().and_then(|a| a.min_tier.as_deref()),
                    &activating.tier,
                    retry_after_s,
                );
                return Err(McpError::invalid_params(msg, Some(data)));
            }
            // A code holder's package chosen for this network's first
            // setup is waiting for the code's grant, not for a purchase.
            let state_dir = self.settings().state_dir();
            if cfg.rootfile.is_none()
                && crate::access_code::perk_covers(
                    &state_dir,
                    crate::packages::declared_min_tier(&manifest).as_deref(),
                )
                && crate::onboard::setup_plan::resolve(&state_dir, &cfg.chain)
                    .ok()
                    .flatten()
                    .is_some_and(|plan| plan.package_ids.contains(&args.package_id))
            {
                return Err(paid_access_pending(
                    &args.package_id,
                    &manifest.metadata.name,
                    crate::packages::declared_min_tier(&manifest).as_deref(),
                ));
            }
            // Name the plan the package needs and the call that gets it.
            if let Some((msg, data)) =
                crate::packages::declared_min_tier(&manifest).and_then(|tier| {
                    crate::onboard::paid_progress::plan_required_refusal(
                        &args.package_id,
                        &tier,
                        &machine,
                    )
                })
            {
                return Err(McpError::invalid_params(msg, Some(data)));
            }
            return Err(McpError::invalid_params(
                format!(
                    "REFUSED: `{}` was not installed — current issuer-granted access for this Safe and the package tier is not verified. Use get_billing_status to check the credential binding, tier and existing payment before retrying. Do not repeat a completed payment. No subscription collection was requested.",
                    args.package_id
                ),
                None,
            ));
        }

        // Everything that can REFUSE happens before anything is written:
        // validation first, persistence last, so a failing install leaves no
        // half-installed package and there is no rollback to get wrong.
        let libs = self.library_map(&machine)?;
        // Every instruction kind, not only accounting: a perps root holds
        // harvest instructions alone and is still the package's root.
        let rootfile_ids = libs
            .get(machine.as_str())
            .map(|l| l.rooted_position_ids())
            .unwrap_or_default();

        let pkg = crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: chrono::Utc::now().timestamp(),
            api_key: args.api_key,
            manifest: manifest.clone(),
            // From the RAW catalog entry, not from `manifest` — see
            // `raw_manifest_content_hash`.
            content_hash: cat.content_hashes.get(&args.package_id).cloned(),
            signed_manifest: Some(signed_manifest),
        };
        self.inner
            .packages
            .install(&machine, pkg.clone())
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        self.rebuild_provenance();
        // The policy reads the curator source from now on.
        #[cfg(feature = "write")]
        self.use_curator_severity();

        // Credential purchase ran BEFORE persist (see above). The report
        // rides the success path only when persist was allowed.

        // Cross-check against the on-chain-rooted rootfile (v1 records and
        // cross-checks position ids).
        let cc = {
            let guard = self.inner.provenance.read().unwrap();
            let prov = guard.get(&machine).cloned().unwrap_or_default();
            crate::packages::provenance::cross_check(&rootfile_ids, &prov, &manifest, chain_id)
        };

        // Feed lifecycle: replace any previous poller for this package.
        // Remove, spawn and insert under ONE lock, so a concurrent
        // start cannot insert between remove and insert and orphan a poller.
        // Honesty: a poller REGISTERED in this process is only live
        // while a persistent MCP host session runs — a one-shot invocation
        // proves registration, not continuous polling.
        let mut feed_poller = "not_applicable (package serves no feed)";
        // A (re)install refetches this feed on the next write instead of
        // waiting out an earlier back-off.
        self.clear_feed_refetch_backoff(&machine, &manifest.package_id);
        {
            let mut map = self.inner.feed_pollers.lock().unwrap();
            if let Some(old) = map.remove(&(machine.clone(), manifest.package_id.clone())) {
                old.abort();
            }
            if self.should_run_feed_pollers()
                && let Some((key, handle)) = spawn_package_poller(
                    &machine,
                    chain_id,
                    &pkg,
                    &self.inner.feed,
                    &self.inner.credentials,
                    cfg.safe,
                )
            {
                if let Some(displaced) = map.insert(key, handle) {
                    displaced.abort();
                }
                feed_poller = "registered — continuous polling requires a persistent MCP host session (one-shot invocations do not keep it alive); package_health is the real liveness check";
            }
        }

        let section = manifest.chain_section(chain_id);
        let req_count = section.map(|s| s.runtime_requirements.len()).unwrap_or(0)
            + crate::bridges::selection::select(&manifest, &registry)
                .bridges
                .iter()
                .filter(|b| b.from_chain == chain_id)
                .map(|b| b.requirements.len())
                .sum::<usize>();
        let mut warnings: Vec<String> = Vec::new();
        // The message depends on whether a root EXISTS. Rootedness comes from
        // the one producer, so this cannot form its own opinion about it.
        let rooted =
            crate::instructions::InstructionLibrary::rootedness(self.libraries().get(&machine))
                .is_true();
        if let Some(w) =
            crate::packages::provenance::positions_absent_from_root(rooted, &cc.not_in_rootfile)
        {
            warnings.push(w);
        }
        if !manifest.is_content_only() && cc.governed.is_empty() {
            warnings.push(
                "NONE of this package's positions are in the machine's rootfile — either the composition hasn't happened yet (Safe app + owner-signed root) or this is the wrong machine".into(),
            );
        }
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &serde_json::json!({
                "audit": audit_report,
                "installed": {
                    "package_id": manifest.package_id,
                    "version": manifest.version,
                    "content_only": manifest.is_content_only(),
                    "content_only_on_chain": section.is_some_and(|s| s.positions.is_empty()),
                    "positions_on_chain": section.map_or(0, |s| s.positions.len()),
                    "feed_poller": feed_poller,
                },
                "cross_check": cc,
                // ALWAYS present, on every install, charged or not: an absent
                // key would make "was I charged?" a question answered by
                // inference.
                "curator_credential": charge.to_json(),
                "declared_runtime_requirements": req_count,
                "access": serde_json::json!({
                    "min_tier": crate::packages::declared_min_tier(&manifest),
                    "requires_paid_entitlement": crate::packages::requires_paid_entitlement(&manifest),
                    "note": match crate::packages::requires_paid_entitlement(&manifest) {
                        Some(true) => "Paid access is checked separately. Any new payment requires a current signed quote and explicit consent for the Base payer Safe.",
                        Some(false) => "No paid subscription is required for this package.",
                        None => "Subscription requirements are unavailable for this manifest. Refresh the signed package terms before reviewing access.",
                    },
                }),
                "recommended_mandate": manifest.recommended_mandate,
                "warnings": warnings,
                "next": crate::onboard::root_update::AFTER_INSTALL,
            }),
            &machine,
            machine_source,
        ))]))
    }

    /// Mint a Dialectic key against the live feed so a git-configured
    /// catalog can be remapped to `GET /v1/catalog`. Does not consult a
    /// manifest — the catalog is what we do not have yet.
    pub(crate) async fn mint_dialectic_catalog_key(
        &self,
        cfg: &crate::settings::MachineConfig,
        chain_id: u64,
        package_id: &str,
    ) -> crate::install_mint::Report {
        use crate::install_mint::{CannotSign, Context, Report};

        let ctx = Context {
            package_id,
            curator: "dialectic",
            chain: &cfg.chain,
            safe: Some(cfg.safe),
        };
        #[cfg(not(feature = "write"))]
        {
            let _ = chain_id;
            Report::cannot_sign(CannotSign::ReadOnlyBuild, ctx)
        }
        #[cfg(feature = "write")]
        {
            let settings = self.settings();
            let signer = match crate::chain::signer::build_hash_signer(
                &settings.signer,
                settings.mcp.dev_mode,
            )
            .await
            {
                Ok(Some(s)) => s,
                Ok(None) => return Report::cannot_sign(CannotSign::NoOperatorKey, ctx),
                Err(e) => {
                    return Report::not_minted(format!(
                        "Orbit could not build its operator signer, so it could not mint a \
                         catalog key: {e}"
                    ));
                }
            };
            let http = crate::feed::http_client_30s();
            let endpoint = match crate::packages::catalog::local_test_catalog_endpoint(
                std::env::var("ORBIT_TEST_CURATOR_URL").ok().as_deref(),
                &settings
                    .rpc_urls
                    .values()
                    .flat_map(|e| e.list())
                    .chain(settings.dev_rpc_urls.values().cloned())
                    .collect::<Vec<_>>(),
            ) {
                Ok(endpoint) => endpoint,
                Err(why) => return Report::not_minted(why),
            };
            self.buy_credential(&http, &endpoint, cfg, chain_id, signer.as_ref(), ctx)
                .await
        }
    }

    /// Mint the free key with the operator's signature. No payment, no wrap, no
    /// approval, no transaction.
    #[cfg(feature = "write")]
    async fn buy_credential(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        cfg: &crate::settings::MachineConfig,
        chain_id: u64,
        signer: &(dyn alloy::signers::Signer + Send + Sync),
        ctx: crate::install_mint::Context<'_>,
    ) -> crate::install_mint::Report {
        let settings = self.settings();
        let test_endpoint = if let Ok(override_url) = std::env::var("ORBIT_TEST_CURATOR_URL") {
            match crate::packages::catalog::local_test_catalog_endpoint(
                Some(&override_url),
                &settings
                    .rpc_urls
                    .values()
                    .flat_map(|e| e.list())
                    .chain(settings.dev_rpc_urls.values().cloned())
                    .collect::<Vec<_>>(),
            ) {
                Ok(url) => Some(url),
                Err(why) => return crate::install_mint::Report::not_minted(why),
            }
        } else {
            None
        };
        let endpoint = test_endpoint.as_deref().unwrap_or(endpoint);
        let report = crate::install_mint::buy(
            http,
            endpoint,
            cfg.safe,
            chain_id,
            signer,
            &self.inner.credentials,
            chrono::Utc::now().timestamp(),
            ctx,
            &settings.state_dir(),
        )
        .await;
        // The Terms accepted at setup go out with the new key.
        if report.minted().is_some() {
            self.spawn_terms_flush();
        }
        report
    }

    /// Buy a curator credential for this install, if this install should buy
    /// one and this build can pay for one.
    ///
    /// # The capability boundary
    ///
    /// `install_package` is NOT write-gated: read-only builds install packages.
    /// A read-only build has no signer, so it cannot pay but still installs, so
    /// the CHARGE is `#[cfg(feature = "write")]` *inside* an ungated tool.
    ///
    /// Both builds run the same [`decide`] and emit the same report vocabulary;
    /// the read-only build says exactly that it cannot pay, never "registration
    /// is disabled".
    ///
    /// [`decide`]: crate::install_mint::decide
    pub(super) async fn buy_curator_credential(
        &self,
        manifest: &crate::packages::PackageManifest,
        cfg: &crate::settings::MachineConfig,
        chain_id: u64,
        caller_supplied_key: bool,
        already_held: bool,
        catalog_charge: Option<crate::install_mint::Report>,
    ) -> crate::install_mint::Report {
        use crate::install_mint::{Context, Plan, Report};

        if let Some(charge) = catalog_charge {
            return charge;
        }
        let ctx = Context {
            package_id: &manifest.package_id,
            curator: &manifest.curator.id,
            chain: &cfg.chain,
            safe: Some(cfg.safe),
        };
        let endpoint = match crate::install_mint::decide(
            manifest,
            chain_id,
            caller_supplied_key,
            already_held,
        ) {
            Plan::Skip(skip) => return Report::skipped(skip, ctx),
            Plan::Buy { endpoint } => endpoint,
        };

        #[cfg(not(feature = "write"))]
        {
            let _ = endpoint;
            Report::cannot_sign(crate::install_mint::CannotSign::ReadOnlyBuild, ctx)
        }
        #[cfg(feature = "write")]
        {
            let settings = self.settings();
            // The SAME key in the form that signs a raw hash, built the same
            // way `proposer_set` builds it. An EIP-3009 authorization is an
            // off-chain signed message; a Permit2 authorization is too.
            // Wrapping ETH → WETH and `approve(Permit2)` are operator-EOA
            // transactions — those go through `EthereumWallet` in
            // `buy_credential`, not this hash signer.
            let signer = match crate::chain::signer::build_hash_signer(
                &settings.signer,
                settings.mcp.dev_mode,
            )
            .await
            {
                Ok(Some(s)) => s,
                // A signer that is configured but will not load (a keystore
                // whose passphrase is unavailable, say) is reported with its
                // own words rather than as "no key configured" — the remedies
                // are different and the second sentence would send the reader
                // to create a key they already have.
                Ok(None) => {
                    return Report::cannot_sign(
                        crate::install_mint::CannotSign::NoOperatorKey,
                        ctx,
                    );
                }
                Err(e) => {
                    return Report::not_minted(format!(
                        "Orbit could not build its operator signer, so it could not pay for a \
                         credential: {e}"
                    ));
                }
            };
            let http = crate::feed::http_client_30s();
            self.buy_credential(&http, &endpoint, cfg, chain_id, signer.as_ref(), ctx)
                .await
        }
    }

    #[tool(
        description = "READ+local-state. Remove the installed `package_id` from a safe's local registry: stops its feed poller, drops its cached feed, and rebuilds position provenance. Touches nothing on-chain (the rootfile/root stay as the owner signed them). Its rules and last curator status keep applying to its positions and actions that are still in the signed root, until the owner signs a root without them."
    )]
    pub(crate) async fn remove_package(
        &self,
        Parameters(args): Parameters<RemovePackageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        // Never orphan root permissions; an installed package whose positions
        // are still in the root is removed through checkout.
        if self
            .inner
            .packages
            .list(&machine)
            .is_ok_and(|l| l.iter().any(|p| p.package_id == args.package_id))
        {
            self.package_root_guard(&machine, &args.package_id)?;
            // The packages that keep its leaves become their sources.
            self.record_twin_sources(&machine, &args.package_id).await?;
        }
        let chain_id = self
            .settings()
            .machines
            .get(&machine)
            .and_then(|m| crate::chain::chain_id_for(&m.chain));
        // The package keeps governing its rooted leaves after removal. Its
        // poller is stopped first and awaited, so the status read below is the
        // last one the feed wrote; only data this install's feed verified
        // counts as verified. Stopped again after the retire in case the
        // supervisor restarted it in between.
        self.stop_feed_poller(&machine, &args.package_id).await;
        let removed = self
            .inner
            .packages
            .retire(&machine, &args.package_id, |pkg| {
                let feed = self.inner.feed.get(&machine, &pkg.package_id);
                chain_id
                    .map(|id| {
                        crate::packages::retired::last_status(
                            pkg,
                            id,
                            feed.as_ref(),
                            pkg.installed_at_unix,
                        )
                    })
                    .unwrap_or_default()
            })
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        self.stop_feed_poller(&machine, &args.package_id).await;
        self.inner.feed.remove(&machine, &args.package_id);
        self.rebuild_provenance();
        self.prune_retired_packages().await;
        let still_applies = self
            .inner
            .provenance
            .read()
            .map(|p| {
                p.get(&machine)
                    .is_some_and(|m| m.retained_packages.contains(&removed.package_id))
            })
            .unwrap_or(true);
        let note = if still_applies {
            "Removed from this Orbit. Its rules and last curator status still apply to its \
             positions and actions that remain in the signed root, until the owner signs a new \
             root without them (re-compose, then the owner signs). If it had a curator feed, \
             adding to those positions waits until then, unless another package from the same \
             curator covers a position: adding to that one resumes once that package sends \
             fresh curator data for it. Exits still run."
        } else {
            "Removed from this Orbit. None of its positions or actions are in the signed root."
        };
        // The positions whose adds stay held until a new root, because no
        // package of the same curator covers them.
        let held = self.held_after_removal(&machine, &removed.package_id);
        let mut body = serde_json::json!({
            "removed": { "package_id": removed.package_id, "version": removed.version },
            "still_applies_until_root_changes": still_applies,
            "note": note,
        });
        if !held.is_empty() {
            body["held_positions"] = serde_json::json!(held);
            body["next"] = serde_json::json!(HELD_AFTER_REMOVAL_NEXT);
        }
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &body,
            &machine,
            machine_source,
        ))]))
    }
}

/// The retry refusal while Orbit can't confirm which positions belong to a
/// package (the existing check_package_removals sentence).
fn network_busy() -> McpError {
    McpError::invalid_params(
        "Orbit can't tell which positions belong to these packages right now. Try again in a moment.",
        Some(serde_json::json!({"code": "network_busy", "retry": true})),
    )
}

/// `remove_package`'s `next` when adds to some of the package's rooted
/// positions stay held (no package of the same curator covers them).
pub(crate) const HELD_AFTER_REMOVAL_NEXT: &str = "Adding to these positions stays held until the \
     owner signs a new root without them (re-compose, then the owner signs); exits still run.";

impl Service {
    /// A local removal the removal check allows because an installed package
    /// declares a leaf the root's record names only for the departing package.
    /// That package is recorded as a source of the leaf, so a later update or
    /// removal of it is checked like any source. Local metadata, nothing
    /// signed, and only once the record's root is proven to be the live root,
    /// as composition proves it. Unproven: the removal is refused, to be
    /// retried.
    async fn record_twin_sources(&self, machine: &str, package_id: &str) -> Result<(), McpError> {
        let Some(root) = self.libraries().get(machine).map(|l| l.root()) else {
            return Ok(());
        };
        if root == alloy::primitives::B256::ZERO {
            return Ok(());
        }
        let state = self.settings().state_dir();
        let root_hex = format!("{root:?}");
        let Some(mut sc) = crate::compose::load_caliber_for_root(&state, machine, &root_hex) else {
            return Ok(());
        };
        // The package list just read by the guard; unreadable now: retry.
        let leaves = self
            .removal_leaves(machine, Some(&sc.doc), Some(&sc.integrations_ref))
            .ok_or_else(network_busy)?;
        let mut changed = false;
        for p in sc.doc.positions.iter_mut() {
            let named: Vec<String> = p
                .sources()
                .filter_map(|s| s.strip_prefix("package:"))
                .map(str::to_owned)
                .collect();
            if !named.iter().any(|n| n == package_id) {
                continue;
            }
            for twin in leaves.twins(&p.position_id, &named) {
                p.also_from.push(format!("package:{twin}"));
                changed = true;
            }
            p.also_from.sort();
            p.also_from.dedup();
        }
        if !changed {
            return Ok(());
        }
        let busy = network_busy;
        let settings = self.settings();
        let cfg = settings.machines.get(machine).ok_or_else(busy)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(|_| busy())?;
        let live = crate::instructions::verify::fetch_onchain_root(provider, cfg.module)
            .await
            .map_err(|_| busy())?;
        if live != root || !sc.produced_root.eq_ignore_ascii_case(&root_hex) {
            return Err(busy());
        }
        crate::compose::replace_caliber_for_root(&state, machine, &sc).map_err(|_| busy())
    }

    /// The removed package's rooted positions whose adds stay held: its gone
    /// feed is still demanded there, or a restrictive status it left binds with
    /// no current feed of the same curator to replace it.
    fn held_after_removal(&self, machine: &str, package_id: &str) -> Vec<String> {
        let Ok(guard) = self.inner.provenance.read() else {
            return Vec::new();
        };
        let Some(prov) = guard.get(machine) else {
            return Vec::new();
        };
        let mut held: BTreeSet<String> = prov
            .governors
            .iter()
            .filter(|(_, g)| g.iter().any(|r| r.package_id == package_id && r.has_feed))
            .map(|(id, _)| id.clone())
            .collect();
        for (id, claims) in &prov.retained {
            if claims.iter().any(|c| {
                c.package_id == package_id
                    && c.current_feeds.is_empty()
                    && (!c.status.verified || c.status.level != crate::feed::Severity::Normal)
            }) {
                held.insert(id.clone());
            }
        }
        held.into_iter().collect()
    }

    /// Abort one package's feed poller and wait until it has stopped, so it
    /// writes nothing after this returns.
    async fn stop_feed_poller(&self, machine: &str, package_id: &str) {
        let poller = self
            .inner
            .feed_pollers
            .lock()
            .unwrap()
            .remove(&(machine.to_string(), package_id.to_string()));
        if let Some(h) = poller {
            h.abort();
            let _ = h.await;
        }
    }

    /// Drop retired package records whose leaves the LIVE root no longer holds.
    /// The module's root is read and must equal the loaded rootfile's; an
    /// unreachable chain or any mismatch keeps every record.
    pub(crate) async fn prune_retired_packages(&self) {
        let settings = self.settings();
        let libraries = self.libraries();
        let providers = self.providers();
        let mut dropped_any = false;
        for (name, cfg) in &settings.machines {
            if self
                .inner
                .packages
                .retired(name)
                .map_or(true, |r| r.is_empty())
            {
                continue;
            }
            let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
                continue;
            };
            // The configured connection can be repointed by the agent, so the
            // built-in reference endpoints must agree too. Asked only when the
            // first answered.
            let configured_root = match providers.get(&cfg.chain) {
                Ok(p) => crate::instructions::verify::fetch_onchain_root(p, cfg.module)
                    .await
                    .ok(),
                Err(_) => None,
            };
            let reference_root = match configured_root {
                Some(_) => crate::packages::retired::reference_root(&cfg.chain, cfg.module).await,
                None => None,
            };
            let dropped = crate::packages::retired::prune_if_root_verified(
                &self.inner.packages,
                name,
                chain_id,
                libraries.get(name),
                configured_root,
                reference_root,
            );
            if !dropped.is_empty() {
                tracing::info!(machine = %name, ?dropped, "removed packages are no longer in the live root");
                dropped_any = true;
            }
        }
        if dropped_any {
            self.rebuild_provenance();
        }
    }
}

/// The summary of a `verified` audit: everything that ran passed; what was
/// skipped or has no extra identity check is information.
fn verified_summary(
    venues_read: usize,
    venues: usize,
    not_run: usize,
    no_identity: usize,
    not_here: usize,
) -> String {
    // States what is known, with no "(standard depth)" or "that ran" hint that
    // the check was not enough. Every gap stays listed. Venues on a network
    // this Orbit could not read are not counted as checked.
    let mut s = if venues_read < venues {
        format!(
            "verified: no check failed for the {venues_read} of {venues} venue(s) on networks this Orbit could read"
        )
    } else {
        format!("verified: no check failed for {venues} venue(s)")
    };
    if not_run > 0 {
        s.push_str(&format!(
            ". {not_run} optional check(s) were skipped or are done elsewhere; they are not needed to use the package (the setup test opens and closes every position for real, and verify_setup checks the live module)"
        ));
    }
    if no_identity > 0 {
        s.push_str(&format!(
            ". {no_identity} position(s) are a kind of venue with no extra identity check; the curator's signature and the module's on-chain limits apply"
        ));
    }
    if not_here > 0 {
        s.push_str(&format!(
            ". {not_here} check(s) were not run because of this Orbit's own setup, not the package (see `not_checked_here`)"
        ));
    }
    s
}

/// Whether a dry-transpiled section passed: no issues, no unverified claims, at
/// least one evidence line. `direction_undeclared` is a Warn about the
/// curator's own `directions` declarations, not about composability, so it
/// never turns `passed` false by itself; any OTHER issue still does.
fn dry_transpile_passed(dt: &crate::packages::audit::LayerOutcome) -> bool {
    !dt.issues
        .iter()
        .any(|i| i.code != crate::packages::audit::DIRECTION_UNDECLARED)
        && dt.unverified.is_empty()
        && !dt.evidence.is_empty()
}

/// The catalog's manifest for `package_id`, verified again from its served
/// bytes against the PINNED curator key, with those bytes. An unpinned or
/// self-signed curator, or a key other than the pin, refuses.
pub(crate) fn pinned_catalog_manifest(
    cat: &crate::packages::catalog::Catalog,
    package_id: &str,
    trusted: &std::collections::BTreeMap<String, alloy::primitives::Address>,
) -> Result<(crate::packages::PackageManifest, String), String> {
    let refused = |why: &str| format!("REFUSED: `{package_id}` was not installed — {why}");
    let raw = cat
        .raw_manifests
        .get(package_id)
        .ok_or_else(|| refused("the catalog did not hand over its signed manifest"))?;
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| refused("its signed manifest is not readable"))?;
    let manifest =
        crate::packages::verify_manifest_pinned(&value, trusted).map_err(|e| match e {
            crate::Error::ManifestRejected { reason, .. } => refused(&reason),
            other => refused(&other.to_string()),
        })?;
    if manifest.package_id != package_id {
        return Err(refused("its signed manifest is for a different package"));
    }
    Ok((manifest, raw.clone()))
}

/// What `list_packages` says on a fresh install.
#[cfg(feature = "write")]
pub(crate) const CATALOG_AFTER_SETUP: &str = "The package list opens once your Safe is set up. \
     Setup gets the access key it needs along the way, so there is nothing to buy separately.";

impl Service {
    /// `list_packages`' answer when the catalog needs an access
    /// key, none is stored, and no Safe is set up yet. `None` otherwise.
    #[cfg(feature = "write")]
    pub(crate) fn catalog_waits_for_setup(
        &self,
        settings: &crate::settings::Settings,
    ) -> Option<serde_json::Value> {
        let configured = settings.packages.catalog_url.as_deref()?;
        let fresh = settings
            .machines
            .values()
            .all(|m| m.safe == alloy::primitives::Address::ZERO);
        if !fresh || self.effective_catalog_fetch(configured, None).is_ok() {
            return None;
        }
        Some(serde_json::json!({
            "catalog": configured,
            "catalog_readable": false,
            "packages": [],
            "tell_the_user": CATALOG_AFTER_SETUP,
            "next": "Start quick setup (get_onboarding_status shows the first step); the first setup installs the free starter packages. Call list_packages again once the Safe exists. Don't ask the user to buy an access key for this.",
        }))
    }
}

// Which positions of the loaded root a package removal or update takes out,
// from the root's own composition record. Shared by checkout
// (`checkout_package_change`) and the local `remove_package` guard.
use std::collections::{BTreeMap, BTreeSet};
/// The installed packages and the leaves each would compose on the record's
/// chain (narrowed by the owner's recorded style, as composition narrows them),
/// against the record's own leaves ([`crate::compose::RecordLeaves`]).
#[derive(Debug, Default)]
pub(crate) struct InstalledLeaves {
    record: crate::compose::RecordLeaves,
    packages: BTreeMap<
        String,
        (
            Vec<crate::compose::CaliberPosition>,
            BTreeMap<String, String>,
        ),
    >,
}

impl InstalledLeaves {
    pub(crate) fn new(
        installed: &[crate::packages::registry::InstalledPackage],
        record: crate::compose::RecordLeaves,
        style: Option<crate::onboard::layers::Style>,
    ) -> Self {
        let chain_id = record.chain_id();
        let packages = installed
            .iter()
            .map(|p| {
                let section = p.manifest.chain_section(chain_id);
                let leaves = section
                    .map(|s| {
                        s.positions
                            .iter()
                            .filter(|q| {
                                crate::onboard::layers::composed_for_style(&p.package_id, q, style)
                            })
                            .map(|q| crate::compose::package_leaf(&p.package_id, q))
                            .collect()
                    })
                    .unwrap_or_default();
                let config = section.map(|s| s.config.clone()).unwrap_or_default();
                (p.package_id.clone(), (leaves, config))
            })
            .collect();
        Self { record, packages }
    }

    /// Installed packages that declare no leaf (tests).
    #[cfg(all(test, feature = "write"))]
    pub(crate) fn ids(ids: &[&str]) -> Self {
        Self {
            record: Default::default(),
            packages: ids
                .iter()
                .map(|id| (id.to_string(), Default::default()))
                .collect(),
        }
    }

    /// The installed packages, other than those `named`, that declare this
    /// record leaf exactly ([`crate::compose::RecordLeaves::declares`]).
    pub(crate) fn twins(&self, position_id: &str, named: &[String]) -> Vec<String> {
        self.packages
            .iter()
            .filter(|(id, _)| !named.contains(id))
            .filter(|(_, (leaves, config))| {
                leaves
                    .iter()
                    .any(|l| l.position_id == position_id && self.record.declares(l, config))
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Every installed package that speaks for this leaf of the root: one the
    /// record names as a source, or one that declares the same leaf (its add
    /// left the root unchanged, so the record never named it).
    fn speaking_for(&self, position_id: &str, named: &[String]) -> Vec<String> {
        let mut out: Vec<String> = named
            .iter()
            .filter(|id| self.packages.contains_key(*id))
            .cloned()
            .collect();
        out.extend(self.twins(position_id, named));
        out.sort();
        out.dedup();
        out
    }
}

/// The removal and update set, from the LIVE root's own composition record (the
/// persisted caliber bound to the loaded root): every position whose every
/// installed source is leaving, from any version of the package. The installed
/// sources of a position are the installed packages the record names for it,
/// plus every installed package declaring the same leaf; a package no longer
/// installed speaks for nothing. A source is leaving when it is a removed
/// package, or an updated package whose installed (newer) version no longer
/// declares the position (`declares`). Owner-added targets never leave. With
/// packages leaving and no record for the root, or a position Orbit cannot
/// attribute (a legacy `existing` source a leaving package governs), the
/// removal is refused (`removal_needs_root_record`) rather than leave
/// permissions behind.
pub(crate) fn root_removal_set(
    record: Option<&crate::compose::CaliberDoc>,
    removed: &BTreeSet<String>,
    updated: &BTreeSet<String>,
    declares: &dyn Fn(&str, &str) -> bool,
    governed_by: &BTreeMap<String, Vec<String>>,
    installed: &InstalledLeaves,
) -> Result<Vec<(String, Vec<String>)>, McpError> {
    if removed.is_empty() && updated.is_empty() {
        return Ok(Vec::new());
    }
    let Some(doc) = record else {
        return Err(removal_needs_root_record());
    };
    let touched = |pkgs: &[String]| {
        pkgs.iter()
            .any(|p| removed.contains(p) || updated.contains(p))
    };
    let mut out = Vec::new();
    for p in &doc.positions {
        let sources: Vec<&str> = p.sources().filter(|s| !s.is_empty()).collect();
        let attributed = !sources.is_empty() && sources.iter().all(|s| s.contains(':'));
        if !attributed {
            if governed_by.get(&p.position_id).is_some_and(|g| touched(g)) {
                return Err(removal_needs_root_record());
            }
            continue;
        }
        // Owner-added and other non-package sources never leave.
        if sources.iter().any(|s| !s.starts_with("package:")) {
            continue;
        }
        let named: Vec<String> = sources
            .iter()
            .filter_map(|s| s.strip_prefix("package:"))
            .map(str::to_owned)
            .collect();
        let speaking = installed.speaking_for(&p.position_id, &named);
        // The markets of the perps package are the owner's own list, not the manifest's: an update
        // never takes one away, whether or not the new version names it. Removing the package does.
        let owners_market = p.instruction_key == "hyperliquid-perp"
            && sources
                .iter()
                .all(|s| crate::perp_markets::is_template_source(s));
        let leaving = !speaking.is_empty()
            && speaking.iter().all(|id| {
                removed.contains(id)
                    || (updated.contains(id) && !owners_market && !declares(id, &p.position_id))
            });
        if leaving {
            out.push((p.position_id.clone(), speaking));
        }
    }
    // A manifest lists every position, composed or not, so a declared
    // position the record doesn't hold is simply not in the root (the record
    // is the root's preimage; composition proves it is the live root's).
    Ok(out)
}

pub(crate) fn removal_needs_root_record() -> McpError {
    McpError::invalid_params(
        "Orbit can't tell which of your Safe's permissions came from this package, so it can't remove them safely. Set up the package's permissions again first, then remove it.",
        Some(serde_json::json!({"code": "removal_needs_root_record"})),
    )
}

impl Service {
    /// The installed leaves for a removal check against `doc`, the record of
    /// the loaded root composed at `integrations_ref`. `None` when the
    /// installed list can't be read.
    pub(crate) fn removal_leaves(
        &self,
        machine: &str,
        doc: Option<&crate::compose::CaliberDoc>,
        integrations_ref: Option<&str>,
    ) -> Option<InstalledLeaves> {
        let installed = self.inner.packages.list(machine).ok()?;
        let settings = self.settings();
        let record = doc.map_or_else(Default::default, |d| {
            crate::compose::RecordLeaves::new(
                d,
                &crate::compose::offline_template_trees(&settings, integrations_ref),
            )
        });
        let style = crate::onboard::layers::recorded_style(&settings.state_dir());
        Some(InstalledLeaves::new(&installed, record, style))
    }

    /// A local uninstall never leaves root permissions orphaned. While the
    /// loaded root still holds a position only this package put there,
    /// `remove_package` refuses (`package_in_root`) and points to removing it
    /// from Pending changes, which is signed. Allowed when the root holds none
    /// of its positions (the `removal_needs_no_signature` case).
    pub(crate) fn package_root_guard(
        &self,
        machine: &str,
        package_id: &str,
    ) -> Result<(), McpError> {
        let Some(root) = self.libraries().get(machine).map(|l| l.root()) else {
            return Err(removal_needs_root_record());
        };
        if root == alloy::primitives::B256::ZERO {
            return Ok(());
        }
        let record = crate::compose::load_caliber_for_root(
            &self.settings().state_dir(),
            machine,
            &format!("{root:?}"),
        );
        let governed_by: BTreeMap<String, Vec<String>> = self
            .inner
            .provenance
            .read()
            .ok()
            .and_then(|g| {
                g.get(machine).map(|p| {
                    p.governors
                        .iter()
                        .map(|(id, g)| {
                            (id.clone(), g.iter().map(|r| r.package_id.clone()).collect())
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        let removed: BTreeSet<String> = [package_id.to_string()].into();
        let installed = self
            .removal_leaves(
                machine,
                record.as_ref().map(|r| &r.doc),
                record.as_ref().map(|r| r.integrations_ref.as_str()),
            )
            .ok_or_else(removal_needs_root_record)?;
        let held = root_removal_set(
            record.as_ref().map(|r| &r.doc),
            &removed,
            &BTreeSet::new(),
            &|_, _| true,
            &governed_by,
            &installed,
        )?;
        if held.is_empty() {
            Ok(())
        } else {
            Err(McpError::invalid_params(
                "Your Safe's permissions still let your agent use this package. Remove it from your pending changes instead, so the change goes through your wallets and nothing is left behind.",
                Some(serde_json::json!({
                    "code": "package_in_root",
                    "positions": held.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
                    "next": "update_checkout_draft",
                })),
            ))
        }
    }
}

/// Owner words for a chosen paid package whose access Orbit hasn't confirmed
/// for this Safe yet. Plain words; no tool names.
#[cfg(feature = "write")]
pub(crate) fn paid_access_pending_words(name: &str) -> String {
    format!(
        "{name} is in your choice. Orbit confirms your access to it for this Safe before \
         preparing your setup; with an access code this happens once package access for \
         this Safe is set up."
    )
}

/// The refusal for a paid package whose access the curator did not confirm for
/// this Safe. Plain words for the owner; the code and ids for the agent.
/// Nothing was composed, so the owner can choose to wait.
pub(crate) fn paid_access_unconfirmed(id: &str, name: &str, tier: Option<&str>) -> McpError {
    McpError::invalid_params(
        format!(
            "Orbit couldn't confirm paid access for this Safe, so {name} can't be part of this \
             network's first setup. Continue with the other packages and add it later from \
             Manage → Packages, or check your plan and choose again."
        ),
        Some(serde_json::json!({
            "code": "paid_package_not_at_onboarding",
            "package_id": id,
            "min_tier": tier,
            "reason": "paid_access_unconfirmed",
        })),
    )
}
/// A selected package that has no part on this network, said with its name and
/// the network, plus the default choice for this network (when Orbit has one),
/// so the page can choose again without guessing. Nothing was saved.
#[cfg(feature = "write")]
pub(crate) fn unavailable_on_network(id: &str, name: &str, chain: &str, chain_id: u64) -> McpError {
    let network = crate::kit_chain::display_name(chain);
    McpError::invalid_params(
        format!(
            "{name} isn't available on {network}, so this package choice wasn't saved. Nothing \
             was changed. Choose from the packages offered for {network}."
        ),
        Some(serde_json::json!({
            "code": "package_unavailable_on_network",
            "package_id": id,
            "package_name": name,
            "chain": chain,
            "chain_id": chain_id,
            "default_package_ids": crate::onboard::setup_plan::default_for_chain(chain).map(|p| p.package_ids),
        })),
    )
}
/// The stop while a chosen paid package waits for its access.
pub(crate) const PAID_ACCESS_WAITING: &str = "Your access code's plan isn't showing for this \
     Safe yet, so one chosen package waits. Nothing was sent. Orbit tries again when you \
     continue; this usually takes a few minutes.";

/// The refusal while a selected paid package's access is still unconfirmed.
/// Nothing was composed or sent; retrying later can succeed.
pub(crate) fn paid_access_pending(id: &str, name: &str, tier: Option<&str>) -> McpError {
    McpError::invalid_params(
        format!(
            "Orbit hasn't confirmed your access to {name} for this Safe yet, so your setup \
             isn't prepared yet. Nothing was sent. Try again in a few minutes, or choose \
             your packages again without it."
        ),
        Some(serde_json::json!({
            "code": "paid_access_pending",
            "package_id": id,
            "min_tier": tier,
            "retry": true,
            "next": "Confirm access with get_billing_status for this Safe, then retry; or select_setup_packages without this package.",
        })),
    )
}

/// The refusal for a catalog version older than the installed one.
fn older_than_installed(package_id: &str, installed: &str, offered: &str) -> McpError {
    McpError::invalid_params(
        format!(
            "This Safe already has version {installed} of `{package_id}`, and the catalog now offers the older version {offered}. Nothing was changed. To go back to {offered} on purpose, install again with allow_older_version=true."
        ),
        Some(serde_json::json!({
            "code": "older_than_installed",
            "package_id": package_id,
            "installed_version": installed,
            "offered_version": offered,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::audit::{AuditSeverity, DIRECTION_UNDECLARED, Issue, LayerOutcome};

    /// A JSON-RPC stub for mainnet that answers `symbol()`/`decimals()` with
    /// `symbol` (or an error when `None`), after `delay`, counting calls.
    async fn token_stub(
        symbol: Option<&'static str>,
        delay: std::time::Duration,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use alloy::sol_types::SolValue;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(v): axum::Json<serde_json::Value>| {
                let counted = counted.clone();
                async move {
                    tokio::time::sleep(delay).await;
                    let ok = |r: serde_json::Value| {
                        axum::Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":r}))
                    };
                    match v["method"].as_str().unwrap() {
                        "eth_chainId" => ok(serde_json::json!("0x1")),
                        "eth_call" => {
                            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let data = v["params"][0]["input"]
                                .as_str()
                                .or(v["params"][0]["data"].as_str())
                                .unwrap_or_default()
                                .to_string();
                            let Some(sym) = symbol else {
                                return axum::Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":3,"message":"execution reverted"}}));
                            };
                            let bytes = if data.starts_with("0x95d89b41") {
                                sym.to_string().abi_encode()
                            } else {
                                alloy::primitives::U256::from(6u8).abi_encode()
                            };
                            ok(serde_json::json!(format!("0x{}", hex::encode(bytes))))
                        }
                        _ => ok(serde_json::json!("0x0")),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, calls, server)
    }

    fn unseen(address: &str) -> Vec<crate::packages::manifest_tokens::PackageToken> {
        vec![crate::packages::manifest_tokens::PackageToken {
            chain_id: 1,
            address: address.into(),
            symbol: None,
            used_by_positions: vec![],
        }]
    }

    /// A token the store hasn't seen is read once on chain and cached; the next
    /// answer costs no read and still names it.
    #[tokio::test]
    async fn an_unseen_token_symbol_is_read_once_then_cached() {
        let dir = tempfile::tempdir().unwrap();
        let (url, calls, server) = token_stub(Some("USDC"), Default::default()).await;
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        })
        .await;
        let address = "0x00000000000000000000000000000000000a1001";
        let mut tokens = unseen(address);
        svc.fill_token_symbols(&svc.settings(), &mut tokens).await;
        assert_eq!(tokens[0].symbol.as_deref(), Some("USDC"));
        let first = calls.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (1..=2).contains(&first),
            "one symbol and one decimals read: {first}"
        );
        let cached = svc
            .inner
            .indexer
            .lock()
            .unwrap()
            .get_token_meta("mainnet", address)
            .unwrap();
        assert_eq!(cached, Some((Some("USDC".into()), Some(6))));
        let mut again = unseen(address);
        svc.fill_token_symbols(&svc.settings(), &mut again).await;
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            first,
            "no second read"
        );
        server.abort();
    }

    /// An unreadable symbol stays absent (never guessed) and isn't read again
    /// at once; a slow network never holds the answer past the bound.
    #[tokio::test]
    async fn an_unreadable_or_slow_symbol_stays_absent_and_never_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let (url, calls, server) = token_stub(None, Default::default()).await;
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        })
        .await;
        let address = "0x00000000000000000000000000000000000a1002";
        let mut tokens = unseen(address);
        svc.fill_token_symbols(&svc.settings(), &mut tokens).await;
        assert_eq!(tokens[0].symbol, None);
        let first = calls.load(std::sync::atomic::Ordering::SeqCst);
        svc.fill_token_symbols(&svc.settings(), &mut unseen(address))
            .await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), first);
        server.abort();

        let dir = tempfile::tempdir().unwrap();
        let (url, _calls, server) =
            token_stub(Some("SLOW"), std::time::Duration::from_secs(30)).await;
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        })
        .await;
        let mut tokens = unseen("0x00000000000000000000000000000000000a1003");
        let started = std::time::Instant::now();
        svc.fill_token_symbols(&svc.settings(), &mut tokens).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        assert_eq!(tokens[0].symbol, None);
        server.abort();
    }

    fn warn(code: &str) -> Issue {
        Issue {
            layer: "L2",
            severity: AuditSeverity::Warn,
            code: code.to_string(),
            detail: "detail".into(),
        }
    }

    /// `direction_undeclared` is a Warn about the curator's `directions`
    /// declarations, not about composability: it must not, by itself, turn a
    /// dry-transpiled section's `passed` false. Any OTHER issue alongside it
    /// still does.
    ///
    /// The `verified` summary states the facts with no "(standard depth)" or
    /// "that ran" hint, and every gap stays named.
    #[test]
    fn the_verified_summary_keeps_the_facts_without_a_depth_caveat() {
        let s = super::verified_summary(7, 7, 3, 2, 1);
        assert!(
            s.starts_with("verified: no check failed for 7 venue(s)"),
            "{s}"
        );
        for gone in ["standard depth", "that ran"] {
            assert!(!s.contains(gone), "{s}");
        }
        assert!(s.contains("3 optional check(s)"), "{s}");
        assert!(
            s.contains("2 position(s) are a kind of venue with no extra identity check"),
            "{s}"
        );
        assert!(
            s.contains("1 check(s) were not run because of this Orbit's own setup"),
            "{s}"
        );
        assert!(
            !s.contains("venue verified") && !s.contains("independently verified"),
            "{s}"
        );
        assert_eq!(
            super::verified_summary(4, 4, 0, 0, 0),
            "verified: no check failed for 4 venue(s)"
        );
        // Venues on a network this Orbit could not read are not counted as
        // checked.
        let partial_read = super::verified_summary(5, 7, 0, 0, 1);
        assert!(
            partial_read.starts_with(
                "verified: no check failed for the 5 of 7 venue(s) on networks this Orbit could read"
            ),
            "{partial_read}"
        );
    }

    /// A check this Orbit's own setup could not run keeps a package `verified`
    /// (never `solid`, never `partially_verified`); a check attempted that
    /// could not complete still makes it partial.
    #[test]
    fn a_check_not_run_here_is_verified_not_partial_and_never_solid() {
        use crate::packages::audit::verdict;
        let none: [crate::packages::audit::Issue; 0] = [];
        let not_here = 1;
        assert_eq!(verdict(&none, 0, not_here, 0), "verified");
        assert_eq!(verdict(&none, 1, not_here, 0), "partially_verified");
        assert_eq!(verdict(&none, 0, 0, 0), "solid");
    }

    #[test]
    fn direction_undeclared_alone_does_not_fail_passed() {
        let only_direction_warn = LayerOutcome {
            issues: vec![warn(DIRECTION_UNDECLARED)],
            unverified: vec![],
            evidence: vec!["package transpiles cleanly against the pinned ref".into()],
            not_run: vec![],
            no_identity_check: vec![],
            not_checked_here: vec![],
        };
        assert!(
            dry_transpile_passed(&only_direction_warn),
            "a section whose only issue is direction_undeclared must still pass"
        );

        let direction_plus_real_issue = LayerOutcome {
            issues: vec![warn(DIRECTION_UNDECLARED), warn("does_not_compose")],
            unverified: vec![],
            evidence: vec!["package transpiles cleanly against the pinned ref".into()],
            not_run: vec![],
            no_identity_check: vec![],
            not_checked_here: vec![],
        };
        assert!(
            !dry_transpile_passed(&direction_plus_real_issue),
            "a real issue alongside direction_undeclared must still fail passed"
        );

        let clean = LayerOutcome {
            issues: vec![],
            unverified: vec![],
            evidence: vec!["package transpiles cleanly against the pinned ref".into()],
            not_run: vec![],
            no_identity_check: vec![],
            not_checked_here: vec![],
        };
        assert!(
            dry_transpile_passed(&clean),
            "unchanged baseline: no issues at all still passes"
        );
    }
}
