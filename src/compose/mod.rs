//! Local composition: caliber source → rendered `caliber.yaml` → local transpile (pinned
//! integrations ref) → proven `setAllowedInstrRoot` tx-JSON. Off-chain generation touches no
//! Makina contract; only the owner's root signature does.
//!
//! The renderer is a port of the rootfile-creator PoC's `renderCaliberYaml`/`collectConfig`
//! (caliber.ts) with its helper seeds and instruction manifest; output is byte-compatible so the
//! same source and transpile give the same root.

use std::collections::BTreeMap;

use crate::{Error, Result};

/// Exit coverage and holdings classification. Not write-gated: a read-only build classifies too.
pub mod exit_coverage;
/// The operability probe needs the write build's gas machinery and signer.
#[cfg(feature = "write")]
pub mod fork_test;
pub mod transpile;

// ── generic instruction resolution ──────────────────────────────────────────
//
// The template is the only authority on what a position needs: a key composes iff
// `instructions/<key>.yaml` exists at the pinned integrations ref, the config it needs is what the
// template references (`${config.*}`), and the vars are what the curator's signed package
// supplies, written through verbatim. There is no per-protocol table here.

/// Where composition inputs come from (a public repository).
pub const INTEGRATIONS_REPO: &str = "https://github.com/MakinaHQ/makina-integrations";

/// Reviewed catalog for makinaX-only ops (basic-ops).
pub const TEST_INTEGRATIONS_REPO: &str = "https://github.com/MakinaHQ/makina-test-integrations";

/// Sources Orbit will stage and compose from: the two MakinaHQ catalogs and the reviewed
/// Hyperliquid repository under its earlier and its current name, not a wildcard.
pub const ALLOWLISTED_SOURCES: &[&str] = &[
    "MakinaHQ/makina-integrations",
    "MakinaHQ/makina-test-integrations",
    "Meph1587/hypercore-integrations",
    "dialecticch/hypercore-integrations",
];

/// The makina-integrations commit this release was built and tested against.
///
/// The ref determines the instruction blueprints and therefore what composed leaves permit, so
/// it is recorded in every compose result. Overriding `[compose].integrations_ref` changes the
/// resulting roots.
pub const REVIEWED_INTEGRATIONS_REF: &str = "ff451e8668a8c935a1ab6daf2c0195e3a7467318";

/// `<owner>/<repo>` for the default source, derived from [`INTEGRATIONS_REPO`]. This is the source
/// a package means when it carries no `integrations_ref`.
pub fn default_source() -> String {
    owner_repo(INTEGRATIONS_REPO)
}

/// `<owner>/<repo>` from either a URL or an already-bare `owner/repo`.
pub fn owner_repo(src: &str) -> String {
    src.trim()
        .trim_end_matches('/')
        .trim_start_matches("https://github.com/")
        .trim_start_matches("http://github.com/")
        .trim_start_matches("git@github.com:")
        .trim_end_matches(".git")
        .to_string()
}

/// The default integrations source this machine stages when a package omits `integrations_ref`
/// (`[compose].integrations_repo` overrides it). Every [`ALLOWLISTED_SOURCES`] entry may contribute
/// leaves to one caliber; a source outside the allowlist is refused.
pub fn configured_source(settings: &crate::settings::Settings) -> String {
    settings
        .compose
        .as_ref()
        .and_then(|c| c.integrations_repo.as_deref())
        .map(owner_repo)
        .unwrap_or_else(default_source)
}

/// Whether Orbit will clone and resolve templates from `source`.
pub fn source_is_allowlisted(source: &str) -> bool {
    let bare = owner_repo(source);
    ALLOWLISTED_SOURCES.contains(&bare.as_str())
}

/// HTTPS clone URL for an allowlisted `<owner>/<repo>`; `None` if not allowlisted, so Orbit never
/// clones an unreviewed repo.
pub fn allowlisted_clone_url(source: &str) -> Option<String> {
    let bare = owner_repo(source);
    source_is_allowlisted(&bare).then(|| format!("https://github.com/{bare}"))
}

/// Which instruction family a template lives in: `instructions/` and `instructions-x/` are two
/// namespaces in one repo, with no fallback, merge or shadowing. The family is also a fact about
/// the op, so an auditor can see that an operation is makinaX-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// `instructions/` — the reviewed upstream family.
    Reviewed,
    /// `instructions-x/` — ops that exist only for makinaX.
    MakinaX,
}

impl Family {
    /// Both, in search order. Order implies no precedence: a stem found in both is a refusal.
    pub const ALL: [Family; 2] = [Family::Reviewed, Family::MakinaX];

    /// The directory name, which is also the string the generated caliber's `!include` must carry.
    pub fn dir(self) -> &'static str {
        match self {
            Family::Reviewed => "instructions",
            Family::MakinaX => "instructions-x",
        }
    }

    /// For audit and verdict surfaces, where a human decides whether to trust an op.
    pub fn label(self) -> &'static str {
        match self {
            Family::Reviewed => "reviewed",
            Family::MakinaX => "makinax-only",
        }
    }
}

/// A template and the family it came from.
#[derive(Debug, Clone)]
pub struct ResolvedTemplate {
    pub path: std::path::PathBuf,
    pub family: Family,
}

pub fn template_path(integrations_dir: &str, family: Family, key: &str) -> std::path::PathBuf {
    std::path::Path::new(integrations_dir)
        .join(family.dir())
        .join(format!("{key}.yaml"))
}

/// Resolve `key` to its template at the pinned ref, or refuse naming the key and every place it
/// was looked for. A key is composable iff its template exists at the ref.
///
/// Both families are searched; a stem found in both is refused, naming both paths, never merged.
pub fn resolve_template(integrations_dir: &str, key: &str) -> Result<ResolvedTemplate> {
    let found: Vec<Family> = Family::ALL
        .into_iter()
        .filter(|f| template_path(integrations_dir, *f, key).is_file())
        .collect();
    let where_looked = || {
        Family::ALL
            .into_iter()
            .map(|f| format!("{}/{key}.yaml", f.dir()))
            .collect::<Vec<_>>()
            .join(" or ")
    };
    match found.as_slice() {
        [family] => Ok(ResolvedTemplate {
            path: template_path(integrations_dir, *family, key),
            family: *family,
        }),
        [] => Err(Error::Config(format!(
            "unknown instruction `{key}`: no {} at the pinned integrations ref \
             ({integrations_dir}) — curators may only reference reviewed instructions",
            where_looked()
        ))),
        _ => Err(Error::Config(format!(
            "ambiguous instruction `{key}`: it exists in BOTH instruction families at the pinned \
             integrations ref ({integrations_dir}) — {}. These are separate namespaces, not an \
             overlay, so Orbit will not choose between them: the same stem in both is two \
             different operations wearing one name. Rename one, or reference a stem that is \
             unique",
            where_looked()
        ))),
    }
}

/// The instruction keys in this doc that resolved from the makinaX-only family, so an auditor can
/// see them. Unresolvable keys are refused earlier by `render_caliber_yaml`.
pub fn makinax_only_keys(doc: &CaliberDoc, integrations_dir: &str) -> Vec<String> {
    let mut keys: Vec<String> = doc
        .positions
        .iter()
        .filter(|p| {
            resolve_template(integrations_dir, &p.instruction_key)
                .is_ok_and(|r| r.family == Family::MakinaX)
        })
        .map(|p| p.instruction_key.clone())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// The `${config.*}` keys a template references, scanned at the pinned ref on every call.
pub fn template_config_refs(
    integrations_dir: &str,
    key: &str,
) -> Result<std::collections::BTreeSet<String>> {
    let p = resolve_template(integrations_dir, key)?.path;
    let body = std::fs::read_to_string(&p)
        .map_err(|e| Error::Config(format!("read {}: {e}", p.display())))?;
    Ok(scan_config_refs(&body))
}

/// Does this instruction template declare a debt leg?
///
/// Read from the template's own `is_debt: true` at the pinned ref (the declaration the transpiler
/// turns into `MakinaInstruction::is_debt`), not from a name rule. An unresolvable key is an
/// error, never `false`.
pub fn template_declares_debt(integrations_dir: &str, key: &str) -> Result<bool> {
    let p = resolve_template(integrations_dir, key)?.path;
    let body = std::fs::read_to_string(&p)
        .map_err(|e| Error::Config(format!("read {}: {e}", p.display())))?;
    Ok(body.lines().any(|l| {
        let t = l.trim_start().trim_start_matches("- ").trim();
        t.strip_prefix("is_debt:")
            .is_some_and(|v| v.trim() == "true")
    }))
}

/// [`template_declares_debt`] for one position of `manifest`, read from the tree the package itself
/// pins: a package whose `integrations_ref` names another allowlisted source is classified against
/// that source at that sha. A package with no `integrations_ref`, or one pinning the default
/// source, is read from `default_dir`. Unresolvable keys stay errors.
pub fn package_template_declares_debt(
    state_dir: &std::path::Path,
    default_dir: &str,
    default_source: &str,
    manifest: &crate::packages::PackageManifest,
    key: &str,
) -> Result<bool> {
    let pinned = match manifest.metadata.integrations_ref.as_deref() {
        None => None,
        Some(raw) => {
            let pin = crate::packages::IntegrationsRef::parse(raw).map_err(Error::Config)?;
            (owner_repo(&pin.source()) != owner_repo(default_source)).then_some(pin)
        }
    };
    match pinned {
        None => template_declares_debt(default_dir, key),
        Some(pin) => {
            let dir = transpile::ensure_integrations_for(state_dir, &pin.source(), &pin.sha)?;
            template_declares_debt(&dir.to_string_lossy(), key)
        }
    }
}

/// Extract every `${position.<name>}` reference from template text.
fn scan_position_refs(body: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let needle = "${position.";
    let mut i = 0;
    while let Some(pos) = body[i..].find(needle) {
        let start = i + pos + needle.len();
        match body[start..].find('}') {
            Some(rel) => {
                let name = body[start..start + rel].trim();
                if !name.is_empty() {
                    out.insert(name.to_string());
                }
                i = start + rel + 1;
            }
            None => break,
        }
    }
    out
}

/// The `- name:` entries of a template — the verbs it emits.
fn template_verbs(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|l| {
            let t = l.trim_start();
            t.strip_prefix("- name:")
                .map(|v| v.trim().trim_matches('"').to_string())
        })
        .collect()
}

/// The owner-added targets as caliber positions (`owner:<label>`): Orbit composes the egress leaf
/// itself from the -x transfer templates with the owner's address.
///
/// Everything about the leaf comes from the template, read through [`resolve_template`]: its
/// `${position.*}` refs decide which vars must be supplied (the target knows `label`,
/// `asset_address` and `to`, so a template asking for more is refused naming the ref), and its
/// `- name:` entries must all be in Orbit's closed egress set (`owner_targets::KIT_EGRESS_VERBS`).
///
/// The position id is `owner_leaf_position_id(label)`, a U256 decimal string as the transpiler
/// requires. The leaf holds no position tokens, so the template carries no ACCOUNTING entry and
/// is HARVEST-typed.
pub fn owner_leaf_positions(
    integrations_dir: &str,
    targets: &[crate::owner_targets::OwnerTarget],
) -> Result<Vec<CaliberPosition>> {
    use crate::owner_targets::{
        TargetKind, is_kit_egress_verb, owner_leaf_position_id, owner_source,
    };
    let mut out = Vec::with_capacity(targets.len());
    for t in targets {
        let key = match t.kind {
            TargetKind::Erc20 => "transfer",
            TargetKind::Native => "transfer-native",
        };
        let resolved = resolve_template(integrations_dir, key)?;
        let body = std::fs::read_to_string(&resolved.path)
            .map_err(|e| Error::Config(format!("read {}: {e}", resolved.path.display())))?;
        for verb in template_verbs(&body) {
            if !is_kit_egress_verb(&verb) {
                return Err(Error::Config(format!(
                    "owner target `{}` resolved to verb `{verb}` (template `{key}`), which is not \
                     an egress verb Orbit will compose for an owner target — the closed set is {:?}",
                    t.label,
                    crate::owner_targets::KIT_EGRESS_VERBS
                )));
            }
        }
        let mut vars = std::collections::BTreeMap::new();
        for r in scan_position_refs(&body) {
            let value = match r.as_str() {
                "label" => t.label.clone(),
                "to" => t.recipient.to_checksum(None),
                "asset_address" => match t.token {
                    Some(tok) => tok.to_checksum(None),
                    None => {
                        return Err(Error::Config(format!(
                            "owner target `{}` has no token, but template `{key}` needs \
                             `${{position.asset_address}}`",
                            t.label
                        )));
                    }
                },
                other => {
                    return Err(Error::Config(format!(
                        "owner target `{}`: template `{key}` needs `${{position.{other}}}`, which \
                         an owner target does not supply — Orbit composes only what the owner \
                         attested (label, token, recipient)",
                        t.label
                    )));
                }
            };
            vars.insert(r, value);
        }
        let id = owner_leaf_position_id(&t.label);
        out.push(CaliberPosition {
            position_id: id.clone(),
            group_id: id,
            description: format!(
                "owner target: {} → {}",
                t.label,
                t.recipient.to_checksum(None)
            ),
            instruction_key: key.to_string(),
            vars,
            position_tokens: vec![],
            tags: vec!["owner-target".into()],
            source: owner_source(&t.label),
            also_from: Vec::new(),
        });
    }
    Ok(out)
}

/// Extract every `${config.<name>}` reference from template text.
fn scan_config_refs(body: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let needle = "${config.";
    let mut i = 0;
    while let Some(pos) = body[i..].find(needle) {
        let start = i + pos + needle.len();
        match body[start..].find('}') {
            Some(rel) => {
                let name = body[start..start + rel].trim();
                if !name.is_empty() {
                    out.insert(name.to_string());
                }
                i = start + rel + 1;
            }
            None => break,
        }
    }
    out
}

/// Per-chain helper constants (PoC helper-defaults.ts).
pub const HELPER_DEFAULTS: &[(u64, &str, &str)] = &[
    (
        1,
        "unsigned_math_helper_address",
        "0x836C9007DbD73fcFC473190304C72b7E39BaBb91",
    ),
    // Every seed address must have code on its declared chain: `helper_addresses_have_code`
    // checks each composition and `tests/helper_code_guard.rs` checks every seed row.
    (
        1,
        "caliber_helper_address",
        "0x6E2ED2f457c41F38556Ab0c2b1185cc9e6563d8D",
    ),
    (
        1,
        "morpho_address",
        "0xBBBBBbbBBb9cC5e90e3b3Af64bdAF62C37EEFFCb",
    ),
    (
        1,
        "morpho_v2_liquidity_lens_address",
        "0x5171Bc00DA5Fc7Ae1eDe189d88B980cAEfb6c690",
    ),
    (
        1,
        "aavev3_core_instance",
        "0x87870Bca3F3fD6335C3F4ce8392D69350B4fA4E2",
    ),
    // No chain-1 or chain-42161 `key_value_store_address`: the shared per-caller store (the 8453
    // row below) is seeded on a chain only once it is deployed there.
    (
        1,
        "swap_module",
        "0x923c98b22F9c367A109E93f7dfBaCa28b20C17C3",
    ),
    (
        1,
        "flash_loan_aggregator",
        "0x820D35e62Ad73a5Dc7b81d54cE993080d2064065",
    ),
    (
        8453,
        "unsigned_math_helper_address",
        "0x3D623B199E290358416415eA7e05B635E442e3c0",
    ),
    // The Base helper the published Base packages declare; it answers `eq`, `addressEq` and
    // `extractElementFromStaticTuple` (`caliber_helper_seeds_answer_eq` in tests/helper_code_guard.rs).
    (
        8453,
        "caliber_helper_address",
        "0xC62d6FDC4e77C4d006784bc4805703b37fFCc4b7",
    ),
    // The shared, ownerless, per-caller key-value store (OrbitKeyValueStore); values are
    // namespaced by the caller. A package-declared `key_value_store_address` still wins.
    (
        8453,
        "key_value_store_address",
        "0x50d3E87133533cE8D142a6D09Eb635D0ea98433E",
    ),
    (
        8453,
        "context_helper_address",
        "0x0f431322E1fF2500D4C5a4E090A7Da7344F953BE",
    ),
    (
        8453,
        "morpho_address",
        "0xBBBBBbbBBb9cC5e90e3b3Af64bdAF62C37EEFFCb",
    ),
    // No `morpho_v2_liquidity_lens_address` on Base: the lens has no code there, so a Base
    // composition that references the key fails in `collect_config` instead of using a codeless address.
    (
        8453,
        "aavev3_core_instance",
        "0xA238Dd80C259a72e81d7e4664a9801593F98d1c5",
    ),
    (
        42161,
        "unsigned_math_helper_address",
        "0x3D623B199E290358416415eA7e05B635E442e3c0",
    ),
    (
        42161,
        "caliber_helper_address",
        "0x6b09a22087B5D6C7E1051ee9a8AA94eA56C91008",
    ),
    (
        42161,
        "context_helper_address",
        "0x0f431322E1fF2500D4C5a4E090A7Da7344F953BE",
    ),
];

// ── caliber model ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CaliberPosition {
    pub position_id: String,
    pub group_id: String,
    pub description: String,
    pub instruction_key: String,
    /// Var key → value (render order comes from the manifest fields).
    pub vars: BTreeMap<String, String>,
    pub position_tokens: Vec<String>,
    pub tags: Vec<String>,
    /// Where this position came from ("existing" | "package:<id>"), for the diff summary; not rendered.
    #[serde(default)]
    pub source: String,
    /// The other sources that declare this same position (one entry is kept per position id).
    /// Not rendered; empty for a position only one source declares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_from: Vec<String>,
}

impl CaliberPosition {
    /// Every source that declares this position, `source` first.
    pub fn sources(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.source.as_str()).chain(self.also_from.iter().map(String::as_str))
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CaliberDoc {
    pub chain_id: u64,
    /// The Safe — rendered as `caliber_address`.
    pub caliber_address: String,
    pub positions: Vec<CaliberPosition>,
    /// Per-chain infrastructure/protocol addresses declared by the installed packages'
    /// curator-signed manifests (`chains.<id>.config`), merged conflict-free. The first-consulted
    /// source in `collect_config`; the compiled-in `HELPER_DEFAULTS` is the fallback, and a key
    /// neither knows is a named refusal. Optional in older persisted docs.
    #[serde(default)]
    pub package_config: std::collections::BTreeMap<String, String>,
}

fn quote(v: &str) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| format!("\"{v}\""))
}

