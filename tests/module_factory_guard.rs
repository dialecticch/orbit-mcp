//! Every chain in `MEASURED_FACTORIES` must still answer for its factory.
//!
//! The table records what was measured, and a record decays: `freeDeployment()` is an owner-flippable
//! storage flag and `registry.moduleImplementation()` is repointable by design. Identical bytecode
//! proves the pieces are present, not that a deployment works, so the creation call itself is
//! simulated with `eth_call`.
//!
//! Two kinds of failure, kept apart. A factory that answers differently (wrong chain, no code, a
//! revert, a flipped flag) always fails. An endpoint that does not answer at all (rate limit,
//! timeout, connection) is retried once after a short pause; if it still does not answer, that chain
//! is "couldn't check", which regular CI prints and moves on from. A release gate sets
//! `ORBIT_STRICT_LIVE_CHECKS=1`, and then "couldn't check" fails too.

use alloy::primitives::{Address, B256, U256, address};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::transports::{RpcError, TransportErrorKind};
use orbit_mcp::chain::module_factory::{
    IModuleFactory, IModuleImplementationRegistry, MAKINA_FACTORY_V2, MEASURED_FACTORIES,
    MakinaXModuleInitParams, ModuleSource,
};
use std::time::Duration;

/// Public defaults, same endpoints `helper_code_guard` uses. A measured chain
/// with no endpoint here FAILS — the guard must never silently not-cover a
/// chain the product will deploy on.
fn default_rpc(chain_id: u64) -> Option<&'static str> {
    match chain_id {
        1 => Some("https://ethereum-rpc.publicnode.com"),
        8453 => Some("https://mainnet.base.org"),
        999 => Some("https://rpc.hyperliquid.xyz/evm"),
        _ => None,
    }
}

fn rpc_for(chain_id: u64) -> String {
    if let Ok(url) = std::env::var(format!("FACTORY_GUARD_RPC_{chain_id}")) {
        return url;
    }
    default_rpc(chain_id).map(str::to_string).unwrap_or_else(|| {
        panic!(
            "chain {chain_id} has a MEASURED factory but this guard has no RPC endpoint for it — \
             add a default (or set FACTORY_GUARD_RPC_{chain_id}). Recording a factory the guard \
             cannot check is how a stale constant survives."
        )
    })
}

/// The simulated deployer. Nobody holds this key, so the per-caller salt
/// namespace `createModuleFree` uses (`keccak256(abi.encode(msg.sender,
/// salt))`) can never be consumed by a real deployment — the simulation cannot
/// start failing because someone took the slot.
const SIMULATED_DEPLOYER: Address = address!("00000000000000000000000000000000DeaDBeef");

/// The env var a release gate sets to make "couldn't check" fail.
const STRICT_ENV: &str = "ORBIT_STRICT_LIVE_CHECKS";
/// Pause before the one retry of an endpoint that did not answer.
const RETRY_AFTER: Duration = Duration::from_secs(2);
/// Per-request deadline. `connect_http` has none, so a hung endpoint would
/// hang the job instead of reading as "did not answer".
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Why a chain did not pass.
#[derive(Debug)]
enum Fault {
    /// The endpoint did not answer (rate limit, timeout, connection). Says
    /// nothing about the factory.
    Unchecked(String),
    /// The chain answered, and the answer is wrong. Always fails.
    Broken(String),
}

/// Transport-level failures and JSON-RPC rate-limit replies mean "no
/// answer"; everything else (a revert, a decode error, an RPC error about
/// the call itself) is an answer, and a wrong one.
fn no_answer(e: &RpcError<TransportErrorKind>) -> bool {
    e.is_transport_error() || e.as_error_resp().is_some_and(|p| p.is_retry_err())
}

fn rpc_fault(e: &RpcError<TransportErrorKind>, what: String) -> Fault {
    if no_answer(e) {
        Fault::Unchecked(what)
    } else {
        Fault::Broken(what)
    }
}

fn call_fault(e: &alloy::contract::Error, what: String) -> Fault {
    match e {
        alloy::contract::Error::TransportError(t) => rpc_fault(t, what),
        _ => Fault::Broken(what),
    }
}

