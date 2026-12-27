//! Whether a move of several steps fits under the limits, before anything is simulated.
//!
//! Every step goes through the check an action goes through ([`policy_with`]), with the figures of the
//! Safe's saved reading and what the steps before it would already have used. Nothing is written,
//! reserved or sent. The simulation still decides whether a step works at all.
use super::*;
use serde_json::{Value, json};

/// The last words of every answer.
pub const RESERVES_NOTHING: &str = "This is no permission and reserves nothing. It takes your amounts \
     as given and covers the limits only: not recent losses, and not limits for single addresses. \
     Every step is simulated and checked again when you do it.";

/// Said for a step whose shares depend on what the steps before it leave behind.
const SHARES_NOT_CHECKED: &str = "The share per protocol or network after the earlier steps can't be \
     checked here. Simulate this step once they are done.";

/// Said for a deposit after a swap: what the swap leaves behind is the caller's to know.
const SWAP_ASSUMED: &str = "This assumes that the swap before it doesn't buy into a position.";

/// Said while the loss brake has stopped actions that add money.
const BRAKE: &str = "The loss check has stopped actions that add money. Exits still run.";

#[derive(Debug, Clone)]
pub enum Kind {
    /// Adding to a position with this management action.
    Position { action: String },
    /// `into_currency`: into the currency the Safe counts in.
    Swap { into_currency: bool },
    /// To one of the owner's own Safes.
    Bridge { to: String },
}

#[derive(Debug, Clone)]
pub struct Step {
    pub safe: String,
    pub kind: Kind,
    /// In the currency the Safe counts in.
    pub amount: String,
    /// The token that goes out, when given.
    pub token: Option<Address>,
}

/// A step as the check judged it.
struct Judged {
    result: PolicyResult,
    amount: U256,
    decimals: u8,
    rooms: Option<Vec<what_fits::Room>>,
    review: Option<(crate::policy::mandate::ReviewMode, U256)>,
    counts: bool,
    brake: bool,
    unit: String,
    block: u64,
    as_of: String,
}

/// Used by the steps so far.
#[derive(Default)]
struct Used {
    /// Per daily limit: one for all Safes, or one per Safe. At the global scale.
    day: std::collections::BTreeMap<String, U256>,
    actions: std::collections::BTreeMap<String, u64>,
    /// Added to a position of a Safe, in its units.
    positions: std::collections::BTreeMap<(String, String), U256>,
}

fn global(raw: U256, decimals: u8) -> Option<U256> {
    let more = crate::portfolio::exposure::GLOBAL_SCALE.checked_sub(decimals)?;
    raw.checked_mul(U256::from(10u64).pow(U256::from(more)))
}

/// Rounded up, so that a step never counts for less than it is.
fn units_up(at_global: U256, decimals: u8) -> Option<U256> {
    let less = crate::portfolio::exposure::GLOBAL_SCALE.checked_sub(decimals)?;
    Some(at_global.div_ceil(U256::from(10u64).pow(U256::from(less))))
}

/// Under the overall limits every Safe counts against one daily limit.
fn day_of(ctx: &PipelineCtx, safe: &str) -> String {
    match ctx.mandates.active_global() {
        Some(_) => "all".into(),
        None => format!("safe:{safe}"),
    }
}

