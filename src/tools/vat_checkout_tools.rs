//! The agent's checkout, receipt and invoice tools.
//! The flows live in [`crate::vat_checkout`]; these resolve the paying Safe,
//! its key and the billing service, then say what to show.
use super::{Service, json_pretty};
use crate::vat_checkout as vc;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartCheckoutArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The plan the person chose: `basic` or `pro`.
    pub tier: String,
    /// Only when the person named the country they live in and it isn't
    /// prefill_country: two letters (e.g. AT). Billing checks it first and
    /// says at once if paid plans aren't available there.
    #[serde(default)]
    pub country: Option<String>,
}

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordRenewalChoiceArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The plan the offer was for: `basic` or `pro`.
    pub tier: String,
    /// The person's own reply to the automatic-renewal offer, as they typed
    /// it. Never written by the agent.
    pub user_reply: String,
    /// The question_id that came with the offer this reply answers.
    pub question_id: String,
}

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitCheckoutArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The person's email for the confirmation, as they typed it. Leave it
    /// empty for a country change (billing keeps the one it has).
    #[serde(default)]
    pub email: String,
    /// The country the person lives in, as they gave it (two letters, e.g. DE).
    pub country: String,
    /// Only after needs_address: the billing address in that country, as the
    /// person typed it.
    #[serde(default)]
    pub billing_address: Option<String>,
    /// The person's own reply to the latest final question, all of it, as
    /// they typed it. Orbit goes on only if it is a clear yes to that
    /// question. Never written or shortened by the agent, and never an
    /// earlier reply: leave it out when sending the billing address (Orbit
    /// then asks the final question again). The email and the country go in
    /// their own arguments; Orbit never reads them from the reply.
    #[serde(default)]
    pub user_reply: Option<String>,
    /// The question_id that came with the final question this reply answers.
    #[serde(default)]
    pub question_id: Option<String>,
}

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeCountryArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The country the person now lives in, as they named it (two letters, e.g. AT).
    pub country: String,
    /// The person's own words asking for the update, as they typed them.
    pub user_reply: String,
}

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckoutLinkArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetReceiptArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The payment's transaction hash (from get_history or the payment progress).
    pub tx_hash: String,
}

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestInvoiceArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The payment's transaction hash.
    pub tx_hash: String,
    /// The name for the invoice, as the person gave it.
    pub name: String,
    /// The postal address for the invoice, as the person gave it.
    pub postal_address: String,
}

fn answer(v: serde_json::Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(json_pretty(
        &v,
    ))]))
}

fn no_key() -> Result<CallToolResult, McpError> {
    answer(serde_json::json!({"state": "no_key", "owner_words": vc::NO_KEY}))
}

impl Service {
    /// The paying Safe (Base) and its key for the billing service.
    pub(crate) fn billing_scope(
        &self,
        machine: Option<String>,
    ) -> Result<(String, vc::Scope, Option<String>), McpError> {
        let (machine, _) = self.resolve_machine(machine)?;
        let payer = self.subscription_payer(&machine)?;
        let scope = vc::Scope {
            safe: payer.safe_address,
            chain_id: payer.chain_id,
        };
        Ok((machine.clone(), scope, self.billing_key(&machine, scope)))
    }

    /// The Safe's Dialectic key, which the billing service introspects. Only
    /// that key, stored for exactly this Safe: never another curator's, and
    /// never a package's leftover key. `None` fails closed ("finish setup").
    pub(crate) fn billing_key(&self, _machine: &str, scope: vc::Scope) -> Option<String> {
        vc::billing_key_from(&self.inner.credentials, scope)
    }

    /// The owner's signed renewal maximum for this plan, when the
    /// active mandate consents to automatic renewal of exactly this plan
    /// (billing then states it in the text the person accepts).
    #[cfg(feature = "write")]
    pub(crate) fn auto_renew_max(&self, machine: &str, tier: &str) -> Option<String> {
        self.renewal_consent(machine)
            .filter(|a| a.tier == tier)
            .map(|a| a.max_price_per_period)
    }

