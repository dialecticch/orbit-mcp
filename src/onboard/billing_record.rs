//! One picture of the plan, the newest one Orbit has seen.
//!
//! The curator's billing answer carries `indexed_as_of`: how far its payment index had got when
//! it answered. A curator may answer with an older index than one already seen (for example
//! right after a confirmed renewal), which would read the plan as lapsed again. Orbit keeps,
//! per Safe and curator, the newest answer it has seen (a file, so it survives a restart). An
//! answer whose index is strictly older than the kept one does not replace it; the kept answer
//! is used and the
//! response says so in plain words. Nothing is invented: the kept picture is
//! the curator's own earlier answer, and it is only preferred while its own
//! dates still hold. Every entitled layer must have its own `paid_until`
//! still ahead, and a grant (no end date) is never preferred. An answer
//! without an index, or with an index later than this computer's clock, is
//! never compared or kept and is passed through as it came.
//!
//! [`plan_block`] and [`plan_for_quote`] give the plan's state in one shape,
//! derived from the same decision as the billing status line, so the quote
//! and the owner page read the same plan as `get_billing_status`.
use super::paid_progress::{Billing, Plan, bound};
use alloy::primitives::Address;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn path(state: &Path, safe: Address, curator: &str, endpoint: &str) -> PathBuf {
    let origin = crate::packages::catalog::feed_origin(endpoint.trim());
    let id = alloy::primitives::keccak256(format!("{safe}:{curator}:{origin}"));
    state.join("billing-latest").join(format!("{id:x}.json"))
}

fn stamp(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp())
}

/// The kept picture for this Safe and curator, when there is a readable one.
pub fn load(state: &Path, safe: Address, curator: &str, endpoint: &str) -> Option<Value> {
    let bytes = std::fs::read(path(state, safe, curator, endpoint)).ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(|v| bound(v, safe))
}

/// One reader at a time decides and writes for one record, so two
/// concurrent reads cannot let an older answer overwrite a newer one. `None`
/// when another read holds it (that read then decides; this one writes
/// nothing).
fn lock(file: &Path) -> Option<crate::file_lock::ExclusiveFileLock> {
    let parent = file.parent()?;
    std::fs::create_dir_all(parent).ok()?;
    let _ = crate::perms::harden_dir(parent);
    let handle = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file.with_extension("lock"))
        .ok()?;
    crate::file_lock::ExclusiveFileLock::try_lock(handle)
        .ok()
        .flatten()
}

/// Written atomically (`write_private`: a private temporary file, then a
/// rename), only while the record's lock is held.
fn keep(file: &Path, body: &Value) {
    let mut kept = body.clone();
    // A collection response is evidence of one send, not part of the plan.
    if let Some(o) = kept.as_object_mut() {
        o.remove("collect");
    }
    if let Ok(bytes) = serde_json::to_vec(&kept) {
        // Best effort: a failed write only means the next answer is compared with an older
        // kept one.
        let _ = crate::perms::write_private(file, &bytes);
    }
}

/// The kept picture still stands on its own dates. It grants no
/// access by curator grant (a grant has no end date, so it is never
/// preferred), and every entitled layer has its own `paid_until` still
/// ahead of `now` (an entitled flag past its date is not trusted). A picture
/// with no entitled layer and no grant claims no access.
fn holds(body: &Value, now: i64) -> bool {
    let granted = body["effective_tier"]["granted_rank"]
        .as_u64()
        .is_some_and(|r| r > 0);
    let layers = body["layers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    !granted
        && layers
            .iter()
            .filter(|l| l["entitled"] == true)
            .all(|l| stamp(&l["paid_until"]).is_some_and(|until| until > now))
}

/// The picture to use for this read: the curator's answer, or the newer one
/// already kept when this answer is older. The second value, when present,
/// says so for the response.
pub fn newest(
    state: &Path,
    safe: Address,
    curator: &str,
    endpoint: &str,
    served: Value,
    now: i64,
) -> (Value, Option<Value>) {
    if !bound(&served, safe) {
        return (served, None);
    }
    // An index later than this computer's clock is never kept or
    // compared; it passes through as served.
    let Some(served_at) = stamp(&served["indexed_as_of"]).filter(|at| *at <= now) else {
        return (served, None);
    };
    let file = path(state, safe, curator, endpoint);
    let guard = lock(&file);
    if let Some(kept) = load(state, safe, curator, endpoint)
        && let Some(kept_at) = stamp(&kept["indexed_as_of"])
        && kept_at <= now
        && kept_at > served_at
        && holds(&kept, now)
    {
        let note = json!({
            "served_indexed_as_of": served["indexed_as_of"],
            "kept_indexed_as_of": kept["indexed_as_of"],
            "note": "The curator answered with an older record than one Orbit had already \
                     seen, so Orbit kept the newer one. This check made no payment.",
        });
        return (kept, Some(note));
    }
    if guard.is_some() {
        keep(&file, &served);
    }
    (served, None)
}

fn day(t: i64) -> Value {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|d| json!(d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)))
        .unwrap_or(Value::Null)
}

/// The plan's state in one word, from the same decision as the line.
pub fn plan_status(billing: &Billing) -> &'static str {
    match &billing.plan {
        Plan::Activating { .. } => "activating",
        Plan::NotThisSafe => "not_this_safe",
        Plan::Unconfirmed { .. } => "unconfirmed",
        Plan::Current { .. } => "current",
        Plan::Due { .. } => "due",
        Plan::Ended { .. } => "ended",
        Plan::Granted(_) => "granted",
        Plan::Free => "free",
    }
}

