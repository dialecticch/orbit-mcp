//! The one-period subscription renewal, run by the agent's own routine under
//! the owner's signed mandate consent. Exactly the existing path (fresh signed
//! quote, exact one-period approval, one collection), with the mandate consent
//! standing in for the per-period chat confirmation.

use super::Service;
use crate::onboard::subscription_consent as consent;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde_json::{Value, json};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenewSubscriptionArgs {
    /// The Base payer Safe. Falls back to the default Safe if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

/// How the owner answers a renewal that stopped for them.
macro_rules! owner_route {
    () => {
        "Tell the owner and wait for their answer. Do not renew by hand without it. The owner \
         answers in one of two ways. In chat: show them the plan with present_subscription_quote \
         and, on their yes, call confirm_subscription with that quote's tier and payment \
         reference, then follow its next (the one approval and check_now). Or they renew on the \
         owner page under Billing."
    };
}
pub(crate) const ASK_OWNER: &str = owner_route!();
const ASK_OWNER_AND_FUND: &str = concat!(
    owner_route!(),
    " The Safe on Base that pays for the plan also needs more USDC (funds says how much), so \
     ask them to add funds too."
);

fn body(r: &CallToolResult) -> Value {
    r.content
        .first()
        .and_then(|c| c.as_text())
        .and_then(|t| serde_json::from_str(&t.text).ok())
        .unwrap_or(Value::Null)
}

fn out(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        super::json_pretty(&v),
    )]))
}

