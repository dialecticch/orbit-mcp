//! What is waiting for the owner, from local records only.
//!
//! - Each Safe's checkout draft (Pending changes) and its latest prepared
//!   review, with the local proposal attempt record when the page or the
//!   agent sent it to the Safe app.
//! - The unsigned agent-rules proposals in the indexer.
//!
//! Nothing here reads the chain or the Safe app: execution and approvals come
//! from `get_checkout_status`. A draft that can't be read is never
//! dropped silently: its Safe is listed under `unreadable_safes`.

use serde::Serialize;
use serde_json::{Value, json};

use super::activity_feed::Entry;
use super::checkout_drafts::{self as drafts, Intent, Scope};
use super::checkout_review::{self as review, Frozen};
use super::needs_you::NeedItem;
use super::onchain_pause::network_name;
use crate::pipeline::PipelineCtx;

/// One unsigned agent-rules proposal.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PendingMandateProposal {
    pub proposal_id: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    /// As the store records it: `agent_mcp` or `owner_console`. `null` for a
    /// proposal saved before Orbit recorded where it came from.
    pub origin: Option<String>,
    pub change_count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PendingCheckoutItem {
    pub item_id: String,
    /// `module_control` | `permission_root` | `subscription`.
    pub kind: &'static str,
}

/// One Safe's unfinished checkout.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PendingCheckout {
    /// The Safe's machine key (its name in Orbit), never an address.
    pub safe: String,
    pub network: String,
    pub chain_id: u64,
    pub revision: u64,
    pub digest: String,
    pub items: Vec<PendingCheckoutItem>,
    /// The latest prepared review; `null` when none is prepared.
    pub review_id: Option<String>,
    /// The prepared review's Safe transaction hash; `null` without a review.
    pub safe_tx_hash: Option<String>,
    /// The local attempt record: `submitted` | `refused` | `unknown`, or
    /// `not_submitted` when there is none; `null` when no review is prepared.
    pub proposal_status: Option<&'static str>,
    /// The prepared review's Safe transaction ran and only
    /// local finishing remains (the tray's "Finishing"). Such an entry is not
    /// counted in `total`, Needs you or Activity's waiting entries.
    pub executed: bool,
    /// When the prepared review was made (unix seconds); `null` without one.
    #[serde(skip)]
    pub prepared_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PendingChanges {
    pub mandate: Vec<PendingMandateProposal>,
    pub checkouts: Vec<PendingCheckout>,
    /// `mandate.len()` plus every not-yet-run checkout's item count: the badge.
    pub total: usize,
    /// Safes whose Pending changes couldn't be read just now (fail closed:
    /// the badge may be short by these, and the page says so).
    pub unreadable_safes: Vec<String>,
}

fn kind(intent: &Intent) -> &'static str {
    match intent {
        Intent::ModuleControl { .. } => "module_control",
        Intent::PermissionRoot { .. } => "permission_root",
        Intent::Subscription { .. } => "subscription",
    }
}

/// The exact checkout scope of a configured Safe.
pub fn scope_of(ctx: &PipelineCtx, machine: &str) -> Option<Scope> {
    let cfg = ctx.settings.machines.get(machine)?;
    Some(Scope {
        safe: machine.to_string(),
        expected_safe: cfg.safe,
        expected_chain_id: crate::chain::chain_id_for(&cfg.chain)?,
        module: cfg.module,
    })
}

/// Where the "this prepared review ran" marks live, per physical Safe.
fn executed_dir(state: &std::path::Path, scope: &Scope) -> std::path::PathBuf {
    let key = alloy::primitives::keccak256(
        format!("{}:{:#x}", scope.expected_chain_id, scope.expected_safe).as_bytes(),
    );
    state.join("checkout-executed").join(format!("{key:x}"))
}

/// How far a prepared review got, from Orbit's local marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMark {
    /// Not seen to run.
    None,
    /// Its exact Safe transaction ran (seen confirmed, or finalize passed
    /// its gate); local finishing may remain.
    Ran,
    /// Finished: finalize saw the whole checkout complete.
    Done,
}

fn write_mark(state: &std::path::Path, scope: &Scope, name: String) -> Result<(), String> {
    let dir = executed_dir(state, scope);
    // The checkout state's own symlink-checked directory rule.
    super::checkout_drafts::checked_dir(state, &dir, true)?;
    let path = dir.join(name);
    if mark_present(&path) {
        return Ok(());
    }
    crate::watchdog_config::save(&path, b"")
}

/// A regular file, never followed through a symlink.
fn mark_present(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}

/// Record that a prepared review's exact Safe
/// transaction ran (seen confirmed on chain, or finalize passed its gate).
/// From then on it is not "waiting".
pub fn mark_executed(
    state: &std::path::Path,
    scope: &Scope,
    review_id: alloy::primitives::B256,
) -> Result<(), String> {
    write_mark(state, scope, format!("{review_id:x}"))
}

