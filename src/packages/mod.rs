//! Marketplace package consumption.
//!
//! A package is a curator-signed manifest (schema v0.3, `schema_version: "3"`)
//! describing curated positions per chain, an optional self-hosted data feed,
//! declared runtime requirements, an optional subscription and recommended
//! mandate. The catalog host (Makina) is UNTRUSTED for content: the curator
//! signature over the JCS-canonical manifest is the trust root, verified the
//! same way as feed payloads (RFC 8785 + EIP-191, see `crate::feed`).
//!
//! Signing convention (mirrors the data feed):
//!   message = "makina-package-manifest/3/manifest\n" + JCS(manifest minus
//!   `verification.manifest_sig`), signed EIP-191 by `curator.pubkey`.

use std::collections::BTreeMap;

use alloy::primitives::{Address, Signature};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub mod action_preview;
pub mod activation_steps;
pub mod async_actions;
pub mod audit;
pub mod audit_sources;
pub mod catalog;
pub mod catalog_busy;
pub mod gas_routes;
/// The small per-key JSON-file-store shape shared by `registry` and
/// `crate::pending_collect::store`; not part of the package surface itself.
pub(crate) mod local_store;
pub mod manifest_tokens;
pub mod provenance;
pub mod registry;
pub mod retired;
pub mod root_provenance;
pub mod transpile_verify;

/// The signing domain: a FROZEN PROTOCOL IDENTIFIER that happens to contain a
/// `3`. It is **not** `schema_version` and must never be made to track it.
///
/// The signed message is `DOMAIN\n<jcs>`, so changing the constant stops every
/// published signature from verifying. Deriving it per manifest from that
/// manifest's own `schema_version` is worse: it reads a publisher-controlled,
/// unverified field out of the document being verified to choose the terms the
/// signature is checked against. A signing domain is a constant the verifier
/// already holds, never a value recovered from the payload. `schema_version` is
/// already inside the signed JCS, so repeating it adds no authenticated
/// information; this number versions the message construction (canonicalization
/// and what is stripped before signing).
pub const DOMAIN_MANIFEST: &str = "makina-package-manifest/3/manifest";
/// Major schema versions we understand. A higher major is refused (fail closed
/// on semantics, open on extensions), same rule as the feed consumer.
/// EXACT MEMBERSHIP, never an ordering comparison: `schema_version` is an
/// opaque string and `"10" < "4"` lexically. Anything not in this set is
/// refused.
///
/// The schema DOCUMENT is named `v0.3`/`v0.4`, while the FIELD carries the bare
/// major (`"3"`, `"4"`).
///
/// Multiple majors are supported because a deprecated catalog version stays
/// resolvable, so older manifests remain reachable indefinitely.
pub const SUPPORTED_MANIFEST_MAJORS: &[&str] = &["3", "4", "5", "6"];

/// Which tier a package belongs to (schema major 4+).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Access {
    #[serde(default)]
    pub min_tier: Option<String>,
}

/// Tiers are an ordered lattice, `free < basic < pro`, and a higher tier
/// INCLUDES every lower one. A package declares exactly one `min_tier`, never
/// a list.
pub const TIERS: &[&str] = &["free", "basic", "pro"];

pub fn tier_rank(tier: &str) -> Option<usize> {
    TIERS.iter().position(|t| *t == tier)
}

/// `rank(user) >= rank(required)`. An unrecognised tier on either side answers
/// `None` rather than `false`: "we do not know this tier" is not "you are not
/// entitled".
pub fn tier_satisfies(user_tier: &str, min_tier: &str) -> Option<bool> {
    Some(tier_rank(user_tier)? >= tier_rank(min_tier)?)
}

/// What a manifest says about who may install it, **resolved against the
/// schema major it was written in**, because the same missing block means
/// different things at different majors.
///
/// Absence is deliberately its own set of variants rather than a `None`:
/// "the field is missing" must never take the same branch as "the field is
/// present and consistent". The major rides INSIDE the declaration so no reader
/// can forget it.
///
/// "We cannot say" is reachable only from states where nobody HAS said. A
/// well-formed legacy free package has said. Deny what is malformed; do not
/// deny what is merely old.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessDeclaration {
    /// `access.min_tier`, the shape from schema major 4 onwards. Read at any
    /// major: a manifest that carries the block has said.
    MinTier(String),
    /// A legacy `subscription` block and no `access`. Readable, deprecated,
    /// and only present on packages that charged.
    LegacySubscription,
    /// Schema 3, no `subscription` block. A statement, not silence: schema 3
    /// has no `access` field, so "free" is expressed by the absence of the block
    /// that charged. The catalog is permanently mixed, so this is not a
    /// transitional variant.
    LegacyFree,
    /// Schema 4, neither block. The major REQUIRES `access`, so this manifest
    /// is malformed and nobody has said what tier it needs.
    UndeclaredAtFour,
    /// Neither block, at a major whose access rules are not decided. Carries
    /// the major as written so the finding can name it.
    UndecidedMajor(String),
}

/// Read a manifest's access declaration through ONE reader, so precedence
/// cannot drift between call sites.
///
/// The two shapes never coexist in one manifest (a published version cannot be
/// regenerated), so `access`-wins is defence in depth; the real discriminator
/// is `schema_version`, which is why the major is consulted here.
pub fn access_declaration(m: &PackageManifest) -> AccessDeclaration {
    if let Some(t) = m
        .access
        .as_ref()
        .and_then(|a| a.min_tier.as_ref())
        .filter(|t| !t.trim().is_empty())
    {
        return AccessDeclaration::MinTier(t.clone());
    }
    if m.subscription.is_some() {
        return AccessDeclaration::LegacySubscription;
    }
    // Exact membership on the major, never an ordering comparison: anything not
    // enumerated is UNDECIDED and must not fall through to a known major's rules.
    match schema_major(m) {
        "3" => AccessDeclaration::LegacyFree,
        "4" | "5" | "6" => AccessDeclaration::UndeclaredAtFour,
        other => AccessDeclaration::UndecidedMajor(other.to_string()),
    }
}

/// The manifest's schema major, as written.
pub fn schema_major(m: &PackageManifest) -> &str {
    m.schema_version.split('.').next().unwrap_or("")
}

/// Does installing this package require a paid entitlement, and therefore a
/// registered feed credential?
///
/// `None` means THE MANIFEST NEVER SAID, which is not `Some(false)`.
/// `min_tier: "free"` answers `Some(false)`; silence stays silence.
///
/// `min_tier` is a BAR THE USER MUST CLEAR (`rank(user) >= rank(min_tier)`), so
/// an absent `access` at schema 4 fails toward MORE access, not less: a `pro`
/// package whose `access` block is lost would read as free. This returns
/// `Option` rather than defaulting so callers cannot miss that the manifest
/// never said. Orbit is not the enforcement point (the curator refuses), so a
/// misread is a bad warning rather than a bypass.
///
/// A schema-3 manifest with no `subscription` block HAS said: it declared
/// itself free in the only vocabulary its major had. The absence rule above
/// applies to schema 4, where `access` is REQUIRED.
///
/// Compare [`tier_satisfies`], which refuses to collapse an unrecognised tier
/// into `false`.
pub fn requires_paid_entitlement(m: &PackageManifest) -> Option<bool> {
    match access_declaration(m) {
        AccessDeclaration::MinTier(t) => Some(t != "free"),
        // The legacy block only ever existed on packages that charged.
        AccessDeclaration::LegacySubscription => Some(true),
        AccessDeclaration::LegacyFree => Some(false),
        AccessDeclaration::UndeclaredAtFour | AccessDeclaration::UndecidedMajor(_) => None,
    }
}

/// The tier to surface to an agent, or `None` when the manifest does not say.
///
/// Never fabricates `"free"` for a silent manifest.
///
/// `LegacyFree` answers `None` here while [`requires_paid_entitlement`] answers
/// `Some(false)`: a schema-3 manifest declares no `min_tier` (the field did not
/// exist at that major) but does say it charges nothing.
pub fn declared_min_tier(m: &PackageManifest) -> Option<String> {
    match access_declaration(m) {
        AccessDeclaration::MinTier(t) => Some(t),
        AccessDeclaration::LegacySubscription
        | AccessDeclaration::LegacyFree
        | AccessDeclaration::UndeclaredAtFour
        | AccessDeclaration::UndecidedMajor(_) => None,
    }
}
// ── manifest wire types (schema v0.3) ───────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageManifest {
    pub schema_version: String,
    /// `<curator>/<package>`, e.g. `dialectic/usd-yield`.
    pub package_id: String,
    pub version: String,
    pub curator: Curator,
    pub metadata: PackageMetadata,
    /// Keyed by decimal chain id string ("8453").
    #[serde(default)]
    pub chains: BTreeMap<String, ChainSection>,
    #[serde(default)]
    pub bridges: Vec<BridgeSection>,
    /// Signed CCTP deployments and explicit directed paths. Requires major 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_configuration: Option<crate::bridges::metadata::BridgeConfiguration>,
    /// Starter Kit: the same two sections for each further module registry.
    /// Read only through [`crate::bridges::selection::select`], which picks the
    /// set a module uses.
    #[serde(
        default,
        skip_serializing_if = "crate::bridges::selection::AdditionalRegistries::is_absent"
    )]
    pub additional_registries: crate::bridges::selection::AdditionalRegistries,
    /// Parsed and stored opaquely; do NOT act on this.
    ///
    /// SUPERSEDED by [`PackageManifest::access`] at schema major 4. Still read
    /// so a mixed catalog resolves: a deprecated version stays reachable, so
    /// older packages keep this shape.
    #[serde(default)]
    pub subscription: Option<serde_json::Value>,
    /// Package access references catalog tiers; it carries no payment terms.
    /// Payment quotes separately verify the catalog signature and curator pin.
    #[serde(default)]
    pub access: Option<Access>,
    #[serde(default)]
    pub recommended_mandate: Option<RecommendedMandate>,
    /// verb → risk direction ("increase" | "decrease" | "neutral") for the
    /// instruction verbs this package's templates emit (the verb is the middle
    /// segment of an instruction's qualified `protocol.verb.TOKEN` name). The
    /// authority on risk direction for governed positions; the compiled-in verb
    /// table is only a deprecated fallback. Order-INDEPENDENT verbs
    /// (place/cancel order pairs, flashloan legs) should be omitted: an omitted
    /// verb falls through to effect inference.
    #[serde(default)]
    pub directions: BTreeMap<String, String>,
    /// Verbs that move value OUT of the Safe (`transfer_to_address`,
    /// `unwrap_and_transfer_native[_fixed]`): top-level, optional, the SAME
    /// bare-verb keyspace as `directions`. An egress is a HARVEST-typed leaf
    /// with no on-chain brake, so policy never reads one as neutral: a listed
    /// verb with no declared direction, or one on which installed packages
    /// disagree, is REFUSED (see `pipeline::harvest_direction`). Every listed
    /// verb carries an explicit non-neutral direction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub egress: Vec<String>,
    /// `instructionKey` → request/collect pairs: verbs that START an exit to be
    /// collected later, and the verb that collects it. Top-level, optional,
    /// inside the signed payload. Each `collect` must be declared `decrease` in
    /// `directions` (`async_actions::validate`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub async_actions: async_actions::AsyncActions,
    /// Signed Relay data for the operator-paid gas route. Gas Top Up only;
    /// optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_routes: Option<gas_routes::GasRoutes>,
    pub verification: Verification,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Curator {
    pub id: String,
    pub pubkey: Address,
    #[serde(default)]
    pub url: Option<String>,
}

/// One declared payment recipient, with enough context to name it in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredReceiver {
    /// Where it came from, for operator-facing text ("tier `pro`").
    pub label: String,
    /// The value exactly as written, `None` when the key is absent entirely.
    /// Kept raw so a message can quote it (`"TBD"` is a real value, not
    /// "missing").
    pub raw: Option<serde_json::Value>,
}

/// Every payment recipient a manifest declares, and which shape declared them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiverDecl {
    pub declared: Vec<DeclaredReceiver>,
    /// Read from the deprecated flat `subscription.receiver`.
    pub from_flat_shape: bool,
}

/// The reader for "who gets paid" in a manifest.
///
/// `subscription.tiers[]` is the signed shape (`{id, amount, receiver,
/// period_s, grace_s, feed_level}`), receiver unique per (package, tier). A
/// FLAT `subscription.receiver` is a deprecated fallback, read only so older
/// signed artifacts stay readable. `tiers[]` wins whenever it is present.
pub fn subscription_receivers(subscription: Option<&serde_json::Value>) -> ReceiverDecl {
    let Some(sub) = subscription else {
        return ReceiverDecl::default();
    };
    if let Some(tiers) = sub.get("tiers").and_then(|t| t.as_array()) {
        return ReceiverDecl {
            declared: tiers
                .iter()
                .enumerate()
                .map(|(i, t)| DeclaredReceiver {
                    label: match t.get("id").and_then(|v| v.as_str()) {
                        Some(id) => format!("tier `{id}`"),
                        // An unnamed tier still needs a distinguishable label.
                        None => format!("tier #{} (no `id`)", i + 1),
                    },
                    raw: t.get("receiver").cloned(),
                })
                .collect(),
            from_flat_shape: false,
        };
    }
    match sub.get("receiver") {
        None => ReceiverDecl::default(),
        Some(v) => ReceiverDecl {
            declared: vec![DeclaredReceiver {
                label: "subscription.receiver".into(),
                raw: Some(v.clone()),
            }],
            from_flat_shape: true,
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageMetadata {
    pub name: String,
    #[serde(default)]
    pub strategy_type: Option<String>,
    #[serde(default)]
    pub asset_universe: Vec<String>,
    #[serde(default)]
    pub chains: Vec<u64>,
    #[serde(default)]
    pub risk_profile: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// The curator's per-VERSION release note, surfaced VERBATIM when a version
    /// change is detected.
    #[serde(default)]
    pub note: Option<String>,
    /// One plain sentence for the owner page; absent on older packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_summary: Option<String>,
    /// The source tree this package was AUTHORED against:
    /// `"<owner>/<repo>@<sha>"`. See [`IntegrationsRef`].
    ///
    /// Absent means the default source at the reader's own reviewed pin. A
    /// package composed against any other source MUST carry it.
    #[serde(default)]
    pub integrations_ref: Option<String>,
    /// Signed, permission-free owner-binding contract. Unknown kinds/fields
    /// refuse; an empty ordinary package does not acquire this capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_template: Option<PermissionTemplate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionTemplate {
    pub kind: PermissionTemplateKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PermissionTemplateKind {
    #[serde(rename = "erc20_allowlist_v1")]
    Erc20AllowlistV1,
    #[serde(rename = "gas_fixed_recipients_v1")]
    GasFixedRecipientsV1,
    #[serde(rename = "hyperliquid_native_perps_v1")]
    HyperliquidNativePerpsV1,
}

/// Narrow semantic gate, shared by signature parsing, composition and Manage.
/// The contract carries no sample position, feed, runtime requirement or config
/// override. The existing fixed transfer composer supplies the entire authority.
pub fn validate_permission_template(manifest: &PackageManifest) -> std::result::Result<(), String> {
    // Protective orders name the package's perp markets, so only the reviewed
    // native-perp template may declare them.
    if manifest
        .chains
        .values()
        .any(|s| s.protective_orders.is_some())
        && !matches!(
            manifest
                .metadata
                .permission_template
                .as_ref()
                .map(|t| &t.kind),
            Some(PermissionTemplateKind::HyperliquidNativePerpsV1)
        )
    {
        return Err(
            "protective_orders are allowed only in the native Hyperliquid perp template".into(),
        );
    }
    if let Some(routes) = &manifest.gas_routes {
        gas_routes::validate(&manifest.package_id, &manifest.curator.id, routes)?;
    }
    // A step's words and bounds are checked wherever a manifest is.
    activation_steps::validate(manifest)?;
    // The `hyperliquid` block is schema 6, and only the native-perp template reads it.
    if manifest.chains.values().any(|s| s.hyperliquid.is_some())
        && (schema_major(manifest) != "6"
            || !matches!(
                manifest
                    .metadata
                    .permission_template
                    .as_ref()
                    .map(|t| &t.kind),
                Some(PermissionTemplateKind::HyperliquidNativePerpsV1)
            ))
    {
        return Err(
            "The hyperliquid block is allowed only in a schema-6 native Hyperliquid perp template"
                .into(),
        );
    }
    if manifest.metadata.permission_template.is_none() {
        return Ok(());
    }
    if matches!(
        manifest
            .metadata
            .permission_template
            .as_ref()
            .map(|t| &t.kind),
        Some(PermissionTemplateKind::GasFixedRecipientsV1)
    ) {
        return validate_gas_recipient_template(manifest);
    }
    if matches!(
        manifest
            .metadata
            .permission_template
            .as_ref()
            .map(|t| &t.kind),
        Some(PermissionTemplateKind::HyperliquidNativePerpsV1)
    ) {
        return validate_native_perp_template(manifest);
    }
    if manifest.package_id != "dialectic/erc20-transfers" {
        return Err("erc20_allowlist_v1 is restricted to dialectic/erc20-transfers".into());
    }
    let source = manifest
        .metadata
        .integrations_ref
        .as_deref()
        .ok_or("Permission template requires an explicit immutable integrations_ref")?;
    let source = IntegrationsRef::parse(source)?;
    if !crate::compose::source_is_allowlisted(&source.source()) {
        return Err("Permission template source is not supported by Orbit".into());
    }
    if crate::bridges::selection::declares_any_lane(manifest)
        || manifest.chains.is_empty()
        || manifest.chains.values().any(|section| {
            !section.positions.is_empty()
                || section.feed.is_some()
                || !section.runtime_requirements.is_empty()
                || !section.config.is_empty()
        })
    {
        return Err("Permission template requires explicit permission-free chain sections: empty positions, no feed, runtime_requirements or config".into());
    }
    if manifest.egress != ["transfer_to_address"]
        || manifest.directions.len() != 1
        || manifest
            .directions
            .get("transfer_to_address")
            .map(String::as_str)
            != Some("increase")
    {
        return Err("Permission template requires only transfer_to_address, declared as increase and egress".into());
    }
    Ok(())
}

/// An explicit signed opt-in is required; existing Gas packages remain a pair
/// of role-bound operations, never an implicit arbitrary-recipient template.
fn validate_gas_recipient_template(manifest: &PackageManifest) -> std::result::Result<(), String> {
    if manifest.package_id != "dialectic/gas-top-up"
        || manifest.chains.is_empty()
        || crate::bridges::selection::declares_any_lane(manifest)
    {
        return Err("gas_fixed_recipients_v1 requires the Gas Top Up package and explicit chains, without bridges".into());
    }
    let source = IntegrationsRef::parse(
        manifest
            .metadata
            .integrations_ref
            .as_deref()
            .ok_or("Gas recipient template requires an immutable source")?,
    )?;
    if !crate::compose::source_is_allowlisted(&source.source()) {
        return Err("Gas recipient template source is unsupported".into());
    }
    use crate::instructions::operational as shape;
    // One package version carries one shape: the two-call action, or the one with a minimum
    // interval between two sends. Never both.
    let Some(action) = [shape::FIXED_ACTION, shape::FIXED_COOLDOWN_ACTION]
        .into_iter()
        .find(|action| {
            manifest.directions == [(action.to_string(), "increase".to_string())].into()
                && manifest.egress == [*action]
        })
    else {
        return Err(
            "Gas recipient template requires only the fixed native increase/egress action".into(),
        );
    };
    let timed = action == shape::FIXED_COOLDOWN_ACTION;
    for (chain, section) in &manifest.chains {
        if section.positions.len() != 2 || section.feed.is_some() || !section.config.is_empty() {
            return Err("Gas recipient template requires the two fixed role prototypes, no feed or config override".into());
        }
        let mut roles = std::collections::BTreeSet::new();
        for p in &section.positions {
            if p.instruction_key != "gas-top-up" {
                return Err("Gas recipient template may contain only gas-top-up prototypes".into());
            }
            if !p.position_tokens.is_empty()
                || p.vars.keys().any(|k| {
                    ![
                        "label",
                        "to",
                        "amount",
                        "wrapped_native_address",
                        "unwrap_forwarder",
                    ]
                    .contains(&k.as_str())
                        && !(timed && shape::COOLDOWN_VARS.contains(&k.as_str()))
                })
            {
                return Err("Gas recipient prototype has unsupported fields".into());
            }
            for key in ["wrapped_native_address", "unwrap_forwarder"] {
                if p.vars
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.parse::<Address>().ok())
                    .is_none_or(|a| a.is_zero())
                {
                    return Err(
                        "Gas recipient prototype requires fixed nonzero wrapper and forwarder"
                            .into(),
                    );
                }
            }
            if p.vars
                .get("amount")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse::<alloy::primitives::U256>().ok())
                .is_none_or(|a| a.is_zero())
            {
                return Err("Gas recipient prototype requires a positive fixed amount".into());
            }
            let to = p
                .vars
                .get("to")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if !["${config.operator_address}", "${config.guardian_address}"].contains(&to)
                || !roles.insert(to)
            {
                return Err(
                    "Gas recipient template requires one operator and one guardian prototype"
                        .into(),
                );
            }
            if timed {
                let chain_id = chain
                    .parse::<u64>()
                    .map_err(|_| "Gas recipient template chain is not a chain id".to_string())?;
                let key = if to == "${config.operator_address}" {
                    shape::COOLDOWN_KEY_OPERATOR
                } else {
                    shape::COOLDOWN_KEY_GUARDIAN
                };
                let interval = shape::check_cooldown_vars(chain_id, key, |k| {
                    p.vars.get(k).and_then(serde_json::Value::as_str)
                })?;
                if interval.is_none() {
                    return Err(format!(
                        "A Gas Top Up with a minimum interval needs all of: {}",
                        shape::COOLDOWN_VARS.join(", ")
                    ));
                }
            }
        }
        let mut a = section.positions[0].vars.clone();
        let mut b = section.positions[1].vars.clone();
        for key in ["to", "amount", "label", "cooldown_key"] {
            a.remove(key);
            b.remove(key);
        }
        if a != b {
            return Err("Gas recipient prototypes must share fixed compiler configuration".into());
        }
    }
    Ok(())
}

/// The first market-binding capability is deliberately native-mainnet only.
/// The reviewed cash actions fund DEX 0 in canonical USDC.
fn validate_native_perp_template(m: &PackageManifest) -> std::result::Result<(), String> {
    if !crate::perp_markets::is_template_package(&m.package_id)
        || m.chains.len() != 1
        || m.chain_section(999).is_none()
        || crate::bridges::selection::declares_any_lane(m)
        || !m
            .metadata
            .integrations_ref
            .as_deref()
            .is_some_and(crate::perp_markets::is_reviewed_source)
    {
        return Err("hyperliquid_native_perps_v1 requires the reviewed Hyperliquid source and only chain 999".into());
    }
    let directions = [
        ("cancel_order", "neutral"),
        ("cancel_order_by_oid", "neutral"),
        ("close_position", "decrease"),
        ("deposit_usdc_for_perp", "increase"),
        ("place_limit_order", "increase"),
        ("transfer_usdc_perp_to_spot", "decrease"),
        ("transfer_usdc_spot_to_perp", "increase"),
        ("withdraw_usdc_to_evm", "decrease"),
    ];
    let reviewed: BTreeMap<String, String> = directions
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    let section = m.chain_section(999).unwrap();
    // The reviewed signer source adds one optional prototype, the
    // operator-signer step, and its one neutral action. Nothing else changes.
    let signer_source = m
        .metadata
        .integrations_ref
        .as_deref()
        .is_some_and(crate::perp_markets::is_signer_step_source);
    let signer = section
        .positions
        .iter()
        .any(|p| p.instruction_key == crate::perp_markets::SIGNER_KEY);
    // The reviewed spot-sale source adds one optional prototype, the sell-only
    // spot sale, and its one `decrease` action. A manifest without it keeps
    // exactly the eight actions.
    let spot_source = m
        .metadata
        .integrations_ref
        .as_deref()
        .is_some_and(crate::perp_markets::is_spot_sale_source);
    let spot = section
        .positions
        .iter()
        .any(|p| p.instruction_key == crate::perp_markets::SPOT_SALE_KEY);
    // The reviewed spot-buy source adds one optional prototype, the bounded
    // HYPE buy, and its one `increase` action.
    let buy_source = m
        .metadata
        .integrations_ref
        .as_deref()
        .is_some_and(crate::perp_markets::is_spot_buy_source);
    let buy = section
        .positions
        .iter()
        .any(|p| p.instruction_key == crate::perp_markets::SPOT_BUY_KEY);
    // Schema 6 reads the signed `hyperliquid` block in place of the fixed
    // market list, and may add one dex-margin prototype per HIP-3 dex.
    let v6 = schema_major(m) == "6";
    let block = section.hyperliquid.as_ref();
    if v6 != block.is_some() {
        return Err("A schema-6 native perp template needs the hyperliquid block".into());
    }
    if let Some(block) = block {
        validate_hyperliquid_block(block, &section.positions)?;
    }
    let margins = section
        .positions
        .iter()
        .filter(|p| p.instruction_key == DEX_MARGIN_KEY)
        .count();
    let margin_source = m
        .metadata
        .integrations_ref
        .as_deref()
        .is_some_and(crate::perp_markets::is_dex_margin_source);
    let mut expected = reviewed.clone();
    if margins > 0 {
        expected.insert(MOVE_TO_DEX_VERB.into(), "neutral".into());
        expected.insert(MOVE_FROM_DEX_VERB.into(), "neutral".into());
    }
    if signer {
        expected.insert(crate::perp_markets::SIGNER_VERB.into(), "neutral".into());
    }
    if spot {
        expected.insert(
            crate::perp_markets::SPOT_SALE_VERB.into(),
            crate::perp_markets::SPOT_SALE_DIRECTION.into(),
        );
    }
    if buy {
        expected.insert(
            crate::perp_markets::SPOT_BUY_VERB.into(),
            crate::perp_markets::SPOT_BUY_DIRECTION.into(),
        );
    }
    if m.directions != expected || !m.egress.is_empty() {
        return Err(
            "Native perp template requires the reviewed eight actions and no extra egress".into(),
        );
    }
    if signer && !signer_source {
        return Err("The signer prototype requires the reviewed signer source".into());
    }
    if spot && !spot_source {
        return Err("The spot-sale prototype requires the reviewed spot-sale source".into());
    }
    if buy && !buy_source {
        return Err("The spot-buy prototype requires the reviewed spot-buy source".into());
    }
    if margins > 0 && !margin_source {
        return Err("The dex-margin prototype requires the reviewed dex-margin source".into());
    }
    let steps_ok = if signer {
        section.activation_steps.len() == 1
            && section
                .activation_steps
                .get(crate::perp_markets::SIGNER_KEY)
                .is_some_and(|s| s.len() == 1 && s[0].verb == crate::perp_markets::SIGNER_VERB)
    } else {
        section.activation_steps.is_empty()
    };
    if !steps_ok {
        return Err("The signer step must be declared exactly for the signer prototype".into());
    }
    let market_count = match block {
        Some(b) => b.markets.len(),
        None => 3,
    };
    if section.feed.is_some()
        || !section.config.is_empty()
        || !section
            .runtime_requirements
            .iter()
            .all(is_reviewed_feed_route)
        || section.positions.len()
            != 1 + market_count
                + margins
                + usize::from(signer)
                + usize::from(spot)
                + usize::from(buy)
    {
        return Err("Native perp template requires the cash and three reviewed market prototypes, without overrides".into());
    }
    if let Some(q) = &section.core_quote {
        validate_core_quote(q)?;
    }
    if let Some(p) = &section.protective_orders {
        validate_protective_orders(p)?;
    }
    let mut markets = std::collections::BTreeSet::new();
    let mut cash = 0;
    let mut spot_markets = 0;
    let mut buy_markets = 0;
    for p in &section.positions {
        if !p.position_tokens.is_empty()
            || !p.tags.is_empty()
            || p.group_id.as_deref().unwrap_or("0") != "0"
            || p.vars
                .get("label")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|s| s.trim().is_empty() || s.contains("${"))
        {
            return Err("Unsupported native perp prototype fields".into());
        }
        match p.instruction_key.as_str() {
            "hyperliquid-cash" if p.vars.len() == 1 => cash += 1,
            crate::perp_markets::SIGNER_KEY if p.vars.len() == 1 => {}
            "hyperliquid-perp" if p.vars.len() == 3 => {
                let asset = p
                    .vars
                    .get("asset")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let scale = p
                    .vars
                    .get("sz_scale_factor")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                // Schema 6: the block (already checked against these positions)
                // is the market list. Before it, the three reviewed markets.
                let listed = match block {
                    Some(b) => b.markets.iter().any(|m| {
                        m.position == p.position_id
                            && m.asset.to_string() == asset
                            && sz_scale_of(m.sz_decimals).map(|s| s.to_string()).as_deref()
                                == Some(scale)
                    }),
                    None => [("0", "1000"), ("1", "10000"), ("159", "1000000")]
                        .contains(&(asset, scale)),
                };
                if !listed || !markets.insert(asset) {
                    return Err("Unexpected or duplicate native perp prototype".into());
                }
            }
            DEX_MARGIN_KEY if p.vars.len() == 2 && block.is_some() => {
                // Its `dex` var is checked against the block above.
            }
            crate::perp_markets::SPOT_SALE_KEY if p.vars.len() == 3 => {
                let var = |k: &str| {
                    p.vars
                        .get(k)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                };
                if !crate::perp_markets::SPOT_SALE_MARKETS
                    .contains(&(var("asset"), var("sz_scale_factor")))
                {
                    return Err("Unexpected native spot-sale prototype".into());
                }
                spot_markets += 1;
            }
            crate::perp_markets::SPOT_BUY_KEY if p.vars.len() == 3 => {
                let var = |k: &str| {
                    p.vars
                        .get(k)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                };
                if !crate::perp_markets::SPOT_BUY_MARKETS
                    .contains(&(var("asset"), var("sz_scale_factor")))
                {
                    return Err("Unexpected native spot-buy prototype".into());
                }
                buy_markets += 1;
            }
            _ => return Err("Only reviewed cash/perp prototypes are allowed".into()),
        }
    }
    if cash != 1
        || markets.len() != market_count
        || market_count == 0
        || spot_markets != usize::from(spot)
        || buy_markets != usize::from(buy)
    {
        return Err("Native perp prototypes are incomplete".into());
    }
    Ok(())
}

/// Selection is explicit: ordinary empty packages do not request binding, and
/// permission-free templates cannot be disguised as position subsets.
pub fn erc20_binding_selected(
    manifest: &PackageManifest,
    chain_id: u64,
    position_ids: Option<&[String]>,
    selection_explicit: bool,
) -> std::result::Result<bool, String> {
    validate_permission_template(manifest)?;
    if manifest.package_id != "dialectic/erc20-transfers" {
        return Ok(false);
    }
    let section = manifest
        .chain_section(chain_id)
        .ok_or("Token Transfers package has no selected-chain section")?;
    if manifest.metadata.permission_template.is_some() {
        if !selection_explicit {
            return Ok(false);
        }
        if position_ids.is_some() {
            return Err(
                "Permission templates require whole-package selection, not position_ids".into(),
            );
        }
        return Ok(true);
    }
    let selected: Vec<_> = section
        .positions
        .iter()
        .filter(|p| position_ids.is_none_or(|ids| ids.contains(&p.position_id)))
        .collect();
    if selected.iter().any(|p| p.instruction_key != "transfer") {
        return Err("Token Transfers package contains an unexpected instruction".into());
    }
    Ok(!selected.is_empty())
}

/// The source tree a package was authored against: `<owner>/<repo>@<sha>`.
///
/// The grammar is enforced because this string ends up in a parser:
///
/// * `<owner>/<repo>`: exactly as GitHub spells them, exactly one `/`.
/// * `@`: literal separator.
/// * `<sha>`: the full 40-hex lowercase commit sha. Never a tag, branch or
///   abbreviation: a ref that can move is not a record of what the author
///   composed against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationsRef {
    pub owner: String,
    pub repo: String,
    pub sha: String,
}