    /// Whether a limits proposal waits for the owner. Unreadable counts as
    /// waiting: the renewal step never runs over one.
    #[cfg(feature = "write")]
    pub(crate) fn limits_proposal_pending(&self) -> bool {
        self.pipeline()
            .indexer
            .lock()
            .unwrap()
            .list_proposals(chrono::Utc::now().timestamp())
            .map(|all| {
                all.iter()
                    .any(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
            })
            .unwrap_or(true)
    }

    /// The one waiting limits proposal, when it is a renewal revision (only
    /// that line differs from the active limits): its id and what it sets.
    #[cfg(feature = "write")]
    fn waiting_renewal_only(&self) -> Option<(String, Option<crate::policy::global::AutoRenew>)> {
        let ctx = self.pipeline();
        let active = ctx.mandates.active_global()?;
        let pending: Vec<_> = ctx
            .indexer
            .lock()
            .unwrap()
            .list_proposals(chrono::Utc::now().timestamp())
            .ok()?
            .into_iter()
            .filter(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
            .collect();
        let [one] = pending.as_slice() else {
            return None;
        };
        let doc: crate::policy::global::GlobalMandate = toml::from_str(&one.mandate_toml).ok()?;
        let diff = crate::policy::global::diff_global(Some(&active), &doc);
        super::write_tools::only_renewal_row(&diff.changes)
            .then(|| (one.id.clone(), doc.global.auto_renew))
    }

    /// What an activated proposal turned on, when it is the renewal revision
    /// `record_renewal_choice` made in chat: proposed by the agent, with the
    /// automatic-renewal line as its only change, and renewal on.
    #[cfg(feature = "write")]
    pub(crate) fn chat_renewal_revision(
        &self,
        proposal: &crate::indexer::MandateProposal,
    ) -> Option<crate::policy::global::AutoRenew> {
        let origin = self
            .pipeline()
            .indexer
            .lock()
            .unwrap()
            .proposal_metadata(&proposal.id)
            .ok()??
            .0;
        let record: serde_json::Value = serde_json::from_str(&proposal.diff_json).ok()?;
        let changes: Vec<crate::policy::mandate::FieldChange> =
            serde_json::from_value(record["changes"].clone()).ok()?;
        if origin != "agent_mcp" || !super::write_tools::only_renewal_row(&changes) {
            return None;
        }
        crate::policy::global::parse_global(&proposal.mandate_toml)
            .ok()?
            .global
            .auto_renew
    }

    /// The waiting proposal that is exactly the renewal revision `wanted`
    /// (a cancelled wallet prompt pressed again signs the same one).
    #[cfg(feature = "write")]
    pub(crate) fn waiting_renewal_revision(
        &self,
        wanted: &Option<crate::policy::global::AutoRenew>,
    ) -> Option<String> {
        self.waiting_renewal_only()
            .filter(|(_, sets)| sets == wanted)
            .map(|(id, _)| id)
    }

    /// The waiting proposal that would turn automatic renewal on for `tier`
    /// and change nothing else: what a later "no" for that plan withdraws.
    #[cfg(feature = "write")]
    pub(crate) fn waiting_renewal_revision_for(&self, tier: &str) -> Option<String> {
        self.waiting_renewal_only()
            .filter(|(_, sets)| sets.as_ref().is_some_and(|a| a.tier == tier))
            .map(|(id, _)| id)
    }

    /// Whether `tier` is on for this Safe by a grant (an access code), so
    /// nothing is paid for it. `None`: the plan couldn't be read.
    #[cfg(feature = "write")]
    async fn plan_granted(&self, machine: &str, tier: &str) -> Option<bool> {
        let status = self
            .billing_status(
                super::BillingStatusArgs {
                    machine: Some(machine.to_string()),
                    refresh_index: Some(false),
                },
                false,
            )
            .await
            .ok()
            .and_then(|r| {
                r.content
                    .first()
                    .and_then(|c| c.as_text())
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t.text).ok())
            })?;
        granted_covers(&crate::owner::rules_read::current_plan(&status), tier)
    }

