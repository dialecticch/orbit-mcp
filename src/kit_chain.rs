//! Verified network profiles and complete new-Safe deployment support.
//! Existing-Safe profiles do not imply factory, payment, or package support.

/// A verified chain identity with independently gated capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KitChain {
    /// Config key under `[rpc_urls]` / `[safes.*.chain]`. `"mainnet"` not
    /// `"ethereum"` — alloy-chains and Orbit's starter config agree.
    pub key: &'static str,
    pub chain_id: u64,
    pub native_symbol: &'static str,
    /// Extra config spellings that canonicalize to [`Self::key`].
    pub aliases: &'static [&'static str],
    /// Measured publicnode URL, or `None` if Orbit has not measured one.
    pub public_rpc: Option<&'static str>,
    /// Safe tx-service slug on `api.safe.global`. `mainnet`/`ethereum` 404;
    /// only `eth` answers for chain 1.
    pub tx_service_slug: Option<&'static str>,
    /// Independently supported Safe web-app routing prefix.
    pub safe_app_prefix: Option<&'static str>,
    /// x402 `network` NAME the curator has agreed. `None` is a refusal to
    /// invent (`ethereum` vs `mainnet`). Catalog mint stays Base-only until
    /// the curator adds another string.
    pub x402_network: Option<&'static str>,
}

/// The x402 `network` name agreed for a chain key — the one KitChain field
/// makinax's neutral `ChainProfile` does not carry (x402 is out of scope for
/// a neutral library; see spec 4.3). `None` is a refusal to invent
/// (`ethereum` vs `mainnet`); catalog mint stays Base-only until the curator
/// adds another string.
fn x402_network_for(key: &str) -> Option<&'static str> {
    match key {
        "base" => Some("base"),
        _ => None,
    }
}

/// Orbit-side public endpoint overrides of makinax's `chains::KNOWN`. The
/// official HyperEVM endpoint is rate-limited and serves the latest block only,
/// so block-pinned reads fail; PublicNode serves them. Fresh installs get this;
/// existing configs are not rewritten.
///
/// Base lists PublicNode first and `mainnet.base.org` (25 requests a second) as
/// the final fallback. The provider's fallback asks every entry, a present
/// receipt wins, and either side's refusal is a "cannot answer", never an
/// answer. Comparisons with this list ignore order. Keyless `base.drpc.org` is
/// no longer listed; existing configs that list it keep it, and
/// [`is_public_default`] still knows it as one of Orbit's free endpoints.
///
/// Primary first, then fallbacks, in the order they are written to
/// `[rpc_urls]`.
fn public_rpc_override(key: &str) -> Option<&'static [&'static str]> {
    match key {
        // Hyperliquid's own endpoint as fallback, for ranges PublicNode is missing.
        "hyperevm" => Some(&[
            "https://hyperliquid-rpc.publicnode.com",
            "https://rpc.hyperliquid.xyz/evm",
        ]),
        "base" => Some(&[
            "https://base-rpc.publicnode.com",
            "https://mainnet.base.org",
        ]),
        _ => None,
    }
}

/// A connection known to serve a network's older activity where Orbit's free
/// list may not (`hyperliquid-rpc.publicnode.com` is missing some HyperEVM
/// blocks that Hyperliquid's own endpoint serves). Named in a remedy only;
/// never configured by itself.
pub fn history_rpc_hint(chain: &str) -> Option<&'static str> {
    match canonicalize(chain).as_str() {
        "hyperevm" => Some("https://rpc.hyperliquid.xyz/evm"),
        _ => None,
    }
}

/// Orbit-side Safe web-app prefix overrides of makinax's `chains::KNOWN`, the
/// same pattern as [`public_rpc_override`]. makinax names HyperEVM `hyper`,
/// which the Safe app does not open; the working prefix is `hyper-evm`. The
/// tx-service slug `hyper` is correct.
fn safe_app_prefix_override(key: &str) -> Option<&'static str> {
    match key {
        "hyperevm" => Some("hyper-evm"),
        _ => None,
    }
}

/// Whether Orbit's free endpoint list for `chain` serves past logs. No free
/// list does (Ethereum PublicNode refuses them as archive requests), so a
/// private connection is the fix everywhere.
pub fn public_list_reads_past_activity(chain: &str) -> bool {
    let _ = canonicalize(chain);
    false
}

/// Build a [`KitChain`] row from makinax's generic [`makinax::ext::chains::ChainProfile`],
/// adding only the product-only x402 field. Every other field's DATA lives in
/// exactly one place (makinax's `chains::KNOWN`), so this table and that one
/// can never drift apart.
fn from_profile(p: &makinax::ext::chains::ChainProfile) -> KitChain {
    KitChain {
        key: p.key,
        chain_id: p.chain_id,
        native_symbol: p.native_symbol,
        aliases: p.aliases,
        public_rpc: public_rpc_override(p.key)
            .and_then(|l| l.first().copied())
            .or(p.public_rpc),
        tx_service_slug: p.tx_service_slug,
        safe_app_prefix: safe_app_prefix_override(p.key).or(p.safe_app_prefix),
        x402_network: x402_network_for(p.key),
    }
}

