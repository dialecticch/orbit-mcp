//! A network whose gas the person sends to the agent's wallet themselves: Orbit
//! sends none there meanwhile.
//!
//! One small file per network and wallet beside the spending plan, and not in it,
//! so it also holds without a plan, across a new one, and for an Orbit version
//! that can't read it. A file that can't be read holds.
//!
//! It is set and checked under both send locks ([`super::settle_guards`],
//! [`super::send`]). Only two things end it, never time alone: the wallet has
//! what setup needs, or the owner approves exactly the plan that hands the
//! payment back to Orbit. A transfer prepared before it was set stays dead
//! afterwards. The protection wallet's gas is never held.
use super::*;
use crate::onboard::funding_plan as fp;
use std::path::{Path, PathBuf};

const PREFIX: &str = "by-hand-";
/// A transfer prepared before the person chose to send the gas themselves.
pub(crate) const PREPARED_BEFORE: &str = "This transfer was prepared before the user chose to send the network fees themselves, so Orbit doesn't send it any more. If it was already sent, it can still arrive: check it with get_gas_send_status first. Prepare a new one only if gas is still needed.";
const NOT_SAVED: &str = "Orbit couldn't save that you send the network fees yourself. Nothing changed; try again in a moment.";

/// The refusal while the person sends the gas on `chain` themselves.
pub(crate) fn held_words(chain: &str) -> String {
    format!(
        "The user chose to send the network fees on {} to the agent's wallet themselves, so Orbit doesn't send any there. They can hand it back to Orbit on the owner page.",
        crate::kit_chain::display_name(chain)
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    operator: Address,
    chain_id: u64,
    /// When the person chose it.
    since: i64,
    /// The plan it was chosen on, for the record.
    plan: Option<B256>,
    /// The plan that hands the payment back, once the owner approves it.
    handed_back: Option<B256>,
    /// When it ended. The file stays: earlier transfers are judged by it.
    lifted_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    None,
    /// Ended: nothing prepared up to `since`, or before `lifted_at`, is sent.
    Lifted {
        since: i64,
        lifted_at: i64,
    },
    Held {
        handed_back: Option<B256>,
    },
    /// The file can't be read. It holds.
    Damaged,
}

impl Hold {
    pub(crate) fn holds(self) -> bool {
        matches!(self, Self::Held { .. } | Self::Damaged)
    }
}

/// Why a hold ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lift {
    /// The agent's wallet there has what setup needs.
    Arrived,
    /// The owner approved the plan with this digest.
    Approved(B256),
}

fn path(state: &Path, chain: &str, operator: Address) -> PathBuf {
    state
        .join(fp::DIR)
        .join(format!("{PREFIX}{chain}-{operator:x}.json"))
}

