//! The Activity timeline in the owner's words.
//!
//! One flat list, newest first, built from the execution, operation and event records plus the
//! reviews waiting for the owner. Each entry has a category, a plain title and line, and the
//! record behind "details". Grouping by day happens on the page (the owner's day, not the server's).

use serde::Serialize;
use serde_json::{Value, json};

use super::needs_you::NeedItem;
use super::plain_words::{rule_words, stopped_line, title_from_label};
use crate::reliability::status as st;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub time: i64,
    /// `done` | `waiting` (for the owner) | `stopped` (by the owner's limits)
    /// | `failed` (didn't go through) | `progress` | `payment` | `info`.
    pub category: &'static str,
    /// What sort of thing it was, for the page's filters, whatever the outcome:
    /// `swap` | `bridge` | `perp` | `position` | `payment` | `wallet_change` | `other`.
    /// See [`kind_of`].
    pub kind: &'static str,
    pub title: String,
    /// One line, without the time (the page adds it).
    pub line: String,
    pub network: Option<String>,
    /// A review the owner can approve or reject.
    pub review_id: Option<String>,
    /// An operation the owner may clear from the list: it never sent anything and can no
    /// longer run.
    pub dismiss_id: Option<String>,
    pub technical: Value,
}

/// The line of a send Orbit couldn't settle by itself: it may be on chain.
pub const MAY_HAVE_GONE_THROUGH: &str =
    "This may have gone through. Ask your agent to show the position before trying again.";

/// Statuses that never sent anything and can no longer run. Rows in these settle on their
/// own after [`crate::reliability::SETTLE_AFTER_S`], or when the owner clears them.
pub fn never_sent_final(status: &str) -> bool {
    crate::reliability::is_settleable(status)
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// The filter kind for an activity kind as Orbit records it, with the protocol of its
/// library action when known. A position action on Hyperliquid is a perp. Anything not
/// listed is `other`: an unknown kind is never guessed into a filter.
pub fn kind_of(kind: Option<&str>, protocol: Option<&str>) -> &'static str {
    match kind {
        Some("swap") => "swap",
        Some("bridge") => "bridge",
        Some("hyperliquid_protective_order") => "perp",
        Some("manage_position") if protocol == Some("hyperliquid") => "perp",
        Some("manage_position" | "harvest") => "position",
        Some("owner_change" | "permission_root" | "upgrade" | "set_control") => "wallet_change",
        _ => "other",
    }
}

fn routine(kind: Option<&str>) -> bool {
    matches!(
        kind,
        Some("gas_top_up" | "guardian_funding" | "gas_route" | "gas_return")
    )
}

/// An action sent in place of an earlier transfer says which of the two went through
/// (`reliability::instead_of`).
fn earlier_transfer(row: &Value) -> Option<(&'static str, String)> {
    let told = row.get("earlier_transfer").filter(|t| t.is_object())?;
    let category = match s(told, "category")? {
        "done" => "done",
        "failed" => "failed",
        _ => "progress",
    };
    Some((category, s(told, "line")?.to_string()))
}

/// An executed (or attempted) action from `list_executions`.
pub fn from_execution(x: &Value) -> Entry {
    let a = x.get("activity").cloned().unwrap_or_default();
    let kind = s(&a, "kind");
    let status = s(x, "status").unwrap_or_default();
    let (category, line) = match status {
        "success" | "executed" | "confirmed" | "observed" => (
            if routine(kind) { "info" } else { "done" },
            "Done".to_string(),
        ),
        "failed" | "reverted" | "dropped" | "refused" | "never_broadcast" => {
            ("failed", "Didn’t go through".to_string())
        }
        _ => ("progress", "In progress".to_string()),
    };
    let (category, line) = earlier_transfer(x).unwrap_or((category, line));
    Entry {
        id: format!("execution:{}", s(x, "idempotency_key").unwrap_or_default()),
        time: x.get("ts_unix").and_then(Value::as_i64).unwrap_or_default(),
        category,
        kind: kind_of(kind, s(&a, "protocol")),
        title: title_from_label(kind, s(&a, "label")),
        line,
        network: s(&a, "chain").map(str::to_string),
        review_id: None,
        dismiss_id: None,
        technical: json!({
            "status": status,
            "transaction": s(&a, "transaction_url").or(s(x, "tx_hash")),
            "safe": s(x, "safe"),
            "requested_by": s(x, "initiator"),
            "review": x.get("review"),
        }),
    }
}

