//! Bounded, read-only gas observations. Refill permissions are not funding thresholds.
use super::Service;
use crate::{instructions::InstructionLibrary, setup::GasRole};
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use serde_json::{Value, json};

/// gas_health's own read deadline.
const GAS_READS_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);
/// The most of that deadline the one swappable-token check may take.
const SWAPPABLE_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);
/// Kept free after the swappable check for building the answer.
const SWAPPABLE_MARGIN: std::time::Duration = std::time::Duration::from_millis(250);

alloy::sol! {
    #[sol(rpc)]
    interface GasBalanceToken { function balanceOf(address owner) external view returns (uint256); }
}

/// Decode only the plain CALLs emitted by the fixed native-transfer blueprint: the two-call
/// shape, or the eight-call one with a minimum interval between two sends.
/// Every referenced state word must be committed by the instruction bitmap. A minimum
/// interval is reported only when its store and helpers are the ones Orbit accepts on
/// this chain; otherwise the leaf is not listed as a permission.
fn decode_fixed(
    action: &crate::instructions::Action,
    chain_id: Option<u64>,
) -> Result<Value, &'static str> {
    let t = crate::instructions::operational::decode_fixed(action)?;
    let mut entry = json!({"action":action.qualified_name,"wrapped_token":t.wrapped_token.to_checksum(None),
        "forwarder":t.forwarder.to_checksum(None),"recipient":t.recipient.to_checksum(None),
        "amount_base_units":t.amount.to_string(),"per_call":true,"repeatable":true,
        "contract_semantics":"Root commits these exact calls; contract implementation and execution gates must still be verified"});
    if let Some(cooldown) = &t.cooldown {
        if !chain_id.is_some_and(|id| cooldown.pinned_on(id)) {
            return Err(
                "The store or a helper is not one Orbit accepts for a rate-limited top-up on this network",
            );
        }
        entry["min_interval_seconds"] = json!(cooldown.interval);
        entry["repeat_rule"] = json!(format!(
            "At most once every {} for this wallet. The Safe refuses an earlier top-up.",
            crate::gas_top_up::plain_interval(cooldown.interval)
        ));
        entry["interval_key"] = json!(cooldown.key);
        entry["interval_store"] = json!(cooldown.contracts.store.to_checksum(None));
        entry["interval_helpers"] = json!({
            "block_time": cooldown.contracts.timestamp_helper.to_checksum(None),
            "math": cooldown.contracts.math_helper.to_checksum(None),
            "revert_if_true": cooldown.contracts.revert_helper.to_checksum(None)});
    }
    Ok(entry)
}

/// The minimum interval a listed permission entry carries, with its key and store, as
/// [`decode_fixed`] wrote them. `None` for the two-call shape.
pub(super) fn entry_cooldown(entry: &Value) -> Option<crate::instructions::operational::Cooldown> {
    let address = |v: &Value| v.as_str().and_then(|s| s.parse::<Address>().ok());
    Some(crate::instructions::operational::Cooldown {
        interval: entry["min_interval_seconds"].as_u64()?,
        key: entry["interval_key"].as_str()?.parse().ok()?,
        contracts: crate::instructions::operational::CooldownContracts {
            store: address(&entry["interval_store"])?,
            timestamp_helper: address(&entry["interval_helpers"]["block_time"])?,
            math_helper: address(&entry["interval_helpers"]["math"])?,
            revert_helper: address(&entry["interval_helpers"]["revert_if_true"])?,
        },
    })
}

/// Why the permissions cannot be listed: an Orbit whose copy is merely older than
/// the Safe's has not failed a verification, so the reason says which of the two
/// situations this is, and the second names the way out.
pub(super) fn stale_or_mismatched(stale: bool) -> &'static str {
    if stale {
        "Orbit's copy of your permissions is older than the Safe's, so it can't list them yet. Update Orbit to read them again."
    } else {
        "Loaded root is not verified against the current on-chain root"
    }
}

pub(super) fn active_permission(
    lib: Option<&InstructionLibrary>,
    onchain: Option<&str>,
    stale: bool,
    chain_id: Option<u64>,
) -> Value {
    let Some(lib) = lib else {
        return json!({"status":"unknown","reason":"No loaded instruction library"});
    };
    let root = format!("{:?}", lib.root());
    if lib.root().is_zero() || onchain != Some(root.as_str()) {
        return json!({"status":"unknown","reason":stale_or_mismatched(stale)});
    }
    let selector = alloy::primitives::keccak256("unwrapAndSend(address,uint256)");
    let mut entries = Vec::new();
    let mut rejected = Vec::new();
    for action in lib.iter() {
        let candidate = action
            .instruction
            .commands
            .iter()
            .any(|c| c[..4] == selector[..4])
            || crate::instructions::operational::is_fixed_action(&action.action);
        if !candidate {
            continue;
        }
        match decode_fixed(action, chain_id) {
            Ok(v) => entries.push(v),
            Err(reason) => rejected.push(json!({"action":action.qualified_name,"reason":reason})),
        }
    }
    json!({"status":if !entries.is_empty(){"permission_available"}else if rejected.is_empty(){"absent"}else{"unknown"},
        "scope":"Exact fixed native-transfer permissions in the matching loaded root (two calls, or eight with min_interval_seconds); availability is not transaction executability",
        "library_root":root,"permissions":entries,"unverified_candidates":rejected})
}

/// Recognize the reviewed single-call ERC20 blueprint, with only amount writable.
fn decode_erc20(action: &crate::instructions::Action) -> Result<Value, &'static str> {
    let t = crate::instructions::operational::decode_erc20(action)?;
    Ok(
        json!({"action":action.qualified_name,"token_address":t.token.to_checksum(None),
        "recipient":t.recipient.to_checksum(None),"amount_parameter":t.amount_parameter,
        "amount_policy":"operator_selected_uint256","repeatable":true,"root_amount_cap":null,
        "disclosure":"Token and recipient are fixed; this permission imposes no amount or cumulative spending cap. Other execution policies may still restrict actions."}),
    )
}

pub(super) fn active_erc20_permission(
    lib: Option<&InstructionLibrary>,
    onchain: Option<&str>,
    stale: bool,
) -> Value {
    let Some(lib) = lib else {
        return json!({"status":"unknown","reason":"No loaded instruction library"});
    };
    let root = format!("{:?}", lib.root());
    if lib.root().is_zero() || onchain != Some(root.as_str()) {
        return json!({"status":"unknown","reason":stale_or_mismatched(stale)});
    }
    let selector = alloy::primitives::keccak256("transfer(address,uint256)");
    let mut entries = Vec::new();
    let mut rejected = Vec::new();
    for action in lib.iter().filter(|a| {
        a.instruction
            .commands
            .iter()
            .any(|c| c[..4] == selector[..4])
    }) {
        match decode_erc20(action) {
            Ok(v) => entries.push(v),
            Err(reason) => rejected.push(json!({"action":action.qualified_name,"reason":reason})),
        }
    }
    json!({"status":if !entries.is_empty(){"permission_available"}else if rejected.is_empty(){"absent"}else{"unknown"},
        "scope":"Single-call token transfer permissions in matching root; not transaction executability or token contract verification",
        "library_root":root,"permissions":entries,"unverified_candidates":rejected})
}

/// Gas Top Up pays from the wrapped native token the Safe holds. When the Safe
/// holds too little of it for one top-up, say so plainly: the permission is
/// installed and still cannot refill anything. `None` when the balance covers a
/// top-up, or could not be read.
///
/// `swap_from`: the held tokens the agent can swap into the wrapped native token
/// itself ([`swappable_sources`]), by display symbol (`None`: a symbol that can't
/// be shown). When there is any, there is nothing for the owner to do; "add some"
/// is kept only when nothing swappable is held. This note is relayed to the owner,
/// so it names no tool and no amount; the agent's steps are in
/// [`gas_top_up_agent_next`].
pub(super) fn gas_top_up_source_note(
    native: &str,
    amount: U256,
    wrapped_balance: Option<U256>,
    swap_from: &[Option<String>],
) -> Option<String> {
    let balance = wrapped_balance?;
    if balance >= amount {
        return None;
    }
    let held = if balance.is_zero() {
        "none right now"
    } else {
        "less than one top-up right now"
    };
    Some(match swap_from {
        [] => format!(
            "Gas Top Up pays from the wrapped {native} (W{native}) your Safe holds. Your Safe holds {held}, so it can't refill your agent's gas until some W{native} is added to the Safe."
        ),
        [Some(symbol)] => format!(
            "Gas Top Up pays from the wrapped {native} (W{native}) your Safe holds, and it holds {held}. Your agent can refill its own gas by swapping a little of your Safe's {symbol} into W{native}. Nothing for you to do."
        ),
        _ => format!(
            "Gas Top Up pays from the wrapped {native} (W{native}) your Safe holds, and it holds {held}. Your agent can refill its own gas by swapping a little of your Safe's money into W{native}. Nothing for you to do."
        ),
    })
}

/// The agent's own next step for a short Gas Top Up row, naming the tools; the
/// owner-facing words are [`gas_top_up_source_note`]'s.
/// `None` exactly when that note is `None`. The only amount is the row's own
/// `shortfall_base_units`.
pub(super) fn gas_top_up_agent_next(
    native: &str,
    amount: U256,
    wrapped_balance: Option<U256>,
    swap_from: &[Option<String>],
) -> Option<String> {
    if wrapped_balance? >= amount {
        return None;
    }
    let input = match swap_from {
        [] => {
            return Some(format!(
                "No token the Safe holds passed the swap check into W{native}. Relay source_note: the user adds W{native} to the Safe, then refill."
            ));
        }
        [Some(symbol)] => symbol.clone(),
        _ => "one of the Safe's tokens".to_string(),
    };
    Some(format!(
        "No owner step is needed: swap {input} into W{native} in the Safe for only this row's shortfall_base_units, with get_swap_quote, then simulate_action, then execute_action when get_swap_quote says executable: true; then refill."
    ))
}

/// `fund_guardian`'s refusal when the Safe can't pay the fixed top-up, worded by
/// the row's own swappable check: "swap it yourself" only when that check found a
/// token; "ask the user" when it found none; a plain retry when the balance
/// couldn't be read.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(super) fn fund_guardian_wrapped_refusal(row: Option<&Value>) -> &'static str {
    let Some(row) = row.filter(|r| r["sufficient_wrapped_balance"].is_boolean()) else {
        return "The Safe's wrapped-native balance for this fixed native top-up could not be read, so nothing was sent. Run fund_guardian again shortly; no token is sent to the guardian.";
    };
    if row["agent_next"]
        .as_str()
        .is_some_and(|n| n.starts_with("No owner step is needed"))
    {
        "The Safe cannot fund this fixed native top-up yet, and you can fix this yourself with no owner step: keep assets in the Safe and swap only the wrapped-native shortfall (the refill row's shortfall_base_units) into it, as the row's agent_next says: get_swap_quote, then simulate_action, then execute_action when get_swap_quote says executable: true, inspecting cost and slippage. Re-run fund_guardian after the balance confirms; no token is sent to the guardian."
    } else {
        "The Safe cannot fund this fixed native top-up yet, and no token it holds passed the swap check into wrapped native. Relay the refill row's source_note: the user adds wrapped native to the Safe, or funds the guardian directly. Re-run fund_guardian after the balance confirms; no token is sent to the guardian."
    }
}

