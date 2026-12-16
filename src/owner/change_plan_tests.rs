//! The change plan, from the facts the existing gates return.

use super::*;
use crate::owner::pending_changes::{PendingCheckout, PendingCheckoutItem};
use crate::owner::subscription_checkout::Status;
use serde_json::{Value, json};

fn entry(safe: &str, kinds: &[&'static str], executed: bool) -> PendingCheckout {
    PendingCheckout {
        safe: safe.into(),
        network: "base".into(),
        chain_id: 8453,
        revision: 1,
        digest: "d".into(),
        items: kinds
            .iter()
            .enumerate()
            .map(|(i, k)| PendingCheckoutItem {
                item_id: format!("{safe}-{i}"),
                kind: k,
            })
            .collect(),
        review_id: None,
        safe_tx_hash: None,
        proposal_status: None,
        executed,
        prepared_at: None,
    }
}

fn facts(c: PendingCheckout) -> CheckoutFacts {
    let root = c.items.iter().any(|i| i.kind == "permission_root");
    CheckoutFacts {
        checkout: c,
        draft: DraftFact::Valid,
        removal: RemovalFact::Clear,
        mandate: MandateGate::NotNeeded,
        subscription: SubscriptionFact::None,
        collect_refused: None,
        root_needed: Fact::Known(root),
        transaction: TransactionFact::NotPrepared,
    }
}

fn mandate(id: &str, changes: Value) -> MandateFacts {
    MandateFacts {
        proposal_id: id.into(),
        changes,
    }
}

fn wire(plan: &ChangePlan) -> Value {
    serde_json::to_value(plan).unwrap()
}

fn step<'a>(plan: &'a ChangePlan, id: &str) -> &'a ChangePlanStep {
    plan.steps
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("no step {id} in {:#?}", plan.steps))
}

/// Nothing pending: no steps, total 0.
#[test]
fn an_empty_plan_has_no_steps() {
    let plan = build(Fact::Known(vec![]), vec![], vec![], 0);
    assert_eq!(wire(&plan), json!({"steps": [], "pending_total": 0}));
}

/// The agent's rules come first (a signature), then the permissions change
/// on the Safe (one Safe transaction), then Orbit's local finish. The
/// permissions change needs rules first (`mandate_required`), so its Safe
/// transaction waits for that step.
#[test]
fn mandate_then_permissions_then_a_safe_transaction() {
    let mut c = facts(entry("demo", &["permission_root"], false));
    c.mandate = MandateGate::Required;
    let plan = build(
        Fact::Known(vec![mandate(
            "gp_1",
            json!({"changes": [{"field": "caps.per_tx", "from": "<none>", "to": "100"}]}),
        )]),
        vec![c],
        vec![],
        2,
    );
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "mandate:gp_1",
            "mandate_required",
            "safe_transaction:demo",
            "finalize:demo"
        ]
    );
    let sign = step(&plan, "mandate:gp_1");
    assert_eq!(sign.kind, StepKind::Signature);
    assert_eq!(sign.reason_code, "mandate_proposal");
    assert_eq!(sign.state, StepState::Active);
    assert_eq!(
        serde_json::to_value(&sign.items).unwrap(),
        json!([{"source": "mandate", "item_id": "caps.per_tx", "label": "caps.per_tx",
                "before": null, "after": "100"}])
    );
    let rules = step(&plan, "mandate_required");
    assert_eq!(rules.kind, StepKind::Signature);
    assert_eq!(rules.state, StepState::Active);
    let tx = step(&plan, "safe_transaction:demo");
    assert_eq!(tx.kind, StepKind::SafeTransaction);
    assert_eq!(tx.reason_code, "checkout_draft");
    assert_eq!(tx.after, ["mandate_required"]);
    assert_eq!(
        tx.state,
        StepState::Pending,
        "an earlier step is outstanding"
    );
    assert_eq!(tx.network.as_deref(), Some("base"));
    assert_eq!(tx.registration, None, "not prepared yet");
    assert_eq!(tx.items[0].label, "permission_root");
    let fin = step(&plan, "finalize:demo");
    assert_eq!(fin.kind, StepKind::Local);
    assert_eq!(fin.after, ["safe_transaction:demo"]);
    assert_eq!(fin.state, StepState::Pending);
    assert_eq!(plan.pending_total, 2);
    // The wire uses the house words.
    let w = wire(&plan);
    assert_eq!(w["steps"][2]["kind"], "safe_transaction");
    assert_eq!(w["steps"][2]["state"], "pending");
    assert_eq!(w["steps"][2]["registration"], Value::Null);
    for s in w["steps"].as_array().unwrap() {
        assert!(!s["title"].as_str().unwrap().contains('_'), "{s}");
    }
}

