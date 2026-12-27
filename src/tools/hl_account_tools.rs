//! Hyperliquid account-settings actions: present a card and the exact typed
//! data an owner's registered signer wallet signs, verify the pasted signature
//! against that presentation, post to Hyperliquid and read the setting back.
//! Orbit stores presentations, never keys; the state it reports comes from
//! Hyperliquid, never from a submission alone. The exchange leverage set here is
//! a margin schedule, not the mandate cap.
use super::{Service, hl_pause};
use crate::hl_exchange::{self as hl, AccountAction};
use alloy::primitives::Address;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

alloy::sol! {
    #[sol(rpc)]
    interface SettingsSafe { function getOwners() external view returns (address[] memory); }
}

/// Audit M6: the market an account action names. Its Hyperliquid asset
/// index, as before, or its coin symbol, as the other perp tools take it.
#[derive(Clone, Debug, PartialEq, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AssetArg {
    /// The Hyperliquid asset index (get_hyperliquid_account_settings rows[].asset).
    Index(u32),
    /// The coin symbol, e.g. "ETH" ("ETH-PERP" and any letter case are read the same).
    Coin(String),
}

/// Audit M6: an account action as the agent names it. The same shape as
/// [`AccountAction`], with `asset` given as an index or a coin symbol (also
/// accepted as `market`); resolved against Hyperliquid's market list into
/// the exact [`AccountAction`] the card, the signature and the confirmation
/// id carry.
#[derive(Clone, Debug, PartialEq, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RequestedAccountAction {
    SetLeverage {
        #[serde(alias = "market")]
        asset: AssetArg,
        /// true for cross margin, false for isolated.
        cross: bool,
        /// Whole multiplier: 5 is 5×.
        leverage: u32,
    },
    SwitchToIsolated {
        #[serde(alias = "market")]
        asset: AssetArg,
        /// Whole multiplier: 5 is 5×.
        leverage: u32,
    },
    SwitchToCross {
        #[serde(alias = "market")]
        asset: AssetArg,
        /// Whole multiplier: 5 is 5×.
        leverage: u32,
    },
    AddIsolatedMargin {
        #[serde(alias = "market")]
        asset: AssetArg,
        /// USDC in token units ("50" is 50 USDC); `amount` is accepted too (#110).
        #[serde(alias = "amount")]
        usdc: String,
    },
    RemoveIsolatedMargin {
        #[serde(alias = "market")]
        asset: AssetArg,
        /// USDC in token units ("50" is 50 USDC); `amount` is accepted too (#110).
        #[serde(alias = "amount")]
        usdc: String,
    },
}

const UNKNOWN_MARKET: &str =
    "That market is not on Hyperliquid's list. Refresh the markets and choose again.";

/// The asset index a market argument names in `universe` (coin -> (index, max
/// leverage)). A digit string is an index; a symbol matches a coin exactly, else
/// by letter case when only one coin matches, with an optional "-PERP" suffix.
/// Anything else is refused, never guessed.
pub(crate) fn resolve_asset(
    asset: &AssetArg,
    universe: &std::collections::BTreeMap<String, (u32, u64)>,
) -> Result<u32, String> {
    let text = match asset {
        AssetArg::Index(i) => return Ok(*i),
        AssetArg::Coin(c) => c.trim(),
    };
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().map_err(|_| UNKNOWN_MARKET.to_string());
    }
    let coin = text
        .len()
        .checked_sub(5)
        .filter(|&at| text.is_char_boundary(at) && text[at..].eq_ignore_ascii_case("-PERP"))
        .map_or(text, |at| &text[..at]);
    if let Some((index, _)) = universe.get(coin) {
        return Ok(*index);
    }
    let mut folded = universe
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(coin));
    match (folded.next(), folded.next()) {
        (Some((_, (index, _))), None) => Ok(*index),
        _ => Err(format!(
            "{UNKNOWN_MARKET} Name it by its coin symbol (for example \"ETH\") or by its index from get_hyperliquid_account_settings rows[].asset."
        )),
    }
}

impl RequestedAccountAction {
    /// The exact action, with its market resolved in `universe`.
    pub(crate) fn resolve(
        &self,
        universe: &std::collections::BTreeMap<String, (u32, u64)>,
    ) -> Result<AccountAction, String> {
        Ok(match self.clone() {
            Self::SetLeverage {
                asset,
                cross,
                leverage,
            } => AccountAction::SetLeverage {
                asset: resolve_asset(&asset, universe)?,
                cross,
                leverage,
            },
            Self::SwitchToIsolated { asset, leverage } => AccountAction::SwitchToIsolated {
                asset: resolve_asset(&asset, universe)?,
                leverage,
            },
            Self::SwitchToCross { asset, leverage } => AccountAction::SwitchToCross {
                asset: resolve_asset(&asset, universe)?,
                leverage,
            },
            Self::AddIsolatedMargin { asset, usdc } => AccountAction::AddIsolatedMargin {
                asset: resolve_asset(&asset, universe)?,
                usdc,
            },
            Self::RemoveIsolatedMargin { asset, usdc } => AccountAction::RemoveIsolatedMargin {
                asset: resolve_asset(&asset, universe)?,
                usdc,
            },
        })
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresentAccountActionArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // This doc ships in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// `{action: set_leverage, asset, cross, leverage}` | `switch_to_isolated {asset, leverage}` |
    /// `switch_to_cross {asset, leverage}` | `add_isolated_margin {asset, usdc}` | `remove_isolated_margin {asset, usdc}`.
    /// `asset` is the market: its coin symbol ("ETH", as prepare_perp_order's `market`) or
    /// its Hyperliquid asset index (get_hyperliquid_account_settings rows[].asset).
    pub action: RequestedAccountAction,
}

/// rc.31 C7. The agent names a CHANGE. It never hands in a payload, a nonce or
/// a signature — a tool that took one would be the agent talking to Hyperliquid
/// directly with extra steps, and Orbit's key would be signing whatever it
/// was given.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyAccountChangeArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // This doc ships in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// `{action: set_leverage, asset, cross, leverage}` | `switch_to_isolated {asset, leverage}` |
    /// `switch_to_cross {asset, leverage}` | `add_isolated_margin {asset, usdc}` | `remove_isolated_margin {asset, usdc}`.
    /// `asset` is the market: its coin symbol ("ETH", as prepare_perp_order's `market`) or
    /// its Hyperliquid asset index (get_hyperliquid_account_settings rows[].asset).
    pub action: RequestedAccountAction,
    /// The `confirmation_id` this tool returned with the card, passed back
    /// after the user read that card's consequence sentence and said yes.
    ///
    /// NOT a boolean. A bool is a claim the caller makes about itself: it can
    /// be sent on the first call, so no card is ever produced, and it cannot
    /// say WHICH change was agreed to — call one shows 5×, call two sends 40×
    /// and nothing compares them. This id is minted only by a call that
    /// rendered the card, it carries the exact action inside it, and it is
    /// spent on use.
    #[serde(default)]
    pub confirmation_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAgentStoppedArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // This doc ships in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// True stops Orbit from using its Hyperliquid signer for this Safe;
    /// false lets it act again (the owner signs that).
    pub stopped: bool,
    /// Resuming only: the `confirm` reference from the answer that gave the signing link.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Resuming only: the signature the owner pasted back from the signing link.
    #[serde(default)]
    pub signature: Option<String>,
    /// Resuming only, for a contract-wallet owner (EIP-1271): its address.
    #[serde(default)]
    pub signer_address: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitAccountSignatureArgs {
    /// The `presentation_id` from present_hyperliquid_account_action.
    pub presentation_id: String,
    /// The 65-byte hex signature the registered signer wallet produced over the typed data.
    pub signature: String,
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

fn output(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        serde_json::to_string_pretty(&value).map_err(err)?,
    )]))
}

fn short(address: Address) -> String {
    let text = format!("{address:#x}");
    format!("{}…{}", &text[..6], &text[text.len() - 4..])
}

/// The read-only mandate line shown once above the rows, so the exchange
/// setting and the mandate cap are visibly two different things.
pub(crate) fn mandate_cap_line(cap: Option<&str>) -> (String, Option<String>) {
    match cap.map(str::trim) {
        Some(v)
            if !v.is_empty()
                && !v.eq_ignore_ascii_case("none")
                && !v.eq_ignore_ascii_case("no perps") =>
        {
            let shown = cap_shown(v);
            (
                format!("Your leverage limit: up to {shown}× your trading account's value"),
                Some(format!("{shown}× your trading account's value")),
            )
        }
        Some(v) if v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("no perps") => (
            "Your limits allow no perp positions".into(),
            Some("no perps".into()),
        ),
        _ => ("Your leverage limit: not set".into(), None),
    }
}

/// A ratio as written, without trailing fractional zeros: "2.50" → "2.5",
/// "10.00" → "10". Only the fraction is trimmed, so "10" stays 10, never 1.
fn cap_shown(v: &str) -> &str {
    if v.contains('.') {
        v.trim_end_matches('0').trim_end_matches('.')
    } else {
        v
    }
}

/// With no perp leverage limit, the group leverage limit is the one applied to
/// perps, so the line names it instead of "not set".
pub(crate) fn mandate_cap_line_for(
    perp: Option<&str>,
    group: Option<&str>,
) -> (String, Option<String>) {
    match (perp, group.map(str::trim).filter(|g| !g.is_empty())) {
        (None, Some(g)) => {
            let shown = cap_shown(g);
            (
                format!("Your leverage limit: up to {shown}× your trading account's value"),
                Some(format!("{shown}× your trading account's value")),
            )
        }
        _ => mandate_cap_line(perp),
    }
}

fn setting_text(leverage: Option<&crate::reads::hypercore_account::Leverage>) -> String {
    match leverage {
        Some(l) => format!(
            "{} {}×",
            if l.kind == "isolated" {
                "Isolated"
            } else {
                "Cross"
            },
            l.value
        ),
        None => "Not set".into(),
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct MarketRow {
    pub asset: u32,
    pub coin: String,
    pub market: String,
    pub mode: Option<&'static str>,
    pub leverage: Option<u64>,
    pub setting: String,
    pub margin_used_usd: Option<String>,
    pub position_open: bool,
    pub max_leverage: Option<u64>,
}

/// How far apart the pinned block and the agent-list fetch may be and still
/// describe one moment. The same sixty seconds the Core order path allows between
/// its pinned block and its unpinned REST leg.
const OWNER_AGENT_SKEW_S: u64 = 60;

/// The owner set and the agent list as of ONE named block.
pub(crate) struct Registered {
    /// Agents Hyperliquid lists that are also owners at `block`, with the name
    /// Hyperliquid shows.
    pub signers: Vec<(Address, String)>,
    /// The Safe's owners at `block`.
    pub owners: Vec<Address>,
    /// The height both sides were judged at.
    pub block: u64,
    /// Owners Hyperliquid lists whose registration has run out. They are NOT
    /// signers; the count is kept so a surface can say "expired" rather than
    /// "never registered", which are different things to fix.
    pub expired: usize,
    /// Every agent Hyperliquid listed, for the shared signer rule.
    pub agents: Vec<crate::reads::hypercore::ExtraAgent>,
}

impl Registered {
    pub fn addresses(&self) -> Vec<Address> {
        self.signers.iter().map(|(a, _)| *a).collect()
    }
}

/// Which listed agents may actually sign, and how many have lapsed.
///
/// Hyperliquid gives every agent registration an expiry; a lapsed registration is
/// not a registration, so Orbit never transports a signature from a wallet whose
/// authority has run out. The lapsed ones are counted rather than discarded,
/// because "your registration expired" and "you never registered one" send a
/// person to two different places.
pub(crate) fn eligible_signers(
    agents: &[crate::reads::hypercore::ExtraAgent],
    owners: &[Address],
    now_ms: u64,
) -> (Vec<(Address, String)>, usize) {
    // One rule with the settings state and signer status (`hl_agent::signer_view`).
    let view = crate::hl_agent::signer_view(agents, owners, None, now_ms);
    let lapsed = view.lapsed.len();
    (view.owner_signers, lapsed)
}

/// Always false: isolated positions are in the account's margin summary, so
/// every limit already counts them and an isolated market pauses nothing
/// (#158). The fields stay so existing readers keep their shape.
pub(crate) fn agent_orders_paused(_rows: &[MarketRow], _cap: Option<&str>) -> bool {
    false
}

/// The plain, calm owner line for a registered Hyperliquid wallet that is neither
/// Orbit's operator nor a Safe owner: no alarm, no technical term, just what it
/// can do and where to stop it.
pub(crate) const FOREIGN_AGENTS_LINE: &str = "Another app can trade this Hyperliquid account outside your limits. Remove it at Hyperliquid to stop it.";

/// Shown instead of a flag (never alongside one) whenever Orbit knows the
/// registration list but cannot tell which entry on it is its own operator. An
/// unknown operator must never be reported as "another app", and "unknown" must
/// never look the same as "checked, found none" (`foreign_agents: null`, not
/// `[]`). Distinct from `FOREIGN_AGENTS_READ_FAILED_LINE` below: this is only for
/// the case where the registration list itself read fine and the ambiguity is
/// about Orbit's own wallet.
pub(crate) const FOREIGN_AGENTS_UNKNOWN_LINE: &str =
    "Orbit couldn't check which wallets are its own.";

/// Shown when `registered()` itself failed (RPC, chain, or the Hyperliquid agent
/// list unreadable), a cause unrelated to which wallet is Orbit's own, so it must
/// read differently from `FOREIGN_AGENTS_UNKNOWN_LINE` above.
pub(crate) const FOREIGN_AGENTS_READ_FAILED_LINE: &str =
    "Orbit couldn't read which wallets can trade this account.";

/// Every registered Hyperliquid wallet that is neither one of the Safe's owners
/// nor Orbit's own operator: another app's signer, free to trade this account
/// inside whatever its own limits allow, outside this Safe's mandate.
///
/// A registration with a readable expiry already in the past cannot sign for the
/// account any more and is not flagged. An unreadable expiry is treated the
/// opposite way from `hl_agent::signer_view`: this one fails closed by refusing
/// to assume the risk is gone, so an unreadable expiry is still flagged.
///
/// `operator` is a plain `Address`, not `Option<Address>`, so a caller cannot pass
/// `None` through expecting it to come out safe; a caller with no known operator
/// must not call this function at all.
pub(crate) fn foreign_agents<'a>(
    agents: &'a [crate::reads::hypercore::ExtraAgent],
    owners: &[Address],
    operator: Address,
    now_ms: u64,
) -> Vec<&'a crate::reads::hypercore::ExtraAgent> {
    agents
        .iter()
        .filter(|a| !owners.contains(&a.address) && a.address != operator)
        .filter(|a| a.expiry_unreadable || a.valid_until_ms.is_none_or(|until| until > now_ms))
        .collect()
}

