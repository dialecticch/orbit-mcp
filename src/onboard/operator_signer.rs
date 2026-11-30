//! Whether Orbit can unlock the agent's saved wallet.
//!
//! A keystore left by an unfinished setup can sit in the state directory with no passphrase Orbit
//! can read. This names that state so the owner page can say so plainly. It only looks for
//! passphrase sources; it never reads a passphrase or asks the macOS Keychain.

use std::path::Path;

/// The operator wallet, as Orbit can tell from here:
/// - `live`: the running server holds the wallet;
/// - `absent`: no saved operator wallet;
/// - `locked`: a saved operator wallet with no passphrase source Orbit can use;
/// - `not_loaded`: saved, a passphrase source exists, but it isn't live yet.
pub fn state(state_dir: &Path, signer: &crate::settings::SignerConfig, live: bool) -> &'static str {
    if live {
        return "live";
    }
    let dir = state_dir.join("keystore");
    let keystore = dir.join("operator.json");
    if !keystore.exists() {
        return "absent";
    }
    let saved_beside = dir.join("operator.pass").is_file();
    let configured = match signer {
        crate::settings::SignerConfig::Keystore(k) if k.path == keystore => {
            k.passphrase_file.as_deref().is_some_and(Path::is_file)
                || k.passphrase_env
                    .as_deref()
                    .is_some_and(|name| std::env::var_os(name).is_some())
                || k.keychain_service.is_some()
        }
        _ => false,
    };
    if saved_beside || configured {
        "not_loaded"
    } else {
        "locked"
    }
}

#[cfg(test)]
#[path = "operator_signer_tests.rs"]
mod tests;
