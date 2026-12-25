//! Typed module Settings reviews. Owner authentication, same-origin mutation
//! checks and the shared send lock are mandatory at the route boundary.
//! This module never signs/broadcasts to a live chain or changes a mandate/root.
use crate::{
    chain::{
        RootProvider,
        module::{IAggregatorV3, IERC20, IMakinaXModule, IOracleRegistry, ISafe},
    },
    pipeline::PipelineCtx,
};
#[cfg(feature = "write")]
use alloy::providers::ProviderBuilder;
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    providers::Provider,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::PathBuf,
};

type Result<T> = std::result::Result<T, Refusal>;
#[cfg(feature = "write")]
pub mod checkout;
pub mod controls;
pub(crate) mod feed_inventory;
#[cfg(test)]
#[path = "module_settings/held_recipient_tests.rs"]
mod held_recipient_tests;
const MAX_ITEMS: usize = 128;
const MAX_REVIEW_BYTES: u64 = 262_144;
#[cfg(feature = "write")]
const REVIEW_LIFETIME_S: u64 = 3600;

/// Internally tagged request enums buffer JSON map keys as strings. Decode
/// numeric IDs explicitly so a serialized snapshot can be posted back unchanged.
/// Keep IDs canonical and bounded; aliases must not collapse distinct entries.
fn deserialize_u16_map<'de, D, V>(
    deserializer: D,
) -> std::result::Result<BTreeMap<u16, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: Deserialize<'de>,
{
    BTreeMap::<String, V>::deserialize(deserializer)?
        .into_iter()
        .map(|(key, value)| {
            let id = key.parse::<u16>().map_err(serde::de::Error::custom)?;
            if key != id.to_string() {
                return Err(serde::de::Error::custom(
                    "Use a canonical decimal module ID",
                ));
            }
            Ok((id, value))
        })
        .collect()
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    #[serde(default)]
    pub tokens: Vec<Address>,
    #[serde(default)]
    pub swapper_ids: Vec<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge_ids: Vec<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge_recipients: Vec<controls::Recipient>,
    /// Guardian addresses whose module permission is read (DIA-3421: a guardian move).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guardians: Vec<Address>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedLeg {
    pub feed: Address,
    pub staleness_seconds: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    SetControl {
        field: controls::Control,
        value: String,
    },
    SetBridgeLoss {
        id: u16,
        bps: u16,
    },
    SetBridgeRecipient {
        destination_chain_id: String,
        recipient: Address,
        allowed: bool,
    },
    SetFeed {
        token: Address,
        first: FeedLeg,
        second: Option<FeedLeg>,
    },
    RemoveFeed {
        token: Address,
    },
    /// Targets are derived from the chosen supported adapter, never supplied
    /// as arbitrary addresses by an HTTP caller. The quote is not executed.
    SetSwapper {
        id: u16,
        adapter: String,
        input_token: Address,
        output_token: Address,
        input_amount_raw: String,
    },
    RemoveSwapper {
        id: u16,
    },
    /// DIA-3421: add or remove one guardian on the module. Staged only by a guardian move the
    /// owner signed for (the page's module-settings route refuses it).
    SetGuardian {
        guardian: Address,
        authorized: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct FeedRoute {
    pub registered: bool,
    pub first: Address,
    pub second: Address,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Targets {
    pub approval: Address,
    pub execution: Address,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<controls::ControlState>,
    pub module_code_hash: B256,
    pub owners: Vec<Address>,
    pub threshold: String,
    pub root: B256,
    pub mode: u8,
    pub accounting_currency: Address,
    pub feeds: BTreeMap<Address, FeedRoute>,
    /// Threshold is GLOBAL per aggregator, not per route/leg.
    pub feed_thresholds_seconds: BTreeMap<Address, String>,
    #[serde(deserialize_with = "deserialize_u16_map")]
    pub swappers: BTreeMap<u16, Targets>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub machine: String,
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    pub module: Address,
    pub block: u64,
    pub inventory_complete: bool,
    pub inventory_note: String,
    pub state: State,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FeedObservation {
    pub feed: Address,
    pub description: String,
    pub decimals: u8,
    pub answer_raw: String,
    pub updated_at: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FeedEvidence {
    pub token_decimals: u8,
    pub legs: Vec<FeedObservation>,
}
struct Validation {
    targets: Option<Targets>,
    feed_evidence: Option<FeedEvidence>,
}
impl Validation {
    fn none() -> Self {
        Self {
            targets: None,
            feed_evidence: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Review {
    pub id: String,
    pub created_at: u64,
    pub edit: Edit,
    pub selection: Selection,
    pub before: Snapshot,
    pub after: State,
    pub affected_known_tokens: Vec<Address>,
    pub warnings: Vec<String>,
    pub feed_evidence: Option<FeedEvidence>,
}

fn now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}
fn clean_selection(mut selection: Selection) -> Result<Selection> {
    selection.tokens.sort();
    selection.tokens.dedup();
    selection.swapper_ids.sort();
    selection.swapper_ids.dedup();
    selection.bridge_ids.sort();
    selection.bridge_ids.dedup();
    selection.bridge_recipients.sort();
    selection.bridge_recipients.dedup();
    selection.guardians.sort();
    selection.guardians.dedup();
    if selection.guardians.len() > MAX_ITEMS || selection.guardians.iter().any(|g| g.is_zero()) {
        return Err("Select at most 128 nonzero guardians per review".into());
    }
    if selection.bridge_ids.len() > MAX_ITEMS || selection.bridge_recipients.len() > MAX_ITEMS {
        return Err("Select at most 128 bridge IDs and recipients per review".into());
    }
    for recipient in &selection.bridge_recipients {
        controls::recipient_valid(recipient)?;
    }
    if selection.tokens.len() > MAX_ITEMS || selection.swapper_ids.len() > MAX_ITEMS {
        return Err("Select at most 128 tokens and swapper IDs per review".into());
    }
    if selection.tokens.iter().any(|address| address.is_zero()) {
        return Err("Token address cannot be zero".into());
    }
    Ok(selection)
}

fn bound_selection(
    ctx: &PipelineCtx,
    machine: &str,
    mut selection: Selection,
) -> Result<Selection> {
    selection
        .tokens
        .extend(feed_inventory::candidates(ctx, machine));
    // Reviews also form the local custom-entry inventory. These are merely
    // candidates: every entry is re-read from chain, never granted by saving.
    for review in saved_reviews(ctx, machine)? {
        selection.tokens.extend(review.selection.tokens);
        selection.swapper_ids.extend(review.selection.swapper_ids);
        selection.bridge_ids.extend(review.selection.bridge_ids);
        selection
            .bridge_recipients
            .extend(review.selection.bridge_recipients);
        selection.guardians.extend(review.selection.guardians);
    }
    let cfg = ctx
        .settings
        .machines
        .get(machine)
        .ok_or("Select a configured Safe")?;
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or("Network identity is unavailable")?;
    if let Some(lib) = ctx.libraries.get(machine) {
        selection
            .tokens
            .extend(crate::instructions::feed_required_tokens(lib.iter()));
    }
    selection.swapper_ids.extend(cfg.swappers.values().copied());
    for lane in &cfg.bridge_intents {
        selection.bridge_ids.push(lane.bridge_id);
        if let Some(destination) = crate::chain::chain_id_for(&lane.dest_chain) {
            let recipient = lane
                .recipient
                .or_else(|| {
                    ctx.settings
                        .machines
                        .values()
                        .find(|m| crate::chain::chain_id_for(&m.chain) == Some(destination))
                        .map(|m| m.safe)
                })
                .unwrap_or(cfg.safe);
            if !recipient.is_zero() {
                selection.bridge_recipients.push(controls::Recipient {
                    destination_chain_id: destination.to_string(),
                    recipient,
                });
            }
        }
    }
    selection
        .swapper_ids
        .extend(0..=crate::chain::swappers::SCAN_MAX_ID);
    let packages = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir());
    let registry = ctx.settings.machines.get(machine).map_or_else(
        || crate::bridges::selection::BridgeScope::Unread("machine not configured".into()),
        crate::bridges::selection::BridgeScope::cached,
    );
    for pkg in packages
        .list(machine)
        .map_err(|_| "Installed package settings could not be read")?
    {
        selection.tokens.extend(
            crate::packages::FeedRouteArgs::all_declared(&pkg.manifest, chain_id, &registry)
                .into_iter()
                .map(|(_, r)| r.token),
        );
    }
    clean_selection(selection)
}

/// A refusal from this module. `sentence` is plain user text (no address, no raw error);
/// `detail` is for the agent and the log only; `retry` says asking again may work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub sentence: std::borrow::Cow<'static, str>,
    pub detail: Option<String>,
    pub retry: bool,
}

impl From<&'static str> for Refusal {
    fn from(sentence: &'static str) -> Self {
        Self {
            sentence: sentence.into(),
            detail: None,
            retry: false,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence)
    }
}

impl std::ops::Deref for Refusal {
    type Target = str;
    fn deref(&self) -> &str {
        &self.sentence
    }
}

impl Refusal {
    /// The agent-facing data for a refusal: `network_busy` with `retry: true` for a transient read,
    /// `settings_read_failed` for a lasting failure, with the detail. `None` for an ordinary refusal.
    pub fn agent_data(&self) -> Option<serde_json::Value> {
        (self.retry || self.detail.is_some()).then(|| {
            serde_json::json!({
                "code": if self.retry { "network_busy" } else { "settings_read_failed" },
                "retry": self.retry,
                "detail": self.detail,
            })
        })
    }
}

impl From<Refusal> for String {
    fn from(r: Refusal) -> Self {
        r.sentence.into_owned()
    }
}

/// The owner page and every JSON answer see the plain sentence only.
impl Serialize for Refusal {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.sentence)
    }
}

impl PartialEq<&str> for Refusal {
    fn eq(&self, other: &&str) -> bool {
        self.sentence == *other
    }
}

/// The sentence for a read that failed transiently.
pub(crate) const NETWORK_BUSY: &str =
    "Orbit couldn't read your network just now, so nothing was prepared. Try again in a minute.";

/// The whole settings read's budget. The retries below never wait past it.
const SETTINGS_READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(25);

/// Whether this RPC failure is one that asking again can change.
/// Decided on structure, never on revert data or its text:
/// - alloy's own retry policy (HTTP 429/503, JSON-RPC "slow down" codes,
///   a dropped batch answer);
/// - any other HTTP 5xx, a dropped backend, or a transport-level failure
///   (timeout, connection), whose text is the HTTP client's, never the
///   chain's;
/// - a JSON-RPC error with NO data whose message says the node lacks the
///   pinned block's state ("header not found", "missing trie node",
///   "unknown block"), and never one that mentions a revert.
pub(crate) fn transient_rpc(e: &alloy::transports::TransportError) -> bool {
    use alloy::transports::{RpcError, TransportErrorKind, layers::RetryPolicy as _};
    // A contract can write an error's data and a revert's message: such an
    // answer is never read as "busy", whatever words it holds.
    if let RpcError::ErrorResp(p) = e
        && (p.data.is_some() || p.message.to_ascii_lowercase().contains("revert"))
    {
        return false;
    }
    if alloy::transports::layers::RateLimitRetryPolicy::default().should_retry(e) {
        return true;
    }
    match e {
        RpcError::Transport(kind) => match kind {
            TransportErrorKind::HttpError(h) => (500..600).contains(&h.status),
            TransportErrorKind::BackendGone => true,
            TransportErrorKind::Custom(inner) => {
                let t = inner.to_string().to_ascii_lowercase();
                [
                    "timed out",
                    "timeout",
                    "connection",
                    "error sending request",
                ]
                .iter()
                .any(|p| t.contains(p))
            }
            _ => false,
        },
        RpcError::ErrorResp(p) => {
            let m = p.message.to_ascii_lowercase();
            p.data.is_none()
                && !m.contains("revert")
                && ["header not found", "missing trie node", "unknown block"]
                    .iter()
                    .any(|w| m.starts_with(w))
        }
        _ => false,
    }
}

/// [`transient_rpc`] for a contract call's error. Anything else (a revert, an undecodable answer)
/// is the chain's answer.
pub(crate) fn transient_call(e: &alloy::contract::Error) -> bool {
    matches!(e, alloy::contract::Error::TransportError(t) if transient_rpc(t))
}

/// The refusal for a failed read. The sentence is plain; what was read (`what_detail`, may name a
/// token address) and the redacted error go to the agent and the log only.
fn read_failure(
    owner_what: &'static str,
    what_detail: &str,
    error: &str,
    transient: bool,
) -> Refusal {
    let error: String = crate::redact::scrub(error).chars().take(300).collect();
    let detail = format!("reading {what_detail}: {error}");
    tracing::warn!(detail = %detail, transient, "module settings read failed");
    Refusal {
        sentence: if transient {
            NETWORK_BUSY.into()
        } else {
            format!("Orbit couldn't read {owner_what} from your network, so nothing was prepared.")
                .into()
        },
        detail: Some(detail),
        retry: transient,
    }
}

/// One read at the pinned block, asked again after a transient failure with the configured
/// backoff, never waiting past the settings read's budget (`deadline`).
async fn pinned_read<T, F, Fut>(
    owner_what: &'static str,
    what_detail: &str,
    tuning: crate::onboard::reference_reads::Tuning,
    deadline: tokio::time::Instant,
    mut read: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, alloy::contract::Error>>,
{
    let mut tries = 0;
    loop {
        match read().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                let transient = transient_call(&e);
                if transient
                    && tries < tuning.retries
                    && tokio::time::Instant::now() + tuning.backoff < deadline
                {
                    tries += 1;
                    tokio::time::sleep(tuning.backoff).await;
                    continue;
                }
                return Err(read_failure(
                    owner_what,
                    what_detail,
                    &e.to_string(),
                    transient,
                ));
            }
        }
    }
}

/// The network's newest block, read before the settings are read at it. A transient failure is
/// asked again with the same bounded backoff; a failure answers `network_busy` (retry) or
/// `settings_read_failed`.
async fn newest_block(
    provider: &RootProvider,
    tuning: crate::onboard::reference_reads::Tuning,
    deadline: tokio::time::Instant,
) -> Result<u64> {
    pinned_read(
        "the newest block",
        "eth_blockNumber",
        tuning,
        deadline,
        || async {
            provider
                .get_block_number()
                .await
                .map_err(alloy::contract::Error::TransportError)
        },
    )
    .await
}

/// The network's identity, with the same bounded retry and `network_busy` /
/// `settings_read_failed` mapping.
async fn network_identity(
    provider: &RootProvider,
    tuning: crate::onboard::reference_reads::Tuning,
    deadline: tokio::time::Instant,
) -> Result<u64> {
    pinned_read(
        "which network your connection is on",
        "eth_chainId",
        tuning,
        deadline,
        || async {
            // Asked each time: the owner approves limits on what this review reads.
            provider
                .get_chain_id()
                .await
                .map_err(alloy::contract::Error::TransportError)
        },
    )
    .await
}

async fn read_state(
    provider: &RootProvider,
    chain_id: u64,
    safe: Address,
    module: Address,
    selection: &Selection,
    extra_feeds: &[Address],
    tuning: crate::onboard::reference_reads::Tuning,
) -> Result<(u64, State)> {
    read_state_at(
        provider,
        chain_id,
        safe,
        module,
        selection,
        extra_feeds,
        None,
        tuning,
        tokio::time::Instant::now() + SETTINGS_READ_BUDGET,
    )
    .await
}
/// `deadline` is the whole settings read's one budget, shared with a caller that read the newest
/// block first.
#[allow(clippy::too_many_arguments)]
async fn read_state_at(
    provider: &RootProvider,
    chain_id: u64,
    safe: Address,
    module: Address,
    selection: &Selection,
    extra_feeds: &[Address],
    at_block: Option<u64>,
    tuning: crate::onboard::reference_reads::Tuning,
    deadline: tokio::time::Instant,
) -> Result<(u64, State)> {
    let read = async {
        if network_identity(provider, tuning, deadline).await? != chain_id {
            return Err("RPC network does not match this Safe".into());
        }
        let block = match at_block {
            Some(block) => block,
            None => newest_block(provider, tuning, deadline).await?,
        };
        let code = provider
            .get_code_at(module)
            .block_id(block.into())
            .await
            .map_err(|_| "Module code could not be read")?;
        if code.is_empty() {
            return Err("Configured module has no code".into());
        }
        let wallet = ISafe::new(safe, provider);
        if !wallet
            .isModuleEnabled(module)
            .block(block.into())
            .call()
            .await
            .map_err(|_| "Safe module status is unavailable")?
        {
            return Err("Configured module is not enabled on this Safe".into());
        }
        let mut owners = wallet
            .getOwners()
            .block(block.into())
            .call()
            .await
            .map_err(|_| "The wallets that control the Safe are unavailable")?;
        owners.sort();
        let threshold = wallet
            .getThreshold()
            .block(block.into())
            .call()
            .await
            .map_err(|_| "Safe threshold is unavailable")?;
        if owners.is_empty()
            || owners.iter().any(|address| address.is_zero())
            || owners.windows(2).any(|pair| pair[0] == pair[1])
            || threshold == U256::ZERO
            || threshold > U256::from(owners.len())
        {
            return Err("Safe owner configuration is invalid".into());
        }
        let m = IMakinaXModule::new(module, provider);
        let oracle = IOracleRegistry::new(module, provider);
        let (m, oracle) = (&m, &oracle);
        // These reads at the pinned block retry a transient failure with the configured backoff; a
        // failure names what it was reading and why (redacted).
        let root = pinned_read(
            "your module's permissions",
            "allowedInstrRoot()",
            tuning,
            deadline,
            || async move { m.allowedInstrRoot().block(block.into()).call().await },
        )
        .await?;
        let mode = pinned_read(
            "your module's operating mode",
            "operatingMode()",
            tuning,
            deadline,
            || async move { m.operatingMode().block(block.into()).call().await },
        )
        .await?;
        let accounting_currency = pinned_read(
            "your module's accounting currency",
            "accountingCurrency()",
            tuning,
            deadline,
            || async move { m.accountingCurrency().block(block.into()).call().await },
        )
        .await?;
        let mut feeds = BTreeMap::new();
        let mut aggregators: BTreeSet<Address> = extra_feeds
            .iter()
            .copied()
            .filter(|a| !a.is_zero())
            .collect();
        for token in &selection.tokens {
            let token = *token;
            let registered = pinned_read(
                "whether one of your tokens has a price feed",
                &format!("isFeedRouteRegistered({token})"),
                tuning,
                deadline,
                || async move {
                    oracle
                        .isFeedRouteRegistered(token)
                        .block(block.into())
                        .call()
                        .await
                },
            )
            .await?;
            let (first, second) = if registered {
                let route = pinned_read(
                    "the price feed of one of your tokens",
                    &format!("getFeedRoute({token})"),
                    tuning,
                    deadline,
                    || async move { oracle.getFeedRoute(token).block(block.into()).call().await },
                )
                .await?;
                (route.feed1, route.feed2)
            } else {
                (Address::ZERO, Address::ZERO)
            };
            aggregators.extend([first, second].into_iter().filter(|a| !a.is_zero()));
            feeds.insert(
                token,
                FeedRoute {
                    registered,
                    first,
                    second,
                },
            );
        }
        let mut thresholds = BTreeMap::new();
        for feed in aggregators {
            let value = oracle
                .getFeedStaleThreshold(feed)
                .block(block.into())
                .call()
                .await
                .map_err(|_| "Feed freshness tolerance is unavailable")?;
            thresholds.insert(feed, value.to_string());
        }
        let mut swappers = BTreeMap::new();
        for id in &selection.swapper_ids {
            let t = m
                .getSwapperTargets(*id)
                .block(block.into())
                .call()
                .await
                .map_err(|_| "Swapper registration is unavailable")?;
            swappers.insert(
                *id,
                Targets {
                    approval: t.approvalTarget,
                    execution: t.executionTarget,
                },
            );
        }
        Ok((
            block,
            State {
                controls: Some(controls::read(provider, module, block, selection).await),
                module_code_hash: keccak256(code),
                owners,
                threshold: threshold.to_string(),
                root,
                mode,
                accounting_currency,
                feeds,
                feed_thresholds_seconds: thresholds,
                swappers,
            },
        ))
    };
    tokio::time::timeout_at(deadline, read)
        .await
        .map_err(|_| Refusal {
            sentence: NETWORK_BUSY.into(),
            detail: Some("the settings read ran past its 25 s budget".into()),
            retry: true,
        })?
}

async fn inspect_inner(
    ctx: &PipelineCtx,
    machine: &str,
    selection: &Selection,
    extra: &[Address],
) -> Result<Snapshot> {
    let cfg = ctx
        .settings
        .machines
        .get(machine)
        .ok_or("Select a configured Safe")?;
    if cfg.safe.is_zero() || cfg.module.is_zero() {
        return Err("Complete Safe and module setup first".into());
    }
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or("Network identity is unavailable")?;
    let provider = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "RPC is unavailable")?;
    let tuning = crate::onboard::reference_reads::Tuning::from_fork(&ctx.settings.fork);
    // One budget for the newest-block read and the settings read after it.
    let deadline = tokio::time::Instant::now() + SETTINGS_READ_BUDGET;
    let block = newest_block(provider, tuning, deadline).await?;
    let inventory = feed_inventory::inspect(ctx, machine, block, feed_inventory::LIMIT).await;
    let mut selection = selection.clone();
    selection.tokens.extend(&inventory.tokens);
    let selection = clean_selection(selection)?;
    let (block, state) = read_state_at(
        provider,
        chain_id,
        cfg.safe,
        cfg.module,
        &selection,
        extra,
        Some(block),
        tuning,
        deadline,
    )
    .await?;
    let (inventory_complete, inventory_note) = inventory
        .verdict(provider, state.module_code_hash, &state.feeds)
        .await;
    Ok(Snapshot {
        machine: machine.into(),
        chain: cfg.chain.clone(),
        chain_id,
        safe: cfg.safe,
        module: cfg.module,
        block,
        inventory_complete,
        inventory_note,
        state,
    })
}