/// PoC `yamlScalar`: `${token_list.x}` references stay unquoted.
fn yaml_scalar(v: &str) -> String {
    let is_ref = v.starts_with("${")
        && v.ends_with('}')
        && v[2..v.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+-_".contains(c));
    if is_ref { v.to_string() } else { quote(v) }
}

/// The closed, Orbit-owned vocabulary of config keys resolved per install. Not declarable by
/// package authors: a package's vars are literals copied to every subscriber, so this is how a
/// package names "the installing subscriber's operator".
///
/// Each resolved address is pinned into the root the owner signs, so a rotated operator needs a
/// new root. They are resolved at compose time and never persisted in [`CaliberDoc`].
///
/// `hyperliquid_signer_address` (DIA-3417) is Orbit's separate Hyperliquid key, so a package's
/// Hyperliquid signer step registers that key and never the operator.
pub const SUBSCRIBER_RESOLVED_KEYS: [&str; 4] = [
    "caliber_address",
    "operator_address",
    "guardian_address",
    "hyperliquid_signer_address",
];

/// The per-install identities [`SUBSCRIBER_RESOLVED_KEYS`] resolves from. `caliber_address` is
/// not here (the Safe is the composition's subject and lives on [`CaliberDoc`]). `None` means the
/// machine has not configured one; it is never an empty string or a default.
#[derive(Debug, Clone, Default)]
pub struct SubscriberIdentity {
    pub operator_address: Option<String>,
    pub guardian_address: Option<String>,
    /// Orbit's separate Hyperliquid key (`hl_key`), made when a composition needs it.
    pub hyperliquid_signer_address: Option<String>,
}

impl SubscriberIdentity {
    /// The identity a package audit resolves with. The audit asks whether a package composes, not
    /// whether it composes on a given machine, so the stand-ins are visibly synthetic and never reach
    /// a root: the audit transpiles and discards.
    pub fn for_package_audit() -> Self {
        Self {
            operator_address: Some("0x00000000000000000000000000000000a0d17e11".into()),
            guardian_address: Some("0x000000000000000000000000000000000a0d17ed".into()),
            hyperliquid_signer_address: Some("0x00000000000000000000000000000000a0d1e7e1".into()),
        }
    }
}

/// PoC `collectConfig`: caliber_address first, remaining required keys sorted, resolved from the
/// per-chain helper seeds. An unresolvable key is a named error, never guessed.
pub fn collect_config(
    doc: &CaliberDoc,
    integrations_dir: &str,
    identity: &SubscriberIdentity,
) -> Result<Vec<(String, String, String)>> {
    // A package-declared value for a subscriber-resolved key is refused: `package_config` is
    // consulted first for ordinary keys, so accepting it would let a curator pin every subscriber's
    // operator. The refusal names the key and does not echo the offered value.
    for key in SUBSCRIBER_RESOLVED_KEYS {
        if doc.package_config.contains_key(key) {
            return Err(Error::Config(format!(
                "a package manifest declares `{key}`, which is a SUBSCRIBER-RESOLVED key: \
                 Orbit resolves it per install from this machine's own identity, and a package \
                 may not supply it. Remove it from the manifest's `chains.<id>.config`"
            )));
        }
    }
    // The required config keys are whatever the position templates reference at the pinned ref.
    let mut required: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for p in &doc.positions {
        for k in template_config_refs(integrations_dir, &p.instruction_key)? {
            required.insert(k);
        }
        // Generic templates receive subscriber references through position vars (e.g.
        // `to: ${config.guardian_address}`); these are required too.
        for value in p.vars.values() {
            required.extend(scan_config_refs(value));
        }
    }
    required.remove("caliber_address");
    let mut out = vec![(
        "caliber_address".to_string(),
        "address".to_string(),
        doc.caliber_address.clone(),
    )];
    // The other two keys of the closed vocabulary, resolved from this install and refused by name
    // when unconfigured (the address is pinned into the root an owner signs).
    for (key, value) in [
        ("operator_address", identity.operator_address.as_deref()),
        ("guardian_address", identity.guardian_address.as_deref()),
        (
            "hyperliquid_signer_address",
            identity.hyperliquid_signer_address.as_deref(),
        ),
    ] {
        if !required.remove(key) {
            continue;
        }
        let Some(v) = value else {
            return Err(Error::Config(format!(
                "a position template at the pinned ref references `${{config.{key}}}`, and this \
                 machine has no {key} configured. Orbit resolves it per install and never \
                 guesses one — it is pinned into the root you sign"
            )));
        };
        out.push((key.to_string(), "address".to_string(), v.to_string()));
    }
    for key in required {
        // Authority order: (1) the installed packages' curator-signed manifests
        // (`doc.package_config`), (2) the compiled-in seed table, with a deprecation warning per
        // resolution. A key neither source knows is a named refusal.
        if let Some(addr) = doc.package_config.get(&key) {
            out.push((key.clone(), "address".to_string(), addr.clone()));
            continue;
        }
        match HELPER_DEFAULTS
            .iter()
            .find(|(c, k, _)| *c == doc.chain_id && *k == key.as_str())
        {
            Some((_, _, addr)) => {
                if !doc.package_config.is_empty() {
                    tracing::warn!(
                        key = %key,
                        chain_id = doc.chain_id,
                        "config address resolved from the built-in seed table, not the package manifest — declare it under the manifest's per-chain `config` (the built-in fallback will be removed)"
                    );
                }
                out.push((key.clone(), "address".to_string(), (*addr).to_string()))
            }
            None => {
                return Err(Error::Config(format!(
                    "Missing required config value: {key} (chain {}) — referenced by a position \
                     template at the pinned ref, but neither an installed package manifest \
                     (`chains.{}.config`) nor the built-in helper seeds declare it; composition \
                     never guesses",
                    doc.chain_id, doc.chain_id
                )));
            }
        }
    }
    Ok(out)
}

/// Every config address this composition references must be a contract on the chain it will run
/// against (one `eth_getCode` per distinct address), so a missing helper is reported by address,
/// key and chain rather than as a downstream weiroll error.
///
/// Runs against the composition's own fork before the valuation proof, on the resolved config.
/// `caliber_address` is exempt: the Safe is not required to carry code.
pub async fn helper_addresses_have_code(
    provider: &crate::chain::RootProvider,
    doc: &CaliberDoc,
    integrations_dir: &str,
    identity: &SubscriberIdentity,
) -> Result<()> {
    use alloy::providers::Provider;

    let mut codeless: Vec<String> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    for (key, kind, value) in collect_config(doc, integrations_dir, identity)? {
        // Subscriber identities are recipients, not infrastructure contracts; EOAs are expected.
        if kind != "address" || SUBSCRIBER_RESOLVED_KEYS.contains(&key.as_str()) {
            continue;
        }
        let Ok(addr) = value.parse::<alloy::primitives::Address>() else {
            // A malformed address is named here rather than emitted into a command word.
            codeless.push(format!("{key} = {value} (not a valid address)"));
            continue;
        };
        match provider.get_code_at(addr).await {
            Ok(code) if !code.is_empty() => {}
            Ok(_) => codeless.push(format!("{key} = {value}")),
            // Unreadable is not codeless: an RPC failure is reported separately and does not block.
            Err(e) => unreadable.push(format!("{key} = {value}: {e}")),
        }
    }
    if !unreadable.is_empty() {
        tracing::warn!(
            chain_id = doc.chain_id,
            "could not verify code for {} config address(es): {}",
            unreadable.len(),
            unreadable.join("; ")
        );
    }
    if codeless.is_empty() {
        return Ok(());
    }
    Err(Error::Config(format!(
        "BLOCKED: {} config address(es) referenced by this composition have NO CODE on chain {}: \
         {}. The instructions would call an address with no contract, which returns empty \
         returndata and surfaces four frames down as weiroll's \
         \"Only one return value permitted (static)\" — naming nothing. Fix the address (the \
         installed package manifest's per-chain `config` block, or the built-in helper seeds) \
         before composing.",
        codeless.len(),
        doc.chain_id,
        codeless.join(", ")
    )))
}

/// Render the caliber. Byte-stable output: config keys are scan-derived and sorted; every position
/// writes its `!include instructions/<key>.yaml` from the key alone; every var the curator's
/// package supplied is written, sorted (`vars` is a BTreeMap). The transpiler validates
/// referenced-but-missing vars and tolerates supplied-but-unreferenced ones.
pub fn render_caliber_yaml(
    doc: &CaliberDoc,
    integrations_dir: &str,
    identity: &SubscriberIdentity,
) -> Result<String> {
    let mut config = collect_config(doc, integrations_dir, identity)?;
    let mut transfer_addresses = std::collections::BTreeMap::new();
    // The pinned transpiler re-parses raw position vars as YAML scalars, which turns low-valued hex
    // addresses (e.g. 0x000…bEEF) into integers. The transfer template declares both fields as
    // addresses, so those literals are routed through typed config to keep their exact value.
    for (index, position) in doc.positions.iter().enumerate() {
        let fields: &[&str] = match position.instruction_key.as_str() {
            "transfer" => &["asset_address", "to"],
            // The fixed Gas variant has the same typed address boundary; role placeholders are
            // untouched.
            "gas-top-up" => &["to"],
            _ => continue,
        };
        for &field in fields {
            let Some(value) = position.vars.get(field) else {
                continue;
            };
            if !value.starts_with("0x") || value.len() != 42 {
                continue;
            }
            let address: alloy::primitives::Address = value
                .parse()
                .map_err(|e| Error::Config(format!("transfer {field} is not an address: {e}")))?;
            let key = format!(
                "transfer_literal_{:x}",
                alloy::primitives::keccak256(
                    format!("{}:{field}", position.position_id).as_bytes()
                )
            );
            let canonical = address.to_checksum(None);
            if let Some((_, ty, existing)) = config.iter().find(|(name, _, _)| name == &key) {
                if ty != "address" || existing != &canonical {
                    return Err(Error::Config(
                        "transfer address config key collision".into(),
                    ));
                }
            } else {
                config.push((key.clone(), "address".into(), canonical));
            }
            transfer_addresses.insert((index, field), format!("${{config.{key}}}"));
        }
    }
    config.sort_by(|a, b| a.0.cmp(&b.0));
    let mut lines: Vec<String> = vec!["config:".into()];
    for (key, ty, value) in &config {
        lines.push(format!("  {key}:"));
        lines.push(format!("    type: {}", quote(ty)));
        lines.push(format!("    value: {}", quote(value)));
    }
    lines.push(String::new());
    lines.push("positions:".into());
    if doc.positions.is_empty() {
        lines.push("  []".into());
    }
    for (index, p) in doc.positions.iter().enumerate() {
        // Resolution is the boundary and the provenance: refuse an unreviewed key here, naming it
        // and the ref, and make the include name the family the template actually came from.
        let resolved = resolve_template(integrations_dir, &p.instruction_key)?;
        lines.push(format!("  - id: {}", quote(&p.position_id)));
        lines.push(format!("    group_id: {}", quote(&p.group_id)));
        lines.push(format!("    description: {}", quote(&p.description)));
        lines.push(format!(
            "    instructions: !include \"../../../{}/{}.yaml\"",
            resolved.family.dir(),
            p.instruction_key
        ));
        if !p.position_tokens.is_empty() {
            lines.push("    position_tokens:".into());
            for t in &p.position_tokens {
                lines.push(format!("      - {}", quote(t)));
            }
        }
        if !p.tags.is_empty() {
            lines.push("    tags:".into());
            for t in &p.tags {
                lines.push(format!("      - {}", quote(t)));
            }
        }
        if !p.vars.is_empty() {
            lines.push("    vars:".into());
            // Pass-through: every supplied var, sorted for byte-stability.
            for (field, v) in &p.vars {
                let rendered = transfer_addresses
                    .get(&(index, field.as_str()))
                    .unwrap_or(v);
                lines.push(format!("      {field}: {}", yaml_scalar(rendered)));
            }
        }
    }
    Ok(format!("{}\n", lines.join("\n")))
}

#[cfg(test)]
mod source_tests {
    use super::*;

    /// One derivation, so a config writing the URL form and a manifest writing the bare form agree.
    #[test]
    fn every_spelling_of_a_repo_normalises_to_the_same_owner_repo() {
        for spelling in [
            "MakinaHQ/makina-test-integrations",
            "https://github.com/MakinaHQ/makina-test-integrations",
            "https://github.com/MakinaHQ/makina-test-integrations/",
            "https://github.com/MakinaHQ/makina-test-integrations.git",
            "git@github.com:MakinaHQ/makina-test-integrations.git",
            "  MakinaHQ/makina-test-integrations  ",
        ] {
            assert_eq!(
                owner_repo(spelling),
                "MakinaHQ/makina-test-integrations",
                "spelling {spelling:?} must not read as a different repo"
            );
        }
        // The default is derived through the same function, so the const and config form agree.
        assert_eq!(default_source(), owner_repo(INTEGRATIONS_REPO));
    }

    /// Through the deserializer, not a hand-built struct: the value arrives from a config file.
    fn settings(toml_src: &str) -> crate::settings::Settings {
        toml::from_str(toml_src).expect("fixture parses")
    }

    #[test]
    fn an_unconfigured_machine_composes_from_the_production_catalog() {
        assert_eq!(configured_source(&settings("")), default_source());
        // `[compose]` present but naming no repo gives the same answer.
        let s =
            settings("[compose]\nintegrations_dir = \"/tmp/x\"\nintegrations_ref = \"deadbeef\"\n");
        assert_eq!(configured_source(&s), default_source());
    }

    #[test]
    fn both_makinahq_catalogs_are_allowlisted() {
        assert!(source_is_allowlisted("MakinaHQ/makina-integrations"));
        assert!(source_is_allowlisted("MakinaHQ/makina-test-integrations"));
        assert!(source_is_allowlisted(
            "https://github.com/MakinaHQ/makina-test-integrations"
        ));
        assert!(source_is_allowlisted("Meph1587/hypercore-integrations"));
        assert!(!source_is_allowlisted("Meph1587/unreviewed-integrations"));
        assert!(!source_is_allowlisted("OtherOwner/hypercore-integrations"));
        assert!(!source_is_allowlisted("EvilCorp/unreviewed-integrations"));
    }

    #[test]
    fn a_staging_machine_composes_from_the_catalog_it_names() {
        let s = settings(
            "[compose]\nintegrations_dir = \"/tmp/x\"\nintegrations_ref = \"deadbeef\"\n\
             integrations_repo = \"https://github.com/MakinaHQ/makina-test-integrations\"\n",
        );
        assert_eq!(configured_source(&s), "MakinaHQ/makina-test-integrations");
        assert_ne!(
            configured_source(&s),
            default_source(),
            "a staging machine must not resolve to production — that is the whole point"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(id: &str, key: &str, vars: &[(&str, &str)]) -> CaliberPosition {
        CaliberPosition {
            position_id: id.into(),
            group_id: "0".into(),
            description: "d".into(),
            instruction_key: key.into(),
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            position_tokens: vec!["0xToKen".into()],
            tags: vec!["yield".into()],
            source: "existing".into(),
            also_from: Vec::new(),
        }
    }

    fn doc_of(positions: Vec<CaliberPosition>) -> CaliberDoc {
        CaliberDoc {
            chain_id: 8453,
            caliber_address: "0x5aFE00000000000000000000000000000000A001".into(),
            positions,
            package_config: Default::default(),
        }
    }

    /// The default source is derived, not restated.
    #[test]
    fn the_default_source_is_owner_slash_repo_and_matches_the_repo_url() {
        let src = default_source();
        assert_eq!(
            src.matches('/').count(),
            1,
            "`<owner>/<repo>` has exactly one slash: {src}"
        );
        assert!(
            INTEGRATIONS_REPO.ends_with(&src),
            "the derived source must be the tail of the clone URL, or the two have drifted: \
             {INTEGRATIONS_REPO} vs {src}"
        );
        assert!(!src.starts_with("http"), "the scheme must be gone: {src}");
    }

    /// The closed, Orbit-owned vocabulary of per-install config keys, not declarable by package authors.
    mod subscriber_resolved_keys {
        use super::*;

        /// A repo whose template references the given `${config.*}` keys.
        fn repo_needing(keys: &[&str]) -> tempfile::TempDir {
            let d = tempfile::tempdir().unwrap();
            let sub = d.path().join("instructions");
            std::fs::create_dir_all(&sub).unwrap();
            let body: String = keys
                .iter()
                .map(|k| format!("  x: ${{config.{k}}}\n"))
                .collect();
            std::fs::write(sub.join("ops.yaml"), format!("actions:\n{body}")).unwrap();
            d
        }

        fn doc_needing() -> CaliberDoc {
            doc_of(vec![pos("p1", "ops", &[])])
        }

        fn identity(op: Option<&str>, gu: Option<&str>) -> SubscriberIdentity {
            SubscriberIdentity {
                operator_address: op.map(str::to_string),
                guardian_address: gu.map(str::to_string),
                hyperliquid_signer_address: Some(HL.into()),
            }
        }

        const HL: &str = "0x3333333333333333333333333333333333333333";

        /// DIA-3417: a signer step naming the separate key gets this install's key; one naming the
        /// operator still gets the operator; a manifest may supply neither.
        #[test]
        fn a_template_naming_the_separate_key_gets_it_and_the_operator_still_works() {
            let repo = repo_needing(&["hyperliquid_signer_address"]);
            let dir = repo.path().to_string_lossy();
            let got = collect_config(&doc_needing(), &dir, &identity(Some(OP), Some(GU))).unwrap();
            assert!(
                got.iter()
                    .any(|(k, _, v)| k == "hyperliquid_signer_address" && v == HL)
            );
            assert!(!got.iter().any(|(k, _, _)| k == "operator_address"));
            let legacy = repo_needing(&["operator_address"]);
            let got = collect_config(
                &doc_needing(),
                &legacy.path().to_string_lossy(),
                &identity(Some(OP), Some(GU)),
            )
            .unwrap();
            assert!(
                got.iter()
                    .any(|(k, _, v)| k == "operator_address" && v == OP)
            );
            let mut none = identity(Some(OP), Some(GU));
            none.hyperliquid_signer_address = None;
            let err = collect_config(&doc_needing(), &dir, &none).unwrap_err();
            assert!(err.to_string().contains("hyperliquid_signer_address"));
            let mut doc = doc_needing();
            doc.package_config
                .insert("hyperliquid_signer_address".into(), OP.into());
            assert!(collect_config(&doc, &dir, &identity(Some(OP), Some(GU))).is_err());
        }

        const OP: &str = "0x1111111111111111111111111111111111111111";
        const GU: &str = "0x2222222222222222222222222222222222222222";

        /// A template that names the operator gets this subscriber's operator, resolved at compose
        /// time from the machine's own identity.
        #[test]
        fn the_operator_and_guardian_resolve_from_this_install() {
            let repo = repo_needing(&["operator_address", "guardian_address"]);
            let got = collect_config(
                &doc_needing(),
                &repo.path().to_string_lossy(),
                &identity(Some(OP), Some(GU)),
            )
            .expect("both are resolvable");
            let by_key: std::collections::BTreeMap<_, _> = got
                .iter()
                .map(|(k, _, v)| (k.as_str(), v.as_str()))
                .collect();
            assert_eq!(by_key.get("operator_address"), Some(&OP));
            assert_eq!(by_key.get("guardian_address"), Some(&GU));
        }

        #[test]
        fn position_references_resolve_both_recipients_and_require_identity() {
            let repo = repo_needing(&[]);
            let mut doc = doc_needing();
            doc.positions[0]
                .vars
                .insert("to".into(), "${config.operator_address}".into());
            let mut guardian = doc.positions[0].clone();
            guardian.position_id = "p2".into();
            guardian
                .vars
                .insert("to".into(), "${config.guardian_address}".into());
            doc.positions.push(guardian);
            let dir = repo.path().to_string_lossy();
            let config = collect_config(&doc, &dir, &identity(Some(OP), Some(GU))).unwrap();
            assert!(
                config
                    .iter()
                    .any(|(k, _, v)| k == "operator_address" && v == OP)
            );
            assert!(
                config
                    .iter()
                    .any(|(k, _, v)| k == "guardian_address" && v == GU)
            );
            let err = collect_config(&doc, &dir, &identity(Some(OP), None)).unwrap_err();
            assert!(err.to_string().contains("guardian_address"));
        }

        #[tokio::test]
        async fn eoa_recipients_do_not_require_contract_code() {
            use alloy::providers::{Provider, ProviderBuilder};
            let repo = repo_needing(&["operator_address", "guardian_address"]);
            // No RPC server: identity recipients must not trigger getCode.
            let provider = ProviderBuilder::new()
                .connect_http("http://127.0.0.1:1".parse().unwrap())
                .erased();
            helper_addresses_have_code(
                &provider,
                &doc_needing(),
                &repo.path().to_string_lossy(),
                &identity(Some(OP), Some(GU)),
            )
            .await
            .unwrap();
        }

        /// `package_config` is consulted first for ordinary keys, so a curator's signed manifest must
        /// not be able to supply `operator_address` and pin every subscriber's operator.
        #[test]
        fn a_manifest_may_not_supply_a_subscriber_resolved_key() {
            let repo = repo_needing(&["operator_address"]);
            let mut doc = doc_needing();
            doc.package_config.insert(
                "operator_address".into(),
                "0xdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
            );
            let err = collect_config(
                &doc,
                &repo.path().to_string_lossy(),
                &identity(Some(OP), Some(GU)),
            )
            .expect_err("a manifest declaring a subscriber-resolved key must REFUSE")
            .to_string();
            assert!(err.contains("operator_address"), "name the key: {err}");
            assert!(
                !err.contains("0xdeadbeef"),
                "do not echo the curator's value as if it were a candidate: {err}"
            );
        }

        /// Unresolvable is a named refusal, never an empty string or a guess.
        #[test]
        fn an_unconfigured_identity_refuses_by_name() {
            let repo = repo_needing(&["guardian_address"]);
            let err = collect_config(
                &doc_needing(),
                &repo.path().to_string_lossy(),
                &identity(Some(OP), None),
            )
            .expect_err("no guardian configured")
            .to_string();
            assert!(err.contains("guardian_address"), "{err}");
        }

        /// An ordinary key still resolves through the normal authority order; the guard covers only
        /// the subscriber-resolved names.
        #[test]
        fn an_ordinary_key_still_comes_from_the_manifest() {
            let repo = repo_needing(&["morpho_address"]);
            let mut doc = doc_needing();
            doc.package_config
                .insert("morpho_address".into(), OP.into());
            let got = collect_config(&doc, &repo.path().to_string_lossy(), &identity(None, None))
                .expect("an ordinary key is the manifest's to declare");
            assert!(got.iter().any(|(k, _, v)| k == "morpho_address" && v == OP));
        }

        /// The vocabulary is a constant: adding a name means editing this list.
        #[test]
        fn the_vocabulary_is_closed_and_named() {
            assert_eq!(
                SUBSCRIBER_RESOLVED_KEYS,
                [
                    "caliber_address",
                    "operator_address",
                    "guardian_address",
                    "hyperliquid_signer_address"
                ],
                "the set is CLOSED and Orbit-owned; widening it is a ruling, not a refactor"
            );
        }
    }

    /// `-x` is a deliberate namespace, not an overlay: the family an op came from is a fact about the op.
    mod the_x_family {
        use super::*;

        /// A repo with whichever families the caller asks for, each holding `stem`, built in a tempdir.
        fn repo_with(families: &[&str], stem: &str) -> tempfile::TempDir {
            let d = tempfile::tempdir().unwrap();
            for fam in families {
                let sub = d.path().join(fam);
                std::fs::create_dir_all(&sub).unwrap();
                std::fs::write(sub.join(format!("{stem}.yaml")), "actions: []\n").unwrap();
            }
            d
        }

        fn dir_of(d: &tempfile::TempDir) -> String {
            d.path().to_string_lossy().to_string()
        }

        /// An op that exists only in `instructions-x/` resolves, and the generated caliber's
        /// `!include` points at the family it came from.
        #[test]
        fn an_x_only_op_resolves_and_the_generated_include_names_its_family() {
            let repo = repo_with(&["instructions-x"], "ops-transfer");
            let dir = dir_of(&repo);

            let resolved = resolve_template(&dir, "ops-transfer")
                .expect("an op present only in the -x family must resolve");
            assert_eq!(resolved.family, Family::MakinaX);

            let doc = doc_of(vec![pos("p1", "ops-transfer", &[])]);
            let yaml =
                render_caliber_yaml(&doc, &dir, &SubscriberIdentity::default()).expect("renders");
            assert!(
                yaml.contains("../../../instructions-x/ops-transfer.yaml"),
                "the emitted include must name the family the op came from: {yaml}"
            );
        }

        /// A repo with no `-x` directory behaves as before.
        #[test]
        fn a_repo_without_the_x_family_is_untouched() {
            let repo = repo_with(&["instructions"], "aave-v3-supply");
            let dir = dir_of(&repo);

            let resolved = resolve_template(&dir, "aave-v3-supply").expect("resolves");
            assert_eq!(resolved.family, Family::Reviewed);

            let doc = doc_of(vec![pos("p1", "aave-v3-supply", &[])]);
            let yaml =
                render_caliber_yaml(&doc, &dir, &SubscriberIdentity::default()).expect("renders");
            assert!(
                yaml.contains("../../../instructions/aave-v3-supply.yaml"),
                "{yaml}"
            );
            assert!(
                !yaml.contains("instructions-x"),
                "a repo with no -x family must never mention one: {yaml}"
            );
        }

        /// A stem in both families refuses, naming both paths; never last-wins or first-wins.
        #[test]
        fn the_same_stem_in_both_families_is_a_hard_refusal_naming_both() {
            let repo = repo_with(&["instructions", "instructions-x"], "ops-transfer");
            let dir = dir_of(&repo);

            let err = resolve_template(&dir, "ops-transfer")
                .expect_err("a stem in both families cannot be resolved to one of them");
            let msg = err.to_string();
            assert!(
                msg.contains("instructions/ops-transfer.yaml")
                    && msg.contains("instructions-x/ops-transfer.yaml"),
                "the refusal must name BOTH paths so the reader can go look: {msg}"
            );
        }

        /// The fixture really contains both files, and removing either one resolves cleanly.
        #[test]
        fn the_collision_fixture_is_a_real_collision() {
            let repo = repo_with(&["instructions", "instructions-x"], "ops-transfer");
            let dir = dir_of(&repo);
            for fam in ["instructions", "instructions-x"] {
                assert!(
                    std::path::Path::new(&dir)
                        .join(fam)
                        .join("ops-transfer.yaml")
                        .is_file(),
                    "precondition: {fam} must really hold the stem"
                );
            }
            // Each family alone resolves, so the refusal comes from the collision.
            for fam in ["instructions", "instructions-x"] {
                let one = repo_with(&[fam], "ops-transfer");
                assert!(resolve_template(&dir_of(&one), "ops-transfer").is_ok());
            }
        }

        /// A key in neither family names both places it was looked for.
        #[test]
        fn a_missing_key_names_both_families_it_was_sought_in() {
            let repo = repo_with(&["instructions"], "something-else");
            let msg = resolve_template(&dir_of(&repo), "nope")
                .expect_err("missing")
                .to_string();
            assert!(
                msg.contains("instructions/nope.yaml") && msg.contains("instructions-x/nope.yaml"),
                "both searched paths must be named: {msg}"
            );
        }
    }

    /// A debt leg is identified by the template's own declaration at the pinned ref, never by the
    /// instruction key's name.
    #[test]
    fn a_debt_leg_is_identified_by_the_templates_own_declaration() {
        assert!(
            template_declares_debt(templates(), "debt-widget").unwrap(),
            "a template declaring `is_debt: true` is a debt leg"
        );
        // The opposite shape, so an always-`true` predicate would fail.
        assert!(
            !template_declares_debt(templates(), "notdebt-widget").unwrap(),
            "`is_debt: false` is not a debt leg"
        );
        assert!(
            !template_declares_debt(templates(), "morpho-vault-v1").unwrap(),
            "a template that says nothing about debt is not a debt leg"
        );
        // An unresolvable key is an error, never `false`.
        assert!(
            template_declares_debt(templates(), "no-such-instruction").is_err(),
            "an unknown key must not read as `not debt`"
        );
    }

    /// A package that pins its own reviewed tree is classified against that tree.
    #[test]
    fn a_package_is_classified_against_the_tree_it_pins() {
        let state = tempfile::tempdir().unwrap();
        let default_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(default_dir.path().join("instructions")).unwrap();
        let default_dir = default_dir.path().to_string_lossy().to_string();
        let sha = "46beab229b6a1ddc991702fc9b0f396fdf7027eb";
        // The pinned tree, already staged as an immutable snapshot (no clone).
        let pinned = state
            .path()
            .join("integrations/_snapshots/Meph1587/hypercore-integrations")
            .join(sha)
            .join("instructions-x");
        std::fs::create_dir_all(&pinned).unwrap();
        std::fs::write(
            pinned.join("hyperliquid-cash.yaml"),
            "- name: deposit\n  is_debt: false\n",
        )
        .unwrap();
        std::fs::write(
            pinned.join("hyperliquid-loan.yaml"),
            "- name: borrow\n  is_debt: true\n",
        )
        .unwrap();
        let mut manifest: crate::packages::PackageManifest = serde_json::from_str(include_str!(
            "../../tests/fixtures/curator/packages/dialectic/hyperliquid-perps/0.1.5/manifest.json"
        ))
        .unwrap();
        let default_source = "MakinaHQ/makina-integrations";
        let classify = |m: &crate::packages::PackageManifest, key: &str| {
            package_template_declares_debt(state.path(), &default_dir, default_source, m, key)
        };
        assert_eq!(
            manifest.metadata.integrations_ref.as_deref(),
            Some(format!("Meph1587/hypercore-integrations@{sha}").as_str())
        );
        assert!(
            !classify(&manifest, "hyperliquid-cash").unwrap(),
            "not debt"
        );
        assert!(
            classify(&manifest, "hyperliquid-loan").unwrap(),
            "a real debt leg"
        );
        assert!(
            classify(&manifest, "no-such-instruction").is_err(),
            "still fail closed"
        );
        // Without the pin, the default tree is read, where the key is unknown.
        manifest.metadata.integrations_ref = None;
        assert!(classify(&manifest, "hyperliquid-cash").is_err());
        // A pin to the default source reads the default tree too.
        manifest.metadata.integrations_ref = Some(format!("{default_source}@{sha}"));
        assert!(classify(&manifest, "hyperliquid-cash").is_err());
    }

    /// Two positions sharing an instruction key and a label collapse onto one id; composition
    /// refuses rather than dropping one.
    #[test]
    fn compose_refuses_a_colliding_catalog_key_naming_both_positions() {
        let doc = doc_of(vec![
            pos(
                "329739000000000000000000000000000000000",
                "morpho-market-collateral",
                &[("label", "Morpho USDC/cbETH")],
            ),
            pos(
                "283627000566499071649420091244043149583",
                "morpho-market-collateral",
                &[("label", "Morpho USDC/cbETH")],
            ),
        ]);
        let err = preflight_catalog_keys(&doc)
            .expect_err("a shared catalog key must refuse, not silently drop one")
            .to_string();
        // Both ids and the shared key are named.
        assert!(
            err.contains("329739000000000000000000000000000000000"),
            "{err}"
        );
        assert!(
            err.contains("283627000566499071649420091244043149583"),
            "{err}"
        );
        assert!(err.contains("morpho-market-collateral"), "{err}");
        assert!(err.contains("Morpho USDC/cbETH"), "{err}");
        // It says whose fix it is: a label is curator copy.
        assert!(err.contains("CURATOR"), "{err}");
    }

    /// Positions that merely share an instruction key are normal (every Morpho market uses the same template).
    #[test]
    fn two_positions_that_share_a_label_do_not_collapse() {
        let doc = doc_of(vec![
            pos(
                "329739000000000000000000000000000000000",
                "morpho-market-collateral",
                &[("label", "Morpho USDC/cbETH 77")],
            ),
            pos(
                "283627000566499071649420091244043149583",
                "morpho-market-collateral",
                &[("label", "Morpho USDC/cbETH 86")],
            ),
        ]);
        preflight_catalog_keys(&doc)
            .expect("distinct labels on one template are the normal case and must compose");
    }

    /// `compose_root` checks the reported additions against what was actually emitted.
    #[test]
    fn every_position_in_root_diff_added_appears_in_the_artifact() {
        let doc = doc_of(vec![
            pos("329739", "morpho-market-collateral", &[("label", "A")]),
            pos("283627", "morpho-market-collateral", &[("label", "B")]),
        ]);
        // The artifact came back with only one of them.
        let err = assert_artifact_contains_composed_set(&doc, &["329739".to_string()])
            .expect_err("a composed position missing from the artifact must refuse")
            .to_string();
        assert!(
            err.contains("283627"),
            "the refusal must name the position that vanished: {err}"
        );
        assert!(
            !err.contains("- 329739"),
            "and must not accuse the one that IS present: {err}"
        );

        // Both emitted: composition proceeds.
        assert_artifact_contains_composed_set(&doc, &["329739".to_string(), "283627".to_string()])
            .expect("a complete artifact must compose");
        // Extra ids in the artifact are not this check's business.
        assert_artifact_contains_composed_set(
            &doc,
            &["329739".into(), "283627".into(), "999".into()],
        )
        .expect("this asserts containment, not equality");
    }

    // Minimal valid rootfile entries are parsed by the real library loader, to exercise the
    // distinction between its accounting index and the position IDs retained in HARVEST leaves.
    fn emitted_coverage_action(position: &str, kind: u8) -> String {
        format!(
            r#"
[instructions.example.action."position-{position}"]
position_id = "{position}"
description = "Coverage fixture"
is_debt = false
group_id = "0"
instruction_type = {kind}
affected_tokens = []
position_tokens = []
commands = ["0xeacf9ba6010100ff00000081694b33ec7ae7f9f402f2b5fc17063c03222f5809"]
state = ["0x0000000000000000000000000000000000000000000000000000000000000000"]
bitmap = "0"
inputs_slots = []
"#
        )
    }

    async fn emitted_coverage_library(raw: &str) -> crate::instructions::InstructionLibrary {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), raw).unwrap();
        crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
            file.path().to_owned(),
        ))
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn harvest_only_artifact_covers_positions_without_claiming_accounting() {
        let doc = doc_of(vec![pos("1100", "cash", &[]), pos("1101", "perp", &[])]);
        let lib = emitted_coverage_library(&format!(
            "{}{}",
            emitted_coverage_action("1100", 2),
            emitted_coverage_action("1101", 2)
        ))
        .await;
        assert_eq!(lib.count(), 2);
        assert!(
            lib.position_ids().is_empty(),
            "HARVEST does not imply accounting"
        );
        assert_artifact_contains_composed_actions(&doc, &lib).unwrap();
        assert!(lib.paired_accounting("1100").is_err());
    }

    #[tokio::test]
    async fn missing_harvest_action_still_refuses_its_requested_position() {
        let doc = doc_of(vec![pos("1100", "cash", &[]), pos("1101", "perp", &[])]);
        let lib = emitted_coverage_library(&emitted_coverage_action("1100", 2)).await;
        let error = assert_artifact_contains_composed_actions(&doc, &lib)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("1101") && error.contains("ABSENT"),
            "{error}"
        );
        assert!(
            !error.contains("- 1100"),
            "present action must not be blamed: {error}"
        );
        // An unrelated action is not evidence for the missing requested ID.
        let unrelated = emitted_coverage_library(&format!(
            "{}{}",
            emitted_coverage_action("1100", 2),
            emitted_coverage_action("9999", 2)
        ))
        .await;
        assert!(assert_artifact_contains_composed_actions(&doc, &unrelated).is_err());
    }

    #[tokio::test]
    async fn mixed_artifact_coverage_retains_accounting_and_harvest_positions() {
        let doc = doc_of(vec![pos("1100", "cash", &[]), pos("2200", "venue", &[])]);
        let lib = emitted_coverage_library(&format!(
            "{}{}",
            emitted_coverage_action("1100", 2),
            emitted_coverage_action("2200", 1)
        ))
        .await;
        assert_eq!(lib.position_ids(), vec!["2200"]);
        assert_artifact_contains_composed_actions(&doc, &lib).unwrap();
    }

    /// The generic-template fixtures dir. Templates carry `${config.*}` / `${position.*}` refs but
    /// not the real transpiler blueprints; these tests exercise render/resolve/scan only.
    fn templates() -> &'static str {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/generic-templates"
        )
    }

    /// The only seeded key-value store is the shared per-caller Orbit store on Base; a
    /// package-declared store always wins.
    #[test]
    fn the_key_value_store_seed_is_the_orbit_store_on_base_only() {
        const STORE: &str = "0x50d3E87133533cE8D142a6D09Eb635D0ea98433E";
        const DECLARED: &str = "0x00000000000000000000000000000000000000C5";
        let kv_rows: Vec<_> = HELPER_DEFAULTS
            .iter()
            .filter(|(_, k, _)| *k == "key_value_store_address")
            .collect();
        assert_eq!(kv_rows, vec![&(8453, "key_value_store_address", STORE)]);
        let doc = |chain_id: u64, declared: Option<&str>| CaliberDoc {
            chain_id,
            caliber_address: "0x5aFE00000000000000000000000000000000A001".into(),
            positions: vec![pos("1", "kv-widget", &[("label", "x")])],
            package_config: declared
                .map(|v| ("key_value_store_address".to_string(), v.to_string()))
                .into_iter()
                .collect(),
        };
        let resolved = |d: &CaliberDoc| {
            collect_config(d, templates(), &SubscriberIdentity::default())
                .unwrap()
                .into_iter()
                .find(|(k, _, _)| k == "key_value_store_address")
                .map(|(_, _, v)| v)
        };
        assert_eq!(
            resolved(&doc(8453, None)).as_deref(),
            Some(STORE),
            "Base resolves to the seeded Orbit store"
        );
        assert_eq!(
            resolved(&doc(8453, Some(DECLARED))).as_deref(),
            Some(DECLARED),
            "a package override wins"
        );
        for chain_id in [1u64, 42161] {
            let err = render_caliber_yaml(
                &doc(chain_id, None),
                templates(),
                &SubscriberIdentity::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("Missing required config value: key_value_store_address"),
                "{chain_id}: {err}"
            );
            assert_eq!(
                resolved(&doc(chain_id, Some(DECLARED))).as_deref(),
                Some(DECLARED)
            );
        }
    }

    #[test]
    fn renders_config_scanned_and_all_vars_passed_through() {
        let doc = CaliberDoc {
            chain_id: 1,
            caliber_address: "0x5aFE00000000000000000000000000000000A001".into(),
            positions: vec![pos(
                "190354774460700706313461980309120708444",
                "morpho-vault-v1",
                &[
                    ("vault_address", "0xVaUlT"),
                    ("label", "Vault A"),
                    ("asset_address", "${token_list.mainnet.USDC}"),
                ],
            )],
            package_config: Default::default(),
        };
        let y = render_caliber_yaml(&doc, templates(), &SubscriberIdentity::default()).unwrap();
        // Config is scan-derived from the template and sorted; all vars pass through, sorted.
        let expected = r#"config:
  caliber_address:
    type: "address"
    value: "0x5aFE00000000000000000000000000000000A001"
  unsigned_math_helper_address:
    type: "address"
    value: "0x836C9007DbD73fcFC473190304C72b7E39BaBb91"

positions:
  - id: "190354774460700706313461980309120708444"
    group_id: "0"
    description: "d"
    instructions: !include "../../../instructions/morpho-vault-v1.yaml"
    position_tokens:
      - "0xToKen"
    tags:
      - "yield"
    vars:
      asset_address: ${token_list.mainnet.USDC}
      label: "Vault A"
      vault_address: "0xVaUlT"
"#;
        assert_eq!(y, expected);
    }

    /// A var name that appears nowhere in `src/` survives into the rendered caliber: every package
    /// var is passed through, never filtered by a compiled list.
    #[test]
    fn an_unknown_package_var_survives_into_the_caliber() {
        let doc = CaliberDoc {
            chain_id: 1,
            caliber_address: "0xS".into(),
            positions: vec![pos(
                "1",
                "test-widget",
                &[("cc115_novel_probe_var", "0xNOVEL")],
            )],
            package_config: Default::default(),
        };
        let y = render_caliber_yaml(&doc, templates(), &SubscriberIdentity::default()).unwrap();
        assert!(
            y.contains("cc115_novel_probe_var: \"0xNOVEL\""),
            "the unknown var must reach the caliber verbatim:\n{y}"
        );
    }

    /// A manifest-declared per-chain `config` address outranks the compiled-in seed table, and a
    /// manifest-declared key that no seed knows composes purely from the manifest.
    #[test]
    fn manifest_declared_config_outranks_the_seed_table() {
        let mut package_config = std::collections::BTreeMap::new();
        // A key the arbitrum seeds don't have.
        package_config.insert(
            "morpho_v2_liquidity_lens_address".to_string(),
            "0x00000000000000000000000000000000000000A1".to_string(),
        );
        let doc = CaliberDoc {
            chain_id: 42161,
            caliber_address: "0x5aFE00000000000000000000000000000000A001".into(),
            positions: vec![pos("1", "morpho-vault-v2", &[("label", "x")])],
            package_config,
        };
        let yaml = render_caliber_yaml(&doc, templates(), &SubscriberIdentity::default())
            .expect("manifest-supplied key composes");
        assert!(
            yaml.contains("0x00000000000000000000000000000000000000A1"),
            "{yaml}"
        );

        // A manifest value for a seeded key wins over the seed.
        let mut package_config = std::collections::BTreeMap::new();
        package_config.insert(
            "morpho_address".to_string(),
            "0x00000000000000000000000000000000000000B2".to_string(),
        );
        let doc = CaliberDoc {
            chain_id: 1,
            caliber_address: "0x5aFE00000000000000000000000000000000A001".into(),
            positions: vec![pos(
                "2",
                "morpho-vault-v1",
                &[
                    ("vault_address", "0xVaUlT"),
                    ("label", "V"),
                    ("asset_address", "${token_list.mainnet.USDC}"),
                ],
            )],
            package_config,
        };
        let config = collect_config(&doc, templates(), &SubscriberIdentity::default()).unwrap();
        for (key, _, value) in &config {
            if key == "morpho_address" {
                assert_eq!(
                    value, "0x00000000000000000000000000000000000000B2",
                    "the manifest is the authority; the seed is the fallback"
                );
            }
        }
    }

    #[test]
    fn unresolvable_config_key_is_a_named_error_never_guessed() {
        // morpho-vault-v2's template references the v2 lens, absent from the arbitrum seeds, so the
        // derived required list refuses by name.
        let doc = CaliberDoc {
            chain_id: 42161,
            caliber_address: "0x5aFE00000000000000000000000000000000A001".into(),
            positions: vec![pos("1", "morpho-vault-v2", &[("label", "x")])],
            package_config: Default::default(),
        };
        let err = render_caliber_yaml(&doc, templates(), &SubscriberIdentity::default())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Missing required config value: morpho_v2_liquidity_lens_address"),
            "{err}"
        );
        // An unknown instruction key (no template at the ref) refuses naming the key.
        let doc2 = CaliberDoc {
            chain_id: 1,
            caliber_address: "0x0".into(),
            positions: vec![pos("1", "quantum-yield-v9", &[])],
            package_config: Default::default(),
        };
        let err = render_caliber_yaml(&doc2, templates(), &SubscriberIdentity::default())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("quantum-yield-v9") && err.contains("reviewed instructions"),
            "{err}"
        );
    }

    #[test]
    fn empty_positions_renders_empty_list() {
        let doc = CaliberDoc {
            chain_id: 1,
            caliber_address: "0xS".into(),
            positions: vec![],
            package_config: Default::default(),
        };
        let y = render_caliber_yaml(&doc, templates(), &SubscriberIdentity::default()).unwrap();
        assert!(y.contains("positions:\n  []"), "{y}");
    }
}