fn strict_from(value: Option<&str>) -> bool {
    matches!(value, Some("1") | Some("true"))
}

/// Splits faults into (failures, couldn't-check notes). In strict mode a
/// couldn't-check is a failure.
fn sort_faults(faults: Vec<Fault>, strict: bool) -> (Vec<String>, Vec<String>) {
    let mut failures = Vec::new();
    let mut unchecked = Vec::new();
    for fault in faults {
        match fault {
            Fault::Broken(m) => failures.push(m),
            Fault::Unchecked(m) if strict => failures.push(m),
            Fault::Unchecked(m) => unchecked.push(m),
        }
    }
    (failures, unchecked)
}

/// One retry, after a short pause, for an endpoint that did not answer. A
/// wrong answer is never retried: asking again until it looks right is how a
/// real mismatch gets laundered into a pass.
async fn probe_with_retry(chain_id: u64, factory: Address) -> Result<(), Fault> {
    match probe(chain_id, factory).await {
        Err(Fault::Unchecked(first)) => {
            eprintln!("chain {chain_id}: no answer ({first}); retrying once in 2s");
            tokio::time::sleep(RETRY_AFTER).await;
            probe(chain_id, factory).await
        }
        other => other,
    }
}

async fn probe(chain_id: u64, factory: Address) -> Result<(), Fault> {
    let url = rpc_for(chain_id);
    let parsed: reqwest::Url = url
        .parse()
        .map_err(|e| Fault::Broken(format!("invalid RPC url {url}: {e}")))?;
    let client = alloy::transports::http::reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| Fault::Broken(format!("cannot build the HTTP client: {e}")))?;
    let transport = alloy::transports::http::Http::with_client(client, parsed);
    let provider =
        ProviderBuilder::new().connect_client(alloy::rpc::client::RpcClient::new(transport, false));

    // First: is this endpoint even the chain it claims to be? A dead endpoint that returns an HTML
    // error page reads as an answer to every later question, and a healthy endpoint for the wrong
    // chain reads as a passing check.
    let seen = provider.get_chain_id().await.map_err(|e| {
        rpc_fault(
            &e,
            format!("{url} did not answer eth_chainId ({e}) — unverified gates"),
        )
    })?;
    if seen != chain_id {
        return Err(Fault::Broken(format!(
            "{url} is chain {seen}, not chain {chain_id} — every answer below would have been \
             about the wrong chain"
        )));
    }

    let code = provider.get_code_at(factory).await.map_err(|e| {
        rpc_fault(
            &e,
            format!("eth_getCode({factory}) failed on chain {chain_id}: {e}"),
        )
    })?;
    if code.is_empty() {
        return Err(Fault::Broken(format!(
            "the recorded factory {factory} has NO CODE on chain {chain_id}"
        )));
    }

    let f = IModuleFactory::new(factory, &provider);

    let registry = f.registry().call().await.map_err(|e| {
        call_fault(
            &e,
            format!(
                "chain {chain_id}: the factory did not answer registry() ({e}) — the address is \
                 recorded as a MakinaX factory and does not behave like one"
            ),
        )
    })?;
    let implementation = IModuleImplementationRegistry::new(registry, &provider)
        .moduleImplementation()
        .call()
        .await
        .map_err(|e| {
            call_fault(
                &e,
                format!(
                    "chain {chain_id}: registry {registry} did not answer moduleImplementation() ({e})"
                ),
            )
        })?;
    let impl_code = provider.get_code_at(implementation).await.map_err(|e| {
        rpc_fault(
            &e,
            format!("chain {chain_id}: eth_getCode({implementation}) failed: {e}"),
        )
    })?;
    if impl_code.is_empty() {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: the registry points at {implementation}, which has NO CODE — \
             every module cloned from it would be a proxy to nothing"
        )));
    }

    // An owner-flippable flag, so it is READ rather than assumed. Closing it
    // is a governance action that would strand `createModuleFree` on this
    // chain with no code change anywhere in this repo.
    let free = f.freeDeployment().call().await.map_err(|e| {
        call_fault(
            &e,
            format!("chain {chain_id}: the factory did not answer freeDeployment() ({e})"),
        )
    })?;
    if !free && chain_id != 999 {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: freeDeployment() is FALSE — the established permissionless route is closed"
        )));
    }

    // The part the table cannot assert: does the creation call actually
    // EXECUTE here, or are the pieces merely present? `eth_call` runs the
    // whole factory body — the flag check, the clone, the initialisation —
    // and reverts if any of it would.
    //
    // What this still does NOT prove: gas, and the Safe `execTransaction`
    // wrapper Orbit really deploys through (here msg.sender is an EOA).
    let salt = B256::from(U256::from(chain_id));
    let result = f
        .createModuleFree(
            MakinaXModuleInitParams {
                safe: SIMULATED_DEPLOYER,
                initialOperatingMode: orbit_mcp::chain::module_factory::REQUIRED_INITIAL_MODE,
                initialAllowedInstrRoot: B256::ZERO,
                initialMaxPositionIncreaseLossBps: U256::ZERO,
                initialMaxPositionDecreaseLossBps: U256::ZERO,
                initialInstrCooldownDuration: U256::ZERO,
                initialMaxSwapLossBps: U256::ZERO,
                initialSwapCooldownDuration: U256::ZERO,
            },
            salt,
            B256::ZERO,
        )
        .from(SIMULATED_DEPLOYER)
        .call()
        .await;
    if !free {
        let error = match result {
            Ok(module) => {
                return Err(Fault::Broken(format!(
                    "chain {chain_id}: free deployment is disabled, yet an arbitrary caller's \
                     createModuleFree simulated to {module}"
                )));
            }
            Err(e) => e,
        };
        let text = format!("{error:?}");
        if !text.contains("f3707413") && !text.contains("FreeDeploymentDisabled") {
            return Err(call_fault(
                &error,
                format!(
                    "chain {chain_id}: disabled deployment did not return the verified FreeDeploymentDisabled error: {text}"
                ),
            ));
        }
        eprintln!(
            "chain {chain_id}: measured factory present; free deployment DISABLED and arbitrary caller correctly refused"
        );
        return Ok(());
    }
    let module = result.map_err(|e| {
        call_fault(
            &e,
            format!("chain {chain_id}: enabled createModuleFree reverted: {e}"),
        )
    })?;
    if module == Address::ZERO {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: createModuleFree simulated to the zero address"
        )));
    }
    Ok(())
}

