//! DIA-3418: the owner page's signed steps.
//!
//! The owner token is readable by every program running as the owner's user, so it cannot show that a
//! person chose. A page action that approves, loosens or releases a secret also needs a Safe owner's
//! wallet signature: the same class-A question chat asks (`owner_chat_steps`), staged with
//! `chat_confirm` and checked by the same verifier. The page's question is bound to the exact request
//! (method, path, canonical body) through `facts.request`, so a signature for one request never fits
//! another.
//!
//! [`Service::page_owner_step`] decides, per request, whether a signature is needed and what the
//! owner signs. It is called twice for one request (when the page asks, and when it repeats the request
//! with the signature); both calls build the same question from the same state, and anything that
//! changed in between makes the answer refuse.

use super::{
    NO_COMMON_OWNER, NOT_ITS_OWNER, OwnerAnswer, OwnerSignedStep, breaker_reset_ask,
    clear_failed_operation_ask, configured_safes, connection_change_ask,
    connection_change_needs_owner, safes_on_chain, set_aside_wallets_ask, watchdog_loosening_ask,
};
use crate::chat_confirm::{Refused, Step};
use crate::tools::Service;
use serde_json::{Value, json};

use crate::owner::owner_signed::words;

/// A refusal in the page's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageRefusal {
    pub code: &'static str,
    pub message: String,
}

impl PageRefusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// What the owner is asked on the page.
#[derive(Debug, Clone)]
pub(crate) struct PageQuestion {
    pub sentence: String,
    pub message: String,
    pub confirm: String,
    pub expires_at: i64,
}

/// A chat refusal in the page's words. Chat's own sentences name chat ("ask again for the link");
/// the page says the same thing for a person on the page.
fn page_words(r: Refused) -> PageRefusal {
    let message = match r.code {
        "confirmation_expired" | "confirmation_unknown" => words::EXPIRED,
        "confirmation_changed" => words::CHANGED,
        "owner_signature_invalid" => words::NOT_OWNER,
        "owner_signature_unreadable" => words::UNREADABLE,
        "owner_signature_required" => words::REQUIRED,
        "no_common_owner" => words::NO_COMMON_OWNER,
        "confirmation_unreadable" => words::UNAVAILABLE,
        _ => r.message,
    };
    PageRefusal::new(r.code, message)
}

fn host_wide(settings: &crate::settings::Settings, step: Step, sentence: &str) -> OwnerSignedStep {
    OwnerSignedStep {
        step,
        safes: configured_safes(settings),
        facts: json!({}),
        sentence: sentence.into(),
        call_again: "the owner page",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: false,
    }
}

/// The signed texts of the page-only steps (owner rule: at most 6 lines).
pub(crate) const RECOVERY_DOWNLOAD_SENTENCE: &str = "Download the recovery backup of your agent's wallets. It holds their keys and passphrases, so keep it somewhere safe.";
pub(crate) const RECOVERY_ACKNOWLEDGE_SENTENCE: &str =
    "You saved the recovery backup of your agent's wallets somewhere safe.";
/// M2: what the owner reads for a Safe service change: the service's address (no path), whether it
/// is the one saved now (`saved`) or another, and what happens to the saved key. `change` is
/// `{"remove": true}` or `{"origin": ...}`. `None`: the address can't be read, so it is never
/// signed.
pub(crate) fn safe_service_sentence(change: &Value, saved: Option<&str>) -> Option<String> {
    if change["remove"] == Value::Bool(true) {
        return Some(
            "Orbit will remove its saved Safe service key and read and propose transactions for your wallets without one."
                .into(),
        );
    }
    let origin = change["origin"].as_str()?;
    let (shown, plain) = crate::connections_shown::address_parts(origin)?;
    let origin_of = |s: &str| {
        url::Url::parse(s)
            .ok()
            .map(|u| u.origin().ascii_serialization())
    };
    let status = if saved
        .and_then(origin_of)
        .is_some_and(|o| Some(o) == origin_of(origin))
    {
        "unchanged"
    } else {
        "new"
    };
    let notes = if plain {
        format!("{status}, not encrypted")
    } else {
        status.to_string()
    };
    Some(format!(
        "Orbit will read and propose transactions for your wallets through this Safe service: {shown} ({notes}). The key you entered replaces the saved one."
    ))
}