#[tool_router(router = renewal_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "SUBSCRIPTION RENEWAL, operator-paid, no owner signature. Renews exactly ONE period when it is due (from one day before next_payment_due, and after it while the plan is still on), under the owner's automatic-renewal consent in the active mandate (global.auto_renew: plan and maximum price per period). Does nothing when no renewal is due, so a daily routine may call it. A plan whose period got longer at the same or a lower price since the last payment still renews. Stops with status needs_owner when the plan differs, the price is above the signed maximum or higher than the last payment, the period got shorter, or Orbit has no payment on record yet: reason_code names the cause, reason says it in plain words, and next says how the owner answers (present_subscription_quote then confirm_subscription on their yes, or the owner page under Billing). Never approves more than one period; never collects twice for one period."
    )]
    pub(crate) async fn renew_subscription(
        &self,
        Parameters(args): Parameters<RenewSubscriptionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, _) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        // One renewal per paying Safe at a time, across processes and across
        // the agent's routine and the background check. The check, the
        // approval, the collection and the record all happen under this lock.
        let Ok(_renewal) = renewal_lock(&self.settings().state_dir(), cfg.safe) else {
            return out(json!({
                "renewed": false,
                "status": "in_progress",
                "next": "Another renewal for this Safe is running. Do not start a second one; read get_billing_status later.",
            }));
        };
        let answer = body(&self.renew_locked(machine).await?);
        let answer = self.after_approval(answer).await;
        out(answer)
    }

    /// A run that stopped after an approval step without a payment must not
    /// leave a one-period allowance standing unseen. Orbit's signed root holds
    /// no instruction that lowers an allowance, so it reads the allowance and,
    /// if any is left, hands the stop to the owner.
    pub(crate) async fn after_approval(&self, mut answer: Value) -> Value {
        let Some(map) = answer.as_object_mut() else {
            return answer;
        };
        let check = map
            .remove(APPROVAL_STEP)
            .and_then(|v| v.as_object().cloned());
        let Some(check) = check else {
            return answer;
        };
        if matches!(
            answer["status"].as_str(),
            Some("renewed" | "payment_pending" | "payment_unconfirmed")
        ) {
            return answer;
        }
        let (Some(owner), Some(spender)) = (
            check
                .get("owner")
                .and_then(|v| v.as_str())
                .and_then(|v| v.parse().ok()),
            check
                .get("spender")
                .and_then(|v| v.as_str())
                .and_then(|v| v.parse().ok()),
        ) else {
            return answer;
        };
        let left = self.standing_allowance(owner, spender).await;
        if left.is_none_or(|a| !a.is_zero()) {
            answer["stopped_at"] = answer["status"].clone();
            answer["status"] = json!("needs_owner");
            answer["code"] = json!("allowance_standing");
            answer["reason_code"] = json!("allowance_standing");
            answer["allowance_left"] = match left {
                Some(a) => json!(crate::onboard::paid_progress::usdc_text(a)),
                None => json!("unread"),
            };
            answer["reason"] = json!(ALLOWANCE_STANDING);
            answer["next"] = json!(ASK_OWNER);
        }
        answer
    }

    /// The paying Safe's USDC allowance to the plan's receiver. `None` when
    /// it cannot be read (treated as possibly standing).
    async fn standing_allowance(
        &self,
        owner: alloy::primitives::Address,
        spender: alloy::primitives::Address,
    ) -> Option<alloy::primitives::U256> {
        let providers = self.providers();
        let provider = providers.get("base").ok()?;
        crate::owner::subscription_checkout::ISubscriptionAllowance::new(
            crate::onboard::subscribe::USDC,
            provider,
        )
        .allowance(owner, spender)
        .call()
        .await
        .ok()
    }

    /// `renew_subscription`'s body, run under the renewal lock.
    async fn renew_locked(&self, machine: String) -> Result<CallToolResult, McpError> {
        let Some(signed) = self.renewal_consent(&machine) else {
            return out(json!({
                "renewed": false,
                "status": "no_consent",
                "next": "The mandate does not consent to automatic renewal for this Safe. Ask the owner each period, or propose a mandate revision with global.auto_renew.",
            }));
        };
        // 1. Due? The curator's own picture (with the bounded reconciliation
        //    get_billing_status already does for a recorded payment).
        let cfg = self.machine_cfg(&machine)?;
        let billing = body(
            &self
                .billing_status(
                    super::BillingStatusArgs {
                        machine: Some(machine.clone()),
                        refresh_index: Some(true),
                    },
                    false,
                )
                .await?,
        );
        // The same decision the status line comes from (`decide`, with the
        // activating payment and the signed consent), read back from the
        // billing answer's renewal block, so a payment still being confirmed
        // is never renewed again.
        let renewals: Vec<&Value> = billing["curators"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| &c["renewal"])
            .filter(|r| r["tier"] == signed.tier.as_str())
            .collect();
        // When no curator answered for the signed tier, "none due" is not
        // known. Say so (unconfirmed), never "nothing to do": an unattended
        // agent would otherwise let the plan lapse.
        let unread = billing["curators"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["read"].as_str().is_some_and(|r| r != "reported"));
        if renewals.is_empty() && unread {
            return out(json!({
                "renewed": false,
                "status": "unconfirmed",
                "status_line": billing["status_line"],
                "next": UNCONFIRMED_NEXT,
            }));
        }
        if !renewals.iter().any(|r| r["due"] == true) {
            let next = renewals.iter().find_map(|r| r["next"].as_str()).unwrap_or(
                "Nothing to do now. Call again on your routine; it renews when the period is due.",
            );
            return out(json!({
                "renewed": false,
                "status": "not_due",
                "status_line": billing["status_line"],
                "next": next,
            }));
        }
        // 2. Fresh signed terms, checked against what the owner signed.
        let quote = self
            .current_subscription_quote(&machine, &signed.tier)
            .await?;
        // The paying Safe's balance against the signed price, read once (no
        // spend). An answer that stops for the owner also says when the Safe
        // is short, so the owner hears both at once.
        let funds = self.renewal_funds_now(&quote).await;
        let ask_owner = |ask: crate::onboard::auto_renew::Ask| {
            let mut v = json!({
                "renewed": false,
                "status": "needs_owner",
                "reason_code": ask.code,
                "reason": ask.reason,
                "next": ASK_OWNER,
            });
            if funds["status"] == "short" {
                v["funds"] = funds.clone();
                v["next"] = json!(ASK_OWNER_AND_FUND);
            }
            out(v)
        };
        use crate::onboard::auto_renew::Decision;
        match crate::onboard::auto_renew::decide(&signed.tier, &signed.max_price_per_period, &quote)
        {
            Decision::Renew => {}
            Decision::AskOwner(ask) => return ask_owner(ask),
            Decision::NotYet { from } => return out(not_yet(from, Value::Null)),
        }
        // 3. Orbit's own payment record narrows the renewal. The curator's
        //    billing status above may say "due"; it can never make Orbit pay
        //    without a record, twice in one stored period, or at changed terms.
        let state = self.settings().state_dir();
        // A record Orbit cannot read never pays.
        let Ok(ledger) = crate::onboard::paid_progress::load_sends(
            &state,
            cfg.safe,
            &quote.curator,
            &quote.endpoint,
            &signed.tier,
        ) else {
            return ask_owner(crate::onboard::auto_renew::Ask::record_unreadable());
        };
        // A collection request for this plan that a rate limit or cooldown turned away is still
        // this period's attempt: it is asked about again, with no new approval and no new send.
        let recheck = crate::onboard::paid_progress::load(
            &state,
            cfg.safe,
            &quote.curator,
            &quote.endpoint,
            &signed.tier,
        )
        .ok()
        .flatten()
        .is_some_and(|p| {
            crate::onboard::paid_progress::open_retry(&state, &p, chrono::Utc::now().timestamp())
                .is_some()
        });
        // A period that already has its automatic payment on record is not
        // due, but it is only called paid when a collection was seen.
        match crate::onboard::auto_renew::guard_history(
            &quote,
            ledger.as_ref(),
            chrono::Utc::now().timestamp(),
        ) {
            Decision::Renew => {}
            Decision::AskOwner(ask) => return ask_owner(ask),
            Decision::NotYet { .. } if recheck => {}
            Decision::NotYet { from } => {
                let last = crate::onboard::paid_progress::load(
                    &state,
                    cfg.safe,
                    &quote.curator,
                    &quote.endpoint,
                    &signed.tier,
                )
                .ok()
                .flatten()
                .filter(|p| {
                    ledger
                        .as_ref()
                        .is_some_and(|l| l.last_sent_unix == p.started_unix)
                });
                return out(not_yet(from, last_send_state(last.as_ref())));
            }
        }
        // Before anything is staged, approved or collected, the paying Safe
        // must hold the signed price. Short: spend nothing. An unreadable
        // balance proceeds (never a refusal).
        if funds["status"] == "short" && !recheck {
            return out(json!({
                "renewed": false,
                "status": "funds_short",
                "reason": funds["note"],
                "funds": funds,
                "next": "Nothing was approved or collected. The renewal needs more free USDC in the Safe on Base that pays. Free it within the owner's limits (for example, withdraw from a position) or tell the owner; renew again once it is funded.",
            }));
        }
        // 4. The signed consent stands in for the chat confirmation: the same
        //    review file, lock and exact-quote binding confirm_subscription uses.
        let reference = {
            let _guard = consent::lock(&state)?;
            let now = chrono::Utc::now().timestamp();
            let review = consent::stage_locked(&state, quote.clone(), now)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            let reference = review.quote.reference();
            consent::confirm_locked(&state, &reference, &quote, now)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            reference
        };
        // Set once an approval may stand on-chain (executed, uncertain or
        // already there), so the caller checks the allowance.
        let approval_step = std::sync::atomic::AtomicBool::new(false);
        let step_marker = json!({
            "owner": quote.payer.safe_address.to_string(),
            "spender": quote.terms.spender,
        });
        // Any stop before a collection withdraws the consent this call
        // confirmed, so nothing is left standing.
        let withdraw = |status: &str, detail: Value| -> Result<CallToolResult, McpError> {
            if let Ok(_guard) = consent::lock(&state) {
                let _ = consent::unconfirm_locked(&state, &reference);
            }
            let mut v = json!({
                "renewed": false,
                "status": status,
                "next": "Nothing was collected. Read get_billing_status before trying again; if an approval is waiting for the owner's review, tell the owner.",
            });
            if let (Some(map), Some(extra)) = (v.as_object_mut(), detail.as_object()) {
                map.extend(extra.clone());
            }
            if approval_step.load(std::sync::atomic::Ordering::SeqCst) {
                v[APPROVAL_STEP] = step_marker.clone();
            }
            out(v)
        };
        if recheck {
            approval_step.store(true, std::sync::atomic::Ordering::SeqCst);
        } else {
            // 5. Exactly one period of allowance, through the reviewed path.
            let scope = crate::owner::checkout_drafts::Scope {
                safe: machine.clone(),
                expected_safe: quote.payer.safe_address,
                expected_chain_id: quote.payer.chain_id,
                module: quote.payer.module_address,
            };
            let prepared = match self
                .prepare_subscription_approval(Parameters(
                    super::subscription_checkout_tools::PrepareArgs {
                        scope: scope.clone(),
                        checkout_id: None,
                        payment: reference.clone(),
                        tier: signed.tier.clone(),
                    },
                ))
                .await
            {
                // A refusal answered as a tool result is still a refusal.
                Ok(r) if r.is_error == Some(true) => {
                    let refused = body(&r);
                    return withdraw(
                        "approval_unavailable",
                        json!({"reason": refused["message"], "code": refused["code"],
                        "retry": refused["retry"], "fix": refused["next"]}),
                    );
                }
                Ok(r) => body(&r),
                // A refusal's own typed data (code, retry, fix) travels on.
                Err(e) => {
                    let data = e.data.clone().unwrap_or(Value::Null);
                    return withdraw(
                        "approval_unavailable",
                        json!({"reason": e.message, "code": data["code"],
                        "retry": data["retry"], "fix": data["next"]}),
                    );
                }
            };
            if let Some(id) = prepared["review"]["id"].as_str() {
                let Ok(review_id) = id.parse() else {
                    return withdraw(
                        "approval_unavailable",
                        json!({"reason": "approval review id unreadable"}),
                    );
                };
                approval_step.store(true, std::sync::atomic::Ordering::SeqCst);
                let executed = match self
                    .execute_subscription_approval(Parameters(
                        super::subscription_checkout_tools::ReviewArgs {
                            scope: scope.clone(),
                            review_id,
                        },
                    ))
                    .await
                {
                    Ok(r) => body(&r),
                    Err(e) => {
                        return withdraw("approval_not_confirmed", json!({"reason": e.message}));
                    }
                };
                if executed["execution"]["status"] != "approval_confirmed" {
                    return withdraw(
                        "approval_not_confirmed",
                        json!({"approval_status": executed["execution"]["status"]}),
                    );
                }
            } else if prepared["plan"]["status"] != "already_approved" {
                return withdraw(
                    "approval_unavailable",
                    json!({"plan_status": prepared["plan"]["status"]}),
                );
            } else {
                approval_step.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        // 6. One collection, with the exact reviewed reference.
        let collected = match self
            .check_now_with(
                super::CheckNowArgs {
                    machine: Some(machine.clone()),
                    tier: signed.tier.clone(),
                    payment: Some(reference.clone()),
                },
                true,
            )
            .await
        {
            Ok(r) => body(&r),
            // The in-lock window re-check said a send already happened.
            Err(e) if e.data.as_ref().is_some_and(|d| d["code"] == "needs_owner") => {
                let cause = e.data.as_ref().map(|d| d["reason_code"].clone());
                return withdraw(
                    "needs_owner",
                    json!({"reason": e.message, "reason_code": cause, "next": ASK_OWNER}),
                );
            }
            // This period's automatic payment is already on record.
            Err(e) if e.data.as_ref().is_some_and(|d| d["code"] == "not_due") => {
                return withdraw(
                    "not_due",
                    json!({"reason": e.message, "next": NOT_YET_NEXT}),
                );
            }
            Err(e) => return withdraw("collection_not_requested", json!({"reason": e.message})),
        };
        // Turned away by a rate limit: not confirmed yet, and the next routine asks again.
        if let Some(wait) = collection_wait(&collected["curators"]) {
            return withdraw("payment_unconfirmed", wait);
        }
        // "renewed" only when a collection was requested.
        let requested = collected["curators"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["collection_requested"] == true);
        if !requested {
            let note = collected["curators"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|c| c["note"].as_str().map(str::to_string));
            return withdraw("collection_not_requested", json!({"note": note}));
        }
        // `renewed` only when the curator reports the payment pulled; a
        // request is not a payment.
        let (renewed, status, next) = renewal_outcome(&collected["curators"]);
        let mut v = json!({
            "renewed": renewed,
            "status": status,
            "mandate_consent": {"tier": signed.tier, "max_price_per_period": signed.max_price_per_period},
            "collection": collected["curators"],
            "next": next,
        });
        // The curator said not due and collected nothing, while Orbit's record
        // keeps the send: the owner decides, in plain words. The consent this
        // call confirmed is withdrawn.
        if curator_not_due(&collected["curators"]) {
            v["code"] = json!(CURATOR_NOT_DUE);
            v["reason_code"] = json!(CURATOR_NOT_DUE);
            v["reason"] = json!(NOT_COLLECTED_REASON);
            if let Ok(_guard) = consent::lock(&state) {
                let _ = consent::unconfirm_locked(&state, &reference);
            }
        }
        v[APPROVAL_STEP] = step_marker.clone();
        out(v)
    }

    /// The owner's signed automatic-renewal consent for this Safe, from the
    /// active mandate only, never a default. `renew_subscription`, the in-lock
    /// re-check in `check_now` and the background check all read it here.
    pub(crate) fn renewal_consent(
        &self,
        machine: &str,
    ) -> Option<crate::policy::global::AutoRenew> {
        self.pipeline()
            .mandates
            .active_global()
            .filter(|g| crate::policy::g1_runtime::names_safe(g, machine))
            .and_then(|g| g.global.auto_renew)
    }

    /// The paying Safe's Base USDC against the signed price this renewal
    /// already holds. One `balanceOf`; a failed read is "unchecked".
    async fn renewal_funds_now(&self, quote: &consent::Quote) -> Value {
        let now = chrono::Utc::now().timestamp();
        let Ok(amount) = quote.terms.amount_raw.parse::<alloy::primitives::U256>() else {
            return crate::onboard::paid_progress::renewal_funds(
                None,
                alloy::primitives::U256::ZERO,
                "",
                now,
                now,
            );
        };
        let providers = self.providers();
        let balance = match providers.get("base") {
            Ok(provider) => {
                crate::chain::module::IERC20::new(crate::onboard::subscribe::USDC, provider)
                    .balanceOf(quote.payer.safe_address)
                    .call()
                    .await
                    .ok()
            }
            Err(_) => None,
        };
        crate::onboard::paid_progress::renewal_funds(
            balance,
            amount,
            &quote.terms.amount_human,
            now,
            now,
        )
    }
}

/// What the agent is told when this period's automatic payment is on record.
/// It never says "paid" by itself.
const NOT_YET_NEXT: &str = "Nothing to do now: this period's automatic payment is already on \
     record. Call again on your routine; it renews when the next period's renewal opens.";

/// Internal: the allowance to check after an approval step (removed before
/// the answer leaves `renew_subscription`).
const APPROVAL_STEP: &str = "_approval_step";

/// What the agent is told when the plan couldn't be read, so whether a
/// payment is due is not known.
pub(crate) const UNCONFIRMED_NEXT: &str = "Orbit couldn't read the plan just now, so it doesn't know whether a payment is due. Nothing was paid. Call again shortly; if it still can't read the plan, tell the owner what status_line says.";

/// The code for a send the curator answered `not_due`.
pub(crate) const CURATOR_NOT_DUE: &str = "curator_not_due";

const NOT_COLLECTED_REASON: &str = "The curator did not collect the last automatic renewal, and \
     Orbit already counts it as this period's payment, so it will not try again on its own. The \
     owner needs to approve this renewal.";

const ALLOWANCE_STANDING: &str = "This renewal stopped without a payment, and a one-period \
     payment approval may still be open on the Safe. Orbit cannot withdraw it. The owner needs to \
     review this renewal.";

/// The last recorded send, as the curator answered it:
/// `collected`, `not_collected`, or `unconfirmed`.
fn last_send_state(p: Option<&crate::onboard::paid_progress::Progress>) -> Value {
    match p {
        Some(p) if p.state == "not_collected" => json!("not_collected"),
        Some(p) if p.state == "active" || p.tx_hash.is_some() => json!("collected"),
        _ => json!("unconfirmed"),
    }
}

/// The answer when this period's automatic payment is on record. "Paid" only
/// when a collection was seen; a send the curator did not collect is the
/// owner's decision.
fn not_yet(from: i64, last: Value) -> Value {
    match last.as_str() {
        Some("not_collected") => json!({
            "renewed": false,
            "status": "needs_owner",
            "code": CURATOR_NOT_DUE,
            "reason_code": CURATOR_NOT_DUE,
            "reason": NOT_COLLECTED_REASON,
            "next": ASK_OWNER,
        }),
        Some("collected") => json!({
            "renewed": false,
            "status": "not_due",
            "renews_from": crate::onboard::auto_renew::plain_moment(from),
            "next": "Nothing to do now: this period is paid. Call again on your routine; it renews when the next period's renewal opens.",
        }),
        _ => json!({
            "renewed": false,
            "status": "not_due",
            "renews_from": crate::onboard::auto_renew::plain_moment(from),
            "next": NOT_YET_NEXT,
        }),
    }
}

/// The renewal lock for one paying Safe (its own file, apart from the
/// collection lock `check_now` takes inside it).
pub(crate) fn renewal_lock(
    state: &std::path::Path,
    safe: alloy::primitives::Address,
) -> Result<crate::watchdog_runtime::StartupLock, String> {
    let id = alloy::primitives::keccak256(format!("{safe:?}"));
    crate::watchdog_runtime::StartupLock::acquire(
        &state.join("subscription-renewal").join(format!("{id:x}")),
    )
}

/// What the agent is told while a renewal's collection request is not confirmed because the
/// curator's rate limit turned it away.
pub(crate) const WAIT_NEXT: &str = "The curator turned the collection request away with a rate \
     limit, so this renewal isn't confirmed yet. Nothing more is approved or paid by calling \
     again: call renew_subscription on your next routine (after retry_after_s seconds, when the \
     answer carries it) and it asks about this same period again. This isn't a failed payment and \
     there is nothing to tell the owner yet.";

/// The answer detail when a collection met the curator's rate limit or cooldown; `None`
/// otherwise.
fn collection_wait(curators: &Value) -> Option<Value> {
    let waiting = curators.as_array()?.iter().find(|c| {
        c["read"] == "rate_limited"
            || (c["collect"].is_null()
                && c["retry_after_s"].is_u64()
                && c["payment_progress"]["state"] == "not_collected")
    })?;
    let mut v = json!({"next": WAIT_NEXT});
    if waiting["retry_after_s"].is_u64() {
        v["retry_after_s"] = waiting["retry_after_s"].clone();
    }
    Some(v)
}

/// The curator answered every requested collection `not_due`.
fn curator_not_due(curators: &Value) -> bool {
    let outcomes: Vec<&str> = curators
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["collection_requested"] == true)
        .filter_map(|c| c["collect"]["outcome"].as_str())
        .collect();
    !outcomes.is_empty() && outcomes.iter().all(|o| *o == "not_due")
}

