//! Derive `safes.<name>.module` from the Safe instead of asking a human.
//! Verify the full read interface (enabled is not genuine). Confirm, don't
//! auto-adopt: more than one candidate is a refusal that lists them.

use alloy::{
    primitives::{Address, U256},
    providers::{DynProvider, Provider},
};

use crate::chain::module::IMakinaXModule;

alloy::sol! {
    #[allow(missing_docs)]
    #[sol(rpc)]
    interface ISafe {
        function getModulesPaginated(address start, uint256 pageSize)
            external view returns (address[] memory array, address next);
        function isModuleEnabled(address module) external view returns (bool);
    }
}

/// The sentinel Safe uses to start/terminate its module linked list.
const SENTINEL: Address =
    Address::new([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);

/// One enabled module, and what probing it established.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Candidate {
    pub address: String,
    /// Position in the Safe's module list, 1-based — "which slot it occupies".
    pub slot: usize,
    /// Interface reads that answered, named individually. This is the evidence
    /// for the verdict; a reader can see WHAT matched rather than trusting a
    /// boolean.
    pub matched: Vec<String>,
    /// Reads that reverted or returned nothing.
    pub did_not_match: Vec<String>,
    /// Deployed bytecode size. Zero means an EOA or a self-destructed
    /// contract: an address that answers nothing and must never be adopted.
    pub code_bytes: usize,
    /// Every probe answered — this looks like a genuine makinaX module.
    pub verified: bool,
    /// A read got no answer at all (the connection's fault, not the contract's), so `verified:
    /// false` is not a verdict on the address.
    #[serde(skip)]
    pub unread: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Discovery {
    pub safe: String,
    pub chain: String,
    pub enabled_modules: usize,
    pub candidates: Vec<Candidate>,
    /// Set ONLY when exactly one candidate verified. Still a proposal — the
    /// human writes it into the config.
    pub proposed_module: Option<String>,
    /// Deploy block for the proposed module, so `deploy_block` need not be
    /// asked for either. `None` when it could not be established.
    pub proposed_deploy_block: Option<u64>,
    /// What the caller should do, in words. Always present.
    pub verdict: String,
    /// Config lines to paste, when there is an unambiguous answer.
    pub config_snippet: Option<String>,
}

/// How many modules [`enabled_modules`] asks for. That many answered: there may be more.
pub(crate) const MODULE_PAGE: usize = 50;

/// Every module enabled on `safe`, in list order.
pub async fn enabled_modules(provider: &DynProvider, safe: Address) -> crate::Result<Vec<Address>> {
    let s = ISafe::new(safe, provider);
    let page = s
        .getModulesPaginated(SENTINEL, U256::from(MODULE_PAGE))
        .call()
        .await
        .map_err(|e| {
            // The real error: "not a Safe", "RPC down" and a Safe with zero modules
            // are three different cases.
            crate::Error::Rpc(format!(
                "getModulesPaginated on {safe:?}: {e} — is this address a Gnosis Safe on this \
                 chain? (a Safe with no modules enabled answers successfully with an empty list)"
            ))
        })?;
    Ok(page.array)
}

/// An answer that says the call itself reverts (JSON-RPC code 3, or the node's own "revert"
/// words).
///
/// A value on the owner's connection against a reference that says the same read reverts, at
/// the same block, is never an agreement and never lets an action through (the action is
/// refused, fail closed), and it is never recorded as a pause: it is not proof, since a
/// sub-call out of gas inside a reference's Multicall3 batch also looks like a revert. The
/// background check, which lets nothing through, counts it as unverifiable.
pub(crate) fn is_revert_error(e: &alloy::transports::TransportError) -> bool {
    matches!(
        e,
        alloy::transports::RpcError::ErrorResp(p)
            if p.code == 3 || p.message.to_ascii_lowercase().contains("revert")
    )
}

/// [`is_revert_error`] for a contract call's error.
pub(crate) fn is_call_revert(e: &alloy::contract::Error) -> bool {
    matches!(e, alloy::contract::Error::TransportError(t) if is_revert_error(t))
}

/// Probe one address for the makinaX module read interface.
///
/// The reads together are specific: `allowedInstrRoot` is the merkle whitelist,
/// `accountingCurrency` the unit of account, and the two loss caps the on-chain
/// risk bounds. The predicate is that every getter ANSWERS (the selectors exist
/// and return well-formed data), never what the values are: a token or a random
/// Safe module reverts on these selectors, and a zero accountingCurrency is a
/// normal state, so values cannot be an identification gate.
pub async fn probe(provider: &DynProvider, addr: Address) -> Candidate {
    let code = provider.get_code_at(addr).await;
    let mut unread = code.is_err();
    let code_bytes = code.map(|c| c.len()).unwrap_or(0);
    // A revert, or an answer that isn't this getter's, is the contract's own answer.
    let mut no_answer = |e: &alloy::contract::Error| {
        unread |= matches!(e, alloy::contract::Error::TransportError(_)) && !is_call_revert(e);
    };
    let m = IMakinaXModule::new(addr, provider);
    let mut matched = Vec::new();
    let mut did_not_match = Vec::new();

    match m.allowedInstrRoot().call().await {
        Ok(root) => matched.push(format!("allowedInstrRoot() -> {root:?}")),
        Err(e) => {
            no_answer(&e);
            did_not_match.push(format!("allowedInstrRoot(): {e}"))
        }
    }
    match m.accountingCurrency().call().await {
        // Zero is normal ("oracle USD reference"); identification gates on the
        // getter answering, never on its value.
        Ok(c) if c == Address::ZERO => matched
            .push("accountingCurrency() -> address(0) (oracle USD reference — normal)".into()),
        Ok(c) => matched.push(format!("accountingCurrency() -> {}", c.to_checksum(None))),
        Err(e) => {
            no_answer(&e);
            did_not_match.push(format!("accountingCurrency(): {e}"))
        }
    }
    match m.maxPositionIncreaseLossBps().call().await {
        Ok(v) => matched.push(format!("maxPositionIncreaseLossBps() -> {v}")),
        Err(e) => {
            no_answer(&e);
            did_not_match.push(format!("maxPositionIncreaseLossBps(): {e}"))
        }
    }
    match m.maxSwapLossBps().call().await {
        Ok(v) => matched.push(format!("maxSwapLossBps() -> {v}")),
        Err(e) => {
            no_answer(&e);
            did_not_match.push(format!("maxSwapLossBps(): {e}"))
        }
    }

    Candidate {
        address: addr.to_checksum(None),
        slot: 0, // filled by the caller, which knows list order
        // An address with no code cannot be a module however the reads behave.
        verified: did_not_match.is_empty() && code_bytes > 0,
        matched,
        did_not_match,
        code_bytes,
        unread,
    }
}

/// Discover the first block at which `addr` had code, for seeding a proposed
/// config's `deploy_block` line.
///
/// Best-effort: a failure (no archive RPC) yields `None` so the field is left
/// for Orbit to discover later, never a guessed block.
pub async fn deploy_block(provider: &DynProvider, addr: Address) -> Option<u64> {
    find_deploy_block(provider, addr).await.ok()
}

/// Find the block a contract was deployed at via eth_getCode binary search,
/// on ONE endpoint (see [`find_deploy_block_each`] for a configured list).
pub async fn find_deploy_block(
    provider: &crate::chain::RootProvider,
    address: Address,
) -> crate::Result<u64> {
    let head = provider
        .get_block_number()
        .await
        .map_err(|e| crate::Error::Rpc(format!("get_block_number: {}", e)))?;
    let code_at = |block: u64, historical: bool| async move {
        provider
            .get_code_at(address)
            .block_id(block.into())
            .await
            .map(|c| !c.is_empty())
            .map_err(|e| {
                crate::Error::Rpc(format!(
                    "{}get_code_at({}): {}",
                    if historical { "historical " } else { "" },
                    block,
                    e
                ))
            })
    };
    if !code_at(head, false).await? {
        return Err(crate::Error::Rpc(format!(
            "no code at {:?} at head block {}",
            address, head
        )));
    }
    // Historical getCode may be unavailable on a pruned provider; transport
    // failures do not establish that, and the caller preserves the actual cause.
    let (mut lo, mut hi) = (0u64, head);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if code_at(mid, true).await? {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    // An endpoint that answers every block number with the code it has now
    // reports code at block 0. A module is never created at genesis, so block 0
    // means the endpoint does not read past state: not a deploy block.
    if lo == 0 {
        return Err(crate::Error::Rpc(format!(
            "historical get_code_at(0): the endpoint reports code at {:?} at block 0, so it does \
             not read past state (historical state is unavailable on this endpoint)",
            address
        )));
    }
    Ok(lo)
}

/// [`find_deploy_block`] asked of each configured endpoint ON ITS OWN, in the
/// configured order; the first one that establishes the block wins.
///
/// Through a hedged provider the binary search mixes answers: an endpoint that
/// ignores the block number says "code here" for every block and the search lands
/// far below the real deploy block. One endpoint per search keeps every answer
/// from the same node; an endpoint refused by the block-0 rule is skipped. With
/// fewer than two endpoints, `provider` is the endpoint.
pub async fn find_deploy_block_each(
    provider: &crate::chain::RootProvider,
    endpoints: &[String],
    address: Address,
) -> crate::Result<u64> {
    if endpoints.len() < 2 {
        return find_deploy_block(provider, address).await;
    }
    let mut last = None;
    for url in endpoints {
        let Ok(p) = crate::chain::provider_from_endpoints(std::slice::from_ref(url), "rpc_urls")
        else {
            continue;
        };
        match find_deploy_block(&p, address).await {
            Ok(block) => return Ok(block),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| crate::Error::Rpc("no endpoint to ask".into())))
}

/// What several sources, each searched on its own, say about the block a
/// contract was created at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeployAgreement {
    /// At least two sources established a block, and all of them the same.
    Agreed(u64),
    /// Sources established different blocks: one of them misreads past
    /// state, and Orbit can't tell which. Treated as unknown.
    Disagree,
    /// Fewer than two sources established a block.
    Unknown,
}

/// [`find_deploy_block`] on each source on its own, each within `budget`. A
/// historical `eth_getCode` from one endpoint is never enough: a block counts
/// only when two or more sources establish it and none establishes another. A
/// source that can't establish one (no past state, the block-0 rule, no answer
/// in time) is not counted.
pub async fn agreed_deploy_block(
    sources: &[String],
    address: Address,
    budget: std::time::Duration,
) -> DeployAgreement {
    let searches = sources.iter().map(|url| async move {
        let p =
            crate::chain::provider_from_endpoints(std::slice::from_ref(url), "rpc_urls").ok()?;
        tokio::time::timeout(budget, find_deploy_block(&p, address))
            .await
            .ok()?
            .ok()
    });
    let found: Vec<u64> = futures::future::join_all(searches)
        .await
        .into_iter()
        .flatten()
        .collect();
    match found.as_slice() {
        [] | [_] => DeployAgreement::Unknown,
        [first, rest @ ..] if rest.iter().all(|b| b == first) => DeployAgreement::Agreed(*first),
        _ => DeployAgreement::Disagree,
    }
}

/// A candidate module verified DIRECTLY, without requiring enablement.
///
/// A new user's module is not enabled yet, so enumeration finds nothing for
/// them. The module address arrives in the Makina handoff; this verifies it
/// against the read interface and REPORTS enablement instead of requiring it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CandidateVerification {
    pub candidate: Candidate,
    /// Whether `safe` currently has this module enabled. `None` = the read
    /// failed (reported, never guessed). Enabled or not is REPORTED, never a
    /// precondition — do not gate anything on it here.
    pub enabled: Option<bool>,
    /// What the caller should do, in words.
    pub verdict: String,
    /// Config lines to paste when the candidate verified.
    pub config_snippet: Option<String>,
}

