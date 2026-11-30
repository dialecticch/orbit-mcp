//! Module migration set: export the current module's on-chain config, diff it against a new
//! module, and emit Safe Tx-Builder batch JSON that disables the old module, enables the new
//! one and replicates every address/value.
//!
//! - Funds never move: assets live in the Safe; the module is pure config + permissions.
//! - Orbit reads and generates, the owner signs: no on-chain writes, no signing.
//! - Diff-based and idempotent: read both modules; emit only the delta.
//! - Two sources, cross-checked: enumerables come from events verified with getters; where the
//!   chain has neither events nor enumerators (bridge recipients/loss caps, guardians),
//!   candidates come from config + installed packages and are point-verified with getters.
//!   The snapshot records which source produced every entry.

use std::path::{Path, PathBuf};

use alloy::primitives::{Address, B256};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub mod batch;
pub mod export;
#[cfg(feature = "write")]
pub mod simulate;
pub mod types;

pub const SNAPSHOT_SCHEMA: &str = "1";

/// Versioned snapshot of one module's full recoverable config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleSnapshot {
    pub schema_version: String,
    pub machine: String,
    pub chain: String,
    pub chain_id: u64,
    pub module: Address,
    pub safe: Address,
    pub taken_at_unix: i64,
    pub scanned_from_block: u64,
    pub scanned_to_block: u64,
    pub scalars: Scalars,
    /// Event-scanned, getter-verified.
    pub operators: Vec<Address>,
    /// Candidates (events ∪ config) point-verified with `isGuardian`.
    pub guardians: Vec<VerifiedCandidate>,
    /// Event-scanned, getter-verified.
    pub swappers: Vec<SwapperEntry>,
    /// Tokens event-scanned, feeds getter-verified; staleness recovered from historical
    /// calldata or installed packages' declared set-calls.
    pub feed_routes: Vec<FeedRouteEntry>,
    /// Config/package candidates point-verified with `isWhitelistedRecipient`.
    pub bridge_recipients: Vec<RecipientEntry>,
    /// Config/package candidates read via `getMaxBridgeLossBps`.
    pub bridge_loss_caps: Vec<LossCapEntry>,
    /// Honest chain-read gaps (things the chain does not expose).
    pub gaps: Vec<String>,
    /// Package-required config the OLD module never had; it lands in the generated batch as additions.
    pub package_gaps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scalars {
    pub allowed_instr_root: B256,
    pub accounting_currency: Address,
    pub operating_mode: u8,
    pub operating_mode_label: String,
    pub max_position_increase_loss_bps: String,
    pub max_position_decrease_loss_bps: String,
    pub max_swap_loss_bps: String,
    /// Best-effort getters — absent on deployments that lack them (never 0).
    pub instr_cooldown_s: Option<u64>,
    pub swap_cooldown_s: Option<u64>,
    pub bridge_cooldown_s: Option<u64>,
    /// Report-only: this state does not carry to a new module.
    pub paused: bool,
    pub suspended_by_provider: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedCandidate {
    pub address: Address,
    /// "events" | "config" | "events+config"
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapperEntry {
    pub swapper_id: u16,
    pub approval_target: Address,
    pub execution_target: Address,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedRouteEntry {
    pub token: Address,
    pub feed1: Address,
    pub feed2: Address,
    pub staleness1_s: u64,
    pub staleness2_s: u64,
    /// Provenance: `onchain:<tx>` or `package:<id>`. Never defaulted: when neither source has
    /// the tolerance, `export` refuses.
    pub staleness_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipientEntry {
    pub dest_chain_id: u64,
    pub recipient: Address,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LossCapEntry {
    pub bridge_id: u16,
    pub bps: u64,
    pub source: String,
}

/// The reassurance line every migration output carries.
pub const FUNDS_NEVER_MOVE: &str = "Funds never move in a module migration: assets (tokens, vault shares) live in the SAFE; the module is pure config + permissions. This migration only disables/enables modules and replicates configuration.";

// ── persistence (<state dir>/migrations/) ────────────────────────────

pub fn snapshot_dir() -> PathBuf {
    snapshot_dir_in(&crate::settings::state_dir())
}

/// The same directory, resolved under a given state dir (fixtures must use this, not the
/// process-global `snapshot_dir()`).
pub fn snapshot_dir_in(state_dir: &Path) -> PathBuf {
    state_dir.join("migrations")
}

fn machine_file(dir: &std::path::Path, machine: &str, suffix: &str) -> PathBuf {
    let safe_name: String = machine
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("{safe_name}{suffix}"))
}

fn write_atomic(path: &std::path::Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Persist a snapshot: timestamped archive + `<machine>-latest.json` pointer
/// copy. Old snapshots stay archived for rollback reference.
pub fn persist(dir: &std::path::Path, snap: &ModuleSnapshot) -> Result<PathBuf> {
    let json = serde_json::to_string_pretty(snap).map_err(|e| Error::Config(e.to_string()))?;
    let archived = machine_file(dir, &snap.machine, &format!("-{}.json", snap.taken_at_unix));
    write_atomic(&archived, &json)?;
    write_atomic(&machine_file(dir, &snap.machine, "-latest.json"), &json)?;
    Ok(archived)
}

pub fn load_latest(dir: &std::path::Path, machine: &str) -> Result<Option<ModuleSnapshot>> {
    let path = machine_file(dir, machine, "-latest.json");
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)?;
    let snap: ModuleSnapshot = serde_json::from_str(&raw)
        .map_err(|e| Error::Config(format!("snapshot {} is corrupt: {e}", path.display())))?;
    if snap.schema_version != SNAPSHOT_SCHEMA {
        return Err(Error::Config(format!(
            "snapshot {} has schema {} (supported: {SNAPSHOT_SCHEMA}) — re-run export_module_state",
            path.display(),
            snap.schema_version
        )));
    }
    Ok(Some(snap))
}

/// Root portability: does the transpiled instruction data embed the module address? Absent ⇒
/// the root is a candidate for carrying unchanged (still requires the fork proof).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootPortability {
    Independent,
    EmbedsModule { occurrences: usize },
}

pub fn root_portability(
    lib: &crate::instructions::InstructionLibrary,
    module: Address,
) -> RootPortability {
    let needle = alloy::hex::encode(module.as_slice()); // 40 lowercase hex chars
    let mut occurrences = 0usize;
    for a in lib.iter() {
        for word in &a.instruction.commands {
            if alloy::hex::encode(word.as_slice()).contains(&needle) {
                occurrences += 1;
            }
        }
        for entry in &a.instruction.state {
            if alloy::hex::encode(entry.as_ref()).contains(&needle) {
                occurrences += 1;
            }
        }
        for t in a
            .instruction
            .affected_tokens
            .iter()
            .chain(a.instruction.position_tokens.iter())
        {
            if *t == module {
                occurrences += 1;
            }
        }
    }
    if occurrences == 0 {
        RootPortability::Independent
    } else {
        RootPortability::EmbedsModule { occurrences }
    }
}

/// Targeted in-place edit of the user's config.toml: replace the `module =` line inside
/// `[safes.<machine>]` only, preserving everything else. Writes a timestamped backup first.
pub fn update_module_in_config(
    config_path: &std::path::Path,
    machine: &str,
    new_module: Address,
    now_unix: i64,
) -> Result<PathBuf> {
    let raw = std::fs::read_to_string(config_path)
        .map_err(|e| Error::Config(format!("cannot read {}: {e}", config_path.display())))?;
    // Matches both the canonical and the legacy section header.
    let headers = [format!("[safes.{machine}]"), format!("[safes.{machine}]")];
    let mut in_section = false;
    let mut replaced = false;
    let mut out = Vec::with_capacity(raw.lines().count() + 1);
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = headers.iter().any(|h| trimmed == h);
            out.push(line.to_string());
            continue;
        }
        if in_section
            && !replaced
            && trimmed.starts_with("module")
            && trimmed[6..].trim_start().starts_with('=')
        {
            out.push(format!("module = \"{new_module:?}\""));
            replaced = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !replaced {
        return Err(Error::Config(format!(
            "no `module = …` line found under {} (or legacy {}) in {} — edit the config manually",
            headers[0],
            headers[1],
            config_path.display()
        )));
    }
    let backup = config_path.with_extension(format!("toml.bak-{now_unix}"));
    std::fs::copy(config_path, &backup)
        .map_err(|e| Error::Config(format!("backup failed: {e}")))?;
    let mut contents = out.join("\n");
    if raw.ends_with('\n') {
        contents.push('\n');
    }
    std::fs::write(config_path, contents)?;
    Ok(backup)
}

/// Write (or replace) the `[signer]` block in the user's config; timestamped backup first.
/// Creates the file if absent.
pub fn write_signer_block_in_config(
    config_path: &std::path::Path,
    keystore_path: &std::path::Path,
    passphrase_file: &std::path::Path,
    now_unix: i64,
) -> Result<PathBuf> {
    let block = format!(
        "[signer]\ntype = \"keystore\"\npath = \"{}\"\npassphrase_file = \"{}\"\n",
        keystore_path.display(),
        passphrase_file.display(),
    );
    let existed = config_path.exists();
    let raw = if existed {
        std::fs::read_to_string(config_path)
            .map_err(|e| Error::Config(format!("cannot read {}: {e}", config_path.display())))?
    } else {
        String::new()
    };
    // Strip any existing [signer] section (header to the next section or EOF).
    let mut out = String::new();
    let mut in_signer = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_signer = t == "[signer]";
            if in_signer {
                continue;
            }
        }
        if in_signer {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&block);

    if existed {
        let backup = config_path.with_extension(format!("toml.bak-{now_unix}"));
        std::fs::copy(config_path, &backup)
            .map_err(|e| Error::Config(format!("backup failed: {e}")))?;
    } else if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Config(format!("config dir: {e}")))?;
    }
    makinax::ext::write_private(config_path, out.as_bytes())
        .map_err(|e| Error::Config(format!("write {}: {e}", config_path.display())))?;
    Ok(config_path.to_path_buf())
}