pub async fn inspect(ctx: &PipelineCtx, machine: &str, selection: Selection) -> Result<Snapshot> {
    let selection = bound_selection(ctx, machine, selection)?;
    inspect_inner(ctx, machine, &selection, &[]).await
}

/// The tokens whose feed registration `inspect` checks before it searches the event history.
pub(crate) fn feed_candidates(ctx: &PipelineCtx, machine: &str) -> Result<BTreeSet<Address>> {
    Ok(bound_selection(ctx, machine, Selection::default())?
        .tokens
        .into_iter()
        .collect())
}

/// The canonical feed inventory at `block`, searched for at most `limit`.
pub(crate) async fn feed_inventory_at(
    ctx: &PipelineCtx,
    machine: &str,
    block: u64,
    limit: std::time::Duration,
) -> feed_inventory::Inventory {
    feed_inventory::inspect(ctx, machine, block, limit).await
}

fn edit_feeds(edit: &Edit) -> Vec<Address> {
    match edit {
        Edit::SetFeed { first, second, .. } => std::iter::once(first.feed)
            .chain(second.iter().map(|l| l.feed))
            .collect(),
        _ => vec![],
    }
}
/// A bridge recipient added to the allow-list is paid by bridge sends with no per-transfer cap, so
/// it may not be one of Orbit's own wallets. Removals are always allowed; an unreadable wallet list
/// refuses.
pub(crate) fn refuse_held_bridge_recipient(ctx: &PipelineCtx, edit: &Edit) -> Result<()> {
    if let Edit::SetBridgeRecipient {
        recipient,
        allowed: true,
        ..
    } = edit
    {
        crate::held_addresses::refuse_static(&ctx.settings, ctx.operator, *recipient)?;
    }
    Ok(())
}
fn validate_shape(edit: &Edit) -> Result<()> {
    controls::shape(edit)?;
    match edit {
        Edit::SetFeed {
            token,
            first,
            second,
        } => {
            if token.is_zero() || first.feed.is_zero() || first.staleness_seconds == 0 {
                return Err("Choose a token, feed and positive freshness tolerance".into());
            }
            if let Some(second) = second
                && (second.feed.is_zero()
                    || second.staleness_seconds == 0
                    || second.feed == first.feed)
            {
                return Err(
                    "Second feed must be distinct with a positive freshness tolerance".into(),
                );
            }
        }
        Edit::RemoveFeed { token } if token.is_zero() => {
            return Err("Token address cannot be zero".into());
        }
        Edit::SetSwapper {
            adapter,
            input_token,
            output_token,
            input_amount_raw,
            ..
        } => {
            if adapter.as_str() != "kyber" {
                return Err("Choose a supported quote adapter".into());
            }
            if input_token.is_zero() || output_token.is_zero() || input_token == output_token {
                return Err("Choose two distinct tokens on this network".into());
            }
            if input_amount_raw.is_empty()
                || input_amount_raw.len() > 78
                || !input_amount_raw.bytes().all(|c| c.is_ascii_digit())
                || input_amount_raw
                    .parse::<U256>()
                    .ok()
                    .filter(|v| *v > U256::ZERO)
                    .is_none()
            {
                return Err("Quote amount must be a positive raw token amount".into());
            }
        }
        _ => {}
    }
    Ok(())
}