/// The deployment-supported keys — Orbit's default working-kit plan.
/// Other chains `makinax::ext::chains::KNOWN` verifies can support new Safes only
/// with an explicit package and owner-submission plan (see
/// [`EXISTING_SAFE_NETWORKS`]).
const DEPLOY_SUPPORTED_KEYS: &[&str] = &["mainnet", "base"];

/// The remaining known keys: existing-Safe recognition only. No factory,
/// payment or package support is implied.
const EXISTING_SAFE_KEYS: &[&str] = &["optimism", "hyperevm", "robinhood"];

/// Networks with a default working-kit plan. Other measured networks can
/// support new Safes with an explicit package and owner-submission plan.
///
/// Filtered from `makinax::ext::chains::KNOWN` at first use rather than
/// re-authored here: the generic identity data (key, chain id, RPC, Safe
/// tx-service slug, Safe app prefix) has exactly one source of truth.
pub static SUPPORTED: std::sync::LazyLock<Vec<KitChain>> = std::sync::LazyLock::new(|| {
    makinax::ext::chains::KNOWN
        .iter()
        .filter(|p| DEPLOY_SUPPORTED_KEYS.contains(&p.key))
        .map(from_profile)
        .collect()
});

/// Additional network profiles outside the default Quick Setup bundle.
/// A measured factory and explicit package/submission plan can enable setup;
/// its permissionless route is checked on the execution RPC at runtime.
///
/// Same sourcing as [`SUPPORTED`]: filtered from `makinax::ext::chains::KNOWN`,
/// not a second copy of the row data.
pub static EXISTING_SAFE_NETWORKS: std::sync::LazyLock<Vec<KitChain>> =
    std::sync::LazyLock::new(|| {
        makinax::ext::chains::KNOWN
            .iter()
            .filter(|p| EXISTING_SAFE_KEYS.contains(&p.key))
            .map(from_profile)
            .collect()
    });

/// [`network_by_key`] by EIP-155 id: every network Orbit knows, HyperEVM included. For a name, a
/// link or a setting of a network. Whether a new Safe can be set up there is another question
/// ([`new_setup_availability`]).
pub fn network_by_id(chain_id: u64) -> Option<&'static KitChain> {
    SUPPORTED
        .iter()
        .chain(EXISTING_SAFE_NETWORKS.iter())
        .find(|c| c.chain_id == chain_id)
}

/// Network recognition does not grant new-Safe deployment capability.
/// Canonicalization is delegated to makinax; the "which enriched row" search
/// is this product's own (it must return a [`KitChain`], which carries the
/// x402 field makinax's `ChainProfile` does not).
pub fn network_by_key(raw: &str) -> Option<&'static KitChain> {
    let key = makinax::ext::chains::canonicalize(raw);
    SUPPORTED
        .iter()
        .chain(EXISTING_SAFE_NETWORKS.iter())
        .find(|c| c.key == key)
}

pub fn proposer_settings_url(chain: &str, safe: alloy::primitives::Address) -> Option<String> {
    if safe.is_zero() {
        return None;
    }
    let target = safe_app_target(chain, safe)?;
    Some(format!(
        "https://app.safe.global/settings/setup?safe={target}"
    ))
}

/// The `<prefix>:<checksummed Safe>` a Safe app link opens, from THIS
/// table's prefix (with [`safe_app_prefix_override`] applied). Every Safe app
/// URL Orbit builds goes through here; none calls makinax's builders, which
/// would carry its unoverridden prefix.
fn safe_app_target(chain: &str, safe: alloy::primitives::Address) -> Option<String> {
    if safe.is_zero() {
        return None;
    }
    let prefix = network_by_key(chain)?.safe_app_prefix?;
    Some(format!("{prefix}:{}", safe.to_checksum(None)))
}

/// Verified Safe queue route; Transaction Builder is reached through New
/// Transaction. Same route as makinax's, built from this table's prefix.
pub fn safe_queue_url(chain: &str, safe: alloy::primitives::Address) -> Option<String> {
    let target = safe_app_target(chain, safe)?;
    Some(format!(
        "https://app.safe.global/transactions/queue?safe={target}"
    ))
}

/// Safe's supported app route and published Transaction Builder manifest.
/// Same route as makinax's, built from this table's prefix.
pub fn safe_builder_url(chain: &str, safe: alloy::primitives::Address) -> Option<String> {
    let target = safe_app_target(chain, safe)?;
    Some(format!(
        "https://app.safe.global/apps/open?safe={target}&appUrl=https%3A%2F%2Fapps-portal.safe.global%2Ftx-builder"
    ))
}

