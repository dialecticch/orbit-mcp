//! Configures a Safe into Orbit's config: the non-interactive core shared by the `configure_safe`
//! tool, the console's Addresses form and `orbit-mcp onboard`.
//!
//! 1. PROBE: is there a Safe-shaped contract at that address on each chain? Unreachable is not
//!    "no contract"; code that does not answer `getThreshold()` is not a Safe.
//! 2. IDENTIFY: enumerate the Safe's enabled modules and adopt the one that answers the makinaX
//!    interface, only when exactly one does. A supplied module is verified the same way
//!    (reachable and wrong: not written; unreachable: written unverified and said so).
//! 3. WRITE: a missing config gets the starter template with the real values; an existing config
//!    gets a `[safes.<chain>-safe]` block appended after a timestamped backup. Orbit then hot-reloads.
//!
//! Nothing here touches chain state or a secret: it writes the user's own config file on their call.

use alloy::primitives::Address;
use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use serde::Serialize;

/// The candidate chains probed without asking: the starter template's `[rpc_urls]` set; any other
/// chain enters when the caller names it with an RPC URL.
pub const BUILTIN_CHAINS: [&str; 2] = ["mainnet", "base"];

pub fn builtin_rpc(chain: &str) -> Option<&'static str> {
    crate::kit_chain::public_rpc_for(chain)
}

/// What probing one chain for the Safe concluded. Could-not-check never reads as checked-and-absent,
/// and `Safe` means the contract answered `getThreshold()`, not merely that code exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// Code exists AND it answers `getThreshold()` — a Safe-shaped contract.
    Safe,
    /// Code exists but does not answer like a Safe. Selectable (the user
    /// may know better), never the default.
    ContractNotSafe,
    NoContract,
    Unreachable(String),
}

impl ProbeOutcome {
    pub fn describe(&self) -> String {
        match self {
            ProbeOutcome::Safe => "FOUND (answers getThreshold — Safe-shaped)".into(),
            ProbeOutcome::ContractNotSafe => {
 "a contract exists at that address, but it does not answer getThreshold() — probably not a Safe"
                    .into()
            }
            ProbeOutcome::NoContract => "no contract at that address".into(),
            ProbeOutcome::Unreachable(e) => format!("could not check ({e})"),
        }
    }

    /// A machine-readable tag beside the sentence.
    pub fn kind(&self) -> &'static str {
        match self {
            ProbeOutcome::Safe => "safe",
            ProbeOutcome::ContractNotSafe => "contract_not_safe",
            ProbeOutcome::NoContract => "no_contract",
            ProbeOutcome::Unreachable(_) => "unreachable",
        }
    }
}

alloy::sol! {
    #[sol(rpc)]
    interface ISafeThreshold {
        function getThreshold() external view returns (uint256);
    }
}

/// Offline configuration stays available; a positively identified wrong chain is refused.
pub async fn verify_observed_chain(rpc: &str, chain: &str) -> Result<(), String> {
    let Some(expected) = crate::chain::chain_id_for(chain) else {
        return Ok(());
    };
    let Ok(url) = rpc.parse::<reqwest::Url>() else {
        return Ok(());
    };
    let provider = ProviderBuilder::new().connect_client(crate::chain::pacing::client(url));
    if let Ok(Ok(actual)) =
        tokio::time::timeout(std::time::Duration::from_secs(10), provider.get_chain_id()).await
    {
        crate::onboard::rpc_choice::validate_chain_answer(
            &serde_json::json!({"result": format!("0x{actual:x}")}),
            expected,
        )?;
    }
    Ok(())
}

pub async fn probe_chain(rpc: &str, safe: Address) -> ProbeOutcome {
    let url = match rpc.parse::<reqwest::Url>() {
        Ok(u) => u,
        Err(e) => return ProbeOutcome::Unreachable(e.to_string()),
    };
    let provider = ProviderBuilder::new()
        .connect_client(crate::chain::pacing::client(url))
        .erased();
    match provider.get_code_at(safe).await {
        Ok(code) if code.is_empty() => ProbeOutcome::NoContract,
        Ok(_) => {
            // Code exists; a call that reverts or answers something else is a shape verdict.
            match ISafeThreshold::new(safe, &provider)
                .getThreshold()
                .call()
                .await
            {
                Ok(_) => ProbeOutcome::Safe,
                // A busy or dropped connection says nothing about the contract.
                Err(alloy::contract::Error::TransportError(e))
                    if !crate::onboard::reference_rpc::is_revert_error(&e) =>
                {
                    ProbeOutcome::Unreachable(e.to_string())
                }
                Err(_) => ProbeOutcome::ContractNotSafe,
            }
        }
        Err(e) => ProbeOutcome::Unreachable(e.to_string()),
    }
}

