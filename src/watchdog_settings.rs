//! Shared, local-only watchdog settings. Reads never start or change a process.
use crate::{settings::Settings, watchdog_config as config, watchdog_runtime as runtime};
use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalSettings {
    pub poll_interval_s: u64,
    pub bleed_threshold: f64,
    pub window_cooldown_multiple: u32,
    pub max_bleeding_actions: u32,
    pub max_window_loss: Option<String>,
}
impl From<&config::WatchdogConfig> for LocalSettings {
    fn from(c: &config::WatchdogConfig) -> Self {
        Self {
            poll_interval_s: c.poll_interval_s,
            bleed_threshold: c.circuit_breaker.bleed_threshold,
            window_cooldown_multiple: c.circuit_breaker.window_cooldown_multiple,
            max_bleeding_actions: c.circuit_breaker.max_bleeding_actions,
            max_window_loss: c.max_window_loss.clone(),
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
}
#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub identity: Identity,
    pub revision: String,
    pub settings: LocalSettings,
    /// #261, chat only: a loosening needs the owner's signature. The
    /// `confirm` reference from the answer that gave the signing link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    /// The signature the owner pasted back from the signing link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Only for a contract-wallet owner (EIP-1271): its address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_address: Option<String>,
}

/// Which changes make the watchdog protect less: a raised or removed loss limit, a slower poll, a higher bleed threshold, more strikes before a trip, or a smaller window multiple.
pub fn loosenings(before: &LocalSettings, after: &LocalSettings) -> Vec<&'static str> {
    loosenings_and_figures(before, after)
        .into_iter()
        .map(|(what, _)| what)
        .collect()
}

/// [`loosenings`], each with its new and old figure, for the sentence the owner signs:
/// `loss limit raised (200, was 150)`, `checks less often (every 30 seconds, was 15)`.
pub fn loosenings_with_figures(before: &LocalSettings, after: &LocalSettings) -> Vec<String> {
    loosenings_and_figures(before, after)
        .into_iter()
        .map(|(what, figures)| format!("{what} ({figures})"))
        .collect()
}

/// A loss limit as the signed sentence shows it: the recorded decimal, or plain words for a value
/// that isn't one (never arbitrary text inside a sentence the owner signs).
fn loss_limit_figure(raw: &str) -> &str {
    let plain = raw.len() <= 80
        && raw.bytes().any(|b| b.is_ascii_digit())
        && raw.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && raw.bytes().filter(|b| *b == b'.').count() <= 1;
    if plain { raw } else { "an unreadable value" }
}

/// Each change that makes the watchdog protect less, with its figures (new first, then old).
fn loosenings_and_figures(
    before: &LocalSettings,
    after: &LocalSettings,
) -> Vec<(&'static str, String)> {
    // Compared exactly as decimals (up to 80 digits), never as f64.
    let mut out = Vec::new();
    match (
        before.max_window_loss.as_deref(),
        after.max_window_loss.as_deref(),
    ) {
        (Some(b), None) => out.push((
            "loss limit turned off",
            format!("was {}", loss_limit_figure(b)),
        )),
        (Some(b), Some(a)) if decimal_cmp(a, b).is_none_or(|o| o.is_gt()) => out.push((
            "loss limit raised",
            format!("{}, was {}", loss_limit_figure(a), loss_limit_figure(b)),
        )),
        _ => {}
    }
    if after.poll_interval_s > before.poll_interval_s {
        out.push((
            "checks less often",
            format!(
                "every {} seconds, was {}",
                after.poll_interval_s, before.poll_interval_s
            ),
        ));
    }
    if after.bleed_threshold > before.bleed_threshold {
        out.push((
            "counts fewer losing actions",
            format!(
                "threshold {}, was {}",
                after.bleed_threshold, before.bleed_threshold
            ),
        ));
    }
    if after.max_bleeding_actions > before.max_bleeding_actions {
        out.push((
            "allows more losing actions before stopping",
            format!(
                "{}, was {}",
                after.max_bleeding_actions, before.max_bleeding_actions
            ),
        ));
    }
    if after.window_cooldown_multiple < before.window_cooldown_multiple {
        out.push((
            "looks at a shorter stretch of time",
            format!(
                "{} windows, was {}",
                after.window_cooldown_multiple, before.window_cooldown_multiple
            ),
        ));
    }
    out
}

