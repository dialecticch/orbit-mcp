//! Style picks what (the asset classes), tier picks how wide (which layer packages). What a Safe
//! may use is decided by each manifest's own `min_tier`, never by an id.
//!
//! - Style: Saving (dollars), Investing (dollars, ETH, BTC, stocks), Trading (Investing plus
//!   trading tools).
//! - Tier: every catalog layer whose `min_tier` rank is at most the tier and whose positions carry
//!   a class the style switches on. Trading tools only for Trading at Pro. The utilities are always
//!   there.
use crate::packages::{PackageManifest, PackagePosition};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The layer packages.
pub const ORBIT_FREE: &str = "dialectic/orbit-free";
pub const ORBIT_BASIC: &str = "dialectic/orbit-basic";
pub const ORBIT_PRO: &str = "dialectic/orbit-pro";
pub const ORBIT_PRO_TRADING: &str = "dialectic/orbit-pro-trading";
pub const ORBIT_PRO_PERPS: &str = "dialectic/orbit-pro-perps";
pub const LAYERS: &[&str] = &[
    ORBIT_FREE,
    ORBIT_BASIC,
    ORBIT_PRO,
    ORBIT_PRO_TRADING,
    ORBIT_PRO_PERPS,
];
/// Always installed, whatever the style and tier.
pub const UTILITIES: &[&str] = &[
    super::corridor::STARTER_KIT,
    "dialectic/gas-top-up",
    "dialectic/erc20-transfers",
    super::corridor::BASIC_OPS,
];
/// The closed `asset_class` set.
pub const ASSET_CLASSES: &[&str] = &["usd", "eth", "btc", "stock", "tool"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Saving,
    Investing,
    Trading,
}

impl Style {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "saving" => Some(Self::Saving),
            "investing" => Some(Self::Investing),
            "trading" => Some(Self::Trading),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Saving => "saving",
            Self::Investing => "investing",
            Self::Trading => "trading",
        }
    }
    pub fn words(self) -> &'static str {
        match self {
            Self::Saving => "Saving",
            Self::Investing => "Investing",
            Self::Trading => "Trading",
        }
    }
    /// The asset classes this style switches on.
    pub fn classes(self) -> &'static [&'static str] {
        match self {
            Self::Saving => &["usd"],
            Self::Investing => &["usd", "eth", "btc", "stock"],
            Self::Trading => &["usd", "eth", "btc", "stock", "tool"],
        }
    }
}

/// One chosen package, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayerChoice {
    pub package_id: String,
    pub utility: bool,
}

fn tier_rank(tier: &str) -> Option<usize> {
    crate::packages::tier_rank(tier)
}

/// Every position of a manifest, across its chains.
fn positions(m: &PackageManifest) -> impl Iterator<Item = &PackagePosition> {
    m.chains.values().flat_map(|c| c.positions.iter())
}

/// Whether a position is composed for `style`: one without a class is
/// composed for every style; an unknown class is treated as absent.
pub fn position_in_style(p: &PackagePosition, style: Style) -> bool {
    match p.asset_class.as_deref() {
        Some(c) if ASSET_CLASSES.contains(&c) => style.classes().contains(&c),
        _ => true,
    }
}

/// The positions of `m` a style composes, and the unknown classes met.
pub fn style_positions(m: &PackageManifest, style: Style) -> (Vec<String>, Vec<String>) {
    let mut ids = vec![];
    let mut unknown = vec![];
    for p in positions(m) {
        if let Some(c) = p.asset_class.as_deref()
            && !ASSET_CLASSES.contains(&c)
            && !unknown.iter().any(|u| u == c)
        {
            unknown.push(c.to_string());
        }
        if position_in_style(p, style) && !ids.contains(&p.position_id) {
            ids.push(p.position_id.clone());
        }
    }
    (ids, unknown)
}

/// Whether compose takes position `p` of package `package_id` for `style`. Only a layer package is
/// narrowed by style (never the perps template, which composes whole); without a recorded style
/// every position is taken, and an unknown class counts as absent.
pub fn composed_for_style(package_id: &str, p: &PackagePosition, style: Option<Style>) -> bool {
    match style {
        Some(style)
            if LAYERS.contains(&package_id)
                && !crate::perp_markets::is_template_package(package_id) =>
        {
            position_in_style(p, style)
        }
        _ => true,
    }
}

/// A position's class that isn't one of the closed set, to name in the compose summary (it is
/// composed for every style).
pub fn unknown_class(p: &PackagePosition) -> Option<&str> {
    p.asset_class
        .as_deref()
        .filter(|c| !ASSET_CLASSES.contains(c))
}