/// A token the last portfolio snapshot saw in the Safe, with a trusted name
/// (registered in the root or a package's price feeds) and known decimals.
#[derive(Debug, Clone)]
pub(super) struct HeldToken {
    pub address: Address,
    pub symbol: Option<String>,
    pub decimals: u8,
}

/// The held tokens from a snapshot's `balances_json` that may be swapped:
/// non-zero, trusted (the same provenance `get_swap_quote` names tokens by,
/// `inputs::trusted_named_tokens`), with decimals, and not `wrapped` itself.
pub(super) fn held_tokens(balances_json: Option<&str>, wrapped: Address) -> Vec<HeldToken> {
    balances_json
        .and_then(|j| serde_json::from_str::<Vec<crate::portfolio::StoredBalance>>(j).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|row| {
            matches!(
                row.registered_in.as_str(),
                "rootfile" | "feed_only" | "both"
            )
        })
        .filter(|row| row.raw.parse::<U256>().is_ok_and(|raw| !raw.is_zero()))
        .filter_map(|row| {
            let address = row.address.parse::<Address>().ok()?;
            (address != wrapped).then_some(HeldToken {
                address,
                symbol: row
                    .symbol
                    .as_deref()
                    .and_then(crate::onboard::swap_exec::display_symbol),
                decimals: row.decimals?,
            })
        })
        .collect()
}

/// The held tokens the agent can swap into `wrapped` itself, by the same
/// gate `get_swap_quote` sets `executable` by: the module has a registered
/// price route for both tokens, the price reads succeed, and the Safe holds
/// enough of the input. "Enough" is the refill's own `shortfall` of
/// `wrapped`, valued at the module's own reference prices; no other amount.
/// The Safe must also have a swap route configured. `get_swap_quote` stays
/// the authority on the exact quote. Any unread fact leaves the token out,
/// so the note falls back to "add some".
///
/// The check stops at `until` and keeps the tokens it already found, so a slow
/// connection that runs out of time on a later token still names the earlier
/// ones.
pub(super) async fn swappable_sources<P: Provider>(
    provider: &P,
    cfg: &crate::settings::MachineConfig,
    wrapped: Address,
    shortfall: U256,
    held: &[HeldToken],
    until: tokio::time::Instant,
) -> Vec<Option<String>> {
    swappable_source_tokens(provider, cfg, wrapped, shortfall, held, until)
        .await
        .into_iter()
        .map(|t| t.symbol)
        .collect()
}

/// A held token [`swappable_sources`] found, with the input it needs for the
/// shortfall at the module's own reference prices (rounded up).
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(super) struct SwapSource {
    pub address: Address,
    pub symbol: Option<String>,
    pub decimals: u8,
    pub input_needed: U256,
}

/// [`swappable_sources`] with each token's address and the input it needs (the
/// Base gas top-up swaps from the first one).
pub(super) async fn swappable_source_tokens<P: Provider>(
    provider: &P,
    cfg: &crate::settings::MachineConfig,
    wrapped: Address,
    shortfall: U256,
    held: &[HeldToken],
    until: tokio::time::Instant,
) -> Vec<SwapSource> {
    if held.is_empty() || cfg.module.is_zero() || cfg.swappers.is_empty() || shortfall.is_zero() {
        return Vec::new();
    }
    let price = |token: Address| async move {
        let p = crate::reads::oracle::read_price(provider, cfg.module, token, None)
            .await
            .ok()?;
        if !p.registered {
            return None;
        }
        p.price?.parse::<U256>().ok().filter(|v| !v.is_zero())
    };
    // Wrapped native has 18 decimals on every network Orbit supports.
    let Some(wrapped_value) = tokio::time::timeout_at(until, price(wrapped))
        .await
        .ok()
        .flatten()
        .and_then(|p| shortfall.checked_mul(p))
    else {
        return Vec::new();
    };
    // One held token after another, its price and then the Safe's balance of it,
    // as every other chain read on the status path (a rate-limited plan). Out of
    // time at `until`, it answers with what it found so far.
    let mut found = Vec::new();
    for token in held {
        let read = async {
            let token_price = price(token.address).await?;
            let balance = GasBalanceToken::new(token.address, provider)
                .balanceOf(cfg.safe)
                .call()
                .await
                .ok()?;
            Some((token_price, balance))
        };
        let Ok(read) = tokio::time::timeout_at(until, read).await else {
            break;
        };
        let Some((token_price, balance)) = read else {
            continue;
        };
        // Input needed = shortfall x wrapped price / token price, in the
        // token's own decimals, rounded up.
        let need = U256::from(10u64)
            .checked_pow(U256::from(token.decimals))
            .and_then(|scale| wrapped_value.checked_mul(scale))
            .zip(token_price.checked_mul(U256::from(10u64).pow(U256::from(18))))
            .map(|(num, den)| num.div_ceil(den));
        if let Some(need) = need.filter(|need| balance >= *need) {
            found.push(SwapSource {
                address: token.address,
                symbol: token.symbol.clone(),
                decimals: token.decimals,
                input_needed: need,
            });
        }
    }
    found
}

/// The fixed Gas Top Up rows: the Safe's wrapped-native balance for each, and its
/// affordability. The swappable check runs once per call, after every balance is
/// read, for the largest shortfall (a token that covers it covers every smaller
/// one of the same wrapped token). It is bounded by [`SWAPPABLE_WITHIN`] and by
/// what is left of `deadline` less [`SWAPPABLE_MARGIN`], so the balances already
/// read are always answered.
pub(super) async fn refill_rows<P: Provider>(
    provider: &P,
    cfg: &crate::settings::MachineConfig,
    native: &str,
    (operator, guardian): (Option<Address>, Option<Address>),
    entries: &[Value],
    snapshot: Option<&str>,
    deadline: tokio::time::Instant,
) -> (Vec<Value>, Vec<Value>) {
    let mut rows = Vec::new();
    for entry in entries {
        let token = entry["wrapped_token"]
            .as_str()
            .and_then(|s| s.parse::<Address>().ok());
        let amount = entry["amount_base_units"]
            .as_str()
            .and_then(|s| s.parse::<U256>().ok());
        if let (Some(token), Some(amount)) = (token, amount) {
            let balance = GasBalanceToken::new(token, provider)
                .balanceOf(cfg.safe)
                .call()
                .await
                .ok();
            rows.push((entry, token, amount, balance));
        }
    }
    // Where each rate-limited permission stands for this Safe, by action.
    let mut timers = std::collections::BTreeMap::new();
    for entry in entries {
        if let Some(cooldown) = entry_cooldown(entry) {
            let status = crate::gas_top_up::cooldown_status(provider, cfg.safe, &cooldown).await;
            timers.insert(
                entry["action"].as_str().unwrap_or_default().to_owned(),
                status,
            );
        }
    }
    // The read-only build cannot swap, so it keeps "add some".
    let largest = rows
        .iter()
        .filter_map(|(_, token, amount, balance)| {
            balance
                .filter(|b| b < amount)
                .map(|b| (*token, *amount - b))
        })
        .max_by_key(|(_, short)| *short)
        .filter(|_| cfg!(feature = "write"));
    let (swap_token, swap_from) = match largest {
        Some((token, short)) => {
            let left = deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .saturating_sub(SWAPPABLE_MARGIN)
                .min(SWAPPABLE_WITHIN);
            let found = swappable_sources(
                provider,
                cfg,
                token,
                short,
                &held_tokens(snapshot, token),
                tokio::time::Instant::now() + left,
            )
            .await;
            (Some(token), found)
        }
        None => (None, Vec::new()),
    };
    let mut wrapped = Vec::new();
    let mut affordability = Vec::new();
    for (entry, token, amount, balance) in rows {
        let recipient = entry["recipient"]
            .as_str()
            .and_then(|s| s.parse::<Address>().ok());
        let role = if recipient == operator && operator.is_some() {
            Some("operator")
        } else if recipient == guardian && guardian.is_some() {
            Some("guardian")
        } else {
            None
        };
        let swap_from = if swap_token == Some(token) {
            swap_from.as_slice()
        } else {
            &[]
        };
        wrapped.push(json!({"token":token.to_checksum(None),"source":"Exact fixed instruction in current root","balance_base_units":balance.map(|b|b.to_string()),"error":if balance.is_none(){Some("Wrapped token balance read failed")}else{None}}));
        let timer = timers.get(entry["action"].as_str().unwrap_or_default());
        let mut row = json!({"action":entry["action"],"recipient":entry["recipient"],"role":role,"matches_current_key":role.is_some(),
            "amount_base_units":amount.to_string(),"sufficient_wrapped_balance":balance.map(|b|b>=amount),
            "source_note":gas_top_up_source_note(native, amount, balance, swap_from),
            "agent_next":gas_top_up_agent_next(native, amount, balance, swap_from),
            "shortfall_base_units":balance.map(|b|amount.saturating_sub(b).to_string()),
            "execution_ready":null,"reason":"Balance sufficiency does not prove helper implementation, authorization, native submission gas or simulation success"});
        match timer {
            Some(Ok(status)) => {
                for (key, value) in status.json().as_object().into_iter().flatten() {
                    row[key.as_str()] = value.clone();
                }
                if let Some(notice) = status.wait_notice() {
                    row["wait_note"] = json!(notice);
                }
            }
            Some(Err(_)) => {
                row["min_interval_seconds"] = entry["min_interval_seconds"].clone();
                row["possible_now"] = Value::Null;
                row["wait_note"] = json!(crate::gas_top_up::TIMER_UNREAD);
            }
            None => {}
        }
        affordability.push(row);
    }
    (wrapped, affordability)
}

/// Whether gas_health reports the Safe's Core spot HYPE: on HyperEVM, and only
/// when the Safe's root holds a position from a reviewed perps template package
/// (a withdraw from Hyperliquid can then need it).
pub(super) fn core_hype_row_applies(chain_id: Option<u64>, holds_template: bool) -> bool {
    chain_id == Some(999) && holds_template
}