async fn validate_edit(ctx: &PipelineCtx, before: &Snapshot, edit: &Edit) -> Result<Validation> {
    validate_shape(edit)?;
    let provider = ctx
        .providers
        .get(&before.chain)
        .map_err(|_| "RPC is unavailable")?;
    match edit {
        Edit::SetFeed {
            token,
            first,
            second,
        } => {
            let check = async {
                let token_contract = IERC20::new(*token, provider);
                let decimals = token_contract
                    .decimals()
                    .block(before.block.into())
                    .call()
                    .await
                    .map_err(|_| "Token precision could not be verified")?;
                if decimals > 36 {
                    return Err("Token precision is not supported".into());
                }
                let token_decimals = decimals;
                let mut legs = Vec::new();
                for leg in std::iter::once(first).chain(second.iter()) {
                    if provider
                        .get_code_at(leg.feed)
                        .block_id(before.block.into())
                        .await
                        .map_err(|_| "Feed code is unavailable")?
                        .is_empty()
                    {
                        return Err("Feed address has no contract code".into());
                    }
                    let feed = IAggregatorV3::new(leg.feed, provider);
                    let decimals = feed
                        .decimals()
                        .block(before.block.into())
                        .call()
                        .await
                        .map_err(|_| "Feed precision is unavailable")?;
                    let round = feed
                        .latestRoundData()
                        .block(before.block.into())
                        .call()
                        .await
                        .map_err(|_| "Feed does not provide a supported price round")?;
                    let updated: u64 = round
                        .updatedAt
                        .try_into()
                        .map_err(|_| "Feed timestamp is invalid")?;
                    if decimals > 36
                        || round.answer <= alloy::primitives::I256::ZERO
                        || updated == 0
                        || updated > now()
                        || now().saturating_sub(updated) >= leg.staleness_seconds
                        || round.answeredInRound < round.roundId
                    {
                        return Err("Feed price, precision or freshness is invalid".into());
                    }
                    let description = feed
                        .description()
                        .block(before.block.into())
                        .call()
                        .await
                        .unwrap_or_else(|_| "Description unavailable".into())
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(120)
                        .collect();
                    legs.push(FeedObservation {
                        feed: leg.feed,
                        description,
                        decimals,
                        answer_raw: round.answer.to_string(),
                        updated_at: updated,
                    });
                }
                Ok(Validation {
                    targets: None,
                    feed_evidence: Some(FeedEvidence {
                        token_decimals,
                        legs,
                    }),
                })
            };
            tokio::time::timeout(std::time::Duration::from_secs(15), check)
                .await
                .map_err(|_| "Feed validation timed out")?
        }
        Edit::RemoveFeed { token } => {
            if *token == before.state.accounting_currency {
                return Err("The accounting-currency feed cannot be removed here".into());
            }
            Ok(Validation::none())
        }
        Edit::SetSwapper {
            adapter,
            input_token,
            output_token,
            input_amount_raw,
            ..
        } => {
            let adapter = ctx
                .adapters
                .iter()
                .find(|a| a.name() == adapter)
                .ok_or("Quote adapter is unavailable")?;
            let req = crate::quotes::QuoteRequest {
                chain: &before.chain,
                input_token: *input_token,
                output_token: *output_token,
                input_amount: input_amount_raw
                    .parse()
                    .map_err(|_| "Invalid quote amount")?,
                slippage_bps: 50,
                module: before.module,
            };
            let quote =
                tokio::time::timeout(std::time::Duration::from_secs(12), adapter.quote(&req))
                    .await
                    .map_err(|_| "Router verification timed out")?
                    .map_err(|_| "A current router quote is unavailable")?;
            if quote.input_token != *input_token
                || quote.output_token != *output_token
                || quote.input_amount != req.input_amount
                || quote.execution_target.is_zero()
                || quote.approval_target.is_zero()
                || quote.execution_target == before.safe
                || quote.approval_target == before.safe
            {
                return Err("Adapter quote does not match this request".into());
            }
            for target in [quote.approval_target, quote.execution_target] {
                let code = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    provider.get_code_at(target).block_id(before.block.into()),
                )
                .await
                .map_err(|_| "Router code validation timed out")?
                .map_err(|_| "Router code could not be verified")?;
                if code.is_empty() {
                    return Err("Quoted router has no contract code on this network".into());
                }
            }
            Ok(Validation {
                targets: Some(Targets {
                    approval: quote.approval_target,
                    execution: quote.execution_target,
                }),
                feed_evidence: None,
            })
        }
        Edit::RemoveSwapper { .. } => Ok(Validation::none()),
        Edit::SetControl { .. }
        | Edit::SetBridgeLoss { .. }
        | Edit::SetBridgeRecipient { .. }
        | Edit::SetGuardian { .. } => Ok(Validation::none()),
    }
}