/// Whether `operator` is unknown is worth telling the owner about at all: if
/// nothing but owners and (unknowably) the operator itself is registered, there is
/// no one left who could be another app, so staying silent is more accurate. Used
/// only when `operator` itself is not known; it deliberately does not exclude by
/// operator.
fn any_live_non_owner_registration(
    agents: &[crate::reads::hypercore::ExtraAgent],
    owners: &[Address],
    now_ms: u64,
) -> bool {
    agents.iter().any(|a| {
        !owners.contains(&a.address)
            && (a.expiry_unreadable || a.valid_until_ms.is_none_or(|until| until > now_ms))
    })
}

impl Service {
    fn account_identity(
        &self,
        safe: &str,
        expected_safe: Address,
        expected_chain_id: u64,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        let cfg = self.machine_cfg(safe)?;
        if cfg.safe != expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(expected_chain_id)
        {
            return Err(err(
                "The Safe address or chain differs from the configured Safe. Reopen the exact Safe.",
            ));
        }
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return Err(err(format!(
                "Hyperliquid account settings apply to HyperEVM Safes; this Safe is on {}.",
                crate::kit_chain::display_name(&cfg.chain)
            )));
        }
        Ok(cfg)
    }

    fn mandate_cap(&self) -> (String, Option<String>) {
        let caps = self
            .pipeline()
            .mandates
            .active_global()
            .map(|g| g.global.caps.clone());
        let caps = caps.as_ref();
        mandate_cap_line_for(
            caps.and_then(|c| c.max_perp_leverage.as_deref()),
            caps.and_then(|c| c.max_group_leverage.as_deref()),
        )
    }

    /// Owner wallets Hyperliquid lists as agents for the Safe: the only wallets whose
    /// signature Orbit will transport, read at a named block.
    ///
    /// This intersects the Safe's owner set from the chain with Hyperliquid's agent
    /// list over HTTP. The owner set is read at a block Orbit names, and the agent
    /// list, which has no block, is bounded against that block's own timestamp. The
    /// two reads are compared as of one moment or refused; the refusal reaches the
    /// caller as a busy answer, and nothing is transported on an unverified pair.
    async fn registered(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> Result<Registered, &'static str> {
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(|_| "rpc_unavailable")?;
        // One call yields both the height to pin to and the timestamp the HTTP
        // read is measured against.
        let head = alloy::providers::Provider::get_block_by_number(
            provider,
            alloy::eips::BlockNumberOrTag::Latest,
        )
        .await
        .map_err(|_| "owners_unavailable")?
        .ok_or("owners_unavailable")?;
        // The height came through a first-success race, so being consistent at that
        // height is not the same as being current. Judge the head itself.
        if !crate::chain::head_is_recent(head.header.timestamp, crate::chain::clock_now_s()) {
            return Err("owner_read_head_is_stale");
        }
        let block = head.header.number;
        let owners = SettingsSafe::new(cfg.safe, provider)
            .getOwners()
            .block(block.into())
            .call()
            .await
            .map_err(|_| "owners_unavailable")?;
        let (agents, observed_at_ms) = crate::reads::hypercore::extra_agents(cfg.safe).await?;
        if observed_at_ms
            .saturating_div(1000)
            .abs_diff(head.header.timestamp)
            > OWNER_AGENT_SKEW_S
        {
            return Err("owner_and_agent_reads_not_simultaneous");
        }
        let (signers, expired) = eligible_signers(&agents, &owners, crate::reads::hypercore::now());
        Ok(Registered {
            signers,
            owners,
            block,
            expired,
            agents,
        })
    }

    /// A best-effort caption for the portfolio summary and `list_known_positions`
    /// row, from the same trust decision `get_hyperliquid_account_settings` makes
    /// (`registered()` plus `foreign_agents()`), so the two never disagree. `None` on
    /// anything this cannot confirm: no known operator (`foreign_agents` refuses to
    /// run without one), or `registered()` failing for any reason. No added read, no
    /// retry, and never shown as a warning or an error: say nothing rather than guess.
    /// "say nothing rather than guess" rule the rest of this file follows.
    pub(crate) async fn foreign_wallet_caption(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<&'static str> {
        let registered = self.registered(cfg).await.ok()?;
        let operator = self.hl_identity(cfg, Some(&registered.agents))?.address;
        // DIA-3417: Orbit's other wallet (the operator, mid-switch) is Orbit's, not a stranger.
        let orbit = self.orbit_hl_wallets(cfg);
        let agents: Vec<_> = registered
            .agents
            .iter()
            .filter(|a| a.address == operator || !orbit.contains(&a.address))
            .cloned()
            .collect();
        let foreign = foreign_agents(
            &agents,
            &registered.owners,
            operator,
            crate::reads::hypercore::now(),
        );
        (!foreign.is_empty()).then_some(FOREIGN_AGENTS_LINE)
    }

    /// Every market with an open position plus every saved perp market, with
    /// its current margin setting.
    async fn market_rows(
        &self,
        cfg: &crate::settings::MachineConfig,
        universe: &std::collections::BTreeMap<String, (u32, u64)>,
    ) -> Result<Vec<MarketRow>, &'static str> {
        let (positions, _) = crate::reads::hypercore::position_briefs(cfg.safe).await?;
        let mut rows: Vec<MarketRow> = vec![];
        for p in &positions {
            let Some((asset, max)) = universe.get(&p.coin) else {
                continue;
            };
            rows.push(MarketRow {
                asset: *asset,
                coin: p.coin.clone(),
                market: format!("{}-PERP", p.coin),
                mode: p.leverage.as_ref().map(|l| l.kind),
                leverage: p.leverage.as_ref().map(|l| l.value),
                setting: setting_text(p.leverage.as_ref()),
                margin_used_usd: p.margin_used_usd.clone(),
                position_open: true,
                max_leverage: (*max > 0).then_some(*max),
            });
        }
        let saved = crate::perp_markets::load(&self.settings().state_dir(), cfg.safe)
            .ok()
            .flatten()
            .map(|d| d.markets)
            .unwrap_or_default();
        // HIP-3 markets margin on their own dex: their positions are read from that dex, named
        // and numbered by the saved (verified) market identity.
        let hip3_dexes: std::collections::BTreeSet<String> = saved
            .iter()
            .filter(|m| m.dex_index != 0)
            .map(|m| m.market.dex.clone())
            .collect();
        for dex in &hip3_dexes {
            let Ok((positions, _)) =
                crate::reads::hypercore::position_briefs_in(cfg.safe, dex).await
            else {
                continue;
            };
            for p in &positions {
                let Some(m) = saved
                    .iter()
                    .find(|m| &m.market.dex == dex && m.market.name == p.coin)
                else {
                    continue;
                };
                rows.push(MarketRow {
                    asset: m.market.asset_id,
                    coin: p.coin.clone(),
                    market: format!("{}-PERP", p.coin),
                    mode: p.leverage.as_ref().map(|l| l.kind),
                    leverage: p.leverage.as_ref().map(|l| l.value),
                    setting: setting_text(p.leverage.as_ref()),
                    margin_used_usd: p.margin_used_usd.clone(),
                    position_open: true,
                    max_leverage: None,
                });
            }
        }
        for market in saved.iter().take(16) {
            if rows.iter().any(|r| r.coin == market.market.name) {
                continue;
            }
            let Some((asset, max)) = universe.get(&market.market.name) else {
                continue;
            };
            let leverage =
                crate::reads::hypercore::active_asset_leverage(cfg.safe, &market.market.name)
                    .await
                    .unwrap_or(None);
            rows.push(MarketRow {
                asset: *asset,
                coin: market.market.name.clone(),
                market: format!("{}-PERP", market.market.name),
                mode: leverage.as_ref().map(|l| l.kind),
                leverage: leverage.as_ref().map(|l| l.value),
                setting: setting_text(leverage.as_ref()),
                margin_used_usd: None,
                position_open: false,
                max_leverage: (*max > 0).then_some(*max),
            });
        }
        Ok(rows)
    }

    /// A change that was sent but not read back is `pending`. A fresh settings read
    /// that shows the requested setting for that market closes it as `executed`.
    /// Best effort; never fails the read.
    pub(crate) fn close_read_back_rows(
        &self,
        alias: &str,
        cfg: &crate::settings::MachineConfig,
        rows: &[MarketRow],
    ) {
        // Rows are keyed by the canonical machine name; `alias` may differ.
        let mut names: Vec<String> = self
            .settings()
            .machines
            .iter()
            .filter(|(_, c)| c.safe == cfg.safe)
            .map(|(n, _)| n.clone())
            .collect();
        names.push(alias.to_owned());
        let Ok(guard) = self.inner.indexer.lock() else {
            return;
        };
        let Ok(ops) = guard.operations_of_kind("hyperliquid_account_action") else {
            return;
        };
        for op in ops {
            if !names.contains(&op.machine) || op.status != crate::reliability::status::PENDING {
                continue;
            }
            let Ok(d) = serde_json::from_str::<Value>(&op.detail_json) else {
                continue;
            };
            let (Some(market), Some(to)) = (d["market"].as_str(), d["to"].as_str()) else {
                continue;
            };
            if rows.iter().any(|r| r.market == market && r.setting == to) {
                const DONE: &str = "Hyperliquid now shows the setting you asked for.";
                let mut detail = d.clone();
                if detail["activity"].is_object() {
                    detail["activity"]["detail"] = json!(DONE);
                }
                let _ = guard.record_operation(&crate::indexer::store::OperationRow {
                    status: crate::reliability::status::EXECUTED.into(),
                    reason_code: None,
                    reason: Some(DONE.into()),
                    detail_json: detail.to_string(),
                    updated_unix: chrono::Utc::now().timestamp(),
                    ..op
                });
            }
        }
    }

    async fn settings_body(
        &self,
        safe: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Result<Value, McpError> {
        let (cap_line, cap_value) = self.mandate_cap();
        let mut body = json!({
            "route": "hyperliquid_account_settings",
            "safe": safe,
            "safe_address": cfg.safe,
            "chain": cfg.chain,
            "chain_id": 999,
            "mandate_cap": {"line": cap_line, "value": cap_value},
            "valid_for_s": hl::PRESENTATION_TTL_MS / 1000,
        });
        match self.registered(cfg).await {
            Ok(registered) => {
                let signers = registered.addresses();
                body["signers"] = json!(signers);
                body["owners"] = json!(registered.owners);
                // The height both sides were judged at, so a reader can say when this answer
                // was true rather than only that it was.
                body["owners_block"] = json!(registered.block);
                body["expired_registrations"] = json!(registered.expired);
                // The same rule the signer-status view uses (`hl_agent::signer_view`), so
                // Orbit's own operator signer counts, expiry applies, and the stop switch reads
                // `stopped`.
                let operator = self
                    .hl_identity(cfg, Some(&registered.agents))
                    .map(|i| i.address);
                // The same stop rule the signer status uses (reads only).
                let listed_operator =
                    operator.filter(|op| registered.agents.iter().any(|a| a.address == *op));
                let stopped = self.signer_use_stopped(safe, cfg, listed_operator).await;
                let view = crate::hl_agent::signer_view(
                    &registered.agents,
                    &registered.owners,
                    operator,
                    crate::reads::hypercore::now(),
                );
                let state = view.state(stopped);
                body["signer_state"] = json!(state);
                body["orbit_signer_state"] = json!(match (&view.operator, operator) {
                    (Some(_), _) if stopped => "stopped",
                    (Some(_), _) => "registered",
                    (None, Some(op)) if view.lapsed.contains(&op) => "expired",
                    _ => "not_registered",
                });
                body["orbit_signer"] = json!(
                    view.operator
                        .as_ref()
                        .map(|(address, name)| json!({"address": address, "name": name}))
                );
                body["signer_summary"] = match state {
                    "stopped" => json!(crate::hl_agent::SIGNER_STOPPED_SUMMARY),
                    "expired" => json!(crate::hl_agent::SIGNER_EXPIRED_SUMMARY),
                    "registered" if signers.is_empty() => {
                        json!(crate::hl_agent::OPERATOR_READY_SUMMARY)
                    }
                    _ => Value::Null,
                };
                // Any other registered wallet, neither this Safe's owner nor Orbit's operator,
                // from the same agent list above, never a second read. An unknown operator (the
                // read-only build, or no `operator_address` configured) must never flag Orbit's
                // own wallet as "another app": `foreign_agents` cannot be called without a known
                // operator, so this branches first rather than passing `None` through.
                match operator {
                    None => {
                        // Noise only when there is something to be unsure about: a registered,
                        // non-owner wallet that might or might not be Orbit's own. With none at all,
                        // there is nothing another app could be.
                        if any_live_non_owner_registration(
                            &registered.agents,
                            &registered.owners,
                            crate::reads::hypercore::now(),
                        ) {
                            body["foreign_agents"] = Value::Null;
                            body["foreign_agents_line"] = json!(FOREIGN_AGENTS_UNKNOWN_LINE);
                        } else {
                            body["foreign_agents"] = json!([]);
                            body["foreign_agents_line"] = Value::Null;
                        }
                    }
                    Some(op) => {
                        let foreign = foreign_agents(
                            &registered.agents,
                            &registered.owners,
                            op,
                            crate::reads::hypercore::now(),
                        );
                        body["foreign_agents"] = json!(
                            foreign
                                .iter()
                                .map(|a| json!({"address": a.address, "name": a.name}))
                                .collect::<Vec<_>>()
                        );
                        body["foreign_agents_line"] = json!(if foreign.is_empty() {
                            None
                        } else {
                            Some(FOREIGN_AGENTS_LINE)
                        });
                    }
                }
            }
            Err(reason) => {
                body["signers"] = json!([]);
                body["signer_state"] = json!("unknown");
                body["signer_issue"] = json!(reason);
                // Unknown, not "none": whether another app is registered couldn't be checked
                // this time, so it is never reported as clear (`null`, not `[]`). The
                // registration read itself failed here (RPC, chain, or the agent list), a cause
                // unrelated to Orbit's own wallet, so this reads differently from
                // `FOREIGN_AGENTS_UNKNOWN_LINE`.
                body["foreign_agents"] = Value::Null;
                body["foreign_agents_line"] = json!(FOREIGN_AGENTS_READ_FAILED_LINE);
            }
        }
        match crate::reads::hypercore::perp_universe().await {
            Ok(universe) => match self.market_rows(cfg, &universe).await {
                Ok(rows) => {
                    self.close_read_back_rows(safe, cfg, &rows);
                    let paused = agent_orders_paused(&rows, cap_value.as_deref());
                    body["agent_orders_paused"] = json!(paused);
                    body["agent_orders_paused_line"] = Value::Null;
                    body["rows"] = json!(rows);
                    body["rows_state"] = json!("fresh");
                }
                Err(reason) => {
                    body["rows"] = json!([]);
                    body["rows_state"] = json!(if reason == "busy" {
                        "busy"
                    } else {
                        "unavailable"
                    });
                }
            },
            Err(reason) => {
                body["rows"] = json!([]);
                body["rows_state"] = json!(if reason == "busy" {
                    "busy"
                } else {
                    "unavailable"
                });
            }
        }
        body["summary"] = json!(match body["rows_state"].as_str() {
            Some("fresh") =>
                "Each row is the exchange's margin setting for that market; your leverage limit above is a separate limit on what your agent may do.",
            Some("busy") =>
                "Hyperliquid is busy right now. Try again in a minute; nothing was sent.",
            _ =>
                "Hyperliquid could not be read right now; the settings will appear when it answers.",
        });
        Ok(body)
    }
}