/// How the module for one chain was decided; every case is named.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModuleSource {
    /// Enumeration found exactly ONE enabled module answering the makinaX
    /// interface, and it was adopted.
    Enumerated,
    /// The caller supplied it and the chain verified it (interface answered).
    SuppliedVerified,
    /// The caller supplied it, the chain could not be reached to verify it —
    /// written UNVERIFIED, said so.
    SuppliedUnverified,
    /// Nothing adopted: enumeration found zero or several, or the supplied
    /// address failed verification on a reachable chain. The lines say which.
    None,
}

/// Whether Orbit's module is enabled on the Safe, as far as the reads say.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OnSafe {
    /// The adopted module is in the Safe's own list of enabled modules.
    Enabled,
    /// More than one module there could be it, and the caller named none.
    Several,
    /// The Safe's list was read, and it isn't in it.
    NotThere,
    /// A read got no answer, so nothing is known.
    NotRead,
}

/// The identification result for one chain: what was adopted (if anything),
/// how, and the enumeration/verification words VERBATIM (`lines`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModuleIdentification {
    /// Checksummed, when adopted.
    pub module: Option<String>,
    pub deploy_block: Option<u64>,
    pub source: ModuleSource,
    pub on_safe: OnSafe,
    /// The enumeration verdict, each candidate with what matched, and — for a
    /// supplied address — the verification verdict. In the words the
    /// discovery code uses; nothing paraphrased.
    pub lines: Vec<String>,
}

/// Non-interactive identification for ONE chain (the interview asks the same
/// questions between these steps; this adopts only what needs no question).
pub async fn identify_module(
    provider: &DynProvider,
    safe: Address,
    chain: &str,
    name: &str,
    supplied: Option<Address>,
) -> ModuleIdentification {
    let mut lines: Vec<String> = Vec::new();
    let outcome = crate::onboard::discover::discover(provider, safe, chain, name).await;
    let mut adopted: Option<(String, Option<u64>)> = None;
    let on_safe = match &outcome {
        Err(_) => OnSafe::NotRead,
        Ok(d) => match supplied {
            Some(m) => match d
                .candidates
                .iter()
                .find(|c| c.address == m.to_checksum(None))
            {
                Some(c) if c.verified => OnSafe::Enabled,
                Some(c) if c.unread => OnSafe::NotRead,
                _ => OnSafe::NotThere,
            },
            None => match d.candidates.iter().filter(|c| c.verified).count() {
                1 => OnSafe::Enabled,
                0 if d.candidates.iter().any(|c| c.unread) => OnSafe::NotRead,
                0 => OnSafe::NotThere,
                _ => OnSafe::Several,
            },
        },
    };
    match &outcome {
        Ok(d) => {
            lines.push(d.verdict.clone());
            let verified: Vec<_> = d.candidates.iter().filter(|c| c.verified).collect();
            for c in &d.candidates {
                lines.push(format!(
                    "slot {} {}: {} — matched [{}]{}",
                    c.slot,
                    c.address,
                    if c.verified {
                        "answers the makinaX interface"
                    } else {
                        "does NOT answer the makinaX interface"
                    },
                    c.matched.join(", "),
                    if c.did_not_match.is_empty() {
                        String::new()
                    } else {
                        format!(" — no match [{}]", c.did_not_match.join(", "))
                    }
                ));
            }
            if verified.len() == 1 && supplied.is_none() {
                adopted = Some((verified[0].address.clone(), d.proposed_deploy_block));
            } else if verified.len() > 1 && supplied.is_none() {
                lines.push(format!(
                    "{} enabled modules answer the makinaX interface — supply `module` to name \
                     the one this safe should use",
                    verified.len()
                ));
            }
        }
        Err(e) => lines.push(format!("enumeration could not run now ({e})")),
    }
    if let Some((m, b)) = adopted {
        return ModuleIdentification {
            module: Some(m),
            deploy_block: b,
            source: ModuleSource::Enumerated,
            on_safe,
            lines,
        };
    }
    let Some(m) = supplied else {
        return ModuleIdentification {
            module: None,
            deploy_block: None,
            source: ModuleSource::None,
            on_safe,
            lines,
        };
    };
    // A supplied address: an unreachable chain keeps it, marked unverified; a reachable chain
    // that says no-code or wrong interface does not get it written.
    match provider.get_code_at(m).await {
        Err(e) => {
            lines.push(format!(
                "could not reach the chain to verify {} ({e}) — written UNVERIFIED; `orbit-mcp \
                 discover-module --module` re-checks it later",
                m.to_checksum(None)
            ));
            ModuleIdentification {
                module: Some(m.to_checksum(None)),
                deploy_block: None,
                source: ModuleSource::SuppliedUnverified,
                on_safe,
                lines,
            }
        }
        Ok(code) if code.is_empty() => {
            lines.push(format!(
                "{} has NO CODE on {chain} — not written. Check the address and chain against \
                 your handoff",
                m.to_checksum(None)
            ));
            ModuleIdentification {
                module: None,
                deploy_block: None,
                source: ModuleSource::None,
                on_safe,
                lines,
            }
        }
        Ok(_) => {
            let v =
                crate::onboard::discover::verify_candidate(provider, safe, m, chain, name).await;
            lines.push(v.verdict.clone());
            if v.candidate.verified {
                ModuleIdentification {
                    module: Some(v.candidate.address.clone()),
                    deploy_block: None,
                    source: ModuleSource::SuppliedVerified,
                    on_safe,
                    lines,
                }
            } else {
                for line in &v.candidate.did_not_match {
                    lines.push(format!("no match: {line}"));
                }
                lines.push("not written".into());
                ModuleIdentification {
                    module: None,
                    deploy_block: None,
                    source: ModuleSource::None,
                    on_safe,
                    lines,
                }
            }
        }
    }
}