/// What a requested collection achieved, from the curator's
/// own `collect.outcome`: (renewed, status, next). Only `pulled` is a renewal.
pub(crate) fn renewal_outcome(curators: &Value) -> (bool, &'static str, &'static str) {
    let outcomes: Vec<&str> = curators
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["collection_requested"] == true)
        .filter_map(|c| c["collect"]["outcome"].as_str())
        .collect();
    if !outcomes.is_empty() && outcomes.iter().all(|o| *o == "not_due") {
        // The curator does not collect yet. Orbit's payment record still
        // counts the send (the curator's word never widens it), so the owner
        // decides (never "paid").
        (false, "needs_owner", ASK_OWNER)
    } else if outcomes.contains(&"pulled") {
        (
            true,
            "renewed",
            "Read get_billing_status to confirm the new period. Do not call renew_subscription again for this period.",
        )
    } else if outcomes
        .iter()
        .any(|o| matches!(*o, "pending" | "in_flight" | "cooldown"))
    {
        (
            false,
            "payment_pending",
            "A payment was requested and is not confirmed yet. Do not renew again; read get_billing_status later.",
        )
    } else if outcomes.is_empty() {
        // No outcome is not a refusal; it is unknown.
        (
            false,
            "payment_unconfirmed",
            "The curator has not confirmed this payment yet. Do not renew again; read get_billing_status later.",
        )
    } else {
        (
            false,
            "not_collected",
            "The curator did not collect this renewal; `collection` says why. Tell the owner; do not retry on your own.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rate limit on the collection is "not confirmed yet" with a `next` that asks again;
    /// any other outcome is left to `renewal_outcome`.
    #[test]
    fn a_collection_turned_away_by_a_rate_limit_asks_again() {
        let limited =
            json!([{"read": "rate_limited", "collection_requested": true, "retry_after_s": 7}]);
        let wait = collection_wait(&limited).unwrap();
        assert_eq!(wait["retry_after_s"], 7);
        let next = wait["next"].as_str().unwrap();
        assert!(
            next.contains("next routine") && next.contains("same period"),
            "{next}"
        );
        assert!(!next.chars().any(|c| c.is_ascii_digit()));
        let bare = collection_wait(&json!([{"read": "rate_limited"}])).unwrap();
        assert!(bare.get("retry_after_s").is_none());
        let cooldown = json!([{"read": "reported", "collection_requested": true, "collect": null,
            "retry_after_s": 20, "payment_progress": {"state": "not_collected"}}]);
        assert_eq!(collection_wait(&cooldown).unwrap()["retry_after_s"], 20);
        for other in [
            json!([{"read": "reported", "collection_requested": true, "collect": {"outcome": "pulled"}}]),
            json!([{"read": "unanswered", "collection_requested": true}]),
            json!([{"read": "not_collected"}]),
            json!([]),
        ] {
            assert!(collection_wait(&other).is_none(), "{other}");
        }
    }

    /// The route in `next` is the one the billing status names.
    #[test]
    fn the_owner_route_is_one_text() {
        let route = crate::onboard::auto_renew::OWNER_ROUTE;
        assert!(ASK_OWNER.ends_with(route), "{ASK_OWNER}");
        assert!(ASK_OWNER_AND_FUND.contains(route));
        assert!(ASK_OWNER.contains("Do not renew by hand without it"));
    }

    /// No signed consent: nothing is quoted, approved or collected.
    #[tokio::test]
    async fn without_a_signed_consent_renewal_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let v = body(
            &svc.renew_subscription(Parameters(RenewSubscriptionArgs { machine: None }))
                .await
                .expect("answers"),
        );
        assert_eq!(v["renewed"], false);
        assert_eq!(v["status"], "no_consent");
        assert!(
            !dir.path().join("subscription-consent").exists(),
            "no review was staged"
        );
        assert!(
            crate::tools::annotations::for_tool("renew_subscription")
                .and_then(|a| a.read_only_hint)
                == Some(false)
        );
    }
}