    /// What automatic renewal of `tier` would be offered at, when every
    /// condition holds: the active limits name the paying Safe, the signed
    /// consent doesn't already cover this plan at its price, the person
    /// didn't decline for it, no limits proposal waits, the plan's signed
    /// quote can be read, the limits can take that one line and nothing
    /// else, and the plan is paid for (not granted).
    #[cfg(feature = "write")]
    pub(crate) async fn renewal_terms_to_offer(
        &self,
        machine: &str,
        scope: vc::Scope,
        tier: &str,
    ) -> Option<vc::RenewalTerms> {
        let dir = self.settings().state_dir();
        let active = self
            .pipeline()
            .mandates
            .active_global()
            .filter(|g| crate::policy::g1_runtime::names_safe(g, machine));
        if !vc::renewal_may_be_offered(
            active.is_some(),
            vc::renewal_declined(&dir, scope, tier),
            self.limits_proposal_pending(),
        ) {
            return None;
        }
        let consent = active.and_then(|g| g.global.auto_renew);
        let quote = self.current_subscription_quote(machine, tier).await.ok()?;
        // Decided on the quote first: a consent that already covers the plan
        // asks nothing more of the curator.
        let terms = vc::renewal_offer_terms(tier, consent.as_ref(), &quote.terms, false)?;
        // Offered only when a yes can be kept: these limits, with that one
        // line set, differ in that one line (limits waiting for a corrective
        // review, or for another wallet to be added, are never offered it).
        self.renewal_revision_answers(&Some(crate::policy::global::AutoRenew {
            tier: terms.tier.clone(),
            max_price_per_period: terms.max_price_per_period.clone(),
        }))
        .ok()?;
        let granted = self.plan_granted(machine, tier).await?;
        vc::renewal_offer_terms(tier, consent.as_ref(), &quote.terms, granted)
    }

    /// The person said yes: propose the one-row limits revision and show it
    /// for signing, as `present_mandate_for_signing` does.
    #[cfg(feature = "write")]
    async fn renewal_signing_step(
        &self,
        scope: vc::Scope,
        consent: crate::policy::global::AutoRenew,
    ) -> serde_json::Value {
        let dir = self.settings().state_dir();
        let proposed = self
            .propose_renewal_revision(Some(consent.clone()), "agent_mcp")
            .await;
        let not_proposed = |why: &serde_json::Value| {
            serde_json::json!({
                "state": "not_proposed",
                "why": why,
                "next": "Nothing changed. Call start_checkout again with this plan to go on \
                         without automatic renewal; the person can turn it on later on the \
                         owner page under Billing.",
            })
        };
        let Some(id) = proposed["proposal_id"]
            .as_str()
            .filter(|_| proposed["generated"] == true)
            .map(str::to_string)
        else {
            return not_proposed(&proposed["why"]);
        };
        let presented = self
            .present_mandate_for_signing(Parameters(
                super::write_tools::PresentMandateForSigningArgs {
                    proposal_id: Some(id.clone()),
                    decline: None,
                },
            ))
            .await;
        let shown = presented.ok().and_then(|r| {
            r.content
                .first()
                .and_then(|c| c.as_text())
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t.text).ok())
        });
        let Some(mut shown) = shown.filter(|s| s["signing_link"].is_string()) else {
            // Never left waiting unseen: it would stop the next offer.
            let _ = self.decline_mandate_proposal(&id).await;
            return not_proposed(&serde_json::json!(
                "the signing step couldn't be prepared; the proposal was withdrawn"
            ));
        };
        let _ = vc::accept_renewal(&dir, scope, &consent.tier);
        let link = shown["signing_link"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        shown["state"] = serde_json::json!("sign_renewal");
        shown["tier"] = serde_json::json!(consent.tier);
        shown["renewal"] = serde_json::json!({
            "tier": consent.tier,
            "max_price_per_period": consent.max_price_per_period,
        });
        shown["changes"] = proposed["changes"].clone();
        shown["tell_the_user"] = serde_json::json!(crate::signing_page::tell_the_user(
            "turn on automatic renewal",
            &link
        ));
        shown["when_signed"] = serde_json::json!({
            "owner_words": vc::renewal_on_words(&consent.tier, &consent.max_price_per_period),
            "next": "Call start_checkout again with this plan.",
        });
        shown["next"] = serde_json::json!(format!(
            "{} Relay tell_the_user. This one signature changes only the automatic-renewal line \
             of the person's limits (`changes`); every other limit stays as signed. Then \
             submit_mandate_signature {{ presentation_id, signature }} with what they paste \
             back. Once it is active, say when_signed.owner_words and call start_checkout again \
             with this plan. Nothing is paid by the signature.",
            crate::signing_page::PASTE_RULE
        ));
        shown
    }

    #[cfg(feature = "write")]
    /// The person's clear yes to the checkout's final question ("Subscribe
    /// and pay", or a plain yes), under the plan details that name the price
    /// and period, IS their consent to that payment. Stage the quote and confirm
    /// it when its signed terms are exactly the ones shown at the checkout;
    /// otherwise (terms changed, or the quote can't be read) say what changed
    /// and keep the one confirmation for the new terms.
    async fn checkout_payment_consent(
        &self,
        machine: &str,
        tier: &str,
        shown: Option<crate::onboard::subscribe::QuotedTier>,
        mut done: serde_json::Value,
    ) -> serde_json::Value {
        let text = |r: CallToolResult| -> Option<serde_json::Value> {
            r.content
                .first()
                .and_then(|c| c.as_text())
                .and_then(|t| serde_json::from_str(&t.text).ok())
        };
        let quoted = self
            .present_subscription_quote(Parameters(crate::tools::PresentSubscriptionQuoteArgs {
                machine: Some(machine.to_string()),
                tier: Some(tier.to_string()),
            }))
            .await
            .ok()
            .and_then(text);
        let Some(quoted) = quoted.filter(|q| !q["quote"].is_null()) else {
            done["confirmed"] = serde_json::json!(false);
            return done;
        };
        let terms: Option<crate::onboard::subscribe::QuotedTier> =
            serde_json::from_value(quoted["quote"]["terms"].clone()).ok();
        done["quote"] = quoted["quote"].clone();
        done["payment"] = quoted["payment"].clone();
        if shown.is_none() || terms != shown {
            done["confirmed"] = serde_json::json!(false);
            done["terms_changed"] = serde_json::json!(shown.is_some());
            done["next"] = serde_json::json!(
                "The plan's price or terms changed after the person placed the order (or Orbit \
                 couldn't check them). Show the new amount, period and where it is paid from in \
                 plain words, ask once whether to go ahead, and only after their yes call \
                 confirm_subscription with this tier and payment. Then the approval and check_now."
            );
            return done;
        }
        let confirmed = match serde_json::from_value(serde_json::json!({
            "tier": tier, "payment": quoted["payment"],
        })) {
            Ok(args) => self
                .confirm_subscription(Parameters(args))
                .await
                .ok()
                .and_then(text),
            Err(_) => None,
        };
        if confirmed.as_ref().is_some_and(|c| c["confirmed"] == true) {
            done["confirmed"] = serde_json::json!(true);
            done["payment_consent"] = serde_json::json!("subscribe_reply");
            done["next"] = serde_json::json!(format!(
                "The person's yes to the order question was their consent to this payment: the quote above is \
                 confirmed for exactly the price and period they were shown. Don't ask them to \
                 confirm it again. Next: {}",
                crate::onboard::subscribe::collect_next(tier)
            ));
        } else {
            done["confirmed"] = serde_json::json!(false);
        }
        done
    }

    /// The USDC Transfer log positions from the Safe in `tx_hash`, read from
    /// the chain; empty when the receipt can't be read.
    pub(crate) async fn payment_log_indexes(
        &self,
        machine: &str,
        scope: vc::Scope,
        tx_hash: &str,
    ) -> Vec<u64> {
        use alloy::providers::Provider;
        let Ok(hash) = tx_hash.trim().parse::<alloy::primitives::B256>() else {
            return vec![];
        };
        let Ok(cfg) = self.machine_cfg(machine) else {
            return vec![];
        };
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return vec![];
        };
        let Ok(Some(receipt)) = provider.get_transaction_receipt(hash).await else {
            return vec![];
        };
        let logs: Vec<_> = receipt
            .inner
            .logs()
            .iter()
            .map(|l| (l.address(), l.topics().to_vec(), l.log_index))
            .collect();
        vc::transfer_log_indexes(&logs, crate::onboard::subscribe::USDC, scope.safe)
    }
}