/// The result and error cards, by name.
pub(crate) fn card(
    state: &str,
    market: &str,
    setting: &str,
    reason: Option<&str>,
    signer: Option<Address>,
) -> Value {
    let (headline, sentence, primary) = match state {
        "confirmed" => (
            format!("{market} is now {}.", setting.to_lowercase()),
            "Hyperliquid reports the new setting.".to_owned(),
            "Back to markets",
        ),
        "submitted" => (
            "Sent. Confirming with Hyperliquid…".to_owned(),
            "Usually a few seconds; this updates by itself.".to_owned(),
            "Check again",
        ),
        "signer_not_registered" => (
            "This wallet isn't a Hyperliquid signer for this Safe yet.".to_owned(),
            "Register it first; it takes one owner approval.".to_owned(),
            "Register a signer",
        ),
        // A registration that ran out is a different thing to fix; "not a signer yet"
        // would send someone looking for a mistake they did not make. This is a read
        // result, not a failed action, so it answers what stops working: leverage and
        // margin, which is what this signer covers; it is not trading.
        "signer_expired" => (
            "This Safe's Hyperliquid signer registration has run out.".to_owned(),
            "Your agent can't adjust leverage or margin for this Safe until an owner wallet is registered again; it takes one owner approval."
                .to_owned(),
            "Register a signer",
        ),
        "signer_mismatch" => (
            "That signature isn't from the registered signer.".to_owned(),
            format!(
                "Sign with {}, or register the wallet you used.",
                signer.map(short).unwrap_or_else(|| "the registered signer".into())
            ),
            "Try again",
        ),
        "wrong_kind" => (
            "That signature is the wrong kind.".to_owned(),
            "This change needs a structured (typed-data) signature; a text-message signature can't be used. Sign it with your wallet's prompt or the command line.".to_owned(),
            "Prepare again",
        ),
        "expired" => (
            "This request expired.".to_owned(),
            "Nothing was sent. Prepare it again; settings haven't changed.".to_owned(),
            "Prepare again",
        ),
        "rejected" => (
            "Hyperliquid didn't accept the change.".to_owned(),
            match reason {
                Some(r) => format!("Nothing changed. {r}"),
                None => "Nothing changed.".to_owned(),
            },
            "Try again",
        ),
        "busy" => (
            "Hyperliquid is busy right now.".to_owned(),
            "Try again in a minute; nothing was sent.".to_owned(),
            "Try again",
        ),
        "open_orders" => (
            "Open orders are in the way.".to_owned(),
            format!("Cancel {market} orders first, then switch the margin mode."),
            "Open positions",
        ),
        "nonce" => (
            "This signer was used from another app just now.".to_owned(),
            "Prepare the change again; nothing was sent twice.".to_owned(),
            "Prepare again",
        ),
        "unreachable" => (
            "Hyperliquid could not be reached.".to_owned(),
            "Nothing was sent. Try again in a minute.".to_owned(),
            "Try again",
        ),
        // `unconfirmed`, and any state without words of its own: never "nothing was sent".
        _ => (
            "Hyperliquid didn't answer.".to_owned(),
            "This may have gone through. Check your Hyperliquid account before trying again."
                .to_owned(),
            "Check again",
        ),
    };
    json!({"state": state, "headline": headline, "sentence": sentence, "primary": primary, "summary": format!("{headline} {sentence}")})
}

#[derive(serde::Serialize, Deserialize)]
struct Preimage {
    safe: Address,
    asset: u32,
    coin: String,
    market: String,
    current: String,
    target: String,
    action: AccountAction,
    nonce_ms: u64,
}