/// With the rules drafted (a pending proposal counts), the Safe transaction
/// does not wait on the signature: compose only needs them drafted.
#[test]
fn drafted_rules_do_not_hold_the_safe_transaction() {
    let mut c = facts(entry("demo", &["permission_root"], false));
    c.mandate = MandateGate::Satisfied;
    let plan = build(
        Fact::Known(vec![mandate("gp_1", json!({}))]),
        vec![c],
        vec![],
        2,
    );
    let tx = step(&plan, "safe_transaction:demo");
    assert!(tx.after.is_empty());
    assert_eq!(tx.state, StepState::Active);
    assert!(plan.steps.iter().all(|s| s.id != "mandate_required"));
}

/// A failed read makes only that step `unknown`; the rest of the plan stands.
#[test]
fn a_failed_read_makes_that_step_unknown() {
    let mut a = facts(entry("a", &["module_control"], false));
    a.transaction = TransactionFact::Unknown;
    let b = facts(entry("b", &["module_control"], false));
    let mut gate = facts(entry("c", &["permission_root"], false));
    gate.mandate = MandateGate::Unknown;
    let plan = build(Fact::Unknown, vec![a, b, gate], vec!["d".into()], 3);
    assert_eq!(step(&plan, "mandate").state, StepState::Unknown);
    assert_eq!(
        step(&plan, "safe_transaction:a").state,
        StepState::Unknown,
        "never done off a failed read"
    );
    assert_eq!(step(&plan, "safe_transaction:b").state, StepState::Active);
    // An unknown gate passes (as compose's `require`), so it does not hold
    // the transaction, but the step is shown as unknown.
    assert_eq!(step(&plan, "mandate_required").state, StepState::Unknown);
    assert!(step(&plan, "safe_transaction:c").after.is_empty());
    let d = step(&plan, "safe_transaction:d");
    assert_eq!(d.state, StepState::Unknown);
    assert!(d.items.is_empty());
    // A module-only batch has no local finish.
    assert!(plan.steps.iter().all(|s| s.id != "finalize:b"));
}

/// The step states follow the reads: a confirmed execution is done, a
/// prepared one waits for your wallets with its proposer registration.
#[test]
fn a_prepared_review_carries_registration_and_execution() {
    let mut c = facts(entry("demo", &["permission_root"], false));
    c.transaction = TransactionFact::Prepared {
        execution: Execution::Pending,
        registration: Some(Registration::Absent),
    };
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    let tx = step(&plan, "safe_transaction:demo");
    assert_eq!(tx.state, StepState::Active);
    assert_eq!(wire(&plan)["steps"][0]["registration"], "absent");

    let mut c = facts(entry("demo", &["permission_root"], false));
    c.transaction = TransactionFact::Prepared {
        execution: Execution::Confirmed,
        registration: Some(Registration::Registered),
    };
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(step(&plan, "safe_transaction:demo").state, StepState::Done);
    assert_eq!(step(&plan, "finalize:demo").state, StepState::Active);

    let mut c = facts(entry("demo", &["permission_root"], false));
    c.transaction = TransactionFact::Prepared {
        execution: Execution::Unknown,
        registration: Some(Registration::Unknown),
    };
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(
        step(&plan, "safe_transaction:demo").state,
        StepState::Unknown
    );
    assert_eq!(step(&plan, "finalize:demo").state, StepState::Unknown);
}

