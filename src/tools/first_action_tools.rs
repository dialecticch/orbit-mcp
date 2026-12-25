//! Bounded, conservative first-action evidence. Never broadcasts a transaction.
use super::{
    Service, VerifySetupArgs,
    write_tools::{GetSwapQuoteArgs, SimulateActionArgs},
};
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    schemars, tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FirstActionArgs {
    pub safe: String,
}

fn body(result: CallToolResult) -> Result<Value, McpError> {
    if result.is_error == Some(true) {
        return Err(McpError::internal_error("Readiness probe failed", None));
    }
    result
        .content
        .iter()
        .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
        .ok_or_else(|| McpError::internal_error("Readiness probe returned no JSON evidence", None))
}
fn response(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        value.to_string(),
    )]))
}
// Selection policy, not an authorization or a cumulative spending limit. At most
// one percent of the observed Safe balance and 5 USDC / 0.001 other tokens. Dust must
// still survive a real quote and flow simulation; decimals > 36 are unsupported.
fn sample_amount(balance: U256, decimals: u8, is_usdc: bool) -> Option<U256> {
    if decimals > 36 {
        return None;
    }
    let unit = U256::from(10).pow(U256::from(decimals));
    let cap = if is_usdc {
        unit * U256::from(5)
    } else {
        unit / U256::from(1000)
    };
    let amount = (balance / U256::from(100)).min(cap);
    (!amount.is_zero() && amount < balance).then_some(amount)
}
fn human(raw: U256, decimals: u8) -> String {
    if decimals == 0 {
        return raw.to_string();
    }
    let digits = format!(
        "{:0>width$}",
        raw.to_string(),
        width = decimals as usize + 1
    );
    let split = digits.len() - decimals as usize;
    format!("{}.{}", &digits[..split], &digits[split..])
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn destinations(chain: u64) -> Vec<Address> {
    // The same canonical USDC and WETH the allowlist picker offers.
    // No inferred WHYPE substitution or unverified destination deployment.
    crate::erc20_allowlist::known_tokens(chain)
        .into_iter()
        .map(|(address, _)| address)
        .collect()
}
fn token_label(chain: u64, address: Address, observed_symbol: Option<&str>) -> String {
    let canonical = destinations(chain);
    if canonical.first() == Some(&address) {
        return "USDC".into();
    }
    if canonical.get(1) == Some(&address) {
        return "WETH".into();
    }
    observed_symbol
        .filter(|s| !s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_owned)
        .unwrap_or_else(|| address.to_string())
}
fn network_label(chain: u64, fallback: &str) -> &str {
    match chain {
        1 => "Ethereum",
        8453 => "Base",
        10 => "Optimism",
        _ => fallback,
    }
}
/// Setup checks the execution gate does not enforce for a Starter swap: the emergency stop (a
/// funded guardian and a live watchdog). execute_action gates only on the requirements its own
/// call needs, so readiness here says what the gate says; open protection steps are reported
/// beside it, not as "not ready". The note names what is left, not when it happens.
const PROTECTION_CHECKS: [&str; 2] = ["watchdog_live", "guardian_funded"];

fn outstanding(check: &Value) -> bool {
    check["out_of_scope"].is_null()
        && (check["status"] == "missing" || check["status"] == "unverified")
}
fn protection_only(check: &Value) -> bool {
    check["requirement"]
        .as_str()
        .is_some_and(|r| PROTECTION_CHECKS.contains(&r))
}
/// Whether setup blocks the first swap. Fail-closed: a not-ready answer blocks unless it lists
/// outstanding checks and every one of them is a protection step (an empty or missing list blocks).
///
/// Protection comes before the first action, so open protection steps block too until protection
/// has been live once for this Safe (`established`), the same rule execute_action applies.
fn setup_blocks_first_swap(setup: &Value, established: bool) -> bool {
    if setup["ready"] == true {
        return false;
    }
    let open: Vec<&Value> = setup["checks"]
        .as_array()
        .map(|checks| checks.iter().filter(|c| outstanding(c)).collect())
        .unwrap_or_default();
    open.is_empty() || open.iter().any(|c| !established || !protection_only(c))
}
/// The protection steps still open, with the fix each check names.
fn protection_pending(setup: &Value) -> Option<Value> {
    let open: Vec<Value> = setup["checks"]
        .as_array()?
        .iter()
        .filter(|c| outstanding(c) && protection_only(c))
        .map(|c| json!({"requirement": c["requirement"], "next": c["fix"]["action"]}))
        .collect();
    (!open.is_empty()).then(|| {
        json!({
            "ready": false,
            "note": "The emergency stop isn't running right now (see steps). It doesn't block this swap; finish it next.",
            "steps": open,
        })
    })
}
/// A Safe with no permissions yet answers not ready with no checks; say that, not a generic line.
const NO_PERMISSIONS_YET: &str = "Before your first swap: this Safe has no permissions yet, so \
     nothing can run. Finish setup first.";
/// The reason when a setup check could not be made.
pub(crate) const CHECK_BUSY: &str = "Before your first swap: Orbit couldn't finish checking your \
     Safe's setup just now, because your network connection is limiting how often Orbit can ask. \
     Try again in a moment.";
pub(crate) const CHECK_UNANSWERED: &str = "Before your first swap: Orbit couldn't finish checking \
     your Safe's setup just now, because your network connection didn't answer. Try again in a \
     moment.";

fn unverified_words(detail: &str) -> &'static str {
    let d = detail.to_ascii_lowercase();
    if d.contains("429") || d.contains("rate limit") || d.contains("too many requests") {
        CHECK_BUSY
    } else {
        CHECK_UNANSWERED
    }
}

