//! Which of a package's bridge sections apply to one module (Starter Kit
//! 0.10.0, `additional_registries`).
//!
//! A Makina module resolves its bridge encoders through `module.registry()`,
//! and two registries are live: modules from the Makina factory use
//! `0xd91567…`, modules from Makina's current factory (behind OrbitProvider)
//! use `0x2967EF24…`. Their encoders differ, so the lanes, requirement checks
//! and signed CCTP rows a package declares are registry-specific. The
//! manifest keeps the original single-registry shape at the top level
//! (`bridges`, `bridge_configuration`) and adds one `additional_registries`
//! entry per further registry, in that same shape.
//!
//! [`select`] is THE reader: every consumer of a package's lanes or CCTP
//! configuration asks it, so the rule lives in one place:
//!
//! * no `additional_registries` (absent or `null`) → the top-level sections,
//!   whatever the module's registry;
//! * the module's registry names exactly one readable entry → that entry
//!   REPLACES the top-level sections for this module;
//! * the module's registry is the top level's own registry → the top level;
//! * anything else → NO lanes, reported unverified. Lanes built for one
//!   registry's encoders are never applied to a module on another: a
//!   registry that could not be read, an entry that is unreadable, invalid or
//!   duplicated, or a registry the manifest does not name. The one exception
//!   is a top level that names no registry at all and a field with no
//!   unreadable part: then the top level applies.
//!
//! Entries for other registries never reach requirements, setup checks,
//! readiness, the owner batch or bridge metadata.
//!
//! A module's registry is fixed at creation, so the first successful read is
//! kept in the state directory ([`install_registry_store`]) and every later
//! reader, in any process and after a restart, uses it without a chain read.
//! The chain is read only for a module with no kept value, and only when an
//! installed package has `additional_registries`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use alloy::primitives::Address;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::metadata::BridgeConfiguration;
use crate::packages::registry::InstalledPackage;
use crate::packages::{BridgeSection, PackageManifest};

/// One `additional_registries` entry: the top-level bridge shape, for one
/// further registry.
#[derive(Debug, Clone, Deserialize)]
pub struct RegistryEntry {
    pub registry: Address,
    #[serde(default)]
    pub bridge_configuration: Option<BridgeConfiguration>,
    #[serde(default)]
    pub bridges: Vec<BridgeSection>,
}

/// The parsed `additional_registries` field.
///
/// Each entry is parsed ON ITS OWN, from its raw JSON: `BridgeConfiguration`
/// denies unknown fields, so one entry a later kit extends must not take the
/// whole manifest (or its other entries) with it. An entry that does not
/// parse is skipped with a debug line. When its `registry` is still readable,
/// that registry is remembered; when it is not (or the field is not an
/// array), the field is marked as having an unattributed part. Either way a
/// module the readable entries do not cover fails closed rather than falling
/// back to lanes signed for another registry.
///
/// Serializes back to the raw entries exactly as read, so an installed
/// record keeps what the curator signed. Signature and content hash never
/// use this type: both are over the raw manifest bytes.
#[derive(Debug, Clone, Default)]
pub struct AdditionalRegistries {
    raw: Option<serde_json::Value>,
    entries: Vec<RegistryEntry>,
    unreadable: Vec<Address>,
    /// An entry with no readable `registry`, or a field that is not an array.
    unattributed: bool,
}

impl AdditionalRegistries {
    /// The field was absent (or `null`).
    pub fn is_absent(&self) -> bool {
        self.raw.is_none()
    }

    /// Entries that parsed.
    pub fn entries(&self) -> &[RegistryEntry] {
        &self.entries
    }

    /// Some part of the field could not be read, or names a registry twice.
    fn has_problems(&self) -> bool {
        if self.unattributed || !self.unreadable.is_empty() {
            return true;
        }
        let mut seen = BTreeSet::new();
        self.entries.iter().any(|e| !seen.insert(e.registry))
    }

    fn from_raw(raw: serde_json::Value) -> Self {
        if raw.is_null() {
            return Self::default();
        }
        let mut out = Self {
            raw: Some(raw.clone()),
            ..Self::default()
        };
        let Some(items) = raw.as_array() else {
            tracing::debug!("additional_registries is not an array; no entry is used");
            out.unattributed = true;
            return out;
        };
        for (index, item) in items.iter().enumerate() {
            match serde_json::from_value::<RegistryEntry>(item.clone()) {
                Ok(entry) => out.entries.push(entry),
                Err(e) => {
                    let registry = item
                        .get("registry")
                        .and_then(|r| r.as_str())
                        .and_then(|r| r.parse::<Address>().ok());
                    tracing::debug!(index, ?registry, "additional_registries entry skipped: {e}");
                    match registry {
                        Some(r) => out.unreadable.push(r),
                        None => out.unattributed = true,
                    }
                }
            }
        }
        out
    }
}

impl<'de> Deserialize<'de> for AdditionalRegistries {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::from_raw(serde_json::Value::deserialize(d)?))
    }
}

impl Serialize for AdditionalRegistries {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.raw {
            Some(raw) => raw.serialize(s),
            None => s.serialize_none(),
        }
    }
}

/// What [`select`] is asked about: one module's registry, or no module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeScope {
    /// The module's `registry()`, read on chain or kept from an earlier read
    /// (or, for a module not created yet, the registry of the factory that
    /// will create it).
    Module(Address),
    /// The module's registry could not be read. Carries the reason.
    Unread(String),
    /// The registry was not read because no installed package has
    /// `additional_registries`: every such package's top level applies. A
    /// package WITH the field asked under this scope is a wiring error and
    /// fails closed.
    NotNeeded,
    /// No module is in question: the package as published (its top-level
    /// sections). Only for descriptive reads that name no Safe, such as a
    /// package's token list or whether a selection offers a mandate. Never
    /// for requirements, checks, readiness, the owner batch or bridge
    /// metadata.
    Published,
}

/// Where the selected sections came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    TopLevel,
    Registry(Address),
    /// No lanes are used because the module's registry could not be read
    /// (or was not): temporary. Carries why.
    Unverified(String),
    /// No lanes are used because the package's settings do not cover this
    /// module (an invalid, unreadable or duplicated entry, or a registry
    /// the package does not name): permanent until the package changes.
    /// Carries why.
    NotCovered(String),
}

/// The bridge sections one module uses from one manifest.
#[derive(Debug, Clone)]
pub struct BridgeSections<'a> {
    pub bridges: &'a [BridgeSection],
    pub configuration: Option<&'a BridgeConfiguration>,
    pub origin: Origin,
}

