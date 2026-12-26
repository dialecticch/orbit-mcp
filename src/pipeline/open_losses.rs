//! Deposits and withdrawals no connection could measure right away. Their position waits as for any
//! action that isn't measured. After five of Orbit's looks the module's own check goes on record
//! instead, and the action stays open for a day: once a connection can measure it, its loss takes
//! that record's place, at the time the action happened.
//!
//! The time around it is judged once ([`judge`]), as protection does it too.
use std::sync::Mutex;

use alloy::primitives::U256;
use serde_json::{Value, json};

use super::{BleedObsRow, CHECKED_ON_CHAIN, Loss, ManageInputs, On, measure_manage};
use crate::{
    chain::block_tags::MEASURED_LATER,
    error::Result,
    indexer::store::IndexerStore,
    policy::bleed::{self, CircuitBreaker},
    settings::MachineConfig,
};

/// So many of Orbit's looks an action waits before the module's own check stands in.
const LOOKS: u64 = 5;
/// The mark of a record that is still open, with what is needed to measure it.
const OPEN: &str = "open";
/// The mark of a loss measured late, until the time around it is judged.
const JUDGE: &str = "judge";
/// How long one stays open (s).
const FOR_S: i64 = 24 * 3_600;
/// So many stay open for one wallet. For another one there's no room.
const MOST: usize = 100;
/// So many are asked about at once, and for so long.
const AT_ONCE: usize = 2;
const AT_MOST: std::time::Duration = std::time::Duration::from_secs(8);
/// The longest pause between two looks at one of them (s).
const SLOWEST_S: u64 = 300;

/// Whether the action behind `row` has waited long enough for the module's own check.
pub(super) fn waited(ctx: &super::super::PipelineCtx, row: &BleedObsRow, now: i64) -> bool {
    let bound = LOOKS.saturating_mul(ctx.settings.mcp.poll_interval_s);
    now.saturating_sub(row.ts_unix) >= i64::try_from(bound).unwrap_or(i64::MAX)
}

/// The module's own check for it, marked as open.
pub(super) async fn checked_instead(
    ctx: &super::super::PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    inputs: &ManageInputs,
    row: &BleedObsRow,
    now: i64,
) -> Loss {
    let checked = super::measure_manage_on(ctx, cfg, inputs, None, On::Nowhere).await;
    let (loss, allowed, kind, mut detail) = checked?;
    let own = row.ts_unix;
    detail[OPEN] = if open(ctx, machine).len() < MOST {
        json!({ "inputs": inputs, "own": own, "looks": 0, "last": now })
    } else {
        Value::Null
    };
    Ok((loss, allowed, kind, detail))
}

/// The records of this wallet that are open, with their detail.
fn open(ctx: &super::super::PipelineCtx, machine: &str) -> Vec<(BleedObsRow, Value)> {
    let store = ctx.indexer.lock().unwrap();
    let rows = store
        .bleed_observations_since(machine, 0)
        .unwrap_or_default();
    rows.into_iter()
        .filter(|r| r.kind == CHECKED_ON_CHAIN)
        .filter_map(|r| {
            let detail: Value = serde_json::from_str(&r.detail_json).ok()?;
            detail[OPEN].is_object().then_some((r, detail))
        })
        .collect()
}

pub(super) fn due(open: &Value, interval_s: u64, now: i64) -> bool {
    let (Some(looks), Some(last)) = (open["looks"].as_u64(), open["last"].as_i64()) else {
        return true;
    };
    let looks = u32::try_from(looks).unwrap_or(u32::MAX);
    let wait = crate::portfolio::poller::backoff_delay(interval_s, looks).min(SLOWEST_S);
    // A time from after now comes from a clock that was wrong.
    last > now || now.saturating_sub(last) >= i64::try_from(wait).unwrap_or(i64::MAX)
}

/// Asks about those that are due. Never fails a check, and a way out doesn't wait for it.
pub async fn look(ctx: &super::super::PipelineCtx, machine: &str, cfg: &MachineConfig) {
    look_at(ctx, machine, cfg, chrono::Utc::now().timestamp()).await
}

pub(super) async fn look_at(
    ctx: &super::super::PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    now: i64,
) {
    let mut asked = Vec::new();
    for (row, mut detail) in open(ctx, machine) {
        let own = detail[OPEN]["own"].as_i64().unwrap_or(row.ts_unix);
        if now.saturating_sub(own) > FOR_S {
            detail[OPEN] = Value::Null;
            put(ctx, &row, None, detail);
        } else if asked.len() < AT_ONCE && due(&detail[OPEN], ctx.settings.mcp.poll_interval_s, now)
        {
            // Noted before, so that one that takes too long isn't asked first every time.
            let looks = detail[OPEN]["looks"].as_u64().unwrap_or(0);
            detail[OPEN]["looks"] = json!(looks.saturating_add(1));
            detail[OPEN]["last"] = json!(now);
            asked.extend(put(ctx, &row, None, detail.clone()).map(|row| (row, detail, own)));
        }
    }
    let looks = asked
        .into_iter()
        .map(|(row, detail, own)| one(ctx, machine, cfg, row, detail, own));
    if tokio::time::timeout(AT_MOST, futures::future::join_all(looks))
        .await
        .is_err()
    {
        tracing::warn!(machine, "open losses are asked about again later");
    }
}