fn setup_next_step(setup: &Value) -> String {
    let checks = setup["checks"].as_array();
    if setup["unrooted"].is_object() && checks.is_none_or(|c| c.is_empty()) {
        return NO_PERMISSIONS_YET.into();
    }
    let first = checks.and_then(|checks| {
        checks
            .iter()
            .find(|check| outstanding(check) && !protection_only(check))
    });
    // A check that could not be made is a connection
    // problem, said plainly; its raw error stays in `setup.checks`.
    if let Some(check) = first
        && check["status"] == "unverified"
        && check["detail"]
            .as_str()
            .is_some_and(|d| d.starts_with("could not verify:"))
    {
        return unverified_words(check["detail"].as_str().unwrap_or_default()).into();
    }
    let detail = first
        .and_then(|check| check["detail"].as_str())
        .filter(|s| !s.trim().is_empty());
    match detail {
        Some(detail) => format!(
            "Before your first swap: {}",
            crate::redact::url(detail)
                .chars()
                .take(240)
                .collect::<String>()
        ),
        None if checks.is_some_and(|c| c.iter().any(|c| outstanding(c) && protection_only(c))) => {
            "Before your first swap: turn on protection for this Safe (a guardian with gas for \
             a pause, and the watchdog watching it)."
                .into()
        }
        None => "Finish the outstanding setup checks before your first swap.".into(),
    }
}
fn simulation_allowed(sim: &Value) -> bool {
    sim["success"] == true
        && (sim.pointer("/policy/verdict") == Some(&json!("allow"))
            || sim.pointer("/policy/verdict/verdict") == Some(&json!("allow")))
}

