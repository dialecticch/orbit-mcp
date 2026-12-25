//! Reviewed Hyperliquid market identities. Discovery is not root authority.
use crate::{Error, Result, compose::CaliberPosition};
use alloy::primitives::{Address, B256, U256, keccak256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

pub const PACKAGE: &str = "dialectic/hyperliquid-perps";
pub const SOURCE: &str = "package:dialectic/hyperliquid-perps";
/// The Pro perps layer package id.
pub const ORBIT_PRO_PERPS: &str = "dialectic/orbit-pro-perps";
/// The package ids the reviewed Hyperliquid perps template may come under.
/// An AND with every template check (curator pin, reviewed source, template
/// shape, market review, signer scope), never a substitute.
pub const PERP_TEMPLATE_PACKAGES: [&str; 2] = [PACKAGE, ORBIT_PRO_PERPS];

/// Whether `id` is one of the perps template's package ids (exact).
pub fn is_template_package(id: &str) -> bool {
    PERP_TEMPLATE_PACKAGES.contains(&id)
}

/// The typed code a setup run or checkout stops with while the perps package has no market list.
pub const LIST_NEEDED: &str = "perp_market_list_needed";

/// Where a first setup stands on the market list: `None` when the perps package is not in play,
/// "not_yet" until it is installed, "answered" once a list is saved, "skipped" once skipped (the
/// page asks again), else "needed". A recorded plan decides (a first setup composes only the
/// plan's packages, so an installed perps package the person unticked asks nothing). With no plan
/// recorded, an installed perps package counts, as composition would take it.
pub fn list_step(
    plan_ids: Option<&[String]>,
    installed: &[String],
    draft: Option<&Draft>,
) -> Option<&'static str> {
    let in_play = match plan_ids {
        Some(plan) => plan.iter().any(|id| is_template_package(id)),
        None => installed.iter().any(|i| is_template_package(i)),
    };
    if !in_play {
        return None;
    }
    if installed.iter().any(|i| is_template_package(i)) {
        return Some(match draft {
            None => "needed",
            Some(d) if d.skipped => "skipped",
            Some(_) => "answered",
        });
    }
    Some("not_yet")
}

/// Whether a composed position came from a perps template package.
pub fn is_template_source(source: &str) -> bool {
    source
        .strip_prefix("package:")
        .is_some_and(is_template_package)
}
pub const REVIEWED_SOURCE: &str =
    "Meph1587/hypercore-integrations@b8a2b679b02438a0a151d63a5636fa99e83df500";
/// Existing signed templates keep their exact reviewed source; later sources
/// differ only by separately reviewed blueprints.
pub const REVIEWED_SOURCES: [&str; 3] = [
    REVIEWED_SOURCE,
    "Meph1587/hypercore-integrations@46beab229b6a1ddc991702fc9b0f396fdf7027eb",
    // USDC withdraw to HyperEVM: its one input is declared in HyperCore's
    // 8-decimal USDC units. 46beab2 stays so installed packages keep working.
    "Meph1587/hypercore-integrations@d5da29b5ae72ed621e64cf6ec7f2cf6c4a39df68",
];
/// Reviewed sources whose tree adds the signer prototype
/// (`blueprints-x/hyperliquid/agent.yaml`, `instructions-x/hyperliquid-signer.yaml`,
/// no input slots). Its wallet is `${config.hyperliquid_signer_address}`, Orbit's
/// separate Hyperliquid key, never the operator. `57fa418..4018d7c` adds these two
/// files and changes nothing else.
pub const SIGNER_STEP_SOURCES: [&str; 1] =
    ["dialecticch/hypercore-integrations@4018d7cf092c7604b162fc218585586c13e40d40"];
/// A stand-in source the unit tests use for a manifest that declares the step.
#[cfg(test)]
pub const TEST_SIGNER_STEP_SOURCE: &str =
    "Meph1587/hypercore-integrations@5165765f5165765f5165765f5165765f5165765f";
/// The signer prototype's instruction key and its one action.
pub const SIGNER_KEY: &str = "hyperliquid-signer";
pub const SIGNER_VERB: &str = "add_api_wallet";

/// Does this source carry the reviewed signer prototype?
pub fn is_signer_step_source(source: &str) -> bool {
    #[cfg(test)]
    if source == TEST_SIGNER_STEP_SOURCE {
        return true;
    }
    SIGNER_STEP_SOURCES.contains(&source)
}

/// Reviewed sources whose tree adds the sell-only spot sale
/// (`instructions-x/hyperliquid-spot-sale.yaml`, the `sell_spot` action in
/// `blueprints-x/hyperliquid/order.yaml`). Every other instruction in the tree
/// is byte-identical to `d5da29b`, so a template on this source is the
/// reviewed perps template plus, optionally, the one spot-sale prototype.
/// `422659a` (the buy's tree, [`SPOT_BUY_SOURCES`]) only adds the buy on top of
/// `0a6fd23`, so it carries the sale unchanged.
pub const SPOT_SALE_SOURCES: [&str; 2] = [
    "Meph1587/hypercore-integrations@0a6fd239cac28903dfa01a43eb8e044be8c23cf9",
    "Meph1587/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a0",
];
/// The spot-sale instruction key and its one action, declared `decrease`.
pub const SPOT_SALE_KEY: &str = "hyperliquid-spot-sale";
pub const SPOT_SALE_VERB: &str = "sell_spot";

/// The reviewed template's order slots: 0 main, 1 stop-loss, 2 take-profit.
/// Its helper reverts on any other.
pub const ORDER_SLOTS: [u8; 3] = [0, 1, 2];

/// [`check_cancel_slot`] over an action's params, for preview_action and every build alike.
pub fn check_cancel_params(
    action: &crate::instructions::Action,
    params: &crate::instructions::builder::ParamMap,
) -> std::result::Result<(), String> {
    use crate::instructions::builder::ParamValue;
    let slot = params.get("slot").map(|v| match v {
        ParamValue::Str(s) => s.clone(),
        ParamValue::Num(n) => n.to_string(),
        ParamValue::Bool(b) => b.to_string(),
    });
    check_cancel_slot(&action.protocol, &action.action, slot.as_deref())
}

/// A reviewed Hyperliquid `cancel_order` names one of the
/// template's slots; anything else is refused before it is encoded.
pub fn check_cancel_slot(
    protocol: &str,
    verb: &str,
    slot: Option<&str>,
) -> std::result::Result<(), String> {
    if protocol != "hyperliquid" || verb != "cancel_order" {
        return Ok(());
    }
    match slot.map(str::trim).and_then(|s| s.parse::<u8>().ok()) {
        Some(s) if ORDER_SLOTS.contains(&s) => Ok(()),
        _ => Err(
            "The order slot to cancel must be 0, 1 or 2 (the slot prepare_perp_order gave the \
             order). Nothing was prepared."
                .into(),
        ),
    }
}
pub const SPOT_SALE_DIRECTION: &str = "decrease";
/// The reviewed spot-sale markets, as the prototype's `(asset,
/// sz_scale_factor)` vars: the spot pair index + 10000, and
/// `10^(8 - szDecimals)` of its base token. HYPE/USDC is spot pair 107, HYPE
/// (token 150) has szDecimals 2.
pub const SPOT_SALE_MARKETS: [(&str, &str); 1] = [("10107", "1000000")];

/// Does this source carry the reviewed spot-sale instruction?
pub fn is_spot_sale_source(source: &str) -> bool {
    SPOT_SALE_SOURCES.contains(&source) || is_dex_margin_source(source)
}

/// A composed spot-sale position from a perps template package.
pub fn is_spot_sale_position(p: &CaliberPosition) -> bool {
    is_template_source(&p.source) && p.instruction_key == SPOT_SALE_KEY
}

/// Reviewed sources whose tree adds the bounded HYPE spot buy (the `buy_spot`
/// action, a buy-only IOC on HYPE/USDC with the same agent inputs as the sale,
/// `limit_px` and `sz`), so an agent can pay the HyperCore gas a Core->EVM
/// withdraw needs.
///
/// `0a6fd23..422659a` is purely additive (the `buy_spot` action in
/// `blueprints-x/hyperliquid/order.yaml` and the new
/// `instructions-x/hyperliquid-spot-buy.yaml`; `sell_spot` unchanged), so the
/// same ref is also a spot-sale source and a reviewed template source: one
/// manifest can carry the base prototypes, the sale and the buy under its one
/// `integrations_ref`.
pub const SPOT_BUY_SOURCES: [&str; 1] =
    ["Meph1587/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a0"];
/// The spot-buy instruction key and its one action, declared `increase` (it
/// adds a HYPE position, so every cap an increase meets applies).
pub const SPOT_BUY_KEY: &str = "hyperliquid-spot-buy";
pub const SPOT_BUY_VERB: &str = "buy_spot";
pub const SPOT_BUY_DIRECTION: &str = "increase";
/// The reviewed spot-buy markets, as the prototype's `(asset,
/// sz_scale_factor)` vars: HYPE/USDC (spot pair 107, HYPE szDecimals 2), as
/// for the sale.
pub const SPOT_BUY_MARKETS: [(&str, &str); 1] = [("10107", "1000000")];
/// Plain decimal text (`"0.50"`, `"10"`) as 8-decimal units; `None` for
/// anything else (a sign, an exponent, more than 8 decimals, a template).
pub fn decimal_8(text: &str) -> Option<u64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || whole.len() > 11
        || fraction.len() > 8
        || text.ends_with('.')
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    format!("{whole}{fraction:0<8}").parse().ok()
}

/// Does this source carry the reviewed spot-buy instruction? Exact match.
pub fn is_spot_buy_source(source: &str) -> bool {
    SPOT_BUY_SOURCES.contains(&source) || is_dex_margin_source(source)
}

/// Reviewed sources whose tree adds the HIP-3 dex-margin instruction
/// (`instructions-x/hyperliquid-dex-margin.yaml`, `move_usdc_to_dex` and
/// `move_usdc_from_dex` through the audited CalldataEncoder) and moves the cash
/// actions (withdraw, perp/spot transfer) from the HyperliquidHelper to that
/// encoder, byte-identical on the wire (HIP3-DESIGN §2–§4). `order.yaml`, the
/// spot sale and the spot buy are unchanged from `422659a`, so this ref is also
/// a spot-sale, spot-buy and reviewed template source. The earlier refs stay
/// reviewed: an owner who does not take HIP-3 keeps the helper-built cash
/// actions (the transition, §4).
/// `4018d7c` carries the same instruction and adds only the signer step.
pub const DEX_MARGIN_SOURCES: [&str; 2] = [
    "Meph1587/hypercore-integrations@57fa41842bf21c450c84546522b8f6f1c3fb31df",
    "dialecticch/hypercore-integrations@4018d7cf092c7604b162fc218585586c13e40d40",
];

/// Does this source carry the reviewed dex-margin instruction? Exact match.
pub fn is_dex_margin_source(source: &str) -> bool {
    DEX_MARGIN_SOURCES.contains(&source)
}

/// A composed spot-buy position from a perps template package.
pub fn is_spot_buy_position(p: &CaliberPosition) -> bool {
    is_template_source(&p.source) && p.instruction_key == SPOT_BUY_KEY
}

/// The qualified name of the first rooted `buy_spot` action whose position
/// is a composed spot-buy position, from `(qualified_name, protocol, action,
/// position_id)` rows. Pure, so the rule is pinned without a library.
pub fn spot_buy_action_in<'a>(
    actions: impl IntoIterator<Item = (&'a str, &'a str, &'a str, String)>,
    composed: &[CaliberPosition],
) -> Option<String> {
    actions
        .into_iter()
        .find(|(_, protocol, verb, id)| {
            *protocol == "hyperliquid"
                && *verb == SPOT_BUY_VERB
                && composed
                    .iter()
                    .any(|p| &p.position_id == id && is_spot_buy_position(p))
        })
        .map(|(name, ..)| name.to_owned())
}

