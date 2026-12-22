//! The Activity timeline in the owner's words.

use super::*;

fn exec(id: &str, status: &str, ts: i64, kind: &str, label: &str) -> Value {
    json!({"idempotency_key":id,"safe":"base-safe","initiator":"agent","status":status,"ts_unix":ts,"tx_hash":null,
           "activity":{"kind":kind,"label":label,"chain":"base","transaction_url":null,"source":"execution"}})
}
fn op(id: &str, status: &str, ts: i64, code: Option<&str>) -> Value {
    json!({"id":id,"machine":"base-safe","kind":"execute","status":status,"reason_code":code,"reason":"engine words",
           "remediation":"agent words","updated_unix":ts,"created_unix":ts,
           "activity":{"kind":"swap","label":"Swap","chain":"base","source":"operation"}})
}

#[test]
fn categories_follow_what_happened() {
    let entries = timeline(
        &[
            exec("x1", "success", 50, "manage_position", "repay · USDC"),
            exec("x2", "reverted", 40, "swap", "Swap"),
            exec("x3", "success", 45, "gas_top_up", "Gas top-up"),
        ],
        &[
            op(
                "o1",
                st::POLICY_DENIED,
                30,
                Some("global.caps.daily_deployment"),
            ),
            op("o2", st::PRECONDITION_MISSING, 20, Some("setup_incomplete")),
            op("o3", st::REVIEW_EXPIRED, 10, Some("review_expired")),
            op("o4", st::PENDING, 5, None),
            op("o5", st::DEV_COMPLETED, 4, None),
            op("o6", st::SETTLED, 3, Some("caps.per_tx")),
            op("o7", st::SETTLED, 2, Some("setup_incomplete")),
            // The same id as an execution: shown once, as the execution.
            op("x1", st::EXECUTED, 50, None),
        ],
        &[],
        &[],
    );
    let got: Vec<(&str, &str, &str)> = entries
        .iter()
        .map(|e| (e.id.as_str(), e.category, e.line.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("execution:x1", "done", "Done"),
            ("execution:x3", "info", "Done"),
            ("execution:x2", "failed", "Didn’t go through"),
            (
                "operation:o1",
                "stopped",
                "Stopped by your limits: over your daily limit"
            ),
            ("operation:o2", "failed", "Didn’t go through"),
            (
                "operation:o3",
                "info",
                "You didn’t answer in time · nothing was sent"
            ),
            ("operation:o4", "progress", "In progress"),
            (
                "operation:o6",
                "stopped",
                "Stopped by your limits: larger than your limit for one action"
            ),
            (
                "operation:o7",
                "failed",
                "Didn’t go through · nothing moved"
            ),
        ]
    );
    assert_eq!(entries[0].title, "Repay USDC");
}

#[test]
fn only_failures_that_can_no_longer_run_offer_clear() {
    let entries = timeline(
        &[],
        &[
            op("a", st::PRECONDITION_MISSING, 3, None),
            op("b", st::PENDING, 2, None),
            op("c", st::SETTLED, 1, None),
        ],
        &[],
        &[],
    );
    let clear: Vec<Option<&str>> = entries.iter().map(|e| e.dismiss_id.as_deref()).collect();
    assert_eq!(clear, [Some("a"), None, None]);
}

#[test]
fn engine_and_agent_words_stay_behind_details() {
    let e = from_operation(&op("o", st::POLICY_DENIED, 1, Some("caps.per_tx"))).unwrap();
    assert!(
        !e.title.contains("engine")
            && !e.line.contains("engine")
            && !e.line.contains("agent words")
    );
    assert_eq!(e.technical["reason"], "engine words");
    assert_eq!(e.technical["next_step"], "agent words");
    assert_eq!(e.technical["code"], "caps.per_tx");
}

#[test]
fn payments_and_account_changes_come_from_events_and_chain_actions_do_not_repeat() {
    let ev = |kind: &str, payload: Value, ts: i64| json!({"kind":kind,"payload":payload,"tx_hash":format!("0x{ts:064x}"),"block":ts,"ts":ts,"activity":{"chain":"base"}});
    let entries = timeline(
        &[],
        &[],
        &[
            ev(
                "SubscriptionCollectionObserved",
                json!({"tier":"pro","state":"active"}),
                9,
            ),
            ev("MandateActivated", json!({}), 8),
            ev("Swap", json!({}), 7),
            ev("BreakerTripped", json!({}), 6),
        ],
        &[],
    );
    let got: Vec<(&str, &str)> = entries
        .iter()
        .map(|e| (e.category, e.title.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("payment", "Paid for Pro"),
            ("info", "Your new limits are on"),
            ("stopped", "Your loss limit paused new positions"),
        ]
    );
}

