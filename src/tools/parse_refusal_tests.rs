use super::{CODE, unreadable_value};

/// None of the parser's framing reaches the caller.
#[test]
fn a_value_in_the_wrong_form_is_said_plainly() {
    for (parser, keeps) in [
        (
            "failed to deserialize parameters: invalid type: string \"100\", expected u64 at line 1 column 9",
            Some("got string \"100\" where it takes u64"),
        ),
        (
            "failed to deserialize parameters: unknown variant `aggressive`, expected one of `cautious`, `balanced`, `active`",
            Some(
                "`aggressive` isn't one of the accepted values (`cautious`, `balanced`, `active`)",
            ),
        ),
        (
            "failed to deserialize parameters: something else entirely",
            None,
        ),
    ] {
        let e = unreadable_value(parser);
        let m = e.message.to_string();
        assert!(m.starts_with("Nothing was done."), "{m}");
        assert!(!m.contains("deserialize"), "{m}");
        assert!(!m.contains("at line"), "{m}");
        if let Some(k) = keeps {
            assert!(m.contains(k), "{m}");
        }
        assert_eq!(e.data.unwrap()["code"], CODE);
    }
}

/// `get_add_chain_context` with no arguments names every missing field through
/// the MCP exit, never "missing field `source_safe`".
#[test]
fn an_empty_add_chain_context_call_names_its_fields() {
    // Named against the published schema, in the canonical words.
    let tool = crate::tools::Service::tool_descriptor("get_add_chain_context").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    let out = crate::tools::identity_compat::normalize(
        || settings,
        "get_add_chain_context",
        Some(&tool.input_schema),
        Some(&serde_json::Map::new()),
    )
    .refusal
    .expect("refused");
    let m = out.message.to_string();
    assert!(!m.contains("deserialize"), "{m}");
    for field in ["`source_safe`", "`chain`"] {
        assert!(m.contains(field), "{field}: {m}");
    }
    assert!(!m.contains("destination_chain"), "{m}");
}