/// An exact order of two non-negative decimal strings ("123.450"), `None` when either isn't one.
pub fn decimal_cmp(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    fn parts(s: &str) -> Option<(String, String)> {
        let s = s.trim();
        let (int, frac) = s.split_once('.').unwrap_or((s, ""));
        if (int.is_empty() && frac.is_empty())
            || !int.bytes().all(|b| b.is_ascii_digit())
            || !frac.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some((
            int.trim_start_matches('0').to_string(),
            frac.trim_end_matches('0').to_string(),
        ))
    }
    let (ai, af) = parts(a)?;
    let (bi, bf) = parts(b)?;
    let width = af.len().max(bf.len());
    Some(
        ai.len()
            .cmp(&bi.len())
            .then_with(|| ai.cmp(&bi))
            .then_with(|| format!("{af:0<width$}").cmp(&format!("{bf:0<width$}"))),
    )
}

/// The saved settings and the Safes the saved watchdog covers (by name).
pub fn current(settings: &Settings) -> Result<Option<(LocalSettings, Vec<String>)>, String> {
    let Some(bytes) = saved(settings)? else {
        return Ok(None);
    };
    let cfg = config::parse(&bytes)?;
    Ok(Some((
        LocalSettings::from(&cfg),
        cfg.machines.keys().cloned().collect(),
    )))
}
/// [`current`] with the revision of the same bytes, so a decision made on these settings can be
/// bound to exactly them (`apply` refuses any other revision).
pub(crate) fn current_with_revision(
    settings: &Settings,
) -> Result<Option<(LocalSettings, Vec<String>, String)>, String> {
    let Some(bytes) = saved(settings)? else {
        return Ok(None);
    };
    let cfg = config::parse(&bytes)?;
    Ok(Some((
        LocalSettings::from(&cfg),
        cfg.machines.keys().cloned().collect(),
        runtime::digest(&bytes),
    )))
}
pub(crate) fn scope(settings: &Settings, identity: &Identity) -> Result<runtime::Scope, String> {
    let m = settings
        .machines
        .get(&identity.safe)
        .ok_or("Selected watchdog Safe is no longer configured")?;
    if m.safe != identity.expected_safe
        || Some(identity.expected_chain_id) != crate::chain::chain_id_for(&m.chain)
    {
        return Err("Selected watchdog Safe or chain changed; refresh this scope".into());
    }
    let guardian = crate::settings::guardian_address_for(m, &settings.state_dir())
        .map(|g| g.address)
        .filter(|g| !g.is_zero())
        .ok_or("Watchdog guardian identity is unavailable")?;
    Ok(runtime::Scope {
        chain_id: identity.expected_chain_id,
        safe: m.safe,
        module: m.module,
        guardian,
    })
}
fn saved(settings: &Settings) -> Result<Option<Vec<u8>>, String> {
    let path = runtime::directory(&settings.state_dir()).join("watchdog.toml");
    match std::fs::symlink_metadata(&path) {
        Ok(_) => config::read(&path).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Watchdog configuration is unavailable".into()),
    }
}
/// A live watchdog whose saved connection for `chain` differs from the current one; it keeps the old connection until restart_watchdog runs.
/// Unreadable or absent evidence is `false`.
pub fn running_with_previous_rpc(settings: &Settings, chain: &str) -> bool {
    let Ok(Some(bytes)) = saved(settings) else {
        return false;
    };
    let Ok(cfg) = config::parse(&bytes) else {
        return false;
    };
    if !runtime::load(&settings.state_dir()).is_some_and(|c| c.live()) {
        return false;
    }
    // Saved for a restart, still running on the previous connection.
    if let Some(pending) = crate::watchdog_restart::pending_restart(&settings.state_dir()) {
        let covered = cfg
            .machines
            .values()
            .any(|m| crate::kit_chain::canonicalize(&m.chain) == chain);
        let affected = pending.affected_chains.is_empty()
            || pending
                .affected_chains
                .iter()
                .any(|c| crate::kit_chain::canonicalize(c) == chain);
        if covered && affected {
            return true;
        }
    }
    let rpc = crate::watchdog_restart::rpc_metadata(settings, Some(&cfg));
    rpc["status"] == "restart_required"
        && rpc["affected_chains"].as_array().is_some_and(|chains| {
            chains
                .iter()
                .filter_map(|c| c.as_str())
                .any(|c| crate::kit_chain::canonicalize(c) == chain)
        })
}