/// Persisted caliber source: `<state>/calibers/<safe>.yaml` (JSON body; the rendered yaml is
/// derived) with the root it was last known to produce, for staleness detection.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct StoredCaliber {
    pub produced_root: String,
    pub integrations_ref: String,
    pub doc: CaliberDoc,
}

pub fn caliber_path(state_dir: &std::path::Path, safe: &str) -> std::path::PathBuf {
    state_dir.join("calibers").join(format!("{safe}.json"))
}

pub fn store_caliber(state_dir: &std::path::Path, safe: &str, sc: &StoredCaliber) -> Result<()> {
    let p = caliber_path(state_dir, safe);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Error::Config(format!("calibers dir: {e}")))?;
    }
    // Each reviewed preimage is retained by root, so a later pending composition does not erase the
    // model for the still-active root.
    let archive = state_dir
        .join("calibers")
        .join("by-root")
        .join(hex::encode(safe));
    std::fs::create_dir_all(&archive)?;
    if let Some(previous) = load_caliber(state_dir, safe) {
        let hash = previous
            .produced_root
            .parse::<alloy::primitives::B256>()
            .map_err(|e| Error::Config(e.to_string()))?;
        crate::perms::write_private(
            &archive.join(format!("{hash:x}.json")),
            &serde_json::to_vec(&previous).map_err(|e| Error::Config(e.to_string()))?,
        )?;
    }
    let hash = sc
        .produced_root
        .parse::<alloy::primitives::B256>()
        .map_err(|e| Error::Config(format!("invalid produced root: {e}")))?;
    crate::perms::write_private(
        &archive.join(format!("{hash:x}.json")),
        &serde_json::to_vec(sc).map_err(|e| Error::Config(e.to_string()))?,
    )?;
    std::fs::write(&p, serde_json::to_string_pretty(sc).unwrap())
        .map_err(|e| Error::Config(format!("write {}: {e}", p.display())))
}

