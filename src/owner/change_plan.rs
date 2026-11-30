//! `get_change_plan`: the ordered steps the Changes tray renders.
//!
//! The page never works out the order itself. Every fact here is the answer of the gate that
//! decides it, gathered by `Service::change_plan_read`: the pending changes, the mandate gate,
//! the permissions-root predicate `prepare_checkout` uses, the plan payment, the draft check
//! (`drafts::validate`), and the prepared review (`existing_checkout`, `checkout_state`,
//! `close_checkout`'s `completion_confirmed`).
//!
//! Step states are onboarding's `StageState` words. A read that failed is `unknown`, never
//! `done`, and only for the step that read it.

use serde::Serialize;
use serde_json::Value;

use super::onchain_pause::network_name;
use super::pending_changes::PendingCheckout;
use super::subscription_checkout::Status;
pub use crate::onboarding::StageState as StepState;

/// `existing_checkout`'s typed refusal code, the one constant for
/// `prepare_checkout`'s refusal and the plan's reason on a step an earlier
/// review is in the way of.
pub const REVIEW_MUST_BE_REPLACED: &str = "review_must_be_replaced";
/// The reason on a step whose draft `drafts::validate` refuses (its
/// refusals carry no code of their own).
pub const DRAFT_INVALID: &str = "draft_invalid";

/// A fact from a live read: known, or the read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact<T> {
    Known(T),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Signature,
    SafeTransaction,
    Wait,
    Local,
}

/// `get_checkout_proposal.registration`, the same three words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Registration {
    Registered,
    Absent,
    Unknown,
}

impl Registration {
    pub fn from_word(word: Option<&str>) -> Self {
        match word {
            Some("registered") => Self::Registered,
            Some("absent") => Self::Absent,
            _ => Self::Unknown,
        }
    }
}

/// `get_checkout_draft`'s mandate gate for one checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MandateGate {
    /// No package in it needs rules.
    NotNeeded,
    /// Rules are drafted (a pending proposal counts) or active.
    Satisfied,
    /// Compose would refuse with `mandate_required`.
    Required,
    /// The onboarding read failed. Compose lets it pass.
    Unknown,
}

/// `checkout_subscription_plan` for one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionFact {
    /// No plan payment in this checkout.
    None,
    Status(Status),
    /// A typed refusal (`package_update_required`, `permissions_update_required`).
    Refused(&'static str),
    Unknown,
}

/// What the chain says about the checkout's own Safe transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Execution {
    Confirmed,
    Pending,
    Unknown,
}

/// The current prepared review, per `existing_checkout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionFact {
    NotPrepared,
    Prepared {
        execution: Execution,
        /// Read only while it waits for your wallets; null otherwise.
        registration: Option<Registration>,
    },
    /// `existing_checkout` refuses (`review_must_be_replaced`): an earlier
    /// review must be completed or replaced first.
    ReviewMustBeReplaced {
        earlier: Earlier,
    },
    Unknown,
}

/// The earlier review in the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Earlier {
    /// It never ran (the draft changed after Prepare): replace it.
    NotRun,
    /// It ran: finished, then closed. `completion` is `close_checkout`'s own
    /// condition (`completion_confirmed`).
    Ran { completion: Fact<bool> },
}

/// The package-removal checks, as `prepare_checkout` runs them: `check_package_removals`
/// (with `root_removal_set`), then the no-op predicate `removal_is_no_op`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalFact {
    /// Nothing refuses (or nothing is removed).
    Clear,
    /// The removal takes nothing out of the root and changes nothing else
    /// (`removal_needs_no_signature`): remove the package locally instead.
    NoOp,
    /// A typed refusal, for example `removal_needs_root_record`.
    Refused(String),
    /// A read the check needs failed.
    Unknown,
}

/// `removal_needs_no_signature`, prepare's code for [`RemovalFact::NoOp`].
pub const REMOVAL_NEEDS_NO_SIGNATURE: &str = "removal_needs_no_signature";

/// `drafts::validate`, the check `prepare_checkout` runs first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftFact {
    Valid,
    /// Its refusal's code (`draft_invalid` when it has none).
    Refused(String),
    Unknown,
}