#[test]
fn reviews_lead_as_waiting_for_you_with_their_review_id() {
    let need = super::super::needs_you::NeedItem {
        title_at: None,
        sign_return: None,
        id: "review:pc_1".into(),
        kind: "review",
        title: "Swap 300 USDC for NVDAc".into(),
        detail: Some("Above your review line of $250 per action".into()),
        network: Some("base".into()),
        since: 100,
        review: Some(super::super::needs_you::ReviewTiming {
            id: "pc_1".into(),
            mode: "explicit_approval".into(),
            resolve_after: None,
            expires_unix: 200,
        }),
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: None,
        open_safe: None,
        technical: json!({}),
    };
    let entries = timeline(
        &[exec("x", "success", 150, "swap", "Swap")],
        &[],
        &[],
        &[need],
    );
    let w = entries.iter().find(|e| e.category == "waiting").unwrap();
    assert_eq!(w.review_id.as_deref(), Some("pc_1"));
    assert_eq!(
        w.line,
        "Waiting for you · above your review line of $250 per action"
    );
}

/// An attempt the owner cleared stays in view, said so.
#[test]
fn an_attempt_the_owner_cleared_stays_in_view() {
    let mut o = op("c1", st::SETTLED, 1, None);
    o["remediation"] = json!(crate::reliability::settle::CLEARED_BY_OWNER);
    let e = from_operation(&o).unwrap();
    assert!(e.line.ends_with(" · cleared by the owner"), "{}", e.line);
    let auto = from_operation(&op("c2", st::SETTLED, 1, None)).unwrap();
    assert!(!auto.line.contains("cleared by the owner"));
}

/// A chain event for an action is left out only when an Orbit action in the list made its
/// transaction. One Orbit didn't make (or with no transaction) is shown, said plainly and flagged.
#[test]
fn a_chain_action_orbit_didnt_make_never_vanishes() {
    let ours = format!("0x{:064x}", 7);
    let mut x = exec("k1", "confirmed", 7, "manage_position", "deposit · USDC");
    x["tx_hash"] = json!(ours.to_uppercase().replacen("0X", "0x", 1));
    let ev = |hash: Option<String>, ts: i64| json!({"kind":"PositionManaged","payload":{},"tx_hash":hash,"block":ts,"ts":ts,"activity":{"chain":"base","category":"actions"}});
    let entries = timeline(
        &[x],
        &[],
        &[
            ev(Some(ours), 7),
            ev(Some(format!("0x{:064x}", 8)), 8),
            ev(None, 9),
        ],
        &[],
    );
    let unmatched: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.technical["unmatched"] == true)
        .collect();
    assert_eq!(unmatched.len(), 2, "{entries:?}");
    for e in &unmatched {
        assert_eq!(e.title, "A position changed with no matching Orbit action");
        assert!(e.line.contains("Check this"));
    }
    assert_eq!(
        entries.len(),
        3,
        "the matched event is the action's echo: {entries:?}"
    );
}

/// A payment row's details carry the event payload plus the amount fields the caller joined,
/// the token and the paying Safe.
#[test]
fn payment_rows_carry_payload_amount_token_and_payer() {
    let payload = json!({"curator":"dialectic","tier":"pro","state":"active","source":"curator_response",
        "tx_hash":"0xabc","note":"Collection reported by curator; chain receipt not independently verified here."});
    let mut event = json!({"safe":"base-safe","kind":"SubscriptionCollectionObserved","payload":payload,
        "tx_hash":"0xabc","block":0,"ts":1_000,"activity":{"chain":"base"}});
    for (k, v) in json!({"payment_amount":"200.00","payment_token":"0xusdc",
        "payment_amount_source":"receipt","payment_matches_quote":true})
    .as_object()
    .unwrap()
    {
        event[k] = v.clone();
    }
    let entries = timeline(&[], &[], &[event], &[]);
    let t = &entries[0].technical;
    assert_eq!(entries[0].category, "payment");
    for key in ["curator", "tier", "state", "source", "tx_hash", "note"] {
        assert_eq!(t[key], payload[key], "{key}");
    }
    assert_eq!(t["amount"], "200.00");
    assert_eq!(t["token"], "0xusdc");
    assert_eq!(t["amount_source"], "receipt");
    assert_eq!(t["amount_matches_quote"], true);
    assert_eq!(t["token_symbol"], "USDC");
    assert_eq!(t["payer_safe"], "base-safe");
    assert_eq!(t["event"], "SubscriptionCollectionObserved");
}