/// The `safe_core_hype` row. HyperCore to EVM transfers need HYPE on HyperCore
/// spot and no per-transfer figure is published, so the row is zero against
/// non-zero and nothing else. `spot` is `safe_core_spot`'s answer (USDC, HYPE,
/// observed at); unreadable gives `low: null` with an error, never zero. `top_up`
/// is the Safe's own `buy_spot` action when it has one; the action sentence is
/// the one the `core_hype_missing` refusal gives.
pub(super) fn safe_core_hype_row(
    spot: Option<&(String, String, u64)>,
    top_up: Option<&str>,
) -> Value {
    let basis = "Hyperliquid FAQ: HyperCore to EVM transfers need HYPE on HyperCore spot";
    let hype = spot.and_then(|(_, h, _)| crate::perp_markets::decimal_8(h).map(|v| (h, v)));
    let Some((text, units)) = hype else {
        return json!({"balance":null,"needed":"more than zero","basis":basis,"low":null,
            "action":null,"top_up_action":top_up,
            "error":"The Safe's Hyperliquid spot balance could not be read just now"});
    };
    let low = units == 0;
    json!({"balance":text,"needed":"more than zero","basis":basis,"low":low,
        "action":low.then(|| format!(
            "A withdraw from Hyperliquid to HyperEVM needs a little HYPE on the Safe's Hyperliquid spot account, and it holds none. {}.",
            crate::perp_markets::core_hype_step(top_up)
        )),
        "top_up_action":top_up,"observed_at_ms":spot.map(|(_, _, at)| *at),"error":null})
}

/// A guardian low on gas. `fund_guardian` refills it within the approved Gas Top
/// Up, with no owner step. A protection plan is different:
/// `enable_guardian_protection` is the owner's approval of that plan's spend, so
/// the agent shows the plan and waits for it.
pub(super) const GUARDIAN_LOW_ACTION: &str = "fund_guardian refills the guardian from the Safe with no owner step, within the Gas Top Up the user already approved. Otherwise read get_protection_plan, show the user the plan, and call enable_guardian_protection only after they approve it. User funding is needed only when the agent wallet has no gas to send a refill and the Safe has nothing to pay from";

fn role_status(
    role: GasRole,
    address: Option<Address>,
    balance: Option<U256>,
    price: Option<u128>,
    error: Option<&str>,
) -> Value {
    let sufficient =
        balance.and_then(
            |b| match crate::setup::gas_sufficiency(role, b, price).as_tri() {
                crate::truth::Tri::Known(v) => Some(*v),
                _ => None,
            },
        );
    json!({"address":address.map(|a| a.to_checksum(None)),
        "balance_base_units":balance.map(|b| b.to_string()),
        "sufficient":sufficient,"low":sufficient.map(|v| !v),
        "floor_base_units":price.map(|p| crate::setup::gas_floor_wei(role,p).to_string()),
        // The operator after it: working, but under the reserve. The shared producer
        // decides, for both roles.
        "reserve_advisory":balance.zip(price)
            .filter(|(b, p)| crate::setup::gas_reserve(role, *b, *p) == crate::setup::GasReserve::BelowReserve)
            .map(|_| role.top_up_advisory()),
        "threshold_basis":if role == GasRole::Guardian {"Guardian: sufficient means it can pay for one pause at the fee its send would sign with; floor_base_units is its full reserve, and under it reserve_advisory advises a top-up. Not the approved refill amount or a spending cap"} else {"Operator: sufficient means it can pay for one action at the fee its send would sign with; floor_base_units is its full reserve, and under it reserve_advisory advises a top-up. Not the approved refill amount or a spending cap"},
        "error":error,
        "action": if address.is_none() { Some("Configure the key identity") } else if sufficient == Some(false) { Some(if cfg!(feature = "write") && role == GasRole::Guardian { GUARDIAN_LOW_ACTION } else { "User funding may be required; an operator needs native gas to submit a top-up, and no top-up authority is established by this balance check" }) } else { None }})
}

/// What [`Service::protection_status`] observed, as plain facts.
#[derive(Debug, Clone, Copy)]
pub(super) struct ProtectionFacts {
    /// The guardian's native gas covers its reserve (`None`: unreadable).
    pub guardian_sufficient: Option<bool>,
    /// A fresh healthy watchdog cycle matches this exact Safe scope.
    pub healthy: bool,
    /// A verified watchdog process is running (for any scope).
    pub watchdog_live: bool,
    /// That process's configured scopes include this exact Safe.
    pub watchdog_covers_scope: bool,
    /// Its saved configuration names this Safe (an extension the running
    /// process has not reloaded yet).
    pub watchdog_extension_saved: bool,
    pub host_supported: bool,
    /// A watchdog ran here before (its last cycle is on record) and is not running
    /// now, for example after this computer restarted.
    pub watchdog_stopped: bool,
    /// It runs for this Safe but has had no healthy check for
    /// [`STUCK_AFTER_S`](crate::watchdog_runtime::STUCK_AFTER_S).
    pub watchdog_stuck: bool,
    /// The running watchdog's fresh last poll of this Safe could not read the
    /// network, with the reason (by the poll's kind, never its words). A read that
    /// did not happen says nothing about protection, so it is "couldn't check",
    /// never an action.
    pub watchdog_read_unanswered: Option<&'static str>,
}

/// Whether the watchdog's last poll of `scope` ended on a read the network did
/// not answer, from its own per-Safe result, and the reason. Decided by the kind
/// the watchdog gave it, never by its words: rate limited is "the connection was
/// busy"; a connection answering behind its head, or the guardian's gas unread,
/// is a neutral "couldn't check". Only a fresh cycle ([`CYCLE_FRESH_S`]) says so;
/// an old one is not "check again in a moment". `None` when it reported nothing
/// for this Safe, or the poll ended for another reason.
///
/// [`CYCLE_FRESH_S`]: crate::watchdog_runtime::CYCLE_FRESH_S
pub(super) fn watchdog_read_unanswered(
    cycle: Option<&crate::watchdog_runtime::Cycle>,
    scope: &crate::watchdog_runtime::Scope,
    now: i64,
) -> Option<&'static str> {
    use crate::watchdog_runtime::ProblemKind as K;
    let cycle = cycle.filter(|c| {
        now >= c.observed_unix && now - c.observed_unix <= crate::watchdog_runtime::CYCLE_FRESH_S
    })?;
    let s = cycle.status_for(scope).filter(|s| !s.ok)?;
    match s.kind {
        K::RateLimited => Some(PROTECTION_UNCHECKED),
        K::NodeLag | K::GuardianGasUnchecked => Some(PROTECTION_NOT_CHECKED),
        _ => None,
    }
}

/// `get_onboarding_status.protection` when whether setup finished could not
/// be read this time: `unknown`, with the reason, never left out.
/// `reason` says why: a busy network only when it was one.
pub(super) fn protection_unchecked(
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    reason: &str,
) -> Value {
    json!({"ready": false, "status": "unknown", "reason": reason,
        "chain": cfg.chain, "safe": machine, "safe_address": cfg.safe,
        "check_action": {"tool": "get_onboarding_status", "args": {"chain": cfg.chain}}})
}

/// The protection verdict when this check's own reads went unanswered.
pub(super) const PROTECTION_UNCHECKED: &str = "Orbit couldn't check protection just now because the network connection was busy. Check again in a moment.";

/// The protection verdict when the watchdog's read went unanswered for a reason
/// other than a busy connection (it answered behind its own head, or the
/// guardian's gas could not be read).
pub(crate) const PROTECTION_NOT_CHECKED: &str =
    "Orbit couldn't check protection just now. Check again in a moment.";

/// Whether setup finished could not be read, and not because the network was
/// busy (a call that failed or answered something unexpected). Asking again in a
/// moment would not change it.
pub(super) const PROTECTION_SETUP_UNREAD: &str =
    "Orbit couldn't read whether setup finished on this network, so it couldn't check protection.";

/// No network connection is configured for this Safe's network.
pub(super) const PROTECTION_NO_CONNECTION: &str = "Orbit couldn't check protection because this network's connection isn't set up on this computer.";

/// Protection that ran before and stopped, in the owner's words.
pub(crate) const WATCHDOG_STOPPED: &str = "Protection stopped, for example after this computer restarted, and isn't watching this Safe. Start it again here.";

/// Protection that runs but hasn't had a healthy check for too long. The answer to a person is
/// [`stuck_words`], which names what isn't watched.
pub(crate) const WATCHDOG_STUCK: &str =
    "Protection is running but hasn't completed a check for more than 10 minutes. Restart it.";
pub(crate) fn stuck_words(network: &str, wallet: &str) -> String {
    format!(
        "Protection hasn't completed a check of {wallet} on {network} for more than 10 minutes, so an emergency pause there isn't certain. Restart protection."
    )
}