/// The check of one step. `Err`: why it can't be checked, in words.
async fn judge(
    ctx: &PipelineCtx,
    step: &Step,
    amount: Option<U256>,
    used: &mut Used,
) -> std::result::Result<Judged, String> {
    let cfg = ctx.cfg(&step.safe).map_err(|e| e.to_string())?.clone();
    let doc = governed_docs(
        &ctx.indexer,
        &ctx.settings,
        std::slice::from_ref(&step.safe),
    )
    .pop()
    .ok_or("this Safe hasn't been read yet. Call get_portfolio with fresh: true first")?;
    let age = doc.data_age_seconds;
    if age < 0
        || crate::policy::g1_runtime::is_stale_for_global(age, ctx.settings.mcp.poll_interval_s)
    {
        return Err(
            "this Safe's last reading is too old. Call get_portfolio with fresh: true first".into(),
        );
    }
    let decimals = doc
        .nav
        .decimals
        .ok_or("the currency this Safe counts in couldn't be read")?;
    let amount = match amount {
        // The same amount in every step, given at the global scale.
        Some(at_global) => in_units(at_global, decimals).ok_or("the amount can't be converted")?,
        None => parse_amount(&step.amount, decimals)
            .map_err(|e| format!("amount `{}`: {e}", step.amount))?,
    };
    let mode = doc.guardrails.operating_mode.clone();
    if mode == crate::truth::UNVERIFIABLE {
        return Err(
            "this Safe's protections couldn't be read. Call get_portfolio with fresh: true first"
                .into(),
        );
    }
    let nav = crate::portfolio::Signed::parse_humanized(&doc.nav.amount, decimals).ok();
    let (mandate, _) = governing_mandate(ctx, &step.safe, &mode)
        .ok_or("no signed limits apply to this Safe, or not every Safe has signed limits yet")?;
    if !mandate.caps.per_token.is_empty() && step.token.is_none() {
        return Err("some tokens have a limit of their own: name the token that goes out".into());
    }

    let mut into_currency = false;
    let mut position = None;
    let mut after = None;
    let call = match &step.kind {
        Kind::Swap {
            into_currency: into,
        } => {
            // A Safe that counts in US dollars holds no such token: every swap counts there.
            into_currency = *into && doc.nav.currency != "USD";
            CallSpec::Swap {
                quote_id: None,
                order: None,
            }
        }
        Kind::Bridge { to } => CallSpec::Bridge {
            order: planned_send(ctx, to, step.token)?,
        },
        Kind::Position { action } => {
            let found = ctx
                .lib(&step.safe)
                .map_err(|e| e.to_string())?
                .get(action)
                .ok()
                .filter(|a| a.kind == ActionKind::Management)
                .ok_or_else(|| format!("`{action}` isn't a position action of this Safe"))?;
            if found.instruction.is_debt {
                return Err("borrowing can't be checked here: simulate it".into());
            }
            // Positions that couldn't be read leave the total unknown, and the list empty.
            if nav.is_none() {
                return Err("this Safe's positions couldn't be read in full. Call get_portfolio with fresh: true first".into());
            }
            let id = found.instruction.position_id.to_string();
            let there = match doc.positions.iter().find(|p| p.position_id == id) {
                // A position without a value isn't in the list, so a missing one isn't an empty one.
                None => {
                    return Err(
                        "this position isn't in the Safe's last reading: simulate it".into(),
                    );
                }
                Some(p) => match p.exposure_raw {
                    Some(v) => v.abs(),
                    None if p
                        .display
                        .holding_evidence
                        .as_ref()
                        .is_some_and(|h| h.state == "zero") =>
                    {
                        U256::ZERO
                    }
                    None => return Err("this position has no value in the Safe's currency".into()),
                },
            };
            let key = (step.safe.clone(), id.clone());
            let added = used.positions.get(&key).copied().unwrap_or_default();
            after = Some(there.saturating_add(added).saturating_add(amount));
            position = Some(id);
            CallSpec::ManagePosition {
                mgmt_action: action.clone(),
                mgmt_params: Default::default(),
                acct_action: None,
                acct_params: Default::default(),
            }
        }
    };
    let built = BuiltCall {
        to: cfg.module,
        data: Default::default(),
        value: U256::ZERO,
        label: "planned_step",
        summary_json: "{}".into(),
        affected_tokens: vec![],
        is_manage_position: position.is_some(),
        has_real_accounting: position.is_some(),
    };
    let sim = planned_simulation(&mode, doc.block, amount, after, step.token);
    let facts = GatheredFacts {
        core_order_direction: None,
        core_open_position: None,
        core_close_unread: false,
        is_core_order: false,
        perp: None,
        notional_raw: Some(amount),
        swap_into_accounting: into_currency,
        is_debt_position: false,
        position_id: position.clone(),
        nav_raw: nav,
        nav_unavailable_reason: None,
        breaker_cooldown_s: doc.guardrails.instr_cooldown_s,
        core_exposure: None,
        position_value_after_raw: after,
        accounting_measured: position.is_some(),
        ccy_decimals: decimals,
        acct_ccy: Address::ZERO,
        matrix: None,
        facts_unconfirmed: None,
    };
    let day = day_of(ctx, &step.safe);
    let spent = used.day.get(&day).copied().unwrap_or_default();
    let mut planned = Planned {
        facts: Some(facts),
        spent: units_up(spent, decimals).ok_or("the amounts can't be converted")?,
        actions: used.actions.get(&day).copied().unwrap_or_default(),
        rooms: None,
        review: None,
    };
    let result = policy_with(
        ctx,
        &step.safe,
        &cfg,
        &call,
        &built,
        &sim,
        // As a practice run: no reading is started because of it.
        true,
        Some(&mut planned),
    )
    .await
    .map_err(|e| crate::redact::scrub(&e.to_string()))?;

    let counts = result.classification == "increase";
    if !counts && matches!(step.kind, Kind::Position { .. }) {
        return Err("this action doesn't add to a position: simulate it".into());
    }
    let brake = counts && mandate.circuit_breaker_enabled() && brake_is_on(ctx, &step.safe)?;
    // A send to an own Safe is checked against the daily limit, but doesn't count afterwards.
    if counts && !stays_with_the_owner(ctx, step) {
        let more = global(amount, decimals).ok_or("the amount is too large")?;
        let day = used.day.entry(day.clone()).or_default();
        *day = day.saturating_add(more);
    }
    *used.actions.entry(day).or_default() += 1;
    if let Some(id) = position {
        let added = used.positions.entry((step.safe.clone(), id)).or_default();
        *added = added.saturating_add(amount);
    }
    Ok(Judged {
        result,
        amount,
        decimals,
        rooms: planned.rooms,
        review: planned.review,
        counts,
        brake,
        unit: doc.nav.currency,
        block: doc.block,
        as_of: doc.as_of,
    })
}