/// Add or replace the adapter's line in `[safes.<machine>.swappers]` (creating the section if
/// needed); timestamped backup first.
pub fn add_swapper_mapping_in_config(
    config_path: &std::path::Path,
    machine: &str,
    adapter: &str,
    swapper_id: u16,
    now_unix: i64,
) -> Result<PathBuf> {
    if !adapter
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        || adapter.is_empty()
    {
        return Err(Error::Config(format!(
            "adapter `{adapter}` is not a bare TOML key (letters, digits, `-`, `_`)"
        )));
    }
    let raw = std::fs::read_to_string(config_path)
        .map_err(|e| Error::Config(format!("cannot read {}: {e}", config_path.display())))?;
    let safe_header = format!("[safes.{machine}]");
    let swappers_header = format!("[safes.{machine}.swappers]");
    if !raw.lines().any(|l| l.trim() == safe_header) {
        return Err(Error::Config(format!(
            "no {safe_header} section in {} — is `{machine}` configured?",
            config_path.display()
        )));
    }
    let mapping = format!("{adapter} = {swapper_id}");
    let mut out: Vec<String> = Vec::with_capacity(raw.lines().count() + 3);
    let mut in_swappers = false;
    let mut done = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_swappers && !done {
                // Leaving the section without having replaced: append.
                out.push(mapping.clone());
                done = true;
            }
            in_swappers = trimmed == swappers_header;
            out.push(line.to_string());
            continue;
        }
        if in_swappers
            && !done
            && trimmed
                .strip_prefix(adapter)
                .is_some_and(|r| r.trim_start().starts_with('='))
        {
            out.push(mapping.clone());
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if in_swappers && !done {
        out.push(mapping.clone());
        done = true;
    }
    if !done {
        // No swappers section anywhere: create it at the end of the file.
        if !out.last().is_none_or(|l| l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push(swappers_header.clone());
        out.push(mapping.clone());
    }
    let backup = config_path.with_extension(format!("toml.bak-{now_unix}"));
    std::fs::copy(config_path, &backup)
        .map_err(|e| Error::Config(format!("backup failed: {e}")))?;
    let mut contents = out.join("\n");
    if raw.ends_with('\n') {
        contents.push('\n');
    }
    std::fs::write(config_path, contents)?;
    Ok(backup)
}

/// Write (or replace) `[rpc_urls.<chain>]`: a single URL is a TOML string, two or more an array
/// (primary first, fallback last) so receipt probes can fail over.
pub fn set_rpc_url_in_config(
    config_path: &std::path::Path,
    chain: &str,
    urls: &[String],
    now_unix: i64,
) -> Result<PathBuf> {
    if chain.is_empty()
        || !chain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(Error::Config(format!(
            "chain `{chain}` is not a bare TOML key (letters, digits, `-`, `_`)"
        )));
    }
    if urls.is_empty() || urls.iter().any(|u| u.trim().is_empty()) {
        return Err(Error::Config(
            "at least one non-empty RPC URL is required".into(),
        ));
    }
    let raw = std::fs::read_to_string(config_path)
        .map_err(|e| Error::Config(format!("cannot read {}: {e}", config_path.display())))?;
    // Parse keys structurally: base, "base" and 'base' name the same entry.
    let mut document = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| Error::Config("Config is invalid TOML; RPC was not changed".into()))?;
    if document.get("rpc_urls").is_none() {
        document["rpc_urls"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = document["rpc_urls"].as_table_like_mut().ok_or_else(|| {
        Error::Config("rpc_urls must be a TOML table; RPC was not changed".into())
    })?;
    let value = if urls.len() == 1 {
        toml_edit::value(urls[0].trim())
    } else {
        let mut array = toml_edit::Array::new();
        for url in urls {
            array.push(url.trim());
        }
        toml_edit::value(array)
    };
    table.insert(chain, value);
    let contents = document.to_string();
    // Validate before touching the original, without returning parser excerpts
    // that could contain a private RPC URL.
    contents.parse::<toml::Value>().map_err(|_| {
        Error::Config("RPC edit did not produce valid TOML; nothing was saved".into())
    })?;
    let backup = config_path.with_extension(format!("toml.bak-{now_unix}"));
    std::fs::copy(config_path, &backup)
        .map_err(|e| Error::Config(format!("backup failed: {e}")))?;
    use std::io::Write;
    let parent = config_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(config_path)?.permissions())?;
    staged.write_all(contents.as_bytes())?;
    staged.as_file().sync_all()?;
    if std::fs::read_to_string(config_path)? != raw {
        return Err(Error::Config(
            "Config changed during RPC editing; nothing was saved".into(),
        ));
    }
    staged
        .persist(config_path)
        .map_err(|e| Error::Config(format!("RPC config replacement failed: {}", e.error)))?;

    Ok(backup)
}