impl BridgeSections<'_> {
    /// The reason no lanes are used, when that is the outcome (either
    /// cause).
    pub fn unverified(&self) -> Option<&str> {
        match &self.origin {
            Origin::Unverified(why) | Origin::NotCovered(why) => Some(why),
            _ => None,
        }
    }

    /// No lanes are used, and only because the registry was not read: a
    /// later attempt may succeed.
    pub fn temporary(&self) -> bool {
        matches!(self.origin, Origin::Unverified(_))
    }
}

fn top_level(m: &PackageManifest) -> BridgeSections<'_> {
    BridgeSections {
        bridges: &m.bridges,
        configuration: m.bridge_configuration.as_ref(),
        origin: Origin::TopLevel,
    }
}

fn unverified(why: String) -> BridgeSections<'static> {
    BridgeSections {
        bridges: &[],
        configuration: None,
        origin: Origin::Unverified(why),
    }
}

fn not_covered(why: String) -> BridgeSections<'static> {
    BridgeSections {
        bridges: &[],
        configuration: None,
        origin: Origin::NotCovered(why),
    }
}

/// The registries the top-level sections were built for: every CCTP
/// deployment's `registry`, and every `bridge_encoder` requirement's target.
/// Empty when the top level names none.
pub fn top_level_registries(m: &PackageManifest) -> BTreeSet<Address> {
    let mut out: BTreeSet<Address> = m
        .bridge_configuration
        .iter()
        .flat_map(|c| c.deployments.values().map(|d| d.registry))
        .collect();
    out.extend(
        m.bridges
            .iter()
            .flat_map(|b| b.requirements.iter())
            .filter(|r| r.req_type == "bridge_encoder")
            .filter_map(|r| r.check.target),
    );
    out
}

/// THE selection: the bridge sections `scope` uses from `m`.
pub fn select<'a>(m: &'a PackageManifest, scope: &BridgeScope) -> BridgeSections<'a> {
    let extra = &m.additional_registries;
    if extra.is_absent() {
        return top_level(m);
    }
    let registry = match scope {
        BridgeScope::Published => return top_level(m),
        BridgeScope::NotNeeded => {
            return unverified(format!(
                "{} declares bridge settings per module registry, and this module's registry \
                 was not read",
                m.package_id
            ));
        }
        BridgeScope::Unread(why) => {
            return unverified(format!(
                "{} declares bridge settings per module registry, and this module's registry \
                 could not be read ({why})",
                m.package_id
            ));
        }
        BridgeScope::Module(registry) => *registry,
    };
    let named: Vec<&RegistryEntry> = extra
        .entries
        .iter()
        .filter(|e| e.registry == registry)
        .collect();
    let unreadable = extra.unreadable.contains(&registry);
    match named.as_slice() {
        [entry] if !unreadable => {
            let sections = BridgeSections {
                bridges: &entry.bridges,
                configuration: entry.bridge_configuration.as_ref(),
                origin: Origin::Registry(registry),
            };
            match super::metadata::validate_sections(&m.schema_version, &sections) {
                Ok(()) => sections,
                Err(e) => {
                    tracing::debug!(package = %m.package_id, ?registry, "registry entry invalid: {e}");
                    not_covered(format!(
                        "{}'s bridge settings for registry {registry:?} are invalid: {e}",
                        m.package_id
                    ))
                }
            }
        }
        [_, ..] => not_covered(format!(
            "{} declares bridge settings for registry {registry:?} more than once",
            m.package_id
        )),
        [] if unreadable => not_covered(format!(
            "{}'s bridge settings for registry {registry:?} could not be read",
            m.package_id
        )),
        [] => {
            let own = top_level_registries(m);
            if own.contains(&registry) || (own.is_empty() && !extra.has_problems()) {
                top_level(m)
            } else if extra.has_problems() {
                not_covered(format!(
                    "{} has bridge settings Orbit could not read, and none it could read are \
                     for registry {registry:?}",
                    m.package_id
                ))
            } else {
                not_covered(format!(
                    "{} declares no bridge settings for registry {registry:?}",
                    m.package_id
                ))
            }
        }
    }
}

/// Does `m` declare any lane in any section, for any registry? A manifest
/// rule that forbids lanes (permission templates) must see every section,
/// not one module's.
pub fn declares_any_lane(m: &PackageManifest) -> bool {
    !m.bridges.is_empty()
        || m.additional_registries.raw.as_ref().is_some_and(|raw| {
            raw.as_array().is_none_or(|items| {
                items.iter().any(|item| {
                    item.get("bridges")
                        .is_none_or(|b| b.as_array().is_none_or(|b| !b.is_empty()))
                })
            })
        })
}

/// Does `m` declare a lane from `chain_id` in any section, for any
/// registry? A part of `additional_registries` that cannot be read counts
/// as declaring one: it cannot be ruled out.
pub fn declares_lane_from(m: &PackageManifest, chain_id: u64) -> bool {
    let from = |v: &serde_json::Value| v.get("from_chain").and_then(|c| c.as_u64());
    let lists_lane = |items: Option<&serde_json::Value>| -> bool {
        match items {
            None => false,
            Some(v) => v
                .as_array()
                .is_none_or(|a| a.iter().any(|x| from(x).is_none_or(|c| c == chain_id))),
        }
    };
    m.bridges.iter().any(|b| b.from_chain == chain_id)
        || m.bridge_configuration
            .as_ref()
            .is_some_and(|c| c.paths.iter().any(|p| p.from_chain == chain_id))
        || m.additional_registries.raw.as_ref().is_some_and(|raw| {
            raw.as_array().is_none_or(|items| {
                items.iter().any(|item| {
                    !item.is_object()
                        || lists_lane(item.get("bridges"))
                        || lists_lane(
                            item.get("bridge_configuration")
                                .and_then(|c| c.get("paths")),
                        )
                })
            })
        })
}

/// Does any installed package need its module's registry to pick lanes?
pub fn needs_registry(installed: &[InstalledPackage]) -> bool {
    installed
        .iter()
        .any(|p| !p.manifest.additional_registries.is_absent())
}

// ── The kept registry ───────────────────────────────────────────────────────

/// The file, in the state directory, that keeps every module registry read.
pub const STORE_FILE: &str = "module_registries.json";

/// How long a failed read is reused before the chain is asked again. An
/// engineering cadence: long enough that the gates of one run don't each hit
/// a stalled endpoint, and shorter than the 5 seconds after which the owner
/// page runs a preparation again, so that run reads anew.
pub const READ_RETRY_AFTER: Duration = Duration::from_secs(4);