/// Record that finalize saw the checkout complete
/// (`completion_confirmed`), so it no longer shows as finishing.
pub fn mark_done(
    state: &std::path::Path,
    scope: &Scope,
    review_id: alloy::primitives::B256,
) -> Result<(), String> {
    mark_executed(state, scope, review_id)?;
    write_mark(state, scope, format!("{review_id:x}.done"))
}

/// Orbit's own finish of an executed change was refused by
/// finalize's check (the reviewed state no longer holds); it is not retried.
pub fn mark_finish_refused(
    state: &std::path::Path,
    scope: &Scope,
    review_id: alloy::primitives::B256,
) -> Result<(), String> {
    write_mark(state, scope, format!("{review_id:x}.refused"))
}

/// See [`mark_finish_refused`].
pub fn finish_refused(
    state: &std::path::Path,
    scope: &Scope,
    review_id: alloy::primitives::B256,
) -> bool {
    mark_present(&executed_dir(state, scope).join(format!("{review_id:x}.refused")))
}

/// A checkout whose run is seen but not yet settled by the chain's
/// own safe block. Orbit's background check reads it again until it is
/// marked (see `Service::settle_checkouts_once`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Settling {
    /// The block the evidence is at: the execution's own block, or, for an
    /// outcome finalize saw live without a matching execution, the
    /// head read after that check.
    pub block: u64,
    /// The evidence is the live outcome, not an execution event.
    pub live_outcome: bool,
    /// Finalize already passed its gate, so it is run again once marked
    /// (a root or a subscription's second step), with no owner action.
    pub finalize_due: bool,
}

fn settling_path(
    state: &std::path::Path,
    scope: &Scope,
    id: alloy::primitives::B256,
) -> std::path::PathBuf {
    executed_dir(state, scope).join(format!("{id:x}.settling"))
}

/// Record (or update) that a checkout is waiting for the network to
/// settle its run. A `finalize_due` already recorded is kept.
pub fn mark_settling(
    state: &std::path::Path,
    scope: &Scope,
    id: alloy::primitives::B256,
    mut settling: Settling,
) -> Result<(), String> {
    let dir = executed_dir(state, scope);
    super::checkout_drafts::checked_dir(state, &dir, true)?;
    if let Some(prior) = self::settling(state, scope, id) {
        settling.finalize_due |= prior.finalize_due;
        if prior == settling {
            return Ok(());
        }
    }
    let bytes =
        serde_json::to_vec(&settling).map_err(|_| "Settling record could not be written")?;
    crate::watchdog_config::save(&settling_path(state, scope, id), &bytes)
}

/// The settling record, when one is kept and readable.
pub fn settling(
    state: &std::path::Path,
    scope: &Scope,
    id: alloy::primitives::B256,
) -> Option<Settling> {
    let path = settling_path(state, scope, id);
    if !mark_present(&path) {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Drop the settling record (marked, or nothing left to finish).
pub fn clear_settling(state: &std::path::Path, scope: &Scope, id: alloy::primitives::B256) {
    let path = settling_path(state, scope, id);
    if mark_present(&path) {
        let _ = std::fs::remove_file(path);
    }
}

/// The reviews of this Safe waiting for the network to settle.
pub fn settling_ids(state: &std::path::Path, scope: &Scope) -> Vec<alloy::primitives::B256> {
    let Ok(entries) = std::fs::read_dir(executed_dir(state, scope)) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let hex = name.strip_suffix(".settling")?;
            format!("0x{hex}").parse().ok()
        })
        .collect()
}

/// A root change Orbit finished by itself, whose
/// packages' activation steps the background finish did not start (they can
/// send, so only an explicit finalize starts them).
pub fn mark_activation_owed(
    state: &std::path::Path,
    scope: &Scope,
    id: alloy::primitives::B256,
) -> Result<(), String> {
    write_mark(state, scope, format!("{id:x}.activation"))
}

/// See [`mark_activation_owed`].
pub fn clear_activation_owed(state: &std::path::Path, scope: &Scope, id: alloy::primitives::B256) {
    let path = executed_dir(state, scope).join(format!("{id:x}.activation"));
    if mark_present(&path) {
        let _ = std::fs::remove_file(path);
    }
}

/// The changes of this Safe that owe activation.
pub fn activation_owed_ids(state: &std::path::Path, scope: &Scope) -> Vec<alloy::primitives::B256> {
    let Ok(entries) = std::fs::read_dir(executed_dir(state, scope)) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let hex = name.strip_suffix(".activation")?;
            format!("0x{hex}").parse().ok()
        })
        .collect()
}