fn review(tier: &str, confirmed: Option<i64>) -> crate::onboard::subscription_consent::Review {
    serde_json::from_value(json!({"confirmed_at":confirmed,"quote":{"schema_version":1,"revision":0,
        "payer":{"safe":"base-safe","chain":"base","chain_id":8453,
            "safe_address":"0x0101010101010101010101010101010101010101",
            "module_address":"0x0202020202020202020202020202020202020202"},
        "curator":"dialectic","endpoint":"https://issuer.example","catalog_digest":"c",
        "terms":{"package_id":"p","tier_id":tier,"amount_raw":"200000000","amount_human":"200.00",
            "period_s":100,"token":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913","token_symbol":"USDC",
            "spender":"0x0303030303030303030303030303030303030303","source":"signed_catalog"},
        "issued_at":900,"expires_at":1200,"quote_digest":"d"}}))
    .unwrap()
}

/// The amount comes from the payment transaction's own receipt (the Base USDC transfer out of
/// the payer Safe), for a renewal long after the original quote's window too; the quote is only
/// a cross-check, and the fallback when no receipt can be read.
#[test]
fn a_renewal_outside_the_quote_window_takes_its_amount_from_the_receipt() {
    use alloy::primitives::{Address, U256};
    let payload = json!({"curator":"dialectic","tier":"pro","state":"active"});
    let usdc = crate::onboard::subscribe::USDC;
    let safe = Address::repeat_byte(1);
    let receiver = Address::repeat_byte(3);
    let pay = |token, from, to, raw: u64| TokenTransfer {
        token,
        from,
        to,
        value: U256::from(raw),
    };
    let r = review("pro", Some(950));
    let to_billing = quote_receiver(Some(&r), &payload);
    assert_eq!(to_billing, Some(receiver));
    let renewal_at = 950 + 10 * 100; // ten periods later
    // A renewal at a new price: the receipt's figure, flagged as not the quote's.
    let receipt = receipt_payment(&[pay(usdc, safe, receiver, 250_000_000)], safe, to_billing);
    let got = payment_amount(
        ReceiptEvidence::Paid(receipt.unwrap()),
        Some(&r),
        &payload,
        renewal_at,
    );
    assert_eq!(got["payment_amount"], "250.00");
    assert_eq!(got["payment_amount_source"], "receipt");
    assert_eq!(got["payment_matches_quote"], false);
    assert_eq!(got["payment_token"], format!("{usdc:#x}"));
    // Same price: matches the quote.
    let same = receipt_payment(&[pay(usdc, safe, receiver, 200_000_000)], safe, to_billing);
    assert_eq!(
        payment_amount(
            ReceiptEvidence::Paid(same.unwrap()),
            Some(&r),
            &payload,
            renewal_at
        )["payment_matches_quote"],
        true
    );
    // A lone USDC transfer out of the Safe to anyone but the billing recipient is never the
    // payment, and with no known recipient (no confirmed quote for these terms) nothing is claimed.
    let elsewhere = [pay(usdc, safe, Address::repeat_byte(7), 5_000_000_000)];
    assert_eq!(receipt_payment(&elsewhere, safe, to_billing), None);
    assert_eq!(
        payment_amount(
            ReceiptEvidence::from_read(Some(&elsewhere), safe, to_billing),
            Some(&r),
            &payload,
            renewal_at
        )["payment_amount"],
        Value::Null
    );
    // Inside the quote's own window, a read receipt that paid someone else, or a reverted
    // payment (read with no transfers), gives no amount: the quote never stands in for it.
    let inside = 1_000;
    for read in [&elsewhere[..], &[][..]] {
        let evidence = ReceiptEvidence::from_read(Some(read), safe, to_billing);
        assert_eq!(evidence, ReceiptEvidence::NoPayment);
        let got = payment_amount(evidence, Some(&r), &payload, inside);
        assert_eq!(got["payment_amount"], Value::Null, "{read:?}");
        assert_eq!(got["payment_amount_source"], Value::Null);
    }
    assert_eq!(
        ReceiptEvidence::from_read(None, safe, to_billing),
        ReceiptEvidence::NotRead
    );
    assert_eq!(
        receipt_payment(&[pay(usdc, safe, receiver, 200_000_000)], safe, None),
        None
    );
    // Only Base USDC out of the payer Safe counts, exactly once.
    let other = Address::repeat_byte(9);
    assert_eq!(
        receipt_payment(
            &[pay(other, safe, receiver, 1), pay(usdc, other, receiver, 1)],
            safe,
            Some(receiver)
        ),
        None
    );
    let two = [pay(usdc, safe, receiver, 5), pay(usdc, safe, other, 7)];
    assert_eq!(
        receipt_payment(&two, safe, Some(receiver)).map(|t| t.value),
        Some(U256::from(5))
    );
    let twice = [pay(usdc, safe, receiver, 5), pay(usdc, safe, receiver, 7)];
    assert_eq!(receipt_payment(&twice, safe, Some(receiver)), None);
    // No readable receipt: the confirmed quote only inside its own window,
    // in the same number format as a receipt amount.
    let fallback = payment_amount(ReceiptEvidence::NotRead, Some(&r), &payload, 1_000);
    assert_eq!(fallback["payment_amount"], "200.00");
    assert_eq!(fallback["payment_amount_source"], "confirmed_quote");
    for (rev, at) in [
        (Some(r.clone()), renewal_at),
        (Some(review("basic", Some(950))), 1_000),
        (Some(review("pro", None)), 1_000),
        (None, 1_000),
    ] {
        assert_eq!(
            payment_amount(ReceiptEvidence::NotRead, rev.as_ref(), &payload, at)["payment_amount"],
            Value::Null
        );
    }
    // A payment not collected never carries the quote's amount.
    let pending = json!({"curator":"dialectic","tier":"pro","state":"not_collected"});
    assert_eq!(
        payment_amount(ReceiptEvidence::NotRead, Some(&r), &pending, 1_000)["payment_amount"],
        Value::Null
    );
}