/// An operation from `list_operations`.
/// The operation kind of a pause sent from a paired browser (`tools/portal_pause.rs`): its
/// `reason` is the pairing owner's address, its `reason_code` what was done.
pub const PORTAL_PAUSE_KIND: &str = "portal_pause";
/// The operation kind of a pairing the agent or its expiry ended (`tools/portal_lifecycle.rs`):
/// `reason` is the pairing owner's address, `reason_code` `agent` or `expired`.
pub const PORTAL_END_KIND: &str = "portal_end";

/// The operation kind of a connected wallet taken out of Orbit on this device
/// (`tools/disconnect_wallet.rs`): `reason` is its address, `reason_code` its network.
pub const WALLET_DISCONNECTED_KIND: &str = "wallet_disconnected";

fn wallet_disconnected_entry(o: &Value) -> Entry {
    let id = s(o, "id").unwrap_or_default();
    let which = match s(o, "reason").filter(|a| a.len() >= 4) {
        Some(a) => format!("the wallet ending {}", &a[a.len() - 4..]),
        None => "it".to_string(),
    };
    Entry {
        id: format!("operation:{id}"),
        time: o
            .get("updated_unix")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        category: "info",
        kind: "other",
        title: "A wallet was taken out of Orbit".to_string(),
        line: format!(
            "Your agent took {which} out of Orbit on this device. Nothing changed on the network."
        ),
        network: s(o, "reason_code").map(str::to_string),
        review_id: None,
        dismiss_id: None,
        technical: json!({ "status": s(o, "status"), "safe": s(o, "machine") }),
    }
}

/// A paired browser ended by the agent or by its expiry: it can no longer show or pause Orbit.
fn portal_end_entry(o: &Value) -> Entry {
    let why = match s(o, "reason_code") {
        Some("expired") => "Its time ran out",
        _ => "Ended by your agent",
    };
    let id = s(o, "id").unwrap_or_default();
    Entry {
        id: format!("operation:{id}"),
        time: o
            .get("updated_unix")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        category: "info",
        kind: "other",
        title: "A paired browser was ended".to_string(),
        line: match s(o, "reason").filter(|a| a.len() >= 4) {
            Some(a) => format!(
                "{why} · paired with your approval key ending {}. It can no longer show or pause Orbit.",
                &a[a.len() - 4..]
            ),
            None => format!("{why}. It can no longer show or pause Orbit."),
        },
        network: None,
        review_id: None,
        dismiss_id: None,
        technical: json!({ "status": s(o, "status"), "code": s(o, "reason_code"), "owner": s(o, "reason") }),
    }
}

/// A paired browser's pause, naming the owner it was paired to (Security, P5).
fn portal_pause_entry(o: &Value) -> Entry {
    let done = s(o, "reason_code").unwrap_or("soft");
    let how = match done {
        "onchain" => "Orbit and on-chain",
        "waiting_owner" => "Orbit; the on-chain pause waits for you under Needs you",
        _ => "Orbit",
    };
    let id = s(o, "id").unwrap_or_default();
    Entry {
        id: format!("operation:{id}"),
        time: o
            .get("updated_unix")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        category: "info",
        kind: "other",
        title: "Paused from your paired browser".to_string(),
        // Named as the owner page names it ("approval key ending …"); the full address is in
        // `technical.owner`.
        line: match s(o, "reason").filter(|a| a.len() >= 4) {
            Some(a) => format!(
                "Paused {how} · paired with your approval key ending {}",
                &a[a.len() - 4..]
            ),
            None => format!("Paused {how}"),
        },
        network: None,
        review_id: None,
        dismiss_id: None,
        technical: json!({ "status": s(o, "status"), "code": done, "owner": s(o, "reason") }),
    }
}

