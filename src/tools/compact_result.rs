//! What an agent is billed for, again on every later turn.
//!
//! Cuts on the MCP wire only (the owner console and Orbit's own
//! internal calls read the full, unchanged answers):
//!
//! - **Compact JSON.** A tool answer that is JSON is sent without
//!   indentation. Whitespace outside strings is the only thing removed, so
//!   key order, numbers and every string stay byte for byte what the tool
//!   wrote. One JSON text, no structured copy beside it.
//! - **A shorter `get_onboarding_status` for a finished setup.** Once setup
//!   is complete and verified, the finished setup steps (stages, per-chain
//!   receipts, the first-sitting questions) are left out by default; every
//!   other field, including all that can still change, is kept.
//!   `detail: true` returns the full picture, unchanged.
//! - **Short answers for the largest reads** (`get_portfolio`,
//!   `get_market_context`, `list_actions`, `health_check`, `package_health`),
//!   see [`super::short_answer`]; `detail: true` returns the full answer.
//! - **Pages** for the two that can still be far too long, see
//!   [`super::paged_answer`].
use rmcp::model::{CallToolResult, RawContent};
use serde_json::{Map, Value, json};

/// `text` without whitespace outside its strings, when it is one JSON value;
/// `None` when it isn't JSON (left as it is).
pub(crate) fn compact_json(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    serde_json::from_str::<serde::de::IgnoredAny>(trimmed).ok()?;
    let mut out = String::with_capacity(trimmed.len());
    let (mut in_string, mut escaped) = (false, false);
    for c in trimmed.chars() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if !c.is_ascii_whitespace() {
            out.push(c);
        }
    }
    Some(out)
}

/// Every JSON text answer in `result`, compacted.
pub(crate) fn compact_result(mut result: CallToolResult) -> CallToolResult {
    for content in result.content.iter_mut() {
        if let RawContent::Text(t) = &mut content.raw
            && let Some(compact) = compact_json(&t.text)
        {
            t.text = compact;
        }
    }
    result
}

/// What the short form tells the agent about itself.
pub(crate) const BRIEF_NOTE: &str = "Setup is finished, so the finished setup steps are left \
     out; everything that can still change (withdrawals to collect, a network being added, \
     activation steps, the first swap, protection) is here as usual. Pass detail=true for every \
     stage, receipt and check.";

/// Only the static setup history is dropped from a finished setup's short
/// form. Every other key is kept, so anything that can change without the
/// owner stays visible.
const SETUP_HISTORY: &[&str] = &[
    "stages",
    "quick_setup",
    "quick_setup_note",
    "ask_first",
    "onboarding_access",
    "initial_chain",
    "initial_chain_can_change",
    "initial_chain_superseded",
    "initial_corridor",
    "initial_setup",
    "onboarding_surface",
    "requested_onboarding_surface",
    "current_stage_id",
    "predicted_safe",
];

/// The short form of a full `get_onboarding_status` answer, only for a setup
/// that is complete and verified; `None` otherwise (the full answer stands).
pub(crate) fn onboarding_brief(full: &Value) -> Option<Value> {
    if full["ready"] != true
        || full["disposition"] != "ready"
        || full["completion"]["ready"] != true
    {
        return None;
    }
    let mut brief = full.as_object()?.clone();
    for key in SETUP_HISTORY {
        brief.remove(*key);
    }
    brief.insert("onboarding_complete".into(), json!(true));
    brief.insert("detail".into(), json!(false));
    brief.insert("brief_note".into(), json!(BRIEF_NOTE));
    Some(Value::Object(brief))
}

