//! Plan and send gas from Orbit's own wallets through Relay, and return
//! leftover agent or guardian gas to an owner or the Safe.
use super::{Service, json_pretty};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;

fn error(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

use crate::packages::gas_routes::RelayRoutes;
use alloy::primitives::{Address, U256};

/// How long the signed catalog may take when it is the route's source.
const CATALOG_READ_BOUND: std::time::Duration = std::time::Duration::from_secs(10);
/// How long the destination's setup need may take before the plan falls back
/// to the gas floor alone.
const NEED_READ_BOUND: std::time::Duration = std::time::Duration::from_secs(10);
/// How long a verified catalog route is reused in this process. Safe to reuse:
/// a send still re-checks it against the reviewed plan.
const ROUTE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(120);
/// The newest signed catalog seen per catalog URL, kept across restarts.
const CATALOG_SEEN_FILE: &str = "gas-route-catalog-seen.json";

/// Where the route for moving the agent's own gas comes from, read once per
/// call and carried through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GasRoute {
    /// A Gas Top Up package installed on a Safe.
    Installed(RelayRoutes),
    /// The pinned curator's signed Gas Top Up package in the catalog.
    Catalog(RelayRoutes),
    /// No signed route: the direct ask stands.
    None,
    /// The route can't be read or trusted right now, in plain words.
    Unreadable(String),
}

impl GasRoute {
    pub(crate) fn routes(&self) -> Option<&RelayRoutes> {
        match self {
            Self::Installed(r) | Self::Catalog(r) => Some(r),
            Self::None | Self::Unreadable(_) => None,
        }
    }
}

/// An installed package wins; without one, the catalog's answer (`None` when no
/// catalog is configured). Two trusted curators in the catalog refuse only
/// when nothing installed names a route.
pub(crate) fn pick_route(
    installed: Result<Option<RelayRoutes>, String>,
    catalog: Option<Result<Option<RelayRoutes>, String>>,
) -> GasRoute {
    match installed {
        Ok(Some(r)) => GasRoute::Installed(r),
        Err(e) => GasRoute::Unreadable(e),
        Ok(None) => match catalog {
            Some(Ok(Some(r))) => GasRoute::Catalog(r),
            Some(Err(e)) => GasRoute::Unreadable(e),
            None | Some(Ok(None)) => GasRoute::None,
        },
    }
}

/// The Relay route a verified catalog signs. Only a Gas Top Up package in its
/// own curator's namespace, signed by that curator's pinned key, counts
/// (`gas_routes::trusted_route_source`, a typed check); an unpinned or
/// mismatched curator gives nothing, and two trusted curators refuse.
pub(crate) fn catalog_relay_routes(
    catalog: &crate::packages::catalog::Catalog,
    trusted: &std::collections::BTreeMap<String, Address>,
) -> Result<Option<RelayRoutes>, String> {
    crate::packages::gas_routes::trusted_relay_routes(catalog.packages.iter(), trusted)
}

/// The signed content digest of the catalog's trusted route source, if any.
fn route_digest(
    catalog: &crate::packages::catalog::Catalog,
    trusted: &std::collections::BTreeMap<String, Address>,
) -> Option<String> {
    catalog
        .packages
        .iter()
        .find(|m| {
            m.gas_routes.is_some() && crate::packages::gas_routes::trusted_route_source(m, trusted)
        })
        .and_then(|m| catalog.content_hashes.get(&m.package_id).cloned())
}

/// What a catalog said last time, for the replay check.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub(crate) struct CatalogSeen {
    pub generated_at: String,
    #[serde(default)]
    pub digest: Option<String>,
}

const OLDER_CATALOG: &str = "The package catalog served now is older than one Orbit already checked, so its gas route isn't used; nothing was sent. Try again later, or send gas to that network directly.";

/// Refuse a signed catalog older than the newest one seen for that URL (a
/// replayed catalog could carry older Relay contracts). A catalog with no
/// signed time is accepted only while none was ever seen. The same signed time
/// with other content is refused too. `Ok(Some)` is the new newest.
pub(crate) fn check_not_replayed(
    seen: Option<&CatalogSeen>,
    generated_at: Option<&str>,
    digest: Option<&str>,
) -> Result<Option<CatalogSeen>, String> {
    let parse = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
    let new = generated_at.and_then(|t| parse(t).map(|p| (t, p)));
    match (seen, new) {
        (None, None) => Ok(None),
        (None, Some((t, _))) => Ok(Some(CatalogSeen {
            generated_at: t.to_owned(),
            digest: digest.map(str::to_owned),
        })),
        (Some(_), None) => Err(OLDER_CATALOG.into()),
        (Some(old), Some((t, at))) => {
            let Some(old_at) = parse(&old.generated_at) else {
                return Err(OLDER_CATALOG.into());
            };
            if at < old_at || (at == old_at && old.digest.as_deref() != digest) {
                return Err(OLDER_CATALOG.into());
            }
            Ok(Some(CatalogSeen {
                generated_at: t.to_owned(),
                digest: digest.map(str::to_owned),
            }))
        }
    }
}

struct CachedRoute {
    routes: Option<RelayRoutes>,
    at: std::time::Instant,
}