/// A block explorer's contract page. Delegated to makinax for the same
/// reason as [`safe_queue_url`].
pub fn contract_url(chain: &str, address: alloy::primitives::Address) -> Option<String> {
    makinax::ext::chains::contract_url(chain, address)
}

/// Networks that left the setup surfaces: no new
/// setup, add-chain or quote. Existing configured Safes on them stay readable
/// in Manage; their config is never deleted.
pub const RETIRED_FROM_SETUP: [&str; 2] = ["optimism", "robinhood"];

pub fn network_capabilities() -> Vec<serde_json::Value> {
    SUPPORTED.iter().chain(EXISTING_SAFE_NETWORKS.iter()).map(|c| {
        // A retired row stays so an existing Safe on it resolves its Manage
        // scope; every setup surface filters on `setup_retired`.
        let retired = RETIRED_FROM_SETUP.contains(&c.key);
        let quick_setup = new_safe_support(c.key).is_ok();
        let explicit_plan = quick_setup && crate::onboard::setup_plan::default_for_chain(c.key).is_none();
        serde_json::json!({
            "chain": c.key,
            "chain_id": c.chain_id,
            "native_symbol": c.native_symbol,
            "environment": "mainnet",
            "existing_safe_config": !retired,
            "new_setup_available": !retired,
            "coming_soon": false,
            "setup_retired": retired,
            "existing_safe_manage": true,
            "quick_setup": quick_setup,
            "initial_setup_available": !retired && quick_setup && initial_setup_availability(c.key).is_ok(),
            "initial_setup_note": initial_setup_availability(c.key).err(),
            "requires_setup_plan": explicit_plan,
            "proposal_transports": if c.tx_service_slug.is_some() { vec!["safe_service", "owner_export"] } else { vec!["owner_export"] },
            "setup_requirements": if explicit_plan { Some(explicit_setup_next(c.key)) } else { None },
            "x402_network": c.x402_network,
            "safe_app_prefix": c.safe_app_prefix,
            "note": match new_setup_availability(c.key) {
                Err(reason) => reason,
                Ok(()) if explicit_plan => "Create a Safe with explicitly selected signed packages, approved in the owner's Safe app. Factory availability is checked on your network connection before deployment; feed credentials and package access are verified separately.".to_owned(),
                Ok(()) if quick_setup => "New-Safe setup remains subject to live prerequisites and owner signatures.".to_owned(),
                Ok(()) => not_available_yet_note(c.key),
            },
        })
    }).collect()
}

/// The owner's sentence for a network Orbit knows but can't set up. The owner page prints it.
pub(crate) fn not_available_yet_note(chain: &str) -> String {
    format!(
        "Setup isn't available on {} yet. Choose another network, or ask your agent which ones you can add now.",
        display_name(chain)
    )
}

/// Static deployment support, not permission to send. A selected plan and
/// the executor's live factory read are still required before any deployment.
pub fn new_safe_support(raw: &str) -> Result<&'static KitChain, String> {
    new_setup_availability(raw)?;
    let network = network_by_key(raw).ok_or_else(|| format!(
        "chain `{raw}` has no verified network profile; Orbit will not guess its deployment contracts"
    ))?;
    crate::chain::module_factory::refuse_unmeasured_factory(network.chain_id)?;
    Ok(network)
}

pub fn explicit_setup_next(chain: &str) -> String {
    // The sentence follows the chain: the route defaults to safe_service where
    // a Safe Transaction Service is verified; only the packages are explicit.
    let transport = if network_by_key(chain).is_some_and(|c| c.tx_service_slug.is_some()) {
        "proposal_transport may be omitted: it defaults to safe_service (the owner's Safe app queue; this chain's Safe Transaction Service is verified), and owner_export stays the fallback"
    } else {
        "the route is owner_export (no verified Safe Transaction Service on this chain)"
    };
    format!(
        "For `{chain}`, choose signed packages with a matching chain section; {transport}. Pass setup_plan with package_ids to record_quick_setup_inputs. Register a curator credential privately if catalog or selected feed access requires it; credentials from another Safe do not establish this Safe's entitlement. The owner reviews and approves the setup batch in their Safe app. The runtime checks the factory on the configured network connection before creating a Safe."
    )
}

/// Temporary product boundary: an Orbit's first setup runs where package access is
/// billed. Other networks join through Manage → Add chain afterwards.
pub const INITIAL_SETUP_CHAINS: [&str; 1] = ["base"];

/// The name a person reads for a chain key.
pub fn display_name(raw: &str) -> String {
    match canonicalize(raw).as_str() {
        "mainnet" => "Ethereum".to_string(),
        "base" => "Base".to_string(),
        "hyperevm" => "HyperEVM".to_string(),
        "optimism" => "Optimism".to_string(),
        "robinhood" => "Robinhood Chain".to_string(),
        other => other.to_string(),
    }
}