#[tool_router(router = hl_account_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. The Safe's Hyperliquid account settings: the mandate's perp cap as a separate read-only line, the registered signer wallets (owner wallets Hyperliquid lists as agents), and one row per market with the exchange's current margin setting (cross/isolated and leverage), margin used and whether a position is open (agent_orders_paused is always false: an isolated market pauses nothing). Pass safe, expected_safe and expected_chain_id."
    )]
    pub(crate) async fn get_hyperliquid_account_settings(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.account_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        output(self.settings_body(&args.safe, &cfg).await?)
    }

    #[tool(
        description = "HEADLESS SIGNING step 1 of 2 (Hyperliquid account action). SHOW the card for one account-settings action (set leverage, switch cross/isolated, add or remove isolated margin): headline, rows, the consequence sentence the user must read, and the EXACT EIP-712 typed data the registered signer wallet signs (`signing.kind` = eip712; the wallet's typed-data prompt or `cast wallet sign --data`; a plain text-message signature cannot be used). Show the consequence sentence and get explicit approval before the user signs. Returns a presentation_id valid for five minutes. Pass safe, expected_safe, expected_chain_id and action."
    )]
    pub(crate) async fn present_hyperliquid_account_action(
        &self,
        Parameters(args): Parameters<PresentAccountActionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.account_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        let registered = self.registered(&cfg).await.map_err(|_| {
            err("Hyperliquid is busy right now. Try again in a minute; nothing was sent.")
        })?;
        let named = &registered.signers;
        let signers: Vec<Address> = registered.addresses();
        if signers.is_empty() {
            let state = if registered.expired > 0 {
                "signer_expired"
            } else {
                "signer_not_registered"
            };
            return output(card(state, "", "", None, None));
        }
        let universe = crate::reads::hypercore::perp_universe()
            .await
            .map_err(|_| {
                err("Hyperliquid is busy right now. Try again in a minute; nothing was sent.")
            })?;
        // The market by its index or its coin symbol.
        let action = args.action.resolve(&universe).map_err(err)?;
        let asset = action.asset();
        let Some((coin, (_, max))) = universe.iter().find(|(_, (index, _))| *index == asset) else {
            return Err(err(UNKNOWN_MARKET));
        };
        if let AccountAction::SetLeverage { leverage, .. }
        | AccountAction::SwitchToIsolated { leverage, .. }
        | AccountAction::SwitchToCross { leverage, .. } = &action
            && *max > 0
            && u64::from(*leverage) > *max
        {
            return Err(err(format!(
                "Leverage above the market's maximum of {max}×."
            )));
        }
        let rows = self.market_rows(&cfg, &universe).await.unwrap_or_default();
        let current = rows
            .iter()
            .find(|r| r.asset == asset)
            .map(|r| r.setting.clone())
            .unwrap_or_else(|| "Not set".into());
        let market = format!("{coin}-PERP");
        let (_, cap_value) = self.mandate_cap();
        let shown = action.card(&market, &current, cap_value.as_deref());
        let pack = action.to_pack().map_err(err)?;
        let nonce_ms = crate::reads::hypercore::now();
        let connection = hl::connection_id(&pack, nonce_ms);
        let digest = hl::signing_hash(connection);
        let preimage = Preimage {
            safe: cfg.safe,
            asset,
            coin: coin.clone(),
            market: market.clone(),
            current: current.clone(),
            target: shown.setting_to.clone(),
            action: action.clone(),
            nonce_ms,
        };
        let presentation_id = self.presentations().present(
            crate::onboard::headless::Subject::HyperliquidAction {
                safe: cfg.safe,
                asset,
                nonce_ms,
            },
            digest,
            serde_json::to_vec(&preimage).map_err(err)?,
        );
        let typed = hl::typed_data(connection);
        let typed_text = serde_json::to_string(&typed).map_err(err)?;
        output(json!({
            "stage": "presented",
            "presentation_id": presentation_id,
            "valid_for_s": hl::PRESENTATION_TTL_MS / 1000,
            "card": {
                "headline": shown.headline,
                "rows": {
                    "safe": format!("{} · {}", args.safe, crate::kit_chain::display_name(&cfg.chain)),
                    "market": market,
                    "setting": format!("{current} → {}", shown.setting_to),
                    "signers": signers.iter().map(|s| format!("{s:#x}")).collect::<Vec<_>>(),
                    "signer_names": named.iter().map(|(a, n)| json!({"address": a, "name": n})).collect::<Vec<_>>(),
                    "valid_for": "Valid for 5 minutes",
                },
                "consequence": shown.consequence,
                "agent_orders_paused": shown.agent_orders_paused,
            },
            "message_to_sign": format!("{digest:#x}"),
            "typed_data": typed,
            "signing": {
                "kind": "eip712",
                "typed_data": typed,
                "wallet_prompt": "eth_signTypedData_v4 with the typed_data above, from the registered signer wallet",
                "cast_command": format!("cast wallet sign --data '{typed_text}'"),
                "etherscan_supported": false,
                "note": "This request looks different from a mandate signature: it is a structured Hyperliquid message, so your wallet shows fields instead of a text digest. A plain text-message signature can't be used.",
            },
            "technical": {"action": action, "nonce": nonce_ms, "connection_id": format!("{connection:#x}")},
            "next": "show the consequence sentence, get explicit approval, have the registered signer wallet sign the typed data, then submit_hyperliquid_account_signature { presentation_id, signature }",
        }))
    }

    #[tool(
        description = "WRITE. Apply one Hyperliquid account change (leverage, cross/isolated, isolated margin) using ORBIT's own registered Hyperliquid signer — no wallet, no pasted signature, no 1337 network. Requires that the user has registered Orbit's operator wallet as a Hyperliquid agent for the Safe once (prepare_hyperliquid_signer). Call it FIRST without `confirmation_id` to get the card: headline, the setting row, and the consequence sentence. Show the user that sentence verbatim. A change that raises risk (leverage up, switching to isolated, or moving isolated margin either way) is then refused until you call again with the card's confirmation_id; a change that only lowers risk goes through on the first call. Success is the setting read back, never an HTTP 200. Pass safe, expected_safe, expected_chain_id and action, plus the confirmation_id from the card when one is required."
    )]
    pub(crate) async fn apply_hyperliquid_account_change(
        &self,
        Parameters(args): Parameters<ApplyAccountChangeArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.account_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        // Orbit may act only while the owners' registration of its key stands.
        // Deliberately not `eligible_signers`, which additionally demands the agent be a
        // Safe owner; that rule belongs to the path where a human asserts owner
        // authority by signing (see hl_agent). The stop is asked first, before the
        // operator is resolved and before anything is read over the network, so a busy
        // exchange or a missing key never decides whether a stopped Orbit says it is
        // stopped. An executed signer removal stops Orbit here too.
        self.settle_signer_route(&args.safe, &cfg).await;
        let stop = crate::hl_agent::LocalStop::for_safe(&self.settings().state_dir(), cfg.safe);
        if stop.engaged() || crate::hl_monitor::holds_key(&self.settings().state_dir(), cfg.safe) {
            // The real cause, from Hyperliquid's own list. The stop is still the answer
            // when that list can't be read.
            if self.stop_cause(&cfg).await == crate::hl_agent::StopCause::NotRegistered {
                return output(json!({
                    "state": "kit_not_registered",
                    "headline": "Orbit cannot change Hyperliquid settings",
                    "sentence": crate::hl_agent::NOT_REGISTERED_SENTENCE,
                    "next": crate::hl_agent::REGISTER_AGAIN_NEXT,
                }));
            }
            return output(json!({
                "state": "stopped",
                "headline": "Orbit has been stopped from changing Hyperliquid settings",
                "sentence": "Orbit has stopped using its Hyperliquid key for this Safe, so it made no change. Nothing was sent.",
                "next": format!("{} Its registration at Hyperliquid stays as it is.", crate::hl_agent::RESUME_NEXT),
            }));
        }
        let (agents, _) = crate::reads::hypercore::extra_agents(cfg.safe)
            .await
            .map_err(|_| {
                err("Hyperliquid is busy right now. Try again in a minute; nothing was sent.")
            })?;
        // DIA-3417: Orbit's separate Hyperliquid key, or the operator where it alone is
        // registered (before 0.1.16).
        let identity = self
            .hl_identity(&cfg, Some(&agents))
            .ok_or_else(|| err("Orbit has no Hyperliquid key or operator wallet set up here, so it has nothing registered with Hyperliquid."))?;
        let operator = identity.address;
        let now_ms = crate::reads::hypercore::now();
        if let Err(why) = crate::hl_agent::operator_is_registered(&agents, operator, now_ms) {
            let (sentence, next) = self.signer_not_registered(&args.safe, &cfg).await;
            return output(json!({
                "state": "kit_not_registered",
                "headline": "Orbit cannot change Hyperliquid settings yet",
                "sentence": sentence.unwrap_or(why),
                "next": next.unwrap_or_else(|| "prepare_hyperliquid_signer registers Orbit's wallet in one owner-approved Safe transaction. After that, changes like this one need no wallet.".into()),
            }));
        }

        let universe = crate::reads::hypercore::perp_universe()
            .await
            .map_err(|_| {
                err("Hyperliquid is busy right now. Try again in a minute; nothing was sent.")
            })?;
        // The market by its index or its coin symbol.
        let action = args.action.resolve(&universe).map_err(err)?;
        let asset = action.asset();
        let Some((coin, (_, max))) = universe.iter().find(|(_, (index, _))| *index == asset) else {
            return Err(err(UNKNOWN_MARKET));
        };
        if let AccountAction::SetLeverage { leverage, .. }
        | AccountAction::SwitchToIsolated { leverage, .. }
        | AccountAction::SwitchToCross { leverage, .. } = &action
            && *max > 0
            && u64::from(*leverage) > *max
        {
            return Err(err(format!(
                "Leverage above the market's maximum of {max}×."
            )));
        }
        // A failed read must not become a stated starting point: `market_rows` fails
        // when Hyperliquid is busy, and defaulting it would put "Not set" on the card
        // the user consents against and in the ledger's `from` field.
        let rows = match self.market_rows(&cfg, &universe).await {
            Ok(rows) => rows,
            Err(_) => {
                return Err(err(
                    "Hyperliquid did not say what this market is set to right now, so Orbit cannot show you what would change. Try again in a minute; nothing was sent.",
                ));
            }
        };
        let row = rows.iter().find(|r| r.asset == asset);
        // No row for a market the exchange did report on is a real "not set", which is
        // different from not having been able to ask.
        let current = row
            .map(|r| r.setting.clone())
            .unwrap_or_else(|| "Not set".into());
        let market = format!("{coin}-PERP");
        let (_, cap_value) = self.mandate_cap();
        let shown = action.card(&market, &current, cap_value.as_deref());
        let card_json = json!({
            "headline": shown.headline,
            "rows": {
                "safe": format!("{} · {}", args.safe, crate::kit_chain::display_name(&cfg.chain)),
                "market": market,
                "setting": format!("{current} → {}", shown.setting_to),
                "signed_by": "Orbit's registered Hyperliquid signer",
            },
            "consequence": shown.consequence,
            "agent_orders_paused": shown.agent_orders_paused,
        });

        // Consent. The starting point comes from the exchange; when it could not be
        // read, nothing is treated as a reduction and nothing is treated as already
        // being on cross margin.
        let current_setting = row.and_then(|r| {
            Some(crate::hl_agent::CurrentSetting {
                cross: r.mode? == "cross",
                leverage: u32::try_from(r.leverage?).ok()?,
            })
        });
        let asks = crate::hl_agent::needs_a_human_click(&action, current_setting);
        // Before the card, so nobody says yes to what a pause then holds back, and before a yes is
        // spent. The one change that doesn't ask goes through while paused, whatever can be read.
        if asks {
            let pause = hl_pause::either(&self.pipeline(), &cfg).await;
            if let Some(held) = hl_pause::refusal(pause) {
                return output(held);
            }
        }
        if asks {
            // The agreement is to this change, and it has to exist before it can be given.
            // Minting it here is the only way to get one.
            match args.confirmation_id.as_deref() {
                None => {
                    // The digest is the presentation's integrity field; the action inside the
                    // preimage is what the comparison uses, because the nonce differs between the
                    // two calls.
                    let packed = action.to_pack().map_err(err)?;
                    let digest = hl::signing_hash(hl::connection_id(&packed, now_ms));
                    let confirmation_id = self.presentations().present(
                        crate::onboard::headless::Subject::HyperliquidAction {
                            safe: cfg.safe,
                            asset,
                            nonce_ms: now_ms,
                        },
                        digest,
                        serde_json::to_vec(&action).map_err(err)?,
                    );
                    return output(json!({
                        "state": "confirmation_required",
                        "card": card_json,
                        "confirmation_id": confirmation_id,
                        "valid_for_s": hl::PRESENTATION_TTL_MS / 1000,
                        "next": "show the consequence sentence above verbatim, get the user's explicit yes, then call this tool again with the SAME action and this confirmation_id",
                    }));
                }
                Some(id) => {
                    let agreed = self.presentations().recall(id).map_err(|_| {
                        err("That confirmation has expired or was already used. Ask for the change again to see the current card.")
                    })?;
                    let crate::onboard::headless::Subject::HyperliquidAction {
                        safe: agreed_safe,
                        asset: agreed_asset,
                        ..
                    } = agreed.subject
                    else {
                        return Err(err("That confirmation is for something else entirely."));
                    };
                    let agreed_action: AccountAction = serde_json::from_slice(&agreed.preimage)
                        .map_err(|_| err("That confirmation could not be read."))?;
                    // The change signed must be the change agreed to, field for field, on the same
                    // Safe and the same market.
                    if agreed_safe != cfg.safe || agreed_asset != asset || agreed_action != action {
                        return Err(err(
                            "That confirmation was for a different change, so nothing was sent. Ask for this change again and confirm the card it shows.",
                        ));
                    }
                    // Spent, so one yes cannot authorise two changes.
                    let _ = self.presentations().consume(id);
                }
            }
        }

        let settings = self.settings();
        // The key that signs must be the key whose registration was just proved: `hl_signer`
        // refuses any other (a stale `operator_address` would otherwise prove registration for A
        // and sign with B).
        let signer = self.hl_signer(cfg.safe, identity).await.map_err(err)?;
        let nonces = crate::hl_agent::Nonces::for_agent(&settings.state_dir(), operator);
        let signed =
            crate::hl_agent::sign_account_action(&action, signer.as_ref(), &nonces, now_ms)
                .await
                .map_err(err)?;
        let preimage = Preimage {
            safe: cfg.safe,
            asset,
            coin: coin.clone(),
            market: market.clone(),
            current: current.clone(),
            target: shown.setting_to.clone(),
            action: action.clone(),
            nonce_ms: signed.nonce_ms,
        };
        // The ledger row is keyed by the canonical machine name, resolved the same way
        // the pasted-signature path resolves it (`args.safe` may be an alias), so a
        // Safe's history is not written under two keys.
        let machine = self
            .settings()
            .machines
            .iter()
            .find(|(_, c)| c.safe == cfg.safe && crate::chain::chain_id_for(&c.chain) == Some(999))
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| args.safe.clone());
        // The stop is read again immediately before the send: the first read was
        // several network round trips and a possible KMS call ago, and the stop
        // promises Orbit "will refuse every account change for that Safe". One `stat()`.
        if stop.engaged() || crate::hl_monitor::holds_key(&self.settings().state_dir(), cfg.safe) {
            return output(json!({
                "state": "stopped",
                "headline": "Orbit was stopped while preparing the change",
                "sentence": "Orbit stopped using its Hyperliquid key for this Safe while it was preparing this change, so it did not send it.",
                "next": crate::hl_agent::RESUME_NEXT,
            }));
        }
        // Orbit's own pause again: the yes and the key can have taken a while.
        if asks && let Some(held) = hl_pause::refusal(hl_pause::own(&self.pipeline())) {
            return output(held);
        }
        let mut result = self
            .send_and_record(&machine, &cfg, &preimage, &signed.body, operator, None)
            .await?;
        // A human signature is its own record of what was authorised. When Orbit signs
        // there is no such artefact, so the connection id goes in the answer and,
        // through `send_and_record`, the ledger row.
        result["technical"]["connection_id"] = json!(format!("{:#x}", signed.connection_id));
        result["technical"]["signed_by"] = json!("kit_operator");
        output(result)
    }

    #[tool(
        description = "WRITE. Stop or resume ORBIT's use of its own Hyperliquid signer for one Safe. Stopping is immediate, local, needs no signature and is proven by reading it back: Orbit will refuse every account change for that Safe until resumed. Resuming needs the Safe owner's signature (two calls: the first returns a signing link for the owner; call again with confirm and signature). When Hyperliquid showed orders Orbit didn't send, Orbit stopped its key itself, and resuming is the owner saying they placed them. IMPORTANT, and say this to the user verbatim: it does NOT remove Orbit's registration at Hyperliquid, which is a separate step at the exchange, so the answer reports whether Hyperliquid still lists it. Pass safe, expected_safe, expected_chain_id and stopped (true to stop, false to resume)."
    )]
    pub(crate) async fn set_hyperliquid_agent_stopped(
        &self,
        Parameters(args): Parameters<SetAgentStoppedArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.account_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        let stop = crate::hl_agent::LocalStop::for_safe(&self.settings().state_dir(), cfg.safe);
        if args.stopped {
            stop.engage_deliberate().map_err(err)?;
            // C1: a stop made on purpose stays after "I placed these".
            crate::hl_monitor::note_deliberate_stop(&self.settings().state_dir(), cfg.safe)
                .map_err(err)?;
        } else {
            // DIA-3544: only the owner lets Orbit use its key again.
            let facts =
                super::hl_owner_steps::ResumeFacts::read(&self.settings().state_dir(), cfg.safe);
            let Some(ask) = super::hl_owner_steps::resume_ask(&args.safe, &facts) else {
                return output(json!({
                    "state": "active",
                    "headline": "Orbit can change Hyperliquid settings for this Safe",
                    "sentence": super::hl_owner_steps::done::NOTHING_STOPPED,
                }));
            };
            let answer = super::owner_chat_steps::OwnerAnswer {
                confirm: args.confirm.as_deref(),
                signature: args.signature.as_deref(),
                signer_address: args.signer_address.as_deref(),
            };
            if let Err(asked) = self
                .owner_signed_gate_by("set_hyperliquid_agent_stopped", &ask, &answer)
                .await?
            {
                return Ok(asked);
            }
            self.hl_resume_apply(&args.safe, Some(&ask.facts))
                .map_err(super::owner_chat_steps::refusal)?;
        }
        // What the exchange still says, so the answer never implies the registration
        // itself is gone. A read that fails is reported as a failed read, not as an
        // absence; a bare `null` would read as "not registered", so there are three
        // named answers.
        let wallets = self.orbit_hl_wallets(&cfg);
        let operator = (!wallets.is_empty()).then_some(());
        let (listed, listed_note) = match (
            operator,
            crate::reads::hypercore::extra_agents(cfg.safe).await,
        ) {
            (Some(()), Ok((agents, _))) => (
                json!(agents.iter().any(|a| wallets.contains(&a.address))),
                Value::Null,
            ),
            (Some(_), Err(_)) => (
                Value::Null,
                json!(
                    "Hyperliquid could not be asked just now, so whether it still lists Orbit is unknown — not that it does not."
                ),
            ),
            (None, _) => (
                Value::Null,
                json!(
                    "Orbit has no operator wallet configured, so there is nothing of its own for Hyperliquid to list."
                ),
            ),
        };
        output(json!({
            "state": if args.stopped { "stopped" } else { "active" },
            "headline": if args.stopped {
                "Orbit will not change Hyperliquid settings for this Safe"
            } else {
                "Orbit can change Hyperliquid settings for this Safe again"
            },
            "sentence": if args.stopped {
                "Stopped. Orbit refuses every Hyperliquid account change for this Safe from now on, and it has read that back to be sure."
            } else {
                "Resumed. Orbit will make Hyperliquid account changes for this Safe again, each one showing its consequence first."
            },
            "still_registered_at_hyperliquid": listed,
            "still_registered_unknown_because": listed_note,
            "registration_note": "Stopping Orbit is not the same as removing its signer at Hyperliquid. The registration stays until it is removed at the exchange; until then, anything else holding that key could still use it.",
            "next": if args.stopped {
                "To remove the registration itself, remove the API wallet at Hyperliquid. Orbit does not do that step."
            } else {
                "apply_hyperliquid_account_change makes a change; it shows the consequence first and asks before anything that raises risk."
            },
        }))
    }

    #[tool(
        description = "HEADLESS SIGNING step 2 of 2 (Hyperliquid account action). VERIFY the pasted typed-data signature against the exact presentation, require the signer to be a registered agent that is also a Safe owner, post the action to Hyperliquid, consume the presentation and read the setting back. Refusals name the cause: wrong signature kind (a text-message signature), unregistered or mismatched signer, expired request, Hyperliquid rejection, busy. Never stores a key. Pass presentation_id and signature."
    )]
    pub(crate) async fn submit_hyperliquid_account_signature(
        &self,
        Parameters(args): Parameters<SubmitAccountSignatureArgs>,
    ) -> Result<CallToolResult, McpError> {
        let presentation = match self.presentations().recall(&args.presentation_id) {
            Ok(p) => p,
            Err(_) => return output(card("expired", "", "", None, None)),
        };
        let crate::onboard::headless::Subject::HyperliquidAction { safe, .. } =
            presentation.subject
        else {
            return output(card("expired", "", "", None, None));
        };
        let preimage: Preimage = serde_json::from_slice(&presentation.preimage).map_err(err)?;
        let now_ms = crate::reads::hypercore::now();
        if preimage.safe != safe
            || now_ms.saturating_sub(preimage.nonce_ms) > hl::PRESENTATION_TTL_MS
        {
            return output(card(
                "expired",
                &preimage.market,
                &preimage.target,
                None,
                None,
            ));
        }
        let pack = preimage.action.to_pack().map_err(err)?;
        let connection = hl::connection_id(&pack, preimage.nonce_ms);
        if hl::signing_hash(connection) != presentation.digest {
            return output(card(
                "expired",
                &preimage.market,
                &preimage.target,
                None,
                None,
            ));
        }
        let name = self
            .settings()
            .machines
            .iter()
            .find(|(_, c)| c.safe == safe && crate::chain::chain_id_for(&c.chain) == Some(999))
            .map(|(n, _)| n.clone())
            .ok_or_else(|| err("The presented Safe is no longer configured."))?;
        let cfg = self.machine_cfg(&name)?;
        let (signers, owners, expired) = match self.registered(&cfg).await {
            Ok(registered) => (
                registered.addresses(),
                registered.owners,
                registered.expired,
            ),
            Err(_) => return output(card("busy", &preimage.market, &preimage.target, None, None)),
        };
        let recovered = match hl::recover(&args.signature, connection) {
            Ok(a) => a,
            Err(_) => {
                return Err(err(
                    "That signature couldn't be read. Paste the 65-byte hex your wallet produced.",
                ));
            }
        };
        if !signers.contains(&recovered) {
            if let Some(personal) = hl::recovers_as_personal_sign(&args.signature, connection)
                && (owners.contains(&personal) || signers.contains(&personal))
            {
                return output(card(
                    "wrong_kind",
                    &preimage.market,
                    &preimage.target,
                    None,
                    None,
                ));
            }
            let state = if !signers.is_empty() {
                "signer_mismatch"
            } else if expired > 0 {
                "signer_expired"
            } else {
                "signer_not_registered"
            };
            return output(card(
                state,
                &preimage.market,
                &preimage.target,
                None,
                signers.first().copied(),
            ));
        }
        let body = hl::request_body(&pack, preimage.nonce_ms, &args.signature)
            .map_err(|_| err("That signature couldn't be read."))?;
        let result = self
            .send_and_record(
                &name,
                &cfg,
                &preimage,
                &body,
                recovered,
                Some(&args.presentation_id),
            )
            .await?;
        output(result)
    }
}

