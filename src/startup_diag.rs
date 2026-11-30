//! One structured stderr line at startup, for host connection problems: a
//! host that shows Orbit "connected" with zero tools is diagnosed from it. Names and presence only — never an environment VALUE,
//! because RPC URLs and passphrases travel in the environment.

use std::io::IsTerminal;

pub struct StartupFacts {
    /// `normal` or `diagnostic`.
    pub mode: &'static str,
    /// `acting`, `observing` or `none`.
    pub role: String,
    pub holder_pid: Option<u32>,
    pub tool_count: usize,
    /// Serialized `tools/list` size; None where it is not measured
    /// (diagnostic mode), reported as null rather than a misleading `0`.
    pub tools_list_bytes: Option<usize>,
}

/// This process's environment as lossy UTF-8 pairs. Never panics on a
/// non-UTF-8 name or value (`std::env::vars()` does, and on the startup path
/// that would stop the server before it serves).
pub fn env_snapshot() -> Vec<(String, String)> {
    env_pairs(std::env::vars_os())
}

/// [`env_snapshot`] over any `(name, value)` source.
pub fn env_pairs(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(String, String)> {
    vars.into_iter()
        .map(|(n, v)| {
            (
                n.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// Log the one startup diagnostics line (stderr, through tracing), from the
/// real environment. The single entry point for startup and promotion.
pub fn log(facts: &StartupFacts) {
    let line = report(facts, &env_snapshot());
    tracing::info!("startup diagnostics {line}");
}

pub fn report(facts: &StartupFacts, env: &[(String, String)]) -> serde_json::Value {
    let has = |k: &str| env.iter().any(|(n, _)| n == k);
    let path_entries = env
        .iter()
        .find(|(n, _)| n == "PATH")
        .map(|(_, v)| std::env::split_paths(v).count());
    let mut orbit_names: Vec<&str> = env
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| n.starts_with("ORBIT_"))
        .collect();
    orbit_names.sort_unstable();
    serde_json::json!({
        "version": crate::BUILD_IDENTITY,
        "mode": facts.mode,
        "cwd": std::env::current_dir().ok().map(|p| p.display().to_string()),
        "config_path": crate::settings::config_path_display(),
        "state_dir": crate::settings::state_dir().display().to_string(),
        "role": facts.role,
        "holder_pid": facts.holder_pid,
        "tool_count": facts.tool_count,
        "tools_list_bytes": facts.tools_list_bytes,
        "isatty": {
            "stdin": std::io::stdin().is_terminal(),
            "stdout": std::io::stdout().is_terminal(),
            "stderr": crate::stderr_scrub::stderr_was_terminal().unwrap_or_else(|| std::io::stderr().is_terminal()),
        },
        "env": {
            "HOME": has("HOME"),
            "XDG_CONFIG_HOME": has("XDG_CONFIG_HOME"),
            "PATH_entries": path_entries,
            "ORBIT_names": orbit_names,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_env_vars_and_never_carries_a_value() {
        let env = vec![
            ("HOME".to_string(), "/home/someone".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            (
                "ORBIT_KEYSTORE_PASSPHRASE".to_string(),
                "probe-value-7f3a".to_string(),
            ),
            (
                "ORBIT__RPC_URLS__BASE".to_string(),
                "https://rpc.invalid/key-7f3a".to_string(),
            ),
            ("AWS_SECRET_ACCESS_KEY".to_string(), "aws-7f3a".to_string()),
        ];
        let facts = StartupFacts {
            mode: "normal",
            role: "acting".into(),
            holder_pid: None,
            tool_count: 3,
            tools_list_bytes: Some(1234),
        };
        let line = report(&facts, &env).to_string();
        assert!(line.contains("ORBIT_KEYSTORE_PASSPHRASE"), "{line}");
        assert!(line.contains("ORBIT__RPC_URLS__BASE"), "{line}");
        assert!(!line.contains("7f3a"), "a value leaked: {line}");
        assert!(
            !line.contains("AWS_SECRET_ACCESS_KEY"),
            "only ORBIT_ names are listed: {line}"
        );
        assert!(
            !line.contains("/home/someone"),
            "HOME is presence only: {line}"
        );
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["tool_count"], 3);
        assert_eq!(v["tools_list_bytes"], 1234);
        assert_eq!(v["env"]["PATH_entries"], 2);
        assert_eq!(v["env"]["HOME"], true);
    }

    /// A non-UTF-8 environment variable (name or value) must never stop the
    /// server: `std::env::vars()` panics on one, so the snapshot is lossy.
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_environment_never_panics_the_diagnostics() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let pairs = env_pairs(vec![
            (
                OsString::from("ORBIT_OK"),
                OsString::from_vec(vec![0xff, 0xfe]),
            ),
            (OsString::from_vec(vec![b'X', 0xff]), OsString::from("v")),
            (OsString::from("PATH"), OsString::from("/a:/b:/c")),
        ]);
        assert_eq!(pairs.len(), 3);
        let facts = StartupFacts {
            mode: "normal",
            role: "acting".into(),
            holder_pid: None,
            tool_count: 1,
            tools_list_bytes: Some(10),
        };
        let v = report(&facts, &pairs);
        assert_eq!(v["env"]["ORBIT_names"], serde_json::json!(["ORBIT_OK"]));
        assert_eq!(v["env"]["PATH_entries"], 3);
        // And the real environment snapshot is total.
        let _ = env_snapshot();
    }

    /// Diagnostic mode has no measured `tools/list`: the size is null, never
    /// a `0` that reads as "the list is empty" in the line meant to diagnose
    /// zero-tool hosts.
    #[test]
    fn an_unmeasured_tools_list_is_null_not_zero() {
        let facts = StartupFacts {
            mode: "diagnostic",
            role: "none".into(),
            holder_pid: None,
            tool_count: 1,
            tools_list_bytes: None,
        };
        let v = report(&facts, &[]);
        assert!(v["tools_list_bytes"].is_null(), "{v}");
    }
}