impl IntegrationsRef {
    /// Parse, refusing anything the grammar does not admit and saying which
    /// rule was broken.
    pub fn parse(s: &str) -> std::result::Result<Self, String> {
        let (path, sha) = s.split_once('@').ok_or_else(|| {
            format!("integrations_ref `{s}` has no `@` — the shape is `<owner>/<repo>@<sha>`")
        })?;
        let (owner, repo) = path.split_once('/').ok_or_else(|| {
            format!("integrations_ref `{s}`: `{path}` is not `<owner>/<repo>` (exactly one `/`)")
        })?;
        if owner.is_empty() || repo.is_empty() || repo.contains('/') {
            return Err(format!(
                "integrations_ref `{s}`: `{path}` is not `<owner>/<repo>` (exactly one `/`, \
                 neither side empty)"
            ));
        }
        if sha.len() != 40 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "integrations_ref `{s}`: `{sha}` is not a full 40-character commit sha. A tag, a \
                 branch or an abbreviated sha can move or be ambiguous, and this field exists to \
                 name ONE immutable tree"
            ));
        }
        if sha.chars().any(|c| c.is_ascii_uppercase()) {
            return Err(format!(
                "integrations_ref `{s}`: the sha must be lowercase hex (`{sha}`)"
            ));
        }
        Ok(Self {
            owner: owner.to_string(),
            repo: repo.to_string(),
            sha: sha.to_string(),
        })
    }

    /// `<owner>/<repo>`, for messages and for comparing sources.
    pub fn source(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

impl std::fmt::Display for IntegrationsRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}@{}", self.owner, self.repo, self.sha)
    }
}

/// Can Orbit compose this package from the checkout(s) it holds?
///
/// `None` means yes. `Some(reason)` is the refusal, already worded for a human.
///
/// * **No field**: composed against the default source at the reader's own
///   reviewed pin. Always fine.
/// * **Malformed field**: a manifest defect, not a ref mismatch.
/// * **Same source, different sha**: REF MISMATCH naming both shas.
/// * **Other allowlisted source**: composable; Orbit stages that catalog beside
///   the one it already holds.
/// * **Unallowlisted source**: refused (the reviewed-catalog boundary).
pub fn composable_against(
    manifest: &PackageManifest,
    held_source: &str,
    held_sha: &str,
) -> Option<String> {
    let declared = manifest.metadata.integrations_ref.as_deref()?;
    match IntegrationsRef::parse(declared) {
        Err(e) => Some(e),
        Ok(r) if r.source() == held_source && r.sha == held_sha => None,
        Ok(r) if r.source() == held_source => Some(ref_mismatch(&r, held_source, held_sha)),
        Ok(r) if crate::compose::source_is_allowlisted(&r.source()) => None,
        Ok(r) => Some(format!(
            "integrations source `{}` is not allowlisted — Orbit resolves \
             templates only from {} (reviewed catalogs). An unreviewed source \
             would put unreviewed leaves under an owner signature",
            r.source(),
            crate::compose::ALLOWLISTED_SOURCES.join(" and ")
        )),
    }
}

/// Shared preflight for selection and staging. Each source contributes one
/// immutable revision; distinct allowlisted sources may still be combined.
pub fn composition_sources<'a>(
    manifests: impl IntoIterator<Item = &'a PackageManifest>,
    default_source: &str,
    default_ref: &str,
) -> std::result::Result<BTreeMap<String, String>, String> {
    let mut sources = BTreeMap::from([(default_source.to_string(), default_ref.to_string())]);
    let mut owners = BTreeMap::from([(
        default_source.to_string(),
        "configured composition".to_string(),
    )]);
    for manifest in manifests {
        let Some(raw) = manifest.metadata.integrations_ref.as_deref() else {
            continue;
        };
        let declared = IntegrationsRef::parse(raw)?;
        let source = declared.source();
        let label = format!("{}@{}", manifest.package_id, manifest.version);
        if !crate::compose::source_is_allowlisted(&source) {
            return Err(format!(
                "{label}: integrations source `{source}` is not allowlisted"
            ));
        }
        if let Some(held) = sources.get(&source) {
            if held != &declared.sha {
                return Err(format!(
                    "{label} conflicts with {}: {}. Select packages published at compatible pins or ask the curator for aligned versions. Do not change the global composition pin to accommodate one package without reviewing every retained package.",
                    owners[&source],
                    ref_mismatch(&declared, &source, held),
                ));
            }
        } else {
            sources.insert(source.clone(), declared.sha);
            owners.insert(source, label);
        }
    }
    Ok(sources)
}

/// What Orbit should say when a package names a source tree Orbit is not
/// holding: a REF MISMATCH naming both shas, never "unknown instruction key".
/// An instruction missing because the reader is at a different ref is not a
/// defective package, and the failure must be diagnosable from its own text.
pub fn ref_mismatch(declared: &IntegrationsRef, held_source: &str, held_sha: &str) -> String {
    if declared.source() != held_source {
        return format!(
            "REF MISMATCH: this package was authored against `{}` at {}, and Orbit holds a \
             checkout of `{held_source}` at {held_sha}. Those are different SOURCES, not just \
             different refs — the package's instructions are not missing, they are somewhere \
             Orbit is not looking",
            declared.source(),
            declared.sha
        );
    }
    format!(
        "REF MISMATCH: this package was authored against `{held_source}` at {}, and Orbit \
         holds {held_sha}. The package's instructions are not unknown — they are at a ref \
         Orbit is not checked out to. Re-pin `[compose].integrations_ref` to {} to compose it, or \
         install a package authored against {held_sha}",
        declared.sha, declared.sha
    )
}

/// The oracle-priced EVM contract that HyperCore quote units are valued
/// through, signed in the chain section (not `config`, which the native-perp
/// template requires empty). Optional. Unknown subfields refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreQuoteRef {
    /// The Core token index whose units are the quote (USDC is 0).
    pub core_token: u64,
    /// The EVM contract the module oracle prices for that token.
    pub price_reference: Address,
    /// Core `weiDecimals + evmExtraWeiDecimals`; verified on chain.
    pub evm_decimals: u8,
}

/// The shape check; the facts are verified on chain at read time.
pub fn validate_core_quote(q: &CoreQuoteRef) -> std::result::Result<(), String> {
    // 36 is the decimal bound the Core link reader already enforces.
    if q.price_reference.is_zero() || q.evm_decimals > 36 {
        return Err("core_quote needs a nonzero price reference and at most 36 decimals".into());
    }
    Ok(())
}

/// The one quote reference the installed packages declare for a chain.
/// Two different declarations are a conflict, never a choice.
pub fn declared_core_quote<'a>(
    manifests: impl IntoIterator<Item = &'a PackageManifest>,
    chain_id: u64,
) -> std::result::Result<Option<CoreQuoteRef>, &'static str> {
    let mut found: Option<CoreQuoteRef> = None;
    for m in manifests {
        if let Some(q) = m.chain_section(chain_id).and_then(|s| s.core_quote) {
            match found {
                Some(prev) if prev != q => return Err("core_quote_reference_conflict"),
                _ => found = Some(q),
            }
        }
    }
    Ok(found)
}

/// #111: which side of a position a protective order guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProtectiveKind {
    /// Exchange wire `"sl"`.
    StopLoss,
    /// Exchange wire `"tp"`.
    TakeProfit,
}

impl ProtectiveKind {
    /// The exchange's `tpsl` value, which is also the manifest's `kinds` entry.
    pub fn wire(self) -> &'static str {
        match self {
            Self::StopLoss => "sl",
            Self::TakeProfit => "tp",
        }
    }
}

/// The groupings Orbit knows how to place. `positionTpsl` ties the order to
/// the position; `na` is a standalone trigger. `normalTpsl` (an entry order
/// with attached children) is deliberately absent: it carries an ENTRY.
pub const PROTECTIVE_GROUPINGS: [&str; 2] = ["positionTpsl", "na"];

/// Curator-signed, in the HyperEVM chain section. Orbit adds no number of its
/// own: `market_slippage_bps` is the curator's, and without it a stop is placed
/// at the user's own trigger price. Unknown subfields refuse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectiveOrders {
    /// Non-empty subset of `["tp", "sl"]`.
    pub kinds: Vec<String>,
    /// Must be literally `true`; anything else refuses the manifest.
    pub reduce_only: bool,
    /// One of [`PROTECTIVE_GROUPINGS`].
    pub grouping: String,
    /// The curator's worst-price allowance for a stop that sells at market
    /// once triggered, in basis points of the trigger price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_slippage_bps: Option<u32>,
    /// The curator's allowance for a market this package does not list but the
    /// Safe's root binds under its perp instruction, in basis points of the
    /// trigger price. Same rules as `market_slippage_bps`; without it a stop on
    /// such a market is a limit at the trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlisted_market_slippage_bps: Option<u32>,
}

impl ProtectiveOrders {
    pub fn allows(&self, kind: ProtectiveKind) -> bool {
        self.kinds.iter().any(|k| k == kind.wire())
    }
}