pub fn run_mark(
    state: &std::path::Path,
    scope: &Scope,
    review_id: alloy::primitives::B256,
) -> RunMark {
    let dir = executed_dir(state, scope);
    if mark_present(&dir.join(format!("{review_id:x}.done"))) {
        RunMark::Done
    } else if mark_present(&dir.join(format!("{review_id:x}"))) {
        RunMark::Ran
    } else {
        RunMark::None
    }
}

/// Every configured Safe's unfinished checkout (a draft with items), with
/// the latest prepared review. `attempt` reads the local proposal attempt
/// record of a prepared review. Returns the checkouts and the Safes whose
/// records couldn't be read.
///
/// A review that ran is not waiting. When it still has local finishing (a
/// permissions root or a plan payment) and finalize hasn't seen it complete,
/// it stays as its own entry with `executed: true` (the tray's "Finishing"),
/// left out of `total`, Needs you and Activity's waiting entries. Newer
/// edits beside it are a separate entry for the same Safe.
pub fn checkouts(
    ctx: &PipelineCtx,
    attempt: impl Fn(&Frozen) -> &'static str,
) -> (Vec<PendingCheckout>, Vec<String>) {
    let mut out = Vec::new();
    let mut unreadable = Vec::new();
    let state = ctx.settings.state_dir();
    for (machine, cfg) in &ctx.settings.machines {
        let Some(scope) = scope_of(ctx, machine) else {
            continue;
        };
        if cfg.safe.is_zero() || cfg.module.is_zero() {
            continue;
        }
        let draft = match drafts::load(ctx, &scope) {
            Ok(d) => d,
            Err(_) => {
                unreadable.push(machine.clone());
                continue;
            }
        };
        if draft.items.is_empty() {
            continue;
        }
        let latest = match review::latest(ctx, &scope) {
            Ok(f) => f,
            Err(_) => {
                unreadable.push(machine.clone());
                continue;
            }
        };
        let entry =
            |items: &[drafts::Item], review: Option<&Frozen>, executed: bool| PendingCheckout {
                safe: machine.clone(),
                network: crate::kit_chain::canonicalize(&cfg.chain),
                chain_id: scope.expected_chain_id,
                revision: draft.revision,
                digest: draft.digest.clone(),
                items: items
                    .iter()
                    .map(|i| PendingCheckoutItem {
                        item_id: i.id.clone(),
                        kind: kind(&i.intent),
                    })
                    .collect(),
                review_id: review.map(|f| format!("{:#x}", f.id)),
                safe_tx_hash: review.map(|f| format!("{:#x}", f.safe_tx_hash)),
                proposal_status: review.map(&attempt),
                executed,
                prepared_at: review.map(|f| f.created_at),
            };
        let mut items = draft.items.clone();
        let mut current = latest.as_ref();
        if let Some(f) = latest.as_ref() {
            let mark = run_mark(&state, &scope, f.id);
            if mark != RunMark::None {
                let (ran, newer): (Vec<_>, Vec<_>) =
                    items.into_iter().partition(|i| f.draft.items.contains(i));
                let finishing = f.root.is_some()
                    || f.draft
                        .items
                        .iter()
                        .any(|i| matches!(i.intent, Intent::Subscription { .. }));
                if mark == RunMark::Ran && finishing && !ran.is_empty() {
                    out.push(entry(&ran, Some(f), true));
                }
                items = newer;
                current = None;
            }
        }
        if !items.is_empty() {
            out.push(entry(&items, current, false));
        }
    }
    (out, unreadable)
}

/// Every unsigned agent-rules proposal, oldest first, once each.
pub fn mandate(ctx: &PipelineCtx, now: i64) -> crate::error::Result<Vec<PendingMandateProposal>> {
    Ok(mandate_records(ctx, now)?
        .into_iter()
        .map(|(p, _)| p)
        .collect())
}

/// [`mandate`] with each proposal's stored review record
/// (`diff_json`), from the same single read of the store.
pub fn mandate_records(
    ctx: &PipelineCtx,
    now: i64,
) -> crate::error::Result<Vec<(PendingMandateProposal, Value)>> {
    let store = ctx
        .indexer
        .lock()
        .map_err(|_| crate::error::Error::Internal(eyre::eyre!("indexer lock poisoned")))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for p in store.list_proposals(now)? {
        if !seen.insert(p.id.clone()) {
            continue;
        }
        let origin = store.proposal_metadata(&p.id).ok().flatten().map(|m| m.0);
        let record = serde_json::from_str::<Value>(&p.diff_json).unwrap_or(Value::Null);
        let change_count = record
            .get("changes")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        out.push((
            PendingMandateProposal {
                proposal_id: p.id,
                created_unix: p.created_unix,
                expires_unix: p.expires_unix,
                origin,
                change_count,
            },
            record,
        ));
    }
    Ok(out)
}