/// After Basic → Pro the confirmed quote on file is Pro's. The Basic payment's own receipt (to
/// the same billing recipient) still gives its amount; it is not "the quote's", and another
/// curator's quote, or an unconfirmed one, names no recipient.
#[test]
fn an_earlier_tiers_payment_keeps_its_amount_after_an_upgrade() {
    use alloy::primitives::{Address, U256};
    let basic = json!({"curator":"dialectic","tier":"basic","state":"active"});
    let usdc = crate::onboard::subscribe::USDC;
    let safe = Address::repeat_byte(1);
    let receiver = Address::repeat_byte(3);
    let pro = review("pro", Some(2_000));
    let to = quote_receiver(Some(&pro), &basic);
    assert_eq!(to, Some(receiver));
    let paid = [TokenTransfer {
        token: usdc,
        from: safe,
        to: receiver,
        value: U256::from(2_000u64),
    }];
    let got = payment_amount(
        ReceiptEvidence::from_read(Some(&paid), safe, to),
        Some(&pro),
        &basic,
        1_000,
    );
    assert_eq!(got["payment_amount"], "0.002");
    assert_eq!(got["payment_amount_source"], "receipt");
    assert_eq!(got["payment_matches_quote"], Value::Null);
    // Never the Pro quote's figure for the Basic row when no receipt is read.
    assert_eq!(
        payment_amount(ReceiptEvidence::NotRead, Some(&pro), &basic, 2_050)["payment_amount"],
        Value::Null
    );
    let other = json!({"curator":"someone-else","tier":"basic","state":"active"});
    assert_eq!(quote_receiver(Some(&pro), &other), None);
    assert_eq!(quote_receiver(Some(&review("pro", None)), &basic), None);
}

#[test]
fn kind_maps_what_orbit_records_and_never_guesses() {
    let hl = Some("hyperliquid");
    assert_eq!(kind_of(Some("swap"), None), "swap");
    assert_eq!(kind_of(Some("bridge"), None), "bridge");
    assert_eq!(kind_of(Some("manage_position"), hl), "perp");
    assert_eq!(kind_of(Some("hyperliquid_protective_order"), None), "perp");
    assert_eq!(kind_of(Some("manage_position"), Some("aavev3")), "position");
    assert_eq!(kind_of(Some("manage_position"), None), "position");
    assert_eq!(kind_of(Some("harvest"), hl), "position");
    for k in ["owner_change", "permission_root", "upgrade", "set_control"] {
        assert_eq!(kind_of(Some(k), None), "wallet_change", "{k}");
    }
    for k in [
        "gas_top_up",
        "gas_route",
        "gas_return",
        "guardian_funding",
        "erc20_transfer",
        "raw",
        "guardian_pause",
        "something_new",
    ] {
        assert_eq!(kind_of(Some(k), hl), "other", "{k}");
    }
    assert_eq!(kind_of(None, None), "other");
}

