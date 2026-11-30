//! A known tool's refusal is a tool result with `isError` (its plain
//! message, then its data as JSON); an unknown tool and every protocol or
//! internal error stay JSON-RPC errors.
use super::refusal_as_result;
use rmcp::ErrorData as McpError;

#[test]
fn a_known_tools_refusal_becomes_an_is_error_result() {
    let e = McpError::invalid_params(
        "Choose a Safe first.",
        Some(serde_json::json!({"code": "missing_or_unknown_fields", "missing": ["safe"]})),
    );
    let r = refusal_as_result(true, Err(e)).unwrap();
    assert_eq!(r.is_error, Some(true));
    let text = |i: usize| r.content[i].as_text().unwrap().text.clone();
    assert_eq!(text(0), "Choose a Safe first.");
    let data: serde_json::Value = serde_json::from_str(&text(1)).unwrap();
    assert_eq!(data["refused"], "Choose a Safe first.");
    assert_eq!(data["data"]["code"], "missing_or_unknown_fields");
    // Without data, the message alone.
    let r = refusal_as_result(true, Err(McpError::invalid_request("No.", None))).unwrap();
    assert_eq!(r.content.len(), 1);
}

#[test]
fn an_unknown_tool_or_an_internal_error_stays_a_protocol_error() {
    assert!(refusal_as_result(false, Err(McpError::invalid_params("no such tool", None))).is_err());
    assert!(refusal_as_result(true, Err(McpError::internal_error("broke", None))).is_err());
}

#[test]
fn the_server_and_the_cli_use_it() {
    const MOD: &str = include_str!("mod.rs");
    assert!(MOD.contains("refusal_as_result("));
    assert!(MOD.contains("let known = self.tool_router.get(&request.name).is_some();"));
    const CLI: &str = include_str!("../cli.rs");
    assert!(CLI.contains("msg.get(\"error\").or(refused.as_ref())"));
}