/// Whether the shares this step is measured by would have been changed by the steps before it, which
/// the saved reading doesn't show.
fn shares_moved(ctx: &PipelineCtx, before: &[Step], step: &Step) -> bool {
    let Some(g) = ctx.mandates.active_global() else {
        return false;
    };
    let overlays = || g.chains.values();
    let protocol = g.global.caps.max_protocol_concentration_pct.is_some()
        || overlays().any(|o| o.max_protocol_concentration_pct.is_some());
    let network = overlays().any(|o| o.max_nav_allocation_pct.is_some());
    // Any position before: two positions can belong to one protocol, or to one group.
    let position = |s: &Step| matches!(s.kind, Kind::Position { .. });
    let grouped = g.global.caps.max_position_concentration_pct.is_some()
        || overlays().any(|o| o.max_position_concentration_pct.is_some());
    // Without a position a step is measured as one of an unknown protocol, which a position before it
    // can belong to as well.
    (before.iter().any(position) && (protocol || (grouped && position(step))))
        || (network && before.iter().any(|s| matches!(s.kind, Kind::Bridge { .. })))
}

/// The send a bridge step stands for. Only its kind and its token matter to the check.
fn planned_send(
    ctx: &PipelineCtx,
    to: &str,
    token: Option<Address>,
) -> std::result::Result<crate::writes::BridgeOrderArgs, String> {
    let there = ctx.cfg(to).map_err(|e| e.to_string())?;
    let token = token.unwrap_or_default().to_string();
    Ok(crate::writes::BridgeOrderArgs {
        bridge_id: 3,
        dest_chain: there.chain.clone(),
        recipient: Some(there.safe.to_string()),
        input_token: token.clone(),
        output_token: token,
        input_amount: String::new(),
        min_output_amount: String::new(),
        amounts: Default::default(),
        fill_deadline_offset_s: None,
        cctp_finality: None,
    })
}

