//! Local presentation names keyed by on-chain identity, never machine identifiers.
use crate::settings::MachineConfig;
use std::path::{Path, PathBuf};

fn path(state: &Path, cfg: &MachineConfig) -> PathBuf {
    let chain = crate::chain::chain_id_for(&cfg.chain)
        .map(|id| id.to_string())
        .unwrap_or_else(|| crate::kit_chain::canonicalize(&cfg.chain));
    let key = alloy::primitives::keccak256(format!("{chain}:{:?}", cfg.safe));
    state.join("safe-labels").join(format!("{key:x}.json"))
}
pub fn get(state: &Path, cfg: &MachineConfig) -> Option<String> {
    std::fs::read(path(state, cfg))
        .ok()
        .and_then(|v| serde_json::from_slice::<String>(&v).ok())
        .filter(|s| !s.is_empty())
}
pub fn set(state: &Path, cfg: &MachineConfig, label: &str) -> Result<Option<String>, String> {
    let label = label.trim();
    if label.chars().count() > 64 || label.chars().any(char::is_control) {
        return Err("Use a name of at most 64 characters, without control characters.".into());
    }
    crate::perms::write_private(
        &path(state, cfg),
        &serde_json::to_vec(label).map_err(|_| "Could not encode Safe name")?,
    )
    .map_err(|_| "Could not save Safe name")?;
    Ok((!label.is_empty()).then(|| label.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_display_names_persist_by_identity_without_renaming_machine() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg:MachineConfig=toml::from_str("chain='base'\nsafe='0x0000000000000000000000000000000000000001'\nmodule='0x0000000000000000000000000000000000000002'\n").unwrap();
        assert_eq!(
            set(dir.path(), &cfg, " Treasury ").unwrap(),
            Some("Treasury".into())
        );
        assert_eq!(get(dir.path(), &cfg), Some("Treasury".into()));
        cfg.chain = "mainnet".into();
        assert!(get(dir.path(), &cfg).is_none());
        cfg.chain = "base".into();
        cfg.safe = alloy::primitives::Address::repeat_byte(3);
        assert!(get(dir.path(), &cfg).is_none());
        assert!(set(dir.path(), &cfg, "bad\nname").is_err());
        assert!(set(dir.path(), &cfg, &"x".repeat(65)).is_err());
    }
}