/// A plan payment: the Safe transaction only when the payment instruction
/// isn't on the Safe yet (`subscription_needs_root`), then Orbit's local
/// finish, then the "Activating your plan" wait.
#[test]
fn a_plan_payment_follows_prepare_checkout() {
    // Needs the instruction: transaction, finish, then the wait.
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Status(Status::NeedsRoot);
    c.root_needed = Fact::Known(true);
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        ["safe_transaction:base", "finalize:base", "activating:base"]
    );
    assert_eq!(
        step(&plan, "safe_transaction:base").reason_code,
        "subscription_needs_root"
    );
    let wait = step(&plan, "activating:base");
    assert_eq!(wait.kind, StepKind::Wait);
    assert_eq!(wait.reason_code, "plan_activating");
    assert_eq!(wait.after, ["finalize:base"]);
    assert_eq!(wait.state, StepState::Pending);

    // Already on the Safe and nothing else: no owner transaction (prepare's
    // subscription-only path), only the wait, active now.
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Status(Status::Ready);
    c.root_needed = Fact::Known(false);
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(plan.steps.len(), 1);
    let wait = step(&plan, "activating:base");
    assert!(wait.after.is_empty());
    assert_eq!(wait.state, StepState::Active);
    assert_eq!(wait.items.len(), 1);

    // Collected: done.
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Status(Status::AlreadyActive);
    c.root_needed = Fact::Known(false);
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(step(&plan, "activating:base").state, StepState::Done);

    // The plan read failed: whether a transaction is needed is unknown.
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Unknown;
    c.root_needed = Fact::Unknown;
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(
        step(&plan, "safe_transaction:base").state,
        StepState::Unknown
    );
    assert_eq!(step(&plan, "activating:base").state, StepState::Unknown);

    // A typed refusal the owner can't fix alone blocks the first step.
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Refused("package_update_required");
    c.root_needed = Fact::Known(false);
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    let wait = step(&plan, "activating:base");
    assert_eq!(wait.state, StepState::Blocked);
    assert_eq!(wait.reason_code, "package_update_required");
}

/// A collection the curator refused before pulling ends the wait: the step is blocked with
/// the refusal's code until a new attempt, and a plan that turned active is still done.
#[test]
fn a_refused_collection_stops_the_wait() {
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Status(Status::AlreadyApproved);
    c.root_needed = Fact::Known(false);
    let plan = build(Fact::Known(vec![]), vec![c.clone()], vec![], 1);
    let wait = step(&plan, "activating:base");
    assert_eq!(wait.state, StepState::Active);
    assert_eq!(wait.reason_code, "plan_activating");

    c.collect_refused = Some("paid_unavailable".into());
    let plan = build(Fact::Known(vec![]), vec![c.clone()], vec![], 1);
    let wait = step(&plan, "activating:base");
    assert_eq!(wait.kind, StepKind::Wait);
    assert_eq!(wait.state, StepState::Blocked);
    assert_eq!(wait.reason_code, "paid_unavailable");
    assert_ne!(wait.title, "Activating your plan");
    assert_eq!(wait.items.len(), 1);

    c.subscription = SubscriptionFact::Status(Status::AlreadyActive);
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(step(&plan, "activating:base").state, StepState::Done);
}

fn ran(completion: Fact<bool>) -> TransactionFact {
    TransactionFact::ReviewMustBeReplaced {
        earlier: Earlier::Ran { completion },
    }
}

/// A checkout that ran and is finishing is its own local step. Newer edits
/// on the same Safe are what prepare_checkout refuses while that review is
/// in the way: `blocked`, with prepare's own code, after the finish and the
/// close that follows it (close_checkout needs completion, not yet there).
#[test]
fn finishing_comes_before_newer_edits_on_the_same_safe() {
    let running = facts(entry("demo", &["permission_root"], true));
    let mut newer = facts(entry("demo", &["module_control"], false));
    newer.transaction = ran(Fact::Known(false));
    let plan = build(Fact::Known(vec![]), vec![running, newer], vec![], 1);
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        ["finishing:demo", "close:demo", "safe_transaction:demo"]
    );
    assert_eq!(step(&plan, "finishing:demo").kind, StepKind::Local);
    assert_eq!(step(&plan, "finishing:demo").state, StepState::Active);
    let close = step(&plan, "close:demo");
    assert_eq!(close.after, ["finishing:demo"]);
    assert_eq!(close.state, StepState::Blocked, "not complete yet");
    let tx = step(&plan, "safe_transaction:demo");
    assert_eq!(tx.after, ["finishing:demo", "close:demo"]);
    assert_eq!(tx.state, StepState::Blocked);
    assert_eq!(tx.reason_code, "review_must_be_replaced");
}

