//! `audit_package`: independent, evidence-based verification of a package's
//! CLAIMS. Signature verification proves the manifest is the curator's; this
//! module re-verifies what the manifest says against the chain and the feed.
//!
//! Layered: L1 manifest hygiene (pure) → L2 on-chain venue truth →
//! L3 feed health vs declaration → L4 machine fit → L5 accounting probes.
//! Transport failures are `unverified`, NEVER `failed`: the verdict always
//! distinguishes "claim false" from "could not check".

use std::collections::BTreeSet;

use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use serde::Serialize;

use crate::chain::RootProvider;

use super::{PackageManifest, PackagePosition};

/// The one venue verifier Orbit can run: an ERC-4626-class probe
/// (`vault_address` + `asset_address`). Which positions get it is the
/// curator's declaration (`verifier: "erc4626"`), not an Orbit-side protocol
/// list.
const VERIFIER_ERC4626: &str = "erc4626";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSeverity {
    /// Informational — noted, never blocks.
    Info,
    /// Loud warning — presented before install, does not block by itself.
    Warn,
    /// Claim-false / malformed — blocks install without accept_issues.
    Hard,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub layer: &'static str,
    pub severity: AuditSeverity,
    pub code: String,
    pub detail: String,
}

fn issue(layer: &'static str, severity: AuditSeverity, code: &str, detail: String) -> Issue {
    Issue {
        layer,
        severity,
        code: code.into(),
        detail,
    }
}

#[derive(Debug, Default, Serialize)]
pub struct LayerOutcome {
    pub issues: Vec<Issue>,
    /// Claims that could NOT be checked (RPC/transport) — never failures.
    pub unverified: Vec<String>,
    /// Named positive evidence ("vault 0x…: asset matches, TVL 1.2e12…").
    pub evidence: Vec<String>,
    /// Checks deliberately SKIPPED at this depth, each naming how to run it.
    /// Distinct from `unverified`: "we did not look" is not "we looked and
    /// could not tell", and neither is clean.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub not_run: Vec<String>,
    /// Positions whose kind of venue Orbit has no extra identity check for (no
    /// declared verifier, or one Orbit doesn't implement). Informational:
    /// nothing failed; the curator's signature and the module's on-chain limits
    /// still apply.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub no_identity_check: Vec<String>,
    /// Checks this Orbit could not run because of its OWN setup, not the
    /// package: a chain it has no RPC for, or no staged integrations copy to
    /// dry-check composability against. Informational; counted like `not_run`
    /// in the verdict (`verified`, never `solid`), never like `unverified`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub not_checked_here: Vec<String>,
}

/// The audit's verdict from what it found.
///
/// - `issues`: any hard issue or warning.
/// - `partially_verified`: no hard issue or warning, but a check Orbit tried
///   could not be completed (`unverified`: RPC or transport, a feed not
///   reached, no safe to fit against), OR a check failed at info severity
///   (any info code not in [`INFORMATIONAL_INFO_CODES`]).
/// - `verified`: everything that ran passed; the only gaps are optional deep
///   checks not run at this depth (`not_run`, which callers also count
///   `not_checked_here` into) or kinds of venue with no extra identity check
///   (`no_identity_check`). All stay listed as information.
/// - `solid`: everything that ran passed and nothing was skipped.
pub fn verdict<'a>(
    issues: impl IntoIterator<Item = &'a Issue>,
    unverified: usize,
    not_run: usize,
    no_identity_check: usize,
) -> &'static str {
    let (mut failed, mut info_failed) = (false, false);
    for i in issues {
        match i.severity {
            AuditSeverity::Hard | AuditSeverity::Warn => failed = true,
            AuditSeverity::Info => {
                info_failed |= !INFORMATIONAL_INFO_CODES.contains(&i.code.as_str())
            }
        }
    }
    if failed {
        "issues"
    } else if unverified > 0 || info_failed {
        "partially_verified"
    } else if not_run > 0 || no_identity_check > 0 {
        "verified"
    } else {
        "solid"
    }
}

/// The info-severity codes that are notes, not failed checks. Only these may
/// sit beside a `verified` or `solid` verdict; any other info code keeps the
/// audit partial.
pub const INFORMATIONAL_INFO_CODES: &[&str] = &[
    "signer_key_rotated",
    "served_undeclared",
    "feed_ahead_of_manifest",
    "paid_without_receiver",
    "access_legacy_shape",
];

/// Issues at info severity that are failed checks (see
/// [`INFORMATIONAL_INFO_CODES`]).
pub fn info_failures<'a>(issues: impl IntoIterator<Item = &'a Issue>) -> usize {
    issues
        .into_iter()
        .filter(|i| {
            i.severity == AuditSeverity::Info
                && !INFORMATIONAL_INFO_CODES.contains(&i.code.as_str())
        })
        .count()
}

/// How hard `audit_package` looks. The default is deliberately CHEAP.
///
/// The audit verifies the manifest's CLAIMS, not operability: the setup fork
/// test (`compose::fork_test::fork_test_positions`) opens and closes every
/// position against real bytecode, and that result outranks any
/// view-function heuristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditDepth {
    /// Identity + feed + accounting: ~3 chain reads per position.
    #[default]
    Standard,
    /// Adds the view-function heuristics and on-chain requirement probing.
    /// Slow and RPC-heavy — opt in when a package is new or suspect.
    Deep,
}

impl AuditDepth {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("deep") | Some("full") => Self::Deep,
            _ => Self::Standard,
        }
    }
    pub fn is_deep(self) -> bool {
        self == Self::Deep
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Deep => "deep",
        }
    }
}

/// The one line every skipped check carries: what was skipped, that it is
/// optional and not needed for use (the setup fork test covers operability),
/// and how to run it anyway.
pub const DEEP_HINT: &str = "not run at depth=standard (an optional deep check, not needed for use: the setup fork test opens and closes every position for real, which covers operability; to run it anyway, re-run audit_package with depth=\"deep\")";

// ── L1: manifest hygiene (pure) ─────────────────────────────────────────────

pub fn l1_hygiene(m: &PackageManifest) -> LayerOutcome {
    let mut out = LayerOutcome::default();
    // Exact membership, never an ordering comparison (see
    // SUPPORTED_MANIFEST_MAJORS): `"10" < "4"` lexically.
    let major = super::schema_major(m);
    if !super::SUPPORTED_MANIFEST_MAJORS.contains(&major) {
        out.issues.push(issue(
            "L1",
            AuditSeverity::Hard,
            "schema_version",
            format!(
                "unsupported schema_version {} (supported majors: {})",
                m.schema_version,
                super::SUPPORTED_MANIFEST_MAJORS.join(", ")
            ),
        ));
    }
    if let Err(reason) = crate::bridges::metadata::validate_manifest(m) {
        out.issues.push(issue(
            "L1",
            AuditSeverity::Hard,
            "bridge_configuration",
            reason,
        ));
    }
    if let Err(reason) = super::async_actions::validate(m) {
        out.issues.push(issue(
            "L1",
            AuditSeverity::Hard,
            "async_actions_inconsistent",
            reason,
        ));
    }
    if let Err(reason) = super::activation_steps::validate(m) {
        out.issues.push(issue(
            "L1",
            AuditSeverity::Hard,
            "activation_steps_inconsistent",
            reason,
        ));
    }
    // A `*_key` var names per-position storage. Two positions that declare the
    // same value would read and overwrite each other's state.
    for (chain_key, section) in &m.chains {
        let mut first: std::collections::BTreeMap<String, (&str, &str)> = Default::default();
        for p in &section.positions {
            for (var, value) in &p.vars {
                let Some(value) = value.as_str().filter(|_| var.ends_with("_key")) else {
                    continue;
                };
                match first.get(&value.to_ascii_lowercase()) {
                    Some((pid, first_var)) if *pid != p.position_id.as_str() => out.issues.push(issue(
                        "L1",
                        AuditSeverity::Hard,
                        "position_key_collision",
                        format!(
                            "chain {chain_key}: positions `{pid}` (`{first_var}`) and `{}` (`{var}`) \
                             declare the same storage key {value}; each position needs its own",
                            p.position_id
                        ),
                    )),
                    Some(_) => {}
                    None => {
                        first.insert(value.to_ascii_lowercase(), (p.position_id.as_str(), var.as_str()));
                    }
                }
            }
        }
    }
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    for (chain_key, section) in &m.chains {
        if chain_key.parse::<u64>().is_err() {
            out.issues.push(issue(
                "L1",
                AuditSeverity::Hard,
                "chain_key",
                format!("chains key `{chain_key}` is not a decimal chain id"),
            ));
        }
        for p in &section.positions {
            // HARD: `provenance::build` keys the position → governing-packages
            // map on this id, and `manifest_direction_for` resolves risk
            // direction by iterating those governors, so a duplicated id yields
            // a wrong governance graph upstream of the exit-coverage check.
            if !seen_ids.insert(&p.position_id) {
                out.issues.push(issue(
                    "L1",
                    AuditSeverity::Hard,
                    "duplicate_position_id",
                    format!(
                        "positionId `{}` appears more than once (chains key `{chain_key}`) — position ids key the governance map that decides which curator speaks for a position, so a duplicate resolves to the wrong package rather than to nothing",
                        p.position_id
                    ),
                ));
            }
            if U256::from_str_radix(&p.position_id, 10).is_err() {
                out.issues.push(issue("L1", AuditSeverity::Warn, "position_id_not_uint",
                    format!("positionId `{}` is not a decimal uint256 — it cannot join with rootfile accounting position ids", p.position_id)));
            }
        }
        if let Some(feed) = &section.feed {
            if !(feed.endpoint.starts_with("http://") || feed.endpoint.starts_with("https://")) {
                out.issues.push(issue(
                    "L1",
                    AuditSeverity::Hard,
                    "feed_endpoint",
                    format!(
                        "chain {chain_key}: feed endpoint `{}` is not an http(s) URL",
                        feed.endpoint
                    ),
                ));
            }
            if feed.signer_pubkey == Address::ZERO {
                out.issues.push(issue(
                    "L1",
                    AuditSeverity::Hard,
                    "feed_signer",
                    format!("chain {chain_key}: feed signer_pubkey is the zero address"),
                ));
            }
            if !matches!(feed.kind.as_str(), "full" | "prices") {
                out.issues.push(issue(
                    "L1",
                    AuditSeverity::Hard,
                    "feed_kind",
                    format!(
                        "chain {chain_key}: feed kind `{}` (expected full|prices)",
                        feed.kind
                    ),
                ));
            }
        }
    }
    // Who gets paid, read through the one shared reader so the
    // tiers[]-over-flat precedence cannot drift between call sites.
    let receivers = crate::packages::subscription_receivers(m.subscription.as_ref());
    if receivers.from_flat_shape {
        out.issues.push(issue(
            "L1",
            AuditSeverity::Warn,
            "subscription_receiver_deprecated",
            "this manifest declares a flat `subscription.receiver`; the current shape is \
             `subscription.tiers[].receiver`, one receiver per tier so a payment self-identifies \
             which tier it bought. Still read, but re-issue on tiers[] — the flat key cannot \
             express a tiered subscription at all."
                .into(),
        ));
    }
    // Manifest audits check legacy terms only. Current payment quotes verify
    // the catalog envelope and resolve its tier terms separately.
    let carries_payment_terms = matches!(
        crate::packages::access_declaration(m),
        crate::packages::AccessDeclaration::LegacySubscription
    );
    if m.metadata.tier.as_deref() == Some("paid") && carries_payment_terms {
        if receivers.declared.is_empty() {
            out.issues.push(issue(
                "L1",
                AuditSeverity::Info,
                "paid_without_receiver",
                "tier is `paid` but the manifest declares no payment receiver — expected \
                 `subscription.tiers[].receiver` (one per tier)"
                    .into(),
            ));
        }
        // EVERY paid tier needs one: a tier without a receiver is unbuyable,
        // and one shared across tiers makes the payment un-attributable.
        for r in &receivers.declared {
            let label = &r.label;
            match &r.raw {
                None => out.issues.push(issue(
                    "L1",
                    AuditSeverity::Info,
                    "paid_without_receiver",
                    format!("tier is `paid` but {label} declares no `receiver`"),
                )),
                // Quote the value as written rather than calling it "missing";
                // `"TBD"` is a known placeholder.
                Some(v) => match v.as_str().and_then(|s| s.parse::<Address>().ok()) {
                    None => out.issues.push(issue(
                        "L1",
                        AuditSeverity::Info,
                        "paid_without_receiver",
                        format!(
                            "tier is `paid` but {label} has receiver {v} — not an address. \
                                 A manifest still carrying placeholders must declare \
                                 `metadata.tier: \"free\"` until the real receivers are set."
                        ),
                    )),
                    Some(a) if a == Address::ZERO => out.issues.push(issue(
                        "L1",
                        AuditSeverity::Info,
                        "paid_without_receiver",
                        format!("tier is `paid` but {label} has the zero address as receiver"),
                    )),
                    Some(a) => out.evidence.push(format!(
                        "{label} receiver {} present (per-(package,tier) uniqueness is not locally \
                         checkable — verify out-of-band)",
                        a.to_checksum(None)
                    )),
                },
            }
        }
    }
    // Access declaration vs `metadata.tier`. Absence is its own outcome: a
    // manifest carrying neither shape is a finding, and a schema major whose
    // rules are undecided is a finding too. The match is over one exhaustive
    // enum so schema majors cannot diverge from `requires_paid_entitlement`.
    //
    // Two fields are called "tier" and are DIFFERENT AXES:
    //   * `metadata.tier`   : "free" | "paid"          (deprecated; DERIVED:
    //                         "free" iff min_tier == "free"; never an
    //                         entitlement input.)
    //   * `access.min_tier` : "free" | "basic" | "pro" (the lattice)
    // The derivation is the only bridge between them.
    match crate::packages::access_declaration(m) {
        crate::packages::AccessDeclaration::UndeclaredAtFour => {
            // WARN, not Info: `min_tier` is a bar the user must clear
            // (`rank(user) >= rank(min_tier)`). A reader that resolves an absent
            // `access` to `free` sets that bar to rank 0, so the package becomes
            // available to EVERYONE: absence fails toward MORE access. The
            // generator always emits `access`, so the omission cannot
            // distinguish "chose free" from "forgot". Orbit is not the
            // enforcement point (the curator refuses the feed), so the cost of
            // being wrong is a bad warning, not a bypass. The arm stays even
            // when the schema requires `access`, for manifests the schema never
            // gated.
            out.issues.push(issue(
                "L1",
                AuditSeverity::Warn,
                "access_undeclared",
                "schema_version 4 manifest declares no `access` block, so this package's \
                 required tier is UNKNOWN. Treating it as free would set the bar every user \
                 clears — absence resolves to the MOST PERMISSIVE reading, not the most \
                 restrictive one. The current generator always emits `access`, so this manifest \
                 was not produced by current tooling and the omission cannot distinguish `the \
                 curator chose free` from `the curator forgot`. If it is in fact a paid package, \
                 installing it will look fine here and the curator will refuse the feed with a \
                 402. Ask the curator to republish."
                    .into(),
            ));
        }
        // Schema 3 has no `access` field; no subscription block is the ordinary
        // free package of that world, so this raises nothing.
        crate::packages::AccessDeclaration::LegacyFree => {}
        crate::packages::AccessDeclaration::UndecidedMajor(other) => {
            out.issues.push(issue(
                "L1",
                AuditSeverity::Warn,
                "access_rules_undecided",
                format!(
                    "manifest is at schema major `{other}`, and whether `access` is required at \
                     that major has not been decided — so this manifest's access declaration was \
                     NOT checked. Decide it where SUPPORTED_MANIFEST_MAJORS is defined rather \
                     than letting a new major pass unexamined."
                ),
            ));
        }
        crate::packages::AccessDeclaration::MinTier(t) => {
            if crate::packages::tier_rank(&t).is_none() {
                out.issues.push(issue(
                    "L1",
                    AuditSeverity::Warn,
                    "min_tier_unknown",
                    format!(
                        "`access.min_tier` is `{t}`, which is not one of {} — entitlement cannot \
                         be evaluated, so Orbit refuses to guess whether a user qualifies",
                        crate::packages::TIERS.join(" < ")
                    ),
                ));
            }
            match m.metadata.tier.as_deref() {
                None => out.issues.push(issue("L1", AuditSeverity::Warn, "tier_missing",
                    format!("`access.min_tier` is `{t}` but `metadata.tier` is null — inconsistent metadata (report to the curator/marketplace). The two are different axes: metadata.tier is free|paid and is derived as `free` iff min_tier is `free`."))),
                Some(actual) => {
                    // The derivation dpkg applies, checked rather than trusted.
                    let expected = if t == "free" { "free" } else { "paid" };
                    if actual != expected {
                        out.issues.push(issue("L1", AuditSeverity::Warn, "tier_inconsistent",
                            format!("`access.min_tier` is `{t}` so `metadata.tier` should be `{expected}`, but it is `{actual}` — the two tier fields disagree (report to the curator/marketplace)")));
                    }
                }
            }
        }
        crate::packages::AccessDeclaration::LegacySubscription => {
            out.issues.push(issue(
                "L1",
                AuditSeverity::Info,
                "access_legacy_shape",
                "this manifest declares a `subscription` block and no `access.min_tier`. Still \
                 read — a deprecated catalog version stays resolvable — but `subscription` is \
                 superseded: a package declares which tier it belongs to and carries no payment \
                 terms."
                    .into(),
            ));
            if m.metadata.tier.is_none() {
                out.issues.push(issue("L1", AuditSeverity::Warn, "tier_missing",
                    "subscription block present but metadata.tier is null — inconsistent metadata (paid packages should assert their tier; report to the curator/marketplace)".into()));
            }
        }
    }
    if let Some(rm) = &m.recommended_mandate {
        if !matches!(rm.basis.as_str(), "nav_pct" | "absolute") {
            out.issues.push(issue(
                "L1",
                AuditSeverity::Info,
                "mandate_basis",
                format!(
                    "recommended_mandate.basis `{}` (expected nav_pct|absolute)",
                    rm.basis
                ),
            ));
        } else {
            out.evidence
                .push(format!("recommended_mandate parses (basis {})", rm.basis));
        }
    }
    if out.issues.is_empty() {
        out.evidence.push(format!(
            "manifest hygiene clean: {} chain section(s), {} position(s)",
            m.chains.len(),
            m.chains.values().map(|c| c.positions.len()).sum::<usize>()
        ));
    }
    out
}

// ── L2: on-chain venue truth ────────────────────────────────────────────────

/// One raw eth_call, classified. `Reverts` includes "selector not
/// implemented" (zero-data) — an on-chain answer; `Transport` never counts
/// against a claim.
pub enum ProbeAnswer {
    Responds(Vec<u8>),
    Reverts,
    Transport(String),
}

pub(crate) async fn probe(
    provider: &RootProvider,
    to: Address,
    sig: &str,
    args: &[String],
) -> ProbeAnswer {
    use alloy::{network::TransactionBuilder, rpc::types::TransactionRequest};
    let data = match crate::setup::dyn_call::encode_call(sig, args) {
        Ok(d) => d,
        Err(e) => return ProbeAnswer::Transport(format!("encode {sig}: {e}")),
    };
    let req = TransactionRequest::default()
        .with_kind(alloy::primitives::TxKind::Call(to))
        .with_input(data);
    match provider.call(req).await {
        Ok(bytes) if bytes.is_empty() => ProbeAnswer::Reverts, // no code / no fn
        Ok(bytes) => ProbeAnswer::Responds(bytes.to_vec()),
        Err(e) => match e.as_error_resp() {
            Some(payload) => {
                if is_revert(
                    payload.code,
                    &payload.message,
                    payload.as_revert_data().is_some(),
                ) {
                    ProbeAnswer::Reverts
                } else {
                    // Report the REAL node error so the
                    // next run says WHY, instead of a guessed cause.
                    ProbeAnswer::Transport(format!(
                        "{} (rpc code {})",
                        payload.message, payload.code
                    ))
                }
            }
            None => ProbeAnswer::Transport(e.to_string()),
        },
    }
}