#[tokio::test]
async fn every_measured_factory_still_answers_on_its_chain() {
    // Non-vacuity first: an emptied table passing silently is the failure this
    // guard exists to prevent, and it is the one shape a per-row loop cannot
    // see.
    assert!(
        MEASURED_FACTORIES.len() >= 2,
        "MEASURED_FACTORIES has {} rows — the guard is scanning almost nothing",
        MEASURED_FACTORIES.len()
    );

    let strict = strict_from(std::env::var(STRICT_ENV).ok().as_deref());
    let mut faults = Vec::new();
    for (chain_id, factory) in MEASURED_FACTORIES {
        if let Err(e) = probe_with_retry(*chain_id, *factory).await {
            faults.push(e);
        }
    }
    let (failures, unchecked) = sort_faults(faults, strict);
    for note in &unchecked {
        eprintln!("COULDN'T CHECK (not a failure; set {STRICT_ENV}=1 to make it one): {note}");
    }
    assert!(
        failures.is_empty(),
        "recorded factories failed re-measurement:\n  {}",
        failures.join("\n  ")
    );
}

// ── Makina's current factory, 0xDB29 ───────────────────────────────

/// The chains `0xDB29` was read on, and its registry there.
const V2_CHAINS: &[u64] = &[1, 8453, 999];
const V2_REGISTRY: Address = address!("2967EF24C780e22FD794c0f6dBA91f4643Fbb447");
/// A fixed Safe address for the prediction check.
const V2_SAFE: Address = address!("00000000000000000000000000000000000A11CE");

async fn probe_v2_with_retry(chain_id: u64) -> Result<(), Fault> {
    match probe_v2(chain_id).await {
        Err(Fault::Unchecked(first)) => {
            eprintln!("chain {chain_id}: no answer ({first}); retrying once in 2s");
            tokio::time::sleep(RETRY_AFTER).await;
            probe_v2(chain_id).await
        }
        other => other,
    }
}

