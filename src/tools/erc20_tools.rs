//! Optional user-reviewed token/recipient permissions; no runtime cap is invented.
use super::{Service, json_pretty};
use crate::erc20_allowlist::{self as allow, Erc20AllowlistEntry};
use alloy::{primitives::Address, providers::Provider};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AllowlistArgs {
    pub chain: String,
    /// Configured Safe name; required for multiple Safes on a chain.
    pub safe: Option<String>,
    /// Exact Safe address returned by the read; required once a Safe exists.
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_safe: Option<Address>,
    /// Exact revision returned by the read; required once a Safe exists.
    pub expected_revision: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveAllowlistArgs {
    pub chain: String,
    /// Configured Safe name; required for multiple Safes on a chain.
    pub safe: Option<String>,
    /// Exact Safe address returned by the read; required once a Safe exists.
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_safe: Option<Address>,
    /// Exact revision returned by the read; required once a Safe exists.
    pub expected_revision: Option<String>,
    pub entries: Vec<Erc20AllowlistEntry>,
}
pub(super) use crate::settings_consent::DRAFT_LOCK as LOCK;
fn error(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}
alloy::sol! { #[sol(rpc)] interface TokenProbe { function balanceOf(address account) external view returns(uint256); } }
impl Service {
    #[cfg(feature = "write")]
    async fn exclude_skipped_erc20_setup_package(
        &self,
        chain: &str,
        guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), McpError> {
        let settings = self.settings();
        let Some(mut plan) =
            crate::onboard::setup_plan::resolve(&settings.state_dir(), chain).map_err(error)?
        else {
            return Ok(());
        };
        if !plan
            .package_ids
            .iter()
            .any(|id| id == "dialectic/erc20-transfers")
        {
            return Ok(());
        }
        // Manage cancellation preserves existing authority. Only unfinished
        // onboarding amends selection, using its existing full guard path.
        let candidates: Vec<_> = settings
            .machines
            .values()
            .filter(|c| c.chain == chain)
            .collect();
        if candidates.len() != 1 || candidates[0].rootfile.is_some() {
            return Ok(());
        }
        plan.package_ids
            .retain(|id| id != "dialectic/erc20-transfers");
        self.select_setup_packages_locked(
            super::package_selection_tools::SelectSetupPackagesArgs {
                setup_scope: Some(
                    crate::onboard::setup_scope::for_configured(
                        &settings,
                        chain,
                        settings
                            .machines
                            .iter()
                            .find(|(_, c)| c.chain == chain)
                            .map(|(n, _)| n.as_str())
                            .ok_or_else(|| error("Unknown setup Safe"))?,
                    )
                    .map_err(error)?,
                ),
                chain: chain.into(),
                package_ids: plan.package_ids,
            },
            guard,
        )
        .await?;
        Ok(())
    }
    async fn allowlist_status(
        &self,
        chain: &str,
        requested: Option<&str>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let scope = super::feature_scope::resolve(&settings, chain, requested)?;
        let chain = scope.chain.as_str();
        let draft_origin = scope.draft_origin(&settings.state_dir(), "erc20-allowlist-drafts")?;
        let draft = scope.allowlist_draft(&settings.state_dir())?;
        let mut active = serde_json::json!({"status":"unknown","reason":"No observed Safe root"});
        let mut package_installed = false;
        let mut composition_supported = false;
        if let Some(name) = &scope.safe {
            let cfg = &settings.machines[name];
            let installed = self.inner.packages.list(name).map_err(error)?;
            let package = installed
                .iter()
                .find(|p| p.package_id == "dialectic/erc20-transfers");
            package_installed = package.is_some();
            composition_supported = package.is_some_and(|p| {
                crate::chain::chain_id_for(chain).is_some_and(|id| {
                    crate::packages::erc20_binding_selected(&p.manifest, id, None, true)
                        .unwrap_or(false)
                })
            });
            let providers = self.providers();
            if let Ok(provider) = providers.get(chain)
                && let Ok(Some(root)) =
                    tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        if crate::chain::read_cache::chain_id(&provider).await.ok()
                            != crate::chain::chain_id_for(chain)
                        {
                            return None;
                        }
                        crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                            .await
                            .ok()
                    })
                    .await
            {
                let libs = self.libraries();
                active = if root.is_zero() {
                    serde_json::json!({"status":"permission_absent","reason":"Safe has no active instruction root","permissions":[]})
                } else {
                    let live = format!("{root:?}");
                    #[cfg(feature = "write")]
                    let stale = self.live_root_is_reviewed(name, &live).await;
                    #[cfg(not(feature = "write"))]
                    let stale = false;
                    let mut observed = super::gas_health::active_erc20_permission(
                        libs.get(name),
                        Some(&live),
                        stale,
                    );
                    // Only this package's positions are editable here. Other
                    // fixed transfers (including payment rails) must not appear
                    // removable when composition will preserve them.
                    if let Some(stored) = crate::compose::load_caliber_for_root(
                        &settings.state_dir(),
                        name,
                        &format!("{root:?}"),
                    ) {
                        let (editable, other): (Vec<_>, Vec<_>) = observed["permissions"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .partition(|p| {
                                p["action"]
                                    .as_str()
                                    .and_then(|a| libs.get(name)?.get(a).ok())
                                    .is_some_and(|a| {
                                        stored.doc.positions.iter().any(|position| {
                                            position.position_id
                                                == a.instruction.position_id.to_string()
                                                && position.source
                                                    == "package:dialectic/erc20-transfers"
                                        })
                                    })
                            });
                        observed["permissions"] = serde_json::json!(editable);
                        observed["other_package_permissions"] = serde_json::json!(other);
                    } else {
                        observed = serde_json::json!({"status":"unknown","reason":"Active root has no stored permission provenance","permissions":[]});
                    }
                    observed
                };
            }
        }
        let entries: Vec<Erc20AllowlistEntry> = active["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                Some(Erc20AllowlistEntry {
                    token_address: v["token_address"].as_str()?.into(),
                    recipient: v["recipient"].as_str()?.into(),
                })
            })
            .collect();
        let diff = allow::diff(&entries, &draft.entries).map_err(error)?;
        // Tokens by symbol: the picker offers Orbit's known tokens;
        // every token in the list is named by its symbol where it can be read.
        let chain_id = crate::chain::chain_id_for(chain).unwrap_or(0);
        let known_tokens: Vec<_> = allow::known_tokens(chain_id)
            .into_iter()
            .map(|(a, s)| serde_json::json!({"token_address":a.to_checksum(None),"symbol":s}))
            .collect();
        let mut token_symbols = serde_json::Map::new();
        let mut token_symbol_sources = serde_json::Map::new();
        let mut token_lookalikes = serde_json::Map::new();
        let listed: std::collections::BTreeSet<Address> = entries
            .iter()
            .chain(draft.entries.iter())
            .filter_map(|e| e.token_address.parse().ok())
            .collect();
        for (token, name) in self.token_names(chain, listed).await {
            let key = token.to_checksum(None);
            token_symbol_sources.insert(key.clone(), name.source().into());
            if let Some(known) = name.lookalike_of {
                token_lookalikes.insert(key.clone(), known.into());
            }
            token_symbols.insert(key, name.symbol.into());
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({"chain":chain,"draft_origin":draft_origin,"scope":scope,"safe":scope.safe,"safe_address":scope.safe_address,"package_status":if scope.safe.is_none() {"unknown"} else if package_installed {"installed"} else {"not_installed"},"package_installed":package_installed,"composition_supported":composition_supported,"draft":if scope.draft_editable {Some(&draft)} else {None},"confirmed":scope.draft_editable && allow::require_confirmed(&draft,chain).is_ok(),"active":active,"diff":if scope.draft_editable {Some(&diff)} else {None},"amount_policy":"operator_selected_repeatable","known_tokens":known_tokens,"token_symbols":token_symbols,"token_symbol_sources":token_symbol_sources,"token_lookalikes":token_lookalikes,"approval":self.settings_approval(crate::settings_consent::Kind::TokenTransfers,chain,scope.safe.as_deref(),scope.safe_address),"next":format!("{} Optional: skip instead. Amounts are operator-selected and repeatable, not capped. Pending edits do not alter active permissions.",crate::settings_consent::READ_NEXT)}),
        ))]))
    }
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TokenInfoArgs {
    pub chain: String,
    /// The token contract address to check.
    pub token_address: String,
}
/// Plain ASCII punctuation real token symbols use (`PT-sUSDE-27NOV2025`,
/// `USD0++`, `stETH.e`): marks that cannot form markup, a quote break-out or
/// an escape on their own. Deliberately excludes `< > & " ' \`` and
/// whitespace.
const SYMBOL_PUNCTUATION: &[u8] = b"-._+";