/// The close step's state is close_checkout's own condition: active only
/// when the review is complete, blocked while it still needs finishing,
/// unknown when that read failed. A review that never ran (the draft
/// changed after Prepare) is blocked with the same code and no close step.
#[test]
fn newer_edits_wait_for_the_finished_review_to_close() {
    for (completion, state) in [
        (Fact::Known(true), StepState::Active),
        (Fact::Known(false), StepState::Blocked),
        (Fact::Unknown, StepState::Unknown),
    ] {
        let mut newer = facts(entry("demo", &["module_control"], false));
        newer.transaction = ran(completion);
        let plan = build(Fact::Known(vec![]), vec![newer], vec![], 1);
        let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["close:demo", "safe_transaction:demo"]);
        let close = step(&plan, "close:demo");
        assert_eq!(close.kind, StepKind::Local);
        assert_eq!(close.reason_code, "close_checkout");
        assert_eq!(close.state, state);
        assert_eq!(close.safe.as_deref(), Some("demo"));
        let tx = step(&plan, "safe_transaction:demo");
        assert_eq!(tx.after, ["close:demo"]);
        assert_eq!(tx.state, StepState::Blocked);
        assert_eq!(tx.reason_code, "review_must_be_replaced");
    }

    let mut edited = facts(entry("demo", &["module_control"], false));
    edited.transaction = TransactionFact::ReviewMustBeReplaced {
        earlier: Earlier::NotRun,
    };
    let plan = build(Fact::Known(vec![]), vec![edited], vec![], 1);
    assert_eq!(plan.steps.len(), 1);
    let tx = step(&plan, "safe_transaction:demo");
    assert!(tx.after.is_empty());
    assert_eq!(tx.state, StepState::Blocked);
    assert_eq!(tx.reason_code, "review_must_be_replaced");
}

/// A plan payment with no Safe transaction is prepare's payment-only path,
/// which an earlier review blocks the same way: the wait is `blocked`.
#[test]
fn a_payment_only_checkout_respects_an_earlier_review() {
    let mut c = facts(entry("base", &["subscription"], false));
    c.subscription = SubscriptionFact::Status(Status::Ready);
    c.root_needed = Fact::Known(false);
    c.transaction = ran(Fact::Known(true));
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["close:base", "activating:base"]);
    let wait = step(&plan, "activating:base");
    assert_eq!(wait.after, ["close:base"]);
    assert_eq!(wait.state, StepState::Blocked);
    assert_eq!(wait.reason_code, "review_must_be_replaced");
}

/// A draft `drafts::validate` refuses is what prepare refuses first: the
/// first step is `blocked` with that refusal's code (`draft_invalid` when
/// it has none), and a draft that couldn't be checked is `unknown`.
#[test]
fn a_refused_draft_blocks_its_first_step() {
    let mut c = facts(entry("demo", &["permission_root"], false));
    c.draft = DraftFact::Refused(DRAFT_INVALID.into());
    c.transaction = ran(Fact::Known(true));
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    let tx = step(&plan, "safe_transaction:demo");
    assert_eq!(tx.state, StepState::Blocked);
    assert_eq!(tx.reason_code, "draft_invalid", "the first refusal wins");
    assert_eq!(step(&plan, "finalize:demo").state, StepState::Pending);

    let mut c = facts(entry("demo", &["module_control"], false));
    c.draft = DraftFact::Unknown;
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(
        step(&plan, "safe_transaction:demo").state,
        StepState::Unknown
    );
}

/// Every `after` names an earlier step: the order is a valid run order.
#[test]
fn dependencies_point_backwards() {
    let mut a = facts(entry("a", &["permission_root", "subscription"], false));
    a.mandate = MandateGate::Required;
    a.subscription = SubscriptionFact::Status(Status::NeedsRoot);
    let b = facts(entry("b", &["module_control"], true));
    let mut c = facts(entry("b", &["permission_root"], false));
    c.transaction = ran(Fact::Known(false));
    let plan = build(
        Fact::Known(vec![mandate("gp", json!({}))]),
        vec![a, b, c],
        vec!["x".into()],
        4,
    );
    let mut seen = std::collections::BTreeSet::new();
    for s in &plan.steps {
        for dep in &s.after {
            assert!(seen.contains(dep), "{} depends on later {dep}", s.id);
        }
        assert!(seen.insert(s.id.clone()), "duplicate {}", s.id);
    }
}

