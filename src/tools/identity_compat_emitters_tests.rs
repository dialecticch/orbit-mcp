//! No next step Orbit emits, for any tool, uses an older identity shape.
//!
//! The SOURCE half scans production `"tool": "<name>"` literals and the `"args"` beside them,
//! plus every insertion of an older key into arguments. The RUNTIME half builds the next steps
//! assembled at run time and puts each through the boundary.
use super::*;
use std::path::{Path, PathBuf};

/// Production sources: test files and inline test modules are left out
/// (their fixtures use the older shapes on purpose), as is this module,
/// which names them to translate them.
fn production_sources() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                if !p.ends_with("web") {
                    stack.push(p);
                }
                continue;
            }
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if !name.ends_with(".rs")
                || name.ends_with("_tests.rs")
                || name == "tests.rs"
                || name == "identity_compat.rs"
            {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            // Inline test modules sit at the end of a file.
            let cut = ["#[cfg(test)]", "#[cfg(all(test"]
                .iter()
                .filter_map(|m| text.find(m))
                .min()
                .unwrap_or(text.len());
            out.push((p, text[..cut].to_string()));
        }
    }
    out
}

/// The balanced `{...}` starting at `from` (which must be `{`).
fn braced(text: &str, from: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.get(from) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    for (i, b) in bytes.iter().enumerate().skip(from) {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[from..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Every older key a next step written in `text` passes to a table tool.
fn scan_text(label: &str, text: &str) -> Vec<String> {
    let tool_re = regex::Regex::new(r#""tool"\s*:\s*"([a-z_]+)""#).unwrap();
    let args_re = regex::Regex::new(r#""(?:args|arguments)"\s*:\s*"#).unwrap();
    let mut found = Vec::new();
    for m in tool_re.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let tool = &m[1];
        let Some(f) = family(tool) else { continue };
        // The args written for THIS tool: before the next "tool" literal.
        let rest = &text[whole.end()..];
        let window = &rest[..rest.find("\"tool\"").unwrap_or(rest.len()).min(1200)];
        let Some(a) = args_re.find(window) else {
            continue;
        };
        let Some(args) = braced(window, a.end()) else {
            continue; // a variable: built at run time, the runtime half covers it
        };
        for old in old_forms(f) {
            let key = format!("\"{}\"", old.key);
            if args.contains(&format!("{key}:")) || args.contains(&format!("{key} :")) {
                let line = text[..whole.start()].lines().count() + 1;
                found.push(format!("{label}:{line}: {tool} args pass `{}`", old.key));
            }
        }
    }
    // Arguments assigned whole (`x["next_action"]["args"] = json!({...})`):
    // the tool is set elsewhere, so any older object key is reported.
    for (i, _) in text
        .match_indices("[\"args\"] = ")
        .chain(text.match_indices("[\"arguments\"] = "))
    {
        let after = &text[i..];
        let Some(open) = after.find('{').filter(|o| *o < 40) else {
            continue;
        };
        if let Some(args) = braced(after, open) {
            for old in ["\"identity\":", "\"scope\":", "\"setup_scope\":"] {
                if args.contains(old) {
                    let line = text[..i].lines().count() + 1;
                    found.push(format!("{label}:{line}: next-step args assign {old}"));
                }
            }
        }
    }
    // Arguments assembled by insertion.
    for old in ["setup_scope", "identity"] {
        for pat in [
            format!("args.insert(\"{old}\""),
            format!("[\"args\"][\"{old}\"] ="),
            format!("[\"arguments\"][\"{old}\"] ="),
            format!("select_args[\"{old}\"]"),
        ] {
            for (i, _) in text.match_indices(&pat) {
                let line = text[..i].lines().count() + 1;
                found.push(format!(
                    "{label}:{line}: inserts `{old}` into next-step args"
                ));
            }
        }
    }
    found
}

#[test]
fn the_scanner_flags_an_older_shape_in_a_next_step() {
    let sample = r#"json!({"next_action": {"tool": "acquire_credential",
        "args": {"identity": identity, "revision": r}}})"#;
    assert_eq!(scan_text("sample", sample).len(), 1);
    let sample = r#"json!({"tool": "run_quick_setup", "args": {"chain": c, "setup_scope": s}})"#;
    assert_eq!(scan_text("sample", sample).len(), 1);
    let canonical = r#"json!({"tool": "acquire_credential", "args": {"safe": s, "revision": r}})"#;
    assert!(scan_text("sample", canonical).is_empty());
    // Outside the table the scanner says nothing.
    let other = r#"json!({"tool": "compose_root", "args": {"scope": x}})"#;
    assert!(scan_text("sample", other).is_empty());
    assert_eq!(
        scan_text("sample", r#"args.insert("setup_scope".into(), v)"#).len(),
        1
    );
    // The settings-only step.
    let assigned = r#"answer["next_action"]["args"] = serde_json::json!({
            "scope": {"safe": machine, "expected_safe": cfg.safe},
            "change": {}});"#;
    assert_eq!(scan_text("sample", assigned).len(), 1);
    // Next steps written with `arguments` are read too.
    let arguments = r#"json!({"tool": "acquire_credential", "arguments": {"identity": i}})"#;
    assert_eq!(scan_text("sample", arguments).len(), 1);
    let assigned = r#"step["arguments"] = json!({"setup_scope": s});"#;
    assert_eq!(scan_text("sample", assigned).len(), 1);
}