/// One pending checkout entry with its gates' answers.
#[derive(Debug, Clone)]
pub struct CheckoutFacts {
    pub checkout: PendingCheckout,
    pub draft: DraftFact,
    pub removal: RemovalFact,
    pub mandate: MandateGate,
    pub subscription: SubscriptionFact,
    /// The curator refused this plan payment's collection before anything was pulled, and
    /// the refusal still stands (its code).
    pub collect_refused: Option<String>,
    /// `prepare_checkout`'s root predicate; unknown when it hangs on a
    /// subscription read that failed.
    pub root_needed: Fact<bool>,
    pub transaction: TransactionFact,
}

/// One unsigned agent-rules proposal and its stored diff record.
#[derive(Debug, Clone)]
pub struct MandateFacts {
    pub proposal_id: String,
    /// The stored review record (`diff_json`), whose `changes` are the rows.
    pub changes: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangePlanItem {
    /// `mandate` | `checkout`.
    pub source: &'static str,
    pub item_id: Option<String>,
    pub label: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangePlanStep {
    pub id: String,
    pub kind: StepKind,
    pub network: Option<String>,
    pub safe: Option<String>,
    pub title: String,
    pub items: Vec<ChangePlanItem>,
    /// Step ids that must finish first; always earlier in `steps`.
    pub after: Vec<String>,
    pub reason_code: String,
    pub state: StepState,
    /// `safe_transaction` only; null until a review is prepared.
    pub registration: Option<Registration>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangePlan {
    pub steps: Vec<ChangePlanStep>,
    /// The pending-changes total this plan was built from.
    pub pending_total: usize,
}

fn step(id: String, kind: StepKind, title: String, reason: &str) -> ChangePlanStep {
    ChangePlanStep {
        id,
        kind,
        network: None,
        safe: None,
        title,
        items: Vec::new(),
        after: Vec::new(),
        reason_code: reason.into(),
        state: StepState::Active,
        registration: None,
    }
}

/// The stored diff rows, as items. `<none>` is the store's word for "not set".
fn mandate_items(record: &Value) -> Vec<ChangePlanItem> {
    let word = |v: &Value| v.as_str().filter(|s| *s != "<none>").map(str::to_string);
    record["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let field = c["field"].as_str()?.to_string();
            Some(ChangePlanItem {
                source: "mandate",
                item_id: Some(field.clone()),
                label: field,
                before: word(&c["from"]),
                after: word(&c["to"]),
            })
        })
        .collect()
}

fn checkout_items(c: &PendingCheckout) -> Vec<ChangePlanItem> {
    c.items
        .iter()
        .map(|i| ChangePlanItem {
            source: "checkout",
            item_id: Some(i.item_id.clone()),
            label: i.kind.to_string(),
            before: None,
            after: None,
        })
        .collect()
}

/// The state of a step that follows `prior` (its `after` steps).
fn following(prior: &[&ChangePlanStep]) -> StepState {
    if prior.iter().any(|p| p.state == StepState::Unknown) {
        StepState::Unknown
    } else if prior.iter().all(|p| p.state == StepState::Done) {
        StepState::Active
    } else {
        StepState::Pending
    }
}

/// The ordered plan. Signatures for the agent's rules first, then each Safe's steps in
/// pending-changes order, then the Safes whose records couldn't be read.
pub fn build(
    mandate: Fact<Vec<MandateFacts>>,
    checkouts: Vec<CheckoutFacts>,
    unreadable_safes: Vec<String>,
    pending_total: usize,
) -> ChangePlan {
    let mut steps: Vec<ChangePlanStep> = Vec::new();
    match mandate {
        Fact::Known(proposals) => {
            for p in proposals {
                let mut s = step(
                    format!("mandate:{}", p.proposal_id),
                    StepKind::Signature,
                    "Sign your agent's new rules".into(),
                    "mandate_proposal",
                );
                s.items = mandate_items(&p.changes);
                steps.push(s);
            }
        }
        Fact::Unknown => {
            let mut s = step(
                "mandate".into(),
                StepKind::Signature,
                "Check your agent's rules".into(),
                "mandate_proposal",
            );
            s.state = StepState::Unknown;
            steps.push(s);
        }
    }
    // One shared "rules first" step: the agent's rules are one document.
    let gates: Vec<MandateGate> = checkouts.iter().map(|c| c.mandate).collect();
    if gates.contains(&MandateGate::Required) || gates.contains(&MandateGate::Unknown) {
        let mut s = step(
            "mandate_required".into(),
            StepKind::Signature,
            "Set your agent's rules first".into(),
            "mandate_required",
        );
        if !gates.contains(&MandateGate::Required) {
            s.state = StepState::Unknown;
        }
        steps.push(s);
    }

    for c in checkouts {
        let safe = c.checkout.safe.clone();
        let network = c.checkout.network.clone();
        let place = network_name(&network);
        let push = |mut s: ChangePlanStep, steps: &mut Vec<ChangePlanStep>| {
            s.safe = Some(safe.clone());
            s.network = Some(network.clone());
            steps.push(s);
        };
        if c.checkout.executed {
            // Ran; Orbit finishes it locally.
            let mut s = step(
                format!("finishing:{safe}"),
                StepKind::Local,
                format!("Finishing your changes on {place}"),
                "finalize_checkout",
            );
            s.items = checkout_items(&c.checkout);
            push(s, &mut steps);
            continue;
        }
        let has = |kind: &str| c.checkout.items.iter().any(|i| i.kind == kind);
        let has_subscription = has("subscription");
        let has_module = has("module_control");
        let earlier = match c.transaction {
            TransactionFact::ReviewMustBeReplaced { earlier } => Some(earlier),
            _ => None,
        };
        // prepare_checkout's own order: the draft check, the plan payment,
        // then an earlier review in the way. The first refusal is the one
        // the owner meets, so it is the reason on the first step.
        let block: Option<String> = match (&c.draft, &c.subscription, &c.removal) {
            (DraftFact::Refused(code), _, _) => Some(code.clone()),
            (_, SubscriptionFact::Refused(code), _) => Some(code.to_string()),
            (_, _, RemovalFact::Refused(code)) => Some(code.clone()),
            (_, _, RemovalFact::NoOp) => Some(REMOVAL_NEEDS_NO_SIGNATURE.to_string()),
            _ => earlier.map(|_| REVIEW_MUST_BE_REPLACED.to_string()),
        };
        let draft_unknown = c.draft == DraftFact::Unknown || c.removal == RemovalFact::Unknown;
        // Nothing to sign: the tray offers removing the package from Orbit
        // now (`remove_package`, local).
        if block.as_deref() == Some(REMOVAL_NEEDS_NO_SIGNATURE) {
            push(
                step(
                    format!("remove:{safe}"),
                    StepKind::Local,
                    "Remove the package from Orbit".into(),
                    "remove_package",
                ),
                &mut steps,
            );
        }
        // An earlier review that ran is finished, then
        // closed (`close_checkout`) before prepare takes the newer edits.
        let mut gate_after: Vec<String> = Vec::new();
        if let Some(earlier) = earlier {
            let finishing = format!("finishing:{safe}");
            let has_finishing = steps.iter().any(|p| p.id == finishing);
            if has_finishing {
                gate_after.push(finishing.clone());
            }
            if let Earlier::Ran { completion } = earlier {
                let mut close = step(
                    format!("close:{safe}"),
                    StepKind::Local,
                    format!("Closing your finished changes on {place}"),
                    "close_checkout",
                );
                if has_finishing {
                    close.after.push(finishing);
                }
                close.state = match completion {
                    Fact::Known(true) => StepState::Active,
                    Fact::Known(false) => StepState::Blocked,
                    Fact::Unknown => StepState::Unknown,
                };
                gate_after.push(close.id.clone());
                push(close, &mut steps);
            }
        }
        // prepare_checkout: a root or a module change is one Safe
        // transaction; a plan payment alone (instruction already on the
        // Safe) has none.
        let transaction: Fact<bool> = match c.root_needed {
            Fact::Known(root) => Fact::Known(root || has_module),
            Fact::Unknown if has_module => Fact::Known(true),
            Fact::Unknown => Fact::Unknown,
        };
        let mut items = Some(checkout_items(&c.checkout));
        let mut last: Option<String> = None;

        if transaction != Fact::Known(false) {
            let only_payment = has_subscription && !has_module && !has("permission_root");
            let reason = match (&block, &c.subscription) {
                (Some(code), _) => code.as_str(),
                (_, SubscriptionFact::Status(Status::NeedsRoot)) if only_payment => {
                    "subscription_needs_root"
                }
                _ => "checkout_draft",
            };
            let mut s = step(
                format!("safe_transaction:{safe}"),
                StepKind::SafeTransaction,
                format!("Approve your changes on {place}"),
                reason,
            );
            s.items = items.take().unwrap_or_default();
            if c.mandate == MandateGate::Required {
                s.after.push("mandate_required".into());
            }
            s.after.extend(gate_after.iter().cloned());
            let prior: Vec<&ChangePlanStep> =
                steps.iter().filter(|p| s.after.contains(&p.id)).collect();
            s.state = match (transaction, c.transaction) {
                _ if block.is_some() => StepState::Blocked,
                _ if draft_unknown => StepState::Unknown,
                (Fact::Unknown, _) | (_, TransactionFact::Unknown) => StepState::Unknown,
                (
                    _,
                    TransactionFact::Prepared {
                        execution,
                        registration,
                    },
                ) => {
                    s.registration = registration;
                    match execution {
                        Execution::Confirmed => StepState::Done,
                        Execution::Pending => StepState::Active,
                        Execution::Unknown => StepState::Unknown,
                    }
                }
                _ => following(&prior),
            };
            last = Some(s.id.clone());
            let tx_state = s.state;
            push(s, &mut steps);

            // finalize_checkout: local root activation (and a plan payment's second step).
            if c.root_needed != Fact::Known(false) || has_subscription {
                let mut f = step(
                    format!("finalize:{safe}"),
                    StepKind::Local,
                    format!("Finishing your changes on {place}"),
                    "finalize_checkout",
                );
                f.after.push(last.clone().unwrap_or_default());
                f.state = match tx_state {
                    StepState::Done => StepState::Active,
                    StepState::Unknown => StepState::Unknown,
                    _ => StepState::Pending,
                };
                last = Some(f.id.clone());
                push(f, &mut steps);
            }
        }

        if has_subscription {
            let mut w = step(
                format!("activating:{safe}"),
                StepKind::Wait,
                "Activating your plan".into(),
                "plan_activating",
            );
            w.items = items.take().unwrap_or_default();
            // With no Safe transaction, the wait is the step prepare's
            // payment-only path stands for: it carries the gates' refusals.
            let first = last.is_none();
            match &last {
                Some(id) => w.after.push(id.clone()),
                None => w.after.extend(gate_after.iter().cloned()),
            }
            let prior: Vec<&ChangePlanStep> =
                steps.iter().filter(|p| w.after.contains(&p.id)).collect();
            w.state = match &c.subscription {
                _ if first && block.is_some() => {
                    w.reason_code = block.clone().unwrap_or_default();
                    StepState::Blocked
                }
                SubscriptionFact::Status(Status::AlreadyActive) => StepState::Done,
                // Nothing is being collected, so the wait is over until a new attempt.
                _ if c.collect_refused.is_some() => {
                    w.reason_code = c.collect_refused.clone().unwrap_or_default();
                    w.title = "Your plan wasn't bought".into();
                    StepState::Blocked
                }
                _ if first && draft_unknown => StepState::Unknown,
                SubscriptionFact::Refused(_) => StepState::Pending,
                SubscriptionFact::Unknown => StepState::Unknown,
                SubscriptionFact::Status(Status::AlreadyApproved | Status::ReconcileRequired) => {
                    StepState::Active
                }
                SubscriptionFact::Status(Status::Ready) => following(&prior),
                _ => match following(&prior) {
                    StepState::Unknown => StepState::Unknown,
                    _ => StepState::Pending,
                },
            };
            push(w, &mut steps);
        }
    }

    for safe in unreadable_safes {
        let mut s = step(
            format!("safe_transaction:{safe}"),
            StepKind::SafeTransaction,
            "Check your changes".into(),
            "checkout_draft",
        );
        s.safe = Some(safe);
        s.state = StepState::Unknown;
        steps.push(s);
    }
    ChangePlan {
        steps,
        pending_total,
    }
}

#[cfg(test)]
#[path = "change_plan_tests.rs"]
mod tests;