pub fn from_operation(o: &Value) -> Option<Entry> {
    if s(o, "kind") == Some(PORTAL_PAUSE_KIND) {
        return Some(portal_pause_entry(o));
    }
    if s(o, "kind") == Some(PORTAL_END_KIND) {
        return Some(portal_end_entry(o));
    }
    if s(o, "kind") == Some(WALLET_DISCONNECTED_KIND) {
        return Some(wallet_disconnected_entry(o));
    }
    let a = o.get("activity").cloned().unwrap_or_default();
    let kind = s(&a, "kind").or(s(o, "kind"));
    let status = s(o, "status").unwrap_or_default();
    let code = s(o, "reason_code");
    // Kept to be watched after its action went out again: shown once the network has it too.
    if o["first_version_only"] == true && !matches!(status, st::EXECUTED | st::REVERTED) {
        return None;
    }
    let (category, line) = match status {
        st::DEV_COMPLETED => return None, // a practice run, not the owner's history
        st::EXECUTED | st::EXECUTED_ATTESTED => (
            if routine(kind) { "info" } else { "done" },
            "Done".to_string(),
        ),
        st::POLICY_DENIED => ("stopped", stopped_line(code)),
        st::REVIEW_EXPIRED => (
            "info",
            "You didn’t answer in time · nothing was sent".to_string(),
        ),
        st::SETTLED => match code.and_then(rule_words) {
            Some(_) => ("stopped", stopped_line(code)),
            None => ("failed", "Didn’t go through · nothing moved".to_string()),
        },
        st::PENDING | st::SEND_UNCONFIRMED | st::RECEIPT_UNCONFIRMED => {
            ("progress", "In progress".to_string())
        }
        st::MANUAL_CHECK_REQUIRED => ("progress", MAY_HAVE_GONE_THROUGH.to_string()),
        st::REFUNDED => ("info", "Refunded".to_string()),
        st::NOT_EXECUTED_ATTESTED | st::CANCELLED | st::NOT_ON_CHAIN => {
            ("info", "Didn’t happen · nothing moved".to_string())
        }
        _ => ("failed", "Didn’t go through".to_string()),
    };
    let (category, line) = earlier_transfer(o).unwrap_or((category, line));
    let id = s(o, "id").unwrap_or_default();
    // A row the owner cleared stays in view, said so.
    let line = if status == st::SETTLED
        && s(o, "remediation") == Some(crate::reliability::settle::CLEARED_BY_OWNER)
    {
        format!("{line} · cleared by the owner")
    } else {
        line
    };
    Some(Entry {
        id: format!("operation:{id}"),
        time: o
            .get("updated_unix")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        category,
        kind: kind_of(kind, s(&a, "protocol")),
        title: title_from_label(kind, s(&a, "label")),
        line,
        network: s(&a, "chain").map(str::to_string),
        review_id: None,
        dismiss_id: never_sent_final(status).then(|| id.to_string()),
        technical: json!({
            "status": status,
            "code": code,
            "reason": s(o, "reason"),
            "next_step": s(o, "remediation"),
            "transaction": s(&a, "transaction_url").or(s(o, "tx_hash")),
            "safe": s(o, "machine"),
        }),
    })
}

