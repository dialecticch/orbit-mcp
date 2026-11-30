//! Where an action runs: `live` (the real chain, the default) or `fork` (a practice copy,
//! only when Orbit runs with `--dev`). `mainnet` and `dev` are accepted as aliases.
use serde::{Deserialize, Serialize};

use crate::writes::ExecTarget;

/// The one plain line every practice-run result carries.
pub const PRACTICE_RUN_LINE: &str = "Practice run on a test copy; no money moved.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunOn {
    #[serde(alias = "mainnet")]
    Live,
    #[serde(alias = "dev")]
    Fork,
}

impl schemars::JsonSchema for RunOn {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "RunOn".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "enum": ["live", "fork", "mainnet", "dev"],
            "description": "live (default) acts on the real chain; fork is a practice copy and is only available when Orbit runs in developer mode. mainnet and dev are accepted aliases."
        })
    }
}

impl RunOn {
    /// Default live; fork only when the server runs with `--dev`.
    pub fn resolve(requested: Option<RunOn>, dev_mode: bool) -> RunOn {
        requested.unwrap_or(if dev_mode { RunOn::Fork } else { RunOn::Live })
    }
    pub fn exec_target(self) -> ExecTarget {
        match self {
            RunOn::Live => ExecTarget::Mainnet,
            RunOn::Fork => ExecTarget::Dev,
        }
    }
    pub fn from_target(t: ExecTarget) -> RunOn {
        match t {
            ExecTarget::Mainnet => RunOn::Live,
            ExecTarget::Dev => RunOn::Fork,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            RunOn::Live => "live",
            RunOn::Fork => "fork",
        }
    }
}

/// Executing on a fork outside `--dev` is refused. Simulation on a fork
/// stays allowed; it persists nothing but a receipt.
pub fn authorize(run_on: RunOn, dev_mode: bool) -> crate::Result<()> {
    if run_on == RunOn::Fork && !dev_mode {
        // The caller's `target`, not Orbit's configuration.
        return Err(crate::Error::InputRefused {
            code: "practice_run_unavailable",
            message: "Practice runs on a test copy are only available when Orbit runs in \
                      developer mode. Nothing was sent. To act on the live Safe, leave `target` out."
                .into(),
        });
    }
    Ok(())
}

/// Every simulate/execute result says where it ran.
pub fn annotate(value: &mut serde_json::Value, run_on: RunOn) {
    if let Some(obj) = value.as_object_mut() {
        obj.insert("ran_on".into(), serde_json::json!(run_on.label()));
        if run_on == RunOn::Fork {
            obj.insert("practice_run".into(), serde_json::json!(PRACTICE_RUN_LINE));
        }
    }
}

/// Where a stored execution result ran, in the persisted `mainnet`/`dev` vocabulary.
const RAN_KEY: &str = "target";

/// Record on a stored execution result where it ran, so a replay can say so.
pub fn stamp(stored: &mut serde_json::Value, run_on: RunOn) {
    if let Some(obj) = stored.as_object_mut() {
        obj.insert(
            RAN_KEY.into(),
            serde_json::json!(run_on.exec_target().label()),
        );
    }
}

/// Where a stored execution result says it ran; `None` for a row that did not record it.
pub fn recorded(result_json: &str) -> Option<RunOn> {
    let v: serde_json::Value = serde_json::from_str(result_json).ok()?;
    serde_json::from_value(v.get(RAN_KEY)?.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_target_is_live_and_fork_only_under_dev() {
        assert_eq!(RunOn::resolve(None, false), RunOn::Live);
        assert_eq!(RunOn::resolve(None, true), RunOn::Fork);
        assert_eq!(RunOn::resolve(Some(RunOn::Live), true), RunOn::Live);
        assert_eq!(RunOn::resolve(Some(RunOn::Fork), false), RunOn::Fork);
    }

    #[test]
    fn legacy_names_stay_accepted_as_aliases() {
        for (raw, want) in [
            ("\"live\"", RunOn::Live),
            ("\"mainnet\"", RunOn::Live),
            ("\"fork\"", RunOn::Fork),
            ("\"dev\"", RunOn::Fork),
        ] {
            assert_eq!(serde_json::from_str::<RunOn>(raw).unwrap(), want, "{raw}");
        }
        assert!(serde_json::from_str::<RunOn>("\"base\"").is_err());
        assert_eq!(serde_json::to_string(&RunOn::Live).unwrap(), "\"live\"");
    }

    #[test]
    fn the_schema_lists_every_accepted_name() {
        let schema = serde_json::to_value(schemars::schema_for!(RunOn)).unwrap();
        let names: Vec<&str> = schema["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(names, ["live", "fork", "mainnet", "dev"]);
    }

    #[test]
    fn fork_execution_is_refused_outside_developer_mode() {
        let e = authorize(RunOn::Fork, false).unwrap_err();
        // The caller's `target`, coded as such.
        assert!(matches!(
            e,
            crate::Error::InputRefused {
                code: "practice_run_unavailable",
                ..
            }
        ));
        let err = e.to_string();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(
            err.starts_with(
                "Practice runs on a test copy are only available when Orbit runs in developer mode."
            ),
            "{err}"
        );
        assert!(!err.contains("http"), "no URLs in refusals: {err}");
        authorize(RunOn::Fork, true).unwrap();
        authorize(RunOn::Live, false).unwrap();
    }

    #[test]
    fn results_say_where_they_ran_and_a_fork_says_nothing_moved() {
        let mut v = serde_json::json!({"status": "success"});
        annotate(&mut v, RunOn::Fork);
        assert_eq!(v["ran_on"], "fork");
        assert_eq!(v["practice_run"], PRACTICE_RUN_LINE);
        let mut v = serde_json::json!({"status": "success"});
        annotate(&mut v, RunOn::Live);
        assert_eq!(v["ran_on"], "live");
        assert!(v.get("practice_run").is_none());
    }

    #[test]
    fn mapping_to_the_library_target_is_lossless() {
        for r in [RunOn::Live, RunOn::Fork] {
            assert_eq!(RunOn::from_target(r.exec_target()), r);
        }
        assert_eq!(RunOn::Live.exec_target(), ExecTarget::Mainnet);
        assert_eq!(RunOn::Fork.exec_target(), ExecTarget::Dev);
    }

    /// A stored result remembers where it ran, in the persisted
    /// `mainnet`/`dev` vocabulary; an unmarked row says nothing.
    #[test]
    fn a_stored_result_remembers_where_it_ran() {
        for r in [RunOn::Live, RunOn::Fork] {
            let mut v = serde_json::json!({"status": "success"});
            stamp(&mut v, r);
            assert_eq!(v["target"], r.exec_target().label());
            assert_eq!(recorded(&v.to_string()), Some(r));
        }
        assert_eq!(recorded("{\"status\":\"success\"}"), None);
        assert_eq!(recorded("not json"), None);
    }
}