/// The ledger status (and reason code) for a card state. Only
/// `reliability::status` words are ever recorded, so the reliability surface can
/// classify the row: a confirmed change is closed, a change sent but not read
/// back is quietly pending, and a refused one did not happen.
pub(crate) fn recorded_status(card_state: &str) -> (&'static str, Option<&'static str>) {
    use crate::reliability::{reason_code, status};
    match card_state {
        "confirmed" => (status::EXECUTED, None),
        "submitted" => (
            status::PENDING,
            Some(reason_code::ACCOUNT_CHANGE_NOT_READ_BACK),
        ),
        "open_orders" => (status::PRECONDITION_MISSING, Some("open_orders")),
        "nonce" => (status::PRECONDITION_MISSING, Some("nonce")),
        _ => (status::PRECONDITION_MISSING, Some("rejected")),
    }
}

impl Service {
    /// POST one signed account action, read the setting back and write the ledger
    /// row. Shared by the two paths that can reach here (a human's pasted signature,
    /// and Orbit's own), so a change made by the agent is recorded exactly as one
    /// made by a person, and neither path can call an HTTP 200 a success.
    ///
    /// `presentation_id` is `Some` only for the pasted-signature path; the
    /// Orbit-signed path has no presentation to consume.
    async fn send_and_record(
        &self,
        name: &str,
        cfg: &crate::settings::MachineConfig,
        preimage: &Preimage,
        body: &Value,
        signer: Address,
        presentation_id: Option<&str>,
    ) -> Result<Value, McpError> {
        let safe = preimage.safe;
        let consume = || {
            if let Some(id) = presentation_id {
                let _ = self.presentations().consume(id);
            }
        };
        let outcome = match hl::submit(body).await {
            Ok(o) => o,
            Err(_) => {
                return Ok(card(
                    "unreachable",
                    &preimage.market,
                    &preimage.target,
                    None,
                    None,
                ));
            }
        };
        let mut result = match outcome.status {
            "ok" => {
                consume();
                let confirmed = match &preimage.action {
                    AccountAction::AddIsolatedMargin { .. }
                    | AccountAction::RemoveIsolatedMargin { .. } => false,
                    _ => crate::reads::hypercore::active_asset_leverage(safe, &preimage.coin)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|l| setting_text(Some(&l)) == preimage.target),
                };
                card(
                    if confirmed { "confirmed" } else { "submitted" },
                    &preimage.market,
                    &preimage.target,
                    None,
                    None,
                )
            }
            "busy" => card("busy", &preimage.market, &preimage.target, None, None),
            "rejected" => {
                consume();
                let reason = outcome.reason.as_deref();
                let state = match reason {
                    Some(r) if r.starts_with("Open orders") => "open_orders",
                    Some(r) if r.starts_with("This signer was used") => "nonce",
                    Some(r) if r.starts_with("This wallet isn't") => "signer_not_registered",
                    _ => "rejected",
                };
                card(state, &preimage.market, &preimage.target, reason, None)
            }
            // It was sent and no readable answer came back: never "nothing was sent".
            _ => card(
                "unconfirmed",
                &preimage.market,
                &preimage.target,
                None,
                None,
            ),
        };
        result["technical"] =
            json!({"response": outcome.raw, "signer": signer, "nonce": preimage.nonce_ms});
        let status = result["state"].as_str().unwrap_or("unknown");
        if matches!(
            status,
            "confirmed" | "submitted" | "rejected" | "open_orders" | "nonce"
        ) {
            let now = chrono::Utc::now().timestamp();
            let recorded = recorded_status(status);
            let row = crate::indexer::store::OperationRow {
                id: format!("hl-action-{}-{}", preimage.nonce_ms, preimage.asset),
                machine: name.to_owned(),
                kind: "hyperliquid_account_action".into(),
                status: recorded.0.into(),
                reason_code: recorded.1.map(str::to_owned),
                reason: result["sentence"].as_str().map(str::to_owned),
                remediation: None,
                tx_hash: None,
                created_unix: now,
                updated_unix: now,
                detail_json: json!({
                    "label": preimage.action.card(&preimage.market, &preimage.current, None).headline,
                    "market": preimage.market,
                    "from": preimage.current,
                    "to": preimage.target,
                    "signer": signer,
                    "activity": {"category": "operations", "kind": "hyperliquid_account_action", "label": preimage.action.card(&preimage.market, &preimage.current, None).headline, "chain": cfg.chain, "detail": result["sentence"], "transaction_url": Value::Null, "source": "operation"},
                    "response": outcome.raw,
                })
                .to_string(),
            };
            let _ = self.inner.indexer.lock().unwrap().record_operation(&row);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A required `expected_chain_id` says what it is and where it comes from, in the
    /// schema the agent reads, as the optional checks do.
    #[test]
    fn a_required_chain_id_says_where_it_comes_from() {
        for schema in [
            serde_json::to_value(schemars::schema_for!(ApplyAccountChangeArgs)).unwrap(),
            serde_json::to_value(schemars::schema_for!(SetAgentStoppedArgs)).unwrap(),
            serde_json::to_value(schemars::schema_for!(crate::owner::checkout_drafts::Scope))
                .unwrap(),
        ] {
            let doc = schema["properties"]["expected_chain_id"]["description"]
                .as_str()
                .unwrap_or_default();
            assert!(doc.contains("list_safes `chain_id`"), "{schema}");
            assert!(doc.contains("Required"), "{doc}");
        }
        let published = crate::tools::identity_compat::published_schema(
            "get_hyperliquid_account_settings",
            serde_json::to_value(schemars::schema_for!(crate::watchdog_settings::Identity))
                .unwrap()
                .as_object()
                .unwrap(),
        );
        let doc = published["properties"]["expected_chain_id"]["description"]
            .as_str()
            .unwrap();
        assert!(
            doc.starts_with("Optional check") && doc.contains("list_safes `chain_id`"),
            "{doc}"
        );
    }

    /// An account action names its market by coin symbol, as the other perp tools
    /// do, or by index; both resolve to the same exact action. An unknown or
    /// ambiguous name is refused, never guessed.
    #[test]
    fn an_account_action_names_its_market_by_symbol_or_index() {
        let universe: std::collections::BTreeMap<String, (u32, u64)> = [
            ("BTC".to_string(), (0, 40)),
            ("ETH".to_string(), (1, 25)),
            ("kPEPE".to_string(), (7, 10)),
        ]
        .into();
        let parse =
            |v: serde_json::Value| -> RequestedAccountAction { serde_json::from_value(v).unwrap() };
        let want = AccountAction::SetLeverage {
            asset: 1,
            cross: true,
            leverage: 5,
        };
        for asset in [
            serde_json::json!(1),
            serde_json::json!("1"),
            serde_json::json!("ETH"),
            serde_json::json!("eth"),
            serde_json::json!("ETH-PERP"),
        ] {
            let a = parse(
                serde_json::json!({"action":"set_leverage","asset":asset,"cross":true,"leverage":5}),
            );
            assert_eq!(a.resolve(&universe).unwrap(), want, "{asset}");
        }
        let by_market = parse(
            serde_json::json!({"action":"add_isolated_margin","market":"kpepe","amount":"50"}),
        );
        assert_eq!(
            by_market.resolve(&universe).unwrap(),
            AccountAction::AddIsolatedMargin {
                asset: 7,
                usdc: "50".into()
            }
        );
        let unknown =
            parse(serde_json::json!({"action":"switch_to_cross","asset":"DOGE","leverage":3}));
        let e = unknown.resolve(&universe).unwrap_err();
        assert!(e.starts_with(UNKNOWN_MARKET), "{e}");
        assert!(e.contains("rows[].asset"), "{e}");
        // Two coins that differ only by case: the name is not guessed.
        let mut two = universe.clone();
        two.insert("Kpepe".into(), (8, 10));
        assert!(resolve_asset(&AssetArg::Coin("KPEPE".into()), &two).is_err());
        assert_eq!(resolve_asset(&AssetArg::Coin("kPEPE".into()), &two), Ok(7));
        // The published schema says what `asset` is.
        let schema =
            serde_json::to_string(&schemars::schema_for!(PresentAccountActionArgs)).unwrap();
        assert!(schema.contains("coin symbol"), "{schema}");
        assert!(schema.contains("Whole multiplier"), "{schema}");
    }

    /// A sent-not-read-back change closes once settings show it.
    #[tokio::test]
    async fn a_pending_change_closes_when_settings_show_the_requested_value() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mk = |id: &str, to: &str| crate::indexer::store::OperationRow {
            id: id.into(),
            machine: "demo".into(),
            kind: "hyperliquid_account_action".into(),
            status: "pending".into(),
            reason_code: Some("account_change_not_read_back".into()),
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: json!({"market": "ETH-PERP", "to": to}).to_string(),
            created_unix: 1,
            updated_unix: 1,
        };
        {
            let g = svc.inner.indexer.lock().unwrap();
            g.record_operation(&mk("match", "Cross 2×")).unwrap();
            g.record_operation(&mk("nomatch", "Cross 9×")).unwrap();
        }
        let row = MarketRow {
            asset: 1,
            coin: "ETH".into(),
            market: "ETH-PERP".into(),
            mode: Some("cross"),
            leverage: Some(2),
            setting: "Cross 2×".into(),
            margin_used_usd: None,
            position_open: false,
            max_leverage: None,
        };
        let cfg = svc.machine_cfg("demo").unwrap();
        // Called through an ALIAS: rows under the canonical name still close.
        svc.close_read_back_rows("alias", &cfg, &[row]);
        let g = svc.inner.indexer.lock().unwrap();
        let closed = g.get_operation("match").unwrap().unwrap();
        assert_eq!(closed.status, "executed");
        assert!(!closed.reason.unwrap().contains("not read back"));
        assert_eq!(
            g.get_operation("nomatch").unwrap().unwrap().status,
            "pending"
        );
    }

    /// The ledger only ever receives words the reliability taxonomy knows, with the
    /// disposition each card state deserves.
    #[test]
    fn card_states_record_known_statuses_with_the_right_disposition() {
        use crate::reliability::{disposition_for, is_closed};
        for (card_state, closed, disposition) in [
            ("confirmed", true, "silent"),
            ("submitted", false, "inform"),
            ("rejected", false, "notify"),
            ("open_orders", false, "notify"),
            ("nonce", false, "notify"),
        ] {
            let (status, code) = recorded_status(card_state);
            assert_eq!(is_closed(status), closed, "{card_state}");
            assert_eq!(
                disposition_for(status, code, None),
                disposition,
                "{card_state}"
            );
        }
    }