/// The shape check. Bounds are structural (a basis-point allowance of the
/// whole price or more is not a price), never a policy number.
pub fn validate_protective_orders(p: &ProtectiveOrders) -> std::result::Result<(), String> {
    if !p.reduce_only {
        return Err("protective_orders must be reduce_only: true".into());
    }
    if !PROTECTIVE_GROUPINGS.contains(&p.grouping.as_str()) {
        return Err(format!(
            "protective_orders grouping must be one of {}",
            PROTECTIVE_GROUPINGS.join(", ")
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    if p.kinds.is_empty()
        || !p
            .kinds
            .iter()
            .all(|k| (k == "tp" || k == "sl") && seen.insert(k.as_str()))
    {
        return Err("protective_orders kinds must be a non-empty subset of tp, sl".into());
    }
    if p.market_slippage_bps.is_some_and(|b| b == 0 || b >= 10_000) {
        return Err("protective_orders market_slippage_bps must be between 1 and 9999".into());
    }
    if p.unlisted_market_slippage_bps
        .is_some_and(|b| b == 0 || b >= 10_000)
    {
        return Err(
            "protective_orders unlisted_market_slippage_bps must be between 1 and 9999".into(),
        );
    }
    Ok(())
}

/// The one protective-orders declaration the installed packages make for a
/// chain. Two different declarations are a conflict, never a choice (the
/// `declared_core_quote` rule), and a declaration that fails the shape check is
/// never returned.
pub fn declared_protective_orders<'a>(
    manifests: impl IntoIterator<Item = &'a PackageManifest>,
    chain_id: u64,
) -> std::result::Result<Option<ProtectiveOrders>, &'static str> {
    let mut found: Option<ProtectiveOrders> = None;
    for m in manifests {
        if let Some(p) = m
            .chain_section(chain_id)
            .and_then(|s| s.protective_orders.as_ref())
        {
            validate_protective_orders(p).map_err(|_| "protective_orders_invalid")?;
            match &found {
                Some(prev) if prev != p => return Err("protective_orders_conflict"),
                _ => found = Some(p.clone()),
            }
        }
    }
    Ok(found)
}

/// The Hyperliquid asset indexes a package's reviewed perp prototypes cover.
/// Protective orders are offered only on these markets.
pub fn protective_markets(m: &PackageManifest, chain_id: u64) -> Vec<u32> {
    let mut out: Vec<u32> = m
        .chain_section(chain_id)
        .map(|s| {
            s.positions
                .iter()
                .filter(|p| p.instruction_key == "hyperliquid-perp")
                .filter_map(|p| p.vars.get("asset")?.as_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    out.sort_unstable();
    out.dedup();
    out
}

/// The one runtime requirement a native-perp template may carry is the
/// owner-set feed route for its quote reference.
fn is_reviewed_feed_route(r: &RuntimeRequirement) -> bool {
    r.req_type == "feed_route"
        && r.who == "safe_owner"
        && r.check.target.is_none()
        && r.check.fn_sig == "isFeedRouteRegistered(address)"
        && r.set.as_ref().is_some_and(|s| {
            s.target.is_none()
                && s.fn_sig == "setFeedRoute(address,address,uint256,address,uint256)"
        })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChainSection {
    #[serde(default)]
    pub positions: Vec<PackagePosition>,
    #[serde(default)]
    pub feed: Option<FeedBlock>,
    #[serde(default)]
    pub runtime_requirements: Vec<RuntimeRequirement>,
    /// Per-chain infrastructure/protocol addresses this package's instruction
    /// templates reference (`${config.<key>}`: helper contracts, protocol
    /// singletons, lens deployments). The package is the authority for these;
    /// the compiled-in `HELPER_DEFAULTS` seed table is only a deprecated
    /// fallback. Covered by the curator signature like every other field.
    #[serde(default)]
    pub config: BTreeMap<String, String>,
    /// Optional signed Core quote reference (HyperEVM sections).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_quote: Option<CoreQuoteRef>,
    /// The curator's declaration that this package's perp markets take
    /// reduce-only stop-loss/take-profit orders, and how. Optional; older
    /// clients ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protective_orders: Option<ProtectiveOrders>,
    /// The errors the contracts this package's instructions call can revert
    /// with, by Solidity signature, with the curator's plain words
    /// (`{"signature": "…", "description": "…"}`). A failed step is named only
    /// from this list; Orbit keeps none of its own. Optional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<makinax::ext::DeclaredError>,
    /// One-time steps the operator runs once the root is active
    /// (`activation_steps::validate`). Optional.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub activation_steps: activation_steps::ActivationSteps,
    /// Schema 6: the Hyperliquid perp dexes and markets this section's
    /// positions trade (HIP3-DESIGN 2026-12-01 §5). Read in place of any
    /// compiled-in asset list; checked by [`validate_hyperliquid_block`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hyperliquid: Option<HyperliquidBlock>,
}

/// The signed `hyperliquid` block of a schema-6 HyperEVM section. Orbit names
/// no dex, market, encoder or selector in code; this block is the authority,
/// and market metadata is still verified against Hyperliquid's `meta` at
/// selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperliquidBlock {
    pub dexes: Vec<HyperliquidDex>,
    pub markets: Vec<HyperliquidMarket>,
}

/// One perp dex. `dex` is Hyperliquid's perp dex index (0 is the default dex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperliquidDex {
    pub dex: u32,
    /// Informational only. Orbit never keys on it.
    pub name: String,
    /// The Core token margining this dex. Only 0 (USDC) is accepted.
    pub collateral_token: u32,
    /// The `hyperliquid-dex-margin` position moving USDC to and from this dex.
    /// Required for every dex >= 1; never on dex 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_position: Option<String>,
}

/// One perp market, bound to the `hyperliquid-perp` position that pins it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperliquidMarket {
    pub position: String,
    pub dex: u32,
    pub asset: u32,
    /// Informational only. Orbit never keys on it.
    pub name: String,
    pub sz_decimals: u8,
    /// `false`: Hyperliquid limits this market to isolated margin. Orbit
    /// refuses orders on it and never switches margin mode by itself.
    pub cross: bool,
}

/// The instruction key of a dex-margin position (one per HIP-3 dex).
pub const DEX_MARGIN_KEY: &str = "hyperliquid-dex-margin";
/// The dex-margin verbs: default dex to the HIP-3 dex, and back.
pub const MOVE_TO_DEX_VERB: &str = "move_usdc_to_dex";
pub const MOVE_FROM_DEX_VERB: &str = "move_usdc_from_dex";

/// The asset id range of perp dex `dex`: `index` for dex 0, and
/// `100000 + dex * 10000 + index` (index below 10000) for a HIP-3 dex.
pub fn dex_asset_range(dex: u32) -> Option<std::ops::Range<u64>> {
    if dex == 0 {
        return Some(0..10_000);
    }
    let base = 100_000u64.checked_add(u64::from(dex).checked_mul(10_000)?)?;
    // A HIP-3 asset id is a uint32 on the wire.
    let end = base + 10_000;
    (end <= u64::from(u32::MAX)).then_some(base..end)
}

/// The perp dex an asset id belongs to, by the asset-id encoding alone:
/// `Some(0)` for a default-dex perp (below 10000), `Some(dex)` for
/// `100000 + dex * 10000 + index` with dex >= 1, and `None` for everything
/// else: spot (`10000..100000`) and `100000..110000`, which would read as dex 0
/// but is no valid id (dex 0 is never addressed in the HIP-3 form).
pub fn dex_of_asset(asset: u32) -> Option<u32> {
    match asset {
        0..10_000 => Some(0),
        10_000..110_000 => None,
        a => {
            let dex = (a - 100_000) / 10_000;
            dex_asset_range(dex)
                .is_some_and(|r| r.contains(&u64::from(a)))
                .then_some(dex)
        }
    }
}

/// `10^(8 - sz_decimals)`, the size scale a market's position pins.
pub fn sz_scale_of(sz_decimals: u8) -> Option<u64> {
    10u64.checked_pow(u32::from(8u8.checked_sub(sz_decimals)?))
}

impl HyperliquidBlock {
    /// The declared dex indices.
    pub fn dex_indices(&self) -> std::collections::BTreeSet<u32> {
        self.dexes.iter().map(|d| d.dex).collect()
    }
    /// Is `dex` declared?
    pub fn declares_dex(&self, dex: u32) -> bool {
        self.dexes.iter().any(|d| d.dex == dex)
    }
    /// The declared market with this asset id.
    pub fn market(&self, asset: u32) -> Option<&HyperliquidMarket> {
        self.markets.iter().find(|m| m.asset == asset)
    }
    /// The dex whose `margin_position` is `position`.
    pub fn margin_dex(&self, position: &str) -> Option<u32> {
        self.dexes
            .iter()
            .find(|d| d.margin_position.as_deref() == Some(position))
            .map(|d| d.dex)
    }
}

/// Every §5 rule of the `hyperliquid` block, against the section's positions:
/// - a dex 0 entry is required; no duplicate dex, asset or position;
/// - `collateral_token` is 0 (USDC);
/// - `margin_position` is required for every dex >= 1, never on dex 0, and names a
///   `hyperliquid-dex-margin` position of this section whose `dex` var is that dex;
/// - every market's dex is declared, and its asset lies in that dex's asset range;
/// - every market names a `hyperliquid-perp` position of this section whose pinned `asset`
///   equals the market's asset and whose `sz_scale_factor` is `10^(8 - sz_decimals)`;
/// - `name` is never read.
pub fn validate_hyperliquid_block(
    block: &HyperliquidBlock,
    positions: &[PackagePosition],
) -> std::result::Result<(), String> {
    let var = |p: &PackagePosition, k: &str| -> Option<String> {
        p.vars
            .get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    fn one<'p>(
        positions: &'p [PackagePosition],
        id: &str,
    ) -> std::result::Result<&'p PackagePosition, String> {
        let found: Vec<_> = positions.iter().filter(|p| p.position_id == id).collect();
        match found.as_slice() {
            [p] => Ok(*p),
            _ => Err(format!(
                "The hyperliquid block names position {id}, which is not exactly one position of this section"
            )),
        }
    }
    let position = |id: &str| one(positions, id);
    if block.dexes.is_empty() || !block.dexes.iter().any(|d| d.dex == 0) {
        return Err("The hyperliquid block needs a dex 0 entry".into());
    }
    let mut dexes = std::collections::BTreeSet::new();
    let mut margin_positions = std::collections::BTreeSet::new();
    for d in &block.dexes {
        if !dexes.insert(d.dex) {
            return Err(format!(
                "The hyperliquid block declares dex {} twice",
                d.dex
            ));
        }
        if d.collateral_token != 0 {
            return Err(format!(
                "Dex {} is margined in Core token {}; only USDC (token 0) is supported",
                d.dex, d.collateral_token
            ));
        }
        if dex_asset_range(d.dex).is_none() {
            return Err(format!("Dex {} is out of range", d.dex));
        }
        match (d.dex, d.margin_position.as_deref()) {
            (0, None) => {}
            (0, Some(_)) => {
                return Err("Dex 0 takes no margin_position".into());
            }
            (_, None) => {
                return Err(format!("Dex {} needs a margin_position", d.dex));
            }
            (dex, Some(id)) => {
                if !margin_positions.insert(id) {
                    return Err(format!("Margin position {id} is named twice"));
                }
                let p = position(id)?;
                if p.instruction_key != DEX_MARGIN_KEY
                    || var(p, "dex").as_deref() != Some(dex.to_string().as_str())
                {
                    return Err(format!(
                        "Margin position {id} is not the {DEX_MARGIN_KEY} position of dex {dex}"
                    ));
                }
            }
        }
    }
    // Every dex-margin position is some dex's margin position.
    for p in positions
        .iter()
        .filter(|p| p.instruction_key == DEX_MARGIN_KEY)
    {
        if !margin_positions.contains(p.position_id.as_str()) {
            return Err(format!(
                "Position {} is a dex-margin position no dex declares",
                p.position_id
            ));
        }
    }
    let mut assets = std::collections::BTreeSet::new();
    let mut market_positions = std::collections::BTreeSet::new();
    for m in &block.markets {
        if !dexes.contains(&m.dex) {
            return Err(format!(
                "Market {} is on dex {}, which the block does not declare",
                m.asset, m.dex
            ));
        }
        if !dex_asset_range(m.dex).is_some_and(|r| r.contains(&u64::from(m.asset))) {
            return Err(format!(
                "Market asset {} is not an asset id of dex {}",
                m.asset, m.dex
            ));
        }
        if !assets.insert(m.asset) {
            return Err(format!("Market asset {} is declared twice", m.asset));
        }
        if !market_positions.insert(m.position.as_str())
            || margin_positions.contains(m.position.as_str())
        {
            return Err(format!("Position {} is named twice", m.position));
        }
        let scale = sz_scale_of(m.sz_decimals)
            .filter(|_| m.sz_decimals <= 6)
            .ok_or_else(|| format!("Market {} has unsupported size decimals", m.asset))?;
        let p = position(&m.position)?;
        if p.instruction_key != "hyperliquid-perp"
            || var(p, "asset").as_deref() != Some(m.asset.to_string().as_str())
            || var(p, "sz_scale_factor").as_deref() != Some(scale.to_string().as_str())
        {
            return Err(format!(
                "Position {} does not pin market {} at scale {scale}",
                m.position, m.asset
            ));
        }
    }
    // Every market position is in the block.
    for p in positions
        .iter()
        .filter(|p| p.instruction_key == "hyperliquid-perp")
    {
        if !market_positions.contains(p.position_id.as_str()) {
            return Err(format!(
                "Market position {} is missing from the hyperliquid block",
                p.position_id
            ));
        }
    }
    Ok(())
}

/// The one `hyperliquid` block the installed packages declare for `chain_id`,
/// from reviewed native-perp templates only. Two packages declaring
/// different blocks conflict and refuse; none declares `None`.
pub fn declared_hyperliquid<'a>(
    manifests: impl IntoIterator<Item = &'a PackageManifest>,
    chain_id: u64,
) -> std::result::Result<Option<HyperliquidBlock>, &'static str> {
    let mut found: Option<HyperliquidBlock> = None;
    for m in manifests {
        let Some(b) = m
            .chain_section(chain_id)
            .and_then(|s| s.hyperliquid.as_ref())
        else {
            continue;
        };
        if validate_permission_template(m).is_err() {
            continue;
        }
        match &found {
            Some(prev) if prev != b => return Err("hyperliquid_block_conflict"),
            _ => found = Some(b.clone()),
        }
    }
    Ok(found)
}

/// The errors declared, for `chain_id`, by the packages that govern a
/// position (`governors`), in package order.
///
/// - A `contracts` entry written `${config.<key>}` resolves through the same
///   chain section's `config`; one that does not resolve is dropped, and a
///   declaration whose every entry is dropped is dropped whole (never
///   widened to chain-wide).
/// - The same signature and scope declared twice is kept once. When the
///   descriptions disagree, neither is shown: the bare name is.
/// - Only from installs whose stored curator-signed manifest verifies again
///   against the pinned key (`trusted`), read from those bytes. Any other
///   install declares nothing.
pub fn declared_errors(
    installed: &[registry::InstalledPackage],
    trusted: &BTreeMap<String, alloy::primitives::Address>,
    governors: &[provenance::PackageRef],
    chain_id: u64,
) -> Vec<makinax::ext::DeclaredError> {
    let mut out: Vec<makinax::ext::DeclaredError> = Vec::new();
    let governing: Vec<&registry::InstalledPackage> = installed
        .iter()
        .filter(|p| governors.iter().any(|g| g.package_id == p.package_id))
        .collect();
    for manifest in registry::PinnedInstalls::of(governing, trusted).manifests {
        let Some(section) = manifest.chain_section(chain_id) else {
            continue;
        };
        for e in &section.errors {
            let mut e = e.clone();
            if !e.contracts.is_empty() {
                let mut resolved: Vec<String> = e
                    .contracts
                    .iter()
                    .filter_map(|c| resolve_contract(c, &section.config))
                    .collect();
                resolved.sort();
                resolved.dedup();
                if resolved.is_empty() {
                    continue;
                }
                e.contracts = resolved;
            }
            match out
                .iter_mut()
                .find(|o| o.signature == e.signature && o.contracts == e.contracts)
            {
                Some(o) if o.description != e.description => o.description = None,
                Some(_) => {}
                None => out.push(e),
            }
        }
    }
    out
}

