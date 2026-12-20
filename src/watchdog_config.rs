//! Shared validation and additive live scope extension. No process or key action.
use crate::{policy::bleed::CircuitBreaker, settings::SignerConfig};
use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchdogConfig {
    /// One URL string (back-compat) or an ordered failover list per chain —
    /// same [`Endpoints`] semantics as Orbit's [rpc_urls].
    pub rpc_urls: BTreeMap<String, crate::settings::Endpoints>,
    #[serde(default)]
    pub state_dir: Option<std::path::PathBuf>,
    /// Section name matching the main config's `[safes.*]`. `machines` stays
    /// as a deprecated read alias.
    #[serde(rename = "safes", alias = "machines")]
    pub machines: BTreeMap<String, MachineEntry>,
    /// Guardian key — the ONLY key material in this config. Never the
    /// operator key: the watchdog must keep working when that key is the
    /// problem.
    pub guardian: SignerConfig,
    #[serde(default)]
    pub circuit_breaker: CircuitBreaker,
    /// Cumulative window-loss threshold in HUMAN accounting-currency units
    /// (e.g. "150" = 150 USDC). The watchdog cannot compute NAV (accounting
    /// reads need the whole rootfile machinery — out of its dumb scope), so
    /// unlike Orbit's bps-of-NAV, this is an absolute figure YOU set.
    /// Absent = cumulative trigger off (strikes still armed).
    #[serde(default)]
    pub max_window_loss: Option<String>,
    /// Test hook: exit after this many poll cycles (unused in production).
    #[serde(default)]
    pub max_cycles: Option<u32>,
    #[serde(default = "default_poll")]
    pub poll_interval_s: u64,
    /// POSTed a JSON trip report {machine, reason, evidence, pause_tx} —
    /// point it at whatever relays to the human (host agent webhook, ntfy…).
    #[serde(default)]
    pub webhook_url: Option<String>,
    /// The service manager that runs this watchdog, as
    /// `systemd:<unit>` or `launchd:<label>`. Declared, never inferred.
    #[serde(default)]
    pub supervisor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineEntry {
    pub chain: String,
    pub module: Address,
    pub safe: Address,
}

fn default_poll() -> u64 {
    15
}

/// The record a bounded read is for, in plain words. The watchdog's
/// configuration keeps its own name; any other saved record is named by its
/// folder and file name, never by its full path.
fn record_name(path: &Path) -> String {
    let file = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    if file.starts_with("watchdog") && file.ends_with(".toml") {
        return "Watchdog configuration".into();
    }
    let folder = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|f| f.to_string_lossy().replace(['-', '_'], " "))
        .map(|f| match f.strip_suffix('s') {
            Some(one) if !one.ends_with('s') => one.to_string(),
            _ => f,
        })
        .unwrap_or_default();
    let folder = folder.trim_start_matches('.').trim();
    if folder.is_empty() {
        format!("Orbit's saved record {file}")
    } else {
        format!("Orbit's saved {folder} record {file}")
    }
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let name = || record_name(path);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| format!("{} is unreadable", name()))?;
    let metadata = file
        .metadata()
        .map_err(|_| format!("{} metadata is unavailable", name()))?;
    if !metadata.is_file() || metadata.len() > 1_048_576 {
        return Err(format!("{} must be a bounded regular file", name()));
    }
    let mut bytes = Vec::new();
    file.take(1_048_577)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("{} is unreadable", name()))?;
    if bytes.len() > 1_048_576 {
        return Err(format!("{} is too large", name()));
    }
    Ok(bytes)
}

pub fn parse(bytes: &[u8]) -> Result<WatchdogConfig, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "Watchdog configuration is not UTF-8")?;
    let config: WatchdogConfig =
        toml::from_str(text).map_err(|_| "Watchdog configuration could not be parsed")?;
    config.validate()?;
    Ok(config)
}

/// A test build's (acceptance-fixtures) refusal of a cloud (KMS) guardian signer.
pub const FIXTURES_KMS_GUARDIAN_REFUSED: &str = "Watchdog guardian: this is a test build \
     (acceptance-fixtures); it signs with a local guardian key only, never a cloud (KMS) signer";