    #[test]
    fn an_isolated_market_pauses_nothing_even_with_a_cap() {
        let row = |mode: &'static str| MarketRow {
            asset: 1,
            coin: "ETH".into(),
            market: "ETH-PERP".into(),
            mode: Some(mode),
            leverage: Some(10),
            setting: "x".into(),
            margin_used_usd: None,
            position_open: true,
            max_leverage: None,
        };
        assert!(!agent_orders_paused(
            &[row("cross"), row("isolated")],
            Some("3× your trading account's value")
        ));
        assert!(!agent_orders_paused(&[row("cross"), row("isolated")], None));
        assert!(!agent_orders_paused(
            &[row("cross")],
            Some("3× your trading account's value")
        ));
    }

    /// A whole-number cap keeps its digits ("10" is 10×, never 1×).
    #[test]
    fn a_whole_number_cap_is_shown_as_written() {
        for (raw, shown) in [
            ("1", "1"),
            ("2", "2"),
            ("10", "10"),
            ("20", "20"),
            ("2.5", "2.5"),
            ("2.50", "2.5"),
            ("10.00", "10"),
        ] {
            assert_eq!(
                mandate_cap_line(Some(raw)).1,
                Some(format!("{shown}× your trading account's value")),
                "{raw}"
            );
            assert_eq!(
                mandate_cap_line_for(None, Some(raw)).1,
                Some(format!("{shown}× your trading account's value")),
                "group {raw}"
            );
        }
    }

    #[test]
    fn the_mandate_cap_line_is_separate_wording_from_the_exchange_setting() {
        assert_eq!(
            mandate_cap_line(Some("3.00")).0,
            "Your leverage limit: up to 3× your trading account's value"
        );
        assert_eq!(
            mandate_cap_line(Some("none")).1.as_deref(),
            Some("no perps")
        );
        assert_eq!(mandate_cap_line(None).1, None);
        // No perp limit, a group limit: the group limit is named.
        assert_eq!(
            mandate_cap_line_for(None, Some("2")).0,
            "Your leverage limit: up to 2× your trading account's value"
        );
        assert_eq!(
            mandate_cap_line_for(None, Some("2.50")).1.as_deref(),
            Some("2.5× your trading account's value")
        );
        // A perp limit, when set, is the one shown; neither is "not set".
        assert_eq!(
            mandate_cap_line_for(Some("3.00"), Some("2")).0,
            mandate_cap_line(Some("3.00")).0
        );
        assert_eq!(mandate_cap_line_for(None, None), mandate_cap_line(None));
        assert_eq!(
            setting_text(Some(&crate::reads::hypercore_account::Leverage {
                kind: "isolated",
                value: 20
            })),
            "Isolated 20×"
        );
        assert_eq!(setting_text(None), "Not set");
    }

    /// An expiry that is read is worth having; one that is parsed and ignored looks
    /// like a control. A lapsed registration signs nothing and is reported as lapsed.
    #[test]
    fn a_registration_that_has_run_out_is_not_a_registration() {
        use crate::reads::hypercore::ExtraAgent;
        let owner = Address::repeat_byte(1);
        let other = Address::repeat_byte(2);
        let stranger = Address::repeat_byte(3);
        let agent = |address, valid_until_ms| ExtraAgent {
            expiry_unreadable: false,
            address,
            name: "kit".into(),
            valid_until_ms,
        };
        let now = 1_000_000;
        let listed = [
            agent(owner, Some(now + 1)),      // still valid
            agent(other, Some(now)),          // expires exactly now: gone
            agent(stranger, Some(now + 100)), // valid, but not an owner
        ];
        let (signers, expired) = eligible_signers(&listed, &[owner, other], now);
        assert_eq!(signers, vec![(owner, "kit".to_owned())]);
        assert_eq!(expired, 1);
        // No expiry at all is the open-ended registration Hyperliquid also
        // returns, and it still signs.
        let (forever, none_expired) = eligible_signers(&[agent(owner, None)], &[owner], now);
        assert_eq!(forever.len(), 1);
        assert_eq!(none_expired, 0);
        // Every registration lapsed: nobody signs, and it is not the same
        // state as never having registered one.
        let (nobody, all_expired) = eligible_signers(&[agent(owner, Some(now - 1))], &[owner], now);
        assert!(nobody.is_empty());
        assert_eq!(all_expired, 1);
    }

    /// An owner whose expiry cannot be read is not a signer on the pasted-signature
    /// path either (same rule as `signer_view`).
    #[test]
    fn an_owner_with_an_unreadable_expiry_is_not_an_eligible_signer() {
        let owner = Address::repeat_byte(1);
        let unreadable = crate::reads::hypercore::ExtraAgent {
            address: owner,
            name: "kit".into(),
            valid_until_ms: None,
            expiry_unreadable: true,
        };
        let (signers, expired) = eligible_signers(&[unreadable], &[owner], 1_000_000);
        assert!(signers.is_empty());
        assert_eq!(expired, 1);
    }

    /// The owner's own signer and Orbit's operator must never be flagged as foreign;
    /// only a third, still-valid registered wallet is.
    #[test]
    fn operator_and_owner_only_is_never_flagged_as_foreign() {
        use crate::reads::hypercore::ExtraAgent;
        let owner = Address::repeat_byte(1);
        let operator = Address::repeat_byte(2);
        let now = 1_000_000;
        let agent = |address| ExtraAgent {
            address,
            name: "kit".into(),
            valid_until_ms: None,
            expiry_unreadable: false,
        };
        let listed = [agent(owner), agent(operator)];
        let foreign = foreign_agents(&listed, &[owner], operator, now);
        assert!(foreign.is_empty(), "{foreign:?}");
    }

    #[test]
    fn a_third_registered_wallet_is_flagged_as_foreign() {
        use crate::reads::hypercore::ExtraAgent;
        let owner = Address::repeat_byte(1);
        let operator = Address::repeat_byte(2);
        let stranger = Address::repeat_byte(3);
        let now = 1_000_000;
        let agent = |address| ExtraAgent {
            address,
            name: "other-app".into(),
            valid_until_ms: None,
            expiry_unreadable: false,
        };
        let listed = [agent(owner), agent(operator), agent(stranger)];
        let foreign = foreign_agents(&listed, &[owner], operator, now);
        assert_eq!(foreign.len(), 1);
        assert_eq!(foreign[0].address, stranger);
    }

    /// A registration with a readable expiry already in the past cannot sign for the
    /// account any more, so it is not flagged.
    #[test]
    fn a_definitely_expired_foreign_wallet_is_not_flagged() {
        use crate::reads::hypercore::ExtraAgent;
        let now = 1_000_000;
        let stranger = ExtraAgent {
            address: Address::repeat_byte(3),
            name: "other-app".into(),
            valid_until_ms: Some(now - 1),
            expiry_unreadable: false,
        };
        assert!(foreign_agents(&[stranger], &[], Address::repeat_byte(0xFF), now).is_empty());
    }

    /// Fail closed the other direction from `signer_view`: an unreadable expiry is
    /// treated as still possibly able to trade, the cautious reading for a warning
    /// (`signer_view` fails closed by refusing to grant trust it cannot verify).
    #[test]
    fn an_unreadable_expiry_foreign_wallet_is_flagged_not_waved_through() {
        use crate::reads::hypercore::ExtraAgent;
        let now = 1_000_000;
        let stranger = ExtraAgent {
            address: Address::repeat_byte(3),
            name: "other-app".into(),
            valid_until_ms: None,
            expiry_unreadable: true,
        };
        let agents = [stranger.clone()];
        let foreign = foreign_agents(&agents, &[], Address::repeat_byte(0xFF), now);
        assert_eq!(foreign, vec![&stranger]);
    }

    #[test]
    fn a_never_expiring_foreign_wallet_is_flagged() {
        use crate::reads::hypercore::ExtraAgent;
        let stranger = ExtraAgent {
            address: Address::repeat_byte(3),
            name: "other-app".into(),
            valid_until_ms: None,
            expiry_unreadable: false,
        };
        assert_eq!(
            foreign_agents(
                std::slice::from_ref(&stranger),
                &[],
                Address::repeat_byte(0xFF),
                1
            )
            .len(),
            1
        );
    }

    /// The owner copy: plain and calm, names no technical term (agent, API
    /// wallet, signer, extraAgents), says another app can trade the
    /// account outside the mandate, and points to where to remove it.
    #[test]
    fn the_foreign_wallet_line_is_plain_calm_and_points_to_removal() {
        let line = FOREIGN_AGENTS_LINE;
        for term in [
            "agent",
            "API wallet",
            "signer",
            "extraAgents",
            "warning",
            "danger",
            "immediately",
            "!",
        ] {
            assert!(
                !line.to_lowercase().contains(&term.to_lowercase()),
                "{line}"
            );
        }
        assert!(line.to_lowercase().contains("another app"));
        // The scope's own words ("outside your limits"), not "mandate", which is
        // product jargon for a non-financial owner.
        assert!(!line.to_lowercase().contains("mandate"));
        assert!(line.to_lowercase().contains("your limits"));
        assert!(line.contains("Hyperliquid"));
        assert!(line.to_lowercase().contains("remove"));
    }

    /// The real "other apps' API wallets" shape (owner-like signer, another app,
    /// never-expires, quoted expiry), captured as a synthetic fixture and run through
    /// `foreign_agents` directly.
    #[test]
    fn foreign_agents_over_the_synthetic_registered_wallets_fixture() {
        const SYNTHETIC_EXTRA_AGENTS: &str =
            include_str!("../../tests/fixtures/real/hyperliquid/extraAgents.synthetic.json");
        let rows: Value = serde_json::from_str(SYNTHETIC_EXTRA_AGENTS).unwrap();
        let owner: Address = "0x1111111111111111111111111111111111111111"
            .parse()
            .unwrap();
        let agents: Vec<crate::reads::hypercore::ExtraAgent> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|row| crate::reads::hypercore::ExtraAgent {
                address: row["address"].as_str().unwrap().parse().unwrap(),
                name: row["name"].as_str().unwrap().to_owned(),
                valid_until_ms: row["validUntil"].as_u64(),
                expiry_unreadable: !row["validUntil"].is_null()
                    && row["validUntil"].as_u64().is_none(),
            })
            .collect();
        // `operator` is a fourth, unrelated address here: this test is about the
        // fixture's owner-exclusion and expiry rules, not about an unknown operator (see
        // the `settings_body`-level tests below for that).
        let foreign = foreign_agents(&agents, &[owner], Address::repeat_byte(0xFF), 1_000_000_000);
        let names: Vec<&str> = foreign.iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"other-app"), "{names:?}");
        assert!(names.contains(&"never-expires"), "{names:?}");
        // Unreadable (quoted-string) expiry: still flagged, fail closed.
        assert!(names.contains(&"quoted-expiry"), "{names:?}");
        assert_eq!(names.len(), 3, "{names:?}");
    }

    #[test]
    fn an_unanswered_change_says_to_check_first() {
        for state in ["unconfirmed", "a state added later"] {
            let c = card(state, "ETH-PERP", "Cross 2×", None, None);
            assert_eq!(
                c["sentence"],
                "This may have gone through. Check your Hyperliquid account before trying again."
            );
            assert!(!c.to_string().contains("Nothing was sent"));
        }
    }

    #[test]
    fn every_result_and_error_card_has_one_headline_one_sentence_one_primary() {
        for state in [
            "confirmed",
            "submitted",
            "signer_not_registered",
            "signer_expired",
            "signer_mismatch",
            "wrong_kind",
            "expired",
            "rejected",
            "busy",
            "open_orders",
            "nonce",
            "unconfirmed",
            "unreachable",
        ] {
            let c = card(
                state,
                "ETH-PERP",
                "Cross 2×",
                Some("Leverage above the market's maximum."),
                Some(Address::repeat_byte(1)),
            );
            assert!(
                c["headline"].as_str().is_some_and(|h| !h.is_empty()),
                "{state}"
            );
            assert!(
                c["sentence"].as_str().is_some_and(|s| !s.is_empty()),
                "{state}"
            );
            assert!(
                c["primary"].as_str().is_some_and(|p| !p.is_empty()),
                "{state}"
            );
        }
        assert_eq!(
            card("confirmed", "ETH-PERP", "Cross 2×", None, None)["headline"],
            "ETH-PERP is now cross 2×."
        );
        assert_eq!(
            card(
                "rejected",
                "ETH-PERP",
                "Cross 2×",
                Some("Leverage above the market's maximum."),
                None
            )["sentence"],
            "Nothing changed. Leverage above the market's maximum."
        );
        assert_eq!(
            card(
                "signer_mismatch",
                "ETH-PERP",
                "",
                None,
                Some(Address::repeat_byte(0x12))
            )["sentence"],
            "Sign with 0x1212…1212, or register the wallet you used."
        );
        assert!(
            card("wrong_kind", "", "", None, None)["sentence"]
                .as_str()
                .unwrap()
                .contains("a text-message signature can't be used")
        );
    }
}

/// The Hyperliquid submit gate's owner set, read at a pinned block, with control
/// arms that stop an over-broad fix passing. Pinning `getOwners()` to a named
/// block only helps if a lagging endpoint refuses a block it has not reached; the
/// mocks model that (an endpoint errors for any block above its own head). A
/// provider that answers such a request at its own head would not be protected.
#[cfg(test)]
mod acceptance_stale_owner_set {
    use alloy::primitives::Address;
    use alloy::sol_types::SolValue;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn kept() -> Address {
        Address::repeat_byte(0xAA)
    }
    fn removed() -> Address {
        Address::repeat_byte(0xBB)
    }
    fn lapsed() -> Address {
        Address::repeat_byte(0xCC)
    }
    fn now_s() -> u64 {
        u64::try_from(chrono::Utc::now().timestamp()).unwrap()
    }

    /// One endpoint at a given head. It refuses any pinned read above its head, as a
    /// lagging node does.
    /// The block at which the owner was actually removed on chain.
    const REMOVAL_BLOCK: u64 = 195;
    /// The chain's real tip, and its block time. An endpoint's head carries the
    /// timestamp of that block, so an endpoint 40 blocks behind reports a head 40
    /// block-times old.
    const TIP: u64 = 200;
    /// A removal that happens only a few blocks below the tip.
    const LATE_REMOVAL: u64 = 195;
    const BLOCK_S: u64 = 2;

    /// The true owner set at a given height. Both endpoints serve this and differ
    /// only in how far they have caught up, as a lagging node does.
    fn owners_at(block: u64) -> Vec<Address> {
        if block >= LATE_REMOVAL.min(REMOVAL_BLOCK) && block >= REMOVAL_BLOCK {
            vec![kept()]
        } else {
            vec![kept(), removed()]
        }
    }