/// A symbol an owner can read: plain ASCII letters, digits and
/// [`SYMBOL_PUNCTUATION`] only, no longer than a shown token name
/// (`NAME_MAX_CHARS`, reused rather than inventing a second limit). This
/// refuses markup, whitespace inside the symbol, control/invisible
/// characters and any non-ASCII lookalike letter, because every byte must be
/// ASCII alphanumeric or in the punctuation allowlist.
fn readable_symbol(symbol: &str) -> Option<String> {
    let s = symbol.trim();
    (!s.is_empty()
        && s.len() <= NAME_MAX_CHARS
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || SYMBOL_PUNCTUATION.contains(&b)))
    .then(|| s.to_string())
}
/// Listed tokens whose symbol is not plain ASCII, each pinned by ADDRESS on its
/// chain, with the symbol shown and the plain aliases it also answers to. Only that
/// address ever carries the symbol or an alias; any other contract calling itself so
/// is not named (non-ASCII) or is a lookalike (ASCII alias).
const LISTED_ALIASES: &[(u64, &str, &str, &[&str])] = &[(
    999,
    "0xB8CE59FC3717ada4C02eaDF9682A9e934F625ebb",
    "USD₮0",
    &["USDT0"],
)];

/// The listed symbol and aliases of exactly this token, if pinned.
pub(crate) fn listed_alias(
    chain_id: u64,
    token: Address,
) -> Option<(&'static str, &'static [&'static str])> {
    LISTED_ALIASES
        .iter()
        .find(|(id, a, _, _)| *id == chain_id && a.parse::<Address>().ok() == Some(token))
        .map(|(_, _, shown, aliases)| (*shown, *aliases))
}

/// Every listed name on a chain a contract elsewhere may not use.
fn listed_names(chain_id: u64) -> impl Iterator<Item = &'static str> {
    LISTED_ALIASES
        .iter()
        .filter(move |(id, ..)| *id == chain_id)
        .flat_map(|(_, _, shown, aliases)| std::iter::once(*shown).chain(aliases.iter().copied()))
}

