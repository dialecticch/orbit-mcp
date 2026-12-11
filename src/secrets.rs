//! Keep keystore passphrases out of child processes.
//!
//! Orbit spawns children (anvil, git, bash, `security`) with the inherited environment, and
//! `passphrase_env` can supply the operator keystore passphrase, so the passphrase would
//! otherwise reach them (and outlive Orbit in an orphaned child).
//!
//! The mechanism (scrub a child's environment, or blank it when only adding is possible) lives in
//! `makinax::ext::secrets`, which takes the passphrase-env names as a parameter; this product's
//! own `ORBIT_`-prefixed names stay here.

use std::process::Command;

/// Canonical env vars that may carry a keystore passphrase.
pub const PASSPHRASE_ENV_NAMES: &[&str] = &[
    "ORBIT_KEYSTORE_PASSPHRASE",
    "ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE",
    "ORBIT_CURATOR_KEYSTORE_PASSPHRASE",
];

/// Every passphrase-bearing env name to keep from a child: the canonical set
/// plus whatever `passphrase_env` this machine configures, which is arbitrary
/// and therefore cannot be guessed from a constant list.
pub fn passphrase_env_names(configured: Option<&str>) -> Vec<String> {
    makinax::ext::secrets::names_with_configured(PASSPHRASE_ENV_NAMES, configured)
}

/// Remove every passphrase-bearing variable from a child's environment.
///
/// For `std::process::Command` callers, where removal is available.
pub fn scrub(cmd: &mut Command, configured: Option<&str>) {
    makinax::ext::secrets::scrub(cmd, PASSPHRASE_ENV_NAMES, configured)
}

/// The same protection for a builder that can only ADD variables.
///
/// alloy's `Anvil` exposes `.env()`/`.envs()` and no removal, so the secret is shadowed with an
/// empty value: the child sees the name but never the passphrase.
pub fn empty_overrides(configured: Option<&str>) -> Vec<(String, String)> {
    makinax::ext::secrets::empty_overrides(PASSPHRASE_ENV_NAMES, configured)
}

/// The configured `passphrase_env` for this machine's signer, if it uses a
/// keystore. Other signer kinds carry no passphrase env by construction.
pub fn configured_passphrase_env(settings: &crate::settings::Settings) -> Option<&str> {
    makinax::ext::secrets::configured_passphrase_env(&settings.signer)
}

/// Equality for secrets (bearer tokens, one-time codes, confirmation references) whose running time
/// does not depend on where they differ. Length still shows; every caller compares fixed-length values.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_configured_name_is_included_and_never_duplicated() {
        let names = passphrase_env_names(Some("MY_CUSTOM_PASS"));
        assert!(names.iter().any(|n| n == "MY_CUSTOM_PASS"));
        assert!(names.iter().any(|n| n == "ORBIT_KEYSTORE_PASSPHRASE"));
        // A configured name that IS canonical must not appear twice.
        let dup = passphrase_env_names(Some("ORBIT_KEYSTORE_PASSPHRASE"));
        assert_eq!(
            dup.iter()
                .filter(|n| *n == "ORBIT_KEYSTORE_PASSPHRASE")
                .count(),
            1
        );
        // Empty/whitespace config must not add a nameless entry.
        assert_eq!(
            passphrase_env_names(Some("   ")).len(),
            PASSPHRASE_ENV_NAMES.len()
        );
    }

    /// A real child process spawned through `scrub` cannot see the passphrase (asserts the property, not the API call).
    #[test]
    fn a_scrubbed_child_cannot_see_the_passphrase() {
        let canary = "cc131-a1-canary-do-not-leak";
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "env"])
            .env("ORBIT_KEYSTORE_PASSPHRASE", canary)
            .env("MY_CUSTOM_PASS", canary)
            // A variable that is NOT a passphrase must survive: a scrub that
            // took the whole environment would break anvil and git.
            .env("ORBIT_NOT_A_SECRET", "keep-me");
        scrub(&mut cmd, Some("MY_CUSTOM_PASS"));
        let out = cmd.output().expect("spawn /bin/sh");
        let env = String::from_utf8_lossy(&out.stdout);
        assert!(
            !env.contains(canary),
            "the passphrase reached the child's environment:\n{env}"
        );
        assert!(
            env.contains("ORBIT_NOT_A_SECRET=keep-me"),
            "the scrub removed a non-secret variable — children need their environment:\n{env}"
        );
    }

    /// A child spawned without the scrub sees the passphrase, so the test above measures the scrub.
    #[test]
    fn the_canary_is_visible_without_the_scrub() {
        let canary = "cc131-a1-canary-control";
        let out = Command::new("/bin/sh")
            .args(["-c", "env"])
            .env("ORBIT_KEYSTORE_PASSPHRASE", canary)
            .output()
            .expect("spawn /bin/sh");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(canary),
            "the canary was absent even WITHOUT scrubbing — this suite proves nothing"
        );
    }

    /// The builder path (anvil) shadows rather than removes, so assert the
    /// values are empty and the configured name is covered.
    #[test]
    fn the_builder_overrides_blank_every_passphrase_name() {
        let ov = empty_overrides(Some("MY_CUSTOM_PASS"));
        assert!(ov.iter().any(|(k, _)| k == "MY_CUSTOM_PASS"));
        assert!(ov.iter().all(|(_, v)| v.is_empty()), "{ov:?}");
    }
}