/// F2 / M2: changing which Safe service Orbit uses, or removing its saved key, once a Safe is set
/// up, from chat or the page. Bound to the change itself (never the key); every configured Safe's
/// owner signs. `None`: the change can't be shown.
pub(crate) fn safe_service_change_ask(
    settings: &crate::settings::Settings,
    change: Value,
    call_again: &'static str,
) -> Option<OwnerSignedStep> {
    let saved = crate::onboard::service_credentials::overview(&settings.state_dir())
        .ok()
        .and_then(|o| o.origin);
    let sentence = safe_service_sentence(&change, saved.as_deref())?;
    Some(OwnerSignedStep {
        facts: json!({ "change": change }),
        call_again,
        ..host_wide(settings, Step::SafeServiceChange, &sentence)
    })
}

/// The page's Safe service request as the change the owner signs.
fn page_safe_service_change(body: &Value) -> Option<Value> {
    match body["action"].as_str()? {
        "remove" => Some(json!({"remove": true})),
        "set" => Some(json!({"origin": body["origin"].as_str()?.trim()})),
        _ => None,
    }
}

/// The largest number of failed attempts cleared with one signature.
pub(crate) const MAX_CLEARED_AT_ONCE: usize = 50;

impl Service {
    /// What the owner signs for the page request `path` + `body`, or `None` when this request needs
    /// no signature (adding nothing a token alone shouldn't: a watchdog tightening, an unchanged
    /// connection list, moving to a newer Orbit version). `request` is the request's digest; it is
    /// bound into the question, so the answer fits this request only.
    ///
    /// Before any Safe is set up here there is no owner wallet to ask, so the page works as before.
    /// Once one was, that stays so (`owner_signed::safe_was_set_up`).
    pub(crate) async fn page_owner_step(
        &self,
        path: &str,
        body: &Value,
        request: &str,
    ) -> Result<Option<OwnerSignedStep>, PageRefusal> {
        let settings = self.settings();
        if configured_safes(&settings).is_empty() {
            // A Safe was set up here before (F4: sticky) but none is in the settings now: there is
            // no wallet to ask, and the page doesn't fall back to the token alone.
            if crate::owner::owner_signed::safe_was_set_up(&settings) {
                return Err(PageRefusal::new("safe_not_found", words::NO_SAFE_HERE));
            }
            return Ok(None);
        }
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        let ask = match segments.as_slice() {
            ["api", "confirmations", id, "approve"] => Some(self.page_review_ask(id)?),
            ["api", "breaker", machine, "reset"] => {
                let ctx = self.pipeline();
                let facts = crate::pipeline::breaker::reset_facts(&ctx.indexer, machine)
                    .map_err(|_| PageRefusal::new("breaker_unreadable", words::UNAVAILABLE))?;
                Some(breaker_reset_ask(machine, &facts))
            }
            ["api", "recovery", "download"] => Some(host_wide(
                &settings,
                Step::RecoveryDownload,
                RECOVERY_DOWNLOAD_SENTENCE,
            )),
            ["api", "recovery", "acknowledge"] => Some(host_wide(
                &settings,
                Step::RecoveryAcknowledge,
                RECOVERY_ACKNOWLEDGE_SENTENCE,
            )),
            ["api", "settings", "safe-service"] => Some(
                page_safe_service_change(body)
                    .and_then(|change| safe_service_change_ask(&settings, change, "the owner page"))
                    .ok_or_else(|| {
                        PageRefusal::new("unreadable_request", words::UNREADABLE_REQUEST)
                    })?,
            ),
            ["api", "settings", "rpcs"] => self.page_connection_ask(&settings, body)?,
            ["api", "settings", "watchdog"] => self.page_watchdog_ask(&settings, body)?,
            ["api", "settings", "guardian", machine] => self.page_guardian_ask(machine, body)?,
            ["api", "hyperliquid", machine, "resume"] => self
                .hl_resume_page_ask(machine)
                .map_err(|r| PageRefusal::new(r.code, r.message))?,
            ["api", "hyperliquid", machine, "self-trading"] => {
                // Off protects more: one click. A request it can't read is refused by the route.
                if body.get("on") == Some(&Value::Bool(true)) {
                    let safe = self
                        .hl_safe(machine)
                        .map_err(|r| PageRefusal::new(r.code, r.message))?;
                    Some(crate::tools::hl_owner_steps::self_trading_ask(
                        machine, safe,
                    ))
                } else {
                    None
                }
            }
            ["api", "onboarding", "set-aside-wallets"] => Some(set_aside_wallets_ask(&settings)),
            ["api", "onboarding", "funding-plan", "approve"] => {
                Some(self.page_funding_plan_ask(body)?)
            }
            ["api", "self-update"] => page_version_ask(&settings, body),
            ["api", "owner", "activity", "dismiss"] => Some(self.page_clear_ask(&settings, body)?),
            _ => return Err(PageRefusal::new("not_a_signed_step", words::UNKNOWN_ROUTE)),
        };
        Ok(ask.map(|mut a| {
            match a.facts.as_object_mut() {
                Some(facts) => {
                    facts.insert("request".into(), json!(request));
                }
                None => a.facts = json!({"request": request, "step": a.facts}),
            }
            a.call_again = "the owner page";
            a
        }))
    }