/// `get_billing_status`'s per-curator `plan`: the state, the plan, and
/// `next_payment_due`, which is the end of the period paid for (the one date
/// a person is shown). `paid_until` is the curator's later date; it stays
/// here for Orbit's own logic and is removed before any answer leaves
/// ([`for_people`]).
pub fn plan_block(billing: &Billing) -> Value {
    let paid = match &billing.plan {
        Plan::Unconfirmed { tier, period }
        | Plan::Current { tier, period }
        | Plan::Due { tier, period } => Some((tier.as_str(), period)),
        Plan::Activating { paid } | Plan::Ended { paid, .. } => {
            paid.as_ref().map(|(t, p)| (t.as_str(), p))
        }
        _ => None,
    };
    // A standing grant is never paid: it names the tier it gives and its
    // source, with no dates. A lapsed paid layer shows the grant's tier.
    let grant = match &billing.plan {
        Plan::Granted(g) => Some(g),
        Plan::Ended { grant, .. } => grant.as_ref().filter(|g| g.tier.is_some()),
        _ => None,
    };
    if let Some(g) = grant {
        // Access is on through the grant, even when a paid layer ended: the
        // state is `granted` and the ended paid tier is named apart.
        let mut block = json!({
            "status": "granted",
            "tier": g.tier,
            "grant_source": g.source,
            "paid_until": Value::Null,
            "next_payment_due": Value::Null,
        });
        if matches!(billing.plan, Plan::Ended { .. })
            && let Some((t, _)) = paid
        {
            block["ended_paid_tier"] = json!(t);
        }
        return block;
    }
    json!({
        "status": plan_status(billing),
        "tier": paid.map(|(t, _)| t),
        "paid_until": paid.map(|(_, p)| day(p.paid_until)).unwrap_or(Value::Null),
        "next_payment_due": paid.map(|(_, p)| day(p.next_payment_due)).unwrap_or(Value::Null),
    })
}

/// The plan as `present_subscription_quote` reports it, read from the same
/// `get_billing_status` answer. A curator whose plan could not be read is
/// `unconfirmed`, never "free" or "nothing to pay"; with no curator to ask
/// at all it is `not_read`.
pub fn plan_for_quote(billing_status: Option<&Value>, curator: Option<&str>) -> Value {
    let entries: Vec<&Value> = billing_status
        .and_then(|b| b["curators"].as_array())
        .into_iter()
        .flatten()
        .collect();
    let entry = match curator {
        Some(c) => entries
            .iter()
            .find(|e| e["curator"].as_str() == Some(c))
            .copied(),
        None => entries.first().copied(),
    };
    let Some(entry) = entry else {
        return json!({
            "status": if billing_status.is_some() { "not_read" } else { "unconfirmed" },
            "tier": null,
        });
    };
    match entry.get("plan") {
        Some(plan) if entry["read"] == "reported" => json!({
            "status": plan["status"],
            "tier": plan["tier"],
            "paid_until": plan["paid_until"],
            "next_payment_due": plan["next_payment_due"],
            "status_line": entry["status_line"],
        }),
        _ => json!({
            "status": "unconfirmed",
            "tier": null,
            "status_line": entry["status_line"],
        }),
    }
}

/// The quote's `paid_plan`: the held quote review with the plan's
/// own state laid over it. `status` is the plan's state (as in billing);
/// an expired held review says so in `quote_status`.
pub fn quote_paid_plan(mut review: Value, plan: Value) -> Value {
    if let Some(o) = review.as_object_mut() {
        o.insert("status".into(), plan["status"].clone());
        o.insert("plan_tier".into(), plan["tier"].clone());
        for key in ["paid_until", "next_payment_due", "status_line"] {
            if let Some(v) = plan.get(key) {
                o.insert(key.into(), v.clone());
            }
        }
    }
    review
}

/// The fields that carry the curator's retry days: a date later than the end
/// of the paid period, or the length of those days. Never shown.
const LATER_THAN_PAID: [&str; 4] = ["paid_until", "grace_s", "pre_grace_s", "entitled_until"];

/// What a person or their agent reads never carries the days after the paid
/// period: a plan's end is the end of the period paid for
/// (`next_payment_due`). Removes the later date and those days' length
/// wherever they sit, and presents a layer the curator reports in those days
/// as `due`. Orbit's own logic reads the answer before this runs.
pub fn for_people(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for key in LATER_THAN_PAID {
                o.remove(key);
            }
            for key in ["state", "status"] {
                if o.get(key).and_then(Value::as_str) == Some("grace") {
                    o.insert(key.into(), json!("due"));
                }
            }
            o.values_mut().for_each(for_people);
        }
        Value::Array(a) => a.iter_mut().for_each(for_people),
        _ => {}
    }
}

/// [`for_people`] for an answer's text. `None` when the text carries none of
/// it (the usual case: left exactly as written, never re-serialized) or
/// isn't JSON.
pub fn for_people_text(text: &str) -> Option<String> {
    let carries = LATER_THAN_PAID
        .iter()
        .any(|k| text.contains(&format!("\"{k}\"")))
        || text.contains("\"grace\"");
    if !carries {
        return None;
    }
    let mut v: Value = serde_json::from_str(text).ok()?;
    for_people(&mut v);
    serde_json::to_string_pretty(&v).ok()
}

#[cfg(test)]
#[path = "billing_record_tests.rs"]
mod tests;