/// The Safe's top-up action, if its loaded library holds one: the library's
/// actions against the caliber composed for that library's root.
pub fn spot_buy_action(
    lib: &crate::instructions::InstructionLibrary,
    state_dir: &Path,
    machine: &str,
) -> Option<String> {
    let root = format!("{:?}", lib.root());
    let composed = crate::compose::load_caliber_for_root(state_dir, machine, &root)?
        .doc
        .positions;
    spot_buy_action_in(
        lib.iter().map(|a| {
            (
                a.qualified_name.as_str(),
                a.protocol.as_str(),
                a.action.as_str(),
                a.instruction.position_id.to_string(),
            )
        }),
        &composed,
    )
}

/// Does the loaded library hold a position composed from a perps template
/// package? (gas_health's `safe_core_hype` row applies only then.)
pub fn holds_template_position(
    lib: &crate::instructions::InstructionLibrary,
    state_dir: &Path,
    machine: &str,
) -> bool {
    let root = format!("{:?}", lib.root());
    let rooted = lib.rooted_position_ids();
    crate::compose::load_caliber_for_root(state_dir, machine, &root).is_some_and(|c| {
        c.doc
            .positions
            .iter()
            .any(|p| is_template_source(&p.source) && rooted.contains(&p.position_id))
    })
}

/// The one step that gets Core spot HYPE onto the Safe, shared by the
/// `core_hype_missing` refusal's `next` and gas_health's `safe_core_hype`
/// row: the agent's own top-up when the Safe has one, otherwise the owner.
pub fn core_hype_step(top_up: Option<&str>) -> String {
    match top_up {
        Some(name) => format!(
            "Buy a small amount of HYPE with buy_spot: run {name} (simulate_action, then execute_action), paid from the Safe's Hyperliquid spot USDC; no owner step is needed. Give a highest price above the current one, because an order at exactly the current price can end without buying anything; a price that is too high is refused with the highest one allowed"
        ),
        None => "Ask the owner to send HYPE to the Safe's address on Hyperliquid spot".into(),
    }
}

/// The reviewed Hyperliquid repository's earlier name and its current one.
pub const MOVED_SOURCE: (&str, &str) = (
    "Meph1587/hypercore-integrations",
    "dialecticch/hypercore-integrations",
);

/// Is this a reviewed Hyperliquid template source (with or without the
/// signer prototype, the spot sale or the spot buy)?
pub fn is_reviewed_source(source: &str) -> bool {
    REVIEWED_SOURCES.contains(&source)
        || is_signer_step_source(source)
        || is_spot_sale_source(source)
        || is_spot_buy_source(source)
        || is_dex_margin_source(source)
}
/// Why a market on a declared HIP-3 dex can't be chosen: the signed package
/// does not list it. Agent-facing (a search row's reason).
pub const UNLISTED_DEX_MARKET: &str =
    "This market is not in the signed package's market list for its venue";