/// Verify `module` as a makinaX module for `safe`, enabled or not.
///
/// Read-only by construction: one `probe` (code + four view getters) and one
/// `isModuleEnabled` view read. Never enables anything.
pub async fn verify_candidate(
    provider: &DynProvider,
    safe: Address,
    module: Address,
    chain: &str,
    safe_name: &str,
) -> CandidateVerification {
    let candidate = probe(provider, module).await;
    let enabled = ISafe::new(safe, provider)
        .isModuleEnabled(module)
        .call()
        .await
        .ok();
    let (verdict, snippet) = if candidate.verified {
        let enablement = match enabled {
            Some(true) => "It is ENABLED on this Safe.".to_string(),
            Some(false) => "It is NOT YET ENABLED on this Safe — normal before onboarding: \
                            the single owner batch (`generate_onboarding_batch`) emits the \
                            enableModule call."
                .to_string(),
            None => "Whether it is enabled on this Safe could not be read (RPC) — \
                     unverified, not disabled."
                .to_string(),
        };
        (
            format!(
                "VERIFIED makinaX module: {} answered every interface probe. {enablement}",
                candidate.address
            ),
            Some(format!(
                "[safes.{safe_name}]\nchain = \"{chain}\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
                safe.to_checksum(None),
                candidate.address
            )),
        )
    } else {
        (
            format!(
                "{} did not answer the makinaX read interface — see the evidence lines. \
                 Nothing was adopted.",
                candidate.address
            ),
            None,
        )
    };
    CandidateVerification {
        candidate,
        enabled,
        verdict,
        config_snippet: snippet,
    }
}