static ROUTE_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, CachedRoute>>,
> = std::sync::LazyLock::new(Default::default);

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareGasRouteArgs {
    /// Network to fund, for example "hyperevm".
    pub to_chain: String,
    /// "operator" (default) or "guardian".
    #[serde(default)]
    pub recipient: Option<String>,
    /// Network whose agent gas pays; defaults to "base".
    #[serde(default)]
    pub from_chain: Option<String>,
    /// The Safe being set up on to_chain, as the setup stop names it; only
    /// needed when more than one Safe is on that network.
    #[serde(default)]
    pub safe: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareGasReturnArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: alloy::primitives::Address,
    // This doc ships in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// "operator" or "guardian".
    pub wallet: String,
    /// A current owner of this Safe, or the Safe itself.
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub recipient: alloy::primitives::Address,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GasSendArgs {
    #[schemars(with = "String")]
    pub plan_id: alloy::primitives::B256,
    /// Must be true to empty a guardian while protection is on.
    #[serde(default)]
    pub confirm_protection_stops: Option<bool>,
    /// Emptying a guardian while protection is on: the `confirm` reference
    /// from the answer that gave the signing link.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The signature the owner pasted back from the signing link.
    #[serde(default)]
    pub signature: Option<String>,
    /// Only for a contract-wallet owner (EIP-1271): its address.
    #[serde(default)]
    pub signer_address: Option<String>,
}

/// Emptying the guardian stops protection for every Safe that relies on it, so one wallet must
/// control them all.
const GUARDIAN_RETURN_NO_COMMON_OWNER: crate::chat_confirm::Refused =
    crate::chat_confirm::Refused {
        code: "no_common_owner",
        message: "Emptying the guardian stops protection for every Safe that relies on it, so it needs one wallet that controls all of them, and no single wallet does. Nothing was sent.",
    };

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GasSendStatusArgs {
    #[schemars(with = "String")]
    pub plan_id: alloy::primitives::B256,
}

impl Service {
    /// The one signed Relay block across every configured Safe's installed Gas
    /// Top Up package, only from the curator whose namespace it is, under that
    /// curator's pinned key, and only from installs whose stored signed manifest
    /// verifies again. An install without stored bytes is not used; when it is the
    /// only source, the refusal says so and names the next step.
    pub(crate) fn signed_relay_routes(&self) -> Result<Option<RelayRoutes>, String> {
        let settings = self.settings();
        let mut manifests = vec![];
        let mut legacy: Vec<String> = vec![];
        for name in settings.machines.keys() {
            let gas: Vec<_> = self
                .inner
                .packages
                .list(name)
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|p| {
                    crate::packages::gas_routes::gas_top_up_namespace(&p.package_id).is_some()
                })
                .collect();
            let pinned = crate::packages::registry::PinnedInstalls::of(
                &gas,
                &settings.packages.trusted_curators,
            );
            manifests.extend(pinned.manifests);
            legacy.extend(
                pinned
                    .needs_reverification
                    .into_iter()
                    .filter(|p| {
                        p.manifest
                            .gas_routes
                            .as_ref()
                            .is_some_and(|r| r.relay.is_some())
                    })
                    .map(|p| p.package_id),
            );
        }
        // Namespace and pinned-key binding and the two-curator refusal, over
        // manifests that already passed the stored-bytes pin check.
        let found = crate::packages::gas_routes::trusted_relay_routes(
            manifests.iter(),
            &settings.packages.trusted_curators,
        )?;
        legacy.sort();
        legacy.dedup();
        if found.is_none() && !legacy.is_empty() {
            let ids: Vec<&str> = legacy.iter().map(String::as_str).collect();
            return Err(crate::packages::registry::reverification_message(&ids));
        }
        Ok(found)
    }

    /// The route for moving the agent's own gas, read once per call: the
    /// installed Gas Top Up package's, else the pinned curator's signed package
    /// in the catalog. No install or Safe permission is needed: the gas moved is
    /// the agent wallet's own, and the recipient is always re-derived. An
    /// unreadable catalog is `Unreadable`, never a guess.
    pub(crate) async fn gas_route(&self) -> GasRoute {
        let installed = self.signed_relay_routes();
        match &installed {
            Ok(None) => pick_route(installed, self.catalog_route().await),
            // An install not yet checked again is not used. The pinned
            // curator's catalog route still serves (reading it also re-checks that
            // install); without one, its plain message stands.
            Err(e) if crate::packages::registry::is_reverification(e) => {
                match self.catalog_route().await {
                    Some(Ok(Some(r))) => GasRoute::Catalog(r),
                    _ => GasRoute::Unreadable(e.clone()),
                }
            }
            _ => pick_route(installed, None),
        }
    }

    /// The route a sent plan's status is read with. A status read never fetches
    /// past the cache, and a route that can't be read now keeps the plan's own
    /// reviewed Relay API for reading.
    async fn route_for_status(
        &self,
        ctx: &crate::pipeline::PipelineCtx,
        plan_id: alloy::primitives::B256,
    ) -> Option<RelayRoutes> {
        match self.gas_route().await {
            GasRoute::Installed(r) | GasRoute::Catalog(r) => Some(r),
            GasRoute::None => None,
            GasRoute::Unreadable(_) => crate::gas_route::reviewed_routes(ctx, plan_id),
        }
    }

    /// For the life of the process, in the acting one only: sent gas transfers
    /// are marked as finished without anyone asking (`gas_route::finish`).
    pub(crate) fn spawn_gas_route_finish_watch(&self) {
        static SPAWNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if SPAWNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let svc = self.clone();
        handle.spawn(async move {
            let mut looks = crate::gas_route::finish::Looks::default();
            let mut returns = std::collections::BTreeMap::new();
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(
                    crate::gas_route::finish::LOOK_EVERY_S as u64,
                ))
                .await;
                if svc.renewal_check_may_act() {
                    svc.finish_gas_routes_once(&mut looks).await;
                    let at = chrono::Utc::now().timestamp();
                    crate::writes::gas_return::look(&svc.pipeline(), &mut returns, at).await;
                }
            }
        });
    }

    /// One pass of [`Self::spawn_gas_route_finish_watch`]: at most one transfer.
    /// Nothing is read, not even the catalog, when none is due.
    pub(crate) async fn finish_gas_routes_once(&self, looks: &mut crate::gas_route::finish::Looks) {
        use crate::gas_route::finish;
        let ctx = self.pipeline();
        let now = chrono::Utc::now().timestamp();
        if let Some(id) = finish::next_due(&ctx, looks, now) {
            let routes = self.route_for_status(&ctx, id).await;
            finish::look(&ctx, routes.as_ref(), id, looks).await;
        }
    }

    /// Serve `routes` as this service's catalog route, as if just read.
    #[cfg(test)]
    pub(crate) fn serve_catalog_route(&self, routes: RelayRoutes) {
        let packages = self.settings().packages;
        let url = packages.catalog_url.expect("a catalog");
        ROUTE_CACHE.lock().unwrap().insert(
            format!("{url}\n{:?}", packages.trusted_curators),
            CachedRoute {
                routes: Some(routes),
                at: std::time::Instant::now(),
            },
        );
    }

    /// The catalog's signed route, reused for [`ROUTE_CACHE_TTL`] per
    /// catalog URL and pin set. `None` when no catalog is configured.
    async fn catalog_route(&self) -> Option<Result<Option<RelayRoutes>, String>> {
        let settings = self.settings();
        let url = settings.packages.catalog_url.clone()?;
        let trusted = settings.packages.trusted_curators.clone();
        let key = format!("{url}\n{trusted:?}");
        if let Ok(cache) = ROUTE_CACHE.lock()
            && let Some(hit) = cache.get(&key).filter(|c| c.at.elapsed() < ROUTE_CACHE_TTL)
        {
            return Some(Ok(hit.routes.clone()));
        }
        let catalog =
            match tokio::time::timeout(CATALOG_READ_BOUND, self.fetch_catalog(&settings)).await {
                Ok(Ok(catalog)) => catalog,
                _ => return Some(Err(crate::gas_route::ROUTE_UNREADABLE.into())),
            };
        let routes = catalog_relay_routes(&catalog, &trusted);
        if let Ok(found) = &routes {
            let digest = route_digest(&catalog, &trusted);
            if let Err(e) = self.note_catalog_seen(&url, catalog.generated_at.as_deref(), digest) {
                return Some(Err(e));
            }
            if let Ok(mut cache) = ROUTE_CACHE.lock() {
                cache.insert(
                    key,
                    CachedRoute {
                        routes: found.clone(),
                        at: std::time::Instant::now(),
                    },
                );
            }
        }
        Some(routes)
    }

    /// The replay check against the newest catalog seen for `url`, kept in
    /// the state dir. An unreadable record refuses (fails closed).
    fn note_catalog_seen(
        &self,
        url: &str,
        generated_at: Option<&str>,
        digest: Option<String>,
    ) -> Result<(), String> {
        let path = self.settings().state_dir().join(CATALOG_SEEN_FILE);
        let mut seen: std::collections::BTreeMap<String, CatalogSeen> = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| crate::gas_route::ROUTE_UNREADABLE.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => return Err(crate::gas_route::ROUTE_UNREADABLE.into()),
        };
        if let Some(newest) = check_not_replayed(seen.get(url), generated_at, digest.as_deref())?
            && seen.get(url) != Some(&newest)
        {
            seen.insert(url.to_owned(), newest);
            let bytes = serde_json::to_vec(&seen)
                .map_err(|_| crate::gas_route::ROUTE_UNREADABLE.to_string())?;
            std::fs::write(&path, bytes)
                .map_err(|_| crate::gas_route::ROUTE_UNREADABLE.to_string())?;
        }
        Ok(())
    }

    /// The Safe whose setup need a route covers: the named one, which must be on
    /// that network, else the only one there.
    fn route_machine(&self, chain: &str, safe: Option<&str>) -> Result<Option<String>, String> {
        let settings = self.settings();
        if let Some(name) = safe {
            return match settings.machines.get(name) {
                Some(c) if crate::kit_chain::canonicalize(&c.chain) == chain => {
                    Ok(Some(name.to_owned()))
                }
                _ => Err(format!(
                    "`{name}` is not a Safe on {}; nothing was planned.",
                    crate::kit_chain::display_name(chain)
                )),
            };
        }
        let mut on_chain = settings
            .machines
            .iter()
            .filter(|(_, c)| crate::kit_chain::canonicalize(&c.chain) == chain)
            .map(|(name, _)| name.clone());
        Ok(match (on_chain.next(), on_chain.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        })
    }

    /// Plan a route. The agent's own wallet is funded up to what setup there
    /// still needs, from Orbit's own estimate (`read_need`, the figure the setup
    /// stop asks for), bounded by [`NEED_READ_BOUND`]; unreadable, the plan keeps
    /// the gas floor alone.
    pub(crate) async fn plan_gas_route<F, Fut>(
        &self,
        routes: &RelayRoutes,
        args: PrepareGasRouteArgs,
        read_need: F,
    ) -> Result<serde_json::Value, String>
    where
        F: FnOnce(String, Address, Option<String>) -> Fut,
        Fut: std::future::Future<Output = Option<U256>>,
    {
        self.plan_gas_route_capped(routes, args, read_need, None, None, None)
            .await
            .map_err(crate::gas_route::PlanError::into_message)
    }

    /// [`Self::plan_gas_route`], typed, within an approved funding-plan line
    /// when `cap` is given.
    pub(crate) async fn plan_gas_route_capped<F, Fut>(
        &self,
        routes: &RelayRoutes,
        args: PrepareGasRouteArgs,
        read_need: F,
        cap: Option<crate::gas_route::SpendCap>,
        need_ceiling: Option<U256>,
        dest_price: Option<u128>,
    ) -> Result<serde_json::Value, crate::gas_route::PlanError>
    where
        F: FnOnce(String, Address, Option<String>) -> Fut,
        Fut: std::future::Future<Output = Option<U256>>,
    {
        let role = crate::gas_route::Role::parse(args.recipient.as_deref())?;
        let to = crate::kit_chain::canonicalize(&args.to_chain);
        let from = crate::kit_chain::canonicalize(args.from_chain.as_deref().unwrap_or("base"));
        let machine = self.route_machine(&to, args.safe.as_deref())?;
        let ctx = self.pipeline();
        let stated_need = match (role, ctx.operator.filter(|a| !a.is_zero())) {
            (crate::gas_route::Role::Operator, Some(operator)) => {
                tokio::time::timeout(NEED_READ_BOUND, read_need(to.clone(), operator, machine))
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        crate::gas_route::prepare_capped_within(
            &ctx,
            routes,
            &from,
            &to,
            role,
            self.guardian_for_chain(&to),
            stated_need,
            need_ceiling,
            cap,
            dest_price,
        )
        .await
    }

    /// For a plan that funds the protection wallet on `chain`: an earlier top-up of that wallet out
    /// of a Safe there that may still arrive, so the person can check it before they approve another.
    /// A Safe whose protection wallet can't be determined counts too.
    fn earlier_top_up_note(&self, chain: &str) -> Option<serde_json::Value> {
        use super::protection_tools::{EARLIER_TOP_UP_NEXT, TOP_UP_UNANSWERED};
        let ctx = self.pipeline();
        let state = ctx.settings.state_dir();
        let operator = ctx.operator?;
        let paid = self.guardian_for_chain(chain);
        let may_arrive = ctx
            .settings
            .machines
            .iter()
            .filter(|(_, c)| crate::kit_chain::canonicalize(&c.chain) == chain)
            .filter(|(_, c)| {
                crate::settings::guardian_address_for(c, &state)
                    .is_none_or(|its| paid.is_none_or(|paid| its.address == paid))
            })
            .any(|(machine, c)| {
                let payer = crate::writes::earlier_top_up::Payer {
                    state: &state,
                    machine,
                    safe: c.safe,
                    chain: &c.chain,
                    operator,
                };
                crate::writes::earlier_top_up::open(&ctx.indexer, &payer, "")
                    .is_ok_and(|open| !open.is_empty())
            });
        may_arrive.then(
            || serde_json::json!({"owner_words": TOP_UP_UNANSWERED, "next": EARLIER_TOP_UP_NEXT}),
        )
    }

    pub(crate) fn guardian_for_chain(&self, chain: &str) -> Option<alloy::primitives::Address> {
        let settings = self.settings();
        let state = settings.state_dir();
        settings
            .machines
            .values()
            .filter(|c| c.chain == chain)
            .find_map(|c| crate::settings::guardian_address_for(c, &state).map(|g| g.address))
            .or_else(|| {
                crate::settings::keystore_recorded_address(
                    &crate::settings::guardian_keystore_path(&state),
                )
            })
    }
}

#[tool_router(router = gas_route_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "LOCAL PLAN + READ. Plan moving the agent's own gas from one network (from_chain, default base) to another (to_chain) through Relay, to fund the agent's wallet (up to what setup there still needs; pass safe when the setup stop names one) or its guardian (recipient, up to its gas floor). Relay addresses come only from a curator-signed Gas Top Up package under its pinned key, installed or in the signed catalog; no install is needed. The agent keeps its own reserve on the source; the deposit is simulated first. Sends nothing. Show the returned sentence (amount, fee cap, reserve kept, receiving wallet) and get the user's explicit approval before send_prepared_gas."
    )]
    pub(crate) async fn prepare_gas_route(
        &self,
        Parameters(args): Parameters<PrepareGasRouteArgs>,
    ) -> Result<CallToolResult, McpError> {
        let routes = match self.gas_route().await {
            GasRoute::Installed(r) | GasRoute::Catalog(r) => r,
            GasRoute::None => return Err(error(crate::gas_route::NO_ROUTE)),
            GasRoute::Unreadable(why) => return Err(error(why)),
        };
        let role = crate::gas_route::Role::parse(args.recipient.as_deref()).map_err(error)?;
        let to = crate::kit_chain::canonicalize(&args.to_chain);
        let mut value = self
            .plan_gas_route(&routes, args, |chain, operator, machine| async move {
                self.setup_need(&chain, operator, machine.as_deref()).await
            })
            .await
            .map_err(error)?;
        if role == crate::gas_route::Role::Guardian
            && let Some(note) = self.earlier_top_up_note(&to)
        {
            value["earlier_top_up"] = note;
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "LOCAL PLAN + READ. Plan returning leftover gas from the agent's wallet or the guardian (wallet) on one Safe's network to a current owner of that Safe or the Safe itself (recipient). Pass safe, expected_safe, expected_chain_id, wallet and recipient. Sends nothing; the balance less the network fee goes back. If protection is on, the plan says the guardian will no longer be able to pause the Safe, and sending it also needs the owner's signature. Show the sentence and get the user's approval before send_prepared_gas. Never use a keystore outside Orbit for this."
    )]
    pub(crate) async fn prepare_gas_return(
        &self,
        Parameters(args): Parameters<PrepareGasReturnArgs>,
    ) -> Result<CallToolResult, McpError> {
        let role = crate::gas_route::Role::parse(Some(&args.wallet)).map_err(error)?;
        let identity = crate::watchdog_settings::Identity {
            safe: args.safe,
            expected_safe: args.expected_safe,
            expected_chain_id: args.expected_chain_id,
        };
        let value =
            crate::writes::gas_return::prepare(&self.pipeline(), &identity, role, args.recipient)
                .await
                .map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "SIGNS AND BROADCASTS from Orbit's own wallet. Send one reviewed gas plan by plan_id (a gas route from prepare_gas_route, or a leftover-gas return from prepare_gas_return) only after the user approved that exact plan in chat. A route re-asks Relay within the reviewed bounds, rechecks networks, recipient, amounts and the source reserve, simulates, then signs once. A return re-reads the Safe's owner wallets, the balance and the fee, then signs once. Retries identical bytes only. confirm_protection_stops must be true to empty a guardian while protection is on; that also needs the owner's signature: the first call returns a signing link, then call again with confirm and signature."
    )]
    pub(crate) async fn send_prepared_gas(
        &self,
        Parameters(args): Parameters<GasSendArgs>,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let before = ctx.clone();
        let value = if crate::gas_route::is_route(&ctx, args.plan_id) {
            let route = self.gas_route().await;
            if let GasRoute::Unreadable(why) = &route {
                return Err(error(why));
            }
            crate::gas_route::send(
                ctx,
                args.plan_id,
                route.routes(),
                |chain| self.guardian_for_chain(chain),
                || crate::writes::guardian_funding::same_settings(&before, &self.pipeline()),
            )
            .await
        } else if crate::writes::gas_return::is_return(&ctx, args.plan_id) {
            // Emptying a guardian while protection is on switches the watchdog's pause off: the
            // agent's own confirmation is not enough, the owner signs (class A, as for any step
            // that protects less). Every other return goes on as before.
            let owner_signed = match crate::writes::gas_return::protection_stop(&ctx, args.plan_id)
                .map_err(error)?
            {
                None => None,
                Some(stop) => {
                    if args.confirm_protection_stops != Some(true) {
                        return Err(error(crate::writes::gas_return::PROTECTION_STOPS));
                    }
                    let ask = super::owner_chat_steps::OwnerSignedStep {
                        step: crate::chat_confirm::Step::GuardianGasReturn,
                        safes: stop.safes,
                        facts: stop.facts,
                        sentence: stop.sentence,
                        call_again: "send_prepared_gas with the plan_id and confirm_protection_stops=true (if the plan has expired by then, prepare it again and use the new plan_id)",
                        no_common_owner: GUARDIAN_RETURN_NO_COMMON_OWNER,
                        via_reference: false,
                    };
                    let answer = super::owner_chat_steps::OwnerAnswer {
                        confirm: args.confirm.as_deref(),
                        signature: args.signature.as_deref(),
                        signer_address: args.signer_address.as_deref(),
                    };
                    match self
                        .owner_signed_gate_by("guardian_gas_return", &ask, &answer)
                        .await?
                    {
                        Ok(owner) => Some(owner),
                        Err(asked) => return Ok(asked),
                    }
                }
            };
            // A route never empties a guardian; only a return reads this.
            crate::writes::gas_return::send(
                ctx,
                args.plan_id,
                args.confirm_protection_stops,
                owner_signed,
                || crate::writes::guardian_funding::same_settings(&before, &self.pipeline()),
            )
            .await
        } else {
            Err("No gas plan with that plan_id; nothing was sent. Prepare one first.".to_string())
        }
        .map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "READ. Status of a reviewed gas plan by plan_id (a route or a leftover-gas return): prepared, expired or sent; whether the source transaction is confirmed; for a return, what is left behind; for a route, Relay's delivery (delivered, refunded, failed, failed_for_good or still on its way) and the sentence to relay as status_line. A failed one can still arrive or be refunded: follow next."
    )]
    pub(crate) async fn get_gas_send_status(
        &self,
        Parameters(args): Parameters<GasSendStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let value = if crate::gas_route::is_route(&ctx, args.plan_id) {
            let routes = self.route_for_status(&ctx, args.plan_id).await;
            crate::gas_route::status(&ctx, routes.as_ref(), args.plan_id).await
        } else if crate::writes::gas_return::is_return(&ctx, args.plan_id) {
            crate::writes::gas_return::status(&ctx, args.plan_id).await
        } else {
            Err("No gas plan with that plan_id.".to_string())
        }
        .map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{PackageManifest, gas_routes::TWO_CURATORS, test_support};

    const GAS_TOP_UP: &str = include_str!(
        "../../tests/fixtures/curator/packages/dialectic/gas-top-up/0.1.4/manifest.json"
    );

    fn args(to_chain: &str) -> PrepareGasRouteArgs {
        PrepareGasRouteArgs {
            to_chain: to_chain.into(),
            recipient: None,
            from_chain: None,
            safe: None,
        }
    }

    fn signed() -> PackageManifest {
        serde_json::from_str(GAS_TOP_UP).unwrap()
    }

    /// The fixture's route block re-signed by the test key as `curator`,
    /// under `package_id`.
    fn resigned(package_id: &str, curator: &str) -> serde_json::Value {
        let mut v: serde_json::Value = serde_json::from_str(GAS_TOP_UP).unwrap();
        v["package_id"] = serde_json::json!(package_id);
        v["curator"] = serde_json::json!({"id": curator, "pubkey": test_support::VECTORS_ADDR});
        v["gas_routes"]["relay"]["api_base"] = serde_json::json!("https://other-relay.example");
        // The package's own permission template is outside the route rule.
        v["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("permission_template");
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        v
    }

    fn pins(entries: &[(&str, Address)]) -> std::collections::BTreeMap<String, Address> {
        entries.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn catalog(packages: Vec<PackageManifest>) -> crate::packages::catalog::Catalog {
        crate::packages::catalog::Catalog {
            packages,
            rejected: vec![],
            no_longer_offered: vec![],
            unpinned: vec![],
            content_hashes: Default::default(),
            generated_at: None,
            raw_manifests: Default::default(),
        }
    }

    fn vectors() -> Address {
        test_support::VECTORS_ADDR.parse().unwrap()
    }

    /// A route counts only from a Gas Top Up package in its own curator's
    /// namespace, signed by that curator's pinned key. Typed: no message string
    /// is read.
    #[test]
    fn a_route_needs_its_own_curators_namespace_and_pinned_key() {
        let dialectic = signed();
        let pin = pins(&[("dialectic", dialectic.curator.pubkey)]);
        let block = dialectic.gas_routes.clone().unwrap().relay.unwrap();
        assert_eq!(
            catalog_relay_routes(&catalog(vec![dialectic.clone()]), &pin),
            Ok(Some(block.clone()))
        );
        // Unpinned curator (no config pin, no shipped pin): nothing.
        let mut unpinned = dialectic.clone();
        unpinned.package_id = "newcurator/gas-top-up".into();
        unpinned.curator.id = "newcurator".into();
        assert_eq!(
            catalog_relay_routes(&catalog(vec![unpinned]), &pin),
            Ok(None)
        );
        // Pinned to another key: nothing.
        let wrong_pin = pins(&[("dialectic", vectors())]);
        assert_eq!(
            catalog_relay_routes(&catalog(vec![dialectic.clone()]), &wrong_pin),
            Ok(None)
        );
        // Another pinned curator signing in dialectic's namespace: nothing.
        let mut squatter = dialectic.clone();
        squatter.curator.id = "acme".into();
        squatter.curator.pubkey = vectors();
        let both = pins(&[("acme", vectors())]);
        assert_eq!(
            catalog_relay_routes(&catalog(vec![squatter]), &both),
            Ok(None)
        );
        // Not a Gas Top Up package: nothing.
        let mut other = dialectic.clone();
        other.package_id = "dialectic/usd-yield".into();
        assert_eq!(catalog_relay_routes(&catalog(vec![other]), &pin), Ok(None));
        assert_eq!(catalog_relay_routes(&catalog(vec![]), &pin), Ok(None));
    }

    /// A second pinned curator's gas route is never used; two trusted curators
    /// refuse plainly, unless a Safe has one installed.
    #[test]
    fn a_second_pinned_curators_route_is_never_picked() {
        let dialectic = signed();
        let mut acme = dialectic.clone();
        acme.package_id = "acme/gas-top-up".into();
        acme.curator.id = "acme".into();
        acme.curator.pubkey = vectors();
        acme.gas_routes
            .as_mut()
            .unwrap()
            .relay
            .as_mut()
            .unwrap()
            .api_base = "https://other-relay.example".into();
        let trusted = pins(&[("dialectic", dialectic.curator.pubkey), ("acme", vectors())]);
        let two = catalog_relay_routes(&catalog(vec![dialectic.clone(), acme.clone()]), &trusted);
        assert_eq!(two, Err(TWO_CURATORS.to_string()));
        assert_eq!(
            pick_route(Ok(None), Some(two.clone())),
            GasRoute::Unreadable(TWO_CURATORS.into())
        );
        let installed = dialectic.gas_routes.clone().unwrap().relay.unwrap();
        assert_eq!(
            pick_route(Ok(Some(installed.clone())), Some(two)),
            GasRoute::Installed(installed),
            "the installed package names the route"
        );
        assert_eq!(pick_route(Ok(None), None), GasRoute::None);
        assert_eq!(
            pick_route(Ok(None), Some(Ok(None))),
            GasRoute::None,
            "no route: the direct ask"
        );
    }

    /// A signed catalog older than one already seen is refused (no replay of
    /// older Relay contracts); a newer one moves the mark.
    #[test]
    fn an_older_signed_catalog_is_refused() {
        let seen = CatalogSeen {
            generated_at: "2026-10-10T00:00:00Z".into(),
            digest: Some("a".into()),
        };
        assert_eq!(check_not_replayed(None, None, None), Ok(None));
        assert_eq!(
            check_not_replayed(Some(&seen), Some("2026-10-09T23:59:59Z"), Some("a")),
            Err(OLDER_CATALOG.into())
        );
        assert_eq!(
            check_not_replayed(Some(&seen), None, Some("a")),
            Err(OLDER_CATALOG.into()),
            "a signed catalog never falls back to an unsigned time"
        );
        assert_eq!(
            check_not_replayed(Some(&seen), Some("2026-10-10T00:00:00Z"), Some("b")),
            Err(OLDER_CATALOG.into()),
            "the same signed time with other content"
        );
        assert_eq!(
            check_not_replayed(Some(&seen), Some("2026-10-10T00:00:00Z"), Some("a")),
            Ok(Some(seen.clone()))
        );
        let newer = check_not_replayed(Some(&seen), Some("2026-10-11T00:00:00Z"), Some("c"))
            .unwrap()
            .unwrap();
        assert_eq!(newer.generated_at, "2026-10-11T00:00:00Z");
    }

    /// A service whose only package source is a local catalog file holding
    /// `packages`, with extra curator `pins`.
    async fn catalog_service(
        dir: &std::path::Path,
        packages: Vec<serde_json::Value>,
        pins: &[(&str, Address)],
    ) -> crate::tools::Service {
        let path = dir.join("catalog.json");
        std::fs::write(
            &path,
            serde_json::json!({"schema_version": "1", "packages": packages}).to_string(),
        )
        .unwrap();
        let pkgs = dir.join("pkgs");
        let pins: Vec<(String, Address)> = pins.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        crate::tools::tests::offline_service_with(dir, |s| {
            s.packages.catalog_url = Some(path.display().to_string());
            s.packages.dir = Some(pkgs);
            s.packages.trusted_curators.extend(pins);
        })
        .await
    }

    async fn prepare_err(svc: &crate::tools::Service) -> String {
        svc.prepare_gas_route(Parameters(args("hyperevm")))
            .await
            .unwrap_err()
            .message
            .to_string()
    }

    /// With nothing installed on any Safe, the pinned curator's signed Gas Top Up
    /// package in the catalog gives exactly its signed route, and planning goes
    /// past the route to the wallet check. Read through the real catalog fetch,
    /// then served from the per-process cache.
    #[tokio::test]
    async fn a_route_is_planned_from_the_signed_catalog_without_an_install() {
        let manifest: serde_json::Value = serde_json::from_str(GAS_TOP_UP).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let svc = catalog_service(
            dir.path(),
            vec![manifest],
            &[("dialectic", signed().curator.pubkey)],
        )
        .await;
        assert_eq!(svc.signed_relay_routes(), Ok(None), "nothing installed");
        let block = signed().gas_routes.unwrap().relay.unwrap();
        assert_eq!(svc.gas_route().await, GasRoute::Catalog(block.clone()));
        assert_eq!(block.api_base, "https://api.relay.link");
        assert!(block.contracts(8453).is_some() && block.contracts(999).is_some());
        assert_eq!(prepare_err(&svc).await, "The agent's wallet isn't set up");
        // A status poll does not fetch again: the catalog file is gone and
        // the verified route is still served.
        std::fs::remove_file(dir.path().join("catalog.json")).unwrap();
        assert_eq!(svc.gas_route().await, GasRoute::Catalog(block));
    }

    /// Through the real catalog fetch: an unpinned curator, a curator signing in
    /// another's namespace, and a second pinned curator never supply the route.
    #[tokio::test]
    async fn only_the_pinned_namespace_owner_supplies_a_catalog_route() {
        let dialectic: serde_json::Value = serde_json::from_str(GAS_TOP_UP).unwrap();
        let pin = ("dialectic", signed().curator.pubkey);
        // Unpinned curator in its own namespace.
        let d = tempfile::tempdir().unwrap();
        let svc = catalog_service(
            d.path(),
            vec![resigned("newcurator/gas-top-up", "newcurator")],
            &[],
        )
        .await;
        assert_eq!(svc.gas_route().await, GasRoute::None);
        assert_eq!(prepare_err(&svc).await, crate::gas_route::NO_ROUTE);
        // A pinned curator signing in dialectic's namespace.
        let d = tempfile::tempdir().unwrap();
        let svc = catalog_service(
            d.path(),
            vec![resigned("dialectic/gas-top-up", "acme")],
            &[("acme", vectors())],
        )
        .await;
        assert_eq!(svc.gas_route().await, GasRoute::None);
        // Two pinned curators: neither is used.
        let d = tempfile::tempdir().unwrap();
        let svc = catalog_service(
            d.path(),
            vec![dialectic, resigned("acme/gas-top-up", "acme")],
            &[pin, ("acme", vectors())],
        )
        .await;
        assert_eq!(
            svc.gas_route().await,
            GasRoute::Unreadable(TWO_CURATORS.into())
        );
        assert_eq!(prepare_err(&svc).await, TWO_CURATORS);
    }

    fn installed_from(
        v: &serde_json::Value,
        keep_bytes: bool,
    ) -> crate::packages::registry::InstalledPackage {
        // Parsed, not verified: a record as it sits on disk, whatever wrote it.
        let manifest: PackageManifest = serde_json::from_value(v.clone()).unwrap();
        crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: crate::packages::raw_manifest_content_hash(v),
            signed_manifest: keep_bytes.then(|| serde_json::to_string(v).unwrap()),
        }
    }

    /// An installed route counts only when its stored signed bytes verify again
    /// against the pin and it is in its own curator's namespace. An install with
    /// no bytes is not used: the pinned catalog route serves instead, and that
    /// catalog read completes the install.
    #[tokio::test]
    async fn installed_routes_pass_the_stored_bytes_pin_check() {
        let dialectic: serde_json::Value = serde_json::from_str(GAS_TOP_UP).unwrap();
        let pin = ("dialectic", signed().curator.pubkey);
        let block = signed().gas_routes.unwrap().relay.unwrap();

        // Stored bytes, pinned, own namespace: used as installed.
        let d = tempfile::tempdir().unwrap();
        let svc = catalog_service(d.path(), vec![], &[pin]).await;
        svc.inner
            .packages
            .install("demo", installed_from(&dialectic, true))
            .unwrap();
        assert_eq!(svc.signed_relay_routes(), Ok(Some(block.clone())));

        // A record claiming another curator's namespace (its bytes refuse at
        // verification, so it can only come from an edited registry): not used.
        let d = tempfile::tempdir().unwrap();
        let svc = catalog_service(d.path(), vec![], &[("acme", vectors())]).await;
        svc.inner
            .packages
            .install(
                "demo",
                installed_from(&resigned("dialectic/gas-top-up", "acme"), true),
            )
            .unwrap();
        assert_eq!(svc.signed_relay_routes(), Ok(None));

        // No stored bytes: refused with the plain next step...
        let d = tempfile::tempdir().unwrap();
        let svc = catalog_service(d.path(), vec![dialectic.clone()], &[pin]).await;
        svc.inner
            .packages
            .install("demo", installed_from(&dialectic, false))
            .unwrap();
        let err = svc.signed_relay_routes().unwrap_err();
        assert!(crate::packages::registry::is_reverification(&err), "{err}");
        // ...the pinned catalog route serves, and reading it completes the
        // install, which is then used as installed.
        assert_eq!(svc.gas_route().await, GasRoute::Catalog(block.clone()));
        assert_eq!(svc.signed_relay_routes(), Ok(Some(block)));
    }

    /// A catalog outage at send time says so plainly and sends nothing; status
    /// still reads the plan's own reviewed Relay API.
    #[tokio::test]
    async fn a_catalog_outage_at_send_says_so_and_sends_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-catalog.json");
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.packages.catalog_url = Some(missing.display().to_string());
            s.packages.dir = Some(dir.path().join("pkgs"));
        })
        .await;
        let ctx = svc.pipeline();
        crate::gas_route::write_unsettled_route_for_test(&ctx, 999, Address::repeat_byte(4));
        let id = crate::gas_route::pending_route_to(&ctx, 999, Address::repeat_byte(4))
            .unwrap()
            .unwrap();
        let err = svc
            .send_prepared_gas(Parameters(GasSendArgs {
                plan_id: id,
                confirm_protection_stops: None,
                confirm: None,
                signature: None,
                signer_address: None,
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, crate::gas_route::ROUTE_UNREADABLE);
        assert_eq!(
            crate::gas_route::reviewed_routes(&ctx, id)
                .unwrap()
                .api_base,
            "http://127.0.0.1:1"
        );
    }

    /// The tool hands the destination's setup need, read for the normalized
    /// network and its Safe, to the plan; an unreadable need keeps the gas floor;
    /// a Safe on another network refuses.
    #[tokio::test]
    async fn the_setup_need_reaches_the_plan_through_the_tool() {
        let f = crate::gas_route::tests::fixture().await;
        *f.service.inner.pipeline.write().unwrap() = f.ctx.clone();
        let floor = crate::setup::gas_floor_wei(
            crate::setup::GasRole::Operator,
            crate::gas_route::tests::HYPER_PRICE,
        );
        let need = floor * U256::from(3u64);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
        let record = asked.clone();
        let v = f
            .service
            .plan_gas_route(&f.routes, args("HyperEVM"), |chain, operator, machine| {
                *record.lock().unwrap() = Some((chain, operator, machine));
                async move { Some(need) }
            })
            .await
            .unwrap();
        assert_eq!(
            v["consent"]["deliver_raw"],
            serde_json::json!(need.to_string())
        );
        assert_eq!(v["to_chain"], "hyperevm");
        assert_eq!(
            asked.lock().unwrap().clone(),
            Some(("hyperevm".to_string(), f.ctx.operator.unwrap(), None))
        );
        let v = f
            .service
            .plan_gas_route(&f.routes, args("hyperevm"), |_, _, _| async { None })
            .await
            .unwrap();
        assert_eq!(
            v["consent"]["deliver_raw"],
            serde_json::json!((floor - U256::from(10u128.pow(14))).to_string()),
            "an unreadable need keeps the gas floor"
        );
        let mut on_mainnet = args("hyperevm");
        on_mainnet.safe = Some("demo".into());
        let err = f
            .service
            .plan_gas_route(&f.routes, on_mainnet, |_, _, _| async { Some(need) })
            .await
            .unwrap_err();
        assert!(err.contains("is not a Safe on HyperEVM"), "{err}");
    }

    #[tokio::test]
    async fn without_a_signed_route_nothing_is_planned_or_sent() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let err = svc
            .prepare_gas_route(Parameters(args("hyperevm")))
            .await
            .unwrap_err();
        assert_eq!(err.message, crate::gas_route::NO_ROUTE);
        let err = svc
            .send_prepared_gas(Parameters(GasSendArgs {
                plan_id: alloy::primitives::B256::repeat_byte(1),
                confirm_protection_stops: None,
                confirm: None,
                signature: None,
                signer_address: None,
            }))
            .await
            .unwrap_err();
        assert!(err.message.contains("nothing was sent"), "{}", err.message);
        assert!(
            svc.get_gas_send_status(Parameters(GasSendStatusArgs {
                plan_id: alloy::primitives::B256::repeat_byte(1),
            }))
            .await
            .is_err()
        );
    }
    /// Emptying the guardian while protection is on switches the watchdog's pause off, so the
    /// agent's own confirmation is not enough: the tool asks for the owner's signature and
    /// sends only once a wallet that controls the protected Safe signed that exact question.
    #[tokio::test]
    async fn emptying_a_protecting_guardian_needs_the_owners_signature() {
        use crate::tools::owner_chat_steps_tests::{body, code, owner, sign, stranger};
        use crate::writes::gas_return::{self, tests as returns};
        use alloy::{consensus::TxEnvelope, eips::Decodable2718 as _};
        let mut f = returns::fixture().await;
        let guardian = returns::install_guardian(&mut f);
        *f.service.inner.pipeline.write().unwrap() = f.ctx.clone();
        let prepare = || async {
            returns::id_of(
                &gas_return::prepare(
                    &f.ctx,
                    &returns::identity(),
                    crate::gas_route::Role::Guardian,
                    f.owner,
                )
                .await
                .unwrap(),
            )
        };
        let call =
            |plan_id, stops: Option<bool>, confirm: Option<&str>, signature: Option<String>| {
                f.service.send_prepared_gas(Parameters(GasSendArgs {
                    plan_id,
                    confirm_protection_stops: stops,
                    confirm: confirm.map(str::to_owned),
                    signature,
                    signer_address: None,
                }))
            };
        let id = prepare().await;
        // Without the agent's own confirmation: the existing words.
        let e = call(id, None, None, None).await.unwrap_err();
        assert_eq!(e.message, gas_return::PROTECTION_STOPS);
        // With it: the owner is asked, and nothing is sent.
        let asked = body(&call(id, Some(true), None, None).await.unwrap());
        assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
        assert_eq!(asked["changed"], false);
        let message = asked["message_to_sign"].as_str().unwrap().to_owned();
        assert!(message.contains("Step: guardian-gas-return"), "{message}");
        assert!(message.contains("can no longer pause it"), "{message}");
        assert!(
            message.to_lowercase().contains(&format!("{:#x}", f.owner)),
            "the full recipient is in what the owner signs: {message}"
        );
        let reference = asked["confirm"].as_str().unwrap().to_owned();
        // The reference alone (which the agent holds) is not the owner.
        let e = call(id, Some(true), Some(&reference), None)
            .await
            .unwrap_err();
        assert_eq!(code(&e), "owner_signature_required");
        // Nor is a wallet that does not control the Safe.
        let e = call(
            id,
            Some(true),
            Some(&reference),
            Some(sign(&stranger(), &message).await),
        )
        .await
        .unwrap_err();
        assert_eq!(code(&e), "owner_signature_invalid");
        assert!(returns::sends(&f).is_empty(), "nothing was sent so far");
        // The plan is prepared again (a plan lives five minutes): the owner's signature over
        // the same question still fits, once.
        f.stub.lock().unwrap().balance += U256::from(1u64);
        let fresh = prepare().await;
        assert_ne!(fresh, id);
        let signed = sign(&owner(), &message).await;
        let out = body(
            &call(fresh, Some(true), Some(&reference), Some(signed.clone()))
                .await
                .unwrap(),
        );
        assert_eq!(out["status"], "submitted", "{out}");
        let raw = returns::sends(&f);
        assert_eq!(raw.len(), 1);
        let tx = TxEnvelope::decode_2718(&mut raw[0].as_ref()).unwrap();
        use alloy::consensus::{Transaction as _, transaction::SignerRecoverable as _};
        assert_eq!(tx.recover_signer().unwrap(), guardian);
        assert_eq!(tx.to(), Some(f.owner));
        // Used up: the same answer never sends another plan.
        let e = call(id, Some(true), Some(&reference), Some(signed))
            .await
            .unwrap_err();
        assert_eq!(code(&e), "confirmation_unknown");
        assert_eq!(returns::sends(&f).len(), 1);
    }

    /// Every other return goes through the tool as before: the agent's wallet, and a guardian no
    /// Safe's protection relies on, need no owner signature.
    #[tokio::test]
    async fn other_returns_need_no_owner_signature() {
        use crate::tools::owner_chat_steps_tests::body;
        use crate::writes::gas_return::{self, tests as returns};
        let mut f = returns::fixture().await;
        returns::install_guardian(&mut f);
        f.stub.lock().unwrap().is_guardian = Some(false);
        *f.service.inner.pipeline.write().unwrap() = f.ctx.clone();
        for (n, role) in [
            crate::gas_route::Role::Operator,
            crate::gas_route::Role::Guardian,
        ]
        .into_iter()
        .enumerate()
        {
            let v = gas_return::prepare(&f.ctx, &returns::identity(), role, returns::safe())
                .await
                .unwrap();
            assert_eq!(v["protection_active"], false, "{v}");
            let out = body(
                &f.service
                    .send_prepared_gas(Parameters(GasSendArgs {
                        plan_id: returns::id_of(&v),
                        confirm_protection_stops: None,
                        confirm: None,
                        signature: None,
                        signer_address: None,
                    }))
                    .await
                    .unwrap(),
            );
            assert_eq!(out["status"], "submitted", "{out}");
            assert_eq!(returns::sends(&f).len(), n + 1);
        }
    }
}