/// The spelling `configure_safe` writes for a network it was handed: the canonical key for a
/// network Orbit knows (`BASE` and `Base` are `base`, `ethereum` is `mainnet`), so an alias cannot
/// start a second family of block names beside the owner's `<chain>-safe`. A config that already
/// spells the network the given way (an `[rpc_urls]` key or a Safe's `chain`) keeps its spelling,
/// and a name Orbit does not know is left as given.
pub fn config_chain_name(raw: &str, settings: &crate::settings::Settings) -> String {
    if crate::chain::chain_id_for(raw).is_none() {
        return raw.to_string();
    }
    let canonical = crate::kit_chain::canonicalize(raw);
    if canonical == raw
        || settings.rpc_urls.contains_key(raw)
        || settings.machines.values().any(|m| m.chain == raw)
    {
        return raw.to_string();
    }
    canonical
}

/// The name a chain's `[safes.*]` block gets: `<chain>-safe` (the convention
/// the interview uses), or `<chain>-safe-<last4>` when
/// that name is already taken by ANOTHER safe on the same chain.
pub fn machine_name_for(chain: &str, safe: &str, taken: &[String]) -> String {
    let base = format!("{chain}-safe");
    if !taken.iter().any(|t| t == &base) {
        return base;
    }
    let tail = &safe[safe.len().saturating_sub(4)..];
    format!("{base}-{}", tail.to_lowercase())
}

/// What the config write did.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ConfigWrite {
    pub path: String,
    /// `true` = the file did not exist and the starter template was written
    /// with the real values; `false` = blocks were appended to the existing
    /// file (`backup` names the copy taken first).
    pub created: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// The `[safes.<name>]` blocks now present for this safe, in order.
    pub machines: Vec<String>,
}

/// One block to append: the resolved chain, its name, and what identification
/// concluded.
pub struct SafeBlock {
    pub name: String,
    pub chain: String,
    /// Only for a chain with no built-in endpoint — written under
    /// `[rpc_urls]`.
    pub rpc: Option<String>,
    /// Checksummed, when adopted; otherwise the placeholder is written with
    /// the same comment the interview writes.
    pub module: Option<String>,
    pub deploy_block: Option<u64>,
}