const DEPOSIT_WALLET: &str = "0x6b9e773128f453f5c2c60935ee2de2cbc5390a24";
fn bad(s: impl Into<String>) -> Error {
    Error::InvalidParams(s.into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MarketRef {
    pub environment: String,
    /// Empty string is the native DEX. Builder DEX names are separate namespaces.
    pub dex: String,
    pub asset_id: u32,
    /// Exact name returned by authoritative metadata, not a token address.
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketIdentity {
    pub market: MarketRef,
    pub dex_index: u32,
    pub meta_index: u32,
    pub sz_decimals: u8,
    pub size_scale_factor: u64,
    pub collateral_token: u32,
    pub collateral_contract: String,
    pub margin_mode: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub market: MarketRef,
    pub dex_index: u32,
    pub meta_index: u32,
    pub sz_decimals: Option<u8>,
    pub compatible: bool,
    pub reason: Option<String>,
    pub identity: Option<MarketIdentity>,
}
pub struct Snapshot {
    pub digest: String,
    pub candidates: Vec<Candidate>,
}
impl Snapshot {
    pub fn resolve(&self, reference: &MarketRef) -> Result<MarketIdentity> {
        let found: Vec<_> = self
            .candidates
            .iter()
            .filter(|c| &c.market == reference)
            .collect();
        if found.len() != 1 {
            return Err(bad(
                "Unknown or ambiguous market identity; search authoritative metadata again",
            ));
        }
        found[0].identity.clone().ok_or_else(|| {
            bad(found[0]
                .reason
                .clone()
                .unwrap_or_else(|| "Market is not compatible".into()))
        })
    }
}

/// The reviewed cash actions target native DEX 0 and the canonical USDC
/// deposit wallet. A uint32 builder asset ID alone does not prove funding fit.
pub fn parse_snapshot(dex: &str, dexs: &Value, meta: &Value, spot: &Value) -> Result<Snapshot> {
    parse_snapshot_declared(dex, dexs, meta, spot, None)
}

/// [`parse_snapshot`] against the installed package's signed `hyperliquid`
/// block (schema 6). A market on a HIP-3 dex is compatible only when the block
/// declares its dex AND lists it, with the same size decimals and margin mode
/// the exchange reports now; everything else about it is checked as for the
/// default dex. Without a block, every HIP-3 market stays unsupported.
pub fn parse_snapshot_declared(
    dex: &str,
    dexs: &Value,
    meta: &Value,
    spot: &Value,
    declared: Option<&crate::packages::HyperliquidBlock>,
) -> Result<Snapshot> {
    let ds = dexs
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 256)
        .ok_or_else(|| bad("Invalid DEX metadata"))?;
    if !ds[0].is_null() {
        return Err(bad("Native DEX namespace is not verified"));
    }
    let dex_index = if dex.is_empty() {
        0
    } else {
        let matches: Vec<_> = ds
            .iter()
            .enumerate()
            .filter(|(_, d)| d["name"].as_str() == Some(dex))
            .collect();
        if matches.len() != 1 {
            return Err(bad("Unknown or ambiguous DEX namespace"));
        }
        matches[0].0 as u32
    };
    let universe = meta["universe"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 10_000)
        .ok_or_else(|| bad("Invalid perp universe"))?;
    let collateral = meta["collateralToken"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad("Collateral identity is absent"))?;
    let tokens = spot["tokens"]
        .as_array()
        .ok_or_else(|| bad("Collateral token metadata is absent"))?;
    let tokens: Vec<_> = tokens
        .iter()
        .filter(|t| t["index"].as_u64() == Some(u64::from(collateral)))
        .collect();
    let collateral_ok = tokens.len() == 1
        && collateral == 0
        && tokens[0]["name"] == "USDC"
        && tokens[0]["isCanonical"] == true
        && tokens[0]["weiDecimals"] == 8
        && tokens[0]["evmContract"]["evm_extra_wei_decimals"] == -2
        && tokens[0]["evmContract"]["address"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(DEPOSIT_WALLET));
    let mut names = BTreeMap::new();
    for row in universe {
        if let Some(name) = row["name"].as_str() {
            *names.entry(name.to_ascii_lowercase()).or_insert(0usize) += 1;
        }
    }
    let mut candidates = Vec::new();
    for (index, row) in universe.iter().enumerate() {
        let name = row["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 128)
            .ok_or_else(|| bad("Malformed market name"))?;
        let asset_id = if dex_index == 0 {
            index as u32
        } else {
            100_000 + dex_index * 10_000 + index as u32
        };
        let sz = row["szDecimals"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok());
        let mode = match row.get("marginMode") {
            None => "cross",
            Some(v) => v.as_str().unwrap_or("unknown"),
        };
        let only_isolated = row
            .get("onlyIsolated")
            .is_some_and(|v| v != &Value::Bool(false))
            || mode != "cross";
        let listed = declared.and_then(|b| {
            b.market(asset_id)
                .filter(|m| m.dex == dex_index && b.declares_dex(dex_index))
        });
        let reason = if dex_index != 0 && declared.is_none_or(|b| !b.declares_dex(dex_index)) {
            Some(
                "Builder DEX funding, withdrawal and collateral paths are not supported by this signed capability",
            )
        } else if dex_index != 0 && listed.is_none() {
            Some(UNLISTED_DEX_MARKET)
        } else if dex_index != 0
            && listed.is_some_and(|m| Some(m.sz_decimals) != sz || m.cross == only_isolated)
        {
            Some("Market precision, identity or collateral changed; save and review again")
        } else if !collateral_ok {
            Some("Collateral does not match the reviewed native USDC cash path")
        } else if (dex_index == 0 && name.contains(':'))
            || (dex_index != 0
                && name
                    .strip_prefix(dex)
                    .and_then(|n| n.strip_prefix(':'))
                    .is_none_or(|n| n.is_empty() || n.contains(':')))
            || name.starts_with("0x")
        {
            Some("Market name does not match the native perp namespace")
        } else if names.get(&name.to_ascii_lowercase()) != Some(&1) {
            Some("Ambiguous market name in authoritative metadata")
        } else if row
            .get("isDelisted")
            .is_some_and(|v| v != &Value::Bool(false))
        {
            Some("Market is delisted or its status is not verified")
        } else if only_isolated {
            Some("Isolated-only or unknown margin mode is not supported by the current actions")
        } else if !sz.is_some_and(|n| n <= 6) {
            Some("Market precision is unsupported")
        } else {
            None
        };
        let reference = MarketRef {
            environment: "mainnet".into(),
            dex: dex.into(),
            asset_id,
            name: name.into(),
        };
        let identity = if reason.is_none() {
            Some(MarketIdentity {
                market: reference.clone(),
                dex_index,
                meta_index: index as u32,
                sz_decimals: sz.unwrap(),
                size_scale_factor: 10u64.pow(8 - u32::from(sz.unwrap())),
                collateral_token: collateral,
                collateral_contract: DEPOSIT_WALLET.into(),
                margin_mode: mode.into(),
            })
        } else {
            None
        };
        candidates.push(Candidate {
            market: reference,
            dex_index,
            meta_index: index as u32,
            sz_decimals: sz,
            compatible: identity.is_some(),
            reason: reason.map(str::to_string),
            identity,
        });
    }
    let bytes = serde_json::to_vec(
        &json!({"environment":"mainnet","dex":dex,"dexs":dexs,"meta":meta,"collateral":tokens}),
    )
    .map_err(|e| bad(e.to_string()))?;
    Ok(Snapshot {
        digest: format!("{:#x}", keccak256(bytes)),
        candidates,
    })
}
/// Hyperliquid's Info endpoint. Only test builds may read a loopback stand-in.
fn info_endpoint() -> String {
    #[cfg(any(test, feature = "acceptance-fixtures"))]
    return crate::reads::hypercore::info_url();
    #[cfg(not(any(test, feature = "acceptance-fixtures")))]
    "https://api.hyperliquid.xyz/info".to_owned()
}
async fn info(client: &reqwest::Client, body: Value) -> Result<Value> {
    let mut response = client
        .post(info_endpoint())
        .json(&body)
        .send()
        .await
        .map_err(|e| bad(format!("Hyperliquid metadata unavailable: {e}")))?
        .error_for_status()
        .map_err(|e| bad(format!("Hyperliquid metadata request refused: {e}")))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| bad(e.to_string()))? {
        if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(bad("Hyperliquid metadata exceeds size bound"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|e| bad(format!("Malformed Hyperliquid metadata: {e}")))
}
/// The DEX-name check [`fetch`] runs first, for callers that want to refuse
/// bad input before any other network call.
pub fn check_dex_name(dex: &str) -> Result<()> {
    if dex.len() > 64
        || !dex
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(bad("Invalid DEX name"));
    }
    Ok(())
}

/// The names of the declared HIP-3 dexes, by index, from `perpDexs` (the
/// block's own `name` is never read). A declared index the exchange does not
/// list refuses.
pub fn declared_dex_names(
    dexs: &Value,
    declared: &crate::packages::HyperliquidBlock,
) -> Result<Vec<(u32, String)>> {
    let ds = dexs
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 256 && v[0].is_null())
        .ok_or_else(|| bad("Invalid DEX metadata"))?;
    let mut out = Vec::new();
    for d in declared.dex_indices().into_iter().filter(|d| *d != 0) {
        let name = ds
            .get(d as usize)
            .and_then(|row| row["name"].as_str())
            .filter(|n| check_dex_name(n).is_ok() && !n.is_empty())
            .ok_or_else(|| bad("A declared perp DEX is not listed by Hyperliquid"))?;
        out.push((d, name.to_string()));
    }
    Ok(out)
}

/// Merge the default-dex snapshot with one snapshot per declared HIP-3 dex.
/// With no HIP-3 dex declared it is the default-dex snapshot unchanged (same
/// digest), so drafts saved before schema 6 keep validating.
pub fn merge_snapshots(default: Snapshot, others: Vec<Snapshot>) -> Snapshot {
    if others.is_empty() {
        return default;
    }
    let digests: Vec<&str> = std::iter::once(default.digest.as_str())
        .chain(others.iter().map(|s| s.digest.as_str()))
        .collect();
    let digest = format!(
        "{:#x}",
        keccak256(
            serde_json::to_vec(&("hyperliquid-dex-snapshots-v1", digests)).unwrap_or_default()
        )
    );
    let mut candidates = default.candidates;
    for s in others {
        candidates.extend(s.candidates);
    }
    Snapshot { digest, candidates }
}

/// The selection snapshot for an installed template: the default dex, plus
/// every HIP-3 dex its signed `hyperliquid` block declares.
pub async fn fetch_declared(
    declared: Option<&crate::packages::HyperliquidBlock>,
) -> Result<Snapshot> {
    let Some(block) = declared.filter(|b| b.dex_indices().iter().any(|d| *d != 0)) else {
        return fetch("").await;
    };
    let client = client()?;
    let (ds, meta, spot) = tokio::try_join!(
        info(&client, json!({"type":"perpDexs"})),
        info(&client, json!({"type":"meta","dex":""})),
        info(&client, json!({"type":"spotMeta"}))
    )?;
    let default = parse_snapshot_declared("", &ds, &meta, &spot, Some(block))?;
    let mut others = Vec::new();
    for (_, name) in declared_dex_names(&ds, block)? {
        let meta = info(&client, json!({"type":"meta","dex":name})).await?;
        others.push(parse_snapshot_declared(
            &name,
            &ds,
            &meta,
            &spot,
            Some(block),
        )?);
    }
    Ok(merge_snapshots(default, others))
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        // The loopback stand-in of `info_endpoint` speaks plain HTTP; a release build never reaches it.
        .https_only(!cfg!(any(test, feature = "acceptance-fixtures")))
        .build()
        .map_err(|e| bad(e.to_string()))
}

pub async fn fetch(dex: &str) -> Result<Snapshot> {
    fetch_in(dex, None).await
}

/// One DEX namespace's snapshot, judged against the installed template's
/// signed `hyperliquid` block when there is one.
pub async fn fetch_in(
    dex: &str,
    declared: Option<&crate::packages::HyperliquidBlock>,
) -> Result<Snapshot> {
    Ok(fetch_in_with_dexes(dex, declared).await?.0)
}

/// [`fetch_in`], plus the names of the other dexes the package declares, read from the same
/// `perpDexs` answer (see [`declared_dexes`]).
pub async fn fetch_in_with_dexes(
    dex: &str,
    declared: Option<&crate::packages::HyperliquidBlock>,
) -> Result<(Snapshot, Option<Vec<String>>)> {
    check_dex_name(dex)?;
    let client = client()?;
    let (ds, meta, spot) = tokio::try_join!(
        info(&client, json!({"type":"perpDexs"})),
        info(&client, json!({"type":"meta","dex":dex})),
        info(&client, json!({"type":"spotMeta"}))
    )?;
    let snapshot = parse_snapshot_declared(dex, &ds, &meta, &spot, declared)?;
    Ok((snapshot, declared_dexes(&ds, declared)))
}

/// The names of the dexes the package declares besides the default one, in declared order.
/// Empty when it declares none, or when no package is given. `None` when a declared dex is
/// not in the exchange's list: a caller must treat that as unreadable, never as "none".
pub fn declared_dexes(
    dexs: &Value,
    declared: Option<&crate::packages::HyperliquidBlock>,
) -> Option<Vec<String>> {
    let Some(block) = declared else {
        return Some(Vec::new());
    };
    declared_dex_names(dexs, block)
        .ok()
        .map(|names| names.into_iter().map(|(_, name)| name).collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub chain_id: u64,
    pub safe: Address,
    pub package_hash: String,
    pub baseline_root: B256,
    pub markets: Vec<MarketIdentity>,
    pub metadata_snapshot_digest: String,
    pub revision: String,
    pub confirmed_revision: Option<String>,
    pub skipped: bool,
    /// The package is chosen without Orbit's signer. Its
    /// activation step is then left out of the root, and stop-loss and
    /// take-profit orders are unavailable. Default (absent): with the signer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_signer: bool,
    /// The Safe's next transaction number when "without Orbit's signer" was last saved. Not part
    /// of the revision: only a registration of Orbit's key the Safe executed at this number or
    /// later can clear the choice (`lift_decline`). Absent (unread, or an older draft): nothing
    /// clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_at_nonce: Option<u64>,
    /// When that choice was last saved. A registration batch prepared before it (perhaps
    /// already signed) never clears the choice, even when executed later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_at_ms: Option<u64>,
    /// When "without Orbit's signer" was first saved, kept across later saves while the choice
    /// stands. Not part of the revision. Only the safety net that stops a key Hyperliquid lists
    /// after the decline reads it, so saving the choice again never moves that line past a key
    /// that appeared in between. Absent (an older draft): `declined_at_ms` stands in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_declined_at_ms: Option<u64>,
    /// The agent skipped the list after the owner chose "without Orbit's signer": the choice
    /// stays. Only the owner's own skip (the page's Cancel changes) behaves as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decline_kept: bool,
    /// The skip was the agent's, not the owner's Cancel changes. Not part of the revision. Absent
    /// (an older draft): nothing says the agent skipped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped_by_agent: bool,
}

/// The owner's approved words for the review when the agent skipped the market list and no
/// market trades.
pub const SKIPPED_BY_AGENT: &str =
    "Your agent skipped choosing Hyperliquid markets. It can't trade there until you add some.";

/// Whether the owner's "without Orbit's signer" choice holds for this draft.
pub fn declined(d: &Draft) -> bool {
    d.without_signer && (!d.skipped || d.decline_kept)
}
fn revision(d: &Draft) -> Result<String> {
    // The choice joins the revision only when made, so drafts without it keep their revision.
    let bytes = if d.without_signer {
        serde_json::to_vec(&(
            "hyperliquid-market-draft-v2",
            d.chain_id,
            d.safe,
            &d.package_hash,
            &d.markets,
            &d.metadata_snapshot_digest,
            d.baseline_root,
            d.skipped,
            "without-signer",
        ))
    } else {
        serde_json::to_vec(&(
            "hyperliquid-market-draft-v1",
            d.chain_id,
            d.safe,
            &d.package_hash,
            &d.markets,
            &d.metadata_snapshot_digest,
            d.baseline_root,
            d.skipped,
        ))
    }
    .map_err(|e| bad(e.to_string()))?;
    Ok(format!("{:#x}", keccak256(bytes)))
}
/// The packages whose activation steps this draft declines. Generic
/// composition leaves those steps out (`activation::compose_changes`).
pub fn declined_step_packages(d: Option<&Draft>) -> BTreeSet<String> {
    d.filter(|d| declined(d))
        .map(|_| {
            PERP_TEMPLATE_PACKAGES
                .iter()
                .map(|p| p.to_string())
                .collect()
        })
        .unwrap_or_default()
}
/// Plain words for the two signer choices.
pub const WITH_SIGNER_CHOICE: &str = "With Orbit's signer: Orbit can set stop-loss and take-profit orders for you. Its signer can place and close trades and move funds into a trading pool someone else runs, but it can't withdraw to another wallet, so keep only what you're ready to risk on Hyperliquid.";
pub const WITHOUT_SIGNER_CHOICE: &str =
    "Without Orbit's signer: Orbit can't set stop-loss or take-profit orders for you.";
fn path(state: &Path, safe: Address) -> PathBuf {
    state
        .join("perp-market-drafts")
        .join(format!("999-{safe:x}.json"))
}
pub fn load(state: &Path, safe: Address) -> Result<Option<Draft>> {
    match std::fs::read(path(state, safe)) {
        Ok(bytes) => {
            let d: Draft = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
            if d.chain_id != 999 || d.safe != safe || d.revision != revision(&d)? {
                return Err(bad("Perp draft identity or revision mismatch"));
            }
            Ok(Some(d))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn persist(state: &Path, d: &Draft) -> Result<()> {
    let p = path(state, d.safe);
    std::fs::create_dir_all(p.parent().unwrap())?;
    crate::perms::write_private(
        &p,
        &serde_json::to_vec_pretty(d).map_err(|e| bad(e.to_string()))?,
    )?;
    Ok(())
}
/// The most perp markets one wallet may have selected.
pub const MAX_MARKETS: usize = 64;

pub fn save_at_root(
    state: &Path,
    safe: Address,
    package_hash: String,
    refs: &[MarketRef],
    snapshot: &Snapshot,
    baseline_root: B256,
    without_signer: bool,
) -> Result<Draft> {
    if refs.len() > MAX_MARKETS {
        return Err(bad("At most 64 perp markets may be selected"));
    }
    let mut seen = BTreeSet::new();
    let mut markets = Vec::new();
    for r in refs {
        if !seen.insert((r.environment.clone(), r.dex.clone(), r.asset_id)) {
            return Err(bad("Duplicate market identity"));
        }
        markets.push(snapshot.resolve(r)?);
    }
    markets.sort_by_key(|m| m.market.asset_id);
    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    // A decline saved again keeps the time it was first saved.
    let first_declined_at_ms = without_signer.then(|| {
        load(state, safe)
            .ok()
            .flatten()
            .filter(|p| p.without_signer)
            .and_then(|p| p.first_declined_at_ms.or(p.declined_at_ms))
            .map_or(now_ms, |earlier| earlier.min(now_ms))
    });
    let mut d = Draft {
        chain_id: 999,
        safe,
        package_hash,
        baseline_root,
        markets,
        metadata_snapshot_digest: snapshot.digest.clone(),
        revision: String::new(),
        confirmed_revision: None,
        skipped: false,
        without_signer,
        // Every save starts the decline afresh; the caller stamps the Safe's nonce
        // (`stamp_decline`).
        declined_at_nonce: None,
        declined_at_ms: without_signer.then_some(now_ms),
        first_declined_at_ms,
        decline_kept: false,
        skipped_by_agent: false,
    };
    d.revision = revision(&d)?;
    persist(state, &d)?;
    Ok(d)
}
/// Record the Safe's next transaction number on a saved "without Orbit's signer" choice, so
/// only a registration executed from then on can clear it.
pub fn stamp_decline(state: &Path, safe: Address, revision: &str, nonce: u64) -> Result<()> {
    if let Some(mut d) = load(state, safe)?
        && d.without_signer
        && d.revision == revision
    {
        d.declined_at_nonce = Some(nonce);
        persist(state, &d)?;
    }
    Ok(())
}
/// Bound a "without Orbit's signer" choice saved before choices carried a transaction number or
/// time: it is stamped with the Safe's next transaction number (`nonce`) and `now_ms` when Orbit
/// prepares a registration of its own key, so the owner executing that registration clears it.
/// A choice that already has a number is left as it is. Returns whether it was stamped.
pub fn stamp_unstamped_decline(
    state: &Path,
    safe: Address,
    nonce: u64,
    now_ms: u64,
) -> Result<bool> {
    let Some(mut d) = load(state, safe)? else {
        return Ok(false);
    };
    if !declined(&d) || d.declined_at_nonce.is_some() {
        return Ok(false);
    }
    d.declined_at_nonce = Some(nonce);
    d.declined_at_ms = d.declined_at_ms.or(Some(now_ms));
    persist(state, &d)?;
    Ok(true)
}
/// The latest time a choice saved before choices carried a number or time can have been made:
/// when the owner signed a list that includes it. `None` when no signed list names it.
fn legacy_decline_bound_ms(state: &Path, d: &Draft) -> Result<Option<u64>> {
    if d.declined_at_nonce.is_some() || d.declined_at_ms.is_some() {
        return Ok(None);
    }
    let row = crate::settings_consent::read_ledger(
        state,
        d.safe,
        crate::settings_consent::Kind::PerpMarkets,
        CHAIN,
    )?;
    Ok(row
        .filter(|r| r.revision == d.revision && r.at > 0)
        .map(|r| (r.at as u64).saturating_mul(1_000)))
}
/// Clears a saved "without Orbit's signer" choice after the Safe executed a registration of
/// Orbit's own key (`safe_tx_hash`) prepared at `prepared_at_ms`, after the choice was made. A
/// confirmed list stays confirmed: the Safe's approval of the key is the owner's word on it.
/// A choice saved before choices carried a number or time counts as made when the owner signed
/// the list that includes it. Returns whether the choice was cleared.
pub fn lift_decline(
    state: &Path,
    safe: Address,
    safe_tx_hash: B256,
    executed_nonce: u64,
    prepared_at_ms: u64,
) -> Result<bool> {
    let Some(mut d) = load(state, safe)? else {
        return Ok(false);
    };
    if !declined(&d) {
        return Ok(false);
    }
    let after_choice = match legacy_decline_bound_ms(state, &d)? {
        Some(signed_ms) => prepared_at_ms >= signed_ms,
        None => {
            d.declined_at_nonce.is_some_and(|n| executed_nonce >= n)
                && d.declined_at_ms.is_some_and(|t| prepared_at_ms >= t)
        }
    };
    if !after_choice {
        return Ok(false);
    }
    let was_confirmed = d.confirmed_revision.as_deref() == Some(d.revision.as_str());
    d.without_signer = false;
    d.declined_at_nonce = None;
    d.declined_at_ms = None;
    d.decline_kept = false;
    d.revision = revision(&d)?;
    if was_confirmed {
        d.confirmed_revision = Some(d.revision.clone());
    }
    persist(state, &d)?;
    if was_confirmed {
        crate::settings_consent::write_ledger(
            state,
            safe,
            crate::settings_consent::Kind::PerpMarkets,
            CHAIN,
            &crate::settings_consent::LedgerRow {
                revision: d.revision.clone(),
                how: crate::settings_consent::How::SignerRegistered,
                safe_tx_hash: Some(safe_tx_hash),
                root: None,
                at: chrono::Utc::now().timestamp(),
                draft_moved_on: false,
            },
        )?;
    }
    Ok(true)
}
pub fn require_observed_baseline(expected: B256, observed: B256) -> Result<()> {
    if expected != observed {
        return Err(bad(
            "Active root changed since the displayed selection; refresh active markets before saving",
        ));
    }
    Ok(())
}
pub fn require_reviewed_revision(d: &Draft, expected: Option<&str>) -> Result<()> {
    require_reviewable(d, expected)?;
    require_confirmed(d)
}
/// The market list a batch may carry for approval with its
/// signature: the exact displayed revision of a saved, non-skipped draft. No
/// chat confirmation; the baseline and live-metadata checks stay with the
/// caller (`validate_baseline`, `validate_current`).
pub fn require_reviewable(d: &Draft, expected: Option<&str>) -> Result<()> {
    if expected != Some(d.revision.as_str()) {
        return Err(bad(
            "Market draft differs from the displayed review; pass its exact perp_market_revision",
        ));
    }
    if d.skipped || d.revision != revision(d)? {
        return Err(bad("Save the current market list before composing"));
    }
    Ok(())
}
pub fn initialize_cash(existing: &[CaliberPosition]) -> bool {
    // A spot-sale position is not the package's cash scope,
    // so it never stops the cash prototype from coming with the first markets.
    !existing.iter().any(|p| {
        is_template_source(&p.source) && !is_spot_sale_position(p) && !is_spot_buy_position(p)
    })
}

/// Whether a prototype from the perps template package stays in this
/// compose's additions. Markets are bound separately (never kept here); the
/// cash prototype comes only on first use; the spot sale only when perp markets are chosen now or already active, and only on
/// a compose that names the perps package (never a settings-only one).
pub fn keep_template_prototype(
    p: &CaliberPosition,
    initialize_cash: bool,
    markets_in_play: bool,
    names_package: bool,
) -> bool {
    if !is_template_source(&p.source) {
        return true;
    }
    match p.instruction_key.as_str() {
        "hyperliquid-perp" => false,
        // Added with the markets of its dex (`keep_dex_margin_prototype`).
        crate::packages::DEX_MARGIN_KEY => false,
        SPOT_SALE_KEY | SPOT_BUY_KEY => markets_in_play && names_package,
        // Also for a Safe whose markets are older than the step. The compose leaves it out again
        // where nothing needs it (`signer_step_not_needed`).
        SIGNER_KEY => initialize_cash || (markets_in_play && names_package),
        _ => initialize_cash,
    }
}

/// The HIP-3 dexes (as their `dex` var, a decimal string) whose dex-margin
/// prototype this compose adds: a dex the saved list chooses a market on and
/// the active root has no dex-margin position for yet. A skipped list adds none.
pub fn margin_dexes_to_add(d: Option<&Draft>, existing: &[CaliberPosition]) -> BTreeSet<String> {
    let Some(d) = d.filter(|d| !d.skipped) else {
        return BTreeSet::new();
    };
    d.markets
        .iter()
        .filter(|m| m.dex_index != 0)
        .map(|m| m.dex_index.to_string())
        .filter(|dex| {
            !existing.iter().any(|p| {
                is_template_source(&p.source)
                    && p.instruction_key == crate::packages::DEX_MARGIN_KEY
                    && p.vars.get("dex") == Some(dex)
            })
        })
        .collect()
}

/// Whether a dex-margin prototype from the perps template joins this compose:
/// only on a compose that names the package, and only for a dex in
/// [`margin_dexes_to_add`].
pub fn keep_dex_margin_prototype(
    p: &CaliberPosition,
    margin_dexes: &BTreeSet<String>,
    names_package: bool,
) -> bool {
    is_template_source(&p.source)
        && p.instruction_key == crate::packages::DEX_MARGIN_KEY
        && names_package
        && p.vars.get("dex").is_some_and(|d| margin_dexes.contains(d))
}
/// The HIP-3 dexes the installed package declares markets on that this Safe has
/// neither active (no dex-margin position yet) nor in a saved list. A compose binds
/// no market on them until one is saved with `save_perp_markets`.
pub fn unsaved_dexes(
    declared: Option<&crate::packages::HyperliquidBlock>,
    draft: Option<&Draft>,
    existing: &[CaliberPosition],
) -> BTreeSet<u32> {
    let Some(block) = declared else {
        return BTreeSet::new();
    };
    let saved: BTreeSet<u32> = draft
        .filter(|d| !d.skipped)
        .map(|d| d.markets.iter().map(|m| m.dex_index).collect())
        .unwrap_or_default();
    block
        .markets
        .iter()
        .map(|m| m.dex)
        .filter(|dex| *dex != 0 && !saved.contains(dex))
        .filter(|dex| {
            let dex = dex.to_string();
            !existing.iter().any(|p| {
                is_template_source(&p.source)
                    && p.instruction_key == crate::packages::DEX_MARGIN_KEY
                    && p.vars.get("dex") == Some(&dex)
            })
        })
        .collect()
}

/// The exchange's names for `dexes`, in index order. `None` when the list can't be
/// read in time or one of them isn't listed: the caller then names no venue.
pub async fn dex_names(dexes: &BTreeSet<u32>) -> Option<Vec<String>> {
    let client = client().ok()?;
    let ds = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        info(&client, json!({"type":"perpDexs"})),
    )
    .await
    .ok()?
    .ok()?;
    names_of(&ds, dexes)
}

fn names_of(ds: &Value, dexes: &BTreeSet<u32>) -> Option<Vec<String>> {
    let ds = ds.as_array().filter(|v| v.len() <= 256)?;
    dexes
        .iter()
        .map(|d| {
            ds.get(*d as usize)
                .and_then(|row| row["name"].as_str())
                .filter(|n| check_dex_name(n).is_ok() && !n.is_empty())
                .map(str::to_string)
        })
        .collect()
}

/// What compose_root's next step adds when the package offers markets on a venue
/// with none saved for this Safe.
pub fn unsaved_dexes_next(names: Option<&[String]>) -> String {
    match names {
        Some(names) if !names.is_empty() => {
            let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
            format!(
                " This update adds no markets on {}: the package offers them there, but none are saved for this wallet. To add some, find them with search_perp_markets (dex {}), save the complete list with save_perp_markets, then call compose_root again.",
                names.join(", "),
                quoted.join(" or ")
            )
        }
        _ => " This update adds no markets on the package's other Hyperliquid venues: none are saved for this wallet. To add some, find them with search_perp_markets (its declared_dexes names the venues), save the complete list with save_perp_markets, then call compose_root again.".to_string(),
    }
}

pub fn validate_baseline(d: &Draft, root: B256) -> Result<()> {
    if d.baseline_root != root {
        return Err(bad(
            "Active root changed since market review; save and review the complete list again",
        ));
    }
    Ok(())
}
/// [`validate_baseline`] for composition, which also reads the active root's
/// positions. A list saved before the network had any root (baseline `0x0`)
/// stays valid across a root that carries no perps-package position at all
/// (such as the add-network setup batch): the perps part of both roots is then
/// the same (empty). Any perps-package position, or any other root change,
/// requires the list to be saved and reviewed again.
pub fn validate_baseline_on(d: &Draft, root: B256, current: &[CaliberPosition]) -> Result<()> {
    if d.baseline_root == B256::ZERO && !current.iter().any(|p| is_template_source(&p.source)) {
        return Ok(());
    }
    validate_baseline(d, root)
}
pub fn validate_current(d: &Draft, hash: &str, snapshot: &Snapshot) -> Result<()> {
    if d.package_hash != hash || d.revision != revision(d)? {
        return Err(bad("Package or draft changed; review again"));
    }
    for m in &d.markets {
        if &snapshot.resolve(&m.market)? != m {
            return Err(bad(
                "Market precision, identity or collateral changed; save and review again",
            ));
        }
    }
    Ok(())
}
pub fn confirm_at_root(
    state: &Path,
    safe: Address,
    expected: &str,
    hash: &str,
    snapshot: &Snapshot,
    baseline_root: B256,
) -> Result<Draft> {
    let mut d = load(state, safe)?.ok_or_else(|| bad("Save and review a market draft first"))?;
    if d.skipped {
        return Err(bad("Skipped market draft must be saved and reviewed again"));
    }
    validate_baseline(&d, baseline_root)?;
    if d.revision != expected {
        return Err(bad("Market draft changed; review its current revision"));
    }
    validate_current(&d, hash, snapshot)?;
    d.confirmed_revision = Some(d.revision.clone());
    d.skipped = false;
    persist(state, &d)?;
    crate::settings_consent::write_ledger(
        state,
        safe,
        crate::settings_consent::Kind::PerpMarkets,
        CHAIN,
        &crate::settings_consent::LedgerRow {
            revision: d.revision.clone(),
            how: crate::settings_consent::How::ConfirmedInChat,
            safe_tx_hash: None,
            root: None,
            at: chrono::Utc::now().timestamp(),
            draft_moved_on: false,
        },
    )?;
    Ok(d)
}
/// `by_owner`: the owner page's Cancel changes. An agent's skip keeps a "without Orbit's signer"
/// choice the owner made.
pub fn skip(state: &Path, safe: Address, package_hash: String, by_owner: bool) -> Result<()> {
    let mut d = load(state, safe)?.unwrap_or(Draft {
        chain_id: 999,
        safe,
        package_hash,
        baseline_root: B256::ZERO,
        markets: vec![],
        metadata_snapshot_digest: String::new(),
        revision: String::new(),
        confirmed_revision: None,
        skipped: true,
        without_signer: false,
        declined_at_nonce: None,
        declined_at_ms: None,
        first_declined_at_ms: None,
        decline_kept: false,
        skipped_by_agent: false,
    });
    d.skipped = true;
    d.decline_kept = !by_owner && d.without_signer;
    d.skipped_by_agent = !by_owner;
    d.confirmed_revision = None;
    d.revision = revision(&d)?;
    persist(state, &d)
}
/// The revision of this Safe's market draft when it is confirmed and still
/// exactly what was confirmed (not skipped, not re-saved since). Setup resumes
/// on it without a hand-passed revision; the compose step still checks it against the active root, the package and the
/// live market data, so nothing unconfirmed can bind.
pub fn confirmed_revision(state: &Path, safe: Address) -> Option<String> {
    let d = load(state, safe).ok()??;
    require_confirmed(&d).ok()?;
    Some(d.revision)
}
/// The revision of this Safe's saved, non-skipped market draft. Setup resumes on it without a
/// hand-passed revision; compose still checks it against the active root, the
/// package and the live market data, and the owner approves it with the batch.
pub fn reviewable_revision(state: &Path, safe: Address) -> Option<String> {
    let d = load(state, safe).ok()??;
    require_reviewable(&d, Some(&d.revision)).ok()?;
    Some(d.revision)
}
/// The network the market drafts live on.
pub const CHAIN: &str = "hyperevm";
/// The canonical values a batch carries for this draft.
pub fn bound_values(d: &Draft) -> Value {
    let mut v = json!({
        "chain_id": d.chain_id,
        "safe": d.safe,
        "package_hash": d.package_hash,
        "baseline_root": d.baseline_root,
        "markets": d.markets,
        "metadata_snapshot_digest": d.metadata_snapshot_digest,
        "revision": d.revision,
    });
    // The signer choice is part of what the batch signature approves.
    if d.without_signer {
        v["without_signer"] = json!(true);
    }
    v
}
/// Approval of the composed market list, once that batch's root is live
/// and only while the draft still has the composed revision. Idempotent.
pub fn adopt_scoped(
    state: &Path,
    entry: &crate::settings_consent::Entry,
    ctx: &crate::settings_consent::AdoptContext,
) -> Result<crate::settings_consent::Adoption> {
    use crate::settings_consent::{AdoptOutcome, Kind, LedgerRow, write_ledger};
    let _lock = crate::settings_consent::DRAFT_LOCK
        .lock()
        .map_err(|_| bad("settings lock poisoned"))?;
    let row = |draft_moved_on| LedgerRow {
        revision: entry.revision.clone(),
        how: ctx.how,
        safe_tx_hash: ctx.safe_tx_hash,
        root: Some(ctx.root),
        at: ctx.at,
        draft_moved_on,
    };
    let Some(mut d) =
        load(state, entry.safe)?.filter(|d| !d.skipped && d.revision == entry.revision)
    else {
        let recorded =
            write_ledger(state, entry.safe, Kind::PerpMarkets, CHAIN, &row(true)).is_ok();
        return Ok(crate::settings_consent::Adoption::new(
            AdoptOutcome::DraftChanged,
            recorded,
        ));
    };
    if bound_values(&d) != entry.values {
        return Err(bad(
            "Bound market values differ from the draft they were composed from",
        ));
    }
    let outcome = if d.confirmed_revision.as_deref() == Some(d.revision.as_str()) {
        AdoptOutcome::AlreadyAdopted
    } else {
        d.confirmed_revision = Some(d.revision.clone());
        persist(state, &d)?;
        AdoptOutcome::Adopted
    };
    // The values are adopted once persisted; a failed ledger write is flagged, not a failure.
    let recorded = crate::settings_consent::record_adoption(
        state,
        entry.safe,
        Kind::PerpMarkets,
        CHAIN,
        &row(false),
    )
    .is_ok();
    Ok(crate::settings_consent::Adoption::new(outcome, recorded))
}
/// Is this a market settings position (not the package's cash actions)?
pub fn is_market_position(p: &CaliberPosition) -> bool {
    is_template_source(&p.source) && p.instruction_key == "hyperliquid-perp"
}
/// The owner's plain words for trading markets, from the composed positions.
pub fn rows(
    before: &[CaliberPosition],
    after: &[CaliberPosition],
    ctx: &crate::settings_consent::RowsContext,
) -> crate::settings_consent::Section {
    use crate::settings_consent::{Kind, Row, RowStatus, Section};
    let names: BTreeMap<String, String> = ctx
        .values
        .as_ref()
        .and_then(|v| v["markets"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            Some((
                m["market"]["asset_id"].as_u64()?.to_string(),
                m["market"]["name"].as_str()?.to_string(),
            ))
        })
        .collect();
    let name_of = |p: &CaliberPosition| {
        let asset = p.vars.get("asset").cloned().unwrap_or_default();
        names.get(&asset).cloned().unwrap_or_else(|| {
            p.vars
                .get("label")
                .map(|l| l.trim_end_matches(" perpetual (USDC margin)").to_string())
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| format!("market {asset}"))
        })
    };
    let old: Vec<_> = before.iter().filter(|p| is_market_position(p)).collect();
    let new: Vec<_> = after.iter().filter(|p| is_market_position(p)).collect();
    let mut rows = Vec::new();
    for p in &new {
        let status = match old
            .iter()
            .find(|o| o.vars.get("asset") == p.vars.get("asset"))
        {
            None => RowStatus::Added,
            Some(o) if o.vars != p.vars || o.position_id != p.position_id => RowStatus::Changed,
            Some(_) => RowStatus::Kept,
        };
        rows.push(Row {
            text: format!("{} perpetual, USDC margin", name_of(p)),
            status,
            address: None,
            token: None,
            detail: None,
        });
    }
    for o in &old {
        if !new
            .iter()
            .any(|p| p.vars.get("asset") == o.vars.get("asset"))
        {
            rows.push(Row {
                text: format!("No more trading in {}.", name_of(o)),
                status: RowStatus::Removed,
                address: None,
                token: None,
                detail: None,
            });
        }
    }
    // The signer choice, in plain words, when declined.
    if ctx
        .values
        .as_ref()
        .is_some_and(|v| v["without_signer"] == json!(true))
    {
        rows.push(Row {
            text: WITHOUT_SIGNER_CHOICE.into(),
            status: RowStatus::Kept,
            address: None,
            token: None,
            detail: None,
        });
    }
    Section {
        kind: Kind::PerpMarkets,
        title: Kind::PerpMarkets.title(&ctx.network()),
        rows,
        note: ctx.leverage_sentence.clone(),
    }
}
pub struct PerpStore;
pub static STORE: PerpStore = PerpStore;
impl crate::settings_consent::Store for PerpStore {
    fn kind(&self) -> crate::settings_consent::Kind {
        crate::settings_consent::Kind::PerpMarkets
    }
    fn owns(&self, position: &CaliberPosition) -> bool {
        is_market_position(position)
    }
    fn rows(
        &self,
        before: &[CaliberPosition],
        after: &[CaliberPosition],
        ctx: &crate::settings_consent::RowsContext,
    ) -> crate::settings_consent::Section {
        rows(before, after, ctx)
    }
    fn adopt(
        &self,
        state: &Path,
        entry: &crate::settings_consent::Entry,
        ctx: &crate::settings_consent::AdoptContext,
    ) -> Result<crate::settings_consent::Adoption> {
        adopt_scoped(state, entry, ctx)
    }
    fn draft_facts(
        &self,
        state: &Path,
        _chain: &str,
        safe: Address,
    ) -> Result<crate::settings_consent::DraftFacts> {
        use crate::settings_consent::DraftFacts;
        Ok(match load(state, safe)? {
            None => DraftFacts::NotSaved,
            Some(d) if d.skipped => DraftFacts::Skipped,
            Some(d) => DraftFacts::Saved {
                revision: d.revision,
            },
        })
    }
}
pub fn require_confirmed(d: &Draft) -> Result<()> {
    if d.skipped
        || d.confirmed_revision.as_deref() != Some(&d.revision)
        || d.revision != revision(d)?
    {
        return Err(bad(
            "Explicit confirmation of the current market draft is required",
        ));
    }
    Ok(())
}

pub fn bind(
    d: &Draft,
    prototypes: &[CaliberPosition],
    existing: &[CaliberPosition],
) -> Result<Vec<CaliberPosition>> {
    require_reviewable(d, Some(&d.revision))?;
    let prototype = prototypes
        .iter()
        .find(|p| is_template_source(&p.source) && p.instruction_key == "hyperliquid-perp")
        .ok_or_else(|| bad("Signed market prototype is absent"))?;
    let mut result = Vec::new();
    for market in &d.markets {
        let asset = market.market.asset_id.to_string();
        let scale = market.size_scale_factor.to_string();
        let matches = |p: &&CaliberPosition| {
            is_template_source(&p.source)
                && p.instruction_key == "hyperliquid-perp"
                && p.vars.get("asset") == Some(&asset)
                && p.vars.get("sz_scale_factor") == Some(&scale)
        };
        if let Some(p) = existing
            .iter()
            .find(matches)
            .or_else(|| prototypes.iter().find(matches))
        {
            result.push(p.clone());
            continue;
        }
        // A HIP-3 market is bound only to the signed position that pins it.
        if market.dex_index != 0 {
            return Err(bad("Signed market prototype is absent"));
        }
        let mut p = prototype.clone();
        p.position_id = U256::from_be_bytes(
            keccak256(format!(
                "hyperliquid-native-market-v1:999:{}:{}",
                d.safe, asset
            ))
            .0,
        )
        .to_string();
        // The name comes from Hyperliquid: only through the shared sanitizer (`owner_text`).
        p.description = format!(
            "{} perpetual (USDC margin)",
            crate::owner_text::signed_name(&market.market.name)
        );
        p.vars.insert("label".into(), p.description.clone());
        p.vars.insert("asset".into(), asset);
        p.vars.insert("sz_scale_factor".into(), scale);
        result.push(p);
    }
    Ok(result)
}

/// What Pending changes says when the saved market list is not the
/// one this change was staged with. It takes no market revision, so it never
/// asks for one.
pub const CHECKOUT_MARKETS_CHANGED: &str = "The saved market list is not the one this change was staged with. Compose the update again (it names the saved list) and add it to Pending changes again; nothing was prepared.";

/// Whether this Safe's root already carries exactly the draft's
/// market list (binding it would add and remove nothing). An empty list counts once the perps
/// package is set up there: the owner removed every market.
pub fn markets_unchanged(
    d: &Draft,
    prototypes: &[CaliberPosition],
    existing: &[CaliberPosition],
) -> bool {
    (has_active_markets(existing) || (d.markets.is_empty() && !initialize_cash(existing)))
        && plan_binding(d, prototypes, existing)
            .is_ok_and(|(add, remove)| add.is_empty() && remove.is_empty())
}

/// Whether a carried draft still changes the root
/// through its signer choice (declining a signer step that is live). Then
/// the draft is part of the review and needs its exact displayed revision.
pub fn carried_draft_changes_root(d: &Draft, removes_live_step: bool) -> bool {
    !declined_step_packages(Some(d)).is_empty() && removes_live_step
}

/// Whether the permissions hold perp markets once this compose is approved: the saved list when the
/// owner chose one (an empty list removes them all), otherwise the active ones.
pub fn markets_stay(d: Option<&Draft>, existing: &[CaliberPosition]) -> bool {
    match d.filter(|d| !d.skipped) {
        Some(d) => !d.markets.is_empty(),
        None => has_active_markets(existing),
    }
}
/// Whether this Safe's root has active perp markets.
pub fn has_active_markets(existing: &[CaliberPosition]) -> bool {
    existing
        .iter()
        .any(|p| is_template_source(&p.source) && p.instruction_key == "hyperliquid-perp")
}

/// Preserve exact retained entries, but replace same-ID entries if a newly
/// reviewed precision changes their fixed compiler inputs.
pub fn plan_binding(
    d: &Draft,
    prototypes: &[CaliberPosition],
    existing: &[CaliberPosition],
) -> Result<(Vec<CaliberPosition>, BTreeSet<String>)> {
    let bound = bind(d, prototypes, existing)?;
    let old: Vec<_> = existing
        .iter()
        .filter(|p| is_template_source(&p.source) && p.instruction_key == "hyperliquid-perp")
        .collect();
    let same = |a: &CaliberPosition, b: &CaliberPosition| {
        a.position_id == b.position_id && a.vars == b.vars
    };
    let remove = old
        .iter()
        .filter(|p| !bound.iter().any(|b| same(p, b)))
        .map(|p| p.position_id.clone())
        .collect();
    let add = bound
        .into_iter()
        .filter(|p| !old.iter().any(|o| same(o, p)))
        .collect();
    Ok((add, remove))
}

#[cfg(test)]
#[path = "perp_markets_settings_tests.rs"]
mod settings_tests;

#[cfg(test)]
#[path = "perp_markets_hip3_tests.rs"]
pub(crate) mod hip3_tests;

#[cfg(test)]
#[path = "perp_markets_package_harness_tests.rs"]
mod package_harness_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn save(
        state: &Path,
        safe: Address,
        hash: String,
        refs: &[MarketRef],
        snapshot: &Snapshot,
    ) -> Result<Draft> {
        save_at_root(state, safe, hash, refs, snapshot, B256::ZERO, false)
    }
    fn confirm(
        state: &Path,
        safe: Address,
        revision: &str,
        hash: &str,
        snapshot: &Snapshot,
    ) -> Result<Draft> {
        confirm_at_root(state, safe, revision, hash, snapshot, B256::ZERO)
    }

    fn metadata() -> (Value, Value, Value) {
        (
            serde_json::from_str(include_str!(
                "../tests/fixtures/hyperliquid-markets/perpDexs.json"
            ))
            .unwrap(),
            serde_json::from_str(include_str!(
                "../tests/fixtures/hyperliquid-markets/meta.json"
            ))
            .unwrap(),
            serde_json::from_str(include_str!(
                "../tests/fixtures/hyperliquid-markets/spotMeta.json"
            ))
            .unwrap(),
        )
    }
    fn snapshot() -> Snapshot {
        let (d, m, s) = metadata();
        parse_snapshot("", &d, &m, &s).unwrap()
    }
    fn sol(s: &Snapshot) -> MarketRef {
        s.candidates
            .iter()
            .find(|c| c.market.name == "SOL")
            .unwrap()
            .market
            .clone()
    }
    #[test]
    fn the_published_maximum_is_the_one_save_enforces() {
        let dir = tempfile::tempdir().unwrap();
        let s = snapshot();
        let one = sol(&s);
        let refs: Vec<_> = (0..=MAX_MARKETS).map(|_| one.clone()).collect();
        let e = save(dir.path(), Address::ZERO, "h".into(), &refs, &s).unwrap_err();
        assert!(e.to_string().contains("At most 64"), "{e}");
        // Exactly the maximum passes the count check.
        let e = save(
            dir.path(),
            Address::ZERO,
            "h".into(),
            &refs[..MAX_MARKETS],
            &s,
        )
        .unwrap_err();
        assert!(!e.to_string().contains("At most"), "{e}");
    }
    #[test]
    fn official_snapshot_resolves_beyond_original_markets_and_precision() {
        let s = snapshot();
        let m = s.resolve(&sol(&s)).unwrap();
        assert_eq!(
            (m.market.asset_id, m.sz_decimals, m.size_scale_factor),
            (5, 2, 1_000_000)
        );
        assert_eq!(m.collateral_token, 0);
        for (name, id, scale) in [("BTC", 0, 1000), ("ETH", 1, 10000), ("HYPE", 159, 1000000)] {
            let c = s.candidates.iter().find(|c| c.market.name == name).unwrap();
            assert_eq!(
                (
                    c.market.asset_id,
                    c.identity.as_ref().unwrap().size_scale_factor
                ),
                (id, scale)
            );
        }
        let mut bad = sol(&s);
        bad.asset_id = 99999;
        assert!(s.resolve(&bad).is_err());
        bad = sol(&s);
        bad.name = "BTC".into();
        assert!(s.resolve(&bad).is_err());
        bad = sol(&s);
        bad.environment = "testnet".into();
        assert!(s.resolve(&bad).is_err());
        bad = sol(&s);
        bad.dex = "xyz".into();
        assert!(s.resolve(&bad).is_err());
    }
    #[test]
    fn delisted_ambiguous_margin_precision_and_wrong_collateral_fail_closed() {
        let (d, m, s) = metadata();
        for (key, value) in [
            ("isDelisted", json!(true)),
            ("isDelisted", json!(null)),
            ("onlyIsolated", json!(true)),
            ("marginMode", json!(false)),
            ("marginMode", json!("noCross")),
            ("szDecimals", json!(7)),
            ("szDecimals", json!(-1)),
        ] {
            let mut bad = m.clone();
            bad["universe"][5][key] = value;
            assert!(
                !parse_snapshot("", &d, &bad, &s).unwrap().candidates[5].compatible,
                "{key}"
            );
        }
        let mut bad = m.clone();
        bad["universe"][6]["name"] = json!("sol");
        assert!(!parse_snapshot("", &d, &bad, &s).unwrap().candidates[5].compatible);
        let mut wrong = s.clone();
        wrong["tokens"][0]["evmContract"]["evm_extra_wei_decimals"] = json!(0);
        assert!(!parse_snapshot("", &d, &m, &wrong).unwrap().candidates[5].compatible);
        wrong = s.clone();
        wrong["tokens"][0]["isCanonical"] = json!(false);
        assert!(!parse_snapshot("", &d, &m, &wrong).unwrap().candidates[5].compatible);
    }
    #[test]
    fn builder_ids_do_not_imply_cash_action_compatibility() {
        let (_, _, s) = metadata();
        let ds = json!([null,{"name":"xyz"}]);
        let m = json!({"collateralToken":0,"universe":[{"name":"xyz:SOL","szDecimals":2}]});
        let snap = parse_snapshot("xyz", &ds, &m, &s).unwrap();
        assert_eq!(snap.candidates[0].market.asset_id, 110000);
        assert!(!snap.candidates[0].compatible);
        assert!(
            snap.resolve(&snap.candidates[0].market)
                .unwrap_err()
                .to_string()
                .contains("Builder")
        );
        assert!(parse_snapshot("missing", &ds, &m, &s).is_err());
        assert!(
            parse_snapshot("xyz", &json!([null,{"name":"xyz"},{"name":"xyz"}]), &m, &s).is_err()
        );
    }
    /// compose_root names the venues the package offers markets on but this wallet has
    /// none saved or active (#74): dex 0 never counts, a saved (not skipped) list or an
    /// active dex-margin position covers its dex.
    #[test]
    fn unsaved_dexes_are_declared_venues_with_nothing_saved_or_active() {
        let market = |dex: u32, asset: u32| crate::packages::HyperliquidMarket {
            position: format!("p{dex}-{asset}"),
            dex,
            asset,
            name: "X".into(),
            sz_decimals: 2,
            cross: true,
        };
        let block = crate::packages::HyperliquidBlock {
            dexes: vec![],
            markets: vec![market(0, 1), market(1, 2), market(2, 3), market(3, 4)],
        };
        let identity = |dex_index: u32| MarketIdentity {
            market: MarketRef {
                environment: "mainnet".into(),
                dex: "d".into(),
                asset_id: 0,
                name: "X".into(),
            },
            dex_index,
            meta_index: 0,
            sz_decimals: 2,
            size_scale_factor: 1,
            collateral_token: 0,
            collateral_contract: String::new(),
            margin_mode: "cross".into(),
        };
        let mut draft = Draft {
            chain_id: 999,
            safe: Address::repeat_byte(1),
            package_hash: "h".into(),
            baseline_root: B256::ZERO,
            markets: vec![identity(1)],
            metadata_snapshot_digest: String::new(),
            revision: String::new(),
            confirmed_revision: None,
            skipped: false,
            without_signer: false,
            declined_at_nonce: None,
            declined_at_ms: None,
            first_declined_at_ms: None,
            decline_kept: false,
            skipped_by_agent: false,
        };
        let margin = CaliberPosition {
            position_id: "1".into(),
            group_id: "0".into(),
            description: "margin".into(),
            instruction_key: crate::packages::DEX_MARGIN_KEY.into(),
            vars: [("dex".into(), "2".into())].into(),
            position_tokens: vec![],
            tags: vec![],
            source: SOURCE.into(),
            also_from: Vec::new(),
        };
        let set = |v: &[u32]| v.iter().copied().collect::<BTreeSet<u32>>();
        assert!(unsaved_dexes(None, Some(&draft), &[]).is_empty());
        assert_eq!(unsaved_dexes(Some(&block), None, &[]), set(&[1, 2, 3]));
        assert_eq!(
            unsaved_dexes(Some(&block), Some(&draft), std::slice::from_ref(&margin)),
            set(&[3])
        );
        draft.skipped = true;
        assert_eq!(
            unsaved_dexes(Some(&block), Some(&draft), std::slice::from_ref(&margin)),
            set(&[1, 3])
        );
        let mut other = margin.clone();
        other.source = "package:someone/else".into();
        assert_eq!(unsaved_dexes(Some(&block), None, &[other]), set(&[1, 2, 3]));

        let ds = json!([null, {"name": "abc"}, {"name": "Bad Name!"}]);
        assert_eq!(names_of(&ds, &set(&[1])), Some(vec!["abc".to_string()]));
        assert_eq!(names_of(&ds, &set(&[1, 2])), None);
        assert_eq!(names_of(&ds, &set(&[5])), None);

        let named = unsaved_dexes_next(Some(&["abc".to_string()]));
        assert!(named.contains("no markets on abc") && named.contains("save_perp_markets"));
        assert!(named.contains("(dex \"abc\")"));
        let generic = unsaved_dexes_next(None);
        assert!(generic.contains("declared_dexes") && generic.contains("save_perp_markets"));
    }

    fn declined_draft(state: &Path, safe: Address, at_ms: u64, confirmed: bool) -> Draft {
        let mut d = Draft {
            chain_id: 999,
            safe,
            package_hash: "h".into(),
            baseline_root: B256::ZERO,
            markets: vec![],
            metadata_snapshot_digest: String::new(),
            revision: String::new(),
            confirmed_revision: None,
            skipped: false,
            without_signer: true,
            declined_at_nonce: Some(at_ms),
            declined_at_ms: Some(1_000),
            first_declined_at_ms: None,
            decline_kept: false,
            skipped_by_agent: false,
        };
        d.revision = revision(&d).unwrap();
        if confirmed {
            d.confirmed_revision = Some(d.revision.clone());
        }
        persist(state, &d).unwrap();
        d
    }

    /// A registration of Orbit's key the Safe executed at or after the decline's transaction
    /// number clears it, never one before; a confirmed list stays confirmed, recorded as cleared by
    /// the registration.
    #[test]
    fn only_a_registration_executed_after_the_decline_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(7);
        let hash = B256::repeat_byte(9);
        declined_draft(dir.path(), safe, 2_000, true);
        assert!(
            !lift_decline(dir.path(), safe, hash, 1_999, 1_000).unwrap(),
            "prepared before"
        );
        assert!(load(dir.path(), safe).unwrap().unwrap().without_signer);

        assert!(lift_decline(dir.path(), safe, hash, 2_000, 1_000).unwrap());
        let d = load(dir.path(), safe).unwrap().unwrap();
        assert!(!d.without_signer && d.declined_at_nonce.is_none());
        require_confirmed(&d).unwrap();
        assert_eq!(
            confirmed_revision(dir.path(), safe),
            Some(d.revision.clone())
        );
        assert!(declined_step_packages(Some(&d)).is_empty());
        assert_eq!(
            crate::settings_consent::read_ledger(
                dir.path(),
                safe,
                crate::settings_consent::Kind::PerpMarkets,
                CHAIN
            )
            .unwrap()
            .unwrap()
            .how,
            crate::settings_consent::How::SignerRegistered
        );
        assert!(
            !lift_decline(dir.path(), safe, hash, 3_000, 1_000).unwrap(),
            "nothing left to clear"
        );

        // An unconfirmed decline is cleared and stays unconfirmed.
        let other = Address::repeat_byte(8);
        declined_draft(dir.path(), other, 10, false);
        assert!(lift_decline(dir.path(), other, hash, 20, 1_000).unwrap());
        assert!(require_confirmed(&load(dir.path(), other).unwrap().unwrap()).is_err());

        // A decline without a number (unread, or saved again since) is never cleared.
        let third = Address::repeat_byte(6);
        let mut d = declined_draft(dir.path(), third, 5, false);
        d.declined_at_nonce = None;
        persist(dir.path(), &d).unwrap();
        assert!(!lift_decline(dir.path(), third, hash, u64::MAX, u64::MAX).unwrap());
        stamp_decline(dir.path(), third, &d.revision, 9).unwrap();
        assert!(!lift_decline(dir.path(), third, hash, 8, 1_000).unwrap());
        // Prepared before the decline was saved: refused even when executed afterwards.
        assert!(!lift_decline(dir.path(), third, hash, 9, 999).unwrap());
        assert!(lift_decline(dir.path(), third, hash, 9, 1_000).unwrap());
    }

    /// A choice saved before choices carried a number or time: cleared by a registration prepared
    /// after the owner signed the list that includes it, never by one before, nor when the signed
    /// list is another; and once Orbit prepares a registration it is stamped, so that one clears it.
    #[test]
    fn a_choice_saved_without_number_or_time_can_still_be_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(5);
        let hash = B256::repeat_byte(9);
        let mut d = declined_draft(dir.path(), safe, 1, true);
        d.declined_at_nonce = None;
        d.declined_at_ms = None;
        persist(dir.path(), &d).unwrap();
        let signed = |revision: &str| {
            crate::settings_consent::write_ledger(
                dir.path(),
                safe,
                crate::settings_consent::Kind::PerpMarkets,
                CHAIN,
                &crate::settings_consent::LedgerRow {
                    revision: revision.to_string(),
                    how: crate::settings_consent::How::SignedBatch,
                    safe_tx_hash: Some(B256::repeat_byte(1)),
                    root: None,
                    at: 1_700_000_000,
                    draft_moved_on: false,
                },
            )
            .unwrap()
        };
        // No signed list: nothing bounds the choice.
        assert!(!lift_decline(dir.path(), safe, hash, 13, u64::MAX).unwrap());
        signed("0xother");
        assert!(
            !lift_decline(dir.path(), safe, hash, 13, u64::MAX).unwrap(),
            "another list"
        );
        signed(&d.revision);
        assert!(
            !lift_decline(dir.path(), safe, hash, 13, 1_699_999_999_999).unwrap(),
            "prepared before the signed list"
        );
        assert!(lift_decline(dir.path(), safe, hash, 13, 1_700_000_000_000).unwrap());
        let d = load(dir.path(), safe).unwrap().unwrap();
        assert!(!d.without_signer);
        require_confirmed(&d).unwrap();

        // Stamped when Orbit prepares a registration: that registration clears it, an older one
        // doesn't.
        let other = Address::repeat_byte(3);
        let mut d = declined_draft(dir.path(), other, 1, false);
        d.declined_at_nonce = None;
        d.declined_at_ms = None;
        persist(dir.path(), &d).unwrap();
        assert!(stamp_unstamped_decline(dir.path(), other, 13, 5_000).unwrap());
        assert!(
            !stamp_unstamped_decline(dir.path(), other, 20, 9_000).unwrap(),
            "stamped once"
        );
        let d = load(dir.path(), other).unwrap().unwrap();
        assert_eq!(
            (d.declined_at_nonce, d.declined_at_ms),
            (Some(13), Some(5_000))
        );
        assert!(!lift_decline(dir.path(), other, hash, 12, 5_000).unwrap());
        assert!(!lift_decline(dir.path(), other, hash, 13, 4_999).unwrap());
        assert!(lift_decline(dir.path(), other, hash, 13, 5_000).unwrap());
        assert!(
            !stamp_unstamped_decline(dir.path(), other, 14, 6_000).unwrap(),
            "nothing declined"
        );
    }

    /// The setup's market-list step: absent without the perps package, waiting for its install,
    /// then needed until a list is saved or skipped.
    #[test]
    fn the_setup_asks_for_a_market_list_only_once_the_package_is_installed() {
        let plan = vec!["dialectic/usdc-yield".to_string(), PACKAGE.to_string()];
        let dir = tempfile::tempdir().unwrap();
        let mut d = declined_draft(dir.path(), Address::repeat_byte(4), 1, false);
        d.without_signer = false;
        assert_eq!(list_step(Some(&plan[..1]), &plan[..1], None), None);
        assert_eq!(list_step(Some(&plan), &plan[..1], None), Some("not_yet"));
        assert_eq!(list_step(Some(&plan), &plan, None), Some("needed"));
        assert_eq!(list_step(Some(&plan), &plan, Some(&d)), Some("answered"));
        // A skip is its own state: the page asks again.
        d.skipped = true;
        assert_eq!(list_step(Some(&plan), &plan, Some(&d)), Some("skipped"));
        // Installed, then unticked in Change packages: the recorded plan decides, nothing is asked.
        assert_eq!(list_step(Some(&plan[..1]), &plan, None), None);
        assert_eq!(list_step(Some(&[]), &plan, Some(&d)), None);
        // No plan recorded: an installed perps package still asks, as composition would take it.
        assert_eq!(list_step(None, &plan, None), Some("needed"));
        assert_eq!(list_step(None, &plan[..1], None), None);
    }

    /// An agent's skip keeps the owner's "without Orbit's signer" choice; the owner's own skip
    /// (Cancel changes) behaves as before.
    #[test]
    fn only_the_owner_can_cancel_a_declined_signer_by_skipping() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(5);
        declined_draft(dir.path(), safe, 1, false);
        skip(dir.path(), safe, "h".into(), false).unwrap();
        let d = load(dir.path(), safe).unwrap().unwrap();
        assert!(d.skipped && declined(&d));
        assert!(!declined_step_packages(Some(&d)).is_empty());
        declined_draft(dir.path(), safe, 1, false);
        skip(dir.path(), safe, "h".into(), true).unwrap();
        let d = load(dir.path(), safe).unwrap().unwrap();
        assert!(d.skipped && !declined(&d));
    }

    /// Setup resumes on the confirmed list by itself, and only while
    /// the saved draft is still exactly what was confirmed.
    #[test]
    fn setup_resumes_on_the_confirmed_revision_only() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let s = snapshot();
        let r = sol(&s);
        assert_eq!(confirmed_revision(dir.path(), safe), None, "no draft");
        let d = save(
            dir.path(),
            safe,
            "hash".into(),
            std::slice::from_ref(&r),
            &s,
        )
        .unwrap();
        assert_eq!(
            confirmed_revision(dir.path(), safe),
            None,
            "saved, not confirmed"
        );
        confirm(dir.path(), safe, &d.revision, "hash", &s).unwrap();
        assert_eq!(
            confirmed_revision(dir.path(), safe),
            Some(d.revision.clone())
        );
        assert_eq!(
            confirmed_revision(dir.path(), Address::repeat_byte(2)),
            None,
            "other Safe"
        );
        // A re-save after confirmation is a new, unconfirmed review.
        save(dir.path(), safe, "hash".into(), &[], &s).unwrap();
        assert_eq!(
            confirmed_revision(dir.path(), safe),
            None,
            "changed since review"
        );
        skip(dir.path(), safe, "hash".into(), false).unwrap();
        assert_eq!(confirmed_revision(dir.path(), safe), None, "skipped");
    }
    #[test]
    fn correction_skip_duplicate_and_metadata_changes_require_new_review() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let s = snapshot();
        let r = sol(&s);
        let d = save(
            dir.path(),
            safe,
            "hash".into(),
            std::slice::from_ref(&r),
            &s,
        )
        .unwrap();
        assert!(require_confirmed(&d).is_err());
        assert!(save(dir.path(), safe, "hash".into(), &[r.clone(), r], &s).is_err());
        assert!(confirm(dir.path(), safe, "stale", "hash", &s).is_err());
        let confirmed = confirm(dir.path(), safe, &d.revision, "hash", &s).unwrap();
        require_confirmed(&confirmed).unwrap();
        assert!(require_reviewed_revision(&confirmed, None).is_err());
        assert!(require_reviewed_revision(&confirmed, Some("different-tab")).is_err());
        require_reviewed_revision(&confirmed, Some(&confirmed.revision)).unwrap();
        assert!(require_observed_baseline(B256::ZERO, B256::repeat_byte(1)).is_err());
        let (dx, mut m, sp) = metadata();
        m["universe"][5]["szDecimals"] = json!(3);
        assert!(
            validate_current(
                &confirmed,
                "hash",
                &parse_snapshot("", &dx, &m, &sp).unwrap()
            )
            .is_err()
        );
        assert!(validate_current(&confirmed, "new-package", &s).is_err());
        let empty = save(dir.path(), safe, "hash".into(), &[], &s).unwrap();
        assert_ne!(empty.revision, d.revision);
        assert!(confirm(dir.path(), safe, &d.revision, "hash", &s).is_err());
        skip(dir.path(), safe, "hash".into(), false).unwrap();
        assert!(require_confirmed(&load(dir.path(), safe).unwrap().unwrap()).is_err());
        assert!(confirm(dir.path(), safe, &empty.revision, "hash", &s).is_err());
        assert!(validate_baseline(&confirmed, B256::repeat_byte(2)).is_err());
        assert!(load(dir.path(), Address::repeat_byte(2)).unwrap().is_none());
        skip(dir.path(), Address::repeat_byte(2), "hash".into(), false).unwrap();
        assert!(
            load(dir.path(), Address::repeat_byte(2))
                .unwrap()
                .unwrap()
                .skipped
        );
    }
    /// Through the same production steps compose runs in order: the market list is unchanged (carried), then the
    /// draft's signer choice goes through activation::compose_changes against
    /// a live root holding the signer step (the prototype-signer-step
    /// fixture package and its leaf). Declining the live signer changes the
    /// root: with no perp_market_revision it is refused, and with its exact
    /// revision it passes and is bound. A draft that keeps the signer changes
    /// nothing and is carried with no revision.
    #[tokio::test]
    async fn a_carried_list_that_declines_a_live_signer_needs_its_revision() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(9);
        let s = snapshot();
        let p = CaliberPosition {
            position_id: "1101".into(),
            group_id: "0".into(),
            description: "BTC".into(),
            instruction_key: "hyperliquid-perp".into(),
            vars: [
                ("asset".into(), "0".into()),
                ("sz_scale_factor".into(), "1000".into()),
                ("label".into(), "BTC".into()),
            ]
            .into(),
            position_tokens: vec![],
            tags: vec![],
            source: SOURCE.into(),
            also_from: Vec::new(),
        };
        let btc = s.candidates[0].market.clone();
        let kept = save(
            dir.path(),
            safe,
            "hash".into(),
            std::slice::from_ref(&btc),
            &s,
        )
        .unwrap();
        // The live root: the bound market and Orbit's signer step.
        let mut live = bind(&kept, std::slice::from_ref(&p), &[]).unwrap();
        let signer = CaliberPosition {
            position_id: "1104".into(),
            group_id: "0".into(),
            description: "Orbit's signer on your Hyperliquid account".into(),
            instruction_key: "hyperliquid-signer".into(),
            vars: Default::default(),
            position_tokens: vec![],
            tags: vec![],
            source: SOURCE.into(),
            also_from: vec![],
        };
        live.push(signer.clone());
        let manifest: crate::packages::PackageManifest = serde_json::from_str(include_str!(
            "../tests/fixtures/hyperliquid-markets/prototype-signer-step.json"
        ))
        .unwrap();
        let installed = vec![crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        }];
        let rootfile = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            rootfile.path(),
            r#"