/// Turned off on purpose counts as stopped everywhere; only the words differ.
fn turned_off_here(state: &std::path::Path) -> bool {
    #[cfg(feature = "write")]
    return crate::watchdog_autostart::turned_off(state).is_some();
    #[cfg(not(feature = "write"))]
    {
        let _ = state;
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ProtectionVerdict {
    pub status: &'static str,
    pub reason: &'static str,
    /// The owner's next step is an action (`run_quick_setup`), not a wait.
    pub resume: bool,
}

/// The agent's next action for a protection status.
///
/// The tool that actually does the step, with this Safe's full identity,
/// whatever the root. A stopped or missing watchdog is started again by
/// `prepare_watchdog`; an unfunded guardian goes to the guardian plan for this
/// exact Safe (review, then `enable_guardian_protection`). `run_quick_setup` is
/// never named here: once a Safe exists it refuses an unscoped call, and a scoped
/// one stops for a funding review before it reaches the watchdog.
pub(super) fn protection_next_action(
    status: &str,
    resume: bool,
    chain: &str,
    machine: &str,
    safe: Address,
) -> Option<Value> {
    if !resume {
        return None;
    }
    let args = json!({
        "safe":machine,"expected_safe":safe,"expected_chain_id":crate::chain::chain_id_for(chain)
    });
    if status == "watchdog_stuck" {
        return Some(json!({"tool":"get_watchdog_settings","args":args,
            "note":"Tell the user what isn't watched and ask before restarting. After their yes, call restart_watchdog with restart.call_args from this answer."}));
    }
    let tool = match status {
        "needs_funding" => "get_protection_plan",
        "needs_watchdog" => "prepare_watchdog",
        _ => return None,
    };
    Some(json!({"tool":tool,"args":args}))
}

#[cfg(feature = "write")]
/// How long a saved watchdog extension may wait to be reloaded before the owner
/// is shown the action again instead of "give it a minute".
pub(super) const EXTENSION_RELOAD_SECS: i64 = 180;

#[cfg(feature = "write")]
/// A saved extension still counts as on its way only while the running watchdog
/// has had less than [`EXTENSION_RELOAD_SECS`] to reload it and has not reported
/// an error since the save while still running another configuration (a refused
/// reload is recorded as the cycle's error).
pub(super) fn extension_pending(
    saved_at: i64,
    saved_digest: &str,
    cycle: Option<&crate::watchdog_runtime::Cycle>,
    now: i64,
) -> bool {
    if now.saturating_sub(saved_at) > EXTENSION_RELOAD_SECS {
        return false;
    }
    !cycle.is_some_and(|c| {
        c.config_digest != saved_digest && c.error.is_some() && c.observed_unix >= saved_at
    })
}

/// The protection status an owner sees, from observed facts.
///
/// The order is the order an owner can act in. An unfunded guardian comes before
/// any watchdog reading: it cannot pause, and extending a running watchdog to a
/// new network needs it funded (prepare_watchdog refuses otherwise). A running
/// watchdog that does not watch this Safe (an added network) is extended, not
/// waited on; only a watchdog that does watch it and has not reported yet is a
/// wait.
pub(super) fn protection_verdict(f: ProtectionFacts) -> ProtectionVerdict {
    let v = |status, reason, resume| ProtectionVerdict {
        status,
        reason,
        resume,
    };
    if f.guardian_sufficient == Some(true) && f.healthy {
        v(
            "healthy",
            "Guardian native gas and watchdog cycle verified",
            false,
        )
    } else if !f.watchdog_live && f.watchdog_stopped {
        // S2: a stopped watchdog is read locally, so a failed balance read never hides it
        // behind the last good "on".
        v("needs_watchdog", WATCHDOG_STOPPED, true)
    } else if f.watchdog_stuck && f.guardian_sufficient != Some(false) {
        // Read locally too. A wallet short of gas has its own remedy below.
        v("watchdog_stuck", WATCHDOG_STUCK, true)
    } else if f.guardian_sufficient.is_none() {
        v(
            "unknown",
            "Guardian balance could not be read. Check again in a moment.",
            false,
        )
    } else if !f.host_supported {
        v(
            "unsupported_host",
            "Protection can't run on this computer. Run Orbit on macOS or Linux to enable the watchdog; everything else is set up.",
            false,
        )
    } else if f.guardian_sufficient == Some(false) {
        v(
            "needs_funding",
            "Your guardian needs a little gas before protection can start.",
            true,
        )
    } else if f.watchdog_live
        && f.watchdog_covers_scope
        && let Some(reason) = f.watchdog_read_unanswered
    {
        // The watchdog runs for this Safe; its last read went unanswered.
        v("unknown", reason, false)
    } else if f.watchdog_live && (f.watchdog_covers_scope || f.watchdog_extension_saved) {
        v(
            "watchdog_unverified",
            "Protection is running but hasn't reported a healthy cycle for this Safe yet. Give it a minute, then check again; nothing is started twice.",
            false,
        )
    } else if f.watchdog_live {
        v(
            "needs_watchdog",
            "Protection is running, but not for this network yet. Turn it on here too.",
            true,
        )
    } else if f.watchdog_stopped {
        v("needs_watchdog", WATCHDOG_STOPPED, true)
    } else {
        v(
            "needs_watchdog",
            "Guardian gas is verified. Protection can start now.",
            true,
        )
    }
}

impl Service {
    /// The protection verdict for `machine`. `known_root` is a live root this same
    /// call has already read; `None` reads it here.
    pub(super) async fn protection_status_with_root(
        &self,
        machine: &str,
        known_root: Option<alloy::primitives::B256>,
    ) -> Value {
        let settings = self.settings();
        let Some(cfg) = settings.machines.get(machine) else {
            return json!({"ready":false,"status":"unknown","reason":"Safe configuration unavailable"});
        };
        let providers = self.providers();
        let root = match (known_root, providers.get(&cfg.chain)) {
            (Some(root), _) => Some(root),
            (None, Ok(p)) => tokio::time::timeout(
                std::time::Duration::from_secs(5),
                crate::instructions::verify::fetch_onchain_root(&p, cfg.module),
            )
            .await
            .ok()
            .and_then(Result::ok),
            (None, Err(_)) => None,
        };
        let gas = self
            .gas_health(machine, root.map(|r| format!("{r:?}")).as_deref())
            .await;
        let guardian =
            crate::settings::guardian_address_for(cfg, &settings.state_dir()).map(|g| g.address);
        let cycle = crate::watchdog_runtime::load(&settings.state_dir());
        let healthy = guardian
            .zip(crate::chain::chain_id_for(&cfg.chain))
            .is_some_and(|(guardian, chain_id)| {
                cycle.as_ref().is_some_and(|c| {
                    c.matches(
                        &crate::watchdog_runtime::Scope {
                            chain_id,
                            safe: cfg.safe,
                            module: cfg.module,
                            guardian,
                        },
                        chrono::Utc::now().timestamp(),
                    )
                })
            });
        let covers = guardian
            .zip(crate::chain::chain_id_for(&cfg.chain))
            .is_some_and(|(guardian, chain_id)| {
                cycle.as_ref().is_some_and(|c| {
                    c.scopes.contains(&crate::watchdog_runtime::Scope {
                        chain_id,
                        safe: cfg.safe,
                        module: cfg.module,
                        guardian,
                    })
                })
            });
        // `prepare_watchdog` saved an extension naming this Safe that the running
        // process has not reloaded yet. A wait only for a bounded time, and not once the
        // running watchdog has refused to reload it.
        #[cfg(feature = "write")]
        let extension_saved = !covers
            && guardian
                .zip(crate::chain::chain_id_for(&cfg.chain))
                .is_some_and(|(guardian, chain_id)| {
                    let path = crate::watchdog_runtime::directory(&settings.state_dir())
                        .join("watchdog.toml");
                    let Ok(bytes) = crate::watchdog_config::read(&path) else {
                        return false;
                    };
                    let names_this_safe = crate::watchdog_config::parse(&bytes)
                        .and_then(|config| config.scopes(guardian))
                        .is_ok_and(|scopes| {
                            scopes.contains(&crate::watchdog_runtime::Scope {
                                chain_id,
                                safe: cfg.safe,
                                module: cfg.module,
                                guardian,
                            })
                        });
                    let saved_at = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .and_then(|d| i64::try_from(d.as_secs()).ok());
                    names_this_safe
                        && saved_at.is_some_and(|saved_at| {
                            extension_pending(
                                saved_at,
                                &crate::watchdog_runtime::digest(&bytes),
                                cycle.as_ref(),
                                chrono::Utc::now().timestamp(),
                            )
                        })
                });
        // The read-only build has no watchdog configuration to extend.
        #[cfg(not(feature = "write"))]
        let extension_saved = false;
        let ProtectionVerdict {
            status,
            reason,
            resume,
        } = protection_verdict(ProtectionFacts {
            guardian_sufficient: gas["guardian"]["sufficient"].as_bool(),
            healthy,
            watchdog_live: cycle.as_ref().is_some_and(|c| c.live()),
            watchdog_covers_scope: covers,
            watchdog_extension_saved: extension_saved,
            host_supported: cfg!(unix),
            watchdog_stopped: cycle
                .as_ref()
                .is_some_and(crate::watchdog_runtime::Cycle::stopped)
                || turned_off_here(&settings.state_dir()),
            watchdog_stuck: guardian
                .zip(crate::chain::chain_id_for(&cfg.chain))
                .is_some_and(|(guardian, chain_id)| {
                    cycle.as_ref().is_some_and(|c| {
                        c.stuck(
                            &crate::watchdog_runtime::Scope {
                                chain_id,
                                safe: cfg.safe,
                                module: cfg.module,
                                guardian,
                            },
                            chrono::Utc::now().timestamp(),
                        )
                    })
                }),
            watchdog_read_unanswered: guardian
                .zip(crate::chain::chain_id_for(&cfg.chain))
                .and_then(|(guardian, chain_id)| {
                    watchdog_read_unanswered(
                        cycle.as_ref(),
                        &crate::watchdog_runtime::Scope {
                            chain_id,
                            safe: cfg.safe,
                            module: cfg.module,
                            guardian,
                        },
                        chrono::Utc::now().timestamp(),
                    )
                }),
        });
        #[cfg(feature = "write")]
        let off = (reason == WATCHDOG_STOPPED)
            .then(|| crate::watchdog_autostart::turned_off_words(&settings.state_dir()))
            .flatten();
        #[cfg(not(feature = "write"))]
        let off: Option<String> = None;
        let turned_off = off.is_some();
        let reason = if let Some(off) = off {
            format!("{off}, so nothing is watching this wallet. Turn it on again here.")
        } else if status == "watchdog_stuck" {
            stuck_words(&crate::kit_chain::display_name(&cfg.chain), machine)
        } else {
            reason.to_owned()
        };
        json!({"ready":status=="healthy","status":status,"reason":reason,"turned_off":turned_off,"chain":cfg.chain,"safe":machine,"safe_address":cfg.safe,
            "guardian":gas["guardian"],"operator":gas["operator"],"native_unit":gas["native_unit"],"cycle":cycle,
            "next_action":protection_next_action(status, resume, &cfg.chain, machine, cfg.safe),
            "check_action":{"tool":"get_onboarding_status","args":{"chain":cfg.chain}}})
    }

    pub(super) async fn gas_health(&self, name: &str, onchain: Option<&str>) -> Value {
        let settings = self.settings();
        let Some(cfg) = settings.machines.get(name) else {
            return json!({"error":"Safe not configured"});
        };
        let network = crate::kit_chain::network_by_key(&cfg.chain);
        let operator = cfg.read_operator(self.signer_operator());
        let guardian =
            crate::settings::guardian_address_for(cfg, &settings.state_dir()).map(|g| g.address);
        let libraries = self.libraries();
        // Is the loaded library merely older than the Safe's instructions (an Orbit
        // that has not caught up) rather than a mismatch?
        #[cfg(feature = "write")]
        let stale = match onchain {
            Some(live) => self.live_root_is_reviewed(name, live).await,
            None => false,
        };
        #[cfg(not(feature = "write"))]
        let stale = false;
        let permission = active_permission(
            libraries.get(name),
            onchain,
            stale,
            crate::chain::chain_id_for(&cfg.chain),
        );
        let erc20_permission = active_erc20_permission(libraries.get(name), onchain, stale);
        let unknown = |reason: &str| {
            json!({
            "chain":cfg.chain,"native_unit":network.map(|n|n.native_symbol),"native_decimals":18,
            "observed_at":chrono::Utc::now().to_rfc3339(),"block":null,"error":reason,
            "operator":role_status(GasRole::Operator,operator,None,None,Some(reason)),
            "guardian":role_status(GasRole::Guardian,guardian,None,None,Some(reason)),
            "active_top_up_permission":{"status":"unknown","reason":reason},"active_erc20_transfer_permissions":{"status":"unknown","reason":reason},
            "safe_wrapped_native":{"balance_base_units":null,"error":reason}})
        };
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return unknown("RPC provider unavailable");
        };
        let snapshot = self
            .inner
            .indexer
            .lock()
            .ok()
            .and_then(|s| s.latest_snapshot(name).ok().flatten())
            .map(|row| row.balances_json);
        let deadline = tokio::time::Instant::now() + GAS_READS_WITHIN;
        let reads = async {
            let identity = crate::chain::read_cache::chain_id(provider)
                .await
                .map_err(|_| "RPC chain identity unavailable")?;
            if crate::chain::chain_id_for(&cfg.chain) != Some(identity) {
                return Err("RPC chain identity mismatch");
            }
            // The fee a send signs with, so "can pay for its next action" is what the
            // node will accept.
            let (block, price) = tokio::join!(
                provider.get_block_number(),
                crate::setup::send_fee_per_gas(provider)
            );
            let price = price.ok();
            let mut roles = Vec::new();
            for (role, address) in [(GasRole::Operator, operator), (GasRole::Guardian, guardian)] {
                let (balance, error) = match address {
                    None => (None, Some("Key identity unavailable")),
                    Some(a) => match provider.get_balance(a).await {
                        Ok(b) => (Some(b), None),
                        Err(_) => (None, Some("Native balance RPC read failed")),
                    },
                };
                roles.push(role_status(
                    role,
                    address,
                    balance,
                    price,
                    error.or(if price.is_none() {
                        Some("Gas price RPC read failed")
                    } else {
                        None
                    }),
                ));
            }
            let (wrapped, affordability) = refill_rows(
                provider,
                cfg,
                network.map_or("native", |n| n.native_symbol),
                (operator, guardian),
                permission["permissions"]
                    .as_array()
                    .map_or(&[][..], |a| a.as_slice()),
                snapshot.as_deref(),
                deadline,
            )
            .await;
            // Core spot HYPE, only where a withdraw from Hyperliquid can need it.
            let state_dir = settings.state_dir();
            let lib = libraries.get(name);
            let core_hype = if core_hype_row_applies(
                crate::chain::chain_id_for(&cfg.chain),
                lib.is_some_and(|l| {
                    crate::perp_markets::holds_template_position(l, &state_dir, name)
                }),
            ) {
                let top_up =
                    lib.and_then(|l| crate::perp_markets::spot_buy_action(l, &state_dir, name));
                let spot = crate::reads::hypercore::safe_core_spot(cfg.safe).await;
                Some(safe_core_hype_row(spot.as_ref(), top_up.as_deref()))
            } else {
                None
            };
            let mut out = json!({"chain":cfg.chain,"native_unit":network.map(|n|n.native_symbol),"native_decimals":18,
                "observed_at":chrono::Utc::now().to_rfc3339(),"block":block.ok(),"read_consistency":"Latest RPC reads during this observation; not an atomic block-pinned snapshot","gas_price_base_units":price.map(|p|p.to_string()),
                "operator":roles[0],"guardian":roles[1],"active_top_up_permission":permission,"active_erc20_transfer_permissions":erc20_permission,
                "safe_wrapped_native":wrapped,"refill_affordability":affordability});
            if let Some(row) = core_hype {
                out["safe_core_hype"] = row;
            }
            Ok(out)
        };
        match tokio::time::timeout_at(deadline, reads).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => unknown(e),
            Err(_) => unknown("Gas observation deadline exceeded"),
        }
    }
}