    async fn rpc_endpoint(
        owners: Vec<Address>,
        head: u64,
        delay_ms: u64,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let owners = Arc::new(owners);
        let handler = move |axum::Json(req): axum::Json<Value>| {
            let owners = owners.clone();
            async move {
                if delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
                let id = req["id"].clone();
                let method = req["method"].as_str().unwrap_or("");
                if method == "eth_call" {
                    // Which height was asked for?
                    let at = req["params"][1].as_str().unwrap_or("latest");
                    if at != "latest"
                        && let Ok(n) = u64::from_str_radix(at.trim_start_matches("0x"), 16)
                        && n > head
                    {
                        return axum::Json(json!({"jsonrpc":"2.0","id":id,
                            "error":{"code":-32000,
                                     "message":"header not found"}}));
                    }
                    // `owners` non-empty means "serve this fixed set" (used by the control arms);
                    // empty means "serve the chain's truth at the requested height".
                    let at_n = if at == "latest" {
                        head
                    } else {
                        u64::from_str_radix(at.trim_start_matches("0x"), 16).unwrap_or(head)
                    };
                    let served = if owners.is_empty() {
                        owners_at(at_n)
                    } else {
                        owners.as_ref().clone()
                    };
                    return axum::Json(json!({"jsonrpc":"2.0","id":id,
                        "result": format!("0x{}", alloy::hex::encode(served.abi_encode()))}));
                }
                let result = match method {
                    "eth_chainId" => json!("0x1"),
                    "eth_blockNumber" => json!(format!("0x{head:x}")),
                    "eth_getBlockByNumber" => {
                        let mut b =
                            alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                        b.header.inner.number = head;
                        // Timestamp of THIS block, not of now.
                        b.header.inner.timestamp =
                            now_s().saturating_sub(TIP.saturating_sub(head) * BLOCK_S);
                        serde_json::to_value(b).unwrap()
                    }
                    _ => json!("0x1"),
                };
                axum::Json(json!({"jsonrpc":"2.0","id":id,"result":result}))
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (endpoint, handle)
    }

    async fn info_endpoint(agents: Value) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let agents = Arc::new(Mutex::new(agents));
        let handler = move |axum::Json(req): axum::Json<Value>| {
            let agents = agents.clone();
            async move {
                assert_eq!(req["type"], "extraAgents");
                (
                    axum::http::StatusCode::OK,
                    axum::Json(agents.lock().unwrap().clone()),
                )
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (endpoint, handle)
    }

    async fn service_with(
        dir: &std::path::Path,
        primary: &str,
        secondary: &str,
    ) -> crate::tools::Service {
        let base = crate::tools::tests::offline_service(dir).await;
        let mut settings = base.settings();
        settings.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::Many(vec![primary.to_owned(), secondary.to_owned()]),
        );
        crate::perms::write_private(
            &settings.config_path(),
            toml::to_string(&settings).unwrap().as_bytes(),
        )
        .unwrap();
        crate::tools::Service::new(settings).await.unwrap()
    }

    fn rows(addrs: &[(Address, Option<u64>)]) -> Value {
        Value::Array(
            addrs
                .iter()
                .map(|(a, until)| match until {
                    Some(u) => json!({"address": format!("{a:#x}"), "name":"s", "validUntil": u}),
                    None => json!({"address": format!("{a:#x}"), "name":"s"}),
                })
                .collect(),
        )
    }

    fn has(r: &super::Registered, a: Address) -> bool {
        r.signers.iter().any(|(s, _)| *s == a)
    }

    const FUTURE: u64 = 9_999_999_999_000;

    /// A lagging endpoint must not readmit a removed owner.
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn a_removed_owner_is_never_admitted_by_a_stale_owner_read() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        // One chain, seen at two different depths. The owner was removed at block 180.
        // The fresh endpoint has reached 200 and answers slowly; the lagging one has
        // only reached 160 and answers instantly. Both serve the true owner set for
        // whatever height they are asked about, and both refuse a height they have not
        // reached.
        let (fresh, _f) = rpc_endpoint(vec![], 200, 400).await;
        let (stale, _s) = rpc_endpoint(vec![], 160, 0).await;

        let (info, _i) =
            info_endpoint(rows(&[(kept(), Some(FUTURE)), (removed(), Some(FUTURE))])).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &fresh, &stale).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let got = svc.registered(&cfg).await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };

