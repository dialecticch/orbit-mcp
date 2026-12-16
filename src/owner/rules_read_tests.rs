//! The Rules and Billing reads say things in plain words.
use super::*;
use crate::owner::checkout_drafts::Intent;

#[test]
fn the_wait_between_trades_reads_as_time() {
    assert_eq!(wait_words(None), None);
    assert_eq!(wait_words(Some(0)).unwrap(), "No wait");
    assert_eq!(wait_words(Some(30)).unwrap(), "30 seconds");
    assert_eq!(wait_words(Some(60)).unwrap(), "1 minute");
    assert_eq!(wait_words(Some(120)).unwrap(), "2 minutes");
    assert_eq!(wait_words(Some(1800)).unwrap(), "30 minutes");
    assert_eq!(wait_words(Some(7200)).unwrap(), "2 hours");
}

#[test]
fn packages_are_named_by_what_they_are_for() {
    let used = uses(&[
        UsedPackage {
            name: "Starter Kit",
            strategy_type: Some("starter"),
        },
        UsedPackage {
            name: "USD Yield",
            strategy_type: Some("yield"),
        },
        UsedPackage {
            name: "Something",
            strategy_type: Some("unheard-of"),
        },
    ]);
    assert_eq!(used[0]["name"], "Starter Kit");
    assert_eq!(used[1]["purpose"], "Earns yield");
    assert!(used[2]["purpose"].is_null(), "no invented purpose");
    let text = serde_json::to_string(&used).unwrap();
    assert!(!text.contains("dialectic/"));
}

#[test]
fn pending_changes_read_as_one_list_in_words() {
    let names = |id: &str| match id {
        "dialectic/basic-ops-subscribe" => "Subscription Payment Rail".to_string(),
        other => other.rsplit('/').next().unwrap_or(other).to_string(),
    };
    let add = Intent::PermissionRoot {
        gas_top_up_revision: None,
        erc20_allowlist_revision: None,
        package_ids: vec!["dialectic/basic-ops-subscribe".into()],
        perp_market_revision: None,
        module_cooldown_seconds: None,
        remove_package_ids: None,
        update: None,
        confirm_positions_with_value: None,
        confirm_changed_positions: None,
    };
    assert_eq!(
        pending_line(&add, &names),
        "Let your agent use Subscription Payment Rail"
    );
    // Removals and updates are named plainly, never as a vague update.
    let with = |adds: &[&str], removes: Option<&[&str]>, update: Option<bool>| {
        let v = serde_json::json!({"kind":"permission_root","gas_top_up_revision":null,
            "erc20_allowlist_revision":null,"package_ids":adds,"remove_package_ids":removes,
            "update":update});
        serde_json::from_value::<Intent>(v).unwrap()
    };
    assert_eq!(
        pending_line(&with(&[], Some(&["dialectic/earn"]), None), &names),
        "Stop your agent using earn"
    );
    assert_eq!(
        pending_line(
            &with(
                &["dialectic/basic-ops-subscribe"],
                Some(&["dialectic/earn"]),
                None
            ),
            &names
        ),
        "Let your agent use Subscription Payment Rail. Stop your agent using earn"
    );
    assert_eq!(
        pending_line(&with(&["dialectic/earn"], None, Some(true)), &names),
        "Update earn for your agent"
    );
    let module = Intent::ModuleControl {
        review_id: "x".into(),
    };
    assert_eq!(
        pending_line(&module, &names),
        "A safety setting on your Safe"
    );
}

#[test]
fn billing_says_the_plan_its_dates_and_renewal_plainly() {
    let status = serde_json::json!({"curators": [{
        "status_line": "Your Basic plan is paid until 12 November.",
        "plan": {"status": "current", "tier": "basic",
            "paid_until": "2026-11-12T00:00:00Z", "next_payment_due": "2026-11-12T00:00:00Z"},
        "renewal": {"auto_renew": {"tier": "basic", "max_price_per_period": "20.00"}}}]});
    let b = billing(&status, &[]);
    assert_eq!(b["plan"], "Basic");
    assert_eq!(b["state_words"], "Paid and active");
    // One date: when the next payment is due, the end of the period paid
    // for. The curator's later date never reaches the page.
    assert_eq!(b["next_payment_due"], "2026-11-12T00:00:00Z");
    assert!(b.get("paid_until").is_none(), "{b}");
    let later = serde_json::json!({"curators": [{
        "plan": {"status": "due", "tier": "pro",
            "paid_until": "2026-11-14T00:00:00Z", "next_payment_due": "2026-11-12T00:00:00Z"}}]});
    for read in [billing(&later, &[]), current_plan(&later)] {
        let text = read.to_string();
        assert!(
            !text.contains("paid_until") && !text.contains("2026-11-14"),
            "{text}"
        );
        assert_eq!(read["next_payment_due"], "2026-11-12T00:00:00Z");
    }
    assert_eq!(b["auto_renew"]["on"], true);
    assert!(
        b["auto_renew"]["words"]
            .as_str()
            .unwrap()
            .contains("up to 20.00 USDC")
    );
    // Without a signed renewal, it says the owner approves each one.
    let plain = serde_json::json!({"curators": [{"plan": {"status": "free", "tier": null}}]});
    let b = billing(&plain, &[]);
    assert_eq!(b["plan"], "Free");
    assert_eq!(b["auto_renew"]["on"], false);
    // A renewal without a stated cap never shows a placeholder.
    let uncapped = serde_json::json!({"curators": [{"plan": {"status": "current", "tier": "pro"},
        "renewal": {"auto_renew": {"tier": "pro"}}}]});
    let b = billing(&uncapped, &[]);
    assert_eq!(
        b["auto_renew"]["words"],
        "On: your Pro plan renews by itself."
    );
    // Nothing read is never "free".
    let b = billing(&serde_json::json!({}), &[]);
    assert_eq!(b["plan"], "Not confirmed yet");
    assert_eq!(b["state_words"], "Couldn't be read just now");
}