/// The badge: the proposals plus every not-yet-run checkout's items.
/// `pending_total` is the same count.
pub fn total(mandate: usize, checkouts: &[PendingCheckout]) -> usize {
    mandate
        + checkouts
            .iter()
            .filter(|c| !c.executed)
            .map(|c| c.items.len())
            .sum::<usize>()
}

/// The whole answer.
pub fn read(
    ctx: &PipelineCtx,
    now: i64,
    attempt: impl Fn(&Frozen) -> &'static str,
) -> crate::error::Result<PendingChanges> {
    let mandate = mandate(ctx, now)?;
    let (checkouts, unreadable_safes) = checkouts(ctx, attempt);
    let total = total(mandate.len(), &checkouts);
    Ok(PendingChanges {
        mandate,
        checkouts,
        total,
        unreadable_safes,
    })
}

/// One Needs-you notice per Safe with an unfinished checkout.
pub fn needs_item(c: &PendingCheckout, now: i64) -> NeedItem {
    let n = c.items.len();
    let mut technical = json!({"revision": c.revision, "item_count": n});
    if let Some(id) = &c.review_id {
        technical["review_id"] = json!(id);
    }
    NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("checkout_pending:{}", c.safe),
        kind: "notice",
        title: "Finish approving your changes".into(),
        detail: Some(format!(
            "{} waiting on {}. Nothing changes until your approval keys approve {}.",
            if n == 1 {
                "1 change is".to_string()
            } else {
                format!("{n} changes are")
            },
            network_name(&c.network),
            if n == 1 { "it" } else { "them" },
        )),
        network: Some(c.network.clone()),
        since: c.prepared_at.unwrap_or(now),
        review: None,
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: Some("changes"),
        open_safe: Some(c.safe.clone()),
        technical,
    }
}

/// The notice of a plan payment that waits only for the agent (#378): the owner has nothing
/// left to approve, and nothing moves until the agent is told.
pub const PLAN_WAITS_TITLE: &str = "Your plan isn’t active yet";
pub const PLAN_WAITS_DETAIL: &str =
    "Your agent still has to make the payment. Tell your agent: “Finish my plan payment.”";

/// Whether an entry waits only for the agent to pay the plan: every owner step in it is done
/// (it ran, or it holds nothing but the payment) and the agent can make that payment now.
fn plan_waits_for_agent(ctx: &PipelineCtx, c: &PendingCheckout) -> bool {
    if !c.items.iter().any(|i| i.kind == "subscription")
        || !(c.executed || c.items.iter().all(|i| i.kind == "subscription"))
    {
        return false;
    }
    let Some(draft) = scope_of(ctx, &c.safe).and_then(|s| drafts::load(ctx, &s).ok()) else {
        return false;
    };
    draft.items.iter().any(|i| {
        c.items.iter().any(|e| e.item_id == i.id)
            && matches!(&i.intent, Intent::Subscription { tier, payment }
                if super::subscription_checkout::waits_for_agent(ctx, payment, tier))
    })
}

/// Needs-you notices for every unfinished checkout, and for a plan payment that waits for the
/// agent, also after the owner's own approval ran. Local files only, so the attempt record is
/// not read here.
pub fn needs_items(ctx: &PipelineCtx, now: i64) -> Vec<NeedItem> {
    checkouts(ctx, |_| "unknown")
        .0
        .iter()
        .filter_map(|c| {
            let plan = plan_waits_for_agent(ctx, c);
            if c.executed && !plan {
                return None;
            }
            let mut item = needs_item(c, now);
            if plan {
                item.title = PLAN_WAITS_TITLE.into();
                item.detail = Some(PLAN_WAITS_DETAIL.into());
            }
            Some(item)
        })
        .collect()
}

/// A `waiting` Activity entry for a checkout sent to the Safe app and
/// not finished. Id `checkout:<review_id>`.
pub fn waiting_entry(c: &PendingCheckout) -> Option<Entry> {
    if c.executed {
        return None;
    }
    let review_id = c.review_id.clone()?;
    let status = c.proposal_status.filter(|s| *s != "not_submitted")?;
    let line = match status {
        "submitted" => "Waiting for your approval keys in the Safe app",
        "refused" => "Waiting for you · the Safe app didn’t take it, so prepare it again",
        _ => "Waiting for you · Orbit is checking whether the Safe app has it",
    };
    Some(Entry {
        id: format!("checkout:{review_id}"),
        time: c.prepared_at.unwrap_or_default(),
        category: "waiting",
        kind: "wallet_change",
        title: format!("Approve your changes on {}", network_name(&c.network)),
        line: line.into(),
        network: Some(c.network.clone()),
        review_id: Some(review_id),
        dismiss_id: None,
        technical: json!({
            "safe": c.safe,
            "safe_tx_hash": c.safe_tx_hash,
            "proposal_status": status,
        }),
    })
}

#[cfg(test)]
#[path = "pending_changes_tests.rs"]
mod tests;