/// Take the default from the Safe `name`. Everything else in the file stays, comments included.
pub fn clear_default(path: &std::path::Path, name: &str) -> std::io::Result<()> {
    use std::io::Write;
    let raw = std::fs::read_to_string(path)?;
    let mut out = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| std::io::Error::other("Existing Safe configuration is invalid"))?;
    out.get_mut("safes")
        .and_then(|safes| safes.get_mut(name))
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| std::io::Error::other("Safe table is missing"))?
        .remove("default_context");
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Configuration has no parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    staged.write_all(out.to_string().as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Appends `[safes.<name>]` blocks (and any `[rpc_urls]` line a custom chain needs) to an existing
/// config, timestamped backup first, nothing else touched. A missing file gets the starter template
/// instead (`write_bootstrap_config`).
///
/// `set_default_context`: true when no configured machine carries `default_context` yet; the first
/// appended block gets it (exactly one across the file is enforced at load).
///
/// `placeholder`: the machine whose `safe` is still the zero-address placeholder `orbit-mcp init`
/// writes (`[safes.my-safe]`). When given, the first block replaces that section in place instead of
/// appending beside it.
pub fn write_safe_blocks(
    path: &std::path::Path,
    safe: &str,
    blocks: &[SafeBlock],
    set_default_context: bool,
    placeholder: Option<&str>,
    now_unix: i64,
) -> std::io::Result<ConfigWrite> {
    let [first, rest @ ..] = blocks else {
        return Err(std::io::Error::other(
            "no chains selected — nothing to write",
        ));
    };
    if !path.exists() {
        let chains: Vec<crate::host_ops::BootstrapChain> = blocks
            .iter()
            .map(|b| crate::host_ops::BootstrapChain {
                chain: b.chain.clone(),
                rpc: b.rpc.clone(),
                module: b.module.clone(),
                deploy_block: b.deploy_block,
            })
            .collect();
        let v = crate::host_ops::BootstrapValues {
            safe,
            chains: &chains,
        };
        let p = crate::host_ops::write_bootstrap_config(path, &v)?;
        return Ok(ConfigWrite {
            path: p.display().to_string(),
            created: true,
            backup: None,
            machines: blocks.iter().map(|b| format!("{}-safe", b.chain)).collect(),
        });
    }
    let raw = std::fs::read_to_string(path)?;
    let mut out = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| std::io::Error::other("Existing Safe configuration is invalid"))?;
    for b in blocks {
        if let Some(rpc) = &b.rpc {
            if out.get("rpc_urls").is_none() {
                out["rpc_urls"] = toml_edit::Item::Table(toml_edit::Table::new());
            }
            let table = out["rpc_urls"]
                .as_table_like_mut()
                .ok_or_else(|| std::io::Error::other("RPC configuration is not a table"))?;
            table.insert(&b.chain, toml_edit::value(rpc));
        }
    }
    let replaced_first = placeholder.is_some();
    if let Some(ph) = placeholder {
        out = replace_placeholder_section(&out.to_string(), ph, safe, first)?
            .parse()
            .map_err(|_| std::io::Error::other("Updated Safe configuration is invalid"))?;
    }
    if out.get("safes").is_none() {
        out["safes"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let safes = out["safes"]
        .as_table_like_mut()
        .ok_or_else(|| std::io::Error::other("Safe configuration is not a table"))?;
    for b in if replaced_first { rest } else { blocks } {
        if safes.contains_key(&b.name) {
            return Err(std::io::Error::other(
                "Safe name already exists; configuration was not changed",
            ));
        }
        let mut table = toml_edit::Table::new();
        table["chain"] = toml_edit::value(&b.chain);
        table["safe"] = toml_edit::value(safe);
        table["module"] = toml_edit::value(
            b.module
                .as_deref()
                .unwrap_or("0x0000000000000000000000000000000000000000"),
        );
        if let Some(d) = b.deploy_block {
            table["deploy_block"] =
                toml_edit::value(i64::try_from(d).map_err(std::io::Error::other)?);
        }
        if set_default_context && !replaced_first && std::ptr::eq(b, first) {
            table["default_context"] = toml_edit::value(true);
        }
        safes.insert(&b.name, toml_edit::Item::Table(table));
    }
    if set_default_context
        && replaced_first
        && let Some(table) = safes
            .get_mut(&first.name)
            .and_then(toml_edit::Item::as_table_like_mut)
    {
        table.insert("default_context", toml_edit::value(true));
    }
    let out = out.to_string();
    out.parse::<toml::Value>()
        .map_err(|_| std::io::Error::other("Updated Safe configuration is invalid"))?;
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Configuration has no parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    staged.write_all(out.as_bytes())?;
    staged.as_file().sync_all()?;
    if std::fs::read_to_string(path)? != raw {
        return Err(std::io::Error::other(
            "Configuration changed; retry with current settings",
        ));
    }
    let backup = path.with_extension(format!("toml.bak-{now_unix}"));
    std::fs::copy(path, &backup)?;
    staged.persist(path).map_err(|e| e.error)?;
    Ok(ConfigWrite {
        path: path.display().to_string(),
        created: false,
        backup: Some(backup.display().to_string()),
        machines: blocks.iter().map(|b| b.name.clone()).collect(),
    })
}

/// The name `orbit-mcp init` gives the block it writes before there is a Safe.
const STARTER_NAME: &str = "my-safe";

/// Take the block of the Safe `name` out of the config, only while the file is the one that was
/// loaded (`loaded_digest`) and the block names `safe`. Everything
/// else in the file stays as it is, with the same staged write and unique backup as
/// [`rewrite_module`]. `new_default` becomes the default. Orbit doesn't start without a `[safes.*]`
/// block, so the last one makes room for the empty one `orbit-mcp init` writes. Returns the backup
/// path.
pub fn remove_safe(
    path: &std::path::Path,
    name: &str,
    safe: alloy::primitives::Address,
    new_default: Option<&str>,
    loaded_digest: Option<&str>,
) -> std::io::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    let changed = || std::io::Error::other("Configuration changed; retry with current settings");
    if loaded_digest != Some(crate::settings::config_digest(raw.as_bytes()).as_str()) {
        return Err(changed());
    }
    let mut doc = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| std::io::Error::other("Existing Safe configuration is invalid"))?;
    let safes = doc
        .get_mut("safes")
        .and_then(|s| s.as_table_like_mut())
        .ok_or_else(changed)?;
    let entry = safes
        .get(name)
        .and_then(|m| m.as_table_like())
        .ok_or_else(changed)?;
    let text = |key: &str| entry.get(key).and_then(|v| v.as_str());
    if text("safe").and_then(|v| v.parse::<alloy::primitives::Address>().ok()) != Some(safe) {
        return Err(changed());
    }
    let chain = text("chain").ok_or_else(changed)?.to_string();
    safes.remove(name);
    if let Some(next) = new_default {
        safes
            .get_mut(next)
            .and_then(|m| m.as_table_like_mut())
            .ok_or_else(changed)?
            .insert("default_context", toml_edit::value(true));
    }
    if safes.is_empty() {
        let zero = alloy::primitives::Address::ZERO.to_string();
        let mut table = toml_edit::Table::new();
        table["chain"] = toml_edit::value(chain);
        table["safe"] = toml_edit::value(&zero);
        table["module"] = toml_edit::value(&zero);
        table["default_context"] = toml_edit::value(true);
        safes.insert(STARTER_NAME, toml_edit::Item::Table(table));
    }
    persist_edit(path, &raw, &doc.to_string())
}