[instructions.hyperliquid.add_api_wallet.SIGNER]
position_id = "1104"
description = "Orbit's signer on your Hyperliquid account"
is_debt = false
group_id = "0"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = ["0x33dc3f54010001ff00000081694b33ec7ae7f9f402f2b5fc17063c03222f5809"]
state = ["0x0000000000000000000000001111111111111111111111111111111111111111", "0x0000000000000000000000000000000000000000000000000000000000000040", "0x000000000000000000000000000000000000000000000000000000000000000d736166652d6f70657261746f7200000000000000000000000000000000000000"]
bitmap = "340282366920938463463374607431768211455"
inputs_slots = []
"#,
        )
        .unwrap();
        let lib = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(rootfile.path().to_owned()),
        )
        .await
        .unwrap();
        // compose's order: carried?, then step changes with the draft's
        // choice, then the carried-draft check.
        let decide = |d: &Draft| {
            assert!(
                markets_unchanged(d, std::slice::from_ref(&p), &live),
                "the list is carried"
            );
            let changes = crate::activation::compose_changes(
                dir.path(),
                safe,
                999,
                &installed,
                &live,
                &lib,
                &declined_step_packages(Some(d)),
            );
            carried_draft_changes_root(d, !changes.remove.is_empty())
        };
        // Signer kept: nothing from the draft changes the root; carried
        // with no revision.
        assert!(!decide(&kept));
        // Signer declined while it is live: the root changes, so the draft
        // is reviewed. No revision: refused. Its exact revision: allowed.
        let declined = save_at_root(
            dir.path(),
            safe,
            "hash".into(),
            std::slice::from_ref(&btc),
            &s,
            B256::ZERO,
            true,
        )
        .unwrap();
        assert!(declined.without_signer);
        assert!(decide(&declined));
        assert!(require_reviewable(&declined, None).is_err());
        assert!(require_reviewable(&declined, Some("another")).is_err());
        require_reviewable(&declined, Some(&declined.revision)).unwrap();
    }
    #[test]
    fn binding_keeps_retained_positions_and_never_clones_cash_or_roles() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let s = snapshot();
        let mut p = CaliberPosition {
            position_id: "1101".into(),
            group_id: "0".into(),
            description: "BTC".into(),
            instruction_key: "hyperliquid-perp".into(),
            vars: [
                ("asset".into(), "0".into()),
                ("sz_scale_factor".into(), "1000".into()),
                ("label".into(), "BTC".into()),
            ]
            .into(),
            position_tokens: vec![],
            tags: vec![],
            source: SOURCE.into(),
            also_from: Vec::new(),
        };
        let btc = s.candidates[0].market.clone();
        let sol = sol(&s);
        let d = save(dir.path(), safe, "hash".into(), &[btc, sol], &s).unwrap();
        let d = confirm(dir.path(), safe, &d.revision, "hash", &s).unwrap();
        let bound = bind(&d, &[p.clone()], &[p.clone()]).unwrap();
        assert_eq!(
            serde_json::to_value(&bound[0]).unwrap(),
            serde_json::to_value(&p).unwrap()
        );
        assert_eq!(bound[1].vars["asset"], "5");
        assert_eq!(bound[1].vars["sz_scale_factor"], "1000000");
        assert_ne!(bound[1].position_id, "1101");
        assert_eq!(
            bind(&d, &[p.clone()], &bound).unwrap()[1].position_id,
            bound[1].position_id
        );
        let (dex, mut meta, spot) = metadata();
        meta["universe"][5]["szDecimals"] = json!(3);
        let changed = parse_snapshot("", &dex, &meta, &spot).unwrap();
        let refs = d
            .markets
            .iter()
            .map(|m| m.market.clone())
            .collect::<Vec<_>>();
        let revised = save(dir.path(), safe, "hash".into(), &refs, &changed).unwrap();
        let revised = confirm(dir.path(), safe, &revised.revision, "hash", &changed).unwrap();
        let (updates, removals) = plan_binding(&revised, &[p.clone()], &bound).unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].position_id, bound[1].position_id);
        assert_eq!(updates[0].vars["sz_scale_factor"], "100000");
        assert!(removals.contains(&bound[1].position_id));
        assert!(!removals.contains(&bound[0].position_id));
        // The root already carrying exactly the list is "unchanged"
        // (carried forward with no re-save); a revised list is not.
        assert!(has_active_markets(&bound));
        assert!(!has_active_markets(&[]));
        assert!(markets_unchanged(&d, &[p.clone()], &bound));
        assert!(!markets_unchanged(&revised, &[p.clone()], &bound));
        assert!(!markets_unchanged(&d, &[p.clone()], &[]));
        // A carried draft with the signer kept never changes the root; one
        // that declines a live signer step does, and needs its revision.
        assert!(!carried_draft_changes_root(&d, true));
        let mut declined = d.clone();
        declined.without_signer = true;
        assert!(carried_draft_changes_root(&declined, true));
        assert!(!carried_draft_changes_root(&declined, false));
        assert!(require_reviewable(&declined, None).is_err());
        let empty = save(dir.path(), safe, "hash".into(), &[], &s).unwrap();
        let empty = confirm(dir.path(), safe, &empty.revision, "hash", &s).unwrap();
        assert!(bind(&empty, &[p.clone()], &bound).unwrap().is_empty());
        assert!(!initialize_cash(&bound));
        assert!(!initialize_cash(&[p.clone()]));
        p.source = "unrelated".into();
        assert!(initialize_cash(&[p.clone()]));
        assert!(initialize_cash(&[]));
        assert!(bind(&d, &[p], &[]).is_err());
    }
}