/// What the agent does when the watchdog runs older connections than Orbit's (triage item 6).
pub const RESTART_REQUIRED_NEXT: &str = "The watchdog still uses older connections than Orbit's. \
    Call restart_watchdog with restart.call_args exactly as given; no owner signature is needed. If \
    its answer says a service runs the watchdog, the owner restarts that service.";

/// `rpc_settings.next` for `restart_required`; words only, nothing else changes.
fn with_rpc_next(rpc: &mut serde_json::Value) {
    if rpc["status"] == "restart_required" {
        rpc["next"] = serde_json::json!(RESTART_REQUIRED_NEXT);
    }
}

pub fn overview(settings: &Settings, identity: &Identity) -> Result<serde_json::Value, String> {
    let expected = scope(settings, identity)?;
    let bytes = saved(settings)?;
    let cfg = bytes.as_deref().map(config::parse).transpose()?;
    let desired = bytes.as_deref().map(runtime::digest);
    let cycle = runtime::load(&settings.state_dir());
    let live = cycle.as_ref().is_some_and(runtime::Cycle::live);
    let applied =
        live && desired.is_some() && cycle.as_ref().map(|c| &c.config_digest) == desired.as_ref();
    let cycle_healthy = cycle
        .as_ref()
        .is_some_and(|c| c.matches(&expected, chrono::Utc::now().timestamp()));
    let healthy = applied && cycle_healthy;
    // The file is saved but the running watchdog keeps the previous connections until its restart.
    let pending = crate::watchdog_restart::pending_restart(&settings.state_dir());
    let process = if live {
        "live"
    } else if cycle.as_ref().is_some_and(|c| {
        c.process_start.is_some()
            && !crate::single_instance::ProcessStamp {
                pid: c.pid,
                start: c.process_start.clone(),
            }
            .is_live()
    }) {
        "stopped"
    } else {
        "unknown"
    };
    let covered = cfg
        .as_ref()
        .map(|c| {
            c.scopes(expected.guardian)
                .map(|scopes| scopes.contains(&expected))
        })
        .transpose()?
        .unwrap_or(false);
    let mut rpc_settings = crate::watchdog_restart::rpc_metadata(settings, cfg.as_ref());
    if let Some(p) = &pending {
        rpc_settings["status"] = serde_json::json!("restart_pending");
        if !p.affected_chains.is_empty() {
            rpc_settings["affected_chains"] = serde_json::json!(p.affected_chains);
        }
        rpc_settings["note"] = serde_json::json!(p.note);
    }
    with_rpc_next(&mut rpc_settings);
    let stuck = cycle
        .as_ref()
        .filter(|c| c.stuck(&expected, chrono::Utc::now().timestamp()))
        .map(|_| {
            let chain = &settings.machines[&identity.safe].chain;
            crate::tools::stuck_words(&crate::kit_chain::display_name(chain), &identity.safe)
        });
    let after_restart = crate::watchdog_autostart::after_restart(&settings.state_dir());
    let turned_off = crate::watchdog_autostart::turned_off_words(&settings.state_dir()).is_some();
    let mut restart = crate::watchdog_restart::review(settings, identity, bytes.as_deref());
    restart["progress"] = crate::watchdog_restart::progress::status(
        &settings.state_dir(),
        chrono::Utc::now().timestamp(),
    );
    let mut value = serde_json::json!({
        "rpc_settings":rpc_settings,
        "restart":restart,
        "turned_off":turned_off,
        "identity":identity,"scope":expected,"configured":cfg.is_some(),"scope_configured":covered,
        "desired_revision":desired,"applied_revision":cycle.as_ref().filter(|_|live).map(|c|&c.config_digest),
        "application":if applied {"applied"} else if cfg.is_some(){"unverified"} else {"not_configured"},
        "settings":cfg.as_ref().map(LocalSettings::from),
        "process":process,"healthy":healthy,"cycle_healthy":cycle_healthy,"cycle":cycle,
        "covered_safes":cfg.as_ref().map(|c|c.machines.iter().map(|(name,m)|serde_json::json!({"name":name,"chain":m.chain,"safe":m.safe,"module":m.module})).collect::<Vec<_>>()).unwrap_or_default(),
        "restart_on_host_reboot":after_restart.by_itself(),
        "after_restart":after_restart,
        "stuck":stuck,
        "continuity":"Saved observations and cursors survive local apply and restart. New scopes start with their first verified cycle.",
        "policy_scope":"These process settings apply to every covered Safe. They do not change the signed mandate or on-chain controls. Absolute loss amounts use each Safe's accounting currency.",
        "next":if healthy {"Monitoring verified for this scope."} else if cycle_healthy {"A healthy cycle is observed for this scope, but saved settings are not verified as applied. Inspect the existing process configuration; do not start a duplicate."} else {"Verify guardian funding and prepare_watchdog for this exact Safe. Saved settings are not protection."}
    });
    if let Some(p) = pending {
        value["application"] = serde_json::json!("restart_pending");
        value["next"] = serde_json::json!(p.note);
    }
    Ok(value)
}