/// A recorded event from the history (payments and account changes).
/// Chain events for actions are left out here: the action itself is
/// already an entry. One with no matching Orbit action is kept by
/// [`timeline`] through [`unmatched_action`], so nothing on chain vanishes.
pub fn from_event(e: &Value) -> Option<Entry> {
    let a = e.get("activity").cloned().unwrap_or_default();
    let kind = s(e, "kind").unwrap_or_default();
    let payload = e.get("payload").cloned().unwrap_or_default();
    let (category, title, line): (&'static str, String, String) = match kind {
        "SubscriptionCollectionObserved" => {
            let tier = s(&payload, "tier").map(|t| {
                let mut c = t.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            });
            let tier = tier.unwrap_or_else(|| "your plan".into());
            match s(&payload, "state") {
                Some("active") => ("payment", format!("Paid for {tier}"), "Payment".into()),
                Some("not_collected") => (
                    "payment",
                    format!("{tier} payment not taken yet"),
                    "Payment".into(),
                ),
                _ => (
                    "payment",
                    format!("{tier} payment"),
                    "Payment · in progress".into(),
                ),
            }
        }
        "MandateActivated" => ("info", "Your new limits are on".into(), "Info".into()),
        "MandateDeactivated" => ("info", "Your limits were turned off".into(), "Info".into()),
        "AllowedInstrRootChanged" => (
            "info",
            "What your agent may do was updated".into(),
            "Info".into(),
        ),
        "Paused" | "Suspended" => (
            "info",
            "Your agent was paused on your wallet".into(),
            "Info".into(),
        ),
        "Unpaused" | "Unsuspended" => (
            "info",
            "Your agent can run again on your wallet".into(),
            "Info".into(),
        ),
        "OperatorAdded" => ("info", "Agent wallet added".into(), "Info".into()),
        "OperatorRemoved" => ("info", "Agent wallet removed".into(), "Info".into()),
        "LossHoldsReset" => (
            "info",
            "You lifted the loss check holds".into(),
            "Info".into(),
        ),
        "ProtectionStartedAfterPayment" => (
            "info",
            "Protection was started after its payment arrived".into(),
            "Info".into(),
        ),
        "ProtectionStartedPaymentOpen" => (
            "info",
            "Protection was started; the earlier payment is still open".into(),
            "Info".into(),
        ),
        "ProtectionPaymentClosing" => (
            "info",
            "Orbit is closing a protection payment that is no longer needed, for the network fee".into(),
            "Info".into(),
        ),
        "ProtectionPaymentArrived" => (
            "info",
            "The earlier protection payment went through after all, so it wasn't closed".into(),
            "Info".into(),
        ),
        "ProtectionPaymentClosed" => (
            "info",
            "A protection payment that was no longer needed was closed; only the network fee was paid".into(),
            "Info".into(),
        ),
        "operation_corrected" => (
            "info",
            match s(&payload, "status") {
                Some(st::REVERTED) => crate::activity::CORRECTED_REVERTED,
                Some(st::PENDING) => crate::activity::CORRECTED_PENDING,
                _ => crate::activity::CORRECTED_EXECUTED,
            }
            .into(),
            "Info".into(),
        ),
        "BreakerTripped" => (
            "stopped",
            "Your loss limit paused new positions".into(),
            "Stopped by your limits".into(),
        ),
        "BreakerReset" => ("info", "Your loss limit restarted".into(), "Info".into()),
        "ReviewOutcomeRecorded" | "AgentChatApproval" => {
            ("info", "A review was answered".into(), "Info".into())
        }
        _ => return None,
    };
    let hash = s(e, "tx_hash").unwrap_or_default();
    let mut technical = json!({"event": kind, "transaction": s(&a, "transaction_url").or(Some(hash).filter(|h| h.starts_with("0x")))});
    if kind == "SubscriptionCollectionObserved" {
        payment_technical(&mut technical, e, &payload);
    }
    Some(Entry {
        id: format!(
            "event:{kind}:{hash}:{}",
            e.get("block").and_then(Value::as_i64).unwrap_or_default()
        ),
        time: e.get("ts").and_then(Value::as_i64).unwrap_or_default(),
        category,
        kind: match kind {
            "SubscriptionCollectionObserved" => "payment",
            "AllowedInstrRootChanged" => "wallet_change",
            _ => "other",
        },
        title,
        line,
        network: s(&a, "chain").map(str::to_string),
        review_id: None,
        dismiss_id: None,
        technical,
    })
}

/// A payment row's "details" carry the event's own payload (`curator`, `tier`, `state`,
/// `source`, `tx_hash`, `note`) plus the amount, the token and the Safe that paid. The caller
/// sets `payment_amount`, `payment_token`, `payment_amount_source` and `payment_matches_quote`
/// on the event ([`payment_amount`]); each is `null` when not known.
fn payment_technical(technical: &mut Value, e: &Value, payload: &Value) {
    for key in ["curator", "tier", "state", "source", "tx_hash", "note"] {
        technical[key] = payload.get(key).cloned().unwrap_or(Value::Null);
    }
    let field = |k: &str| e.get(k).cloned().unwrap_or(Value::Null);
    technical["amount"] = field("payment_amount");
    // Base USDC only (`onboard::subscribe::USDC`): the only token counted.
    technical["token_symbol"] = json!("USDC");
    technical["token"] = field("payment_token");
    // `receipt` (the payment transaction's own USDC transfer) or
    // `confirmed_quote` (receipt unreadable; the quote that covered it).
    technical["amount_source"] = field("payment_amount_source");
    // The receipt amount against the confirmed quote for this tier, when
    // one exists: a cross-check only, never the amount.
    technical["amount_matches_quote"] = field("payment_matches_quote");
    technical["payer_safe"] = e.get("safe").cloned().unwrap_or(Value::Null);
}

/// One ERC-20 `Transfer` log of a payment transaction's receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenTransfer {
    pub token: alloy::primitives::Address,
    pub from: alloy::primitives::Address,
    pub to: alloy::primitives::Address,
    pub value: alloy::primitives::U256,
}

/// What a payment transaction paid, from its own receipt: the one Base USDC transfer out of
/// the payer Safe to the billing recipient. With no known recipient, or not exactly one such
/// transfer, nothing is claimed.
pub fn receipt_payment(
    transfers: &[TokenTransfer],
    payer: alloy::primitives::Address,
    receiver: Option<alloy::primitives::Address>,
) -> Option<TokenTransfer> {
    let receiver = receiver?;
    let mut paid = transfers.iter().filter(|t| {
        t.token == crate::onboard::subscribe::USDC
            && t.from == payer
            && t.to == receiver
            && !t.value.is_zero()
    });
    match (paid.next(), paid.next()) {
        (Some(one), None) => Some(*one),
        _ => None,
    }
}