/// Where [`STORE_FILE`] lives: the committed state directory. Unset (no
/// file) until settings are committed.
///
/// Process-global on purpose: the readers that use the kept value (`cached`, the gate, NAV,
/// the owner page) take a machine config or a provider, not settings. What is kept is a chain
/// fact, `(chain, module) → registry`, the same whichever state directory holds it. Nothing kept
/// is ever invalidated: a Makina module's registry is set at creation and has no setter.
static STORE_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Module registries known to this process, by (chain, module).
static KNOWN: LazyLock<Mutex<HashMap<(String, Address), Address>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Recent failed reads, by (chain, module): when, and why.
static FAILED: LazyLock<Mutex<HashMap<(String, Address), (Instant, String)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Serialises this process's writes to [`STORE_FILE`].
static WRITE: Mutex<()> = Mutex::new(());

/// Keep module registries in `state_dir` from now on. Called where settings
/// are committed (with the module sources).
pub fn install_registry_store(state_dir: &Path) {
    if let Ok(mut dir) = STORE_DIR.write() {
        *dir = Some(state_dir.to_path_buf());
    }
}

fn store_dir() -> Option<PathBuf> {
    STORE_DIR.read().ok().and_then(|d| d.clone())
}

fn store_key(chain: &str, module: Address) -> String {
    format!("{chain}:{module:?}").to_lowercase()
}