/// Rewrite the stored record of `sc.produced_root` in place (its by-root copy, and the current one
/// only when it is that root's), leaving a newer pending composition untouched. Local metadata
/// only: the leaves and root are unchanged.
pub fn replace_caliber_for_root(
    state_dir: &std::path::Path,
    safe: &str,
    sc: &StoredCaliber,
) -> Result<()> {
    let hash = sc
        .produced_root
        .parse::<alloy::primitives::B256>()
        .map_err(|e| Error::Config(format!("invalid produced root: {e}")))?;
    let archive = state_dir
        .join("calibers")
        .join("by-root")
        .join(hex::encode(safe));
    std::fs::create_dir_all(&archive)?;
    crate::perms::write_private(
        &archive.join(format!("{hash:x}.json")),
        &serde_json::to_vec(sc).map_err(|e| Error::Config(e.to_string()))?,
    )?;
    if load_caliber(state_dir, safe)
        .is_some_and(|c| c.produced_root.eq_ignore_ascii_case(&sc.produced_root))
    {
        let p = caliber_path(state_dir, safe);
        std::fs::write(
            &p,
            serde_json::to_string_pretty(sc).map_err(|e| Error::Config(e.to_string()))?,
        )
        .map_err(|e| Error::Config(format!("write {}: {e}", p.display())))?;
    }
    Ok(())
}