#[cfg(test)]
#[path = "gas_top_up_source_tests.rs"]
mod gas_top_up_source_tests;
#[cfg(all(test, feature = "write"))]
#[path = "gas_top_up_timed_fork_tests.rs"]
mod gas_top_up_timed_fork_tests;
#[cfg(test)]
mod tests {
    use super::*;
    fn fixed_fixture() -> crate::instructions::Action {
        fixed_fixture_to(Address::repeat_byte(3))
    }
    fn fixed_fixture_to(recipient: Address) -> crate::instructions::Action {
        use alloy::primitives::{B256, Bytes, U128, keccak256};
        let token = Address::repeat_byte(1);
        let helper = Address::repeat_byte(2);
        let word = |a: Address| {
            let mut w = vec![0; 12];
            w.extend_from_slice(a.as_slice());
            Bytes::from(w)
        };
        let command = |signature: &str, args: [u8; 2], target: Address| {
            let mut c = [0u8; 32];
            c[..4].copy_from_slice(&keccak256(signature)[..4]);
            c[4] = 1;
            c[5..7].copy_from_slice(&args);
            c[7] = 255;
            c[11] = 255;
            c[12..].copy_from_slice(target.as_slice());
            B256::from(c)
        };
        crate::instructions::Action {
            qualified_name: "arbitrary.label".into(),
            protocol: "arbitrary".into(),
            action: "arbitrary".into(),
            token: "arbitrary".into(),
            kind: crate::instructions::ActionKind::Harvest,
            leaf_hash: B256::ZERO,
            params: vec![],
            proof: vec![],
            instruction: transpiler::types::MakinaInstruction {
                position_id: U256::from(1),
                description: None,
                tags: vec![],
                is_debt: false,
                group_id: U256::ZERO,
                instruction_type: transpiler::types::InstructionType::Harvest,
                affected_tokens: vec![],
                position_tokens: vec![],
                commands: vec![
                    command("approve(address,uint256)", [0, 1], token),
                    command("unwrapAndSend(address,uint256)", [2, 1], helper),
                ],
                state: vec![
                    word(helper),
                    Bytes::from(U256::from(500).to_be_bytes::<32>().to_vec()),
                    word(recipient),
                ],
                bitmap: U128::from(7u128 << 125),
                inputs_slots: vec![],
            },
        }
    }
    /// At execution and simulation, a committed Core-deposit recipient on HyperEVM
    /// is refused before any gate; the same leaf elsewhere is not.
    #[cfg(feature = "write")]
    #[test]
    fn core_deposit_leaf_is_refused_at_execution_on_hyperevm_only() {
        use crate::pipeline::core_credit_refusal_for;
        let leaf = fixed_fixture_to(crate::gas_top_up::CORE_DEPOSIT_ADDRESS);
        let refusal = core_credit_refusal_for("hyperevm", &leaf).expect("refused");
        assert_eq!(refusal.rule, "core_credit_via_forwarder");
        assert_eq!(
            refusal.message,
            crate::gas_top_up::CORE_CREDIT_VIA_FORWARDER_NOTICE
        );
        assert!(core_credit_refusal_for("base", &leaf).is_none());
        assert!(core_credit_refusal_for("hyperevm", &fixed_fixture()).is_none());
        assert_eq!(
            crate::activity::core_escrow_detail(
                "hyperevm",
                None,
                Some(&serde_json::json!({"kind":"harvest","action":"x"}))
            ),
            None,
            "no library, no attribution"
        );
    }
    fn facts(sufficient: Option<bool>, healthy: bool, live: bool, covers: bool) -> ProtectionFacts {
        ProtectionFacts {
            guardian_sufficient: sufficient,
            healthy,
            watchdog_live: live,
            watchdog_covers_scope: covers,
            watchdog_extension_saved: false,
            host_supported: true,
            watchdog_stopped: false,
            watchdog_stuck: false,
            watchdog_read_unanswered: None,
        }
    }
    /// Right after `prepare_watchdog` extends the running watchdog, its saved
    /// configuration already names this Safe while the daemon has not reloaded yet.
    /// That is a wait, not another action.
    #[test]
    fn a_saved_extension_the_watchdog_has_not_loaded_yet_is_a_wait() {
        let v = protection_verdict(ProtectionFacts {
            watchdog_extension_saved: true,
            ..facts(Some(true), false, true, false)
        });
        assert_eq!(v.status, "watchdog_unverified");
        assert!(!v.resume);
        // An unfunded guardian still comes first.
        let unfunded = protection_verdict(ProtectionFacts {
            watchdog_extension_saved: true,
            ..facts(Some(false), false, true, false)
        });
        assert_eq!(unfunded.status, "needs_funding");
    }
    /// A saved extension is a wait only for a bounded time, and not once the running
    /// watchdog has refused to reload it; then the owner sees the action again
    /// (`needs_watchdog`).
    #[cfg(feature = "write")]
    #[test]
    fn a_refused_or_overdue_extension_is_no_longer_a_wait() {
        let cycle =
            |digest: &str, error: Option<&str>, observed_unix| crate::watchdog_runtime::Cycle {
                unhealthy_since: None,
                version: None,
                pid: 1,
                process_start: None,
                config_digest: digest.into(),
                scope_reload_version: Some(1),
                local_settings_version: Some(1),
                restart_hold_version: Some(1),
                held_revision: None,
                scopes: vec![],
                observed_unix,
                healthy: error.is_none(),
                error: error.map(str::to_owned),
                healthy_scopes: None,
                unmeasured: None,
                scope_status: None,
            };
        let saved = 1_000;
        // Just saved; the running watchdog has not cycled since.
        assert!(extension_pending(
            saved,
            "new",
            Some(&cycle("old", None, 990)),
            1_010
        ));
        // It cycled on the old configuration without an error: still a wait.
        assert!(extension_pending(
            saved,
            "new",
            Some(&cycle("old", None, 1_020)),
            1_030
        ));
        // An error after the save while still on the old configuration: the
        // reload was refused.
        assert!(!extension_pending(
            saved,
            "new",
            Some(&cycle("old", Some("reload refused"), 1_020)),
            1_030
        ));
        // An error from before the save says nothing about this reload.
        assert!(extension_pending(
            saved,
            "new",
            Some(&cycle("old", Some("earlier"), 990)),
            1_030
        ));
        // Past the bound, whatever the cycle says.
        assert!(!extension_pending(
            saved,
            "new",
            Some(&cycle("old", None, 1_100)),
            saved + EXTENSION_RELOAD_SECS + 1
        ));
        assert!(extension_pending(
            saved,
            "new",
            None,
            saved + EXTENSION_RELOAD_SECS
        ));
        // And a no-longer-pending extension is the action again.
        let v = protection_verdict(ProtectionFacts {
            watchdog_extension_saved: false,
            ..facts(Some(true), false, true, false)
        });
        assert_eq!(v.status, "needs_watchdog");
        assert!(v.resume);
    }
    /// Protection's next names the tool that does the step, with the full identity,
    /// whatever the root: the guardian plan for an unfunded guardian,
    /// prepare_watchdog for a stopped or missing watchdog. Never run_quick_setup,
    /// which refuses or stops short of the watchdog.
    #[test]
    fn protection_next_names_the_right_tool_with_the_full_identity() {
        let safe = Address::repeat_byte(9);
        let identity = json!({"safe":"eth-safe","expected_safe":safe,"expected_chain_id":1});
        let next = |status| protection_next_action(status, true, "mainnet", "eth-safe", safe);
        let plan = next("needs_funding").unwrap();
        assert_eq!(plan["tool"], "get_protection_plan");
        assert_eq!(plan["args"], identity);
        let start = next("needs_watchdog").unwrap();
        assert_eq!(start["tool"], "prepare_watchdog");
        assert_eq!(start["args"], identity);
        for status in ["needs_funding", "needs_watchdog"] {
            for tool in ["run_quick_setup", "fund_guardian"] {
                assert_ne!(next(status).unwrap()["tool"], tool);
            }
        }
        assert!(
            protection_next_action("watchdog_unverified", false, "mainnet", "eth-safe", safe)
                .is_none()
        );
    }
    /// An added network whose guardian is unfunded, while the watchdog already runs
    /// for the first network, must ask for guardian funding first (the live watchdog
    /// does not watch the new network, and extending it needs the funded guardian).
    #[test]
    fn an_added_network_asks_for_guardian_funding_before_watchdog_health() {
        let v = protection_verdict(facts(Some(false), false, true, false));
        assert_eq!(v.status, "needs_funding");
        assert!(v.resume, "funding is an action the owner can take now");
        // The same order holds when the live watchdog does watch this Safe:
        // an unfunded guardian cannot pause, whatever the watchdog reports.
        assert_eq!(
            protection_verdict(facts(Some(false), false, true, true)).status,
            "needs_funding"
        );
    }
    /// Once the guardian is funded, a live watchdog that does not watch this
    /// network is extended to it (prepare_watchdog), not waited on.
    #[test]
    fn a_live_watchdog_that_does_not_watch_this_network_is_extended_not_waited_on() {
        let v = protection_verdict(facts(Some(true), false, true, false));
        assert_eq!(v.status, "needs_watchdog");
        assert!(v.resume);
        assert!(!v.reason.contains("minute"), "{}", v.reason);
        assert!(!v.reason.contains("hasn't reported"), "{}", v.reason);
    }
    /// Waiting is still right when the running watchdog does watch this Safe
    /// and simply has not reported a healthy cycle yet.
    #[test]
    fn a_watchdog_that_watches_this_safe_but_has_not_reported_is_a_wait() {
        let v = protection_verdict(facts(Some(true), false, true, true));
        assert_eq!(v.status, "watchdog_unverified");
        assert!(!v.resume);
        assert_eq!(
            protection_verdict(facts(Some(true), true, true, true)).status,
            "healthy"
        );
        assert_eq!(
            protection_verdict(facts(None, false, true, true)).status,
            "unknown"
        );
        assert_eq!(
            protection_verdict(facts(Some(true), false, false, false)).status,
            "needs_watchdog"
        );
        let unsupported = ProtectionFacts {
            host_supported: false,
            ..facts(Some(false), false, false, false)
        };
        assert_eq!(protection_verdict(unsupported).status, "unsupported_host");
    }
    #[test]
    fn fixed_encoding_discovered_without_trusting_label() {
        let v = decode_fixed(&fixed_fixture(), Some(8453)).unwrap();
        assert_eq!(v["amount_base_units"], "500");
        assert_eq!(v["recipient"], Address::repeat_byte(3).to_checksum(None));
    }
    #[test]
    fn changed_layout_and_unpinned_state_rejected() {
        for (command, offset, value) in [
            (0, 4, 0),
            (0, 7, 0),
            (1, 11, 0),
            (1, 0, 0),
            (1, 12, 9),
            (0, 5, 128),
        ] {
            let mut a = fixed_fixture();
            a.instruction.commands[command][offset] = value;
            assert!(
                decode_fixed(&a, Some(8453)).is_err(),
                "command {command} byte {offset}"
            );
        }
        let mut a = fixed_fixture();
        a.instruction.bitmap = alloy::primitives::U128::ZERO;
        assert!(decode_fixed(&a, Some(8453)).is_err());
        let mut a = fixed_fixture();
        a.instruction.commands.swap(0, 1);
        assert!(decode_fixed(&a, Some(8453)).is_err());
        let mut a = fixed_fixture();
        a.instruction
            .inputs_slots
            .push(transpiler::types::RootfileInputSlot {
                index: 1,
                name: "amount".into(),
                r#type: transpiler::types::InputSlotType::Uint,
                meta_type: None,
            });
        assert!(decode_fixed(&a, Some(8453)).is_err());
    }
    #[test]
    fn noncanonical_addresses_and_unequal_amounts_rejected() {
        let mut a = fixed_fixture();
        let mut word = a.instruction.state[2].to_vec();
        word[0] = 1;
        a.instruction.state[2] = word.into();
        assert!(decode_fixed(&a, Some(8453)).is_err());
        let mut a = fixed_fixture();
        a.instruction.commands[1][6] = 2;
        assert!(decode_fixed(&a, Some(8453)).is_err());
        let mut a = fixed_fixture();
        a.instruction.state[1] = vec![0; 32].into();
        assert!(decode_fixed(&a, Some(8453)).is_err());
    }
    fn erc20_fixture() -> crate::instructions::Action {
        let mut a = fixed_fixture();
        a.kind = crate::instructions::ActionKind::Harvest;
        a.instruction.instruction_type = transpiler::types::InstructionType::Harvest;
        a.instruction.commands.truncate(1);
        a.instruction.commands[0][..4]
            .copy_from_slice(&alloy::primitives::keccak256("transfer(address,uint256)")[..4]);
        a.instruction.bitmap = alloy::primitives::U128::from(1u128 << 127);
        a.instruction.inputs_slots = vec![transpiler::types::RootfileInputSlot {
            index: 1,
            name: "amount_to_transfer".into(),
            r#type: transpiler::types::InputSlotType::Uint,
            meta_type: None,
        }];
        a.params = vec![crate::instructions::ActionParam {
            name: "amount_to_transfer".into(),
            state_index: 1,
            kind: "uint".into(),
            has_meta_type: false,
        }];
        a
    }
    #[test]
    fn erc20_decodes_fixed_recipient_and_unbounded_runtime_amount() {
        let a = erc20_fixture();
        let v = decode_erc20(&a).unwrap();
        assert_eq!(
            v["token_address"],
            Address::repeat_byte(1).to_checksum(None)
        );
        assert_eq!(v["recipient"], Address::repeat_byte(2).to_checksum(None));
        assert_eq!(v["amount_policy"], "operator_selected_uint256");
        assert!(v["root_amount_cap"].is_null());
    }
    #[test]
    fn erc20_rejects_changed_recipient_binding_or_amount_slot() {
        let mut a = erc20_fixture();
        a.instruction.bitmap = alloy::primitives::U128::ZERO;
        assert!(decode_erc20(&a).is_err());
        let mut a = erc20_fixture();
        a.instruction.inputs_slots[0].index = 0;
        assert!(decode_erc20(&a).is_err());
        let mut a = erc20_fixture();
        a.instruction.commands[0][5] = 1;
        assert!(decode_erc20(&a).is_err());
        let mut a = erc20_fixture();
        a.instruction.commands[0][6] = 2;
        assert!(decode_erc20(&a).is_err());
        let mut a = erc20_fixture();
        a.instruction.bitmap = alloy::primitives::U128::MAX;
        assert!(decode_erc20(&a).is_err());
        let mut a = erc20_fixture();
        let mut w = a.instruction.state[0].to_vec();
        w[0] = 1;
        a.instruction.state[0] = w.into();
        assert!(decode_erc20(&a).is_err());
    }
    #[test]
    fn erc20_rejects_extra_calls_and_delegatecall() {
        let mut a = erc20_fixture();
        a.instruction.commands.push(a.instruction.commands[0]);
        assert!(decode_erc20(&a).is_err());
        let mut a = erc20_fixture();
        a.instruction.commands[0][4] = 0;
        assert!(decode_erc20(&a).is_err());
    }
    fn hyperliquid_fixture() -> crate::instructions::Action {
        // Exact archived compiled shape; fixture provenance explicitly says fork-only.
        let v: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-deposit-shape.json"
        ))
        .unwrap();
        let v = &v["actions"]["Hyperliquid USDC funding and withdrawal"];
        let mut a = erc20_fixture();
        a.instruction.commands = v["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().parse().unwrap())
            .collect();
        a.instruction.state = v["state"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().parse().unwrap())
            .collect();
        a.instruction.bitmap = v["bitmap"].as_str().unwrap().parse().unwrap();
        a.instruction.inputs_slots[0].index = 0;
        a.instruction.inputs_slots[0].name = "usdc_amount".into();
        a.params[0].state_index = 0;
        a.params[0].name = "usdc_amount".into();
        a
    }

    #[test]
    fn hyperliquid_measurement_requires_the_committed_deposit_shape() {
        use crate::instructions::operational::{decode_hyperliquid_deposit, measurement_tokens};
        let a = hyperliquid_fixture();
        let decoded = decode_hyperliquid_deposit(&a).unwrap();
        assert_eq!(
            decoded.token,
            alloy::primitives::address!("b88339cb7199b77e23db6e890353e22632ba630f")
        );
        assert_eq!(
            decoded.recipient,
            alloy::primitives::address!("5afe000000000000000000000000000000000007")
        );
        for (cmd, offset) in [
            (0, 0),
            (0, 4),
            (0, 6),
            (0, 12),
            (1, 0),
            (1, 4),
            (1, 6),
            (1, 7),
            (1, 8),
            (1, 11),
            (1, 12),
        ] {
            let mut bad = a.clone();
            bad.instruction.commands[cmd][offset] ^= 1;
            assert!(
                measurement_tokens(&bad).is_empty(),
                "command {cmd} byte {offset}"
            );
        }
        let mut bad = a.clone();
        bad.instruction.bitmap = alloy::primitives::U128::ZERO;
        assert!(measurement_tokens(&bad).is_empty());
        let mut bad = a.clone();
        bad.instruction.commands.push(a.instruction.commands[0]);
        assert!(measurement_tokens(&bad).is_empty());
        let mut bad = a.clone();
        bad.instruction.state[3] = U256::from(1).to_be_bytes::<32>().to_vec().into();
        assert!(measurement_tokens(&bad).is_empty());
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn operational_build_measures_tokens_without_changing_the_harvest_leaf() {
        use crate::{
            chain::module::IMakinaXModule,
            writes::build::{CallSpec, build_call},
        };
        use alloy::sol_types::SolCall;
        for (fixture, token) in [
            (fixed_fixture(), Address::repeat_byte(1)),
            (erc20_fixture(), Address::repeat_byte(1)),
            (
                hyperliquid_fixture(),
                alloy::primitives::address!("b88339cb7199b77e23db6e890353e22632ba630f"),
            ),
        ] {
            let expected = fixture.instruction.clone();
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("root.toml");
            let mut rootfile = transpiler::types::Rootfile::default();
            rootfile
                .instructions
                .entry("any".into())
                .or_default()
                .entry("transfer".into())
                .or_default()
                .insert("asset".into(), expected.clone());
            std::fs::write(&path, toml::to_string(&rootfile).unwrap()).unwrap();
            let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
                .await
                .unwrap();
            let action = lib.iter().next().unwrap();
            let params = action
                .params
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        crate::instructions::builder::ParamValue::Str("1250000".into()),
                    )
                })
                .collect();
            let cfg = crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines
                ["demo"]
                .clone();
            let built = build_call(
                &cfg,
                &lib,
                &CallSpec::Harvest {
                    action: action.qualified_name.clone(),
                    params,
                    swap_orders: vec![],
                },
            )
            .unwrap();
            assert_eq!(built.affected_tokens, vec![token]);
            assert!(!built.has_real_accounting);
            let decoded = IMakinaXModule::harvestCall::abi_decode(&built.data).unwrap();
            assert!(decoded.instruction.affectedTokens.is_empty());
            assert_eq!(decoded.instruction.commands, expected.commands);
            assert_eq!(
                decoded.instruction.stateBitmap,
                expected.bitmap.to::<u128>()
            );
            assert_eq!(
                crate::instructions::feed_required_tokens(lib.iter()),
                [token].into_iter().collect()
            );
            let mut invalid = action.clone();
            invalid.instruction.commands[0][4] = 0;
            assert!(crate::instructions::operational::measurement_tokens(&invalid).is_empty());
        }
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn checkout_permission_evidence_captures_exact_roots_and_survives_source_changes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("permissions.toml");
        let mut rootfile = transpiler::types::Rootfile::default();
        let entries = rootfile
            .instructions
            .entry("any".into())
            .or_default()
            .entry("transfer".into())
            .or_default();
        entries.insert("native".into(), fixed_fixture().instruction);
        entries.insert("token".into(), erc20_fixture().instruction);
        std::fs::write(&path, toml::to_string(&rootfile).unwrap()).unwrap();
        let source = crate::settings::RootfileSource::Local(path.clone());
        let before = InstructionLibrary::load(&source).await.unwrap();
        rootfile
            .instructions
            .get_mut("any")
            .unwrap()
            .get_mut("transfer")
            .unwrap()
            .get_mut("native")
            .unwrap()
            .state[1] = alloy::primitives::Bytes::from(
            U256::from(3_000_000_000_000_000u64)
                .to_be_bytes::<32>()
                .to_vec(),
        );
        std::fs::write(&path, toml::to_string(&rootfile).unwrap()).unwrap();
        let requested = InstructionLibrary::load(&source).await.unwrap();
        let review = crate::owner::permission_review::Review::capture(
            &before,
            &requested,
            999,
            Some(Address::repeat_byte(3)),
            None,
            Some("gas-exact-revision".into()),
            Some("erc20-exact-revision".into()),
        );
        assert!(review.matches_roots(before.root(), Some(requested.root())));
        assert!(!review.matches_roots(requested.root(), Some(before.root())));
        let frozen = serde_json::to_value(&review).unwrap();
        assert_eq!(frozen["native_symbol"], "HYPE");
        assert_eq!(frozen["gas_revision"], "gas-exact-revision");
        let transfers = frozen["requested"]["transfers"].as_array().unwrap();
        let native = transfers
            .iter()
            .find(|t| t["kind"] == "native_fixed")
            .unwrap();
        assert_eq!(native["amount_base_units"], "3000000000000000");
        assert_eq!(native["role"], "Operator");
        assert_eq!(
            native["recipient"],
            format!("{:?}", Address::repeat_byte(3))
        );
        assert!(
            transfers
                .iter()
                .any(|t| t["kind"] == "erc20" && t.get("amount_base_units").is_none())
        );
        std::fs::write(path, "changed mutable source").unwrap();
        assert_eq!(serde_json::to_value(&review).unwrap(), frozen);
        let restored: crate::owner::permission_review::Review =
            serde_json::from_value(frozen.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), frozen);
    }

    #[tokio::test]
    async fn loaded_erc20_library_requires_current_root() {
        let fixture = erc20_fixture();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("root.toml");
        let mut rootfile = transpiler::types::Rootfile::default();
        rootfile
            .instructions
            .entry("any".into())
            .or_default()
            .entry("transfer".into())
            .or_default()
            .insert("asset".into(), fixture.instruction);
        std::fs::write(&path, toml::to_string(&rootfile).unwrap()).unwrap();
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
            .await
            .unwrap();
        let root = format!("{:?}", lib.root());
        let v = active_erc20_permission(Some(&lib), Some(&root), false);
        assert_eq!(v["status"], "permission_available");
        assert_eq!(
            v["permissions"][0]["amount_policy"],
            "operator_selected_uint256"
        );
        assert_eq!(
            active_erc20_permission(Some(&lib), Some("wrong"), false)["status"],
            "unknown"
        );
        assert_eq!(
            active_permission(Some(&lib), Some(&root), false, Some(8453))["status"],
            "absent"
        );
    }
    /// The Gas Top Up with a minimum interval is listed with its interval and where the
    /// timer lives, on the network whose helpers it uses and nowhere else.
    #[test]
    fn a_timed_top_up_is_listed_with_its_interval_on_its_own_network_only() {
        use crate::instructions::{cooldown_fixture as fx, operational as shape};
        let lib = fx::compile_blocking(8453, fx::prototypes(8453));
        let root = format!("{:?}", lib.root());
        let v = active_permission(Some(&lib), Some(&root), false, Some(8453));
        assert_eq!(v["status"], "permission_available", "{v}");
        let entries = v["permissions"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            assert_eq!(entry["min_interval_seconds"], fx::INTERVAL);
            assert_eq!(
                entry["repeat_rule"],
                "At most once every 8 hours for this wallet. The Safe refuses an earlier top-up."
            );
            let cooldown = entry_cooldown(entry).expect("the entry carries its timer");
            assert_eq!(Some(cooldown.contracts), shape::cooldown_contracts(8453));
            let operator = entry["recipient"] == fx::OPERATOR.to_checksum(None);
            assert_eq!(
                cooldown.key,
                if operator {
                    shape::COOLDOWN_KEY_OPERATOR
                } else {
                    shape::COOLDOWN_KEY_GUARDIAN
                }
            );
        }
        // The same root read as another network's: Base's helpers are not accepted there,
        // so nothing is listed as a permission and both are named for review.
        for chain in [Some(1), Some(999), Some(10), None] {
            let v = active_permission(Some(&lib), Some(&root), false, chain);
            assert_eq!(v["status"], "unknown", "{chain:?}");
            assert_eq!(v["permissions"].as_array().unwrap().len(), 0);
            assert_eq!(v["unverified_candidates"].as_array().unwrap().len(), 2);
        }
        // The two-call leaf is listed as before, with no interval fields.
        let old = decode_fixed(&fixed_fixture(), Some(8453)).unwrap();
        assert_eq!(old["repeatable"], true);
        assert!(old.get("min_interval_seconds").is_none());
        assert!(entry_cooldown(&old).is_none());
    }

    /// The owner's permission review shows the wait; history and activity read the timed
    /// leaf as the fee top-up it is.
    #[cfg(feature = "write")]
    #[test]
    fn the_review_and_the_activity_read_a_timed_top_up_like_the_two_call_one() {
        use crate::instructions::cooldown_fixture as fx;
        let lib = fx::compile_blocking(8453, fx::prototypes(8453));
        let review = crate::owner::permission_review::Review::capture(
            &lib,
            &lib,
            8453,
            Some(fx::OPERATOR),
            Some(fx::GUARDIAN),
            None,
            None,
        );
        let json = serde_json::to_value(&review).unwrap();
        let transfers = json["requested"]["transfers"].as_array().unwrap();
        assert_eq!(transfers.len(), 2);
        for t in transfers {
            assert_eq!(t["kind"], "native_fixed");
            assert_eq!(t["min_interval_seconds"], fx::INTERVAL);
            assert!(t["role"] == "Operator" || t["role"] == "Guardian");
            assert!(t["amount_base_units"].is_string() && t["recipient"].is_string());
        }
        assert_eq!(json["requested"]["unverified_actions"], json!([]));
        // Round trip, and a review stored before the field existed still reads.
        let restored: crate::owner::permission_review::Review =
            serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), json);
        let mut stored = json.clone();
        for side in ["before", "requested"] {
            for t in stored[side]["transfers"].as_array_mut().unwrap() {
                t.as_object_mut().unwrap().remove("min_interval_seconds");
            }
        }
        serde_json::from_value::<crate::owner::permission_review::Review>(stored).unwrap();
        // On a network whose helpers these are not, the wait is not claimed.
        let elsewhere = serde_json::to_value(crate::owner::permission_review::Review::capture(
            &lib, &lib, 1, None, None, None, None,
        ))
        .unwrap();
        assert_eq!(elsewhere["requested"]["transfers"], json!([]));
        assert_eq!(
            elsewhere["requested"]["unverified_actions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // Activity: a fee top-up, as for the two-call leaf.
        let action = lib.iter().next().unwrap();
        let recorded = crate::activity::record_with_library(
            &json!({"kind":"harvest","action":action.qualified_name}),
            "base",
            &lib,
            fx::SAFE,
        );
        assert_eq!(recorded["summary"]["kind"], "gas_top_up", "{recorded}");
        // The Core-deposit guard reads the timed leaf's recipient too.
        assert!(crate::pipeline::core_credit_refusal_for("hyperevm", action).is_none());
        let mut positions = fx::prototypes(999);
        positions.truncate(1);
        positions[0].vars.insert(
            "to".into(),
            crate::gas_top_up::CORE_DEPOSIT_ADDRESS.to_checksum(None),
        );
        positions[0].vars.insert(
            "cooldown_key".into(),
            format!(
                "{:#x}",
                crate::instructions::operational::cooldown_key_for(
                    crate::gas_top_up::CORE_DEPOSIT_ADDRESS
                )
            ),
        );
        let core = fx::compile_blocking(999, positions);
        let refusal =
            crate::pipeline::core_credit_refusal_for("hyperevm", core.iter().next().unwrap())
                .expect("a timed leaf to the Core deposit address is refused");
        assert_eq!(refusal.rule, "core_credit_via_forwarder");
    }

    #[test]
    fn allowance_membership_uses_commands_and_keeps_unknown_zero_valued_holdings() {
        use crate::instructions::{
            ActionKind,
            operational::{AccountingRole, accounting_role},
        };
        let mut approval = fixed_fixture();
        approval.kind = ActionKind::Management;
        approval.instruction.instruction_type = transpiler::types::InstructionType::Management;
        approval.instruction.commands.truncate(1);
        let mut accounting = approval.clone();
        accounting.kind = ActionKind::Accounting;
        accounting.instruction.instruction_type = transpiler::types::InstructionType::Accounting;
        accounting.instruction.commands.clear();
        accounting.instruction.state = vec![
            U256::ZERO.to_be_bytes::<32>().to_vec().into(),
            U256::MAX.to_be_bytes::<32>().to_vec().into(),
        ];
        assert_eq!(
            accounting_role(&accounting, [&approval].into_iter()),
            AccountingRole::AllowancePermission
        );
        assert_eq!(
            accounting_role(&accounting, [].into_iter()),
            AccountingRole::Holding
        );
        let mut unknown = approval.clone();
        unknown.instruction.commands[0][0] ^= 1;
        assert_eq!(
            accounting_role(&accounting, [&unknown].into_iter()),
            AccountingRole::Holding
        );
        let mut nonzero = accounting.clone();
        nonzero.instruction.state[0] = U256::from(1).to_be_bytes::<32>().to_vec().into();
        assert_eq!(
            accounting_role(&nonzero, [&approval].into_iter()),
            AccountingRole::Holding
        );
        let mut read = [0u8; 32];
        read[..4].copy_from_slice(&alloy::primitives::keccak256("decimals()")[..4]);
        read[4] = 1;
        read[5] = 255;
        read[11] = 255;
        read[12..].copy_from_slice(Address::repeat_byte(1).as_slice());
        accounting.instruction.commands = vec![read.into()];
        assert_eq!(
            accounting_role(&accounting, [&approval].into_iter()),
            AccountingRole::AllowancePermission
        );
        accounting.instruction.commands[0][11] = 0; // Overwriting NAV is not an ignored read.
        assert_eq!(
            accounting_role(&accounting, [&approval].into_iter()),
            AccountingRole::Holding
        );
    }

    #[test]
    fn unreadable_is_not_zero_or_low() {
        let v = role_status(
            GasRole::Operator,
            Some(Address::ZERO),
            None,
            Some(1),
            Some("RPC failed"),
        );
        assert!(v["balance_base_units"].is_null());
        assert!(v["low"].is_null());
    }
    /// The operator between one action and its reserve: sufficient, with the
    /// operator's advisory, and the same answer `get_onboarding_status` gets from
    /// `gas_sufficiency` (its only producer).
    #[test]
    fn operator_between_one_action_and_the_reserve_is_sufficient_with_an_advisory() {
        let price = 1_000_000_000u128;
        let between = crate::setup::one_action_wei(price);
        assert!(between < crate::setup::gas_floor_wei(GasRole::Operator, price));
        let v = role_status(
            GasRole::Operator,
            Some(Address::ZERO),
            Some(between),
            Some(price),
            None,
        );
        assert_eq!(v["sufficient"], true);
        assert_eq!(v["low"], false);
        assert!(v["action"].is_null());
        assert_eq!(
            v["reserve_advisory"],
            crate::setup::OPERATOR_TOP_UP_ADVISORY
        );
        let gather = crate::setup::gas_sufficiency(GasRole::Operator, between, Some(price));
        assert_eq!(gather.as_tri(), &crate::truth::Tri::Known(true));
        let short = role_status(
            GasRole::Operator,
            Some(Address::ZERO),
            Some(between - U256::from(1u64)),
            Some(price),
            None,
        );
        assert_eq!(short["sufficient"], false);
        assert!(short["reserve_advisory"].is_null());
        let full = role_status(
            GasRole::Operator,
            Some(Address::ZERO),
            Some(crate::setup::gas_floor_wei(GasRole::Operator, price)),
            Some(price),
            None,
        );
        assert_eq!(full["sufficient"], true);
        assert!(full["reserve_advisory"].is_null());
    }
    #[test]
    fn zero_is_low_even_without_price() {
        let v = role_status(
            GasRole::Operator,
            Some(Address::ZERO),
            Some(U256::ZERO),
            None,
            None,
        );
        assert_eq!(v["low"], true);
        assert!(v["floor_base_units"].is_null());
    }
    #[test]
    fn missing_library_cannot_grant_permission() {
        assert_eq!(
            active_permission(None, None, false, None)["status"],
            "unknown"
        );
        // Both cases refuse to list permissions (the loaded library belongs to the
        // old root either way), but the reason says which situation it is: an Orbit
        // that has not caught up has not failed a verification and must not read as a
        // broken Safe.
        assert_eq!(
            stale_or_mismatched(false),
            "Loaded root is not verified against the current on-chain root"
        );
        assert_eq!(
            stale_or_mismatched(true),
            "Orbit's copy of your permissions is older than the Safe's, so it can't list them yet. Update Orbit to read them again."
        );
        assert!(stale_or_mismatched(true).contains("Update Orbit"));
    }
}

