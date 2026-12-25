//! An approved plan whose next step costs more than was approved right now waits: nothing is sent
//! above the approved amounts, and it goes on at the next check once costs are lower (Home while
//! it is open, or the agent), until the approval's own end. This keeps who is waiting and when Relay may be asked again.
//!
//! Relay's own price is known only by asking it, and it answers few requests a minute. So after an
//! answer above the plan the whole plan asks again after 1 minute, then 2, then every 5. Kept in
//! memory only: after a restart one request may come earlier.
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use alloy::primitives::B256;
use serde_json::{Value, json};

use crate::onboard::funding_plan::{Kind, Line, LineState, Record, Status};

const CHECKS: [i64; 3] = [60, 120, 300];
/// Only one plan is in force at a time; earlier ones are dropped past this many.
const MOST_PLANS: usize = 64;

#[derive(Default)]
struct Wait {
    /// Relay's answers above the plan in a row, and when it may be asked again.
    refusals: usize,
    next_ask: Option<i64>,
    /// The line Relay last priced above the plan: the others go first at the next check.
    last: Option<String>,
    /// The networks the last run left waiting for lower costs.
    chains: Vec<String>,
    /// Those of them whose cost was seen above the plan; the rest wait for Relay's next price.
    above: Vec<String>,
    /// What a new plan says beside its amounts while fees are unusually high.
    advice: Vec<String>,
}

static WAITS: Mutex<BTreeMap<B256, Wait>> = Mutex::new(BTreeMap::new());

fn waits() -> MutexGuard<'static, BTreeMap<B256, Wait>> {
    WAITS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Relay priced `line` above the plan. Returns when it may be asked again.
pub(crate) fn relay_above(digest: B256, line: &str, now: i64) -> i64 {
    let mut all = waits();
    let w = all.entry(digest).or_default();
    let next = now + CHECKS[w.refusals.min(CHECKS.len() - 1)];
    w.refusals += 1;
    w.next_ask = Some(next);
    w.last = Some(line.to_owned());
    next
}

/// Relay's price fits the plan again: the next wait starts at one minute.
pub(crate) fn relay_fits(digest: B256) {
    if let Some(w) = waits().get_mut(&digest) {
        (w.refusals, w.next_ask, w.last) = (0, None, None);
    }
}

/// While the plan leaves Relay alone: when it asks next. `relay_pause` is what is left of Relay's
/// own "too many requests", followed when it is longer. `None`: it may ask now.
pub(crate) fn held(digest: B256, now: i64, relay_pause: i64) -> Option<i64> {
    let next = waits().get(&digest)?.next_ask?;
    // A clock set back never makes the wait longer than its longest step.
    let next = next.min(now + CHECKS[CHECKS.len() - 1]);
    let next = next.max(now + relay_pause);
    (next > now).then_some(next)
}

/// The lines in the order this run takes them: among the gas routes, the one Relay last priced
/// above the plan comes last, so it never keeps the others from being asked for. Every other line
/// keeps its place.
pub(crate) fn order(digest: B256, lines: &[Line]) -> Vec<String> {
    let mut ids: Vec<String> = lines.iter().map(|l| l.id.clone()).collect();
    let places: Vec<usize> = (0..lines.len())
        .filter(|i| lines[*i].kind == Kind::GasRoute)
        .collect();
    let last = waits().get(&digest).and_then(|w| w.last.clone());
    if let Some(at) = last.and_then(|l| places.iter().position(|i| ids[*i] == l)) {
        for pair in places[at..].windows(2) {
            ids.swap(pair[0], pair[1]);
        }
    }
    ids
}

/// What a finished run left waiting for lower costs. Old plans are forgotten.
/// Each network comes with whether this run saw its cost above the plan; one seen above before
/// stays so while it waits.
pub(crate) fn note_run(digest: B256, left: Vec<(String, bool)>) {
    let mut all = waits();
    if all.len() > MOST_PLANS {
        all.retain(|d, _| *d == digest);
    }
    let w = all.entry(digest).or_default();
    let before = std::mem::take(&mut w.above);
    w.chains.clear();
    for (chain, seen) in left {
        if (seen || before.contains(&chain)) && !w.above.contains(&chain) {
            w.above.push(chain.clone());
        }
        if !w.chains.contains(&chain) {
            w.chains.push(chain);
        }
    }
}