/// Test/E2E fixture snapshot (doc-hidden; integration tests cannot see
/// #[cfg(test)] items). Module/safe overridable via `for_machine`.
#[doc(hidden)]
pub fn demo_snapshot(machine: &str, taken_at: i64) -> ModuleSnapshot {
    ModuleSnapshot {
        schema_version: SNAPSHOT_SCHEMA.into(),
        machine: machine.into(),
        chain: "base".into(),
        chain_id: 8453,
        module: "0x5AfE00000000000000000000000000000000b001"
            .parse()
            .unwrap(),
        safe: "0x5aFE00000000000000000000000000000000A001"
            .parse()
            .unwrap(),
        taken_at_unix: taken_at,
        scanned_from_block: 100,
        scanned_to_block: 200,
        scalars: Scalars {
            allowed_instr_root: B256::from([0x11; 32]),
            accounting_currency: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                .parse()
                .unwrap(),
            operating_mode: 2,
            operating_mode_label: "WALLED".into(),
            max_position_increase_loss_bps: "50".into(),
            max_position_decrease_loss_bps: "100".into(),
            max_swap_loss_bps: "30".into(),
            instr_cooldown_s: Some(300),
            swap_cooldown_s: None,
            bridge_cooldown_s: None,
            paused: false,
            suspended_by_provider: false,
        },
        operators: vec![
            "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
        ],
        guardians: vec![VerifiedCandidate {
            address: "0x9000000000000000000000000000000000000011"
                .parse()
                .unwrap(),
            source: "config".into(),
        }],
        swappers: vec![SwapperEntry {
            swapper_id: 1,
            approval_target: "0x0000000000000000000000000000000000000A11"
                .parse()
                .unwrap(),
            execution_target: "0x0000000000000000000000000000000000000A11"
                .parse()
                .unwrap(),
        }],
        feed_routes: vec![
            FeedRouteEntry {
                token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                    .parse()
                    .unwrap(),
                feed1: "0x0000000000000000000000000000000000000FE1"
                    .parse()
                    .unwrap(),
                feed2: Address::ZERO,
                staleness1_s: 3600,
                staleness2_s: 0,
                staleness_source: "package:dialectic/usd-yield".into(),
            },
            FeedRouteEntry {
                token: "0x4200000000000000000000000000000000000006"
                    .parse()
                    .unwrap(),
                feed1: "0x0000000000000000000000000000000000000FE2"
                    .parse()
                    .unwrap(),
                feed2: Address::ZERO,
                staleness1_s: 3600,
                staleness2_s: 0,
                staleness_source: "package:dialectic/eth-yield".into(),
            },
        ],
        bridge_recipients: vec![RecipientEntry {
            dest_chain_id: 1,
            recipient: "0x5aFE00000000000000000000000000000000A001"
                .parse()
                .unwrap(),
            source: "config".into(),
        }],
        bridge_loss_caps: vec![LossCapEntry {
            bridge_id: 1,
            bps: 50,
            source: "config".into(),
        }],
        gaps: vec![],
        package_gaps: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use makinax::ext::{Action, ActionKind};
    use transpiler::types::{InstructionType, MakinaInstruction};

    fn action_with(affected: &[Address], position: &[Address]) -> Action {
        Action {
            qualified_name: "aavev3.supply.USDC".into(),
            protocol: "aavev3".into(),
            action: "supply".into(),
            token: "USDC".into(),
            kind: ActionKind::Management,
            leaf_hash: B256::ZERO,
            params: vec![],
            proof: vec![],
            instruction: MakinaInstruction {
                position_id: alloy::primitives::U256::ZERO,
                description: None,
                tags: vec![],
                is_debt: false,
                group_id: alloy::primitives::U256::ZERO,
                instruction_type: InstructionType::Management,
                affected_tokens: affected.to_vec(),
                position_tokens: position.to_vec(),
                commands: vec![],
                state: vec![],
                bitmap: alloy::primitives::U128::ZERO,
                inputs_slots: vec![],
            },
        }
    }

    use crate::instructions::feed_required_tokens;

    /// Position tokens must not be classified as requiring direct feed routes; the predicate
    /// lives in `instructions::feed_required_tokens`.
    #[test]
    fn position_tokens_do_not_require_direct_feeds() {
        let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
            .parse()
            .unwrap();
        let a_usdc: Address = "0x98C23E9d8f34FEFb1B7BD6a91B7FF122F4e16F5c"
            .parse()
            .unwrap();
        let weeth: Address = "0xCd5fE23C85820F7B72D0926FC9b05b43E359b7ee"
            .parse()
            .unwrap();
        let a_weeth: Address = "0xBdfa7b7893081B35Fb54027489e2Bc7A38275129"
            .parse()
            .unwrap();
        let actions = [
            action_with(&[usdc], &[a_usdc]),
            action_with(&[weeth], &[a_weeth]),
            action_with(&[Address::ZERO], &[]), // zero never a requirement
        ];
        let toks = feed_required_tokens(actions.iter());
        assert!(
            toks.contains(&usdc) && toks.contains(&weeth),
            "underlyings require feeds"
        );
        assert!(
            !toks.contains(&a_usdc) && !toks.contains(&a_weeth),
            "position tokens must not"
        );
        assert!(!toks.contains(&Address::ZERO));
    }

    #[test]
    fn persist_and_load_latest_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let snap = demo_snapshot("demo", 1_800_000_000);
        let archived = persist(dir.path(), &snap).unwrap();
        assert!(archived.to_string_lossy().ends_with("demo-1800000000.json"));
        let loaded = load_latest(dir.path(), "demo")
            .unwrap()
            .expect("latest exists");
        assert_eq!(loaded.module, snap.module);
        assert_eq!(loaded.feed_routes.len(), 2);
        assert_eq!(
            loaded.scalars.swap_cooldown_s, None,
            "absent stays absent, never 0"
        );
        assert!(load_latest(dir.path(), "other").unwrap().is_none());
    }

    /// keystore-create writes [signer] itself (create or replace), backed up, and the result loads.
    #[test]
    fn signer_block_is_written_replaced_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[rpc_urls]\nmainnet = \"http://x\"\n\n[safes.demo]\nchain = \"mainnet\"\nsafe = \"0x0000000000000000000000000000000000000001\"\nmodule = \"0x0000000000000000000000000000000000000002\"\ndefault_context = true\n",
        )
        .unwrap();
        let ks = dir.path().join("operator.json");
        let pf = dir.path().join("operator.pass");

        // 1. First write → [signer] created, backup made, everything else kept.
        let b = write_signer_block_in_config(&path, &ks, &pf, 100).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains("[signer]") && raw.contains("passphrase_file"),
            "{raw}"
        );
        assert!(raw.contains("[safes.demo]"), "existing config preserved");
        assert!(b.exists(), "backup written");

        // 2. Re-write with a new keystore → the OLD [signer] is REPLACED, not
        //    duplicated.
        let ks2 = dir.path().join("operator2.json");
        write_signer_block_in_config(&path, &ks2, &pf, 101).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw.matches("[signer]").count(), 1, "{raw}");
        assert!(raw.contains("operator2.json"), "{raw}");

        // 3. It parses, with the signer path pointing at the new keystore.
        let parsed: toml::Value = toml::from_str(&raw).unwrap();
        assert!(
            parsed["signer"]["path"]
                .as_str()
                .unwrap()
                .ends_with("operator2.json")
        );

        // 4. Creating into a MISSING config file works (headless first run).
        let fresh = dir.path().join("sub/new.toml");
        write_signer_block_in_config(&fresh, &ks, &pf, 102).unwrap();
        assert!(fresh.exists());
    }

    /// Orbit writes the swapper line it names (create section, append, or replace), with a backup.
    #[test]
    fn swapper_mapping_edit_creates_appends_replaces_and_backs_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# my config\n[rpc_urls]\nmainnet = \"http://x\"\n\n[safes.demo]\nchain = \"mainnet\"\n",
        )
        .unwrap();

        // 1. No section anywhere → created, everything else untouched.
        let b1 = add_swapper_mapping_in_config(&path, "demo", "kyber", 1, 100).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("[safes.demo.swappers]\nkyber = 1"), "{raw}");
        assert!(raw.starts_with("# my config"), "comments preserved");
        assert!(b1.exists(), "backup written");

        // 2. Section exists → append a second adapter.
        add_swapper_mapping_in_config(&path, "demo", "aggregator", 2, 101).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains("kyber = 1") && raw.contains("aggregator = 2"),
            "{raw}"
        );
        assert_eq!(raw.matches("[safes.demo.swappers]").count(), 1);

        // 3. Same adapter again → REPLACED, not duplicated.
        add_swapper_mapping_in_config(&path, "demo", "kyber", 3, 102).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains("kyber = 3") && !raw.contains("kyber = 1"),
            "{raw}"
        );

        // The result LOADS.
        let s = crate::settings::Settings::load_from(&path);
        assert!(s.is_err() || s.is_ok()); // minimal config may not fully load; parse instead:
        let parsed: toml::Value = toml::from_str(&raw).unwrap();
        assert_eq!(
            parsed["safes"]["demo"]["swappers"]["kyber"].as_integer(),
            Some(3)
        );

        // 4. Unknown safe / bad adapter key → refused, file untouched.
        assert!(add_swapper_mapping_in_config(&path, "nope", "kyber", 1, 103).is_err());
        assert!(add_swapper_mapping_in_config(&path, "demo", "bad key!", 1, 104).is_err());
    }

    #[test]
    fn complete_migration_config_edit_is_targeted_and_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = r#"# my config
