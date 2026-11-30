use super::*;
use crate::chain::ProvidersExt;
use std::path::Path;

fn g1(extra_header: &str, extra_global: &str, daily: &str) -> String {
    format!(
        r#"
[mandate]
schema = "g1"
version = 3
safes = ["base_safe", "hl_safe"]
{extra_header}

[global]
{extra_global}

[global.cadence]
max_actions_per_hour = 12
max_actions_per_day = 60

[global.caps]
per_tx = "125"
daily_deployment = "{daily}"

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
    )
}

fn write(dir: &Path, body: &str) {
    let path = crate::policy::registry::default_global_mandate_path_in(dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// The two Safes the fixture document governs, configured under the same
/// names, with this test's state dir.
fn settings_in(dir: &Path) -> crate::settings::Settings {
    settings_with(dir, &["base_safe", "hl_safe"])
}

fn settings_with(dir: &Path, keys: &[&str]) -> crate::settings::Settings {
    let mut toml = String::new();
    for (i, key) in keys.iter().enumerate() {
        toml.push_str(&format!(
            "[safes.\"{key}\"]\nchain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
            alloy::primitives::Address::repeat_byte(1),
            alloy::primitives::Address::repeat_byte(2 + i as u8),
        ));
    }
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings
}

const SIGNED: &str = "activated_by = \"0x1111111111111111111111111111111111111111\"";

#[test]
fn the_signed_daily_limit_is_the_watchdog_total_loss_limit() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        window_loss(&settings_in(dir.path()), &["base_safe"]),
        WindowLoss::NotSet(NO_SIGNED_LIMITS)
    );
    write(dir.path(), &g1(SIGNED, "", "250"));
    assert_eq!(
        window_loss(&settings_in(dir.path()), &["base_safe", "hl_safe"]),
        WindowLoss::Set("250".into())
    );
    // A Safe the signed document doesn't govern gets nothing.
    assert_eq!(
        window_loss(&settings_in(dir.path()), &["base_safe", "other"]),
        WindowLoss::NotSet(NO_SIGNED_LIMITS)
    );
    assert_eq!(
        window_loss(&settings_in(dir.path()), &[]),
        WindowLoss::NotSet(NO_SIGNED_LIMITS)
    );
}

#[test]
fn unsigned_unreadable_or_brake_off_documents_give_no_limit() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &g1("", "", "250"));
    assert_eq!(
        window_loss(&settings_in(dir.path()), &["base_safe"]),
        WindowLoss::NotSet(NO_SIGNED_LIMITS)
    );
    write(dir.path(), "not a mandate");
    assert_eq!(
        window_loss(&settings_in(dir.path()), &["base_safe"]),
        WindowLoss::NotSet(LIMITS_UNREADABLE)
    );
    write(
        dir.path(),
        &g1(SIGNED, "circuit_breaker_enabled = false", "250"),
    );
    assert_eq!(
        window_loss(&settings_in(dir.path()), &["base_safe"]),
        WindowLoss::NotSet(BRAKE_OFF)
    );
}

/// The signed limit is written only when every governed Safe
/// counts in one currency, the policy engine's own rule. Nothing converts.
#[test]
fn the_limit_applies_only_in_one_shared_currency() {
    let usdc = || Some(("USDC".to_string(), 6));
    assert_eq!(
        same_currency("250".into(), &[usdc(), usdc()]),
        WindowLoss::Set("250".into())
    );
    assert_eq!(
        same_currency("250".into(), &[usdc(), Some(("WETH".into(), 18))]),
        WindowLoss::NotSet(CURRENCY_MIXED)
    );
    assert_eq!(
        same_currency("250".into(), &[usdc(), None]),
        WindowLoss::NotSet(CURRENCY_UNREAD)
    );
    assert_eq!(
        same_currency("250".into(), &[]),
        WindowLoss::NotSet(CURRENCY_UNREAD)
    );
}

/// A signed limit the watchdog could not parse at a Safe's decimals is
/// never written.
#[test]
fn a_limit_finer_than_the_currency_is_never_written() {
    let usdc = || Some(("USDC".to_string(), 6));
    assert_eq!(
        same_currency("250.000001".into(), &[usdc()]),
        WindowLoss::Set("250.000001".into())
    );
    assert_eq!(
        same_currency("250.0000001".into(), &[usdc()]),
        WindowLoss::NotSet(LIMIT_TOO_PRECISE)
    );
    // The same symbol at fewer decimals on another network decides.
    assert_eq!(
        same_currency("1.123".into(), &[usdc(), Some(("USDC".into(), 2))]),
        WindowLoss::NotSet(LIMIT_TOO_PRECISE)
    );
}