fn edited(before: &[u8], local: &LocalSettings) -> Result<Vec<u8>, String> {
    let mut document: toml::Value =
        toml::from_str(std::str::from_utf8(before).map_err(|_| "Invalid watchdog configuration")?)
            .map_err(|_| "Invalid watchdog configuration")?;
    let root = document
        .as_table_mut()
        .ok_or("Invalid watchdog configuration")?;
    root.insert(
        "poll_interval_s".into(),
        toml::Value::Integer(
            i64::try_from(local.poll_interval_s).map_err(|_| "Invalid poll interval")?,
        ),
    );
    match &local.max_window_loss {
        Some(value) => {
            root.insert("max_window_loss".into(), toml::Value::String(value.clone()));
        }
        None => {
            root.remove("max_window_loss");
        }
    }
    let breaker = root
        .entry("circuit_breaker")
        .or_insert_with(|| toml::Value::Table(Default::default()))
        .as_table_mut()
        .ok_or("Invalid watchdog configuration")?;
    breaker.insert(
        "bleed_threshold".into(),
        toml::Value::Float(local.bleed_threshold),
    );
    breaker.insert(
        "window_cooldown_multiple".into(),
        toml::Value::Integer(local.window_cooldown_multiple.into()),
    );
    breaker.insert(
        "max_bleeding_actions".into(),
        toml::Value::Integer(local.max_bleeding_actions.into()),
    );
    let after = toml::to_string(&document)
        .map_err(|_| "Could not encode watchdog settings")?
        .into_bytes();
    config::validate_reload(before, &after)?;
    Ok(after)
}