/// The file as it stands: `Ok(None)` without one, `Err` when it can't be read or
/// isn't about this wallet and network.
fn load(state: &Path, chain: &str, operator: Address) -> std::result::Result<Option<Saved>, ()> {
    let bytes = match std::fs::read(path(state, chain, operator)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    serde_json::from_slice::<Saved>(&bytes)
        .ok()
        .filter(|s| s.operator == operator && crate::chain::chain_id_for(chain) == Some(s.chain_id))
        .map(Some)
        .ok_or(())
}

fn store(state: &Path, chain: &str, saved: &Saved) -> Result<()> {
    let to = path(state, chain, saved.operator);
    let bytes = serde_json::to_vec_pretty(saved).map_err(|_| NOT_SAVED)?;
    crate::perms::write_private(&to, &bytes).map_err(|_| NOT_SAVED)?;
    // The new name itself is on disk before anyone is told to pay.
    to.parent()
        .and_then(|dir| std::fs::File::open(dir).ok())
        .ok_or(NOT_SAVED)?
        .sync_all()
        .map_err(|_| NOT_SAVED.to_string())
}

pub(crate) fn read(state: &Path, chain: &str, operator: Address) -> Hold {
    match load(state, chain, operator) {
        Ok(None) => Hold::None,
        Ok(Some(s)) => match s.lifted_at {
            Some(lifted_at) => Hold::Lifted {
                since: s.since,
                lifted_at,
            },
            None => Hold::Held {
                handed_back: s.handed_back,
            },
        },
        Err(()) => Hold::Damaged,
    }
}

/// Where the agent's own wallet on `chain` stands.
pub(crate) fn current(ctx: &PipelineCtx, chain: &str) -> Hold {
    match ctx.operator.filter(|a| !a.is_zero()) {
        Some(operator) => read(&ctx.settings.state_dir(), chain, operator),
        None => Hold::None,
    }
}

/// Every network that is held now. Only [`Hold::Held`] says the person sends the gas: a
/// file that can't be read may be about a hold that ended, with a transfer under way.
pub(crate) fn networks(ctx: &PipelineCtx) -> Vec<(String, Hold)> {
    let Some(operator) = ctx.operator.filter(|a| !a.is_zero()) else {
        return vec![];
    };
    let state = ctx.settings.state_dir();
    let end = format!("-{operator:x}.json");
    let mut out: Vec<(String, Hold)> = std::fs::read_dir(state.join(fp::DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let chain = name.strip_prefix(PREFIX)?.strip_suffix(&end)?.to_owned();
            let hold = read(&state, &chain, operator);
            hold.holds().then_some((chain, hold))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The check before anything is signed or signed bytes go out again. The caller
/// holds both send locks. Matches on the wallet and the network, so a transfer to
/// the protection wallet there goes out as before.
pub(super) fn may_send(ctx: &PipelineCtx, p: &Plan) -> Result<()> {
    if ctx.operator != Some(p.recipient) {
        return Ok(());
    }
    match current(ctx, &p.to_chain) {
        Hold::None => Ok(()),
        Hold::Held { .. } | Hold::Damaged => Err(held_words(&p.to_chain)),
        Hold::Lifted { since, lifted_at } => {
            if p.issued_at <= since || p.issued_at < lifted_at {
                Err(PREPARED_BEFORE.into())
            } else {
                Ok(())
            }
        }
    }
}

/// Every sent transfer to `recipient` on `chain_id` that isn't settled, also one
/// Orbit no longer waits for.
fn unsettled(ctx: &PipelineCtx, chain_id: u64, recipient: Address) -> Result<Vec<B256>> {
    let mut out = vec![];
    for id in native::ids(&dir(ctx))? {
        let r = native::load::<Plan, Sent>(&dir(ctx), id)?;
        if r.sent.as_ref().is_some_and(|s| !s.resolved)
            && r.plan.to_chain_id == chain_id
            && r.plan.recipient == recipient
        {
            out.push(id);
        }
    }
    Ok(out)
}

/// An earlier transfer to the agent's wallet on `chain` that Relay called failed
/// can still arrive. From what was last read; asks nobody.
pub(crate) fn earlier_may_still_arrive(ctx: &PipelineCtx, chain: &str) -> bool {
    let (Some(operator), Some(id)) = (ctx.operator, crate::chain::chain_id_for(chain)) else {
        return false;
    };
    unsettled(ctx, id, operator)
        .unwrap_or_default()
        .into_iter()
        .any(|id| failed_since(ctx, id).is_some())
}

/// How ending the transfer to the agent's wallet on a network went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The hold is set: Orbit sends nothing there. The only answer after which the
    /// person may be asked to pay.
    Ended,
    /// Delivered, or landed and on its way.
    Sent,
    /// It can't be told yet. Nothing changed.
    Unknown,
}

/// What a signed transfer's own status says about sending the gas by hand.
/// "Failed" follows the wait every other caller uses.
fn judged(status: &Value) -> End {
    let landed = status["source_confirmed"].as_bool();
    if status["status"] == "not_on_chain" || landed == Some(false) {
        return End::Ended;
    }
    match (landed, status["delivery"].as_str()) {
        (_, Some("delivered")) => End::Sent,
        (Some(true), Some("refunded" | "failed_for_good")) => End::Ended,
        (Some(true), Some("failed")) if status["failed_wait_over"] == true => End::Ended,
        (Some(true), Some("pending")) => End::Sent,
        _ => End::Unknown,
    }
}

/// Set the hold, unless a transfer signed for that wallet isn't in `over` (the ones
/// read and found ended): those are returned instead and nothing is written. The
/// caller holds both send locks, so none is signed in between.
fn hold_unless_signed(
    ctx: &PipelineCtx,
    chain: &str,
    plan: Option<B256>,
    step: Option<B256>,
    over: &[B256],
) -> Result<Vec<B256>> {
    let operator = ctx.operator.ok_or("The agent's wallet isn't set up")?;
    let chain_id = crate::chain::chain_id_for(chain).ok_or("Unknown network")?;
    let mut open = unsettled(ctx, chain_id, operator)?;
    // The plan's own step also when its transfer is settled: it may have arrived.
    if let Some(id) = step.filter(|id| is_route(ctx, *id) && !open.contains(id))
        && was_signed(ctx, id)?
    {
        open.push(id);
    }
    open.retain(|id| !over.contains(id));
    if !open.is_empty() {
        return Ok(open);
    }
    let state = ctx.settings.state_dir();
    let _record = fp::record_lock(&state)?;
    store(
        &state,
        chain,
        &Saved {
            operator,
            chain_id,
            since: now(),
            plan,
            handed_back: None,
            lifted_at: None,
        },
    )?;
    audit(ctx, "hold_gas_transfer", chain, json!({"plan": plan}));
    Ok(vec![])
}

/// End Orbit's own transfer of gas to the agent's wallet on `chain`, so the person
/// can send it. A signed one is only read, never sent again; after each read the
/// locks are taken anew and everything signed since is read as well.
pub(crate) async fn end(
    ctx: &PipelineCtx,
    routes: Option<&RelayRoutes>,
    chain: &str,
    plan: Option<B256>,
    step: Option<B256>,
) -> Result<End> {
    let mut over = vec![];
    for _ in 0..3 {
        let Some(guards) = settle_guards(ctx).await else {
            return Ok(End::Unknown);
        };
        let open = {
            let (ctx, chain, over) = (ctx.clone(), chain.to_owned(), over.clone());
            tokio::task::spawn_blocking(move || hold_unless_signed(&ctx, &chain, plan, step, &over))
                .await
                .map_err(|_| NOT_SAVED.to_string())??
        };
        drop(guards);
        if open.is_empty() {
            return Ok(End::Ended);
        }
        for id in open {
            let Ok(read) = crate::heap_future::on_heap(|| status(ctx, routes, id)).await else {
                return Ok(End::Unknown);
            };
            match judged(&read) {
                End::Ended => over.push(id),
                other => return Ok(other),
            }
        }
    }
    Ok(End::Unknown)
}

/// Note the plan that hands the payment on `chain` back to Orbit. The hold stays
/// until the owner approves it.
pub(crate) fn hand_back_with(ctx: &PipelineCtx, chain: &str, digest: B256) -> Result<()> {
    let operator = ctx.operator.ok_or("The agent's wallet isn't set up")?;
    let chain_id = crate::chain::chain_id_for(chain).ok_or("Unknown network")?;
    let state = ctx.settings.state_dir();
    let _record = fp::record_lock(&state)?;
    let saved = match load(&state, chain, operator) {
        Ok(None) => return Ok(()),
        Ok(Some(s)) if s.lifted_at.is_some() => return Ok(()),
        Ok(Some(s)) => Saved {
            handed_back: Some(digest),
            ..s
        },
        Err(()) => Saved {
            operator,
            chain_id,
            since: now(),
            plan: None,
            handed_back: Some(digest),
            lifted_at: None,
        },
    };
    store(&state, chain, &saved)
}

/// The person chose again to send it themselves: a plan noted to hand it back no longer
/// does, also when it is approved later or already was. `false` when the hold isn't there
/// any more; an error leaves everything as it was.
pub(crate) async fn keep(ctx: &PipelineCtx, chain: &str) -> Result<bool> {
    let (ctx, chain) = (ctx.clone(), chain.to_owned());
    tokio::task::spawn_blocking(move || -> Result<bool> {
        let operator = ctx.operator.ok_or("The agent's wallet isn't set up")?;
        let state = ctx.settings.state_dir();
        let _record = fp::record_lock(&state)?;
        match load(&state, &chain, operator) {
            Ok(Some(s)) if s.lifted_at.is_none() => {
                if s.handed_back.is_some() {
                    store(
                        &state,
                        &chain,
                        &Saved {
                            handed_back: None,
                            ..s
                        },
                    )?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    })
    .await
    .map_err(|_| NOT_SAVED.to_string())?
}

/// End the hold on `chain`. An approval ends it only for the plan that hands this
/// network back. Whether it ended.
pub(crate) fn lift(ctx: &PipelineCtx, chain: &str, why: Lift) -> Result<bool> {
    let Some(operator) = ctx.operator else {
        return Ok(false);
    };
    let state = ctx.settings.state_dir();
    if !read(&state, chain, operator).holds() {
        return Ok(false);
    }
    let _record = fp::record_lock(&state)?;
    let at = now();
    let saved = match (load(&state, chain, operator), why) {
        (Ok(None), _) => return Ok(false),
        (Ok(Some(s)), _) if s.lifted_at.is_some() => return Ok(false),
        (Ok(Some(s)), Lift::Approved(digest)) if s.handed_back != Some(digest) => {
            return Ok(false);
        }
        (Ok(Some(s)), _) => Saved {
            lifted_at: Some(at),
            ..s
        },
        // It doesn't say which plan hands it back.
        (Err(()), Lift::Approved(_)) => return Ok(false),
        (Err(()), Lift::Arrived) => Saved {
            operator,
            chain_id: crate::chain::chain_id_for(chain).ok_or("Unknown network")?,
            since: at,
            plan: None,
            handed_back: None,
            lifted_at: Some(at),
        },
    };
    store(&state, chain, &saved)?;
    audit(
        ctx,
        "lift_gas_transfer_hold",
        chain,
        match why {
            Lift::Arrived => json!({"why": "arrived"}),
            Lift::Approved(digest) => json!({"why": "approved", "plan": digest}),
        },
    );
    Ok(true)
}

/// [`lift`] off the async workers. One that can't be written keeps holding.
pub(crate) async fn lift_now(ctx: &PipelineCtx, chain: &str, why: Lift) -> bool {
    if !current(ctx, chain).holds() {
        return false;
    }
    let (ctx, chain) = (ctx.clone(), chain.to_owned());
    match tokio::task::spawn_blocking(move || lift(&ctx, &chain, why)).await {
        Ok(Ok(lifted)) => lifted,
        _ => {
            tracing::warn!("a gas transfer's hold couldn't be ended; it stays");
            false
        }
    }
}

fn audit(ctx: &PipelineCtx, what: &str, chain: &str, mut detail: Value) {
    detail["chain"] = json!(chain);
    ctx.audit.record(
        what,
        "",
        "local",
        crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
        &detail.to_string(),
        None,
        None,
        None,
        None,
    );
}