fn expected_state(before: &State, edit: &Edit, targets: Option<Targets>) -> Result<State> {
    let mut after = before.clone();
    match edit {
        Edit::SetFeed {
            token,
            first,
            second,
        } => {
            after.feeds.insert(
                *token,
                FeedRoute {
                    registered: true,
                    first: first.feed,
                    second: second.as_ref().map(|s| s.feed).unwrap_or(Address::ZERO),
                },
            );
            for leg in std::iter::once(first).chain(second.iter()) {
                after
                    .feed_thresholds_seconds
                    .insert(leg.feed, leg.staleness_seconds.to_string());
            }
        }
        Edit::RemoveFeed { token } => {
            after.feeds.insert(
                *token,
                FeedRoute {
                    registered: false,
                    first: Address::ZERO,
                    second: Address::ZERO,
                },
            );
        }
        Edit::SetSwapper { id, .. } => {
            after
                .swappers
                .insert(*id, targets.ok_or("Router targets were not verified")?);
        }
        Edit::RemoveSwapper { id } => {
            after.swappers.insert(
                *id,
                Targets {
                    approval: Address::ZERO,
                    execution: Address::ZERO,
                },
            );
        }
        Edit::SetControl { .. }
        | Edit::SetBridgeLoss { .. }
        | Edit::SetBridgeRecipient { .. }
        | Edit::SetGuardian { .. } => controls::apply(&mut after, edit)?,
    }
    if after == *before && !matches!(edit, Edit::SetSwapper { .. }) {
        return Err("These settings are already active".into());
    }
    Ok(after)
}

fn review_hash(review: &Review) -> Result<String> {
    let mut value = review.clone();
    value.id.clear();
    Ok(format!(
        "{:x}",
        keccak256(serde_json::to_vec(&value).map_err(|_| "Review could not be encoded")?)
    ))
}
fn review_path(ctx: &PipelineCtx, id: &str) -> Result<PathBuf> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Review ID is invalid".into());
    }
    Ok(ctx
        .settings
        .state_dir()
        .join("module-settings-reviews")
        .join(format!("{id}.json")))
}
fn write_review(ctx: &PipelineCtx, review: &Review) -> Result<()> {
    let path = review_path(ctx, &review.id)?;
    let parent = path.parent().ok_or("Review path is unavailable")?;
    std::fs::create_dir_all(parent).map_err(|_| "Review directory could not be created")?;
    let md =
        std::fs::symlink_metadata(parent).map_err(|_| "Review directory could not be verified")?;
    if !md.is_dir() || md.file_type().is_symlink() {
        return Err("Review directory must be a local directory".into());
    }
    crate::perms::harden_dir(parent)
        .map_err(|_| "Review directory permissions could not be set")?;
    let bytes = serde_json::to_vec(review).map_err(|_| "Review could not be encoded")?;
    if bytes.len() as u64 > MAX_REVIEW_BYTES {
        return Err("Review is too large".into());
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "Review could not be saved")?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Review could not be saved")?;
    temp.persist_noclobber(path)
        .map_err(|_| "Review already exists; reopen the existing review")?;
    Ok(())
}
fn read_review(ctx: &PipelineCtx, machine: &str, id: &str) -> Result<Review> {
    let path = review_path(ctx, id)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = opts.open(path).map_err(|_| "Review could not be read")?;
    let md = f.metadata().map_err(|_| "Review could not be verified")?;
    if !md.is_file() || md.len() > MAX_REVIEW_BYTES {
        return Err("Review file is invalid".into());
    }
    let mut bytes = Vec::new();
    f.take(MAX_REVIEW_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Review could not be read")?;
    let review: Review = serde_json::from_slice(&bytes).map_err(|_| "Review is invalid")?;
    if review.id != id || review_hash(&review)? != id || review.before.machine != machine {
        return Err("Review identity does not match this Safe".into());
    }
    let cfg = ctx
        .settings
        .machines
        .get(machine)
        .ok_or("Select a configured Safe")?;
    if cfg.safe != review.before.safe
        || cfg.module != review.before.module
        || cfg.chain != review.before.chain
        || crate::chain::chain_id_for(&cfg.chain) != Some(review.before.chain_id)
    {
        return Err("Safe configuration changed; prepare a new review".into());
    }
    Ok(review)
}

/// Resolve a checkout intent locally. This is not evidence of execution or
/// current on-chain state; the planner must perform those checks before use.
pub(crate) fn load_for_checkout(ctx: &PipelineCtx, machine: &str, id: &str) -> Result<Review> {
    let directory = ctx.settings.state_dir().join("module-settings-reviews");
    let metadata =
        std::fs::symlink_metadata(directory).map_err(|_| "Review directory is unavailable")?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Review directory is invalid".into());
    }
    let review = read_review(ctx, machine, id)?;
    if cancelled(ctx, id)? {
        return Err("Review was cancelled".into());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "Current time is unavailable")?
        .as_secs();
    if review.created_at > now || now - review.created_at > REVIEW_LIFETIME_S {
        return Err("Review expired; prepare a new review".into());
    }
    Ok(review)
}

/// Reopen durable reviews after a browser/service restart. Unrelated or old
/// Safe bindings are not returned. This is a local, bounded directory read.
pub fn saved_reviews(ctx: &PipelineCtx, machine: &str) -> Result<Vec<Review>> {
    if !ctx.settings.machines.contains_key(machine) {
        return Err("Select a configured Safe".into());
    }
    let directory = ctx.settings.state_dir().join("module-settings-reviews");
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("Saved settings reviews are unavailable".into()),
    };
    let mut reviews = Vec::new();
    for (n, entry) in entries.enumerate() {
        if n >= 2048 {
            return Err("Settings review history needs maintenance before loading".into());
        }
        let entry = entry.map_err(|_| "Saved settings reviews are unavailable")?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
            continue;
        };
        if let Ok(review) = read_review(ctx, machine, id) {
            reviews.push(review);
        }
    }
    reviews.sort_by_key(|r| std::cmp::Reverse(r.created_at));
    Ok(reviews)
}

