//! `orbit-mcp <tool> --help`: a tool's own usage, rendered from the same
//! `input_schema` the MCP router advertises, so it cannot drift from what the
//! tool accepts (enum values included).

use rmcp::model::Tool;

/// Render one tool's help.
pub fn render(tool: &Tool) -> String {
    let name = tool.name.as_ref();
    let schema: &serde_json::Map<String, serde_json::Value> = &tool.input_schema;
    let root = serde_json::Value::Object(schema.clone());
    let props = schema.get("properties").and_then(|p| p.as_object());
    let required: Vec<&str> = schema
        .get("required")
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let mut out = String::new();
    let synopsis = match props {
        Some(p) if !p.is_empty() => format!("USAGE  orbit-mcp {name} [--key value …]\n"),
        _ => format!("USAGE  orbit-mcp {name}\n"),
    };
    out.push_str(&synopsis);

    if let Some(d) = tool.description.as_ref() {
        out.push('\n');
        out.push_str(&wrap(d, 78));
        out.push('\n');
    }

    match props {
        Some(p) if !p.is_empty() => {
            // Required first, then the rest, each alphabetical: the reader's
            // question is almost always "what do I have to supply".
            // Deprecated arguments are not listed.
            let mut names: Vec<&str> = p
                .iter()
                .filter(|(_, v)| v.get("deprecated") != Some(&serde_json::Value::Bool(true)))
                .map(|(k, _)| k.as_str())
                .collect();
            names.sort_unstable();
            let (req, opt): (Vec<&str>, Vec<&str>) =
                names.into_iter().partition(|n| required.contains(n));

            if !req.is_empty() {
                out.push_str("\nREQUIRED\n");
                for n in req {
                    out.push_str(&argument(n, &p[n], &root, 0));
                }
            }
            if !opt.is_empty() {
                out.push_str("\nOPTIONAL\n");
                for n in opt {
                    out.push_str(&argument(n, &p[n], &root, 0));
                }
            }
        }
        _ => out.push_str("\nARGUMENTS  none.\n"),
    }

    out.push_str(
        "\nVALUES  `--key value` or `--key=value`; a bare `--flag` is true. Values that\n\
         \x20       parse as JSON scalars arrive typed. A value opening with `[` or `{` is\n\
         \x20       parsed as JSON, so lists and objects work:\n\
         \x20         orbit-mcp compose_root --add_packages '[{\"package_id\":\"x/y\"}]'\n\n\
         An OBJECT argument is passed as one JSON value; its fields are listed under it.\n\n\
         A refusal is not a malfunction: the server's own message goes to stderr and the\n\
         exit code is non-zero.\n",
    );
    out
}

/// How deep to descend into nested object arguments.
///
/// Two is enough for every argument this crate has and is a cycle guard
/// against self-referential `$ref` chains.
const MAX_DEPTH: usize = 2;

/// Follow a `$ref` into the schema's own definitions.
///
/// Both `$defs` and the older `definitions` are resolved, so struct arguments
/// do not render as `<value>`.
fn resolve<'a>(spec: &'a serde_json::Value, root: &'a serde_json::Value) -> &'a serde_json::Value {
    let Some(r) = spec.get("$ref").and_then(|r| r.as_str()) else {
        return spec;
    };
    let Some(name) = r
        .strip_prefix("#/$defs/")
        .or_else(|| r.strip_prefix("#/definitions/"))
    else {
        return spec;
    };
    for key in ["$defs", "definitions"] {
        if let Some(found) = root.get(key).and_then(|d| d.get(name)) {
            return found;
        }
    }
    spec
}