/// Whether a FRESH Orbit may start on this chain. Resumed setups and add-chain
/// requests are not subject to it; the callers decide which request is fresh.
pub fn initial_setup_availability(raw: &str) -> Result<(), String> {
    let chain = canonicalize(raw);
    if INITIAL_SETUP_CHAINS.contains(&chain.as_str()) {
        return Ok(());
    }
    let initial = INITIAL_SETUP_CHAINS
        .iter()
        .map(|c| display_name(c))
        .collect::<Vec<_>>()
        .join(" or ");
    Err(format!(
        "{} can be added after onboarding. Initial setup runs on {initial}.",
        display_name(&chain)
    ))
}

/// Product availability applies only to creating a setup/connection. Recognition,
/// existing Safe reads, balances and governed execution continue unchanged.
pub fn new_setup_availability(raw: &str) -> Result<(), String> {
    let chain = canonicalize(raw);
    if RETIRED_FROM_SETUP.contains(&chain.as_str()) {
        return Err(format!(
            "{} is not available in this release: no new setup, add-chain or quote. Existing Safes on it remain readable in Manage.",
            display_name(&chain)
        ));
    }
    Ok(())
}

/// Canonical config key (`ethereum` → `mainnet`), lowercased. Unknown
/// names are lowercased only — [`refuse_unsupported`] is the allowlist.
///
/// Delegated to makinax: canonicalization needs the FULL known-chain table
/// (identity data only), never this product's deployment-support split, so
/// there is nothing root-specific left to compute here.
pub fn canonicalize(raw: &str) -> String {
    makinax::ext::chains::canonicalize(raw)
}

/// The row for a config key or alias, only if it is in the default setup: HyperEVM is not, although
/// a Safe can be set up there. For a name, a link or a setting use [`network_by_key`].
/// Filtered to [`SUPPORTED`] on purpose — see [`network_by_key`] for
/// existing-Safe recognition over the full known set.
pub fn default_setup_by_key(raw: &str) -> Option<&'static KitChain> {
    let key = makinax::ext::chains::canonicalize(raw);
    SUPPORTED.iter().find(|c| c.key == key)
}

/// [`default_setup_by_key`] by EIP-155 id. For anything else use [`network_by_id`].
pub fn default_setup_by_id(chain_id: u64) -> Option<&'static KitChain> {
    SUPPORTED.iter().find(|c| c.chain_id == chain_id)
}

/// Config keys in table order, for refusals that must name the allowlist.
pub fn supported_keys() -> Vec<&'static str> {
    SUPPORTED.iter().map(|c| c.key).collect()
}

/// Refuse unavailable deployment rather than inferring it from default bundles.
pub fn refuse_unsupported(raw: &str) -> Result<&'static KitChain, String> {
    new_safe_support(raw)
}

/// Publicnode URL for a known chain, if measured. Delegated to makinax for
/// the same reason as [`canonicalize`], except for [`public_rpc_override`].
/// The primary of [`public_rpcs_for`].
pub fn public_rpc_for(chain: &str) -> Option<&'static str> {
    public_rpcs_for(chain).first().copied()
}

/// The ordered public endpoint list for a known chain (primary first), as
/// a fresh public profile writes it to `[rpc_urls]`. Empty if unmeasured.
pub fn public_rpcs_for(chain: &str) -> Vec<&'static str> {
    match public_rpc_override(&canonicalize(chain)) {
        Some(list) => list.to_vec(),
        None => makinax::ext::chains::public_rpc_for(chain)
            .into_iter()
            .collect(),
    }
}

/// The order Orbit asks its built-in reference connections in, for confirming
/// facts and forking trial runs: the same endpoints as [`public_rpcs_for`], but
/// led by the one that takes bursts. On Base, `mainnet.base.org` answers a burst
/// with HTTP 429 ("25/second request limit reached"), so it goes last, as the
/// final fallback, and PublicNode goes first.
pub fn reference_rpcs_for(chain: &str) -> Vec<&'static str> {
    let mut list = public_rpcs_for(chain);
    if let Some(first) = reference_lead(&canonicalize(chain))
        && let Some(at) = list.iter().position(|u| *u == first)
    {
        let lead = list.remove(at);
        list.insert(0, lead);
    }
    if let Some(final_one) = reference_last(&canonicalize(chain))
        && let Some(at) = list.iter().position(|u| *u == final_one)
    {
        let tail = list.remove(at);
        list.push(tail);
    }
    list
}

/// The built-in endpoint asked last in [`reference_rpcs_for`]: one that
/// documents a per-second limit a trial run's burst goes past.
fn reference_last(key: &str) -> Option<&'static str> {
    match key {
        "base" => Some("https://mainnet.base.org"),
        _ => None,
    }
}

