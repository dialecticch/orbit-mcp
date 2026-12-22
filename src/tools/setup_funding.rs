//! Strict raw funding observations, independent of portfolio valuation/cache.
use super::Service;
use crate::{
    owner::{checkout_drafts::Scope, module_settings},
    pipeline::PipelineCtx,
    reads::balances,
};
use alloy::primitives::{Address, U256};
use rmcp::ErrorData as McpError;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

mod reads;
use reads::{Kept, Limits, Reading, Unread};

/// One whole call. With [`reads::KEEP`] no value in an answer is older than 90 seconds.
const CALL_LIMIT: Duration = Duration::from_secs(30);
/// Kept for the closing check, after the reads.
const CLOSING: Duration = Duration::from_secs(6);
/// The event history is searched only when at least this much time is left.
const HISTORY_MIN: Duration = Duration::from_secs(2);

type Result<T> = std::result::Result<T, McpError>;
fn err(message: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::url(&message.to_string()), None)
}
fn context(ctx: &PipelineCtx, scope: &Scope) -> Result<Value> {
    let cfg = ctx
        .settings
        .machines
        .get(&scope.safe)
        .ok_or_else(|| err("Select a configured Safe"))?;
    if cfg.safe != scope.expected_safe
        || cfg.module != scope.module
        || cfg.safe.is_zero()
        || cfg.module.is_zero()
        || crate::chain::chain_id_for(&cfg.chain) != Some(scope.expected_chain_id)
    {
        return Err(err("Funding Safe, module or chain changed"));
    }
    let library = ctx
        .libraries
        .get(&scope.safe)
        .filter(|l| !l.is_placeholder())
        .ok_or_else(|| err("Active Safe token library is unavailable"))?;
    let packages = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(&scope.safe)
        .map_err(|_| err("Funding token candidates are unavailable"))?;
    Ok(
        json!({"scope":scope,"config":cfg,"rpc":ctx.settings.rpc_urls.get(&cfg.chain),"state":ctx.settings.state_dir(),"registry":ctx.settings.registry_dir(),"library_root":library.root(),"packages":packages}),
    )
}
fn same_context(before: &Value, after: &Value) -> Result<()> {
    if before != after {
        return Err(err(
            "Safe funding context changed during read; refresh the intended Safe",
        ));
    }
    Ok(())
}
fn rows(
    raw: Vec<balances::TokenBalance>,
    universe: &[(Address, &'static str)],
) -> Result<Vec<crate::portfolio::StoredBalance>> {
    let expected: BTreeMap<Address, &str> = universe.iter().copied().collect();
    if expected.len() != universe.len() || raw.len() != expected.len() {
        return Err(err("Funding balance set is incomplete"));
    }
    let mut seen = BTreeSet::new();
    raw.into_iter()
        .map(|b| {
            let provenance = expected
                .get(&b.token)
                .ok_or_else(|| err("Unexpected funding token"))?;
            if !seen.insert(b.token) {
                return Err(err("Duplicate funding balance"));
            }
            let n: U256 = b
                .balance
                .parse()
                .map_err(|_| err("Funding token balance is invalid"))?;
            Ok(crate::portfolio::StoredBalance {
                verified_display_price: None,
                indicative_value: None,
                pricing_issue: None,
                address: format!("{:?}", b.token),
                symbol: b.symbol,
                decimals: b.decimals,
                raw: n.to_string(),
                amount: b
                    .decimals
                    .map(|d| crate::portfolio::humanize_u256(n, d))
                    .unwrap_or_else(|| n.to_string()),
                value: None,
                registered_in: provenance.to_string(),
            })
        })
        .collect()
}
/// What one call read, all at one block.
struct Observed {
    chain: String,
    at: reads::At,
    balances: Vec<crate::portfolio::StoredBalance>,
    /// Requested balances without a value: address, symbol, reason. Never a zero row.
    missing: Vec<(Address, Option<String>, &'static str)>,
    /// Registered feed tokens.
    feeds: Vec<(Address, Option<String>)>,
    inventory: (bool, String),
}
fn response(scope: &Scope, seen: &Observed) -> Value {
    let feeds: Vec<_> = seen
        .feeds
        .iter()
        .map(|(address, symbol)| json!({"address":address,"symbol":symbol}))
        .collect();
    let missing: Vec<_> = seen
        .missing
        .iter()
        .map(|(address, symbol, reason)| json!({"address":address,"symbol":symbol,"reason":reason}))
        .collect();
    // 0 is a block this call took itself. A block kept from an earlier call has its real age,
    // rounded up so it never looks younger than it is.
    let age = if seen.at.reused {
        seen.at.since.elapsed().as_millis().div_ceil(1000) as u64
    } else {
        0
    };
    json!({"scope":scope,"safe":scope.safe,"chain":seen.chain,"chain_id":scope.expected_chain_id,"safe_address":scope.expected_safe,"module":scope.module,"block":seen.at.block,"block_hash":seen.at.hash,"observed_at":seen.at.observed.to_rfc3339(),"data_age_seconds":age,
        "balance_observation":{"status":"observed","universe":"known_active_feeds_and_root_tokens","complete_for_requested_tokens":seen.missing.is_empty(),"missing":missing},"balances":seen.balances,"feeds":feeds,"feed_inventory":{"complete":seen.inventory.0,"note":seen.inventory.1}})
}
/// The refusal when something the whole answer depends on has no value.
fn unconfirmed(what: &str, why: Unread) -> McpError {
    err(match why {
        Unread::NoValue => format!("{what} could not be confirmed"),
        _ => format!(
            "{what} could not be read just now; what was read is kept for the next try. No cached balance was substituted"
        ),
    })
}
impl Service {
    fn funding_current_context(&self, scope: &Scope) -> Result<Value> {
        let mut runtime = self.pipeline();
        runtime.settings = self.settings();
        runtime.libraries = self.libraries();
        context(&runtime, scope)
    }
    /// Read only. Never falls back to NAV cache or uses price warnings as balance
    /// evidence. Owner/tool wrapper must preserve the supplied exact Scope.
    pub(crate) async fn setup_funding_balances(&self, scope: &Scope) -> Result<Value> {
        self.setup_funding_balances_within(scope, Limits::default())
            .await
    }
    async fn setup_funding_balances_within(&self, scope: &Scope, limits: Limits) -> Result<Value> {
        tokio::time::timeout(CALL_LIMIT, self.read_setup_funding(scope, limits))
            .await
            .map_err(|_| err("Funding read timed out; no cached balance was substituted"))?
    }
    async fn read_setup_funding(&self, scope: &Scope, limits: Limits) -> Result<Value> {
        let ctx = self.pipeline();
        let before = context(&ctx, scope)?;
        same_context(&before, &self.funding_current_context(scope)?)?;
        let cfg = &ctx.settings.machines[&scope.safe];
        let provider = ctx
            .providers
            .get(&cfg.chain)
            .map_err(|_| err("Funding RPC is unavailable"))?;
        let root: BTreeSet<_> = balances::registered_tokens(&ctx.libraries[&scope.safe])
            .into_iter()
            .collect();
        let mut candidates = module_settings::feed_candidates(&ctx, &scope.safe).map_err(err)?;
        let shared = reads::kept_for(&before);
        let mut kept = shared.lock().await;
        let mut reading = Reading::new(provider, scope, limits, &mut kept);
        let until = reading.until;
        let chain_id = reading
            .chain_id(until)
            .await
            .map_err(|e| unconfirmed("The network of your connection", e))?;
        if chain_id != scope.expected_chain_id {
            return Err(err("Funding RPC chain does not match selected Safe"));
        }
        reading
            .choose_block()
            .await
            .map_err(|e| unconfirmed("The network's newest block", e))?;
        self.know_tokens(&cfg.chain, root.union(&candidates), reading.kept);
        let had = reading.kept.answered();
        reading
            .read(&root, &candidates)
            .await
            .map_err(|e| unconfirmed("The network's newest block", e))?;
        let code_hash = reading
            .kept
            .code_hash()
            .ok_or_else(|| unconfirmed("The module's code", Unread::Refused))?;
        match reading.kept.module_enabled() {
            Some(true) => {}
            Some(false) => return Err(err("Configured module is not enabled on this Safe")),
            None => {
                return Err(unconfirmed(
                    "Whether the module is enabled on this Safe",
                    Unread::Refused,
                ));
            }
        }
        // Custom feeds are found in the event history, after everything known is read.
        let block = reading.kept.at().map(|a| a.block).unwrap_or_default();
        let left = until.saturating_duration_since(tokio::time::Instant::now());
        let history = if left >= HISTORY_MIN.min(limits.reads / 2) {
            let found = module_settings::feed_inventory_at(&ctx, &scope.safe, block, left).await;
            let known = candidates.len();
            candidates.extend(found.tokens.iter().filter(|t| !t.is_zero()));
            if candidates.len() > known {
                self.know_tokens(&cfg.chain, candidates.iter(), reading.kept);
                reading
                    .read(&root, &candidates)
                    .await
                    .map_err(|e| unconfirmed("The network's newest block", e))?;
            }
            Some(found)
        } else {
            None
        };
        let at = reading
            .kept
            .at()
            .ok_or_else(|| unconfirmed("The network's newest block", Unread::BlockUnknown))?;
        let inventory = match (&history, reading.kept.routes(&candidates)) {
            (Some(found), Some(routes)) => found.verdict(provider, code_hash, &routes).await,
            _ => (
                false,
                "Known active feeds only: the connection was too slow to search the event history. Bridge entries remain candidate-based.".into(),
            ),
        };
        // Everything above is one block: it must still be the chain's.
        let closing = tokio::time::Instant::now() + CLOSING;
        let hash = reading.block_hash(at.block, closing).await;
        if hash != Ok(at.hash) {
            if !matches!(hash, Err(Unread::Refused | Unread::TimedOut)) {
                reading.kept.drop_block();
            }
            return Err(match hash {
                Err(e) => unconfirmed("The network's newest block", e),
                Ok(_) => err("Funding chain or canonical block changed; refresh"),
            });
        }
        let chain_id = reading
            .chain_id(closing)
            .await
            .map_err(|e| unconfirmed("The network of your connection", e))?;
        if chain_id != scope.expected_chain_id {
            reading.kept.drop_block();
            return Err(err("Funding chain or canonical block changed; refresh"));
        }
        same_context(&before, &context(&self.pipeline(), scope)?)?;
        same_context(&before, &self.funding_current_context(scope)?)?;

        let missing = reading.missing(&root, &candidates);
        let kept = reading.kept;
        let feeds: BTreeSet<_> = candidates
            .iter()
            .filter(|t| kept.registered(**t) == Some(true))
            .copied()
            .collect();
        let (raw, universe): (Vec<_>, Vec<_>) = balances::scan_universe(&root, &feeds)
            .into_iter()
            .filter_map(|(token, from)| Some((kept.balance(token)?, (token, from))))
            .unzip();
        let seen = Observed {
            chain: cfg.chain.clone(),
            at,
            balances: rows(raw, &universe)?,
            missing: missing
                .into_iter()
                .map(|(t, why)| (t, kept.symbol(t), why.reason()))
                .collect(),
            feeds: feeds.iter().map(|t| (*t, kept.symbol(*t))).collect(),
            inventory,
        };
        // A complete answer is not used again, and neither is one that asking again did not
        // improve: the next call takes a new block, so new money shows up.
        if seen.missing.is_empty() || kept.answered() <= had {
            kept.drop_block();
        }
        Ok(response(scope, &seen))
    }
    /// Symbols and decimals on disk are not read again.
    fn know_tokens<'t>(
        &self,
        chain: &str,
        tokens: impl Iterator<Item = &'t Address>,
        kept: &mut Kept,
    ) {
        let indexer = self.inner.indexer.lock().unwrap_or_else(|e| e.into_inner());
        for token in tokens {
            if let Ok(Some((symbol, decimals))) =
                indexer.get_token_meta(chain, &format!("{token:?}"))
            {
                kept.know(*token, symbol, decimals);
            }
        }
    }
}

#[rmcp::tool_router(router=setup_funding_tool_router,vis="pub(crate)")]
impl Service {
    #[rmcp::tool(
        description = "READ ONLY. Observe every known active-feed and root token balance at one verified canonical block for the exact configured Safe/chain. Binds the current configured module and rejects Safe/RPC/read changes. A balance that could not be read is listed in balance_observation.missing with the reason and is unknown, never zero; complete_for_requested_tokens is then false, and asking again reads only what is missing. data_age_seconds is the age of the block. No cached NAV fallback, price requirement, signing, transfer or collection. Partial token-universe coverage is disclosed separately from successful requested balance reads. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn get_setup_funding_balances(
        &self,
        rmcp::handler::server::wrapper::Parameters(identity): rmcp::handler::server::wrapper::Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<rmcp::model::CallToolResult> {
        let ctx = self.pipeline();
        let cfg = ctx
            .settings
            .machines
            .get(&identity.safe)
            .ok_or_else(|| err("Select a configured Safe"))?;
        let scope = Scope {
            safe: identity.safe,
            expected_safe: identity.expected_safe,
            expected_chain_id: identity.expected_chain_id,
            module: cfg.module,
        };
        let value = self.setup_funding_balances(&scope).await?;
        Ok(rmcp::model::CallToolResult::success(vec![
            rmcp::model::Content::text(super::json_pretty(&value)),
        ]))
    }
}

#[cfg(test)]
mod slow_connection_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::{primitives::B256, providers::Provider};
    fn scope() -> Scope {
        Scope {
            safe: "demo".into(),
            expected_safe: Address::with_last_byte(1),
            module: Address::with_last_byte(2),
            expected_chain_id: 1,
        }
    }
    fn token(n: u64) -> balances::TokenBalance {
        balances::TokenBalance {
            token: Address::with_last_byte(6),
            symbol: None,
            decimals: None,
            balance: n.to_string(),
            balance_hex: format!("0x{n:x}"),
        }
    }
    #[test]
    fn raw_observation_is_independent_of_prices_and_partial_inventory() {
        let observed = rows(vec![token(10)], &[(Address::with_last_byte(6), "rootfile")]).unwrap();
        assert_eq!(observed[0].raw, "10");
        assert_eq!(observed[0].value, None);
        assert_eq!(observed[0].decimals, None);
        let value = response(
            &scope(),
            &Observed {
                chain: "mainnet".into(),
                at: reads::At {
                    block: 7,
                    hash: B256::repeat_byte(3),
                    since: tokio::time::Instant::now(),
                    observed: chrono::Utc::now(),
                    reused: false,
                },
                balances: observed,
                missing: vec![],
                feeds: vec![],
                inventory: (
                    false,
                    "Known active feeds only; unavailable event history".into(),
                ),
            },
        );
        assert_eq!(value["balance_observation"]["status"], "observed");
        assert_eq!(value["feed_inventory"]["complete"], false);
        assert_eq!(value["balances"][0]["raw"], "10");
        assert!(value.get("warnings").is_none());
        assert!(value.get("nav").is_none());
    }
    #[test]
    fn missing_duplicate_invalid_or_foreign_balance_never_means_zero() {
        let universe = [(Address::with_last_byte(6), "rootfile")];
        assert!(rows(vec![], &universe).is_err());
        assert!(rows(vec![token(1), token(1)], &universe).is_err());
        let mut invalid = token(1);
        invalid.balance = "unknown".into();
        assert!(rows(vec![invalid], &universe).is_err());
        let mut foreign = token(1);
        foreign.token = Address::with_last_byte(8);
        assert!(rows(vec![foreign], &universe).is_err());
        assert_eq!(rows(vec![token(0)], &universe).unwrap()[0].raw, "0");
        assert!(rows(vec![], &[]).unwrap().is_empty());
    }
    #[test]
    fn scope_provider_and_root_changes_are_not_blessed() {
        let before = json!({"scope":"a","rpc":"private-url","library_root":"1","packages":[1]});
        assert!(same_context(&before, &before).is_ok());
        for key in ["scope", "rpc", "library_root", "packages"] {
            let mut after = before.clone();
            after[key] = json!("changed");
            assert!(same_context(&before, &after).is_err());
        }
    }
    #[tokio::test]
    async fn actual_service_refuses_foreign_scope_before_any_read_or_cache() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut s = scope();
        s.expected_safe = Address::repeat_byte(9);
        assert!(service.setup_funding_balances(&s).await.is_err());
        s = scope();
        s.module = Address::repeat_byte(9);
        assert!(service.setup_funding_balances(&s).await.is_err());
        s = scope();
        s.expected_chain_id = 8453;
        assert!(service.setup_funding_balances(&s).await.is_err());
    }
    #[tokio::test]
    async fn actual_service_reads_raw_balances_despite_bad_nav_cache_and_rejects_failed_reads_or_reorg()
     {
        use alloy::{
            primitives::{Bytes, keccak256},
            sol_types::SolValue,
        };
        use std::sync::{Arc, Mutex};
        for mode in [
            "observed",
            "advancing_head",
            "balance_failure",
            "reorg",
            "scope_change",
            "rpc_change",
        ] {
            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let capture = requests.clone();
            let service_handle = Arc::new(Mutex::new(None::<Service>));
            let changed_service = service_handle.clone();
            let app=axum::Router::new().route("/",axum::routing::post(move |axum::Json(req):axum::Json<Value>|{
                let capture=capture.clone();let changed_service=changed_service.clone();async move{
                    let mut requests=capture.lock().unwrap();requests.push(req.clone());
                    let failure=|message:&str|axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":message}}));
                    let output=match req["method"].as_str().unwrap() {
                        "eth_chainId"=>json!("0x1"),"eth_blockNumber"=>{let count=requests.iter().filter(|r|r["method"]=="eth_blockNumber").count();json!(if mode=="advancing_head"&&count>1{"0x8"}else{"0x7"})},
                        "eth_getBlockByNumber"=>{let mut block=alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();block.header.inner.number=7;let count=requests.iter().filter(|r|r["method"]=="eth_getBlockByNumber").count();block.header.hash=B256::repeat_byte(if mode=="reorg"&&count>1{4}else{3});serde_json::to_value(block).unwrap()},
                        "eth_getCode"=>if req["params"][1]=="0x0" {json!("0x")}else{json!("0x6000")},
                        "eth_getLogs"=>return failure("history unavailable"),
                        "eth_call"=>{
                            assert_eq!(req["params"][1],"0x7");
                            let input:Bytes=req["params"][0].get("input").or_else(||req["params"][0].get("data")).unwrap().as_str().unwrap().parse().unwrap();
                            let is=|sig:&str|input[..4]==keccak256(sig)[..4];
                            let result=if is("getOwners()") {vec![Address::with_last_byte(3)].abi_encode()}
                            else if is("getSwapperTargets(uint16)"){(Address::ZERO,Address::ZERO).abi_encode()}
                            else if is("getThreshold()")||is("isModuleEnabled(address)"){U256::from(1).abi_encode()}
                            else if is("balanceOf(address)"){if mode=="balance_failure"{return failure("balance unavailable");}
                            if let Some(service)=changed_service.lock().unwrap().as_ref(){if mode=="scope_change"{service.inner.settings.write().unwrap().machines.get_mut("demo").unwrap().safe=Address::repeat_byte(9);}else if mode=="rpc_change"{service.inner.settings.write().unwrap().rpc_urls.insert("mainnet".into(),crate::settings::Endpoints::One("http://127.0.0.1:1".into()));}}U256::from(10).abi_encode()}
                            else if is("symbol()")||is("decimals()"){return failure("metadata unavailable");}
                            else {let permitted=["allowedInstrRoot()","operatingMode()","accountingCurrency()","isFeedRouteRegistered(address)","maxPositionIncreaseLossBps()","maxPositionDecreaseLossBps()","maxSwapLossBps()","instrCooldownDuration()","swapCooldownDuration()","bridgeCooldownDuration()"];assert!(permitted.iter().any(|s|is(s)),"unexpected non-funding call {input}");U256::ZERO.abi_encode()};
                            json!(Bytes::from(result))
                        },
                        other=>panic!("unexpected non-funding RPC {other}"),
                    };axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":output}))
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let initial = crate::tools::tests::offline_service(dir.path()).await;
            let mut settings = initial.settings();
            settings.rpc_urls.insert(
                "mainnet".into(),
                crate::settings::Endpoints::One(format!("http://{address}")),
            );
            let service = Service::new(settings).await.unwrap();
            *service_handle.lock().unwrap() = Some(service.clone());
            let cache = crate::indexer::SnapshotRow {
                machine: "demo".into(),
                block: 1,
                ts_unix: 0,
                nav: "wrong cached NAV".into(),
                nav_currency: "USD".into(),
                nav_decimals: None,
                positions_json: "bad positions".into(),
                balances_json: "bad old balances".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[\"price unavailable\",\"bridge incomplete\"]".into(),
            };
            service
                .inner
                .indexer
                .lock()
                .unwrap()
                .insert_snapshot(&cache)
                .unwrap();
            let result = service.setup_funding_balances(&scope()).await;
            if mode == "balance_failure" {
                // Unread is named with a reason; it is no row, no zero, and not complete.
                let value = result.unwrap();
                let missing = value["balance_observation"]["missing"].as_array().unwrap();
                assert!(!missing.is_empty());
                assert!(missing.iter().all(|m| m["reason"].is_string()));
                assert_eq!(
                    value["balance_observation"]["complete_for_requested_tokens"],
                    false
                );
                assert_eq!(value["balances"], json!([]));
            } else if mode == "observed" || mode == "advancing_head" {
                let value = result.unwrap();
                assert_eq!(value["balance_observation"]["status"], "observed");
                assert_eq!(value["block"], 7);
                if mode == "advancing_head" {
                    let provider = service.providers();
                    let head = provider
                        .get("mainnet")
                        .unwrap()
                        .get_block_number()
                        .await
                        .unwrap();
                    assert_eq!(head, 8, "head advanced but canonical block 7 remains valid");
                }
                assert!(!value["balances"].as_array().unwrap().is_empty());
                assert!(
                    value["balances"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|b| b["raw"] == "10")
                );
            } else {
                assert!(result.is_err(), "{mode}");
            }
            assert_eq!(
                service
                    .inner
                    .indexer
                    .lock()
                    .unwrap()
                    .latest_snapshot("demo")
                    .unwrap()
                    .unwrap()
                    .balances_json,
                "bad old balances"
            );
            server.abort();
        }
    }
}