        match got {
            Err(_) => {}
            Ok(r) => assert!(
                !has(&r, removed()),
                "a wallet removed as an owner was readmitted to the set whose \
                 signatures Orbit transports, on the word of a lagging \
                 endpoint: {:?} at block {}",
                r.signers,
                r.block
            ),
        }
    }

    /// The gate refuses a badly lagging head only incidentally: the agent-skew bound
    /// compares the agent read (always "now") against the head's own timestamp. A
    /// head behind by less than the skew bound does not trip it, and its owner set
    /// is still out of date. Here the owner is removed at 195, the tip is 200, and
    /// the lagging endpoint is at 190, well inside the 60-second bound.
    #[ignore = "rc.30 DISCLOSED LIMITATION, not a fix target: a head inside the sixty-second bound can still be a few blocks behind, so an owner change made in the last minute is invisible. Kept un-deleted so the disclosure has evidence behind it and the next release has its starting point."]
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn a_head_inside_the_skew_bound_can_still_be_out_of_date() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (fresh, _f) = rpc_endpoint(vec![], TIP, 400).await;
        let (stale, _s) = rpc_endpoint(vec![], TIP - 10, 0).await;

        let (info, _i) =
            info_endpoint(rows(&[(kept(), Some(FUTURE)), (removed(), Some(FUTURE))])).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &fresh, &stale).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let got = svc.registered(&cfg).await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };

        match got {
            Err(_) => {}
            Ok(r) => assert!(
                !has(&r, removed()),
                "a head only {}s of block time behind is inside the skew bound, \
                 so nothing refused it, and the owner removed at block {} is \
                 still admitted at block {}: {:?}",
                10 * BLOCK_S,
                LATE_REMOVAL,
                r.block,
                r.signers
            ),
        }
    }

    /// Control: agreeing endpoints must still admit, so a fix that refused whenever
    /// two endpoints were configured cannot pass.
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn an_owner_both_endpoints_agree_on_is_still_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, _a) = rpc_endpoint(vec![kept(), removed()], 200, 400).await;
        let (b, _b) = rpc_endpoint(vec![kept(), removed()], 200, 0).await;

        let (info, _i) =
            info_endpoint(rows(&[(kept(), Some(FUTURE)), (removed(), Some(FUTURE))])).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &a, &b).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let got = svc.registered(&cfg).await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };

        let r = got.expect("agreeing endpoints must not refuse the owner read");
        assert!(
            has(&r, kept()) && has(&r, removed()),
            "both are owners on every endpoint and both are current agents: {:?}",
            r.signers
        );
    }

    /// A lapsed registration must not sign.
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn a_lapsed_agent_registration_is_never_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, _a) = rpc_endpoint(vec![kept(), lapsed()], 200, 0).await;
        let (b, _b) = rpc_endpoint(vec![kept(), lapsed()], 200, 0).await;

        let (info, _i) = info_endpoint(rows(&[
            (kept(), Some(FUTURE)),
            (lapsed(), Some(1_000_000_000_000)),
        ]))
        .await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &a, &b).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let got = svc.registered(&cfg).await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };

        let r = got.expect("agreeing endpoints must not refuse the owner read");
        assert!(
            has(&r, kept()),
            "a current registration must still be admitted: {:?}",
            r.signers
        );
        assert!(
            !has(&r, lapsed()),
            "an agent registration the user allowed to expire was admitted: {:?}",
            r.signers
        );
        assert_eq!(
            r.expired, 1,
            "the lapsed one must be COUNTED, not silently dropped — \
             'your registration expired' and 'you never registered' send a \
             person to two different places"
        );
    }

    fn operator() -> Address {
        Address::repeat_byte(0xDD)
    }

    /// A card asked for by coin symbol and the send asked for by index are the same
    /// change, so the confirmation binds; the same id for another leverage does not.
    /// With no signing key configured the bound send stops right after the binding,
    /// so nothing is signed or sent here.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    async fn a_card_by_symbol_and_a_send_by_index_bind_the_same_action() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let op = operator();
        let far = crate::reads::hypercore::now() + 86_400_000;
        let handler = move |axum::Json(req): axum::Json<Value>| async move {
            let body = match req["type"].as_str() {
                Some("meta") => json!({"universe": [
                    {"name": "BTC", "maxLeverage": 40},
                    {"name": "ETH", "maxLeverage": 25},
                ]}),
                Some("extraAgents") => {
                    json!([{"address": format!("{op:#x}"), "name": "orbit", "validUntil": far}])
                }
                Some("clearinghouseState") => json!({
                    "time": crate::reads::hypercore::now(),
                    "marginSummary": {"accountValue": "0"},
                    "assetPositions": [],
                }),
                _ => json!(null),
            };
            (axum::http::StatusCode::OK, axum::Json(body))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let info = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let _server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };

        let safe = Address::repeat_byte(0x11);
        let mut settings: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nhyperevm = {:?}\n[safes.demo]\nchain = \"hyperevm\"\nsafe = \"{safe:#x}\"\nmodule = \"0x2222222222222222222222222222222222222222\"\noperator_address = \"{op:#x}\"\n",
            dir.join("t.db"),
            dir.join("audit.jsonl"),
            nothing_paused().await,
        ))
        .unwrap();
        settings.state_dir = Some(dir.clone());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        let svc = crate::tools::Service::new(settings).await.unwrap();
        let apply = |action: Value, confirmation_id: Option<String>| {
            let args: super::ApplyAccountChangeArgs = serde_json::from_value(json!({
                "safe": "demo",
                "expected_safe": format!("{safe:#x}"),
                "expected_chain_id": 999,
                "action": action,
                "confirmation_id": confirmation_id,
            }))
            .unwrap();
            svc.apply_hyperliquid_account_change(rmcp::handler::server::wrapper::Parameters(args))
        };
        let card = |r: rmcp::model::CallToolResult| -> Value {
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        };
        let by_symbol = json!({"action":"set_leverage","asset":"ETH","cross":false,"leverage":5});
        let by_index = json!({"action":"set_leverage","asset":1,"cross":false,"leverage":5});

        // The card, asked for by symbol, is for ETH.
        let first = card(apply(by_symbol.clone(), None).await.unwrap());
        assert_eq!(first["state"], "confirmation_required", "{first}");
        assert_eq!(first["card"]["rows"]["market"], "ETH-PERP");
        let id = first["confirmation_id"].as_str().unwrap().to_string();

        // The same id for another leverage on the same market is refused.
        let other = json!({"action":"set_leverage","asset":1,"cross":false,"leverage":6});
        let e = apply(other, Some(id.clone())).await.unwrap_err();
        assert!(e.message.contains("different change"), "{}", e.message);

        // By index, the same change: the binding holds and the send goes on
        // to the signer, which this test has none of.
        let e = apply(by_index.clone(), Some(id.clone())).await.unwrap_err();
        assert!(
            e.message.contains("cannot act itself"),
            "the binding passed: {}",
            e.message
        );
        // Spent on use.
        let e = apply(by_index, Some(id)).await.unwrap_err();
        assert!(
            e.message.contains("expired or was already used"),
            "{}",
            e.message
        );
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    }

    /// A connection that says "no" when it's asked whether the module is paused, and knows nothing else.
    async fn nothing_paused() -> String {
        use crate::chain::module::IMakinaXModule as M;
        use alloy::sol_types::SolCall as _;
        let handler = |axum::Json(req): axum::Json<Value>| async move {
            let call = &req["params"][0];
            let data = call["input"].as_str().or(call["data"].as_str());
            let asked = [
                M::pausedCall::SELECTOR,
                M::suspendedByProviderCall::SELECTOR,
            ]
            .map(alloy::hex::encode_prefixed);
            let mut said = json!({"jsonrpc": "2.0", "id": req["id"]});
            if data.is_some_and(|d| asked.iter().any(|a| d.starts_with(a))) {
                said["result"] = json!(format!("0x{:064x}", 0));
            } else {
                said["error"] = json!({"code": -32000, "message": "no"});
            }
            axum::Json(said)
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    /// Settings must recognise Orbit's own operator signer (listed, not a Safe
    /// owner), apply expiry, and honour the stop switch, with the same answer as the
    /// signer-status view.
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    async fn settings_for(agents: Value, stop: bool) -> (Value, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, _a) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (b, _b) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (info, _i) = info_endpoint(agents.clone()).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &a, &b).await;
        let mut cfg = svc.machine_cfg("demo").unwrap();
        cfg.operator_address = Some(operator());
        if stop {
            crate::hl_agent::LocalStop::for_safe(&svc.settings().state_dir(), cfg.safe)
                .engage()
                .unwrap();
        }
        let body = svc.settings_body("demo", &cfg).await.unwrap();
        // The signer-status rule over the very same agents.
        let parsed = crate::reads::hypercore::extra_agents(cfg.safe)
            .await
            .unwrap()
            .0;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
        let view = crate::hl_agent::signer_view(
            &parsed,
            &[kept()],
            Some(operator()),
            crate::reads::hypercore::now(),
        );
        let standing = crate::tools::hyperliquid_signer_tools::Standing {
            lapsed: view.lapsed.clone(),
            operator: Some(operator()),
            stopped: stop,
            everyone: false,
            step_approved: false,
        };
        let listed: Vec<crate::owner::hyperliquid_signer::Signer> = parsed
            .iter()
            .map(|a| crate::owner::hyperliquid_signer::Signer {
                address: a.address,
                name: a.name.clone(),
            })
            .collect();
        let (state, _, _) = crate::tools::hyperliquid_signer_tools::decide_with(
            Some(&listed),
            &[kept()],
            None,
            crate::reads::hypercore::now(),
            false,
            &standing,
        );
        (body, vec![state])
    }

    /// DIA-3544: stopping is one call; resuming waits for the owner's signature, and with nothing
    /// stopped there is nothing to sign.
    #[tokio::test]
    async fn only_the_owners_signature_resumes_orbits_hyperliquid_key() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let svc = crate::tools::tests::offline_service_with(&dir, |s| {
            let mut cfg = s.machines.remove("demo").unwrap();
            cfg.chain = "hyperevm".into();
            s.rpc_urls.insert(
                "hyperevm".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
            s.machines.insert("demo".into(), cfg);
        })
        .await;
        let safe = Address::with_last_byte(1);
        let args = |stopped: bool| {
            rmcp::handler::server::wrapper::Parameters(super::SetAgentStoppedArgs {
                safe: "demo".into(),
                expected_safe: safe,
                expected_chain_id: 999,
                stopped,
                confirm: None,
                signature: None,
                signer_address: None,
            })
        };
        let stop = crate::hl_agent::LocalStop::for_safe(&dir, safe);
        // Nothing stopped: nothing to sign, nothing changes.
        let r = svc
            .set_hyperliquid_agent_stopped(args(false))
            .await
            .unwrap();
        let text = format!("{r:?}");
        assert!(
            text.contains("NOTHING") || text.contains("already uses"),
            "{text}"
        );
        assert!(!stop.engaged());
        // Stopping is one call.
        let _ = svc.set_hyperliquid_agent_stopped(args(true)).await;
        assert!(stop.engaged());
        // Resuming without the owner's signature asks for it (or refuses) and changes nothing.
        let r = svc.set_hyperliquid_agent_stopped(args(false)).await;
        assert!(stop.engaged(), "still stopped: {r:?}");
        if let Ok(r) = r {
            assert!(format!("{r:?}").contains("needs_owner_signature"), "{r:?}");
        }
    }

    /// An open alert with its stop file missing (the stop write failed): the check holds the key.
    fn alert_without_stop(state: &std::path::Path, safe: Address) {
        let w = crate::hl_monitor::Watch {
            machine: "demo".into(),
            foreign: vec![crate::hl_monitor::Foreign {
                kind: "open_order".into(),
                coin: "BTC".into(),
                oid: Some(99),
                tid: None,
                side: Some("B".into()),
                size: Some("1".into()),
                price: None,
                time_ms: 5,
            }],
            last_result: "alert".into(),
            ..Default::default()
        };
        crate::hl_monitor::save(state, safe, &w).unwrap();
        assert!(
            !crate::hl_agent::LocalStop::for_safe(state, safe).engaged(),
            "no stop file"
        );
    }

    /// Review T3 (L10), the first check: an open alert alone refuses an account change.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    async fn an_open_alert_without_a_stop_file_refuses_an_account_change() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let svc = crate::tools::tests::offline_service_with(&dir, |s| {
            let mut cfg = s.machines.remove("demo").unwrap();
            cfg.chain = "hyperevm".into();
            s.rpc_urls.insert(
                "hyperevm".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
            s.machines.insert("demo".into(), cfg);
        })
        .await;
        let safe = svc.settings().machines["demo"].safe;
        alert_without_stop(&svc.settings().state_dir(), safe);
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", "http://127.0.0.1:1") };
        let args: super::ApplyAccountChangeArgs = serde_json::from_value(json!({
            "safe": "demo",
            "expected_safe": format!("{safe:#x}"),
            "expected_chain_id": 999,
            "action": {"action":"set_leverage","asset":"ETH","cross":true,"leverage":1},
        }))
        .unwrap();
        let r = svc
            .apply_hyperliquid_account_change(rmcp::handler::server::wrapper::Parameters(args))
            .await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
        let r = r.unwrap();
        let body: Value = serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(body["state"], "stopped", "{body}");
    }

    /// Review T3 (L10), the check right before the send: an alert opened while the change was being
    /// prepared (stop file missing) refuses it, and nothing is sent.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    async fn an_alert_opened_while_preparing_refuses_the_send() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let safe = Address::repeat_byte(0x11);
        let mut settings: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nhyperevm = {:?}\n[safes.demo]\nchain = \"hyperevm\"\nsafe = \"{safe:#x}\"\nmodule = \"0x2222222222222222222222222222222222222222\"\noperator_address = \"{:#x}\"\n",
            dir.join("t.db"),
            dir.join("audit.jsonl"),
            nothing_paused().await,
            operator()
        ))
        .unwrap();
        settings.state_dir = Some(dir.clone());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        let svc = crate::tools::Service::new(settings).await.unwrap();
        let key = svc.step_hl_key_from("demo", safe, None).unwrap();
        // A step names that key until Hyperliquid has listed it and dropped it; then a new one, and
        // none at all while nobody can say whether the used one still works.
        {
            let listed = [crate::reads::hypercore::ExtraAgent {
                address: key,
                name: "safe-operator".into(),
                valid_until_ms: None,
                expiry_unreadable: false,
            }];
            let other = Address::repeat_byte(0x44);
            let name = |on: Option<&[crate::reads::hypercore::ExtraAgent]>| {
                svc.step_hl_key_from("other", other, on)
            };
            let in_place = |on: Option<&[crate::reads::hypercore::ExtraAgent]>| {
                svc.own_key_in_place("other", other, on)
            };
            let first = name(None).unwrap();
            assert_ne!(first, key, "each Safe has its own");
            assert!(!in_place(None), "never listed: the step is offered");
            assert!(!in_place(Some(&[])));
            let on = [crate::reads::hypercore::ExtraAgent {
                address: first,
                ..listed[0].clone()
            }];
            assert_eq!(name(Some(&on)).unwrap(), first);
            assert!(name(None).is_err());
            assert!(in_place(Some(&on)), "it works: nothing to approve");
            assert!(
                in_place(None),
                "nobody can say: an unrelated update leaves the step out"
            );
            let unreadable = [crate::reads::hypercore::ExtraAgent {
                expiry_unreadable: true,
                ..on[0].clone()
            }];
            assert!(in_place(Some(&unreadable)), "it is registered");
            assert!(!in_place(Some(&[])), "dropped: the step is offered");
            let second = name(Some(&[])).unwrap();
            assert_ne!(second, first, "a used key is never offered again");
            assert_eq!(
                name(Some(&[])).unwrap(),
                second,
                "asking twice makes one key"
            );
            assert!(
                in_place(None),
                "a waiting replacement is not approved by an unrelated update"
            );
            assert_eq!(
                name(Some(&on)).unwrap(),
                first,
                "a waiting replacement changes nothing while the old key works"
            );
            let state = svc.settings().state_dir();
            crate::owner::hyperliquid_signer::record_removed(&state, "other", first, 9).unwrap();
            assert_eq!(
                name(Some(&on)).unwrap(),
                second,
                "never one the owner removed, even while it is still listed"
            );
        }
        // A decline holds the step back, also after the market list is skipped without a signature.
        {
            let state = svc.settings().state_dir();
            let other = Address::repeat_byte(0x55);
            let s = crate::perp_markets::Snapshot {
                digest: "d".into(),
                candidates: Vec::new(),
            };
            let save = |without| {
                crate::perp_markets::save_at_root(
                    &state,
                    other,
                    "hash".into(),
                    &[],
                    &s,
                    alloy::primitives::B256::ZERO,
                    without,
                )
                .unwrap()
            };
            let removes_all = save(false);
            assert!(!svc.signer_step_refused("other", other));
            assert!(!crate::perp_markets::markets_stay(Some(&removes_all), &[]));
            save(true);
            assert!(svc.signer_step_refused("other", other));
            crate::perp_markets::skip(&state, other, "hash".into(), false).unwrap();
            assert!(svc.signer_step_refused("other", other));
            save(false);
            assert!(!svc.signer_step_refused("other", other));
        }
        let far = crate::reads::hypercore::now() + 86_400_000;
        let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (state, a, s) = (dir.clone(), armed.clone(), sent.clone());
        let handler = move |axum::Json(req): axum::Json<Value>| {
            let (state, a, s) = (state.clone(), a.clone(), s.clone());
            async move {
                if req.get("action").is_some() {
                    s.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let kind = req["type"].as_str();
                // Armed: the first read after the first stop check opens the alert.
                if kind != Some("extraAgents") && a.swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    alert_without_stop(&state, safe);
                }
                let body = match kind {
                    Some("meta") => json!({"universe": [
                        {"name": "BTC", "maxLeverage": 40},
                        {"name": "ETH", "maxLeverage": 25},
                    ]}),
                    Some("extraAgents") => {
                        json!([{"address": format!("{key:#x}"), "name": "orbit", "validUntil": far}])
                    }
                    Some("clearinghouseState") => json!({
                        "time": crate::reads::hypercore::now(),
                        "marginSummary": {"accountValue": "0"},
                        "assetPositions": [],
                    }),
                    _ => json!(null),
                };
                (axum::http::StatusCode::OK, axum::Json(body))
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let info = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .route("/", axum::routing::post(handler.clone()))
            .route("/info", axum::routing::post(handler.clone()))
            .route("/exchange", axum::routing::post(handler));
        let _server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        // Should the check fail, the send reaches this mock, never Hyperliquid.
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_EXCHANGE_URL", format!("{info}/exchange")) };
        let apply = |confirmation_id: Option<String>| {
            let args: super::ApplyAccountChangeArgs = serde_json::from_value(json!({
                "safe": "demo",
                "expected_safe": format!("{safe:#x}"),
                "expected_chain_id": 999,
                "action": {"action":"set_leverage","asset":"ETH","cross":false,"leverage":5},
                "confirmation_id": confirmation_id,
            }))
            .unwrap();
            svc.apply_hyperliquid_account_change(rmcp::handler::server::wrapper::Parameters(args))
        };
        let card = |r: rmcp::model::CallToolResult| -> Value {
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        };
        let first = card(apply(None).await.unwrap());
        assert_eq!(first["state"], "confirmation_required", "{first}");
        let id = first["confirmation_id"].as_str().unwrap().to_string();
        armed.store(true, std::sync::atomic::Ordering::SeqCst);
        let r = apply(Some(id)).await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_EXCHANGE_URL") };
        let body = card(r.unwrap());
        assert_eq!(body["state"], "stopped", "{body}");
        assert_eq!(
            body["headline"],
            "Orbit was stopped while preparing the change"
        );
        assert!(
            !armed.load(std::sync::atomic::Ordering::SeqCst),
            "the alert opened mid-way"
        );
        assert!(
            !sent.load(std::sync::atomic::Ordering::SeqCst),
            "nothing sent"
        );
        assert!(!crate::hl_agent::LocalStop::for_safe(&dir, safe).engaged());
    }

    #[tokio::test]
    async fn settings_recognise_orbits_own_operator_signer() {
        let (body, status) = settings_for(rows(&[(operator(), Some(FUTURE))]), false).await;
        assert_eq!(body["signer_state"], "registered", "{body}");
        assert_eq!(body["orbit_signer_state"], "registered");
        assert_eq!(body["signers"], json!([]), "owner signer list is unchanged");
        assert!(
            body["signer_summary"]
                .as_str()
                .unwrap()
                .contains("Orbit can apply")
        );
        assert_eq!(status[0], "registered", "both views agree");
    }

    #[tokio::test]
    async fn a_lapsed_operator_reads_expired_on_both_views() {
        let (body, status) =
            settings_for(rows(&[(operator(), Some(1_000_000_000_000))]), false).await;
        assert_eq!(body["signer_state"], "expired", "{body}");
        assert_eq!(body["orbit_signer_state"], "expired");
        assert_eq!(status[0], "expired");
        assert_eq!(
            body["signer_summary"],
            crate::hl_agent::SIGNER_EXPIRED_SUMMARY
        );
    }

    #[tokio::test]
    async fn the_stop_switch_reads_stopped_never_registered() {
        let (body, status) = settings_for(rows(&[(operator(), Some(FUTURE))]), true).await;
        assert_eq!(body["signer_state"], "stopped", "{body}");
        assert_eq!(body["orbit_signer_state"], "stopped");
        assert_eq!(status[0], "stopped");
    }

    #[tokio::test]
    async fn a_stranger_agent_is_not_a_registration_on_either_view() {
        let (body, status) =
            settings_for(rows(&[(Address::repeat_byte(0xEE), Some(FUTURE))]), false).await;
        assert_eq!(body["signer_state"], "not_registered", "{body}");
        assert_eq!(status[0], "not_registered");
    }

    #[tokio::test]
    async fn an_owner_signer_still_registers_and_survives_the_stop_switch() {
        let (body, status) = settings_for(rows(&[(kept(), Some(FUTURE))]), true).await;
        assert_eq!(body["signer_state"], "registered", "{body}");
        assert_eq!(body["signers"].as_array().unwrap().len(), 1);
        assert_eq!(status[0], "registered");
    }

    /// An absent expiry admits: presence in the list is affirmative evidence of
    /// registration; the expiry constrains it only when stated.
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn an_agent_row_with_no_expiry_is_still_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, _a) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (b, _b) = rpc_endpoint(vec![kept()], 200, 0).await;

        let (info, _i) = info_endpoint(rows(&[(kept(), None)])).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &a, &b).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let got = svc.registered(&cfg).await;
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };

        let r = got.expect("a row without an expiry is not a failed read");
        assert!(
            has(&r, kept()),
            "an absent expiry is not an expired registration: {:?}",
            r.signers
        );
        assert_eq!(r.expired, 0, "an absent expiry is not a lapsed one");
    }

    /// The real caller, not a hand-constructed call into `foreign_agents`: with no
    /// `operator_address` configured (and `signer_operator()` returning `None`, as in
    /// the read-only build), a registered non-owner wallet must read as unknown,
    /// never as "another app".
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn an_unknown_operator_with_a_live_registration_reports_unknown_not_a_flag() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, _a) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (b, _b) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (info, _i) = info_endpoint(rows(&[(Address::repeat_byte(0xEE), Some(FUTURE))])).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &a, &b).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        assert!(
            cfg.operator_address.is_none(),
            "this config must carry no operator for the test to mean anything"
        );
        let body = svc.settings_body("demo", &cfg).await.unwrap();
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
        // The registration list itself read fine: with no known operator, Orbit never
        // finds a match for one, so the signer view reads "not_registered". It is
        // `foreign_agents` that must carry the ambiguity, not `signer_state`.
        assert_eq!(body["signer_state"], "not_registered", "{body}");
        assert_eq!(body["foreign_agents"], Value::Null, "{body}");
        assert_eq!(
            body["foreign_agents_line"],
            json!(super::FOREIGN_AGENTS_UNKNOWN_LINE)
        );
    }

    /// With no operator known and nothing but the Safe's own owner registered, there
    /// is no one who could be "another app", so the unknown line would be pure noise.
    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn an_unknown_operator_with_nothing_else_registered_is_silent_not_noisy() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, _a) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (b, _b) = rpc_endpoint(vec![kept()], 200, 0).await;
        let (info, _i) = info_endpoint(rows(&[(kept(), Some(FUTURE))])).await;
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
        let svc = service_with(&dir, &a, &b).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let body = svc.settings_body("demo", &cfg).await.unwrap();
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
        assert_eq!(body["foreign_agents"], json!([]), "{body}");
        assert_eq!(body["foreign_agents_line"], Value::Null);
    }

    /// When `registered()` itself fails, the cause has nothing to do with Orbit's own
    /// wallet, so it must read differently from `FOREIGN_AGENTS_UNKNOWN_LINE`.
    #[tokio::test]
    async fn a_failed_registration_read_names_a_different_cause_than_an_unknown_operator() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        // Both RPC endpoints deliberately unreachable (the codebase's own convention,
        // e.g. `example.config.toml`): `registered()` fails at the very first chain read.
        let bad = "http://127.0.0.1:1".to_owned();
        let svc = service_with(&dir, &bad, &bad).await;
        let mut cfg = svc.machine_cfg("demo").unwrap();
        cfg.operator_address = Some(operator());
        let body = svc.settings_body("demo", &cfg).await.unwrap();
        assert_eq!(body["signer_state"], "unknown", "{body}");
        assert_eq!(body["foreign_agents"], Value::Null, "{body}");
        assert_eq!(
            body["foreign_agents_line"],
            json!(super::FOREIGN_AGENTS_READ_FAILED_LINE)
        );
        assert_ne!(
            body["foreign_agents_line"],
            json!(super::FOREIGN_AGENTS_UNKNOWN_LINE)
        );
    }
}