impl WatchdogConfig {
    pub fn validate(&self) -> Result<(), String> {
        // A test build (acceptance-fixtures) signs with a local guardian key only: a cloud (KMS)
        // guardian would use the real managed key.
        if cfg!(feature = "acceptance-fixtures") && matches!(self.guardian, SignerConfig::Gcp(_)) {
            return Err(FIXTURES_KMS_GUARDIAN_REFUSED.into());
        }
        self.circuit_breaker.validate()?;
        if !(1..=60).contains(&self.poll_interval_s) {
            return Err("Watchdog poll interval must be 1–60 seconds".into());
        }
        if self.max_cycles == Some(0) {
            return Err("Watchdog cycle limit must be positive".into());
        }
        if let Some(value) = &self.max_window_loss {
            let parts: Vec<_> = value.split('.').collect();
            if value.len() > 80
                || parts.len() > 2
                || parts
                    .iter()
                    .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
                || !value.bytes().any(|b| matches!(b, b'1'..=b'9'))
            {
                return Err(
                    "Watchdog cumulative loss threshold must be a positive decimal amount".into(),
                );
            }
        }
        if self.machines.is_empty() {
            return Err("Watchdog requires at least one configured Safe".into());
        }
        let mut identities = std::collections::BTreeSet::new();
        for machine in self.machines.values() {
            let chain_id =
                crate::chain::chain_id_for(&machine.chain).ok_or("Unknown watchdog chain")?;
            if machine.safe.is_zero() || machine.module.is_zero() {
                return Err("Watchdog Safe and module must be nonzero".into());
            }
            if !identities.insert((chain_id, machine.safe, machine.module)) {
                return Err("Watchdog scope is duplicated under different names".into());
            }
            if self
                .rpc_urls
                .get(&machine.chain)
                .is_none_or(|v| v.list().is_empty())
            {
                return Err("A watchdog chain has no RPC configuration".into());
            }
        }
        Ok(())
    }

    pub fn scopes(&self, guardian: Address) -> Result<Vec<crate::watchdog_runtime::Scope>, String> {
        if guardian.is_zero() {
            return Err("Watchdog guardian identity is unavailable".into());
        }
        self.machines
            .values()
            .map(|m| {
                Ok(crate::watchdog_runtime::Scope {
                    chain_id: crate::chain::chain_id_for(&m.chain)
                        .ok_or("Unknown watchdog chain")?,
                    safe: m.safe,
                    module: m.module,
                    guardian,
                })
            })
            .collect()
    }
}

/// Only additive scope/RPC changes can hot-reload. Keys, detection rules,
/// existing RPCs and identities are immutable in this operation.
pub fn validate_extension(before: &[u8], after: &[u8]) -> Result<WatchdogConfig, String> {
    let old = parse(before)?;
    let next = parse(after)?;
    for (name, old_scope) in &old.machines {
        if next.machines.get(name) != Some(old_scope) {
            return Err("Live watchdog extension cannot remove or change an existing Safe".into());
        }
    }
    let document = |bytes: &[u8]| -> Result<toml::Value, String> {
        toml::from_str(std::str::from_utf8(bytes).map_err(|_| "Invalid watchdog configuration")?)
            .map_err(|_| "Invalid watchdog configuration".into())
    };
    let mut a = document(before)?;
    let mut b = document(after)?;
    let old_rpc = a
        .get("rpc_urls")
        .and_then(toml::Value::as_table)
        .ok_or("Missing watchdog RPCs")?;
    let new_rpc = b
        .get("rpc_urls")
        .and_then(toml::Value::as_table)
        .ok_or("Missing watchdog RPCs")?;
    if old_rpc
        .iter()
        .any(|(chain, urls)| new_rpc.get(chain) != Some(urls))
    {
        return Err("Live watchdog extension cannot replace existing RPC configuration".into());
    }
    for value in [&mut a, &mut b] {
        let table = value
            .as_table_mut()
            .ok_or("Invalid watchdog configuration")?;
        table.remove("safes");
        table.remove("machines");
        table.remove("rpc_urls");
    }
    if a != b {
        return Err(
            "Live watchdog extension cannot change keys, runtime or detection settings".into(),
        );
    }
    Ok(next)
}

/// Local apply may also change the five effective detection/poll settings.
/// Signer, state directory, existing scopes/RPCs and test limits stay fixed.
pub fn validate_reload(before: &[u8], after: &[u8]) -> Result<WatchdogConfig, String> {
    let next = parse(after)?;
    let normalize = |bytes: &[u8]| -> Result<Vec<u8>, String> {
        let mut doc: toml::Value = toml::from_str(
            std::str::from_utf8(bytes).map_err(|_| "Invalid watchdog configuration")?,
        )
        .map_err(|_| "Invalid watchdog configuration")?;
        let root = doc.as_table_mut().ok_or("Invalid watchdog configuration")?;
        root.remove("poll_interval_s");
        root.remove("max_window_loss");
        if let Some(breaker) = root
            .get_mut("circuit_breaker")
            .and_then(toml::Value::as_table_mut)
        {
            for key in [
                "bleed_threshold",
                "window_cooldown_multiple",
                "max_bleeding_actions",
            ] {
                breaker.remove(key);
            }
            if breaker.is_empty() {
                root.remove("circuit_breaker");
            }
        }
        toml::to_string(&doc)
            .map(String::into_bytes)
            .map_err(|_| "Invalid watchdog configuration".into())
    };
    // Validate the actual settings before normalizing to defaults for the
    // immutable-fields comparison.
    parse(before)?;
    validate_extension(&normalize(before)?, &normalize(after)?)?;
    Ok(next)
}

