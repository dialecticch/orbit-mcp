//! Named working-kit receipts after the owner batch executes.
//!
//! First-use receipts are optional. Native gas and watchdog readiness are
//! observed live; historical receipts must never substitute those observations.

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

/// Base USDC (measured).
pub const USDC_BASE: Address =
    alloy::primitives::address!("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913");
/// Base WETH.
pub const WETH_BASE: Address =
    alloy::primitives::address!("0x4200000000000000000000000000000000000006");
/// Ethereum USDC.
pub const USDC_MAINNET: Address =
    alloy::primitives::address!("0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48");
/// Ethereum WETH.
pub const WETH_MAINNET: Address =
    alloy::primitives::address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KitStep {
    AhaDeposit,
    AhaSwap,
    GuardianFunded,
    WatchdogPrepared,
}

impl KitStep {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "aha_deposit" | "deposit" => Some(Self::AhaDeposit),
            "aha_swap" | "swap" => Some(Self::AhaSwap),
            "guardian_funded" | "fund_guardian" => Some(Self::GuardianFunded),
            "watchdog_prepared" | "prepare_watchdog" => Some(Self::WatchdogPrepared),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AhaDeposit => "aha_deposit",
            Self::AhaSwap => "aha_swap",
            Self::GuardianFunded => "guardian_funded",
            Self::WatchdogPrepared => "watchdog_prepared",
        }
    }

    fn file(self) -> &'static str {
        match self {
            Self::AhaDeposit => "working-kit-deposit.json",
            Self::AhaSwap => "working-kit-swap.json",
            Self::GuardianFunded => "working-kit-guardian.json",
            Self::WatchdogPrepared => "working-kit-watchdog.json",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitReceipt {
    pub step: String,
    pub recorded_unix: i64,
}

pub fn path(state_dir: &std::path::Path, step: KitStep) -> std::path::PathBuf {
    state_dir.join(step.file())
}

pub fn is_done(state_dir: &std::path::Path, step: KitStep) -> bool {
    path(state_dir, step).exists()
}

pub fn record(state_dir: &std::path::Path, step: KitStep) -> std::io::Result<()> {
    let body = KitReceipt {
        step: step.as_str().into(),
        recorded_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
    };
    std::fs::write(path(state_dir, step), serde_json::to_vec_pretty(&body)?)
}

pub fn fund_guardian_next() -> &'static str {
    "get_protection_plan for the exact destination Safe, chain, module and guardian. Review the returned funding route and revision, then enable_guardian_protection only after explicit approval of that revision. If Safe funding is deferred, use the supported operator-native fallback and its exact reviewed funding plan; do not require a Safe deposit just to fund guardian gas. Recheck the destination guardian native balance after confirmed execution. Tokens sent to the guardian do not fund gas."
}

pub fn prepare_watchdog_next() -> &'static str {
    "prepare_watchdog — automatically configure and start the separate user watchdog after guardian native funding. Verify a recent healthy cycle for this chain, Safe, module and guardian. Existing healthy runtime is reused; config creation or a spawned process alone is not completion. Report unsupported host/start failures."
}

/// A computer that cannot run the watchdog cannot finish setup;
/// said plainly, with nothing to call again.
pub fn watchdog_unsupported_next() -> &'static str {
    "This computer can't run Orbit's protection (the watchdog runs on macOS and Linux), so \
     setup can't finish here. Tell the owner plainly: protection needs Orbit running on a Mac \
     or a Linux computer. Do not call prepare_watchdog again on this computer."
}

/// First sitting ends here. Paid Basic/Pro is a later sitting.
pub fn free_live_next() -> &'static str {
    "the free working kit is live. First sitting is done. Do not subscribe, \
     approve Safe USDC, or call check_now unless they ASK to upgrade. When \
     they do, follow get_onboarding_status.paid_plan.next (resume from disk \
     — present_subscription_quote then confirm_subscription then check_now). \
     Do not start that rail because the working kit finished."
}

/// An individual artifact or receipt does not prove the other steps completed.
pub fn next_from_receipts(state_dir: &std::path::Path) -> &'static str {
    // Legacy files do not prove current native balances or runtime health.
    let _ = state_dir;
    "get_onboarding_status — verify current guardian native gas and the matching healthy watchdog cycle before reporting completion. First-use deposits and swaps are optional."
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn toml_rpc_value(urls: &[String]) -> String {
    if urls.len() == 1 {
        toml_string(&urls[0])
    } else {
        let inner = urls
            .iter()
            .map(|u| toml_string(u))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[{inner}]")
    }
}

