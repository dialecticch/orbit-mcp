//! The G1 global mandate schema: one signed document, one activation,
//! evaluated by every safe against a shared global snapshot.
//!
//! ## Why a second schema
//!
//! The per-chain mandate divides every percentage cap by ONE safe's NAV, a
//! different denominator from the global rule: four locally compliant Aave
//! positions on four chains can be 4x the intended venue exposure. A safe
//! evaluates one reading, never a blend.
//!
//! ## The discriminator is structural
//!
//! `Mandate` has no schema field and ignores unknown keys, so a G1 document
//! fed to the per-chain parser would drop `[global]` and `[chains]` and
//! activate with no caps. Three mechanisms prevent it:
//!
//! 1. **G1 requires `[mandate] schema = "g1"`.** `SchemaTag` accepts exactly
//!    that string, so a per-chain document (no `schema` key) cannot deserialize
//!    as G1 — the field is required, not defaulted.
//! 2. **Every G1 struct is `deny_unknown_fields`.** A per-chain document's
//!    top-level `caps`/`cadence` are unknown here, so even a hand-added
//!    `schema = "g1"` on a legacy body is refused rather than half-read.
//! 3. **The per-chain loader refuses a document carrying `global` or
//!    `chains`.** This direction would otherwise fail SILENTLY and
//!    permissively, so it is checked before parsing, on the raw TOML.
//!
//! The `[mandate] version` counter is a monotonic revision number the
//! registry enforces; it is NOT the schema discriminator.
//!
//! ## Units
//!
//! Absolute global caps validate at [`GLOBAL_SCALE`] (18), the canonical
//! basis used to sum NAV across safes (see `validate_global`): a global cap
//! belongs to no single safe's accounting token. Percentages need no
//! decimals. Per-ACTION caps (`per_tx`, `per_token`) convert at the executing
//! safe's real decimals when the action runs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    portfolio::Signed,
    portfolio::exposure::GLOBAL_SCALE,
};