    /// Stage the page's question: the exact text the owner signs and its one-time reference.
    pub(crate) async fn page_stage(
        &self,
        ask: &OwnerSignedStep,
    ) -> Result<PageQuestion, PageRefusal> {
        let (_, message, staged) = self.stage_owner_signature(ask).await.map_err(page_words)?;
        Ok(PageQuestion {
            sentence: ask.sentence.clone(),
            message,
            confirm: staged.reference,
            expires_at: staged.expires_at,
        })
    }

    /// Check the owner's answer to exactly `ask` and use the question up. Returns the signer.
    pub(crate) async fn page_redeem(
        &self,
        ask: &OwnerSignedStep,
        confirm: &str,
        signature: &str,
        signer_address: Option<&str>,
    ) -> Result<alloy::primitives::Address, PageRefusal> {
        self.redeem_owner_signature(
            ask,
            &OwnerAnswer {
                confirm: Some(confirm),
                signature: Some(signature).filter(|s| !s.trim().is_empty()),
                signer_address: signer_address.filter(|s| !s.trim().is_empty()),
            },
        )
        .await
        .map_err(page_words)
    }

    /// Approving one review on the page: the owner reads the action itself, decoded from the stored
    /// call, and signs for exactly this review. Every field shown, or no signature offered.
    fn page_review_ask(&self, id: &str) -> Result<OwnerSignedStep, PageRefusal> {
        let (ctx, pending) = self.pending_review(id).map_err(|e| {
            PageRefusal::new(
                "review_not_pending",
                crate::redact::scrub(e.message.as_ref()),
            )
        })?;
        let chain = ctx
            .settings
            .machines
            .get(&pending.machine)
            .map(|m| m.chain.clone())
            .unwrap_or_default();
        let terms = crate::owner::needs_you::review_terms(
            &pending,
            &chain,
            &crate::owner::needs_you::CtxLookup(&ctx),
        )
        .map_err(|why| PageRefusal::new("action_not_fully_shown", why))?;
        Ok(review_approval_ask(&pending, terms, "the owner page"))
    }

    fn page_connection_ask(
        &self,
        settings: &crate::settings::Settings,
        body: &Value,
    ) -> Result<Option<OwnerSignedStep>, PageRefusal> {
        let Ok(edit) = serde_json::from_value::<crate::owner::rpc_settings::RpcEdit>(body.clone())
        else {
            // The route itself refuses a request it can't read.
            return Ok(None);
        };
        // Only a guarded network (it has, or had, a Safe) needs the owner; the record is sticky.
        if !crate::connections_approved::is_guarded(settings, &edit.chain) {
            return Ok(None);
        }
        let (file, after) = crate::owner::rpc_settings::requested_lists(settings, &edit)
            .map_err(|why| PageRefusal::new("connections_unreadable", why))?;
        // Compared with the list in effect (the approved one), never the file alone: a file edited
        // out of band and then saved as it is would otherwise be approved on the token.
        let approved: Vec<String> = settings
            .rpc_urls
            .get(&edit.chain)
            .map(|v| v.list())
            .unwrap_or_default();
        // Any change to the list needs the owner, an added fallback included: a token-only add
        // would be recorded as approved (owner decision, 11 Dec).
        // F3: connections no owner signature showed yet (the network's Safe arrived without them)
        // need the wallet even when saved unchanged; that save is how the owner approves them.
        if !connection_change_needs_owner(&approved, &after)
            && file == approved
            && !crate::connections_approved::awaiting_owner(settings, &edit.chain)
        {
            return Ok(None);
        }
        // A guarded network whose Safe is gone from the settings: every configured Safe's owner
        // signs, as for the other host-wide steps.
        let mut safes = safes_on_chain(settings, &edit.chain);
        if safes.is_empty() {
            safes = configured_safes(settings);
        }
        if safes.is_empty() {
            return Err(PageRefusal::new("safe_not_found", words::NO_SAFE_HERE));
        }
        let baseline =
            crate::connections_approved::owner_baseline(settings, &edit.chain, &approved);
        Ok(Some(connection_change_ask(
            &edit.chain,
            safes,
            &approved,
            &after,
            &baseline,
        )))
    }

