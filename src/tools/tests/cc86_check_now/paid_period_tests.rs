//! A plan's end is the end of the period paid for. What the agent reads over
//! the real dispatch carries no later date, not those days' length, and not
//! the curator's word for them, while Orbit's own reads keep what its logic
//! needs. Stub curator only.

use super::*;

/// What must never leave: the later date's field, those days' length, the
/// curator's word for them, and the sentence that named the later date.
const NEVER: [&str; 6] = [
    "paid_until",
    "grace_s",
    "entitled_until",
    "grace",
    "stays on until",
    "access continues",
];

fn assert_nothing_later(what: &str, text: &str) {
    let lower = text.to_lowercase();
    for gone in NEVER {
        assert!(!lower.contains(gone), "{what} carries `{gone}`: {text}");
    }
}

/// A plan the curator reports past its payment date and still on (its state
/// `grace`, with a later `paid_until`), and the signed plans with `grace_s`.
#[tokio::test(flavor = "multi_thread")]
async fn no_agent_answer_carries_the_days_after_the_paid_period() {
    let dir = tempfile::tempdir().unwrap();
    let safe = offline_service(dir.path())
        .await
        .machine_cfg("demo")
        .unwrap()
        .safe;
    let (endpoint, _collects, server) = due_curator_reporting(safe, "grace").await;
    let svc = renewal_service(dir.path(), &endpoint).await;

    // Orbit's own read keeps the curator's picture whole: its logic needs it.
    let raw = svc
        .billing_status(
            crate::tools::BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(false),
            },
            false,
        )
        .await
        .unwrap();
    let raw: serde_json::Value =
        serde_json::from_str(&raw.content[0].as_text().unwrap().text).unwrap();
    let layer = &raw["curators"][0]["billing"]["layers"][0];
    assert_eq!(layer["state"], "grace", "{raw}");
    assert!(layer["paid_until"].is_string(), "{raw}");
    assert_eq!(raw["curators"][0]["plan"]["status"], "due", "{raw}");

    // The same read as the agent gets it, through the exit every tool
    // answer takes.
    let shown = crate::tools::for_people(
        svc.get_billing_status(Parameters(crate::tools::BillingStatusArgs {
            machine: Some("demo".into()),
            refresh_index: Some(false),
        }))
        .await,
    )
    .unwrap();
    let text = shown.content[0].as_text().unwrap().text.clone();
    assert_nothing_later("get_billing_status", &text);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let entry = &v["curators"][0];
    assert_eq!(entry["read"], "reported", "{v}");
    assert_eq!(entry["plan"]["status"], "due");
    assert_eq!(
        entry["plan"]["next_payment_due"],
        raw["curators"][0]["plan"]["next_payment_due"]
    );
    assert!(entry["plan"]["next_payment_due"].is_string(), "{v}");
    assert_eq!(entry["billing"]["layers"][0]["state"], "due");
    assert_eq!(
        entry["billing"]["layers"][0]["next_payment_due"],
        layer["next_payment_due"]
    );
    let line = v["status_line"].as_str().unwrap();
    assert!(line.starts_with("Your next payment was due on "), "{line}");

    // And over the real dispatch, tool by tool.
    let settings = svc.settings();
    let mut reported = 0;
    for (tool, args) in [
        (
            "get_billing_status",
            serde_json::json!({"safe": "demo", "refresh_index": false}),
        ),
        ("get_plans", serde_json::json!({"safe": "demo"})),
        (
            "present_subscription_quote",
            serde_json::json!({"safe": "demo", "tier": "pro"}),
        ),
        ("renew_subscription", serde_json::json!({"safe": "demo"})),
        ("health_check", serde_json::json!({})),
        (
            "get_onboarding_status",
            serde_json::json!({"safe": "demo", "detail": true}),
        ),
    ] {
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            crate::cli::call_tool(settings.clone(), tool, args),
        )
        .await
        .unwrap_or_else(|_| panic!("{tool} timed out"));
        let text = match out {
            Ok(v) => v.to_string(),
            Err(e) => e,
        };
        assert_nothing_later(tool, &text);
        if text.contains("next_payment_due") {
            reported += 1;
        }
    }
    assert!(
        reported >= 2,
        "no tool reported the plan: the test is vacuous"
    );
    server.abort();
}

/// No tool description or argument note names the later date or those days.
#[test]
fn no_tool_description_names_the_days_after_the_paid_period() {
    for name in Service::tool_names() {
        let Some(d) = Service::tool_descriptor(&name) else {
            continue;
        };
        let text = serde_json::to_string(&d).unwrap().to_lowercase();
        for gone in [
            "paid_until",
            "grace_s",
            "in grace",
            "grace",
            "stays on until",
        ] {
            // "gracefully" is a word of its own.
            let plain = text.replace("graceful", "");
            assert!(!plain.contains(gone), "{name} names `{gone}`");
        }
    }
}

/// The owner page's own billing read, and the sentences Orbit writes for
/// it, hold one date.
#[test]
fn the_owner_page_reads_hold_one_date() {
    let status = serde_json::json!({"curators": [{
        "status_line": "Your next payment was due on 23 Oct 2026. Renew to keep your plan.",
        "plan": {"status": "due", "tier": "pro",
            "paid_until": "2026-10-25T06:59:45Z", "next_payment_due": "2026-10-23T06:59:45Z"},
        "renewal": {"due": true}}]});
    for read in [
        crate::owner::rules_read::billing(&status, &[]),
        crate::owner::rules_read::current_plan(&status),
    ] {
        assert_nothing_later("the page's billing read", &read.to_string());
        assert_eq!(read["next_payment_due"], "2026-10-23T06:59:45Z");
    }
    let (_, notice) =
        crate::tools::renewal_watch::notice_without_consent(&status["curators"][0]).unwrap();
    assert_nothing_later("the renewal notice", &notice);
    assert!(
        notice.starts_with("Your plan's payment was due on 23 Oct 2026."),
        "{notice}"
    );
    // The first-network note no longer says anything is billed for access.
    let note = crate::kit_chain::initial_setup_availability("mainnet").unwrap_err();
    assert!(note.ends_with("Initial setup runs on Base."), "{note}");
    let code = Service::tool_descriptor("record_access_code")
        .and_then(|d| d.description)
        .unwrap_or_default();
    assert!(!code.contains("package-access purchase"), "{code}");
    assert!(code.contains("keeps an accepted one for when Orbit sets up the access key"));
}