/// Rewrites ONE machine's `module` from `old` to `new`, nothing else touched, with the same staged
/// write and timestamped backup as [`write_safe_blocks`]. Refuses when the file no longer says
/// `old` there. Returns the backup path.
pub fn rewrite_module(
    path: &std::path::Path,
    machine: &str,
    old: alloy::primitives::Address,
    new: alloy::primitives::Address,
) -> std::io::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    let mut doc = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| std::io::Error::other("Existing Safe configuration is invalid"))?;
    let entry = doc
        .get_mut("safes")
        .and_then(|s| s.as_table_like_mut())
        .and_then(|s| s.get_mut(machine))
        .and_then(|m| m.as_table_like_mut())
        .ok_or_else(|| std::io::Error::other("This Safe is not in the configuration"))?;
    let current = entry
        .get("module")
        .and_then(|v| v.as_str())
        .and_then(|v| v.parse::<alloy::primitives::Address>().ok());
    if current != Some(old) {
        return Err(std::io::Error::other(
            "Configuration changed; retry with current settings",
        ));
    }
    entry.insert("module", toml_edit::value(new.to_checksum(None)));
    persist_edit(path, &raw, &doc.to_string())
}

/// DIA-3421: set or clear `[safes.<machine>].guardian_address`, nothing else touched, with the same
/// staged write and unique backup as [`rewrite_module`]. `expected` is the declared address the
/// caller read (`None`: none declared); the write refuses when the file says otherwise, so a change
/// made in between is never overwritten. `new = None` removes the declaration (the guardian on this
/// computer). Returns the backup path.
pub fn set_guardian_address(
    path: &std::path::Path,
    machine: &str,
    expected: Option<alloy::primitives::Address>,
    new: Option<alloy::primitives::Address>,
) -> std::io::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    let mut doc = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| std::io::Error::other("Existing Safe configuration is invalid"))?;
    let entry = doc
        .get_mut("safes")
        .and_then(|s| s.as_table_like_mut())
        .and_then(|s| s.get_mut(machine))
        .and_then(|m| m.as_table_like_mut())
        .ok_or_else(|| std::io::Error::other("This Safe is not in the configuration"))?;
    let current = match entry.get("guardian_address") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .and_then(|v| v.parse::<alloy::primitives::Address>().ok())
                .ok_or_else(|| {
                    std::io::Error::other("Configuration changed; retry with current settings")
                })?,
        ),
    }
    .filter(|a| !a.is_zero());
    if current != expected.filter(|a| !a.is_zero()) {
        return Err(std::io::Error::other(
            "Configuration changed; retry with current settings",
        ));
    }
    match new {
        Some(address) => {
            entry.insert(
                "guardian_address",
                toml_edit::value(address.to_checksum(None)),
            );
        }
        None => {
            entry.remove("guardian_address");
        }
    }
    persist_edit(path, &raw, &doc.to_string())
}

/// Write `out` over `path` (still holding `raw`) through a staged file, after a unique backup of
/// `raw`. Refuses when `out` is not valid TOML or the file changed since it was read.
fn persist_edit(path: &std::path::Path, raw: &str, out: &str) -> std::io::Result<String> {
    out.parse::<toml::Value>()
        .map_err(|_| std::io::Error::other("Updated Safe configuration is invalid"))?;
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Configuration has no parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    staged.write_all(out.as_bytes())?;
    staged.as_file().sync_all()?;
    if std::fs::read_to_string(path)? != raw {
        return Err(std::io::Error::other(
            "Configuration changed; retry with current settings",
        ));
    }
    // Unique per write (nanoseconds and pid) and never overwritten.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let backup = path.with_extension(format!(
        "toml.bak-{}-{:09}-{}",
        now.as_secs(),
        now.subsec_nanos(),
        std::process::id()
    ));
    let mut copy = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&backup)?;
    copy.set_permissions(std::fs::metadata(path)?.permissions())?;
    copy.write_all(raw.as_bytes())?;
    copy.sync_all()?;
    staged.persist(path).map_err(|e| e.error)?;
    Ok(backup.display().to_string())
}