    /// DIA-3421: moving a Safe's protection wallet. A request that can't be right is refused before
    /// anyone signs; one that changes nothing needs no signature.
    fn page_guardian_ask(
        &self,
        machine: &str,
        body: &Value,
    ) -> Result<Option<OwnerSignedStep>, PageRefusal> {
        use crate::tools::guardian_location::{GuardianMove, guardian_location_ask};
        let Some(to) = GuardianMove::from_body(body) else {
            // The route itself refuses a request it can't read.
            return Ok(None);
        };
        let checked = self
            .check_guardian_move(machine, to)
            .map_err(|r| PageRefusal::new(r.code, r.message))?;
        Ok(checked
            .changes
            .then(|| guardian_location_ask(machine, checked.declared_now, to)))
    }

    fn page_watchdog_ask(
        &self,
        settings: &crate::settings::Settings,
        body: &Value,
    ) -> Result<Option<OwnerSignedStep>, PageRefusal> {
        let Ok(edit) = serde_json::from_value::<crate::watchdog_settings::Edit>(body.clone())
        else {
            return Ok(None);
        };
        let Some((before, covered, revision)) =
            crate::watchdog_settings::current_with_revision(settings).map_err(|why| {
                PageRefusal::new("watchdog_unreadable", crate::redact::scrub(&why))
            })?
        else {
            return Ok(None);
        };
        // The decision holds for exactly these settings: `apply` refuses any revision but the
        // request's, so a request naming other settings than the ones judged here never runs on a
        // "not a loosening" decision made against these.
        if edit.revision != revision {
            return Err(PageRefusal::new(
                "confirmation_changed",
                words::CHANGED_BEFORE_ASKING,
            ));
        }
        let loosened = crate::watchdog_settings::loosenings(&before, &edit.settings);
        if loosened.is_empty() {
            return Ok(None);
        }
        Ok(Some(watchdog_loosening_ask(
            settings, &before, covered, &edit, loosened,
        )))
    }

    fn page_funding_plan_ask(&self, body: &Value) -> Result<OwnerSignedStep, PageRefusal> {
        let refused =
            |why: String| PageRefusal::new("plan_not_waiting", crate::redact::scrub(&why));
        let record = self.awaiting_funding_plan().map_err(refused)?;
        let asked = body["digest"]
            .as_str()
            .and_then(|d| d.parse::<alloy::primitives::B256>().ok());
        if asked != Some(record.digest) {
            return Err(PageRefusal::new("plan_changed", words::CHANGED));
        }
        self.funding_plan_step(&record).map_err(|_| {
            PageRefusal::new(
                "plan_safe_missing",
                "The Safe this plan pays from isn't set up here yet. Nothing was changed. Finish setting it up, then approve the plan.",
            )
        })
    }