async fn one(
    ctx: &super::super::PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    row: BleedObsRow,
    mut detail: Value,
    own: i64,
) {
    let Ok(inputs) = serde_json::from_value::<ManageInputs>(detail[OPEN]["inputs"].clone()) else {
        return;
    };
    let turn = detail[OPEN]["looks"].as_u64().unwrap_or(0);
    let turn = u32::try_from(turn).unwrap_or(0);
    let (loss, allowed, kind, found) =
        match measure_manage(ctx, cfg, &inputs, None, Some(turn)).await {
            Ok(found) => found,
            Err(why) => {
                tracing::debug!(
                    machine,
                    ref_id = row.ref_id,
                    reason = why.reason,
                    "a loss is still open"
                );
                return;
            }
        };
    detail[OPEN] = Value::Null;
    // Every connection now says clearly that it can't: the module's check stands.
    if kind == CHECKED_ON_CHAIN {
        put(ctx, &row, None, detail);
        return;
    }
    // Never added up: the larger loss stays. What was a losing move already stays one.
    let checked = row.realized_loss_raw.parse().unwrap_or(U256::ZERO);
    let (loss, allowed) = if checked.is_zero() {
        (loss, allowed)
    } else {
        (loss.max(checked), loss.max(checked))
    };
    detail[MEASURED_LATER] = json!(true);
    detail[JUDGE] = json!(true);
    detail["tx_ts"] = json!(own);
    detail["measured"] = found;
    let new = BleedObsRow {
        ts_unix: own,
        realized_loss_raw: loss.to_string(),
        max_allowed_loss_raw: allowed.to_string(),
        ..row.clone()
    };
    tracing::info!(machine, ref_id = row.ref_id, loss = %loss, "a loss that was open is measured");
    put(ctx, &row, Some(new), detail);
}

/// Judges the losses that were measured late in the time around each of them. If they would have been
/// enough then, those losses count from now, as far apart as they were, so the stop sets in once and
/// ends like any other.
pub(in crate::pipeline) fn judge(
    store: &Mutex<IndexerStore>,
    machine: &str,
    params: &CircuitBreaker,
    cooldown_s: u64,
    max_window_loss_raw: Option<U256>,
    nav_known: bool,
    now: i64,
) -> Result<()> {
    let guard = store.lock().unwrap();
    let reach = i64::try_from(params.window_s(cooldown_s)).unwrap_or(i64::MAX);
    let since = now.saturating_sub(FOR_S).saturating_sub(reach);
    let rows = guard.bleed_observations_since(machine, since)?;
    let detail =
        |r: &BleedObsRow| -> Value { serde_json::from_str(&r.detail_json).unwrap_or_default() };
    let late: Vec<&BleedObsRow> = rows.iter().filter(|r| detail(r)[JUDGE] == true).collect();
    if late.is_empty() {
        return Ok(());
    }
    let losses: Vec<_> = rows
        .iter()
        .filter_map(|r| super::row_to_obs(r).ok())
        .collect();
    let enough = |end: i64| {
        let then: Vec<_> = losses
            .iter()
            .filter(|o| o.ts_unix <= end)
            .cloned()
            .collect();
        bleed::evaluate(&then, end, cooldown_s, params, max_window_loss_raw).is_tripped()
    };
    let trip = guard.latest_breaker_trip(machine)?;
    let judged = |r: &BleedObsRow, ts_unix: i64| {
        let mut detail = detail(r);
        detail[JUDGE] = Value::Null;
        if detail["tx_ts"].is_null() {
            detail["tx_ts"] = json!(r.ts_unix);
        }
        let new = BleedObsRow {
            ts_unix,
            detail_json: detail.to_string(),
            ..r.clone()
        };
        (r.clone(), new)
    };
    let mut changed = Vec::new();
    for one in late {
        let after = one.ts_unix.saturating_add(reach);
        let around = one.ts_unix..after;
        // Orbit stopped for it already, or is stopped now.
        let stopped = trip
            .as_ref()
            .is_some_and(|t| t.cleared_unix.is_none() || around.contains(&t.tripped_unix));
        let ends = losses.iter().map(|o| o.ts_unix);
        let end = ends
            .filter(|t| around.contains(t) && *t <= now)
            .find(|t| enough(*t));
        match end {
            // Still in today's look-back: judged as always.
            Some(end) if !stopped && !enough(now) => {
                let from = end.saturating_sub(reach);
                let moved = rows.iter().filter(|r| r.ts_unix > from && r.ts_unix <= end);
                changed = moved.map(|r| judged(r, r.ts_unix + (now - end))).collect();
                break;
            }
            // The limit on the sum isn't known without the wallet's value.
            None if !nav_known && !stopped => {}
            _ => changed.push(judged(one, one.ts_unix)),
        }
    }
    guard.move_losses(&changed)
}

/// Saves `detail` with `new`, or with the record as it is. `None`: it isn't as it was read any more.
fn put(
    ctx: &super::super::PipelineCtx,
    old: &BleedObsRow,
    new: Option<BleedObsRow>,
    detail: Value,
) -> Option<BleedObsRow> {
    let new = BleedObsRow {
        detail_json: detail.to_string(),
        ..new.unwrap_or_else(|| old.clone())
    };
    match ctx.indexer.lock().unwrap().put_open_loss(old, &new) {
        Ok(changed) => changed.then_some(new),
        Err(error) => {
            tracing::warn!(machine = old.machine, ref_id = old.ref_id, %error, "an open loss could not be saved");
            None
        }
    }
}