fn read_store(dir: &Path) -> std::collections::BTreeMap<String, Address> {
    std::fs::read_to_string(dir.join(STORE_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The registry kept in `dir` for (chain, module).
pub fn persisted_in(dir: &Path, chain: &str, module: Address) -> Option<Address> {
    read_store(dir).get(&store_key(chain, module)).copied()
}

/// Keep (chain, module) → registry in `dir`: read, add, write to a temporary
/// file and rename over the old one, so a reader never sees half a file.
pub fn persist_in(
    dir: &Path,
    chain: &str,
    module: Address,
    registry: Address,
) -> std::io::Result<()> {
    let _guard = WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut all = read_store(dir);
    if all.get(&store_key(chain, module)) == Some(&registry) {
        return Ok(());
    }
    all.insert(store_key(chain, module), registry);
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{STORE_FILE}.tmp-{}", std::process::id()));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, dir.join(STORE_FILE))
}

/// A successful read: known to this process and kept in the state directory.
pub fn record_read(chain: &str, module: Address, registry: Address) {
    record_read_in(store_dir().as_deref(), chain, module, registry);
}

fn record_read_in(dir: Option<&Path>, chain: &str, module: Address, registry: Address) {
    if let Ok(mut known) = KNOWN.lock() {
        known.insert((chain.to_string(), module), registry);
    }
    if let Ok(mut failed) = FAILED.lock() {
        failed.remove(&(chain.to_string(), module));
    }
    if let Some(dir) = dir
        && let Err(e) = persist_in(dir, chain, module, registry)
    {
        tracing::debug!(chain, ?module, "module registry not kept: {e}");
    }
}

/// The registry already known for (chain, module): this process's, else the
/// state directory's.
pub fn known(chain: &str, module: Address) -> Option<Address> {
    known_in(store_dir().as_deref(), chain, module)
}

fn known_in(dir: Option<&Path>, chain: &str, module: Address) -> Option<Address> {
    let key = (chain.to_string(), module);
    if let Some(r) = KNOWN.lock().ok().and_then(|m| m.get(&key).copied()) {
        return Some(r);
    }
    let r = persisted_in(dir?, chain, module)?;
    if let Ok(mut known) = KNOWN.lock() {
        known.insert(key, r);
    }
    Some(r)
}

fn recent_failure(chain: &str, module: Address) -> Option<String> {
    let failed = FAILED.lock().ok()?;
    let (at, why) = failed.get(&(chain.to_string(), module))?;
    (at.elapsed() < READ_RETRY_AFTER).then(|| why.clone())
}

fn record_failure(chain: &str, module: Address, why: &str) {
    if let Ok(mut failed) = FAILED.lock() {
        failed.insert(
            (chain.to_string(), module),
            (Instant::now(), why.to_string()),
        );
    }
}

impl BridgeScope {
    /// The scope for `cfg`'s module with no chain read: the kept registry,
    /// else [`BridgeScope::Unread`].
    pub fn cached(cfg: &crate::settings::MachineConfig) -> Self {
        known(&cfg.chain, cfg.module)
            .map_or_else(|| Self::Unread("not read yet".into()), Self::Module)
    }

    /// The scope for `cfg`'s module, for the packages `installed`. Reads
    /// nothing when none of them needs the registry.
    pub async fn for_machine(
        providers: &crate::chain::Providers,
        cfg: &crate::settings::MachineConfig,
        installed: &[InstalledPackage],
    ) -> Self {
        Self::for_machine_if(providers, cfg, needs_registry(installed)).await
    }

    /// [`Self::for_machine`] when the caller already knows whether a
    /// package in question has `additional_registries` (`needed`).
    pub async fn for_machine_if(
        providers: &crate::chain::Providers,
        cfg: &crate::settings::MachineConfig,
        needed: bool,
    ) -> Self {
        if !needed {
            return Self::NotNeeded;
        }
        if let Some(r) = known(&cfg.chain, cfg.module) {
            return Self::Module(r);
        }
        match providers.get(&cfg.chain) {
            Ok(p) => Self::read_registry(p, &cfg.chain, cfg.module).await,
            Err(e) => Self::Unread(crate::redact::no_urls(&e.to_string())),
        }
    }

    /// [`Self::for_machine`] with a provider already in hand.
    pub async fn read(
        provider: &crate::chain::RootProvider,
        chain: &str,
        module: Address,
        installed: &[InstalledPackage],
    ) -> Self {
        if !needs_registry(installed) {
            return Self::NotNeeded;
        }
        Self::read_registry(provider, chain, module).await
    }

    /// `module.registry()`: the kept value, else a chain read, kept on
    /// success. A failure is reused for [`READ_RETRY_AFTER`]. A module that
    /// does not exist yet reports the registry of the factory Orbit creates
    /// it with (the chain's committed module source), which is what it will
    /// resolve encoders through; that answer is not kept.
    async fn read_registry(
        provider: &crate::chain::RootProvider,
        chain: &str,
        module: Address,
    ) -> Self {
        use alloy::providers::Provider as _;
        if let Some(r) = known(chain, module) {
            return Self::Module(r);
        }
        if let Some(why) = recent_failure(chain, module) {
            return Self::Unread(why);
        }
        let read = crate::chain::module::IMakinaXModule::new(module, provider)
            .registry()
            .call()
            .await;
        let err = match read {
            Ok(r) if r != Address::ZERO => {
                record_read(chain, module, r);
                return Self::Module(r);
            }
            Ok(_) => "the module names no registry".to_string(),
            Err(e) => crate::redact::no_urls(&e.to_string()),
        };
        let out = match provider.get_code_at(module).await {
            Ok(code) if code.is_empty() => Self::factory_registry(provider, chain, module).await,
            _ => Self::Unread(err),
        };
        if let Self::Unread(why) = &out {
            record_failure(chain, module, why);
        }
        out
    }

    async fn factory_registry(
        provider: &crate::chain::RootProvider,
        chain: &str,
        module: Address,
    ) -> Self {
        // The factory that will deploy it: the one this install recorded for the module when it
        // planned it, otherwise the chain's committed module source (the legacy factory for
        // `makina`, Makina's current factory behind OrbitProvider for `orbit_provider`).
        let recorded = store_dir().and_then(|dir| {
            crate::onboard::quick_setup::recorded_module_creation_for(&dir, chain, module)
        });
        let current = crate::chain::chain_id_for(chain)
            .and_then(crate::chain::module_factory::module_source_for_chain);
        let factory = match deploying_factory(recorded.map(|r| r.map(|c| c.source)), current) {
            Ok(factory) => factory,
            Err(why) => return Self::Unread(why),
        };
        match crate::chain::module_factory::IModuleFactory::new(factory, provider)
            .registry()
            .call()
            .await
        {
            Ok(r) if r != Address::ZERO => Self::Module(r),
            Ok(_) => Self::Unread("the module factory names no registry".into()),
            Err(e) => Self::Unread(crate::redact::no_urls(&e.to_string())),
        }
    }

    /// Test seam: record what a module's registry is (this process only).
    #[cfg(test)]
    pub fn remember(chain: &str, module: Address, registry: Address) {
        KNOWN
            .lock()
            .unwrap()
            .insert((chain.to_string(), module), registry);
    }
}

/// The factory a module that doesn't exist yet will be deployed by: its recorded source when
/// this install planned it, otherwise the chain's current one. A record that can't be read is
/// never replaced by the current source.
fn deploying_factory(
    recorded: Option<Result<crate::chain::module_factory::ModuleSource, String>>,
    current: Option<crate::chain::module_factory::ModuleSource>,
) -> Result<Address, String> {
    match (recorded, current) {
        (Some(Ok(source)), _) | (None, Some(source)) => Ok(source.prediction_factory()),
        (Some(Err(why)), _) => Err(why),
        (None, None) => Err("no module yet, and no module factory is known here".into()),
    }
}

#[cfg(test)]
mod deploying_factory_tests {
    use super::deploying_factory;
    use crate::chain::module_factory::{
        BASE_MODULE_FACTORY, MAKINA_FACTORY_V2, ModuleSource, ORBIT_PROVIDER,
    };

    /// A module planned on Makina's factory keeps that factory's registry after the chain's
    /// source for new modules changed.
    #[test]
    fn a_planned_module_keeps_the_factory_it_was_planned_with() {
        let makina = ModuleSource::MakinaFactory {
            factory: BASE_MODULE_FACTORY,
        };
        let orbit = ModuleSource::OrbitProvider {
            provider: ORBIT_PROVIDER,
            factory: MAKINA_FACTORY_V2,
        };
        assert_eq!(
            deploying_factory(Some(Ok(makina)), Some(orbit)),
            Ok(BASE_MODULE_FACTORY)
        );
        assert_eq!(deploying_factory(None, Some(orbit)), Ok(MAKINA_FACTORY_V2));
        assert_eq!(
            deploying_factory(Some(Ok(orbit)), Some(makina)),
            Ok(MAKINA_FACTORY_V2)
        );
        assert!(deploying_factory(Some(Err("unreadable".into())), Some(orbit)).is_err());
        assert!(deploying_factory(None, None).is_err());
    }
}

#[cfg(test)]
#[path = "selection_kit_0_10_1_tests.rs"]
mod kit_0_10_1_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::registry::InstalledPackage;
    use crate::packages::test_support::{VECTORS_ADDR, VECTORS_KEY, sign_manifest};
    use crate::packages::verify_manifest;
    use crate::setup::requirements::{Requirement, derive_bridge_recipients, derive_declared};
    use serde_json::{Value, json};

    const OLD: &str = "0xd91567af9d2792cb5760a73a7fc526c7c634876a";
    /// Mixed case on purpose: the entry is written lowercase.
    const NEW: &str = "0x2967EF24C780e22FD794c0f6dBA91f4643Fbb447";

    fn old() -> Address {
        OLD.parse().unwrap()
    }
    fn new() -> Address {
        NEW.parse().unwrap()
    }

    /// The live, curator-signed Starter Kit 0.9.0 bytes.
    fn kit() -> Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/dialectic-starter-kit-0.9.0.manifest.json"
        ))
        .unwrap()
    }

    /// Starter Kit lanes for the new registry: the same lanes, with every
    /// registry and encoder target swapped (as Starter Kit 0.10.0 emits).
    fn new_registry_lanes(kit: &Value) -> Value {
        let text = kit["bridges"]
            .to_string()
            .replace(OLD, &NEW.to_lowercase())
            .replace(
                "0x2fb97323511e50ea6a62f2bf30be9b254517d586",
                "0x00000000000000000000000000000000000000e1",
            )
            .replace(
                "0x97430094da8c0e37830834cf77e5d29babb2347f",
                "0x00000000000000000000000000000000000000e3",
            );
        serde_json::from_str(&text).unwrap()
    }

    /// `kit` plus `entries`, re-signed by the test curator.
    fn with_entries(entries: Value) -> Value {
        let mut v = kit();
        v["curator"]["pubkey"] = json!(VECTORS_ADDR);
        v["additional_registries"] = entries;
        sign_manifest(&mut v, VECTORS_KEY);
        v
    }

    fn installed(v: &Value) -> InstalledPackage {
        let manifest = verify_manifest(v).unwrap();
        InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: Some(v.to_string()),
        }
    }

    fn lane_targets(reqs: &[Requirement]) -> Vec<String> {
        reqs.iter()
            .filter_map(|r| match r {
                Requirement::Declared {
                    lane: Some(_), req, ..
                } => req.check.target.map(|t| format!("{t:?}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_garbled_entry_is_skipped_and_the_others_survive() {
        let kit = kit();
        let mut garbled = json!({
            "registry": "0x00000000000000000000000000000000000000c3",
            "bridges": new_registry_lanes(&kit),
            // BridgeConfiguration denies unknown fields.
            "bridge_configuration": {"version":1,"protocol":"cctp-v2","deployments":{},"paths":[],"later":true},
        });
        garbled["bridges"][0]["bridgeId"] = json!("not a number");
        let v = with_entries(json!([
            garbled,
            {"registry": NEW.to_lowercase(), "bridges": new_registry_lanes(&kit)},
            42,
        ]));
        let m = verify_manifest(&v).expect("one garbled entry never fails the manifest");
        let entries = m.additional_registries.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].registry, new());
        assert_eq!(
            select(&m, &BridgeScope::Module(new())).origin,
            Origin::Registry(new())
        );
        // A module on the garbled entry's registry fails closed rather than
        // falling back to lanes signed for another registry.
        let garbled_registry = "0x00000000000000000000000000000000000000c3"
            .parse()
            .unwrap();
        let s = select(&m, &BridgeScope::Module(garbled_registry));
        assert!(s.unverified().is_some() && s.bridges.is_empty());
        // The stored record keeps exactly what was signed.
        assert_eq!(
            serde_json::to_value(&m).unwrap()["additional_registries"],
            v["additional_registries"]
        );
    }

    #[test]
    fn an_old_registry_module_gets_exactly_todays_checks() {
        let kit = kit();
        let today = installed(&{
            let mut v = kit.clone();
            v["curator"]["pubkey"] = json!(VECTORS_ADDR);
            sign_manifest(&mut v, VECTORS_KEY);
            v
        });
        let next = installed(&with_entries(json!([
            {"registry": NEW.to_lowercase(), "bridges": new_registry_lanes(&kit)}
        ])));
        let on_old = BridgeScope::Module(old());
        for chain in [1, 8453] {
            let want = derive_declared(chain, std::slice::from_ref(&today), None, &on_old);
            let got = derive_declared(chain, std::slice::from_ref(&next), None, &on_old);
            assert!(!want.is_empty());
            assert_eq!(got, want, "chain {chain}");
            // No registry read at all gives the same for today's manifest.
            assert_eq!(
                derive_declared(
                    chain,
                    std::slice::from_ref(&today),
                    None,
                    &BridgeScope::Unread("x".into())
                ),
                want
            );
            let s = crate::setup::requirements::tests_support::demo_settings(false);
            let cfg = &s.machines["demo"];
            assert_eq!(
                derive_bridge_recipients(cfg, &s, std::slice::from_ref(&next), chain, &[], &on_old),
                derive_bridge_recipients(
                    cfg,
                    &s,
                    std::slice::from_ref(&today),
                    chain,
                    &[],
                    &on_old
                ),
            );
            assert_eq!(
                crate::packages::reconcile_loss_caps(&next.manifest, chain, &on_old),
                crate::packages::reconcile_loss_caps(&today.manifest, chain, &on_old),
            );
        }
    }

    #[test]
    fn a_new_registry_module_gets_the_entry_lanes_and_not_the_top_level_ones() {
        let kit = kit();
        let next = installed(&with_entries(json!([
            {"registry": NEW.to_lowercase(), "bridges": new_registry_lanes(&kit)}
        ])));
        let on_new = BridgeScope::Module(new());
        let reqs = derive_declared(1, std::slice::from_ref(&next), None, &on_new);
        let targets = lane_targets(&reqs);
        let top_level = lane_targets(&derive_declared(
            1,
            std::slice::from_ref(&next),
            None,
            &BridgeScope::Module(old()),
        ));
        assert_eq!(targets.len(), top_level.len());
        assert!(targets.iter().any(|t| t.eq_ignore_ascii_case(NEW)));
        for stale in [
            OLD,
            "0x2fb97323511e50ea6a62f2bf30be9b254517d586",
            "0x97430094da8c0e37830834cf77e5d29babb2347f",
        ] {
            assert!(
                !targets.iter().any(|t| t.eq_ignore_ascii_case(stale)),
                "{stale} leaked from the top-level lanes"
            );
        }
    }

    #[test]
    fn an_unreadable_registry_gives_no_lanes_and_says_unverified() {
        let kit = kit();
        let next = installed(&with_entries(json!([
            {"registry": NEW.to_lowercase(), "bridges": new_registry_lanes(&kit)}
        ])));
        let unread = BridgeScope::Unread("rpc down".into());
        let reqs = derive_declared(1, std::slice::from_ref(&next), None, &unread);
        assert!(lane_targets(&reqs).is_empty());
        let flagged: Vec<_> = reqs
            .iter()
            .filter(|r| matches!(r, Requirement::BridgeLanesUnverified { .. }))
            .collect();
        assert_eq!(flagged.len(), 1);
        assert_eq!(
            crate::setup::requirements::label(flagged[0]),
            "bridge_lanes:dialectic/starter-kit"
        );
        let s = crate::setup::requirements::tests_support::demo_settings(false);
        assert!(
            derive_bridge_recipients(
                &s.machines["demo"],
                &s,
                std::slice::from_ref(&next),
                1,
                &[],
                &unread
            )
            .is_empty()
        );
        assert!(crate::packages::reconcile_loss_caps(&next.manifest, 1, &unread).is_empty());
    }

    #[test]
    fn signed_manifest_verification_is_unchanged() {
        // The live curator-signed bytes still verify, carry no entries, and
        // re-serialize without the new field.
        let live = kit();
        let m = verify_manifest(&live).expect("live Starter Kit 0.9.0 verifies");
        assert!(m.additional_registries.is_absent());
        assert!(
            serde_json::to_value(&m)
                .unwrap()
                .get("additional_registries")
                .is_none()
        );
        // The content hash is over the raw bytes, so it covers the field.
        let kit = kit();
        let v = with_entries(json!([
            {"registry": NEW.to_lowercase(), "bridges": new_registry_lanes(&kit)}
        ]));
        verify_manifest(&v).unwrap();
        let mut tampered = v.clone();
        tampered["additional_registries"][0]["registry"] =
            json!("0x00000000000000000000000000000000000000c4");
        assert!(verify_manifest(&tampered).is_err());
        assert_ne!(
            crate::packages::raw_manifest_content_hash(&v),
            crate::packages::raw_manifest_content_hash(&tampered)
        );
    }

    #[test]
    fn templates_still_refuse_lanes_hidden_in_an_entry() {
        let mut v = kit();
        v["bridges"] = json!([]);
        assert!(!declares_any_lane(
            &serde_json::from_value(v.clone()).unwrap()
        ));
        v["additional_registries"] =
            json!([{"registry": NEW, "bridges": [{"bridgeId":1,"from_chain":1,"to_chain":8453}]}]);
        let m: PackageManifest = serde_json::from_value(v).unwrap();
        assert!(declares_any_lane(&m));
    }

    // ── Starter Kit 0.10.0, the published bytes ─────────────────────────────

    const KIT_0_10_0: &str =
        include_str!("../../tests/fixtures/dialectic-starter-kit-0.10.0.manifest.json");
    const KIT_0_10_0_SHA256: &str =
        "d034ad55221f0777d9a2f4705019e8bbfa7fbf0fc725d18676f434365898f296";
    /// The CCTP encoder the 0x2967 entry names.
    const NEW_CCTP_ENCODER: &str = "0x6822d23ec61d794a17f170a4e0b35d11d77448a0";
    /// The CCTP encoder the top level (0xd915) names.
    const OLD_CCTP_ENCODER: &str = "0x97430094da8c0e37830834cf77e5d29babb2347f";
    const WETH_MAINNET: &str = "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2";

    fn kit10_value() -> Value {
        use sha2::Digest as _;
        assert_eq!(
            hex::encode(sha2::Sha256::digest(KIT_0_10_0.as_bytes())),
            KIT_0_10_0_SHA256,
            "the fixture must be the published bytes, unchanged"
        );
        serde_json::from_str(KIT_0_10_0).unwrap()
    }

    /// The published 0.10.0, as `install_package` records it.
    fn kit10() -> InstalledPackage {
        let v = kit10_value();
        let mut pkg = installed(&v);
        pkg.signed_manifest = Some(KIT_0_10_0.to_string());
        pkg
    }

    /// The published 0.10.0's top level alone (the 0.9.5 content): the same
    /// manifest with `additional_registries` removed. Not signed: only its
    /// derivations are compared.
    fn kit10_top_level_only() -> InstalledPackage {
        let mut v = kit10_value();
        v.as_object_mut().unwrap().remove("additional_registries");
        let manifest: PackageManifest = serde_json::from_value(v).unwrap();
        assert!(manifest.additional_registries.is_absent());
        InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        }
    }

    fn pin_dialectic(pkg: &InstalledPackage) -> std::collections::BTreeMap<String, Address> {
        std::collections::BTreeMap::from([(
            pkg.manifest.curator.id.clone(),
            pkg.manifest.curator.pubkey,
        )])
    }

    #[test]
    fn the_published_0_10_0_verifies_and_carries_one_entry() {
        let pkg = kit10();
        assert_eq!(pkg.manifest.version, "0.10.0");
        let entries = pkg.manifest.additional_registries.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].registry, new());
        assert_eq!(top_level_registries(&pkg.manifest), BTreeSet::from([old()]));
    }

    #[test]
    fn a_0xd915_module_gets_exactly_the_top_level_lanes_of_0_10_0() {
        let pkg = kit10();
        let s = select(&pkg.manifest, &BridgeScope::Module(old()));
        assert_eq!(s.origin, Origin::TopLevel);
        assert_eq!(s.bridges.len(), 8);
        let top = kit10_top_level_only();
        let on_old = BridgeScope::Module(old());
        let settings = crate::setup::requirements::tests_support::demo_settings(false);
        let cfg = &settings.machines["demo"];
        for chain in [1, 8453, 999] {
            let got = derive_declared(chain, std::slice::from_ref(&pkg), None, &on_old);
            let want = derive_declared(chain, std::slice::from_ref(&top), None, &on_old);
            assert!(!want.is_empty(), "chain {chain}");
            assert_eq!(got, want, "chain {chain}");
            assert_eq!(
                derive_bridge_recipients(
                    cfg,
                    &settings,
                    std::slice::from_ref(&pkg),
                    chain,
                    &[],
                    &on_old
                ),
                derive_bridge_recipients(
                    cfg,
                    &settings,
                    std::slice::from_ref(&top),
                    chain,
                    &[],
                    &on_old
                ),
            );
            assert_eq!(
                crate::packages::reconcile_loss_caps(&pkg.manifest, chain, &on_old),
                crate::packages::reconcile_loss_caps(&top.manifest, chain, &on_old),
            );
        }
        let route = crate::bridges::metadata::route_from_installed(
            std::slice::from_ref(&pkg),
            &pin_dialectic(&pkg),
            &on_old,
            1,
            8453,
        )
        .unwrap();
        assert_eq!(route.source.registry, old());
        assert_eq!(
            route.source.encoder,
            OLD_CCTP_ENCODER.parse::<Address>().unwrap()
        );
    }

    #[test]
    fn a_0x2967_module_gets_the_entry_six_cctp_lanes_and_no_weth_across() {
        let pkg = kit10();
        let s = select(&pkg.manifest, &BridgeScope::Module(new()));
        assert_eq!(s.origin, Origin::Registry(new()));
        assert_eq!(s.bridges.len(), 6);
        assert!(
            s.bridges
                .iter()
                .all(|b| b.bridge_id == 3 && b.protocol.as_deref() == Some("cctp-v2"))
        );
        let weth: Address = WETH_MAINNET.parse().unwrap();
        assert!(
            !s.bridges
                .iter()
                .any(|b| b.token.as_deref().and_then(|t| t.parse::<Address>().ok()) == Some(weth))
        );
        // The derived lane checks name only the entry's registry and encoder.
        let reqs = derive_declared(
            1,
            std::slice::from_ref(&pkg),
            None,
            &BridgeScope::Module(new()),
        );
        let targets = lane_targets(&reqs);
        assert!(!targets.is_empty());
        for stale in [
            OLD,
            OLD_CCTP_ENCODER,
            "0x2fb97323511e50ea6a62f2bf30be9b254517d586",
        ] {
            assert!(
                !targets.iter().any(|t| t.eq_ignore_ascii_case(stale)),
                "{stale} leaked from the top level"
            );
        }
        assert!(reqs.iter().all(|r| !matches!(
            r,
            Requirement::Declared { lane: Some(l), .. } if l.bridge_id == 1
        )));
    }

    #[test]
    fn cctp_routes_and_tracking_use_the_entry_bridge_configuration() {
        let pkg = kit10();
        let pin = pin_dialectic(&pkg);
        let on_new = BridgeScope::Module(new());
        let route = crate::bridges::metadata::route_from_installed(
            std::slice::from_ref(&pkg),
            &pin,
            &on_new,
            1,
            8453,
        )
        .unwrap();
        assert_eq!(route.source.registry, new());
        assert_eq!(
            route.source.encoder,
            NEW_CCTP_ENCODER.parse::<Address>().unwrap()
        );
        assert_eq!(route.destination.registry, new());

        let dir = tempfile::tempdir().unwrap();
        let mut settings: crate::settings::Settings = serde_json::from_value(json!({
            "safes": {"source": {"chain": "mainnet",
                "safe": "0x0000000000000000000000000000000000000001",
                "module": "0x0000000000000000000000000000000000000002"}}
        }))
        .unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        crate::packages::registry::PackageRegistry::new(settings.registry_dir())
            .install("source", pkg.clone())
            .unwrap();
        let routes =
            crate::bridges::metadata::tracking_routes(&settings, "source", &on_new).unwrap();
        assert!(!routes.is_empty());
        assert!(routes.iter().all(|r| r.source.registry == new()
            && r.source.encoder == NEW_CCTP_ENCODER.parse::<Address>().unwrap()));
        let old_routes = crate::bridges::metadata::tracking_routes(
            &settings,
            "source",
            &BridgeScope::Module(old()),
        )
        .unwrap();
        assert!(old_routes.iter().all(|r| r.source.registry == old()));
        // Unread: the package contributes no route, never a guessed one.
        assert!(
            crate::bridges::metadata::tracking_routes(
                &settings,
                "source",
                &BridgeScope::Unread("rpc down".into())
            )
            .unwrap()
            .is_empty()
        );
    }

    /// A 0x2967 module running 0.10.0 beside a schema-5 package with no
    /// entry (its top level is 0xd915's): the two disagree on the CCTP
    /// deployment, and Orbit refuses rather than pick one.
    #[test]
    fn packages_that_disagree_on_cctp_deployment_identity_refuse() {
        let kit = kit10();
        let mut other = kit10_value();
        other
            .as_object_mut()
            .unwrap()
            .remove("additional_registries");
        other["package_id"] = json!("other/cctp");
        other["curator"]["id"] = json!("other");
        other["curator"]["pubkey"] = json!(VECTORS_ADDR);
        sign_manifest(&mut other, VECTORS_KEY);
        let mut other_pkg = installed(&other);
        other_pkg.signed_manifest = Some(other.to_string());
        let mut pin = pin_dialectic(&kit);
        pin.insert("other".into(), VECTORS_ADDR.parse().unwrap());
        let both = [kit, other_pkg];
        let err = crate::bridges::metadata::route_from_installed(
            &both,
            &pin,
            &BridgeScope::Module(new()),
            1,
            8453,
        )
        .unwrap_err();
        assert!(
            err.contains("disagree on CCTP deployment identity"),
            "{err}"
        );
        // On 0xd915 both name the same deployment and agree.
        crate::bridges::metadata::route_from_installed(
            &both,
            &pin,
            &BridgeScope::Module(old()),
            1,
            8453,
        )
        .unwrap();
    }

    // ── Never lanes built for another registry ──────────────────────────────

    fn kit10_with(entries: Value) -> PackageManifest {
        let mut v = kit10_value();
        v["additional_registries"] = entries;
        serde_json::from_value(v).unwrap()
    }

    fn new_entry() -> Value {
        kit10_value()["additional_registries"][0].clone()
    }

    #[test]
    fn null_is_absent() {
        let m = kit10_with(Value::Null);
        assert!(m.additional_registries.is_absent());
        assert_eq!(
            select(&m, &BridgeScope::Unread("x".into())).origin,
            Origin::TopLevel
        );
        assert!(
            serde_json::to_value(&m)
                .unwrap()
                .get("additional_registries")
                .is_none()
        );
    }

    #[test]
    fn a_garbled_entry_without_a_registry_closes_every_other_registry() {
        let m = kit10_with(json!([{"bridges": "garbled"}]));
        assert!(m.additional_registries.entries().is_empty());
        let s = select(&m, &BridgeScope::Module(new()));
        assert!(s.unverified().is_some() && s.bridges.is_empty(), "{s:?}");
        // The top level's own registry still gets the top level.
        assert_eq!(
            select(&m, &BridgeScope::Module(old())).origin,
            Origin::TopLevel
        );
        // So does a field that is not an array.
        let m = kit10_with(json!({"registry": NEW}));
        assert!(
            select(&m, &BridgeScope::Module(new()))
                .unverified()
                .is_some()
        );
        assert_eq!(
            select(&m, &BridgeScope::Module(old())).origin,
            Origin::TopLevel
        );
    }

    #[test]
    fn duplicate_entries_for_one_registry_fail_closed() {
        let m = kit10_with(json!([new_entry(), new_entry()]));
        assert!(
            select(&m, &BridgeScope::Module(new()))
                .unverified()
                .is_some()
        );
        assert_eq!(
            select(&m, &BridgeScope::Module(old())).origin,
            Origin::TopLevel
        );
        // A readable entry beside an unreadable one for the same registry.
        let mut broken = new_entry();
        broken["bridge_configuration"]["later"] = json!(true);
        let m = kit10_with(json!([new_entry(), broken]));
        assert_eq!(m.additional_registries.entries().len(), 1);
        let s = select(&m, &BridgeScope::Module(new()));
        assert!(s.unverified().is_some() && s.bridges.is_empty(), "{s:?}");
    }

    #[test]
    fn a_registry_the_manifest_does_not_name_gets_no_lanes() {
        let m = kit10_with(json!([new_entry()]));
        let third: Address = "0x00000000000000000000000000000000000000c5"
            .parse()
            .unwrap();
        let s = select(&m, &BridgeScope::Module(third));
        assert!(s.unverified().is_some() && s.bridges.is_empty(), "{s:?}");
        // NotNeeded is only for packages without the field; one with it
        // fails closed rather than taking the top level.
        assert!(select(&m, &BridgeScope::NotNeeded).unverified().is_some());
    }

    // ── The kept registry and the lazy read ─────────────────────────────────

    fn unique_module(n: u8) -> Address {
        let mut b = [0u8; 20];
        b[0] = 0xa7;
        b[19] = n;
        Address::from(b)
    }

    #[test]
    fn a_read_is_kept_in_the_state_dir_and_read_back_without_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (chain, module) = ("mainnet", unique_module(1));
        record_read_in(Some(dir.path()), chain, module, new());
        assert_eq!(persisted_in(dir.path(), chain, module), Some(new()));
        assert!(
            !dir.path()
                .join(format!("{STORE_FILE}.tmp-{}", std::process::id()))
                .exists()
        );
        // Another process (nothing in memory) reads the file.
        let other = unique_module(2);
        persist_in(dir.path(), "base", other, old()).unwrap();
        assert_eq!(known_in(Some(dir.path()), "base", other), Some(old()));
        // Both survive in one file, keyed by chain and module.
        assert_eq!(persisted_in(dir.path(), chain, module), Some(new()));
        assert_eq!(persisted_in(dir.path(), "mainnet", other), None);
    }

    async fn dead_provider() -> crate::chain::Providers {
        <crate::chain::Providers as crate::chain::ProvidersExt>::from_settings(
            &crate::setup::requirements::tests_support::demo_settings(false),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_kept_registry_is_used_without_a_chain_read() {
        let providers = dead_provider().await;
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.module = unique_module(3);
        let with_field = [kit10()];
        // Not read yet, endpoint dead: unread.
        let first = BridgeScope::for_machine(&providers, &cfg, &with_field).await;
        assert!(matches!(first, BridgeScope::Unread(_)), "{first:?}");
        // The failure is reused for a while rather than re-asked.
        assert!(recent_failure(&cfg.chain, cfg.module).is_some());
        assert_eq!(
            BridgeScope::for_machine(&providers, &cfg, &with_field).await,
            first
        );
        // Kept: the dead endpoint is never asked.
        BridgeScope::remember(&cfg.chain, cfg.module, new());
        assert_eq!(
            BridgeScope::for_machine(&providers, &cfg, &with_field).await,
            BridgeScope::Module(new())
        );
        assert_eq!(BridgeScope::cached(&cfg), BridgeScope::Module(new()));
        let p = providers.get(&cfg.chain).unwrap();
        assert_eq!(
            BridgeScope::read(p, &cfg.chain, cfg.module, &with_field).await,
            BridgeScope::Module(new())
        );
    }

    /// A lost read is reused only briefly: asked again right away nothing is read, and the owner
    /// page's next run, 5 seconds later, reads anew and finds the registry.
    #[tokio::test]
    async fn a_lost_read_is_asked_again_by_the_pages_next_run() {
        use alloy::providers::{Provider as _, mock::Asserter};
        let (chain, module, installed) = ("base", unique_module(5), [kit10()]);
        let a = Asserter::new();
        let p = alloy::providers::ProviderBuilder::new()
            .connect_mocked_client(a.clone())
            .erased();
        a.push_failure_msg("connection reset by peer");
        a.push_failure_msg("connection reset by peer");
        let lost = BridgeScope::read(&p, chain, module, &installed).await;
        assert!(matches!(lost, BridgeScope::Unread(_)), "{lost:?}");
        // The connection is good again. Within the time kept, the chain isn't asked.
        a.push_success(&new().into_word());
        assert_eq!(BridgeScope::read(&p, chain, module, &installed).await, lost);
        assert_eq!(a.read_q().len(), 1, "nothing was read");
        // The page's own runs, every 5 seconds: the second one gets through at the latest.
        let mut runs = 0;
        let found = loop {
            runs += 1;
            if let Some((at, _)) = FAILED.lock().unwrap().get_mut(&(chain.to_string(), module)) {
                *at = at.checked_sub(Duration::from_secs(5)).unwrap();
            }
            let scope = BridgeScope::read(&p, chain, module, &installed).await;
            if scope != lost || runs == 4 {
                break scope;
            }
        };
        assert_eq!(found, BridgeScope::Module(new()));
        assert!(runs <= 2, "{runs}");
    }

    #[tokio::test]
    async fn no_package_with_the_field_means_no_read() {
        let providers = dead_provider().await;
        let mut cfg =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        cfg.module = unique_module(4);
        let without = [kit10_top_level_only()];
        assert_eq!(
            BridgeScope::for_machine(&providers, &cfg, &without).await,
            BridgeScope::NotNeeded
        );
        assert!(
            recent_failure(&cfg.chain, cfg.module).is_none(),
            "nothing was read"
        );
        // And today's packages get today's lanes under it.
        assert_eq!(
            select(&without[0].manifest, &BridgeScope::NotNeeded).origin,
            Origin::TopLevel
        );
    }

    // ── Temporary versus permanent no-lane outcomes ────────────────────────

    #[test]
    fn a_read_failure_is_temporary_and_settings_that_do_not_cover_are_not() {
        let pkg = kit10();
        let unread = select(&pkg.manifest, &BridgeScope::Unread("rpc down".into()));
        assert!(unread.temporary() && unread.unverified().is_some());
        let third: Address = "0x00000000000000000000000000000000000000c6"
            .parse()
            .unwrap();
        for m in [
            pkg.manifest.clone(),
            kit10_with(json!([new_entry(), new_entry()])),
        ] {
            let s = select(&m, &BridgeScope::Module(third));
            assert!(matches!(s.origin, Origin::NotCovered(_)), "{s:?}");
            assert!(!s.temporary() && s.unverified().is_some());
        }
        let dup = kit10_with(json!([new_entry(), new_entry()]));
        assert!(matches!(
            select(&dup, &BridgeScope::Module(new())).origin,
            Origin::NotCovered(_)
        ));
        // The requirement carries the cause, and its label says which.
        let reqs = derive_declared(
            1,
            std::slice::from_ref(&pkg),
            None,
            &BridgeScope::Module(third),
        );
        let flagged: Vec<_> = reqs
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    Requirement::BridgeLanesUnverified {
                        temporary: false,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(flagged.len(), 1);
        assert_eq!(
            crate::setup::requirements::label(flagged[0]),
            "bridge_lanes_not_covered:dialectic/starter-kit"
        );
    }

    #[test]
    fn unverified_lanes_are_flagged_only_on_a_chain_the_package_bridges_from() {
        let pkg = kit10();
        assert!(declares_lane_from(&pkg.manifest, 1));
        assert!(declares_lane_from(&pkg.manifest, 999));
        assert!(!declares_lane_from(&pkg.manifest, 10));
        let unread = BridgeScope::Unread("rpc down".into());
        let flagged = |chain| {
            derive_declared(chain, std::slice::from_ref(&pkg), None, &unread)
                .iter()
                .filter(|r| matches!(r, Requirement::BridgeLanesUnverified { .. }))
                .count()
        };
        assert_eq!(flagged(1), 1);
        assert_eq!(flagged(10), 0);
        // An entry that cannot be read could bridge from anywhere.
        let garbled = kit10_with(json!([{"registry": NEW, "bridges": "garbled"}]));
        assert!(declares_lane_from(&garbled, 10));
        assert!(declares_lane_from(&kit10_with(json!([42])), 10));
    }
}