/// `after` differs from `before` only in its connections (`rpc_urls`), as a
/// supervised restart_watchdog refresh writes it. A running watchdog keeps
/// its loaded configuration for such a change until its service restarts it;
/// nothing else (keys, coverage, runtime, detection settings) may differ.
pub fn restart_only_change(before: &[u8], after: &[u8]) -> bool {
    let document = |bytes: &[u8]| -> Option<toml::Value> {
        parse(bytes).ok()?;
        let mut doc: toml::Value = toml::from_str(std::str::from_utf8(bytes).ok()?).ok()?;
        doc.as_table_mut()?.remove("rpc_urls")?;
        Some(doc)
    };
    before != after && matches!((document(before), document(after)), (Some(a), Some(b)) if a == b)
}

/// Caller owns StartupLock and has verified guardian gas. A saved extension
/// remains pending until the same process reports its new digest and scope.
pub fn extend(
    state: &Path,
    name: &str,
    destination: &crate::settings::MachineConfig,
    guardian: Address,
    rpc_urls: &BTreeMap<String, crate::settings::Endpoints>,
    cycle: &crate::watchdog_runtime::Cycle,
) -> Result<String, String> {
    if cycle.scope_reload_version != Some(1) {
        return Err("The running watchdog does not support verified live scope extension; update that process before adding coverage".into());
    }
    let path = crate::watchdog_runtime::directory(state).join("watchdog.toml");
    let before = read(&path)?;
    let old = parse(&before)?;
    let expected_scopes = old.scopes(guardian)?;
    let desired = MachineEntry {
        chain: destination.chain.clone(),
        safe: destination.safe,
        module: destination.module,
    };
    if crate::watchdog_runtime::digest(&before) != cycle.config_digest {
        // A retry may wait for a previously saved extension, but cannot change
        // any bytes until the daemon acknowledges them. Only that daemon can
        // validate the pending document against its currently applied config.
        if old.machines.get(name) == Some(&desired)
            && cycle.live()
            && !cycle.scopes.is_empty()
            && cycle.scopes.iter().all(|s| expected_scopes.contains(s))
        {
            return Ok(crate::watchdog_runtime::digest(&before));
        }
        return Err("A watchdog configuration change is still pending or its identity changed; wait for a matching cycle before extending again".into());
    }
    if expected_scopes.len() != cycle.scopes.len()
        || expected_scopes.iter().any(|s| !cycle.scopes.contains(s))
    {
        return Err(
            "Running watchdog guardian or Safe coverage differs from its saved configuration"
                .into(),
        );
    }
    if let Some(existing) = old.machines.get(name) {
        if existing != &desired {
            return Err("The destination name already identifies a different watchdog Safe".into());
        }
        return Ok(cycle.config_digest.clone());
    }
    let after = with_scope(&before, name, destination, rpc_urls)?;
    if !cycle.live() || read(&path)? != before {
        return Err("Watchdog process or configuration changed before extension".into());
    }
    save(&path, &after)?;
    Ok(crate::watchdog_runtime::digest(&after))
}

/// Pure additive edit, shared by live extension and restart preparation.
pub fn with_scope(
    before: &[u8],
    name: &str,
    destination: &crate::settings::MachineConfig,
    rpc_urls: &BTreeMap<String, crate::settings::Endpoints>,
) -> Result<Vec<u8>, String> {
    let old = parse(before)?;
    let desired = MachineEntry {
        chain: destination.chain.clone(),
        safe: destination.safe,
        module: destination.module,
    };
    if let Some(existing) = old.machines.get(name) {
        return if existing == &desired {
            Ok(before.to_vec())
        } else {
            Err("The destination name already identifies a different watchdog Safe".into())
        };
    }
    let mut document: toml::Value =
        toml::from_str(std::str::from_utf8(before).map_err(|_| "Invalid watchdog configuration")?)
            .map_err(|_| "Invalid watchdog configuration")?;
    let root = document
        .as_table_mut()
        .ok_or("Invalid watchdog configuration")?;
    let scopes_key = if root.contains_key("safes") {
        "safes"
    } else {
        "machines"
    };
    root.get_mut(scopes_key)
        .and_then(toml::Value::as_table_mut)
        .ok_or("Missing watchdog scopes")?
        .insert(
            name.into(),
            toml::Value::try_from(desired).map_err(|_| "Invalid destination scope")?,
        );
    let rpc = root
        .get_mut("rpc_urls")
        .and_then(toml::Value::as_table_mut)
        .ok_or("Missing watchdog RPCs")?;
    if !rpc.contains_key(&destination.chain) {
        let endpoints = rpc_urls
            .get(&destination.chain)
            .ok_or("Destination RPC configuration is unavailable")?;
        rpc.insert(
            destination.chain.clone(),
            toml::Value::Array(
                endpoints
                    .list()
                    .into_iter()
                    .map(toml::Value::String)
                    .collect(),
            ),
        );
    }
    let after = toml::to_string(&document)
        .map_err(|_| "Could not encode watchdog extension")?
        .into_bytes();
    validate_extension(before, &after)?;
    Ok(after)
}