/// watchdog.toml from this live machine. Does not launch anything.
pub fn render_watchdog_toml(
    rpc_urls: &std::collections::BTreeMap<String, crate::settings::Endpoints>,
    machines: &[(String, String, Address, Address)],
    guardian_keystore: &std::path::Path,
) -> String {
    render_watchdog_toml_with_loss(rpc_urls, machines, guardian_keystore, None)
}

/// [`render_watchdog_toml`] with the total-loss limit taken from the
/// owner-signed mandate (`setup::containment::window_loss`). `None` writes
/// no limit; Orbit never writes one of its own.
pub fn render_watchdog_toml_with_loss(
    rpc_urls: &std::collections::BTreeMap<String, crate::settings::Endpoints>,
    machines: &[(String, String, Address, Address)],
    guardian_keystore: &std::path::Path,
    max_window_loss: Option<&str>,
) -> String {
    let mut out = String::from(
        "# generated by prepare_watchdog — do not share the guardian keystore with Orbit host\n\n",
    );
    if let Some(amount) = max_window_loss {
        out.push_str(&format!(
            "# from the daily limit in the mandate the owner signed\nmax_window_loss = {}\n\n",
            toml_string(amount)
        ));
    }
    out.push_str("[rpc_urls]\n");
    for (chain, endpoints) in rpc_urls {
        out.push_str(&format!(
            "{chain} = {}\n",
            toml_rpc_value(&endpoints.list())
        ));
    }
    out.push('\n');
    for (name, chain, module, safe) in machines {
        out.push_str(&format!(
            "[safes.{name}]\nchain = {}\nmodule = {}\nsafe = {}\n\n",
            toml_string(chain),
            toml_string(&module.to_checksum(None)),
            toml_string(&safe.to_checksum(None)),
        ));
    }
    out.push_str(&format!(
        "[guardian]\ntype = \"keystore\"\npath = {}\n",
        toml_string(&guardian_keystore.display().to_string()),
    ));
    let passphrase = guardian_keystore.with_extension("pass");
    if passphrase.is_file() {
        out.push_str(&format!(
            "passphrase_file = {}\n\n",
            toml_string(&passphrase.display().to_string()),
        ));
    } else {
        out.push_str("keychain_service = \"orbit-guardian\"\n\n");
    }
    out.push_str(
        "[circuit_breaker]\nbleed_threshold = 0.5\nwindow_cooldown_multiple = 20\nmax_bleeding_actions = 3\nretrip_escalation_window_s = 86400\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_watchdog_uses_the_existing_headless_guardian_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let pass = dir.path().join("guardian.pass");
        std::fs::write(&pass, "test-only-passphrase").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&pass, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let rendered =
            render_watchdog_toml(&Default::default(), &[], &dir.path().join("guardian.json"));
        assert!(!rendered.contains("test-only-passphrase"));
        let parsed: toml::Value = toml::from_str(&rendered).unwrap();
        let signer: crate::settings::SignerConfig = parsed["guardian"].clone().try_into().unwrap();
        let crate::settings::SignerConfig::Keystore(config) = signer else {
            panic!("keystore expected")
        };
        assert_eq!(config.passphrase_file.as_deref(), Some(pass.as_path()));
        #[cfg(feature = "write")]
        assert_eq!(
            crate::chain::signer::resolve_keystore_passphrase(&config).unwrap(),
            "test-only-passphrase"
        );
    }

    #[test]
    fn receipts_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_done(dir.path(), KitStep::AhaDeposit));
        record(dir.path(), KitStep::AhaDeposit).unwrap();
        assert!(is_done(dir.path(), KitStep::AhaDeposit));
        assert!(!is_done(dir.path(), KitStep::AhaSwap));
    }

    #[test]
    fn manual_artifacts_never_claim_live_readiness() {
        let dir = tempfile::tempdir().unwrap();
        for step in [
            KitStep::AhaDeposit,
            KitStep::AhaSwap,
            KitStep::GuardianFunded,
            KitStep::WatchdogPrepared,
        ] {
            record(dir.path(), step).unwrap();
        }
        assert!(next_from_receipts(dir.path()).contains("get_onboarding_status"));
    }
}
