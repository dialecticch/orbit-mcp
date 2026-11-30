//! Every `HELPER_DEFAULTS` seed row must be a contract on its declared chain.
//!
//! A codeless helper address otherwise surfaces deep in composition as weiroll's `Only one return
//! value permitted (static)`, naming no address, key or chain. The compose-time
//! `helper_addresses_have_code` check catches it per composition; this guard catches it per commit,
//! for every seed row on every seeded chain.
//!
//! This test gates and never skips: a missing or failing RPC is a loud failure, not an `#[ignore]`
//! or early `return`. Endpoints default to public RPC for each seeded chain and can be overridden
//! with `HELPER_GUARD_RPC_<CHAIN_ID>` (e.g. `HELPER_GUARD_RPC_8453`).

use alloy::providers::{Provider, ProviderBuilder};

/// Public default endpoints for the chains the seed table declares. A chain
/// missing here fails the test (add the endpoint when adding the chain — the
/// guard must never silently not-cover a seeded chain).
fn default_rpc(chain_id: u64) -> Option<&'static str> {
    match chain_id {
        1 => Some("https://ethereum-rpc.publicnode.com"),
        8453 => Some("https://mainnet.base.org"),
        42161 => Some("https://arb1.arbitrum.io/rpc"),
        _ => None,
    }
}

fn rpc_for(chain_id: u64) -> String {
    if let Ok(url) = std::env::var(format!("HELPER_GUARD_RPC_{chain_id}")) {
        return url;
    }
    match default_rpc(chain_id) {
        Some(url) => url.to_string(),
        None => panic!(
            "HELPER_DEFAULTS seeds chain {chain_id} but this guard has no RPC endpoint for it — \
             add a default (or set HELPER_GUARD_RPC_{chain_id}). The guard must cover every \
             seeded chain; skipping one is how a codeless address ships."
        ),
    }
}

/// Bounded retries shared by every per-row RPC check in this guard. Public
/// endpoints hiccup — a dropped connection or a timeout can simply be
/// retried — but a real answer (no code, a revert) will not change across
/// attempts. Exhaustion still FAILS: an unreachable RPC means the property
/// is unverified, and unverified gates.
async fn with_retries<T, Fut>(mut attempt: impl FnMut() -> Fut) -> Result<T, String>
where
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut last = String::new();
    for try_num in 0..4u32 {
        if try_num > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(2u64 << try_num)).await;
        }
        match attempt().await {
            Ok(v) => return Ok(v),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// One eth_getCode, retried via `with_retries` above.
async fn code_len(url: &str, addr: alloy::primitives::Address) -> Result<usize, String> {
    let parsed = url
        .parse()
        .map_err(|e| format!("invalid RPC url {url}: {e}"))?;
    let provider = ProviderBuilder::new().connect_http(parsed);
    with_retries(|| async {
        match tokio::time::timeout(
            std::time::Duration::from_secs(15),
            provider.get_code_at(addr),
        )
        .await
        {
            Ok(Ok(code)) => Ok(code.len()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("request timed out after 15s".into()),
        }
    })
    .await
}

#[tokio::test]
async fn helper_defaults_have_code_on_their_declared_chain() {
    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for (chain_id, key, value) in orbit_mcp::compose::HELPER_DEFAULTS {
        let addr: alloy::primitives::Address = value
            .parse()
            .unwrap_or_else(|e| panic!("HELPER_DEFAULTS ({chain_id}, {key}) = {value}: {e}"));
        let url = rpc_for(*chain_id);
        match code_len(&url, addr).await {
            Ok(0) => failures.push(format!(
                "({chain_id}, {key}) = {value} has NO CODE on chain {chain_id} — \
                 a composition seeded with it calls a codeless address"
            )),
            Ok(_) => checked += 1,
            Err(e) => failures.push(format!(
                "({chain_id}, {key}) = {value}: RPC {url} did not answer ({e}) — \
                 the property is UNVERIFIED, and unverified gates; fix the endpoint or set \
                 HELPER_GUARD_RPC_{chain_id}"
            )),
        }
    }
    // The scan set must be non-empty: an emptied table passing vacuously is the
    // exact failure mode this guard exists to prevent.
    assert!(
        checked > 0 || !failures.is_empty(),
        "HELPER_DEFAULTS is empty — the guard scanned nothing"
    );
    assert!(
        failures.is_empty(),
        "helper seed rows failed the code check:\n  {}",
        failures.join("\n  ")
    );
}

alloy::sol! {
    function eq(uint256 a, uint256 b) external pure returns (bool);
}

/// One `eq(1,1)` call against a `caliber_helper_address` seed, retried via
/// the same `with_retries` bounded backoff `code_len` uses above — a dropped
/// or timed-out public RPC request can be retried, a revert cannot.
async fn eq_answer(url: &str, addr: alloy::primitives::Address) -> Result<bool, String> {
    use alloy::{
        network::TransactionBuilder, primitives::U256, rpc::types::TransactionRequest,
        sol_types::SolCall,
    };
    let parsed = url
        .parse()
        .map_err(|e| format!("invalid RPC url {url}: {e}"))?;
    let provider = ProviderBuilder::new().connect_http(parsed);
    let tx = TransactionRequest::default().with_to(addr).with_input(
        eqCall {
            a: U256::from(1),
            b: U256::from(1),
        }
        .abi_encode(),
    );
    with_retries(|| async {
        match tokio::time::timeout(
            std::time::Duration::from_secs(15),
            provider.call(tx.clone()),
        )
        .await
        {
            Ok(Ok(raw)) => {
                eqCall::abi_decode_returns(&raw).map_err(|e| format!("eq(1,1) decode failed: {e}"))
            }
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("request timed out after 15s".into()),
        }
    })
    .await
}

/// Having code is not enough: every `caliber_helper_address` seed must answer the call position
/// templates make on it (`eq`, `addressEq`, `extractElementFromStaticTuple`). Gates like the code
/// check above and reuses the same bounded-retry loop.
#[tokio::test]
async fn caliber_helper_seeds_answer_eq() {
    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for (chain_id, _, value) in orbit_mcp::compose::HELPER_DEFAULTS
        .iter()
        .filter(|(_, k, _)| *k == "caliber_helper_address")
    {
        let addr: alloy::primitives::Address = value.parse().unwrap_or_else(|e| {
            panic!("HELPER_DEFAULTS ({chain_id}, caliber_helper_address) = {value}: {e}")
        });
        let url = rpc_for(*chain_id);
        match eq_answer(&url, addr).await {
            Ok(true) => checked += 1,
            Ok(false) => failures.push(format!(
                "({chain_id}) {value}: eq(1,1) answered false, not true"
            )),
            Err(e) => failures.push(format!(
                "({chain_id}) {value}: eq(1,1) did not answer ({e}) — the property is \
                 UNVERIFIED, and unverified gates; fix the endpoint or set \
                 HELPER_GUARD_RPC_{chain_id}"
            )),
        }
    }
    assert!(
        checked > 0 || !failures.is_empty(),
        "no caliber_helper_address seed was scanned"
    );
    assert!(
        failures.is_empty(),
        "caliber helper seeds that do not answer eq(1,1):\n  {}",
        failures.join("\n  ")
    );
}