/// The loss brake's saved state, read only. `Err`: it can't be read.
fn brake_is_on(ctx: &PipelineCtx, safe: &str) -> std::result::Result<bool, String> {
    let trip = ctx.indexer.lock().unwrap().latest_breaker_trip(safe);
    trip.map(|t| t.is_some_and(|t| t.cleared_unix.is_none()))
        .map_err(|_| "the loss check's record couldn't be read".into())
}

/// A bridge to another Safe the overall limits name.
fn stays_with_the_owner(ctx: &PipelineCtx, step: &Step) -> bool {
    let Kind::Bridge { to } = &step.kind else {
        return false;
    };
    let Some(g) = ctx.mandates.active_global() else {
        return false;
    };
    let machines = &ctx.settings.machines;
    let (Some(from), Some(there)) = (machines.get(&step.safe), machines.get(to)) else {
        return false;
    };
    // As `internal_bridge_charges`: the same address on a network the limits name.
    from.safe == there.safe && crate::policy::g1_runtime::names_safe(&g, to)
}

/// What the check reads of a simulation, for a step that has none.
fn planned_simulation(
    mode: &str,
    block: u64,
    amount: U256,
    after: Option<U256>,
    token: Option<Address>,
) -> SimulationResult {
    SimulationResult {
        core_writer: None,
        gas_budget: None,
        fork_state: None,
        fork_state_note: None,
        sim_receipt: crate::writes::SimReceipt {
            id: "planned".into(),
            issued_block: block,
            expires_block: block,
        },
        success: true,
        operating_mode: mode.into(),
        block,
        backend: "planned".into(),
        gas_estimate: None,
        expected: after.map(|value| crate::writes::simulate::ExpectedChange {
            value: value.to_string(),
            change: amount.to_string(),
        }),
        balance_diffs: token
            .map(|t| crate::writes::simulate::BalanceDiff {
                token: t.to_string(),
                before: None,
                after: None,
                delta: "-1".into(),
            })
            .into_iter()
            .collect(),
        error: None,
        backend_override_ignored: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: crate::writes::simulate::CallEcho {
            from: String::new(),
            to: String::new(),
            data: String::new(),
            value: "0".into(),
        },
        policy: None,
        timings: None,
        ready_to_execute: None,
        next: None,
    }
}

/// The largest same amount for every step that the limits leave, at the global scale: what each
/// limit leaves, shared by the steps that use it. Only named after it passed the check.
fn same_amount(ctx: &PipelineCtx, steps: &[Step], alone: &[Judged]) -> Option<U256> {
    let mut largest: Option<U256> = None;
    for (i, judged) in alone.iter().enumerate() {
        if !judged.counts {
            continue;
        }
        for room in judged.rooms.as_ref()? {
            // The steps up to this one that draw on the same room.
            let sharing = (0..=i)
                .filter(|&j| {
                    let (a, b) = (&steps[j], &steps[i]);
                    j == i
                        || match room.rule {
                            "caps.daily_deployment" => {
                                alone[j].counts
                                    && !stays_with_the_owner(ctx, a)
                                    && day_of(ctx, &a.safe) == day_of(ctx, &b.safe)
                            }
                            "caps.concentration"
                            | "global.caps.concentration"
                            | "feed.exit_capacity" => {
                                a.safe == b.safe
                                    && matches!(
                                        (&a.kind, &b.kind),
                                        (Kind::Position { .. }, Kind::Position { .. })
                                    )
                                    && alone[j].result_position(ctx, a)
                                        == judged.result_position(ctx, b)
                            }
                            _ => false,
                        }
                })
                .count();
            let each = global(room.left / U256::from(sharing as u64), judged.decimals)?;
            largest = Some(largest.map_or(each, |l| l.min(each)));
        }
    }
    largest
}