/// The banner and the toggle read one source. With renewal on
/// (the toggle's own `auto_renew`), a saved "renewal isn't turned on" notice
/// is not shown; a notice about something else is.
#[test]
fn renewal_on_drops_the_not_turned_on_banner() {
    let on = serde_json::json!({"curators": [{
        "plan": {"status": "current", "tier": "basic"},
        "renewal": {"auto_renew": {"tier": "basic", "max_price_per_period": "0.0030"}}}]});
    let stale = serde_json::json!({"title": "Your plan needs you", "cause": "no_consent",
        "detail": "Your plan's next payment is due soon. Automatic renewal isn't turned on, so this renewal needs your approval. Your agent can show you the price."});
    let funds = serde_json::json!({"title": "Your plan needs you", "cause": "funds_short",
        "detail": "Your plan didn't renew automatically: the Safe on Base that pays for it doesn't hold enough USDC. Add funds so it can renew."});
    let b = billing(&on, &[stale.clone(), funds.clone()]);
    assert_eq!(b["auto_renew"]["on"], true);
    let shown = b["notices"].as_array().unwrap();
    assert_eq!(shown.len(), 1, "{b}");
    assert_eq!(shown[0]["detail"], funds["detail"]);
    assert!(!b.to_string().contains("isn't turned on"), "{b}");
    // Renewal off: the notice is true, and stays.
    let off = serde_json::json!({"curators": [{"plan": {"status": "current", "tier": "basic"}}]});
    let b = billing(&off, std::slice::from_ref(&stale));
    assert_eq!(b["notices"].as_array().unwrap().len(), 1);
    // The page gets no cause field (it isn't words for the person).
    assert!(b["notices"][0].get("cause").is_none(), "{b}");
}

/// The last collection keeps the curator's own outcome; anything other than
/// a short balance, a refusal or a payment not yet due reads as `failed`.
#[test]
fn billing_keeps_why_the_last_payment_was_not_taken() {
    let short = serde_json::json!({"curators": [{
        "plan": {"status": "due", "tier": "basic"},
        "collect": {"outcome": "balance_insufficient", "amount": "9000000"},
        "renewal_funds": {"status": "short", "balance": "4.10", "amount": "9.00"}}]});
    let b = billing(&short, &[]);
    assert_eq!(
        b["last_collection"],
        serde_json::json!({"at": null, "outcome": "balance_insufficient",
            "amount": "9.00", "balance": "4.10"})
    );
    for (curator, page) in [
        ("refused", "refused"),
        ("not_due", "not_due"),
        ("approval_missing", "failed"),
        ("module_unavailable", "failed"),
        ("screen_unavailable", "failed"),
        ("something_new", "failed"),
    ] {
        let status = serde_json::json!({"curators": [{
            "plan": {"status": "due", "tier": "basic"},
            "collect": {"outcome": curator, "at": "2026-12-15T08:00:00Z"}}]});
        let last = &billing(&status, &[])["last_collection"];
        assert_eq!(last["outcome"], page, "{curator}");
        assert_eq!(last["at"], "2026-12-15T08:00:00Z");
        assert!(last["amount"].is_null(), "amount must be absent");
        assert!(last["balance"].is_null(), "balance must be absent");
    }
    // Only a text time is passed on; any other shape reads as no time.
    let odd = serde_json::json!({"curators": [{
        "plan": {"status": "due", "tier": "basic"},
        "collect": {"outcome": "refused", "at": {"t": 1}}}]});
    assert!(billing(&odd, &[])["last_collection"]["at"].is_null());
    // A taken payment, or no attempt, has nothing to explain.
    let pulled = serde_json::json!({"curators": [{"plan": {"status": "current", "tier": "pro"},
        "collect": {"outcome": "pulled", "amount": "20000"}}]});
    assert!(billing(&pulled, &[])["last_collection"].is_null());
    let none = serde_json::json!({"curators": [{"plan": {"status": "current", "tier": "pro"}}]});
    assert!(billing(&none, &[])["last_collection"].is_null());
    assert!(billing(&serde_json::json!({}), &[])["last_collection"].is_null());
}

/// The last payment taken comes from the curator's layers, the newest first,
/// so a payment older than the Activity window is still known.
#[test]
fn billing_says_when_the_last_payment_was_taken() {
    let status = serde_json::json!({"curators": [{
        "plan": {"status": "current", "tier": "pro"},
        "billing": {"layers": [
            {"tier": "basic", "last_payment_at": "2025-11-02T10:00:00Z"},
            {"tier": "pro", "last_payment_at": "2026-01-20T09:30:00Z"},
            {"tier": "pro", "last_payment_at": null}]}}]});
    assert_eq!(
        billing(&status, &[])["last_payment_at"],
        "2026-01-20T09:30:00Z"
    );
    let never = serde_json::json!({"curators": [{
        "plan": {"status": "due", "tier": "pro"},
        "billing": {"layers": [{"tier": "pro", "last_payment_at": ""}]}}]});
    assert!(billing(&never, &[])["last_payment_at"].is_null());
    let none = serde_json::json!({"curators": [{"plan": {"status": "current", "tier": "pro"}}]});
    assert!(billing(&none, &[])["last_payment_at"].is_null());
    assert!(billing(&serde_json::json!({}), &[])["last_payment_at"].is_null());
}