/// Did the EVM answer by REVERTING, or did the node fail to run the call?
///
/// Only a revert is an answer about the venue; a node-side failure (call
/// timeout, gas cap, rate limit, pruned state) must never read as claim-false.
/// Conservative: without explicit revert evidence this returns false, because
/// a spurious `unverified` costs a re-run while a spurious `venue_bricked`
/// HARD-BLOCKS a working package.
fn is_revert(code: i64, message: &str, has_revert_data: bool) -> bool {
    // Returndata, or geth's dedicated revert code, is unambiguous.
    if has_revert_data || code == 3 {
        return true;
    }
    let m = message.to_ascii_lowercase();
    // "execution reverted" / "reverted:" / "VM Exception … revert". NOT
    // "execution aborted (timeout = 5s)", "out of gas", "429 too many
    // requests", "header not found" — those are the node, not the contract.
    [
        "revert",
        "invalid opcode",
        "invalid jump",
        "stack underflow",
        "stack overflow",
    ]
    .iter()
    .any(|needle| m.contains(needle))
}

fn word_address(bytes: &[u8]) -> Option<Address> {
    (bytes.len() >= 32).then(|| Address::from_slice(&bytes[12..32]))
}
fn word_u256(bytes: &[u8]) -> Option<U256> {
    (bytes.len() >= 32).then(|| U256::from_be_slice(&bytes[..32]))
}

fn pos_var_address(p: &PackagePosition, key: &str) -> Option<Address> {
    p.vars
        .get(key)
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse().ok())
}

/// The audit code for a management verb no rule can direct (Warn).
pub const DIRECTION_UNDECLARED: &str = "direction_undeclared";

/// Management verbs whose risk direction nothing resolves — not the
/// package's own `directions`, not the compiled table, not the name rule —
/// once per verb, sorted. Same resolver as policy and exit coverage
/// (`provenance::resolve_direction`), over this package's declarations only.
pub fn undeclared_directions<'a>(
    actions: impl Iterator<Item = (&'a str, crate::instructions::library::ActionKind)>,
    directions: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let governor = [super::provenance::PackageRef {
        package_id: String::new(),
        has_feed: false,
        directions: directions.clone(),
        egress: Vec::new(),
    }];
    let mut out: BTreeSet<String> = BTreeSet::new();
    for (name, kind) in actions {
        if kind != crate::instructions::library::ActionKind::Management {
            continue;
        }
        if super::provenance::resolve_direction(&governor, name).is_none() {
            out.insert(name.split('.').nth(1).unwrap_or(name).to_string());
        }
    }
    out.into_iter().collect()
}

/// The audit's "is this package composable" check: the same dry transpile
/// compose runs, against the pinned integrations ref. It resolves every
/// instruction template (an unknown key refuses naming the key + ref) and
/// validates fields behaviourally, sharing one code path with compose.
pub async fn dry_transpile_section(
    integrations_dir: &str,
    chain_id: u64,
    positions: &[PackagePosition],
    // The manifest's own per-chain `config` (deployment addresses): resolved
    // exactly as compose does, manifest first, seed table as fallback.
    config: &std::collections::BTreeMap<String, String>,
    // The manifest's own `directions`: the dry transpile names every
    // management verb they leave unresolved (Warn, never blocking).
    directions: &std::collections::BTreeMap<String, String>,
) -> LayerOutcome {
    let mut out = LayerOutcome::default();
    if positions.is_empty() {
        return out;
    }
    let doc = crate::compose::CaliberDoc {
        chain_id,
        package_config: config.clone(),
        // A well-formed placeholder: the dry transpile needs a caliber address
        // as a config value and never touches it on-chain.
        caliber_address: "0x0000000000000000000000000000000000000001".into(),
        positions: positions
            .iter()
            .map(|p| crate::compose::CaliberPosition {
                position_id: p.position_id.clone(),
                group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
                description: p.position_id.clone(),
                instruction_key: p.instruction_key.clone(),
                vars: p
                    .vars
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect(),
                position_tokens: p.position_tokens.clone(),
                tags: p.tags.clone(),
                source: String::new(),
                also_from: Vec::new(),
            })
            .collect(),
    };
    // The audit resolves subscriber keys with visible stand-ins (see
    // `SubscriberIdentity::for_package_audit`).
    let yaml = match crate::compose::render_caliber_yaml(
        &doc,
        integrations_dir,
        &crate::compose::SubscriberIdentity::for_package_audit(),
    ) {
        Ok(y) => y,
        Err(e) => {
            // Unknown key / missing config, named here. INFORMATIONAL: whether
            // a package composes is decided by `compose_root`, which renders and
            // transpiles for real and refuses loudly.
            out.issues.push(issue(
                "L2",
                AuditSeverity::Info,
                "does_not_compose",
                format!("package does not compose against the pinned ref: {e} — install records intent; compose_root is where this is proven, and it will refuse there"),
            ));
            return out;
        }
    };
    // Exclusive-create, unpredictable, 0700: a predictable staging path in
    // /tmp is a symlink-planting primitive.
    let work = match tempfile::Builder::new()
        .prefix(&format!("orbit-audit-dry-{chain_id}-"))
        .tempdir()
    {
        Ok(d) => d,
        Err(e) => {
            out.issues.push(issue(
                "L2",
                AuditSeverity::Warn,
                "dry_run_unavailable",
                format!("could not create a staging dir for the transpile dry-run: {e}"),
            ));
            return out;
        }
    };
    match crate::compose::transpile::transpile(integrations_dir, &yaml, work.path()).await {
        Ok((lib, _)) => {
            out.evidence
                .push("package transpiles cleanly against the pinned ref".into());
            let verbs = undeclared_directions(
                lib.iter().map(|a| (a.qualified_name.as_str(), a.kind)),
                directions,
            );
            if !verbs.is_empty() {
                out.issues.push(issue(
                    "L2",
                    AuditSeverity::Warn,
                    DIRECTION_UNDECLARED,
                    format!(
                        "no risk direction is declared or derivable for {verbs:?}: the curator's \
                         `directions` map should name each one (increase, decrease or neutral). \
                         Until it does, Orbit judges these actions by their observed effect, and \
                         composition refuses a position whose only way out is among them"
                    ),
                ));
            }
            // `work` drops → staging removed.
        }
        Err(e) => {
            // Keep the work dir and name it for diagnosis.
            let kept = work.keep();
            // INFORMATIONAL, as in the sibling arm. The kept work dir is the
            // diagnosis.
            out.issues.push(issue(
                "L2",
                AuditSeverity::Info,
                "does_not_compose",
                format!(
                    "package does not transpile against the pinned ref: {e} (inputs at {})",
                    kept.display()
                ),
            ));
        }
    }
    out
}

pub async fn l2_venues(
    provider: &RootProvider,
    chain_key: &str,
    positions: &[PackagePosition],
    depth: AuditDepth,
) -> LayerOutcome {
    let mut out = LayerOutcome::default();
    for p in positions {
        let pid = &p.position_id;
        // The curator DECLARES the verifier. Absent, or a name we do not
        // implement ⇒ `no_identity_check`: informational, never a failure and
        // never "could not check".
        match p.verifier.as_deref() {
            None => {
                out.no_identity_check.push(format!(
                    "{pid}: Orbit has no extra identity check for this kind of venue (`{}`); the curator's signature and the module's on-chain limits still apply",
                    p.instruction_key
                ));
                continue;
            }
            Some(VERIFIER_ERC4626) => {}
            Some(other) => {
                out.no_identity_check.push(format!(
                    "{pid}: Orbit has no extra identity check for this kind of venue (declared verifier `{other}` is not one Orbit implements); the curator's signature and the module's on-chain limits still apply"
                ));
                continue;
            }
        }
        let (Some(vault), Some(asset)) = (
            pos_var_address(p, "vault_address"),
            pos_var_address(p, "asset_address"),
        ) else {
            out.issues.push(issue(
                "L2",
                AuditSeverity::Hard,
                "vars_malformed",
                format!("{pid}: vault_address/asset_address missing or unparseable in vars"),
            ));
            continue;
        };
        // Code presence — a dead address is claim-false, not a warning.
        match provider.get_code_at(vault).await {
            Ok(code) if code.is_empty() => {
                out.issues.push(issue(
                    "L2",
                    AuditSeverity::Hard,
                    "venue_no_code",
                    format!("{pid}: vault {vault:?} has NO code on chain {chain_key}"),
                ));
                continue;
            }
            Ok(_) => out.evidence.push(format!(
                "{pid}: vault {vault:?} has code on chain {chain_key}"
            )),
            Err(e) => {
                out.unverified
                    .push(format!("{pid}: getCode({vault:?}): {e}"));
                continue;
            }
        }
        // asset() must equal the manifest's claim.
        match probe(provider, vault, "asset()", &[]).await {
            ProbeAnswer::Responds(b) => match word_address(&b) {
                Some(onchain) if onchain == asset => {
                    out.evidence
                        .push(format!("{pid}: vault.asset() == declared {asset:?}"));
                }
                Some(onchain) => out.issues.push(issue(
                    "L2",
                    AuditSeverity::Hard,
                    "asset_mismatch",
                    format!(
                        "{pid}: vault.asset() is {onchain:?} but the manifest claims {asset:?}"
                    ),
                )),
                None => out.issues.push(issue(
                    "L2",
                    AuditSeverity::Hard,
                    "asset_mismatch",
                    format!("{pid}: vault.asset() returned malformed data"),
                )),
            },
            ProbeAnswer::Reverts => out.issues.push(issue(
                "L2",
                AuditSeverity::Hard,
                "not_erc4626",
                format!("{pid}: vault {vault:?} does not answer asset() — not an ERC-4626 vault"),
            )),
            ProbeAnswer::Transport(e) => {
                out.unverified.push(format!("{pid}: asset(): {e}"));
                continue;
            }
        }
        // Everything below is a view-function HEURISTIC about liveness, not a
        // claim about identity, so it is opt-in and never Hard.
        if !depth.is_deep() {
            out.not_run.push(format!(
                "{pid}: venue liveness heuristics (previewDeposit/previewRedeem/maxDeposit/maxWithdraw/totalAssets/version lens) {DEEP_HINT}"
            ));
            continue;
        }
        // decimals sanity + a unit for the preview probes.
        let unit = match probe(provider, vault, "decimals()", &[]).await {
            ProbeAnswer::Responds(b) => match word_u256(&b).and_then(|d| u8::try_from(d).ok()) {
                Some(d) if d <= 36 => U256::from(10u64).pow(U256::from(u64::from(d.min(18)))),
                _ => {
                    out.issues.push(issue(
                        "L2",
                        AuditSeverity::Warn,
                        "decimals_insane",
                        format!("{pid}: vault decimals() out of sane range"),
                    ));
                    U256::from(1u64)
                }
            },
            _ => U256::from(1u64),
        };
        // Liveness heuristic: a preview that reverts is a HINT, never a
        // verdict, and never blocks install (the fork test settles operability).
        for sig in ["previewDeposit(uint256)", "previewRedeem(uint256)"] {
            match probe(provider, vault, sig, &[unit.to_string()]).await {
                ProbeAnswer::Responds(_) => out.evidence.push(format!("{pid}: {sig} responds (venue live)")),
                ProbeAnswer::Reverts => out.issues.push(issue("L2", AuditSeverity::Warn, "preview_reverts",
                    format!("{pid}: {sig} reverts — a HINT only: some vaults revert previews yet deposit and redeem fine. The setup fork test decides operability; do not treat this as a broken venue"))),
                ProbeAnswer::Transport(e) => out.unverified.push(format!("{pid}: {sig}: {e}")),
            }
        }
        // Limits readable (values advisory).
        for sig in ["maxDeposit(address)", "maxWithdraw(address)"] {
            match probe(provider, vault, sig, &[format!("{:?}", Address::ZERO)]).await {
                ProbeAnswer::Responds(_) => out
                    .evidence
                    .push(format!("{pid}: {sig} readable (advisory value)")),
                ProbeAnswer::Reverts => out.issues.push(issue(
                    "L2",
                    AuditSeverity::Warn,
                    "limits_unreadable",
                    format!(
                        "{pid}: {sig} not readable (advisory values — readability is the check)"
                    ),
                )),
                ProbeAnswer::Transport(e) => out.unverified.push(format!("{pid}: {sig}: {e}")),
            }
        }
        // TVL sanity.
        match probe(provider, vault, "totalAssets()", &[]).await {
            ProbeAnswer::Responds(b) => match word_u256(&b) {
                Some(tvl) if tvl.is_zero() => out.issues.push(issue(
                    "L2",
                    AuditSeverity::Warn,
                    "zero_tvl",
                    format!("{pid}: totalAssets() == 0 — zero-TVL venue in a curated package"),
                )),
                Some(tvl) => out.evidence.push(format!("{pid}: totalAssets() = {tvl}")),
                None => {}
            },
            ProbeAnswer::Reverts => out.issues.push(issue(
                "L2",
                AuditSeverity::Warn,
                "tvl_unreadable",
                format!("{pid}: totalAssets() reverts"),
            )),
            ProbeAnswer::Transport(e) => out.unverified.push(format!("{pid}: totalAssets(): {e}")),
        }
    }
    out
}

// ── L3: feed health vs declaration ──────────────────────────────────────────

/// Raw probe results — fetched thin, evaluated pure (testable without HTTP).
#[derive(Debug, Default)]
pub struct FeedProbe {
    /// (http status, body) of `/v1/feed?machine=audit`.
    pub feed: Option<Result<(u16, serde_json::Value), String>>,
    /// (http status, body) of `/v1/status?machine=audit`.
    pub status: Option<Result<(u16, serde_json::Value), String>>,
    /// http status of a DELIBERATE bad-key request (401 expected, distinct
    /// from 402). Only probed when a real key exists.
    pub bad_key: Option<Result<u16, String>>,
    /// Whether an api_key was actually SENT on the `/v1/feed` request. The
    /// endpoint answers 401 both for a missing key and a bogus one, so the
    /// status alone cannot tell them apart.
    pub key_sent: bool,
    /// Set when a key IS stored for this package but the shared gate held it
    /// back from this feed (issued for a different address): the plain
    /// notice, with its next step, reported instead of "no key was sent".
    /// The caller knows the curator and Safe, so it supplies the words.
    pub key_withheld: Option<String>,
}

/// The probe's requests carry `api_key` only through the shared gate
/// ([`crate::key_scope`]): to the origin it was accepted at, never in
/// cleartext. `key_sent` reports what actually went on the wire.
pub async fn fetch_feed_probe(
    endpoint: &str,
    package_id: &str,
    api_key: Option<&crate::key_scope::ScopedKey>,
) -> FeedProbe {
    let pkg = crate::feed::url_encode(package_id);
    let http = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return FeedProbe {
                feed: Some(Err(e.to_string())),
                ..Default::default()
            };
        }
    };
    let get = |url: String, key: Option<crate::key_scope::ScopedKey>| {
        let http = http.clone();
        async move {
            let req = crate::key_scope::authorize(http.get(&url), &url, key.as_ref());
            match req.send().await {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let body = crate::feed::text_capped(resp, super::catalog::FETCH_BODY_CAP)
                        .await
                        .and_then(|t| {
                            serde_json::from_str::<serde_json::Value>(&t)
                                .map_err(|_| "the answer is not JSON".to_string())
                        });
                    // A refusal needs no body. A 200 that can't be read says nothing about what
                    // the feed serves, so it is a failed read and not an empty feed.
                    match body {
                        Err(e) if code == 200 => Err(e),
                        body => Ok((code, body.unwrap_or_default())),
                    }
                }
                Err(e) => Err(e.to_string()),
            }
        }
    };
    let feed_url = format!("{endpoint}/v1/feed?package={pkg}&machine=audit");
    // Only a key the gate lets through counts as sent.
    let sent = api_key.filter(|k| {
        crate::key_scope::wire_bearer(&feed_url, crate::key_scope::bearer_for(&feed_url, k))
            .is_some()
    });
    let feed = get(feed_url.clone(), sent.cloned()).await;
    let status = get(
        format!("{endpoint}/v1/status?package={pkg}&machine=audit"),
        sent.cloned(),
    )
    .await;
    let bad_key = match sent {
        Some(_) => Some(
            get(
                feed_url.clone(),
                Some(crate::key_scope::ScopedKey::new(
                    "audit-deliberately-invalid-key",
                    endpoint,
                )),
            )
            .await
            .map(|(code, _)| code),
        ),
        None => None,
    };
    FeedProbe {
        feed: Some(feed),
        status: Some(status),
        bad_key,
        key_sent: sent.is_some(),
        key_withheld: None,
    }
}

/// When a key is held (`key_held`) but the gate sent none to this feed,
/// record the plain notice, with its next step, for [`l3_evaluate`].
pub fn note_withheld_key(probe: &mut FeedProbe, key_held: bool, curator: &str, safe: Option<&str>) {
    if key_held && !probe.key_sent {
        probe.key_withheld = Some(crate::key_scope::key_not_for_this_feed(curator, safe));
    }
}

/// The positions a package's `full` feeds are expected to serve: every
/// position of a chain section with a `full` feed, except the ones the
/// manifest declares `market_data: "none"`. The denominator of feed coverage.
pub fn feed_declared_positions(manifest: &super::PackageManifest) -> usize {
    manifest
        .chains
        .values()
        .filter(|c| c.feed.as_ref().is_some_and(|f| f.kind == "full"))
        .map(|c| {
            c.positions
                .iter()
                .filter(|p| !p.declares_no_market_data())
                .count()
        })
        .sum()
}

/// Evaluate the probe against the manifest's declarations. Pure. Without a
/// curator anchor no key rotation is honoured: only the declared key counts.
pub fn l3_evaluate(
    chain_id: u64,
    feed: &super::FeedBlock,
    declared: &[PackagePosition],
    // pid → chain for positions the package declares on OTHER chains: a
    // multi-chain feed serves all of them; out-of-scope ones are ignored
    // silently, never mismatches, never coverage.
    declared_elsewhere: &std::collections::BTreeMap<String, u64>,
    probe: &FeedProbe,
    now: i64,
) -> LayerOutcome {
    l3_evaluate_anchored(
        chain_id,
        None,
        feed,
        declared,
        declared_elsewhere,
        probe,
        now,
    )
}

/// The rotations this Orbit already accepted under an anchor, or why its
/// record of them cannot be read.
pub type StoredRotations<'a> = std::result::Result<&'a [crate::feed::keys::Rotation], &'a str>;