alloy::sol! {
    #[sol(rpc)]
    interface IERC20Name {
        function name() external view returns (string memory);
    }
}

/// The longest token name shown to an owner, in characters.
const NAME_MAX_CHARS: usize = 40;

/// Unicode format (Cf) characters, which render as nothing (soft hyphen,
/// bidi overrides, zero-width, tags…), plus the Hangul fillers, which are
/// letters that render blank.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}'
        | '\u{890}'..='\u{891}' | '\u{8E2}' | '\u{180E}' | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{110BD}' | '\u{110CD}'
        | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}'
        | '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}')
}

/// A token's own `name()` made safe to show an owner. It is
/// on-chain data from an arbitrary contract, so markup (`<…>`) and invisible
/// characters are removed, control characters become spaces, spacing is
/// collapsed and the length is capped. None unless what is left reads as
/// words: a visible letter in it and nothing that looks like an address or a
/// hash (`0x` and hex, or a run of 32 or more hex characters).
#[cfg_attr(not(feature = "write"), allow(dead_code))]
fn readable_name(name: &str) -> Option<String> {
    let mut plain = String::new();
    let mut in_tag = false;
    for c in name.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if in_tag || invisible(c) => {}
            c if c.is_control() => plain.push(' '),
            c => plain.push(c),
        }
    }
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = plain.to_ascii_lowercase();
    let looks_like_address = lower.match_indices("0x").any(|(i, _)| {
        lower[i + 2..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .count()
            >= 4
    });
    let longest_hex_run = plain
        .split(|c: char| !c.is_ascii_hexdigit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    if !plain.chars().any(char::is_alphabetic) || looks_like_address || longest_hex_run >= 32 {
        return None;
    }
    Some(if plain.chars().count() > NAME_MAX_CHARS {
        let cut: String = plain.chars().take(NAME_MAX_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        plain
    })
}

/// The plain names of the tokens on Orbit's own list, by symbol. A contract
/// elsewhere may not call itself by one of these.
const KNOWN_NAMES: &[(&str, &str)] = &[("USDC", "USD Coin"), ("WETH", "Wrapped Ether")];

/// A self-reported name that is, or contains, the symbol or plain name of a
/// token Orbit knows on that network.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
fn borrows_a_known_name(chain_id: u64, name: &str) -> bool {
    let name = name.to_lowercase();
    allow::known_tokens(chain_id)
        .into_iter()
        .any(|(_, symbol)| {
            name.contains(&symbol.to_lowercase())
                || KNOWN_NAMES
                    .iter()
                    .any(|(s, known)| *s == symbol && name.contains(&known.to_lowercase()))
        })
}

/// Names already read, per (chain id, token): Orbit's list, or a `name()`
/// that answered. A token's name does not change.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
static DISPLAY_NAMES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(u64, Address), String>>,
> = std::sync::LazyLock::new(Default::default);

/// How long a token with no name (a lookalike, or a symbol that cannot be
/// read) is not read again, so polls do not re-read it every time.
const UNNAMED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg_attr(not(feature = "write"), allow(dead_code))]
static UNNAMED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(u64, Address), std::time::Instant>>,
> = std::sync::LazyLock::new(Default::default);

/// A token's name as the owner reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TokenName {
    pub symbol: String,
    /// From Orbit's own list; otherwise the contract said so itself.
    pub from_orbit: bool,
    /// The contract calls itself by the symbol of a token Orbit knows at
    /// another address: "Not the USDC Orbit knows".
    pub lookalike_of: Option<&'static str>,
}

impl TokenName {
    fn source(&self) -> &'static str {
        if self.from_orbit { "orbit" } else { "contract" }
    }
    fn note(&self) -> Option<String> {
        self.lookalike_of.map(|known| {
            format!(
                "Not the {known} Orbit knows. This contract calls itself {known}; check its address before allowing transfers."
            )
        })
    }
}

/// The name a contract gives itself, flagged when it borrows the symbol of a
/// token Orbit knows on the network (at another address, or Orbit's list
/// would have answered).
fn contract_name(chain_id: u64, symbol: &str) -> Option<TokenName> {
    let symbol = readable_symbol(symbol)?;
    // A listed alias (`USDT0`) at any other address is a lookalike.
    let lookalike_of = allow::known_tokens(chain_id)
        .into_iter()
        .map(|(_, known)| known)
        .chain(listed_names(chain_id))
        .find(|known| known.eq_ignore_ascii_case(&symbol));
    Some(TokenName {
        symbol,
        from_orbit: false,
        lookalike_of,
    })
}