/// Rewrites the `[safes.<placeholder>]` section's header, `chain`, `safe` and `module` lines to the
/// first block's values, preserving unrelated values, comments and `default_context`. Refuses when
/// the section or one of the three lines is not found, never half-substituting.
fn replace_placeholder_section(
    raw: &str,
    placeholder: &str,
    safe: &str,
    first: &SafeBlock,
) -> std::io::Result<String> {
    let mut doc = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| std::io::Error::other("Existing Safe configuration is invalid"))?;
    let safes = doc
        .get_mut("safes")
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| std::io::Error::other("Safe table is missing"))?;
    if placeholder != first.name && safes.contains_key(&first.name) {
        return Err(std::io::Error::other(
            "Destination Safe name already exists",
        ));
    }
    let item = safes
        .get_mut(placeholder)
        .ok_or_else(|| std::io::Error::other("Placeholder Safe is missing"))?;
    let table = item
        .as_table_like_mut()
        .ok_or_else(|| std::io::Error::other("Placeholder Safe is not a table"))?;
    for key in ["chain", "safe", "module"] {
        if table.get(key).and_then(toml_edit::Item::as_str).is_none() {
            return Err(std::io::Error::other(
                "Placeholder Safe fields are missing or invalid",
            ));
        }
    }
    for (key, value) in [
        ("chain", Some(first.chain.as_str())),
        ("safe", Some(safe)),
        ("module", first.module.as_deref()),
    ] {
        if let Some(value) = value {
            let old = table.get_mut(key).unwrap().as_value_mut().unwrap();
            let decor = old.decor().clone();
            *old = toml_edit::Value::from(value);
            *old.decor_mut() = decor;
        }
    }
    table.remove("deploy_block");
    if let Some(d) = first.deploy_block {
        table.insert(
            "deploy_block",
            toml_edit::value(i64::try_from(d).map_err(std::io::Error::other)?),
        );
    }
    if placeholder != first.name {
        let item = safes.remove(placeholder).unwrap();
        safes.insert(&first.name, item);
    }
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_names_follow_the_interview_convention_and_dodge_a_taken_name() {
        let safe = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
        assert_eq!(machine_name_for("base", safe, &[]), "base-safe");
        assert_eq!(
            machine_name_for("base", safe, &["base-safe".into()]),
            "base-safe-2266"
        );
    }

    #[test]
    fn probe_outcomes_have_distinct_honest_words() {
        let all = [
            ProbeOutcome::Safe,
            ProbeOutcome::ContractNotSafe,
            ProbeOutcome::NoContract,
            ProbeOutcome::Unreachable("boom".into()),
        ];
        let words: std::collections::BTreeSet<String> =
            all.iter().map(ProbeOutcome::describe).collect();
        assert_eq!(words.len(), 4);
        assert!(
            ProbeOutcome::Unreachable("boom".into())
                .describe()
                .contains("could not check")
        );
        assert!(
            !ProbeOutcome::Unreachable("boom".into())
                .describe()
                .contains("no contract")
        );
    }

    /// A missing config gets the starter template with the real values; an existing one gets blocks
    /// appended after a backup, everything else byte-identical, and the result loads.
    #[test]
    fn appends_blocks_to_an_existing_config_and_the_result_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let safe = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
        // 1. blank host → starter with values.
        let w = write_safe_blocks(
            &path,
            safe,
            &[SafeBlock {
                name: "base-safe".into(),
                chain: "base".into(),
                rpc: None,
                module: Some("0x000000000000000000000000000000000000dEaD".into()),
                deploy_block: Some(42),
            }],
            true,
            None,
            1_700_000_000,
        )
        .unwrap();
        assert!(w.created);
        assert_eq!(w.machines, vec!["base-safe"]);
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(before.contains(&format!("safe = \"{safe}\"")));
        assert!(before.contains("[safes.base-safe]"));

        // 2. running host → append mainnet (built-in rpc) + a custom chain.
        let w = write_safe_blocks(
            &path,
            safe,
            &[
                SafeBlock {
                    name: "mainnet-safe".into(),
                    chain: "mainnet".into(),
                    rpc: None,
                    module: None,
                    deploy_block: None,
                },
                SafeBlock {
                    name: "arbitrum-safe".into(),
                    chain: "arbitrum".into(),
                    rpc: Some("https://arb.example".into()),
                    module: None,
                    deploy_block: None,
                },
            ],
            false,
            None,
            1_700_000_100,
        )
        .unwrap();
        assert!(!w.created);
        assert_eq!(w.machines, vec!["mainnet-safe", "arbitrum-safe"]);
        let backup = std::path::PathBuf::from(w.backup.as_ref().unwrap());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), before);
        let after = std::fs::read_to_string(&path).unwrap();
        // Everything that was there is still there, in order (an ordered subsequence, since the
        // custom rpc line is inserted under [rpc_urls]).
        let mut after_lines = after.lines();
        for l in before.lines() {
            assert!(after_lines.any(|x| x == l), "line lost or reordered: {l:?}");
        }
        assert!(after.contains("[safes.mainnet-safe]"));
        assert!(after.contains("[safes.arbitrum-safe]"));
        assert!(after.contains("arbitrum = \"https://arb.example\""));
        assert_eq!(
            after.lines().filter(|l| l.trim() == "[rpc_urls]").count(),
            1,
            "{after}"
        );
        // No second default_context.
        assert_eq!(after.matches("default_context = true").count(), 1);
        // And it LOADS as a config with three machines on the same safe.
        let Some(s) = crate::settings::load_unless_fixtures_refuse(&path) else {
            return;
        };
        assert_eq!(s.machines.len(), 3);
        for m in s.machines.values() {
            assert_eq!(m.safe.to_checksum(None), safe);
        }
        assert_eq!(
            s.rpc_urls.get("arbitrum").map(|e| e.list()),
            Some(vec!["https://arb.example".to_string()])
        );
    }

    /// The first block replaces the zero-address placeholder section in place (header, chain, safe,
    /// module), keeping its `default_context` and every comment.
    #[test]
    fn replaces_the_init_placeholder_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, crate::host_ops::starter_config()).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(before.contains("[safes.my-safe]"));
        let safe = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
        let w = write_safe_blocks(
            &path,
            safe,
            &[SafeBlock {
                name: "mainnet-safe".into(),
                chain: "mainnet".into(),
                rpc: None,
                module: Some("0x000000000000000000000000000000000000dEaD".into()),
                deploy_block: Some(7),
            }],
            false,
            Some("my-safe"),
            1_700_000_200,
        )
        .unwrap();
        assert_eq!(w.machines, vec!["mainnet-safe"]);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains("[safes.my-safe]"), "{after}");
        assert!(after.contains("[safes.mainnet-safe]"));
        assert!(after.contains(&format!("safe = \"{safe}\"")));
        assert!(after.contains("chain = \"mainnet\""));
        assert!(after.contains("module = \"0x000000000000000000000000000000000000dEaD\""));
        assert!(after.contains("deploy_block = 7"));
        assert!(!after.contains("safe = \"0x0000000000000000000000000000000000000000\""));
        assert_eq!(after.matches("default_context = true").count(), 1);
        assert_eq!(after.lines().count(), before.lines().count() + 1); // + deploy_block
        let s = crate::settings::Settings::load_from(&path).expect("loads");
        assert_eq!(s.machines.len(), 1);
        assert!(s.machines["mainnet-safe"].default_context);
    }

    /// Only the wallet's own block goes; the rest of the file is byte for byte what it was.
    #[test]
    fn a_removed_safe_leaves_everything_else_as_it_was() {
        let guest = alloy::primitives::Address::repeat_byte(0x6e);
        let head = "# mine\n[rpc_urls]\nbase   = \"http://127.0.0.1:1\" # slow\n\n[safes.north] # my own\nchain = \"base\"\nsafe = \"0xA1a1a1a1A1A1A1A1A1a1a1a1a1a1A1A1a1A1a1a1\"\nmodule = '0x00000000000000000000000000000000000000a0'\n";
        let block = format!(
            "\n[safes.guest]\nchain = \"base\"\nsafe = \"{guest}\"\nmodule = \"0x00000000000000000000000000000000000000a1\"\n\n[safes.guest.swappers]\nx = 1\n"
        );
        let tail = "\n# last\n[owner]\nport = 0 # any\n# end\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let raw = format!("{head}{block}{tail}");
        std::fs::write(&path, &raw).unwrap();
        let digest = crate::settings::config_digest(raw.as_bytes());
        let loaded = Some(digest.as_str());
        // A file that isn't the loaded one, another address, or a name that isn't there: nothing is written.
        for (name, safe) in [("guest", alloy::primitives::Address::ZERO), ("no", guest)] {
            assert!(remove_safe(&path, name, safe, None, loaded).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        }
        assert!(remove_safe(&path, "guest", guest, None, Some("other")).is_err());
        assert!(remove_safe(&path, "guest", guest, None, None).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        let backup = remove_safe(&path, "guest", guest, None, loaded).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{head}{tail}")
        );
        assert_eq!(std::fs::read_to_string(backup).unwrap(), raw);
        // The default moves when asked to.
        std::fs::write(&path, &raw).unwrap();
        remove_safe(&path, "guest", guest, Some("north"), loaded).unwrap();
        let s = std::fs::read_to_string(&path).unwrap();
        assert!(s.contains("default_context = true"), "{s}");
    }

    #[test]
    fn quoted_placeholder_preserves_comments_and_refuses_name_collision() {
        let raw = "# preserved\n[safes.\"my-safe\"] # owner selection\nchain = \"base\"\nsafe = \"0x0\" # address\nmodule = \"0x0\"\ndefault_context = true\n[safes.other]\nchain = \"mainnet\"\nsafe = \"0x9\"\nmodule = \"0x8\"\n";
        let mut block = SafeBlock {
            name: "base-safe".into(),
            chain: "base".into(),
            rpc: None,
            module: Some("0x1".into()),
            deploy_block: Some(42),
        };
        let result = replace_placeholder_section(raw, "my-safe", "0x2", &block).unwrap();
        let parsed: toml::Value = toml::from_str(&result).unwrap();
        assert_eq!(parsed["safes"]["base-safe"]["safe"].as_str(), Some("0x2"));
        assert_eq!(parsed["safes"]["other"]["safe"].as_str(), Some("0x9"));
        assert!(parsed["safes"].get("my-safe").is_none());
        for comment in ["# preserved", "# owner selection", "# address"] {
            assert!(result.contains(comment));
        }
        block.name = "other".into();
        assert!(replace_placeholder_section(raw, "my-safe", "0x2", &block).is_err());
    }

    #[test]
    fn placeholder_deploy_block_is_replaced_without_duplicate_toml() {
        let raw =
            "[safes.old]\nchain = \"base\"\nsafe = \"0x0\"\nmodule = \"0x0\"\ndeploy_block = 0\n";
        let block = SafeBlock {
            name: "new".into(),
            chain: "base".into(),
            rpc: None,
            module: Some("0x1".into()),
            deploy_block: Some(42),
        };
        let written = replace_placeholder_section(raw, "old", "0x2", &block).unwrap();
        let parsed: toml::Value = toml::from_str(&written).unwrap();
        assert_eq!(
            parsed["safes"]["new"]["deploy_block"].as_integer(),
            Some(42)
        );
    }
}