/// The receipt read, in both builds.
#[tool_router(router = vat_receipt_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. The receipt for one plan payment of this Safe (tx_hash from the payment). state ready: owner_words is the receipt itself as plain text (also in `text`); show it as written. Never offer a file path: the person may not be at this computer, and they can also open it on the owner page under Billing. The receipt carries no email or address. state not_found: say owner_words (a new payment can take a few minutes to be recorded). state not_available: this Orbit has no receipts; say owner_words and don't try again."
    )]
    pub(crate) async fn get_receipt(
        &self,
        Parameters(args): Parameters<GetReceiptArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, scope, key) = self.billing_scope(args.machine)?;
        let settings = self.settings();
        // No billing service on this Orbit, so no receipts.
        if !vc::billing_configured(settings.packages.billing_url()) {
            return answer(vc::receipts_unavailable());
        }
        let http = crate::feed::http_client_15s();
        let Some(key) = key else { return no_key() };
        let b = vc::Billing::new(&http, settings.packages.billing_url(), &key);
        let indexes = self
            .payment_log_indexes(&machine, scope, &args.tx_hash)
            .await;
        answer(
            vc::receipt(
                b.as_ref(),
                &settings.state_dir(),
                scope,
                &args.tx_hash,
                &indexes,
            )
            .await,
        )
    }
}

