//! The RPC usage mode: how often Orbit's own background polling reads the user's connection.
//! `low` every 300 s, `medium` every 60 s (the default), `high` every 20 s.
//!
//! The mode sets how old a portfolio reading may be before an ask reads it again
//! (`portfolio::on_demand_window_s`) and the background cadence of a Safe a fleet-wide limit
//! counts for another Safe (`poller::limit_feeding_safes`). Other Safes get one background
//! reading an hour (`poller::HISTORY_SAMPLE_S`).
//! It never covers the watchdog, which has its own settings, or any read before an action
//! (send-gate spot check, pre-send simulation, breaker and loss checks, staleness rule).
//!
//! An explicit `[mcp] poll_interval_s` (anything other than the 60 s default) wins over the mode.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::indexer::store::IndexerStore;

/// Name of the stored chat choice (a flag in the history database).
pub const FLAG: &str = "rpc_usage_mode";

/// The `[mcp] poll_interval_s` default, which `medium` equals.
pub const DEFAULT_POLL_INTERVAL_S: u64 = 60;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum RpcUsageMode {
    Low,
    #[default]
    Medium,
    High,
}

impl RpcUsageMode {
    /// The background poll cadence of this mode, in seconds.
    pub fn interval_s(self) -> u64 {
        match self {
            Self::Low => 300,
            Self::Medium => DEFAULT_POLL_INTERVAL_S,
            Self::High => 20,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

/// The mode in force: the chat choice when one is stored, else the config.
pub fn effective_mode(store: &IndexerStore, config: RpcUsageMode) -> RpcUsageMode {
    store
        .get_flag(FLAG)
        .ok()
        .flatten()
        .and_then(|v| RpcUsageMode::parse(&v))
        .unwrap_or(config)
}

/// Whether `[mcp] poll_interval_s` was set explicitly: present in the config (`set`), so an
/// explicit 60 counts too, or any value other than the default. An explicit value wins over the mode.
pub fn poll_interval_is_explicit(set: bool, poll_interval_s: u64) -> bool {
    set || poll_interval_s != DEFAULT_POLL_INTERVAL_S
}

/// How often the background refresh runs: an explicit `poll_interval_s` wins,
/// otherwise the mode's number.
pub fn background_interval_s(set: bool, poll_interval_s: u64, mode: RpcUsageMode) -> u64 {
    if poll_interval_is_explicit(set, poll_interval_s) {
        poll_interval_s
    } else {
        mode.interval_s()
    }
}

/// Plain words for the mode in force.
pub fn words(mode: RpcUsageMode, explicit_interval: bool) -> String {
    if explicit_interval {
        return "Your settings file sets how often Orbit checks your accounts, so that choice \
                is used and the usage setting has no effect until it is removed."
            .into();
    }
    match mode {
        RpcUsageMode::Low => {
            "Orbit checks your accounts less often to save your connection's free allowance."
        }
        RpcUsageMode::Medium => "Orbit checks your accounts at its usual pace.",
        RpcUsageMode::High => {
            "Orbit checks your accounts more often, so what you see is fresher. This uses more \
             of your connection's allowance."
        }
    }
    .into()
}

/// A gentle suggestion when a free connection says "too many requests" (429).
/// Never switches anything; only said while the mode is not already low.
pub fn suggestion(mode: RpcUsageMode, recent_errors: &[&str]) -> Option<String> {
    if mode == RpcUsageMode::Low || !recent_errors.iter().any(|e| says_too_many_requests(e)) {
        return None;
    }
    Some(
        "Orbit can check your accounts less often to save your connection's free allowance; \
         ask your agent. Nothing changes unless you say so."
            .into(),
    )
}

fn says_too_many_requests(e: &str) -> bool {
    let l = e.to_ascii_lowercase();
    l.contains("too many requests")
        || l.contains("rate limit")
        || l.contains("rate-limit")
        || crate::fork_diagnosis::has_429_token(&l)
}

/// The block shown in health_check and get_onboarding_status.
pub fn report(
    mode: RpcUsageMode,
    chat_choice: bool,
    poll_interval_set: bool,
    poll_interval_s: u64,
    recent_errors: &[&str],
) -> Value {
    let explicit = poll_interval_is_explicit(poll_interval_set, poll_interval_s);
    let mut v = json!({
        "mode": mode.as_str(),
        "source": if chat_choice { "chat" } else { "config" },
        "checks_every_s": background_interval_s(poll_interval_set, poll_interval_s, mode),
        "poll_interval_overrides_mode": explicit,
        "note": words(mode, explicit),
    });
    if let Some(s) = suggestion(mode, recent_errors) {
        v["suggestion"] = json!(s);
        // Agent-facing only: the user text above names no tool.
        v["suggestion_for_agent"] = json!(
            "If the owner agrees, call set_rpc_usage_mode with mode low. Never switch it on your own."
        );
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_modes_have_the_owners_numbers_and_medium_is_the_default() {
        assert_eq!(RpcUsageMode::Low.interval_s(), 300);
        assert_eq!(RpcUsageMode::Medium.interval_s(), 60);
        assert_eq!(RpcUsageMode::High.interval_s(), 20);
        assert_eq!(RpcUsageMode::default(), RpcUsageMode::Medium);
        assert_eq!(
            RpcUsageMode::Medium.interval_s(),
            crate::settings::McpSection::default().poll_interval_s
        );
        assert_eq!(RpcUsageMode::parse(" HIGH "), Some(RpcUsageMode::High));
        assert_eq!(RpcUsageMode::parse("fast"), None);
    }

    #[test]
    fn the_background_pace_follows_the_mode_unless_the_config_sets_one() {
        for (mode, want) in [
            (RpcUsageMode::Low, 300),
            (RpcUsageMode::Medium, 60),
            (RpcUsageMode::High, 20),
        ] {
            assert_eq!(background_interval_s(false, 60, mode), want);
        }
        // An explicit poll_interval_s wins in every mode.
        assert_eq!(background_interval_s(false, 15, RpcUsageMode::Low), 15);
        assert_eq!(background_interval_s(false, 45, RpcUsageMode::High), 45);
        // Present in the config at 60: explicit, so it wins too.
        assert_eq!(background_interval_s(true, 60, RpcUsageMode::Low), 60);
        assert_eq!(background_interval_s(true, 60, RpcUsageMode::High), 60);
    }

    #[test]
    fn a_chat_choice_persists_in_the_database_and_beats_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        {
            let s = IndexerStore::open(&path).unwrap();
            assert_eq!(
                effective_mode(&s, RpcUsageMode::Medium),
                RpcUsageMode::Medium
            );
            assert_eq!(effective_mode(&s, RpcUsageMode::High), RpcUsageMode::High);
            s.set_flag(FLAG, "low").unwrap();
        }
        // A restart: a fresh handle on the same file.
        let s = IndexerStore::open(&path).unwrap();
        assert_eq!(effective_mode(&s, RpcUsageMode::High), RpcUsageMode::Low);
        s.set_flag(FLAG, "garbage").unwrap();
        assert_eq!(effective_mode(&s, RpcUsageMode::High), RpcUsageMode::High);
    }

    #[test]
    fn the_config_key_reads_lowercase_names_and_defaults_to_medium() {
        let s: crate::settings::McpSection = toml::from_str("rpc_usage_mode = \"low\"").unwrap();
        assert_eq!(s.rpc_usage_mode, RpcUsageMode::Low);
        let s: crate::settings::McpSection = toml::from_str("").unwrap();
        assert_eq!(s.rpc_usage_mode, RpcUsageMode::Medium);
        assert!(
            toml::from_str::<crate::settings::McpSection>("rpc_usage_mode = \"fast\"").is_err()
        );
    }

    #[test]
    fn the_words_are_plain_and_a_429_only_suggests_low() {
        let low = report(RpcUsageMode::Low, true, false, 60, &[]);
        assert_eq!(
            low["note"],
            "Orbit checks your accounts less often to save your connection's free allowance."
        );
        assert_eq!(low["checks_every_s"], 300);
        assert!(low.get("suggestion").is_none());
        let limited = ["rpc error: HTTP 429 Too Many Requests"];
        let med = report(RpcUsageMode::Medium, false, false, 60, &limited);
        let said = med["suggestion"].as_str().unwrap();
        assert!(said.contains("less often") && !said.contains("set_rpc_usage_mode"));
        assert!(
            med["suggestion_for_agent"]
                .as_str()
                .unwrap()
                .contains("set_rpc_usage_mode")
        );
        // Said once low is already on? No.
        assert!(
            report(RpcUsageMode::Low, false, false, 60, &limited)
                .get("suggestion")
                .is_none()
        );
        // A block number that merely contains 429 is not a rate limit.
        assert!(suggestion(RpcUsageMode::High, &["block 14290001 unavailable"]).is_none());
        let explicit = report(RpcUsageMode::Low, true, true, 15, &[]);
        assert_eq!(explicit["poll_interval_overrides_mode"], true);
        assert_eq!(explicit["checks_every_s"], 15);
        assert!(explicit["note"].as_str().unwrap().contains("settings file"));
    }

    /// An explicit `poll_interval_s = 60` in the file is explicit; absent is not.
    #[test]
    fn a_poll_interval_present_in_the_file_is_explicit_even_at_60() {
        let dir = tempfile::tempdir().unwrap();
        let load = |body: &str| {
            let path = dir.path().join("config.toml");
            std::fs::write(&path, body).unwrap();
            crate::settings::Settings::load_allowing_no_safes_from(&path).unwrap()
        };
        assert!(load("[mcp]\npoll_interval_s = 60\n").mcp.poll_interval_set);
        assert!(
            !load("[mcp]\nrpc_usage_mode = \"low\"\n")
                .mcp
                .poll_interval_set
        );
        let m = load("[mcp]\npoll_interval_s = 60\nrpc_usage_mode = \"low\"\n").mcp;
        assert_eq!(
            background_interval_s(m.poll_interval_set, m.poll_interval_s, m.rpc_usage_mode),
            60
        );
    }

    /// The watchdog has its own settings and speed; it never reads the mode.
    #[test]
    fn the_watchdog_never_reads_the_mode() {
        for file in [
            "src/bin/watchdog.rs",
            "src/watchdog_config.rs",
            "src/watchdog_settings.rs",
        ] {
            let text = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file),
            )
            .unwrap();
            assert!(
                !text.contains("rpc_usage") && !text.contains("RpcUsageMode"),
                "{file} must not depend on the RPC usage mode"
            );
        }
    }
}