impl Judged {
    fn result_position(&self, ctx: &PipelineCtx, step: &Step) -> Option<String> {
        let Kind::Position { action } = &step.kind else {
            return None;
        };
        let found = ctx.lib(&step.safe).ok()?.get(action).ok()?;
        Some(found.instruction.position_id.to_string())
    }
}

fn refused(result: &PolicyResult) -> Option<(&str, &str)> {
    match &result.verdict {
        Verdict::Deny {
            rule, explanation, ..
        } => Some((rule, explanation)),
        _ => None,
    }
}

/// The answer for a move. `now` is when it is asked.
pub async fn check(ctx: &PipelineCtx, steps: &[Step], now: i64) -> Value {
    let mut used = Used::default();
    let mut rows = Vec::new();
    let mut fits = "yes";
    let mut last = None;
    let mut shares_known = true;
    for (i, step) in steps.iter().enumerate() {
        let mut row = json!({ "step": i + 1, "safe": step.safe });
        match judge(ctx, step, None, &mut used).await {
            Err(why) => {
                // A clear "no" stays a "no".
                if fits == "yes" {
                    fits = "couldn't check";
                }
                row["fits"] = json!("couldn't check");
                row["why"] = json!(why);
                // What this step would use isn't known, so nothing after it can be checked.
                rows.push(row);
                break;
            }
            Ok(judged) => {
                let amount = |raw| {
                    let plain = crate::portfolio::humanize_u256(raw, judged.decimals);
                    what_fits::with_unit(&plain, Some(&judged.unit))
                };
                row["amount"] = json!(amount(judged.amount));
                row["counts_against_daily_limit"] =
                    json!(judged.counts && !stays_with_the_owner(ctx, step));
                if matches!(
                    step.kind,
                    Kind::Swap {
                        into_currency: true
                    }
                ) && !judged.counts
                {
                    row["taken_as_you_said"] = json!(format!(
                        "This swap ends in {}. If it doesn't, it counts against the daily limit.",
                        what_fits::plain_unit(&judged.unit)
                            .unwrap_or("the currency this Safe counts in")
                    ));
                }
                let bought = |s: &Step| {
                    matches!(
                        s.kind,
                        Kind::Swap {
                            into_currency: false
                        }
                    )
                };
                if matches!(step.kind, Kind::Position { .. }) && steps[..i].iter().any(bought) {
                    row["assumes"] = json!(SWAP_ASSUMED);
                }
                let moved = judged.counts && shares_moved(ctx, &steps[..i], step);
                shares_known &= !moved;
                match refused(&judged.result) {
                    // A figure that is missing is no answer about the amount.
                    Some((rule, why)) => {
                        let unread = !crate::policy::refused_by::is_measured(rule);
                        row["fits"] = json!(if unread { "couldn't check" } else { "no" });
                        row["why"] = json!(why);
                        if !unread {
                            fits = "no";
                        } else if fits == "yes" {
                            fits = "couldn't check";
                        }
                    }
                    None if judged.brake => {
                        fits = "no";
                        row["fits"] = json!("no");
                        row["why"] = json!(BRAKE);
                    }
                    None if moved => {
                        if fits == "yes" {
                            fits = "couldn't check";
                        }
                        row["fits"] = json!("couldn't check");
                        row["why"] = json!(SHARES_NOT_CHECKED);
                    }
                    None => row["fits"] = json!("yes"),
                }
                if let Verdict::NeedsReview { mode, .. } = &judged.result.verdict {
                    use crate::policy::mandate::ReviewMode;
                    row["owner"] = json!(match mode {
                        ReviewMode::VetoWindow => "This step waits first, so the owner can object.",
                        _ => "The owner has to approve this step first.",
                    });
                }
                if judged.counts {
                    row["room_before_this_step"] = match &judged.rooms {
                        Some(rooms) => rooms
                            .iter()
                            .map(|r| json!({"limit": what_fits::name(r.rule), "left": amount(r.left)}))
                            .collect(),
                        None => json!(what_fits::NOT_CHECKED),
                    };
                    if let Some((_, above)) = judged.review {
                        row["owner_is_asked_above"] = json!(amount(above));
                    }
                }
                row["read_at"] = json!({"block": judged.block, "time": judged.as_of});
                rows.push(row);
                last = judged
                    .counts
                    .then_some((step, judged.decimals, judged.unit))
                    .or(last);
            }
        }
    }
    let mut out = json!({ "fits": fits, "steps": rows });
    if fits != "couldn't check" {
        // A share that can't be carried forward could be the limit that decides.
        let found = match shares_known {
            true => largest(ctx, steps).await,
            false => None,
        };
        out["largest_same_amount_for_every_step"] = match found {
            Some((amount, unit)) => json!(what_fits::with_unit(
                &crate::portfolio::humanize_u256(amount, crate::portfolio::exposure::GLOBAL_SCALE,),
                unit.as_deref(),
            )),
            None => json!(what_fits::NOT_CHECKED),
        };
    }
    if let Some((step, decimals, unit)) = last {
        out["daily_limit_frees_up"] = frees_up(ctx, step, decimals, &unit, now);
    }
    out["note"] = json!(RESERVES_NOTHING);
    out
}

