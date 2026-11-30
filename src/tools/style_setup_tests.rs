//! The style is recorded with the setup inputs, apart from the
//! receipt, and an unknown style is refused.
use super::tests::{fixture_setup_scope, offline_service};
use super::*;

async fn call(r: Result<CallToolResult, McpError>) -> Result<serde_json::Value, McpError> {
    r.map(|ok| match &ok.content[0].raw {
        rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
        _ => panic!("not text"),
    })
}

const SIGNER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

fn args(svc: &Service, style: Option<&str>, tier: Option<&str>) -> RecordQuickSetupInputsArgs {
    RecordQuickSetupInputsArgs {
        setup_scope: Some(fixture_setup_scope(svc)),
        setup_plan: None,
        chain: "mainnet".into(),
        signers: vec![SIGNER.into()],
        threshold: 1,
        tier: tier.map(String::from),
        preset: None,
        balance_anchor: None,
        allow_debt: None,
        module_cooldown_seconds: None,
        style: style.map(String::from),
    }
}

#[tokio::test]
async fn the_style_is_recorded_with_the_inputs_and_a_bad_one_refused() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let e = call(
        svc.record_quick_setup_inputs(Parameters(args(&svc, Some("degen"), None)))
            .await,
    )
    .await
    .unwrap_err();
    assert!(
        e.message.contains("saving, investing or trading"),
        "{}",
        e.message
    );
    assert_eq!(crate::onboard::layers::recorded_style(&state), None);
    let v = call(
        svc.record_quick_setup_inputs(Parameters(args(&svc, Some("trading"), Some("basic"))))
            .await,
    )
    .await
    .unwrap();
    assert_eq!(v["style"], "Trading");
    assert!(v["style_note"].as_str().unwrap().contains("Pro plan"));
    assert_eq!(
        crate::onboard::layers::recorded_style(&state),
        Some(crate::onboard::layers::Style::Trading)
    );
    // Not passed: the recorded style stays as it is.
    let v = call(
        svc.record_quick_setup_inputs(Parameters(args(&svc, None, Some("pro"))))
            .await,
    )
    .await
    .unwrap();
    assert!(v.get("style").is_none());
    assert_eq!(
        crate::onboard::layers::recorded_style(&state),
        Some(crate::onboard::layers::Style::Trading)
    );
}