/// The packages a style and tier install from `catalog`: the utilities, then every layer whose own
/// `min_tier` is within the tier and whose positions include a class the style switches on. Trading
/// tools only for Trading at Pro. A catalog with no layers keeps the base set.
pub fn layers_for(tier: &str, style: Style, catalog: &[PackageManifest]) -> Vec<LayerChoice> {
    let mut out: Vec<LayerChoice> = UTILITIES
        .iter()
        .filter(|id| catalog.iter().any(|m| m.package_id == **id))
        .map(|id| LayerChoice {
            package_id: (*id).to_string(),
            utility: true,
        })
        .collect();
    let Some(rank) = tier_rank(tier) else {
        return out;
    };
    for m in catalog
        .iter()
        .filter(|m| LAYERS.contains(&m.package_id.as_str()))
    {
        let Some(min) = crate::packages::declared_min_tier(m).and_then(|t| tier_rank(&t)) else {
            continue;
        };
        if min > rank {
            continue;
        }
        let tools = [ORBIT_PRO_TRADING, ORBIT_PRO_PERPS].contains(&m.package_id.as_str());
        if tools && !(style == Style::Trading && tier == "pro") {
            continue;
        }
        let in_style = positions(m).any(|p| match p.asset_class.as_deref() {
            Some(c) if ASSET_CLASSES.contains(&c) => style.classes().contains(&c),
            _ => false,
        });
        if in_style && !out.iter().any(|c| c.package_id == m.package_id) {
            out.push(LayerChoice {
                package_id: m.package_id.clone(),
                utility: false,
            });
        }
    }
    out
}

/// For a setup selection, what the style and tier expect on `chain_id`: the expected layer and
/// utility ids (only those with a section on this chain), the expected ones not selected, and the
/// plain note. `None` without a recorded style, or when the catalog has no layers.
pub fn selection_summary(
    tier: Option<&str>,
    style: Option<Style>,
    catalog: &[PackageManifest],
    chain_id: u64,
    selected: &[String],
) -> Option<serde_json::Value> {
    let style = style?;
    if !catalog
        .iter()
        .any(|m| LAYERS.contains(&m.package_id.as_str()))
    {
        return None;
    }
    let tier = tier.unwrap_or("free");
    let on_chain: Vec<PackageManifest> = catalog
        .iter()
        .filter(|m| m.chains.contains_key(&chain_id.to_string()))
        .cloned()
        .collect();
    let expected: Vec<String> = layers_for(tier, style, &on_chain)
        .into_iter()
        .map(|c| c.package_id)
        .collect();
    let missing: Vec<&String> = expected
        .iter()
        .filter(|id| !selected.contains(id))
        .collect();
    Some(serde_json::json!({
        "style": style.words(),
        "tier": tier,
        "expected": expected,
        "not_selected": missing,
        "note": layer_note(tier, style),
    }))
}

/// The sentence wherever a smaller plan would be offered. Downgrade needs package removal.
pub const SMALLER_PLAN_NOT_YET: &str = "Moving to a smaller plan isn't available yet.";

/// The plan's words.
pub fn tier_words(tier: &str) -> &'static str {
    match tier {
        "pro" => "Pro",
        "basic" => "Basic",
        _ => "Free",
    }
}

/// One layer to add: its package and who curates it (for the plan check).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayerAdd {
    pub package_id: String,
    pub name: String,
    pub curator: String,
    pub min_tier: String,
}

/// What the Rules page offers a Safe when the plan it pays for can't be read: [`plan_layout_paid`]
/// with no paid plan.
pub fn plan_layout(
    installed: &[String],
    recorded_tier: Option<&str>,
    style: Option<Style>,
    catalog: &[PackageManifest],
    chain_id: u64,
) -> serde_json::Value {
    plan_layout_paid(None, installed, recorded_tier, style, catalog, chain_id)
}

