//! The on-chain accounts the fork and live tests act on.
//!
//! No such account is written in this repository. Each is read from an environment variable when
//! a test first uses it, and a test whose variables are unset says which ones and returns:
//!
//! | Variable | Account |
//! |---|---|
//! | `ORBIT_E2E_SAFE` | the Safe under test |
//! | `ORBIT_E2E_MAINNET_LEGACY_MODULE` | that Safe's first mainnet module, the one `tests/fixtures/uniswap-x-filler-20260617.toml` was generated for |
//! | `ORBIT_E2E_MAINNET_MODULE` | the current mainnet module |
//! | `ORBIT_E2E_MODULE` | the Base module |
//!
//! `ORBIT_E2E_REQUIRE_ACCOUNTS=1` turns the skip into a failure, for a scheduled run that must
//! not pass by skipping.
//!
//! Included by path from the integration tests that need it; not a test target of its own.
#![allow(dead_code)]

use std::{fmt, ops::Deref, path::PathBuf, sync::OnceLock};

/// The address every test configuration in this repository uses where the Safe under test goes.
/// `tests/fixtures/uniswap-x-filler-20260617.toml` carries it in its instruction state.
pub const PLACEHOLDER_SAFE: &str = "0x5aFE00000000000000000000000000000000A001";

/// One account, named by the environment variable that holds its address.
pub struct E2eAccount {
    var: &'static str,
    value: OnceLock<String>,
}

impl E2eAccount {
    pub const fn new(var: &'static str) -> Self {
        Self {
            var,
            value: OnceLock::new(),
        }
    }

    fn read(&self) -> Option<String> {
        std::env::var(self.var)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
}

impl Deref for E2eAccount {
    type Target = str;

    fn deref(&self) -> &str {
        self.value.get_or_init(|| {
            self.read().unwrap_or_else(|| {
                panic!(
                    "{} is not set; this test needs it (see tests/support/e2e_accounts.rs)",
                    self.var
                )
            })
        })
    }
}

impl fmt::Display for E2eAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

/// True when every account in `needed` is set. Otherwise names the unset variables on stderr and
/// returns false, so the caller returns without running.
pub fn configured(needed: &[&E2eAccount]) -> bool {
    let missing: Vec<&str> = needed
        .iter()
        .filter(|a| a.read().is_none())
        .map(|a| a.var)
        .collect();
    if missing.is_empty() {
        return true;
    }
    let message = format!(
        "skipping: set {} to the account(s) under test to run this test \
         (see tests/support/e2e_accounts.rs)",
        missing.join(", ")
    );
    if std::env::var("ORBIT_E2E_REQUIRE_ACCOUNTS").is_ok_and(|v| v == "1") {
        panic!("ORBIT_E2E_REQUIRE_ACCOUNTS=1 and the accounts are not set; {message}");
    }
    eprintln!("{message}");
    false
}

/// `tests/fixtures/uniswap-x-filler-20260617.toml` as the deployed module holds it: the fixture
/// with `safe` in place of [`PLACEHOLDER_SAFE`], written under `dir`. Its root is the module's
/// on-chain root; the fixture's own root is not.
pub fn legacy_rootfile_for(safe: &str, dir: &std::path::Path) -> PathBuf {
    let word = |address: &str| {
        format!(
            "{:0>64}",
            address.trim_start_matches("0x").to_ascii_lowercase()
        )
    };
    let fixture = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/uniswap-x-filler-20260617.toml"
    ))
    .expect("the rootfile fixture is readable");
    let placeholder = word(PLACEHOLDER_SAFE);
    assert!(
        fixture.contains(&placeholder),
        "the rootfile fixture no longer carries the placeholder Safe"
    );
    let path = dir.join("uniswap-x-filler-for-the-safe-under-test.toml");
    std::fs::write(&path, fixture.replace(&placeholder, &word(safe)))
        .expect("the rootfile for the Safe under test is writable");
    path
}