/// Whether a settings review that can still be used names this Safe, under any name. A review that
/// can't be read is an error, never "none".
pub(crate) fn open_review_for(ctx: &PipelineCtx, chain_id: u64, safe: Address) -> Result<bool> {
    let unreadable = "Saved settings reviews are unavailable";
    let entries = match std::fs::read_dir(ctx.settings.state_dir().join("module-settings-reviews"))
    {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(unreadable.into()),
    };
    for entry in entries {
        let path = entry.map_err(|_| unreadable)?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let review: Review = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or(unreadable)?;
        if review.before.safe == safe
            && review.before.chain_id == chain_id
            && now().saturating_sub(review.created_at) <= REVIEW_LIFETIME_S
            && !cancelled(ctx, &review.id)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn cancelled(ctx: &PipelineCtx, id: &str) -> Result<bool> {
    let path = review_path(ctx, id)?.with_extension("cancelled");
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("Review cancellation status is unavailable".into()),
    }
}

/// Cancels future exports, not an already downloaded/signed Safe transaction.
/// A caller must explain this distinction; no on-chain permission is changed.
pub fn cancel(ctx: &PipelineCtx, machine: &str, id: &str) -> Result<()> {
    read_review(ctx, machine, id)?;
    let path = review_path(ctx, id)?.with_extension("cancelled");
    if cancelled(ctx, id)? {
        return Ok(());
    }
    let parent = path.parent().ok_or("Review directory is unavailable")?;
    let temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "Review could not be cancelled")?;
    temp.as_file()
        .sync_all()
        .map_err(|_| "Review could not be cancelled")?;
    temp.persist_noclobber(path)
        .map_err(|_| "Review could not be cancelled")?;
    Ok(())
}

pub async fn prepare(
    ctx: &PipelineCtx,
    machine: &str,
    edit: Edit,
    mut selection: Selection,
    expected_base: Option<Snapshot>,
) -> Result<Review> {
    validate_shape(&edit)?;
    refuse_held_bridge_recipient(ctx, &edit)?;
    match &edit {
        Edit::SetFeed { token, .. } | Edit::RemoveFeed { token } => selection.tokens.push(*token),
        Edit::SetSwapper { id, .. } | Edit::RemoveSwapper { id } => selection.swapper_ids.push(*id),
        Edit::SetBridgeLoss { id, .. } => selection.bridge_ids.push(*id),
        Edit::SetBridgeRecipient {
            destination_chain_id,
            recipient,
            ..
        } => selection.bridge_recipients.push(controls::Recipient {
            destination_chain_id: destination_chain_id.clone(),
            recipient: *recipient,
        }),
        Edit::SetGuardian { guardian, .. } => selection.guardians.push(*guardian),
        Edit::SetControl { .. } => {}
    }
    let mut selection = bound_selection(ctx, machine, selection)?;
    let before = inspect_inner(ctx, machine, &selection, &edit_feeds(&edit)).await?;
    selection.tokens.extend(before.state.feeds.keys());
    let selection = clean_selection(selection)?;
    controls::require_base(expected_base.as_ref(), &before, &edit)?;
    let validation = validate_edit(ctx, &before, &edit).await?;
    let after = expected_state(&before.state, &edit, validation.targets)?;
    let edited_feeds = edit_feeds(&edit);
    let affected_known_tokens = before
        .state
        .feeds
        .iter()
        .filter(|(_, r)| edited_feeds.contains(&r.first) || edited_feeds.contains(&r.second))
        .map(|(t, _)| *t)
        .collect();
    let mut warnings = vec!["This is a draft. Existing permissions stay active until you execute the reviewed transaction in your Safe app.".into()];
    match &edit {
        Edit::SetFeed { .. } => warnings.extend([
            "A feed route enables token pricing and can expand which tokens the module permits. Verify the feed denomination and both legs before signing.".into(),
            "Freshness tolerance is shared by every route using the same aggregator, including custom routes outside this inventory.".into(),
        ]),
        Edit::RemoveFeed { .. } => warnings.push("Removing a route can block swaps, position management and valuation that depend on this token. Existing positions are not withdrawn.".into()),
        Edit::SetSwapper { .. } => warnings.push("This changes on-chain approval and execution targets. Local adapter-to-ID mapping is separate and must match after confirmation.".into()),
        Edit::RemoveSwapper { .. } => warnings.push("Swaps using this ID will stop working. No local adapter mapping is deleted automatically.".into()),
        Edit::SetControl { field, value } => {
            warnings.push("These are module controls, separate from agent mandate limits. Position checks and instruction cooldown apply in WALLED mode; swap and bridge checks apply outside OPEN mode. This edit does not change the operating mode.".into());
            if field.is_bps() && value == "10000" { warnings.push("10000 bps allows 100% loss under this tolerance; it does not provide a useful minimum-value bound.".into()); }
        },
        Edit::SetBridgeLoss { bps, .. } => {
            warnings.push("This cap applies per bridge ID outside OPEN mode. It does not install an encoder, make a package route available, or send assets.".into());
            if *bps == 10000 { warnings.push("10000 bps permits a zero minimum output under this tolerance.".into()); }
        },
        Edit::SetGuardian { authorized, .. } => warnings.push(if *authorized { "This lets this protection wallet pause your agent. It can't move funds." } else { "This protection wallet can no longer pause your agent." }.into()),
        Edit::SetBridgeRecipient { allowed, .. } => warnings.push(if *allowed { "This permits the exact recipient on the exact destination chain for guarded bridge transfers. It does not verify destination ownership or install a route." } else { "This removes permission for future guarded bridge transfers to this destination and recipient. In-flight transfers are not cancelled." }.into()),
    }
    let mut review = Review {
        id: String::new(),
        created_at: now(),
        edit,
        selection,
        before,
        after,
        affected_known_tokens,
        warnings,
        feed_evidence: validation.feed_evidence,
    };
    review.id = review_hash(&review)?;
    write_review(ctx, &review)?;
    Ok(review)
}

#[cfg(any(feature = "write", test))]
fn owner_call(review: &Review) -> Result<crate::owner_tx::OwnerCall> {
    let addr = |a: Address| format!("{a:?}");
    let (sig, args, summary) = match &review.edit {
        Edit::SetFeed {
            token,
            first,
            second,
        } => (
            "setFeedRoute(address,address,uint256,address,uint256)",
            vec![
                addr(*token),
                addr(first.feed),
                first.staleness_seconds.to_string(),
                addr(second.as_ref().map(|s| s.feed).unwrap_or(Address::ZERO)),
                second
                    .as_ref()
                    .map(|s| s.staleness_seconds)
                    .unwrap_or(0)
                    .to_string(),
            ],
            "Update the reviewed token feed route and aggregator freshness tolerances",
        ),
        // Verified against MakinaHQ/makina-x MakinaXModule/OracleRegistry.
        // Exact deployed-module support is additionally required by export's
        // fork execution and registered=false postcondition.
        Edit::RemoveFeed { token } => (
            "clearFeedRoute(address)",
            vec![addr(*token)],
            "Remove the reviewed token feed route; positions are not withdrawn",
        ),
        Edit::SetSwapper { id, .. } | Edit::RemoveSwapper { id } => {
            let t = review
                .after
                .swappers
                .get(id)
                .ok_or("Swapper review is incomplete")?;
            (
                "setSwapperTargets(uint16,address,address)",
                vec![id.to_string(), addr(t.approval), addr(t.execution)],
                "Update the reviewed swapper approval and execution targets",
            )
        }
        Edit::SetControl { .. }
        | Edit::SetBridgeLoss { .. }
        | Edit::SetBridgeRecipient { .. }
        | Edit::SetGuardian { .. } => controls::call(&review.edit)?,
    };
    Ok(crate::owner_tx::OwnerCall {
        to: review.before.module,
        sig: sig.into(),
        args,
        summary: summary.into(),
    })
}

#[derive(Serialize)]
pub struct Export {
    pub review_id: String,
    pub tx_builder_json: crate::owner_tx::TxBuilderBatch,
    pub status: &'static str,
}