#[cfg(test)]
mod rewrite_module_tests {
    use super::rewrite_module;
    use alloy::primitives::Address;

    #[test]
    fn only_the_module_line_changes_and_a_stale_old_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        let old = Address::repeat_byte(0x11);
        let new = Address::repeat_byte(0x22);
        let body = format!(
            "# keep me\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n\n[safes.base-safe]\nchain = \"base\"\nsafe = \"0x00000000000000000000000000000000000A11CE\"\nmodule = \"{}\"\ndeploy_block = 7\n",
            old.to_checksum(None)
        );
        std::fs::write(&p, &body).unwrap();
        let backup = rewrite_module(&p, "base-safe", old, new).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), body);
        // A second rewrite at once keeps its own backup.
        let back = rewrite_module(&p, "base-safe", new, old).unwrap();
        assert_ne!(back, backup);
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), body);
        rewrite_module(&p, "base-safe", old, new).unwrap();
        let after = std::fs::read_to_string(&p).unwrap();
        assert_eq!(
            after,
            body.replace(&old.to_checksum(None), &new.to_checksum(None))
        );
        // The file no longer says `old`: refused, unchanged.
        assert!(rewrite_module(&p, "base-safe", old, new).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), after);
        assert!(rewrite_module(&p, "nope", new, old).is_err());
    }

    /// DIA-3421: the guardian line is set, replaced and removed in its own Safe only; a stale
    /// expectation refuses and changes nothing; every write keeps a backup.
    #[test]
    fn the_guardian_line_changes_in_its_own_safe_only() {
        use super::set_guardian_address;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        let body = "# keep me\n[safes.north]\nchain = \"base\"\nsafe = \"0x00000000000000000000000000000000000000a1\"\n\n[safes.south]\nchain = \"base\"\n";
        std::fs::write(&p, body).unwrap();
        let g = Address::repeat_byte(0x42);
        let read = || toml::from_str::<toml::Value>(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let backup = set_guardian_address(&p, "north", None, Some(g)).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), body);
        assert_eq!(
            read()["safes"]["north"]["guardian_address"]
                .as_str()
                .unwrap(),
            g.to_checksum(None)
        );
        assert!(read()["safes"]["south"].get("guardian_address").is_none());
        assert!(
            std::fs::read_to_string(&p)
                .unwrap()
                .starts_with("# keep me\n")
        );
        // Stale: the file declares `g`, the caller expected none.
        let before = std::fs::read_to_string(&p).unwrap();
        assert!(set_guardian_address(&p, "north", None, Some(Address::repeat_byte(7))).is_err());
        assert!(set_guardian_address(&p, "west", None, Some(g)).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before);
        // Back to this computer: the line goes, the rest stays.
        set_guardian_address(&p, "north", Some(g), None).unwrap();
        assert!(read()["safes"]["north"].get("guardian_address").is_none());
        assert_eq!(read()["safes"]["north"]["chain"].as_str().unwrap(), "base");
    }
}