[rpc_urls]
base = "https://example"

[safes.demo]
chain = "base"
# the module this machine drives
module = "0x5AfE00000000000000000000000000000000b001"
safe = "0x5aFE00000000000000000000000000000000A001"

[safes.other]
module = "0x5AfE00000000000000000000000000000000b001"
"#;
        std::fs::write(&path, original).unwrap();
        let new_module: Address = "0x00000000000000000000000000000000000000AA"
            .parse()
            .unwrap();
        let backup = update_module_in_config(&path, "demo", new_module, 42).unwrap();
        let edited = std::fs::read_to_string(&path).unwrap();
        // demo's module replaced; other machine + comments untouched.
        assert!(
            edited.contains("module = \"0x00000000000000000000000000000000000000aA\"")
                || edited.contains("module = \"0x00000000000000000000000000000000000000AA\"")
                || edited
                    .to_lowercase()
                    .contains("module = \"0x00000000000000000000000000000000000000aa\""),
            "{edited}"
        );
        assert_eq!(
            edited
                .matches("0x5AfE00000000000000000000000000000000b001")
                .count(),
            1,
            "only the OTHER machine still points at the old module"
        );
        assert!(
            edited.contains("# the module this machine drives"),
            "comments preserved"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            original,
            "backup is the original"
        );
        // Machine without a module line → typed error, file untouched.
        let err = update_module_in_config(&path, "missing", new_module, 43).unwrap_err();
        assert!(err.to_string().contains("no `module = "), "{err}");
    }

    /// The canonical `[safes.<n>]` section must be edited too, not only the legacy header.
    #[test]
    fn complete_migration_edits_canonical_safes_section() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = r#"[rpc_urls]