/// Caller holds the shared send lock for fork-manager isolation. Export does
/// not imply user approval; the Safe must still execute this exact batch.
#[cfg(feature = "write")]
pub async fn export(ctx: &PipelineCtx, machine: &str, id: &str) -> Result<Export> {
    let review = read_review(ctx, machine, id)?;
    if cancelled(ctx, id)? {
        return Err("This review was cancelled; prepare a new review".into());
    }
    if review.created_at > now() || now().saturating_sub(review.created_at) > REVIEW_LIFETIME_S {
        return Err("Review expired; refresh and review the latest settings".into());
    }
    let extra = review
        .before
        .state
        .feed_thresholds_seconds
        .keys()
        .copied()
        .collect::<Vec<_>>();
    let current = inspect_inner(ctx, machine, &review.selection, &extra).await?;
    if review.before.inventory_complete && !current.inventory_complete {
        return Err("Complete active-feed inventory could not be revalidated".into());
    }
    if current.state != review.before.state {
        return Err("Settings changed since review; prepare a new review".into());
    }
    let validation = validate_edit(ctx, &current, &review.edit).await?;
    if expected_state(&current.state, &review.edit, validation.targets)? != review.after {
        return Err("Verified targets changed; prepare a new review".into());
    }
    if review.before.state == review.after {
        return Err(
            "Router targets are already active. Save the local adapter mapping without a Safe transaction".into()
        );
    }
    let call = owner_call(&review)?;
    let (batch, _) = crate::owner_tx::build_batch(
        "Module settings",
        "Owner-reviewed configuration only; no asset transfer",
        current.chain_id,
        current.safe,
        now().saturating_mul(1000),
        &[call],
    )
    .map_err(|_| "Owner transaction could not be built")?;
    let session = crate::owner_tx::sim::SafeForkSession::acquire(
        &ctx.settings,
        &ctx.forks,
        &current.chain,
        current.safe,
    )
    .await
    .map_err(|_| "Settings simulation is unavailable; no transaction was exported")?;
    let check = async {
        let url = session
            .url()
            .parse()
            .map_err(|_| "Settings simulation endpoint is invalid")?;
        // A test build (acceptance-fixtures) sends a transaction only to loopback, as every paced
        // client does; a normal build connects as before.
        #[cfg(feature = "acceptance-fixtures")]
        let provider = ProviderBuilder::new()
            .connect_client(crate::chain::pacing::client(url))
            .erased();
        #[cfg(not(feature = "acceptance-fixtures"))]
        let provider = ProviderBuilder::new().connect_http(url).erased();
        let (_, initial) = read_state(
            &provider,
            current.chain_id,
            current.safe,
            current.module,
            &review.selection,
            &extra,
            crate::onboard::reference_reads::Tuning::from_fork(&ctx.settings.fork),
        )
        .await?;
        if initial != review.before.state {
            return Err("Simulation baseline changed; refresh the review".into());
        }
        session
            .apply(&batch, 0)
            .await
            .map_err(|_| "Settings transaction failed simulation; nothing was exported")?;
        let (_, after) = read_state(
            &provider,
            current.chain_id,
            current.safe,
            current.module,
            &review.selection,
            &extra,
            crate::onboard::reference_reads::Tuning::from_fork(&ctx.settings.fork),
        )
        .await?;
        if after != review.after {
            return Err("Simulation did not produce exactly the reviewed settings".into());
        }
        if let Edit::SetFeed { token, .. } = review.edit {
            let oracle = IOracleRegistry::new(current.module, &provider);
            let price = oracle
                .getReferencePrice(token)
                .call()
                .await
                .map_err(|_| "The proposed route could not price the token in simulation")?;
            if price == U256::ZERO {
                return Err("The proposed route produced zero price".into());
            }
        }
        Ok::<(), Refusal>(())
    }
    .await;
    session.teardown().await;
    check?;
    let latest = inspect_inner(ctx, machine, &review.selection, &extra).await?;
    if cancelled(ctx, id)? {
        return Err("Review cancelled during simulation; nothing was exported".into());
    }
    if latest.state != review.before.state {
        return Err("Settings changed during simulation; prepare a new review".into());
    }
    Ok(Export {
        review_id: id.into(),
        tx_builder_json: batch,
        status: "simulated_awaiting_owner_execution",
    })
}

#[derive(Serialize)]
pub struct Confirmation {
    pub review_id: String,
    pub status: &'static str,
    pub current: Snapshot,
}
pub async fn confirm(ctx: &PipelineCtx, machine: &str, id: &str) -> Result<Confirmation> {
    let review = read_review(ctx, machine, id)?;
    let extra = review
        .before
        .state
        .feed_thresholds_seconds
        .keys()
        .copied()
        .collect::<Vec<_>>();
    let current = inspect_inner(ctx, machine, &review.selection, &extra).await?;
    let status = if current.state == review.after {
        "observed_active"
    } else if cancelled(ctx, id)? {
        "cancelled"
    } else if current.state == review.before.state {
        "awaiting_owner_execution"
    } else {
        "changed_since_review"
    };
    Ok(Confirmation {
        review_id: id.into(),
        status,
        current,
    })
}