/// The built-in endpoint that leads [`reference_rpcs_for`]. It keeps the
/// reference order fixed whatever the default list becomes (as does
/// [`reference_last`]).
fn reference_lead(key: &str) -> Option<&'static str> {
    match key {
        "base" => Some("https://base-rpc.publicnode.com"),
        _ => None,
    }
}

/// Free public endpoints Orbit listed by default before and no longer does.
/// They are still Orbit's public defaults for [`is_public_default`]: a
/// config that kept one did not make it the owner's own connection.
const RETIRED_PUBLIC_DEFAULTS: &[&str] = &[
    // Keyless; answers 429 to every read.
    "https://base.drpc.org",
];

/// Whether `url` is one of Orbit's free public default connections (on any
/// known chain, now or formerly listed), as opposed to one the user configured.
/// Compared without case and without a trailing slash; a URL with a path, key
/// or port of its own is the user's.
pub fn is_public_default(url: &str) -> bool {
    let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    let url = norm(url);
    #[cfg(test)]
    if PUBLIC_FOR_TESTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .any(|u| norm(u) == url)
    {
        return true;
    }
    makinax::ext::chains::KNOWN
        .iter()
        .flat_map(|c| public_rpcs_for(c.key))
        .chain(RETIRED_PUBLIC_DEFAULTS.iter().copied())
        .any(|u| norm(u) == url)
}

/// Test-only: URLs treated as Orbit's public defaults (local stubs).
#[cfg(test)]
pub(crate) static PUBLIC_FOR_TESTS: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

/// Agreed x402 `network` string, or `None` (do not invent).
pub fn x402_network_name(chain_id: u64) -> Option<&'static str> {
    default_setup_by_id(chain_id).and_then(|c| c.x402_network)
}

/// Safe tx-service slug for a chain id, from the full known set — whether
/// Safe runs a transaction service for a chain has nothing to do with
/// whether this product deploys there, and an existing Safe on HyperEVM
/// needs to propose exactly like one on Base. Delegated to makinax for the
/// same reason as [`canonicalize`].
pub fn tx_service_slug(chain_id: u64) -> Option<&'static str> {
    makinax::ext::chains::tx_service_slug(chain_id)
}

#[cfg(test)]
mod tests {
    /// Fresh installs use PublicNode for HyperEVM.
    /// The official endpoint is rate-limited and serves the latest block only,
    /// so block-pinned reads fail there.
    #[test]
    fn hyperevm_public_endpoint_is_publicnode() {
        const PUBLICNODE: &str = "https://hyperliquid-rpc.publicnode.com";
        for spelling in ["hyperevm", "HypeEVM", "hyperliquid"] {
            assert_eq!(
                super::public_rpc_for(spelling),
                Some(PUBLICNODE),
                "{spelling}"
            );
            assert_eq!(
                super::network_by_key(spelling).and_then(|c| c.public_rpc),
                Some(PUBLICNODE),
                "{spelling}"
            );
        }
        assert_eq!(
            crate::onboard::rpc_choice::public_rpc_for("hyperevm"),
            Some(PUBLICNODE)
        );
        // Every other network keeps makinax's measured endpoint.
        for key in ["mainnet", "optimism", "robinhood"] {
            assert_eq!(
                super::public_rpc_for(key),
                makinax::ext::chains::public_rpc_for(key),
                "{key}"
            );
        }
    }

    /// The reference order is the same list, PublicNode first on Base;
    /// every other chain keeps the public order.
    #[test]
    fn reference_order_leads_with_publicnode_on_base_and_adds_nothing() {
        assert_eq!(
            super::reference_rpcs_for("base"),
            vec![
                "https://base-rpc.publicnode.com",
                "https://mainnet.base.org"
            ],
            "PS-T: the 25/s endpoint is the final fallback"
        );
        for key in ["base", "mainnet", "hyperevm", "optimism"] {
            let mut a = super::reference_rpcs_for(key);
            let mut b = super::public_rpcs_for(key);
            a.sort();
            b.sort();
            assert_eq!(a, b, "{key}");
        }
        assert_eq!(
            super::reference_rpcs_for("mainnet"),
            super::public_rpcs_for("mainnet")
        );
    }

    /// The public Base default leads with PublicNode and keeps the 25/s
    /// `mainnet.base.org` last. Order matters: the first is the primary.
    #[test]
    fn base_public_default_is_an_ordered_list_led_by_a_receipt_reader() {
        let list = super::public_rpcs_for("base");
        assert_eq!(
            list,
            vec![
                "https://base-rpc.publicnode.com",
                "https://mainnet.base.org"
            ],
            "PS-T: the 25/s endpoint is the final fallback"
        );
        assert_eq!(super::public_rpc_for("base"), Some(list[0]));
        assert_eq!(
            super::network_by_key("base").and_then(|c| c.public_rpc),
            Some(list[0])
        );
        assert_eq!(
            crate::onboard::rpc_choice::public_rpc_for("base"),
            Some(list[0])
        );
        // Single-endpoint chains still read as a one-entry list.
        assert_eq!(
            super::public_rpcs_for("mainnet"),
            vec![makinax::ext::chains::public_rpc_for("mainnet").unwrap()]
        );
        assert!(super::public_rpcs_for("unmeasured").is_empty());
    }

