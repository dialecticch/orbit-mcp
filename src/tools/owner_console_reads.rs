//! Owner console reads, each an MCP tool and a console action of the same name,
//! so chat and the page read one source: `get_pending_changes` (local records
//! only), `get_plans` (the signed catalog's plans beside the billing read) and
//! `get_change_plan` (the ordered steps for the pending changes).
use super::{EmptyArgs, Service, json_pretty};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlansArgs {
    /// The Safe, as named in Orbit (the Base Safe that pays). `current` is
    /// this Safe's plan.
    pub safe: String,
}

/// When the plans can't be read; nothing changed.
const PLANS_UNREADABLE: &str =
    "The plans couldn't be read just now. Nothing changed; try again in a minute.";

/// The catalog's tiers, each at the term active `now` (by `from_ts`,
/// never the first). The whole index is checked by the same rules as a
/// price quote first. `free` has no terms: its amount and periods are null.
pub(crate) fn plan_tiers(index: &Value, now: i64) -> Result<Vec<Value>, String> {
    let at = u64::try_from(now).unwrap_or(0);
    let quoted = crate::onboard::subscribe::quote_catalog(index, "", at)?;
    let mut out = Vec::new();
    for (id, rank) in [("free", 0u64), ("basic", 1), ("pro", 2)] {
        // The tier's signed benefit lines, verbatim; null when the
        // catalog has none or the list is invalid (never fails the plans).
        let perks = index["tiers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["id"] == id)
            .and_then(crate::onboard::subscribe::tier_perks);
        if id == "free" {
            out.push(
                json!({"id": id, "rank": rank, "amount": null, "token_symbol": "USDC",
                "period_s": null, "perks": perks}),
            );
            continue;
        }
        let quote = quoted
            .iter()
            .find(|q| q.tier_id == id)
            .ok_or("no active tier terms")?;
        out.push(json!({"id": id, "rank": rank, "amount": quote.amount_human,
            "token_symbol": "USDC", "period_s": quote.period_s, "perks": perks}));
    }
    Ok(out)
}

/// A package's minimum plan as the signed manifest declares it; `null`
/// when it doesn't say (never shown as Free).
pub(crate) fn plan_package(m: &crate::packages::PackageManifest) -> Value {
    let min_tier = crate::packages::declared_min_tier(m)
        .filter(|t| matches!(t.as_str(), "free" | "basic" | "pro"));
    json!({"package_id": m.package_id, "name": m.metadata.name, "min_tier": min_tier})
}

impl Service {
    /// The answer behind the tool, the console action and the GET route.
    pub(crate) fn pending_changes_read(&self) -> Result<Value, McpError> {
        let ctx = self.pipeline();
        let now = chrono::Utc::now().timestamp();
        let answer = crate::owner::pending_changes::read(&ctx, now, |f| {
            self.checkout_local_proposal_status(f)
        })
        .map_err(|_| {
            McpError::internal_error(
                "Your pending changes couldn't be read just now. Nothing changed; try again.",
                None,
            )
        })?;
        serde_json::to_value(answer).map_err(|_| {
            McpError::internal_error("Your pending changes couldn't be read just now.", None)
        })
    }
}

impl Service {
    /// The answer behind the tool and the console action. Read only:
    /// it signs, sends and decides nothing; each live read is one existing
    /// gate's own bounded path, and a failed one makes only its step unknown.
    pub(crate) async fn change_plan_read(&self) -> Value {
        use crate::owner::{change_plan as cp, pending_changes as pc};
        let ctx = self.pipeline();
        let now = chrono::Utc::now().timestamp();
        let (checkouts, unreadable) =
            pc::checkouts(&ctx, |f| self.checkout_local_proposal_status(f));
        // One read of the proposal store: the list and each stored diff.
        let mandate = match pc::mandate_records(&ctx, now) {
            Ok(list) => cp::Fact::Known(list),
            Err(_) => cp::Fact::Unknown,
        };
        let total = pc::total(
            match &mandate {
                cp::Fact::Known(l) => l.len(),
                cp::Fact::Unknown => 0,
            },
            &checkouts,
        );
        let mandate = match mandate {
            cp::Fact::Known(list) => cp::Fact::Known(
                list.into_iter()
                    .map(|(p, changes)| cp::MandateFacts {
                        proposal_id: p.proposal_id,
                        changes,
                    })
                    .collect(),
            ),
            cp::Fact::Unknown => cp::Fact::Unknown,
        };
        // Every Safe's reads run at once.
        let facts =
            futures::future::join_all(checkouts.into_iter().map(|c| self.change_plan_facts(c)))
                .await;
        let plan = cp::build(mandate, facts, unreadable, total);
        serde_json::to_value(plan).unwrap_or(Value::Null)
    }

    /// One checkout entry with its gates' answers.
    async fn change_plan_facts(
        &self,
        c: crate::owner::pending_changes::PendingCheckout,
    ) -> crate::owner::change_plan::CheckoutFacts {
        use crate::owner::change_plan::{
            CheckoutFacts, DRAFT_INVALID, DraftFact, Fact, MandateGate, RemovalFact,
            SubscriptionFact, TransactionFact,
        };
        use crate::owner::subscription_checkout::Status;
        let unknown = |c| CheckoutFacts {
            checkout: c,
            draft: DraftFact::Unknown,
            removal: RemovalFact::Unknown,
            mandate: MandateGate::Unknown,
            subscription: SubscriptionFact::Unknown,
            collect_refused: None,
            root_needed: Fact::Unknown,
            transaction: TransactionFact::Unknown,
        };
        let ctx = self.pipeline();
        let Some(scope) = crate::owner::pending_changes::scope_of(&ctx, &c.safe) else {
            return unknown(c);
        };
        if c.executed {
            // Ran: only Orbit's local finish is left.
            return CheckoutFacts {
                checkout: c,
                draft: DraftFact::Valid,
                removal: RemovalFact::Clear,
                mandate: MandateGate::NotNeeded,
                subscription: SubscriptionFact::None,
                collect_refused: None,
                root_needed: Fact::Known(false),
                transaction: TransactionFact::NotPrepared,
            };
        }
        let Ok(draft) = crate::owner::checkout_drafts::load(&ctx, &scope) else {
            return unknown(c);
        };
        // prepare_checkout's first check, on the same whole draft. Its
        // refusals are words with no code of their own.
        let draft_fact = match crate::owner::checkout_drafts::validate(&ctx, &draft) {
            Ok(()) => DraftFact::Valid,
            Err(_) => DraftFact::Refused(DRAFT_INVALID.into()),
        };
        // The gates read this entry's own items (a Safe's draft is split when a
        // review ran and newer edits sit beside it).
        let mut own = draft.clone();
        own.items
            .retain(|i| c.items.iter().any(|e| e.item_id == i.id));
        let (subscription, transaction) = futures::join!(
            self.checkout_subscription_plan(&own),
            self.change_plan_transaction(&scope, &draft),
        );
        // Compose's mandate gate reads the packages prepare hands it,
        // including the plan payment's when its instruction isn't on the
        // Safe yet.
        let plan_package = match &subscription {
            Ok(Some(plan)) if plan.status == Status::NeedsRoot => {
                Some(plan.package.package_id.clone())
            }
            _ => None,
        };
        let mandate = self.checkout_mandate_gate(&own, plan_package).await;
        // Prepare's removal checks, the same functions on the same
        // whole draft, then its no-op predicate.
        self.read_for_removal_check(&scope, draft.items.iter().map(|i| &i.intent))
            .await;
        let removal = match self
            .check_package_removals(&scope, draft.items.iter().map(|i| &i.intent))
        {
            Err(e) => match e.data.as_ref().and_then(|d| d["code"].as_str()) {
                Some(code) => RemovalFact::Refused(code.to_string()),
                None => RemovalFact::Unknown,
            },
            Ok(positions) => match &subscription {
                Ok(plan) => {
                    if super::checkout_tools::removal_is_no_op(
                        &draft,
                        plan.as_ref().map(|p| &p.status),
                        !positions.is_empty(),
                    ) {
                        RemovalFact::NoOp
                    } else {
                        RemovalFact::Clear
                    }
                }
                // The answer depends on the plan payment only through a
                // `needs_root` package; unread, it is known only when both
                // readings agree.
                Err(_) => {
                    let no_op = |s| {
                        super::checkout_tools::removal_is_no_op(&draft, s, !positions.is_empty())
                    };
                    match (no_op(None), no_op(Some(&Status::NeedsRoot))) {
                        (true, true) => RemovalFact::NoOp,
                        (false, false) => RemovalFact::Clear,
                        _ => RemovalFact::Unknown,
                    }
                }
            },
        };
        let subscription = match subscription {
            Ok(None) => SubscriptionFact::None,
            Ok(Some(plan)) => SubscriptionFact::Status(plan.status),
            Err(e) => match super::checkout_tools::subscription_refusal_code(&e) {
                Some(code) => SubscriptionFact::Refused(code),
                None => SubscriptionFact::Unknown,
            },
        };
        let root = |s: Option<&Status>| super::checkout_tools::checkout_root_needed(&own, s);
        let root_needed = match &subscription {
            SubscriptionFact::None => Fact::Known(root(None)),
            SubscriptionFact::Status(s) => Fact::Known(root(Some(s))),
            // Unread: known only when the answer doesn't depend on it.
            _ if root(Some(&Status::NeedsRoot)) == root(None) => Fact::Known(root(None)),
            _ => Fact::Unknown,
        };
        let collect_refused = own.items.iter().find_map(|i| match &i.intent {
            crate::owner::checkout_drafts::Intent::Subscription { tier, payment } => {
                crate::onboard::subscription_consent::standing_refusal(
                    &ctx.settings.state_dir(),
                    payment,
                    tier,
                )
            }
            _ => None,
        });
        CheckoutFacts {
            checkout: c,
            draft: draft_fact,
            removal,
            mandate,
            subscription,
            collect_refused,
            root_needed,
            transaction,
        }
    }

    /// The current prepared review as `prepare_checkout` sees it
    /// (`existing_checkout`), its execution (`checkout_state`, the chain) and,
    /// while it still waits for your wallets, the proposer registration
    /// (`get_checkout_proposal`). For an earlier review in the way that ran,
    /// `close_checkout`'s own condition, `completion_confirmed`.
    async fn change_plan_transaction(
        &self,
        scope: &crate::owner::checkout_drafts::Scope,
        draft: &crate::owner::checkout_drafts::Draft,
    ) -> crate::owner::change_plan::TransactionFact {
        use crate::owner::change_plan::{
            Earlier, Execution, Fact, REVIEW_MUST_BE_REPLACED, Registration, TransactionFact,
        };
        let review = match self.existing_checkout(draft).await {
            Ok(Some(f)) => f,
            Ok(None) => return TransactionFact::NotPrepared,
            Err(e)
                if e.data.as_ref().and_then(|d| d["code"].as_str())
                    == Some(REVIEW_MUST_BE_REPLACED) =>
            {
                use crate::owner::pending_changes::{RunMark, run_mark};
                let ctx = self.pipeline();
                let latest = match crate::owner::checkout_review::latest(&ctx, scope) {
                    Ok(Some(f)) => f,
                    _ => return TransactionFact::Unknown,
                };
                let earlier =
                    if run_mark(&ctx.settings.state_dir(), scope, latest.id) == RunMark::None {
                        Earlier::NotRun
                    } else {
                        let completion = match self.checkout_state(scope, latest.id).await {
                            Ok(v) => match v["completion_confirmed"].as_bool() {
                                Some(done) => Fact::Known(done),
                                None => Fact::Unknown,
                            },
                            Err(_) => Fact::Unknown,
                        };
                        Earlier::Ran { completion }
                    };
                return TransactionFact::ReviewMustBeReplaced { earlier };
            }
            Err(_) => return TransactionFact::Unknown,
        };
        let execution = match self.checkout_state(scope, review.id).await {
            Ok(v) => match v["execution_status"].as_str() {
                Some("confirmed") => Execution::Confirmed,
                Some("pending" | "reverted" | "not_observed") => Execution::Pending,
                _ => Execution::Unknown,
            },
            Err(_) => Execution::Unknown,
        };
        let registration = if execution == Execution::Pending {
            let word = self
                .checkout_proposal_capability(scope, review.id)
                .await
                .ok()
                .and_then(|v| v["registration"].as_str().map(str::to_string));
            Some(Registration::from_word(word.as_deref()))
        } else {
            None
        };
        TransactionFact::Prepared {
            execution,
            registration,
        }
    }
}

#[tool_router(router = owner_console_read_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ (local records only). Every change waiting for the owner, in one place: `mandate` (unsigned agent-rules proposals: proposal_id, created_unix, expires_unix, origin agent_mcp|owner_console, change_count) and `checkouts` (each Safe's Pending changes: safe, network, chain_id, revision, digest, items [{item_id, kind}], review_id of the latest prepared review or null, safe_tx_hash, proposal_status submitted|refused|unknown|not_submitted, or null with no prepared review). `total` = proposals + every checkout item (the owner page's badge). `unreadable_safes` lists Safes whose records couldn't be read. Reads no chain and no Safe app: for approvals and execution use get_checkout_status."
    )]
    pub(crate) async fn get_pending_changes(
        &self,
        Parameters(_): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &self.pending_changes_read()?,
        ))]))
    }

    #[tool(
        description = "READ. The ordered steps to finish every change waiting for the owner (get_pending_changes), for the Changes tray and for chat alike: `steps` [{id, kind signature|safe_transaction|wait|local, network, safe, title, items [{source mandate|checkout, item_id, label, before, after}], after (step ids that finish first, always earlier in the list), reason_code, state blocked|pending|active|done|unknown, registration registered|absent|unknown (safe_transaction steps, null until prepared)}] and `pending_total` (get_pending_changes' total). Built from the checks that decide today: agent rules before a paid package (mandate_required), whether the batch needs a Safe transaction and a local finish (prepare_checkout), the plan payment (subscription_needs_root, plan_activating), and the prepared review's execution and registration. `unknown` means that step's read failed, never done; the rest of the plan stands. Signs, sends and changes nothing. Follow the order; do not work it out yourself."
    )]
    pub(crate) async fn get_change_plan(
        &self,
        Parameters(_): Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &self.change_plan_read().await,
        ))]))
    }

    #[tool(
        description = "READ. The plans, from the curator-signed catalog: `tiers` [{id free|basic|pro, rank 0|1|2, amount (USDC per period, as signed; null for free), token_symbol, period_s, perks (the curator's signed benefit lines for the tier, verbatim and in order, or null; quote them as written, never add numbers)}] at the terms in force now; `current` (this Safe's plan from the billing read: tier or null, state current|due|ended|activating|unconfirmed|granted|free|not_this_safe|not_read, state_words, next_payment_due (the end of the period paid for), auto_renew); `packages` [{package_id, name, min_tier}] where min_tier null means the package doesn't say (never call it Free). Pass `safe`, the Base Safe that pays. Moving to a smaller plan isn't available: turn off renewal instead."
    )]
    pub(crate) async fn get_plans(
        &self,
        Parameters(args): Parameters<PlansArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        if !settings.machines.contains_key(&args.safe) {
            return Err(McpError::invalid_params(
                "This Safe isn't set up in Orbit.",
                Some(json!({"code": "unknown_safe"})),
            ));
        }
        let configured = settings
            .packages
            .catalog_url
            .as_deref()
            .ok_or_else(|| McpError::invalid_params(PLANS_UNREADABLE, None))?;
        let (url, bearer) = self.effective_catalog_fetch(configured, None)?;
        let index = crate::packages::catalog::fetch_verified_pricing(
            &url,
            &settings.packages.trusted_curators,
            bearer.as_deref(),
        )
        .await
        .map_err(|_| McpError::internal_error(PLANS_UNREADABLE, None))?;
        let tiers = plan_tiers(&index, chrono::Utc::now().timestamp())
            .map_err(|_| McpError::internal_error(PLANS_UNREADABLE, None))?;
        let catalog = self
            .fetch_catalog(&settings)
            .await
            .map_err(|_| McpError::internal_error(PLANS_UNREADABLE, None))?;
        // Only pinned curators' packages are offered (as the plan layout).
        let packages: Vec<Value> = catalog
            .packages
            .iter()
            .filter(|m| {
                !catalog
                    .unpinned
                    .iter()
                    .any(|w| w.starts_with(&format!("{} ", m.package_id)))
            })
            .map(plan_package)
            .collect();
        // The same billing read as `/api/owner/billing`, passive (no index
        // reconciliation, no progress writes).
        let status = self
            .billing_status(
                super::BillingStatusArgs {
                    machine: Some(args.safe.clone()),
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
                    .and_then(|t| serde_json::from_str::<Value>(&t.text).ok())
            })
            .unwrap_or(Value::Null);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &json!({
                "tiers": tiers,
                "current": crate::owner::rules_read::current_plan(&status),
                "packages": packages,
                "source": "signed_catalog",
            }),
        ))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Value {
        let usdc = crate::onboard::subscribe::USDC;
        json!({"curator":{"id":"dialectic"},"tiers":[
            {"id":"free","rank":0},
            {"id":"basic","rank":1,"currency":usdc,"hub_chain":8453,"decimals":6,"terms":[
                {"from_ts":0,"receiver":"0x1111111111111111111111111111111111111111","amount":"10","period_s":2592000,"grace_s":86400},
                {"from_ts":1000,"receiver":"0x2222222222222222222222222222222222222222","amount":"20.00","period_s":2592000,"grace_s":172800}]},
            {"id":"pro","rank":2,"currency":usdc,"hub_chain":8453,"decimals":6,"terms":[
                {"from_ts":0,"receiver":"0x3333333333333333333333333333333333333333","amount":"200.00","period_s":2592000,"grace_s":259200}]}]})
    }

    /// Each tier at the term active now (never the first), free with
    /// null amount and periods; ranks and ids as fixed in code.
    #[test]
    fn plan_tiers_use_the_term_in_force_now() {
        let before = plan_tiers(&index(), 999).unwrap();
        assert_eq!(
            before[0],
            json!({"id":"free","rank":0,"amount":null,"token_symbol":"USDC","period_s":null,"perks":null})
        );
        assert_eq!(before[1]["amount"], "10");
        // The days after the paid period are the curator's own; no tier names them.
        assert!(before.iter().all(|t| t.get("grace_s").is_none()));
        let now = plan_tiers(&index(), 1000).unwrap();
        assert_eq!(
            now[1],
            json!({"id":"basic","rank":1,"amount":"20.00","token_symbol":"USDC","period_s":2592000,"perks":null})
        );
        assert_eq!(now[2]["amount"], "200.00");
        assert_eq!(now[2]["rank"], 2);
        let mut broken = index();
        broken["tiers"][2]["rank"] = json!(5);
        assert!(plan_tiers(&broken, 1000).is_err());
    }

    /// Each tier's signed `perks` pass through verbatim and in
    /// order (free too); absent or invalid is null, and never fails the plans.
    #[test]
    fn plan_tiers_pass_signed_perks_through() {
        let mut i = index();
        i["tiers"][0]["perks"] = json!(["Starter Kit"]);
        i["tiers"][2]["perks"] =
            json!(["Everything in Basic", "Borrow packages", "Swap fee 0.00%"]);
        i["tiers"][1]["perks"] = json!(["fine", "x".repeat(121)]);
        let t = plan_tiers(&i, 1000).unwrap();
        assert_eq!(t[0]["perks"], json!(["Starter Kit"]));
        assert_eq!(t[1]["perks"], Value::Null, "an invalid list is dropped");
        assert_eq!(
            t[2]["perks"],
            json!(["Everything in Basic", "Borrow packages", "Swap fee 0.00%"])
        );
        assert_eq!(t[2]["amount"], "200.00");
    }

    /// `current` reuses the billing read's words; the tier is null when
    /// the read has none, and a failed read is `not_read`.
    #[test]
    fn current_plan_reuses_the_billing_read() {
        let status = json!({"curators":[{"plan":{"tier":"pro","status":"due",
            "paid_until":"2026-11-28T09:00:00Z","next_payment_due":"2026-11-28T09:00:00Z"},
            "renewal":{"auto_renew":{"tier":"pro","max_price_per_period":"200.00"}}}]});
        let c = crate::owner::rules_read::current_plan(&status);
        assert_eq!(c["tier"], "pro");
        assert_eq!(c["state"], "due");
        assert!(c.get("paid_until").is_none(), "{c}");
        assert_eq!(c["next_payment_due"], "2026-11-28T09:00:00Z");
        assert_eq!(c["auto_renew"]["on"], true);
        let none = crate::owner::rules_read::current_plan(&Value::Null);
        assert_eq!(none["tier"], Value::Null);
        assert_eq!(none["state"], "not_read");
    }

    /// A package's min_tier is what its signed manifest declares; a
    /// manifest that doesn't say gives null, never "free".
    #[test]
    fn plan_packages_never_invent_free() {
        use crate::packages::test_support::*;
        let mut declared = demo_manifest("dialectic/paid", None);
        declared["access"] = json!({"min_tier":"pro"});
        sign_manifest(&mut declared, VECTORS_KEY);
        let m: crate::packages::PackageManifest = serde_json::from_value(declared).unwrap();
        assert_eq!(
            plan_package(&m),
            json!({"package_id":"dialectic/paid","name":"dialectic/paid","min_tier":"pro"})
        );
        let mut silent = demo_manifest("dialectic/silent", None);
        sign_manifest(&mut silent, VECTORS_KEY);
        let m: crate::packages::PackageManifest = serde_json::from_value(silent).unwrap();
        assert_eq!(plan_package(&m)["min_tier"], Value::Null);
    }

    /// `prepare_checkout`'s root predicate, which the change plan
    /// reads: a permissions change always composes a root; a plan payment
    /// only while its instruction isn't on the Safe (`needs_root`); a
    /// module change never does.
    #[test]
    fn the_root_predicate_is_prepare_checkouts() {
        use super::super::checkout_tools::checkout_root_needed;
        use crate::owner::checkout_drafts::{Draft, Intent, Item};
        use crate::owner::subscription_checkout::Status;
        let item = |intent: Intent| Item {
            id: "i".into(),
            intent,
        };
        let draft = |items: Vec<Item>| -> Draft {
            serde_json::from_value(json!({"schema_version":1,
                "scope":{"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001",
                    "expected_chain_id":1,"module":"0x0000000000000000000000000000000000000002"},
                "revision":1,"items":items,"digest":"d"}))
            .unwrap()
        };
        let module = item(Intent::ModuleControl {
            review_id: "r".into(),
        });
        let root = item(Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            package_ids: vec![],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        });
        assert!(!checkout_root_needed(&draft(vec![module.clone()]), None));
        assert!(checkout_root_needed(&draft(vec![module, root]), None));
        let sub: Item = serde_json::from_value(
            json!({"id":"s","intent":{"kind":"subscription","tier":"pro",
            "payment":{"payer":{"safe":"demo","chain":"base","chain_id":8453,
            "safe_address":"0x0000000000000000000000000000000000000001",
            "module_address":"0x0000000000000000000000000000000000000002"},"quote_digest":"q"}}}),
        )
        .unwrap();
        let only = draft(vec![sub]);
        assert!(checkout_root_needed(&only, Some(&Status::NeedsRoot)));
        for s in [
            Status::Ready,
            Status::AlreadyApproved,
            Status::AlreadyActive,
        ] {
            assert!(!checkout_root_needed(&only, Some(&s)));
        }
    }
}