#[tool_router(router = first_action_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ + LOCAL SIMULATION. Onboarding completion evidence for the required safe: verify setup, inspect the Safe's balances among installed Starter tokens present in the loaded root, then quote and simulate a small partial swap into a different supported USDC/WETH token. Never signs or broadcasts. Bounded probing may report unknown or no route; ready is a point-in-time observation, never a promise. Any example must be re-quoted and simulated before an explicitly requested execution."
    )]
    pub(crate) async fn get_first_action(
        &self,
        Parameters(args): Parameters<FirstActionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.machine_cfg(&args.safe)?;
        if crate::onboard::connected_safe::not_confirmed(&self.settings(), &args.safe) {
            return response(
                json!({"ready": false, "safe": args.safe, "chain": cfg.chain,
                "ownership_not_confirmed": true, "checked_at": chrono::Utc::now().to_rfc3339(),
                "reason": crate::onboard::connected_safe::NOT_CONFIRMED,
                "next": crate::onboard::connected_safe::not_confirmed_next(
                    self.wallets_can_be_taken_out(),
                )}),
            );
        }
        let base = json!({"ready": false, "safe": args.safe, "safe_address": cfg.safe, "chain": cfg.chain,
            "checked_at": chrono::Utc::now().to_rfc3339(), "reason": "First action has not been verified."});
        match tokio::time::timeout(
            Duration::from_secs(90),
            self.probe_first_action(&args.safe, base.clone()),
        )
        .await
        {
            Ok(Ok(value)) => response(value),
            Ok(Err(_)) => {
                let mut value = base;
                value["reason"] = json!(
                    "Readiness could not be verified. Check RPC connectivity and setup, then retry."
                );
                response(value)
            }
            Err(_) => {
                let mut value = base;
                value["reason"] =
                    json!("First-action verification timed out. Retry; no transaction was sent.");
                response(value)
            }
        }
    }
}
impl Service {
    async fn probe_first_action(
        &self,
        machine: &str,
        mut result: Value,
    ) -> Result<Value, McpError> {
        let setup = body(
            self.verify_setup(Parameters(VerifySetupArgs {
                machine: Some(machine.into()),
            }))
            .await?,
        )?;
        let cfg_now = self.machine_cfg(machine)?;
        let mut established = crate::writes::protection_first::established(
            &self.settings().state_dir(),
            machine,
            &cfg_now,
        );
        if !established && let Ok(p) = self.providers().get(&cfg_now.chain) {
            established = crate::writes::protection_first::executed_agent_action(
                &self.pipeline().indexer,
                &p,
                machine,
                &cfg_now,
            )
            .await;
        }
        if setup_blocks_first_swap(&setup, established) {
            result["reason"] = json!(setup_next_step(&setup));
            result["setup"] = setup;
            return Ok(result);
        }
        let protection = protection_pending(&setup);
        let cfg = self.machine_cfg(machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap_or_default();
        let libraries = self.libraries();
        let Some(lib) = libraries.get(machine).filter(|l| !l.is_placeholder()) else {
            return Ok(result);
        };
        let observed_root = lib.root();
        let rooted_tokens = crate::instructions::feed_required_tokens(lib.iter());
        let packages = self
            .inner
            .packages
            .list(machine)
            .map_err(|_| McpError::internal_error("Cannot read installed packages", None))?;
        let Some(starter) = packages
            .iter()
            .find(|p| p.package_id == crate::onboard::corridor::STARTER_KIT)
            .and_then(|p| p.manifest.chains.get(&chain_id.to_string()))
        else {
            result["reason"] =
                json!("Install and activate Starter Kit for this chain before your first swap.");
            return Ok(result);
        };
        // Starter's core WETH/USDC feeds are setup defaults rather than entries
        // in feed.tokens. Rooted affected tokens discover those core assets;
        // declared extra feeds discover Starter additions. Neither discovery
        // source is proof of swap authority: live quote gating and the real
        // simulation below are mandatory for every chosen pair.
        let mut starter_tokens: BTreeSet<Address> = rooted_tokens;
        starter_tokens.extend(
            starter
                .runtime_requirements
                .iter()
                .filter(|r| r.req_type == "feed_route")
                .filter_map(|r| r.check.args.first())
                .map(|v| v.as_str())
                .filter_map(|s| s.parse::<Address>().ok())
                .filter(|t| *t != Address::ZERO),
        );
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|_| McpError::internal_error("RPC unavailable", None))?;
        // Core swap assets need not appear in an affected-token instruction:
        // Starter swaps use the module's swap path. Discover them only when
        // the active module can resolve their configured price route.
        for token in destinations(chain_id) {
            if matches!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    crate::reads::oracle::read_price(provider, cfg.module, token, None)
                )
                .await,
                Ok(Ok(ref price)) if price.registered && price.price.as_deref().is_some_and(|p| p != "0")
            ) {
                starter_tokens.insert(token);
            }
        }
        let outputs: Vec<_> = destinations(chain_id)
            .into_iter()
            .filter(|t| starter_tokens.contains(t))
            .collect();
        if outputs.is_empty() {
            result["reason"] = json!(
                "No verified USDC or WETH destination is available in this chain's active Starter configuration. Configure a supported route before the first swap."
            );
            return Ok(result);
        }
        let mut funded = false;
        let mut unknown = false;
        let mut attempted = 0;
        // Deterministic upper bounds: 8 balances, 2 quote/simulation candidates.
        for input in starter_tokens.iter().take(8) {
            let Ok(Ok(code)) =
                tokio::time::timeout(Duration::from_secs(5), provider.get_code_at(*input)).await
            else {
                unknown = true;
                continue;
            };
            if code.is_empty() {
                continue;
            }
            let token = crate::chain::module::IERC20::new(*input, provider);
            let reads = tokio::time::timeout(Duration::from_secs(8), async {
                let balance_call = token.balanceOf(cfg.safe);
                let decimals_call = token.decimals();
                tokio::try_join!(balance_call.call(), decimals_call.call())
            })
            .await;
            let Ok(Ok((balance, decimals))) = reads else {
                unknown = true;
                continue;
            };
            let Some(amount) = sample_amount(
                balance,
                decimals,
                destinations(chain_id).first() == Some(input),
            ) else {
                continue;
            };
            funded = true;
            for output in outputs.iter().filter(|o| *o != input) {
                if attempted >= 2 {
                    break;
                }
                attempted += 1;
                let Ok(Ok(code)) =
                    tokio::time::timeout(Duration::from_secs(5), provider.get_code_at(*output))
                        .await
                else {
                    unknown = true;
                    continue;
                };
                if code.is_empty() {
                    continue;
                }
                let quoted_at = Instant::now();
                let quote = match self
                    .get_swap_quote(Parameters(GetSwapQuoteArgs {
                        machine: Some(machine.into()),
                        input_token: input.to_string(),
                        output_token: output.to_string(),
                        amount: None,
                        amount_raw: None,
                        input_amount: None,
                        input_amount_raw: Some(amount.to_string()),
                        input_amount_human: None,
                        slippage_bps: Some(50),
                    }))
                    .await
                    .and_then(body)
                {
                    Ok(q) if q["executable"] == true => q,
                    _ => continue,
                };
                let Some(id) = quote["quote_id"].as_str() else {
                    continue;
                };
                let sim = match self
                    .simulate_action(Parameters(SimulateActionArgs {
                        machine: Some(machine.into()),
                        target: Some(crate::writes::RunOn::resolve(
                            None,
                            self.settings().mcp.dev_mode,
                        )),
                        call: crate::writes::CallSpec::Swap {
                            quote_id: Some(id.into()),
                            order: None,
                        },
                        backend: None,
                        from: None,
                    }))
                    .await
                    .and_then(body)
                {
                    Ok(s) if simulation_allowed(&s) => s,
                    _ => continue,
                };
                let ttl = quote["expires_in_s"].as_u64().unwrap_or(0);
                let remaining = ttl.saturating_sub(quoted_at.elapsed().as_secs());
                if remaining == 0 {
                    continue;
                }
                // Recheck local identity/root and Safe funding after asynchronous
                // probes; the simulation itself verifies the live permissions.
                let latest_cfg = self.machine_cfg(machine)?;
                let latest_libraries = self.libraries();
                if latest_cfg.safe != cfg.safe
                    || latest_cfg.module != cfg.module
                    || latest_cfg.chain != cfg.chain
                    || latest_libraries.get(machine).map(|l| l.root()) != Some(observed_root)
                {
                    continue;
                }
                let Ok(Ok(fresh_balance)) =
                    tokio::time::timeout(Duration::from_secs(5), token.balanceOf(cfg.safe).call())
                        .await
                else {
                    unknown = true;
                    continue;
                };
                if fresh_balance <= amount {
                    continue;
                }
                let out_token = crate::chain::module::IERC20::new(*output, provider);
                let Ok(Ok(out_decimals)) =
                    tokio::time::timeout(Duration::from_secs(5), out_token.decimals().call()).await
                else {
                    unknown = true;
                    continue;
                };
                let remaining = ttl.saturating_sub(quoted_at.elapsed().as_secs());
                if remaining == 0 {
                    continue;
                }
                result["ready"] = json!(true);
                result["checked_at"] = json!(chrono::Utc::now().to_rfc3339());
                result["reason"] = json!(if protection.is_some() {
                    "This Safe-funded swap was quoted and simulated successfully. The emergency stop isn't running right now (see protection); it doesn't block this swap. Markets and permissions can change; obtain fresh evidence before execution."
                } else {
                    "Setup checks passed and this Safe-funded swap was quoted and simulated successfully. Markets and permissions can change; obtain fresh evidence before execution."
                });
                if let Some(protection) = protection {
                    result["protection"] = protection;
                }
                let source_label = token_label(
                    chain_id,
                    *input,
                    quote.pointer("/input/symbol").and_then(Value::as_str),
                );
                let destination_label = token_label(chain_id, *output, None);
                result["prompt"] = json!(format!(
                    "Swap {} {} from my {} Safe ({}) into {}, using a fresh quote and simulation and any required approval.",
                    human(amount, decimals),
                    source_label,
                    network_label(chain_id, &cfg.chain),
                    machine,
                    destination_label
                ));
                result["source"] = json!({"address": input, "decimals": decimals, "safe_balance_raw": fresh_balance.to_string()});
                result["destination"] = json!({"address": output, "decimals": out_decimals});
                result["amount_raw"] = json!(amount.to_string());
                result["amount_human"] = json!(human(amount, decimals));
                result["quote_id"] = json!(id);
                result["expires_in_s"] = json!(remaining);
                result["quote"] = quote;
                result["simulation"] = sim;
                result["root"] = json!(observed_root);
                return Ok(result);
            }
            if attempted >= 2 {
                break;
            }
        }
        result["reason"] = json!(if unknown {
            "Some token balances or metadata could not be read. Check the chain RPC and retry; unknown balances are not zero."
        } else if funded {
            "No small Safe-funded swap passed quoting and simulation within this check. Check the active routes and retry; no transaction was sent."
        } else {
            "No spendable amount was found among the checked Starter-compatible tokens. Fund this Safe with an eligible token, or inspect other balances. Operator gas funding alone does not fund the Safe."
        });
        result["eligible_tokens"] = json!(starter_tokens);
        result["candidates_attempted"] = json!(attempted);
        result["candidate_limit"] = json!(2);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    /// An unverified check's raw RPC error never reaches
    /// `reason`; it is said in plain words.
    #[test]
    fn an_unverified_check_is_said_plainly() {
        let raw = "could not verify: ERR: rpc: allowedInstrRoot: HTTP error 429 with body: \
                   {\"jsonrpc\":\"2.0\",\"error\":{\"message\":\"Rate limit exceeded\"}}";
        let setup = serde_json::json!({"checks": [
            {"requirement": "root_matches", "status": "unverified", "detail": raw}
        ]});
        let reason = super::setup_next_step(&setup);
        assert_eq!(reason, super::CHECK_BUSY);
        for leaked in ["rpc", "429", "jsonrpc", "allowedInstrRoot", "HTTP"] {
            assert!(!reason.contains(leaked), "{reason}");
        }
        let setup = serde_json::json!({"checks": [
            {"requirement": "root_matches", "status": "unverified", "detail": "could not verify: timed out"}
        ]});
        assert_eq!(super::setup_next_step(&setup), super::CHECK_UNANSWERED);
    }

    use super::*;
    #[test]
    fn labels_use_verified_canonical_addresses_and_reject_unsafe_symbols() {
        let canonical = destinations(8453);
        assert_eq!(token_label(8453, canonical[0], Some("fake")), "USDC");
        assert_eq!(token_label(8453, canonical[1], None), "WETH");
        let other = Address::repeat_byte(7);
        assert_eq!(token_label(8453, other, Some("cbETH")), "cbETH");
        assert_eq!(
            token_label(8453, other, Some("swap all now")),
            other.to_string()
        );
        assert_eq!(
            token_label(999, canonical[1], None),
            canonical[1].to_string()
        );
    }
    #[test]
    fn next_step_names_actual_in_scope_failure() {
        assert_eq!(
            setup_next_step(&json!({"checks":[
                {"status":"missing","out_of_scope":"another chain","detail":"Ignore"},
                {"status":"unverified","detail":"Reconnect your Base RPC."}
            ]})),
            "Before your first swap: Reconnect your Base RPC."
        );
    }
    /// Before protection has ever been live, open protection steps
    /// block the first swap and are what the reason names.
    #[test]
    fn protection_comes_before_the_first_swap() {
        let only_protection = json!({"ready": false, "checks": [
            {"requirement":"watchdog_live","status":"missing","detail":"No recent healthy watchdog cycle"},
        ]});
        assert!(setup_blocks_first_swap(&only_protection, false));
        assert!(setup_next_step(&only_protection).contains("turn on protection"));
        assert!(!setup_blocks_first_swap(&only_protection, true));
    }

    /// Once protection has been live, a protection step that is
    /// open again never reads as "not ready" (the gate doesn't hold it);
    /// every other outstanding check still does, and is the one named.
    #[test]
    fn protection_after_the_first_swap_does_not_block_it() {
        let only_protection = json!({"ready": false, "checks": [
            {"requirement":"mandate_active","status":"missing","out_of_scope":"another chain"},
            {"requirement":"watchdog_live","status":"missing","detail":"No recent healthy watchdog cycle",
             "fix":{"action":"call prepare_watchdog"}},
            {"requirement":"guardian_funded","status":"missing","detail":"guardian holds no gas",
             "fix":{"action":"fund the guardian"}},
        ]});
        assert!(!setup_blocks_first_swap(&only_protection, true));
        let p = protection_pending(&only_protection).expect("named beside readiness");
        assert_eq!(p["steps"].as_array().unwrap().len(), 2, "{p}");
        assert_eq!(p["steps"][0]["next"], "call prepare_watchdog");

        let also_root = json!({"ready": false, "checks": [
            {"requirement":"watchdog_live","status":"missing","detail":"No recent healthy watchdog cycle"},
            {"requirement":"root_matches","status":"missing","detail":"Root differs."},
        ]});
        assert!(setup_blocks_first_swap(&also_root, true));
        assert_eq!(
            setup_next_step(&also_root),
            "Before your first swap: Root differs."
        );
        // An unreadable or empty answer stays fail-closed,
        // and a Safe with no permissions yet is named as such.
        assert!(setup_blocks_first_swap(&json!({"ready": false}), true));
        let unrooted = json!({"ready": false, "checks": [], "unrooted": {"reason": "none"}});
        assert!(setup_blocks_first_swap(&unrooted, true));
        assert_eq!(setup_next_step(&unrooted), NO_PERMISSIONS_YET);
        assert!(setup_blocks_first_swap(
            &json!({"ready": false, "checks": [
            {"requirement":"root_matches","status":"ok"}]}),
            true
        ));
        // The note names what is left, whether the stop was never set
        // up or has stopped since.
        assert!(!p["note"].as_str().unwrap().contains("after"), "{p}");
        assert!(!setup_blocks_first_swap(&json!({"ready": true}), true));
        assert!(protection_pending(&json!({"ready": true, "checks": []})).is_none());
    }
    #[test]
    fn modest_partial_amount_uses_decimals_and_never_full_balance() {
        assert_eq!(
            sample_amount(U256::from(100_000_000), 6, true),
            Some(U256::from(1_000_000))
        );
        assert_eq!(sample_amount(U256::from(500), 6, true), Some(U256::from(5)));
        assert_eq!(sample_amount(U256::from(99), 18, false), None);
        assert_eq!(sample_amount(U256::MAX, 37, false), None);
        assert_eq!(human(U256::from(1234000), 6), "1.234");
        assert_eq!(human(U256::from(1), 18), "0.000000000000000001");
    }
    #[test]
    fn unknown_chain_never_substitutes_wrapped_native() {
        // HyperEVM (999) has a known USDC, so it is not an unknown chain.
        assert!(destinations(31337).is_empty());
        assert!(destinations(123456).is_empty());
        assert_ne!(destinations(1), destinations(8453));
    }
    #[test]
    fn simulation_success_alone_is_not_ready() {
        assert!(!simulation_allowed(&json!({"success":true})));
        assert!(!simulation_allowed(
            &json!({"success":true,"policy":{"verdict":"deny"}})
        ));
        assert!(!simulation_allowed(
            &json!({"success":false,"policy":{"verdict":"allow"}})
        ));
        assert!(simulation_allowed(
            &json!({"success":true,"policy":{"verdict":{"verdict":"allow"}}})
        ));
    }
}