#[cfg(test)]
#[path = "perp_markets_layer_id_tests.rs"]
mod layer_id_tests;

#[cfg(test)]
#[path = "perp_markets_withdraw_units_tests.rs"]
mod withdraw_units_tests;

#[cfg(test)]
#[path = "perp_markets_spot_sale_compose_tests.rs"]
mod spot_sale_compose_tests;

#[cfg(test)]
#[path = "perp_markets_spot_buy_tests.rs"]
mod spot_buy_tests;

#[cfg(test)]
mod cancel_slot_tests {
    /// `slot: "7"` on cancel_order is refused before it is
    /// encoded; the template's slots pass; other actions are not touched.
    #[test]
    fn a_cancel_slot_outside_the_template_is_refused() {
        use super::check_cancel_slot as check;
        for ok in ["0", "1", "2", " 2 "] {
            assert!(
                check("hyperliquid", "cancel_order", Some(ok)).is_ok(),
                "{ok}"
            );
        }
        for bad in [Some("7"), Some("3"), Some("-1"), Some("x"), None] {
            let e = check("hyperliquid", "cancel_order", bad).unwrap_err();
            assert!(
                e.contains("0, 1 or 2") && e.contains("Nothing was prepared"),
                "{e}"
            );
        }
        assert!(check("hyperliquid", "place_limit_order", Some("7")).is_ok());
        assert!(check("other", "cancel_order", Some("7")).is_ok());
    }
}