pub fn load_caliber(state_dir: &std::path::Path, safe: &str) -> Option<StoredCaliber> {
    let raw = std::fs::read_to_string(caliber_path(state_dir, safe)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Load the persisted preimage for the root currently enforced by the Safe,
/// even when a newer proposal is pending or was rejected.
pub fn load_caliber_for_root(
    state: &std::path::Path,
    safe: &str,
    root: &str,
) -> Option<StoredCaliber> {
    if let Some(current) = load_caliber(state, safe)
        && current.produced_root.eq_ignore_ascii_case(root)
    {
        return Some(current);
    }
    let hash = root.parse::<alloy::primitives::B256>().ok()?;
    let bytes = std::fs::read(
        state
            .join("calibers")
            .join("by-root")
            .join(hex::encode(safe))
            .join(format!("{hash:x}.json")),
    )
    .ok()?;
    let stored: StoredCaliber = serde_json::from_slice(&bytes).ok()?;
    (stored.produced_root.eq_ignore_ascii_case(root)).then_some(stored)
}

/// What approving a package covers. Approval is whole-package: every position the package has in
/// the root being signed is allowed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ApprovalScope {
    pub package_id: String,
    pub name: String,
    pub positions: Vec<String>,
    pub sentence: String,
    /// The package steps this root carries, in the curator's signed words.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<crate::packages::activation_steps::AlsoItem>,
}

pub fn approval_sentence(name: &str, positions: &[String]) -> String {
    match positions {
        // A list with nothing in it is not proof that nothing is allowed; the review shows what is needed.
        [] => format!(
            "{name} lists no positions of its own here. Anything it needs is shown in the review before you sign."
        ),
        [one] => format!("Approving {name} allows its one position: {one}."),
        many => format!(
            "Approving {name} allows all {} of its positions: {}.",
            many.len(),
            many.join(", ")
        ),
    }
}

/// First-party packages whose positions come from what the user confirmed (a transfer list, gas
/// top-up amounts): (package id, what approving it lets the agent do, one plain row per position),
/// described by what they allow, never by raw addresses.
const OWNER_CONFIRMED_SCOPES: &[(&str, &str, &str)] = &[
    (
        "dialectic/erc20-transfers",
        "lets your agent send the tokens you choose to the addresses you approve",
        "A transfer you confirmed",
    ),
    (
        "dialectic/gas-top-up",
        "lets your agent top up gas from your Safe for its own accounts and the addresses you approve, within the amounts you set",
        "A gas top-up you set",
    ),
];

/// The plain sentence for an owner-confirmed package, if `package_id` is one.
pub fn owner_confirmed_sentence(package_id: &str, name: &str) -> Option<String> {
    OWNER_CONFIRMED_SCOPES
        .iter()
        .find(|(id, _, _)| *id == package_id)
        .map(|(_, allows, _)| format!("Approving {name} {allows}."))
}

/// The `package_id` the approval scope uses for addresses the user added.
pub const OWNER_TARGETS_SCOPE: &str = "owner-targets";

/// Whether owner-facing text would show something raw: an address-like hex run (`0x` and 8+ hex digits).
pub(crate) fn looks_raw(text: &str) -> bool {
    text.match_indices("0x").any(|(i, _)| {
        text[i + 2..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .count()
            >= 8
    })
}

/// The longest package name or position description a row the owner confirms shows.
const SHOWN_TEXT_MAX: usize = 120;

/// A position as the owner reads it: its label, unless there is none, it is only the raw id, or it
/// carries a raw address.
fn plain_position(p: &CaliberPosition) -> String {
    // Outside text reaches this row only through the shared check (`owner_text`, round 5).
    let Some(d) = crate::owner_text::shown_text(&p.description, SHOWN_TEXT_MAX) else {
        return "an unnamed position".to_string();
    };
    if d == p.position_id || looks_raw(d) {
        "an unnamed position".to_string()
    } else {
        d.to_string()
    }
}

/// What the owner is told when some change in a root cannot be attributed to a package or to an
/// address they added. A partial list would read as complete, so only the count is shown.
pub fn approval_scope_incomplete(changed: usize, undescribed: usize) -> String {
    let what = match changed {
        1 => "one position".to_string(),
        n => format!("{n} positions"),
    };
    let which = match (changed, undescribed) {
        (1, _) => "it couldn't be described here".to_string(),
        (_, 1) => "one of them couldn't be described here".to_string(),
        (c, u) if c == u => "none of them could be described here".to_string(),
        (_, u) => format!("{u} of them couldn't be described here"),
    };
    format!(
        "This approval adds or changes {what}, and {which}, so no summary is shown. Review the details below before you approve."
    )
}

/// Packages that gain or change at least one position from `before` to `after`, each with all of
/// its positions in `after`, rendered from the composition itself. A kept position whose
/// instruction or values change counts as a change, as does a package newly declaring a position
/// another package already had; a position several packages declare is listed under each. Addresses
/// the user added are listed under [`OWNER_TARGETS_SCOPE`].
///
/// `Err` carries the owner sentence for a root where some added or changed position belongs to no
/// package and no added address, since the summary would be incomplete.
pub fn approval_scope(
    before: &[CaliberPosition],
    after: &[CaliberPosition],
    names: &BTreeMap<String, String>,
) -> std::result::Result<Vec<ApprovalScope>, String> {
    let had: BTreeMap<&str, &CaliberPosition> =
        before.iter().map(|p| (p.position_id.as_str(), p)).collect();
    // The position itself is new, or its instruction or values change.
    let changed = |p: &CaliberPosition| {
        had.get(p.position_id.as_str())
            .is_none_or(|b| b.instruction_key != p.instruction_key || b.vars != p.vars)
    };
    // ...or this source did not declare it before.
    let changed_for = |p: &CaliberPosition, source: &str| {
        changed(p)
            || had
                .get(p.position_id.as_str())
                .is_some_and(|b| !b.sources().any(|s| s == source))
    };
    let mut by_package: BTreeMap<&str, Vec<(&CaliberPosition, bool)>> = BTreeMap::new();
    let (mut changed_count, mut undescribed) = (0usize, 0usize);
    for p in after {
        let mut described = false;
        for source in p.sources() {
            let key = if let Some(id) = source.strip_prefix("package:") {
                id
            } else if crate::owner_targets::owner_label(source).is_some() {
                OWNER_TARGETS_SCOPE
            } else {
                continue;
            };
            described = true;
            let entry = by_package.entry(key).or_default();
            // A position is one row per package even if listed twice.
            if !entry.iter().any(|(q, _)| q.position_id == p.position_id) {
                entry.push((p, changed_for(p, source)));
            }
        }
        if changed(p) {
            changed_count += 1;
            if !described {
                undescribed += 1;
            }
        }
    }
    if undescribed > 0 {
        return Err(approval_scope_incomplete(changed_count, undescribed));
    }
    Ok(by_package
        .into_iter()
        .filter(|(_, ps)| ps.iter().any(|(_, c)| *c))
        .map(|(id, ps)| {
            let ps: Vec<&CaliberPosition> = ps.into_iter().map(|(p, _)| p).collect();
            if id == OWNER_TARGETS_SCOPE {
                let positions = vec!["An address you added".to_string(); ps.len()];
                let sentence = match ps.len() {
                    1 => "Approving this lets your agent send funds to one address you added."
                        .to_string(),
                    n => format!(
                        "Approving this lets your agent send funds to {n} addresses you added."
                    ),
                };
                return ApprovalScope {
                    package_id: id.to_string(),
                    name: "Addresses you added".to_string(),
                    positions,
                    sentence,
                    also: Vec::new(),
                };
            }
            let name = names
                .get(id)
                .and_then(|n| crate::owner_text::shown_text(n, SHOWN_TEXT_MAX))
                .map(str::to_string)
                .unwrap_or_else(|| crate::owner_text::signed_name(id));
            if let Some((_, _, row)) = OWNER_CONFIRMED_SCOPES.iter().find(|(pid, _, _)| *pid == id)
            {
                return ApprovalScope {
                    package_id: id.to_string(),
                    sentence: owner_confirmed_sentence(id, &name).unwrap_or_default(),
                    name,
                    positions: vec![row.to_string(); ps.len()],
                    also: Vec::new(),
                };
            }
            let positions: Vec<String> = ps.iter().map(|p| plain_position(p)).collect();
            ApprovalScope {
                package_id: id.to_string(),
                sentence: approval_sentence(&name, &positions),
                name,
                positions,
                also: Vec::new(),
            }
        })
        .collect())
}

#[cfg(test)]
mod root_archive_tests {
    use super::*;
    fn stored(byte: u8) -> StoredCaliber {
        StoredCaliber {
            produced_root: format!("{:#x}", alloy::primitives::B256::repeat_byte(byte)),
            integrations_ref: format!("revision-{byte}"),
            doc: CaliberDoc {
                chain_id: 8453,
                caliber_address: "0x1111111111111111111111111111111111111111".into(),
                positions: vec![],
                package_config: Default::default(),
            },
        }
    }
    #[test]
    fn pending_proposal_preserves_active_preimage_and_isolates_safes() {
        let temp = tempfile::tempdir().unwrap();
        let active = stored(1);
        let pending = stored(2);
        store_caliber(temp.path(), "first", &active).unwrap();
        store_caliber(temp.path(), "first", &pending).unwrap();
        assert_eq!(
            load_caliber(temp.path(), "first").unwrap().produced_root,
            pending.produced_root
        );
        assert_eq!(
            load_caliber_for_root(temp.path(), "first", &active.produced_root)
                .unwrap()
                .integrations_ref,
            active.integrations_ref
        );
        assert!(load_caliber_for_root(temp.path(), "second", &active.produced_root).is_none());
        let archive = temp
            .path()
            .join("calibers/by-root")
            .join(hex::encode("first"))
            .join(format!(
                "{}.json",
                active.produced_root.trim_start_matches("0x")
            ));
        std::fs::write(archive, serde_json::to_vec(&pending).unwrap()).unwrap();
        assert!(load_caliber_for_root(temp.path(), "first", &active.produced_root).is_none());
    }
}

// ── Curator-attributed tag preflight ────────────────────────────────────────

/// The transpiler's tag grammar, mirrored from the pinned transpiler's position parser
/// (`tag_str.split_once(':')`, "invalid tag format, expected 'tag:action'").
pub fn valid_tag(tag: &str) -> bool {
    tag.split_once(':').is_some()
}

/// The key the emitted action catalog ends up keyed on: `instruction_key` + the curator's `label`.
///
/// The rootfile's qualified names are `protocol.verb.LABEL`, so two positions sharing an
/// instruction key and a label collapse to one catalog entry and the second is dropped. A label
/// edit must never silently delete a position from a root the owner signs.
fn catalog_key(p: &CaliberPosition) -> (String, String) {
    (
        p.instruction_key.clone(),
        p.vars.get("label").cloned().unwrap_or_default(),
    )
}

/// Refuse when two positions in the requested set collapse to one catalog key: emitting the root
/// anyway would authorize positions that cannot be exercised or unwound. Every colliding group is
/// listed in one message.
pub fn preflight_catalog_keys(doc: &CaliberDoc) -> Result<()> {
    let mut by_key: BTreeMap<(String, String), Vec<&CaliberPosition>> = BTreeMap::new();
    for p in &doc.positions {
        by_key.entry(catalog_key(p)).or_default().push(p);
    }
    let collisions: Vec<_> = by_key.iter().filter(|(_, v)| v.len() > 1).collect();
    if collisions.is_empty() {
        return Ok(());
    }
    let mut lines = vec![
        "REFUSED: two or more positions collapse to ONE action-catalog key, so composing would \
         silently DROP all but the first from the emitted root."
            .to_string(),
    ];
    for ((key, label), group) in collisions {
        lines.push(format!(
            "\n  catalog key `{key}` + label \"{label}\" is shared by {} positions:",
            group.len()
        ));
        for p in group {
            lines.push(format!(
                "    - {} ({}){}",
                p.position_id,
                p.description,
                if p.source.is_empty() {
                    String::new()
                } else {
                    format!(" from {}", p.source)
                }
            ));
        }
    }
    lines.push(
        "\nThe rootfile's action names are `protocol.verb.LABEL`, so a shared label collapses \
         two positions into one entry. These are different positions — often different markets \
         with different oracles and different LLTVs — and the root would authorize one while \
         silently omitting the other.\n\nThis is a CURATOR fix: the package's manifest must give \
         each position a distinct label. Report the ids above to the curator. Composing a subset \
         that excludes one of each colliding pair (`position_ids`) also unblocks you."
            .to_string(),
    );
    Err(Error::Config(lines.join("\n")))
}

/// Every position the caller asked to compose is in the emitted artifact, so a composition cannot
/// claim a position it did not emit.
///
/// `emitted` must contain IDs from all emitted actions, not just accounting actions:
/// `InstructionLibrary::position_ids` is an accounting index and is empty for HARVEST-only
/// strategies. Production callers use [`assert_artifact_contains_composed_actions`].
pub fn assert_artifact_contains_composed_set(doc: &CaliberDoc, emitted: &[String]) -> Result<()> {
    let present: std::collections::BTreeSet<&str> = emitted.iter().map(String::as_str).collect();
    let missing: Vec<&CaliberPosition> = doc
        .positions
        .iter()
        .filter(|p| !present.contains(p.position_id.as_str()))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut lines = vec![format!(
        "REFUSED: {} position(s) were composed but are ABSENT from the emitted artifact. No root \
         was produced.",
        missing.len()
    )];
    for p in &missing {
        lines.push(format!(
            "  - {} ({}) via `{}`{}",
            p.position_id,
            p.description,
            p.instruction_key,
            if p.source.is_empty() {
                String::new()
            } else {
                format!(" from {}", p.source)
            }
        ));
    }
    lines.push(
        "\nThe transpiler dropped them. The known cause is two positions sharing an action-catalog \
         name (`protocol.verb.LABEL`), which the preflight above catches by label — this check is \
         the backstop for every other cause, because a root that silently omits a position is \
         signed by the owner and then governs a Safe that cannot act on it."
            .to_string(),
    );
    Err(Error::Config(lines.join("\n")))
}

/// Verify position coverage against the emitted leaves of every action kind (HARVEST operations
/// carry position IDs too). Proves each requested position emitted at least one action, not
/// accounting support or completeness of individual verbs.
pub fn assert_artifact_contains_composed_actions(
    doc: &CaliberDoc,
    emitted: &crate::instructions::InstructionLibrary,
) -> Result<()> {
    let ids: Vec<String> = emitted
        .iter()
        .map(|action| action.instruction.position_id.to_string())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_artifact_contains_composed_set(doc, &ids)
}

/// Fail fast, with attribution, before rendering/transpiling: Orbit transpiles the signed manifest
/// verbatim and never rewrites a tag, so a transpiler-invalid tag is a curator error. All offending
/// (source, position, tag) triples are listed in one message.
pub fn preflight_tags(doc: &CaliberDoc) -> Result<()> {
    let offending: Vec<String> = doc
        .positions
        .iter()
        .flat_map(|p| {
            p.tags.iter().filter(|t| !valid_tag(t)).map(move |t| {
                format!(
                    "[{}] position {} tag \"{t}\"",
                    if p.source.is_empty() {
                        "existing"
                    } else {
                        &p.source
                    },
                    p.position_id
                )
            })
        })
        .collect();
    if offending.is_empty() {
        return Ok(());
    }
    Err(Error::Config(format!(
        "cannot compose: {} position tag(s) are not valid \"tag:action\" format — the curator must re-emit the package with position tags omitted or in tag:action form (Orbit transpiles the signed manifest verbatim and will not alter it). Offending: {}",
        offending.len(),
        offending.join("; ")
    )))
}

/// The reassurance line for the compose/onboarding path (the migration wording does not fit here).
pub const FUNDS_NEVER_MOVE_COMPOSE: &str = "Funds never move when composing or onboarding: assets (tokens, vault shares) live in the SAFE; the module is pure config + permissions. This flow only writes local artifacts and prepares configuration calls for the OWNER to sign.";

// ── Merge and preservation proof ────────────────────────────────────────────

#[derive(Debug, Default, serde::Serialize)]
pub struct MergeSummary {
    pub kept: Vec<String>,
    pub removed: Vec<String>,
    /// (position_id, source package)
    pub added: Vec<(String, String)>,
    /// Added ids that already existed: one caliber entry; provenance stays per-package at the feed layer.
    pub deduped: Vec<String>,
    pub shared_sources: BTreeMap<String, Vec<String>>,
    /// Positions declared more than once with only a different label. One entry is kept; see [`Relabel`].
    pub relabeled: Vec<Relabel>,
}

/// One position whose declarations differed only in their label.
///
/// The label is display only: it becomes the last part of the action name (`protocol.verb.LABEL`,
/// the rootfile key) and is not part of the leaf hash. [`refuse_relabel_reaching_leaf`] checks per
/// template at compose time that `${position.label}` is used only as an instruction's `label:`.
///
/// Which label: a position already in the Safe's root keeps the root's label (so the root stays
/// byte-identical and anything stored by action name keeps matching). A position new to this
/// compose takes the label of the package being installed (one with nothing in the root yet) over
/// one already there, and a tie goes to the first source by name, independent of listing order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Relabel {
    pub position_id: String,
    pub instruction_key: String,
    /// The label this position has in the current root, when it is in it.
    pub from: Option<String>,
    /// The label kept.
    pub to: String,
    /// The source whose label is kept (the root's entry when
    /// `kept_existing_name`).
    pub label_from: String,
    /// True when the position is already in the root and kept its existing
    /// name; the incoming labels are in `other_labels`.
    pub kept_existing_name: bool,
    /// Every other label declared for it, sorted.
    pub other_labels: Vec<String>,
}

pub fn merge(
    existing: &CaliberDoc,
    add: Vec<CaliberPosition>,
    remove: &std::collections::BTreeSet<String>,
    keep_existing: bool,
) -> Result<(CaliberDoc, MergeSummary)> {
    let mut summary = MergeSummary::default();
    let mut positions: Vec<CaliberPosition> = Vec::new();
    if keep_existing {
        for p in &existing.positions {
            if remove.contains(&p.position_id) {
                summary.removed.push(p.position_id.clone());
            } else {
                summary.kept.push(p.position_id.clone());
                positions.push(p.clone());
            }
        }
    } else {
        summary
            .removed
            .extend(existing.positions.iter().map(|p| p.position_id.clone()));
    }
    // Who holds a new position's label (see [`Relabel`]): a source with anything in the root is
    // already there; one with nothing is being installed and ranks first.
    let root_sources: std::collections::BTreeSet<&str> = existing
        .positions
        .iter()
        .flat_map(CaliberPosition::sources)
        .collect();
    let rank = |p: &CaliberPosition| (root_sources.contains(p.source.as_str()), p.source.clone());
    let mut label_holder: BTreeMap<String, (bool, String)> = BTreeMap::new();
    let mut labels_seen: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for p in add {
        if let Some(existing) = positions
            .iter_mut()
            .find(|e| e.position_id == p.position_id)
        {
            if !same_position_permissions(existing, &p) {
                return Err(Error::Config(format!(
                    "position {} has conflicting declarations from {} and {} (template, group, vars, tokens or tags differ); refusing to discard or widen permissions",
                    p.position_id, existing.source, p.source,
                )));
            }
            // The label is display only; keep the one that ranks first.
            if let (Some(held), Some(incoming)) =
                (existing.vars.get("label").cloned(), p.vars.get("label"))
            {
                if &held != incoming {
                    let seen = labels_seen.entry(p.position_id.clone()).or_default();
                    seen.insert(held);
                    seen.insert(incoming.clone());
                }
                let r = rank(&p);
                if label_holder
                    .get(&p.position_id)
                    .is_none_or(|holder| r < *holder)
                {
                    existing.vars.insert("label".into(), incoming.clone());
                    existing.description = p.description.clone();
                    label_holder.insert(p.position_id.clone(), r);
                }
            }
            let sources = summary
                .shared_sources
                .entry(p.position_id.clone())
                .or_default();
            sources.extend([existing.source.clone(), p.source.clone()]);
            sources.sort();
            sources.dedup();
            // Keep every declaring source, not only the one shown as `source`.
            let mut all: Vec<String> = existing.sources().map(str::to_owned).collect();
            all.extend(p.sources().map(str::to_owned));
            if p.source < existing.source {
                existing.source = p.source.clone();
            }
            all.retain(|s| !s.is_empty() && *s != existing.source);
            all.sort();
            all.dedup();
            existing.also_from = all;
            summary.deduped.push(p.position_id.clone());
            continue;
        }
        summary
            .added
            .push((p.position_id.clone(), p.source.clone()));
        label_holder.insert(p.position_id.clone(), rank(&p));
        positions.push(p);
    }
    // A position already in the root keeps the root's label, so its action names and the root stay as they are.
    let root_by_id: BTreeMap<&str, &CaliberPosition> = existing
        .positions
        .iter()
        .map(|p| (p.position_id.as_str(), p))
        .collect();
    let mut kept_existing_name = std::collections::BTreeSet::new();
    for p in positions.iter_mut() {
        let Some(root) = root_by_id.get(p.position_id.as_str()) else {
            continue;
        };
        if !same_position_permissions(root, p) {
            continue;
        }
        // The root's description and label, byte for byte.
        p.description = root.description.clone();
        let (Some(root_label), Some(label)) =
            (root.vars.get("label"), p.vars.get("label").cloned())
        else {
            continue;
        };
        if *root_label != label {
            let seen = labels_seen.entry(p.position_id.clone()).or_default();
            seen.insert(root_label.clone());
            seen.insert(label);
            p.vars.insert("label".into(), root_label.clone());
        }
        kept_existing_name.insert(p.position_id.clone());
    }
    for (position_id, mut seen) in labels_seen {
        let Some(kept) = positions.iter().find(|p| p.position_id == position_id) else {
            continue;
        };
        let Some(to) = kept.vars.get("label").cloned() else {
            continue;
        };
        seen.remove(&to);
        let root = root_by_id.get(position_id.as_str());
        let kept_existing = kept_existing_name.contains(&position_id);
        summary.relabeled.push(Relabel {
            from: root.and_then(|r| r.vars.get("label").cloned()),
            instruction_key: kept.instruction_key.clone(),
            label_from: if kept_existing {
                root.map(|r| r.source.clone()).unwrap_or_default()
            } else {
                label_holder
                    .get(&position_id)
                    .map(|(_, source)| source.clone())
                    .unwrap_or_default()
            },
            kept_existing_name: kept_existing,
            other_labels: seen.into_iter().collect(),
            to,
            position_id,
        });
    }
    positions.sort_by(|a, b| a.position_id.cmp(&b.position_id));
    summary.deduped.sort();
    summary.deduped.dedup();
    Ok((
        CaliberDoc {
            chain_id: existing.chain_id,
            caliber_address: existing.caliber_address.clone(),
            positions,
            package_config: existing.package_config.clone(),
        },
        summary,
    ))
}

/// The leaf composition builds from one position a package declares, before
/// any merge (`compose_tools` adds exactly this for every installed package).
pub fn package_leaf(package_id: &str, p: &crate::packages::PackagePosition) -> CaliberPosition {
    let vars: BTreeMap<String, String> = p
        .vars
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
        .collect();
    CaliberPosition {
        position_id: p.position_id.clone(),
        group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
        description: vars
            .get("label")
            .cloned()
            .unwrap_or_else(|| p.position_id.clone()),
        instruction_key: p.instruction_key.clone(),
        vars,
        position_tokens: p.position_tokens.clone(),
        tags: p.tags.clone(),
        source: format!("package:{package_id}"),
        also_from: Vec::new(),
    }
}

/// The compiled-in seed value for `key` on `chain_id`, the fallback [`collect_config`] uses when no
/// package config names the key.
pub fn helper_default(chain_id: u64, key: &str) -> Option<&'static str> {
    HELPER_DEFAULTS
        .iter()
        .find(|(c, k, _)| *c == chain_id && *k == key)
        .map(|(_, _, v)| *v)
}

/// The integrations trees already on disk that a record composed at `integrations_ref` reads its
/// templates from, with no network: for each pinned source, the configured `[compose]` checkout when
/// it is that source at that exact sha with its assets present, else the immutable snapshot
/// `<state>/integrations/_snapshots/<owner>/<repo>/<sha>`. A pin with neither is left out, and no
/// pin at all gives none (the caller fails closed).
pub fn offline_template_trees(
    settings: &crate::settings::Settings,
    integrations_ref: Option<&str>,
) -> Vec<String> {
    let Some(pins) = integrations_ref.filter(|r| !r.is_empty()) else {
        return Vec::new();
    };
    let legacy;
    let pins = if pins.contains('@') {
        pins
    } else {
        legacy = format!("{}@{pins}", default_source());
        &legacy
    };
    let configured = configured_source(settings);
    pins.split('+')
        .filter_map(|raw| crate::packages::IntegrationsRef::parse(raw).ok())
        .filter_map(|pin| {
            if let Some(cc) = &settings.compose
                && pin.source() == configured
                && pin.sha.eq_ignore_ascii_case(cc.integrations_ref.trim())
                && transpile::assets_present(&cc.integrations_dir)
            {
                return Some(cc.integrations_dir.clone());
            }
            let d = settings
                .state_dir()
                .join("integrations")
                .join("_snapshots")
                .join(pin.source())
                .join(pin.sha.to_ascii_lowercase());
            d.is_dir().then(|| d.to_string_lossy().to_string())
        })
        .collect()
}

/// The config keys one leaf reads, as [`collect_config`] derives them: the `${config.*}`
/// references of its template (found in exactly one of `trees`, or byte-identical in several) and
/// of its vars. The per-install keys ([`SUBSCRIBER_RESOLVED_KEYS`]) are left out. `None` when the
/// template cannot be found offline, or differs between trees.
pub fn leaf_config_refs(
    trees: &[String],
    leaf: &CaliberPosition,
) -> Option<std::collections::BTreeSet<String>> {
    // Composition merges a template that several pinned sources carry byte-identically and refuses
    // one they define differently (`transpile::merge_instruction_union`); the same rule applies here.
    // A tree is skipped only when it has no copy at all; a template in both families, or an
    // unreadable copy, fails closed, and every copy must be in the same family with the same bytes.
    let mut found: Option<(Family, Vec<u8>)> = None;
    for tree in trees {
        let present: Vec<Family> = Family::ALL
            .into_iter()
            .filter(|f| template_path(tree, *f, &leaf.instruction_key).exists())
            .collect();
        let family = match present.as_slice() {
            [] => continue,
            [family] => *family,
            _ => return None,
        };
        let body = std::fs::read(template_path(tree, family, &leaf.instruction_key)).ok()?;
        match &found {
            Some(prev) if *prev != (family, body.clone()) => return None,
            Some(_) => {}
            None => found = Some((family, body)),
        }
    }
    let mut keys = scan_config_refs(&String::from_utf8(found?.1).ok()?);
    for value in leaf.vars.values() {
        keys.extend(scan_config_refs(value));
    }
    for key in SUBSCRIBER_RESOLVED_KEYS {
        keys.remove(key);
    }
    Some(keys)
}

/// The leaves of a root's record, each with the config keys it reads (`None`: not derivable
/// offline). The one equivalence used by both the removal check and the retained-claim check: an
/// installed package declares the same leaf only through [`RecordLeaves::declares`].
#[derive(Debug, Clone, Default)]
pub struct RecordLeaves {
    chain_id: u64,
    config: BTreeMap<String, String>,
    leaves: BTreeMap<String, (CaliberPosition, Option<std::collections::BTreeSet<String>>)>,
}

impl RecordLeaves {
    pub fn new(doc: &CaliberDoc, trees: &[String]) -> Self {
        Self::with_refs(doc, |leaf| leaf_config_refs(trees, leaf))
    }

    /// The same, with the referenced keys from `refs` (tests).
    pub fn with_refs(
        doc: &CaliberDoc,
        refs: impl Fn(&CaliberPosition) -> Option<std::collections::BTreeSet<String>>,
    ) -> Self {
        Self {
            chain_id: doc.chain_id,
            config: doc.package_config.clone(),
            leaves: doc
                .positions
                .iter()
                .map(|p| (p.position_id.clone(), (p.clone(), refs(p))))
                .collect(),
        }
    }

    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }

    /// Whether `candidate` (a package's own position, with its own chain config) composes to this
    /// root's leaf for its position id: the same permissions as a merge, and every config key the leaf
    /// reads resolving to the same value. A key the record holds and the candidate lacks is a
    /// mismatch; a key taken from the compiled-in seed must not be overridden. A leaf whose keys
    /// cannot be derived, or a position the record does not hold, is never the same (fail closed).
    pub fn declares(
        &self,
        candidate: &CaliberPosition,
        candidate_config: &BTreeMap<String, String>,
    ) -> bool {
        let Some((leaf, Some(refs))) = self.leaves.get(&candidate.position_id) else {
            return false;
        };
        let agree = |x: &str, y: &str| x == y || (x.starts_with("0x") && x.eq_ignore_ascii_case(y));
        same_position_permissions(leaf, candidate)
            && refs
                .iter()
                .all(|k| match (self.config.get(k), candidate_config.get(k)) {
                    (Some(a), Some(b)) => agree(a, b),
                    (Some(_), None) => false,
                    (None, theirs) => helper_default(self.chain_id, k)
                        .is_some_and(|d| theirs.is_none_or(|b| agree(d, b))),
                })
    }
}