/// Caller holds startup and runtime locks after the old daemon has stopped.
/// Retain saved authority/settings, refreshing covered chains' ordered RPCs.
pub fn startup_config(
    before: Option<&[u8]>,
    initial: &[u8],
    name: &str,
    destination: &crate::settings::MachineConfig,
    configured: &BTreeMap<String, crate::settings::MachineConfig>,
    rpc_urls: &BTreeMap<String, crate::settings::Endpoints>,
) -> Result<Vec<u8>, String> {
    parse(initial)?;
    if !configured.get(name).is_some_and(|m| {
        m.chain == destination.chain && m.safe == destination.safe && m.module == destination.module
    }) {
        return Err(
            "Watchdog destination changed; refresh the selected Safe before restarting".into(),
        );
    }
    let Some(before) = before else {
        return Ok(initial.to_vec());
    };
    let saved = parse(before)?;
    let document = |bytes: &[u8]| -> Result<toml::Value, String> {
        toml::from_str(std::str::from_utf8(bytes).map_err(|_| "Invalid watchdog configuration")?)
            .map_err(|_| "Invalid watchdog configuration".into())
    };
    let a = document(before)?;
    let b = document(initial)?;
    if a.get("guardian") != b.get("guardian") || a.get("state_dir") != b.get("state_dir") {
        return Err("Saved watchdog guardian or runtime differs from Orbit; reconcile its configuration before restarting".into());
    }
    for (saved_name, scope) in &saved.machines {
        if !configured.get(saved_name).is_some_and(|m| {
            m.chain == scope.chain && m.safe == scope.safe && m.module == scope.module
        }) {
            return Err("Saved watchdog coverage differs from the configured Safes; reconcile it before restarting".into());
        }
    }
    let extended = with_scope(before, name, destination, rpc_urls)?;
    let next = parse(&extended)?;
    let mut doc = document(&extended)?;
    let rpc = doc
        .get_mut("rpc_urls")
        .and_then(toml::Value::as_table_mut)
        .ok_or("Missing watchdog RPCs")?;
    let mut changed = false;
    for scope in next.machines.values() {
        let endpoints = rpc_urls.get(&scope.chain)
            .ok_or("A covered Safe has no current Orbit RPC; configure its network before restarting the watchdog")?;
        let urls = endpoints.list();
        if urls.is_empty() || urls.iter().any(|url| url.trim().is_empty()) {
            return Err("A covered Safe has empty Orbit RPC settings; configure its network before restarting the watchdog".into());
        }
        if next
            .rpc_urls
            .get(&scope.chain)
            .is_none_or(|old| old.list() != urls)
        {
            rpc.insert(
                scope.chain.clone(),
                toml::Value::Array(urls.into_iter().map(toml::Value::String).collect()),
            );
            changed = true;
        }
    }
    if !changed {
        return Ok(extended);
    }
    let after = toml::to_string(&doc)
        .map_err(|_| "Could not encode watchdog restart configuration")?
        .into_bytes();
    parse(&after)?;
    Ok(after)
}

