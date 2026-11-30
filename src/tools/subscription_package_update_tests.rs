//! A subscription package that needs its publisher's update answers
//! over MCP as a tool result with a typed code and plain words, not as a
//! JSON-RPC protocol error with the producer's technical text.

use super::*;

#[test]
fn a_package_needing_its_publishers_update_is_a_plain_tool_result() {
    let result = prepare_refusal(producer::PACKAGE_UPDATE_REQUIRED.to_string())
        .expect("a tool result, not a protocol error");
    assert_eq!(result.is_error, Some(true));
    let text = result.content[0].as_text().unwrap().text.clone();
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["code"], "package_update_required");
    assert_eq!(body["message"], PACKAGE_UPDATE_REQUIRED_WORDS);
    assert_eq!(body["collection_performed"], false);
    let words = body["message"].as_str().unwrap();
    assert!(words.contains("update from its publisher"), "{words}");
    assert!(words.contains("Nothing was charged"), "{words}");
    assert!(words.contains("nothing for you to do"), "{words}");
    assert!(!text.contains("accounting"), "{text}");

    // The installed package is fine; the Safe's permissions predate it.
    let result = prepare_refusal(producer::PERMISSIONS_UPDATE_REQUIRED.to_string())
        .expect("a tool result, not a protocol error");
    assert_eq!(result.is_error, Some(true));
    let body: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(body["code"], "permissions_update_required");
    assert_eq!(body["message"], PERMISSIONS_UPDATE_REQUIRED_WORDS);
    assert_eq!(body["next"], PERMISSIONS_UPDATE_NEXT);
    assert_eq!(body["collection_performed"], false);
    let words = body["message"].as_str().unwrap();
    assert!(words.contains("next permissions update"), "{words}");
    assert!(!words.contains("publisher"), "{words}");
    assert!(body["next"].as_str().unwrap().contains("compose_root"));

    // The page receives the typed code and the plain words.
    let page = crate::owner::console::tool_error_body(&result.content[0].as_text().unwrap().text);
    assert_eq!(page["data"]["code"], "permissions_update_required");
    assert_eq!(page["error"], PERMISSIONS_UPDATE_REQUIRED_WORDS);
    assert_eq!(
        crate::owner::console::tool_error_body("tool said no"),
        serde_json::json!({"error": "tool said no"})
    );

    // Every other refusal keeps its words and stays as it was.
    let other = prepare_refusal("Subscription payer changed".into()).unwrap_err();
    assert_eq!(other.message, "Subscription payer changed");
    assert_eq!(other.data, None);
}

/// The issuer refusals are three different tool results; only the
/// transient one asks to be retried.
#[test]
fn the_issuer_refusals_have_their_own_codes_and_fixes() {
    let body = |e: &str| -> Value {
        let r = prepare_refusal(e.to_string()).expect("a tool result");
        assert_eq!(r.is_error, Some(true));
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    };
    let down = body(producer::ISSUER_UNAVAILABLE);
    assert_eq!(down["code"], "issuer_unavailable");
    assert_eq!(down["retry"], true);
    assert!(down["message"].as_str().unwrap().contains("will try again"));
    assert!(!down["message"].as_str().unwrap().contains("binding"));
    let mismatch = body(producer::BINDING_MISMATCH);
    assert_eq!(mismatch["code"], "issuer_binding_mismatch");
    assert_eq!(mismatch["retry"], false);
    assert_eq!(mismatch["next"], BINDING_MISMATCH_NEXT);
    let dup = body(producer::DUPLICATE_ISSUERS);
    assert_eq!(dup["code"], "issuer_duplicate");
    assert_eq!(dup["retry"], false);
    assert_eq!(dup["next"], DUPLICATE_ISSUERS_NEXT);
}

/// An installed package older than the signed version names its fix:
/// reinstall it. Plain words, nothing charged, and not to be retried as is.
#[test]
fn a_stale_installed_package_names_the_reinstall_step() {
    let r = prepare_refusal(producer::INSTALLED_PACKAGE_STALE.to_string())
        .expect("a tool result, not a protocol error");
    assert_eq!(r.is_error, Some(true));
    let body: Value = serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(body["code"], "package_reinstall_required");
    assert_eq!(body["retry"], false);
    assert_eq!(body["message"], PACKAGE_REINSTALL_REQUIRED_WORDS);
    assert_eq!(body["next"], PACKAGE_REINSTALL_NEXT);
    assert_eq!(body["collection_performed"], false);
    let words = body["message"].as_str().unwrap();
    assert!(words.contains("Nothing was charged"), "{words}");
    assert!(!words.contains("signed"), "{words}");
    let next = body["next"].as_str().unwrap();
    assert!(next.contains("install_package"), "{next}");
    assert!(next.contains(crate::onboard::corridor::BASIC_OPS), "{next}");
}
