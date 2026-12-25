//! Marks sent gas transfers as finished without anyone asking.
//!
//! A transfer holds back the next one to the same wallet and network until the network and Relay
//! say how it ended. The status tool, a plan and a send all find that out, but each only when
//! somebody calls it. A transfer that arrived and was never looked at again would hold that wallet
//! back for good once Relay can't be asked about it any more. So Orbit looks by itself, one
//! transfer at a time and slowly: Relay answers only a few requests a minute, and plans and sends
//! come first.
use std::collections::BTreeMap;

use alloy::primitives::B256;

use super::{Plan, RelayRoutes, Sent, dir, native, now, relay_pace, status};
use crate::pipeline::PipelineCtx;

/// How often Orbit looks at one unfinished transfer.
pub(crate) const LOOK_EVERY_S: i64 = 300;
/// An older transfer is looked at less often: after this part of its age.
const AGE_PART: i64 = 24;

/// When each unfinished transfer was last looked at. In memory only: after a start each is looked
/// at once.
#[derive(Default)]
pub(crate) struct Looks(BTreeMap<B256, i64>);

/// The unfinished transfer that waited longest for a look and is due one. Asks nobody. A record
/// that can't be read is left alone: it goes on blocking, and only a person can settle it.
pub(crate) fn next_due(ctx: &PipelineCtx, looks: &mut Looks, at: i64) -> Option<B256> {
    let unfinished: BTreeMap<B256, i64> = native::ids(&dir(ctx))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            let record = native::load::<Plan, Sent>(&dir(ctx), id).ok()?;
            let open = record.sent.is_some_and(|s| !s.resolved);
            open.then_some((id, record.plan.issued_at))
        })
        .collect();
    looks.0.retain(|id, _| unfinished.contains_key(id));
    unfinished
        .into_iter()
        .filter(|(id, issued)| {
            let every = LOOK_EVERY_S.max(at.saturating_sub(*issued) / AGE_PART);
            looks
                .0
                .get(id)
                .is_none_or(|last| at.saturating_sub(*last) >= every)
        })
        .min_by_key(|(id, issued)| (looks.0.get(id).copied().unwrap_or(i64::MIN), *issued))
        .map(|(id, _)| id)
}

/// One look at `id`, exactly the status tool's read: it settles the transfer when the network and
/// Relay say it ended, and changes nothing else. Nothing is asked while Relay refuses.
pub(crate) async fn look(
    ctx: &PipelineCtx,
    routes: Option<&RelayRoutes>,
    id: B256,
    looks: &mut Looks,
) {
    if routes.is_some_and(|r| relay_pace::paused(&r.api_base)) {
        return;
    }
    looks.0.insert(id, now());
    if let Err(e) = status(ctx, routes, id).await {
        tracing::debug!(plan = %id, reason = %crate::redact::scrub(&e), "an unfinished gas transfer could not be checked");
    }
}

#[cfg(test)]
#[path = "finish_tests.rs"]
mod finish_tests;