/// `0xDB29` still has code, still points at registry `0x2967…`, whose clone
/// target has code, and Orbit's prediction for salts 0..2 equals what the
/// factory's own free path returns from the Safe — the same salt rule
/// OrbitProvider feeds `createModule`.
async fn probe_v2(chain_id: u64) -> Result<(), Fault> {
    let url = rpc_for(chain_id);
    let parsed: reqwest::Url = url
        .parse()
        .map_err(|e| Fault::Broken(format!("invalid RPC url {url}: {e}")))?;
    let client = alloy::transports::http::reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| Fault::Broken(format!("cannot build the HTTP client: {e}")))?;
    let transport = alloy::transports::http::Http::with_client(client, parsed);
    let provider =
        ProviderBuilder::new().connect_client(alloy::rpc::client::RpcClient::new(transport, false));
    let seen = provider
        .get_chain_id()
        .await
        .map_err(|e| rpc_fault(&e, format!("{url} did not answer eth_chainId ({e})")))?;
    if seen != chain_id {
        return Err(Fault::Broken(format!(
            "{url} is chain {seen}, not chain {chain_id}"
        )));
    }
    let factory = MAKINA_FACTORY_V2;
    let code = provider.get_code_at(factory).await.map_err(|e| {
        rpc_fault(
            &e,
            format!("eth_getCode({factory}) failed on chain {chain_id}: {e}"),
        )
    })?;
    if code.is_empty() {
        return Err(Fault::Broken(format!(
            "Makina's current factory {factory} has NO CODE on chain {chain_id}"
        )));
    }
    let f = IModuleFactory::new(factory, &provider);
    let registry = f.registry().call().await.map_err(|e| {
        call_fault(
            &e,
            format!("chain {chain_id}: 0xDB29 did not answer registry() ({e})"),
        )
    })?;
    if registry != V2_REGISTRY {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: 0xDB29's registry is {registry}, not {V2_REGISTRY}"
        )));
    }
    let implementation = IModuleImplementationRegistry::new(registry, &provider)
        .moduleImplementation()
        .call()
        .await
        .map_err(|e| {
            call_fault(
                &e,
                format!("chain {chain_id}: registry {registry} did not answer moduleImplementation() ({e})"),
            )
        })?;
    let impl_code = provider.get_code_at(implementation).await.map_err(|e| {
        rpc_fault(
            &e,
            format!("chain {chain_id}: eth_getCode({implementation}) failed: {e}"),
        )
    })?;
    if impl_code.is_empty() {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: 0xDB29's registry points at {implementation}, which has NO CODE"
        )));
    }
    // The free path is only the measuring tool here (OrbitProvider uses
    // createModule). If Makina closes it, the prediction can't be checked
    // this way: said, not failed.
    let free = f.freeDeployment().call().await.map_err(|e| {
        call_fault(
            &e,
            format!("chain {chain_id}: 0xDB29 did not answer freeDeployment() ({e})"),
        )
    })?;
    if !free {
        eprintln!(
            "chain {chain_id}: 0xDB29 free deployment is off, so its prediction was not simulated"
        );
        return Ok(());
    }
    let source = ModuleSource::OrbitProvider {
        provider: Address::ZERO,
        factory,
    };
    for n in 0u8..3 {
        let salt = orbit_mcp::chain::module_factory::module_salt(n);
        let simulated = f
            .createModuleFree(
                orbit_mcp::chain::module_factory::walled_init(V2_SAFE),
                salt,
                orbit_mcp::onboard::deploy::ORBIT_REFERRAL_KEY,
            )
            .from(V2_SAFE)
            .call()
            .await
            .map_err(|e| {
                call_fault(
                    &e,
                    format!("chain {chain_id}: 0xDB29.createModuleFree (salt {n}) reverted: {e}"),
                )
            })?;
        let predicted = orbit_mcp::chain::module_factory::predict_module_for(
            &source,
            implementation,
            V2_SAFE,
            salt,
        );
        if simulated != predicted {
            return Err(Fault::Broken(format!(
                "chain {chain_id}: 0xDB29 creates {simulated} for salt {n}, Orbit predicts {predicted}"
            )));
        }
    }
    Ok(())
}