pub async fn save_mapping(
    ctx: &PipelineCtx,
    machine: &str,
    id: &str,
    adapter: &str,
    expected: Option<u16>,
) -> Result<()> {
    let review = read_review(ctx, machine, id)?;
    if cancelled(ctx, id)? {
        return Err("Review was cancelled".into());
    }
    let observed = confirm(ctx, machine, id).await?;
    if observed.status != "observed_active" {
        return Err(
            "Confirm the reviewed on-chain targets before editing the local mapping".into(),
        );
    }
    let desired = match &review.edit {
        Edit::SetSwapper {
            id,
            adapter: reviewed_adapter,
            ..
        } if reviewed_adapter == adapter => {
            let checked = validate_edit(ctx, &observed.current, &review.edit).await?;
            if checked.targets.as_ref() != review.after.swappers.get(id) {
                return Err("Current router targets changed; prepare a new review".into());
            }
            Some(*id)
        }
        Edit::RemoveSwapper { id } if expected == Some(*id) => None,
        _ => return Err("Local adapter mapping does not match this review".into()),
    };
    super::rpc_settings::save_mapping_config(&ctx.settings, machine, adapter, desired, expected)
        .await
        .map_err(Refusal::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn control_fixture() -> Review {
        let mut r = fixture();
        r.before.state.controls = Some(controls::ControlState {
            values: BTreeMap::from([
                (controls::Control::SwapLossBps, Some("50".into())),
                (
                    controls::Control::InstructionCooldownSeconds,
                    Some("0".into()),
                ),
            ]),
            bridge_loss_bps: BTreeMap::from([(2, Some("5".into()))]),
            bridge_recipients: vec![controls::RecipientState {
                recipient: controls::Recipient {
                    destination_chain_id: "8453".into(),
                    recipient: Address::repeat_byte(7),
                },
                allowed: Some(false),
            }],
            guardians: vec![controls::GuardianState {
                guardian: Address::repeat_byte(8),
                authorized: Some(true),
            }],
        });
        r
    }
    #[test]
    fn controls_require_current_bound_snapshot_and_preserve_unedited_permissions() {
        let r = control_fixture();
        let edit = Edit::SetControl {
            field: controls::Control::SwapLossBps,
            value: "75".into(),
        };
        assert!(controls::require_base(None, &r.before, &edit).is_err());
        assert!(controls::require_base(Some(&r.before), &r.before, &edit).is_ok());
        for field in ["safe", "module", "chain", "root", "owners", "control"] {
            let mut stale = r.before.clone();
            match field {
                "safe" => stale.safe = Address::repeat_byte(8),
                "module" => stale.module = Address::repeat_byte(8),
                "chain" => stale.chain_id += 1,
                "root" => stale.state.root = B256::ZERO,
                "owners" => stale.state.owners.clear(),
                _ => {
                    stale
                        .state
                        .controls
                        .as_mut()
                        .unwrap()
                        .values
                        .insert(controls::Control::SwapLossBps, Some("1".into()));
                }
            }
            assert!(
                controls::require_base(Some(&stale), &r.before, &edit).is_err(),
                "{field}"
            );
        }
        let mut after = expected_state(&r.before.state, &edit, None).unwrap();
        assert_eq!(
            after.controls.as_ref().unwrap().values[&controls::Control::SwapLossBps],
            Some("75".into())
        );
        after.controls = r.before.state.controls.clone();
        assert_eq!(after, r.before.state);
        let mut unknown = r.before.state.clone();
        unknown
            .controls
            .as_mut()
            .unwrap()
            .values
            .insert(controls::Control::SwapLossBps, None);
        assert!(expected_state(&unknown, &edit, None).is_err());
    }
    /// A cooldown edited from the owner page takes one of setup's choices (OPTIONS_SECONDS), 0
    /// included. An off-list value already on chain, kept as it is, is no change.
    #[test]
    fn a_cooldown_edit_takes_only_setups_choices() {
        let mut r = control_fixture();
        let values = &mut r.before.state.controls.as_mut().unwrap().values;
        values.insert(controls::Control::SwapCooldownSeconds, Some("45".into()));
        values.insert(controls::Control::BridgeCooldownSeconds, Some("120".into()));
        for field in [
            controls::Control::InstructionCooldownSeconds,
            controls::Control::SwapCooldownSeconds,
            controls::Control::BridgeCooldownSeconds,
        ] {
            for bad in ["1", "29", "60", "1801", "3600"] {
                let edit = Edit::SetControl {
                    field,
                    value: bad.into(),
                };
                let err = expected_state(&r.before.state, &edit, None).unwrap_err();
                assert!(
                    err.to_string().contains(
                        "Choose a wait of 30 seconds, 2 minutes, 10 minutes or 30 minutes"
                    ),
                    "{field:?} {bad}: {err}"
                );
            }
            for good in crate::setup::cooldowns::OPTIONS_SECONDS {
                let edit = Edit::SetControl {
                    field,
                    value: good.to_string(),
                };
                match expected_state(&r.before.state, &edit, None) {
                    Ok(_) => {}
                    Err(e) => assert_eq!(e.to_string(), "These settings are already active"),
                }
            }
        }
        // 0 is refused where it is not the value on chain.
        let zero = Edit::SetControl {
            field: controls::Control::SwapCooldownSeconds,
            value: "0".into(),
        };
        let err = expected_state(&r.before.state, &zero, None).unwrap_err();
        assert!(err.to_string().contains("Choose a wait"), "{err}");
        // Kept as it is (0 or 45 on chain): no change, not the refusal.
        for (field, kept) in [
            (controls::Control::InstructionCooldownSeconds, "0"),
            (controls::Control::SwapCooldownSeconds, "45"),
        ] {
            let edit = Edit::SetControl {
                field,
                value: kept.into(),
            };
            let err = expected_state(&r.before.state, &edit, None).unwrap_err();
            assert_eq!(err.to_string(), "These settings are already active");
        }
        // Loss tolerances are not cooldowns: unchanged rule.
        let bps = Edit::SetControl {
            field: controls::Control::SwapLossBps,
            value: "7".into(),
        };
        assert!(expected_state(&r.before.state, &bps, None).is_ok());
    }
    #[test]
    fn control_units_and_bridge_destination_are_exact_and_bounded() {
        for bad in ["-1", "1.5", "1e3", " 50", "01", "10001", ""] {
            assert!(
                validate_shape(&Edit::SetControl {
                    field: controls::Control::SwapLossBps,
                    value: bad.into()
                })
                .is_err(),
                "{bad}"
            );
        }
        for good in ["0", "1", "10000"] {
            assert!(
                validate_shape(&Edit::SetControl {
                    field: controls::Control::SwapLossBps,
                    value: good.into()
                })
                .is_ok()
            );
        }
        let max = U256::MAX.to_string();
        assert!(
            validate_shape(&Edit::SetControl {
                field: controls::Control::BridgeCooldownSeconds,
                value: max
            })
            .is_ok()
        );
        assert!(controls::uint(&format!("{}0", U256::MAX)).is_err());
        let mut r = control_fixture();
        r.edit = Edit::SetBridgeRecipient {
            destination_chain_id: "8453".into(),
            recipient: Address::repeat_byte(7),
            allowed: true,
        };
        r.after = expected_state(&r.before.state, &r.edit, None).unwrap();
        let call = owner_call(&r).unwrap();
        assert_eq!(call.sig, "addRecipient(uint256,address)");
        assert_eq!(call.args[0], "8453");
        assert_eq!(call.to, r.before.module);
        assert_eq!(
            r.after.controls.as_ref().unwrap().bridge_recipients[0].allowed,
            Some(true)
        );
        let wrong_chain = Edit::SetBridgeRecipient {
            destination_chain_id: "1".into(),
            recipient: Address::repeat_byte(7),
            allowed: true,
        };
        assert!(expected_state(&r.before.state, &wrong_chain, None).is_err());
        r.edit = Edit::SetBridgeLoss { id: 2, bps: 50 };
        r.after = expected_state(&r.before.state, &r.edit, None).unwrap();
        assert_eq!(owner_call(&r).unwrap().args, vec!["2", "50"]);
        assert!(
            serde_json::from_str::<Edit>(
                r#"{"kind":"set_control","field":"operating_mode","value":"0"}"#
            )
            .is_err()
        );
    }
    fn fixture() -> Review {
        let safe = Address::repeat_byte(1);
        let token = Address::repeat_byte(2);
        let feed = Address::repeat_byte(3);
        let state = State {
            controls: None,
            module_code_hash: B256::ZERO,
            owners: vec![safe],
            threshold: "1".into(),
            root: B256::repeat_byte(9),
            mode: 2,
            accounting_currency: Address::ZERO,
            feeds: BTreeMap::from([(
                token,
                FeedRoute {
                    registered: true,
                    first: feed,
                    second: Address::ZERO,
                },
            )]),
            feed_thresholds_seconds: BTreeMap::from([(feed, "600".into())]),
            swappers: BTreeMap::new(),
        };
        let edit = Edit::RemoveFeed { token };
        let after = expected_state(&state, &edit, None).unwrap();
        Review {
            id: String::new(),
            created_at: 1,
            edit,
            selection: Selection {
                tokens: vec![token],
                swapper_ids: vec![],
                ..Default::default()
            },
            before: Snapshot {
                machine: "base-safe".into(),
                chain: "base".into(),
                chain_id: 8453,
                safe,
                module: Address::repeat_byte(4),
                block: 1,
                inventory_complete: false,
                inventory_note: "partial".into(),
                state,
            },
            after,
            affected_known_tokens: vec![],
            warnings: vec![],
            feed_evidence: None,
        }
    }
    #[test]
    fn removal_uses_clear_selector_and_preserves_global_thresholds() {
        let review = fixture();
        let call = owner_call(&review).unwrap();
        assert_eq!(call.sig, "clearFeedRoute(address)");
        assert_eq!(call.to, review.before.module);
        assert_eq!(call.args.len(), 1);
        assert_eq!(
            review.after.feed_thresholds_seconds,
            review.before.state.feed_thresholds_seconds
        );
        assert_eq!(review.after.root, review.before.state.root);
        assert_eq!(review.after.mode, 2);
    }
    #[test]
    fn review_identity_binds_safe_chain_targets_and_before_state() {
        let original = fixture();
        let id = review_hash(&original).unwrap();
        let mut changed = original.clone();
        changed.before.safe = Address::repeat_byte(8);
        assert_ne!(id, review_hash(&changed).unwrap());
        changed = original.clone();
        changed.before.chain_id = 999;
        assert_ne!(id, review_hash(&changed).unwrap());
        changed = original.clone();
        changed.after.mode = 0;
        assert_ne!(id, review_hash(&changed).unwrap());
        changed = original;
        changed.before.state.root = B256::ZERO;
        assert_ne!(id, review_hash(&changed).unwrap());
    }
    #[test]
    fn setting_swapper_requires_verified_targets_and_remove_only_changes_selected_id() {
        let mut state = fixture().before.state;
        let t = Targets {
            approval: Address::repeat_byte(8),
            execution: Address::repeat_byte(9),
        };
        state.swappers.insert(1, t.clone());
        state.swappers.insert(3, t.clone());
        let edit = Edit::SetSwapper {
            id: 1,
            adapter: "kyber".into(),
            input_token: Address::repeat_byte(1),
            output_token: Address::repeat_byte(2),
            input_amount_raw: "1000000".into(),
        };
        assert!(expected_state(&state, &edit, None).is_err());
        let after = expected_state(&state, &Edit::RemoveSwapper { id: 1 }, None).unwrap();
        assert_eq!(after.swappers[&3], t);
        assert!(after.swappers[&1].execution.is_zero());
        assert_eq!(after.root, state.root);
    }
    #[test]
    fn input_shapes_refuse_ambiguous_or_unbounded_values() {
        let a = Address::repeat_byte(1);
        let b = Address::repeat_byte(2);
        assert!(
            validate_shape(&Edit::SetFeed {
                token: a,
                first: FeedLeg {
                    feed: b,
                    staleness_seconds: 0
                },
                second: None
            })
            .is_err()
        );
        assert!(
            validate_shape(&Edit::SetSwapper {
                id: 1,
                adapter: "kyber".into(),
                input_token: a,
                output_token: b,
                input_amount_raw: "1.2".into()
            })
            .is_err()
        );
        assert!(
            serde_json::from_str::<Edit>(r#"{"kind":"remove_swapper","id":1,"calldata":"0x00"}"#)
                .is_err()
        );
        assert!(
            clean_selection(Selection {
                tokens: vec![Address::ZERO],
                swapper_ids: vec![],
                ..Default::default()
            })
            .is_err()
        );
    }
    #[test]
    fn feed_edit_preserves_root_mode_and_exposes_shared_tolerance() {
        let token = Address::repeat_byte(1);
        let feed = Address::repeat_byte(2);
        let state = State {
            controls: None,
            module_code_hash: B256::ZERO,
            owners: vec![token],
            threshold: "1".into(),
            root: B256::repeat_byte(9),
            mode: 2,
            accounting_currency: Address::ZERO,
            feeds: BTreeMap::new(),
            feed_thresholds_seconds: BTreeMap::from([(feed, "600".into())]),
            swappers: BTreeMap::new(),
        };
        let edit = Edit::SetFeed {
            token,
            first: FeedLeg {
                feed,
                staleness_seconds: 300,
            },
            second: None,
        };
        let after = expected_state(&state, &edit, None).unwrap();
        assert_eq!(after.root, state.root);
        assert_eq!(after.mode, 2);
        assert_eq!(after.feed_thresholds_seconds[&feed], "300");
        assert!(after.feeds[&token].registered);
        assert!(expected_state(&after, &edit, None).is_err());
    }
}

#[cfg(test)]
mod pinned_read_tests {
    use super::*;
    use alloy::rpc::json_rpc::{ErrorPayload, RpcError};
    use alloy::transports::{HttpError, TransportErrorKind};
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    fn http(status: u16) -> alloy::contract::Error {
        alloy::contract::Error::TransportError(RpcError::Transport(TransportErrorKind::HttpError(
            HttpError {
                status,
                body: String::new(),
            },
        )))
    }
    fn resp(code: i64, message: &'static str, data: Option<&str>) -> alloy::contract::Error {
        alloy::contract::Error::TransportError(RpcError::ErrorResp(ErrorPayload {
            code,
            message: message.into(),
            data: data
                .map(|d| serde_json::value::RawValue::from_string(format!("\"{d}\"")).unwrap()),
        }))
    }
    fn tuning() -> crate::onboard::reference_reads::Tuning {
        crate::onboard::reference_reads::Tuning {
            retries: 3,
            backoff: std::time::Duration::from_millis(10),
            budget: std::time::Duration::from_secs(5),
        }
    }
    fn far() -> tokio::time::Instant {
        tokio::time::Instant::now() + std::time::Duration::from_secs(60)
    }

    /// Transient means the transport said so (HTTP status, timeouts, JSON-RPC "slow down" or
    /// missing-state answers without data), never digits or words inside revert data.
    #[test]
    fn only_structure_makes_a_failure_transient() {
        assert!(transient_call(&http(429)));
        assert!(transient_call(&http(503)));
        assert!(transient_call(&http(502)));
        assert!(!transient_call(&http(400)));
        assert!(transient_call(&alloy::contract::Error::TransportError(
            TransportErrorKind::custom_str("error sending request: operation timed out")
        )));
        assert!(transient_call(&resp(-32005, "limit exceeded", None)));
        assert!(transient_call(&resp(-32000, "header not found", None)));
        assert!(transient_call(&resp(-32000, "missing trie node abc", None)));
        // A revert, whatever its data or text holds, is the chain's answer.
        let revert_hex =
            "0x08c379a00000000000000000000000000000000000000000000000000000004290502503";
        assert!(!transient_call(&resp(
            3,
            "execution reverted",
            Some(revert_hex)
        )));
        assert!(!transient_call(&resp(
            -32000,
            "execution reverted: rate limit exceeded",
            None
        )));
        assert!(!transient_call(&resp(
            -32000,
            "header not found",
            Some("0x01")
        )));
        assert!(!transient_call(&resp(-32000, "gas limit exceeded", None)));
    }

    /// A transient failure is asked again; a lasting one is a plain, retryable sentence with the
    /// token and the error only in the detail; a revert is asked once and is not called busy.
    #[tokio::test(start_paused = true)]
    async fn a_transient_read_is_retried_and_a_lasting_one_is_plain_and_retryable() {
        let token = Address::repeat_byte(0x4a);
        let detail = format!("getFeedRoute({token})");
        let what = "the price feed of one of your tokens";
        let tries = AtomicU32::new(0);
        let got = pinned_read(what, &detail, tuning(), far(), || async {
            if tries.fetch_add(1, SeqCst) == 0 {
                Err(http(429))
            } else {
                Ok(7u8)
            }
        })
        .await;
        assert_eq!(got, Ok(7));
        assert_eq!(tries.load(SeqCst), 2);

        let tries = AtomicU32::new(0);
        let why = pinned_read(what, &detail, tuning(), far(), || async {
            tries.fetch_add(1, SeqCst);
            Err::<u8, _>(http(503))
        })
        .await
        .unwrap_err();
        assert_eq!(tries.load(SeqCst), tuning().retries + 1);
        assert!(why.retry);
        assert_eq!(why.sentence, NETWORK_BUSY);
        assert!(!why.sentence.contains("0x"), "owner text has no address");
        let d = why.detail.as_deref().unwrap();
        assert!(d.contains(&token.to_string()) && d.contains("503"), "{d}");

        let tries = AtomicU32::new(0);
        let why = pinned_read(what, &detail, tuning(), far(), || async {
            tries.fetch_add(1, SeqCst);
            Err::<u8, _>(resp(3, "execution reverted", Some("0x4290502503")))
        })
        .await
        .unwrap_err();
        assert_eq!(tries.load(SeqCst), 1, "a revert is asked once");
        assert!(!why.retry);
        assert_eq!(
            why.sentence,
            "Orbit couldn't read the price feed of one of your tokens from your network, so nothing was prepared."
        );
        assert!(why.detail.unwrap().contains("reverted"));
    }

    /// The retries never wait past the read's budget.
    #[tokio::test(start_paused = true)]
    async fn retries_stop_at_the_budget() {
        let tries = AtomicU32::new(0);
        let soon = tokio::time::Instant::now() + std::time::Duration::from_millis(15);
        let why = pinned_read(
            "your module's permissions",
            "allowedInstrRoot()",
            tuning(),
            soon,
            || async {
                tries.fetch_add(1, SeqCst);
                Err::<u8, _>(http(503))
            },
        )
        .await
        .unwrap_err();
        assert!(why.retry);
        assert_eq!(
            tries.load(SeqCst),
            2,
            "one retry fits the budget, the next doesn't"
        );
    }

    /// The newest-block read before a settings read is asked again after a transient failure; a
    /// lasting one answers `network_busy` with `retry: true`.
    #[tokio::test]
    async fn a_transient_newest_block_failure_is_retried_and_mapped() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let stub = rpc::state(4242, 0x11);
        stub.lock().unwrap().busy_for = 1;
        let provider =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub.clone()).await], "configured")
                .unwrap();
        assert_eq!(newest_block(&provider, tuning(), far()).await, Ok(4242));
        assert!(stub.lock().unwrap().requests >= 2, "asked again");

        let stub = rpc::state(4242, 0x11);
        stub.lock().unwrap().http_status = Some(503);
        let provider =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub.clone()).await], "configured")
                .unwrap();
        let why = newest_block(&provider, tuning(), far()).await.unwrap_err();
        assert!(why.retry);
        assert_eq!(why.sentence, NETWORK_BUSY);
        let data = why.agent_data().unwrap();
        assert_eq!(data["code"], "network_busy");
        assert_eq!(data["retry"], true);
        assert!(
            stub.lock().unwrap().requests > tuning().retries as usize,
            "bounded retries were used"
        );
    }

    /// A lasting, non-transient failure of the newest-block read is `settings_read_failed`, asked once.
    #[tokio::test]
    async fn a_lasting_newest_block_failure_is_settings_read_failed() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let stub = rpc::state(4242, 0x11);
        stub.lock().unwrap().http_status = Some(400);
        let provider =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub.clone()).await], "configured")
                .unwrap();
        let why = newest_block(&provider, tuning(), far()).await.unwrap_err();
        assert!(!why.retry);
        assert_eq!(why.agent_data().unwrap()["code"], "settings_read_failed");
        assert!(!why.sentence.contains("0x"));
    }

    /// The network-identity read is retried on a transient failure and a lasting one is
    /// `network_busy`.
    #[tokio::test]
    async fn the_settings_read_retries_the_identity_read() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let read = |provider: RootProvider, deadline| async move {
            read_state_at(
                &provider,
                8453,
                Address::repeat_byte(0x5a),
                Address::repeat_byte(0x6b),
                &Selection::default(),
                &[],
                None,
                tuning(),
                deadline,
            )
            .await
        };
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().busy_for = 1;
        let p = crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "c").unwrap();
        let why = read(p, far()).await.unwrap_err();
        assert_eq!(
            why, "Configured module has no code",
            "got past the identity read"
        );
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().http_status = Some(503);
        let p = crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "c").unwrap();
        let why = read(p, far()).await.unwrap_err();
        assert_eq!(why.agent_data().unwrap()["code"], "network_busy");
        assert!(
            why.detail.as_deref().unwrap().contains("eth_chainId"),
            "{why:?}"
        );
        // One budget: a deadline already spent is busy, not a fresh 25 s.
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().delay_ms = 300;
        let p = crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "c").unwrap();
        let soon = tokio::time::Instant::now() + std::time::Duration::from_millis(50);
        let started = std::time::Instant::now();
        let why = read(p, soon).await.unwrap_err();
        assert!(why.retry, "{why:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// At `inspect_inner_at`: the newest-block read is retried, and a lasting failure is
    /// `network_busy` naming that read.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn inspect_retries_the_newest_block_read() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let inspect_with = |stub: rpc::Stub| async move {
            let url = rpc::serve(stub).await;
            let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
            let dir = tempfile::tempdir().unwrap();
            settings.state_dir = Some(dir.path().into());
            settings.rpc_urls.clear();
            settings.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::from(url.as_str()),
            );
            let ctx =
                crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
            inspect_inner(&ctx, "demo", &Selection::default(), &[]).await
        };
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().http_status = Some(503);
        let why = inspect_with(stub).await.unwrap_err();
        assert_eq!(why.agent_data().unwrap()["code"], "network_busy");
        assert!(
            why.detail.as_deref().unwrap().contains("eth_blockNumber"),
            "{why:?}"
        );
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().busy_for = 1;
        let why = inspect_with(stub.clone()).await.unwrap_err();
        assert!(
            why.detail
                .as_deref()
                .is_none_or(|d| !d.contains("eth_blockNumber")),
            "the newest-block read was asked again and answered: {why:?}"
        );
        assert!(stub.lock().unwrap().requests >= 2);
    }

    #[test]
    fn a_refusal_shows_only_its_sentence() {
        let r: Refusal = "Plain words".into();
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::json!("Plain words")
        );
        assert_eq!(r.to_string(), "Plain words");
        assert!(r == "Plain words");
        assert_eq!(
            r.agent_data(),
            None,
            "an ordinary refusal carries no read data"
        );
        let busy = read_failure("x", "getFeedRoute(t)", "HTTP error 503", true);
        let data = busy.agent_data().unwrap();
        assert_eq!(data["code"], "network_busy");
        assert_eq!(data["retry"], true);
        let failed = read_failure("x", "getFeedRoute(t)", "execution reverted", false);
        assert_eq!(failed.agent_data().unwrap()["code"], "settings_read_failed");
    }
}