/// The watchdog's own poll of this Safe was rate limited while it was running and
/// watching the Safe. That is "couldn't check", never an action to turn
/// protection on.
#[cfg(test)]
mod rate_limited_watchdog_tests {
    use super::*;
    use crate::watchdog_runtime::{Cycle, Scope};

    fn scope() -> Scope {
        Scope {
            chain_id: 8453,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(3),
        }
    }

    /// A cycle observed at `observed`, its one Safe not vouched for.
    fn cycle_at(kind: &str, reason: Option<&str>, observed: i64) -> Cycle {
        serde_json::from_value(serde_json::json!({
            "pid": 1, "process_start": null, "config_digest": "d",
            "scopes": [scope()], "observed_unix": observed, "healthy": false, "error": null,
            "healthy_scopes": [],
            "scope_status": [{"scope": scope(), "ok": false, "kind": kind, "reason": reason}],
        }))
        .unwrap()
    }

    const NOW: i64 = 1_000_000;

    fn cycle(kind: &str, reason: Option<&str>) -> Cycle {
        cycle_at(kind, reason, NOW)
    }

    fn watched(unanswered: Option<&'static str>) -> ProtectionFacts {
        ProtectionFacts {
            guardian_sufficient: Some(true),
            healthy: false,
            watchdog_live: true,
            watchdog_covers_scope: true,
            watchdog_extension_saved: false,
            host_supported: true,
            watchdog_stopped: false,
            watchdog_stuck: false,
            watchdog_read_unanswered: unanswered,
        }
    }