pub(crate) fn waiting(digest: B256) -> bool {
    waits().get(&digest).is_some_and(|w| !w.chains.is_empty())
}

/// Fees were unusually high when this plan was priced.
pub(crate) fn note_advice(digest: B256, advice: Vec<String>) {
    if !advice.is_empty() {
        waits().entry(digest).or_default().advice = advice;
    }
}

/// Test only: `seconds` have passed for this plan's next check.
#[cfg(test)]
pub(crate) fn pass(digest: B256, seconds: i64) {
    if let Some(at) = waits().get_mut(&digest).and_then(|w| w.next_ask.as_mut()) {
        *at -= seconds;
    }
}

pub(crate) fn time(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.format("%-d %b, %H:%M UTC").to_string())
        .unwrap_or_default()
}

/// Says on an approved plan that it waits for lower costs, and until when it is valid. The owner
/// page shows `note`; the agent reads `waiting_for_lower_fees`.
pub(crate) fn describe(out: &mut Value, record: &Record, now: i64) {
    if record.status(now) == Status::AwaitingApproval {
        let advice = waits()
            .get(&record.digest)
            .map(|w| w.advice.join(" "))
            .unwrap_or_default();
        if !advice.is_empty() {
            out["note"] = json!(format!(
                "{advice} {}",
                out["note"].as_str().unwrap_or_default()
            ));
            out["fees_unusually_high"] = json!(advice);
        }
        return;
    }
    if record.status(now) != Status::Active {
        return;
    }
    // Only networks the plan still has something to do for.
    let open = |chain: &String| {
        record
            .terms
            .lines
            .iter()
            .any(|l| l.chain == *chain && record.states.get(&l.id).is_some_and(LineState::open))
    };
    let (chains, above, next) = match waits().get(&record.digest) {
        Some(w) => {
            let kept = |of: &[String]| of.iter().filter(|c| open(c)).cloned().collect::<Vec<_>>();
            (
                kept(&w.chains),
                kept(&w.above),
                w.next_ask.filter(|n| *n > now),
            )
        }
        None => return,
    };
    if chains.is_empty() {
        return;
    }
    let names: Vec<String> = if above.is_empty() { &chains } else { &above }
        .iter()
        .map(|c| crate::kit_chain::display_name(c))
        .collect();
    let unprotected = record.terms.lines.iter().any(|l| {
        l.kind == Kind::Guardian
            && chains.contains(&l.chain)
            && record.states.get(&l.id).is_some_and(LineState::open)
    });
    let sentence = format!(
        "Network fees on {} are above what you approved right now, so Orbit is waiting for them to come down. Keep Home open on your Orbit page, or ask your agent to check again later. It goes on once costs are lower. Nothing is sent above what you approved. Your approval is valid until {}; after that, Orbit sends nothing with it. You can also approve a new plan with today's costs.{}",
        names.join(" and "),
        time(record.terms.expires_at),
        if unprotected {
            " Protection there isn't on yet."
        } else {
            ""
        }
    );
    out["note"] = json!(sentence);
    out["waiting_for_lower_fees"] = json!({
        "chains": chains,
        "above_plan": above,
        "sentence": sentence,
        "valid_until": record.terms.expires_at,
        "next_check_at": next,
        "next": "Tell the user the sentence. Call run_funding_plan again later with the same plan; it goes on once costs are lower. If the user would rather pay today's costs, get_funding_plan with replace_waiting set to this plan's digest makes a new plan with today's amounts for them to approve. Tell them first that this approval then ends at once. If the owner wants to send the network fees themselves, they do that on their Orbit page; it stops the waiting transfer first. Don't give them an address or an amount yourself.",
    });
}

#[cfg(test)]
#[path = "plan_fee_wait_tests.rs"]
mod tests;