/// A declared contract: an address, or `${config.<key>}` naming one in the
/// chain section's `config`. Lowercased; `None` when it is neither.
fn resolve_contract(raw: &str, config: &BTreeMap<String, String>) -> Option<String> {
    let raw = raw.trim();
    let value = match raw
        .strip_prefix("${config.")
        .and_then(|k| k.strip_suffix('}'))
    {
        Some(key) => config.get(key)?.trim(),
        None => raw,
    };
    value
        .parse::<alloy::primitives::Address>()
        .ok()
        .map(|a| a.to_string().to_ascii_lowercase())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackagePosition {
    #[serde(rename = "instructionKey")]
    pub instruction_key: String,
    #[serde(rename = "positionId")]
    pub position_id: String,
    #[serde(rename = "groupId", default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "positionTokens", default)]
    pub position_tokens: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// The curator DECLARES its on-chain venue verifier (e.g. "erc4626"). Absent
    /// ⇒ the audit reports `unverified`; an unknown name ⇒ `unverified` naming
    /// it, never a hard fail.
    #[serde(default)]
    pub verifier: Option<String>,
    /// The position's asset class, one of `usd`, `eth`, `btc`, `stock`, `tool`
    /// (copied by dpkg, never inferred). Style composes by it; an absent or
    /// unknown value is composed for every style, and an unknown one is named
    /// in the compose summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<String>,
    /// `"none"`: the curator's feed does not cover this position, by design.
    /// The only accepted value ([`MARKET_DATA_NONE`]); any other is refused at
    /// verification. Signed with the manifest, never composed: it does not
    /// reach the transpiler or the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_data: Option<String>,
}

/// The one accepted value of a position's `market_data`.
pub const MARKET_DATA_NONE: &str = "none";

impl PackagePosition {
    /// The manifest declares that the curator's feed does not cover this
    /// position: the feed's silence about it is not a caution.
    pub fn declares_no_market_data(&self) -> bool {
        self.market_data.as_deref() == Some(MARKET_DATA_NONE)
    }
}

/// Every position's `market_data` is absent or `"none"`.
fn validate_market_data(manifest: &PackageManifest) -> std::result::Result<(), String> {
    for (chain, section) in &manifest.chains {
        for p in &section.positions {
            if let Some(value) = &p.market_data
                && value != MARKET_DATA_NONE
            {
                return Err(format!(
                    "position {} on chain {chain} has market_data {value:?}, and the only value \
                     Orbit accepts is \"{MARKET_DATA_NONE}\"",
                    p.position_id
                ));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedBlock {
    /// "full" | "prices".
    pub kind: String,
    pub endpoint: String,
    pub signer_pubkey: Address,
    #[serde(default)]
    pub poll: Option<FeedPoll>,
    /// For `kind:"prices"` (content-lean packages): the token list served.
    #[serde(default)]
    pub tokens: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FeedPoll {
    #[serde(default)]
    pub severity_s: Option<u64>,
    #[serde(default)]
    pub feed_s: Option<u64>,
    #[serde(default)]
    pub max_age_s: Option<u64>,
}

/// Self-describing runtime module requirement: a generic on-chain `check`
/// (eth_call + expectation) and the exact `set` call that fixes it, plus who
/// can run the fix (`safe_owner` | `makina` | `provider` | `curator`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeRequirement {
    #[serde(rename = "type")]
    pub req_type: String,
    pub who: String,
    pub check: ReqCall,
    #[serde(default)]
    pub set: Option<ReqCall>,
    #[serde(default)]
    pub description: Option<String>,
    /// A curator-SUGGESTED value the OWNER ratifies by signing the batch.
    /// Present on `bridge_loss_cap`; Orbit invents no values.
    #[serde(default)]
    pub suggested: Option<SuggestedValue>,
}

/// A curator's suggested default for a requirement the owner ratifies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedValue {
    pub bps: u32,
    /// WHOLE token units as a decimal string, never minor units.
    ///
    /// The cap is a RATE and real bridge costs are largely FLAT, so a bps figure
    /// is only honest above some size. This number is the size it was sized for,
    /// and it has to reach the owner.
    pub min_amount: String,
    pub rationale: String,
}

/// True when packages ARE installed and not one of them declares a position on
/// this chain: the Safe is configuration-only, so having no instruction root is
/// the finished state rather than a missing step.
///
/// One predicate, used by `generate_onboarding_batch` and `verify_setup`.
pub fn configuration_only(
    installed: &[crate::packages::registry::InstalledPackage],
    chain_id: u64,
) -> bool {
    !installed.is_empty()
        && installed.iter().all(|p| {
            p.manifest
                .chain_section(chain_id)
                .is_none_or(|s| s.positions.is_empty())
        })
}

/// The installed packages that speak for a Safe's setup.
///
/// Until a root is live, only the RECORDED setup selection counts. Once a
/// rootfile is configured, everything installed counts. An unrooted Safe with
/// no recorded selection has none, so nothing speaks.
pub fn setup_scoped(
    installed: &[registry::InstalledPackage],
    plan_ids: Option<&[String]>,
    rooted: bool,
) -> Vec<registry::InstalledPackage> {
    installed
        .iter()
        .filter(|p| rooted || plan_ids.is_some_and(|ids| ids.contains(&p.package_id)))
        .cloned()
        .collect()
}

/// Whether `get_onboarding_status` can hand the owner a batch.
///
/// A composed instruction root is required only when there is something to
/// root; configuration-only sittings compose no rootfile on purpose.
pub fn can_generate_owner_batch(
    has_setup_plan: bool,
    missing_empty: bool,
    composed: bool,
    configuration_only: bool,
) -> bool {
    has_setup_plan && missing_empty && (composed || configuration_only)
}

/// Owner-batch result for a sitting that installs no instruction root.
///
/// There is no composed root to match, so the fingerprint is the module
/// enablement and operator authorization the batch actually sets. An unread
/// module is not a yes.
pub fn configuration_only_execution_confirmed(
    configuration_only: bool,
    has_setup_plan: bool,
    missing_empty: bool,
    module_enabled: Option<bool>,
    operator_active: Option<bool>,
) -> bool {
    configuration_only
        && has_setup_plan
        && missing_empty
        && module_enabled == Some(true)
        && operator_active == Some(true)
}

/// What happens to a transfer BELOW a cap's sizing floor, per bridge. Across's
/// cost is a flat relayer fill, so below the floor the module refuses the send.
/// CCTP's cost at Standard finality is zero: below the floor the transfer
/// settles 1:1 and Orbit submits the claim on its next poll. One function,
/// called by both renderings.
pub(crate) fn floor_consequence(bridge_id: u16, floor: &str) -> String {
    if bridge_id == crate::bridges::BridgeKind::CctpV2.id() {
        format!(
            "Sized for transfers at or above {floor}. SMALLER transfers are NOT refused: below \
             that size Circle's forwarding is not worth its flat fee, so the transfer settles at \
             exactly 1:1 and is claimed on the destination chain, which Orbit does on its next \
             poll"
        )
    } else {
        format!(
            "Sized for transfers at or above {floor} — SMALLER ones will be REFUSED by the \
             module, because a bps cap is a rate and this bridge's cost is largely flat"
        )
    }
}

impl SuggestedValue {
    /// The RATIFICATION path, in owner-facing words: the fix is a signature, not
    /// a coordination with someone else.
    ///
    /// Lives beside `ReconciledCap::note`: these are the two renderings of the
    /// same fact (one per lane, one per bridgeId).
    pub fn ratification_note(&self, bridge_id: u16) -> String {
        format!(
            "the curator SUGGESTS {}bps. {}. You do not have to source this value: \
             generate_onboarding_batch PREFILLS it and you RATIFY it by signing the batch. To \
             change it, edit the value in the Safe Tx Builder before signing, or ask for a specific \
             cap and the batch is rebuilt with yours instead. Curator's rationale: {}",
            self.bps,
            floor_consequence(
                bridge_id,
                &format!("{} whole tokens of this lane's token", self.min_amount)
            ),
            self.rationale
        )
    }
}

/// One on-chain cap per bridgeId, reconciled from the per-lane suggestions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledCap {
    pub bridge_id: u16,
    /// MAX of the suggested bps across this bridge's declared pairs.
    ///
    /// Max, not min: the module keys one cap per bridgeId while suggestions are
    /// per (lane, token-pair), so a single value has to serve every pair, and
    /// the tightest would refuse lanes the curator declared workable. Wider is
    /// the owner's edit to make.
    pub bps: u32,
    /// Per-pair inputs, so the note can disclose what produced `bps`.
    pub inputs: Vec<CapInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapInput {
    /// Token symbol or address as the manifest gave it.
    pub token: String,
    pub bps: u32,
    pub min_amount: String,
}

impl ReconciledCap {
    /// Disclosure of the inputs and the size the cap assumes: `min_amount` is
    /// the floor beneath which the module will refuse.
    pub fn note(&self) -> String {
        let pairs: Vec<String> = self
            .inputs
            .iter()
            .map(|i| format!("{}bps ({}≥{})", i.bps, i.token, i.min_amount))
            .collect();
        let mut floors: Vec<String> = self
            .inputs
            .iter()
            .map(|i| format!("{} {}", i.min_amount, i.token))
            .collect();
        floors.sort();
        floors.dedup();
        format!(
            "curator suggests {}. {}. Override wider before signing (edit the value in the Tx \
             Builder, or ask for a specific cap) if you intend small transfers.",
            pairs.join(", "),
            floor_consequence(self.bridge_id, &floors.join(" / "))
        )
    }
}

/// Reconcile per-lane suggested caps into one value per bridgeId.
///
/// Returns nothing for a bridge whose requirements carry no `suggested`.
/// `registry` is the module's: only the lanes selected for it count.
pub fn reconcile_loss_caps(
    manifest: &PackageManifest,
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<ReconciledCap> {
    let mut by_bridge: BTreeMap<u16, Vec<CapInput>> = BTreeMap::new();
    for b in crate::bridges::selection::select(manifest, registry)
        .bridges
        .iter()
        .filter(|b| b.from_chain == chain_id)
    {
        let Ok(id) = u16::try_from(b.bridge_id) else {
            continue;
        };
        for r in &b.requirements {
            if r.req_type != "bridge_loss_cap" {
                continue;
            }
            let Some(s) = &r.suggested else { continue };
            by_bridge.entry(id).or_default().push(CapInput {
                token: b.token.clone().unwrap_or_else(|| "token".into()),
                bps: s.bps,
                min_amount: s.min_amount.clone(),
            });
        }
    }
    by_bridge
        .into_iter()
        .filter_map(|(bridge_id, mut inputs)| {
            let bps = inputs.iter().map(|i| i.bps).max()?;
            inputs.sort_by(|a, b| (&a.token, a.bps).cmp(&(&b.token, b.bps)));
            inputs.dedup();
            Some(ReconciledCap {
                bridge_id,
                bps,
                inputs,
            })
        })
        .collect()
}

/// Curator-suggested loss caps across the whole INSTALLED set, reconciled to
/// one value per bridgeId: union across packages, then max per bridgeId (see
/// `reconcile_loss_caps`).
pub fn suggested_loss_caps(
    installed: &[registry::InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> Vec<ReconciledCap> {
    let mut merged: BTreeMap<u16, ReconciledCap> = BTreeMap::new();
    for pkg in installed {
        for cap in reconcile_loss_caps(&pkg.manifest, chain_id, registry) {
            let e = merged.entry(cap.bridge_id).or_insert_with(|| cap.clone());
            e.bps = e.bps.max(cap.bps);
            e.inputs.extend(cap.inputs);
            e.inputs
                .sort_by(|a, b| (&a.token, a.bps).cmp(&(&b.token, b.bps)));
            e.inputs.dedup();
        }
    }
    merged.into_values().collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReqCall {
    /// Omitted ⇒ the machine's MakinaX module address.
    #[serde(default)]
    pub target: Option<Address>,
    /// Human-readable solidity signature, e.g. `isFeedRouteRegistered(address)`.
    #[serde(rename = "fn")]
    pub fn_sig: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Check-only: "true" | "false" | "nonzero" | exact value. None = "true".
    #[serde(default)]
    pub expect: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeSection {
    #[serde(rename = "bridgeId")]
    pub bridge_id: u64,
    #[serde(default)]
    pub protocol: Option<String>,
    pub from_chain: u64,
    pub to_chain: u64,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub requirements: Vec<RuntimeRequirement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecommendedMandate {
    /// "nav_pct" (values are percent of NAV, scale at interview time) or
    /// "absolute" (accounting-currency amounts as-is).
    pub basis: String,
    #[serde(flatten)]
    pub values: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verification {
    pub manifest_sig: String,
    #[serde(default)]
    pub reproducible: Option<bool>,
}

/// At selection time, before anything is composed: the package's positions on
/// this chain, by label.
pub fn approval_scope_for_manifest(
    manifest: &PackageManifest,
    chain_id: u64,
) -> crate::compose::ApprovalScope {
    let positions: Vec<String> = manifest
        .chain_section(chain_id)
        .map(|s| {
            s.positions
                .iter()
                .map(|p| {
                    p.vars
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| "an unnamed position".to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    // A package whose positions come from what you confirm says what it lets
    // your agent do, not that it allows nothing.
    let sentence =
        crate::compose::owner_confirmed_sentence(&manifest.package_id, &manifest.metadata.name)
            .unwrap_or_else(|| {
                crate::compose::approval_sentence(&manifest.metadata.name, &positions)
            });
    crate::compose::ApprovalScope {
        package_id: manifest.package_id.clone(),
        name: manifest.metadata.name.clone(),
        sentence,
        positions,
        also: Vec::new(),
    }
}

impl PackageManifest {
    /// Content-only package: no feed and no positions on any chain (e.g. the
    /// Starter Kit). Exempt from all feed-staleness machinery.
    pub fn is_content_only(&self) -> bool {
        self.chains
            .values()
            .all(|c| c.feed.is_none() && c.positions.is_empty())
    }

    pub fn chain_section(&self, chain_id: u64) -> Option<&ChainSection> {
        self.chains.get(&chain_id.to_string())
    }

    /// Chain ids this package covers (union of `chains` keys and metadata).
    pub fn chain_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.chains.keys().filter_map(|k| k.parse().ok()).collect();
        for c in &self.metadata.chains {
            if !ids.contains(c) {
                ids.push(*c);
            }
        }
        ids.sort_unstable();
        ids
    }
}

/// Merge the per-chain `config` blocks of the installed packages for one
/// chain: the manifest-declared deployment addresses `collect_config` consults
/// first. Agreement is fine; a CONFLICT on one key refuses naming both packages
/// and both values.
pub fn merged_chain_config(
    installed: &[registry::InstalledPackage],
    chain_id: u64,
) -> crate::Result<BTreeMap<String, String>> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut source: BTreeMap<String, String> = BTreeMap::new();
    for pkg in installed {
        let Some(section) = pkg.manifest.chain_section(chain_id) else {
            continue;
        };
        for (key, value) in &section.config {
            match out.get(key) {
                Some(existing) if !existing.eq_ignore_ascii_case(value) => {
                    return Err(crate::Error::Config(format!(
                        "installed packages DISAGREE on config `{key}` for chain {chain_id}: \
                         `{}` declares {existing}, `{}` declares {value} — refusing to compose \
                         with a silent winner; align the packages (or remove one)",
                        source.get(key).map(String::as_str).unwrap_or("?"),
                        pkg.package_id
                    )));
                }
                Some(_) => {}
                None => {
                    out.insert(key.clone(), value.clone());
                    source.insert(key.clone(), pkg.package_id.clone());
                }
            }
        }
    }
    Ok(out)
}

// ── canonicalization + verification ─────────────────────────────────────────

/// JCS (RFC 8785) canonical form with `verification.manifest_sig` removed —
/// the exact bytes the curator signed.
pub fn canonical_manifest(v: &serde_json::Value) -> Option<String> {
    let mut m = v.clone();
    m.as_object_mut()?
        .get_mut("verification")?
        .as_object_mut()?
        .remove("manifest_sig");
    serde_jcs::to_string(&m).ok()
}

/// Content hash over the manifest's CANONICAL RAW BYTES.
///
/// Never hash the TYPED manifest: re-serializing the parsed struct only hashes
/// fields Orbit knows about, so an Orbit release that types a new field would
/// compute a different hash for byte-identical input and root provenance would
/// report false drift.
///
/// Same input rule as [`canonical_manifest`]: the signature is excluded, so a
/// re-signed but otherwise identical manifest hashes the same.
pub fn raw_manifest_content_hash(v: &serde_json::Value) -> Option<String> {
    let canonical = canonical_manifest(v)?;
    Some(format!(
        "{:?}",
        alloy::primitives::keccak256(canonical.as_bytes())
    ))
}

/// Verify a manifest. Any failure (malformed JSON shape, unsupported schema
/// major, bad/absent signature) is a typed refusal; there is no partial credit.
pub fn verify_manifest(v: &serde_json::Value) -> Result<PackageManifest> {
    verify_manifest_with(v, None)
}

/// [`verify_manifest`] that may say "needs a newer Orbit", only for a manifest
/// signed by the key Orbit already trusts for its curator.
pub fn verify_manifest_trusted(
    v: &serde_json::Value,
    trusted: &BTreeMap<String, Address>,
) -> Result<PackageManifest> {
    verify_manifest_with(v, Some(trusted))
}

fn verify_manifest_with(
    v: &serde_json::Value,
    trusted: Option<&BTreeMap<String, Address>>,
) -> Result<PackageManifest> {
    let package_id = v
        .get("package_id")
        .and_then(|p| p.as_str())
        .unwrap_or("<unknown>")
        .to_string();
    let reject = |reason: &str| Error::ManifestRejected {
        package_id: package_id.clone(),
        reason: reason.to_string(),
    };

    let manifest: PackageManifest = match serde_json::from_value(v.clone()) {
        Ok(m) => m,
        Err(e) => {
            // The parse stays strict. Only the WORDING changes, and only when the
            // curator's own signature over these exact bytes checks out and the
            // sole complaint is a field this Orbit doesn't know.
            if let Some(field) = unknown_field_of(&e.to_string())
                && let Some(trusted) = trusted
                && signed_by_pinned_curator(v, trusted)
            {
                return Err(Error::OrbitUpdateRequired { package_id, field });
            }
            return Err(reject(&format!("malformed manifest: {e}")));
        }
    };

    validate_permission_template(&manifest).map_err(|reason| reject(&reason))?;
    validate_market_data(&manifest).map_err(|reason| reject(&reason))?;
    let major = schema_major(&manifest);
    if !SUPPORTED_MANIFEST_MAJORS.contains(&major) {
        return Err(reject(&format!(
            "unsupported schema_version {} (supported majors: {})",
            manifest.schema_version,
            SUPPORTED_MANIFEST_MAJORS.join(", ")
        )));
    }
    if v.get("bridge_configuration").is_some()
        && (!matches!(major, "5" | "6") || manifest.bridge_configuration.is_none())
    {
        return Err(reject(
            "bridge_configuration requires a non-null schema-5 or schema-6 object",
        ));
    }
    crate::bridges::metadata::validate_manifest(&manifest).map_err(|reason| reject(&reason))?;

    let jcs = canonical_manifest(v).ok_or_else(|| reject("cannot canonicalize (RFC 8785)"))?;
    let sig_hex = manifest.verification.manifest_sig.trim_start_matches("0x");
    let bytes = alloy::hex::decode(sig_hex).map_err(|_| reject("manifest_sig is not hex"))?;
    let sig = Signature::try_from(bytes.as_slice())
        .map_err(|_| reject("manifest_sig is not a valid signature"))?;
    let message = format!("{DOMAIN_MANIFEST}\n{jcs}");
    match sig.recover_address_from_msg(message.as_bytes()) {
        Ok(a) if a == manifest.curator.pubkey => Ok(manifest),
        Ok(a) => Err(reject(&format!(
            "signature recovers {a}, not curator.pubkey {} — tampered or wrong signer",
            manifest.curator.pubkey
        ))),
        Err(_) => Err(reject("signature recovery failed")),
    }
}

/// The field name out of serde's "unknown field `x`, expected ..." text.
fn unknown_field_of(message: &str) -> Option<String> {
    let rest = message.strip_prefix("unknown field `")?;
    Some(rest.split('`').next()?.to_string()).filter(|f| !f.is_empty())
}

/// Does the raw manifest carry a signature that recovers the curator key it
/// names, and is that the key Orbit already trusts for that curator (the
/// existing pin check)? Works on the raw JSON, so it needs no typed parse.
fn signed_by_pinned_curator(v: &serde_json::Value, trusted: &BTreeMap<String, Address>) -> bool {
    let Some(id) = v.pointer("/curator/id").and_then(|p| p.as_str()) else {
        return false;
    };
    let Some(pubkey) = v
        .pointer("/curator/pubkey")
        .and_then(|p| p.as_str())
        .and_then(|p| p.parse::<Address>().ok())
    else {
        return false;
    };
    let Some(sig_hex) = v
        .pointer("/verification/manifest_sig")
        .and_then(|p| p.as_str())
    else {
        return false;
    };
    let Some(jcs) = canonical_manifest(v) else {
        return false;
    };
    let Ok(bytes) = alloy::hex::decode(sig_hex.trim_start_matches("0x")) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(bytes.as_slice()) else {
        return false;
    };
    let message = format!("{DOMAIN_MANIFEST}\n{jcs}");
    sig.recover_address_from_msg(message.as_bytes())
        .is_ok_and(|a| a == pubkey)
        && catalog::effective_pin(trusted, id) == Some(pubkey)
}

/// [`verify_manifest`], AND its signer is the key pinned for its curator.
/// `verify_manifest` alone proves the manifest is what its own embedded key
/// signed, which any keypair can produce; this proves WHO signed it. Install and
/// every installed-package fact that feeds an execution go through here. The pin
/// rule is [`catalog::pin_verdict`]; the only way to trust another key is an
/// explicit `[packages.trusted_curators]` entry.
pub fn verify_manifest_pinned(
    v: &serde_json::Value,
    trusted: &BTreeMap<String, Address>,
) -> Result<PackageManifest> {
    let manifest = verify_manifest_with(v, Some(trusted))?;
    let reason = match catalog::pin_verdict(trusted, &manifest) {
        catalog::PinVerdict::Pinned => return Ok(manifest),
        catalog::PinVerdict::Mismatch(pin) => format!(
            "it is signed by {}, not by the key Orbit trusts for curator `{}` ({pin}), so it \
             was not installed",
            manifest.curator.pubkey, manifest.curator.id
        ),
        catalog::PinVerdict::Unpinned => format!(
            "curator `{}` is not one Orbit trusts yet: its signature only proves the package \
             is unchanged, not who made it, so it was not installed. To use it, add that \
             curator's key under [packages.trusted_curators] in your config",
            manifest.curator.id
        ),
    };
    Err(Error::ManifestRejected {
        package_id: manifest.package_id,
        reason,
    })
}

// ── test support (in-test signing with the spec vectors key) ────────────────

/// `metadata.integrations_ref`: a package names the source tree it was
/// authored against. The grammar is normative because this string ends up in a
/// parser.
#[cfg(test)]
mod pinned_verification_tests {
    use super::test_support::*;
    use super::*;
    use alloy::signers::local::PrivateKeySigner;

    fn pins(id: &str, addr: Address) -> BTreeMap<String, Address> {
        BTreeMap::from([(id.to_string(), addr)])
    }

    /// A manifest whose curator has no pin verifies its integrity against its
    /// own key, and that is not enough to install it.
    #[test]
    fn an_unpinned_self_signed_manifest_is_refused() {
        let other: PrivateKeySigner = OTHER_KEY.parse().unwrap();
        let mut v = demo_manifest("someone/pkg", None);
        v["curator"] = serde_json::json!({"id": "someone-new", "pubkey": other.address(),
            "url": "https://example.invalid"});
        sign_manifest(&mut v, OTHER_KEY);
        assert!(verify_manifest(&v).is_ok(), "integrity alone verifies");
        let err = verify_manifest_pinned(&v, &BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("not one Orbit trusts"), "{err}");
        assert!(err.contains("[packages.trusted_curators]"), "{err}");
    }

    /// A pinned curator id whose manifest carries (and is signed by) a
    /// different key refuses, whether the pin is config or shipped.
    #[test]
    fn a_manifest_signed_by_a_key_other_than_the_pin_is_refused() {
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, VECTORS_KEY);
        // Shipped pin only: the test key is not Dialectic's publishing key.
        let err = verify_manifest_pinned(&v, &BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("not by the key Orbit trusts"), "{err}");
        let other: PrivateKeySigner = OTHER_KEY.parse().unwrap();
        assert!(verify_manifest_pinned(&v, &pins("dialectic", other.address())).is_err());
    }

    #[test]
    fn a_manifest_signed_by_its_pinned_key_is_accepted() {
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, VECTORS_KEY);
        let m =
            verify_manifest_pinned(&v, &pins("dialectic", VECTORS_ADDR.parse().unwrap())).unwrap();
        assert_eq!(m.package_id, "dialectic/usd-yield");
        assert!(catalog::is_pinned(
            &pins("dialectic", VECTORS_ADDR.parse().unwrap()),
            &m
        ));
    }
}

#[cfg(test)]
mod integrations_ref_grammar {
    use super::*;

    #[test]
    fn selected_package_pin_matrix_refuses_conflicts_before_staging() {
        let source = "MakinaHQ/makina-test-integrations";
        let default = crate::compose::default_source();
        let mk = |id: &str, sha: &str| {
            let mut value = test_support::demo_manifest(id, None);
            value["metadata"]["integrations_ref"] = serde_json::json!(format!("{source}@{sha}"));
            value["verification"]["manifest_sig"] = serde_json::json!("");
            serde_json::from_value::<PackageManifest>(value).unwrap()
        };
        let basic = mk(
            "dialectic/basic-ops-subscribe",
            "ca1d38356b1ea6e8cd964315244e08b207cf54d7",
        );
        let gas = mk(
            "dialectic/gas-top-up",
            "85b2699dd387c863279b37ace75e96d65691523c",
        );
        let erc = mk(
            "dialectic/erc20-transfers",
            "85b2699dd387c863279b37ace75e96d65691523c",
        );
        for set in [
            vec![&basic, &gas],
            vec![&basic, &erc],
            vec![&basic, &gas, &erc],
        ] {
            let err = composition_sources(set, &default, crate::compose::REVIEWED_INTEGRATIONS_REF)
                .unwrap_err();
            assert!(err.contains("dialectic/basic-ops-subscribe@1.0.0"));
            assert!(err.contains("ca1d38356b1ea6e8cd964315244e08b207cf54d7"));
            assert!(err.contains("85b2699dd387c863279b37ace75e96d65691523c"));
        }
        let sources = composition_sources(
            [&gas, &erc],
            &default,
            crate::compose::REVIEWED_INTEGRATIONS_REF,
        )
        .unwrap();
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[source], "85b2699dd387c863279b37ace75e96d65691523c");
        assert!(
            composition_sources([&basic], source, "85b2699dd387c863279b37ace75e96d65691523c")
                .is_err()
        );
    }

    const SHA: &str = "499d30ca1b2c3d4e5f60718293a4b5c6d7e8f901";

    #[test]
    fn the_adopted_shape_parses_and_round_trips() {
        let r = IntegrationsRef::parse(&format!("MakinaHQ/makina-integrations@{SHA}"))
            .expect("the adopted shape must parse");
        assert_eq!(r.owner, "MakinaHQ");
        assert_eq!(r.repo, "makina-integrations");
        assert_eq!(r.sha, SHA);
        assert_eq!(r.source(), "MakinaHQ/makina-integrations");
        assert_eq!(r.to_string(), format!("MakinaHQ/makina-integrations@{SHA}"));
    }

    /// A ref that can move is not a record of what the author composed
    /// against, and an abbreviation is ambiguous, so neither is admitted.
    #[test]
    fn a_movable_or_abbreviated_ref_is_refused_and_says_why() {
        for bad in [
            "MakinaHQ/makina-integrations@main",
            "MakinaHQ/makina-integrations@v0.6.3",
            "MakinaHQ/makina-integrations@499d30c",
        ] {
            let err = IntegrationsRef::parse(bad).expect_err("must refuse");
            assert!(
                err.contains("immutable") || err.contains("40-character"),
                "the refusal must say WHY, not just that it is invalid: {err}"
            );
        }
    }

    /// Uppercase hex is a different string for the same tree; the grammar
    /// picks one so two readers cannot disagree about equality.
    #[test]
    fn an_uppercase_sha_is_refused() {
        let up = SHA.to_ascii_uppercase();
        assert!(IntegrationsRef::parse(&format!("MakinaHQ/makina-integrations@{up}")).is_err());
    }

    #[test]
    fn a_malformed_source_path_is_refused() {
        for bad in [
            &format!("makina-integrations@{SHA}"),
            &format!("a/b/c@{SHA}"),
            &format!("/repo@{SHA}"),
            &format!("owner/@{SHA}"),
            "MakinaHQ/makina-integrations",
        ] {
            assert!(
                IntegrationsRef::parse(bad).is_err(),
                "`{bad}` is not `<owner>/<repo>@<sha>`"
            );
        }
    }

    /// REF MISMATCH, never "unknown instruction key": an instruction absent
    /// because the reader sits at a different ref is not a defective package.
    #[test]
    fn a_ref_mismatch_names_both_shas_and_never_blames_the_key() {
        let declared =
            IntegrationsRef::parse(&format!("MakinaHQ/makina-integrations@{SHA}")).unwrap();
        let held = "ff451e8668a8c935a1ab6daf2c0195e3a7467318";
        let msg = ref_mismatch(&declared, "MakinaHQ/makina-integrations", held);
        assert!(msg.starts_with("REF MISMATCH"), "{msg}");
        assert!(msg.contains(SHA) && msg.contains(held), "BOTH shas: {msg}");
        assert!(
            !msg.to_lowercase().contains("unknown instruction"),
            "the forbidden wording: {msg}"
        );
    }

    /// A different SOURCE is a different finding from a different ref, and
    /// re-pinning a ref would not fix it, so the message must not suggest it.
    #[test]
    fn a_different_source_is_reported_as_a_different_source() {
        let declared =
            IntegrationsRef::parse(&format!("MakinaHQ/makina-test-integrations@{SHA}")).unwrap();
        let msg = ref_mismatch(&declared, "MakinaHQ/makina-integrations", "ff451e86");
        assert!(msg.contains("different SOURCES"), "{msg}");
        assert!(
            !msg.contains("Re-pin"),
            "re-pinning a ref does not reach another repo: {msg}"
        );
    }

    fn manifest_with(r: Option<&str>) -> PackageManifest {
        // The shared fixture, not a hand-built JSON blob: a manifest that does
        // not round-trip the real deserializer proves nothing.
        let mut v = super::test_support::demo_manifest("dialectic/usd-yield", None);
        super::test_support::sign_manifest(&mut v, super::test_support::VECTORS_KEY);
        let mut m: PackageManifest = serde_json::from_value(v).unwrap();
        m.metadata.integrations_ref = r.map(str::to_string);
        m
    }

    const HELD_SRC: &str = "MakinaHQ/makina-integrations";
    const HELD_SHA: &str = "ff451e8668a8c935a1ab6daf2c0195e3a7467318";

    /// Three cases, three different answers: absent, malformed, mismatched.
    #[test]
    fn composable_against_separates_absent_malformed_and_mismatched() {
        // Absent: always composable.
        assert!(composable_against(&manifest_with(None), HELD_SRC, HELD_SHA).is_none());

        // Exactly what we hold: composable.
        assert!(
            composable_against(
                &manifest_with(Some(&format!("{HELD_SRC}@{HELD_SHA}"))),
                HELD_SRC,
                HELD_SHA
            )
            .is_none()
        );

        // Malformed: a manifest DEFECT, and NOT a ref mismatch — nothing is
        // mismatched, the string is simply not a ref.
        let bad = composable_against(&manifest_with(Some("MakinaHQ/x@main")), HELD_SRC, HELD_SHA)
            .expect("a malformed ref must refuse");
        assert!(!bad.starts_with("REF MISMATCH"), "not a mismatch: {bad}");

        // Well-formed but not ours: REF MISMATCH naming both shas.
        let other = "499d30cdcb5f3d9f3208f73eae060d0dbad7f3f1";
        let mism = composable_against(
            &manifest_with(Some(&format!("{HELD_SRC}@{other}"))),
            HELD_SRC,
            HELD_SHA,
        )
        .expect("a different sha must refuse");
        assert!(mism.starts_with("REF MISMATCH"), "{mism}");
        assert!(mism.contains(other) && mism.contains(HELD_SHA), "{mism}");
    }

    /// Multiple sources per machine: basic-ops lives in
    /// makina-test-integrations, a peer allowlisted catalog, not a REF MISMATCH
    /// against a machine holding production.
    #[test]
    fn an_allowlisted_other_source_is_composable() {
        let test_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(
            composable_against(
                &manifest_with(Some(&format!(
                    "MakinaHQ/makina-test-integrations@{test_sha}"
                ))),
                HELD_SRC,
                HELD_SHA
            )
            .is_none(),
            "allowlisted test-integrations must compose beside production"
        );
    }

    #[test]
    fn an_unallowlisted_source_is_refused() {
        let why = composable_against(
            &manifest_with(Some(
                "EvilCorp/unreviewed-integrations@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            )),
            HELD_SRC,
            HELD_SHA,
        )
        .expect("unreviewed source must refuse");
        assert!(
            why.contains("unreviewed")
                || why.contains("allowlist")
                || why.contains("not allowlisted"),
            "{why}"
        );
        assert!(
            !why.contains("Re-pin"),
            "re-pinning production does not reach an unreviewed repo: {why}"
        );
    }

    /// Absent grandfathers every published manifest; the presence rule is
    /// pinned rather than assumed.
    #[test]
    fn an_absent_field_is_the_default_source_and_parses_nothing() {
        let m: PackageMetadata =
            serde_json::from_value(serde_json::json!({ "name": "dialectic/usd-yield" })).unwrap();
        assert!(
            m.integrations_ref.is_none(),
            "a manifest with no field must load, unchanged"
        );
    }
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    /// Anvil key #0, the same key `tests/fixtures/data-feed-vectors.json` uses.
    pub const VECTORS_KEY: &str =
        "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
    pub const VECTORS_ADDR: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
    /// Anvil key #1: a valid signer that is NOT the curator.
    pub const OTHER_KEY: &str =
        "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";

    pub fn signed_catalog_fixture(value: &mut serde_json::Value, domain: &str) {
        let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
        value.as_object_mut().unwrap().remove("signature");
        let message = format!("{domain}\n{}", serde_jcs::to_string(value).unwrap());
        value["signature"] = serde_json::json!(
            signer
                .sign_message_sync(message.as_bytes())
                .unwrap()
                .to_string()
        );
    }

    /// Sign `v` in place: JCS-canonicalize (minus any existing sig), EIP-191
    /// sign `<domain>\n<jcs>`, write `verification.manifest_sig`.
    pub fn sign_manifest(v: &mut serde_json::Value, key_hex: &str) {
        let signer: PrivateKeySigner = key_hex.parse().expect("test key");
        if v.get("verification").is_none() {
            v["verification"] = serde_json::json!({});
        }
        v["verification"]["manifest_sig"] = serde_json::Value::String(String::new());
        let jcs = canonical_manifest(v).expect("canonicalize");
        let message = format!("{DOMAIN_MANIFEST}\n{jcs}");
        let sig = signer.sign_message_sync(message.as_bytes()).expect("sign");
        v["verification"]["manifest_sig"] =
            serde_json::Value::String(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
    }

    /// A minimal feed-bearing manifest for chain 8453 with two positions.
    pub fn demo_manifest(package_id: &str, feed_endpoint: Option<&str>) -> serde_json::Value {
        let mut chain = serde_json::json!({
            "positions": [
                { "instructionKey": "morpho-vault-v1", "positionId": format!("{package_id}-pos-a"),
                  "groupId": "0", "verifier": "erc4626",
                  "vars": { "label": "Vault A", "asset_address": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                            "vault_address": "0x0000000000000000000000000000000000000aaa" },
                  "positionTokens": ["0x0000000000000000000000000000000000000aaa"], "tags": ["yield"] },
                { "instructionKey": "morpho-vault-v1", "positionId": format!("{package_id}-pos-b"),
                  "groupId": "0", "verifier": "erc4626",
                  "vars": { "label": "Vault B", "asset_address": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                            "vault_address": "0x0000000000000000000000000000000000000bbb" },
                  "positionTokens": ["0x0000000000000000000000000000000000000bbb"], "tags": ["yield"] }
            ],
            "runtime_requirements": [
                { "type": "feed_route", "who": "safe_owner",
                  "check": { "fn": "isFeedRouteRegistered(address)",
                             "args": ["0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"], "expect": "true" },
                  "set": { "fn": "setFeedRoute(address,address,uint256,address,uint256)",
                           "args": ["0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                                    "0x0000000000000000000000000000000000000fed", "3600",
                                    "0x0000000000000000000000000000000000000000", "0"] },
                  "description": "USDC oracle route for valuation" }
            ]
        });
        if let Some(ep) = feed_endpoint {
            chain["feed"] = serde_json::json!({
                "kind": "full", "endpoint": ep,
                "signer_pubkey": VECTORS_ADDR,
                "poll": { "severity_s": 60, "feed_s": 300, "max_age_s": 900 }
            });
        }
        serde_json::json!({
            "schema_version": "3",
            "package_id": package_id,
            "version": "1.0.0",
            "curator": { "id": "dialectic", "pubkey": VECTORS_ADDR, "url": "https://dialectic.ch" },
            "metadata": { "name": package_id, "strategy_type": "yield",
                          "asset_universe": ["USDC"], "chains": [8453],
                          "risk_profile": "conservative", "tier": "paid" },
            "chains": { "8453": chain },
            "subscription": { "hub_chain": 8453, "currency": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                              "amount": "10000000", "period_s": 2592000, "grace_s": 259200,
                              "receiver": "0x00000000000000000000000000000000000000fe",
                              "payment_via": "caliber_position" },
            "recommended_mandate": { "basis": "nav_pct", "per_tx": "2", "daily_deployment": "10",
                                     "max_position_concentration_pct": 40 },
            "verification": { "reproducible": true }
        })
    }

    /// A content-only manifest (Starter Kit shape): no positions, no feed;
    /// oracle-route requirements + mandate defaults only.
    pub fn content_only_manifest(package_id: &str) -> serde_json::Value {
        serde_json::json!({
            "schema_version": "3",
            "package_id": package_id,
            "version": "1.0.0",
            "curator": { "id": "dialectic", "pubkey": VECTORS_ADDR },
            "metadata": { "name": "Starter Kit", "strategy_type": "starter",
                          "asset_universe": ["WETH", "USDC"], "chains": [8453], "tier": "free" },
            "chains": { "8453": {
                "runtime_requirements": [
                    { "type": "feed_route", "who": "safe_owner",
                      "check": { "fn": "isFeedRouteRegistered(address)",
                                 "args": ["0x4200000000000000000000000000000000000006"], "expect": "true" },
                      "set": { "fn": "setFeedRoute(address,address,uint256,address,uint256)",
                               "args": ["0x4200000000000000000000000000000000000006",
                                        "0x0000000000000000000000000000000000000eee", "3600",
                                        "0x0000000000000000000000000000000000000000", "0"] },
                      "description": "WETH/USD Chainlink route" }
                ]
            } },
            "recommended_mandate": { "basis": "nav_pct", "per_tx": "1", "daily_deployment": "5" },
            "verification": {}
        })
    }

    /// Installs, on `machine`, a demo package (`dialectic/made-up`) whose
    /// `async_actions` declares `redeem_vault_relative` as the request leg of
    /// an exit and `emergency_redeem_vault_v2` (declared `decrease`) as its
    /// collect, for a made-up `made-up-key` instruction on chain 8453. Shared
    /// fixture for a position whose installed package declares a request
    /// verb.
    pub fn install_async_request_package(registry_dir: std::path::PathBuf, machine: &str) {
        let mut v = demo_manifest("dialectic/made-up", None);
        v["chains"]["8453"]["positions"][0]["positionId"] =
            serde_json::json!("139413950872178327618780794029720272648");
        v["chains"]["8453"]["positions"][0]["instructionKey"] = serde_json::json!("made-up-key");
        v["async_actions"] = serde_json::json!({ "made-up-key": [{
            "request": ["redeem_vault_relative"], "collect": "emergency_redeem_vault_v2" }] });
        v["directions"] = serde_json::json!({ "emergency_redeem_vault_v2": "decrease" });
        sign_manifest(&mut v, VECTORS_KEY);
        registry::PackageRegistry::new(registry_dir)
            .install(
                machine,
                registry::InstalledPackage {
                    package_id: "dialectic/made-up".into(),
                    version: "1.0.0".into(),
                    installed_at_unix: 0,
                    api_key: None,
                    manifest: serde_json::from_value(v).unwrap(),
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
    }
}

#[cfg(test)]
mod tests {

    /// The hash this module deliberately does NOT use: the typed manifest,
    /// re-serialized.
    fn manifest_content_hash(m: &PackageManifest) -> String {
        let canonical = serde_json::to_value(m)
            .ok()
            .and_then(|v| serde_jcs::to_string(&v).ok())
            .unwrap_or_default();
        format!("{:?}", alloy::primitives::keccak256(canonical.as_bytes()))
    }

    /// The content hash must not move when ORBIT learns a manifest field.
    ///
    /// `manifest_content_hash` re-serializes the PARSED struct, so it hashes
    /// only fields Orbit knows about; `raw_manifest_content_hash` reads BYTES,
    /// so it cannot depend on the struct. An unknown extra field is invisible
    /// to the typed hash and present in the raw one, which is the drift
    /// mechanism.
    #[test]
    fn the_content_hash_does_not_move_when_a_field_becomes_typed() {
        let mut v = test_support::demo_manifest("dialectic/usd-yield", None);
        // A field NO version of Orbit types, standing in for any field a future
        // release will start parsing.
        v["metadata"]["not_typed_by_any_kit_yet"] = serde_json::json!({"a": 1});
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);

        let raw = raw_manifest_content_hash(&v).expect("raw hash");
        let typed = manifest_content_hash(&verify_manifest(&v).expect("parses"));

        // The typed hash cannot see the extra field, so it differs from the raw
        // one. When a later Orbit types that field, the typed hash moves to
        // agree with raw; that move is the spurious drift.
        assert_ne!(
            raw, typed,
            "if these agreed, the typed hash would already cover unknown fields and there would \
             be no drift to prevent — the test would be vacuous"
        );

        // The raw hash is a function of the bytes alone: re-parsing and
        // re-hashing the raw value changes nothing, and dropping the signature
        // (the one field excluded by design) is stable.
        let reparsed: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(
            raw,
            raw_manifest_content_hash(&reparsed).unwrap(),
            "raw hashing must depend on content only, never on parse order or struct shape"
        );

        // A field Orbit DOES type survives the typed round-trip, confirming
        // `suggested` is parsed rather than silently dropped.
        let mut w = test_support::demo_manifest("dialectic/borrow-ish", None);
        w["bridges"] = serde_json::json!([{
            "bridgeId": 1, "protocol": "across-v4", "from_chain": 8453, "to_chain": 1,
            "token": "WETH",
            "requirements": [{
                "type": "bridge_loss_cap", "who": "safe_owner",
                "check": {"fn": "getMaxBridgeLossBps(uint16)", "args": ["1"], "expect": "nonzero"},
                "suggested": {"bps": 3, "min_amount": "2", "rationale": "flat fill cost dominates below ~2 WETH"}
            }]
        }]);
        test_support::sign_manifest(&mut w, test_support::VECTORS_KEY);
        let parsed = verify_manifest(&w).expect("parses");
        let sug = parsed.bridges[0].requirements[0]
            .suggested
            .as_ref()
            .expect("`suggested` must be TYPED, not dropped");
        assert_eq!(sug.bps, 3);
        assert_eq!(sug.min_amount, "2");
    }

    /// Reconciliation: one cap per bridgeId, widest suggested bps, inputs
    /// disclosed. Max because the module holds a single value per bridge and the
    /// tightest would refuse a lane the curator declared workable.
    #[test]
    fn loss_caps_reconcile_to_the_widest_per_bridge() {
        let mut v = test_support::demo_manifest("dialectic/starter-ish", None);
        v["bridges"] = serde_json::json!([
            {"bridgeId": 1, "protocol": "across-v4", "from_chain": 1, "to_chain": 8453,
             "token": "WETH", "requirements": [{
                "type": "bridge_loss_cap", "who": "safe_owner",
                "check": {"fn": "getMaxBridgeLossBps(uint16)", "args": ["1"], "expect": "nonzero"},
                "suggested": {"bps": 3, "min_amount": "2", "rationale": "r"}}]},
            {"bridgeId": 1, "protocol": "across-v4", "from_chain": 1, "to_chain": 8453,
             "token": "WBTC", "requirements": [{
                "type": "bridge_loss_cap", "who": "safe_owner",
                "check": {"fn": "getMaxBridgeLossBps(uint16)", "args": ["1"], "expect": "nonzero"},
                "suggested": {"bps": 9, "min_amount": "0.05", "rationale": "r"}}]},
            // Different chain: must not contribute to a chain-1 reconciliation.
            {"bridgeId": 3, "protocol": "cctp-v2", "from_chain": 8453, "to_chain": 1,
             "token": "USDC", "requirements": [{
                "type": "bridge_loss_cap", "who": "safe_owner",
                "check": {"fn": "getMaxBridgeLossBps(uint16)", "args": ["3"], "expect": "nonzero"},
                "suggested": {"bps": 1, "min_amount": "1000", "rationale": "r"}}]}
        ]);
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        let m = verify_manifest(&v).expect("parses");

        let caps = reconcile_loss_caps(&m, 1, &crate::bridges::selection::BridgeScope::Published);
        assert_eq!(caps.len(), 1, "one entry per bridgeId: {caps:?}");
        assert_eq!(caps[0].bridge_id, 1);
        assert_eq!(caps[0].bps, 9, "widest, so no declared pair is refused");
        let note = caps[0].note();
        assert!(note.contains("3bps (WETH≥2)"), "{note}");
        assert!(note.contains("9bps (WBTC≥0.05)"), "{note}");
        assert!(note.contains("REFUSED"), "the floor's consequence: {note}");

        // A manifest with no `suggested` yields nothing — Orbit invents none.
        let mut bare = test_support::demo_manifest("dialectic/bare", None);
        bare["bridges"] = serde_json::json!([{
            "bridgeId": 1, "protocol": "across-v4", "from_chain": 1, "to_chain": 8453,
            "requirements": [{"type": "bridge_loss_cap", "who": "safe_owner",
                "check": {"fn": "getMaxBridgeLossBps(uint16)", "args": ["1"], "expect": "nonzero"}}]
        }]);
        test_support::sign_manifest(&mut bare, test_support::VECTORS_KEY);
        assert!(
            reconcile_loss_caps(
                &verify_manifest(&bare).unwrap(),
                1,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_empty(),
            "no suggestion, no value"
        );
    }
    use super::{test_support::*, *};

    #[test]
    fn signed_manifest_verifies() {
        let mut v = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:1"));
        sign_manifest(&mut v, VECTORS_KEY);
        let m = verify_manifest(&v).expect("valid manifest verifies");
        assert_eq!(m.package_id, "dialectic/usd-yield");
        assert_eq!(m.chain_section(8453).unwrap().positions.len(), 2);
        assert!(!m.is_content_only());
        assert!(
            m.subscription.is_some(),
            "subscription block parsed + stored"
        );
        assert_eq!(m.recommended_mandate.as_ref().unwrap().basis, "nav_pct");
    }

    #[test]
    fn tampered_field_refused() {
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, VECTORS_KEY);
        v["metadata"]["name"] = serde_json::json!("Totally Legit Yield");
        let err = verify_manifest(&v).unwrap_err();
        assert!(matches!(err, Error::ManifestRejected { .. }), "got {err:?}");
    }

    #[test]
    fn tampered_position_refused() {
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, VECTORS_KEY);
        // The attack that matters: the untrusted catalog host swaps a vault.
        v["chains"]["8453"]["positions"][0]["vars"]["vault_address"] =
            serde_json::json!("0x000000000000000000000000000000000000dead");
        assert!(verify_manifest(&v).is_err());
    }

    #[test]
    fn wrong_signer_refused() {
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, OTHER_KEY); // valid sig, wrong key vs curator.pubkey
        let err = verify_manifest(&v).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("tampered or wrong signer"), "got: {msg}");
    }

    #[test]
    fn content_only_manifest_parses_and_verifies() {
        let mut v = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut v, VECTORS_KEY);
        let m = verify_manifest(&v).expect("content-only verifies");
        assert!(m.is_content_only());
        let sect = m.chain_section(8453).unwrap();
        assert!(sect.feed.is_none() && sect.positions.is_empty());
        assert_eq!(sect.runtime_requirements.len(), 1);
        assert_eq!(m.recommended_mandate.as_ref().unwrap().basis, "nav_pct");
    }

    /// The signing domain is FROZEN. It is not `schema_version`, and making it
    /// "track the schema" invalidates every signature ever published, including
    /// the schema-3 manifests that stay resolvable.
    ///
    /// Pinned against the literal with the reason in the failure message.
    #[test]
    fn the_signing_domain_is_frozen_and_does_not_track_schema_version() {
        assert_eq!(
            DOMAIN_MANIFEST, "makina-package-manifest/3/manifest",
            "the signing domain moved. The `3` in it is a FROZEN PROTOCOL \
             IDENTIFIER, not `schema_version` — the signed message is \
             `DOMAIN\\n<jcs>`, so this string is the pre-image of every \
             signature ever published, so swapping it globally stops the \
             entire corpus verifying at once. And it must NEVER be derived \
             per-manifest from `schema_version` either — that shape preserves \
             history, which is why someone would build it, and it hands an \
             unverified publisher-controlled field the choice of which domain \
             its own signature is checked against. The coupling also buys \
             nothing: `schema_version` is already inside the signed JCS."
        );
        // It does NOT move with the supported set.
        assert!(
            SUPPORTED_MANIFEST_MAJORS.contains(&"4"),
            "precondition: more than one major is supported, or this proves nothing"
        );
        assert!(
            !DOMAIN_MANIFEST.contains('4'),
            "the domain acquired the newest supported major — it is tracking the schema"
        );
    }

    /// The real signature path at schema 4, end to end: sign, then recover
    /// through `DOMAIN_MANIFEST`. A constant pinned by literal proves we did not
    /// change ours; this proves ours still verifies what it signs.
    #[test]
    fn a_schema_4_manifest_verifies_through_the_frozen_domain() {
        for major in ["3", "4", "5"] {
            let mut v = demo_manifest("dialectic/usd-yield", None);
            v["schema_version"] = serde_json::json!(major);
            if major == "5" {
                v["bridge_configuration"] = serde_json::json!({"version":1,"protocol":"cctp-v2","deployments":{},"paths":[]});
            }
            sign_manifest(&mut v, VECTORS_KEY);
            let m =
                verify_manifest(&v).unwrap_or_else(|e| panic!("schema {major} must verify: {e}"));
            assert_eq!(m.schema_version, major);
        }
        // NON-VACUITY: a signature made under a DIFFERENT domain must be
        // refused, or the assertions above would pass against a verifier that
        // checks nothing.
        let mut v = demo_manifest("dialectic/usd-yield", None);
        v["schema_version"] = serde_json::json!("4");
        sign_manifest(&mut v, VECTORS_KEY);
        let jcs = canonical_manifest(&v).unwrap();
        use alloy::signers::{SignerSync, local::PrivateKeySigner};
        let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
        let wrong = signer
            .sign_message_sync(format!("makina-package-manifest/4/manifest\n{jcs}").as_bytes())
            .unwrap();
        v["verification"]["manifest_sig"] =
            serde_json::json!(format!("0x{}", alloy::hex::encode(wrong.as_bytes())));
        assert!(
            verify_manifest(&v).is_err(),
            "a manifest signed under `/4/` must be REFUSED by a verifier pinned to `/3/` — if \
             this passes, the domain is not part of the signed message and the pin above is \
             decoration"
        );
    }

    /// Cross-repo agreement at schema 4, against dpkg's own signing vector.
    ///
    /// Reads bytes and a signature produced by dpkg's signer and requires our
    /// verifier to accept them: a claim about INTEROPERABILITY, where signing
    /// and verifying with our own code only proves self-consistency.
    ///
    /// The vector is a `schema_version: "4"` manifest signed under
    /// `makina-package-manifest/3/manifest`, with `min_tier: "pro"` and
    /// `metadata.tier: "paid"`.
    ///
    /// Reads the checkout named by `ORBIT_DPKG_DIR`; skipped with a NOTE where it is unset or absent.
    #[test]
    fn the_v4_signing_vector_from_dpkg_verifies_here() {
        let path = std::env::var_os("ORBIT_DPKG_DIR")
            .map(|d| std::path::Path::new(&d).join("signing/vectors/manifest-vector-v4.json"));
        let Some(Ok(raw)) = path.map(std::fs::read_to_string) else {
            eprintln!(
                "NOTE: dpkg's schema-4 signing vector is not present beside this checkout — \
                 cross-repo signature agreement was NOT exercised here (our own sign/verify \
                 round trip was)."
            );
            return;
        };
        let vector: serde_json::Value = serde_json::from_str(&raw).unwrap();

        // The vector is dev-key material by construction and says so; nothing
        // derived from it may be mistaken for a published artifact.
        assert!(
            vector.get("DEV_KEY_ONLY").is_some(),
            "the vector must declare itself dev-key-only"
        );
        assert_eq!(
            vector["domain"], DOMAIN_MANIFEST,
            "dpkg signs under a different domain than Orbit verifies with — the two repos \
             disagree about the signing protocol, which is a coordination event rather than a \
             bug in either"
        );

        let payload = vector["payload"].clone();
        assert_eq!(
            payload["schema_version"], "4",
            "the vector must be schema 4"
        );
        assert_eq!(payload["access"]["min_tier"], "pro");
        assert_eq!(payload["metadata"]["tier"], "paid");

        let m = verify_manifest(&payload).unwrap_or_else(|e| {
            panic!(
                "dpkg's schema-4 vector does not verify here: {e}\n\nTheir signer and our \
                 verifier disagree. Check the domain, the JCS canonicalization, and what is \
                 stripped before signing — the vector carries `canonical_jcs` and \
                 `signing_message` so the two can be compared byte for byte."
            )
        });
        assert_eq!(m.schema_version, "4");
        assert_eq!(
            crate::packages::declared_min_tier(&m).as_deref(),
            Some("pro")
        );
        assert_eq!(
            crate::packages::requires_paid_entitlement(&m),
            Some(true),
            "a `pro` package must read as requiring a paid entitlement"
        );

        // The audit must be quiet on it, including `paid_without_receiver`,
        // which `metadata.tier: paid` wakes and which schema 4 cannot satisfy.
        let out = crate::packages::audit::l1_hygiene(&m);
        for noisy in [
            "paid_without_receiver",
            "tier_missing",
            "tier_inconsistent",
            "access_undeclared",
            "min_tier_unknown",
            "schema_version",
        ] {
            assert!(
                !out.issues.iter().any(|i| i.code == noisy),
                "the reference vector raises `{noisy}`: {:?}",
                out.issues
                    .iter()
                    .map(|i| format!("{}: {}", i.code, i.detail))
                    .collect::<Vec<_>>()
            );
        }

        // NON-VACUITY: tamper one byte of signed content and require refusal,
        // otherwise every assertion above would hold against a verifier that
        // checks nothing.
        let mut tampered = payload.clone();
        tampered["access"]["min_tier"] = serde_json::json!("free");
        assert!(
            verify_manifest(&tampered).is_err(),
            "changing `min_tier` from `pro` to `free` left the signature valid — the field is \
             not covered by the signed JCS, and an entitlement bar would be forgeable"
        );
    }

    #[test]
    fn unsupported_schema_major_refused() {
        for major in ["7", "10", "0.3", ""] {
            let mut v = demo_manifest("dialectic/usd-yield", None);
            v["schema_version"] = serde_json::json!(major);
            if major == "5" {
                v["bridge_configuration"] = serde_json::json!({"version":1,"protocol":"cctp-v2","deployments":{},"paths":[]});
            }
            sign_manifest(&mut v, VECTORS_KEY); // even correctly signed
            let err = verify_manifest(&v)
                .err()
                .unwrap_or_else(|| panic!("schema_version {major:?} must be refused"))
                .to_string();
            assert!(
                err.contains("unsupported schema_version"),
                "schema_version {major:?}: {err}"
            );
        }
        // NON-VACUITY: both SUPPORTED majors verify, or this would pass against
        // a function that refused everything.
        for major in ["3", "4", "5", "6"] {
            let mut v = demo_manifest("dialectic/usd-yield", None);
            v["schema_version"] = serde_json::json!(major);
            if major == "5" {
                v["bridge_configuration"] = serde_json::json!({"version":1,"protocol":"cctp-v2","deployments":{},"paths":[]});
            }
            sign_manifest(&mut v, VECTORS_KEY);
            assert!(
                verify_manifest(&v).is_ok(),
                "schema_version {major:?} is supported and must verify"
            );
        }
    }

    #[test]
    fn missing_signature_refused() {
        let v = demo_manifest("dialectic/usd-yield", None); // never signed
        assert!(verify_manifest(&v).is_err());
    }
}

// ── setFeedRoute argument parsing ───────────────────────────────────────────

/// The positional layout of a declared `setFeedRoute` call. The type and its
/// one positional decoder ([`FeedRouteArgs::parse_args`]) live in
/// `migrate::types`; the manifest-reading entry points stay here.
pub use crate::migrate::types::FeedRouteArgs;

impl FeedRouteArgs {
    /// Parse a runtime requirement's `set` call, if it is a `setFeedRoute`.
    ///
    /// `None` means "this is not a parseable setFeedRoute declaration", not a
    /// default. Every field must be present and well-formed. The positions are
    /// decoded by [`FeedRouteArgs::parse_args`], the one reading of them.
    pub fn parse(req: &RuntimeRequirement) -> Option<Self> {
        let set = req.set.as_ref()?;
        if !set.fn_sig.starts_with("setFeedRoute(") {
            return None;
        }
        Self::parse_args(&set.args)
    }

    /// Every `setFeedRoute` an installed package declares for `chain_id`,
    /// including bridge-scoped requirements of the lanes selected for
    /// `registry`.
    pub fn all_declared<'a>(
        pkg: &'a PackageManifest,
        chain_id: u64,
        registry: &crate::bridges::selection::BridgeScope,
    ) -> Vec<(&'a RuntimeRequirement, FeedRouteArgs)> {
        let mut reqs: Vec<&RuntimeRequirement> = Vec::new();
        if let Some(sect) = pkg.chain_section(chain_id) {
            reqs.extend(sect.runtime_requirements.iter());
        }
        let sections = crate::bridges::selection::select(pkg, registry);
        for b in sections.bridges.iter().filter(|b| b.from_chain == chain_id) {
            reqs.extend(b.requirements.iter());
        }
        reqs.into_iter()
            .filter_map(|r| Self::parse(r).map(|a| (r, a)))
            .collect()
    }
}

/// The positional layout of a declared `swapper` requirement.
///
/// `getSwapperTargets(swapperId)` on the check side,
/// `setSwapperTargets(swapperId, approvalTarget, executionTarget)` on the set
/// side. Positional decoding of a curator's SIGNED declaration has exactly one
/// reading; this lives beside `FeedRouteArgs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapperArgs {
    pub swapper_id: u16,
    /// The router the manifest names, when it names one. `None` when the
    /// declaration carries no `set` call: then only the chain knows.
    pub approval: Option<Address>,
    pub execution: Option<Address>,
}

impl SwapperArgs {
    /// `setSwapperTargets` argument positions, stated once.
    const SWAPPER_ID: usize = 0;
    const APPROVAL: usize = 1;
    const EXECUTION: usize = 2;

    /// Decode a declared swapper requirement.
    ///
    /// Recognised by the curator's `type` OR by either call's signature, so a
    /// manifest cannot escape the check by mistyping its own `type` field.
    /// `None` means "not a swapper declaration".
    pub fn parse(req: &RuntimeRequirement) -> Option<Self> {
        let is_swapper = req.req_type == "swapper"
            || req.check.fn_sig.starts_with("getSwapperTargets(")
            || req
                .set
                .as_ref()
                .is_some_and(|s| s.fn_sig.starts_with("setSwapperTargets("));
        if !is_swapper {
            return None;
        }
        // The id comes from the CHECK: the one argument present in every
        // declaration, `set` or no `set`.
        let swapper_id: u16 = req.check.args.first()?.parse().ok()?;
        let set = req
            .set
            .as_ref()
            .filter(|s| s.fn_sig.starts_with("setSwapperTargets("));
        let arg = |i: usize| set.and_then(|s| s.args.get(i)).and_then(|a| a.parse().ok());
        Some(Self {
            swapper_id: set
                .and_then(|s| s.args.get(Self::SWAPPER_ID))
                .and_then(|a| a.parse().ok())
                .unwrap_or(swapper_id),
            approval: arg(Self::APPROVAL),
            execution: arg(Self::EXECUTION),
        })
    }

    /// Decode one exact emitted setter; both targets must be present and
    /// parseable. Target policy is checked by callers.
    pub fn parse_set(signature: &str, args: &[String]) -> Option<Self> {
        if signature != "setSwapperTargets(uint16,address,address)" || args.len() != 3 {
            return None;
        }
        Some(Self {
            swapper_id: args.get(Self::SWAPPER_ID)?.parse().ok()?,
            approval: Some(args.get(Self::APPROVAL)?.parse().ok()?),
            execution: Some(args.get(Self::EXECUTION)?.parse().ok()?),
        })
    }

    /// The router to hold a config mapping against: the EXECUTION target, the
    /// address the module calls with aggregator calldata and the one a quote
    /// reports. Falls back to the approval target only if execution is absent.
    pub fn router(&self) -> Option<Address> {
        self.execution.or(self.approval)
    }
}

#[cfg(test)]
mod feed_route_args_tests {
    use super::*;

    fn req(sig: &str, args: &[&str]) -> RuntimeRequirement {
        serde_json::from_value(serde_json::json!({
            "type": "feed_route",
            "who": "safe_owner",
            "check": { "fn": "isFeedRouteRegistered(address)", "args": [args[0]] },
            "set": { "fn": sig, "args": args },
        }))
        .expect("requirement fixture")
    }

    const TOK: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const F1: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    const F2: &str = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";

    #[test]
    fn a_two_hop_route_parses_both_pairs() {
        let a = FeedRouteArgs::parse(&req(
            "setFeedRoute(address,address,uint256,address,uint256)",
            &[TOK, F1, "3600", F2, "86400"],
        ))
        .expect("parses");
        assert_eq!(a.token, TOK.parse::<Address>().unwrap());
        assert_eq!(a.staleness1_s, 3600);
        assert_eq!(a.feed2, F2.parse::<Address>().unwrap());
        assert_eq!(a.staleness2_s, 86400);
    }

    /// A single-hop route legitimately omits the second pair.
    #[test]
    fn a_one_hop_route_reads_the_second_pair_as_absent() {
        let a = FeedRouteArgs::parse(&req(
            "setFeedRoute(address,address,uint256,address,uint256)",
            &[TOK, F1, "1200"],
        ))
        .expect("parses");
        assert_eq!(a.staleness1_s, 1200);
        assert_eq!(a.feed2, Address::ZERO);
        assert_eq!(a.staleness2_s, 0);
    }

    /// An unparseable staleness fails the whole parse: a partially-understood
    /// declaration of a price-staleness tolerance is not something to act on.
    #[test]
    fn a_malformed_staleness_yields_nothing_not_zero() {
        let a = FeedRouteArgs::parse(&req(
            "setFeedRoute(address,address,uint256,address,uint256)",
            &[TOK, F1, "not-a-number", F2, "86400"],
        ));
        assert!(
            a.is_none(),
            "an unreadable tolerance must not silently become 0 — that is a value nobody chose"
        );
    }

    #[test]
    fn a_non_feed_route_call_is_not_parsed() {
        assert!(
            FeedRouteArgs::parse(&req("addOperator(address)", &[TOK])).is_none(),
            "only setFeedRoute declarations decode"
        );
    }

    #[test]
    fn emitted_swapper_set_uses_the_shared_argument_schema() {
        let signature = "setSwapperTargets(uint16,address,address)";
        let args = vec![
            "1".into(),
            format!("{:?}", Address::repeat_byte(1)),
            format!("{:?}", Address::repeat_byte(2)),
        ];
        let parsed = SwapperArgs::parse_set(signature, &args).unwrap();
        assert_eq!(parsed.swapper_id, 1);
        assert_eq!(parsed.approval, Some(Address::repeat_byte(1)));
        assert_eq!(parsed.execution, Some(Address::repeat_byte(2)));
        assert!(SwapperArgs::parse_set("anotherFunction(uint16,address,address)", &args).is_none());
        assert!(SwapperArgs::parse_set(signature, &args[..2]).is_none());
        let mut extra = args.clone();
        extra.push("unexpected".into());
        assert!(SwapperArgs::parse_set(signature, &extra).is_none());
        let mut invalid = args;
        invalid[2] = "invalid-address".into();
        assert!(SwapperArgs::parse_set(signature, &invalid).is_none());
    }

    /// Positional decoding of a curator's SIGNED declaration must have exactly
    /// one reading; asserted over the source because a second implementation
    /// cannot be observed by a unit test.
    #[test]
    fn the_feed_route_parser_is_single_sourced() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        // Indexing the staleness positions directly is the tell.
        let mut offenders = Vec::new();
        for f in &files {
            let rel = f.strip_prefix(&root).unwrap().to_string_lossy().to_string();
            // The one implementation (`FeedRouteArgs::parse_args`) lives in
            // migrate/types.rs; packages/mod.rs holds the manifest entry points
            // that delegate to it, and this guard's own needles.
            if rel == "migrate/types.rs" || rel == "packages/mod.rs" {
                continue;
            }
            let body = std::fs::read_to_string(f).unwrap();
            for (i, line) in body.lines().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") {
                    continue;
                }
                // A parser READS a position. A fixture that ASSIGNS one is
                // constructing a manifest, not decoding it.
                let is_assignment = t.split("//").next().unwrap_or(t).contains("] = ");
                let indexes_args = !is_assignment
                    && (t.contains("args[2]")
                        || t.contains("args[4]")
                        || t.contains("args.get(2)")
                        || t.contains("args.get(4)"));
                // `setSwapperTargets` is the second signed positional shape
                // Orbit decodes; same rule, one home (`SwapperArgs`).
                if indexes_args
                    && (body.contains("setFeedRoute") || body.contains("setSwapperTargets"))
                {
                    offenders.push(format!("{rel}:{}: {}", i + 1, t.trim()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "a second setFeedRoute argument parser has appeared — route it through \
             packages::FeedRouteArgs instead:\n  {}",
            offenders.join("\n  "),
        );
    }
}

#[cfg(test)]
mod degenerate_tolerance_tests {
    use super::*;

    fn route(f1: &str, s1: u64, f2: &str, s2: u64) -> FeedRouteArgs {
        FeedRouteArgs {
            token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                .parse()
                .unwrap(),
            feed1: f1.parse().unwrap(),
            staleness1_s: s1,
            feed2: f2.parse().unwrap(),
            staleness2_s: s2,
        }
    }
    const F1: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    const F2: &str = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
    const ZERO: &str = "0x0000000000000000000000000000000000000000";

    /// A zero tolerance on a real feed is the shape a failed parse leaves
    /// behind, not a declaration: the route would be stale at every read.
    #[test]
    fn a_zero_tolerance_on_a_real_feed_is_unemittable() {
        let bad = route(F1, 0, ZERO, 0);
        let legs = bad.unemittable_legs();
        assert_eq!(legs.len(), 1, "{legs:?}");
        assert!(legs[0].contains("ZERO staleness"), "{}", legs[0]);
        assert!(
            legs[0].contains(&F1.to_string()),
            "must name the offending feed: {}",
            legs[0]
        );
    }

    /// Second-hop zeroes are checked too.
    #[test]
    fn a_zero_tolerance_on_the_second_leg_is_caught() {
        assert_eq!(route(F1, 4500, F2, 0).unemittable_legs().len(), 1);
    }

    /// The legitimate single-hop shape: no second feed, so its zero tolerance
    /// is correct and must not be flagged.
    #[test]
    fn a_single_hop_route_is_emittable() {
        assert!(route(F1, 4500, ZERO, 0).unemittable_legs().is_empty());
        assert!(route(F1, 4500, ZERO, 0).implausible_legs().is_empty());
    }

    /// A one-second tolerance is DECLARED, not derived. It is surfaced, not
    /// refused: Orbit does not override a curator's declaration.
    #[test]
    fn a_one_second_tolerance_is_surfaced_but_not_refused() {
        let odd = route(F1, 1, ZERO, 0);
        assert!(
            odd.unemittable_legs().is_empty(),
            "a declared value is the curator's to make"
        );
        let warn = odd.implausible_legs();
        assert_eq!(warn.len(), 1, "{warn:?}");
        assert!(warn[0].contains("1s staleness"), "{}", warn[0]);
        assert!(warn[0].contains("CONFIRM"), "{}", warn[0]);
    }

    /// The values actually shipped by the fleet must all pass cleanly.
    #[test]
    fn every_tolerance_the_fleet_ships_is_emittable() {
        for (s1, s2, f2) in [
            (3600u64, 0u64, ZERO),
            (86400, 0, ZERO),
            (86400, 3600, F2),
            (4500, 0, ZERO),
            (108000, 0, ZERO),
            (108000, 4500, F2),
        ] {
            let r = route(F1, s1, f2, s2);
            assert!(
                r.unemittable_legs().is_empty() && r.implausible_legs().is_empty(),
                "shipped tolerance {s1}/{s2} must emit cleanly: {:?} {:?}",
                r.unemittable_legs(),
                r.implausible_legs()
            );
        }
    }
}

// ── the typed route ─────────────────────────────────────────────────────────

/// `RouteLeg`, `FeedRoute` and its conversion from [`FeedRouteArgs`] live in
/// `migrate::types`; re-exported here.
pub use crate::migrate::types::{FeedRoute, RouteLeg};

/// Two packages declaring DIFFERENT tolerances for the same aggregator.
///
/// `getFeedStaleThreshold` is keyed by feed address, so an aggregator carries
/// one tolerance for the whole module. Conflicting declarations cannot both be
/// satisfied (whichever `setFeedRoute` runs last wins), so the only honest
/// response is to refuse and name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToleranceConflict {
    pub aggregator: Address,
    /// (package_id, declared tolerance), sorted, at least two distinct values.
    pub claims: Vec<(String, u64)>,
}

/// Find aggregators for which the given packages declare different tolerances.
pub fn tolerance_conflicts(declared: &[(String, FeedRoute)]) -> Vec<ToleranceConflict> {
    let mut by_agg: BTreeMap<Address, Vec<(String, u64)>> = BTreeMap::new();
    for (pkg, route) in declared {
        for leg in &route.legs {
            by_agg
                .entry(leg.aggregator)
                .or_default()
                .push((pkg.clone(), leg.max_age_s));
        }
    }
    by_agg
        .into_iter()
        .filter_map(|(aggregator, mut claims)| {
            let distinct: std::collections::BTreeSet<u64> =
                claims.iter().map(|(_, t)| *t).collect();
            if distinct.len() < 2 {
                return None;
            }
            claims.sort();
            claims.dedup();
            Some(ToleranceConflict { aggregator, claims })
        })
        .collect()
}

#[cfg(test)]
mod typed_route_tests {
    use super::*;

    const A1: &str = "0x5f4eC3Df9cbd43714FE2740f5E3616155c5b8419";
    const A2: &str = "0x658ecc3AF352d9ee32C777d3c9629dE3780590A0";
    const TOK: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";

    fn route(pkg: &str, legs: &[(&str, u64)]) -> (String, FeedRoute) {
        (
            pkg.into(),
            FeedRoute {
                token: TOK.parse().unwrap(),
                legs: legs
                    .iter()
                    .map(|(a, t)| RouteLeg {
                        aggregator: a.parse().unwrap(),
                        max_age_s: *t,
                    })
                    .collect(),
            },
        )
    }

    /// The positional encoding parses INTO the typed form, and a zero second
    /// feed is "no leg" rather than a leg pointing at address zero.
    #[test]
    fn the_positional_encoding_parses_into_the_typed_route() {
        let args = FeedRouteArgs {
            token: TOK.parse().unwrap(),
            feed1: A1.parse().unwrap(),
            staleness1_s: 4500,
            feed2: Address::ZERO,
            staleness2_s: 0,
        };
        let typed = FeedRoute::from(&args);
        assert_eq!(typed.legs.len(), 1, "a single-hop route has ONE leg");
        assert_eq!(typed.legs[0].max_age_s, 4500);
        assert_eq!(typed.tolerance_for(A1.parse().unwrap()), Some(4500));
        assert_eq!(typed.tolerance_for(A2.parse().unwrap()), None);
    }

    /// `getFeedStaleThreshold` is keyed by FEED, so one aggregator carries one
    /// tolerance for the whole module. Two packages declaring different values
    /// cannot both be satisfied.
    #[test]
    fn two_packages_disagreeing_on_one_aggregator_is_a_conflict() {
        let conflicts = tolerance_conflicts(&[
            route("dialectic/eth-yield", &[(A1, 4500)]),
            route("dialectic/starter-kit", &[(A1, 4200)]),
        ]);
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!(conflicts[0].aggregator, A1.parse::<Address>().unwrap());
        assert_eq!(conflicts[0].claims.len(), 2);
    }

    /// Agreement across packages is the normal case and must stay silent.
    #[test]
    fn packages_agreeing_on_an_aggregator_are_not_a_conflict() {
        let conflicts = tolerance_conflicts(&[
            route("dialectic/borrow", &[(A1, 4500)]),
            route("dialectic/eth-yield", &[(A1, 4500)]),
            route("dialectic/starter-kit", &[(A1, 4500)]),
        ]);
        assert!(conflicts.is_empty(), "{conflicts:?}");
    }

    /// A shared aggregator across DIFFERENT tokens (weETH's second leg and
    /// WETH's first leg). Same tolerance is fine; different is a conflict even
    /// though the tokens differ.
    #[test]
    fn a_shared_aggregator_across_tokens_is_still_one_tolerance() {
        let weth = route("dialectic/eth-yield", &[(A1, 4500)]);
        let mut weeth = route("dialectic/starter-kit", &[(A2, 108_000), (A1, 4500)]);
        weeth.1.token = "0xCd5fE23C85820F7B72D0926FC9b05b43E359b7ee"
            .parse()
            .unwrap();
        assert!(
            tolerance_conflicts(&[weth.clone(), weeth.clone()]).is_empty(),
            "agreeing across tokens is fine"
        );
        weeth.1.legs[1].max_age_s = 4200;
        let conflicts = tolerance_conflicts(&[weth, weeth]);
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!(conflicts[0].aggregator, A1.parse::<Address>().unwrap());
    }
}

#[cfg(test)]
mod permission_template_tests {
    use super::*;
    fn candidate() -> serde_json::Value {
        let mut v = test_support::demo_manifest("dialectic/erc20-transfers", None);
        v["chains"] = serde_json::json!({"8453":{"positions":[]}});
        v["metadata"]["permission_template"] = serde_json::json!({"kind":"erc20_allowlist_v1"});
        v["metadata"]["asset_universe"] = serde_json::json!([]);
        v["metadata"]["integrations_ref"] = serde_json::json!(format!(
            "MakinaHQ/makina-integrations@{}",
            crate::compose::REVIEWED_INTEGRATIONS_REF
        ));
        v["directions"] = serde_json::json!({"transfer_to_address":"increase"});
        v["egress"] = serde_json::json!(["transfer_to_address"]);
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        v
    }
    /// A permission template may declare no lane in any registry's section:
    /// `verify_manifest` refuses one hidden in `additional_registries`.
    #[test]
    fn a_template_with_lanes_in_an_entry_is_refused_by_verify_manifest() {
        let lane = serde_json::json!([{
            "registry": "0x2967ef24c780e22fd794c0f6dba91f4643fbb447",
            "bridges": [{"bridgeId": 1, "from_chain": 8453, "to_chain": 1, "requirements": []}]
        }]);
        let mut v = candidate();
        v["additional_registries"] = lane;
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        assert!(verify_manifest(&v).is_err());
        // The template rule is what refuses: the same lanes without the
        // template verify.
        v["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("permission_template");
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        verify_manifest(&v).unwrap();
        // `null` is absent: the template still binds.
        let mut v = candidate();
        v["additional_registries"] = serde_json::Value::Null;
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        verify_manifest(&v).unwrap();
    }

    #[test]
    fn explicit_signed_template_binds_without_sample_positions() {
        let v = candidate();
        let m = verify_manifest(&v).unwrap();
        assert!(m.metadata.asset_universe.is_empty());
        assert!(erc20_binding_selected(&m, 8453, None, true).unwrap());
        assert!(!erc20_binding_selected(&m, 8453, None, false).unwrap());
        assert!(erc20_binding_selected(&m, 1, None, true).is_err());
        assert!(erc20_binding_selected(&m, 8453, Some(&[]), true).is_err());
        let mut ordinary = v.clone();
        ordinary["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("permission_template");
        test_support::sign_manifest(&mut ordinary, test_support::VECTORS_KEY);
        assert!(
            !erc20_binding_selected(&verify_manifest(&ordinary).unwrap(), 8453, None, true)
                .unwrap()
        );
        let mut tampered = v;
        tampered["metadata"]["permission_template"] = serde_json::Value::Null;
        assert!(verify_manifest(&tampered).is_err());
    }
    #[test]
    fn signed_gas_recipient_opt_in_is_narrow_and_preserves_legacy_parse() {
        let mut v = candidate();
        v["package_id"] = serde_json::json!("dialectic/gas-top-up");
        v["metadata"]["permission_template"] =
            serde_json::json!({"kind":"gas_fixed_recipients_v1"});
        v["directions"] = serde_json::json!({"unwrap_and_transfer_native_fixed":"increase"});
        v["egress"] = serde_json::json!(["unwrap_and_transfer_native_fixed"]);
        v["chains"]["8453"]["positions"] = serde_json::json!([
            {"positionId":"1101","instructionKey":"gas-top-up","vars":{"to":"${config.operator_address}","amount":"500000000000000","wrapped_native_address":"0x4200000000000000000000000000000000000006","unwrap_forwarder":"0x0000000000000000000000000000000000000099"}},
            {"positionId":"1102","instructionKey":"gas-top-up","vars":{"to":"${config.guardian_address}","amount":"250000000000000","wrapped_native_address":"0x4200000000000000000000000000000000000006","unwrap_forwarder":"0x0000000000000000000000000000000000000099"}}
        ]);
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        let m = verify_manifest(&v).unwrap();
        assert!(matches!(
            m.metadata.permission_template.unwrap().kind,
            PermissionTemplateKind::GasFixedRecipientsV1
        ));
        for (pointer, value) in [
            ("/package_id", serde_json::json!("other/gas")),
            (
                "/chains/8453/positions/0/vars/to",
                serde_json::json!("0x0000000000000000000000000000000000000011"),
            ),
            (
                "/chains/8453/positions/0/vars/amount",
                serde_json::json!("${runtime.amount}"),
            ),
            (
                "/chains/8453/positions/0/vars/unwrap_forwarder",
                serde_json::json!("0x0000000000000000000000000000000000000088"),
            ),
            ("/egress", serde_json::json!([])),
        ] {
            let mut bad = v.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            test_support::sign_manifest(&mut bad, test_support::VECTORS_KEY);
            assert!(verify_manifest(&bad).is_err(), "{pointer}");
        }
        v["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("permission_template");
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        assert!(
            verify_manifest(&v)
                .unwrap()
                .metadata
                .permission_template
                .is_none()
        );
    }
    /// The Gas Top Up with a minimum interval: the new action name, the six new values on
    /// both prototypes, checked against what Orbit accepts on that chain.
    #[test]
    fn signed_gas_recipient_template_accepts_the_minimum_interval_shape_only_when_exact() {
        use crate::instructions::operational as shape;
        let timed = "unwrap_and_transfer_native_fixed_cooldown";
        let prototypes = |chain: u64, wrapped: &str, forwarder: &str| {
            let c = shape::cooldown_contracts(chain).unwrap();
            let one = |id: &str, role: &str, amount: &str, key: alloy::primitives::B256| {
                serde_json::json!({"positionId":id,"instructionKey":"gas-top-up","vars":{
                    "to":format!("${{config.{role}_address}}"),"amount":amount,
                    "wrapped_native_address":wrapped,"unwrap_forwarder":forwarder,
                    "kv_store_address":format!("{:#x}", c.store),
                    "context_helper_address":format!("{:#x}", c.timestamp_helper),
                    "math_helper_address":format!("{:#x}", c.math_helper),
                    "boolean_helper_address":format!("{:#x}", c.revert_helper),
                    "cooldown_key":format!("{key:#x}"),"min_interval":"28800"}})
            };
            serde_json::json!([
                one(
                    "1",
                    "operator",
                    "500000000000000",
                    shape::COOLDOWN_KEY_OPERATOR
                ),
                one(
                    "2",
                    "guardian",
                    "250000000000000",
                    shape::COOLDOWN_KEY_GUARDIAN
                ),
            ])
        };
        let mut v = candidate();
        v["package_id"] = serde_json::json!("dialectic/gas-top-up");
        v["metadata"]["permission_template"] =
            serde_json::json!({"kind":"gas_fixed_recipients_v1"});
        v["directions"] = serde_json::json!({timed:"increase"});
        v["egress"] = serde_json::json!([timed]);
        v["chains"] = serde_json::json!({
            "1":{"positions":prototypes(1, "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2", "0xd87f4e983c81d89a6c018fbf66302b3c1b83e6da")},
            "8453":{"positions":prototypes(8453, "0x4200000000000000000000000000000000000006", "0x99a4a565979d6528ab31c9708e2aba92a69107cf")},
            "999":{"positions":prototypes(999, "0x5555555555555555555555555555555555555555", "0xc866a10812358e4a06f5e41c616930c4ce1db7c1")},
        });
        test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
        verify_manifest(&v).expect("the exact minimum-interval manifest is accepted");
        let other = "0x00000000000000000000000000000000000000ee";
        let base_revert = format!(
            "{:#x}",
            shape::cooldown_contracts(8453).unwrap().revert_helper
        );
        for (pointer, value) in [
            // Interval: none at all, above 30 days, not whole seconds.
            (
                "/chains/8453/positions/0/vars/min_interval",
                serde_json::json!("0"),
            ),
            (
                "/chains/8453/positions/0/vars/min_interval",
                serde_json::json!("2592001"),
            ),
            (
                "/chains/8453/positions/0/vars/min_interval",
                serde_json::json!("8h"),
            ),
            (
                "/chains/8453/positions/0/vars/min_interval",
                serde_json::json!(28800),
            ),
            // The two prototypes carry different intervals.
            (
                "/chains/8453/positions/1/vars/min_interval",
                serde_json::json!("3600"),
            ),
            // Another store or helper than the accepted one, on any chain.
            (
                "/chains/8453/positions/0/vars/kv_store_address",
                serde_json::json!(other),
            ),
            (
                "/chains/1/positions/1/vars/context_helper_address",
                serde_json::json!(other),
            ),
            (
                "/chains/999/positions/0/vars/math_helper_address",
                serde_json::json!(other),
            ),
            (
                "/chains/8453/positions/1/vars/boolean_helper_address",
                serde_json::json!(other),
            ),
            // Base's revert helper is not Ethereum's.
            (
                "/chains/1/positions/0/vars/boolean_helper_address",
                serde_json::json!(base_revert),
            ),
            // The guardian's key on the operator prototype, and a key that is neither.
            (
                "/chains/8453/positions/0/vars/cooldown_key",
                serde_json::json!(format!("{:#x}", shape::COOLDOWN_KEY_GUARDIAN)),
            ),
            (
                "/chains/8453/positions/1/vars/cooldown_key",
                serde_json::json!(format!("{:#x}", alloy::primitives::B256::repeat_byte(7))),
            ),
            // The new values under the two-call action name.
            (
                "/directions",
                serde_json::json!({"unwrap_and_transfer_native_fixed":"increase"}),
            ),
            (
                "/egress",
                serde_json::json!(["unwrap_and_transfer_native_fixed"]),
            ),
            (
                "/egress",
                serde_json::json!(["unwrap_and_transfer_native_fixed", timed]),
            ),
        ] {
            let mut bad = v.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            test_support::sign_manifest(&mut bad, test_support::VECTORS_KEY);
            assert!(verify_manifest(&bad).is_err(), "{pointer}");
        }
        // A value left out is refused, never read as the two-call shape.
        for key in shape::COOLDOWN_VARS {
            let mut bad = v.clone();
            for position in 0..2 {
                bad["chains"]["8453"]["positions"][position]["vars"]
                    .as_object_mut()
                    .unwrap()
                    .remove(key);
            }
            test_support::sign_manifest(&mut bad, test_support::VECTORS_KEY);
            assert!(verify_manifest(&bad).is_err(), "{key}");
        }
        // A chain Orbit has no store and helpers for is refused with the new shape.
        let mut elsewhere = v.clone();
        elsewhere["chains"]["10"] = v["chains"]["8453"].clone();
        test_support::sign_manifest(&mut elsewhere, test_support::VECTORS_KEY);
        assert!(verify_manifest(&elsewhere).is_err());
        // The two-call action with the new name's values removed is still today's package.
        let mut old = v.clone();
        old["directions"] = serde_json::json!({"unwrap_and_transfer_native_fixed":"increase"});
        old["egress"] = serde_json::json!(["unwrap_and_transfer_native_fixed"]);
        for chain in ["1", "8453", "999"] {
            for position in 0..2 {
                let vars = old["chains"][chain]["positions"][position]["vars"]
                    .as_object_mut()
                    .unwrap();
                for key in shape::COOLDOWN_VARS {
                    vars.remove(key);
                }
            }
        }
        test_support::sign_manifest(&mut old, test_support::VECTORS_KEY);
        verify_manifest(&old).expect("the two-call package is unchanged");
        // And the published 0.1.5 manifest still verifies as it is.
        let published: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/dialectic-gas-top-up-0.1.5.manifest.json"
        )))
        .unwrap();
        validate_permission_template(&serde_json::from_value(published).unwrap())
            .expect("0.1.5 keeps passing");
    }
    #[test]
    fn template_contract_rejects_scope_widening_even_when_resigned() {
        for (pointer, value) in [
            ("/package_id", serde_json::json!("other/transfers")),
            (
                "/metadata/permission_template/kind",
                serde_json::json!("arbitrary_approval_v1"),
            ),
            (
                "/metadata/permission_template/recipient",
                serde_json::json!("0x0000000000000000000000000000000000000001"),
            ),
            ("/metadata/integrations_ref", serde_json::Value::Null),
            (
                "/metadata/integrations_ref",
                serde_json::json!("untrusted/repo@0000000000000000000000000000000000000000"),
            ),
            (
                "/directions/transfer_to_address",
                serde_json::json!("neutral"),
            ),
            ("/egress", serde_json::json!([])),
            (
                "/chains/8453/positions",
                serde_json::json!([{"instructionKey":"transfer","positionId":"1","vars":{"to":"0x0000000000000000000000000000000000000001"}}]),
            ),
            (
                "/chains/8453/config",
                serde_json::json!({"operator_address":"0x0000000000000000000000000000000000000001"}),
            ),
        ] {
            let mut v = candidate();
            let parts: Vec<_> = pointer.trim_start_matches('/').split('/').collect();
            let mut target = &mut v;
            for part in &parts[..parts.len() - 1] {
                target = &mut target[*part];
            }
            target[parts[parts.len() - 1]] = value;
            test_support::sign_manifest(&mut v, test_support::VECTORS_KEY);
            assert!(verify_manifest(&v).is_err(), "accepted {pointer}");
        }
    }
}

#[cfg(test)]
mod configuration_only_tests {
    use super::test_support::*;
    use super::*;
    use crate::packages::registry::InstalledPackage;

    fn installed(v: &serde_json::Value) -> InstalledPackage {
        let mut v = v.clone();
        sign_manifest(&mut v, VECTORS_KEY);
        let m = verify_manifest(&v).unwrap();
        InstalledPackage {
            package_id: m.package_id.clone(),
            version: m.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest: m,
            content_hash: None,
            signed_manifest: None,
        }
    }

    #[test]
    fn selection_time_approval_scope_lists_the_manifest_positions() {
        let yields = installed(&demo_manifest("dialectic/usd-yield", None));
        let scope = approval_scope_for_manifest(&yields.manifest, 8453);
        assert_eq!(scope.positions, vec!["Vault A", "Vault B"]);
        assert!(
            scope
                .sentence
                .contains("all 2 of its positions: Vault A, Vault B"),
            "{}",
            scope.sentence
        );
        let starter = installed(&content_only_manifest("dialectic/starter-kit"));
        assert!(
            approval_scope_for_manifest(&starter.manifest, 8453)
                .positions
                .is_empty()
        );
    }

    /// At selection time the owner-confirmed packages have no manifest
    /// positions; they still say what they let your agent do.
    #[test]
    fn selection_time_scope_for_owner_confirmed_packages_is_plain() {
        for (id, says) in [
            (
                "dialectic/erc20-transfers",
                "send the tokens you choose to the addresses you approve",
            ),
            ("dialectic/gas-top-up", "top up gas from your Safe"),
        ] {
            let pkg = installed(&content_only_manifest(id));
            let scope = approval_scope_for_manifest(&pkg.manifest, 8453);
            assert!(scope.sentence.contains(says), "{}", scope.sentence);
            assert!(
                !scope.sentence.contains("settings only"),
                "{}",
                scope.sentence
            );
            assert!(
                !scope.sentence.contains("no positions"),
                "{}",
                scope.sentence
            );
        }
    }

    /// Until a root is live only the RECORDED selection speaks for the Safe.
    /// Extra installed packages never make a swap-only finish un-completable,
    /// and never sneak into the first root.
    #[test]
    fn setup_scoped_counts_only_the_selected_packages_until_a_root_is_live() {
        let starter = installed(&content_only_manifest("dialectic/starter-kit"));
        let yields = installed(&demo_manifest("dialectic/usd-yield", None));
        let both = [starter.clone(), yields.clone()];
        let swap_only = vec!["dialectic/starter-kit".to_string()];
        let scoped = setup_scoped(&both, Some(&swap_only), false);
        assert_eq!(scoped.len(), 1);
        assert!(
            configuration_only(&scoped, 8453),
            "Starter Kit alone is the swap-only finish even with another package installed"
        );
        assert!(
            !configuration_only(&both, 8453),
            "the 0.1.0 predicate counted everything installed"
        );
        assert_eq!(
            setup_scoped(&both, Some(&swap_only), true).len(),
            2,
            "rooted: everything installed"
        );
        assert!(
            setup_scoped(&both, None, false).is_empty(),
            "no selection, nothing speaks"
        );
    }

    /// The first owner batch after a reopen must carry the declared feed routes
    /// of the newly selected package.
    #[test]
    fn a_reopened_selection_carries_its_declared_feed_routes() {
        let starter = installed(&content_only_manifest("dialectic/starter-kit"));
        let yields = installed(&demo_manifest("dialectic/usd-yield", None));
        let both = [starter, yields];
        let before = vec!["dialectic/starter-kit".to_string()];
        let after = vec![
            "dialectic/starter-kit".to_string(),
            "dialectic/usd-yield".to_string(),
        ];
        // The scope generate applies, so a route the scope dropped would fail
        // here.
        let declared = |ids: &Vec<String>| {
            let scoped = setup_scoped(&both, Some(ids), false);
            let scope = crate::setup::requirements::intended_tokens(
                std::collections::BTreeSet::new(),
                &scoped,
                8453,
                &crate::bridges::selection::BridgeScope::Published,
            );
            crate::setup::requirements::derive_declared(
                8453,
                &scoped,
                Some(&scope),
                &crate::bridges::selection::BridgeScope::Published,
            )
        };
        assert_eq!(declared(&before).len(), 1);
        assert_eq!(
            declared(&after).len(),
            2,
            "the reopened selection's feed route is part of the first owner batch"
        );
    }

    /// The Starter Kit on a chain where it declares no positions is FINISHED
    /// without an instruction root, and both status surfaces
    /// (`generate_onboarding_batch`, `verify_setup`/`get_onboarding_status`)
    /// agree through one predicate.
    #[test]
    fn a_package_declaring_no_positions_here_is_configuration_only() {
        let starter = installed(&content_only_manifest("dialectic/starter-kit"));
        assert!(
            configuration_only(std::slice::from_ref(&starter), 8453),
            "the starter kit declares runtime requirements and no positions"
        );

        // A chain the package says nothing about is equally nothing to root.
        assert!(
            configuration_only(std::slice::from_ref(&starter), 1),
            "no chain section at all is also no positions here"
        );

        // A package WITH positions here is not configuration-only, and one
        // such package is enough to make the whole set not configuration-only.
        let yields = installed(&demo_manifest("dialectic/usd-yield", None));
        assert!(!configuration_only(std::slice::from_ref(&yields), 8453));
        assert!(
            !configuration_only(&[starter.clone(), yields.clone()], 8453),
            "one package with positions here means there IS something to root"
        );

        // ...but that same pair on a chain neither declares positions for is.
        assert!(configuration_only(&[starter, yields], 1));

        // Nothing installed is NOT configuration-only: an empty Safe has not
        // started setup.
        assert!(!configuration_only(&[], 8453));
    }

    /// A config-only Safe has no composed root to match on chain, so these two
    /// predicates are what both status surfaces and the owner page share.
    #[test]
    fn a_configuration_only_sitting_is_generable_and_completes_on_module_and_operator() {
        assert!(
            can_generate_owner_batch(true, true, false, true),
            "no composed root is required when there is nothing to root"
        );
        assert!(
            !can_generate_owner_batch(true, true, false, false),
            "a sitting WITH positions still needs the composed root"
        );
        assert!(!can_generate_owner_batch(false, true, false, true));
        assert!(!can_generate_owner_batch(true, false, false, true));
        assert!(can_generate_owner_batch(true, true, true, false));

        assert!(
            configuration_only_execution_confirmed(true, true, true, Some(true), Some(true)),
            "module on + operator live is the owner-batch result"
        );
        assert!(
            !configuration_only_execution_confirmed(true, true, true, Some(true), Some(false)),
            "operator not yet authorised is not execution"
        );
        assert!(
            !configuration_only_execution_confirmed(true, true, true, None, Some(true)),
            "an unread module is not a yes"
        );
        assert!(
            !configuration_only_execution_confirmed(false, true, true, Some(true), Some(true)),
            "a sitting with positions is not completed by this predicate"
        );
    }
}

#[cfg(test)]
mod native_perp_template_tests {
    use super::*;
    fn template() -> PackageManifest {
        let mut m: PackageManifest = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap();
        m.metadata.permission_template = Some(PermissionTemplate {
            kind: PermissionTemplateKind::HyperliquidNativePerpsV1,
        });
        m
    }
    #[test]
    fn native_market_opt_in_preserves_reviewed_source_and_prototype_contract() {
        let m = template();
        validate_permission_template(&m).unwrap();
        let mut corrected = m.clone();
        corrected.metadata.integrations_ref = Some(crate::perp_markets::REVIEWED_SOURCES[1].into());
        validate_permission_template(&corrected).unwrap();
        corrected.metadata.integrations_ref =
            Some(format!("{}0", crate::perp_markets::REVIEWED_SOURCES[1]));
        assert!(validate_permission_template(&corrected).is_err());
        for change in 0..8 {
            let mut bad = m.clone();
            match change {
                0 => bad.package_id = "dialectic/erc20-transfers".into(),
                1 => {
                    bad.metadata.integrations_ref =
                        Some("Meph1587/hypercore-integrations@main".into())
                }
                2 => {
                    let section = bad.chains.values().next().unwrap().clone();
                    bad.chains.insert("8453".into(), section);
                }
                3 => {
                    bad.directions
                        .insert("add_api_wallet".into(), "neutral".into());
                }
                4 => bad.egress.push("place_limit_order".into()),
                5 => {
                    bad.chains.values_mut().next().unwrap().positions[1]
                        .vars
                        .insert("asset".into(), serde_json::json!("5"));
                }
                6 => {
                    bad.chains.values_mut().next().unwrap().positions[1]
                        .vars
                        .insert(
                            "sz_scale_factor".into(),
                            serde_json::json!("${runtime.scale}"),
                        );
                }
                _ => {
                    bad.chains.values_mut().next().unwrap().positions[0]
                        .vars
                        .insert("dex".into(), serde_json::json!("1"));
                }
            }
            assert!(
                validate_permission_template(&bad).is_err(),
                "mutation {change}"
            );
        }
    }
    /// The template plus position 1104, the sell-only HYPE spot sale, on the
    /// reviewed spot-sale source.
    fn with_spot_sale() -> PackageManifest {
        let mut m = template();
        m.metadata.integrations_ref = Some(crate::perp_markets::SPOT_SALE_SOURCES[0].into());
        m.directions.insert(
            crate::perp_markets::SPOT_SALE_VERB.into(),
            crate::perp_markets::SPOT_SALE_DIRECTION.into(),
        );
        let section = m.chains.values_mut().next().unwrap();
        let mut p = section.positions[3].clone();
        p.instruction_key = crate::perp_markets::SPOT_SALE_KEY.into();
        p.position_id = "1104".into();
        p.vars = [
            ("label", "HYPE/USDC spot sale"),
            ("asset", "10107"),
            ("sz_scale_factor", "1000000"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
        .collect();
        section.positions.push(p);
        m
    }
    #[test]
    fn the_spot_sale_prototype_is_optional_on_its_source_and_nothing_else_loosens() {
        // With 1104 on the spot-sale source.
        validate_permission_template(&with_spot_sale()).unwrap();
        // Without it on the same source: exactly the eight actions.
        let mut plain = template();
        plain.metadata.integrations_ref = Some(crate::perp_markets::SPOT_SALE_SOURCES[0].into());
        validate_permission_template(&plain).unwrap();
        // The old sources keep exactly the eight actions.
        for source in crate::perp_markets::REVIEWED_SOURCES {
            let mut m = template();
            m.metadata.integrations_ref = Some(source.into());
            validate_permission_template(&m).unwrap();
            let mut spot = with_spot_sale();
            spot.metadata.integrations_ref = Some(source.into());
            assert!(validate_permission_template(&spot).is_err(), "{source}");
        }
        for change in 0..9 {
            let mut bad = with_spot_sale();
            let section = bad.chains.values_mut().next().unwrap();
            match change {
                // The action without the position, or the position without it.
                0 => {
                    section.positions.pop();
                }
                1 => {
                    bad.directions.remove(crate::perp_markets::SPOT_SALE_VERB);
                }
                // Any other direction.
                2 => {
                    bad.directions
                        .insert(crate::perp_markets::SPOT_SALE_VERB.into(), "neutral".into());
                }
                // Another market or scale.
                3 => {
                    section.positions[4]
                        .vars
                        .insert("asset".into(), serde_json::json!("10150"));
                }
                4 => {
                    section.positions[4]
                        .vars
                        .insert("sz_scale_factor".into(), serde_json::json!("100000"));
                }
                // A second spot sale in place of a perp market.
                5 => {
                    section.positions[3] = section.positions[4].clone();
                    section.positions[3].position_id = "1105".into();
                }
                // Extra vars, tags or an egress listing.
                6 => {
                    section.positions[4]
                        .vars
                        .insert("dex".into(), serde_json::json!("1"));
                }
                7 => section.positions[4].tags.push("spot".into()),
                _ => bad.egress.push(crate::perp_markets::SPOT_SALE_VERB.into()),
            }
            assert!(
                validate_permission_template(&bad).is_err(),
                "mutation {change}"
            );
        }
    }
    /// The template plus position 1105, the bounded HYPE spot buy, on a source
    /// that carries it (the tests' stand-in for the reviewed pin).
    fn with_spot_buy() -> PackageManifest {
        let mut m = template();
        m.metadata.integrations_ref = Some(crate::perp_markets::SPOT_BUY_SOURCES[0].into());
        m.directions.insert(
            crate::perp_markets::SPOT_BUY_VERB.into(),
            crate::perp_markets::SPOT_BUY_DIRECTION.into(),
        );
        let section = m.chains.values_mut().next().unwrap();
        let mut p = section.positions[3].clone();
        p.instruction_key = crate::perp_markets::SPOT_BUY_KEY.into();
        p.position_id = "1105".into();
        p.vars = [
            ("label", "HYPE gas for withdraws"),
            ("asset", "10107"),
            ("sz_scale_factor", "1000000"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
        .collect();
        section.positions.push(p);
        m
    }
    /// On the reviewed main, the four base prototypes, the sale and the buy
    /// validate together, with the eight base actions plus `sell_spot: decrease`
    /// and `buy_spot: increase`.
    #[test]
    fn the_base_prototypes_the_sale_and_the_buy_validate_together_on_the_pinned_tree() {
        let pinned = crate::perp_markets::SPOT_BUY_SOURCES[0];
        let mut m = with_spot_buy();
        let sale = with_spot_sale().chains.values().next().unwrap().positions[4].clone();
        m.chains.values_mut().next().unwrap().positions.push(sale);
        m.directions.insert(
            crate::perp_markets::SPOT_SALE_VERB.into(),
            crate::perp_markets::SPOT_SALE_DIRECTION.into(),
        );
        m.metadata.integrations_ref = Some(pinned.into());
        validate_permission_template(&m).unwrap();
        assert_eq!(m.directions.len(), 10);
        assert_eq!(m.directions["sell_spot"], "decrease");
        assert_eq!(m.directions["buy_spot"], "increase");
        // Each opt-in alone, and the base alone, also validate on it.
        validate_permission_template(&with_spot_buy()).unwrap();
        let mut sale_only = with_spot_sale();
        sale_only.metadata.integrations_ref = Some(pinned.into());
        validate_permission_template(&sale_only).unwrap();
        let mut base = template();
        base.metadata.integrations_ref = Some(pinned.into());
        validate_permission_template(&base).unwrap();
        // On the older sale tree the buy still refuses the whole manifest.
        let mut old = m.clone();
        old.metadata.integrations_ref = Some(crate::perp_markets::SPOT_SALE_SOURCES[0].into());
        assert!(validate_permission_template(&old).is_err());
        // Dropping either action while its prototype stays refuses.
        for verb in ["sell_spot", "buy_spot"] {
            let mut bad = m.clone();
            bad.directions.remove(verb);
            assert!(validate_permission_template(&bad).is_err(), "{verb}");
        }
    }
    #[test]
    fn the_spot_buy_prototype_is_optional_on_its_source_and_nothing_else_loosens() {
        validate_permission_template(&with_spot_buy()).unwrap();
        // Without it on the same source: exactly the eight actions.
        let mut plain = template();
        plain.metadata.integrations_ref = Some(crate::perp_markets::SPOT_BUY_SOURCES[0].into());
        validate_permission_template(&plain).unwrap();
        // Every other source refuses it: the older reviewed trees and any
        // unlisted ref.
        for source in crate::perp_markets::REVIEWED_SOURCES
            .iter()
            .chain(
                crate::perp_markets::SPOT_SALE_SOURCES
                    .iter()
                    .filter(|s| !crate::perp_markets::SPOT_BUY_SOURCES.contains(s)),
            )
            .copied()
            .chain([
                "Meph1587/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a1",
                "Meph1587/hypercore-integrations@main",
            ])
        {
            let mut buy = with_spot_buy();
            buy.metadata.integrations_ref = Some(source.to_string());
            assert!(validate_permission_template(&buy).is_err(), "{source}");
            let mut base = template();
            if !crate::perp_markets::is_reviewed_source(source) {
                base.metadata.integrations_ref = Some(source.to_string());
                assert!(validate_permission_template(&base).is_err(), "{source}");
            }
        }
        for change in 0..16 {
            let mut bad = with_spot_buy();
            let section = bad.chains.values_mut().next().unwrap();
            let var = |section: &mut ChainSection, k: &str, v: serde_json::Value| {
                section.positions[4].vars.insert(k.into(), v);
            };
            match change {
                // The action without the position, or the position without it.
                0 => {
                    section.positions.pop();
                }
                1 => {
                    bad.directions.remove(crate::perp_markets::SPOT_BUY_VERB);
                }
                // Any other direction.
                2 => {
                    bad.directions
                        .insert(crate::perp_markets::SPOT_BUY_VERB.into(), "neutral".into());
                }
                // Another market or scale.
                3 => var(section, "asset", serde_json::json!("10150")),
                4 => var(section, "sz_scale_factor", serde_json::json!("100000")),
                // A templated market var, or a fixed size the leaf no longer
                // takes (the agent chooses it).
                5 => var(section, "asset", serde_json::json!("${runtime.asset}")),
                6 => var(section, "sz", serde_json::json!("21")),
                7 => {
                    section.positions[4].vars.remove("asset");
                }
                8 => {
                    section.positions[4].vars.remove("label");
                }
                9 => var(section, "label", serde_json::json!("")),
                10 => var(section, "asset", serde_json::json!(10107)),
                11 => var(section, "sz_scale_factor", serde_json::json!("${x}")),
                // Extra vars, tags or an egress listing.
                12 => var(section, "dex", serde_json::json!("1")),
                13 => section.positions[4].tags.push("spot".into()),
                // A second buy in place of a perp market.
                14 => {
                    section.positions[3] = section.positions[4].clone();
                    section.positions[3].position_id = "1106".into();
                }
                _ => bad.egress.push(crate::perp_markets::SPOT_BUY_VERB.into()),
            }
            assert!(
                validate_permission_template(&bad).is_err(),
                "mutation {change}"
            );
        }
    }
    #[test]
    fn legacy_package_does_not_acquire_opt_in_from_loading() {
        let m: PackageManifest = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap();
        assert!(m.metadata.permission_template.is_none());
        validate_permission_template(&m).unwrap();
    }
    fn quote() -> CoreQuoteRef {
        CoreQuoteRef {
            core_token: 0,
            price_reference: Address::repeat_byte(0xb8),
            evm_decimals: 6,
        }
    }

    #[test]
    fn an_old_manifest_without_core_quote_parses_and_declares_nothing() {
        let m = template();
        assert!(m.chain_section(999).unwrap().core_quote.is_none());
        assert_eq!(declared_core_quote([&m], 999), Ok(None));
        for fixture in [
            include_str!("../../tests/fixtures/signed-manifests/dialectic-usd-yield.manifest.json"),
            include_str!(
                "../../tests/fixtures/signed-manifests/dialectic-starter-kit.manifest.json"
            ),
        ] {
            let old: PackageManifest = serde_json::from_str(fixture).unwrap();
            assert!(old.chains.values().all(|s| s.core_quote.is_none()));
        }
    }

    #[test]
    fn the_native_template_accepts_a_signed_quote_and_reviewed_feed_routes_only() {
        let mut m = template();
        m.chains.values_mut().next().unwrap().core_quote = Some(quote());
        validate_permission_template(&m).unwrap();
        let mut zero = m.clone();
        zero.chains.values_mut().next().unwrap().core_quote = Some(CoreQuoteRef {
            price_reference: Address::ZERO,
            ..quote()
        });
        assert!(validate_permission_template(&zero).is_err());
        let feed: RuntimeRequirement = serde_json::from_value(serde_json::json!({
            "type": "feed_route", "who": "safe_owner",
            "check": {"fn": "isFeedRouteRegistered(address)", "args": ["0xb8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8"], "expect": "true"},
            "set": {"fn": "setFeedRoute(address,address,uint256,address,uint256)", "args": ["0xb8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8", "0x0101010101010101010101010101010101010101", "108000", "0x0000000000000000000000000000000000000000", "0"]}
        }))
        .unwrap();
        let mut with_feed = m.clone();
        with_feed
            .chains
            .values_mut()
            .next()
            .unwrap()
            .runtime_requirements = vec![feed.clone()];
        validate_permission_template(&with_feed).unwrap();
        let mut other = feed;
        other.req_type = "swapper".into();
        let mut with_other = m.clone();
        with_other
            .chains
            .values_mut()
            .next()
            .unwrap()
            .runtime_requirements = vec![other];
        assert!(validate_permission_template(&with_other).is_err());
        assert!(
            serde_json::from_value::<CoreQuoteRef>(serde_json::json!({
                "core_token": 0, "price_reference": "0xb8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8b8",
                "evm_decimals": 6, "typo": 1
            }))
            .is_err(),
            "an unknown subfield refuses"
        );
    }

    #[test]
    fn two_packages_declaring_different_references_conflict() {
        let mut a = template();
        a.chains.values_mut().next().unwrap().core_quote = Some(quote());
        let mut b = a.clone();
        assert_eq!(declared_core_quote([&a, &b], 999), Ok(Some(quote())));
        b.chains.values_mut().next().unwrap().core_quote = Some(CoreQuoteRef {
            price_reference: Address::repeat_byte(0x55),
            ..quote()
        });
        assert_eq!(
            declared_core_quote([&a, &b], 999),
            Err("core_quote_reference_conflict")
        );
    }
}

#[cfg(test)]
#[path = "market_data_tests.rs"]
mod market_data_tests;

/// The curator-signed `protective_orders` declaration.
#[cfg(test)]
mod protective_orders_manifest_tests {
    use super::*;

    fn template() -> PackageManifest {
        let mut m: PackageManifest = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap();
        m.metadata.permission_template = Some(PermissionTemplate {
            kind: PermissionTemplateKind::HyperliquidNativePerpsV1,
        });
        m
    }
    fn declared(v: serde_json::Value) -> PackageManifest {
        let mut m = template();
        m.chains.get_mut("999").unwrap().protective_orders =
            Some(serde_json::from_value(v).expect("shape parses"));
        m
    }
    fn good() -> serde_json::Value {
        serde_json::json!({"kinds": ["tp", "sl"], "reduce_only": true, "grouping": "positionTpsl"})
    }

    #[test]
    fn a_manifest_without_the_field_declares_nothing_and_still_validates() {
        let m = template();
        assert!(m.chain_section(999).unwrap().protective_orders.is_none());
        validate_permission_template(&m).unwrap();
        assert_eq!(declared_protective_orders([&m], 999), Ok(None));
    }

    #[test]
    fn the_declared_shape_is_accepted_with_and_without_a_curator_slippage() {
        let m = declared(good());
        validate_permission_template(&m).unwrap();
        let got = declared_protective_orders([&m], 999).unwrap().unwrap();
        assert_eq!(got.market_slippage_bps, None);
        assert!(got.allows(ProtectiveKind::StopLoss) && got.allows(ProtectiveKind::TakeProfit));
        let mut v = good();
        v["market_slippage_bps"] = serde_json::json!(500);
        v["kinds"] = serde_json::json!(["sl"]);
        let m = declared(v);
        validate_permission_template(&m).unwrap();
        let got = declared_protective_orders([&m], 999).unwrap().unwrap();
        assert_eq!(got.market_slippage_bps, Some(500));
        assert!(got.allows(ProtectiveKind::StopLoss) && !got.allows(ProtectiveKind::TakeProfit));
        // The default for markets the package doesn't list, alone or beside the
        // listed one.
        let mut v = good();
        v["unlisted_market_slippage_bps"] = serde_json::json!(100);
        let m = declared(v.clone());
        validate_permission_template(&m).unwrap();
        let got = declared_protective_orders([&m], 999).unwrap().unwrap();
        assert_eq!(got.unlisted_market_slippage_bps, Some(100));
        assert_eq!(got.market_slippage_bps, None);
        v["market_slippage_bps"] = serde_json::json!(500);
        let got = declared_protective_orders([&declared(v)], 999)
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.market_slippage_bps, got.unlisted_market_slippage_bps),
            (Some(500), Some(100))
        );
        // `na` is the other grouping Orbit knows.
        let mut v = good();
        v["grouping"] = serde_json::json!("na");
        validate_permission_template(&declared(v)).unwrap();
    }

    /// The manifest is REFUSED, not just ignored, unless it says reduce-only
    /// and names a grouping Orbit knows. Shape only: no Orbit numbers.
    #[test]
    fn a_manifest_that_is_not_reduce_only_or_names_an_unknown_grouping_is_refused() {
        let mutations: Vec<(&str, serde_json::Value)> = vec![
            (
                "reduce_only false",
                serde_json::json!({"kinds": ["tp","sl"], "reduce_only": false, "grouping": "positionTpsl"}),
            ),
            (
                "unknown grouping",
                serde_json::json!({"kinds": ["tp","sl"], "reduce_only": true, "grouping": "normalTpsl"}),
            ),
            (
                "empty grouping",
                serde_json::json!({"kinds": ["tp","sl"], "reduce_only": true, "grouping": ""}),
            ),
            (
                "no kinds",
                serde_json::json!({"kinds": [], "reduce_only": true, "grouping": "positionTpsl"}),
            ),
            (
                "unknown kind",
                serde_json::json!({"kinds": ["tp","trailing"], "reduce_only": true, "grouping": "positionTpsl"}),
            ),
            (
                "duplicate kind",
                serde_json::json!({"kinds": ["sl","sl"], "reduce_only": true, "grouping": "positionTpsl"}),
            ),
            (
                "zero slippage",
                serde_json::json!({"kinds": ["sl"], "reduce_only": true, "grouping": "positionTpsl", "market_slippage_bps": 0}),
            ),
            (
                "slippage of the whole price",
                serde_json::json!({"kinds": ["sl"], "reduce_only": true, "grouping": "positionTpsl", "market_slippage_bps": 10000}),
            ),
            (
                "zero unlisted-market slippage",
                serde_json::json!({"kinds": ["sl"], "reduce_only": true, "grouping": "positionTpsl", "unlisted_market_slippage_bps": 0}),
            ),
            (
                "unlisted-market slippage of the whole price",
                serde_json::json!({"kinds": ["sl"], "reduce_only": true, "grouping": "positionTpsl", "unlisted_market_slippage_bps": 10000}),
            ),
        ];
        for (name, v) in mutations {
            let m = declared(v);
            assert!(
                validate_permission_template(&m).is_err(),
                "{name} must refuse the manifest"
            );
        }
        // Missing reduce_only, or an unknown subfield, does not even parse.
        for v in [
            serde_json::json!({"kinds": ["sl"], "grouping": "positionTpsl"}),
            serde_json::json!({"kinds": ["sl"], "reduce_only": true, "grouping": "positionTpsl", "is_market": true}),
        ] {
            assert!(serde_json::from_value::<ProtectiveOrders>(v).is_err());
        }
    }

    /// Only the reviewed native-perp template may carry it: elsewhere it would
    /// name markets the package does not have.
    #[test]
    fn only_the_native_perp_template_may_declare_protective_orders() {
        let mut m = declared(good());
        m.metadata.permission_template = None;
        assert!(validate_permission_template(&m).is_err());
    }

    #[test]
    fn two_packages_declaring_differently_conflict() {
        let a = declared(good());
        let b = a.clone();
        assert!(declared_protective_orders([&a, &b], 999).unwrap().is_some());
        let mut v = good();
        v["market_slippage_bps"] = serde_json::json!(300);
        let c = declared(v);
        assert_eq!(
            declared_protective_orders([&a, &c], 999),
            Err("protective_orders_conflict")
        );
        // A declaration that fails the shape check is never returned, even
        // if a caller skipped validation.
        let mut bad = template();
        bad.chains.get_mut("999").unwrap().protective_orders = Some(ProtectiveOrders {
            kinds: vec!["sl".into()],
            reduce_only: false,
            grouping: "positionTpsl".into(),
            market_slippage_bps: None,
            unlisted_market_slippage_bps: None,
        });
        assert_eq!(
            declared_protective_orders([&bad], 999),
            Err("protective_orders_invalid")
        );
    }

    /// The perp markets a package covers are its reviewed prototypes' assets.
    #[test]
    fn the_covered_markets_are_the_packages_own_perp_prototypes() {
        let m = declared(good());
        assert_eq!(protective_markets(&m, 999), vec![0, 1, 159]);
    }

    /// An older client keeps installing: its chain section has no
    /// deny_unknown_fields, so the new field is ignored rather than refused, and
    /// its native-perp validation reads nothing it adds.
    #[test]
    fn a_v011_chain_section_ignores_the_new_field() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct ChainSection011 {
            #[serde(default)]
            positions: Vec<PackagePosition>,
            #[serde(default)]
            feed: Option<FeedBlock>,
            #[serde(default)]
            runtime_requirements: Vec<RuntimeRequirement>,
            #[serde(default)]
            config: BTreeMap<String, String>,
            #[serde(default)]
            core_quote: Option<CoreQuoteRef>,
        }
        let mut v: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap();
        v["chains"]["999"]["protective_orders"] = good();
        let old: ChainSection011 =
            serde_json::from_value(v["chains"]["999"].clone()).expect("0.1.1 ignores the field");
        assert_eq!(old.positions.len(), 4);
        // The current code reads the same section with the field.
        let new: ChainSection = serde_json::from_value(v["chains"]["999"].clone()).unwrap();
        assert!(new.protective_orders.is_some());
    }
}

#[cfg(test)]
#[path = "hip3_block_tests.rs"]
pub(crate) mod hip3_block_tests;

/// Whether `offered` is a strictly older dotted numeric version than
/// `installed` ("0.2.0" < "0.3.0"; a leading "v" and any "-pre"/"+build"
/// suffix are ignored). Anything that does not parse is not called older, so
/// an odd version string never blocks an install.
pub(crate) fn version_is_older(offered: &str, installed: &str) -> bool {
    fn parts(v: &str) -> Option<Vec<u64>> {
        let v = v.trim().trim_start_matches('v');
        let core = v.split(['-', '+']).next()?;
        core.split('.').map(|p| p.parse::<u64>().ok()).collect()
    }
    let (Some(mut a), Some(mut b)) = (parts(offered), parts(installed)) else {
        return false;
    };
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a < b
}

#[cfg(test)]
mod version_is_older_tests {
    use super::version_is_older;

    #[test]
    fn compares_dotted_numeric_versions() {
        assert!(version_is_older("0.2.0", "0.3.0"));
        assert!(version_is_older("0.9.9", "0.10.0"));
        assert!(version_is_older("1.2", "1.2.1"));
        assert!(version_is_older("v1.0.0", "1.0.1-rc.1"));
        assert!(!version_is_older("0.3.0", "0.3.0"));
        assert!(!version_is_older("0.4.0", "0.3.0"));
        assert!(!version_is_older("1.2.0", "1.2"));
        assert!(!version_is_older("weird", "0.3.0"));
        assert!(!version_is_older("0.2.0", ""));
    }
}