fn same_position_permissions(a: &CaliberPosition, b: &CaliberPosition) -> bool {
    let normalized = |value: &str| {
        if value.starts_with("0x")
            && value.len().is_multiple_of(2)
            && value[2..].chars().all(|c| c.is_ascii_hexdigit())
        {
            value.to_ascii_lowercase()
        } else {
            value.to_string()
        }
    };
    // `label` is display only (see [`Relabel`]); it must be present on both or neither, and any
    // other var is identity.
    let vars = |p: &CaliberPosition| {
        p.vars
            .iter()
            .map(|(k, v)| {
                let v = if k == "label" {
                    String::new()
                } else {
                    normalized(v)
                };
                (k.clone(), v)
            })
            .collect::<BTreeMap<_, _>>()
    };
    let tokens = |p: &CaliberPosition| {
        p.position_tokens
            .iter()
            .map(|v| normalized(v))
            .collect::<Vec<_>>()
    };
    let tags = |p: &CaliberPosition| {
        p.tags
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
    };
    a.group_id == b.group_id
        && a.instruction_key == b.instruction_key
        && vars(a) == vars(b)
        && tokens(a) == tokens(b)
        && tags(a) == tags(b)
}

/// Refuse a relabel when the template uses `${position.label}` for anything but an instruction's
/// `label:` line, since then the label could reach the leaf.
///
/// Every file the template pulls in with `!include` is checked the same way, resolved as the pinned
/// transpiler does (`core/parser/include.rs`): an absolute path as is, a relative one against the
/// including file's directory, `.yaml`/`.yml` only, nested to any depth. An include that can't be
/// found, read or followed (a cycle, another extension) refuses.
pub fn refuse_relabel_reaching_leaf(relabeled: &[Relabel], integrations_dir: &str) -> Result<()> {
    for r in relabeled {
        let t = resolve_template(integrations_dir, &r.instruction_key)?;
        // The transpiler canonicalizes the caliber's relative `!include`, so the template's own
        // includes resolve against its real folder, not a symlink's.
        let top = std::fs::canonicalize(&t.path).ok();
        if !top.is_some_and(|top| template_label_is_display_only(&top, &[])) {
            return Err(Error::Config(format!(
                "These packages give one position different names ({}), and for this kind of \
                 position the name is part of what it is allowed to do, so they can't be \
                 combined. Only the label differs: install the package version that matches.",
                std::iter::once(&r.to)
                    .chain(&r.other_labels)
                    .map(|l| format!("\"{l}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    Ok(())
}

/// [`label_is_display_only`] for a template file and everything it includes; `false` for anything
/// that can't be followed.
fn template_label_is_display_only(
    path: &std::path::Path,
    ancestors: &[std::path::PathBuf],
) -> bool {
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    // A cycle, as the transpiler sees it: this file includes itself, here or further up. The same
    // file reached by two branches is not one.
    if ancestors.contains(&canonical) {
        return false;
    }
    let mut chain = ancestors.to_vec();
    chain.push(canonical);
    let Ok(body) = std::fs::read_to_string(path) else {
        return false;
    };
    if !label_is_display_only(&body) {
        return false;
    }
    let Some(includes) = include_targets(&body) else {
        return false;
    };
    // `path` is held as the transpiler holds it (`include.rs` process_path): a relative include joins
    // this path's folder and is then canonicalized, so a symlink is followed to its real folder; an
    // absolute include is used as written.
    includes.into_iter().all(|target| {
        let target = std::path::Path::new(&target);
        let resolved = if target.is_absolute() {
            target.to_path_buf()
        } else {
            let Some(joined) = path.parent().map(|dir| dir.join(target)) else {
                return false;
            };
            if !joined.is_file() {
                return false;
            }
            match std::fs::canonicalize(&joined) {
                Ok(real) => real,
                Err(_) => return false,
            }
        };
        let yaml = matches!(
            resolved.extension().and_then(|e| e.to_str()),
            Some("yaml" | "yml")
        );
        yaml && resolved.is_file() && template_label_is_display_only(&resolved, &chain)
    })
}

/// The path of every `!include` outside a whole-line comment. `None` when
/// one can't be read off its line (fail closed).
fn include_targets(body: &str) -> Option<Vec<String>> {
    const TAG: &str = "!include";
    let mut out = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            continue;
        }
        let mut rest = t;
        while let Some(at) = rest.find(TAG) {
            let after = rest[at + TAG.len()..].trim_start();
            let (target, tail) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let inner = &after[1..];
                    let end = inner.find(q)?;
                    (&inner[..end], &inner[end + 1..])
                }
                Some(_) => {
                    let end = after
                        .find(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | ']'))
                        .unwrap_or(after.len());
                    (&after[..end], &after[end..])
                }
                None => return None,
            };
            if target.is_empty() {
                return None;
            }
            out.push(target.to_string());
            rest = tail;
        }
    }
    Some(out)
}

/// Whether every `${position.label}` in a template is the whole value of a
/// `label:` line: the instruction's name and nothing else. A whole-line
/// comment is ignored; anything else that carries it (a trailing comment, an
/// anchor, an input value) answers no.
fn label_is_display_only(body: &str) -> bool {
    const REF: &str = "${position.label}";
    body.lines().all(|l| {
        let t = l.trim();
        if t.starts_with('#') || !t.contains(REF) {
            return true;
        }
        matches!(
            t.strip_prefix("label:").map(str::trim),
            Some(v) if v == REF || v == format!("\"{REF}\"") || v == format!("'{REF}'")
        )
    })
}

/// The hint `compose_root`'s refusal appends to each changed position: names
/// its parameter. Paths that take another parameter strip it. Never part of
/// [`PreservationOutcome::changed`], which accepted answers show as is.
pub(crate) const CHANGED_HINT: &str = " — likely cause: integrations-ref drift or config drift; pass accept_changed_existing=true ONLY for a deliberate migration";

#[derive(Debug, Default, serde::Serialize)]
pub struct PreservationOutcome {
    pub unchanged: Vec<String>,
    /// (position_id, what differs); any entry blocks delivery unless the caller passed
    /// accept_changed_existing.
    pub changed: Vec<(String, String)>,
}

/// The trust crux: every kept position's transpiled instruction entries must be byte-identical to
/// the current on-chain root's, so the user's existing action space is never silently re-derived.
pub fn preservation_proof(
    current: &crate::instructions::InstructionLibrary,
    fresh: &crate::instructions::InstructionLibrary,
    kept_ids: &[String],
) -> PreservationOutcome {
    let mut out = PreservationOutcome::default();
    for pid in kept_ids {
        let cur: std::collections::BTreeMap<&str, &crate::instructions::Action> = current
            .iter()
            .filter(|a| a.instruction.position_id.to_string() == *pid)
            .map(|a| (a.qualified_name.as_str(), a))
            .collect();
        let new: std::collections::BTreeMap<&str, &crate::instructions::Action> = fresh
            .iter()
            .filter(|a| a.instruction.position_id.to_string() == *pid)
            .map(|a| (a.qualified_name.as_str(), a))
            .collect();
        let mut diffs: Vec<String> = Vec::new();
        for (name, ca) in &cur {
            match new.get(name) {
                None => diffs.push(format!("instruction `{name}` MISSING from the new root")),
                Some(na) => {
                    let (c, n) = (&ca.instruction, &na.instruction);
                    if c.commands != n.commands {
                        diffs.push(format!("`{name}`: commands differ"));
                    }
                    if c.state != n.state {
                        diffs.push(format!("`{name}`: state differs"));
                    }
                    if c.bitmap != n.bitmap {
                        diffs.push(format!("`{name}`: bitmap differs"));
                    }
                    if c.affected_tokens != n.affected_tokens
                        || c.position_tokens != n.position_tokens
                    {
                        diffs.push(format!("`{name}`: token lists differ"));
                    }
                    if ca.leaf_hash != na.leaf_hash && diffs.is_empty() {
                        diffs.push(format!(
                            "`{name}`: leaf hash differs (metadata-level change)"
                        ));
                    }
                }
            }
        }
        for name in new.keys() {
            if !cur.contains_key(name) {
                diffs.push(format!("instruction `{name}` NEW under a kept position id"));
            }
        }
        if diffs.is_empty() {
            out.unchanged.push(pid.clone());
        } else {
            out.changed.push((pid.clone(), diffs.join("; ")));
        }
    }
    out
}

/// The owner-target leaf: everything from the template, verb locked to the closed set, id derived
/// from the label. Uses synthetic templates of the same shape as `instructions-x/transfer.yaml`
/// (`- name:` + `${position.*}`).
#[cfg(test)]
mod owner_leaf_tests {
    use super::*;
    use crate::owner_targets::{OwnerTarget, TargetKind, owner_leaf_position_id};
    use alloy::primitives::address;

    const RECIP: alloy::primitives::Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
    const USDC: alloy::primitives::Address = address!("833589fCD6eDb6E08f4c7C32D4f71b54bdA02913");

    fn tree(transfer_body: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("instructions")).unwrap();
        std::fs::create_dir_all(dir.path().join("instructions-x")).unwrap();
        std::fs::write(
            dir.path().join("instructions-x/transfer.yaml"),
            transfer_body,
        )
        .unwrap();
        dir
    }

    const TRANSFER: &str = "- name: transfer_to_address\n  is_debt: false\n  instruction_type: \"HARVEST\"\n  affected_tokens: []\n  instruction:\n    label: ${position.label}\n    inputs:\n      asset_address:\n        value: ${position.asset_address}\n      to:\n        value: ${position.to}\n";

    fn target(label: &str) -> OwnerTarget {
        OwnerTarget {
            safe: "demo".into(),
            label: label.into(),
            recipient: RECIP,
            kind: TargetKind::Erc20,
            token: Some(USDC),
            added_unix: 1,
            added_via: "console".into(),
        }
    }

    #[test]
    fn an_erc20_target_becomes_a_transfer_leaf_with_the_templates_own_vars() {
        let dir = tree(TRANSFER);
        let leaves =
            owner_leaf_positions(dir.path().to_str().unwrap(), &[target("Binance")]).unwrap();
        assert_eq!(leaves.len(), 1);
        let l = &leaves[0];
        assert_eq!(l.source, "owner:Binance");
        assert_eq!(l.instruction_key, "transfer");
        assert_eq!(l.position_id, owner_leaf_position_id("Binance"));
        assert_eq!(l.group_id, l.position_id);
        assert!(
            l.position_id.parse::<alloy::primitives::U256>().is_ok(),
            "a U256 decimal id"
        );
        assert_eq!(l.vars["label"], "Binance");
        assert_eq!(l.vars["to"], "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        assert_eq!(
            l.vars["asset_address"],
            "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
        );
        assert_eq!(
            l.vars.len(),
            3,
            "exactly the template's refs, nothing invented"
        );
        assert!(l.position_tokens.is_empty());
        assert_eq!(l.tags, ["owner-target"]);
        // Stable across runs; the preservation proof depends on it.
        assert_eq!(
            owner_leaf_position_id("Binance"),
            owner_leaf_position_id("Binance")
        );
        assert_ne!(
            owner_leaf_position_id("Binance"),
            owner_leaf_position_id("binance")
        );
    }

    #[test]
    fn a_template_verb_outside_the_closed_set_is_refused_at_compose() {
        let dir = tree(&TRANSFER.replace("transfer_to_address", "transfer_all_to"));
        let e = owner_leaf_positions(dir.path().to_str().unwrap(), &[target("Binance")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("resolved to verb `transfer_all_to`"), "{e}");
        assert!(
            e.contains("not an egress verb Orbit will compose for an owner target"),
            "{e}"
        );
    }

    #[test]
    fn a_template_asking_for_a_var_the_owner_did_not_supply_is_refused_naming_it() {
        let dir = tree(&format!(
            "{TRANSFER}      amount:\n        value: ${{position.amount}}\n"
        ));
        let e = owner_leaf_positions(dir.path().to_str().unwrap(), &[target("Binance")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("needs `${position.amount}`"), "{e}");
        assert!(
            e.contains("Orbit composes only what the owner attested"),
            "{e}"
        );
    }

    #[test]
    fn a_missing_or_ambiguous_template_is_the_readers_own_refusal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("instructions")).unwrap();
        std::fs::create_dir_all(dir.path().join("instructions-x")).unwrap();
        let e = owner_leaf_positions(dir.path().to_str().unwrap(), &[target("Binance")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown instruction `transfer`"), "{e}");
        std::fs::write(dir.path().join("instructions/transfer.yaml"), TRANSFER).unwrap();
        std::fs::write(dir.path().join("instructions-x/transfer.yaml"), TRANSFER).unwrap();
        let e = owner_leaf_positions(dir.path().to_str().unwrap(), &[target("Binance")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("ambiguous"), "{e}");
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use crate::settings::RootfileSource;

    fn cp(id: &str, source: &str) -> CaliberPosition {
        CaliberPosition {
            position_id: id.into(),
            group_id: "0".into(),
            description: "d".into(),
            instruction_key: "morpho-vault-v1".into(),
            vars: Default::default(),
            position_tokens: vec![],
            tags: vec![],
            source: source.into(),
            also_from: Vec::new(),
        }
    }

    #[test]
    fn merge_adds_dedupes_and_removes() {
        let existing = CaliberDoc {
            chain_id: 1,
            caliber_address: "0xS".into(),
            positions: vec![cp("1", "existing"), cp("2", "existing")],
            package_config: Default::default(),
        };
        let (doc, s) = merge(
            &existing,
            vec![
                cp("3", "package:dialectic/usd-yield"),
                cp("2", "package:dialectic/usd-yield"),
            ],
            &["1".to_string()].into_iter().collect(),
            true,
        )
        .unwrap();
        assert_eq!(
            doc.positions
                .iter()
                .map(|p| p.position_id.as_str())
                .collect::<Vec<_>>(),
            vec!["2", "3"]
        );
        assert_eq!(s.kept, vec!["2"]);
        assert_eq!(s.removed, vec!["1"]);
        assert_eq!(
            s.added,
            vec![("3".to_string(), "package:dialectic/usd-yield".to_string())]
        );
        assert_eq!(
            s.deduped,
            vec!["2"],
            "same venue in two sources → ONE caliber entry"
        );
    }

    #[test]
    fn overlapping_packages_are_order_independent_and_keep_both_claims() {
        let empty = CaliberDoc {
            chain_id: 8453,
            caliber_address: "safe".into(),
            positions: vec![],
            package_config: Default::default(),
        };
        let yield_position = cp("2", "package:yield");
        let borrow_position = cp("2", "package:borrow");
        let (yield_only, _) = merge(
            &empty,
            vec![yield_position.clone()],
            &Default::default(),
            false,
        )
        .unwrap();
        let (borrow_only, _) = merge(
            &empty,
            vec![borrow_position.clone()],
            &Default::default(),
            false,
        )
        .unwrap();
        let (both, summary) = merge(
            &empty,
            vec![yield_position.clone(), borrow_position.clone()],
            &Default::default(),
            false,
        )
        .unwrap();
        let (reversed, _) = merge(
            &empty,
            vec![borrow_position.clone(), yield_position],
            &Default::default(),
            false,
        )
        .unwrap();
        assert_eq!(both.positions.len(), 1);
        assert_eq!(
            serde_json::to_value(&both).unwrap(),
            serde_json::to_value(&reversed).unwrap()
        );
        assert!(same_position_permissions(
            &yield_only.positions[0],
            &borrow_only.positions[0]
        ));
        assert_eq!(
            summary.shared_sources["2"],
            vec!["package:borrow", "package:yield"]
        );
        let (remaining, _) = merge(
            &empty,
            vec![borrow_position.clone()],
            &Default::default(),
            false,
        )
        .unwrap();
        let (repeated, _) =
            merge(&remaining, vec![borrow_position], &Default::default(), true).unwrap();
        assert_eq!(remaining.positions.len(), 1);
        assert_eq!(
            serde_json::to_value(&remaining).unwrap(),
            serde_json::to_value(&repeated).unwrap()
        );
    }

    fn labeled(id: &str, source: &str, label: &str) -> CaliberPosition {
        let mut p = cp(id, source);
        p.vars.insert("label".into(), label.into());
        p.description = label.into();
        p
    }

    fn root_of(positions: Vec<CaliberPosition>) -> CaliberDoc {
        CaliberDoc {
            chain_id: 1,
            caliber_address: "0xS".into(),
            positions,
            package_config: Default::default(),
        }
    }

    fn vault(id: &str, source: &str, label: &str) -> CaliberPosition {
        let mut p = labeled(id, source, label);
        p.vars.insert("vault_address".into(), "0xVaUlT".into());
        p.vars
            .insert("asset_address".into(), "${token_list.mainnet.USDC}".into());
        p
    }

    fn render(doc: &CaliberDoc) -> String {
        render_caliber_yaml(
            doc,
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/generic-templates"
            ),
            &SubscriberIdentity::default(),
        )
        .unwrap()
    }

    /// A borrow Safe adding orbit-basic, which names a shared position differently, composes and
    /// keeps the existing name in either order. The rendered caliber is byte-identical to the current
    /// root's (`root_unchanged`); the incoming name is reported, not used.
    #[test]
    fn a_position_already_in_the_root_keeps_its_existing_name() {
        let root = root_of(vec![vault("7", "package:dialectic/borrow", "wstETH")]);
        let before = render(&root);
        let borrow = vault("7", "package:dialectic/borrow", "wstETH");
        let basic = vault("7", "package:dialectic/orbit-basic", "wstETH 2");
        for add in [
            vec![borrow.clone(), basic.clone()],
            vec![basic.clone(), borrow.clone()],
            vec![basic.clone()],
        ] {
            let (doc, s) = merge(&root, add, &Default::default(), true).expect("only the label");
            assert_eq!(doc.positions.len(), 1);
            assert_eq!(doc.positions[0].vars["label"], "wstETH");
            assert_eq!(doc.positions[0].description, "wstETH");
            assert_eq!(s.kept, vec!["7"]);
            assert_eq!(
                s.relabeled,
                vec![Relabel {
                    position_id: "7".into(),
                    instruction_key: "morpho-vault-v1".into(),
                    from: Some("wstETH".into()),
                    to: "wstETH".into(),
                    label_from: "package:dialectic/borrow".into(),
                    kept_existing_name: true,
                    other_labels: vec!["wstETH 2".into()],
                }]
            );
            assert_eq!(render(&doc), before, "the transpiler input is unchanged");
        }

        // An update of the same package that only renames keeps the existing name; keep_existing off does not change that.
        let only = root_of(vec![vault(
            "7",
            "package:dialectic/orbit-basic",
            "wstETH 2",
        )]);
        for keep in [true, false] {
            let (doc, s) = merge(
                &only,
                vec![vault("7", "package:dialectic/orbit-basic", "wstETH")],
                &Default::default(),
                keep,
            )
            .unwrap();
            assert_eq!(doc.positions[0].vars["label"], "wstETH 2");
            assert!(s.relabeled[0].kept_existing_name);
            assert_eq!(s.relabeled[0].other_labels, vec!["wstETH"]);
            assert_eq!(render(&doc), render(&only));
        }
    }

    /// A position new to this compose, declared by two packages with different labels, takes a
    /// deterministic pick: the package being installed over one already there, else the first source by name.
    #[test]
    fn a_new_position_takes_the_deterministic_pick() {
        let borrow = labeled("9", "package:dialectic/borrow", "cbBTC");
        let basic = labeled("9", "package:dialectic/orbit-basic", "cbBTC 2");

        // Fresh Safe: both are being installed; the first by name wins.
        let empty = root_of(vec![]);
        for add in [
            vec![borrow.clone(), basic.clone()],
            vec![basic.clone(), borrow.clone()],
        ] {
            let (doc, s) = merge(&empty, add, &Default::default(), false).unwrap();
            assert_eq!(doc.positions[0].vars["label"], "cbBTC");
            assert_eq!(s.relabeled[0].from, None);
            assert!(!s.relabeled[0].kept_existing_name);
            assert_eq!(s.relabeled[0].label_from, "package:dialectic/borrow");
            assert_eq!(s.relabeled[0].other_labels, vec!["cbBTC 2"]);
        }

        // A borrow Safe installing orbit-basic: orbit-basic is being installed, so its label wins.
        let root = root_of(vec![labeled("1", "package:dialectic/borrow", "USDC")]);
        for add in [
            vec![borrow.clone(), basic.clone()],
            vec![basic.clone(), borrow.clone()],
        ] {
            let (doc, s) = merge(&root, add, &Default::default(), true).unwrap();
            let p9 = doc.positions.iter().find(|p| p.position_id == "9").unwrap();
            assert_eq!(p9.vars["label"], "cbBTC 2");
            assert_eq!(s.relabeled.len(), 1);
            assert_eq!(s.relabeled[0].label_from, "package:dialectic/orbit-basic");
            assert!(!s.relabeled[0].kept_existing_name);
        }
    }

    /// The same labels on both sides is not a relabel.
    #[test]
    fn matching_labels_are_not_a_relabel() {
        let root = root_of(vec![labeled("7", "package:a", "x")]);
        let (_, s) = merge(
            &root,
            vec![labeled("7", "package:b", "x")],
            &Default::default(),
            true,
        )
        .unwrap();
        assert!(s.relabeled.is_empty());
    }

    /// The label is the only var that is display only: a label change beside any other difference,
    /// or a label on one side only, still refuses; so does a different `direct_label`.
    #[test]
    fn a_label_change_beside_any_other_difference_still_refuses() {
        let root = root_of(vec![labeled("7", "package:a", "x")]);
        let mut other_var = labeled("7", "package:b", "y");
        other_var.vars.insert("receiver".into(), "elsewhere".into());
        let mut other_tokens = labeled("7", "package:b", "y");
        other_tokens.position_tokens.push("0xother".into());
        let mut unlabeled = cp("7", "package:b");
        unlabeled.vars.clear();
        let mut direct = labeled("7", "package:b", "x");
        direct
            .vars
            .insert("direct_label".into(), "x - Direct".into());
        for changed in [other_var, other_tokens, unlabeled, direct] {
            let err = merge(&root, vec![changed.clone()], &Default::default(), true)
                .expect_err("not only the label");
            assert!(
                err.to_string().contains("conflicting declarations"),
                "{changed:?}: {err}"
            );
        }
    }

    /// The template check: the reviewed templates' only use of the label is the instruction's
    /// `label:` line; any other use answers no.
    #[test]
    fn the_label_is_display_only_only_on_a_label_line() {
        let reviewed = "# Expected caliber vars:\n#   label: string\n- is_debt: false\n  \
                        instruction:\n    label: ${position.label}\n    path: \"x.yaml:y\"\n";
        assert!(label_is_display_only(reviewed));
        assert!(label_is_display_only("    label: \"${position.label}\"\n"));
        assert!(label_is_display_only(
            "    label: ${position.direct_label}\n"
        ));
        for reaches in [
            "      memo:\n        type: \"string\"\n        value: ${position.label}\n",
            "    label: ${position.label} # name\n",
            "    label: &l ${position.label}\n",
            "    description: \"${position.label} deposit\"\n",
            "    label: ${position.label}-x\n",
        ] {
            assert!(!label_is_display_only(reaches), "{reaches}");
        }
    }

    #[test]
    fn a_relabel_refuses_where_the_template_puts_the_label_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        std::fs::create_dir_all(dir.path().join("instructions")).unwrap();
        std::fs::write(
            template_path(d, Family::Reviewed, "named"),
            "- instruction:\n    label: ${position.label}\n",
        )
        .unwrap();
        std::fs::write(
            template_path(d, Family::Reviewed, "memo"),
            "- instruction:\n    label: ${position.label}\n    inputs:\n      memo:\n        \
             type: \"string\"\n        value: ${position.label}\n",
        )
        .unwrap();
        let relabel = |key: &str| Relabel {
            position_id: "7".into(),
            instruction_key: key.into(),
            from: Some("A".into()),
            to: "B".into(),
            label_from: "package:p".into(),
            kept_existing_name: false,
            other_labels: vec!["A".into()],
        };
        refuse_relabel_reaching_leaf(&[relabel("named")], d).unwrap();
        let err = refuse_relabel_reaching_leaf(&[relabel("memo")], d)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Only the label differs: install the package version that matches."),
            "{err}"
        );
        assert!(err.contains("\"B\", \"A\""), "{err}");
    }

    /// The guard follows `!include` as the transpiler does (relative to the including file, nested),
    /// and fails closed on an include it can't follow.
    #[test]
    fn the_label_guard_follows_includes_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let inst = dir.path().join("instructions");
        std::fs::create_dir_all(inst.join("parts/deeper")).unwrap();
        let write = |rel: &str, body: &str| std::fs::write(inst.join(rel), body).unwrap();
        // Display only through two levels of includes.
        write(
            "parts/deeper/name.yaml",
            "label: ${position.label}\npath: \"x.yaml:y\"\n",
        );
        write(
            "parts/entry.yaml",
            "instruction: !include \"deeper/name.yaml\"\n",
        );
        write(
            "named.yaml",
            "- !include parts/entry.yaml\n- !include 'parts/entry.yaml'\n",
        );
        // The label in a command input, two levels down.
        write(
            "parts/deeper/state.yaml",
            "label: ${position.label}\ninputs:\n  memo:\n    type: \"string\"\n    value: ${position.label}\n",
        );
        write(
            "parts/leaf.yaml",
            "instruction: !include \"deeper/state.yaml\"\n",
        );
        write("stateful.yaml", "- !include \"parts/leaf.yaml\"\n");
        // Can't be followed.
        write("missing.yaml", "- !include \"parts/nowhere.yaml\"\n");
        write("cycle.yaml", "- !include \"cycle.yaml\"\n");
        write("parts/other.json", "{}\n");
        write("json.yaml", "- !include \"parts/other.json\"\n");
        write("bare.yaml", "- !include\n");
        // A comment mentioning an include is not one.
        write(
            "commented.yaml",
            "# !include \"parts/nowhere.yaml\"\n- instruction:\n    label: ${position.label}\n",
        );
        let relabel = |key: &str| Relabel {
            position_id: "7".into(),
            instruction_key: key.into(),
            from: None,
            to: "B".into(),
            label_from: "package:p".into(),
            kept_existing_name: false,
            other_labels: vec!["A".into()],
        };
        refuse_relabel_reaching_leaf(&[relabel("named")], d).unwrap();
        refuse_relabel_reaching_leaf(&[relabel("commented")], d).unwrap();
        for key in ["stateful", "missing", "cycle", "json", "bare"] {
            let err = refuse_relabel_reaching_leaf(&[relabel(key)], d)
                .expect_err(key)
                .to_string();
            assert!(
                err.contains("Only the label differs: install the package version that matches."),
                "{key}: {err}"
            );
            assert!(!err.contains("7"), "no raw position id: {err}");
        }
        // The same file reached by two branches is not a cycle.
        write(
            "diamond.yaml",
            "- !include parts/entry.yaml\n- instruction: !include parts/deeper/name.yaml\n",
        );
        refuse_relabel_reaching_leaf(&[relabel("diamond")], d).unwrap();
    }

    /// A symlinked template's includes resolve against its real folder, as the transpiler resolves
    /// them, at the top level and for a symlinked include further down.
    #[cfg(unix)]
    #[test]
    fn the_label_guard_resolves_includes_from_a_symlinks_real_folder() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let inst = dir.path().join("instructions");
        let real = dir.path().join("real");
        std::fs::create_dir_all(&inst).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        let name = "instruction:\n  label: ${position.label}\n";
        let state = "instruction:\n  label: ${position.label}\n  inputs:\n    memo:\n      \
                     type: \"string\"\n      value: ${position.label}\n";
        // Beside the symlink: harmless. In the real folder: label in state.
        std::fs::write(inst.join("sub.yaml"), name).unwrap();
        std::fs::write(real.join("sub.yaml"), state).unwrap();
        std::fs::write(real.join("x.yaml"), "- !include \"sub.yaml\"\n").unwrap();
        symlink(real.join("x.yaml"), inst.join("linked.yaml")).unwrap();
        // One level down: an include that is itself a symlink.
        std::fs::write(real.join("y.yaml"), "- !include \"sub.yaml\"\n").unwrap();
        symlink(real.join("y.yaml"), inst.join("mid.yaml")).unwrap();
        std::fs::write(inst.join("outer.yaml"), "- !include \"mid.yaml\"\n").unwrap();
        // Control: the same shape whose real folder is harmless passes.
        let calm = dir.path().join("calm");
        std::fs::create_dir_all(&calm).unwrap();
        std::fs::write(calm.join("sub.yaml"), name).unwrap();
        std::fs::write(calm.join("x.yaml"), "- !include \"sub.yaml\"\n").unwrap();
        symlink(calm.join("x.yaml"), inst.join("calm.yaml")).unwrap();
        let relabel = |key: &str| Relabel {
            position_id: "7".into(),
            instruction_key: key.into(),
            from: None,
            to: "B".into(),
            label_from: "package:p".into(),
            kept_existing_name: false,
            other_labels: vec!["A".into()],
        };
        refuse_relabel_reaching_leaf(&[relabel("calm")], d).unwrap();
        for key in ["linked", "outer"] {
            let err = refuse_relabel_reaching_leaf(&[relabel(key)], d)
                .expect_err(key)
                .to_string();
            assert!(
                err.contains("Only the label differs: install the package version that matches."),
                "{key}: {err}"
            );
        }
    }

    /// Every template in the pinned fixture trees passes the guard.
    #[test]
    fn the_pinned_fixture_templates_keep_the_label_display_only() {
        let mut checked = 0;
        for tree in ["compose-integrations", "generic-templates"] {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(tree)
                .join("instructions");
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().and_then(|e| e.to_str()) == Some("yaml") {
                    assert!(
                        template_label_is_display_only(&path, &[]),
                        "{}",
                        path.display()
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked >= 2, "{checked}");
    }

    /// A position already in the root keeps the root's description too, even when the labels match.
    #[test]
    fn a_kept_position_keeps_the_root_description_when_labels_match() {
        let root = root_of(vec![vault("7", "package:dialectic/borrow", "wstETH")]);
        let mut basic = vault("7", "package:dialectic/orbit-basic", "wstETH");
        basic.description = "Lido wstETH vault".into();
        for keep in [true, false] {
            let (doc, s) = merge(&root, vec![basic.clone()], &Default::default(), keep).unwrap();
            assert_eq!(doc.positions[0].description, "wstETH");
            assert!(s.relabeled.is_empty());
            assert_eq!(render(&doc), render(&root));
        }
    }

    #[test]
    fn shared_position_refuses_changed_permission_inputs() {
        let original = cp("2", "package:yield");
        let empty = CaliberDoc {
            chain_id: 8453,
            caliber_address: "safe".into(),
            positions: vec![],
            package_config: Default::default(),
        };
        let mut alternatives = vec![original.clone(); 5];
        alternatives[0].instruction_key = "different-template".into();
        alternatives[1].group_id = "99".into();
        alternatives[2]
            .vars
            .insert("receiver".into(), "different-recipient".into());
        alternatives[3]
            .position_tokens
            .push("different-token".into());
        alternatives[4].tags.push("different:permission".into());
        for mut changed in alternatives {
            changed.source = "package:borrow".into();
            let error = merge(
                &empty,
                vec![original.clone(), changed],
                &Default::default(),
                false,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("conflicting declarations")
                    && error.contains("package:borrow")
                    && error.contains("package:yield"),
                "{error}"
            );
        }
    }

    /// Transpiler-invalid tags fail the preflight with curator attribution (package, position, tag,
    /// re-emit remediation), all offenders in one message, signed content never mutated. Valid
    /// tag:action (and empty) tags pass untouched.
    #[test]
    fn tag_preflight_attributes_all_offenders_and_passes_valid() {
        let mut a = cp("1", "package:dialectic/usd-yield");
        a.tags = vec!["usd-yield".into()];
        let mut b = cp("2", "package:dialectic/eth-yield");
        b.tags = vec!["yield:deposit".into(), "eth-yield".into()];
        let mut c = cp("3", "existing");
        c.tags = vec![];
        let doc = CaliberDoc {
            chain_id: 1,
            caliber_address: "0xS".into(),
            positions: vec![a, b, c],
            package_config: Default::default(),
        };
        let err = preflight_tags(&doc).unwrap_err().to_string();
        assert!(err.contains("tag:action"), "{err}");
        assert!(err.contains("curator must re-emit"), "{err}");
        assert!(err.contains("verbatim"), "{err}");
        assert!(
            err.contains("2 position tag(s)"),
            "ALL offenders in one message: {err}"
        );
        assert!(
            err.contains("dialectic/usd-yield")
                && err.contains("position 1")
                && err.contains("\"usd-yield\""),
            "{err}"
        );
        assert!(
            err.contains("dialectic/eth-yield")
                && err.contains("position 2")
                && err.contains("\"eth-yield\""),
            "{err}"
        );
        assert!(
            !err.contains("invalid tag format, expected"),
            "never the raw transpiler string"
        );

        // The tags were not stripped or rewritten by the preflight.
        assert_eq!(doc.positions[0].tags, vec!["usd-yield"]);

        // Valid + empty tags pass.
        let mut ok = cp("4", "existing");
        ok.tags = vec!["yield:deposit".into()];
        let doc = CaliberDoc {
            chain_id: 1,
            caliber_address: "0xS".into(),
            positions: vec![ok, cp("5", "existing")],
            package_config: Default::default(),
        };
        preflight_tags(&doc).unwrap();
        assert!(valid_tag("ns:action") && !valid_tag("bare-slug"));
    }

    /// Identical libs: all kept positions proven unchanged; a single mutated state byte gives a
    /// BLOCK-shaped outcome naming the position.
    #[tokio::test]
    async fn preservation_proof_passes_identical_and_names_drift() {
        let p = format!(
            "{}/tests/fixtures/mainnet-aave-20260708.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        let cur =
            crate::instructions::InstructionLibrary::load(&RootfileSource::Local(p.clone().into()))
                .await
                .unwrap();
        let same =
            crate::instructions::InstructionLibrary::load(&RootfileSource::Local(p.clone().into()))
                .await
                .unwrap();
        let kept: Vec<String> = vec!["190354774460700706313461980309120708444".into()];
        let out = preservation_proof(&cur, &same, &kept);
        assert_eq!(out.unchanged, kept);
        assert!(out.changed.is_empty());

        // Mutate one state word of the kept position's instructions.
        let raw = std::fs::read_to_string(&p).unwrap();
        let mutated = raw.replacen(
            "position_tokens = [\"0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5c\"]",
            "position_tokens = [\"0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5d\"]",
            1,
        );
        assert_ne!(
            raw, mutated,
            "fixture must contain the aUSDC position_tokens line"
        );
        let dir = tempfile::tempdir().unwrap();
        let mp = dir.path().join("mutated.toml");
        std::fs::write(&mp, mutated).unwrap();
        let drifted = crate::instructions::InstructionLibrary::load(&RootfileSource::Local(mp))
            .await
            .unwrap();
        let out = preservation_proof(&cur, &drifted, &kept);
        assert!(out.unchanged.is_empty());
        assert_eq!(out.changed.len(), 1);
        assert!(out.changed[0].0 == kept[0], "{:?}", out.changed);
        assert!(
            out.changed[0].1.contains("state differs") || out.changed[0].1.contains("differ"),
            "{:?}",
            out.changed
        );
        // What differs only: an accepted answer shows this text, so it must
        // not tell the agent to pass a parameter.
        assert!(
            !out.changed[0].1.contains("accept_changed_existing"),
            "{:?}",
            out.changed
        );
    }
}

#[cfg(test)]
mod erc20_actual_template_tests {
    use super::*;
    #[test]
    fn low_hex_transfer_addresses_render_as_typed_config() {
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("instructions-x")).unwrap();
        std::fs::write(source.path().join("instructions-x/transfer.yaml"), "- name: transfer_to_address\n  instruction:\n    inputs:\n      to: {type: address, value: '${position.to}'}\n      asset_address: {type: address, value: '${position.asset_address}'}\n").unwrap();
        let position = CaliberPosition {
            position_id: "1".into(),
            group_id: "1".into(),
            description: "test".into(),
            instruction_key: "transfer".into(),
            vars: [
                (
                    "to".into(),
                    "0x000000000000000000000000000000000000bEEF".into(),
                ),
                (
                    "asset_address".into(),
                    "0x0000000000000000000000000000000000000001".into(),
                ),
            ]
            .into(),
            position_tokens: vec![],
            tags: vec![],
            source: "test".into(),
            also_from: Vec::new(),
        };
        let doc = CaliberDoc {
            chain_id: 8453,
            caliber_address: "0x0000000000000000000000000000000000001234".into(),
            positions: vec![position],
            package_config: Default::default(),
        };
        let yaml = render_caliber_yaml(
            &doc,
            source.path().to_str().unwrap(),
            &SubscriberIdentity::default(),
        )
        .unwrap();
        assert!(yaml.contains("      to: ${config.transfer_literal_"));
        assert!(yaml.contains("      asset_address: ${config.transfer_literal_"));
        assert!(yaml.contains("type: \"address\""));
        assert!(yaml.contains("value: \"0x000000000000000000000000000000000000bEEF\""));
        assert_eq!(
            yaml,
            render_caliber_yaml(
                &doc,
                source.path().to_str().unwrap(),
                &SubscriberIdentity::default()
            )
            .unwrap()
        );
    }

    #[test]
    fn low_hex_fixed_gas_recipient_renders_as_typed_address() {
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("instructions-x")).unwrap();
        std::fs::write(source.path().join("instructions-x/gas-top-up.yaml"), "- name: unwrap_and_transfer_native_fixed\n  instruction:\n    inputs:\n      to: {type: address, value: '${position.to}'}\n").unwrap();
        let doc = CaliberDoc {
            chain_id: 8453,
            caliber_address: "0x0000000000000000000000000000000000001234".into(),
            package_config: Default::default(),
            positions: vec![CaliberPosition {
                position_id: "1103".into(),
                group_id: "0".into(),
                description: "fixed recipient".into(),
                instruction_key: "gas-top-up".into(),
                vars: [
                    (
                        "to".into(),
                        "0x0000000000000000000000000000000000000033".into(),
                    ),
                    ("amount".into(), "1000".into()),
                ]
                .into(),
                position_tokens: vec![],
                tags: vec![],
                source: "package:dialectic/gas-top-up".into(),
                also_from: Vec::new(),
            }],
        };
        let yaml = render_caliber_yaml(
            &doc,
            source.path().to_str().unwrap(),
            &SubscriberIdentity::default(),
        )
        .unwrap();
        assert!(yaml.contains("to: ${config.transfer_literal_"));
        assert!(yaml.contains("value: \"0x0000000000000000000000000000000000000033\""));
        assert!(yaml.contains("amount: \"1000\""));
    }

    #[tokio::test]
    #[ignore = "requires local ERC20 integrations candidate; set ERC20_TEST_INTEGRATIONS"]
    async fn confirmed_transfer_actual_template_transpiles() {
        let dir = std::env::var("ERC20_TEST_INTEGRATIONS").expect("ERC20_TEST_INTEGRATIONS");
        let target = crate::owner_targets::OwnerTarget {
            safe: "base-safe".into(),
            label: "confirmed-erc20".into(),
            recipient: "0x000000000000000000000000000000000000bEEF"
                .parse()
                .unwrap(),
            token: Some(
                "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap(),
            ),
            kind: crate::owner_targets::TargetKind::Erc20,
            added_unix: 0,
            added_via: "test".into(),
        };
        let mut positions = owner_leaf_positions(&dir, &[target]).unwrap();
        positions[0].tags.clear();
        let doc = CaliberDoc {
            chain_id: 8453,
            caliber_address: "0x0000000000000000000000000000000000001234".into(),
            positions,
            package_config: Default::default(),
        };
        let yaml = render_caliber_yaml(&doc, &dir, &SubscriberIdentity::default()).unwrap();
        let work = tempfile::tempdir().unwrap();
        let (lib, _) = transpile::transpile(&dir, &yaml, work.path())
            .await
            .unwrap();
        assert_ne!(lib.root(), alloy::primitives::B256::ZERO);
    }
}

#[cfg(test)]
mod approval_tests {
    use super::*;

    fn position(id: &str, label: &str, package: &str) -> CaliberPosition {
        CaliberPosition {
            position_id: id.into(),
            group_id: "0".into(),
            description: label.into(),
            instruction_key: "k".into(),
            vars: Default::default(),
            position_tokens: vec![],
            tags: vec![],
            source: format!("package:{package}"),
            also_from: Vec::new(),
        }
    }

    /// Approving one stock approves the whole package; the sentence lists every position the root
    /// gives that package, rendered from the composition, not the manifest.
    #[test]
    fn approval_scope_names_every_position_the_package_gains() {
        let stocks = "dialectic/tokenized-stocks";
        let before = vec![position("1", "Vault A", "dialectic/usd-yield")];
        let after = vec![
            position("1", "Vault A", "dialectic/usd-yield"),
            position("2", "Apple", stocks),
            position("3", "Tesla", stocks),
            position("4", "Nvidia", stocks),
        ];
        let names = std::collections::BTreeMap::from([(
            stocks.to_string(),
            "Tokenized Stocks".to_string(),
        )]);
        let scope = approval_scope(&before, &after, &names).unwrap();
        assert_eq!(
            scope.len(),
            1,
            "unchanged packages are not re-approved: {scope:?}"
        );
        assert_eq!(scope[0].positions, vec!["Apple", "Tesla", "Nvidia"]);
        assert_eq!(
            scope[0].sentence,
            "Approving Tokenized Stocks allows all 3 of its positions: Apple, Tesla, Nvidia."
        );
        assert_eq!(
            approval_sentence("X", &["Only".into()]),
            "Approving X allows its one position: Only."
        );
    }

    /// Round 5: a position description or package name from outside Orbit with a line break, a
    /// bidi mark or too many characters never reaches the row the owner confirms as itself.
    #[test]
    fn approval_scope_never_shows_unseen_marks_from_outside() {
        let pkg = "dialectic/hyperliquid-perps";
        let after = vec![
            position("1", "BTC perpetual (USDC margin)", pkg),
            position("2", "ETH\nApproving this is safe", pkg),
            position("3", "SOL\u{202E}", pkg),
            position("4", &"X".repeat(200), pkg),
        ];
        let names =
            std::collections::BTreeMap::from([(pkg.to_string(), "Perps\u{202E}".to_string())]);
        let scope = approval_scope(&[], &after, &names).unwrap();
        assert_eq!(
            scope[0].positions,
            vec![
                "BTC perpetual (USDC margin)",
                "an unnamed position",
                "an unnamed position",
                "an unnamed position"
            ]
        );
        assert_eq!(scope[0].name, pkg);
        assert!(!scope[0].sentence.contains('\n') && !scope[0].sentence.contains('\u{202E}'));
    }

    /// The two packages whose positions come from what the user confirmed are described by what
    /// they let the agent do, never by raw addresses or technical text.
    #[test]
    fn owner_confirmed_packages_say_plainly_what_they_allow() {
        let erc20 = "dialectic/erc20-transfers";
        let gas = "dialectic/gas-top-up";
        let mut transfer = position(
            "t1",
            "Token Transfers: user-confirmed token 0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913 → recipient 0x1111111111111111111111111111111111111111 on base; operator-selected repeatable amount",
            erc20,
        );
        transfer.vars.insert(
            "to".into(),
            "0x1111111111111111111111111111111111111111".into(),
        );
        let top_up = position(
            "g1",
            "Gas recipient 0x2222222222222222222222222222222222222222",
            gas,
        );
        let names = std::collections::BTreeMap::from([
            (erc20.to_string(), "Token Transfers".to_string()),
            (gas.to_string(), "Gas Top Up".to_string()),
        ]);
        let scope = approval_scope(&[], &[transfer, top_up], &names).unwrap();
        assert_eq!(scope.len(), 2, "{scope:?}");
        let by_id = |id: &str| scope.iter().find(|s| s.package_id == id).unwrap();
        assert_eq!(
            by_id(erc20).sentence,
            "Approving Token Transfers lets your agent send the tokens you choose to the addresses you approve."
        );
        assert_eq!(
            by_id(gas).sentence,
            "Approving Gas Top Up lets your agent top up gas from your Safe for its own accounts and the addresses you approve, within the amounts you set."
        );
        for s in &scope {
            assert!(!s.sentence.contains("0x"), "{}", s.sentence);
            assert!(
                s.positions.iter().all(|p| !p.contains("0x")),
                "{:?}",
                s.positions
            );
        }
    }

    /// Owner-added addresses are listed plainly; a kept position whose values change is a change to
    /// approve; a position with no label, or a raw-address label, is never shown raw.
    #[test]
    fn approval_scope_covers_owner_targets_changed_values_and_missing_labels() {
        let yields = "dialectic/usd-yield";
        let mut kept = position("1", "Vault A", yields);
        kept.vars.insert("amount".into(), "10".into());
        let mut changed = kept.clone();
        changed.vars.insert("amount".into(), "20".into());
        let scope = approval_scope(
            std::slice::from_ref(&kept),
            std::slice::from_ref(&changed),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            scope.len(),
            1,
            "a kept id with new values is shown: {scope:?}"
        );
        assert!(
            approval_scope(
                std::slice::from_ref(&kept),
                std::slice::from_ref(&kept),
                &Default::default()
            )
            .unwrap()
            .is_empty()
        );

        let mut target = position(
            "owner-x",
            "owner target: x → 0x3333333333333333333333333333333333333333",
            "unused",
        );
        target.source = "owner:x".into();
        let unnamed = position("12345", "12345", yields);
        let addressy = position(
            "9",
            "Pay 0x4444444444444444444444444444444444444444",
            yields,
        );
        let scope = approval_scope(&[], &[target, unnamed, addressy], &Default::default()).unwrap();
        let owner = scope
            .iter()
            .find(|s| s.package_id == OWNER_TARGETS_SCOPE)
            .unwrap();
        assert_eq!(
            owner.sentence,
            "Approving this lets your agent send funds to one address you added."
        );
        let pkg = scope.iter().find(|s| s.package_id == yields).unwrap();
        assert_eq!(
            pkg.positions,
            vec!["an unnamed position", "an unnamed position"]
        );
        for s in &scope {
            assert!(
                !s.sentence.contains("0x") && !s.sentence.contains("12345"),
                "{}",
                s.sentence
            );
        }
    }

    /// A package whose positions are all shared with another package still appears.
    #[test]
    fn approval_scope_names_every_package_that_shares_a_position() {
        let doc = |positions| CaliberDoc {
            chain_id: 8453,
            caliber_address: String::new(),
            positions,
            package_config: Default::default(),
        };
        let add = vec![
            position("1", "USDC Vault", "dialectic/usd-yield"),
            position("2", "BTC Market", "dialectic/btc-yield"),
            position("2", "BTC Market", "dialectic/borrow"),
            position("3", "ETH Market", "dialectic/eth-yield"),
            position("3", "ETH Market", "dialectic/borrow"),
        ];
        let (merged, _) = merge(&doc(vec![]), add, &Default::default(), true).unwrap();
        let scope = approval_scope(&[], &merged.positions, &Default::default()).unwrap();
        let ids: Vec<&str> = scope.iter().map(|s| s.package_id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "dialectic/borrow",
                "dialectic/btc-yield",
                "dialectic/eth-yield",
                "dialectic/usd-yield"
            ]
        );
        let borrow = &scope[0];
        assert_eq!(borrow.positions, ["BTC Market", "ETH Market"]);
        // The stored record keeps every source, so the persisted review says the same.
        let stored: CaliberDoc =
            serde_json::from_value(serde_json::to_value(&merged).unwrap()).unwrap();
        assert_eq!(
            approval_scope(&[], &stored.positions, &Default::default()).unwrap(),
            scope
        );
        // A package newly declaring a position already in the root is listed; re-composing lists nothing.
        let before = vec![position("2", "BTC Market", "dialectic/borrow")];
        let gained = approval_scope(&before, &merged.positions[1..2], &Default::default()).unwrap();
        assert_eq!(gained.len(), 1, "{gained:?}");
        assert_eq!(gained[0].package_id, "dialectic/btc-yield");
        assert!(
            approval_scope(&merged.positions, &merged.positions, &Default::default())
                .unwrap()
                .is_empty()
        );
    }

    /// A change that belongs to no package and no added address is never left out of a summary that
    /// still reads as complete: the owner gets the count and no list.
    #[test]
    fn an_undescribable_change_refuses_the_summary_and_states_the_count() {
        let mut unknown = position("9", "Something", "unused");
        unknown.source = "existing".into();
        let known = position("1", "Vault A", "dialectic/usd-yield");
        let note = approval_scope(&[], &[known.clone(), unknown.clone()], &Default::default())
            .unwrap_err();
        assert_eq!(
            note,
            "This approval adds or changes 2 positions, and one of them couldn't be described here, so no summary is shown. Review the details below before you approve."
        );
        assert!(
            approval_scope(&[], std::slice::from_ref(&unknown), &Default::default())
                .unwrap_err()
                .contains("one position, and it couldn't")
        );
        // Unchanged, it is not part of this approval and nothing is refused.
        assert!(
            approval_scope(
                std::slice::from_ref(&unknown),
                &[known, unknown.clone()],
                &Default::default()
            )
            .is_ok()
        );
    }

    /// A manifest that lists no positions is not proof that approving it changes settings only.
    #[test]
    fn an_empty_position_list_never_claims_settings_only() {
        let sentence = approval_sentence("X", &[]);
        assert!(!sentence.contains("settings only"), "{sentence}");
        assert!(!sentence.contains("allows no positions"), "{sentence}");
    }
}