/// The feed keys the audit trusts: the declared key, plus the rotations this
/// Orbit already accepted for the curator (`stored`), plus what the served
/// `key_rotations` add once they verify against the manifest's curator key.
/// Built from the UNION, so a feed that stops serving a retirement cannot make
/// a retired key look valid. Refused statements are reported, never used.
fn audit_trusted_keys(
    rotation: Option<(&crate::feed::keys::Anchor, StoredRotations<'_>)>,
    feed: &super::FeedBlock,
    probe: &FeedProbe,
    out: &mut LayerOutcome,
) -> crate::feed::keys::TrustedKeys {
    use crate::feed::keys;
    let Some((anchor, stored)) = rotation else {
        return keys::TrustedKeys::declared_only(feed.signer_pubkey);
    };
    // The record of accepted rotations cannot be read, so which keys were
    // retired is unknown: trust none, exactly as the runtime does.
    let stored = match stored {
        Ok(s) => s,
        Err(why) => {
            out.issues.push(issue(
                "L3",
                AuditSeverity::Warn,
                "feed_keys_unreadable",
                format!(
                    "{} ({why}). No feed key of this package is trusted meanwhile.",
                    keys::DAMAGED_NOTE
                ),
            ));
            return keys::TrustedKeys::none(feed.signer_pubkey);
        }
    };
    let mut ok: Vec<keys::Rotation> = Vec::new();
    let mut refused: Vec<keys::Refusal> = Vec::new();
    for body in [&probe.feed, &probe.status]
        .into_iter()
        .filter_map(|r| match r {
            Some(Ok((200, body))) => Some(body),
            _ => None,
        })
    {
        // A slice, not a copy; verify_all looks at the first
        // MAX_ROTATIONS_PER_RESPONSE only. `null` or a non-list reads as none.
        let served: &[serde_json::Value] = body
            .get("key_rotations")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (o, r) = keys::verify_all(served, anchor);
        ok.extend(o);
        refused.extend(r);
    }
    let ok = keys::fold(ok);
    // One issue with a count, however many were refused.
    if !refused.is_empty() {
        let mut reasons: BTreeSet<&str> = BTreeSet::new();
        reasons.extend(refused.iter().map(|r| r.as_str()));
        out.issues.push(issue(
            "L3",
            AuditSeverity::Warn,
            "key_rotation_refused",
            format!(
                "the feed serves {} key rotation statement(s) Orbit refused ({}); they are \
                 ignored and no key they name is trusted",
                refused.len(),
                reasons.into_iter().collect::<Vec<_>>().join("; ")
            ),
        ));
    }
    if !ok.is_empty() {
        out.evidence.push(format!(
            "the feed serves {} key rotation statement(s) signed by the manifest's curator key {}",
            ok.len(),
            anchor.manifest_key.to_checksum(None)
        ));
    }
    if !stored.is_empty() {
        out.evidence.push(format!(
            "this Orbit already holds {} accepted key rotation statement(s) for this curator key",
            stored.len()
        ));
    }
    let all = keys::fold(stored.iter().cloned().chain(ok));
    keys::TrustedKeys::build(feed.signer_pubkey, &all)
}

/// [`l3_evaluate`], honouring feed key rotations signed by the installed
/// manifest's curator key.
pub fn l3_evaluate_anchored(
    chain_id: u64,
    // The installed manifest's curator anchor and the rotations this Orbit
    // already accepted under it (`FeedKeys::rotations_fresh`).
    rotation: Option<(&crate::feed::keys::Anchor, StoredRotations<'_>)>,
    feed: &super::FeedBlock,
    declared: &[PackagePosition],
    declared_elsewhere: &std::collections::BTreeMap<String, u64>,
    probe: &FeedProbe,
    now: i64,
) -> LayerOutcome {
    let mut out = LayerOutcome::default();
    let trusted = audit_trusted_keys(rotation, feed, probe, &mut out);
    let Some(feed_result) = &probe.feed else {
        out.unverified.push("feed endpoint not probed".into());
        return out;
    };
    match feed_result {
        Err(e) => out.unverified.push(format!("/v1/feed unreachable (transport): {e}")),
        Ok((402, _)) => out.issues.push(issue("L3", AuditSeverity::Warn, "subscription_lapsed",
            "/v1/feed returned 402 — the configured key's subscription is lapsed (payment state, not claim-false)".into())),
        // 401 is returned for BOTH a missing key and a bogus one, so the status
        // cannot distinguish them; Orbit knows which it sent, and the remedies
        // differ. The api_key is a TOOL ARGUMENT, not a config key, so the
        // remedy names the call.
        // A key IS stored but was held back from this feed on purpose: say
        // what happened and how to fix it instead of "supply one".
        Ok((401, _)) if !probe.key_sent && probe.key_withheld.is_some() => out.issues.push(issue("L3", AuditSeverity::Warn, "key_not_for_this_endpoint",
            probe.key_withheld.clone().unwrap_or_default())),
        Ok((401, _)) if !probe.key_sent => out.issues.push(issue("L3", AuditSeverity::Warn, "api_key_missing",
            "/v1/feed returned 401 and NO api_key was sent — this feed needs one. Supply it as a TOOL ARGUMENT: install_package(safe=…, package_id=…, api_key=…). There is no config key for it — it is stored with the install record, so audit_package picks it up afterwards. (A present-but-rejected key reports `api_key_rejected` instead; the endpoint answers 401 to both, so this distinction comes from what Orbit sent, not from the status.)".into())),
        Ok((401, _)) => out.issues.push(issue("L3", AuditSeverity::Warn, "api_key_rejected",
            "/v1/feed returned 401 and the api_key Orbit SENT was rejected — a config error, distinct from a 402 lapse. Re-supply it with install_package(safe=…, package_id=…, api_key=…), which upserts the install record.".into())),
        // An unreachable/erroring feed means the WHOLE L3 attestation
        // (coverage, signatures, freshness) is absent: `unverified`, not a
        // soft advisory.
        Ok((code, _)) if *code != 200 => out.unverified.push(format!(
            "/v1/feed returned http {code} — the L3 attestation (coverage, signatures, freshness) is ABSENT, not verified"
        )),
        Ok((_, body)) => {
            // The manifest's signer vs the one the endpoint is actually
            // running. Not redundant with `item_signature_invalid` below: that
            // one does not say WHY a payload fails to verify, and only fires
            // if items are SERVED.
            //
            // Comparison only. Signatures still verify against the manifest key,
            // never one the response supplies. A key the manifest's CURATOR key
            // endorsed in a rotation statement counts too; the feed's say-so
            // never does.
            match body.get("curator").and_then(|c| c.get("pubkey")) {
                None => out.unverified.push(
                    "/v1/feed advertises no `curator.pubkey` — cannot confirm the running signer \
                     matches the manifest's feed.signer_pubkey (an older curator server?)".into()),
                Some(v) => match v.as_str().map(str::trim) {
                    None => out.unverified.push(format!(
                        "/v1/feed `curator.pubkey` is {v}, not a string — cannot compare it \
                         against the manifest's feed.signer_pubkey")),
                    Some(s) => match s.parse::<Address>() {
                        // The REAL parse error, not a guessed cause.
                        Err(e) => out.unverified.push(format!(
                            "/v1/feed `curator.pubkey` {s:?} is not an address ({e}) — cannot \
                             compare it against the manifest's feed.signer_pubkey")),
                        // Parsed, so checksum casing can never be a false mismatch;
                        // rendered CHECKSUMMED (not `{:?}`) because manifests carry
                        // the checksummed form.
                        Ok(live) if live == feed.signer_pubkey && trusted.accepts(live, now) => {}
                        Ok(live) if trusted.accepts(live, now) => out.issues.push(issue(
                            "L3", AuditSeverity::Info, "signer_key_rotated",
                            format!(
                                "the live feed is signing with {}, which the curator key that \
                                 signed this manifest endorsed in a key rotation statement; the \
                                 manifest declares feed.signer_pubkey {}. Both verify until the \
                                 older key is retired.",
                                live.to_checksum(None),
                                feed.signer_pubkey.to_checksum(None)))),
                        Ok(live) if trusted.keys.contains_key(&live) => out.issues.push(issue(
                            "L3", AuditSeverity::Hard, "signer_key_retired",
                            format!(
                                "the live feed is signing with {}, a key the curator retired — \
                                 every signature it makes is refused. The fix belongs on the \
                                 curator's side: sign with a current key.",
                                live.to_checksum(None)))),
                        Ok(live) => out.issues.push(issue(
                            "L3", AuditSeverity::Hard, "signer_key_mismatch",
                            format!(
                                "the live feed is signing with {} but the manifest declares \
                                 feed.signer_pubkey {} and no key rotation statement signed by \
                                 the manifest's curator key endorses the live key — every \
                                 signature check against this package will fail. The curator \
                                 most likely rotated the key without publishing a rotation \
                                 statement or re-issuing the manifests; the manifest is \
                                 authoritative, so the fix belongs on the curator's side.",
                                live.to_checksum(None),
                                feed.signer_pubkey.to_checksum(None)))),
                    },
                },
            }
            let items = body.get("positions").and_then(|p| p.as_array()).cloned().unwrap_or_default();
            let mut served: BTreeSet<String> = BTreeSet::new();
            let mut with_score = 0usize;
            // What this package DECLARES, on this chain and on any other chain it
            // spans. Everything else the curator serves is handled by the
            // `served_undeclared` arm below.
            let declared_here: BTreeSet<&str> =
                declared.iter().map(|d| d.position_id.as_str()).collect();
            let mut undeclared: Vec<String> = Vec::new();
            let mut signed_by: BTreeSet<Address> = BTreeSet::new();
            for raw in &items {
                match crate::feed::recover(raw, crate::feed::DOMAIN_POSITION) {
                    Some(signer) if trusted.accepts(signer, now) => {
                        signed_by.insert(signer);
                    }
                    Some(signer) if trusted.keys.contains_key(&signer) => {
                        out.issues.push(issue("L3", AuditSeverity::Hard, "item_signature_invalid",
                            format!("a served position payload is signed by {}, a feed key the curator retired", signer.to_checksum(None))));
                        continue;
                    }
                    _ => {
                        out.issues.push(issue("L3", AuditSeverity::Hard, "item_signature_invalid",
                            format!("a served position payload does NOT verify against feed.signer_pubkey {:?}{}", feed.signer_pubkey,
                                if trusted.rotated() { " or any key the curator endorsed" } else { "" })));
                        continue;
                    }
                }
                // Two-stage parse: CORE failures carry the real serde error;
                // advisory shape problems degrade to honest omissions, the
                // position is KEPT and counted.
                //
                // INFORMATIONAL: malformed MANIFEST content is HARD (the signed
                // artifact cannot be read), but malformed FEED ITEM content is a
                // live SERVICE problem the curator fixes by redeploying, so a
                // package's acceptability must not move because a server emitted
                // a bad row. Runtime policy already treats this position's feed
                // data as absent and fails closed.
                let (p, advisory_notes) = match crate::feed::parse_position(raw) {
                    Ok(v) => v,
                    Err(e) => {
                        out.issues.push(issue("L3", AuditSeverity::Info, "item_malformed",
                            format!("a VERIFIED payload does not parse against the feed contract (core fields): {e} — the curator's SERVING state, not the signed package. Policy treats this position's feed data as unknown and fails closed at runtime.")));
                        continue;
                    }
                };
                // Which chain does this package say this position is on?
                //  * declared nowhere: not this package's position; ignored (such
                //    positions are never composed, rooted or reachable by the
                //    module).
                //  * declared, served with the WRONG chain id: hard.
                //  * declared on another chain, served with THAT chain id: out of
                //    scope for this section, ignored silently.
                let declared_on = if declared_here.contains(p.position_id.as_str()) {
                    Some(chain_id)
                } else {
                    declared_elsewhere.get(&p.position_id).copied()
                };
                let Some(declared_chain) = declared_on else {
                    undeclared.push(p.position_id.clone());
                    out.issues.push(issue("L3", AuditSeverity::Info, "served_undeclared",
                        format!("the feed serves position {} (chain {}), which this manifest does not declare on ANY chain — ignored. Nothing is chain-mismatched and nothing is wrong with the package; the curator is serving rows this version does not claim.", p.position_id, p.chain_id)));
                    continue;
                };
                if p.chain_id != declared_chain {
                    out.issues.push(issue("L3", AuditSeverity::Hard, "item_chain_mismatch",
                        format!("position {} is DECLARED on chain {declared_chain} but served with chain_id {} — the package claims this position, so its chain identity is a safety property, not metadata", p.position_id, p.chain_id)));
                    continue;
                }
                if p.chain_id != chain_id {
                    // Declared on another chain the package spans, and served
                    // correctly for it. Not this section's business.
                    continue;
                }
                if p.risk_score.is_some() {
                    with_score += 1;
                }
                // Freshness vs the DECLARED cadence.
                let cadence = feed
                    .poll
                    .as_ref()
                    .and_then(|po| po.max_age_s.or(po.feed_s.map(|f| f * 3)))
                    .unwrap_or(3600);
                // `as_of` (the source row's timestamp, nullable) and `fresh`
                // (whether that timestamp is real at all) are separate facts.
                match (p.fresh, p.as_of.as_deref()) {
                    // Age UNKNOWN: say so rather than assuming freshness.
                    (Some(false), _) | (_, None) => {
                        out.issues.push(issue("L3", AuditSeverity::Warn, "item_age_unknown",
                            format!("position {}: the curator serves no as_of (fresh=false) — the data's vintage is UNKNOWN, not current. Treat its APR/TVL as of unknown age; risk_status is still signed and binding.", p.position_id)));
                    }
                    (_, Some(raw)) => {
                        match chrono::DateTime::parse_from_rfc3339(raw) {
                            Ok(ts) => {
                                let age = now - ts.timestamp();
                                // `fresh: true` means the timestamp is REAL, not
                                // that it is recent; an older verified row must not
                                // be flagged on age alone.
                                if age > cadence as i64 {
                                    if p.fresh == Some(true) {
                                        // `fresh` is CURATOR-CONTROLLED, so suppressing
                                        // the advisory silently is not acceptable; say so
                                        // only when it actually suppresses something.
                                        out.evidence.push(format!(
                                            "position {}: as_of is {age}s old (> declared cadence \
                                             {cadence}s) but the curator asserts fresh=true, so no \
                                             staleness advisory was raised. That assertion is the \
                                             curator's; Orbit did not verify it. (Policy's \
                                             staleness rail is unaffected — it runs off feed \
                                             fetch success, not this flag.)",
                                            p.position_id));
                                    } else {
                                        out.issues.push(issue("L3", AuditSeverity::Warn, "item_stale",
                                            format!("position {}: as_of is {age}s old (> declared cadence {cadence}s)", p.position_id)));
                                    }
                                }
                            }
                            Err(e) => out.issues.push(issue("L3", AuditSeverity::Warn, "item_as_of_unparseable",
                                format!("position {}: as_of `{raw}` is not RFC3339 ({e}) — age not assessed", p.position_id))),
                        }
                    }
                }
                for n in advisory_notes {
                    out.issues.push(issue("L3", AuditSeverity::Warn, "advisory_field_omitted",
                        format!("position {} served with {}", p.position_id, n)));
                }
                served.insert(p.position_id);
            }
            // Coverage: every DECLARED position ON THIS CHAIN must be served
            // (full feeds), and a served installed-chain position the section
            // does NOT declare is a genuine flag.
            //
            // INFORMATIONAL: this is a claim about a LIVE SERVICE, not the
            // artifact, and the curator can fix it with no republish. Runtime
            // policy already fails closed on absent feed data.
            // A position the manifest declares `market_data: "none"` is not
            // expected in the feed, so its absence is not a coverage gap.
            if feed.kind == "full" {
                for d in declared {
                    if !served.contains(&d.position_id) && !d.declares_no_market_data() {
                        out.issues.push(issue("L3", AuditSeverity::Info, "coverage_missing",
                            format!("declared position `{}` is NOT served by the feed right now — the curator's serving set, not the package. Policy already treats absent feed data as unknown and fails closed at runtime.", d.position_id)));
                    }
                }
            }
            // Name version skew as version skew: a curator serving rows the
            // installed manifest does not declare is running ahead of the
            // catalog, which is one message, not N per-row findings. The feed
            // payload carries no package-version field, so this names the class
            // and the remedy without inventing a version number.
            if !undeclared.is_empty() {
                out.issues.push(issue("L3", AuditSeverity::Info, "feed_ahead_of_manifest",
                    format!(
                        "the feed serves {} position(s) the installed manifest does not declare ({}{}). That is the shape of a curator serving a NEWER package version than the catalog carries — the remedy is to publish that version, NOT to remove the package. The extras are ignored: they are never composed, never rooted, and unreachable by the module.",
                        undeclared.len(),
                        undeclared.iter().take(4).cloned().collect::<Vec<_>>().join(", "),
                        if undeclared.len() > 4 { ", …" } else { "" }
                    )));
            }
            out.evidence.push(format!(
                "/v1/feed serves {} verified position(s); risk_score present on {with_score} (advisory; absence is honest omission)",
                served.len()
            ));
            if !signed_by.is_empty() {
                out.evidence.push(format!(
                    "position payloads are signed by {}",
                    signed_by
                        .iter()
                        .map(|a| a.to_checksum(None))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }
    match &probe.status {
        Some(Ok((200, body))) => {
            let n = body
                .get("status_states")
                .and_then(|s| s.as_array())
                .map(|a| {
                    a.iter()
                        .filter(|raw| {
                            crate::feed::verify_trusted(
                                raw,
                                crate::feed::DOMAIN_STATUS,
                                &trusted,
                                now,
                            )
                        })
                        .count()
                })
                .unwrap_or(0);
            out.evidence
                .push(format!("/v1/status serves {n} verified status object(s)"));
        }
        Some(Ok((code, _))) => out
            .evidence
            .push(format!("/v1/status returned http {code}")),
        Some(Err(e)) => out
            .unverified
            .push(format!("/v1/status unreachable (transport): {e}")),
        None => {}
    }
    match &probe.bad_key {
        Some(Ok(401)) => out.evidence.push("auth discipline: deliberate bad key correctly rejected with 401".into()),
        Some(Ok(code)) => out.issues.push(issue("L3", AuditSeverity::Warn, "auth_discipline",
            format!("deliberate bad-key probe returned http {code}, expected 401 — auth may not be enforced"))),
        Some(Err(e)) => out.unverified.push(format!("bad-key probe (transport): {e}")),
        None => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::test_support::{VECTORS_ADDR, VECTORS_KEY, demo_manifest, sign_manifest};
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    fn manifest(mutator: impl FnOnce(&mut serde_json::Value)) -> PackageManifest {
        let mut v = demo_manifest("dialectic/usd-yield", Some("https://feed.example"));
        mutator(&mut v);
        sign_manifest(&mut v, VECTORS_KEY);
        serde_json::from_value(v).unwrap()
    }

    // ── access / tiering ────────────────────────────────────────────────────

    fn codes(o: &LayerOutcome) -> Vec<&str> {
        o.issues.iter().map(|i| i.code.as_str()).collect()
    }

    fn v4(v: &mut serde_json::Value, min_tier: &str, meta_tier: &str) {
        v["schema_version"] = serde_json::json!("4");
        v.as_object_mut().unwrap().remove("subscription");
        v["access"] = serde_json::json!({ "min_tier": min_tier });
        v["metadata"]["tier"] = serde_json::json!(meta_tier);
    }

    #[test]
    fn a_manifest_with_access_min_tier_is_parsed() {
        let m = manifest(|v| v4(v, "basic", "paid"));
        assert_eq!(
            crate::packages::access_declaration(&m),
            crate::packages::AccessDeclaration::MinTier("basic".into())
        );
        assert_eq!(
            crate::packages::declared_min_tier(&m).as_deref(),
            Some("basic")
        );
        assert_eq!(crate::packages::requires_paid_entitlement(&m), Some(true));
        let out = l1_hygiene(&m);
        for noisy in ["tier_missing", "tier_inconsistent", "access_undeclared"] {
            assert!(
                !codes(&out).contains(&noisy),
                "a well-formed schema-4 manifest must raise nothing about access: {:?}",
                codes(&out)
            );
        }
        // A free package is free, positively, not "no subscription block".
        let free = manifest(|v| v4(v, "free", "free"));
        assert_eq!(
            crate::packages::requires_paid_entitlement(&free),
            Some(false)
        );
    }

    /// A manifest with no `access` block (schema 4) must raise a finding: absence
    /// is its own outcome, not the same branch as a consistent declaration.
    /// Against a check repointed at `access` with the same precondition and
    /// subject, this manifest would produce none.
    #[test]
    fn the_metadata_consistency_check_fails_when_its_subject_is_missing() {
        let m = manifest(|v| {
            v["schema_version"] = serde_json::json!("4");
            // Neither shape: what a rebuild that dropped the field looks like.
            v.as_object_mut().unwrap().remove("subscription");
            v.as_object_mut().unwrap().remove("access");
            v["metadata"].as_object_mut().unwrap().remove("tier");
        });
        assert_eq!(
            crate::packages::access_declaration(&m),
            crate::packages::AccessDeclaration::UndeclaredAtFour,
            "precondition: the manifest must genuinely carry neither shape, at the major that \
             REQUIRES one — at schema 3 the same shape is a well-formed free package"
        );
        assert!(
            codes(&l1_hygiene(&m)).contains(&"access_undeclared"),
            "a schema-4 manifest carrying NEITHER `access` nor `subscription` must produce a \
             finding. If this passes silently the check has been repointed rather than \
             rewritten, and the next rename silences it again. Got: {:?}",
            codes(&l1_hygiene(&m))
        );

        // A manifest that DOES declare its access must not raise it.
        let ok = manifest(|v| v4(v, "free", "free"));
        assert!(
            !codes(&l1_hygiene(&ok)).contains(&"access_undeclared"),
            "a manifest that declares its tier must NOT be reported as undeclared"
        );

        // A schema-3 manifest with no subscription is the ordinary free package
        // of that schema, not a finding.
        let legacy_free = manifest(|v| {
            v.as_object_mut().unwrap().remove("subscription");
            v.as_object_mut().unwrap().remove("access");
        });
        assert!(
            !codes(&l1_hygiene(&legacy_free)).contains(&"access_undeclared"),
            "schema 3 has no `access` field; absence there is not a defect"
        );
    }

    /// Absence must stay distinguishable from an answer at the call site that
    /// decides something.
    ///
    /// `min_tier` is a bar the user must clear, so resolving an absent `access`
    /// to `free` sets the bar to rank 0 and absence fails toward MORE access.
    /// `tier_satisfies` and `declared_min_tier` already refuse to collapse
    /// silence into an answer; this holds that shut for the function callers
    /// gate on.
    #[test]
    fn a_manifest_that_never_declared_a_tier_does_not_read_as_free() {
        let silent = manifest(|v| {
            v["schema_version"] = serde_json::json!("4");
            v.as_object_mut().unwrap().remove("subscription");
            v.as_object_mut().unwrap().remove("access");
        });
        assert_eq!(
            crate::packages::requires_paid_entitlement(&silent),
            None,
            "a manifest that never declared a tier must answer UNKNOWN — `Some(false)` here is \
             indistinguishable from a curator who positively declared free, and it is the \
             permissive reading of a manifest nothing vouches for"
        );
        assert_eq!(crate::packages::declared_min_tier(&silent), None);

        // A curator who DID say free gets a real answer.
        let free = manifest(|v| v4(v, "free", "free"));
        assert_eq!(
            crate::packages::requires_paid_entitlement(&free),
            Some(false),
            "a positively declared free tier is an ANSWER, not silence"
        );
        let paid = manifest(|v| v4(v, "pro", "paid"));
        assert_eq!(
            crate::packages::requires_paid_entitlement(&paid),
            Some(true)
        );

        // And the audit WARNS rather than notes it.
        let out = l1_hygiene(&silent);
        let found = out
            .issues
            .iter()
            .find(|i| i.code == "access_undeclared")
            .expect("undeclared access must be reported");
        assert!(
            matches!(found.severity, AuditSeverity::Warn),
            "expected Warn, got {:?}",
            found.severity
        );
    }

    // ── the major is part of the declaration, not a second argument ─────────

    /// A schema-3 manifest with no `subscription` block said free, in the
    /// vocabulary of its own major. Reading it as UNKNOWN would ask the operator
    /// for a credential nobody needs.
    ///
    /// `None` means "we cannot say" and is reachable only from states where
    /// nobody has said; a well-formed legacy free package HAS said.
    #[test]
    fn a_schema_3_package_with_no_subscription_is_not_unknown() {
        let legacy_free = manifest(|v| {
            v["schema_version"] = serde_json::json!("3");
            // Schema 3 has no `access` field, so "free" is expressed by the
            // absence of the block that charged.
            v.as_object_mut().unwrap().remove("subscription");
            v["metadata"]["tier"] = serde_json::json!("free");
        });
        assert_eq!(
            crate::packages::requires_paid_entitlement(&legacy_free),
            Some(false),
            "a legacy free package declared itself free in its own major's vocabulary; \
             answering UNKNOWN here is what makes the agent ask for a credential nobody needs"
        );

        // The legacy PAID shape must still answer paid.
        let legacy_paid = manifest(|v| {
            v["schema_version"] = serde_json::json!("3");
        });
        assert_eq!(
            crate::packages::requires_paid_entitlement(&legacy_paid),
            Some(true),
            "the fixture carries a `subscription` block, so this is the legacy PAID shape"
        );
    }

    /// Absence at major 3 and absence at major 4 are DIFFERENT FACTS: schema 4
    /// requires `access`, so a manifest without one is malformed and nobody has
    /// said what it needs.
    #[test]
    fn a_schema_4_package_with_no_access_is_unknown() {
        let silent_at_four = manifest(|v| {
            v["schema_version"] = serde_json::json!("4");
            v.as_object_mut().unwrap().remove("subscription");
            v.as_object_mut().unwrap().remove("access");
        });
        assert_eq!(
            crate::packages::requires_paid_entitlement(&silent_at_four),
            None,
            "schema 4 requires `access`; a manifest without one is malformed, not old"
        );

        let legacy_free = manifest(|v| {
            v["schema_version"] = serde_json::json!("3");
            v.as_object_mut().unwrap().remove("subscription");
            v["metadata"]["tier"] = serde_json::json!("free");
        });
        assert_ne!(
            crate::packages::requires_paid_entitlement(&silent_at_four),
            crate::packages::requires_paid_entitlement(&legacy_free),
            "the same absent-declaration shape at two majors must not produce the same answer — \
             if it does, the major is still not part of the declaration"
        );
    }

    /// The audit and `requires_paid_entitlement` must agree on schema 3, stated
    /// as agreement so a major-blind reader fails here.
    #[test]
    fn the_audit_and_the_entitlement_helper_agree_about_schema_3() {
        let legacy_free = manifest(|v| {
            v["schema_version"] = serde_json::json!("3");
            v.as_object_mut().unwrap().remove("subscription");
            v["metadata"]["tier"] = serde_json::json!("free");
        });
        let out = l1_hygiene(&legacy_free);
        let found = codes(&out);
        for quiet in ["access_undeclared", "access_rules_undecided"] {
            assert!(
                !found.contains(&quiet),
                "the audit says a schema-3 package with no subscription is the ordinary free \
                 package of that world and raises nothing: {found:?}"
            );
        }
        assert_eq!(
            crate::packages::requires_paid_entitlement(&legacy_free),
            Some(false),
            "the audit raises nothing, so the helper must not answer UNKNOWN — that disagreement \
             IS the defect: {found:?}"
        );
    }

    /// An unsupported or absent schema major must not become indistinguishable
    /// from a supported one.
    #[test]
    fn an_unsupported_major_is_still_flagged_rather_than_defaulted() {
        let future = manifest(|v| {
            v["schema_version"] = serde_json::json!("9");
            v.as_object_mut().unwrap().remove("subscription");
            v.as_object_mut().unwrap().remove("access");
        });
        assert!(
            codes(&l1_hygiene(&future)).contains(&"access_rules_undecided"),
            "whether `access` is required at a new major has not been decided, and that must be \
             SAID rather than resolved to whichever supported major's rules are nearest: {:?}",
            codes(&l1_hygiene(&future))
        );
        assert_eq!(
            crate::packages::requires_paid_entitlement(&future),
            None,
            "an undecided major is a state where nobody has said — the one place UNKNOWN belongs"
        );
    }

    #[test]
    fn pro_entitlement_includes_basic_packages() {
        use crate::packages::tier_satisfies;
        assert_eq!(tier_satisfies("pro", "basic"), Some(true));
        assert_eq!(tier_satisfies("pro", "free"), Some(true));
        assert_eq!(tier_satisfies("pro", "pro"), Some(true));
        assert_eq!(tier_satisfies("basic", "free"), Some(true));
        assert_eq!(tier_satisfies("basic", "pro"), Some(false));
        assert_eq!(tier_satisfies("free", "basic"), Some(false));
        // An unrecognised tier is UNKNOWN, never "not entitled".
        assert_eq!(tier_satisfies("enterprise", "pro"), None);
        assert_eq!(tier_satisfies("pro", "enterprise"), None);
    }

    /// `schema_version` is an opaque string const. `"10" < "4"` lexically, so
    /// an ordering test would admit an unsupported schema.
    #[test]
    fn schema_version_is_membership_not_ordering() {
        use crate::packages::SUPPORTED_MANIFEST_MAJORS;
        assert!(SUPPORTED_MANIFEST_MAJORS.contains(&"3"));
        assert!(SUPPORTED_MANIFEST_MAJORS.contains(&"4"));
        assert!(SUPPORTED_MANIFEST_MAJORS.contains(&"5"));
        assert!(SUPPORTED_MANIFEST_MAJORS.contains(&"6"));
        assert!(!SUPPORTED_MANIFEST_MAJORS.contains(&"7"));

        // The ordering trap.
        assert!("10" < "4", "lexical ordering of majors is the trap");
        assert!(
            !SUPPORTED_MANIFEST_MAJORS.contains(&"10"),
            "membership refuses major 10; an ordering comparison would admit it"
        );

        let unknown = manifest(|v| v["schema_version"] = serde_json::json!("10"));
        assert!(
            codes(&l1_hygiene(&unknown)).contains(&"schema_version"),
            "an unsupported major must be refused, not ordered against"
        );
    }

    /// Two fields are called "tier" on different axes. Conflating them is the
    /// trap this test holds shut.
    #[test]
    fn metadata_tier_and_min_tier_are_not_confused() {
        // `paid` is a metadata.tier value and is NOT on the min_tier lattice.
        assert_eq!(crate::packages::tier_rank("paid"), None);
        assert_eq!(crate::packages::tier_rank("free"), Some(0));
        assert!(crate::packages::tier_rank("pro").is_some());

        // The derivation is checked rather than trusted.
        let wrong = manifest(|v| v4(v, "pro", "free"));
        assert!(
            codes(&l1_hygiene(&wrong)).contains(&"tier_inconsistent"),
            "min_tier `pro` with metadata.tier `free` must be reported: {:?}",
            codes(&l1_hygiene(&wrong))
        );

        // A min_tier off the lattice cannot be evaluated, and Orbit says so
        // rather than guessing entitlement.
        let bogus = manifest(|v| v4(v, "enterprise", "paid"));
        assert!(codes(&l1_hygiene(&bogus)).contains(&"min_tier_unknown"));
    }

    // ── curator-signed manifests, verified ──────────────────────────────────
    //
    // The signed bytes live in `tests/fixtures/signed-manifests/`, copied from
    // the PUBLISHED catalog (see SOURCE.md there for the re-vendor command),
    // with no injected signature, so the entitlement bar is proven to sit
    // inside the signed bytes.

    fn signed_fixture_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/signed-manifests")
    }

    /// The five packages, named rather than globbed, so a lost fixture cannot
    /// look like success.
    const SIGNED_PACKAGES: &[&str] = &[
        "dialectic-borrow",
        "dialectic-btc-yield",
        "dialectic-eth-yield",
        "dialectic-starter-kit",
        "dialectic-usd-yield",
    ];

    fn signed_manifest(pkg: &str) -> serde_json::Value {
        let p = signed_fixture_dir().join(format!("{pkg}.manifest.json"));
        let raw = std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("vendored manifest {}: {e}", p.display()));
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{pkg}: not JSON: {e}"))
    }

    /// The real path: no injected signature, no dev key, production curator:
    /// the key the shipped default pins.
    #[test]
    fn the_production_signed_manifests_verify_through_the_real_path() {
        let (_, production_curator) = crate::packages::catalog::BUILTIN_CURATOR_PINS
            .iter()
            .find(|(id, _)| *id == "dialectic")
            .expect("the shipped default pins the dialectic curator");
        for pkg in SIGNED_PACKAGES {
            let v = signed_manifest(pkg);
            let m = crate::packages::verify_manifest(&v)
                .unwrap_or_else(|e| panic!("{pkg}: real signature verification failed: {e}"));
            assert_eq!(
                format!("{:?}", m.curator.pubkey).to_lowercase(),
                production_curator.to_lowercase(),
                "{pkg}: signed by something other than the pinned production curator key — a \
                 fixture signed by a dev or retired key proves the plumbing, not the product"
            );
            let major = crate::packages::schema_major(&m);
            assert!(
                major == "4" || major == "5",
                "{pkg}: expected the published schema-4/5 documents these fixtures exist to \
                 pin, got schema {major}"
            );
        }
    }

    /// The signature is load-bearing over the field that decides entitlement:
    /// editing `min_tier` in transit must invalidate it, or a `pro` package
    /// could be served as `free`.
    #[test]
    fn tampering_min_tier_breaks_signature_recovery() {
        // `borrow` is the `pro` package — the most valuable one to downgrade.
        let mut v = signed_manifest("dialectic-borrow");
        assert_eq!(
            v["access"]["min_tier"], "pro",
            "non-vacuity: the fixture must actually be the pro package, or the tamper below \
             changes nothing worth protecting"
        );
        // It verifies BEFORE the edit, so a refusal after it is the edit's doing.
        crate::packages::verify_manifest(&v).expect("the untampered manifest must verify");

        v["access"]["min_tier"] = serde_json::json!("free");

        // `map_err`/`match` rather than `expect_err`, which Debug-prints the
        // whole PackageManifest.
        let msg = match crate::packages::verify_manifest(&v) {
            Ok(m) => panic!(
                "a downgraded min_tier VERIFIED — the entitlement bar is outside the signature. \
                 min_tier now reads {:?} on a signature that did not change.",
                crate::packages::declared_min_tier(&m)
            ),
            Err(e) => e.to_string(),
        };
        assert!(
            msg.contains("signature recovers") || msg.contains("recovery failed"),
            "the refusal must come from SIGNATURE RECOVERY, not from a shape check that would \
             also reject a well-formed downgrade: {msg}"
        );
    }

    /// The `paid_without_receiver` branch, exercised against real paid packages.
    #[test]
    fn l1_hygiene_is_clean_on_the_signed_paid_packages() {
        let mut paid_seen = 0usize;
        for pkg in SIGNED_PACKAGES {
            let v = signed_manifest(pkg);
            let m = crate::packages::verify_manifest(&v).expect("verifies");
            let tier = crate::packages::declared_min_tier(&m)
                .unwrap_or_else(|| panic!("{pkg}: no min_tier on a signed manifest"));
            assert!(
                crate::packages::tier_rank(&tier).is_some(),
                "{pkg}: min_tier `{tier}` is not on the lattice"
            );
            let expected_meta = if tier == "free" { "free" } else { "paid" };
            assert_eq!(
                m.metadata.tier.as_deref(),
                Some(expected_meta),
                "{pkg}: metadata.tier must be derived from min_tier `{tier}`"
            );
            if expected_meta == "paid" {
                paid_seen += 1;
            }

            let out = l1_hygiene(&m);
            for noisy in [
                "paid_without_receiver",
                "tier_missing",
                "tier_inconsistent",
                "access_undeclared",
                "min_tier_unknown",
                "access_rules_undecided",
                "schema_version",
            ] {
                assert!(
                    !codes(&out).contains(&noisy),
                    "{pkg}: signed manifest raises `{noisy}` — Orbit would report a published \
                     package as defective. Issues: {:?}",
                    out.issues
                        .iter()
                        .map(|i| format!("{}: {}", i.code, i.detail))
                        .collect::<Vec<_>>()
                );
            }
        }
        // Non-vacuity: `paid_without_receiver` is dormant unless something is
        // actually paid.
        assert!(
            paid_seen >= 4,
            "expected the four paid packages to exercise the dormant branch, saw {paid_seen}"
        );
    }

    /// Going stale must be LOUD, against the population Orbit actually
    /// consumes: the PUBLISHED catalog (`/v1/catalog` read with the stored
    /// access key, the same URL and bearer the tools use) and the manifest each
    /// INDEX entry's `manifest_url` resolves to, by the catalog's own rule.
    ///
    /// It goes red at a publish ceremony, when re-vendoring and the compiled-pin
    /// flip must happen in the same window. Do NOT re-vendor from staged bytes:
    /// they are signed under a key `BUILTIN_CURATOR_PINS` does not trust yet.
    ///
    /// It needs the network, so it is `#[ignore]`d and runs in the nightly lane.
    #[tokio::test]
    #[ignore = "network: fetches the PUBLISHED catalog + each vendored package's manifest"]
    async fn the_vendored_signed_manifests_have_not_drifted_from_the_published_catalog() {
        use crate::packages::catalog::{
            fetch_text_auth, manifest_bearer, resolve_manifest_url, stored_default_catalog_access,
        };

        // The stored key, or a plain stop: this check never buys one.
        let store = crate::credentials::CredentialStore::new(
            crate::settings::state_dir().join("credentials"),
        );
        let (catalog_url, bearer) = match stored_default_catalog_access(&store) {
            Ok(access) => access,
            Err(plain) => panic!("{plain}"),
        };
        let raw = match fetch_text_auth(&catalog_url, Some(&bearer)).await {
            Ok(text) => text,
            Err(e) => panic!(
                "could not read the published catalog at {catalog_url} ({e}). \
                 This is NOT a drift verdict — it is a could-not-measure, and the two \
                 have different remedies: check that the catalog host answers before \
                 treating any vendored fixture as stale."
            ),
        };
        let index: serde_json::Value =
            serde_json::from_str(&raw).expect("the published catalog is not JSON");
        let entries = index["packages"]
            .as_array()
            .expect("the published catalog has no `packages` array")
            .clone();
        // An empty or unrecognisable catalog must not pass by matching nothing.
        assert!(
            entries.len() >= SIGNED_PACKAGES.len(),
            "the published catalog lists {} entries but {} packages are vendored — \
             this check would compare almost nothing",
            entries.len(),
            SIGNED_PACKAGES.len()
        );

        let mut compared = 0usize;
        for pkg in SIGNED_PACKAGES {
            // `dialectic-borrow` (fixture name) → `dialectic/borrow` (package id).
            let id = pkg.replacen('-', "/", 1);
            let entry = entries
                .iter()
                .find(|e| e["package_id"].as_str() == Some(id.as_str()))
                .unwrap_or_else(|| panic!("{id} is vendored but not in the published catalog"));
            let latest = entry["latest"].as_str().expect("entry has no `latest`");
            let url = entry["versions"]
                .as_array()
                .and_then(|vs| vs.iter().find(|v| v["version"].as_str() == Some(latest)))
                .and_then(|v| v["manifest_url"].as_str())
                .unwrap_or_else(|| panic!("{id} {latest} has no manifest_url"));

            // The catalog's own rule: absolute `manifest_url`s as given,
            // relative ones joined onto the catalog's location.
            let resolved = resolve_manifest_url(&catalog_url, url)
                .unwrap_or_else(|e| panic!("{id}: manifest_url {url} does not resolve ({e})"));
            // The key goes only to a manifest on the catalog's own origin,
            // exactly as the product's catalog read does.
            let published = fetch_text_auth(
                &resolved,
                manifest_bearer(&resolved, &catalog_url, Some(&bearer)),
            )
            .await
            .unwrap_or_else(|e| {
                panic!("{id}: fetching {resolved} failed ({e}) — could-not-measure, not drift")
            });
            let vendored =
                std::fs::read_to_string(signed_fixture_dir().join(format!("{pkg}.manifest.json")))
                    .expect("vendored manifest");
            assert_eq!(
                vendored.trim(),
                published.trim(),
                "{pkg}: the vendored fixture no longer matches the PUBLISHED manifest \
                 ({resolved}). Upstream published a new signature or new bytes. \
                 Re-vendor from the PUBLISHED url (see \
                 tests/fixtures/signed-manifests/SOURCE.md) — and if this is the key \
                 rotation, the re-vendor and the BUILTIN_CURATOR_PINS flip belong in \
                 the same release, or Orbit ships fixtures its own pin rejects."
            );
            compared += 1;
        }
        // A guard that measured nothing must not report success.
        assert_eq!(
            compared,
            SIGNED_PACKAGES.len(),
            "only {compared} of {} vendored packages were compared",
            SIGNED_PACKAGES.len()
        );
        println!("drift: {compared} vendored manifests match the published catalog");
    }

    /// The fixture must never depend on a sibling working tree or one
    /// operator's home directory. A source check: it establishes that no
    /// absolute home path survives and that upstream reads go through
    /// `git show <ref>:`.
    #[test]
    fn the_fixture_does_not_read_any_sibling_working_tree() {
        const SRC: &str = include_str!("audit.rs");
        // Split so this line does not contain the literal it looks for.
        let home_prefix = concat!("/Us", "ers/");
        for line in SRC.lines() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            assert!(
                !code.contains(home_prefix),
                "an absolute home path is back in the fixture — green on one machine, \
                 meaningless everywhere else: {code}"
            );
        }
        assert!(
            SRC.contains("origin/main:packages/"),
            "upstream comparison must read the REF (`git show origin/main:…`), not a path into \
             the sibling checkout"
        );
    }

    // ── L1 ──────────────────────────────────────────────────────────────────

    #[test]
    fn l1_names_each_hygiene_defect() {
        // Clean demo manifest: only the position_id_not_uint warn (fixture
        // ids are strings), no hard issues.
        let clean = manifest(|_| {});
        let out = l1_hygiene(&clean);
        assert!(
            out.issues.iter().all(|i| i.severity != AuditSeverity::Hard),
            "{:?}",
            out.issues
        );

        let bad = manifest(|v| {
            v["schema_version"] = "9.0".into();
            v["chains"]["8453"]["positions"][1]["positionId"] =
                v["chains"]["8453"]["positions"][0]["positionId"].clone();
            v["chains"]["8453"]["positions"][0]["instructionKey"] = "quantum-yield-v9".into();
            v["metadata"]["tier"] = "paid".into();
            v["subscription"]
                .as_object_mut()
                .unwrap()
                .remove("receiver");
        });
        let out = l1_hygiene(&bad);
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        // Unknown instruction keys are caught by the staged-assets dry
        // transpile, not L1 hygiene.
        for expect in [
            "schema_version",
            "duplicate_position_id",
            "paid_without_receiver",
        ] {
            assert!(codes.contains(&expect), "missing {expect}: {codes:?}");
        }
        // `paid_without_receiver` is a COMMERCIAL fact: it falsifies no on-chain
        // claim, so it is reported and never gates. The other two are the
        // "unreadable" class: Orbit cannot parse the manifest at all.
        let sev = |code: &str| {
            out.issues
                .iter()
                .find(|i| i.code == code)
                .unwrap_or_else(|| panic!("{code} missing"))
                .severity
        };
        assert_eq!(sev("schema_version"), AuditSeverity::Hard);
        assert_eq!(sev("duplicate_position_id"), AuditSeverity::Hard);
        assert_eq!(sev("paid_without_receiver"), AuditSeverity::Info);
        assert_eq!(sev("position_id_not_uint"), AuditSeverity::Warn);
    }

    // ── L2 (mock provider) ──────────────────────────────────────────────────

    fn positions_one() -> Vec<PackagePosition> {
        let m = manifest(|v| {
            v["chains"]["8453"]["positions"]
                .as_array_mut()
                .unwrap()
                .truncate(1);
        });
        m.chains["8453"].positions.clone()
    }

    fn word(addr: &str) -> String {
        format!("0x{:0>64}", addr.trim_start_matches("0x"))
    }

    /// Default tier: the audit verifies IDENTITY cheaply (two chain reads per
    /// position: getCode + asset()) and stops. The venue heuristics do not fire,
    /// and their absence is REPORTED (`not_run`).
    #[tokio::test]
    async fn standard_depth_checks_identity_only_and_says_what_it_skipped() {
        use alloy::providers::ProviderBuilder;
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x6001"); // getCode
        asserter.push_success(&word("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913")); // asset() matches
        // Deliberately NO further responses queued: a third call would panic
        // the mock, so this asserts the call COUNT as well as the outcome.
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Standard).await;

        assert!(
            out.issues.is_empty(),
            "identity holds → no issues: {:?}",
            out.issues
        );
        assert!(
            out.evidence.iter().any(|e| e.contains("asset()")),
            "{:?}",
            out.evidence
        );
        assert_eq!(
            out.not_run.len(),
            1,
            "the skipped heuristics must be visible: {out:?}"
        );
        assert!(
            out.not_run[0].contains("previewDeposit"),
            "{:?}",
            out.not_run
        );
        assert!(
            out.not_run[0].contains("depth=\"deep\""),
            "{:?}",
            out.not_run
        );
        // No evidence may claim liveness at this depth.
        assert!(
            !out.evidence.iter().any(|e| e.contains("venue live")),
            "{:?}",
            out.evidence
        );
    }

    /// A dead address is still claim-false at the DEFAULT depth: the cheap tier
    /// keeps the checks that catch a wrong or lookalike vault.
    #[tokio::test]
    async fn standard_depth_still_catches_a_dead_or_wrong_vault() {
        use alloy::providers::ProviderBuilder;
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x"); // no code
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Standard).await;
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "venue_no_code" && i.severity == AuditSeverity::Hard),
            "{:?}",
            out.issues
        );

        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x6001");
        asserter.push_success(&word("0x00000000000000000000000000000000000000ff")); // wrong asset
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Standard).await;
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "asset_mismatch" && i.severity == AuditSeverity::Hard),
            "{:?}",
            out.issues
        );
    }

    /// A reverting `previewDeposit` is a HINT, never a verdict: a liveness
    /// heuristic must never outrank the fork test.
    #[tokio::test]
    async fn a_reverting_preview_is_a_warning_and_can_never_block_install() {
        use alloy::providers::ProviderBuilder;
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x6001");
        asserter.push_success(&word("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913")); // asset matches
        asserter.push_success(&word("0x12")); // decimals
        asserter.push_failure_msg("execution reverted"); // previewDeposit
        asserter.push_failure_msg("execution reverted"); // previewRedeem
        asserter.push_success(&word("0x01")); // maxDeposit
        asserter.push_success(&word("0x01")); // maxWithdraw
        asserter.push_success(&word("0x0de0b6b3a7640000")); // totalAssets
        asserter.push_success(&word("0xbb")); // MORPHO() → v1
        asserter.push_failure_msg("execution reverted"); // adapterRegistry()
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Deep).await;

        let previews: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "preview_reverts")
            .collect();
        assert_eq!(previews.len(), 2, "{:?}", out.issues);
        assert!(
            previews.iter().all(|i| i.severity == AuditSeverity::Warn),
            "{previews:?}"
        );
        assert!(
            previews[0].detail.contains("fork test"),
            "{:?}",
            previews[0].detail
        );
        assert!(
            !out.issues.iter().any(|i| i.severity == AuditSeverity::Hard),
            "a live-but-preview-shy vault must not be claim-false: {:?}",
            out.issues
        );
    }

    #[tokio::test]
    async fn l2_asset_mismatch_is_hard_claim_false() {
        use alloy::providers::ProviderBuilder;
        let asserter = alloy::transports::mock::Asserter::new();
        // getCode → nonempty; asset() → WRONG address; decimals; previews; max*; totalAssets; version markers v1,v2
        asserter.push_success(&"0x6001");
        asserter.push_success(&word("0x00000000000000000000000000000000000000ff"));
        asserter.push_success(&word("0x12")); // decimals 18
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x0de0b6b3a7640000")); // totalAssets 1e18
        asserter.push_success(&word("0xbb")); // MORPHO() responds → v1
        asserter.push_failure_msg("execution reverted"); // adapterRegistry() reverts
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Deep).await;
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(
            codes.contains(&"asset_mismatch"),
            "{codes:?} {:?}",
            out.unverified
        );
        assert!(
            out.issues
                .iter()
                .find(|i| i.code == "asset_mismatch")
                .unwrap()
                .severity
                == AuditSeverity::Hard
        );
    }

    #[tokio::test]
    async fn l2_dead_address_is_hard() {
        use alloy::providers::ProviderBuilder;
        // Dead address: getCode → 0x.
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x");
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Deep).await;
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "venue_no_code" && i.severity == AuditSeverity::Hard),
            "{:?}",
            out.issues
        );
    }

    #[tokio::test]
    async fn l2_zero_tvl_warns_and_transport_is_unverified() {
        use alloy::providers::ProviderBuilder;
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x6001");
        asserter.push_success(&word("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"));
        asserter.push_success(&word("0x12"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x00")); // totalAssets 0 → warn
        asserter.push_success(&word("0xbb"));
        asserter.push_failure_msg("execution reverted");
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Deep).await;
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "zero_tvl" && i.severity == AuditSeverity::Warn),
            "{:?}",
            out.issues
        );

        // Transport failure on getCode → unverified, no issue.
        let asserter = alloy::transports::mock::Asserter::new();
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Deep).await;
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        assert_eq!(out.unverified.len(), 1, "{:?}", out.unverified);
    }

    /// Families without an on-chain verifier are UNVERIFIED, never evidence.
    #[tokio::test]
    async fn no_verifier_families_are_unverified_not_evidence() {
        use alloy::providers::ProviderBuilder;
        let m = manifest(|v| {
            v["chains"]["8453"]["positions"][0]["instructionKey"] = "aavev3-supply".into();
            // No verifier declared ⇒ unverified: a family Orbit cannot probe is
            // honestly unchecked.
            v["chains"]["8453"]["positions"][0]
                .as_object_mut()
                .unwrap()
                .remove("verifier");
            v["chains"]["8453"]["positions"]
                .as_array_mut()
                .unwrap()
                .truncate(1);
        });
        let asserter = alloy::transports::mock::Asserter::new();
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(
            &provider,
            "8453",
            &m.chains["8453"].positions,
            AuditDepth::Deep,
        )
        .await;
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        // Informational, not "could not check".
        assert!(out.unverified.is_empty(), "{:?}", out.unverified);
        assert_eq!(
            out.no_identity_check.len(),
            1,
            "{:?}",
            out.no_identity_check
        );
        assert!(
            out.no_identity_check[0].contains("no extra identity check")
                && out.no_identity_check[0].contains("curator's signature"),
            "{}",
            out.no_identity_check[0]
        );
        assert!(
            out.evidence.is_empty(),
            "no evidence may be fabricated: {:?}",
            out.evidence
        );
    }

    /// End to end over the layer outcomes: a package with no identity check
    /// whose dry-transpile FAILED (`does_not_compose`, info severity) reads
    /// `partially_verified`, never `verified`.
    #[tokio::test]
    async fn a_failed_compose_beside_no_identity_check_is_never_verified() {
        use alloy::providers::ProviderBuilder;
        let m = manifest(|v| {
            v["chains"]["8453"]["positions"][0]
                .as_object_mut()
                .unwrap()
                .remove("verifier");
            v["chains"]["8453"]["positions"]
                .as_array_mut()
                .unwrap()
                .truncate(1);
        });
        let provider = ProviderBuilder::new()
            .connect_mocked_client(alloy::transports::mock::Asserter::new())
            .erased();
        let l2 = l2_venues(
            &provider,
            "8453",
            &m.chains["8453"].positions,
            AuditDepth::Standard,
        )
        .await;
        assert_eq!(l2.no_identity_check.len(), 1);
        let dt = LayerOutcome {
            issues: vec![issue(
                "L2",
                AuditSeverity::Info,
                "does_not_compose",
                "x".into(),
            )],
            ..Default::default()
        };
        let layers = [&l2, &dt];
        let issues = || layers.iter().flat_map(|l| &l.issues);
        let not_run: usize = layers.iter().map(|l| l.not_run.len()).sum();
        let no_identity: usize = layers.iter().map(|l| l.no_identity_check.len()).sum();
        assert_eq!(
            verdict(issues(), 0, not_run, no_identity),
            "partially_verified"
        );
        assert_eq!(info_failures(issues()), 1);
        // Without the failure the same layers are `verified`.
        assert_eq!(
            verdict(l2.issues.iter(), 0, not_run, no_identity),
            "verified"
        );
    }

    /// A position the manifest declares `market_data: "none"` is not expected
    /// in the feed: its absence is not `coverage_missing`. Without the flag the
    /// same absence is still reported.
    #[test]
    fn a_position_declared_without_curator_data_is_not_missing_coverage() {
        const PLAIN: &str = "dialectic/usd-yield-pos-a";
        const FLAGGED: &str = "dialectic/usd-yield-pos-b";
        let mut item = serde_json::json!({
            "schema_version": "1", "position_id": PLAIN, "chain_id": 8453,
            "as_of": "2026-11-30T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
        });
        let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
        let jcs = crate::feed::canonical(&item).unwrap();
        let msg = format!("{}\n{jcs}", crate::feed::DOMAIN_POSITION);
        let sig = signer.sign_message_sync(msg.as_bytes()).unwrap();
        item["signature"] = serde_json::json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
        // The feed serves the unflagged position only.
        let probe = FeedProbe {
            feed: Some(Ok((200, serde_json::json!({ "positions": [item] })))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let missing = |flag: bool| {
            let m = manifest(|v| {
                if flag {
                    v["chains"]["8453"]["positions"][1]["market_data"] = serde_json::json!("none");
                }
            });
            l3_evaluate(
                8453,
                &feed_block(),
                &m.chains["8453"].positions,
                &Default::default(),
                &probe,
                1_800_000_000,
            )
            .issues
            .into_iter()
            .filter(|i| i.code == "coverage_missing")
            .map(|i| i.detail)
            .collect::<Vec<_>>()
        };
        assert!(missing(true).is_empty(), "{:?}", missing(true));
        let unflagged = missing(false);
        assert_eq!(unflagged.len(), 1, "no flag: still reported");
        assert!(unflagged[0].contains(FLAGGED));
    }

    /// At the AUDIT layer: an unknown age must not pass SILENTLY, and a
    /// legitimately-older verified row must not be called stale on age alone.
    #[test]
    fn unknown_age_is_stated_and_a_verified_old_row_is_not_stale() {
        let declared = manifest(|_| {}).chains["8453"].positions.clone();
        let now = 1_800_000_000i64;
        let pid = &declared[0].position_id;

        let served = |as_of: serde_json::Value, fresh: serde_json::Value| {
            let mut item = serde_json::json!({
                "schema_version": "1", "position_id": pid, "chain_id": 8453,
                "as_of": as_of, "ttl_s": 600, "risk_status": "normal",
            });
            if !fresh.is_null() {
                item["fresh"] = fresh;
            }
            // Sign AFTER the shape is final: both new fields are inside the
            // signature (JCS over the payload).
            let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
            let jcs = crate::feed::canonical(&item).unwrap();
            let msg = format!("{}\n{jcs}", crate::feed::DOMAIN_POSITION);
            let sig = signer.sign_message_sync(msg.as_bytes()).unwrap();
            item["signature"] =
                serde_json::json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
            FeedProbe {
                feed: Some(Ok((200, serde_json::json!({ "positions": [item] })))),
                status: None,
                bad_key: None,
                key_sent: true,
                key_withheld: None,
            }
        };

        // as_of null + fresh:false → the age is UNKNOWN and must be SAID.
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &served(serde_json::Value::Null, serde_json::json!(false)),
            now,
        );
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"item_age_unknown"), "{:?}", out.issues);
        assert!(
            !codes.contains(&"item_stale"),
            "unknown age is not an age claim: {codes:?}"
        );

        // A verified row far older than the cadence, with fresh:true → NOT
        // stale. The curator vouches for the timestamp; age alone is not a
        // defect for a swap-sum venue.
        let old = chrono::DateTime::from_timestamp(now - 86_400, 0)
            .unwrap()
            .to_rfc3339();
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &served(serde_json::json!(old), serde_json::json!(true)),
            now,
        );
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(
            !codes.contains(&"item_stale"),
            "fresh:true must not be stale on age alone: {:?}",
            out.issues
        );
        assert!(!codes.contains(&"item_age_unknown"), "{codes:?}");
        // …but the suppression must not be SILENT: `fresh` is curator-controlled,
        // so the trace says whose claim it is.
        let vouched = out
            .evidence
            .iter()
            .find(|e| e.contains(pid.as_str()) && e.contains("fresh=true"))
            .unwrap_or_else(|| panic!("suppression not disclosed: {:?}", out.evidence));
        assert!(
            vouched.contains("did not verify"),
            "must attribute the claim to the curator: {vouched}"
        );

        // The SAME old timestamp without `fresh` keeps the age-based warning.
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &served(serde_json::json!(old), serde_json::Value::Null),
            now,
        );
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"item_stale"), "{:?}", out.issues);
    }

    /// A 400/unreachable feed is an ABSENT L3 attestation (unverified), not a
    /// soft warning.
    #[test]
    fn feed_http_error_is_unverified_not_warn() {
        let declared = manifest(|_| {}).chains["8453"].positions.clone();
        let probe = FeedProbe {
            feed: Some(Ok((400, serde_json::json!({})))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            1_800_000_000,
        );
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        assert_eq!(out.unverified.len(), 1, "{:?}", out.unverified);
        assert!(
            out.unverified[0].contains("ABSENT"),
            "{}",
            out.unverified[0]
        );
    }

    /// Only a REVERT is an answer about the venue. The node failing to run the
    /// call (the shapes free public RPCs return for gas-heavy probes like a
    /// Morpho vault's `totalAssets()`) must land in `unverified`, never as a
    /// Hard `venue_bricked`.
    #[test]
    fn node_side_failures_are_never_reverts() {
        // Genuine reverts: the contract answered.
        assert!(is_revert(3, "execution reverted", false));
        assert!(is_revert(
            -32000,
            "execution reverted: ERC4626: deposit more than max",
            false
        ));
        assert!(
            is_revert(-32000, "", true),
            "returndata alone proves a revert"
        );
        assert!(is_revert(-32000, "invalid opcode: INVALID", false));

        // The node, not the contract.
        for (code, msg) in [
            (-32000, "execution aborted (timeout = 5s)"),
            (-32000, "out of gas"),
            (-32000, "gas required exceeds allowance (30000000)"),
            (-32005, "rate limit exceeded"),
            (429, "Too Many Requests"),
            (-32000, "header not found"),
            (-32000, "missing trie node 0xabc… (path )"),
            (-32601, "the method eth_call is not available"),
            (-32603, "internal error"),
        ] {
            assert!(
                !is_revert(code, msg, false),
                "`{msg}` must be transport, not a revert"
            );
        }
    }

    /// Subscription present but tier null → inconsistent metadata warning.
    #[test]
    fn subscription_without_tier_warns() {
        let m = manifest(|v| {
            v["metadata"].as_object_mut().unwrap().remove("tier");
        });
        let out = l1_hygiene(&m);
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "tier_missing" && i.severity == AuditSeverity::Warn),
            "{:?}",
            out.issues
        );
    }

    // ── who gets paid ──────────────────────────────────────────────────────

    /// The shape the curator signs: `tiers[]`, no flat receiver.
    fn paid_with_tiers(basic: serde_json::Value, pro: serde_json::Value) -> PackageManifest {
        manifest(|v| {
            v["metadata"]["tier"] = serde_json::json!("paid");
            v["subscription"] = serde_json::json!({
                "hub_chain": 8453,
                "currency": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
                "payment_via": "caliber_position",
                "tiers": [
                    { "id": "basic", "feed_level": "basic", "receiver": basic },
                    { "id": "pro", "feed_level": "pro", "receiver": pro },
                ],
            });
        })
    }

    fn codes_of(out: &LayerOutcome, code: &str) -> Vec<String> {
        out.issues
            .iter()
            .filter(|i| i.code == code)
            .map(|i| i.detail.clone())
            .collect()
    }

    /// The tiered shape reads clean: the audit must look for `tiers[].receiver`,
    /// not only a flat key.
    #[test]
    fn a_paid_package_on_the_tiered_shape_reads_clean() {
        let a = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let b = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
        let out = l1_hygiene(&paid_with_tiers(serde_json::json!(a), serde_json::json!(b)));
        assert!(
            codes_of(&out, "paid_without_receiver").is_empty(),
            "{:?}",
            out.issues
        );
        assert!(
            codes_of(&out, "subscription_receiver_deprecated").is_empty(),
            "tiers[] is the current shape, not the deprecated one: {:?}",
            out.issues
        );
        // Evidence per tier, not one line for the whole subscription.
        for addr in [a, b] {
            assert!(
                out.evidence.iter().any(|e| e.contains(addr)),
                "no evidence for {addr}: {:?}",
                out.evidence
            );
        }
    }

    /// EVERY paid tier needs one. A tier with no receiver is unbuyable, and
    /// checking only the first would let it ship.
    #[test]
    fn every_paid_tier_needs_its_own_receiver() {
        let mut m = paid_with_tiers(
            serde_json::json!("0x70997970C51812dc3A010C7d01b50e0d17dc79C8"),
            serde_json::json!("0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC"),
        );
        m.subscription.as_mut().unwrap()["tiers"][1]
            .as_object_mut()
            .unwrap()
            .remove("receiver");
        let out = l1_hygiene(&m);
        let hits = codes_of(&out, "paid_without_receiver");
        assert_eq!(hits.len(), 1, "{:?}", out.issues);
        assert!(
            hits[0].contains("tier `pro`"),
            "must name WHICH tier: {}",
            hits[0]
        );
    }

    /// `"TBD"` is a placeholder some older versions carry. Reporting it as
    /// "missing" would send the curator hunting for an absent key; the message
    /// quotes what is actually written and names the remedy.
    #[test]
    fn the_tbd_placeholder_is_quoted_not_called_missing() {
        let out = l1_hygiene(&paid_with_tiers(
            serde_json::json!("TBD"),
            serde_json::json!("TBD"),
        ));
        let hits = codes_of(&out, "paid_without_receiver");
        assert_eq!(hits.len(), 2, "both tiers: {:?}", out.issues);
        assert!(
            hits.iter().all(|d| d.contains("TBD")),
            "must quote the value as written: {hits:?}"
        );
        assert!(
            hits.iter().all(|d| d.contains("free")),
            "must name the remedy — a placeholder manifest declares tier `free`: {hits:?}"
        );
    }

    /// The deprecated shape still reads, so older signed artifacts stay
    /// readable, but it says so.
    #[test]
    fn the_flat_shape_still_reads_and_is_flagged_deprecated() {
        let addr = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let m = manifest(|v| {
            v["metadata"]["tier"] = serde_json::json!("paid");
            v["subscription"] = serde_json::json!({ "receiver": addr });
        });
        let out = l1_hygiene(&m);
        assert!(
            codes_of(&out, "paid_without_receiver").is_empty(),
            "a valid flat receiver is still a receiver: {:?}",
            out.issues
        );
        let dep = codes_of(&out, "subscription_receiver_deprecated");
        assert_eq!(dep.len(), 1, "{:?}", out.issues);
        assert!(
            dep[0].contains("tiers[]"),
            "must name the shape to move to: {}",
            dep[0]
        );
    }

    /// A manifest carrying BOTH is on the current shape. Preferring the
    /// deprecated key would pay the wrong address.
    #[test]
    fn tiers_win_over_a_leftover_flat_receiver() {
        let tiered = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
        let stale_flat = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let m = manifest(|v| {
            v["metadata"]["tier"] = serde_json::json!("paid");
            v["subscription"] = serde_json::json!({
                "receiver": stale_flat,
                "tiers": [{ "id": "pro", "receiver": tiered }],
            });
        });
        let out = l1_hygiene(&m);
        assert!(
            out.evidence.iter().any(|e| e.contains(tiered)),
            "the tiered receiver is the live one: {:?}",
            out.evidence
        );
        assert!(
            !out.evidence.iter().any(|e| e.contains(stale_flat)),
            "the flat receiver must NOT be treated as live: {:?}",
            out.evidence
        );
    }

    /// None of this fires while the package says `free`.
    #[test]
    fn a_free_package_with_placeholder_receivers_is_not_an_issue() {
        let mut m = paid_with_tiers(serde_json::json!("TBD"), serde_json::json!("TBD"));
        m.metadata.tier = Some("free".into());
        let out = l1_hygiene(&m);
        assert!(
            codes_of(&out, "paid_without_receiver").is_empty(),
            "{:?}",
            out.issues
        );
    }

    /// Every specified L2 sub-check emits evidence (or lands in unverified): a
    /// silently-skipped check must be visible.
    #[tokio::test]
    async fn l2_emits_per_check_evidence() {
        use alloy::providers::ProviderBuilder;
        let asserter = alloy::transports::mock::Asserter::new();
        asserter.push_success(&"0x6001");
        asserter.push_success(&word("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"));
        asserter.push_success(&word("0x12"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x01"));
        asserter.push_success(&word("0x0de0b6b3a7640000"));
        asserter.push_success(&word("0xbb"));
        asserter.push_failure_msg("execution reverted");
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();
        let out = l2_venues(&provider, "8453", &positions_one(), AuditDepth::Deep).await;
        let ev = out.evidence.join("\n");
        for needle in [
            "has code",
            "asset()",
            "previewDeposit",
            "previewRedeem",
            "maxDeposit",
            "maxWithdraw",
            "totalAssets",
        ] {
            assert!(ev.contains(needle), "missing `{needle}` evidence: {ev}");
        }
    }

    // ── L3 (pure) ───────────────────────────────────────────────────────────

    fn signed_position(pid: &str, chain_id: u64, as_of: &str, key: &str) -> serde_json::Value {
        let mut p = serde_json::json!({
            "schema_version": "1", "position_id": pid, "chain_id": chain_id,
            "as_of": as_of, "ttl_s": 600, "risk_status": "normal", "risk_score": 23.0,
        });
        let signer: PrivateKeySigner = key.parse().unwrap();
        let jcs = crate::feed::canonical(&p).unwrap();
        let msg = format!("{}\n{jcs}", crate::feed::DOMAIN_POSITION);
        let sig = signer.sign_message_sync(msg.as_bytes()).unwrap();
        p["signature"] = serde_json::json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
        p
    }

    // ── undeclared feed extras never block ─────────────────────────────────

    /// Fixtures: `dialectic/usd-yield` 0.8.0 and a signed feed response served
    /// against it. The property under test is that undeclared extras never
    /// block, independent of the live endpoint.
    fn usd_yield_fixture() -> (PackageManifest, serde_json::Value) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let manifest: PackageManifest = serde_json::from_str(
            &std::fs::read_to_string(dir.join("manifest-usd-yield-0.8.0.json")).unwrap(),
        )
        .expect("the signed 0.8.0 manifest parses");
        let feed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("feed-usd-yield-23-positions.json")).unwrap(),
        )
        .expect("the signed feed response parses");
        (manifest, feed)
    }

    /// A feed serving 23 positions against a manifest declaring 19 (16 mainnet
    /// + 3 Base) must not hard-fail on the four undeclared rows: they are
    ///   informational, never composed, never rooted and unreachable by the
    ///   module.
    #[test]
    fn undeclared_feed_extras_are_informational_never_hard() {
        let (manifest, feed) = usd_yield_fixture();
        let base = manifest.chain_section(8453).expect("Base section");
        let declared_elsewhere: std::collections::BTreeMap<String, u64> = manifest
            .chain_section(1)
            .expect("mainnet section")
            .positions
            .iter()
            .map(|p| (p.position_id.clone(), 1u64))
            .collect();
        assert_eq!(base.positions.len(), 3, "0.8.0 declares 3 Base positions");
        assert_eq!(declared_elsewhere.len(), 16, "and 16 on mainnet");
        assert_eq!(
            feed["positions"].as_array().unwrap().len(),
            23,
            "the curator served 23"
        );

        let probe = FeedProbe {
            feed: Some(Ok((200, feed))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        // `now` at the response's own as_of, so staleness is not the subject.
        let now = chrono::DateTime::parse_from_rfc3339("2026-08-09T21:56:15Z")
            .unwrap()
            .timestamp();
        let out = l3_evaluate(
            8453,
            base.feed.as_ref().expect("Base feed block"),
            &base.positions,
            &declared_elsewhere,
            &probe,
            now,
        );

        let hard: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.severity == AuditSeverity::Hard)
            .collect();
        assert!(
            hard.is_empty(),
            "a signed package whose declared positions are all served must not hard-block on \
             rows it never declared: {hard:#?}"
        );

        // The four extras are NAMED, not swallowed.
        let undeclared: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "served_undeclared")
            .collect();
        assert_eq!(undeclared.len(), 4, "{:#?}", out.issues);
        for pid in [
            "133242423309628000059155946577244883881",
            "137131481056325262261473709672546587038",
            "270632538278339648881364546112173538220",
            "328119728150134240883044618159598484911",
        ] {
            assert!(
                undeclared.iter().any(|i| i.detail.contains(pid)),
                "extra `{pid}` must be named"
            );
        }

        // Said ONCE, as version skew, with the right remedy.
        let skew: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "feed_ahead_of_manifest")
            .collect();
        assert_eq!(skew.len(), 1, "{:#?}", out.issues);
        assert_eq!(skew[0].severity, AuditSeverity::Info);
        assert!(
            skew[0].detail.contains("publish that version"),
            "the remedy is publishing, never removing: {}",
            skew[0].detail
        );
        assert!(
            !skew[0].detail.contains("remove the package")
                || skew[0].detail.contains("NOT to remove"),
            "{}",
            skew[0].detail
        );

        // Coverage of the DECLARED three is unaffected.
        assert!(
            !out.issues.iter().any(|i| i.code == "coverage_missing"),
            "all three declared Base positions are served: {:#?}",
            out.issues
        );
    }

    /// Chain identity on a position the package DOES declare stays hard,
    /// asserted in BOTH directions (a position declared on Base and served as
    /// chain 1, and the reverse).
    #[test]
    fn a_declared_positions_chain_identity_is_still_hard() {
        let (manifest, _) = usd_yield_fixture();
        let base = manifest.chain_section(8453).expect("Base section");
        let declared_pid = base.positions[0].position_id.clone();

        // Take the served row for a DECLARED Base position and relabel its
        // chain: same id, wrong chain, correctly signed.
        let mut item = serde_json::json!({
            "position_id": declared_pid,
            "chain_id": 1,
            "schema_version": "1",
            "as_of": "2026-08-09T21:50:17Z",
            "ttl_s": 600,
            "risk_status": "normal",
            "fresh": true,
        });
        let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
        let jcs = crate::feed::canonical(&item).unwrap();
        let msg = format!("{}\n{jcs}", crate::feed::DOMAIN_POSITION);
        item["signature"] = serde_json::json!(format!(
            "0x{}",
            alloy::hex::encode(signer.sign_message_sync(msg.as_bytes()).unwrap().as_bytes())
        ));

        let mut block = base.feed.clone().expect("Base feed block");
        block.signer_pubkey = VECTORS_ADDR.parse().unwrap();
        let probe = FeedProbe {
            feed: Some(Ok((200, serde_json::json!({ "positions": [item] })))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let now = chrono::DateTime::parse_from_rfc3339("2026-08-09T21:56:15Z")
            .unwrap()
            .timestamp();
        let out = l3_evaluate(
            8453,
            &block,
            &base.positions,
            &Default::default(),
            &probe,
            now,
        );

        let mismatch: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "item_chain_mismatch")
            .collect();
        assert_eq!(mismatch.len(), 1, "{:#?}", out.issues);
        assert_eq!(
            mismatch[0].severity,
            AuditSeverity::Hard,
            "chain identity on a DECLARED position is safety, not metadata"
        );
        assert!(
            mismatch[0].detail.contains("DECLARED on chain 8453"),
            "the message must say which chain the package claims: {}",
            mismatch[0].detail
        );
        // It is NOT reported as an undeclared extra: different facts, different
        // codes.
        assert!(!out.issues.iter().any(|i| i.code == "served_undeclared"));
    }

    /// An `async_actions` collect verb that the package does not declare
    /// `decrease` is a HARD L1 inconsistency; a consistent declaration, and no
    /// declaration, raise nothing.
    #[test]
    fn an_async_collect_verb_not_declared_decrease_is_a_hard_inconsistency() {
        let pairs = serde_json::json!({ "morpho-vault-v1": [{ "request": ["ask_out"], "collect": "take_out" }] });
        let bad = manifest(|v| {
            v["async_actions"] = pairs.clone();
            v["directions"] = serde_json::json!({ "take_out": "neutral" });
        });
        let out = l1_hygiene(&bad);
        let hit = out
            .issues
            .iter()
            .find(|i| i.code == "async_actions_inconsistent")
            .expect("named");
        assert_eq!(hit.severity, AuditSeverity::Hard);
        assert!(
            hit.detail.contains("take_out") && hit.detail.contains("decrease"),
            "{}",
            hit.detail
        );
        let good = manifest(|v| {
            v["async_actions"] = pairs.clone();
            v["directions"] = serde_json::json!({ "take_out": "decrease" });
        });
        assert!(!codes(&l1_hygiene(&good)).contains(&"async_actions_inconsistent"));
        assert!(!codes(&l1_hygiene(&manifest(|_| {}))).contains(&"async_actions_inconsistent"));
    }

    /// Two positions in one package that declare the same `*_key` value would
    /// share storage: a HARD L1 defect. Distinct values, and the same value
    /// reused inside ONE position, raise nothing.
    #[test]
    fn positions_that_share_a_storage_key_are_refused() {
        let with_keys = |a: &str, b: &str| {
            manifest(|v| {
                v["chains"]["8453"]["positions"][0]["vars"]["slot_key"] = serde_json::json!(a);
                v["chains"]["8453"]["positions"][1]["vars"]["other_key"] = serde_json::json!(b);
            })
        };
        let out = l1_hygiene(&with_keys("0xAB", "0xab"));
        let hit = out
            .issues
            .iter()
            .find(|i| i.code == "position_key_collision")
            .expect("named");
        assert_eq!(hit.severity, AuditSeverity::Hard);
        assert!(
            hit.detail.contains("pos-a") && hit.detail.contains("pos-b"),
            "{}",
            hit.detail
        );
        assert!(
            !codes(&l1_hygiene(&with_keys("0x01", "0x02"))).contains(&"position_key_collision")
        );
        let same_position = manifest(|v| {
            v["chains"]["8453"]["positions"][0]["vars"]["slot_key"] = serde_json::json!("0x01");
            v["chains"]["8453"]["positions"][0]["vars"]["other_key"] = serde_json::json!("0x01");
        });
        assert!(!codes(&l1_hygiene(&same_position)).contains(&"position_key_collision"));
    }

    /// Every MANAGEMENT verb whose direction is neither declared by the package
    /// nor derivable (compiled table, name rule) is named once; accounting verbs
    /// and resolvable verbs are not.
    #[test]
    fn a_management_verb_nothing_can_direct_is_named_once() {
        use crate::instructions::library::ActionKind;
        let declared: std::collections::BTreeMap<String, String> =
            [("ask_out".to_string(), "neutral".to_string())]
                .into_iter()
                .collect();
        let actions = [
            ("made.put_in.T", ActionKind::Management),
            ("made.put_in.U", ActionKind::Management),
            ("made.ask_out.T", ActionKind::Management),
            ("made.take_withdraw.T", ActionKind::Management),
            ("made.deposit.T", ActionKind::Management),
            ("made.look.T", ActionKind::Accounting),
        ];
        assert_eq!(
            undeclared_directions(actions.iter().map(|(n, k)| (*n, *k)), &declared),
            vec!["put_in".to_string()]
        );
        let all: std::collections::BTreeMap<String, String> = [
            ("put_in".to_string(), "increase".to_string()),
            ("ask_out".to_string(), "neutral".to_string()),
        ]
        .into_iter()
        .collect();
        assert!(undeclared_directions(actions.iter().map(|(n, k)| (*n, *k)), &all).is_empty());
    }

    // ── the hard surface is a closed, named taxonomy ────────────────────────

    /// Every Hard issue belongs to one of three named classes: the manifest
    /// cannot be READ, a signature cannot be checked or trusted, or a cheap
    /// deterministic on-chain claim-falsification (plus chain identity on a
    /// declared position). A new `Hard` site outside them fails this test.
    ///
    /// A SOURCE scan, because the property is about the code's shape.
    #[test]
    fn every_hard_block_belongs_to_one_of_three_named_classes() {
        /// Orbit cannot parse this. There is no alternative behaviour.
        const UNREADABLE: &[&str] = &[
            "schema_version",
            "chain_key",
            "duplicate_position_id",
            "feed_endpoint",
            "feed_kind",
            "vars_malformed",
            // Schema 5 requires a structurally readable directed bridge configuration.
            "bridge_configuration",
            // A collect verb the package itself does not declare `decrease`
            // contradicts its own declared risk directions.
            "async_actions_inconsistent",
            // A package step that would move value, take values at run time,
            // read outside the closed vocabulary or carry no words contradicts
            // the rules that make a step safe to sign.
            "activation_steps_inconsistent",
            // Two positions declaring the same `*_key` value resolve to ONE
            // storage slot.
            "position_key_collision",
        ];
        /// Without these no signature can be checked or trusted.
        const SIGNATURE: &[&str] = &[
            "feed_signer",
            "signer_key_mismatch",
            // The live feed signs with a key the curator retired.
            "signer_key_retired",
            "item_signature_invalid",
        ];
        /// Claim-falsification: the package says something the chain refutes,
        /// cheaply and deterministically, before compose ever runs.
        const CARVE_OUT: &[&str] = &["venue_no_code", "asset_mismatch", "not_erc4626"];
        /// Genuine safety on a position the package DOES claim.
        const DECLARED_SAFETY: &[&str] = &["item_chain_mismatch"];
        /// Deliberately EMPTY: a new unclassified code must be an explicit
        /// decision, not a quiet addition to one of the real classes.
        const UNRULED: &[&str] = &[];

        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/packages/audit.rs"),
        )
        .unwrap();
        // Anchor on the CALL, not on the severity token alone, which would also
        // match this module's own test filters.
        let mut codes: BTreeSet<String> = BTreeSet::new();
        let mut at = 0usize;
        while let Some(i) = src[at..].find("issue(").map(|p| p + at) {
            at = i + "issue(".len();
            let rest = &src[at..(at + 260).min(src.len())];
            // Layer, severity, code — in that order, all three required.
            let Some(layer_end) = ["\"L1\",", "\"L2\",", "\"L3\","]
                .iter()
                .find_map(|l| rest.strip_prefix(*l).map(|_| l.len()))
                .or_else(|| {
                    let t = rest.trim_start();
                    ["\"L1\",", "\"L2\",", "\"L3\","]
                        .iter()
                        .find_map(|l| t.starts_with(*l).then(|| rest.len() - t.len() + l.len()))
                })
            else {
                continue;
            };
            let after_layer = &rest[layer_end..];
            let Some(sev_at) = after_layer.find("AuditSeverity::") else {
                continue;
            };
            if !after_layer[sev_at..].starts_with("AuditSeverity::Hard") {
                continue;
            }
            let after_sev = &after_layer[sev_at + "AuditSeverity::Hard".len()..];
            let Some(q1) = after_sev.find('"') else {
                continue;
            };
            let Some(q2) = after_sev[q1 + 1..].find('"') else {
                continue;
            };
            codes.insert(after_sev[q1 + 1..q1 + 1 + q2].to_string());
        }
        assert!(
            codes.len() >= 13,
            "the scanner found only {} hard codes — it has rotted, which is worse than no \
             check: {codes:?}",
            codes.len()
        );

        let known: BTreeSet<&str> = UNREADABLE
            .iter()
            .chain(SIGNATURE)
            .chain(CARVE_OUT)
            .chain(DECLARED_SAFETY)
            .chain(UNRULED)
            .copied()
            .collect();
        let unclassified: Vec<&String> = codes
            .iter()
            .filter(|c| !known.contains(c.as_str()))
            .collect();
        assert!(
            unclassified.is_empty(),
            "new HARD audit code(s) {unclassified:?} belong to no named acceptance class. \
             A package that is signed and behaves must install with ZERO consent prompts \
             — if this really is unreadable, claim-falsification or \
             signature, add it to the list above with a sentence saying which and why. \
             Otherwise it is informational."
        );

        // The carve-out SHIPPED, and the report has to say so.
        for c in CARVE_OUT {
            assert!(
                codes.contains(*c),
                "the carve-out check `{c}` is no longer hard — the report has to \
                 state whether it shipped, so removing it is a decision, not a cleanup"
            );
        }
    }

    /// Only a DEFINITIVE on-chain answer may hard-block `not_erc4626`. A
    /// revert is an answer ("this is not a 4626 vault"); a transport failure
    /// is not, and must never produce a verdict about the package.
    #[test]
    fn an_unreachable_node_never_hard_blocks_a_venue_check() {
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/packages/audit.rs"),
        )
        .unwrap();
        // Both on-chain arms must route Transport/Err to `unverified`, never
        // to an issue. Asserted on the source to avoid a live RPC in a unit test.
        let l2 = src
            .split("pub async fn l2_venues")
            .nth(1)
            .expect("l2_venues exists");
        let l2 = &l2[..l2.find("\npub ").unwrap_or(l2.len())];
        for arm in ["ProbeAnswer::Transport(e) => {", "Err(e) => {"] {
            let i = l2
                .find(arm)
                .unwrap_or_else(|| panic!("missing arm `{arm}` in l2_venues"));
            let body = &l2[i..(i + 240).min(l2.len())];
            assert!(
                body.contains("out.unverified"),
                "`{arm}` must record `unverified`, not a verdict: {body}"
            );
            assert!(
                !body.contains("AuditSeverity::Hard"),
                "`{arm}` hard-blocks on an infrastructure failure — that is the sUSDe \
                 mistake with the sign flipped: {body}"
            );
        }
    }

    fn feed_block() -> crate::packages::FeedBlock {
        serde_json::from_value(serde_json::json!({
            "kind": "full", "endpoint": "https://feed.example",
            "signer_pubkey": VECTORS_ADDR,
            "poll": { "feed_s": 300, "max_age_s": 900 }
        }))
        .unwrap()
    }

    /// Parse failures carry the real serde error; advisory shape problems
    /// degrade to honest omissions (the position is KEPT, counted in coverage,
    /// policy unaffected). Core stays strict.
    #[test]
    fn feed_parse_honesty_real_errors_and_advisory_degrade() {
        let now = 1_800_000_000i64;
        let fresh = chrono::DateTime::from_timestamp(now - 60, 0)
            .unwrap()
            .to_rfc3339();
        let declared = manifest(|_| {}).chains["8453"].positions.clone(); // pos-a, pos-b

        // The live pro-shape: valid core, capacity exactly as the contract
        // emits it (deposit_open alone must SURVIVE), liquidity with a
        // wrong-typed field.
        let mut pro = serde_json::json!({
            "schema_version": "1", "position_id": "dialectic/usd-yield-pos-a", "chain_id": 8453,
            "as_of": fresh, "ttl_s": 600, "risk_status": "normal", "risk_score": 42.0,
            "capacity": { "deposit_open": true },
            "liquidity": { "exit_capacity_24h": 12345, "currency": "USDC" },
        });
        sign_feed(&mut pro, crate::feed::DOMAIN_POSITION, VECTORS_KEY);
        let mut ok_b = serde_json::json!({
            "schema_version": "1", "position_id": "dialectic/usd-yield-pos-b", "chain_id": 8453,
            "as_of": fresh, "ttl_s": 600, "risk_status": "caution",
        });
        sign_feed(&mut ok_b, crate::feed::DOMAIN_POSITION, VECTORS_KEY);
        // Core-strict: genuinely missing risk_status → hard-rejected, and the
        // serde error NAMES risk_status.
        let mut no_status = serde_json::json!({
            "schema_version": "1", "position_id": "core-broken", "chain_id": 8453,
            "as_of": fresh, "ttl_s": 600,
        });
        sign_feed(&mut no_status, crate::feed::DOMAIN_POSITION, VECTORS_KEY);

        let body = serde_json::json!({ "positions": [pro, ok_b, no_status] });
        let probe = FeedProbe {
            feed: Some(Ok((200, body))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            now,
        );

        // NO spurious coverage_missing: both declared positions served.
        assert!(
            !out.issues.iter().any(|i| i.code == "coverage_missing"),
            "{:?}",
            out.issues
        );
        // Advisory degrades name the field + the real parse detail. The
        // contract-shaped capacity is NOT among them.
        let advisory: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "advisory_field_omitted")
            .collect();
        assert_eq!(advisory.len(), 1, "{:?}", out.issues);
        assert!(
            !advisory.iter().any(|i| i.detail.contains("capacity")),
            "contract-shaped capacity must survive: {advisory:?}"
        );
        assert!(
            advisory.iter().any(
                |i| i.detail.contains("liquidity omitted") && i.detail.contains("invalid type")
            ),
            "{advisory:?}"
        );
        assert!(advisory.iter().all(|i| i.severity == AuditSeverity::Warn));
        // Core failure: real serde error naming the missing field.
        let malformed: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "item_malformed")
            .collect();
        assert_eq!(malformed.len(), 1, "{:?}", out.issues);
        assert!(
            malformed[0].detail.contains("risk_status"),
            "{}",
            malformed[0].detail
        );
        assert!(
            malformed[0].detail.contains("missing field"),
            "real serde detail required: {}",
            malformed[0].detail
        );
        assert!(
            !malformed[0].detail.contains("(risk_status is required)"),
            "hardcoded cause must be gone"
        );
        // A malformed FEED ITEM is the curator's serving state, not the signed
        // artifact, so a package's acceptability must not move because a server
        // emitted a bad row.
        assert_eq!(malformed[0].severity, AuditSeverity::Info);
    }

    /// The boundary behind the word "malformed": **manifest** content Orbit
    /// cannot parse is HARD (the artifact); **feed item** content it cannot
    /// parse is informational (the service).
    #[test]
    fn malformed_manifest_is_hard_and_malformed_feed_item_is_not() {
        // Artifact side: a manifest whose vars cannot be read still refuses.
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/packages/audit.rs"),
        )
        .unwrap();
        for (code, want) in [
            ("vars_malformed", "AuditSeverity::Hard"),
            ("item_malformed", "AuditSeverity::Info"),
        ] {
            let at = src
                .find(&format!("\"{code}\","))
                .unwrap_or_else(|| panic!("{code} site missing"));
            let window = &src[at.saturating_sub(120)..at];
            assert!(
                window.contains(want),
                "`{code}` must be raised at {want} — the manifest/feed boundary is the whole \
                 point of these two having the same word in their name"
            );
        }
    }

    fn sign_feed(p: &mut serde_json::Value, domain: &str, key: &str) {
        let signer: PrivateKeySigner = key.parse().unwrap();
        let jcs = crate::feed::canonical(p).unwrap();
        let msg = format!("{domain}\n{jcs}");
        let sig = signer.sign_message_sync(msg.as_bytes()).unwrap();
        p["signature"] = serde_json::json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
    }

    /// A multi-chain package feed serves ALL its chains: a served position
    /// declared on ANOTHER chain is ignored silently (not a mismatch, not
    /// coverage); a truly-undeclared installed-chain position still flags; a
    /// wrong-chain claim for a position declared HERE stays a hard fault.
    #[test]
    fn multi_chain_feed_is_scoped_not_mismatched() {
        let now = 1_800_000_000i64;
        let fresh = chrono::DateTime::from_timestamp(now - 60, 0)
            .unwrap()
            .to_rfc3339();
        let declared = manifest(|_| {}).chains["8453"].positions.clone(); // pos-a, pos-b
        let elsewhere: std::collections::BTreeMap<String, u64> =
            [("mainnet-only-pos".to_string(), 1u64)]
                .into_iter()
                .collect();

        let body = serde_json::json!({ "positions": [
            signed_position("dialectic/usd-yield-pos-a", 8453, &fresh, VECTORS_KEY),
            signed_position("dialectic/usd-yield-pos-b", 8453, &fresh, VECTORS_KEY),
            // Declared on mainnet, served with mainnet chain id → out of
            // scope for this 8453 section: ignored silently.
            signed_position("mainnet-only-pos", 1, &fresh, VECTORS_KEY),
            // Declared HERE but served claiming the wrong chain → fault.
            signed_position("dialectic/usd-yield-pos-a", 1, &fresh, VECTORS_KEY),
            // Undeclared anywhere, served on the installed chain → flags.
            signed_position("mystery-pos", 8453, &fresh, VECTORS_KEY),
        ]});
        let probe = FeedProbe {
            feed: Some(Ok((200, body))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(8453, &feed_block(), &declared, &elsewhere, &probe, now);
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(
            !codes.contains(&"coverage_missing"),
            "both declared positions served: {codes:?}"
        );
        // Exactly ONE chain-mismatch (the wrong-chain claim), not two.
        assert_eq!(
            codes
                .iter()
                .filter(|c| **c == "item_chain_mismatch")
                .count(),
            1,
            "{:?}",
            out.issues
        );
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "item_chain_mismatch" && i.detail.contains("pos-a")),
            "{:?}",
            out.issues
        );
        assert!(codes.contains(&"served_undeclared"), "{codes:?}");
        assert!(
            out.issues
                .iter()
                .any(|i| i.code == "served_undeclared" && i.detail.contains("mystery-pos")),
            "{:?}",
            out.issues
        );
    }

    #[test]
    fn l3_coverage_signature_staleness_and_auth() {
        let now = 1_800_000_000i64;
        let fresh = chrono::DateTime::from_timestamp(now - 60, 0)
            .unwrap()
            .to_rfc3339();
        let stale = chrono::DateTime::from_timestamp(now - 5_000, 0)
            .unwrap()
            .to_rfc3339();
        let declared = manifest(|_| {}).chains["8453"].positions.clone(); // pos-a, pos-b

        // pos-a served and STALE; pos-b MISSING → coverage gap. Plus an
        // UNDECLARED row and a bad-signature row; bad-key probe returns 200.
        // Staleness is on a DECLARED position, since undeclared rows are
        // ignored entirely.
        let other_key = "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
        // The envelope carries `curator.pubkey`, as a real curator always
        // does, so this fixture does not exercise the "advertises no key" path.
        let body = serde_json::json!({
            "curator": { "name": "dialectic", "pubkey": VECTORS_ADDR },
            "positions": [
                signed_position("dialectic/usd-yield-pos-a", 8453, &stale, VECTORS_KEY),
                signed_position("someone-elses-pos", 8453, &fresh, VECTORS_KEY),
                signed_position("forged-pos", 8453, &fresh, other_key),
            ],
        });
        let probe = FeedProbe {
            feed: Some(Ok((200, body))),
            status: Some(Err("connection refused".into())),
            bad_key: Some(Ok(200)),
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            now,
        );
        let codes: Vec<&str> = out.issues.iter().map(|i| i.code.as_str()).collect();
        for expect in [
            "coverage_missing",
            "item_signature_invalid",
            "item_stale",
            "auth_discipline",
            "served_undeclared",
        ] {
            assert!(codes.contains(&expect), "missing {expect}: {codes:?}");
        }
        // Coverage is a claim about a LIVE SERVICE, so it is reported, not
        // gated. A forged payload still hard-fails, checked BEFORE the
        // declared-position scoping, so a forgery aimed at an ignored row is
        // still a forgery.
        assert_eq!(
            out.issues
                .iter()
                .find(|i| i.code == "coverage_missing")
                .unwrap()
                .severity,
            AuditSeverity::Info
        );
        assert_eq!(
            out.issues
                .iter()
                .find(|i| i.code == "item_signature_invalid")
                .unwrap()
                .severity,
            AuditSeverity::Hard
        );
        assert_eq!(
            out.issues
                .iter()
                .find(|i| i.code == "served_undeclared")
                .unwrap()
                .severity,
            AuditSeverity::Info
        );
        assert!(
            !out.issues
                .iter()
                .any(|i| i.severity == AuditSeverity::Hard && i.code != "item_signature_invalid"),
            "the only surviving hard gate here is the forgery: {:?}",
            out.issues
        );
        assert!(
            out.issues
                .iter()
                .find(|i| i.code == "item_stale")
                .unwrap()
                .severity
                == AuditSeverity::Warn
        );
        assert_eq!(
            out.unverified.len(),
            1,
            "status transport → unverified: {:?}",
            out.unverified
        );

        // 401 configured-key rejection is distinct from 402 lapse.
        let probe = FeedProbe {
            feed: Some(Ok((401, serde_json::json!({})))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            now,
        );
        assert!(
            out.issues.iter().any(|i| i.code == "api_key_rejected"),
            "{:?}",
            out.issues
        );
        let probe = FeedProbe {
            feed: Some(Ok((402, serde_json::json!({})))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            now,
        );
        assert!(
            out.issues.iter().any(|i| i.code == "subscription_lapsed"),
            "{:?}",
            out.issues
        );

        // Transport-only → nothing failed, everything unverified.
        let probe = FeedProbe {
            feed: Some(Err("dns".into())),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            now,
        );
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        assert!(!out.unverified.is_empty());
    }

    // ── the manifest's signer vs the one the endpoint is running ───────────

    /// A pubkey the manifest does NOT declare. Any address distinct from
    /// VECTORS_ADDR does; this is anvil's second well-known account.
    const ROTATED_ADDR: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

    fn feed_body_with_curator(
        pubkey: Option<&str>,
        positions: serde_json::Value,
    ) -> serde_json::Value {
        let mut body = serde_json::json!({ "positions": positions });
        if let Some(pk) = pubkey {
            body["curator"] = serde_json::json!({ "name": "dialectic", "pubkey": pk });
        }
        body
    }

    fn l3_with_body(body: serde_json::Value) -> LayerOutcome {
        let declared = manifest(|_| {}).chains["8453"].positions.clone();
        l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &FeedProbe {
                feed: Some(Ok((200, body))),
                status: None,
                bad_key: None,
                key_sent: true,
                key_withheld: None,
            },
            1_800_000_000,
        )
    }

    /// Key and ConfigMap rotated together in the cluster while the manifests
    /// still carry the old key: nothing else compares these two sides.
    #[test]
    fn a_rotated_curator_key_is_a_hard_issue_naming_both_addresses() {
        let out = l3_with_body(feed_body_with_curator(
            Some(ROTATED_ADDR),
            serde_json::json!([]),
        ));
        let m = out
            .issues
            .iter()
            .find(|i| i.code == "signer_key_mismatch")
            .unwrap_or_else(|| panic!("no signer_key_mismatch: {:?}", out.issues));
        assert!(matches!(m.severity, AuditSeverity::Hard), "{m:?}");
        // Both sides, or the operator cannot tell which one to fix.
        assert!(
            m.detail.contains(ROTATED_ADDR) && m.detail.contains(VECTORS_ADDR),
            "must name the live key AND the manifest key: {}",
            m.detail
        );
    }

    /// Not redundant with item_signature_invalid, which only fires on a payload
    /// that was actually served: a feed serving zero positions hides a rotation
    /// until items appear.
    #[test]
    fn a_rotation_is_caught_even_when_the_feed_serves_nothing() {
        let out = l3_with_body(feed_body_with_curator(
            Some(ROTATED_ADDR),
            serde_json::json!([]),
        ));
        assert!(
            !out.issues
                .iter()
                .any(|i| i.code == "item_signature_invalid"),
            "no items were served, so nothing could have failed a signature check: {:?}",
            out.issues
        );
        assert!(
            out.issues.iter().any(|i| i.code == "signer_key_mismatch"),
            "the rotation must still be caught with zero served items: {:?}",
            out.issues
        );
    }

    /// Checksum casing is a rendering choice, not a different key. Comparing
    /// strings here would fire on every lower-cased response.
    #[test]
    fn matching_keys_are_silent_regardless_of_checksum_casing() {
        for form in [
            VECTORS_ADDR.to_string(),
            VECTORS_ADDR.to_lowercase(),
            VECTORS_ADDR.to_uppercase().replace("0X", "0x"),
        ] {
            let out = l3_with_body(feed_body_with_curator(Some(&form), serde_json::json!([])));
            assert!(
                !out.issues.iter().any(|i| i.code == "signer_key_mismatch"),
                "{form} is the declared key: {:?}",
                out.issues
            );
            assert!(
                !out.unverified.iter().any(|u| u.contains("curator.pubkey")),
                "{form} was compared, so nothing about it is unverified: {:?}",
                out.unverified
            );
        }
    }

    // ── feed key rotation, anchored on the manifest's curator key ───────────

    /// The manifest (curator) key in these tests: anvil's fourth account,
    /// distinct from the declared feed key (VECTORS) and the rotated one.
    const ROT_MANIFEST_KEY: &str =
        "0x7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6";
    const ROTATED_KEY: &str = "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";

    fn rot_anchor() -> crate::feed::keys::Anchor {
        let m: PrivateKeySigner = ROT_MANIFEST_KEY.parse().unwrap();
        crate::feed::keys::Anchor::new("dialectic", m.address())
    }

    fn rotation(retired_at: Option<i64>, signer: &str) -> serde_json::Value {
        let mut v = serde_json::json!({
            "schema_version": "1",
            "curator": { "id": "dialectic", "pubkey": rot_anchor().manifest_key },
            "from": VECTORS_ADDR,
            "to": ROTATED_ADDR,
        });
        if let Some(t) = retired_at {
            v["from_retired_at"] = serde_json::json!(t);
        }
        let k: PrivateKeySigner = signer.parse().unwrap();
        let jcs = crate::feed::canonical(&v).unwrap();
        let msg = format!("{}\n{jcs}", crate::feed::keys::DOMAIN_KEY_ROTATION);
        v["signature"] = serde_json::json!(format!(
            "0x{}",
            alloy::hex::encode(k.sign_message_sync(msg.as_bytes()).unwrap().as_bytes())
        ));
        v
    }

    fn rotated_item(signer: &str) -> serde_json::Value {
        let declared = manifest(|_| {}).chains["8453"].positions.clone();
        let mut item = serde_json::json!({
            "position_id": declared[0].position_id,
            "chain_id": 8453,
            "schema_version": "1",
            "as_of": "2027-01-15T08:00:00Z",
            "ttl_s": 600,
            "risk_status": "normal",
        });
        let k: PrivateKeySigner = signer.parse().unwrap();
        let jcs = crate::feed::canonical(&item).unwrap();
        let msg = format!("{}\n{jcs}", crate::feed::DOMAIN_POSITION);
        item["signature"] = serde_json::json!(format!(
            "0x{}",
            alloy::hex::encode(k.sign_message_sync(msg.as_bytes()).unwrap().as_bytes())
        ));
        item
    }

    fn l3_anchored(body: serde_json::Value) -> LayerOutcome {
        l3_anchored_with(body, &[])
    }

    fn l3_anchored_with(
        body: serde_json::Value,
        stored: &[crate::feed::keys::Rotation],
    ) -> LayerOutcome {
        let declared = manifest(|_| {}).chains["8453"].positions.clone();
        l3_evaluate_anchored(
            8453,
            Some((&rot_anchor(), Ok(stored))),
            &feed_block(),
            &declared,
            &Default::default(),
            &FeedProbe {
                feed: Some(Ok((200, body))),
                status: None,
                bad_key: None,
                key_sent: true,
                key_withheld: None,
            },
            1_800_000_000,
        )
    }

    /// An endorsed live key is reported (which key signs, and that the
    /// manifest key endorsed it), not refused.
    #[test]
    fn an_endorsed_rotation_is_info_and_names_the_signer() {
        let mut body = feed_body_with_curator(
            Some(ROTATED_ADDR),
            serde_json::json!([rotated_item(ROTATED_KEY)]),
        );
        body["key_rotations"] = serde_json::json!([rotation(None, ROT_MANIFEST_KEY)]);
        let out = l3_anchored(body);
        assert!(
            !out.issues
                .iter()
                .any(|i| matches!(i.severity, AuditSeverity::Hard)),
            "{:?}",
            out.issues
        );
        let r = out
            .issues
            .iter()
            .find(|i| i.code == "signer_key_rotated")
            .unwrap_or_else(|| panic!("no signer_key_rotated: {:?}", out.issues));
        assert!(matches!(r.severity, AuditSeverity::Info));
        assert!(
            r.detail.contains(ROTATED_ADDR) && r.detail.contains(VECTORS_ADDR),
            "{}",
            r.detail
        );
        assert!(
            out.evidence
                .iter()
                .any(|e| e.contains("signed by") && e.contains(ROTATED_ADDR)),
            "{:?}",
            out.evidence
        );
    }

    /// A feed that stops serving a retirement cannot make a retired key look
    /// valid in the audit: the persisted retirement still applies.
    #[test]
    fn an_omitted_retirement_still_applies_in_the_audit() {
        let (stored, _) = crate::feed::keys::verify_all(
            &[rotation(Some(1_700_000_000), ROT_MANIFEST_KEY)],
            &rot_anchor(),
        );
        assert_eq!(stored.len(), 1);
        let mut body = feed_body_with_curator(
            Some(VECTORS_ADDR),
            serde_json::json!([rotated_item(VECTORS_KEY)]),
        );
        // The feed serves only the plain endorsement, no retirement.
        body["key_rotations"] = serde_json::json!([rotation(None, ROT_MANIFEST_KEY)]);
        let c = l3_anchored_with(body.clone(), &stored);
        let c = codes(&c);
        assert!(c.contains(&"signer_key_retired"), "{c:?}");
        assert!(c.contains(&"item_signature_invalid"), "{c:?}");
        // Without the stored statement the same body would look clean.
        let clean = l3_anchored(body);
        assert!(
            !codes(&clean).contains(&"signer_key_retired"),
            "{:?}",
            clean.issues
        );
    }

    /// A flood of refused statements is one issue with a count, and only the
    /// per-response cap is looked at.
    #[test]
    fn a_flood_of_refused_rotations_is_one_issue() {
        let junk: Vec<_> = (0..500).map(|_| rotation(None, ROTATED_KEY)).collect();
        let mut body = feed_body_with_curator(Some(VECTORS_ADDR), serde_json::json!([]));
        body["key_rotations"] = serde_json::json!(junk);
        let out = l3_anchored(body);
        let refused: Vec<_> = out
            .issues
            .iter()
            .filter(|i| i.code == "key_rotation_refused")
            .collect();
        assert_eq!(refused.len(), 1, "{:?}", out.issues);
        let n = crate::feed::keys::MAX_ROTATIONS_PER_RESPONSE + 1;
        assert!(
            refused[0].detail.contains(&format!("serves {n} ")),
            "{}",
            refused[0].detail
        );
        assert!(
            refused[0].detail.contains("over the statement limit"),
            "{}",
            refused[0].detail
        );
    }

    /// An unreadable record of rotations trusts no key in the audit too.
    #[test]
    fn an_unreadable_record_trusts_no_key_in_the_audit() {
        let declared = manifest(|_| {}).chains["8453"].positions.clone();
        let body = feed_body_with_curator(
            Some(VECTORS_ADDR),
            serde_json::json!([rotated_item(VECTORS_KEY)]),
        );
        let out = l3_evaluate_anchored(
            8453,
            Some((&rot_anchor(), Err("malformed"))),
            &feed_block(),
            &declared,
            &Default::default(),
            &FeedProbe {
                feed: Some(Ok((200, body))),
                status: None,
                bad_key: None,
                key_sent: true,
                key_withheld: None,
            },
            1_800_000_000,
        );
        let c = codes(&out);
        assert!(c.contains(&"feed_keys_unreadable"), "{c:?}");
        assert!(c.contains(&"item_signature_invalid"), "{c:?}");
    }

    /// A rotation not signed by the manifest key (here by the new feed key
    /// itself) is refused and reported, and the live key stays a mismatch.
    #[test]
    fn a_self_endorsed_rotation_is_refused_and_the_key_stays_a_mismatch() {
        let mut body = feed_body_with_curator(
            Some(ROTATED_ADDR),
            serde_json::json!([rotated_item(ROTATED_KEY)]),
        );
        body["key_rotations"] = serde_json::json!([rotation(None, ROTATED_KEY)]);
        let out = l3_anchored(body);
        let c = codes(&out);
        assert!(c.contains(&"key_rotation_refused"), "{c:?}");
        assert!(c.contains(&"signer_key_mismatch"), "{c:?}");
        assert!(c.contains(&"item_signature_invalid"), "{c:?}");
    }

    /// Without an anchor (the plain `l3_evaluate`) a served rotation is never
    /// honoured.
    #[test]
    fn the_unanchored_audit_ignores_rotations() {
        let mut body = feed_body_with_curator(Some(ROTATED_ADDR), serde_json::json!([]));
        body["key_rotations"] = serde_json::json!([rotation(None, ROT_MANIFEST_KEY)]);
        assert!(codes(&l3_with_body(body)).contains(&"signer_key_mismatch"));
    }

    /// Past its retirement, the declared key is a hard issue when the live
    /// feed still signs with it, and its items are refused.
    #[test]
    fn a_retired_live_key_is_hard() {
        let mut body = feed_body_with_curator(
            Some(VECTORS_ADDR),
            serde_json::json!([rotated_item(VECTORS_KEY)]),
        );
        body["key_rotations"] =
            serde_json::json!([rotation(Some(1_700_000_000), ROT_MANIFEST_KEY)]);
        let out = l3_anchored(body);
        let c = codes(&out);
        assert!(c.contains(&"signer_key_retired"), "{c:?}");
        assert!(c.contains(&"item_signature_invalid"), "{c:?}");
    }

    /// A new check over pre-existing state must fail honest, not fail clean: an
    /// endpoint that advertises nothing leaves the invariant UNCHECKED.
    #[test]
    fn an_endpoint_that_advertises_no_key_is_unverified_not_clean() {
        let out = l3_with_body(feed_body_with_curator(None, serde_json::json!([])));
        assert!(
            !out.issues.iter().any(|i| i.code == "signer_key_mismatch"),
            "absence of a claim is not evidence of a mismatch: {:?}",
            out.issues
        );
        assert!(
            out.unverified.iter().any(|u| u.contains("curator.pubkey")),
            "not looking must be recorded as unverified: {:?}",
            out.unverified
        );
    }

    /// A malformed pubkey reports the REAL parse error, and is unverified
    /// rather than a mismatch.
    #[test]
    fn a_malformed_advertised_key_reports_the_real_error_and_is_unverified() {
        for bad in [serde_json::json!("not-an-address"), serde_json::json!(42)] {
            let mut body = serde_json::json!({ "positions": [] });
            body["curator"] = serde_json::json!({ "pubkey": bad });
            let out = l3_with_body(body);
            assert!(
                !out.issues.iter().any(|i| i.code == "signer_key_mismatch"),
                "unparseable is not a mismatch: {:?}",
                out.issues
            );
            assert!(
                out.unverified.iter().any(|u| u.contains("curator.pubkey")),
                "{bad} must be reported as uncompared: {:?}",
                out.unverified
            );
        }
    }

    fn declared_two() -> Vec<PackagePosition> {
        manifest(|_| {}).chains["8453"].positions.clone()
    }

    /// The endpoint answers 401 for BOTH a missing key and a bogus one, so the
    /// status cannot tell them apart; Orbit always knows which it sent.
    #[test]
    fn a_401_with_no_key_sent_is_not_reported_as_a_rejected_key() {
        let probe = FeedProbe {
            feed: Some(Ok((401, serde_json::json!({})))),
            status: None,
            bad_key: None,
            key_sent: false,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared_two(),
            &Default::default(),
            &probe,
            1_800_000_000,
        );
        let i = out
            .issues
            .iter()
            .find(|i| i.code.starts_with("api_key"))
            .expect("a 401 must produce an api_key finding");
        assert_eq!(
            i.code, "api_key_missing",
            "no key was sent, so this is a MISSING key, not a rejected one: {}",
            i.detail
        );
        assert!(
            !i.detail.contains("CONFIGURED key is rejected"),
            "must not assert a configured key was rejected when none was sent: {}",
            i.detail
        );
        // The remedy must name the TOOL ARGUMENT; there is no config key.
        assert!(
            i.detail.contains("install_package(") && i.detail.contains("api_key="),
            "must name install_package(…, api_key=…) as the way to supply one: {}",
            i.detail
        );
    }

    /// A key is stored but the gate withheld it from this feed. The 401 is
    /// reported in plain words with the next step, never as "no api_key was
    /// sent… supply it as a tool argument".
    #[test]
    fn a_401_after_the_gate_withheld_a_stored_key_says_so_plainly() {
        let notice = crate::key_scope::key_not_for_this_feed(
            "dialectic",
            Some("0x00000000000000000000000000000000000000a1"),
        );
        let probe = FeedProbe {
            feed: Some(Ok((401, serde_json::json!({})))),
            status: None,
            bad_key: None,
            key_sent: false,
            key_withheld: Some(notice.clone()),
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared_two(),
            &Default::default(),
            &probe,
            1_800_000_000,
        );
        let i = out
            .issues
            .iter()
            .find(|i| i.code == "key_not_for_this_endpoint")
            .expect("a withheld key must be explained");
        assert_eq!(i.detail, notice);
        assert!(
            i.detail.contains("was not sent")
                && i.detail
                    .contains("register-api-key --curator dialectic --safe "),
            "{}",
            i.detail
        );
        assert!(
            !out.issues.iter().any(|i| i.code.starts_with("api_key")),
            "the old missing/rejected wording must not appear: {:?}",
            out.issues
        );
    }

    /// Over the wire: the probe holds a key accepted elsewhere, so the gate
    /// sends none; the feed answers 401; the audit explains the withheld key.
    /// With no key held, the plain wording stays.
    #[tokio::test]
    async fn the_probe_explains_a_withheld_key_and_keeps_the_old_text_without_one() {
        async fn answer_401() -> (String, tokio::task::JoinHandle<Vec<String>>) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
            let h = tokio::spawn(async move {
                let mut seen = Vec::new();
                // /v1/feed and /v1/status.
                for _ in 0..2 {
                    let Ok(Ok((mut sock, _))) =
                        tokio::time::timeout(std::time::Duration::from_secs(5), l.accept()).await
                    else {
                        break;
                    };
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    seen.push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                    let body = r#"{"error":"unauthorized"}"#;
                    let resp = format!(
                        "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
                seen
            });
            (endpoint, h)
        }
        let codes = |probe: &FeedProbe| {
            l3_evaluate(
                8453,
                &feed_block(),
                &declared_two(),
                &Default::default(),
                probe,
                1_800_000_000,
            )
            .issues
            .into_iter()
            .filter(|i| i.code.starts_with("api_key") || i.code == "key_not_for_this_endpoint")
            .map(|i| (i.code, i.detail))
            .collect::<Vec<_>>()
        };

        let (endpoint, seen) = answer_401().await;
        let elsewhere = crate::key_scope::ScopedKey::new(
            "dlk_elsewhere",
            "https://feed.dialectic.com/v1/register",
        );
        let mut probe = fetch_feed_probe(&endpoint, "dialectic/usd-yield", Some(&elsewhere)).await;
        assert!(!probe.key_sent);
        note_withheld_key(&mut probe, true, "dialectic", None);
        let got = codes(&probe);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, "key_not_for_this_endpoint");
        assert_eq!(
            got[0].1,
            crate::key_scope::key_not_for_this_feed("dialectic", None)
        );
        assert!(!got[0].1.contains("TOOL ARGUMENT"), "{}", got[0].1);
        for req in seen.await.unwrap() {
            assert!(!req.contains("authorization"), "the key went out: {req}");
        }

        let (endpoint, _seen) = answer_401().await;
        let mut probe = fetch_feed_probe(&endpoint, "dialectic/usd-yield", None).await;
        note_withheld_key(&mut probe, false, "dialectic", None);
        let got = codes(&probe);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, "api_key_missing");
        assert!(got[0].1.contains("NO api_key was sent"), "{}", got[0].1);
    }

    /// A 200 whose body is not JSON is a read that failed, never a feed that serves nothing.
    #[tokio::test]
    async fn a_feed_answer_that_is_not_json_is_not_read_as_an_empty_feed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        tokio::spawn(async move {
            // /v1/feed answers a page with 200; /v1/status answers one with 503.
            for status in ["200 OK", "503 Service Unavailable"] {
                let (mut sock, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let _ = sock.read(&mut buf).await;
                let body = "<html>please wait</html>";
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let probe = fetch_feed_probe(&endpoint, "dialectic/usd-yield", None).await;
        assert_eq!(probe.feed, Some(Err("the answer is not JSON".to_string())));
        assert_eq!(probe.status, Some(Ok((503, serde_json::Value::Null))));
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared_two(),
            &Default::default(),
            &probe,
            1_800_000_000,
        );
        assert!(
            out.unverified
                .iter()
                .any(|u| u.contains("the answer is not JSON")),
            "{:?}",
            out.unverified
        );
    }

    /// A key WAS sent and came back 401, so "rejected" is the true statement
    /// and the remedy differs.
    #[test]
    fn a_401_with_a_key_sent_is_still_reported_as_rejected() {
        let probe = FeedProbe {
            feed: Some(Ok((401, serde_json::json!({})))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared_two(),
            &Default::default(),
            &probe,
            1_800_000_000,
        );
        let i = out
            .issues
            .iter()
            .find(|i| i.code.starts_with("api_key"))
            .expect("a 401 must produce an api_key finding");
        assert_eq!(i.code, "api_key_rejected", "detail: {}", i.detail);
        assert!(
            i.detail.contains("SENT was rejected"),
            "must say the key it sent was rejected: {}",
            i.detail
        );
    }

    /// A total feed outage yields one `coverage_missing` per declared position,
    /// and they stay INFO: a live-service claim never gates a signed artifact,
    /// and a feed outage never blocks an install or an exit. The COUNT reaches
    /// the liveness rollup; the severity does not rise.
    #[test]
    fn a_total_feed_outage_is_counted_per_position_and_stays_informational() {
        let probe = FeedProbe {
            feed: Some(Ok((
                200,
                serde_json::json!({
                    "curator": { "name": "dialectic", "pubkey": VECTORS_ADDR },
                    "positions": [],
                }),
            ))),
            status: None,
            bad_key: None,
            key_sent: true,
            key_withheld: None,
        };
        let declared = declared_two();
        let out = l3_evaluate(
            8453,
            &feed_block(),
            &declared,
            &Default::default(),
            &probe,
            1_800_000_000,
        );
        let missing: Vec<&Issue> = out
            .issues
            .iter()
            .filter(|i| i.code == "coverage_missing")
            .collect();
        assert_eq!(
            missing.len(),
            declared.len(),
            "a feed serving nothing must report every declared position uncovered — that count is \
             what `package_health` rolls up into `healthy`"
        );
        for i in &missing {
            assert_eq!(
                i.severity,
                AuditSeverity::Info,
                "coverage stays INFO: a live service must not gate a signed artifact, \
                 and an outage must never block an install or an exit. The gap is closed by \
                 the ROLLUP reading the count, not by raising severity."
            );
        }
        // The wording names the fault as the curator's serving set and says
        // policy already fails closed.
        assert!(
            missing[0].detail.contains("curator's serving set")
                && missing[0].detail.contains("fails closed"),
            "coverage wording must keep naming whose fault it is: {}",
            missing[0].detail
        );
    }
}

#[cfg(test)]
mod verdict_tests {
    use super::{AuditSeverity, Issue, issue, verdict};

    fn i(severity: AuditSeverity, code: &str) -> Issue {
        issue("L2", severity, code, String::new())
    }

    /// A standard-depth audit where everything that ran passed is `verified`,
    /// not partial; a failure still fails; a check that could not be completed
    /// is still partial.
    #[test]
    fn everything_that_ran_passed_is_verified_and_failures_still_fail() {
        let none: [Issue; 0] = [];
        // Deep checks skipped, venues with no identity check.
        assert_eq!(verdict(&none, 0, 3, 2), "verified");
        assert_eq!(verdict(&none, 0, 3, 0), "verified");
        assert_eq!(verdict(&none, 0, 0, 2), "verified");
        assert_eq!(verdict(&none, 0, 0, 0), "solid");
        assert_eq!(verdict(&none, 1, 3, 2), "partially_verified");
        let hard = [i(AuditSeverity::Hard, "vault_asset_mismatch")];
        assert_eq!(verdict(&hard, 0, 3, 2), "issues");
        let warn = [i(AuditSeverity::Warn, "advisory_field_omitted")];
        assert_eq!(verdict(&warn, 0, 0, 0), "issues");
        assert_eq!(verdict(&hard, 1, 0, 0), "issues");
    }

    /// An info-severity FAILED check never reads `verified` or `solid`, beside
    /// `not_run` or `no_identity_check` or alone, at any depth; it stays
    /// `partially_verified`. Beside a hard issue or warning it is still `issues`.
    #[test]
    fn an_info_severity_failure_is_never_verified() {
        for code in [
            "does_not_compose",
            "item_malformed",
            "coverage_missing",
            "malformed",
            "mandate_basis",
            "a_code_added_later",
        ] {
            let failed = [i(AuditSeverity::Info, code)];
            for (not_run, no_identity) in [(3, 2), (3, 0), (0, 2), (0, 0)] {
                assert_eq!(
                    verdict(&failed, 0, not_run, no_identity),
                    "partially_verified",
                    "{code} beside not_run={not_run} no_identity_check={no_identity}"
                );
            }
            let with_warn = [
                i(AuditSeverity::Info, code),
                i(AuditSeverity::Warn, "requirement_unsatisfied"),
            ];
            assert_eq!(verdict(&with_warn, 0, 3, 2), "issues", "{code}");
        }
        // The informational notes still allow `verified`.
        for code in super::INFORMATIONAL_INFO_CODES {
            let note = [i(AuditSeverity::Info, code)];
            assert_eq!(verdict(&note, 0, 3, 2), "verified", "{code}");
            assert_eq!(super::info_failures(&note), 0, "{code}");
        }
    }
}