/// The next five times room comes back under the daily limit. They hold only if nothing else is
/// spent, this move included.
fn frees_up(ctx: &PipelineCtx, step: &Step, decimals: u8, unit: &str, now: i64) -> Value {
    let mode = operating_mode_for(ctx, &step.safe);
    let times = governing_mandate(ctx, &step.safe, &mode)
        .and_then(|(m, _)| parse_amount(&m.caps.daily_deployment, decimals).ok())
        .and_then(|limit| day_frees_up(ctx, &step.safe, decimals, limit, now, 5).ok());
    match times {
        None => json!("Orbit couldn't check when more frees up."),
        Some(times) => json!({
            "times": times
                .into_iter()
                .filter_map(|(at, raw)| {
                    Some(json!({
                        "from": what_fits::minute_after(at)?.format("%Y-%m-%d %H:%M UTC").to_string(),
                        "more": what_fits::with_unit(
                            &crate::portfolio::humanize_u256(raw, decimals),
                            Some(unit),
                        ),
                    }))
                })
                .collect::<Vec<_>>(),
            "only_if": "nothing else is spent until then, this move included",
        }),
    }
}

/// The largest same amount, after it went through the whole check once, and its unit when every step
/// has the same one.
async fn largest(ctx: &PipelineCtx, steps: &[Step]) -> Option<(U256, Option<String>)> {
    // Each step by itself, for what every limit leaves before the move.
    let mut alone = Vec::new();
    for step in steps {
        alone.push(judge(ctx, step, None, &mut Used::default()).await.ok()?);
    }
    let amount = same_amount(ctx, steps, &alone)?;
    // In the coarsest currency of the move, so that every step has the same amount exactly.
    let coarsest = alone.iter().map(|j| j.decimals).min()?;
    let amount = global(in_units(amount, coarsest)?, coarsest)?;
    let unit = alone.first()?.unit.clone();
    let unit = alone.iter().all(|j| j.unit == unit).then_some(unit);
    if amount.is_zero() {
        return Some((amount, unit));
    }
    let mut used = Used::default();
    for step in steps {
        let judged = judge(ctx, step, Some(amount), &mut used).await.ok()?;
        if refused(&judged.result).is_some() || judged.brake {
            return None;
        }
    }
    Some((amount, unit))
}

#[cfg(test)]
#[path = "check_move_tests.rs"]
mod tests;