#[cfg(feature = "write")]
#[tool_router(router = vat_checkout_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "Paid plans, step 1: start the checkout for the plan the person chose (tier basic or pro), before present_subscription_quote. state renewal_offer comes before the plan details, once per plan, when the person has signed limits and hasn't answered yet: ask owner_words exactly as written (it names the plan, its price and period), wait for the person's own reply and pass it whole to record_renewal_choice with tier and question_id; no checkout has started and nothing is paid or signed by the question. state terms_needed: Orbit's Terms come first; show owner_words exactly as written (the Terms text and link), wait for the person's own reply and pass it whole to record_terms_reply, then call start_checkout again; never accept for them. needed:false means none is needed (already done for this plan, or no checkout runs on this Orbit right now): continue with present_subscription_quote. state closed_market: say owner_words exactly as written before asking anything else (no email) and never suggest choosing a different country; with reason excluded_market stop there and don't offer a paid plan again. state started returns owner_words, final_question and question_id: show owner_words to the person EXACTLY as written (the Terms link is in it), ask which country they live in first (suggest prefill_country), then their email. If they name another country, call start_checkout again with tier and country before anything else. Then ask final_question exactly as written, all of it (the 14-day withdrawal line, then the order ask, which names the reply and the amount) and call submit_checkout with the person's own reply and question_id. Never answer for the person. Any plan change, a lower plan included, needs a new checkout. state try_later: billing is down; say owner_words, nothing changes and the current plan keeps working."
    )]
    pub(crate) async fn start_checkout(
        &self,
        Parameters(args): Parameters<StartCheckoutArgs>,
    ) -> Result<CallToolResult, McpError> {
        let tier = crate::feed::billing::parse_collect_tier(&args.tier)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let country = match args
            .country
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            None => None,
            Some(c) => Some(
                vc::country_code(c)
                    .ok_or_else(|| McpError::invalid_params(vc::COUNTRY_CODE_NEXT, None))?,
            ),
        };
        // A paid plan needs Orbit's Terms first, with or without billing.
        // Nothing else waits for them.
        if let Some(first) = crate::terms::checkout_gate(&self.settings()) {
            // The acceptance this asks for is bound to this checkout's Safe (Security, 21 Dec).
            if let Ok((_, scope, _)) = self.billing_scope(args.machine.clone()) {
                crate::terms::note_checkout_safe(
                    &self.settings().state_dir(),
                    scope.safe,
                    chrono::Utc::now().timestamp(),
                );
            }
            return answer(first);
        }
        let (machine, scope, key) = self.billing_scope(args.machine)?;
        let settings = self.settings();
        // Automatic renewal is offered before the plan details (they say
        // whether the payment repeats), and only where the plan can be
        // bought from this wallet. Never over a checkout already open for
        // this plan (one started before an update, say): that one goes on as
        // it was, and the offer comes when a new checkout would start.
        let open = vc::checkout(&settings.state_dir(), scope)
            .is_some_and(|c| c.tier == tier && c.purpose == vc::Purpose::Plan);
        if !open
            && (key.is_some() || !vc::billing_configured(settings.packages.billing_url()))
            && let Some(terms) = self.renewal_terms_to_offer(&machine, scope, tier).await
            && let Some(offer) = vc::offer_renewal(&settings.state_dir(), scope, terms)
        {
            return answer(offer);
        }
        let opts = vc::StartOpts {
            country,
            auto_renew_max: self.auto_renew_max(&machine, tier),
            purpose: vc::Purpose::Plan,
        };
        let http = crate::feed::http_client_15s();
        let Some(key) = key else {
            if !vc::billing_configured(settings.packages.billing_url()) {
                return answer(
                    vc::start(None, &settings.state_dir(), scope, tier, &opts, now()).await,
                );
            }
            return no_key();
        };
        let b = vc::Billing::new(&http, settings.packages.billing_url(), &key);
        let started = vc::start(b.as_ref(), &settings.state_dir(), scope, tier, &opts, now()).await;
        // The plan's signed terms as the person sees them now,
        // so their "Subscribe and pay" can consent to exactly this payment,
        // and the order ask names that price. A quote that can't be read
        // keeps the separate confirmation (fail closed) and an ask without
        // the amount.
        let mut started = started;
        if started["state"] == "started"
            && let Some(id) = started["checkout_id"].as_str().map(str::to_string)
            && let Ok(q) = self.current_subscription_quote(&machine, tier).await
            && let Some(question) = vc::set_shown_terms(&settings.state_dir(), scope, &id, q.terms)
        {
            started["final_question"] = serde_json::json!(question);
        }
        answer(started)
    }

    #[tool(
        description = "Paid plans: the person's answer to the automatic-renewal offer (start_checkout state renewal_offer). Call it ONLY with the person's own verbatim reply (user_reply, as typed), the tier and the question_id that came with the offer; never answer for them. state sign_renewal (they said yes): one signature turns automatic renewal on. It changes only the automatic-renewal line of their limits (`changes` lists that one row); the maximum is the plan's signed price for one period. Relay tell_the_user with signing_link complete, then submit_mandate_signature {presentation_id, signature} with what they paste back; once it is active say when_signed.owner_words and call start_checkout again (the plan details then say the payment repeats). If they change their mind before signing, call present_mandate_for_signing with proposal_id and decline=true, then start_checkout again. state declined (they said no): say owner_words and call start_checkout again; this plan's renewal isn't offered again in chat, and they can turn it on later on the owner page under Billing. state renewal_offer with reason unclear_reply: the reply was a question, a maybe or something else; answer any question they asked, then ask owner_words and send their new reply with the same question_id. state reply_outdated: the reply answered an earlier offer; ask the returned owner_words. state no_offer: nothing is waiting for an answer; call start_checkout again. state not_proposed: the limits couldn't be prepared for this (why says; another limits proposal may be waiting for their signature); nothing changed, call start_checkout again to go on without automatic renewal."
    )]
    pub(crate) async fn record_renewal_choice(
        &self,
        Parameters(args): Parameters<RecordRenewalChoiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        let tier = crate::feed::billing::parse_collect_tier(&args.tier)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let (machine, scope, _) = self.billing_scope(args.machine)?;
        let dir = self.settings().state_dir();
        const AGAIN: &str = "Call start_checkout again with this plan.";
        let Some(offer) = vc::open_renewal_offer(&dir, scope).filter(|o| o.tier == tier) else {
            return answer(serde_json::json!({"state": "no_offer", "next": AGAIN}));
        };
        if offer.question_id != args.question_id.trim() {
            let mut again = vc::renewal_offer_answer(&offer, None);
            again["state"] = serde_json::json!("reply_outdated");
            return answer(again);
        }
        match vc::read_renewal_reply(&args.user_reply) {
            vc::RenewalReply::Unclear => {
                answer(vc::renewal_offer_answer(&offer, Some(vc::RENEWAL_UNCLEAR)))
            }
            vc::RenewalReply::No => {
                vc::decline_renewal(&dir, scope, tier, now()).map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
                answer(serde_json::json!({
                    "state": "declined",
                    "tier": tier,
                    "owner_words": vc::RENEWAL_DECLINED,
                    "next": format!("Say owner_words. {AGAIN}"),
                }))
            }
            vc::RenewalReply::Yes => {
                // Still the limits that name this Safe, and nothing waiting.
                let named = self
                    .pipeline()
                    .mandates
                    .active_global()
                    .is_some_and(|g| crate::policy::g1_runtime::names_safe(&g, &machine));
                if !named {
                    return answer(serde_json::json!({"state": "no_offer", "next": AGAIN}));
                }
                answer(
                    self.renewal_signing_step(
                        scope,
                        crate::policy::global::AutoRenew {
                            tier: tier.to_string(),
                            max_price_per_period: offer.max_price_per_period.clone(),
                        },
                    )
                    .await,
                )
            }
        }
    }

    #[tool(
        description = "Paid plans, step 2. Call it ONLY with the person's own verbatim reply to the LATEST final question, never with words you wrote and never with an earlier reply. Send email, country, user_reply (the whole reply as typed, never shortened or rewritten) and the question_id of that question; Orbit never reads the email or the country from the reply. The order counts when the reply is a clear yes to the open order question: it says \"Subscribe and pay\" (other words around it are fine), or it is a plain yes such as \"yes\", \"ok\", \"sure\", \"confirm\", \"go ahead\" or \"do it\". A question, a doubt, a condition or a no never counts. state complete with confirmed:true: their yes was their consent to this payment, for exactly the price and period shown: do NOT ask them to confirm again; go on to the one approval and check_now as `next` says. confirmed:false with terms_changed:true: the price or terms changed after they ordered; show the new terms and ask once, then confirm_subscription. confirmed:false otherwise: continue with present_subscription_quote and confirm_subscription. Country change (purpose country_change): the question asks for \"Confirm\", email may be empty, nothing is paid; just say owner_words. needs_address: show owner_words; the person either types a billing address in their country (call again with billing_address and NO user_reply; Orbit answers state question with final_question and a new question_id: ask it and send their new answer with the address) or finishes through checkout_link. reply_needed: not a clear yes; show owner_words, then send their new reply (reason too_long: a shorter reply, SAME question_id). reply_outdated: the reply was to an earlier question; ask the returned final_question. needs_acceptance: show the new owner_words or final_question as written and ask again. closed_market: say owner_words exactly as written and stop; never suggest a different country. expired: say owner_words and start again as `next` says. try_later: billing is down; nothing changed."
    )]
    pub(crate) async fn submit_checkout(
        &self,
        Parameters(args): Parameters<SubmitCheckoutArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, scope, key) = self.billing_scope(args.machine)?;
        let settings = self.settings();
        let http = crate::feed::http_client_15s();
        let Some(key) = key else { return no_key() };
        let b = vc::Billing::new(&http, settings.packages.billing_url(), &key);
        let d = vc::Details {
            email: args.email,
            country: args.country,
            billing_address: args.billing_address,
        };
        let before = vc::checkout(&settings.state_dir(), scope);
        let done = vc::submit(
            b.as_ref(),
            &settings.state_dir(),
            scope,
            &d,
            args.user_reply.as_deref(),
            args.question_id.as_deref(),
            now(),
        )
        .await;
        match before {
            Some(c) if done["state"] == "complete" && c.purpose == vc::Purpose::Plan => answer(
                self.checkout_payment_consent(&machine, &c.tier, c.shown_terms, done)
                    .await,
            ),
            _ => answer(done),
        }
    }

    #[tool(
        description = "Paid plans: the person says they moved and now live in another country. Call it ONLY with the person's own words asking for it (user_reply, as typed) and the country they named (its two-letter code; state country_needed: Orbit couldn't place it, follow next and never guess a country). It updates the country for their current plan; nothing is charged, no email and no plan details are asked. state started: ask final_question exactly as written, all of it (it asks for \"Confirm\"; with terms_changed it also carries the updated plan details, which their Confirm accepts) and wait; then call submit_checkout with the new country, empty email, question_id and their own reply. needs_address: as for a checkout (address with no reply, then the question again). state question: ask final_question again. state complete: say owner_words; the next renewal uses the new country. not_changed / closed_market / refused: say owner_words; nothing changed. no_plan / unchanged: say owner_words; nothing changed."
    )]
    pub(crate) async fn change_country(
        &self,
        Parameters(args): Parameters<ChangeCountryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, scope, key) = self.billing_scope(args.machine)?;
        let settings = self.settings();
        let http = crate::feed::http_client_15s();
        let Some(key) = key else { return no_key() };
        let b = vc::Billing::new(&http, settings.packages.billing_url(), &key);
        let paid = self.paid_tier_for_country_change(&machine).await;
        let tier = match &paid {
            vc::PaidTier::Tier(t) => Some(t.clone()),
            vc::PaidTier::None => None,
            vc::PaidTier::Unknown => {
                vc::current_statement(&settings.state_dir(), scope).map(|(t, _)| t)
            }
        };
        let auto = tier
            .as_deref()
            .and_then(|t| self.auto_renew_max(&machine, t));
        answer(
            vc::change_country_paid(
                b.as_ref(),
                &settings.state_dir(),
                scope,
                &args.country,
                &args.user_reply,
                auto,
                paid,
                now(),
            )
            .await,
        )
    }

    /// The tier that is paid now, read the way `get_plans` reads
    /// its `current` plan. Unreadable is `Unknown`, never "no plan".
    async fn paid_tier_for_country_change(&self, machine: &str) -> vc::PaidTier {
        let status = self
            .billing_status(
                super::BillingStatusArgs {
                    machine: Some(machine.to_string()),
                    refresh_index: Some(false),
                },
                false,
            )
            .await
            .ok()
            .and_then(|r| {
                r.content
                    .first()
                    .and_then(|c| c.as_text())
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t.text).ok())
            });
        let Some(status) = status else {
            return vc::PaidTier::Unknown;
        };
        let plan = crate::owner::rules_read::current_plan(&status);
        paid_tier_of(&plan)
    }

    #[tool(
        description = "Paid plans: a one-time link that opens the same checkout on the person's own phone or computer, offered after needs_address (instead of typing the address in chat). Only after submit_checkout took the person's own reply. Give the link exactly; when they say they've finished, follow `next`: for a plan, continue with present_subscription_quote (check_now picks up the finished checkout by itself); for a country change, submit_checkout, and nothing is charged. If the person says the link no longer opens, call checkout_link again for a new one. state expired: the checkout has ended; start again as `next` says."
    )]
    pub(crate) async fn checkout_link(
        &self,
        Parameters(args): Parameters<CheckoutLinkArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (_, scope, key) = self.billing_scope(args.machine)?;
        let settings = self.settings();
        let http = crate::feed::http_client_15s();
        let Some(key) = key else { return no_key() };
        let b = vc::Billing::new(&http, settings.packages.billing_url(), &key);
        answer(vc::link(b.as_ref(), &settings.state_dir(), scope).await)
    }

    #[tool(
        description = "Ask for an invoice for one plan payment of this Safe (tx_hash from the payment), with the name and postal_address the person gave. Recorded by Dialectic, who email the invoice to the address used at checkout; tell the person owner_words. Only on the person's request. state not_available: this Orbit has no invoices; say owner_words and don't try again."
    )]
    pub(crate) async fn request_invoice(
        &self,
        Parameters(args): Parameters<RequestInvoiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, scope, key) = self.billing_scope(args.machine)?;
        let settings = self.settings();
        // No billing service on this Orbit, so no invoices.
        if !vc::billing_configured(settings.packages.billing_url()) {
            return answer(vc::receipts_unavailable());
        }
        let http = crate::feed::http_client_15s();
        let Some(key) = key else { return no_key() };
        let b = vc::Billing::new(&http, settings.packages.billing_url(), &key);
        let indexes = self
            .payment_log_indexes(&machine, scope, &args.tx_hash)
            .await;
        answer(
            vc::request_invoice(
                b.as_ref(),
                scope,
                &args.tx_hash,
                &indexes,
                &args.name,
                &args.postal_address,
            )
            .await,
        )
    }
}