#[test]
fn no_production_next_step_passes_an_older_identity_shape() {
    let sources = production_sources();
    assert!(sources.len() > 50, "the source walk is broken");
    let mut found = Vec::new();
    for (path, text) in &sources {
        found.extend(scan_text(&path.display().to_string(), text));
    }
    assert!(
        found.is_empty(),
        "next steps that teach an older identity shape:\n{}",
        found.join("\n")
    );
}

/// Every `{"tool", "args"}` object anywhere in `v`.
#[cfg(feature = "write")]
fn steps(v: &Value, out: &mut Vec<(String, Value)>) {
    match v {
        Value::Object(o) => {
            if let (Some(tool), Some(args)) = (o.get("tool").and_then(Value::as_str), o.get("args"))
            {
                out.push((tool.to_string(), args.clone()));
            }
            o.values().for_each(|x| steps(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| steps(x, out)),
        _ => {}
    }
}

#[cfg(feature = "write")]
#[tokio::test]
async fn every_next_step_built_at_run_time_is_canonical() {
    use crate::onboard::setup_plan::{self, SetupStage};
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.settings();
    let mut emitted = Vec::new();
    // Setup remedies, with and without the Safe named.
    let who = setup_plan::stage_who(&settings, "mainnet", "demo");
    for stage in [
        SetupStage::BeforeReview,
        SetupStage::CompleteWithoutRoot,
        SetupStage::BoundInitialBatch,
        SetupStage::Rooted,
    ] {
        for who in [None, Some(&who)] {
            emitted.push(setup_plan::stage_refusal_data_for(stage, "mainnet", who));
            let e = super::super::compose_tools::checkout_zero_root_refusal(stage, "mainnet", who);
            emitted.push(e.data.unwrap_or_default());
        }
    }
    // The settings-only next step compose_root offers.
    let planned = crate::onboard::PlannedCalls {
        module_refusal: None,
        calls: vec![crate::owner_tx::OwnerCall {
            to: settings.machines["demo"].module,
            sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
            args: vec![],
            summary: "Price route".into(),
        }],
        covered: vec![],
        notes: vec![],
        dropped: vec![],
        nothing_to_do: false,
        aggregator_conflicts: vec![],
        cooldown_choice_needed: false,
        cooldown_unreadable: false,
    };
    emitted.push(super::super::compose_tools::with_settings_only_draft_args(
        super::super::compose_tools::settings_only_answer(
            "0x01",
            settings.machines["demo"].module,
            &planned,
        ),
        "demo",
        &settings.machines["demo"],
        1,
        vec!["dialectic/starter-kit".into()],
        None,
        None,
        None,
        None,
    ));
    // The setup refusal that hands back the Safe to name.
    let err =
        crate::onboard::setup_scope::validate_detailed(&settings, "mainnet", None).unwrap_err();
    if let Some(data) = err.data {
        if let Some(args) = data.get("args") {
            emitted.push(json!({"tool": "run_quick_setup", "args": args}));
        }
        emitted.push(data);
    }
    let mut found = Vec::new();
    for v in &emitted {
        steps(v, &mut found);
    }
    let mut checked = 0;
    for (tool, mut args) in found {
        if family(&tool).is_none() {
            continue;
        }
        if args.get("chain").is_none() && family(&tool) == Some(Family::Setup) {
            args["chain"] = json!("mainnet");
        }
        checked += 1;
        let n = normalize(|| settings.clone(), &tool, None, args.as_object());
        assert!(
            n.refusal
                .as_ref()
                .and_then(|e| e.data.as_ref())
                .is_none_or(|d| d["code"] != "identity_shape_removed"),
            "{tool}: {args} uses an older shape"
        );
    }
    assert!(checked >= 5, "only {checked} next steps were checked");
}