    fn page_clear_ask(
        &self,
        settings: &crate::settings::Settings,
        body: &Value,
    ) -> Result<OwnerSignedStep, PageRefusal> {
        let not_clearable = || {
            PageRefusal::new(
                "not_clearable",
                "This can't be cleared: it may still be running, need a check, or it's already done. Nothing was changed.",
            )
        };
        let ids = dismiss_ids(body).ok_or_else(not_clearable)?;
        let ctx = self.pipeline();
        let rows = {
            let store = ctx
                .indexer
                .lock()
                .map_err(|_| PageRefusal::new("store_unreadable", words::UNAVAILABLE))?;
            ids.iter()
                .map(|id| {
                    store
                        .get_operation(id)
                        .ok()
                        .flatten()
                        .filter(|r| crate::reliability::settle::is_settleable(&r.status))
                        .ok_or_else(not_clearable)
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        match rows.as_slice() {
            [row] => Ok(clear_failed_operation_ask(settings, row)),
            _ => Ok(clear_failed_operations_ask(settings, &rows)),
        }
    }
}

/// The ids a clear request names: `{"id"}` or `{"ids": [...]}` (one signature for a group the page
/// shows as one line). `None` when the request names none, too many, or the same one twice.
pub(crate) fn dismiss_ids(body: &Value) -> Option<Vec<String>> {
    let ids: Vec<String> = match (body.get("id"), body.get("ids")) {
        (Some(Value::String(id)), None) => vec![id.clone()],
        (None, Some(Value::Array(ids))) => ids
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    let unique: std::collections::BTreeSet<&String> = ids.iter().collect();
    (!ids.is_empty()
        && ids.len() <= MAX_CLEARED_AT_ONCE
        && unique.len() == ids.len()
        && ids.iter().all(|id| !id.trim().is_empty()))
    .then_some(ids)
}

/// Clearing several failed attempts the page shows as one line: one signature names each of them.
fn clear_failed_operations_ask(
    settings: &crate::settings::Settings,
    rows: &[crate::indexer::store::OperationRow],
) -> OwnerSignedStep {
    let mut safes: Vec<String> = rows.iter().map(|r| r.machine.clone()).collect();
    safes.sort();
    safes.dedup();
    if safes.iter().any(|s| !settings.machines.contains_key(s)) {
        safes = configured_safes(settings);
    }
    let each: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let what: Vec<String> = rows
        .iter()
        .map(|r| format!("{} ({})", r.kind, r.status))
        .collect();
    OwnerSignedStep {
        step: Step::ClearFailedOperation,
        safes,
        facts: json!({
            "operation_ids": each,
            "attempts": rows.iter().map(|r| json!({
                "operation_id": r.id,
                "status": r.status,
                "kind": r.kind,
                "updated_unix": r.updated_unix,
            })).collect::<Vec<_>>(),
        }),
        sentence: format!(
            "Clear these {} attempts from your Activity: {}. They stay in your history as cleared by you.",
            rows.len(),
            what.join("; ")
        ),
        call_again: "the owner page",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: false,
    }
}

/// Approving one review, from chat or the owner page (DIA-3422: the agent's word never approves).
/// The text names the one action in plain words; the digest of the stored call binds it exactly.
pub(crate) fn review_approval_ask(
    pending: &crate::indexer::PendingConfirmation,
    terms: Vec<String>,
    call_again: &'static str,
) -> OwnerSignedStep {
    let call_digest = crate::pipeline::agent_approval::call_digest(&pending.call_spec_json);
    OwnerSignedStep {
        step: Step::ReviewApproval,
        safes: vec![pending.machine.clone()],
        facts: json!({
            "pending_id": pending.id,
            "call_digest": call_digest,
            "expires_unix": pending.expires_unix,
            "action": terms,
        }),
        sentence: format!(
            "Approve one action on your Safe \"{}\":\n{}\nSigning this approves this one action, exactly as described.",
            pending.machine,
            terms.join("\n")
        ),
        call_again,
        no_common_owner: NOT_ITS_OWNER,
        via_reference: false,
    }
}

/// Going back to an earlier Orbit version (or installing the running one again) is the owner's step;
/// moving forward stays one click.
fn page_version_ask(settings: &crate::settings::Settings, body: &Value) -> Option<OwnerSignedStep> {
    let tag = body.get("tag").and_then(Value::as_str);
    let rollback = body
        .get("rollback")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // A request the route can't read is refused there, before anything runs.
    let request = crate::update_policy::UpdateRequest::from_inputs(tag, rollback).ok()?;
    if !request.needs_owner_yes() {
        return None;
    }
    Some(OwnerSignedStep {
        step: Step::OrbitVersionBack,
        safes: configured_safes(settings),
        facts: request.owner_yes_binding(),
        sentence: request.owner_question(),
        call_again: "the owner page",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clear_request_names_one_attempt_or_a_short_list_of_distinct_ones() {
        assert_eq!(dismiss_ids(&json!({"id": "op1"})), Some(vec!["op1".into()]));
        assert_eq!(
            dismiss_ids(&json!({"ids": ["op1", "op2"]})),
            Some(vec!["op1".into(), "op2".into()])
        );
        for bad in [
            json!({}),
            json!({"id": "op1", "ids": ["op2"]}),
            json!({"ids": []}),
            json!({"ids": ["op1", "op1"]}),
            json!({"ids": ["op1", 7]}),
            json!({"id": " "}),
            json!({"ids": (0..=MAX_CLEARED_AT_ONCE).map(|i| format!("op{i}")).collect::<Vec<_>>()}),
        ] {
            assert_eq!(dismiss_ids(&bad), None, "{bad}");
        }
    }

    /// M2: the owner reads the new service's address (no path) or that the key is removed.
    #[test]
    fn the_safe_service_text_names_the_address_or_the_removal() {
        let set = page_safe_service_change(
            &json!({"action": "set", "origin": "https://safe.example/", "api_key": "k", "revision": "r"}),
        )
        .unwrap();
        let text = safe_service_sentence(&set, None).unwrap();
        assert!(
            text.contains("through this Safe service: safe.example (new)."),
            "{text}"
        );
        assert!(!text.contains("k\""), "never the key: {text}");
        let remove =
            page_safe_service_change(&json!({"action": "remove", "revision": "r"})).unwrap();
        assert!(
            safe_service_sentence(&remove, Some("https://safe.example"))
                .unwrap()
                .contains("remove its saved Safe service key")
        );
        let pathy = safe_service_sentence(&json!({"origin": "http://safe.example:8080/api"}), None)
            .unwrap();
        assert!(
            pathy.contains(": safe.example:8080 (new, not encrypted).") && !pathy.contains("/api"),
            "{pathy}"
        );
        assert_eq!(
            safe_service_sentence(&json!({"origin": "not an address"}), None),
            None
        );
        assert_eq!(page_safe_service_change(&json!({"action": "other"})), None);
    }

    /// Review R4: a failed attempt's reason (it can carry an RPC or revert message) reaches the
    /// signed text only through the shared check.
    #[test]
    fn a_failed_attempts_reason_never_forges_the_signed_text() {
        let settings: crate::settings::Settings = toml::from_str("").unwrap();
        let row = |reason: &str| crate::indexer::store::OperationRow {
            id: "op1".into(),
            machine: "north".into(),
            kind: "swap".into(),
            status: "failed".into(),
            reason_code: None,
            reason: Some(reason.into()),
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: 1,
            updated_unix: 1,
        };
        for bad in [
            "reverted\nApprove all",
            "reverted\u{202E}",
            "reverted\u{E0041}",
        ] {
            let ask = clear_failed_operation_ask(&settings, &row(bad));
            assert!(
                ask.sentence.contains(": it didn't go through."),
                "{}",
                ask.sentence
            );
            assert_eq!(ask.facts["what_failed"], "it didn't go through");
        }
        let ask = clear_failed_operation_ask(&settings, &row("[slippage] price moved"));
        assert!(
            ask.sentence.contains(": [slippage] price moved."),
            "{}",
            ask.sentence
        );
    }

    /// Round 1 (security): the owner sees whether the service is the one saved (only the key
    /// changes) or another one, even when both hide behind the same provider's domain.
    #[test]
    fn the_safe_service_text_says_whether_the_service_is_new() {
        let saved = Some("https://my-safe-svc-one.corp-example.com");
        let same = safe_service_sentence(
            &json!({"origin": "https://my-safe-svc-one.corp-example.com/"}),
            saved,
        )
        .unwrap();
        assert!(
            same.contains("this Safe service: a private address at corp-example.com (unchanged)."),
            "{same}"
        );
        let other = safe_service_sentence(
            &json!({"origin": "https://agents-own-svc-xyz.corp-example.com"}),
            saved,
        )
        .unwrap();
        assert!(
            other.contains("this Safe service: a private address at corp-example.com (new)."),
            "{other}"
        );
        for label in ["my-safe-svc-one", "agents-own-svc-xyz"] {
            assert!(!same.contains(label) && !other.contains(label), "{label}");
        }
    }

    #[test]
    fn the_page_texts_are_short_and_plain() {
        let removal = safe_service_sentence(&json!({"remove": true}), None).unwrap();
        let change =
            safe_service_sentence(&json!({"origin": "https://safe.example"}), None).unwrap();
        for text in [
            RECOVERY_DOWNLOAD_SENTENCE,
            RECOVERY_ACKNOWLEDGE_SENTENCE,
            removal.as_str(),
            change.as_str(),
        ] {
            assert!(text.lines().count() <= 6, "{text}");
            assert!(!text.contains('_'), "no codes in owner text: {text}");
        }
    }
}