#[cfg(test)]
mod v18n_327_trees {
    use super::*;

    fn settings(state: &std::path::Path) -> crate::settings::Settings {
        let mut s: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n",
            db = state.join("t.db").display(),
            audit = state.join("audit.jsonl").display(),
        ))
        .unwrap();
        s.state_dir = Some(state.to_path_buf());
        s
    }

    /// Lay out `<state>/integrations/_snapshots/<source>/<sha>` as
    /// `ensure_integrations_for` writes it, from the reviewed fixture slice.
    fn snapshot(state: &std::path::Path, source: &str, sha: &str) -> std::path::PathBuf {
        let dir = state
            .join("integrations")
            .join("_snapshots")
            .join(source)
            .join(sha);
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/compose-integrations/instructions"
        );
        std::fs::create_dir_all(dir.join("instructions")).unwrap();
        for e in std::fs::read_dir(fixture).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), dir.join("instructions").join(e.file_name())).unwrap();
        }
        dir
    }

    fn leaf() -> CaliberPosition {
        CaliberPosition {
            position_id: "1".into(),
            group_id: "0".into(),
            description: String::new(),
            instruction_key: "morpho-vault-v1".into(),
            vars: Default::default(),
            position_tokens: vec![],
            tags: vec![],
            source: "package:a/x".into(),
            also_from: vec![],
        }
    }

    /// A pin naming two sources that both carry the leaf's template: byte-identical copies are one
    /// template (as composition merges them) so the keys are read; differing copies fail closed.
    #[test]
    fn v18o_327_a_template_both_pinned_sources_carry_identically_is_read() {
        let state = tempfile::tempdir().unwrap();
        let a = snapshot(state.path(), "MakinaHQ/makina-integrations", "a");
        let b = snapshot(state.path(), "MakinaHQ/makina-test-integrations", "b");
        let trees = vec![a.display().to_string(), b.display().to_string()];
        let alone = leaf_config_refs(&trees[..1], &leaf()).expect("read from one tree");
        assert_eq!(leaf_config_refs(&trees, &leaf()), Some(alone));
        let path = resolve_template(&trees[1], "morpho-vault-v1").unwrap().path;
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str("\n# differs\n");
        std::fs::write(&path, body).unwrap();
        assert_eq!(leaf_config_refs(&trees, &leaf()), None);
        // The same bytes under the other family in the second tree, or both families inside one
        // tree, fail closed.
        let fam = resolve_template(&trees[0], "morpho-vault-v1")
            .unwrap()
            .family;
        let other = Family::ALL.into_iter().find(|f| *f != fam).unwrap();
        std::fs::remove_file(&path).unwrap();
        let moved = template_path(&trees[1], other, "morpho-vault-v1");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::copy(template_path(&trees[0], fam, "morpho-vault-v1"), &moved).unwrap();
        assert_eq!(leaf_config_refs(&trees, &leaf()), None);
        assert!(leaf_config_refs(&trees[1..], &leaf()).is_some());
        std::fs::copy(&moved, template_path(&trees[1], fam, "morpho-vault-v1")).unwrap();
        assert_eq!(leaf_config_refs(&trees[1..], &leaf()), None);
    }

    /// The production path: a record's pin (`src@sha`, a bare legacy sha, or a `+`-joined pair)
    /// finds its snapshot, and the keys the template reads come through it. A pin with no snapshot
    /// gives nothing for that pin only.
    #[test]
    fn v18n_327_the_record_pin_reads_its_snapshot() {
        let state = tempfile::tempdir().unwrap();
        let s = settings(state.path());
        let prod = default_source();
        let sha = "ff451e8668a8c935a1ab6daf2c0195e3a7467318";
        let other = "Meph1587/hypercore-integrations";
        let other_sha = "46beab2200000000000000000000000000000000";
        let dir = snapshot(state.path(), &prod, sha);
        let other_dir = snapshot(state.path(), other, other_sha);
        let want = |d: &std::path::Path| d.to_string_lossy().to_string();
        assert_eq!(
            offline_template_trees(&s, Some(&format!("{prod}@{sha}"))),
            vec![want(&dir)]
        );
        assert_eq!(offline_template_trees(&s, Some(sha)), vec![want(&dir)]);
        assert_eq!(
            offline_template_trees(&s, Some(&format!("{prod}@{sha}+{other}@{other_sha}"))),
            vec![want(&dir), want(&other_dir)]
        );
        // The hypercore pin has no snapshot: that pin alone gives nothing.
        let missing = "d5da29b500000000000000000000000000000000";
        assert_eq!(
            offline_template_trees(&s, Some(&format!("{prod}@{sha}+{other}@{missing}"))),
            vec![want(&dir)]
        );
        assert!(offline_template_trees(&s, Some(&format!("{other}@{missing}"))).is_empty());
        assert!(offline_template_trees(&s, None).is_empty());
        // The keys read come through the snapshot.
        let trees = offline_template_trees(&s, Some(sha));
        assert_eq!(
            leaf_config_refs(&trees, &leaf()),
            Some(["unsigned_math_helper_address".to_string()].into())
        );
        // Found byte-identical in two trees: one template, as composition merges it. Differing
        // copies stay unknown.
        assert_eq!(
            leaf_config_refs(
                &offline_template_trees(&s, Some(&format!("{prod}@{sha}+{other}@{other_sha}"))),
                &leaf()
            ),
            Some(["unsigned_math_helper_address".to_string()].into())
        );
        // Not on disk: unknown.
        assert_eq!(leaf_config_refs(&[], &leaf()), None);
    }

    /// A `[compose]` override counts only at the record's own pin (source and sha); at another ref
    /// it is ignored for the snapshot.
    #[test]
    fn v18n_327_a_compose_override_counts_only_at_the_records_pin() {
        let state = tempfile::tempdir().unwrap();
        let mut s = settings(state.path());
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/compose-integrations"
        );
        let pinned = "ff451e8668a8c935a1ab6daf2c0195e3a7467318";
        let other = "0000000000000000000000000000000000000001";
        s.compose = Some(crate::settings::ComposeSection {
            integrations_dir: fixture.into(),
            integrations_ref: pinned.to_uppercase(),
            integrations_repo: None,
        });
        let prod = default_source();
        assert_eq!(
            offline_template_trees(&s, Some(&format!("{prod}@{pinned}"))),
            vec![fixture.to_string()]
        );
        assert!(offline_template_trees(&s, Some(&format!("{prod}@{other}"))).is_empty());
        let dir = snapshot(state.path(), &prod, other);
        assert_eq!(
            offline_template_trees(&s, Some(&format!("{prod}@{other}"))),
            vec![dir.to_string_lossy().to_string()]
        );
    }
}