    /// The kind decides, never the words. A rate-limited poll is "busy"; a lagging
    /// connection or an unread guardian is a neutral "couldn't check"; "slow down" in
    /// another kind's reason (for example a process-level failure joining another
    /// Safe's problem) is not read at all.
    #[test]
    fn a_slowed_watchdog_poll_reads_as_unanswered_by_its_kind() {
        let slow = "the RPC has asked the watchdog to slow down for 4 polls";
        for (kind, reason, want) in [
            ("rate_limited", Some(slow), Some(PROTECTION_UNCHECKED)),
            ("rate_limited", None, Some(PROTECTION_UNCHECKED)),
            ("node_lag", None, Some(PROTECTION_NOT_CHECKED)),
            ("guardian_gas_unchecked", None, Some(PROTECTION_NOT_CHECKED)),
            ("catching_up", Some(slow), None),
            ("other", Some(slow), None),
            ("catching_up", Some("still reading module events"), None),
            ("setup", Some("the module does not match"), None),
        ] {
            assert_eq!(
                watchdog_read_unanswered(Some(&cycle(kind, reason)), &scope(), NOW),
                want,
                "{kind} {reason:?}"
            );
        }
        assert_eq!(watchdog_read_unanswered(None, &scope(), NOW), None);
    }

    /// An old cycle is not "check again in a moment": a stuck watchdog stays
    /// "hasn't reported" (`watchdog_unverified`).
    #[test]
    fn an_old_rate_limited_cycle_is_not_unanswered() {
        let fresh = crate::watchdog_runtime::CYCLE_FRESH_S;
        let at = |observed| {
            watchdog_read_unanswered(
                Some(&cycle_at("rate_limited", None, observed)),
                &scope(),
                NOW,
            )
        };
        assert_eq!(at(NOW - fresh), Some(PROTECTION_UNCHECKED));
        assert_eq!(at(NOW - fresh - 1), None);
        assert_eq!(at(NOW + 5), None, "a cycle from the future is not fresh");
        assert_eq!(
            protection_verdict(watched(at(NOW - fresh - 1))).status,
            "watchdog_unverified"
        );
    }