#[test]
fn kind_is_set_whatever_the_outcome() {
    let mut perp = exec("p", "failed", 10, "manage_position", "Open");
    perp["activity"]["protocol"] = json!("hyperliquid");
    for (x, want) in [
        (exec("a", "success", 30, "swap", "Swap"), "swap"),
        (exec("b", "failed", 20, "bridge", "Bridge"), "bridge"),
        (perp, "perp"),
        (exec("g", "success", 5, "gas_top_up", "Gas top-up"), "other"),
    ] {
        assert_eq!(from_execution(&x).kind, want);
    }
    let stopped = op("o", st::POLICY_DENIED, 40, Some("policy_denied"));
    let stopped = from_operation(&stopped).unwrap();
    assert_eq!((stopped.category, stopped.kind), ("stopped", "swap"));
}

#[test]
fn payments_and_permission_changes_from_events_carry_their_kind() {
    let paid = json!({"kind":"SubscriptionCollectionObserved","tx_hash":"0x01","block":1,"ts":5,
        "payload":{"tier":"pro","state":"not_collected"},"activity":{"chain":"base"}});
    let root =
        json!({"kind":"AllowedInstrRootChanged","tx_hash":"0x02","block":2,"ts":6,"payload":{}});
    let paused = json!({"kind":"Paused","tx_hash":"0x03","block":3,"ts":7,"payload":{}});
    assert_eq!(from_event(&paid).unwrap().kind, "payment");
    assert_eq!(from_event(&root).unwrap().kind, "wallet_change");
    assert_eq!(from_event(&paused).unwrap().kind, "other");
    let stray = json!({"kind":"PositionManaged","tx_hash":"0x04","block":4,"ts":8,
        "activity":{"category":"actions","kind":"manage_position","protocol":"hyperliquid","chain":"hyperevm"}});
    assert_eq!(unmatched_action(&stray).kind, "perp");
}

#[test]
fn a_review_is_kinded_by_its_action_and_protocol() {
    let need = |technical: Value| super::super::needs_you::NeedItem {
        title_at: None,
        sign_return: None,
        id: "review:pc_2".into(),
        kind: "review",
        title: "t".into(),
        detail: None,
        network: Some("hyperevm".into()),
        since: 1,
        review: Some(super::super::needs_you::ReviewTiming {
            id: "pc_2".into(),
            mode: "explicit_approval".into(),
            resolve_after: None,
            expires_unix: 2,
        }),
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: None,
        open_safe: None,
        technical,
    };
    let perp = need(json!({"action":{"kind":"manage_position"},"protocol":"hyperliquid"}));
    let lend = need(json!({"action":{"kind":"manage_position"},"protocol":"aavev3"}));
    let unknown = need(json!({}));
    assert_eq!(from_review(&perp).unwrap().kind, "perp");
    assert_eq!(from_review(&lend).unwrap().kind, "position");
    assert_eq!(from_review(&unknown).unwrap().kind, "other");
}

/// A paired browser's pause and a pairing the agent or its expiry ended: plain lines naming the
/// approval key by its last 4 characters; the full address only in `technical`.
#[test]
fn paired_browser_rows_name_the_key_by_its_end_only() {
    let owner = "0x000000000000000000000000000000000000bEEF";
    let row = |kind: &str, code: &str| {
        json!({"id":"x","machine":"all","kind":kind,"status":"executed","reason_code":code,
               "reason":owner,"updated_unix":5,"created_unix":5})
    };
    let pause = from_operation(&row(PORTAL_PAUSE_KIND, "onchain")).unwrap();
    assert_eq!(pause.title, "Paused from your paired browser");
    assert_eq!(
        pause.line,
        "Paused Orbit and on-chain · paired with your approval key ending bEEF"
    );
    let agent = from_operation(&row(PORTAL_END_KIND, "agent")).unwrap();
    assert_eq!(agent.title, "A paired browser was ended");
    assert_eq!(
        agent.line,
        "Ended by your agent · paired with your approval key ending bEEF. It can no longer show or pause Orbit."
    );
    let expired = from_operation(&row(PORTAL_END_KIND, "expired")).unwrap();
    assert!(expired.line.starts_with("Its time ran out · "));
    for e in [&pause, &agent, &expired] {
        assert!(!e.line.contains(owner) && !e.title.contains(owner));
        assert_eq!(e.technical["owner"], owner);
    }
}

/// A send Orbit couldn't settle may be on chain: the line says so and says what to do first.
#[test]
fn a_send_that_needs_a_check_says_it_may_have_gone_through() {
    let e = from_operation(&op("m", st::MANUAL_CHECK_REQUIRED, 1, None)).unwrap();
    assert_eq!(e.category, "progress");
    assert_eq!(
        e.line,
        "This may have gone through. Ask your agent to show the position before trying again."
    );
    assert!(e.dismiss_id.is_none());
}