/// What the Rules page offers a Safe.
///
/// - `current`: the plan paid for (`paid_rank`, the curator's verified access rank). Only when that
///   can't be read: the plan its layers show (the highest `min_tier` among its installed layers),
///   else the plan recorded at setup, else Free. The layers installed decide only what a move adds.
/// - `layout_move`: with an old package installed, the layers of the current plan and style it
///   doesn't have yet (the "new layout").
/// - `upgrade`: the next plan and the layers it adds for this style, all in one permissions update.
///   None at Pro, or with no style recorded.
/// - `style_needed`: no style recorded, and some move would add layers whatever the style.
/// - Downgrade is never offered.
pub fn plan_layout_paid(
    paid_rank: Option<usize>,
    installed: &[String],
    recorded_tier: Option<&str>,
    style: Option<Style>,
    catalog: &[PackageManifest],
    chain_id: u64,
) -> serde_json::Value {
    let on_chain: Vec<PackageManifest> = catalog
        .iter()
        .filter(|m| m.chains.contains_key(&chain_id.to_string()))
        .cloned()
        .collect();
    let rank_of = |id: &str| {
        on_chain
            .iter()
            .find(|m| m.package_id == id)
            .and_then(crate::packages::declared_min_tier)
            .and_then(|t| tier_rank(&t))
    };
    let current_rank = paid_rank
        .filter(|r| *r < crate::packages::TIERS.len())
        .or_else(|| {
            installed
                .iter()
                .filter(|id| LAYERS.contains(&id.as_str()))
                .filter_map(|id| rank_of(id))
                .max()
        })
        .or_else(|| recorded_tier.and_then(tier_rank))
        .unwrap_or(0);
    let current = crate::packages::TIERS
        .get(current_rank)
        .copied()
        .unwrap_or("free");
    let missing = |tier: &str, style: Style| -> Vec<LayerAdd> {
        layers_for(tier, style, &on_chain)
            .into_iter()
            .filter(|c| !c.utility && !installed.contains(&c.package_id))
            .filter_map(|c| on_chain.iter().find(|m| m.package_id == c.package_id))
            .map(|m| LayerAdd {
                package_id: m.package_id.clone(),
                name: m.metadata.name.clone(),
                curator: m.curator.id.clone(),
                min_tier: crate::packages::declared_min_tier(m).unwrap_or_default(),
            })
            .collect()
    };
    let has_old = !crate::onboard::layer_migration::retired_installed(installed).is_empty();
    let layout_move = match style {
        Some(style) if has_old => {
            let adds = missing(current, style);
            (!adds.is_empty()).then(|| serde_json::json!({"adds": adds}))
        }
        _ => None,
    };
    let next = crate::packages::TIERS.get(current_rank + 1).copied();
    let upgrade = match (style, next) {
        (Some(style), Some(next)) => {
            let adds = missing(next, style);
            (!adds.is_empty()).then(|| {
                serde_json::json!({
                    "tier": next,
                    "words": format!("Move to {}", tier_words(next)),
                    "adds": adds,
                    "note": layer_note(next, style),
                })
            })
        }
        _ => None,
    };
    serde_json::json!({
        "current_tier": current,
        "current_words": tier_words(current),
        "style": style.map(Style::words),
        "style_needed": style.is_none()
            && [Style::Saving, Style::Investing, Style::Trading]
                .into_iter()
                .any(|st| {
                    (has_old && !missing(current, st).is_empty())
                        || next.is_some_and(|n| !missing(n, st).is_empty())
                }),
        "layout_move": layout_move,
        "upgrade": upgrade,
        "smaller_plan": (current_rank > 0).then_some(SMALLER_PLAN_NOT_YET),
    })
}

/// The plain note for a choice the tier can't give (Trading below Pro).
pub fn layer_note(tier: &str, style: Style) -> Option<&'static str> {
    (style == Style::Trading && tier != "pro")
        .then_some("Trading tools come with the Pro plan. Until then your agent invests like Investing, with borrowing on Basic.")
}

fn style_path(state: &Path) -> PathBuf {
    state.join("agent-style.json")
}

/// The style chosen. Kept apart from the setup receipt, so it can change without touching the
/// Safe's recorded inputs.
pub fn record_style(state: &Path, style: Style) -> Result<(), String> {
    let bytes = serde_json::to_vec(&serde_json::json!({"style": style}))
        .map_err(|_| "The style couldn't be saved.".to_string())?;
    crate::perms::write_private(&style_path(state), &bytes)
        .map_err(|_| "The style couldn't be saved.".to_string())
}

pub fn recorded_style(state: &Path) -> Option<Style> {
    let bytes = std::fs::read(style_path(state)).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    Style::parse(v["style"].as_str()?)
}

/// For the Rules page: the style in a word, or `None` when never chosen.
pub fn recorded_style_words(state: &Path) -> Option<&'static str> {
    recorded_style(state).map(Style::words)
}

#[cfg(test)]
#[path = "layers_tests.rs"]
mod tests;