/// The wire's answer for one call: the short onboarding form where it
/// applies, then every JSON text compacted. Errors pass unchanged.
pub(crate) fn on_wire(
    tool: &str,
    args: Option<&Map<String, Value>>,
    outcome: Result<CallToolResult, rmcp::ErrorData>,
) -> Result<CallToolResult, rmcp::ErrorData> {
    let mut result = outcome?;
    let detail = args.and_then(|a| a.get("detail")) == Some(&Value::Bool(true));
    if tool == "get_onboarding_status" && !detail && result.is_error != Some(true) {
        for content in result.content.iter_mut() {
            if let RawContent::Text(t) = &mut content.raw
                && let Ok(full) = serde_json::from_str::<Value>(&t.text)
                && let Some(brief) = onboarding_brief(&full)
            {
                t.text = brief.to_string();
            }
        }
    }
    // The largest reads answer short unless `detail` (see `short_answer`).
    if super::short_answer::SHORT_TOOLS.contains(&tool) && !detail && result.is_error != Some(true)
    {
        for content in result.content.iter_mut() {
            if let RawContent::Text(t) = &mut content.raw
                && let Ok(full) = serde_json::from_str::<Value>(&t.text)
                && let Some(short) = super::short_answer::shorten(tool, args, &full)
            {
                t.text = short.to_string();
            }
        }
    }
    // What is still far too long to read comes in pages.
    if result.is_error != Some(true) && matches!(tool, "get_history" | "get_market_context") {
        for content in result.content.iter_mut() {
            if let RawContent::Text(t) = &mut content.raw
                && let Ok(full) = serde_json::from_str::<Value>(&t.text)
                && let Some(page) = super::paged_answer::page(tool, args, &full)?
            {
                t.text = page.to_string();
            }
        }
    }
    Ok(compact_result(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::Content;

    #[test]
    fn compact_json_drops_only_whitespace_outside_strings() {
        // A number past u64 travels as written, never through a float.
        let pretty = "{\n  \"z\": \"keeps  its   spaces\\nand \\\"quotes\\\" \\\\ \",\n  \"a\": [\n    1,\n    2.50,\n    340282366920938463463374607431768211455\n  ],\n  \"m\": {\n    \"nested\": [true, null]\n  }\n}";
        let compact = compact_json(pretty).unwrap();
        assert!(!compact.contains('\n'), "{compact}");
        // Order, numbers and strings exactly as written.
        assert!(
            compact.starts_with(r#"{"z":"keeps  its   spaces\nand \"quotes\" \\ ""#),
            "{compact}"
        );
        assert!(
            compact.contains("340282366920938463463374607431768211455"),
            "{compact}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&compact).unwrap(),
            serde_json::from_str::<Value>(pretty).unwrap()
        );
        assert!(compact.len() < pretty.len());
        // Not JSON, or plain text that happens to start with a brace: untouched.
        assert_eq!(compact_json("Nothing was sent."), None);
        assert_eq!(compact_json("{ not json"), None);
    }

    fn finished() -> Value {
        json!({
            "safe": "base-safe",
            "current": "free_complete",
            "ready": true,
            "disposition": "ready",
            "summary": "Setup is complete and verified.",
            "next": "Give the completion summary.",
            "completion": {"ready": true, "next": "Give the completion summary."},
            "stages": [{"id": "mandate_signed", "state": "done"}],
            "quick_setup": {"base": {"steps": []}},
            "recovery_backup": {"required": true, "saved_by_user": true},
            "rpc_reachable": {"chain": "base", "reachable": true},
            "paid_plan": {"state": "free", "next": "Ask before upgrading."},
        })
    }

    #[test]
    fn a_finished_setup_answers_the_short_form_by_default() {
        let call = |args: Value| {
            on_wire(
                "get_onboarding_status",
                args.as_object(),
                Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string_pretty(&finished()).unwrap(),
                )])),
            )
            .unwrap()
        };
        let text = |r: &CallToolResult| r.content[0].as_text().unwrap().text.clone();
        let brief: Value =
            serde_json::from_str(&text(&call(json!({"safe": "base-safe"})))).unwrap();
        assert_eq!(brief["onboarding_complete"], true);
        assert_eq!(brief["next"], "Give the completion summary.");
        assert_eq!(brief["completion"]["ready"], true);
        assert!(brief.get("stages").is_none() && brief.get("quick_setup").is_none());
        // Everything else is kept as is.
        assert_eq!(brief["paid_plan"], finished()["paid_plan"]);
        assert_eq!(brief["recovery_backup"], finished()["recovery_backup"]);
        assert_eq!(brief["rpc_reachable"], finished()["rpc_reachable"]);
        assert!(!brief["brief_note"].as_str().unwrap().contains("no need"));
        // detail=true: the full answer, only compacted.
        let full = text(&call(json!({"safe": "base-safe", "detail": true})));
        assert_eq!(serde_json::from_str::<Value>(&full).unwrap(), finished());
        assert!(!full.contains('\n'));
    }

    /// What can change after setup without the owner stays in the short form.
    #[test]
    fn what_can_still_change_stays_in_the_short_form() {
        let mut v = finished();
        for key in [
            "async_actions",
            "add_chain_in_progress",
            "setup_resume",
            "setup_resume_error",
            "activation_steps",
            "first_swap",
            "safe_health",
            "protection",
            "operator_funding",
        ] {
            v[key] = json!({"changes": key});
        }
        let brief = onboarding_brief(&v).unwrap();
        for key in [
            "async_actions",
            "add_chain_in_progress",
            "setup_resume",
            "setup_resume_error",
            "activation_steps",
            "first_swap",
            "safe_health",
            "protection",
            "operator_funding",
        ] {
            assert_eq!(brief[key], json!({"changes": key}), "{key}");
        }
    }

    #[test]
    fn an_unfinished_setup_keeps_the_full_answer() {
        for change in [
            ("ready", json!(false)),
            ("disposition", json!("blocked")),
            ("completion", json!({"ready": false})),
        ] {
            let mut v = finished();
            v[change.0] = change.1;
            assert!(onboarding_brief(&v).is_none(), "{v}");
        }
        // Another tool, or a refusal: never shortened.
        let other = on_wire(
            "health_check",
            None,
            Ok(CallToolResult::success(vec![Content::text(
                finished().to_string(),
            )])),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&other.content[0].as_text().unwrap().text).unwrap();
        assert!(v.get("stages").is_some());
    }
}