fn step_ids(plan: &Value) -> Vec<String> {
    plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

/// The MCP tool and the console action give the same answer; with nothing pending the plan is empty.
#[cfg(feature = "write")]
#[tokio::test]
async fn get_change_plan_is_a_tool_and_a_console_action() {
    use super::super::console::{ConsoleAction, ConsoleOutcome, console_dispatch};
    use rmcp::handler::server::wrapper::Parameters;
    let t = tempfile::Builder::new()
        .prefix("change-plan-")
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let svc = crate::tools::tests::offline_service(t.path()).await;
    let res = svc
        .get_change_plan(Parameters(crate::tools::EmptyArgs {}))
        .await
        .unwrap();
    let tool: Value = serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(tool, json!({"steps": [], "pending_total": 0}));
    assert_eq!(
        ConsoleAction::from_name("get_change_plan"),
        Some(ConsoleAction::ChangePlan)
    );
    match console_dispatch(&svc, ConsoleAction::ChangePlan, json!({})).await {
        ConsoleOutcome::Ok(v) => assert_eq!(v, tool),
        other => panic!("{other:?}"),
    }
}

/// Through the real gates: a paid package with no rules drafted is the same `mandate_required`
/// that `get_checkout_draft` (and compose) report, so the Safe transaction waits on "set your
/// rules". Once the agent proposes rules, the plan drops the dependency: signature, then Safe
/// transaction, then the local finish.
#[cfg(feature = "write")]
#[tokio::test]
async fn the_plan_follows_the_draft_reads_mandate_gate() {
    use crate::tools::InstallPackageArgs;
    use rmcp::handler::server::wrapper::Parameters;
    let dir = tempfile::tempdir().unwrap();
    let svc =
        crate::tools::tests::package_tools::packages_service(&dir.path().canonicalize().unwrap())
            .await;
    svc.install_package(Parameters(InstallPackageArgs {
        machine: None,
        package_id: "dialectic/usd-yield".into(),
        api_key: Some("k-1".into()),
        accept_issues: Some(true),
        deep_audit: None,
        allow_older_version: None,
    }))
    .await
    .expect("install");
    let cfg = svc.settings().machines["demo"].clone();
    let scope =
        json!({"safe":"demo","expected_safe":cfg.safe,"expected_chain_id":1,"module":cfg.module});
    let text = |r: rmcp::model::CallToolResult| -> Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    };
    let draft = || async {
        text(
            svc.get_checkout_draft(Parameters(serde_json::from_value(scope.clone()).unwrap()))
                .await
                .unwrap(),
        )
    };
    let plan = || async {
        text(
            svc.get_change_plan(Parameters(crate::tools::EmptyArgs {}))
                .await
                .unwrap(),
        )
    };
    svc.update_checkout_draft(Parameters(
        serde_json::from_value(json!({"scope":scope,"expected_revision":0,"change":{"kind":"add","intent":{"kind":"permission_root","gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":["dialectic/usd-yield"]}}})).unwrap(),
    ))
    .await
    .unwrap();
    assert_eq!(draft().await["mandate_required"], true);
    let p = plan().await;
    assert_eq!(
        step_ids(&p),
        ["mandate_required", "safe_transaction:demo", "finalize:demo"],
        "{p:#}"
    );
    assert_eq!(p["steps"][0]["state"], "active");
    assert_eq!(p["steps"][1]["after"], json!(["mandate_required"]));
    assert_eq!(p["steps"][1]["state"], "pending");
    assert_eq!(p["steps"][1]["registration"], Value::Null);
    assert_eq!(p["steps"][2]["after"], json!(["safe_transaction:demo"]));
    assert_eq!(p["pending_total"], 1);

    let now = chrono::Utc::now().timestamp();
    {
        let ctx = svc.pipeline_snapshot();
        let store = ctx.indexer.lock().unwrap();
        store
            .insert_scoped_proposal(
                &crate::indexer::MandateProposal {
                    id: "gp_test".into(),
                    machine: "demo".into(),
                    mandate_toml: String::new(),
                    diff_json:
                        json!({"changes": [{"field": "caps.daily", "from": "10", "to": "20"}]})
                            .to_string(),
                    created_unix: now - 10,
                    expires_unix: now + 3600,
                    status: "pending".into(),
                },
                "agent_mcp",
                "{}",
            )
            .unwrap();
    }
    assert_eq!(draft().await["mandate_required"], false);
    let p = plan().await;
    assert_eq!(
        step_ids(&p),
        ["mandate:gp_test", "safe_transaction:demo", "finalize:demo"],
        "{p:#}"
    );
    assert_eq!(
        p["steps"][0]["items"],
        json!([{"source": "mandate", "item_id": "caps.daily", "label": "caps.daily",
                "before": "10", "after": "20"}])
    );
    assert_eq!(p["steps"][1]["after"], json!([]));
    assert_eq!(p["steps"][1]["state"], "active");
    assert_eq!(p["pending_total"], 2);
}

