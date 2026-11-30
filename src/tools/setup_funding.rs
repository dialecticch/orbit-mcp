//! Strict raw funding observations, independent of portfolio valuation/cache.
use super::Service;
use crate::{
    chain::RootProvider,
    owner::{
        checkout_drafts::Scope,
        module_settings::{self, Snapshot},
    },
    pipeline::PipelineCtx,
    reads::balances,
};
use alloy::{
    primitives::{Address, B256, U256},
    providers::Provider,
};
use rmcp::ErrorData as McpError;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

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
async fn block_hash(provider: &RootProvider, block: u64) -> Result<B256> {
    provider
        .get_block_by_number(block.into())
        .await
        .map_err(|_| err("Funding block could not be verified"))?
        .map(|b| b.header.hash)
        .filter(|h| *h != B256::ZERO)
        .ok_or_else(|| err("Funding block is unavailable"))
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
fn response(
    scope: &Scope,
    snapshot: &Snapshot,
    hash: B256,
    balances: Vec<crate::portfolio::StoredBalance>,
) -> Value {
    let metadata: BTreeMap<_, _> = balances
        .iter()
        .map(|b| (b.address.to_lowercase(), b.symbol.clone()))
        .collect();
    let feeds:Vec<_>=snapshot.state.feeds.iter().filter(|(_,route)|route.registered).map(|(address,_)|json!({"address":address,"symbol":metadata.get(&format!("{address:?}").to_lowercase()).cloned().flatten()})).collect();
    json!({"scope":scope,"safe":scope.safe,"chain":snapshot.chain,"chain_id":scope.expected_chain_id,"safe_address":scope.expected_safe,"module":scope.module,"block":snapshot.block,"block_hash":hash,"observed_at":chrono::Utc::now().to_rfc3339(),"data_age_seconds":0,
        "balance_observation":{"status":"observed","universe":"known_active_feeds_and_root_tokens","complete_for_requested_tokens":true},"balances":balances,"feeds":feeds,"feed_inventory":{"complete":snapshot.inventory_complete,"note":snapshot.inventory_note}})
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
        let started = Instant::now();
        tokio::time::timeout(Duration::from_secs(30), async {
            let ctx = self.pipeline();
            let before = context(&ctx, scope)?;
            same_context(&before, &self.funding_current_context(scope)?)?;
            let cfg = &ctx.settings.machines[&scope.safe];
            let provider = ctx
                .providers
                .get(&cfg.chain)
                .map_err(|_| err("Funding RPC is unavailable"))?;
            if provider
                .get_chain_id()
                .await
                .map_err(|_| err("Funding chain identity unavailable"))?
                != scope.expected_chain_id
            {
                return Err(err("Funding RPC chain does not match selected Safe"));
            }
            let block = provider
                .get_block_number()
                .await
                .map_err(|_| err("Funding chain head unavailable"))?;
            let hash = block_hash(provider, block).await?;
            let snapshot = module_settings::inspect_at(
                &ctx,
                &scope.safe,
                module_settings::Selection::default(),
                block,
            )
            .await
            .map_err(err)?;
            if snapshot.block != block
                || snapshot.safe != scope.expected_safe
                || snapshot.module != scope.module
                || snapshot.chain_id != scope.expected_chain_id
                || snapshot.machine != scope.safe
            {
                return Err(err(
                    "Funding block or scope changed while inspecting feeds; refresh",
                ));
            }
            let root: BTreeSet<_> = balances::registered_tokens(&ctx.libraries[&scope.safe])
                .into_iter()
                .collect();
            let feeds: BTreeSet<_> = snapshot
                .state
                .feeds
                .iter()
                .filter(|(_, r)| r.registered)
                .map(|(a, _)| *a)
                .collect();
            let universe = balances::scan_universe(&root, &feeds);
            let scan: Vec<_> = universe
                .iter()
                .map(|(token, _)| {
                    let metadata = ctx
                        .indexer
                        .lock()
                        .unwrap()
                        .get_token_meta(&cfg.chain, &format!("{token:?}"))
                        .ok()
                        .flatten();
                    (*token, metadata)
                })
                .collect();
            let raw = balances::read_balances_cached_at(
                provider,
                scope.expected_safe,
                &scan,
                Some(block),
            )
            .await
            .map_err(|_| {
                err("A requested Safe balance could not be read; no cached balance was substituted")
            })?;
            let balances = rows(raw, &universe)?;
            if block_hash(provider, block).await? != hash
                || provider
                    .get_chain_id()
                    .await
                    .map_err(|_| err("Funding chain identity unavailable"))?
                    != scope.expected_chain_id
            {
                return Err(err("Funding chain or canonical block changed; refresh"));
            }
            same_context(&before, &context(&self.pipeline(), scope)?)?;
            same_context(&before, &self.funding_current_context(scope)?)?;
            if started.elapsed() > Duration::from_secs(30) {
                return Err(err("Funding observation expired; refresh"));
            }
            Ok(response(scope, &snapshot, hash, balances))
        })
        .await
        .map_err(|_| err("Funding read timed out; no cached balance was substituted"))?
    }
}

#[rmcp::tool_router(router=setup_funding_tool_router,vis="pub(crate)")]
impl Service {
    #[rmcp::tool(
        description = "READ ONLY. Observe every known active-feed and root token balance at one verified canonical block for the exact configured Safe/chain. Binds the current configured module and rejects Safe/RPC/read changes. No cached NAV fallback, price requirement, signing, transfer or collection. Partial token-universe coverage is disclosed separately from successful requested balance reads. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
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
mod tests {
    use super::*;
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
    fn snapshot() -> Snapshot {
        let s = scope();
        serde_json::from_value(json!({"machine":s.safe,"chain":"mainnet","chain_id":1,"safe":s.expected_safe,"module":s.module,"block":7,"inventory_complete":false,"inventory_note":"Known active feeds only; unavailable event history", "state":{"controls":null,"module_code_hash":B256::ZERO,"owners":[],"threshold":"1","root":B256::ZERO,"mode":1,"accounting_currency":Address::with_last_byte(4),"feeds":{},"feed_thresholds_seconds":{},"swappers":{}}})).unwrap()
    }
    #[test]
    fn raw_observation_is_independent_of_prices_and_partial_inventory() {
        let observed = rows(vec![token(10)], &[(Address::with_last_byte(6), "rootfile")]).unwrap();
        assert_eq!(observed[0].raw, "10");
        assert_eq!(observed[0].value, None);
        assert_eq!(observed[0].decimals, None);
        let value = response(&scope(), &snapshot(), B256::repeat_byte(3), observed);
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
            if mode == "observed" || mode == "advancing_head" {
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