/// Accepts exactly `"g1"`. A unit enum rather than a `String` so a typo is a
/// parse error naming the field, not a value nobody compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaTag {
    #[serde(rename = "g1")]
    G1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalMandate {
    pub mandate: GlobalHeader,
    pub global: GlobalBody,
    /// Signed chain namespace and Safe identities for newly authored overlays.
    /// Absence preserves legacy document bytes; it never requests a migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_scope: Option<crate::policy::overlay_scope::OverlayScope>,
    /// Per-chain overlays. Every field optional; an overlay may only TIGHTEN.
    #[serde(default)]
    pub chains: BTreeMap<String, ChainOverlay>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalHeader {
    /// REQUIRED and exactly `"g1"` — mechanism 1 above.
    pub schema: SchemaTag,
    /// Monotonic revision counter, same meaning as the per-chain mandate's.
    /// NOT a schema discriminator.
    pub version: u64,
    /// The safes this document governs. Activation is atomic across all of
    /// them; a safe absent from this list is not governed by it, and a
    /// configured safe absent from this list is a mixed state (see
    /// `crate::policy::global_eval::scope_check`).
    pub safes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps_unvalidated: Option<String>,
    /// The Safe owner whose signature activated this document. It lives in the
    /// document so provenance travels with the artifact: every surface that
    /// reads the caps can read who authorized them. Absent = hand-placed;
    /// `UNSIGNED_PROVENANCE` says so wherever the document is reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activated_by: Option<String>,
    /// keccak of the exact activation MESSAGE that was signed (which binds the
    /// domain, the sorted safe set and the document hash). Recording the
    /// digest rather than the signature keeps the trail verifiable without
    /// storing a credential-shaped blob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_keccak: Option<String>,
}

impl GlobalMandate {
    /// Who authorized these caps, in one line, for any surface that reports
    /// the document. Never silently empty.
    pub fn provenance(&self) -> String {
        match (&self.mandate.activated_by, &self.mandate.activation_keccak) {
            (Some(signer), Some(k)) => {
                format!("signed by {signer} (activation message {k})")
            }
            (Some(signer), None) => format!("signed by {signer}"),
            _ => crate::policy::g1_runtime::UNSIGNED_PROVENANCE.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalBody {
    /// Explicit owner-signed circuit-breaker choice. Absence retains the
    /// default-on semantics. Omitted when absent so existing document bytes do
    /// not change; older G1 readers reject this unknown field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit_breaker_enabled: Option<bool>,
    pub caps: GlobalCaps,
    /// Action counts across the WHOLE fleet; REQUIRED, not an `Option`. Volume
    /// is a portfolio property, and a cap that can be omitted is a cap that
    /// will be.
    pub cadence: crate::policy::mandate::Cadence,
    #[serde(default)]
    pub review: Option<crate::policy::mandate::Review>,
    #[serde(default)]
    pub scope: crate::policy::mandate::Scope,
    #[serde(default)]
    pub staleness: crate::policy::mandate::Staleness,
    #[serde(default)]
    pub circuit_breaker: Option<crate::policy::bleed::CircuitBreaker>,
    /// Standing one-period renewal consent. Omitted when absent so existing
    /// documents keep their bytes and hashes. Older G1 readers refuse a
    /// document that carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_renew: Option<AutoRenew>,
}

/// The owner's standing consent for the agent to renew the subscription ONE
/// period at a time, with no new owner signature, while the plan and the
/// price stay inside what is signed here. Absent = no automatic renewal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoRenew {
    /// `basic` or `pro`.
    pub tier: String,
    /// The most one period may cost, in Base USDC, as a decimal ("20.00").
    pub max_price_per_period: String,
}

/// USDC carries 6 decimals (Circle's token, not an Orbit choice).
const USDC_DECIMALS: u8 = 6;

pub fn validate_auto_renew(a: &AutoRenew) -> std::result::Result<(), String> {
    if !matches!(a.tier.as_str(), "basic" | "pro") {
        return Err(format!("names plan `{}`; use basic or pro", a.tier));
    }
    let max = Signed::parse_units(&a.max_price_per_period, USDC_DECIMALS)
        .map_err(|e| format!("max_price_per_period {:?}: {e}", a.max_price_per_period))?;
    if max.is_zero() {
        return Err("max_price_per_period must be above zero".into());
    }
    Ok(())
}

/// The interview answer: "none", or "<basic|pro> up to <price>".
pub fn parse_auto_renew_answer(raw: &str) -> std::result::Result<Option<AutoRenew>, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case(crate::policy::g1_interview::NONE) {
        return Ok(None);
    }
    let (tier, max) = raw
        .split_once(" up to ")
        .ok_or("is not \"none\" or \"<basic|pro> up to <price>\", e.g. \"pro up to 20.00\"")?;
    let a = AutoRenew {
        tier: tier.trim().to_ascii_lowercase(),
        max_price_per_period: max.trim().to_string(),
    };
    validate_auto_renew(&a)?;
    Ok(Some(a))
}

pub fn render_auto_renew(a: &Option<AutoRenew>) -> String {
    match a {
        Some(a) => format!("{} up to {}", a.tier, a.max_price_per_period),
        None => crate::policy::g1_interview::NONE.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalCaps {
    /// Per action, converted at the executing safe's decimals (unchanged).
    pub per_tx: String,
    #[serde(default)]
    pub per_token: BTreeMap<String, String>,
    /// Per-RECIPIENT per-tx caps for owner-added transfer targets, keyed by
    /// the recipient address in checksum case. Fail closed: an owner target
    /// with no entry is refused at execution. Applies to every safe (a
    /// recipient is a recipient on any chain).
    #[serde(default)]
    pub per_target: BTreeMap<String, String>,
    /// Rolling-24h cap per recipient, same key; optional per recipient.
    #[serde(default)]
    pub per_target_daily: BTreeMap<String, String>,
    /// GLOBAL rolling 24h across every safe — capital deployed is portfolio
    /// capital regardless of which chain it left from.
    pub daily_deployment: String,
    /// NET exposure ÷ GLOBAL NAV.
    #[serde(default)]
    pub max_position_concentration_pct: Option<u8>,
    /// `Σ_chains max(0, deployment_net)` ÷ GLOBAL NAV. The 4×-Aave cap; it
    /// does not exist in the per-chain schema at all.
    #[serde(default)]
    pub max_protocol_concentration_pct: Option<u8>,
    /// `gross_credit ÷ net` per deployment, on increases into it. Optional:
    /// concentration answers "what does venue failure cost", this answers "how
    /// liquidatable am I", and a portfolio that never loops needs neither.
    #[serde(default)]
    pub max_group_leverage: Option<String>,
    /// The separately defined derivative limit. Gross open notional
    /// plus resting non-reduce-only orders plus the proposed order, divided
    /// by the verified equity of the Safe's Core margin account, on increases.
    /// Absent = no perp cap; `"no perps"` = perps disallowed; otherwise a
    /// ratio at 2 decimals, at least 1.00. `"none"` is refused here: on every
    /// other optional row it means no limit, and a signed document must not
    /// carry the inverted meaning.
    #[serde(default)]
    pub max_perp_leverage: Option<String>,
    #[serde(default = "crate::policy::mandate::Caps::default_exit_capacity_pct")]
    pub exit_capacity_pct: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainOverlay {
    /// "At most N% of global NAV may sit on this chain": the explicit
    /// per-chain risk statement (chain/bridge risk).
    #[serde(default)]
    pub max_nav_allocation_pct: Option<u8>,
    #[serde(default)]
    pub max_actions_per_hour: Option<u32>,
    #[serde(default)]
    pub max_actions_per_day: Option<u32>,
    /// `None` means INHERIT the global value, never "unlimited".
    #[serde(default)]
    pub allow_debt_positions: Option<bool>,
    #[serde(default)]
    pub denied_position_ids: Option<Vec<String>>,
    #[serde(default)]
    pub max_position_concentration_pct: Option<u8>,
    #[serde(default)]
    pub max_protocol_concentration_pct: Option<u8>,
}

/// Raised when a per-chain document is handed to a loader that would silently
/// drop its caps, or vice versa. Both directions are refusals, but only this
/// one would otherwise fail OPEN.
///
/// The remedy describes the WHOLE conversion on purpose: the schema tag alone
/// converts nothing, because `MandateHeader` does not deny unknown fields, so
/// a per-chain body carrying the tag still governs as per-chain while the
/// owner page cannot render it. It names every table that has to move.
pub const LOOKS_LIKE_G1: &str = "this document declares `[global]`/`[chains]`, which the per-chain mandate schema \
     does not read — loading it here would silently discard every cap it defines and activate an \
     unconstrained mandate. To finish converting it to G1: move the policy under `[global]` \
     (`[global.caps]`, `[global.cadence]`, `[global.review]`, `[global.scope]`), replace \
     `[mandate] machine` with `[mandate] safes = [..]`, and set `[mandate] schema = \"g1\"`. \
     Setting the schema tag on its own is NOT enough — a per-chain body keeps governing with \
     its own caps while the owner page can no longer read it. To stay on the per-chain schema \
     instead, delete the `[global]`/`[chains]` tables.";

/// Cheap pre-parse classification on the raw TOML. Mechanism 3.
///
/// Deliberately not `serde(deny_unknown_fields)` on the legacy `Mandate`: its
/// forward-compatibility depends on ignoring unknown keys.
pub fn looks_like_global(toml_src: &str) -> bool {
    match toml_src.parse::<toml::Value>() {
        Ok(toml::Value::Table(t)) => t.contains_key("global") || t.contains_key("chains"),
        _ => false,
    }
}

/// The refusal for a document that carries the G1 tag and nothing else of G1.
///
/// `schema` on a per-chain body is otherwise ignored: the document governs
/// with its own `[caps]` while the owner page cannot render it. Nothing is
/// loosened; it is refused for legibility, and the message names all three
/// parts of the conversion.
pub const G1_TAG_WITHOUT_TABLES: &str = "this document sets `[mandate] schema = \"g1\"` but its body is still per-chain, and \
     the tag on its own converts nothing: the per-chain loader ignores it, so this document \
     would govern with its own `[caps]` while the owner page — which does read the tag — could \
     not display it at all. Finish the conversion, all three parts: move the policy under \
     `[global]` (`[global.caps]`, `[global.cadence]`, `[global.review]`, `[global.scope]`), \
     replace `[mandate] machine` with `[mandate] safes = [..]`, and keep \
     `[mandate] schema = \"g1\"`. To stay on the per-chain schema instead, delete the `schema` \
     line.";

/// Does the document carry `[mandate] schema = "g1"`?
///
/// One question shared by the classifier and the loader so they cannot drift.
pub fn declares_g1_schema_tag(src: &str) -> bool {
    src.parse::<toml::Value>()
        .ok()
        .and_then(|v| {
            v.get("mandate")
                .and_then(|m| m.get("schema"))
                .and_then(|s| s.as_str())
                .map(|s| s == "g1")
        })
        .unwrap_or(false)
}

/// The perp cap's meaning: `None` = perps disallowed, `Some(ratio)` at 2
/// decimals. Rejects anything that is not "none" or a ratio of at least 1.00.
pub const NO_PERPS: &str = "no perps";
pub fn perp_leverage_cap(
    raw: &str,
) -> std::result::Result<Option<alloy::primitives::U256>, String> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case(NO_PERPS) {
        return Ok(None);
    }
    if raw.eq_ignore_ascii_case(crate::policy::g1_interview::NONE) {
        return Err("is ambiguous on this row: \"none\" means no limit on every other optional row and would read as disallowed here. Use \"no perps\" to disallow perps, or \"no cap\" to leave the row unset.".into());
    }
    let v = Signed::parse_units(raw, 2).map_err(|e| {
        format!("is not \"no perps\" or a ratio (2 decimal places, e.g. \"3\" or \"2.50\"): {e}")
    })?;
    if v < crate::portfolio::exposure::LEVERAGE_ONE {
        return Err("is below 1.00. Perp leverage is gross open notional ÷ verified Core equity, which is 1.00 when the whole account is one unlevered position; a bound under 1.00 would refuse every order. Use \"no perps\" to disallow perps.".into());
    }
    Ok(Some(v))
}

/// The sentence an owner reads before signing when a proposal adds or
/// changes the perp cap; `None` when the perp cap is unchanged.
pub fn perp_consequence_line(
    active: Option<&GlobalMandate>,
    proposed: &GlobalMandate,
) -> Option<String> {
    let before = active.and_then(|a| a.global.caps.max_perp_leverage.clone());
    let after = proposed.global.caps.max_perp_leverage.clone();
    if before == after {
        return None;
    }
    let current = match active {
        Some(a) => {
            let lev = if a.global.caps.max_group_leverage.is_some() {
                "a lending leverage cap"
            } else {
                "no leverage cap"
            };
            let conc = if a.global.caps.max_position_concentration_pct.is_some()
                || a.global.caps.max_protocol_concentration_pct.is_some()
            {
                "a concentration cap"
            } else {
                "no concentration cap"
            };
            let perp = match &before {
                Some(b) => format!(" and a perp leverage cap of {b}"),
                None => String::new(),
            };
            format!(
                "Your current mandate (v{}) sets {lev} and {conc}{perp}.",
                a.mandate.version
            )
        }
        None => "No mandate is active yet.".to_owned(),
    };
    let change = match after.as_deref().map(perp_leverage_cap) {
        None => format!(
            "This proposal (v{}) removes the perpetuals leverage limit: perpetual positions on HyperCore are no longer bounded by a leverage ratio; only the concentration caps, if any, still apply.",
            proposed.mandate.version
        ),
        Some(Ok(Some(_))) => format!(
            "This proposal (v{}) {} a perpetuals leverage limit: your agent may open and resize perpetual positions on HyperCore up to {}× the verified equity of your Safe's Core account, without asking you each time. Orders are refused when Orbit cannot verify Core equity.",
            proposed.mandate.version,
            if before.is_some() { "changes" } else { "adds" },
            after.as_deref().unwrap_or_default()
        ),
        Some(_) => format!(
            "This proposal (v{}) disallows perpetual positions on HyperCore: every opening or increasing order is refused.",
            proposed.mandate.version
        ),
    };
    Some(format!(
        "{current} {change} Nothing else in the mandate changes."
    ))
}

/// "2 hours", "30 minutes" — review windows as an owner reads them.
fn duration_words(s: u64) -> String {
    match s {
        3_600 => "1 hour".into(),
        s if s % 3_600 == 0 => format!("{} hours", s / 3_600),
        s if s % 60 == 0 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    }
}

/// The paragraph an owner reads before signing a FIRST mandate. It
/// summarises the whole document: a first adoption sets every limit at once.
pub fn adoption_summary(m: &GlobalMandate) -> String {
    use crate::policy::mandate::ReviewMode;
    let c = &m.global.caps;
    let review = match &m.global.review {
        Some(r) => match r.mode {
            ReviewMode::ExplicitApproval => {
                // Say what a chat approval means.
                format!(
                    "actions above {} wait for your explicit approval; an approval you give \
                     in chat runs {} later, only inside these limits, and you can still \
                     reject it in chat or on the owner page until then",
                    r.above_per_tx,
                    duration_words(r.window_s)
                )
            }
            ReviewMode::VetoWindow => format!(
                "actions above {} wait {} for you to object",
                r.above_per_tx,
                duration_words(r.window_s)
            ),
            ReviewMode::None => "you chose no review: there is no human checkpoint, and \
                                 your agent acts on its own within these limits"
                .to_owned(),
        },
        None => "no action waits for your review".to_owned(),
    };
    let debt = if m.global.scope.allow_debt_positions {
        "borrowing is allowed"
    } else {
        "borrowing is not allowed"
    };
    let perps = match c.max_perp_leverage.as_deref() {
        None => "perpetual positions have no leverage limit".to_owned(),
        Some(v) if v.trim().eq_ignore_ascii_case(NO_PERPS) => {
            "perpetual positions are not allowed".to_owned()
        }
        Some(v) => format!(
            "perpetual positions may use up to {v}× the verified equity of your trading \
             account, and orders that add risk wait while Orbit cannot verify that equity"
        ),
    };
    let scope = match m.mandate.safes.len() {
        1 => "for your Safe".to_owned(),
        n => format!("for all {n} of your Safes"),
    };
    format!(
        "This is your first mandate (v{}). It sets every limit at once, {scope}: up to {} per \
         action and {} per day (in your accounting currency), at most {} actions an hour and {} \
         a day; {review}; {debt}; {perps}. Exits are never blocked by these limits.",
        m.mandate.version,
        c.per_tx,
        c.daily_deployment,
        m.global.cadence.max_actions_per_hour,
        m.global.cadence.max_actions_per_day,
    )
}

/// The one producer of `consequence_line`. First adoption: the whole
/// document. Revision: the perp sentence when the perp cap moves, claiming
/// "nothing else changes" only when the diff proves it.
pub fn mandate_consequence_line(
    active: Option<&GlobalMandate>,
    proposed: &GlobalMandate,
) -> Option<String> {
    let Some(before) = active else {
        return Some(adoption_summary(proposed));
    };
    let perp = perp_consequence_line(Some(before), proposed)?;
    let others = diff_global(Some(before), proposed)
        .changes
        .iter()
        .filter(|c| c.field != "caps.max_perp_leverage")
        .count();
    if others == 0 {
        return Some(perp);
    }
    let head = perp.trim_end_matches(" Nothing else in the mandate changes.");
    Some(if others == 1 {
        format!("{head} 1 other limit also changes; it is listed under changes.")
    } else {
        format!("{head} {others} other limits also change; each is listed under changes.")
    })
}

/// Completeness is compiled: every signed field is named here, so a new one
/// stops `diff_global` compiling until it has a row.
fn exhaustive_reminder(body: &GlobalBody) {
    let GlobalBody {
        circuit_breaker_enabled: _,
        caps:
            GlobalCaps {
                per_tx: _,
                per_token: _,
                per_target: _,
                per_target_daily: _,
                daily_deployment: _,
                max_position_concentration_pct: _,
                max_protocol_concentration_pct: _,
                max_group_leverage: _,
                max_perp_leverage: _,
                exit_capacity_pct: _,
            },
        cadence:
            crate::policy::mandate::Cadence {
                max_actions_per_hour: _,
                max_actions_per_day: _,
            },
        review,
        scope:
            crate::policy::mandate::Scope {
                allow_debt_positions: _,
                denied_position_ids: _,
            },
        staleness:
            crate::policy::mandate::Staleness {
                l1_after_s: _,
                l2_after_s: _,
                l2_policy: _,
                require_market_data: _,
            },
        circuit_breaker,
        auto_renew: _,
    } = body;
    if let Some(r) = review {
        let crate::policy::mandate::Review {
            mode: _,
            above_per_tx: _,
            above_daily: _,
            window_s: _,
            quiet_hours: _,
            expiry_multiplier: _,
        } = r;
    }
    if let Some(b) = circuit_breaker {
        let crate::policy::bleed::CircuitBreaker {
            bleed_threshold: _,
            window_cooldown_multiple: _,
            max_bleeding_actions: _,
            max_window_loss_bps_of_nav: _,
            retrip_escalation_window_s: _,
        } = b;
    }
}

pub fn parse_global(src: &str) -> Result<GlobalMandate> {
    // The retired debt key is refused on both schemas.
    crate::policy::mandate::refuse_retired_debt_key(src)?;
    let m: GlobalMandate =
        toml::from_str(src).map_err(|e| Error::Config(format!("invalid G1 mandate: {e}")))?;
    Ok(m)
}

/// Which schema a stored document is, decided once so no caller re-derives it.
pub fn is_global_document(src: &str) -> bool {
    looks_like_global(src) || declares_g1_schema_tag(src)
}

// ───────────────────────────── validation ─────────────────────────────

/// An overlay field that would LOOSEN the global value, named.
#[derive(Debug, Clone, PartialEq)]
pub struct Loosening {
    pub chain: String,
    pub field: String,
    pub global: String,
    pub overlay: String,
}

impl Loosening {
    pub fn message(&self) -> String {
        format!(
            "refusing to activate: `[chains.{}] {}` = {} is LOOSER than the global `{}` = {}. \
             A per-chain overlay may only tighten — a chain that could raise its own ceiling \
             turns the global cap into a suggestion, and the owner signed the global value. \
             Lower the overlay to at most the global value, or raise the global value \
             deliberately.",
            self.chain, self.field, self.overlay, self.field, self.global
        )
    }
}

/// Every way an overlay can loosen, checked field by field.
///
/// `None` in an overlay means "inherit", never "unlimited" — so an absent
/// field is always fine. A present field must be `<=` the global one, EXCEPT
/// `allow_debt_positions`, where `false` is the tighter value and turning it
/// `true` under a global `false` is the loosening.
pub fn overlay_loosenings(m: &GlobalMandate) -> Vec<Loosening> {
    let mut out = Vec::new();
    for (chain, o) in &m.chains {
        let mut pct = |field: &str, g: Option<u8>, ov: Option<u8>| {
            if let (Some(g), Some(ov)) = (g, ov)
                && ov > g
            {
                out.push(Loosening {
                    chain: chain.clone(),
                    field: field.into(),
                    global: g.to_string(),
                    overlay: ov.to_string(),
                });
            }
        };
        pct(
            "max_position_concentration_pct",
            m.global.caps.max_position_concentration_pct,
            o.max_position_concentration_pct,
        );
        pct(
            "max_protocol_concentration_pct",
            m.global.caps.max_protocol_concentration_pct,
            o.max_protocol_concentration_pct,
        );
        // A chain allocation cap has no global counterpart to loosen against —
        // it is inherently per-chain — so any value is legal.

        if !m.global.scope.allow_debt_positions && o.allow_debt_positions == Some(true) {
            out.push(Loosening {
                chain: chain.clone(),
                field: "allow_debt_positions".into(),
                global: "false".into(),
                overlay: "true".into(),
            });
        }
        // Shortening a denied list is loosening; extending it is tightening.
        if let Some(ov) = &o.denied_position_ids {
            let dropped: Vec<&String> = m
                .global
                .scope
                .denied_position_ids
                .iter()
                .filter(|g| !ov.contains(g))
                .collect();
            if !dropped.is_empty() {
                out.push(Loosening {
                    chain: chain.clone(),
                    field: "denied_position_ids".into(),
                    global: format!("{} denied", m.global.scope.denied_position_ids.len()),
                    overlay: format!(
                        "drops {}",
                        dropped
                            .iter()
                            .map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
        }
    }
    out
}

/// Full activation-time validation. Absolute caps validate at `GLOBAL_SCALE`
/// (see the module docs) because a global figure belongs to no single safe's
/// accounting token.
pub fn validate_global(m: &GlobalMandate) -> Result<()> {
    if let Some(a) = &m.global.auto_renew {
        validate_auto_renew(a).map_err(|e| Error::Config(format!("global.auto_renew {e}")))?;
    }
    if m.mandate.version < 1 {
        return Err(Error::Config("mandate.version must be >= 1".into()));
    }
    if m.mandate.safes.is_empty() {
        return Err(Error::Config(
            "mandate.safes must name at least one safe — a global mandate governing nothing \
             cannot be activated atomically across a fleet"
                .into(),
        ));
    }
    let mut amounts: Vec<(&str, &str)> = vec![
        ("global.caps.per_tx", &m.global.caps.per_tx),
        (
            "global.caps.daily_deployment",
            &m.global.caps.daily_deployment,
        ),
    ];
    for (t, v) in &m.global.caps.per_token {
        amounts.push((
            Box::leak(format!("global.caps.per_token.{t}").into_boxed_str()),
            v,
        ));
    }
    for (t, v) in &m.global.caps.per_target {
        t.parse::<alloy::primitives::Address>().map_err(|_| {
            Error::Config(format!(
                "global.caps.per_target.{t}: the key must be the recipient's address (0x…, 40 hex)"
            ))
        })?;
        amounts.push((
            Box::leak(format!("global.caps.per_target.{t}").into_boxed_str()),
            v,
        ));
    }
    for (t, v) in &m.global.caps.per_target_daily {
        t.parse::<alloy::primitives::Address>().map_err(|_| {
            Error::Config(format!(
                "global.caps.per_target_daily.{t}: the key must be the recipient's address (0x…, 40 hex)"
            ))
        })?;
        amounts.push((
            Box::leak(format!("global.caps.per_target_daily.{t}").into_boxed_str()),
            v,
        ));
    }
    // Under no review the thresholds are absent; checked below.
    if let Some(r) = m
        .global
        .review
        .as_ref()
        .filter(|r| r.mode != crate::policy::mandate::ReviewMode::None)
    {
        amounts.push(("global.review.above_per_tx", &r.above_per_tx));
        amounts.push(("global.review.above_daily", &r.above_daily));
    }
    for (field, raw) in amounts {
        Signed::parse_units(raw, GLOBAL_SCALE).map_err(|e| {
            Error::Config(format!(
                "refusing to activate: `{field}` = `{raw}` is not a valid amount at the global \
                 basis ({GLOBAL_SCALE} decimals): {e}. Global caps are validated at the canonical \
                 cross-safe scale, not at any one safe's accounting decimals — see \
                 docs/mandate.md."
            ))
        })?;
    }
    if let Some(l) = &m.global.caps.max_group_leverage {
        let v = Signed::parse_units(l, 2).map_err(|e| {
            Error::Config(format!(
                "refusing to activate: `global.caps.max_group_leverage` = `{l}` is not a ratio \
                 (2 decimal places, e.g. \"3\" or \"2.50\"): {e}"
            ))
        })?;
        if v < crate::portfolio::exposure::LEVERAGE_ONE {
            return Err(Error::Config(format!(
                "refusing to activate: `global.caps.max_group_leverage` = `{l}` is below 1.00. \
                 Leverage is gross ÷ net, which is 1.00 for an unlevered deposit — a bound under \
                 1.00 would deny every increase including pure collateral, which is the opposite \
                 of what this cap is for."
            )));
        }
    }
    if let Some(l) = &m.global.caps.max_perp_leverage {
        perp_leverage_cap(l).map_err(|why| {
            Error::Config(format!(
                "refusing to activate: `global.caps.max_perp_leverage` = `{l}` {why}"
            ))
        })?;
    }
    for pct in [
        m.global.caps.max_position_concentration_pct,
        m.global.caps.max_protocol_concentration_pct,
    ]
    .into_iter()
    .flatten()
    {
        if pct == 0 {
            return Err(Error::Config(
                "a concentration cap of 0% denies every increase; leave the field out for \
                 no limit, or set a real percentage"
                    .into(),
            ));
        }
    }
    // The review rail is REQUIRED on every G1 document, stricter than the
    // per-chain schema (which demands it outside WALLED mode): a G1 document
    // governs safes whose operating modes can differ and change after
    // signing, and the projected per-action mandate must pass
    // `validate_mandate`.
    if m.global.review.is_none() {
        return Err(Error::Config(
            "refusing to activate: `[global.review]` is required on a G1 mandate (mode, \
             above_per_tx, above_daily). A global document governs safes on several chains \
             whose operating modes can differ and can change after signing, so the review rail \
             cannot be made conditional on one mode the way the per-chain schema does — and \
             outside WALLED the policy engine is the PRIMARY guardrail, with review the only \
             human checkpoint above the thresholds."
                .into(),
        ));
    }
    // Range and ordering checks the per-chain schema performs on the same
    // shared structs, so `validate_global` is a complete gate. Each mirrors its
    // `validate_mandate` counterpart.
    for (field, pct) in [
        (
            "global.caps.max_position_concentration_pct",
            m.global.caps.max_position_concentration_pct,
        ),
        (
            "global.caps.max_protocol_concentration_pct",
            m.global.caps.max_protocol_concentration_pct,
        ),
    ] {
        if let Some(p) = pct
            && p > 100
        {
            return Err(Error::Config(format!(
                "refusing to activate: `{field}` = {p} must be 1..=100 (it is a percentage of NAV)"
            )));
        }
    }
    if m.global.caps.exit_capacity_pct == 0 || m.global.caps.exit_capacity_pct > 100 {
        return Err(Error::Config(format!(
            "refusing to activate: `global.caps.exit_capacity_pct` = {} must be 1..=100",
            m.global.caps.exit_capacity_pct
        )));
    }
    if m.global.staleness.l1_after_s >= m.global.staleness.l2_after_s {
        return Err(Error::Config(format!(
            "refusing to activate: `global.staleness.l1_after_s` ({}) must be < `l2_after_s` ({}) \
             — otherwise data past the L2 bound reads as fresh",
            m.global.staleness.l1_after_s, m.global.staleness.l2_after_s
        )));
    }
    // A circuit breaker with `max_bleeding_actions = 0` evaluates `Tripped`
    // with zero observations and denies every increase fleet-wide; validate
    // it at activation.
    if let Some(cb) = &m.global.circuit_breaker {
        cb.validate().map_err(|e| {
            Error::Config(format!("refusing to activate: global.circuit_breaker: {e}"))
        })?;
    }
    // Review-rail sanity (presence is required just above). A threshold at or
    // above its hard cap is a DEAD rail — everything reviewable is already
    // refused, so nothing falls between auto-execute and refuse.
    if let Some(r) = &m.global.review
        && r.mode == crate::policy::mandate::ReviewMode::None
    {
        // No review: nothing waits for a person, so thresholds and a review
        // window have nothing to bind; one written anyway is refused.
        if let Some(field) = no_review_leftover(r) {
            return Err(Error::Config(format!(
                "refusing to activate: `global.review.{field}` is set, but the review mode is \
                 `no_review`, so nothing ever waits for your review. Remove it, or choose \
                 `veto_window` or `explicit_approval`."
            )));
        }
    } else if let Some(r) = &m.global.review {
        for (field, v) in [
            ("above_per_tx", &r.above_per_tx),
            ("above_daily", &r.above_daily),
        ] {
            if v.trim().is_empty() {
                return Err(Error::Config(format!(
                    "refusing to activate: `global.review.{field}` is required for `{}` — it is \
                     the amount above which an action waits for you",
                    r.mode.label()
                )));
            }
        }
        let r_tx = Signed::parse_units(&r.above_per_tx, GLOBAL_SCALE).unwrap_or_default();
        let cap_tx = Signed::parse_units(&m.global.caps.per_tx, GLOBAL_SCALE).unwrap_or_default();
        if r_tx >= cap_tx {
            return Err(Error::Config(format!(
                "refusing to activate: `global.review.above_per_tx` ({}) must be strictly below \
                 `global.caps.per_tx` ({}) — at or above the hard cap the review rail can never \
                 trigger",
                r.above_per_tx, m.global.caps.per_tx
            )));
        }
        let r_daily = Signed::parse_units(&r.above_daily, GLOBAL_SCALE).unwrap_or_default();
        let cap_daily =
            Signed::parse_units(&m.global.caps.daily_deployment, GLOBAL_SCALE).unwrap_or_default();
        if r_daily >= cap_daily {
            return Err(Error::Config(format!(
                "refusing to activate: `global.review.above_daily` ({}) must be strictly below \
                 `global.caps.daily_deployment` ({}) — at or above the hard cap the review rail \
                 can never trigger",
                r.above_daily, m.global.caps.daily_deployment
            )));
        }
        if r.window_s == 0 && r.mode == crate::policy::mandate::ReviewMode::VetoWindow {
            return Err(Error::Config(
                "refusing to activate: `global.review.window_s` must be > 0 for veto_window — a \
                 zero window resolves immediately, with no time to object"
                    .into(),
            ));
        }
        if let Some(q) = &r.quiet_hours {
            crate::policy::review::parse_quiet_hours(q).map_err(|e| {
                Error::Config(format!(
                    "refusing to activate: `global.review.quiet_hours` = `{q}` does not parse \
                     (expected \"HH:MM-HH:MM\"): {e}"
                ))
            })?;
        }
    }
    if let Some(l) = overlay_loosenings(m).first() {
        return Err(Error::Config(l.message()));
    }
    Ok(())
}

/// The first review setting that has no meaning under `no_review`.
fn no_review_leftover(r: &crate::policy::mandate::Review) -> Option<&'static str> {
    if !r.above_per_tx.trim().is_empty() {
        Some("above_per_tx")
    } else if !r.above_daily.trim().is_empty() {
        Some("above_daily")
    } else if r.quiet_hours.is_some() {
        Some("quiet_hours")
    } else {
        None
    }
}

/// The effective value of a capped field on one chain: the overlay when it is
/// tighter, otherwise the global. Validation has already refused a looser
/// overlay, so `min` here is belt-and-braces rather than policy.
pub fn effective_pct(global: Option<u8>, overlay: Option<u8>) -> Option<u8> {
    match (global, overlay) {
        (Some(g), Some(o)) => Some(g.min(o)),
        (Some(g), None) => Some(g),
        (None, o) => o,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(extra: &str) -> String {
        format!(
            r#"
[mandate]
schema = "g1"
version = 1
safes = ["mainnet_safe", "base_safe"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20
max_protocol_concentration_pct = 40
{extra}

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
        )
    }

    /// A G1 document without `[global.cadence]` does NOT parse: the field is
    /// required rather than defaulted, so a cap cannot be omitted.
    #[test]
    fn a_g1_document_without_cadence_does_not_parse() {
        let without = doc("").replace(
            "[global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\n",
            "",
        );
        assert!(
            !without.contains("cadence"),
            "the fixture must actually be missing the table — otherwise this test asserts nothing"
        );
        let err = parse_global(&without)
            .expect_err("a G1 document with no cadence must be refused")
            .to_string();
        assert!(
            err.contains("cadence"),
            "the refusal must name the field: {err}"
        );
    }

    #[test]
    fn a_g1_document_parses_and_validates() {
        let m = parse_global(&doc("")).expect("parses");
        assert_eq!(m.mandate.schema, SchemaTag::G1);
        assert_eq!(m.mandate.safes.len(), 2);
        validate_global(&m).expect("valid");
    }

    /// A G1 document handed to the per-chain parser is never read as a
    /// mandate with no caps.
    #[test]
    fn a_g1_document_is_never_readable_as_per_chain() {
        let src = doc("");
        assert!(
            looks_like_global(&src),
            "must be classified as G1 pre-parse"
        );
        assert!(is_global_document(&src));

        // The per-chain struct would drop [global]/[chains] silently, hence
        // the pre-parse check.
        let as_legacy = crate::policy::mandate::parse_mandate(&src);
        assert!(
            as_legacy.is_err(),
            "a G1 document must not yield a usable per-chain mandate, and this one did: {:?}",
            as_legacy.map(|m| m.caps)
        );
    }

    /// A per-chain document that also carries `[global.caps]` but no
    /// `schema = "g1"` is refused: `Mandate` ignores unknown keys, so the
    /// tables would otherwise be dropped and the per-chain caps would govern.
    /// The fixture carries `[review]` so it would be accepted in all four
    /// operating modes.
    #[test]
    fn a_hybrid_document_does_not_silently_drop_the_global_caps() {
        let src = r#"
[mandate]
version = 3
machine = "mainnet_safe"

[caps]
per_tx = "100000"
daily_deployment = "500000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[review]
mode = "explicit_approval"
above_per_tx = "50000"
above_daily = "200000"

[global.caps]
per_tx = "10"
daily_deployment = "50"
"#;
        // Pre-parse, the classifier already knows, and so does
        // `is_global_document`, which picks the renderer on the owner page.
        assert!(
            looks_like_global(src),
            "the classifier must see [global] — if this fails the fixture is wrong, not Orbit"
        );
        assert!(is_global_document(src), "the renderer would call this G1");

        let as_legacy = crate::policy::mandate::parse_mandate(src);
        // Measure which operating modes would let it through: the load path
        // is `parse_mandate` -> `validate_mandate` -> active.
        let activates_in: Vec<&str> = ["OPEN", "FENCED", "WALLED", "UNKNOWN"]
            .into_iter()
            .filter(|mode| {
                as_legacy
                    .as_ref()
                    .is_ok_and(|m| crate::policy::mandate::validate_mandate(m, mode).is_ok())
            })
            .collect();
        // Every number below is read from the document or the parse result,
        // none is a literal.
        let (in_force_tx, in_force_daily) = as_legacy
            .as_ref()
            .map(|m| (m.caps.per_tx.clone(), m.caps.daily_deployment.clone()))
            .unwrap_or_else(|_| ("<refused>".to_string(), "<refused>".to_string()));
        let intended = |field: &str| -> String {
            src.parse::<toml::Value>()
                .ok()
                .and_then(|v| {
                    Some(
                        v.get("global")?
                            .get("caps")?
                            .get(field)?
                            .as_str()?
                            .to_string(),
                    )
                })
                .unwrap_or_else(|| "<unreadable>".to_string())
        };
        let (intended_tx, intended_daily) = (intended("per_tx"), intended("daily_deployment"));
        let loosening = match (in_force_tx.parse::<u128>(), intended_tx.parse::<u128>()) {
            (Ok(f), Ok(i)) if i > 0 => format!("{}x", f / i),
            _ => "an unmeasurable".to_string(),
        };
        assert!(
            as_legacy.is_err(),
            "a document declaring [global] must not load as a per-chain mandate.\n\
             It loaded. The caps now in force are the ones the owner was migrating AWAY from: \
             per_tx={in_force_tx}, daily_deployment={in_force_daily} — the [global.caps] they \
             wrote ({intended_tx} / {intended_daily}) were discarded in silence, a {loosening} \
             loosening of per_tx.\n\
             It passes `validate_mandate` in these operating modes, i.e. it would GOVERN: \
             {activates_in:?}.\n\
             The refusal that should have fired is `policy::global::LOOKS_LIKE_G1`, raised from \
             `parse_mandate`.",
        );

        // Assert the identity of the refusal and that it carries the remedy,
        // not just `is_err()`.
        let err = as_legacy.expect_err("asserted above").to_string();
        assert!(
            err.ends_with(crate::policy::global::LOOKS_LIKE_G1),
            "the document must be refused BY the G1 classifier, not incidentally — \
             the message must be LOOKS_LIKE_G1 itself (after the error type's own prefix): {err}"
        );
        // The refusal describes the WHOLE conversion: the tables that have to
        // move are named, and the insufficiency of the tag alone is stated.
        for required in [
            "[global.caps]",
            "[global.cadence]",
            "schema = \"g1\"",
            "safes = [..]",
            "on its own is NOT enough",
            "delete the `[global]`/`[chains]` tables",
        ] {
            assert!(
                err.contains(required),
                "the remedy no longer says {required:?}, so it no longer describes the whole \
                 conversion: {err}"
            );
        }
    }

    /// Renders each refusal and checks it reads as a sentence (no swallowed
    /// space or baked-in indent).
    #[test]
    fn the_refusal_renders_as_a_sentence_a_person_can_read() {
        // Every migration refusal, not just the first.
        for msg in [
            crate::policy::global::LOOKS_LIKE_G1,
            crate::policy::global::G1_TAG_WITHOUT_TABLES,
        ] {
            let worst = msg
                .split(|c: char| c != ' ')
                .map(str::len)
                .max()
                .unwrap_or(0);
            assert_eq!(
                worst, 1,
                "the message carries baked-in indentation and reads as machine noise \
                 (longest run of spaces = {worst}): {msg:?}"
            );
            assert!(
                !msg.contains(" ,") && !msg.contains(" .") && !msg.contains("  "),
                "a line continuation ate or doubled a space: {msg:?}"
            );
            // Two words fused across a `\` continuation would fail here.
            for word in msg.split_whitespace() {
                let squashed = word
                    .trim_matches(|c: char| !c.is_ascii_alphabetic())
                    .chars()
                    .collect::<Vec<_>>();
                let fused = squashed
                    .windows(3)
                    .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
                assert!(!fused, "two words look fused together: {word:?} in {msg:?}");
            }
        }
    }

    /// A document carrying only the G1 tag (body still per-chain, no
    /// `[global]`/`[chains]`) is refused rather than governing. Runs the
    /// document through the loader, so reachability is tested, not the
    /// constant's wording.
    #[test]
    fn a_document_carrying_only_the_g1_tag_is_refused_rather_than_governing() {
        let tag_only = r#"
[mandate]
schema = "g1"
version = 3
machine = "mainnet_safe"

[caps]
per_tx = "100000"
daily_deployment = "500000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[review]
mode = "explicit_approval"
above_per_tx = "50000"
above_daily = "200000"
"#;
        // The fixture has the tag and no `[global]`/`[chains]`, or the other
        // refusal fires.
        assert!(
            crate::policy::global::declares_g1_schema_tag(tag_only),
            "fixture must carry the tag"
        );
        assert!(
            !looks_like_global(tag_only),
            "fixture must NOT carry the tables, or LOOKS_LIKE_G1 fires and this \
             test is measuring the hybrid again"
        );

        let loaded = crate::policy::mandate::parse_mandate(tag_only);
        let governs_in: Vec<&str> = ["OPEN", "FENCED", "WALLED", "UNKNOWN"]
            .into_iter()
            .filter(|m| {
                loaded
                    .as_ref()
                    .is_ok_and(|p| crate::policy::mandate::validate_mandate(p, m).is_ok())
            })
            .collect();
        let in_force = loaded
            .as_ref()
            .map(|m| m.caps.per_tx.clone())
            .unwrap_or_else(|_| "<refused>".to_string());
        assert!(
            loaded.is_err(),
            "a document carrying the G1 tag on a per-chain body must not load.\n\
             It loaded, with per_tx={in_force} in force, and GOVERNS in {governs_in:?} — \
             while the owner page reads the same bytes as G1 and cannot render them.",
        );

        let err = loaded.expect_err("asserted above").to_string();
        assert!(
            err.ends_with(crate::policy::global::G1_TAG_WITHOUT_TABLES),
            "it must be refused BY the tag check, not incidentally: {err}"
        );
        // All three parts of the conversion are named.
        for part in ["[global.caps]", "safes = [..]", "schema = \"g1\""] {
            assert!(
                err.contains(part),
                "the remedy must name every part of the conversion, and omits {part:?}: {err}"
            );
        }
    }

    /// And the other direction: a per-chain document cannot become G1, because
    /// `schema` is required and every G1 struct denies unknown fields.
    #[test]
    fn a_per_chain_document_is_never_readable_as_g1() {
        let legacy = r#"
[mandate]
version = 3
machine = "mainnet_safe"

[caps]
per_tx = "100"
daily_deployment = "500"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 20
"#;
        assert!(!looks_like_global(legacy));
        assert!(!is_global_document(legacy));
        let err = parse_global(legacy)
            .expect_err("must not parse as G1")
            .to_string();
        assert!(err.contains("schema") || err.contains("global"), "{err}");

        // Even with the tag bolted on, the legacy body is refused rather than
        // half-read: `caps`/`cadence` are unknown at the G1 top level.
        let tagged = legacy.replace("version = 3", "schema = \"g1\"\nversion = 3");
        assert!(
            parse_global(&tagged).is_err(),
            "deny_unknown_fields must catch a legacy body"
        );
    }

    #[test]
    fn the_schema_tag_accepts_only_g1() {
        let bad = doc("").replace(r#"schema = "g1""#, r#"schema = "G1""#);
        assert!(
            parse_global(&bad).is_err(),
            "the tag is exact, not case-folded"
        );
        let bad = doc("").replace(r#"schema = "g1""#, r#"schema = "g2""#);
        assert!(parse_global(&bad).is_err());
    }

    /// `validate_global` performs the range/ordering/breaker checks
    /// `validate_mandate` performs on the same shared structs; each case is
    /// refused with a named field.
    #[test]
    fn validate_global_refuses_what_validate_mandate_would() {
        let refused = |extra: &str, needle: &str| {
            let m = parse_global(&doc(extra)).expect("parses");
            let err = validate_global(&m).expect_err("must refuse").to_string();
            assert!(
                err.contains(needle),
                "expected `{needle}` in refusal, got: {err}"
            );
        };

        // A breaker that trips on zero observations denies every increase.
        refused(
            "\n[global.circuit_breaker]\nmax_bleeding_actions = 0\n",
            "max_bleeding_actions",
        );
        // Staleness ordering: l1 must precede l2, or stale data reads fresh.
        refused(
            "\n[global.staleness]\nl1_after_s = 7200\nl2_after_s = 3600\n",
            "l1_after_s",
        );
        // exit_capacity_pct out of 1..=100 (a bare cap key — `doc`'s `{extra}`
        // is already inside `[global.caps]`).
        refused("exit_capacity_pct = 0\n", "exit_capacity_pct");
        // Concentration above 100% (`doc` already sets 20, so use a standalone).
        let over = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                    [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
                    [global.caps]\nper_tx = \"100\"\ndaily_deployment = \"500\"\n\
                    max_position_concentration_pct = 150\n\
                    [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"50\"\n\
                    above_daily = \"200\"\n";
        let err = validate_global(&parse_global(over).unwrap())
            .expect_err("concentration > 100 refused")
            .to_string();
        assert!(err.contains("max_position_concentration_pct"), "{err}");

        // Dead review rail: threshold at the hard cap.
        let dead = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                    [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
                    [global.caps]\nper_tx = \"100\"\ndaily_deployment = \"500\"\n\
                    [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\n\
                    above_daily = \"200\"\n";
        let err = validate_global(&parse_global(dead).unwrap())
            .expect_err("dead rail refused")
            .to_string();
        assert!(
            err.contains("above_per_tx") && err.contains("strictly below"),
            "{err}"
        );

        // Zero veto window.
        let zero_win = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                        [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
                        [global.caps]\nper_tx = \"100\"\ndaily_deployment = \"500\"\n\
                        [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"50\"\n\
                        above_daily = \"200\"\nwindow_s = 0\n";
        let err = validate_global(&parse_global(zero_win).unwrap())
            .expect_err("zero window refused")
            .to_string();
        assert!(err.contains("window_s"), "{err}");

        // A signed document with an approval window or expiry of 0
        // (explicit_approval), or a re-trip window under 5 s, still loads;
        // only new proposals are refused, in plain words, and health_check
        // advises.
        let refuse = |m: &GlobalMandate| {
            crate::policy::mandate::refuse_unworkable(
                m.global.review.as_ref(),
                m.global.circuit_breaker.as_ref(),
            )
            .map_err(|e| e.to_string())
        };
        let zero_approval =
            parse_global(&zero_win.replace("veto_window", "explicit_approval")).unwrap();
        validate_global(&zero_approval).expect("a signed document still loads");
        let err = refuse(&zero_approval).expect_err("a new proposal is refused");
        assert!(
            err.contains("An approval wait of 0 can't work") && !err.contains("window_s"),
            "{err}"
        );
        let no_expiry = parse_global(
            &zero_win
                .replace("veto_window", "explicit_approval")
                .replace("window_s = 0\n", "window_s = 60\nexpiry_multiplier = 0\n"),
        )
        .unwrap();
        validate_global(&no_expiry).expect("a signed document still loads");
        let err = refuse(&no_expiry).expect_err("a new proposal is refused");
        assert!(
            err.contains("Approval requests that expire at once can't work")
                && !err.contains("expiry_multiplier"),
            "{err}"
        );
        for v in [0, 4] {
            let short = parse_global(&format!(
                "{}window_s = 60\n[global.circuit_breaker]\nretrip_escalation_window_s = {v}\n",
                zero_win.replace("window_s = 0\n", "")
            ))
            .unwrap();
            validate_global(&short).expect("a signed document still loads");
            let err = refuse(&short).expect_err("a new proposal is refused");
            assert_eq!(
                err,
                "The wait after the loss limit trips again is too short. Enter at least 5 seconds.",
                "{v}"
            );
        }

        // Unparseable quiet hours.
        let bad_quiet = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
                         [global.caps]\nper_tx = \"100\"\ndaily_deployment = \"500\"\n\
                         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"50\"\n\
                         above_daily = \"200\"\nquiet_hours = \"not-a-range\"\n";
        let err = validate_global(&parse_global(bad_quiet).unwrap())
            .expect_err("bad quiet hours refused")
            .to_string();
        assert!(err.contains("quiet_hours"), "{err}");

        // And a document that clears all of them still validates.
        validate_global(&parse_global(&doc("")).unwrap()).expect("a clean document validates");
    }

    #[test]
    fn a_loosening_overlay_refuses_activation_by_name() {
        let src = doc("\n[chains.base]\nmax_position_concentration_pct = 35\n");
        let m = parse_global(&src).expect("parses");
        let err = validate_global(&m).expect_err("must refuse").to_string();
        assert!(err.contains("max_position_concentration_pct"), "{err}");
        assert!(err.contains("base"), "{err}");
        assert!(err.contains("35") && err.contains("20"), "{err}");
        assert!(err.contains("may only tighten"), "{err}");
    }

    #[test]
    fn a_tightening_overlay_is_accepted_and_wins() {
        let src = doc("\n[chains.base]\nmax_position_concentration_pct = 5\n");
        let m = parse_global(&src).expect("parses");
        validate_global(&m).expect("tightening is legal");
        assert_eq!(
            effective_pct(Some(20), m.chains["base"].max_position_concentration_pct),
            Some(5)
        );
        // An absent overlay inherits; it never means "unlimited".
        assert_eq!(effective_pct(Some(20), None), Some(20));
    }

    /// Scope loosenings are loosenings too — turning debt back on for one
    /// chain under a global deny, or quietly dropping a denied position.
    #[test]
    fn scope_overlays_cannot_loosen_either() {
        let src = doc(
            "\n[global.scope]\nallow_debt_positions = false\ndenied_position_ids = [\"p1\", \"p2\"]\n\n[chains.base]\nallow_debt_positions = true\n",
        );
        let m = parse_global(&src).unwrap();
        let l = overlay_loosenings(&m);
        assert!(l.iter().any(|x| x.field == "allow_debt_positions"), "{l:?}");

        let src = doc(
            "\n[global.scope]\nallow_debt_positions = false\ndenied_position_ids = [\"p1\", \"p2\"]\n\n[chains.base]\ndenied_position_ids = [\"p1\"]\n",
        );
        let m = parse_global(&src).unwrap();
        let l = overlay_loosenings(&m);
        let d = l
            .iter()
            .find(|x| x.field == "denied_position_ids")
            .expect("dropping a denial loosens");
        assert!(
            d.overlay.contains("p2"),
            "must name what was dropped: {d:?}"
        );

        // Extending the list is tightening.
        let src = doc(
            "\n[global.scope]\ndenied_position_ids = [\"p1\"]\n\n[chains.base]\ndenied_position_ids = [\"p1\", \"p9\"]\n",
        );
        let m = parse_global(&src).unwrap();
        assert!(overlay_loosenings(&m).is_empty());
    }

    /// Absolute caps validate at the CANONICAL global scale, not any safe's.
    /// A figure a 6-decimal safe cannot express is still a valid global cap.
    #[test]
    fn absolute_caps_validate_at_the_global_basis() {
        let m = parse_global(&doc("").replace(r#"per_tx = "100""#, r#"per_tx = "100.0000001""#))
            .expect("parses");
        validate_global(&m).expect("7dp is fine at the 18dp global basis");

        let m = parse_global(&doc("").replace(r#"per_tx = "100""#, r#"per_tx = "1e5""#)).unwrap();
        let err = validate_global(&m).expect_err("junk refused").to_string();
        assert!(err.contains("global.caps.per_tx"), "{err}");
        assert!(err.contains("global basis"), "{err}");
    }

    #[test]
    fn leverage_below_one_is_refused() {
        let m = parse_global(&doc("max_group_leverage = \"0.5\"\n")).unwrap();
        let err = validate_global(&m).expect_err("must refuse").to_string();
        assert!(err.contains("below 1.00"), "{err}");
        // 1.00 and above are fine.
        let m = parse_global(&doc("max_group_leverage = \"1\"\n")).unwrap();
        validate_global(&m).expect("1.00 is the unlevered floor");
        let m = parse_global(&doc("max_group_leverage = \"3\"\n")).unwrap();
        validate_global(&m).expect("3x is fine");
    }

    /// The perp cap is its own field with its own floor; "none" disallows
    /// perps; a document without it parses with no perp cap.
    #[test]
    fn perp_leverage_cap_is_none_or_a_ratio_of_at_least_one() {
        assert!(
            parse_global(&doc(""))
                .unwrap()
                .global
                .caps
                .max_perp_leverage
                .is_none()
        );
        let m = parse_global(&doc("max_perp_leverage = \"none\"\n")).unwrap();
        let why = validate_global(&m).unwrap_err().to_string();
        assert!(
            why.contains("ambiguous") && why.contains("no perps"),
            "{why}"
        );
        for bad in ["0.99", "0", "-1", "abc", "1.005"] {
            let m = parse_global(&doc(&format!("max_perp_leverage = \"{bad}\"\n"))).unwrap();
            let why = validate_global(&m).unwrap_err().to_string();
            assert!(why.contains("global.caps.max_perp_leverage"), "{why}");
            if bad == "0.99" {
                assert!(why.contains("below 1.00"), "{why}");
            }
        }
        for ok in ["1.00", "1", "3", "2.50", "no perps"] {
            let m = parse_global(&doc(&format!("max_perp_leverage = \"{ok}\"\n"))).unwrap();
            validate_global(&m).unwrap();
            assert_eq!(
                m.global.caps.max_perp_leverage.as_deref(),
                Some(ok),
                "stored verbatim"
            );
        }
        assert!(perp_leverage_cap("no perps").unwrap().is_none());
        assert!(perp_leverage_cap("none").is_err());
        assert_eq!(
            perp_leverage_cap("3").unwrap(),
            Some(alloy::primitives::U256::from(300u64))
        );
    }

    #[test]
    fn a_zero_concentration_cap_is_refused_as_a_footgun() {
        let m = parse_global(&doc("").replace(
            "max_position_concentration_pct = 20",
            "max_position_concentration_pct = 0",
        ))
        .unwrap();
        let err = validate_global(&m).expect_err("must refuse").to_string();
        assert!(err.contains("denies every increase"), "{err}");
    }

    #[test]
    fn a_global_mandate_governing_nothing_is_refused() {
        let m = parse_global(
            &doc("").replace(r#"safes = ["mainnet_safe", "base_safe"]"#, "safes = []"),
        )
        .unwrap();
        let err = validate_global(&m).expect_err("must refuse").to_string();
        assert!(err.contains("at least one safe"), "{err}");
    }
}

/// A verified signer must survive the verification.
#[cfg(test)]
mod provenance_tests {
    use super::*;

    fn doc() -> GlobalMandate {
        parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 4\nsafes = [\"a\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"1\"\ndaily_deployment = \"2\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"1\"\nabove_daily = \"2\"\n",
        )
        .unwrap()
    }

    /// A signed document names its signer AND the message that was signed.
    #[test]
    fn a_signed_document_names_who_authorized_it() {
        let mut m = doc();
        m.mandate.activated_by = Some("0xAle".into());
        m.mandate.activation_keccak = Some("0xdead".into());
        let p = m.provenance();
        assert!(p.contains("signed by 0xAle"), "{p}");
        assert!(
            p.contains("0xdead"),
            "the activation message digest makes the claim checkable: {p}"
        );
    }

    /// A hand-placed document keeps the unsigned label.
    #[test]
    fn a_hand_placed_document_is_still_labelled_unsigned() {
        let p = doc().provenance();
        assert!(p.contains("unsigned"), "{p}");
        assert!(p.contains("hand-placed"), "{p}");
        // Half-stamped is not signed either: a signer with no message digest
        // still reads as signed, but a digest with no signer never does.
        let mut half = doc();
        half.mandate.activation_keccak = Some("0xdead".into());
        assert!(half.provenance().contains("unsigned"));
    }

    /// The fields round-trip through the file the registry writes.
    #[test]
    fn provenance_survives_the_document_it_travels_in() {
        let mut m = doc();
        m.mandate.activated_by = Some("0xAle".into());
        m.mandate.activation_keccak = Some("0xdead".into());
        let toml_s = toml::to_string_pretty(&m).unwrap();
        assert!(toml_s.contains("activated_by"), "{toml_s}");
        let back = parse_global(&toml_s).unwrap();
        assert_eq!(back.mandate.activated_by.as_deref(), Some("0xAle"));
        assert_eq!(back.provenance(), m.provenance());
        // An old document with neither field still parses: the fields are additive.
        assert!(parse_global(&toml::to_string_pretty(&doc()).unwrap()).is_ok());
    }

    /// The owner endpoint stamps the signer before it writes.
    #[test]
    fn the_owner_endpoint_stamps_before_activating() {
        const OWNER: &str = include_str!("../owner/mod.rs");
        let prod = OWNER.split("\n#[cfg(test)]").next().unwrap_or(OWNER);
        let stamp = prod
            .find("doc.mandate.activated_by = Some(")
            .expect("the signer must be persisted onto the document");
        let activate = prod
            .find("ctx.mandates.activate_global(&doc)")
            .expect("activation");
        assert!(
            stamp < activate,
            "the stamp must happen BEFORE the write, or the file on disk carries no signer"
        );
        assert!(
            prod.contains("doc.mandate.activation_keccak ="),
            "the activation message digest must be persisted too"
        );
    }
}

/// What a proposed global mandate changes against the active one, each row
/// tagged as loosening, tightening or neither: a higher per-action, daily,
/// concentration, leverage, exit-capacity, cadence or review threshold
/// loosens; a cap going set to unset loosens; the perp cap absent to a value
/// or to "no perps" tightens, "no perps" to a value or any value to absent
/// loosens; a lower review mode, a shorter review window, removed quiet
/// hours, longer staleness thresholds, `require_market_data` true to false,
/// the breaker turned off, `allow_debt_positions` false to true and denied
/// position ids removed loosen; `review.expiry_multiplier` is a change with
/// no direction.
pub fn diff_global(
    before: Option<&GlobalMandate>,
    after: &GlobalMandate,
) -> crate::policy::mandate::MandateDiff {
    use crate::policy::mandate::{FieldChange, MandateDiff};
    let mut changes: Vec<FieldChange> = Vec::new();
    let has_before = before.is_some();
    let mut push = |field: &str, from: Option<String>, to: Option<String>, dir: Option<bool>| {
        // `dir`: Some(true) loosens, Some(false) tightens, None neither.
        if from == to {
            return;
        }
        if !has_before {
            // A first document has no "before": every row is a change, no direction.
            changes.push(FieldChange {
                field: field.into(),
                from: "<none>".into(),
                to: to.unwrap_or_else(|| "<none>".into()),
                loosening: false,
                tightening: false,
            });
            return;
        }
        changes.push(FieldChange {
            field: field.into(),
            from: from.unwrap_or_else(|| "<none>".into()),
            to: to.unwrap_or_else(|| "<none>".into()),
            loosening: dir == Some(true),
            tightening: dir == Some(false),
        });
    };
    let amount = |s: &str| crate::policy::mandate::parse_amount(s, 18).ok();
    // Higher is looser: amounts, percentages, counts, cadence, exit capacity.
    let higher_loosens = |from: Option<f64>, to: Option<f64>| match (from, to) {
        (Some(a), Some(b)) if b > a => Some(true),
        (Some(a), Some(b)) if b < a => Some(false),
        _ => None,
    };
    let unset_loosens = |from: Option<f64>, to: Option<f64>| match (from, to) {
        (Some(_), None) => Some(true),
        (None, Some(_)) => Some(false),
        _ => higher_loosens(from, to),
    };
    let bg = before.map(|b| &b.global);
    let ag = &after.global;
    exhaustive_reminder(ag);
    let amt_f = |v: Option<&String>| {
        v.and_then(|s| amount(s))
            .map(|u| u.to_string().parse::<f64>().unwrap_or(0.0))
    };
    for (field, from, to) in [
        (
            "caps.per_tx",
            bg.map(|g| g.caps.per_tx.clone()),
            Some(ag.caps.per_tx.clone()),
        ),
        (
            "caps.daily_deployment",
            bg.map(|g| g.caps.daily_deployment.clone()),
            Some(ag.caps.daily_deployment.clone()),
        ),
    ] {
        let dir = higher_loosens(amt_f(from.as_ref()), amt_f(to.as_ref()));
        push(field, from, to, dir);
    }
    for (field, from, to) in [
        (
            "caps.max_position_concentration_pct",
            bg.and_then(|g| g.caps.max_position_concentration_pct),
            ag.caps.max_position_concentration_pct,
        ),
        (
            "caps.max_protocol_concentration_pct",
            bg.and_then(|g| g.caps.max_protocol_concentration_pct),
            ag.caps.max_protocol_concentration_pct,
        ),
    ] {
        let dir = unset_loosens(from.map(f64::from), to.map(f64::from));
        push(
            field,
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
    }
    {
        let from = bg.map(|g| g.caps.exit_capacity_pct);
        let to = Some(ag.caps.exit_capacity_pct);
        let dir = higher_loosens(from.map(f64::from), to.map(f64::from));
        push(
            "caps.exit_capacity_pct",
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
    }
    {
        let from = bg.and_then(|g| g.caps.max_group_leverage.clone());
        let to = ag.caps.max_group_leverage.clone();
        let num = |v: Option<&String>| v.and_then(|s| s.parse::<f64>().ok());
        let dir = unset_loosens(num(from.as_ref()), num(to.as_ref()));
        push("caps.max_group_leverage", from, to, dir);
    }
    {
        // Perp cap: absent → value or "no perps" tightens; "no perps" → value
        // or any → absent loosens; value → value follows the number.
        let from = bg.and_then(|g| g.caps.max_perp_leverage.clone());
        let to = ag.caps.max_perp_leverage.clone();
        let no_perps =
            |v: Option<&String>| v.is_some_and(|s| s.trim().eq_ignore_ascii_case("no perps"));
        let num = |v: Option<&String>| v.and_then(|s| s.parse::<f64>().ok());
        let dir = match (from.as_ref(), to.as_ref()) {
            (None, Some(_)) => Some(false),
            (Some(_), None) => Some(true),
            (f, t) if no_perps(f) && !no_perps(t) => Some(true),
            (f, t) if !no_perps(f) && no_perps(t) => Some(false),
            (f, t) => higher_loosens(num(f), num(t)),
        };
        push("caps.max_perp_leverage", from, to, dir);
    }
    for (field, from, to) in [
        (
            "cadence.max_actions_per_hour",
            bg.map(|g| g.cadence.max_actions_per_hour),
            Some(ag.cadence.max_actions_per_hour),
        ),
        (
            "cadence.max_actions_per_day",
            bg.map(|g| g.cadence.max_actions_per_day),
            Some(ag.cadence.max_actions_per_day),
        ),
    ] {
        let dir = higher_loosens(from.map(|v| v as f64), to.map(|v| v as f64));
        push(
            field,
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
    }
    // Review: a lower mode, a shorter window and removed quiet hours loosen;
    // higher thresholds loosen; the expiry multiplier is a change either way.
    let br = bg.and_then(|g| g.review.as_ref());
    let ar = ag.review.as_ref();
    {
        let from = br.map(|r| r.mode.label().to_string());
        let to = ar.map(|r| r.mode.label().to_string());
        let rank = |r: Option<&crate::policy::mandate::Review>| {
            r.map(|r| r.mode.rank() as f64).or(Some(0.0))
        };
        let dir = match (br.map(|r| r.mode.rank()), ar.map(|r| r.mode.rank())) {
            (a, b) if a == b => None,
            _ => rank(br).zip(rank(ar)).map(|(a, b)| b < a),
        };
        push("review.mode", from, to, dir);
    }
    // Under no review nothing waits, so the other review settings have no
    // meaning: when the new document has no review, the mode row is the whole
    // change. A no-review "before" has no settings to list.
    let no_review = |r: Option<&crate::policy::mandate::Review>| {
        r.is_some_and(|r| r.mode == crate::policy::mandate::ReviewMode::None)
    };
    if !no_review(ar) {
        let br = br.filter(|_| !no_review(br));
        for (field, from, to) in [
            (
                "review.above_per_tx",
                br.map(|r| r.above_per_tx.clone()),
                ar.map(|r| r.above_per_tx.clone()),
            ),
            (
                "review.above_daily",
                br.map(|r| r.above_daily.clone()),
                ar.map(|r| r.above_daily.clone()),
            ),
        ] {
            let dir = higher_loosens(amt_f(from.as_ref()), amt_f(to.as_ref()));
            push(field, from, to, dir);
        }
        {
            let from = br.map(|r| r.window_s);
            let to = ar.map(|r| r.window_s);
            let dir = higher_loosens(from.map(|v| v as f64), to.map(|v| v as f64)).map(|l| !l);
            push(
                "review.window_s",
                from.map(|v| v.to_string()),
                to.map(|v| v.to_string()),
                dir,
            );
        }
        {
            let from = br.and_then(|r| r.quiet_hours.clone());
            let to = ar.and_then(|r| r.quiet_hours.clone());
            let dir = match (&from, &to) {
                (Some(_), None) => Some(true),
                (None, Some(_)) => Some(false),
                _ => None,
            };
            push("review.quiet_hours", from, to, dir);
        }
        {
            let from = br.map(|r| r.expiry_multiplier);
            let to = ar.map(|r| r.expiry_multiplier);
            push(
                "review.expiry_multiplier",
                from.map(|v| v.to_string()),
                to.map(|v| v.to_string()),
                None,
            );
        }
    }
    // Staleness: longer thresholds loosen; requiring market data no longer loosens.
    let bs = bg.map(|g| &g.staleness);
    let as_ = &ag.staleness;
    for (field, from, to) in [
        (
            "staleness.l1_after_s",
            bs.map(|s| s.l1_after_s),
            Some(as_.l1_after_s),
        ),
        (
            "staleness.l2_after_s",
            bs.map(|s| s.l2_after_s),
            Some(as_.l2_after_s),
        ),
    ] {
        let dir = higher_loosens(from.map(|v| v as f64), to.map(|v| v as f64));
        push(
            field,
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
    }
    {
        let from = bs.map(|s| s.require_market_data);
        let to = Some(as_.require_market_data);
        let dir = match (from, to) {
            (Some(true), Some(false)) => Some(true),
            (Some(false), Some(true)) => Some(false),
            _ => None,
        };
        push(
            "staleness.require_market_data",
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
    }
    // L2 policy: `hold` and `exit_only` have the same effect, so the row is a
    // change with no direction.
    push(
        "staleness.l2_policy",
        bs.map(|s| s.l2_policy.as_str().to_string()),
        Some(as_.l2_policy.as_str().to_string()),
        None,
    );
    // Circuit breaker: off loosens.
    {
        let enabled = |g: &GlobalBody| g.circuit_breaker_enabled.unwrap_or(true);
        let from = bg.map(enabled);
        let to = Some(enabled(ag));
        let dir = match (from, to) {
            (Some(true), Some(false)) => Some(true),
            (Some(false), Some(true)) => Some(false),
            _ => None,
        };
        push(
            "circuit_breaker_enabled",
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
    }
    // Breaker thresholds. An absent block means the defaults apply, so both
    // sides are read through `unwrap_or_default`. A longer window both
    // catches more and forgives slower: no direction. A longer re-trip window
    // escalates more often: higher TIGHTENS.
    {
        use crate::policy::bleed::CircuitBreaker;
        let before_cb: Option<CircuitBreaker> =
            bg.map(|g| g.circuit_breaker.clone().unwrap_or_default());
        let after_cb: CircuitBreaker = ag.circuit_breaker.clone().unwrap_or_default();
        let rows: [(&str, fn(&CircuitBreaker) -> f64, Option<bool>); 5] = [
            (
                "circuit_breaker.bleed_threshold",
                |b| b.bleed_threshold,
                Some(true),
            ),
            (
                "circuit_breaker.window_cooldown_multiple",
                |b| f64::from(b.window_cooldown_multiple),
                None,
            ),
            (
                "circuit_breaker.max_bleeding_actions",
                |b| f64::from(b.max_bleeding_actions),
                Some(true),
            ),
            (
                "circuit_breaker.max_window_loss_bps_of_nav",
                |b| f64::from(b.max_window_loss_bps_of_nav),
                Some(true),
            ),
            (
                "circuit_breaker.retrip_escalation_window_s",
                |b| b.retrip_escalation_window_s as f64,
                Some(false),
            ),
        ];
        for (field, read, higher_is_looser) in rows {
            let from = before_cb.as_ref().map(read);
            let to = Some(read(&after_cb));
            let dir = higher_is_looser
                .and_then(|looser| higher_loosens(from, to).map(|l| if looser { l } else { !l }));
            push(
                field,
                from.map(|v| v.to_string()),
                to.map(|v| v.to_string()),
                dir,
            );
        }
    }
    // The portfolio-wide scope (chain overlays have their own rows).
    {
        let from = bg.map(|g| g.scope.allow_debt_positions);
        let to = Some(ag.scope.allow_debt_positions);
        let dir = match (from, to) {
            (Some(false), Some(true)) => Some(true),
            (Some(true), Some(false)) => Some(false),
            _ => None,
        };
        push(
            "scope.allow_debt_positions",
            from.map(|v| v.to_string()),
            to.map(|v| v.to_string()),
            dir,
        );
        let from = bg
            .map(|g| g.scope.denied_position_ids.clone())
            .unwrap_or_default();
        let to = ag.scope.denied_position_ids.clone();
        if from != to {
            let removed = from.iter().any(|id| !to.contains(id));
            let added = to.iter().any(|id| !from.contains(id));
            let dir = match (removed, added) {
                (true, false) => Some(true),
                (false, true) => Some(false),
                _ => None,
            };
            push(
                "scope.denied_position_ids",
                Some(from.join(", ")),
                Some(to.join(", ")),
                dir,
            );
        }
    }
    // Per-key money maps. `per_token`: a missing key means no extra cap, so
    // adding a key tightens. `per_target*`: a missing key means the recipient
    // is REFUSED, so adding one loosens. A higher value loosens.
    {
        let map_dir = |from: &BTreeMap<String, String>,
                       to: &BTreeMap<String, String>,
                       absent_refuses: bool|
         -> Option<bool> {
            let (mut loosen, mut tighten) = (false, false);
            for (k, v) in from {
                match to.get(k) {
                    None if absent_refuses => tighten = true,
                    None => loosen = true,
                    Some(w) => match higher_loosens(amt_f(Some(v)), amt_f(Some(w))) {
                        Some(true) => loosen = true,
                        Some(false) => tighten = true,
                        None => {}
                    },
                }
            }
            if to.keys().any(|k| !from.contains_key(k)) {
                if absent_refuses {
                    loosen = true
                } else {
                    tighten = true
                }
            }
            match (loosen, tighten) {
                (true, false) => Some(true),
                (false, true) => Some(false),
                _ => None,
            }
        };
        let render = |m: &BTreeMap<String, String>| {
            (!m.is_empty()).then(|| {
                m.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
        };
        let empty = BTreeMap::new();
        for (field, from, to, absent_refuses) in [
            (
                "caps.per_token",
                bg.map(|g| &g.caps.per_token),
                &ag.caps.per_token,
                false,
            ),
            (
                "caps.per_target",
                bg.map(|g| &g.caps.per_target),
                &ag.caps.per_target,
                true,
            ),
            (
                "caps.per_target_daily",
                bg.map(|g| &g.caps.per_target_daily),
                &ag.caps.per_target_daily,
                true,
            ),
        ] {
            let dir = map_dir(from.unwrap_or(&empty), to, absent_refuses);
            push(field, from.and_then(render), render(to), dir);
        }
    }
    // Which Safes the document governs. Adding one brings it under the caps;
    // removing one releases it. Neither is a loosening of a limit.
    {
        let sorted = |v: &[String]| {
            let mut s = v.to_vec();
            s.sort();
            s.join(", ")
        };
        push(
            "mandate.safes",
            before.map(|b| sorted(&b.mandate.safes)),
            Some(sorted(&after.mandate.safes)),
            None,
        );
    }
    // Renewal consent: granting it loosens; withdrawing it tightens; a higher
    // maximum loosens; a different plan is a change with no direction.
    {
        let price =
            |a: &AutoRenew| Signed::parse_units(&a.max_price_per_period, USDC_DECIMALS).ok();
        let dir = match (bg.map(|g| &g.auto_renew), &ag.auto_renew) {
            (Some(None), Some(_)) => Some(true),
            (Some(Some(_)), None) => Some(false),
            (Some(Some(b)), Some(a)) if b.tier == a.tier => match (price(b), price(a)) {
                (Some(x), Some(y)) if y > x => Some(true),
                (Some(x), Some(y)) if y < x => Some(false),
                _ => None,
            },
            _ => None,
        };
        // No consent on either side is no row at all.
        push(
            "auto_renew",
            bg.and_then(|g| g.auto_renew.as_ref())
                .map(|a| render_auto_renew(&Some(a.clone()))),
            ag.auto_renew
                .as_ref()
                .map(|a| render_auto_renew(&Some(a.clone()))),
            dir,
        );
    }
    // Chain overlays: allowing debt loosens; removing denied ids loosens;
    // higher allocation, cadence and concentration loosen; unset loosens.
    let chains: std::collections::BTreeSet<&String> = before
        .map(|b| b.chains.keys().collect::<std::collections::BTreeSet<_>>())
        .unwrap_or_default()
        .union(&after.chains.keys().collect())
        .copied()
        .collect();
    for chain in chains {
        let bc = before.and_then(|b| b.chains.get(chain));
        let ac = after.chains.get(chain);
        let field = |name: &str| format!("chains.{chain}.{name}");
        for (name, from, to) in [
            (
                "max_nav_allocation_pct",
                bc.and_then(|c| c.max_nav_allocation_pct.map(f64::from)),
                ac.and_then(|c| c.max_nav_allocation_pct.map(f64::from)),
            ),
            (
                "max_actions_per_hour",
                bc.and_then(|c| c.max_actions_per_hour.map(f64::from)),
                ac.and_then(|c| c.max_actions_per_hour.map(f64::from)),
            ),
            (
                "max_actions_per_day",
                bc.and_then(|c| c.max_actions_per_day.map(f64::from)),
                ac.and_then(|c| c.max_actions_per_day.map(f64::from)),
            ),
            (
                "max_position_concentration_pct",
                bc.and_then(|c| c.max_position_concentration_pct.map(f64::from)),
                ac.and_then(|c| c.max_position_concentration_pct.map(f64::from)),
            ),
            (
                "max_protocol_concentration_pct",
                bc.and_then(|c| c.max_protocol_concentration_pct.map(f64::from)),
                ac.and_then(|c| c.max_protocol_concentration_pct.map(f64::from)),
            ),
        ] {
            let dir = unset_loosens(from, to);
            push(
                &field(name),
                from.map(|v| v.to_string()),
                to.map(|v| v.to_string()),
                dir,
            );
        }
        {
            let from = bc.and_then(|c| c.allow_debt_positions);
            let to = ac.and_then(|c| c.allow_debt_positions);
            let dir = match (from, to) {
                (Some(false) | None, Some(true)) => Some(true),
                (Some(true), Some(false) | None) => Some(false),
                _ => None,
            };
            push(
                &field("allow_debt_positions"),
                from.map(|v| v.to_string()),
                to.map(|v| v.to_string()),
                dir,
            );
        }
        {
            let from = bc
                .and_then(|c| c.denied_position_ids.clone())
                .unwrap_or_default();
            let to = ac
                .and_then(|c| c.denied_position_ids.clone())
                .unwrap_or_default();
            if from != to {
                let removed = from.iter().any(|id| !to.contains(id));
                let added = to.iter().any(|id| !from.contains(id));
                let dir = match (removed, added) {
                    (true, false) => Some(true),
                    (false, true) => Some(false),
                    _ => None,
                };
                push(
                    &field("denied_position_ids"),
                    Some(from.join(", ")),
                    Some(to.join(", ")),
                    dir,
                );
            }
        }
    }
    let loosenings = changes
        .iter()
        .filter(|c| c.loosening)
        .map(|c| format!("{}: {} → {}", c.field, c.from, c.to))
        .collect();
    let tightenings = changes
        .iter()
        .filter(|c| c.tightening)
        .map(|c| format!("{}: {} → {}", c.field, c.from, c.to))
        .collect();
    MandateDiff {
        changes,
        loosenings,
        tightenings,
    }
}

#[cfg(test)]
mod diff_global_tests {
    use super::*;

    fn doc(edit: impl FnOnce(&mut GlobalMandate)) -> GlobalMandate {
        let mut m: GlobalMandate = toml::from_str(
            r#"
[mandate]
schema = "g1"
version = 6
safes = ["base-machine"]
[global.caps]
per_tx = "100"
daily_deployment = "1000"
max_position_concentration_pct = 40
max_perp_leverage = "2.00"
[global.cadence]
max_actions_per_hour = 10
max_actions_per_day = 100
[global.review]
mode = "veto_window"
above_per_tx = "50"
above_daily = "500"
window_s = 14400
quiet_hours = "22:00-06:00"
[global.staleness]
l1_after_s = 3600
l2_after_s = 21600
require_market_data = true
[chains.8453]
allow_debt_positions = false
denied_position_ids = ["a"]
"#,
        )
        .expect("fixture parses");
        edit(&mut m);
        m
    }

    fn direction(diff: &crate::policy::mandate::MandateDiff, field: &str) -> Option<bool> {
        let c = diff
            .changes
            .iter()
            .find(|c| c.field == field)
            .unwrap_or_else(|| panic!("{field} not in {diff:?}"));
        if c.loosening {
            Some(true)
        } else if c.tightening {
            Some(false)
        } else {
            None
        }
    }

    /// The pinned directions, one assertion each.
    #[test]
    fn every_pinned_direction_holds() {
        let base = doc(|_| {});
        let cases: Vec<(&str, Box<dyn Fn(&mut GlobalMandate)>, Option<bool>)> = vec![
            (
                "caps.per_tx",
                Box::new(|m| m.global.caps.per_tx = "200".into()),
                Some(true),
            ),
            (
                "caps.daily_deployment",
                Box::new(|m| m.global.caps.daily_deployment = "500".into()),
                Some(false),
            ),
            (
                "caps.max_position_concentration_pct",
                Box::new(|m| m.global.caps.max_position_concentration_pct = None),
                Some(true),
            ),
            (
                "caps.max_perp_leverage",
                Box::new(|m| m.global.caps.max_perp_leverage = None),
                Some(true),
            ),
            (
                "caps.max_perp_leverage",
                Box::new(|m| m.global.caps.max_perp_leverage = Some("no perps".into())),
                Some(false),
            ),
            (
                "caps.max_perp_leverage",
                Box::new(|m| m.global.caps.max_perp_leverage = Some("3.00".into())),
                Some(true),
            ),
            (
                "review.mode",
                Box::new(|m| {
                    m.global.review.as_mut().unwrap().mode =
                        crate::policy::mandate::ReviewMode::None
                }),
                Some(true),
            ),
            (
                "review.window_s",
                Box::new(|m| m.global.review.as_mut().unwrap().window_s = 3600),
                Some(true),
            ),
            (
                "review.quiet_hours",
                Box::new(|m| m.global.review.as_mut().unwrap().quiet_hours = None),
                Some(true),
            ),
            (
                "review.expiry_multiplier",
                Box::new(|m| m.global.review.as_mut().unwrap().expiry_multiplier = 9),
                None,
            ),
            (
                "staleness.l1_after_s",
                Box::new(|m| m.global.staleness.l1_after_s = 7200),
                Some(true),
            ),
            (
                "staleness.require_market_data",
                Box::new(|m| m.global.staleness.require_market_data = false),
                Some(true),
            ),
            (
                "circuit_breaker_enabled",
                Box::new(|m| m.global.circuit_breaker_enabled = Some(false)),
                Some(true),
            ),
            (
                "chains.8453.allow_debt_positions",
                Box::new(|m| m.chains.get_mut("8453").unwrap().allow_debt_positions = Some(true)),
                Some(true),
            ),
            (
                "chains.8453.denied_position_ids",
                Box::new(|m| m.chains.get_mut("8453").unwrap().denied_position_ids = Some(vec![])),
                Some(true),
            ),
        ];
        for (field, edit, expected) in cases {
            let after = doc(edit);
            let diff = diff_global(Some(&base), &after);
            assert_eq!(direction(&diff, field), expected, "{field}");
            assert_eq!(diff.changes.len(), 1, "{field}: {:?}", diff.changes);
        }
        // Absent perp cap → a value tightens.
        let no_cap = doc(|m| m.global.caps.max_perp_leverage = None);
        let capped = doc(|m| m.global.caps.max_perp_leverage = Some("2.00".into()));
        assert_eq!(
            direction(
                &diff_global(Some(&no_cap), &capped),
                "caps.max_perp_leverage"
            ),
            Some(false)
        );
        // No before: rows without direction, and the same document is empty.
        assert!(diff_global(Some(&base), &base).changes.is_empty());
        let first = diff_global(None, &base);
        assert!(
            !first.changes.is_empty()
                && first.loosenings.is_empty()
                && first.tightenings.is_empty()
        );
    }

    /// Every signed body field reaches `changes`: one edit per case, exactly
    /// one row per edit, with the classifier's direction.
    #[test]
    fn every_signed_body_field_reaches_a_row() {
        use crate::policy::bleed::CircuitBreaker;
        use crate::policy::mandate::L2Policy;
        fn breaker(edit: fn(&mut CircuitBreaker)) -> Option<CircuitBreaker> {
            let mut b = CircuitBreaker::default();
            edit(&mut b);
            Some(b)
        }
        let base = doc(|_| {});
        let cases: Vec<(&str, Box<dyn Fn(&mut GlobalMandate)>, Option<bool>)> = vec![
            (
                "staleness.l2_policy",
                Box::new(|m| m.global.staleness.l2_policy = L2Policy::ExitOnly),
                None,
            ),
            (
                "circuit_breaker.bleed_threshold",
                Box::new(|m| m.global.circuit_breaker = breaker(|b| b.bleed_threshold = 0.9)),
                Some(true),
            ),
            (
                "circuit_breaker.window_cooldown_multiple",
                Box::new(|m| {
                    m.global.circuit_breaker = breaker(|b| b.window_cooldown_multiple = 40)
                }),
                None,
            ),
            (
                "circuit_breaker.max_bleeding_actions",
                Box::new(|m| m.global.circuit_breaker = breaker(|b| b.max_bleeding_actions = 9)),
                Some(true),
            ),
            (
                "circuit_breaker.max_window_loss_bps_of_nav",
                Box::new(|m| {
                    m.global.circuit_breaker = breaker(|b| b.max_window_loss_bps_of_nav = 300)
                }),
                Some(true),
            ),
            (
                "circuit_breaker.retrip_escalation_window_s",
                Box::new(|m| {
                    m.global.circuit_breaker = breaker(|b| b.retrip_escalation_window_s = 3_600)
                }),
                Some(true),
            ),
            (
                "scope.allow_debt_positions",
                Box::new(|m| m.global.scope.allow_debt_positions = true),
                Some(true),
            ),
            (
                "scope.denied_position_ids",
                Box::new(|m| m.global.scope.denied_position_ids = vec!["x".into()]),
                Some(false),
            ),
            (
                "caps.per_token",
                Box::new(|m| {
                    m.global.caps.per_token.insert("USDC".into(), "5".into());
                }),
                Some(false),
            ),
            (
                "caps.per_target",
                Box::new(|m| {
                    m.global.caps.per_target.insert("0xabc".into(), "5".into());
                }),
                Some(true),
            ),
            (
                "caps.per_target_daily",
                Box::new(|m| {
                    m.global
                        .caps
                        .per_target_daily
                        .insert("0xabc".into(), "5".into());
                }),
                Some(true),
            ),
            (
                "mandate.safes",
                Box::new(|m| m.mandate.safes.push("hyperevm-machine".into())),
                None,
            ),
        ];
        for (field, edit, expected) in cases {
            let after = doc(edit);
            let diff = diff_global(Some(&base), &after);
            assert_eq!(diff.changes.len(), 1, "{field}: {:?}", diff.changes);
            assert_eq!(direction(&diff, field), expected, "{field}");
        }
    }
}

#[cfg(test)]
mod consequence_tests {
    use super::*;

    fn doc(perp: Option<&str>) -> GlobalMandate {
        let mut m = parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"base-safe\"]\n\
             [global.caps]\nper_tx = \"100\"\ndaily_deployment = \"250\"\n\
             [global.cadence]\nmax_actions_per_hour = 2\nmax_actions_per_day = 10\n\
             [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"100\"\n",
        )
        .unwrap();
        m.global.caps.max_perp_leverage = perp.map(str::to_owned);
        m
    }

    /// What the owner reads on a first adoption summarises the whole document
    /// and states the perp cap it carries.
    #[test]
    fn adoption_line_summarises_and_agrees_with_the_document() {
        let line = mandate_consequence_line(None, &doc(Some("1.00"))).expect("always a line");
        assert!(!line.contains("Nothing else"), "{line}");
        assert!(!line.contains("adds a perpetuals leverage limit"), "{line}");
        assert!(line.contains("first mandate (v1)"), "{line}");
        assert!(
            line.contains("up to 100 per action") && line.contains("250 per day"),
            "{line}"
        );
        assert!(line.contains("explicit approval"), "{line}");
        assert!(
            line.contains("1.00×"),
            "the cap in the line is the document's: {line}"
        );
        assert!(line.contains("Exits are never blocked"), "{line}");
        let none = mandate_consequence_line(None, &doc(None)).unwrap();
        assert!(none.contains("no leverage limit"), "{none}");
        let off = mandate_consequence_line(None, &doc(Some("no perps"))).unwrap();
        assert!(off.contains("are not allowed"), "{off}");
    }

    #[test]
    fn a_revision_says_nothing_else_changes_only_when_true() {
        let before = doc(None);
        let mut perp_only = doc(Some("2.00"));
        perp_only.mandate.version = 2;
        let line = mandate_consequence_line(Some(&before), &perp_only).unwrap();
        assert!(
            line.ends_with("Nothing else in the mandate changes."),
            "{line}"
        );
        let mut more = perp_only.clone();
        more.global.caps.per_tx = "120".into();
        let line = mandate_consequence_line(Some(&before), &more).unwrap();
        assert!(!line.contains("Nothing else"), "{line}");
        assert!(line.contains("1 other limit also changes"), "{line}");
        let mut no_perp_change = before.clone();
        no_perp_change.global.caps.per_tx = "120".into();
        assert!(mandate_consequence_line(Some(&before), &no_perp_change).is_none());
    }

    #[test]
    fn the_below_one_refusal_names_the_accepted_spelling() {
        let err = perp_leverage_cap("0.5").unwrap_err();
        assert!(err.contains("\"no perps\""), "{err}");
        assert!(!err.contains("Use \"none\""), "{err}");
    }
}

#[cfg(test)]
mod auto_renew_tests {
    use super::*;

    #[test]
    fn the_answer_parses_validates_and_round_trips() {
        assert_eq!(parse_auto_renew_answer("none").unwrap(), None);
        let a = parse_auto_renew_answer("Pro up to 20.00").unwrap().unwrap();
        assert_eq!(
            a,
            AutoRenew {
                tier: "pro".into(),
                max_price_per_period: "20.00".into()
            }
        );
        assert_eq!(render_auto_renew(&Some(a.clone())), "pro up to 20.00");
        for bad in [
            "gold up to 5",
            "pro up to 0",
            "pro up to -1",
            "pro 20",
            "pro up to 1.0000001",
        ] {
            assert!(parse_auto_renew_answer(bad).is_err(), "{bad}");
        }
    }

    /// Existing documents keep their bytes, and therefore their hash.
    #[test]
    fn an_absent_consent_adds_nothing_to_the_document() {
        let src = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                   [global.caps]\nper_tx = \"1\"\ndaily_deployment = \"2\"\n\
                   [global.cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n";
        let m = parse_global(src).unwrap();
        assert!(m.global.auto_renew.is_none());
        assert!(!toml::to_string_pretty(&m).unwrap().contains("auto_renew"));
        let mut with = m.clone();
        with.global.auto_renew = Some(AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "20.00".into(),
        });
        let back = parse_global(&toml::to_string_pretty(&with).unwrap()).unwrap();
        assert_eq!(back.global.auto_renew, with.global.auto_renew);
    }

    #[test]
    fn the_consent_row_has_a_direction() {
        let base = parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
             [global.caps]\nper_tx = \"1\"\ndaily_deployment = \"2\"\n\
             [global.cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n",
        )
        .unwrap();
        let mut on = base.clone();
        on.global.auto_renew = Some(AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "20.00".into(),
        });
        let row = |a: &GlobalMandate, b: &GlobalMandate| {
            diff_global(Some(a), b)
                .changes
                .into_iter()
                .find(|c| c.field == "auto_renew")
                .unwrap()
        };
        assert!(row(&base, &on).loosening, "granting consent loosens");
        assert!(row(&on, &base).tightening, "withdrawing it tightens");
        let mut dearer = on.clone();
        dearer
            .global
            .auto_renew
            .as_mut()
            .unwrap()
            .max_price_per_period = "30.00".into();
        assert!(row(&on, &dearer).loosening, "a higher maximum loosens");
    }

    /// No consent on either side shows no row at all.
    #[test]
    fn no_consent_on_either_side_shows_no_row() {
        let base = parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
             [global.caps]\nper_tx = \"1\"\ndaily_deployment = \"2\"\n\
             [global.cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n",
        )
        .unwrap();
        let has = |d: crate::policy::mandate::MandateDiff| {
            d.changes.iter().any(|c| c.field == "auto_renew")
        };
        assert!(
            !has(diff_global(None, &base)),
            "first adoption without consent"
        );
        let mut next = base.clone();
        next.global.caps.per_tx = "2".into();
        assert!(
            !has(diff_global(Some(&base), &next)),
            "revision without consent"
        );
        let mut on = base.clone();
        on.global.auto_renew = Some(AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "20.00".into(),
        });
        assert!(
            has(diff_global(None, &on)),
            "a first document that grants it shows it"
        );
    }
}
