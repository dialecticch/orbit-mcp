use super::with_help_for_unreadable_call;
use serde_json::json;

/// An unreadable call from the shell gets the tool's own usage; any
/// other refusal keeps its words alone.
#[test]
fn an_unreadable_call_gets_the_tools_usage() {
    let err = json!({"message": "Nothing was done. This call is missing `source_safe`.",
        "data": {"code": "missing_or_unknown_fields"}});
    let out = with_help_for_unreadable_call(
        "Nothing was done. This call is missing `source_safe`.".into(),
        &err,
        "get_add_chain_context",
    );
    assert!(out.starts_with("Nothing was done."), "{out}");
    assert!(
        out.contains("USAGE  orbit-mcp get_add_chain_context"),
        "{out}"
    );
    assert!(out.contains("REQUIRED"), "{out}");
    let refusal = json!({"message": "Unknown add-chain network"});
    assert_eq!(
        with_help_for_unreadable_call(
            "Unknown add-chain network".into(),
            &refusal,
            "get_add_chain_context"
        ),
        "Unknown add-chain network"
    );
}