#[cfg(test)]
mod declared_dexes_tests {
    use super::*;
    use crate::packages::{HyperliquidBlock, HyperliquidDex};

    fn block(indices: &[u32]) -> HyperliquidBlock {
        HyperliquidBlock {
            dexes: indices
                .iter()
                .map(|&dex| HyperliquidDex {
                    dex,
                    name: "never read".into(),
                    collateral_token: 0,
                    margin_position: (dex != 0).then(|| format!("margin-{dex}")),
                })
                .collect(),
            markets: vec![],
        }
    }

    #[test]
    fn the_declared_dexes_are_named_from_the_exchange_without_the_default_one() {
        let dexs = json!([null, {"name":"xyz"}, {"name":"abc"}]);
        assert_eq!(
            declared_dexes(&dexs, Some(&block(&[0, 2, 1]))),
            Some(vec!["xyz".to_string(), "abc".to_string()])
        );
    }

    #[test]
    fn no_package_or_no_other_dex_is_an_empty_list() {
        let dexs = json!([null, {"name":"xyz"}]);
        assert_eq!(declared_dexes(&dexs, None), Some(vec![]));
        assert_eq!(declared_dexes(&dexs, Some(&block(&[0]))), Some(vec![]));
    }

    #[test]
    fn a_declared_dex_the_exchange_does_not_list_is_unreadable_not_empty() {
        let dexs = json!([null, {"name":"xyz"}]);
        assert_eq!(declared_dexes(&dexs, Some(&block(&[0, 1, 2]))), None);
    }
}