    #[test]
    fn a_running_watchdog_whose_read_went_unanswered_is_unknown() {
        let v = protection_verdict(watched(Some(PROTECTION_UNCHECKED)));
        assert_eq!(v.status, "unknown");
        assert_eq!(v.reason, PROTECTION_UNCHECKED);
        assert!(!v.resume);
        let v = protection_verdict(watched(Some(PROTECTION_NOT_CHECKED)));
        assert_eq!((v.status, v.reason), ("unknown", PROTECTION_NOT_CHECKED));
        // A watchdog that simply hasn't reported yet is still a wait.
        assert_eq!(
            protection_verdict(watched(None)).status,
            "watchdog_unverified"
        );
        // A guardian read that went unanswered is unknown too.
        let gas = ProtectionFacts {
            guardian_sufficient: None,
            ..watched(None)
        };
        assert_eq!(protection_verdict(gas).status, "unknown");
        // A real negative is never unknown: an unfunded guardian still asks
        // for gas, and a stopped watchdog still asks to start it.
        let unfunded = ProtectionFacts {
            guardian_sufficient: Some(false),
            ..watched(Some(PROTECTION_UNCHECKED))
        };
        assert_eq!(protection_verdict(unfunded).status, "needs_funding");
        let stopped = ProtectionFacts {
            watchdog_live: false,
            watchdog_stopped: true,
            watchdog_stuck: false,
            ..watched(Some(PROTECTION_UNCHECKED))
        };
        assert_eq!(protection_verdict(stopped).status, "needs_watchdog");
    }
}

#[cfg(test)]
mod safe_core_hype_tests {
    //! The Safe's Core spot HYPE as a needed balance, on HyperEVM with a reviewed
    //! perps template position only. Zero against non-zero, no other threshold;
    //! unreadable is never zero.
    use super::{core_hype_row_applies, safe_core_hype_row};

    fn read(hype: &str) -> Option<(String, String, u64)> {
        Some(("44.0".into(), hype.into(), 1))
    }

    #[test]
    fn zero_core_hype_is_low_with_the_top_up_or_the_owner_step() {
        let row = safe_core_hype_row(read("0").as_ref(), Some("hyperliquid.buy_spot.HYPE"));
        assert_eq!(row["low"], true);
        assert_eq!(row["balance"], "0");
        assert_eq!(row["needed"], "more than zero");
        assert_eq!(row["top_up_action"], "hyperliquid.buy_spot.HYPE");
        let action = row["action"].as_str().unwrap();
        assert!(
            action.contains("hyperliquid.buy_spot.HYPE")
                && action.contains(&crate::perp_markets::core_hype_step(Some(
                    "hyperliquid.buy_spot.HYPE"
                ))),
            "{action}"
        );
        let row = safe_core_hype_row(read("0.0").as_ref(), None);
        assert_eq!(row["low"], true);
        assert_eq!(row["top_up_action"], serde_json::Value::Null);
        let action = row["action"].as_str().unwrap();
        assert!(
            action.contains(&crate::perp_markets::core_hype_step(None)),
            "{action}"
        );
        assert!(!action.contains("0x"), "{action}");
    }

    #[test]
    fn some_core_hype_is_not_low_and_asks_nothing() {
        let row = safe_core_hype_row(read("0.0134").as_ref(), None);
        assert_eq!(row["low"], false);
        assert_eq!(row["balance"], "0.0134");
        assert_eq!(row["action"], serde_json::Value::Null);
        assert_eq!(row["error"], serde_json::Value::Null);
    }

    #[test]
    fn unreadable_core_hype_is_unknown_never_zero() {
        for spot in [None, read("unavailable"), read("")] {
            let row = safe_core_hype_row(spot.as_ref(), Some("hyperliquid.buy_spot.HYPE"));
            assert_eq!(row["low"], serde_json::Value::Null, "{row}");
            assert_eq!(row["balance"], serde_json::Value::Null, "{row}");
            assert!(
                row["error"].as_str().is_some_and(|e| !e.is_empty()),
                "{row}"
            );
        }
    }

    #[test]
    fn the_row_applies_on_hyperevm_with_a_perps_template_position_only() {
        assert!(core_hype_row_applies(Some(999), true));
        assert!(!core_hype_row_applies(Some(999), false));
        assert!(!core_hype_row_applies(Some(8453), true));
        assert!(!core_hype_row_applies(None, true));
    }
}