/// The object shape behind an argument, following `$ref` and the `anyOf`
/// wrapper `Option<Struct>` produces. `None` when the argument is a scalar.
fn object_fields<'a>(
    spec: &'a serde_json::Value,
    root: &'a serde_json::Value,
) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    let resolved = resolve(spec, root);
    if let Some(p) = resolved.get("properties").and_then(|p| p.as_object())
        && !p.is_empty()
    {
        return Some(p);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(branches) = resolved.get(key).and_then(|b| b.as_array()) {
            for b in branches {
                if b.get("type").and_then(|t| t.as_str()) == Some("null") {
                    continue;
                }
                if let Some(p) = object_fields(b, root) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// One argument's block: name, type (with enum values spelled out), its
/// description, and — for an object — its fields, recursively.
fn argument(
    name: &str,
    spec: &serde_json::Value,
    root: &serde_json::Value,
    depth: usize,
) -> String {
    let pad = "  ".repeat(depth + 1);
    let fields = object_fields(spec, root);
    let rendered_type = if fields.is_some() {
        "<object>".to_string()
    } else {
        type_of(spec, root)
    };
    let mut line = format!("{pad}--{name} {rendered_type}\n");
    if let Some(d) = description_of(spec, root) {
        for l in wrap(&d, 70 - depth * 2).lines() {
            line.push_str(pad.as_str());
            line.push_str("    ");
            line.push_str(l);
            line.push('\n');
        }
    }
    if let Some(p) = fields
        && depth < MAX_DEPTH
    {
        let required: Vec<&str> = resolve(spec, root)
            .get("required")
            .and_then(|r| r.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let mut names: Vec<&str> = p.keys().map(String::as_str).collect();
        names.sort_unstable();
        for n in names {
            let sub = argument(n, &p[n], root, depth + 1);
            // Mark what the object itself requires — a nested field's
            // requiredness is not visible from the parent's `required` list.
            if required.contains(&n) {
                line.push_str(&sub.replacen(&format!("--{n} "), &format!("--{n} (required) "), 1));
            } else {
                line.push_str(&sub);
            }
        }
    }
    line
}

/// The type, as a reader needs it.
///
/// Enum values are spelled out so the accepted words are visible.
fn type_of(spec: &serde_json::Value, root: &serde_json::Value) -> String {
    if let Some(values) = enum_values(spec, root) {
        return format!("<{}>", values.join(" | "));
    }
    match json_type(spec, root) {
        Some(t) => format!("<{t}>"),
        None => "<value>".to_string(),
    }
}

/// Enum values, reached through `$ref` and through the wrappers `schemars`
/// emits for `Option<Enum>`, where the values live one level down.
fn enum_values(spec: &serde_json::Value, root: &serde_json::Value) -> Option<Vec<String>> {
    let spec = resolve(spec, root);
    if let Some(list) = spec.get("enum").and_then(|e| e.as_array()) {
        let vals: Vec<String> = list
            .iter()
            .filter_map(|v| v.as_str().map(|s| format!("\"{s}\"")))
            .collect();
        if !vals.is_empty() {
            return Some(vals);
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(branches) = spec.get(key).and_then(|b| b.as_array()) {
            for b in branches {
                if let Some(v) = enum_values(b, root) {
                    return Some(v);
                }
            }
        }
    }
    // An array of enums: `--assets '["usd","eth"]'`; the accepted values are
    // on the item.
    if let Some(items) = spec.get("items")
        && let Some(v) = enum_values(items, root)
    {
        return Some(v.into_iter().map(|s| format!("{s}[]")).collect());
    }
    None
}

fn json_type(spec: &serde_json::Value, root: &serde_json::Value) -> Option<String> {
    let spec = resolve(spec, root);
    if let Some(t) = spec.get("type") {
        if let Some(s) = t.as_str() {
            if s == "array"
                && let Some(items) = spec.get("items")
                && let Some(inner) = json_type(items, root)
            {
                return Some(format!("{inner}[]"));
            }
            return Some(s.to_string());
        }
        // `["string","null"]` for an Option — report the useful half.
        if let Some(arr) = t.as_array() {
            let named: Vec<&str> = arr
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|s| *s != "null")
                .collect();
            if !named.is_empty() {
                return Some(named.join("|"));
            }
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(branches) = spec.get(key).and_then(|b| b.as_array()) {
            for b in branches {
                if b.get("type").and_then(|t| t.as_str()) == Some("null") {
                    continue;
                }
                if let Some(t) = json_type(b, root) {
                    return Some(t);
                }
            }
        }
    }
    None
}

fn description_of(spec: &serde_json::Value, root: &serde_json::Value) -> Option<String> {
    if let Some(d) = spec.get("description").and_then(|d| d.as_str()) {
        return Some(d.to_string());
    }
    let resolved = resolve(spec, root);
    if let Some(d) = resolved.get("description").and_then(|d| d.as_str()) {
        return Some(d.to_string());
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(branches) = resolved.get(key).and_then(|b| b.as_array()) {
            for b in branches {
                if let Some(d) = description_of(b, root) {
                    return Some(d);
                }
            }
        }
    }
    None
}

/// Greedy wrap that preserves the author's own paragraph breaks, so
/// structured tool descriptions keep their layout.
fn wrap(text: &str, width: usize) -> String {
    let mut out = String::new();
    for (i, para) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut col = 0usize;
        for word in para.split_whitespace() {
            let w = word.chars().count();
            if col > 0 && col + 1 + w > width {
                out.push('\n');
                col = 0;
            } else if col > 0 {
                out.push(' ');
                col += 1;
            }
            out.push_str(word);
            col += w;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, description: &str, schema: serde_json::Value) -> Tool {
        Tool::new(
            name.to_string(),
            description.to_string(),
            std::sync::Arc::new(schema.as_object().unwrap().clone()),
        )
    }

    /// Enum values are spelled out in the rendered help.
    #[test]
    fn enum_values_are_spelled_out_including_through_option_wrappers() {
        let t = tool(
            "propose_global_mandate",
            "Derive and propose the fleet mandate.",
            serde_json::json!({
                "type": "object",
                "required": ["risk"],
                "properties": {
                    "risk": {
                        "type": "string",
                        "enum": ["conservative", "balanced", "active"],
                        "description": "Risk posture."
                    },
                    // The shape `schemars` emits for `Option<Enum>`: the values
                    // live one level down.
                    "intent": {
                        "anyOf": [
                            { "type": "string", "enum": ["grow", "preserve"] },
                            { "type": "null" }
                        ],
                        "description": "What the money is for."
                    }
                }
            }),
        );
        let help = render(&t);
        assert!(
            help.contains("\"conservative\" | \"balanced\" | \"active\""),
            "required enum values must be spelled out:\n{help}"
        );
        assert!(
            help.contains("\"grow\" | \"preserve\""),
            "an Option<Enum>'s values must be reached THROUGH the anyOf wrapper — this is the \
             case that silently degrades to `<string>`:\n{help}"
        );
        assert!(!help.contains("aggressive"), "sanity: {help}");
    }

    #[test]
    fn required_and_optional_are_separated_and_named() {
        let t = tool(
            "install_package",
            "Install a catalog package on a safe.",
            serde_json::json!({
                "type": "object",
                "required": ["package_id"],
                "properties": {
                    "package_id": { "type": "string", "description": "Package id." },
                    "safe": { "type": ["string", "null"], "description": "Which safe." }
                }
            }),
        );
        let help = render(&t);
        let req = help.find("REQUIRED").expect("a REQUIRED section");
        let opt = help.find("OPTIONAL").expect("an OPTIONAL section");
        assert!(req < opt, "required first — it is the reader's question");
        assert!(help[req..opt].contains("--package_id"), "{help}");
        assert!(help[opt..].contains("--safe"), "{help}");
        assert!(
            help.starts_with("USAGE  orbit-mcp install_package"),
            "{help}"
        );
    }

    #[test]
    fn a_tool_with_no_arguments_says_so_rather_than_showing_an_empty_list() {
        let t = tool(
            "health_check",
            "Report Orbit's health.",
            serde_json::json!({ "type": "object", "properties": {} }),
        );
        let help = render(&t);
        assert!(help.contains("ARGUMENTS  none."), "{help}");
        assert!(
            !help.contains("[--key value"),
            "a no-argument tool must not advertise arguments: {help}"
        );
    }
}