/// Caller holds Orbit send lock; StartupLock serializes with launch/extension.
/// An active capable daemon applies at its next poll boundary, keeping history.
pub fn apply(settings: &Settings, edit: Edit) -> Result<serde_json::Value, String> {
    let expected = scope(settings, &edit.identity)?;
    let state = settings.state_dir();
    let _startup = runtime::StartupLock::acquire(&state)?;
    let before =
        saved(settings)?.ok_or("Prepare the watchdog before editing its local settings")?;
    if runtime::digest(&before) != edit.revision {
        return Err("Watchdog settings changed; refresh before applying".into());
    }
    if !config::parse(&before)?
        .scopes(expected.guardian)?
        .contains(&expected)
    {
        return Err("The selected Safe is not covered by this watchdog configuration".into());
    }
    let cycle = runtime::load(&state);
    let live = cycle.as_ref().is_some_and(runtime::Cycle::live);
    let _stopped_guard = if live {
        let cycle = cycle.as_ref().expect("live cycle");
        if cycle.local_settings_version != Some(1) {
            return Err("Update the running watchdog before applying local settings".into());
        }
        if !cycle.scopes.contains(&expected) {
            return Err("The running watchdog does not cover this exact Safe and guardian".into());
        }
        if cycle.config_digest != edit.revision {
            return Err("A watchdog configuration change is still pending; wait for its cycle before applying another".into());
        }
        None
    } else {
        Some(runtime::RuntimeLock::acquire(&state)?)
    };
    let after = edited(&before, &edit.settings)?;
    if saved(settings)?.as_deref() != Some(before.as_slice()) {
        return Err("Watchdog settings changed before apply".into());
    }
    config::save(&runtime::directory(&state).join("watchdog.toml"), &after)?;
    overview(settings, &edit.identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// S-L4: a raise too small for f64 to see is still a raise.
    #[test]
    fn loss_limits_compare_exactly() {
        use std::cmp::Ordering::*;
        assert_eq!(
            decimal_cmp("123456789012345678999", "123456789012345678901"),
            Some(Greater)
        );
        assert_eq!(decimal_cmp("1.50", "1.5"), Some(Equal));
        assert_eq!(decimal_cmp("001.2", "1.19"), Some(Greater));
        assert_eq!(decimal_cmp("0.1", ".1"), Some(Equal));
        assert_eq!(decimal_cmp("1e3", "1"), None);
        assert_eq!(decimal_cmp("-1", "1"), None);
    }
    fn fixture(state: &std::path::Path) -> (Settings, Identity, Vec<u8>) {
        let safe = Address::repeat_byte(1);
        let module = Address::repeat_byte(2);
        let guardian = Address::repeat_byte(3);
        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "safes":{"test":{"chain":"base","safe":safe,"module":module,"guardian_address":guardian}},
            "rpc_urls":{"base":"http://127.0.0.1:1/test-private-canary"}
        })).unwrap();
        settings.state_dir = Some(state.into());
        let identity = Identity {
            safe: "test".into(),
            expected_safe: safe,
            expected_chain_id: 8453,
        };
        let bytes = crate::onboard::working_kit::render_watchdog_toml(
            &settings.rpc_urls,
            &[("test".into(), "base".into(), module, safe)],
            &state.join("guardian.json"),
        )
        .into_bytes();
        (settings, identity, bytes)
    }
    #[test]
    fn missing_config_read_is_private_and_does_not_create_state() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("absent");
        let (settings, identity, _) = fixture(&state);
        let value = overview(&settings, &identity).unwrap();
        assert_eq!(value["configured"], false);
        assert_eq!(value["healthy"], false);
        assert!(!state.exists());
        assert!(!value.to_string().contains("test-private-canary"));
        let wrong = Identity {
            expected_chain_id: 1,
            ..identity
        };
        assert!(overview(&settings, &wrong).is_err());
        assert!(!state.exists());
    }
    #[test]
    fn observed_cycle_and_saved_configuration_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let (settings, identity, before) = fixture(dir.path());
        let exact = scope(&settings, &identity).unwrap();
        runtime::record(
            dir.path(),
            &runtime::digest(&before),
            vec![exact.clone()],
            None,
        )
        .unwrap();
        let value = overview(&settings, &identity).unwrap();
        assert_eq!(value["cycle_healthy"], true);
        assert_eq!(value["healthy"], false);
        assert_eq!(value["configured"], false);
        config::save(
            &runtime::directory(dir.path()).join("watchdog.toml"),
            &before,
        )
        .unwrap();
        assert_eq!(overview(&settings, &identity).unwrap()["healthy"], true);
        let wrong = runtime::Scope {
            chain_id: 1,
            ..exact
        };
        runtime::record(dir.path(), &runtime::digest(&before), vec![wrong], None).unwrap();
        let value = overview(&settings, &identity).unwrap();
        assert_eq!(value["cycle_healthy"], false);
        assert_eq!(value["healthy"], false);
    }

    #[test]
    fn apply_preserves_authority_and_checks_revision_and_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let (settings, identity, before) = fixture(dir.path());
        let path = runtime::directory(dir.path()).join("watchdog.toml");
        config::save(&path, &before).unwrap();
        let mut local = LocalSettings::from(&config::parse(&before).unwrap());
        local.poll_interval_s = 5;
        local.max_window_loss = Some("12.5".into());
        let mut edit = Edit {
            confirm: None,
            signature: None,
            signer_address: None,
            identity: identity.clone(),
            revision: "stale".into(),
            settings: local,
        };
        assert!(apply(&settings, edit.clone()).is_err());
        assert_eq!(config::read(&path).unwrap(), before);
        edit.revision = runtime::digest(&before);
        edit.settings.bleed_threshold = 0.0;
        assert!(apply(&settings, edit.clone()).is_err());
        assert_eq!(config::read(&path).unwrap(), before);
        edit.settings.bleed_threshold = 0.7;
        let value = apply(&settings, edit).unwrap();
        let after = config::read(&path).unwrap();
        assert!(config::validate_reload(&before, &after).is_ok());
        assert!(config::validate_extension(&before, &after).is_err());
        assert_eq!(value["settings"]["poll_interval_s"], 5);
        assert_eq!(value["settings"]["max_window_loss"], "12.5");
        assert_eq!(value["healthy"], false);
        assert_eq!(value["application"], "unverified");
        assert!(!value.to_string().contains("test-private-canary"));
        let altered = String::from_utf8(after)
            .unwrap()
            .replace("guardian.json", "other.json");
        assert!(config::validate_reload(&before, altered.as_bytes()).is_err());
    }
    #[test]
    fn saved_apply_is_pending_until_fresh_same_process_acknowledges_digest() {
        let dir = tempfile::tempdir().unwrap();
        let (settings, identity, before) = fixture(dir.path());
        let path = runtime::directory(dir.path()).join("watchdog.toml");
        config::save(&path, &before).unwrap();
        let exact = scope(&settings, &identity).unwrap();
        runtime::record(
            dir.path(),
            &runtime::digest(&before),
            vec![exact.clone()],
            None,
        )
        .unwrap();
        assert_eq!(overview(&settings, &identity).unwrap()["healthy"], true);
        let mut local = LocalSettings::from(&config::parse(&before).unwrap());
        local.max_bleeding_actions = 4;
        let value = apply(
            &settings,
            Edit {
                confirm: None,
                signature: None,
                signer_address: None,
                identity: identity.clone(),
                revision: runtime::digest(&before),
                settings: local.clone(),
            },
        )
        .unwrap();
        assert_eq!(value["application"], "unverified");
        assert_eq!(value["healthy"], false);
        let after = config::read(&path).unwrap();
        assert!(
            apply(
                &settings,
                Edit {
                    confirm: None,
                    signature: None,
                    signer_address: None,
                    identity: identity.clone(),
                    revision: runtime::digest(&after),
                    settings: local
                }
            )
            .is_err()
        );
        runtime::record(dir.path(), &runtime::digest(&after), vec![exact], None).unwrap();
        assert_eq!(overview(&settings, &identity).unwrap()["healthy"], true);
    }

    /// Triage item 6: `restart_required` names the step that clears it; other statuses don't.
    #[test]
    fn restart_required_names_restart_watchdog_with_its_call_args() {
        let mut rpc =
            serde_json::json!({"status": "restart_required", "affected_chains": ["mainnet"]});
        with_rpc_next(&mut rpc);
        let next = rpc["next"].as_str().unwrap();
        assert!(next.contains("restart_watchdog") && next.contains("restart.call_args"));
        assert!(!next.contains("http"));
        for status in ["matches", "restart_pending", "unavailable"] {
            let mut rpc = serde_json::json!({"status": status});
            with_rpc_next(&mut rpc);
            assert!(rpc.get("next").is_none(), "{status}");
        }
    }
}