async fn dead_network(dir: &Path) -> (crate::settings::Settings, crate::chain::Providers) {
    let mut settings: crate::settings::Settings = toml::from_str(&format!(
        "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[safes.base_safe]\nchain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
        alloy::primitives::Address::repeat_byte(1),
        alloy::primitives::Address::repeat_byte(2),
    ))
    .unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    let providers = crate::chain::Providers::from_settings(&settings)
        .await
        .unwrap();
    (settings, providers)
}

#[tokio::test]
async fn verify_setup_says_plainly_when_the_watchdog_has_no_limit() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &g1(SIGNED, "", "250"));
    let (settings, providers) = dead_network(dir.path()).await;
    // A currency that could not be read gives no limit: never a guess.
    let none = report(&settings, &providers, "base_safe").await;
    assert_eq!(none["total_loss_limit"], "not_set");
    assert_eq!(none["from_signed_limits"], serde_json::Value::Null);
    let wd = crate::watchdog_runtime::directory(dir.path());
    std::fs::create_dir_all(&wd).unwrap();
    std::fs::write(wd.join("watchdog.toml"), "[rpc_urls]\n").unwrap();
    let unset = report(&settings, &providers, "base_safe").await;
    assert_eq!(unset["total_loss_limit"], "not_set");
    assert_eq!(unset["detail"], CURRENCY_UNREAD);
    // A limit already set stays as set.
    std::fs::write(wd.join("watchdog.toml"), "max_window_loss = \"250\"\n").unwrap();
    let set = report(&settings, &providers, "base_safe").await;
    assert_eq!(set["total_loss_limit"], "set");
    assert_eq!(set["amount"], "250");
}

#[test]
fn the_generated_watchdog_carries_the_signed_limit_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let render = |loss: Option<&str>| {
        crate::onboard::working_kit::render_watchdog_toml_with_loss(
            &Default::default(),
            &[],
            &dir.path().join("guardian.json"),
            loss,
        )
    };
    let with: toml::Value = toml::from_str(&render(Some("250"))).unwrap();
    assert_eq!(with["max_window_loss"].as_str(), Some("250"));
    let without: toml::Value = toml::from_str(&render(None)).unwrap();
    assert!(without.get("max_window_loss").is_none());
    assert_eq!(
        render(None),
        crate::onboard::working_kit::render_watchdog_toml(
            &Default::default(),
            &[],
            &dir.path().join("guardian.json")
        )
    );
}

const UPPER: &str = "0xABCDEF0000000000000000000000000000000001";
const LOWER: &str = "0xabcdef0000000000000000000000000000000001";

fn g1_naming(safes: &[&str]) -> String {
    g1(SIGNED, "", "250").replace(
        "safes = [\"base_safe\", \"hl_safe\"]",
        &format!(
            "safes = [{}]",
            safes
                .iter()
                .map(|s| format!("\"{s}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    )
}

/// The limits name the Safe by checksum address and
/// the config keys it in lower case. The policy engine treats that Safe as
/// governed (the registry's canonical rename); the watchdog's total-loss
/// brake reads the same view, so it gets the signed limit too.
#[test]
fn a_safe_named_in_another_letter_case_gets_its_total_loss_limit() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &g1_naming(&[UPPER]));
    assert_eq!(
        window_loss(&settings_with(dir.path(), &[LOWER]), &[LOWER]),
        WindowLoss::Set("250".into())
    );
}

/// Two configured keys that are one address in
/// two letter cases. Limits naming one of them give the other no limit, the
/// same answer coverage gives.
#[test]
fn a_colliding_key_the_limits_do_not_name_gets_no_limit() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &g1_naming(&[UPPER]));
    let settings = settings_with(dir.path(), &[UPPER, LOWER]);
    assert_eq!(
        window_loss(&settings, &[UPPER]),
        WindowLoss::Set("250".into())
    );
    assert_eq!(
        window_loss(&settings, &[LOWER]),
        WindowLoss::NotSet(NO_SIGNED_LIMITS)
    );
}