/// Discover and VERIFY the makinaX module enabled on `safe`.
pub async fn discover(
    provider: &DynProvider,
    safe: Address,
    chain: &str,
    safe_name: &str,
) -> crate::Result<Discovery> {
    let modules = enabled_modules(provider, safe).await?;
    let mut candidates = Vec::new();
    for (i, m) in modules.iter().enumerate() {
        let mut c = probe(provider, *m).await;
        c.slot = i + 1;
        candidates.push(c);
    }
    let verified: Vec<&Candidate> = candidates.iter().filter(|c| c.verified).collect();

    let (proposed, verdict) = match verified.len() {
        // Zero enabled modules is the normal pre-onboarding state (the owner
        // batch enables the module): the wording must not read as a defect and
        // must say where the address comes from.
        0 if modules.is_empty() => (
            None,
            format!(
                "{} has NO modules enabled — NORMAL before onboarding: enabling the module is \
                 the job of the single owner batch, so a not-yet-enabled module cannot be found \
                 by enumeration. Supply the module address from your Makina handoff — \
                 `orbit-mcp discover-module --safe <safe> --chain <chain> --module <address>` \
                 verifies it without requiring enablement.",
                safe.to_checksum(None)
            ),
        ),
        0 => (
            None,
            format!(
                "{} has {} module(s) enabled, but none answered the makinaX read interface. They \
                 are enabled modules of some other kind. Nothing was adopted.",
                safe.to_checksum(None),
                modules.len()
            ),
        ),
        1 => (
            Some(verified[0]),
            format!(
                "one verified makinaX module: {} (slot {}). It answered every interface probe. \
                 Confirm this is the module you were given, then write it into your config — \
                 Orbit does not adopt it for you.",
                verified[0].address, verified[0].slot
            ),
        ),
        n => (
            None,
            format!(
                "{n} enabled modules answered the makinaX interface. REFUSING to guess which one \
                 governs this Safe — picking one would silently decide what controls the funds. \
                 They are listed above with their slots; ask whoever provisioned the Safe which \
                 is current.",
            ),
        ),
    };

    let proposed_addr = proposed.map(|c| c.address.clone());
    let block = match proposed {
        Some(c) => match c.address.parse::<Address>() {
            Ok(a) => deploy_block(provider, a).await,
            Err(_) => None,
        },
        None => None,
    };
    let snippet = proposed_addr.as_ref().map(|addr| {
        let b = match block {
            Some(b) => format!("deploy_block = {b}\n"),
            // Absent, and SAID so — the field is optional and discovered
            // lazily, so a missing value is not a blocker.
            None => {
                "# deploy_block = …   # could not determine; Orbit will discover it\n".to_string()
            }
        };
        format!(
            "[safes.{safe_name}]\nchain = \"{chain}\"\nsafe = \"{}\"\nmodule = \"{addr}\"\n{b}",
            safe.to_checksum(None)
        )
    });

    Ok(Discovery {
        safe: safe.to_checksum(None),
        chain: chain.to_string(),
        enabled_modules: modules.len(),
        candidates,
        proposed_module: proposed_addr,
        proposed_deploy_block: block,
        verdict,
        config_snippet: snippet,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::providers::ProviderBuilder;
    use alloy::transports::mock::Asserter;

    fn word(hex: &str) -> String {
        format!("0x{:0>64}", hex.trim_start_matches("0x"))
    }

    fn mocked(asserter: Asserter) -> DynProvider {
        ProviderBuilder::new()
            .connect_mocked_client(asserter)
            .erased()
    }

    /// A module that answers everything AND has code is verified, and the
    /// evidence names each read rather than asserting a bare boolean.
    #[tokio::test]
    async fn a_full_interface_match_with_code_verifies() {
        let a = Asserter::new();
        a.push_success(&"0x60016001"); // get_code_at: non-empty
        a.push_success(&word("0xabc")); // allowedInstrRoot
        a.push_success(&word("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913")); // accountingCurrency
        a.push_success(&word("0x64")); // maxPositionIncreaseLossBps
        a.push_success(&word("0x32")); // maxSwapLossBps
        let c = probe(&mocked(a), Address::repeat_byte(0x11)).await;
        assert!(c.verified, "{c:?}");
        assert_eq!(c.matched.len(), 4, "every probe is named: {:?}", c.matched);
        assert!(c.code_bytes > 0);
    }

    /// "A module is enabled" is not "this is a makinaX module". A contract
    /// that answers only the first read must NOT be adopted — that is the
    /// hostile-module case.
    #[tokio::test]
    async fn a_partial_match_is_not_verified() {
        let a = Asserter::new();
        a.push_success(&"0x6001");
        a.push_success(&word("0xabc")); // allowedInstrRoot answers…
        a.push_failure_msg("execution reverted"); // …and nothing else does
        a.push_failure_msg("execution reverted");
        a.push_failure_msg("execution reverted");
        let c = probe(&mocked(a), Address::repeat_byte(0x22)).await;
        assert!(
            !c.verified,
            "a single answering read must not verify: {c:?}"
        );
        assert_eq!(c.did_not_match.len(), 3, "{:?}", c.did_not_match);
    }

    /// A zero accountingCurrency is normal for a Makina-provisioned module, so
    /// identification gates on the getter answering, never on its value.
    #[tokio::test]
    async fn a_zero_accounting_currency_still_verifies() {
        let a = Asserter::new();
        a.push_success(&"0x60016001"); // get_code_at: non-empty
        a.push_success(&word("0xabc")); // allowedInstrRoot
        a.push_success(&word("0x0")); // accountingCurrency: ZERO — normal
        a.push_success(&word("0x64")); // maxPositionIncreaseLossBps
        a.push_success(&word("0x32")); // maxSwapLossBps
        let c = probe(&mocked(a), Address::repeat_byte(0x44)).await;
        assert!(c.verified, "zero accountingCurrency must verify: {c:?}");
        assert_eq!(c.matched.len(), 4, "every probe is named: {:?}", c.matched);
        assert!(c.did_not_match.is_empty(), "{:?}", c.did_not_match);
    }

    /// A module that is not enabled on the Safe still verifies; enablement is
    /// reported, never a precondition.
    ///
    /// Read-only: the mocked transport answers only the queued view reads, so a
    /// state-changing request would fail this test.
    #[tokio::test]
    async fn an_unenabled_module_verifies_and_enablement_is_reported() {
        let a = Asserter::new();
        a.push_success(&"0x60016001"); // probe: get_code_at, non-empty
        a.push_success(&word("0x0")); // allowedInstrRoot (zero = unrooted, fine)
        a.push_success(&word("0x0")); // accountingCurrency: zero — normal
        a.push_success(&word("0x0")); // maxPositionIncreaseLossBps
        a.push_success(&word("0x0")); // maxSwapLossBps
        a.push_success(&word("0x0")); // isModuleEnabled -> false
        let v = verify_candidate(
            &mocked(a),
            Address::repeat_byte(0x0e),
            Address::repeat_byte(0x13),
            "mainnet",
            "my-safe",
        )
        .await;
        assert!(v.candidate.verified, "{v:?}");
        assert_eq!(v.enabled, Some(false), "enablement reported, not required");
        assert!(
            v.verdict.contains("NOT YET ENABLED") && v.verdict.contains("normal"),
            "the verdict must say disabled-is-normal-pre-onboarding: {}",
            v.verdict
        );
        assert!(
            v.config_snippet.is_some(),
            "a verified candidate yields config lines even when not enabled"
        );
    }

    /// Zero enabled modules is the normal pre-onboarding state and says where the
    /// address comes from; modules present but none matching is a different
    /// situation and does not borrow that wording.
    #[tokio::test]
    async fn an_empty_enumeration_reads_as_normal_not_as_a_defect() {
        let a = Asserter::new();
        // getModulesPaginated -> ([], sentinel-ish next): head offset, next, len 0.
        a.push_success(&format!("0x{:0>64}{:0>64}{:0>64}", "40", "0", "0"));
        let d = discover(&mocked(a), Address::repeat_byte(0x0e), "mainnet", "my-safe")
            .await
            .unwrap();
        assert_eq!(d.enabled_modules, 0);
        assert!(
            d.verdict.contains("NORMAL before onboarding") && d.verdict.contains("--module"),
            "empty enumeration must read as pre-onboarding-normal and point at \
             --module: {}",
            d.verdict
        );
        assert!(
            !d.verdict.contains("none answered"),
            "must not borrow the has-modules-but-none-match wording"
        );
    }

    /// Modules enabled but none is a makinaX module: distinct from "no modules
    /// enabled" and from "the address you gave is not a makinaX module".
    #[tokio::test]
    async fn a_foreign_module_enumeration_says_none_matched_not_no_modules() {
        let a = Asserter::new();
        // getModulesPaginated -> ([one module], next): head, next, len 1, addr.
        a.push_success(&format!(
            "0x{:0>64}{:0>64}{:0>64}{:0>64}",
            "40", "0", "1", "cccccccccccccccccccccccccccccccccccccccc"
        ));
        // probe of that module: code present, every getter reverts.
        a.push_success(&"0x6001");
        a.push_failure_msg("execution reverted");
        a.push_failure_msg("execution reverted");
        a.push_failure_msg("execution reverted");
        a.push_failure_msg("execution reverted");
        let d = discover(&mocked(a), Address::repeat_byte(0x0e), "mainnet", "my-safe")
            .await
            .unwrap();
        assert_eq!(d.enabled_modules, 1);
        assert!(
            d.verdict
                .contains("none answered the makinaX read interface"),
            "{}",
            d.verdict
        );
        assert!(
            !d.verdict.contains("NORMAL before onboarding"),
            "must not borrow the empty-enumeration wording: {}",
            d.verdict
        );
    }

    /// A supplied candidate that does not answer the interface gets its own
    /// wording, and nothing is adopted.
    #[tokio::test]
    async fn a_non_makinax_candidate_gets_its_own_refusal_wording() {
        let a = Asserter::new();
        a.push_success(&"0x6001"); // probe: code present
        a.push_failure_msg("execution reverted"); // every getter reverts
        a.push_failure_msg("execution reverted");
        a.push_failure_msg("execution reverted");
        a.push_failure_msg("execution reverted");
        a.push_success(&word("0x0")); // isModuleEnabled -> false
        let v = verify_candidate(
            &mocked(a),
            Address::repeat_byte(0x0e),
            Address::repeat_byte(0x22),
            "mainnet",
            "my-safe",
        )
        .await;
        assert!(!v.candidate.verified);
        assert!(
            v.verdict
                .contains("did not answer the makinaX read interface")
                && v.verdict.contains("Nothing was adopted"),
            "{}",
            v.verdict
        );
        assert!(v.config_snippet.is_none(), "nothing to paste for a refusal");
    }

    /// An address with no code cannot be a module however the reads behave —
    /// a mocked RPC will happily answer for an EOA.
    #[tokio::test]
    async fn an_address_with_no_code_never_verifies() {
        let a = Asserter::new();
        a.push_success(&"0x"); // no code
        a.push_success(&word("0xabc"));
        a.push_success(&word("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"));
        a.push_success(&word("0x64"));
        a.push_success(&word("0x32"));
        let c = probe(&mocked(a), Address::repeat_byte(0x33)).await;
        assert!(!c.verified, "no code, so not a module: {c:?}");
        assert_eq!(c.code_bytes, 0);
    }
}