    /// The watchdog example writes the same ordered Base list.
    #[test]
    fn the_watchdog_example_writes_the_public_base_list() {
        let example = include_str!("../packaging/watchdog.example.toml");
        let line = format!(
            "base = [{}]",
            super::public_rpcs_for("base")
                .iter()
                .map(|u| format!("\"{u}\""))
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(example.lines().any(|l| l.trim() == line), "{line}");
    }

    #[test]
    fn initial_setup_is_limited_to_the_billed_network_and_capabilities_say_so() {
        assert!(super::initial_setup_availability("base").is_ok());
        for chain in ["mainnet", "ethereum", "hyperevm"] {
            let why = super::initial_setup_availability(chain).unwrap_err();
            assert!(why.contains("can be added after onboarding"), "{why}");
            assert!(why.contains("Initial setup runs on Base"), "{why}");
        }
        assert!(
            super::initial_setup_availability("mainnet")
                .unwrap_err()
                .starts_with("Ethereum ")
        );
        let rows = super::network_capabilities();
        for row in &rows {
            let chain = row["chain"].as_str().unwrap();
            let available = row["initial_setup_available"] == true;
            assert_eq!(
                available,
                super::INITIAL_SETUP_CHAINS.contains(&chain)
                    && row["coming_soon"] == false
                    && row["quick_setup"] == true,
                "{chain}"
            );
            assert_eq!(
                row["initial_setup_note"].is_null(),
                super::initial_setup_availability(chain).is_ok(),
                "{chain}"
            );
        }
        assert_eq!(
            rows.iter()
                .filter(|r| r["initial_setup_available"] == true)
                .count(),
            1
        );
    }

    #[test]
    fn builder_link_is_scoped_and_only_emitted_for_supported_safe_apps() {
        let safe = "0x0000000000000000000000000000000000000033"
            .parse()
            .unwrap();
        let link = super::safe_builder_url("base", safe).unwrap();
        assert!(link.starts_with("https://app.safe.global/apps/open?safe=base:"));
        assert!(link.contains("appUrl=https%3A%2F%2Fapps-portal.safe.global%2Ftx-builder"));
        assert!(super::safe_builder_url("base", alloy::primitives::Address::ZERO).is_none());
        assert!(super::safe_builder_url("not-a-chain", safe).is_none());
    }

    use super::*;

    #[test]
    fn retired_networks_stay_recognized_for_existing_safes_but_leave_every_setup_surface() {
        for chain in RETIRED_FROM_SETUP {
            assert!(
                network_by_key(chain).is_some(),
                "{chain} config still parses"
            );
            let why = new_setup_availability(chain).unwrap_err();
            assert!(why.contains("not available in this release"), "{why}");
            let row = network_capabilities()
                .into_iter()
                .find(|n| n["chain"] == chain)
                .expect("an existing Safe on a retired chain still resolves its row");
            assert_eq!(row["setup_retired"], true, "{chain}");
            assert_eq!(row["existing_safe_manage"], true, "{chain}");
            for offered in [
                "new_setup_available",
                "existing_safe_config",
                "quick_setup",
                "initial_setup_available",
                "coming_soon",
            ] {
                assert_eq!(row[offered], false, "{chain} {offered}");
            }
            assert_eq!(
                row["note"], why,
                "{chain} row carries the refusal, not a promise"
            );
        }
        assert!(public_rpc_for("optimism").is_some());
        for chain in ["mainnet", "base", "hyperevm"] {
            assert!(new_setup_availability(chain).is_ok());
        }
    }

    /// Every known network is found by its id, and nothing else is.
    #[test]
    fn a_known_network_is_found_by_id() {
        for p in makinax::ext::chains::KNOWN {
            assert_eq!(
                network_by_id(p.chain_id).map(|c| c.key),
                network_by_key(p.key).map(|c| c.key),
                "{}",
                p.key
            );
        }
        assert_eq!(network_by_id(999).map(|c| c.key), Some("hyperevm"));
        assert!(network_by_id(42161).is_none());
    }

    #[test]
    fn only_base_and_mainnet_are_supported() {
        assert!(default_setup_by_key("base").is_some());
        assert!(default_setup_by_key("mainnet").is_some());
        assert_eq!(
            default_setup_by_key("ethereum").map(|c| c.key),
            Some("mainnet")
        );
        assert_eq!(canonicalize("ethereum"), "mainnet");
        assert_eq!(canonicalize("OPTimism"), "optimism");
        assert!(default_setup_by_key("optimism").is_none());
        assert!(default_setup_by_key("arbitrum").is_none());
        assert!(default_setup_by_id(10).is_none());
        assert!(default_setup_by_id(42161).is_none());
        assert_eq!(supported_keys(), vec!["mainnet", "base"]);
    }

    #[test]
    fn an_unsupported_chain_is_refused_by_name() {
        let e = refuse_unsupported("arbitrum").unwrap_err();
        assert!(e.contains("arbitrum"), "{e}");
        assert!(e.contains("will not guess"), "{e}");
    }

    #[test]
    fn existing_safe_networks_do_not_enable_deployment_or_payments() {
        for (key, id) in [("optimism", 10), ("robinhood", 4663)] {
            assert_eq!(network_by_key(key).map(|c| c.chain_id), Some(id));
            assert!(public_rpc_for(key).is_some());
            assert!(refuse_unsupported(key).is_err());
            assert_eq!(x402_network_name(id), None);
        }
        assert_eq!(
            network_by_key("robinhood-chain").map(|c| c.chain_id),
            Some(4663)
        );
        assert!(network_by_key("robinhood-testnet").is_none());
        assert_eq!(canonicalize("HypeEVM"), "hyperevm");
    }

    #[test]
    fn hyper_deployment_support_requires_an_explicit_plan_not_base_defaults() {
        assert_eq!(new_safe_support("hyperliquid").unwrap().chain_id, 999);
        assert!(crate::onboard::setup_plan::default_for_chain("hyperevm").is_none());
        let capability = network_capabilities()
            .into_iter()
            .find(|n| n["chain"] == "hyperevm")
            .unwrap();
        assert_eq!(capability["quick_setup"], true);
        assert_eq!(capability["requires_setup_plan"], true);
        // HyperEVM's Safe Transaction Service is verified (slug `hyper`), so
        // safe_service is offered beside owner_export.
        assert_eq!(
            capability["proposal_transports"],
            serde_json::json!(["safe_service", "owner_export"])
        );
        assert!(
            capability["setup_requirements"]
                .as_str()
                .unwrap()
                .contains("configured network connection")
        );
        assert_eq!(tx_service_slug(999), Some("hyper"));
        assert_eq!(x402_network_name(999), None);
        assert!(
            new_safe_support("optimism")
                .unwrap_err()
                .contains("not available in this release")
        );
        assert!(new_safe_support("robinhood").is_err());
    }

    #[test]
    fn x402_network_is_agreed_for_base_only() {
        assert_eq!(x402_network_name(8453), Some("base"));
        assert_eq!(x402_network_name(1), None);
        assert_eq!(x402_network_name(10), None);
    }

    #[test]
    fn every_supported_chain_has_the_measured_tables() {
        for c in SUPPORTED.iter() {
            assert!(
                c.public_rpc.is_some(),
                "{} needs a measured public RPC before it can onboard",
                c.key
            );
            assert!(
                c.tx_service_slug.is_some(),
                "{} needs a measured tx-service slug (mainnet is `eth`, not `mainnet`)",
                c.key
            );
            assert!(
                crate::chain::module_factory::measured_factory_for_chain(c.chain_id).is_some(),
                "{} has no measured module factory",
                c.key
            );
            assert!(
                crate::chain::assets::usdc_for(c.chain_id).is_some(),
                "{} has no CCTP USDC row",
                c.key
            );
            assert!(
                crate::weth::weth_for(c.chain_id).is_some(),
                "{} has no canonical WETH row",
                c.key
            );
        }
    }

    /// Every HyperEVM Safe app link opens with `hyper-evm:`, the
    /// prefix the Safe app accepts; the tx-service slug stays `hyper`.
    #[test]
    fn hyperevm_safe_app_links_use_the_hyper_evm_prefix() {
        let safe: alloy::primitives::Address = "0x00000000000000000000000000000000000000a1"
            .parse()
            .unwrap();
        let checksummed = safe.to_checksum(None);
        let owner_export = safe_builder_url("hyperevm", safe).unwrap();
        assert!(
            owner_export.starts_with("https://app.safe.global/apps/open?safe=hyper-evm:"),
            "{owner_export}"
        );
        assert!(owner_export.contains(&format!("hyper-evm:{checksummed}&appUrl=")));
        assert_eq!(
            safe_queue_url("hyperliquid", safe).unwrap(),
            format!("https://app.safe.global/transactions/queue?safe=hyper-evm:{checksummed}")
        );
        assert_eq!(
            proposer_settings_url("hyperevm", safe).unwrap(),
            format!("https://app.safe.global/settings/setup?safe=hyper-evm:{checksummed}")
        );
        assert_eq!(
            network_by_key("hyperevm").unwrap().safe_app_prefix,
            Some("hyper-evm")
        );
        assert_eq!(
            tx_service_slug(999),
            Some("hyper"),
            "the service slug is not the app prefix"
        );
        // The other chains keep makinax's prefixes and its exact routes.
        for chain in ["mainnet", "base"] {
            assert_eq!(
                safe_builder_url(chain, safe),
                makinax::ext::chains::safe_builder_url(chain, safe)
            );
            assert_eq!(
                safe_queue_url(chain, safe),
                makinax::ext::chains::safe_queue_url(chain, safe)
            );
        }
        assert_eq!(
            safe_builder_url("hyperevm", alloy::primitives::Address::ZERO),
            None
        );
    }

    #[test]
    fn tx_service_slugs_match_the_measured_ones() {
        assert_eq!(tx_service_slug(1), Some("eth"));
        assert_eq!(tx_service_slug(8453), Some("base"));
        assert_eq!(tx_service_slug(137), None);
    }
}

/// The public Base list relies on the provider's fallback. A PublicNode receipt
/// refusal (HTTP 403, archive) must never decide the answer when another
/// endpoint in the list has the receipt, in either order, and alone it must
/// read as "could not read", never as "no receipt".
#[cfg(test)]
mod public_base_fallback {
    use alloy::primitives::B256;
    use alloy::providers::Provider;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Clone, Copy)]
    enum Reply {
        /// PublicNode's receipt refusal (HTTP 403).
        Archive403,
        Receipt,
        Null,
    }

    const HASH: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";

    fn receipt_json() -> serde_json::Value {
        serde_json::json!({
            "transactionHash": HASH,
            "transactionIndex": "0x0",
            "blockHash": "0x2222222222222222222222222222222222222222222222222222222222222222",
            "blockNumber": "0x10",
            "from": "0x0000000000000000000000000000000000000001",
            "to": "0x0000000000000000000000000000000000000002",
            "cumulativeGasUsed": "0x5208",
            "gasUsed": "0x5208",
            "effectiveGasPrice": "0x1",
            "contractAddress": null,
            "logs": [],
            "logsBloom": format!("0x{}", "0".repeat(512)),
            "status": "0x1",
            "type": "0x2"
        })
    }

    /// A one-behaviour JSON-RPC endpoint on loopback.
    async fn endpoint(reply: Reply) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    loop {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        // Read headers, then the declared body.
                        let body = loop {
                            let n = match sock.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => n,
                            };
                            buf.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&buf).to_string();
                            if let Some(end) = text.find("\r\n\r\n") {
                                let len = text[..end]
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        k.eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())?
                                    })
                                    .unwrap_or(0);
                                if buf.len() >= end + 4 + len {
                                    break buf[end + 4..end + 4 + len].to_vec();
                                }
                            }
                        };
                        let req: serde_json::Value =
                            serde_json::from_slice(&body).unwrap_or_default();
                        let id = req["id"].clone();
                        let (status, out) = match reply {
                            Reply::Archive403 => (
                                "403 Forbidden",
                                serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,
                                    "message":"Archive requests require a personal token. Get one at: https://www.allnodes.com/publicnode"}}),
                            ),
                            Reply::Receipt => (
                                "200 OK",
                                serde_json::json!({"jsonrpc":"2.0","id":id,"result":receipt_json()}),
                            ),
                            Reply::Null => (
                                "200 OK",
                                serde_json::json!({"jsonrpc":"2.0","id":id,"result":null}),
                            ),
                        };
                        let out = out.to_string();
                        let resp = format!(
                            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{out}",
                            out.len()
                        );
                        if sock.write_all(resp.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    async fn read(replies: &[Reply]) -> Result<Option<bool>, String> {
        let mut urls = Vec::new();
        for r in replies {
            urls.push(endpoint(*r).await);
        }
        let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
        provider
            .get_transaction_receipt(HASH.parse::<B256>().unwrap())
            .await
            .map(|r| r.map(|r| r.status()))
            .map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn a_403_receipt_refusal_falls_back_in_either_order() {
        use Reply::*;
        assert_eq!(read(&[Archive403, Receipt]).await, Ok(Some(true)));
        assert_eq!(read(&[Receipt, Archive403]).await, Ok(Some(true)));
        // The primary's honest "not mined yet" still stands against a
        // fallback that refuses.
        assert_eq!(read(&[Null, Archive403]).await, Ok(None));
    }

    #[tokio::test]
    async fn a_lone_403_receipt_refusal_is_could_not_read_never_no_receipt() {
        let err = read(&[Reply::Archive403]).await.unwrap_err();
        assert!(err.contains("403"), "{err}");
        let both = read(&[Reply::Archive403, Reply::Archive403]).await;
        assert!(both.is_err(), "{both:?}");
    }
}

#[cfg(test)]
#[path = "kit_chain_web_prefix_tests.rs"]
mod web_prefix_tests;