/// Caller holds startup/runtime locks. Refuse a changed or newly created file;
/// this prepares a stopped process only, never establishes applied health.
pub fn save_startup(path: &Path, before: Option<&[u8]>, after: &[u8]) -> Result<(), String> {
    let matches = match std::fs::symlink_metadata(path) {
        Ok(_) => before.is_some_and(|expected| read(path).is_ok_and(|actual| actual == expected)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => before.is_none(),
        Err(_) => false,
    };
    if !matches {
        return Err("Saved watchdog configuration changed before restart; refresh and retry without overwriting it".into());
    }
    parse(after)?;
    save(path, after)
}

/// Recheck every prepared scope and ordered endpoint against the latest Orbit
/// snapshot immediately before saving a stopped-process restart.
pub fn validate_startup_settings(
    prepared: &[u8],
    settings: &crate::settings::Settings,
    guardian: Address,
) -> Result<(), String> {
    let config = parse(prepared)?;
    let state = settings.state_dir();
    if config.state_dir.as_deref() != Some(state.as_path())
        || config.machines.iter().any(|(name, scope)| {
            !settings.machines.get(name).is_some_and(|current| {
                current.chain == scope.chain
                    && current.safe == scope.safe
                    && current.module == scope.module
                    && crate::settings::guardian_address_for(current, &state)
                        .is_some_and(|g| g.address == guardian)
            }) || settings.rpc_urls.get(&scope.chain).map(|v| v.list())
                != config.rpc_urls.get(&scope.chain).map(|v| v.list())
        })
    {
        return Err("Watchdog coverage, guardian, state directory or RPC settings changed; refresh and reconcile before restarting".into());
    }
    Ok(())
}

pub fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let dir = path.parent().ok_or("Invalid watchdog configuration path")?;
    std::fs::create_dir_all(dir).map_err(|_| "Could not create watchdog runtime directory")?;
    crate::perms::harden_dir(dir).map_err(|_| "Could not secure watchdog runtime directory")?;
    let mut temp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Could not stage watchdog extension")?;
    temp.write_all(bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Could not save watchdog extension")?;
    temp.persist(path)
        .map_err(|_| "Could not install watchdog extension")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn machine(chain: &str, byte: u8) -> crate::settings::MachineConfig {
        serde_json::from_value(serde_json::json!({
            "chain":chain,"safe":Address::repeat_byte(byte),"module":Address::repeat_byte(byte+1)
        }))
        .unwrap()
    }
    /// G2b: a test build refuses a cloud (KMS) guardian; a normal build doesn't refuse it for
    /// being a test build, and a local guardian passes in both.
    #[test]
    fn a_test_build_refuses_a_kms_guardian() {
        let (bytes, _) = fixture();
        let local: WatchdogConfig = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
        local.validate().expect("a local guardian is accepted");
        let mut kms = local.clone();
        kms.guardian = toml::from_str::<SignerConfig>(
            "type = \"gcp\"\nproject_id = \"p\"\nkeyring = \"k\"\nkey_name = \"n\"\n",
        )
        .unwrap();
        let checked = kms.validate();
        if cfg!(feature = "acceptance-fixtures") {
            assert_eq!(checked, Err(FIXTURES_KMS_GUARDIAN_REFUSED.to_string()));
        } else {
            checked.expect("a normal build keeps a KMS guardian");
        }
    }
    fn fixture() -> (Vec<u8>, BTreeMap<String, crate::settings::Endpoints>) {
        let rpcs = BTreeMap::from([
            (
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            ),
            (
                "ethereum".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:2".into()),
            ),
        ]);
        let src = machine("base", 1);
        let bytes = crate::onboard::working_kit::render_watchdog_toml(
            &BTreeMap::from([("base".into(), rpcs["base"].clone())]),
            &[("source".into(), src.chain, src.module, src.safe)],
            Path::new("/isolated-test/guardian.json"),
        )
        .into_bytes();
        (bytes, rpcs)
    }
    /// The bounded reader serves every saved record, not only the
    /// watchdog's configuration. A refusal names the record that failed.
    #[test]
    fn an_unreadable_record_is_named_not_called_the_watchdog_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let plans = dir.path().join("protection-plans");
        std::fs::create_dir(&plans).unwrap();
        let err = read(&plans.join("ab12.json")).unwrap_err();
        assert!(!err.contains("Watchdog configuration"), "{err}");
        assert!(err.contains("protection plan"), "{err}");
        assert!(err.contains("ab12.json"), "{err}");
        // A directory where a record should be is named the same way, and
        // the message never carries the full path.
        let err = read(&plans).unwrap_err();
        assert!(err.contains("protection-plans"), "{err}");
        assert!(
            !err.contains(dir.path().to_str().unwrap()),
            "no full path: {err}"
        );
        // The watchdog's own configuration keeps its name.
        let err = read(&dir.path().join("watchdog.toml")).unwrap_err();
        assert!(err.contains("Watchdog configuration"), "{err}");
    }
    #[test]
    fn additive_extension_preserves_scopes_endpoints_signer_and_rules() {
        let (before, rpcs) = fixture();
        let after = with_scope(&before, "destination", &machine("ethereum", 4), &rpcs).unwrap();
        let old = parse(&before).unwrap();
        let next = validate_extension(&before, &after).unwrap();
        assert_eq!(next.machines.len(), 2);
        assert_eq!(next.machines["source"], old.machines["source"]);
        assert_eq!(next.rpc_urls["base"].list(), old.rpc_urls["base"].list());
        assert_eq!(next.circuit_breaker, old.circuit_breaker);
        assert_eq!(
            with_scope(&after, "destination", &machine("ethereum", 4), &rpcs).unwrap(),
            after
        );
        let mut doc: toml::Value = toml::from_str(std::str::from_utf8(&after).unwrap()).unwrap();
        for (section, field, value) in [
            (
                "guardian",
                "path",
                toml::Value::String("/different/guardian.json".into()),
            ),
            (
                "rpc_urls",
                "base",
                toml::Value::String("http://127.0.0.1:9".into()),
            ),
            (
                "circuit_breaker",
                "max_bleeding_actions",
                toml::Value::Integer(9),
            ),
        ] {
            let original = doc[section][field].clone();
            doc[section][field] = value;
            assert!(
                validate_extension(&before, toml::to_string(&doc).unwrap().as_bytes()).is_err()
            );
            doc[section][field] = original;
        }
        doc["safes"].as_table_mut().unwrap().remove("source");
        assert!(validate_extension(&before, toml::to_string(&doc).unwrap().as_bytes()).is_err());
        assert!(with_scope(&before, "source", &machine("ethereum", 4), &rpcs).is_err());
        assert!(with_scope(&before, "alias", &machine("base", 1), &rpcs).is_err());
    }
    #[test]
    fn invalid_config_refuses_without_echoing_secrets() {
        let (before, _) = fixture();
        for prefix in [
            "poll_interval_s = 0\n",
            "poll_interval_s = 61\n",
            "max_cycles = 0\n",
            "max_window_loss = \"0\"\n",
            "max_window_loss = \"1e3\"\n",
            "max_window_loss = \".2\"\n",
        ] {
            assert!(parse([prefix.as_bytes(), &before].concat().as_slice()).is_err());
        }
        let mut doc: toml::Value = toml::from_str(std::str::from_utf8(&before).unwrap()).unwrap();
        doc["guardian"]["type"] = toml::Value::String("secret-test-canary".into());
        let error = parse(toml::to_string(&doc).unwrap().as_bytes()).unwrap_err();
        assert!(!error.contains("secret-test-canary"));
        doc["guardian"]["type"] = toml::Value::String("keystore".into());
        doc["safes"]["source"]["safe"] = toml::Value::String(Address::ZERO.to_string());
        assert!(parse(toml::to_string(&doc).unwrap().as_bytes()).is_err());
    }
    #[test]
    fn restart_preserves_existing_multisafe_coverage_and_refuses_stale_identity() {
        let (before, rpcs) = fixture();
        let dest = machine("ethereum", 4);
        let after = with_scope(&before, "destination", &dest, &rpcs).unwrap();
        let mut configured = BTreeMap::from([
            ("source".into(), machine("base", 1)),
            ("destination".into(), dest.clone()),
        ]);
        assert_eq!(
            startup_config(
                Some(&after),
                &before,
                "destination",
                &dest,
                &configured,
                &rpcs
            )
            .unwrap(),
            after
        );
        configured.remove("source");
        assert!(
            startup_config(
                Some(&after),
                &before,
                "destination",
                &dest,
                &configured,
                &rpcs
            )
            .is_err()
        );
        configured.insert("source".into(), machine("base", 8));
        assert!(
            startup_config(
                Some(&after),
                &before,
                "destination",
                &dest,
                &configured,
                &rpcs
            )
            .is_err()
        );
        let initial = String::from_utf8(before.clone())
            .unwrap()
            .replace("/isolated-test/guardian.json", "/other/guardian.json");
        configured.insert("source".into(), machine("base", 1));
        assert!(
            startup_config(
                Some(&after),
                initial.as_bytes(),
                "destination",
                &dest,
                &configured,
                &rpcs
            )
            .is_err()
        );
        assert_eq!(
            startup_config(
                None,
                &before,
                "source",
                &machine("base", 1),
                &configured,
                &rpcs
            )
            .unwrap(),
            before
        );
    }
    #[test]
    fn stopped_restart_refreshes_ordered_rpcs_but_preserves_authority_and_runtime() {
        let (before, mut rpcs) = fixture();
        let source = machine("base", 1);
        let destination = machine("ethereum", 4);
        let configured = BTreeMap::from([
            ("source".into(), source),
            ("destination".into(), destination.clone()),
        ]);
        let extended = with_scope(&before, "destination", &destination, &rpcs).unwrap();
        let mut saved: toml::Value =
            toml::from_str(std::str::from_utf8(&extended).unwrap()).unwrap();
        let root = saved.as_table_mut().unwrap();
        root.insert("poll_interval_s".into(), toml::Value::Integer(19));
        root.insert(
            "max_window_loss".into(),
            toml::Value::String("12.50".into()),
        );
        root.insert(
            "webhook_url".into(),
            toml::Value::String("https://example.invalid/notify".into()),
        );
        root.insert("max_cycles".into(), toml::Value::Integer(7));
        root.insert(
            "state_dir".into(),
            toml::Value::String("/isolated-test/state".into()),
        );
        let initial = toml::to_string(&saved).unwrap().into_bytes();
        rpcs.insert(
            "base".into(),
            crate::settings::Endpoints::Many(vec![
                "http://127.0.0.1:12".into(),
                "http://127.0.0.1:11".into(),
            ]),
        );
        rpcs.insert(
            "ethereum".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:13".into()),
        );
        rpcs.insert(
            "hyperevm".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:14".into()),
        );
        let after = startup_config(
            Some(&initial),
            &initial,
            "destination",
            &destination,
            &configured,
            &rpcs,
        )
        .unwrap();
        let next = parse(&after).unwrap();
        assert_eq!(next.rpc_urls["base"].list(), rpcs["base"].list());
        assert_eq!(next.rpc_urls["ethereum"].list(), rpcs["ethereum"].list());
        assert!(!next.rpc_urls.contains_key("hyperevm"));
        let mut actual: toml::Value = toml::from_str(std::str::from_utf8(&after).unwrap()).unwrap();
        saved.as_table_mut().unwrap().remove("rpc_urls");
        actual.as_table_mut().unwrap().remove("rpc_urls");
        assert_eq!(actual, saved);
        assert_eq!(
            startup_config(
                Some(&after),
                &initial,
                "destination",
                &destination,
                &configured,
                &rpcs
            )
            .unwrap(),
            after
        );
        assert!(validate_extension(&initial, &after).is_err());
        assert!(validate_reload(&initial, &after).is_err());
    }

    #[test]
    fn restart_refresh_adds_destination_without_losing_source_and_refuses_missing_rpcs() {
        let (before, mut rpcs) = fixture();
        let destination = machine("ethereum", 4);
        let mut configured = BTreeMap::from([
            ("source".into(), machine("base", 1)),
            ("destination".into(), destination.clone()),
        ]);
        rpcs.insert(
            "base".into(),
            crate::settings::Endpoints::Many(vec!["http://127.0.0.1:9".into()]),
        );
        let after = startup_config(
            Some(&before),
            &before,
            "destination",
            &destination,
            &configured,
            &rpcs,
        )
        .unwrap();
        assert_eq!(parse(&after).unwrap().machines.len(), 2);
        assert_eq!(
            parse(&after).unwrap().rpc_urls["base"].list(),
            rpcs["base"].list()
        );
        configured.remove("destination");
        assert!(
            startup_config(
                Some(&before),
                &before,
                "destination",
                &destination,
                &configured,
                &rpcs
            )
            .is_err()
        );
        configured.insert("destination".into(), destination.clone());
        rpcs.remove("base");
        assert!(
            startup_config(
                Some(&before),
                &before,
                "destination",
                &destination,
                &configured,
                &rpcs
            )
            .is_err()
        );
        for endpoint in [
            crate::settings::Endpoints::Many(vec![]),
            crate::settings::Endpoints::One(" ".into()),
        ] {
            rpcs.insert("base".into(), endpoint);
            assert!(
                startup_config(
                    Some(&before),
                    &before,
                    "destination",
                    &destination,
                    &configured,
                    &rpcs
                )
                .is_err()
            );
        }
    }

    #[test]
    fn startup_save_refuses_changed_missing_created_or_symlink_preimages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watchdog.toml");
        let (before, rpcs) = fixture();
        let after = with_scope(&before, "destination", &machine("ethereum", 4), &rpcs).unwrap();
        assert!(save_startup(&path, Some(&before), &after).is_err());
        save_startup(&path, None, &before).unwrap();
        assert!(save_startup(&path, None, &after).is_err());
        assert!(save_startup(&path, Some(&after), &after).is_err());
        assert_eq!(read(&path).unwrap(), before);
        save_startup(&path, Some(&before), &after).unwrap();
        assert_eq!(read(&path).unwrap(), after);
        #[cfg(unix)]
        {
            let link = dir.path().join("linked.toml");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(save_startup(&link, Some(&after), &before).is_err());
            assert!(save_startup(&link, None, &before).is_err());
            assert_eq!(read(&path).unwrap(), after);
        }
    }

    #[test]
    fn restart_refuses_unknown_config_and_changed_guardian_runtime() {
        let (before, rpcs) = fixture();
        let source = machine("base", 1);
        let configured = BTreeMap::from([("source".into(), source.clone())]);
        for prefix in [
            "unknown_setting = true\n",
            "[unknown_section]\nflag = true\n",
        ] {
            let unknown = [prefix.as_bytes(), before.as_slice()].concat();
            assert!(
                startup_config(
                    Some(&unknown),
                    &before,
                    "source",
                    &source,
                    &configured,
                    &rpcs
                )
                .is_err()
            );
        }
        let mut initial: toml::Value =
            toml::from_str(std::str::from_utf8(&before).unwrap()).unwrap();
        initial.as_table_mut().unwrap().insert(
            "state_dir".into(),
            toml::Value::String("/different-state".into()),
        );
        assert!(
            startup_config(
                Some(&before),
                toml::to_string(&initial).unwrap().as_bytes(),
                "source",
                &source,
                &configured,
                &rpcs
            )
            .is_err()
        );
        initial.as_table_mut().unwrap().remove("state_dir");
        initial["guardian"]["path"] = toml::Value::String("/different-key".into());
        assert!(
            startup_config(
                Some(&before),
                toml::to_string(&initial).unwrap().as_bytes(),
                "source",
                &source,
                &configured,
                &rpcs
            )
            .is_err()
        );
    }

    #[test]
    fn startup_revalidates_all_current_scopes_guardians_and_ordered_rpcs() {
        let (before, mut rpcs) = fixture();
        rpcs.insert(
            "hyperevm".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:14".into()),
        );
        let guardian = Address::repeat_byte(9);
        let destination = machine("ethereum", 4);
        let extended = with_scope(&before, "destination", &destination, &rpcs).unwrap();
        let third = machine("hyperevm", 6);
        let extended = with_scope(&extended, "third", &third, &rpcs).unwrap();
        let mut doc: toml::Value = toml::from_str(std::str::from_utf8(&extended).unwrap()).unwrap();
        doc.as_table_mut().unwrap().insert(
            "state_dir".into(),
            toml::Value::String("/isolated-test/state".into()),
        );
        let prepared = toml::to_string(&doc).unwrap().into_bytes();
        let mut settings: crate::settings::Settings = serde_json::from_value(serde_json::json!({
            "rpc_urls":rpcs,"safes":{"source":machine("base",1),"destination":destination,"third":third}
        }))
        .unwrap();
        settings.state_dir = Some("/isolated-test/state".into());
        for m in settings.machines.values_mut() {
            m.guardian_address = Some(guardian);
        }
        assert!(validate_startup_settings(&prepared, &settings, guardian).is_ok());
        assert_eq!(parse(&prepared).unwrap().scopes(guardian).unwrap().len(), 3);
        let mut changed = settings.clone();
        changed.machines.get_mut("third").unwrap().safe = Address::repeat_byte(8);
        assert!(validate_startup_settings(&prepared, &changed, guardian).is_err());
        let mut changed = settings.clone();
        changed.machines.get_mut("source").unwrap().guardian_address =
            Some(Address::repeat_byte(8));
        assert!(validate_startup_settings(&prepared, &changed, guardian).is_err());
        let mut changed = settings.clone();
        changed.machines.remove("source");
        assert!(validate_startup_settings(&prepared, &changed, guardian).is_err());
        let mut changed = settings.clone();
        changed.machines.get_mut("source").unwrap().module = Address::repeat_byte(8);
        assert!(validate_startup_settings(&prepared, &changed, guardian).is_err());
        let mut changed = settings.clone();
        changed.rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:5".into()),
        );
        assert!(validate_startup_settings(&prepared, &changed, guardian).is_err());
        let mut changed = settings.clone();
        changed.state_dir = Some("/isolated-test/different".into());
        assert!(validate_startup_settings(&prepared, &changed, guardian).is_err());
        assert!(validate_startup_settings(&prepared, &settings, Address::repeat_byte(8)).is_err());
    }
    #[test]
    fn extension_retry_waits_for_same_process_digest_without_rewriting() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let path = crate::watchdog_runtime::directory(state).join("watchdog.toml");
        let (before, rpcs) = fixture();
        save(&path, &before).unwrap();
        let guardian = Address::repeat_byte(9);
        let scopes = parse(&before).unwrap().scopes(guardian).unwrap();
        crate::watchdog_runtime::record(
            state,
            &crate::watchdog_runtime::digest(&before),
            scopes,
            None,
        )
        .unwrap();
        let cycle = crate::watchdog_runtime::load(state).unwrap();
        let dest = machine("ethereum", 4);
        let old = crate::watchdog_runtime::Cycle {
            scope_reload_version: None,
            ..cycle.clone()
        };
        assert!(extend(state, "destination", &dest, guardian, &rpcs, &old).is_err());
        assert_eq!(read(&path).unwrap(), before);
        assert!(
            extend(
                state,
                "destination",
                &dest,
                Address::repeat_byte(8),
                &rpcs,
                &cycle
            )
            .is_err()
        );
        assert_eq!(read(&path).unwrap(), before);
        let digest = extend(state, "destination", &dest, guardian, &rpcs, &cycle).unwrap();
        let after = read(&path).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_ne!(digest, cycle.config_digest);
        assert_eq!(
            extend(state, "destination", &dest, guardian, &rpcs, &cycle).unwrap(),
            digest
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
        assert!(
            extend(
                state,
                "another",
                &machine("ethereum", 7),
                guardian,
                &rpcs,
                &cycle
            )
            .is_err()
        );
        assert_eq!(read(&path).unwrap(), after);
        // Persisted config alone never claims a destination cycle.
        let desired_scope = parse(&after)
            .unwrap()
            .scopes(guardian)
            .unwrap()
            .into_iter()
            .find(|s| s.chain_id == 1)
            .unwrap();
        assert!(!cycle.matches(&desired_scope, chrono::Utc::now().timestamp()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn config_symlinks_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (before, _) = fixture();
        let target = dir.path().join("target");
        save(&target, &before).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read(&link).is_err());
        assert_eq!(read(&target).unwrap(), before);
    }
}