impl Service {
    /// The name of a token: Orbit's own list first, else the contract's
    /// `symbol()` within 5 s. None when it could not be read.
    pub(crate) async fn token_name(&self, chain: &str, token: Address) -> Option<TokenName> {
        let id = crate::chain::chain_id_for(chain)?;
        if let Some((_, symbol)) = allow::known_tokens(id)
            .into_iter()
            .find(|(a, _)| *a == token)
        {
            return Some(TokenName {
                symbol: symbol.to_string(),
                from_orbit: true,
                lookalike_of: None,
            });
        }
        if let Some((shown, _)) = listed_alias(id, token) {
            return Some(TokenName {
                symbol: shown.to_string(),
                from_orbit: true,
                lookalike_of: None,
            });
        }
        let providers = self.providers();
        let provider = providers.get(chain).ok()?;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if crate::chain::read_cache::chain_id(&provider).await.ok()? != id {
                return None;
            }
            if provider.get_code_at(token).await.ok()?.is_empty() {
                return None;
            }
            let symbol = crate::chain::module::IERC20::new(token, &provider)
                .symbol()
                .call()
                .await
                .ok()?;
            contract_name(id, &symbol)
        })
        .await
        .ok()
        .flatten()
    }

    /// Every listed token's name, read together (each within its own 5 s).
    pub(crate) async fn token_names(
        &self,
        chain: &str,
        tokens: impl IntoIterator<Item = Address>,
    ) -> std::collections::BTreeMap<Address, TokenName> {
        let tokens: Vec<Address> = tokens.into_iter().collect();
        let names =
            futures::future::join_all(tokens.iter().map(|t| self.token_name(chain, *t))).await;
        tokens
            .into_iter()
            .zip(names)
            .filter_map(|(t, n)| Some((t, n?)))
            .collect()
    }

    /// The name an owner reads for a token:
    /// - Orbit's own list (curated), as its symbol;
    /// - else the contract's `name()`, within 5 s, made safe to show, but
    ///   only when its `symbol()` reads plainly and borrows nothing Orbit
    ///   knows, and the name itself borrows no known token's symbol or name;
    /// - else that plain symbol;
    /// - nothing for a lookalike or an unreadable symbol: the page shows a
    ///   short address form. That answer is kept for a minute.
    ///
    /// A name is cached for the process only when Orbit's list or `name()`
    /// answered; a symbol shown because `name()` failed is read again.
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    pub(crate) async fn token_display_name(&self, chain: &str, token: Address) -> Option<String> {
        let id = crate::chain::chain_id_for(chain)?;
        let key = (id, token);
        if let Some(n) = DISPLAY_NAMES.lock().ok()?.get(&key) {
            return Some(n.clone());
        }
        if UNNAMED
            .lock()
            .ok()?
            .get(&key)
            .is_some_and(|at| at.elapsed() < UNNAMED_FOR)
        {
            return None;
        }
        let remember = |name: &str| {
            if let Ok(mut cache) = DISPLAY_NAMES.lock() {
                cache.insert(key, name.to_string());
            }
        };
        if let Some((_, symbol)) = allow::known_tokens(id)
            .into_iter()
            .find(|(a, _)| *a == token)
        {
            remember(symbol);
            return Some(symbol.to_string());
        }
        let own_name = async {
            let providers = self.providers();
            let provider = providers.get(chain).ok()?;
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                if crate::chain::read_cache::chain_id(&provider).await.ok()? != id {
                    return None;
                }
                IERC20Name::new(token, &provider).name().call().await.ok()
            })
            .await
            .ok()
            .flatten()
        };
        let (known, own_name) = tokio::join!(self.token_name(chain, token), own_name);
        let Some(symbol) = known.filter(|k| k.lookalike_of.is_none()).map(|k| k.symbol) else {
            if let Ok(mut unnamed) = UNNAMED.lock() {
                unnamed.insert(key, std::time::Instant::now());
            }
            return None;
        };
        let Some(answered) = own_name else {
            return Some(symbol);
        };
        let name = readable_name(&answered)
            .filter(|n| !borrows_a_known_name(id, n))
            .unwrap_or(symbol);
        remember(&name);
        Some(name)
    }

    /// Every listed token's display name, read together (each within 5 s).
    /// A token with no name is absent.
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    pub(crate) async fn token_display_names(
        &self,
        chain: &str,
        tokens: impl IntoIterator<Item = Address>,
    ) -> std::collections::BTreeMap<Address, String> {
        let tokens: Vec<Address> = tokens.into_iter().collect();
        let names =
            futures::future::join_all(tokens.iter().map(|t| self.token_display_name(chain, *t)))
                .await;
        tokens
            .into_iter()
            .zip(names)
            .filter_map(|(t, n)| Some((t, n?)))
            .collect()
    }
}
#[tool_router(router=allowlist_tool_router,vis="pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Requires chain; pass safe (configured name) to bind a specific Safe. Returns canonical scope, package_status and chain-confirmed token/recipient permissions. Ambiguous chain-only reads refuse. Drafts bind the exact Safe; the owner approves saved pairs when they sign the batch that carries them, and `approval` says where they stand. Amount remains operator-selected and repeatable, with no new spending cap."
    )]
    pub(crate) async fn get_erc20_allowlist(
        &self,
        Parameters(a): Parameters<super::feature_scope::FeatureStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.allowlist_status(&a.chain, a.safe.as_deref()).await
    }
    #[tool(
        description = "READ. Check that token_address is a token contract on chain and read its symbol, before offering it as a transfer token. Known tokens answer from Orbit's own list (source orbit); otherwise the contract's symbol() is read within 5 s (source contract). A contract using the symbol of a token Orbit knows at another address is flagged with lookalike_of and a note. Refuses with data.code invalid_address or token_unverified; nothing is saved."
    )]
    pub(crate) async fn get_token_info(
        &self,
        Parameters(a): Parameters<TokenInfoArgs>,
    ) -> Result<CallToolResult, McpError> {
        let token: Address = a.token_address.trim().parse().map_err(|_| {
            McpError::invalid_params(
                "That is not a token address.",
                Some(serde_json::json!({"code":"invalid_address"})),
            )
        })?;
        let name = self.token_name(&a.chain, token).await.ok_or_else(|| {
            McpError::invalid_params(
                "This address could not be confirmed as a token on this network.",
                Some(serde_json::json!({"code":"token_unverified"})),
            )
        })?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({"chain":a.chain,"token_address":token.to_checksum(None),"is_token":true,"symbol":name.symbol,"source":name.source(),"lookalike_of":name.lookalike_of,"note":name.note()}),
        ))]))
    }
    #[tool(
        description = "LOCAL FILES. For a configured Safe, pass safe, expected_safe and expected_revision from the current read. Save the user's optional Token Transfers token/recipient pairs using chain and entries. Does not activate authority; show the saved pairs to the user, then compose, and the user approves them when they sign the batch. Empty pairs proposes removal of these optional permissions; skip instead preserves existing active authority. Full checksummed nonzero addresses and unique pairs required."
    )]
    pub(crate) async fn save_erc20_allowlist(
        &self,
        Parameters(mut a): Parameters<SaveAllowlistArgs>,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        #[cfg(feature = "write")]
        let _selection_guard = pipeline.send_lock.lock().await;
        let settings = self.settings();
        let scope = super::feature_scope::resolve(&settings, &a.chain, a.safe.as_deref())?;
        a.chain = scope.chain.clone();
        let state = settings.state_dir();
        {
            let _lock = LOCK.lock().map_err(error)?;
            let draft = scope.allowlist_draft(&state)?;
            super::feature_scope::guard(
                &scope,
                a.expected_safe,
                a.expected_revision.as_deref(),
                &draft.revision,
            )?;
            allow::validate_entries(&a.entries).map_err(error)?;
            // Never one of Orbit's own wallets; unreadable refuses.
            let held =
                crate::held_addresses::HeldAddresses::collect(&settings, self.signer_operator())
                    .map_err(error)?;
            allow::refuse_held(&a.entries, &held).map_err(error)?;
            scope.migrate_allowlist(&state)?;
            allow::save_scoped(&state, &a.chain, a.entries, scope.safe_address).map_err(error)?;
        }
        self.allowlist_status(&a.chain, a.safe.as_deref()).await
    }
    #[tool(
        description = "LOCAL FILES. For a configured Safe, pass safe, expected_safe and expected_revision from the current read. Skip optional Token Transfers permissions for the required chain. No new token/recipient authority is granted and existing active root permissions remain unchanged. Adding it later is a package update the owner approves."
    )]
    pub(crate) async fn skip_erc20_allowlist(
        &self,
        Parameters(mut a): Parameters<AllowlistArgs>,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        #[cfg(feature = "write")]
        let selection_guard = pipeline.send_lock.lock().await;
        let settings = self.settings();
        let scope = super::feature_scope::resolve(&settings, &a.chain, a.safe.as_deref())?;
        a.chain = scope.chain.clone();
        let state = settings.state_dir();
        let draft = scope.allowlist_draft(&state)?;
        super::feature_scope::guard(
            &scope,
            a.expected_safe,
            a.expected_revision.as_deref(),
            &draft.revision,
        )?;
        // Selection and draft clearing are one serialized change. The internal
        // amendment reuses this lock; a refusal preserves the reviewed draft.
        #[cfg(feature = "write")]
        self.exclude_skipped_erc20_setup_package(&a.chain, &selection_guard)
            .await?;
        {
            let _lock = LOCK.lock().map_err(error)?;
            let current_scope =
                super::feature_scope::resolve(&self.settings(), &a.chain, a.safe.as_deref())?;
            let current = current_scope.allowlist_draft(&state)?;
            super::feature_scope::guard(
                &current_scope,
                a.expected_safe,
                a.expected_revision.as_deref(),
                &current.revision,
            )?;
            current_scope.migrate_allowlist(&state)?;
            allow::skip_scoped(&state, &a.chain, scope.safe_address).map_err(error)?;
        }
        self.allowlist_status(&a.chain, a.safe.as_deref()).await
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;

    fn text(r: CallToolResult) -> serde_json::Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    /// The allowlist read offers the tokens Orbit knows on the
    /// network, by symbol, so the owner picks "USDC" instead of pasting hex.
    #[tokio::test]
    async fn the_allowlist_read_offers_known_tokens_by_symbol() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let v = text(
            service
                .get_erc20_allowlist(Parameters(
                    serde_json::from_value(serde_json::json!({"chain":"mainnet","safe":"demo"}))
                        .unwrap(),
                ))
                .await
                .unwrap(),
        );
        let known = v["known_tokens"].as_array().expect("known_tokens");
        assert!(
            known.iter().any(|t| t["symbol"] == "USDC"
                && t["token_address"] == "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"),
            "{v}"
        );
        assert!(known.iter().any(|t| t["symbol"] == "WETH"), "{v}");
    }

    /// A JSON-RPC stand-in for one network: a contract everywhere whose
    /// `symbol()` answers `symbol` after `delay`.
    async fn token_rpc(chain_id: u64, symbol: &'static str, delay_ms: u64) -> String {
        token_rpc_with(chain_id, delay_ms, Some(symbol), Some(symbol)).await
    }

    /// `token_rpc` answering `symbol()` and `name()` separately; None reverts.
    async fn token_rpc_with(
        chain_id: u64,
        delay_ms: u64,
        symbol: Option<&'static str>,
        name: Option<&'static str>,
    ) -> String {
        use alloy::sol_types::SolValue as _;
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(
                move |axum::Json(req): axum::Json<serde_json::Value>| async move {
                    let result = match req["method"].as_str().unwrap_or_default() {
                        "eth_chainId" => serde_json::json!(format!("0x{chain_id:x}")),
                        "eth_getCode" => serde_json::json!("0x6001600055"),
                        "eth_call" => {
                            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                            let input = req["params"][0]["input"]
                                .as_str()
                                .or_else(|| req["params"][0]["data"].as_str())
                                .unwrap_or_default();
                            // name() is 0x06fdde03; anything else reads the symbol.
                            let answer = if input.starts_with("0x06fdde03") {
                                name
                            } else {
                                symbol
                            };
                            let Some(answer) = answer else {
                                return axum::Json(
                                    serde_json::json!({"jsonrpc":"2.0","id":req["id"],
                                    "error":{"code":3,"message":"execution reverted","data":"0x"}}),
                                );
                            };
                            serde_json::json!(alloy::primitives::hex::encode_prefixed(
                                answer.to_string().abi_encode()
                            ))
                        }
                        _ => serde_json::Value::Null,
                    };
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    /// A foreign contract whose `symbol()` returns "USDC"
    /// must not read exactly like Orbit's USDC. Its name says where it came
    /// from (the contract, not Orbit's list) and that it only looks like the
    /// USDC Orbit knows. Several tokens are read at once, not one by one.
    #[tokio::test]
    async fn a_foreign_token_calling_itself_usdc_is_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let rpc = token_rpc(1, "USDC", 400).await;
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.rpc_urls.insert(
                "mainnet".into(),
                crate::settings::Endpoints::One(rpc.clone()),
            );
        })
        .await;
        let foreign = format!("0x{}", "5".repeat(40));
        let v = text(
            service
                .get_token_info(Parameters(TokenInfoArgs {
                    chain: "mainnet".into(),
                    token_address: foreign.clone(),
                }))
                .await
                .unwrap(),
        );
        assert_eq!(v["symbol"], "USDC", "{v}");
        assert_eq!(v["source"], "contract", "{v}");
        assert_eq!(v["lookalike_of"], "USDC", "{v}");
        assert!(
            v["note"]
                .as_str()
                .unwrap_or_default()
                .contains("Not the USDC Orbit knows"),
            "{v}"
        );
        let known = text(
            service
                .get_token_info(Parameters(TokenInfoArgs {
                    chain: "mainnet".into(),
                    token_address: "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".into(),
                }))
                .await
                .unwrap(),
        );
        assert_eq!(known["source"], "orbit", "{known}");
        assert!(known["lookalike_of"].is_null(), "{known}");

        // Five foreign tokens, each answering after 400 ms: read together.
        let tokens: Vec<Address> = (1u8..=5).map(|b| Address::repeat_byte(b * 0x11)).collect();
        let started = std::time::Instant::now();
        let names = service.token_names("mainnet", tokens.clone()).await;
        assert!(
            started.elapsed() < std::time::Duration::from_millis(1500),
            "symbol reads ran one at a time: {:?}",
            started.elapsed()
        );
        assert_eq!(names.len(), 5);
        assert!(
            names
                .values()
                .all(|n| n.lookalike_of == Some("USDC") && !n.from_orbit)
        );
    }

    /// "Other token" is checked before it is saved. A known token
    /// answers from Orbit's own list; an address that cannot be checked is
    /// refused with a typed code, never treated as a token.
    #[tokio::test]
    async fn a_token_address_is_checked_before_it_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let known = text(
            service
                .get_token_info(Parameters(TokenInfoArgs {
                    chain: "mainnet".into(),
                    token_address: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".into(),
                }))
                .await
                .unwrap(),
        );
        assert_eq!(known["is_token"], true, "{known}");
        assert_eq!(known["symbol"], "USDC");
        assert_eq!(
            known["token_address"],
            "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
        );
        // The offline service's RPC is dead: an unknown address cannot be checked.
        let err = service
            .get_token_info(Parameters(TokenInfoArgs {
                chain: "mainnet".into(),
                token_address: format!("0x{}", "7".repeat(40)),
            }))
            .await
            .expect_err("an unchecked address is not a token");
        assert_eq!(
            err.data.as_ref().and_then(|d| d["code"].as_str()),
            Some("token_unverified"),
            "{err:?}"
        );
        let bad = service
            .get_token_info(Parameters(TokenInfoArgs {
                chain: "mainnet".into(),
                token_address: "0x12".into(),
            }))
            .await
            .expect_err("not an address");
        assert_eq!(
            bad.data.as_ref().and_then(|d| d["code"].as_str()),
            Some("invalid_address")
        );
    }

    /// A real symbol with plain punctuation (a mainnet USD Yield
    /// Safe's tokens, among others) reads fine; markup, inner whitespace,
    /// control/invisible characters and non-ASCII lookalikes still refuse.
    #[test]
    fn a_symbol_with_plain_punctuation_reads_fine_markup_and_lookalikes_do_not() {
        for real in [
            "PT-sUSDE-27NOV2025",
            "USD0++",
            "stETH.e",
            "wstETH",
            "skyMoneyUsdtSavings",
            "skyMoneyUsdsFlagship",
            "senPYUSDPRIMEv2",
            "ymvOG-USDC",
            "grove-bbqAUSD",
            "USDC",
        ] {
            assert_eq!(readable_symbol(real).as_deref(), Some(real), "{real}");
        }
        // Leading/trailing whitespace is trimmed.
        assert_eq!(readable_symbol(" USDC ").as_deref(), Some("USDC"));
        for bad in [
            "",
            "   ",
            "US DC",                         // whitespace inside
            "USDC<script>",                  // markup
            "<b>USDC</b>",                   // markup
            "USD&C",                         // entity-forming
            "USD\"C",                        // quote break-out
            "USD'C",                         // quote break-out
            "USD`C",                         // backtick
            "USD\u{0}C",                     // control character
            "USD\u{200B}C",                  // zero-width space (invisible)
            "\u{0430}SDC",                   // Cyrillic а-lookalike, non-ASCII
            &"X".repeat(NAME_MAX_CHARS + 1), // longer than a shown name
        ] {
            assert_eq!(readable_symbol(bad), None, "{bad:?}");
        }
        // Only the pinned address is USD₮0; any other contract's `USD₮0` is not
        // named and its `USDT0` is a lookalike.
        assert_eq!(readable_symbol("USD₮0"), None);
        assert!(contract_name(999, "USD₮0").is_none());
        assert_eq!(
            contract_name(999, "USDT0").unwrap().lookalike_of,
            Some("USDT0")
        );
        assert_eq!(contract_name(999, "usd₮0"), None);
        let pinned: Address = "0xB8CE59FC3717ada4C02eaDF9682A9e934F625ebb"
            .parse()
            .unwrap();
        assert_eq!(listed_alias(999, pinned).map(|a| a.0), Some("USD₮0"));
        assert_eq!(listed_alias(999, Address::repeat_byte(7)), None);
        assert_eq!(listed_alias(8453, pinned), None);
        // At the limit is fine; one over is not.
        let at_limit = "X".repeat(NAME_MAX_CHARS);
        assert_eq!(
            readable_symbol(&at_limit).as_deref(),
            Some(at_limit.as_str())
        );
    }

    /// A token's own `name()` is on-chain data from an arbitrary
    /// contract. It is sanitised (control and invisible characters and
    /// markup removed, length capped) and used only when it reads as words,
    /// never when it looks like an address.
    #[test]
    fn a_token_name_is_used_only_when_it_reads_as_plain_words() {
        assert_eq!(readable_name(" Apple Inc. ").as_deref(), Some("Apple Inc."));
        assert_eq!(
            readable_name("Amazon.com Inc.").as_deref(),
            Some("Amazon.com Inc.")
        );
        assert_eq!(readable_name("Apple\u{0}Inc").as_deref(), Some("Apple Inc"));
        assert_eq!(
            readable_name("Apple\u{202E}\u{200B}\nInc\n").as_deref(),
            Some("Apple Inc")
        );
        assert_eq!(
            readable_name("<b>Apple</b> <img src=x onerror=alert(1)>Inc.").as_deref(),
            Some("Apple Inc.")
        );
        let long = readable_name(&"x".repeat(41)).unwrap();
        assert_eq!(long.chars().count(), 40, "{long}");
        assert!(long.ends_with('…'), "{long}");
        for bad in [
            "",
            "   ",
            "0xb200000000000000000000c2e324d24d7eecd1fb",
            "Token 0xB2000000",
            "\u{0}\u{7}",
            "<>",
            "🍎",
            "1234",
        ] {
            assert_eq!(readable_name(bad), None, "{bad:?}");
        }
        // Every Unicode format (Cf) character goes, and a Hangul filler is not
        // a visible letter: a label can never come out blank.
        assert_eq!(
            readable_name("Ap\u{AD}ple\u{2064} Inc.\u{E0041}\u{E007F}").as_deref(),
            Some("Apple Inc.")
        );
        for blank in [
            "\u{3164}",
            "\u{115F}\u{1160}",
            "\u{FFA0} \u{3164}",
            "\u{AD}\u{2061}",
        ] {
            assert_eq!(readable_name(blank), None, "{blank:?}");
        }
        // A run of 32 or more hex characters is a hash or an address, not a name.
        assert_eq!(readable_name(&format!("Token {}", "ab12".repeat(8))), None);
        assert!(readable_name(&format!("Token {}", "ab12".repeat(7))).is_some());
        for name in ["Apple Inc.", "Société Générale", "A&B <Holdings>"] {
            let got = readable_name(name).unwrap();
            assert!(!got.contains(['<', '>']), "{got}");
        }
    }

    fn cached_display_name(chain_id: u64, token: Address) -> Option<String> {
        DISPLAY_NAMES
            .lock()
            .unwrap()
            .get(&(chain_id, token))
            .cloned()
    }
    fn recently_unnamed(chain_id: u64, token: Address) -> bool {
        UNNAMED
            .lock()
            .unwrap()
            .get(&(chain_id, token))
            .is_some_and(|at| at.elapsed() < UNNAMED_FOR)
    }

    async fn display_service(chain_id: u64, rpc: String) -> (tempfile::TempDir, Service) {
        let dir = tempfile::tempdir().unwrap();
        let chain = if chain_id == 1 { "mainnet" } else { "base" };
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert(chain.into(), crate::settings::Endpoints::One(rpc.clone()));
        })
        .await;
        (dir, service)
    }

    /// A contract's own `name()` is used only when its
    /// symbol reads plainly and borrows nothing Orbit knows. Lookalikes and
    /// unreadable symbols get no name; the page shows the short form.
    #[tokio::test]
    async fn a_token_display_name_never_trusts_a_lookalike_or_an_unreadable_symbol() {
        // symbol "USDC" at an unknown address: None, remembered for a while.
        let (_d, svc) = display_service(
            1,
            token_rpc_with(1, 0, Some("USDC"), Some("Apple Inc.")).await,
        )
        .await;
        let lookalike = Address::repeat_byte(0xd1);
        assert_eq!(svc.token_display_name("mainnet", lookalike).await, None);
        assert!(
            recently_unnamed(1, lookalike),
            "a lookalike is not re-read on every poll"
        );

        // A reverting symbol with name "USD Coin": None.
        let (_d, svc) =
            display_service(1, token_rpc_with(1, 0, None, Some("USD Coin")).await).await;
        let no_symbol = Address::repeat_byte(0xd2);
        assert_eq!(svc.token_display_name("mainnet", no_symbol).await, None);
        assert!(recently_unnamed(1, no_symbol));

        // name "Apple Inc." with symbol "XYZ": allowed, and cached.
        let (_d, svc) = display_service(
            1,
            token_rpc_with(1, 0, Some("XYZ"), Some("Apple Inc.")).await,
        )
        .await;
        let plain = Address::repeat_byte(0xd3);
        assert_eq!(
            svc.token_display_name("mainnet", plain).await.as_deref(),
            Some("Apple Inc.")
        );
        assert_eq!(cached_display_name(1, plain).as_deref(), Some("Apple Inc."));

        // A name that is, or contains, a token Orbit knows on that chain is
        // refused; the plain symbol is shown instead.
        for borrowed in ["USD Coin", "usdc vault", "Wrapped Ether Plus"] {
            let rpc = token_rpc_with(
                1,
                0,
                Some("XYZ"),
                Some(Box::leak(borrowed.to_string().into_boxed_str())),
            )
            .await;
            let (_d, svc) = display_service(1, rpc).await;
            let token = Address::repeat_byte(0xd4 + borrowed.len() as u8);
            assert_eq!(
                svc.token_display_name("mainnet", token).await.as_deref(),
                Some("XYZ"),
                "{borrowed}"
            );
        }

        // name() reverts: the symbol is shown but not cached as the name.
        let (_d, svc) = display_service(1, token_rpc_with(1, 0, Some("XYZ"), None).await).await;
        let unnamed = Address::repeat_byte(0xe1);
        assert_eq!(
            svc.token_display_name("mainnet", unnamed).await.as_deref(),
            Some("XYZ")
        );
        assert_eq!(
            cached_display_name(1, unnamed),
            None,
            "only an answered name() is cached"
        );

        // A token on Orbit's own list shows its curated symbol.
        let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
            .parse()
            .unwrap();
        assert_eq!(
            svc.token_display_name("mainnet", usdc).await.as_deref(),
            Some("USDC")
        );
    }
}