#[tokio::test]
async fn makinas_current_factory_still_answers_and_matches_the_prediction() {
    assert_eq!(V2_CHAINS.len(), 3, "non-vacuity");
    let strict = strict_from(std::env::var(STRICT_ENV).ok().as_deref());
    let mut faults = Vec::new();
    for chain_id in V2_CHAINS {
        if let Err(e) = probe_v2_with_retry(*chain_id).await {
            faults.push(e);
        }
    }
    let (failures, unchecked) = sort_faults(faults, strict);
    for note in &unchecked {
        eprintln!("COULDN'T CHECK (not a failure; set {STRICT_ENV}=1 to make it one): {note}");
    }
    assert!(
        failures.is_empty(),
        "Makina's current factory failed re-measurement:\n  {}",
        failures.join("\n  ")
    );
}

// ── The reachability policy, pinned without a network ─────────────────────

#[test]
fn a_rate_limited_endpoint_is_unchecked_not_broken() {
    let e = alloy::transports::TransportErrorKind::http_error(
        429,
        "25/second request limit reached".into(),
    );
    assert!(matches!(rpc_fault(&e, "x".into()), Fault::Unchecked(_)));
}

#[test]
fn a_rate_limit_sent_as_a_json_rpc_error_is_unchecked() {
    let e: alloy::transports::TransportError =
        alloy::transports::RpcError::ErrorResp(alloy::rpc::json_rpc::ErrorPayload {
            code: 429,
            message: "Too Many Requests".into(),
            data: None,
        });
    assert!(matches!(rpc_fault(&e, "x".into()), Fault::Unchecked(_)));
}

#[test]
fn a_revert_is_broken_never_unchecked() {
    let e: alloy::transports::TransportError =
        alloy::transports::RpcError::ErrorResp(alloy::rpc::json_rpc::ErrorPayload {
            code: 3,
            message: "execution reverted".into(),
            data: None,
        });
    assert!(matches!(rpc_fault(&e, "x".into()), Fault::Broken(_)));
}

#[test]
fn regular_ci_prints_unchecked_and_fails_only_on_broken() {
    let (failures, unchecked) = sort_faults(
        vec![
            Fault::Unchecked("base unreachable".into()),
            Fault::Broken("chain 1 mismatch".into()),
        ],
        false,
    );
    assert_eq!(failures, vec!["chain 1 mismatch".to_string()]);
    assert_eq!(unchecked, vec!["base unreachable".to_string()]);
}

#[test]
fn strict_mode_fails_on_unchecked_too() {
    let (failures, unchecked) =
        sort_faults(vec![Fault::Unchecked("base unreachable".into())], true);
    assert_eq!(failures, vec!["base unreachable".to_string()]);
    assert!(unchecked.is_empty());
}

#[test]
fn strict_mode_reads_the_env_value() {
    assert!(strict_from(Some("1")));
    assert!(strict_from(Some("true")));
    assert!(!strict_from(Some("0")));
    assert!(!strict_from(Some("")));
    assert!(!strict_from(None));
}

/// Orbit's provider (`ORBIT_PROVIDERS`, 0xDC9B…bFFDe on 1, 8453 and 999), read the way the route
/// reads it: code there, that code's keccak256 is the chain's pinned hash (so a missing or different
/// build always fails), `FACTORY()` is 0xDB29, and Makina's AccessManager lets it call
/// `createModule`.
/// Not deployed or not yet authorised is said, and fails only with
/// `ORBIT_REQUIRE_ORBIT_PROVIDER=1` (set it once a chain is to be switched
/// on); a provider wired to another factory always fails; a read that
/// doesn't answer is "couldn't check" (strict fails it).
const REQUIRE_PROVIDER_ENV: &str = "ORBIT_REQUIRE_ORBIT_PROVIDER";