#[cfg(feature = "write")]
/// `current_plan`'s answer → what a country change is for. Paid states
/// (current, due, activating) with basic or pro are that tier; free, ended,
/// granted and another Safe's plan have nothing to update; anything else is
/// unread.
pub(crate) fn paid_tier_of(plan: &serde_json::Value) -> vc::PaidTier {
    let tier = plan["tier"]
        .as_str()
        .filter(|t| matches!(*t, "basic" | "pro"));
    match (plan["state"].as_str(), tier) {
        (Some("current" | "due" | "activating"), Some(t)) => vc::PaidTier::Tier(t.to_string()),
        (Some("free" | "not_this_safe" | "ended" | "granted"), _) => vc::PaidTier::None,
        _ => vc::PaidTier::Unknown,
    }
}

#[cfg(feature = "write")]
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// `current_plan`'s answer → whether `tier` is on by a grant (nothing is paid
/// for it). A granted lower plan doesn't cover a higher one. `None`: unread.
#[cfg(feature = "write")]
pub(crate) fn granted_covers(plan: &serde_json::Value, tier: &str) -> Option<bool> {
    let rank = |t: &str| match t {
        "pro" => 2,
        "basic" => 1,
        _ => 0,
    };
    match plan["state"].as_str()? {
        "granted" => Some(plan["tier"].as_str().map(rank).unwrap_or(0) >= rank(tier)),
        "current" | "due" | "activating" | "ended" | "free" | "not_this_safe" => Some(false),
        _ => None,
    }
}

/// After the renewal signature: the answer leads back to the purchase. The
/// owner sentence, and `next` to start the checkout again for that plan.
#[cfg(feature = "write")]
pub(crate) fn back_to_the_purchase(
    answer: &mut serde_json::Value,
    signed: &crate::policy::global::AutoRenew,
) {
    if answer["activated"] != true {
        return;
    }
    answer["owner_words"] = serde_json::json!(vc::renewal_on_words(
        &signed.tier,
        &signed.max_price_per_period
    ));
    answer["renewal"] = serde_json::json!({
        "tier": signed.tier,
        "max_price_per_period": signed.max_price_per_period,
    });
    answer["next"] = serde_json::json!(format!(
        "Say owner_words to the person, then call start_checkout again with tier {} to go on \
         with their purchase. The plan details then say the payment repeats. Nothing was paid by \
         the signature.",
        signed.tier
    ));
}