/// A done transaction carries no registration: it wasn't read.
#[test]
fn registration_is_null_when_not_read() {
    let mut c = facts(entry("demo", &["module_control"], false));
    c.transaction = TransactionFact::Prepared {
        execution: Execution::Confirmed,
        registration: None,
    };
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(wire(&plan)["steps"][0]["registration"], Value::Null);
    assert_eq!(wire(&plan)["steps"][0]["state"], "done");
}

/// Through the real Service: a staged permissions change whose saved gas top-up settings are
/// gone is refused by `drafts::validate`, so its Safe transaction is `blocked`
/// (`draft_invalid`), never `active`.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_draft_prepare_would_refuse_is_blocked() {
    use super::super::checkout_drafts::{self as drafts, Intent};
    use rmcp::handler::server::wrapper::Parameters;
    let t = tempfile::Builder::new()
        .prefix("change-plan-")
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let svc = crate::tools::tests::offline_service(t.path()).await;
    let ctx = svc.pipeline_snapshot();
    let cfg = ctx.settings.machines["demo"].clone();
    let gas = crate::gas_top_up::save_scoped(
        t.path(),
        &cfg.chain,
        crate::gas_top_up::defaults(&cfg.chain).unwrap(),
        Some(cfg.safe),
    )
    .unwrap();
    let scope = super::super::pending_changes::scope_of(&ctx, "demo").unwrap();
    drafts::add(
        &ctx,
        &scope,
        0,
        Intent::PermissionRoot {
            gas_top_up_revision: Some(gas.revision.clone()),
            erc20_allowlist_revision: None,
            package_ids: vec![],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        },
    )
    .unwrap();
    let plan = || async {
        let res = svc
            .get_change_plan(Parameters(crate::tools::EmptyArgs {}))
            .await
            .unwrap();
        serde_json::from_str::<Value>(&res.content[0].as_text().unwrap().text).unwrap()
    };
    let tx = |p: &Value| {
        p["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "safe_transaction:demo")
            .cloned()
            .unwrap_or_else(|| panic!("{p:#}"))
    };
    let before = plan().await;
    assert_eq!(tx(&before)["state"], "active", "{before:#}");
    assert_eq!(tx(&before)["reason_code"], "checkout_draft");
    // The saved settings go away: prepare would refuse the draft.
    std::fs::remove_dir_all(t.path().join("gas-top-up-drafts")).unwrap();
    assert!(drafts::validate(&ctx, &drafts::load(&ctx, &scope).unwrap()).is_err());
    let after = plan().await;
    assert_eq!(tx(&after)["state"], "blocked", "{after:#}");
    assert_eq!(tx(&after)["reason_code"], "draft_invalid");
}

/// Removals, as prepare refuses them: nothing to sign is `blocked`
/// (`removal_needs_no_signature`) beside a local Remove step; a typed
/// removal refusal blocks; a failed read is `unknown`.
#[test]
fn a_removal_prepare_refuses_is_blocked() {
    let mut c = facts(entry("demo", &["permission_root"], false));
    c.removal = RemovalFact::NoOp;
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        ["remove:demo", "safe_transaction:demo", "finalize:demo"]
    );
    let remove = step(&plan, "remove:demo");
    assert_eq!(remove.kind, StepKind::Local);
    assert_eq!(remove.reason_code, "remove_package");
    assert_eq!(remove.state, StepState::Active);
    let tx = step(&plan, "safe_transaction:demo");
    assert_eq!(tx.state, StepState::Blocked);
    assert_eq!(tx.reason_code, "removal_needs_no_signature");

    let mut c = facts(entry("demo", &["permission_root"], false));
    c.removal = RemovalFact::Refused("removal_needs_root_record".into());
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert!(plan.steps.iter().all(|s| s.id != "remove:demo"));
    let tx = step(&plan, "safe_transaction:demo");
    assert_eq!(tx.state, StepState::Blocked);
    assert_eq!(tx.reason_code, "removal_needs_root_record");

    let mut c = facts(entry("demo", &["permission_root"], false));
    c.removal = RemovalFact::Unknown;
    let plan = build(Fact::Known(vec![]), vec![c], vec![], 1);
    assert_eq!(
        step(&plan, "safe_transaction:demo").state,
        StepState::Unknown
    );
}