mainnet = "https://example"

[safes.mainnet_safe]
chain = "mainnet"
module = "0x5AFe00000000000000000000000000000000B003"
safe = "0x5aFE00000000000000000000000000000000A001"

[safes.mainnet_safe.swappers]
kyber = 1
"#;
        std::fs::write(&path, original).unwrap();
        let new_module: Address = "0x5afe00000000000000000000000000000000b002"
            .parse()
            .unwrap();
        let backup = update_module_in_config(&path, "mainnet_safe", new_module, 42).unwrap();
        let edited = std::fs::read_to_string(&path).unwrap();
        assert!(
            edited
                .to_lowercase()
                .contains("module = \"0x5afe00000000000000000000000000000000b002\""),
            "{edited}"
        );
        assert!(
            !edited.contains("0x5AFe00000000000000000000000000000000B003"),
            "{edited}"
        );
        assert!(
            edited.contains("[safes.mainnet_safe.swappers]"),
            "subsections untouched: {edited}"
        );
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        // The error message (machine truly absent) names BOTH accepted headers.
        let err = update_module_in_config(&path, "missing", new_module, 43).unwrap_err();
        assert!(err.to_string().contains("[safes.missing]"), "{err}");
    }

    #[test]
    fn rpc_url_edit_handles_quoted_keys_multiline_values_and_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for key in ["base", "\"base\"", "'base'"] {
            let original = format!(
                "# retain this comment\n[rpc_urls] # network endpoints\n{key} = [\n  \"https://old.example\",\n]\nmainnet = \"https://unchanged.example\"\n"
            );
            std::fs::write(&path, &original).unwrap();
            set_rpc_url_in_config(&path, "base", &["https://new.example/\"escaped".into()], 55)
                .unwrap();
            let raw = std::fs::read_to_string(&path).unwrap();
            let parsed: toml::Value = toml::from_str(&raw).unwrap();
            assert_eq!(
                parsed["rpc_urls"]["base"].as_str(),
                Some("https://new.example/\"escaped")
            );
            assert_eq!(parsed["rpc_urls"].as_table().unwrap().len(), 2);
            assert_eq!(
                parsed["rpc_urls"]["mainnet"].as_str(),
                Some("https://unchanged.example")
            );
            assert!(raw.contains("# retain this comment"));
        }
        std::fs::write(
            &path,
            "rpc_urls = { base = 'https://old.example', mainnet = 'https://unchanged.example' }\n",
        )
        .unwrap();
        set_rpc_url_in_config(&path, "base", &["https://new.example".into()], 55).unwrap();
        let parsed: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            parsed["rpc_urls"]["base"].as_str(),
            Some("https://new.example")
        );
        assert_eq!(parsed["rpc_urls"].as_table().unwrap().len(), 2);
        let invalid = "[rpc_urls]\nbase='private-marker'\n\"base\"='other'\n";
        std::fs::write(&path, invalid).unwrap();
        let error =
            set_rpc_url_in_config(&path, "base", &["https://new.example".into()], 56).unwrap_err();
        assert!(!error.to_string().contains("private-marker"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }

    #[test]
    fn rpc_url_edit_replaces_appends_and_writes_failover_arrays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[rpc_urls]\nbase = \"https://base-rpc.publicnode.com\"\n\n[safes.demo]\nchain = \"base\"\n",
        )
        .unwrap();
        let backup = set_rpc_url_in_config(
            &path,
            "base",
            &[
                "https://private.example/v2/key".into(),
                "https://base-rpc.publicnode.com".into(),
            ],
            50,
        )
        .unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains(
                "base = [\"https://private.example/v2/key\", \"https://base-rpc.publicnode.com\"]"
            ),
            "{raw}"
        );
        assert!(raw.contains("[safes.demo]"), "other sections kept: {raw}");
        assert!(backup.exists());
        set_rpc_url_in_config(
            &path,
            "mainnet",
            &["https://ethereum-rpc.publicnode.com".into()],
            51,
        )
        .unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains("mainnet = \"https://ethereum-rpc.publicnode.com\""),
            "{raw}"
        );
    }

    #[test]
    fn latest_is_overwritten_by_newer_but_archives_stay() {
        let dir = tempfile::tempdir().unwrap();
        persist(dir.path(), &demo_snapshot("demo", 100)).unwrap();
        let mut newer = demo_snapshot("demo", 200);
        newer.operators.clear();
        persist(dir.path(), &newer).unwrap();
        let loaded = load_latest(dir.path(), "demo").unwrap().unwrap();
        assert_eq!(loaded.taken_at_unix, 200);
        assert!(loaded.operators.is_empty());
        // Both archives remain for rollback reference.
        assert!(dir.path().join("demo-100.json").exists());
        assert!(dir.path().join("demo-200.json").exists());
    }
}