/// The confirmed quote for this payment's curator and tier, if any.
fn same_terms<'a>(
    review: Option<&'a crate::onboard::subscription_consent::Review>,
    payload: &Value,
) -> Option<&'a crate::onboard::subscription_consent::Review> {
    let review = review?;
    review.confirmed_at?;
    (s(payload, "tier") == Some(review.quote.terms.tier_id.as_str())
        && s(payload, "curator") == Some(review.quote.curator.as_str()))
    .then_some(review)
}

/// The billing recipient a payment to this curator must reach: the confirmed
/// quote's, for the same curator.
///
/// The tier is deliberately not matched: Orbit keeps one confirmed quote per payer (the
/// latest), and the recipient is the curator's billing address, not the tier's. A past
/// payment's receipt must still pay exactly that address. The tier still decides the quote
/// fallback and the cross-check ([`same_terms`]).
pub fn quote_receiver(
    review: Option<&crate::onboard::subscription_consent::Review>,
    payload: &Value,
) -> Option<alloy::primitives::Address> {
    let review = review?;
    review.confirmed_at?;
    (s(payload, "curator") == Some(review.quote.curator.as_str())).then_some(())?;
    review.quote.terms.spender.parse().ok()
}

/// What the payment transaction's receipt says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptEvidence {
    /// Not read yet, or the last read failed: the receipt says nothing.
    NotRead,
    /// Read: this one transfer paid the billing recipient.
    Paid(TokenTransfer),
    /// Read, and it shows no payment to the billing recipient (another
    /// recipient, no transfer, or the transaction reverted).
    NoPayment,
}

impl ReceiptEvidence {
    /// From a read receipt's transfers (`None`: not read or read failed).
    pub fn from_read(
        transfers: Option<&[TokenTransfer]>,
        payer: alloy::primitives::Address,
        receiver: Option<alloy::primitives::Address>,
    ) -> Self {
        match transfers {
            None => ReceiptEvidence::NotRead,
            Some(t) => match receipt_payment(t, payer, receiver) {
                Some(paid) => ReceiptEvidence::Paid(paid),
                None => ReceiptEvidence::NoPayment,
            },
        }
    }
}

/// The payment row's amount fields, in order of evidence:
/// 1. a read receipt's USDC transfer from the payer Safe to the billing
///    recipient (any term, renewals included), cross-checked against the
///    confirmed quote when one exists;
/// 2. a read receipt that shows no such payment (or reverted): nothing;
/// 3. only when the receipt hasn't been read (or the read failed), the
///    confirmed quote, when it covered this collected payment (same curator
///    and tier, confirmed at or before it, inside its own signed period);
/// 4. otherwise nothing. Never a current price.
pub fn payment_amount(
    receipt: ReceiptEvidence,
    review: Option<&crate::onboard::subscription_consent::Review>,
    payload: &Value,
    paid_at: i64,
) -> Value {
    let quote = same_terms(review, payload);
    if let ReceiptEvidence::Paid(t) = receipt {
        return json!({
            "payment_amount": crate::portfolio::humanize_u256(t.value, 6),
            "payment_token": format!("{:#x}", t.token),
            "payment_amount_source": "receipt",
            "payment_matches_quote": quote.map(|r| r.quote.terms.amount_raw == t.value.to_string()),
        });
    }
    // Only a collected payment ("active") can carry the quote's amount.
    let collected = s(payload, "state") == Some("active");
    let unread = receipt == ReceiptEvidence::NotRead;
    let covered = quote.filter(|_| collected && unread).filter(|r| {
        let confirmed = r.confirmed_at.unwrap_or(i64::MAX);
        i64::try_from(r.quote.terms.period_s)
            .is_ok_and(|p| confirmed <= paid_at && paid_at < confirmed.saturating_add(p))
    });
    match covered {
        Some(r) => json!({
            // The same number format as a receipt amount.
            "payment_amount": r.quote.terms.amount_raw.parse::<alloy::primitives::U256>().ok()
                .map(|raw| crate::portfolio::humanize_u256(raw, 6)),
            "payment_token": format!("{:#x}", crate::onboard::subscribe::USDC),
            "payment_amount_source": "confirmed_quote",
            "payment_matches_quote": null,
        }),
        None => json!({
            "payment_amount": null,
            "payment_token": null,
            "payment_amount_source": null,
            "payment_matches_quote": null,
        }),
    }
}