async fn probe_orbit_provider(chain_id: u64, require: bool) -> Result<String, Fault> {
    use orbit_mcp::chain::module_factory as mf;
    let provider = mf::orbit_provider_for_chain(chain_id)
        .ok_or_else(|| Fault::Broken(format!("chain {chain_id} has no ORBIT_PROVIDERS row")))?;
    let url = rpc_for(chain_id);
    let reader = orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(&url), "guard")
        .map_err(|e| Fault::Broken(format!("cannot build a provider for {url}: {e}")))?;
    let seen = reader
        .get_chain_id()
        .await
        .map_err(|e| rpc_fault(&e, format!("{url} did not answer eth_chainId ({e})")))?;
    if seen != chain_id {
        return Err(Fault::Broken(format!(
            "{url} is chain {seen}, not chain {chain_id}"
        )));
    }
    // The code part, read directly: no code or another build is always a failure.
    let pinned = mf::orbit_provider_code_hash_for_chain(chain_id).ok_or_else(|| {
        Fault::Broken(format!(
            "chain {chain_id} has no ORBIT_PROVIDER_CODE_HASHES row"
        ))
    })?;
    let code = reader
        .get_code_at(provider)
        .await
        .map_err(|e| rpc_fault(&e, format!("{url} did not answer eth_getCode ({e})")))?;
    if code.is_empty() {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: no code at {provider}"
        )));
    }
    let hash = alloy::primitives::keccak256(&code);
    if hash != pinned {
        return Err(Fault::Broken(format!(
            "chain {chain_id}: code at {provider} hashes to {hash}, pinned {pinned}"
        )));
    }
    let source = ModuleSource::OrbitProvider {
        provider,
        factory: MAKINA_FACTORY_V2,
    };
    match mf::read_creation_route_for(&reader, chain_id, &source, None).await {
        mf::CreationRoute::Free => Ok(format!(
            "chain {chain_id}: {provider} code hash pinned, FACTORY() = 0xDB29, canCall(createModule) = (true, 0)"
        )),
        mf::CreationRoute::ProviderClosed(why)
            if why == mf::PROVIDER_WRONG_FACTORY
                || why == mf::PROVIDER_NOT_PINNED
                || why == mf::PROVIDER_NOT_ON_NETWORK =>
        {
            Err(Fault::Broken(format!(
                "chain {chain_id}: {provider}: {why}"
            )))
        }
        mf::CreationRoute::ProviderClosed(why) if require => Err(Fault::Broken(format!(
            "chain {chain_id}: {provider}: {why}"
        ))),
        mf::CreationRoute::ProviderClosed(why) => Ok(format!(
            "chain {chain_id}: {provider} code hash pinned; {why} (not required yet)"
        )),
        mf::CreationRoute::Unasked(why) => Err(Fault::Unchecked(format!(
            "chain {chain_id}: {provider} could not be read: {why}"
        ))),
        other => Err(Fault::Broken(format!(
            "chain {chain_id}: {provider}: unexpected route {other:?}"
        ))),
    }
}

#[tokio::test]
async fn orbit_provider_is_where_orbit_expects_it() {
    assert_eq!(V2_CHAINS.len(), 3, "non-vacuity");
    let strict = strict_from(std::env::var(STRICT_ENV).ok().as_deref());
    let require = strict_from(std::env::var(REQUIRE_PROVIDER_ENV).ok().as_deref());
    let mut faults = Vec::new();
    for chain_id in V2_CHAINS {
        let first = probe_orbit_provider(*chain_id, require).await;
        let result = match first {
            Err(Fault::Unchecked(why)) => {
                eprintln!("{why}; retrying once in 2s");
                tokio::time::sleep(RETRY_AFTER).await;
                probe_orbit_provider(*chain_id, require).await
            }
            other => other,
        };
        match result {
            Ok(note) => eprintln!("ORBIT PROVIDER: {note}"),
            Err(e) => faults.push(e),
        }
    }
    let (failures, unchecked) = sort_faults(faults, strict);
    for note in &unchecked {
        eprintln!("COULDN'T CHECK (not a failure; set {STRICT_ENV}=1 to make it one): {note}");
    }
    assert!(
        failures.is_empty(),
        "Orbit's provider failed re-measurement:\n  {}",
        failures.join("\n  ")
    );
}