/// A chain event for an action (a position change, a swap, a bridge) whose transaction no
/// Orbit action in the list made. Never hidden: said plainly, and flagged for the owner.
pub fn unmatched_action(e: &Value) -> Entry {
    let a = e.get("activity").cloned().unwrap_or_default();
    let kind = s(e, "kind").unwrap_or_default();
    let hash = s(e, "tx_hash").unwrap_or_default();
    Entry {
        id: format!(
            "event:{kind}:{hash}:{}",
            e.get("block").and_then(Value::as_i64).unwrap_or_default()
        ),
        time: e.get("ts").and_then(Value::as_i64).unwrap_or_default(),
        category: "info",
        kind: kind_of(s(&a, "kind"), s(&a, "protocol")),
        title: "A position changed with no matching Orbit action".into(),
        line: "Check this · Orbit didn't make this change".into(),
        network: s(&a, "chain").map(str::to_string),
        review_id: None,
        dismiss_id: None,
        technical: json!({"event": kind, "unmatched": true, "transaction": s(&a, "transaction_url").or(Some(hash).filter(|h| h.starts_with("0x")))}),
    }
}

/// A review waiting for the owner.
pub fn from_review(n: &NeedItem) -> Option<Entry> {
    let r = n.review.as_ref()?;
    Some(Entry {
        id: n.id.clone(),
        time: n.since,
        category: "waiting",
        kind: kind_of(
            n.technical["action"]["kind"].as_str(),
            n.technical["protocol"].as_str(),
        ),
        title: n.title.clone(),
        line: match &n.detail {
            Some(why) => format!("Waiting for you · {}", lower_first(why)),
            None => "Waiting for you".into(),
        },
        network: n.network.clone(),
        review_id: Some(r.id.clone()),
        dismiss_id: None,
        technical: n.technical.clone(),
    })
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_lowercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// The lifts an executed re-add made (issue 199 Y4), as activity lines.
pub fn readd_lifts(rows: &[Value]) -> Vec<Entry> {
    rows.iter()
        .filter_map(|r| {
            let at_ms = r["at_ms"].as_u64()?;
            let safe = s(r, "safe")?;
            Some(Entry {
                id: format!("hl-readd-lift:{safe}:{at_ms}"),
                time: i64::try_from(at_ms / 1000).ok()?,
                category: "info",
                kind: "wallet_change",
                title: crate::hl_agent::READD_LIFT_ACTIVITY.into(),
                line: "Info".into(),
                network: s(r, "chain").map(str::to_owned),
                review_id: None,
                dismiss_id: None,
                technical: Value::Null,
            })
        })
        .collect()
}

/// The whole timeline, newest first. An operation that is also an
/// execution appears once (the execution carries the outcome).
pub fn timeline(
    executions: &[Value],
    operations: &[Value],
    events: &[Value],
    reviews: &[NeedItem],
) -> Vec<Entry> {
    let executed: std::collections::BTreeSet<&str> = executions
        .iter()
        .filter_map(|x| s(x, "idempotency_key"))
        .collect();
    let mut out: Vec<Entry> = reviews.iter().filter_map(from_review).collect();
    out.extend(executions.iter().map(from_execution));
    out.extend(
        operations
            .iter()
            .filter(|o| s(o, "id").is_none_or(|id| !executed.contains(id)))
            .filter_map(from_operation),
    );
    // The transactions Orbit's own actions made: a chain event for an action
    // is that action's echo only when its transaction is one of them.
    let ours: std::collections::BTreeSet<String> = executions
        .iter()
        .chain(operations)
        .filter_map(|r| s(r, "tx_hash"))
        .map(str::to_ascii_lowercase)
        .collect();
    out.extend(events.iter().filter_map(|e| {
        from_event(e).or_else(|| {
            let action = e["activity"]["category"] == "actions";
            let matched = s(e, "tx_hash").is_some_and(|h| ours.contains(&h.to_ascii_lowercase()));
            (action && !matched).then(|| unmatched_action(e))
        })
    }));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|e| seen.insert(e.id.clone()));
    out.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.id.cmp(&b.id)));
    out
}

#[cfg(test)]
#[path = "activity_feed_tests.rs"]
mod tests;
