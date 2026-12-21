//! The acting Orbit's own renewal check: the safety net under the agent's routine.
//!
//! Every six hours plus a random jitter, the ACTING process (never an
//! observing one, never a one-shot CLI) checks each Base payer Safe:
//!
//! - with the owner's signed `global.auto_renew` consent in the active
//!   mandate, it runs exactly `renew_subscription` — the same billing read,
//!   payment source, limits, consent and once-per-period record;
//! - without it, it only reads billing (passive, nothing collected) to tell
//!   the owner when a renewal is due and needs them.
//!
//! One log line per decision (not due / renewed / pending / blocked, with the
//! reason). The last decision and the next check are kept in a small file in
//! the state directory, which `health_check` shows. A renewal that is due and
//! blocked for a reason the owner must act on (no consent, a price or period
//! change, not enough USDC) becomes one plain owner notice there, and is sent
//! once to the watchdog's webhook when the owner configured one.

use super::Service;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How often the acting process checks renewal.
pub(crate) const CHECK_EVERY_S: u64 = 6 * 60 * 60;
/// The most the random jitter adds to [`CHECK_EVERY_S`], so many Orbits do
/// not reach the curator at the same moment.
pub(crate) const JITTER_MAX_S: u64 = 30 * 60;

/// The jitter for one random draw: `0..=JITTER_MAX_S`.
pub(crate) fn jitter_s(draw: u64) -> u64 {
    draw % (JITTER_MAX_S + 1)
}

/// The wait until the next check for one random draw.
pub(crate) fn next_delay_s(draw: u64) -> u64 {
    CHECK_EVERY_S + jitter_s(draw)
}

/// One Safe's latest decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SafeDecision {
    /// `not_due` | `renewed` | `pending` | `blocked`.
    pub decision: String,
    /// `renew_subscription`'s own status, or `no_consent` / `unread`.
    pub status: String,
    pub reason: String,
    pub at_unix: i64,
    /// The plain line for the owner, only while a due renewal is blocked on
    /// something the owner must do.
    #[serde(default)]
    pub owner_notice: Option<String>,
    /// The notice was already sent to the owner's webhook.
    #[serde(default)]
    pub notified: bool,
    /// The curator and plan the notice is about, when the check could name both. Only a
    /// payment recorded for exactly these clears the notice before the next check.
    #[serde(default)]
    pub curator: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WatchState {
    pub last_check_unix: Option<i64>,
    pub next_check_unix: Option<i64>,
    #[serde(default)]
    pub safes: BTreeMap<String, SafeDecision>,
}

fn path(state: &Path) -> PathBuf {
    state.join("subscription-renewal-check.json")
}

pub(crate) fn load(state: &Path) -> WatchState {
    std::fs::read(path(state))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn save_for_test(state: &Path, s: &WatchState) {
    save(state, s)
}

fn save(state: &Path, s: &WatchState) {
    let saved = serde_json::to_vec(s)
        .map_err(|e| e.to_string())
        .and_then(|b| crate::perms::write_private(&path(state), &b).map_err(|e| e.to_string()));
    if let Err(error) = saved {
        tracing::warn!(%error, "subscription renewal check: its state could not be saved");
    }
}

/// The plain owner notices.
///
/// Without consent the notice is worded from the plan's state, from the same
/// billing decision as `get_billing_status`'s `plan.status`: see
/// [`notice_without_consent`]. This one is the fallback when that state is
/// not reported.
pub(crate) const NOTICE_NO_CONSENT: &str = "Your plan's renewal needs your approval, because \
     automatic renewal isn't turned on. Your agent can show you the price.";
/// The plan has ended (billing: "Your paid plan has ended").
pub(crate) const NOTICE_ENDED: &str = "Your paid plan has ended. Automatic renewal isn't turned \
     on, so renewing it needs your approval. Your agent can show you the price.";
pub(crate) const NOTICE_TERMS: &str = "Your plan didn't renew automatically because its plan, \
     price or period is no longer what you approved. It needs your approval to renew. Your agent \
     can show you the new terms.";
pub(crate) const NOTICE_APPROVAL: &str = "Your plan didn't renew automatically this time. It \
     needs your approval to renew. Your agent can show you the price.";
pub(crate) const NOTICE_FIRST: &str = "Your plan's next renewal needs your approval this \
     once. After that, renewals are automatic. Your agent can show you the price.";
pub(crate) const NOTICE_ALLOWANCE: &str = "Your plan didn't renew automatically, and a payment \
     approval for one period may still be open on the Safe on Base that pays for it. It needs \
     your review. Your agent can show you the details.";
pub(crate) const NOTICE_FUNDS: &str = "Your plan didn't renew automatically: the Safe on Base \
     that pays for it doesn't hold enough USDC. Add funds so it can renew.";

/// A decision, as (decision, status, reason, owner notice).
pub(crate) type Classified = (&'static str, String, String, Option<String>);

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `renew_subscription`'s answer as one decision. Pure.
pub(crate) fn classify(answer: &Value) -> Classified {
    let status = answer["status"].as_str().unwrap_or("unknown").to_string();
    let reason = match text(&answer["reason"]) {
        r if r.is_empty() => text(&answer["next"]),
        r => r,
    };
    let funds_short = answer["funds"]["status"] == "short";
    match status.as_str() {
        "not_due" => ("not_due", status, reason, None),
        "renewed" => ("renewed", status, reason, None),
        // `in_progress`: another renewal for this Safe holds the lock.
        // The plan couldn't be read; retried, no alarm yet.
        "payment_pending" | "payment_unconfirmed" | "in_progress" | "unconfirmed" => {
            ("pending", status, reason, None)
        }
        "no_consent" => (
            "blocked",
            status,
            reason,
            Some(NOTICE_NO_CONSENT.to_string()),
        ),
        "needs_owner" => {
            let base = match (answer["code"].as_str(), reason.as_str()) {
                (Some("allowance_standing"), _) => NOTICE_ALLOWANCE,
                (Some("curator_not_due"), _) => NOTICE_APPROVAL,
                (_, crate::onboard::auto_renew::FIRST_NEEDS_OWNER) => NOTICE_FIRST,
                (_, crate::onboard::auto_renew::UNREADABLE_RECORD) => NOTICE_APPROVAL,
                _ => NOTICE_TERMS,
            };
            let notice = if funds_short {
                format!("{base} The Safe on Base that pays for it also needs more USDC.")
            } else {
                base.to_string()
            };
            ("blocked", status, reason, Some(notice))
        }
        // One fixed line, so a balance that moves does not re-send it; the
        // amounts stay in `reason` for the agent.
        "funds_short" => ("blocked", status, reason, Some(NOTICE_FUNDS.to_string())),
        "not_collected" => {
            let short = answer["collection"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| c["collect"]["outcome"] == "balance_insufficient");
            let reason = if reason.is_empty() {
                "the curator did not collect this renewal".into()
            } else {
                reason
            };
            (
                "blocked",
                status,
                reason,
                short.then(|| NOTICE_FUNDS.to_string()),
            )
        }
        // The issuer did not answer; nothing is wrong with the plan.
        // Retried on the next check, with no notice and no alarm.
        "approval_unavailable" if answer["code"] == "issuer_unavailable" => {
            ("pending", status, reason, None)
        }
        // Not the owner's to fix (an approval that could not be prepared, a
        // request that was not sent): logged and retried on the next check.
        _ => ("blocked", status, reason, None),
    }
}

/// "20 Oct 2026" from a billing date, or `None`.
fn day(v: &Value) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.format("%-d %b %Y").to_string())
}

/// The owner notice for one curator's billing entry without consent, worded
/// from its `plan.status`, the same decision billing's own line is read from.
/// `(severity, notice)`; `None` when nothing is due. Pure.
///
/// - `ended`: the plan has ended;
/// - `due`: the payment date has passed and the plan is still on;
/// - `current` with the renewal window open: the payment is due soon;
/// - `current` otherwise: nothing to say.
pub(crate) fn notice_without_consent(entry: &Value) -> Option<(u8, String)> {
    const NEEDS_YOU: &str = "Automatic renewal isn't turned on, so this renewal needs your \
         approval. Your agent can show you the price.";
    let plan = &entry["plan"];
    let due = entry["renewal"]["due"] == true;
    let on = |key: &str| day(&plan[key]);
    match plan["status"].as_str() {
        // A plan with no paid period reported has nothing to renew.
        Some("ended") if due => Some((3, NOTICE_ENDED.to_string())),
        Some("due") if due => Some((
            2,
            match on("next_payment_due") {
                Some(was) => format!("Your plan's payment was due on {was}. {NEEDS_YOU}"),
                None => format!("Your plan's payment date has passed. {NEEDS_YOU}"),
            },
        )),
        Some("current") if due => Some((
            1,
            match on("next_payment_due") {
                Some(at) => format!("Your plan's next payment is due on {at}. {NEEDS_YOU}"),
                None => format!("Your plan's next payment is due soon. {NEEDS_YOU}"),
            },
        )),
        Some(_) => None,
        // Not reported: the renewal block alone says whether it is due.
        None => due.then(|| (0, NOTICE_NO_CONSENT.to_string())),
    }
}

/// Without consent: a renewal due in this billing answer is a notice; nothing
/// is ever collected. Pure.
pub(crate) fn classify_without_consent(billing: &Value) -> Classified {
    // The most pressing state when several curators answer.
    let notice = billing["curators"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(notice_without_consent)
        .max_by_key(|(severity, _)| *severity);
    if let Some((_, notice)) = notice {
        (
            "blocked",
            "no_consent".into(),
            "renewal is due and the mandate has no automatic-renewal consent".into(),
            Some(notice),
        )
    } else {
        (
            "not_due",
            "no_consent".into(),
            "no renewal is due; the mandate has no automatic-renewal consent".into(),
            None,
        )
    }
}

/// [`record_about`] for a decision whose curator and plan are not named.
#[cfg(test)]
pub(crate) fn record(
    state: &mut WatchState,
    safe: &str,
    c: Classified,
    now: i64,
) -> Option<String> {
    record_about(state, safe, c, None, now)
}

/// Record `c` for `safe` in `state`, with the (curator, plan) it is about when the check
/// could name both. Returns the notice to send to the owner's webhook, only the first time it
/// is raised (once per episode: a decision without a notice clears it, so a later block is told
/// again).
pub(crate) fn record_about(
    state: &mut WatchState,
    safe: &str,
    c: Classified,
    about: Option<(String, String)>,
    now: i64,
) -> Option<String> {
    let (decision, status, reason, notice) = c;
    let (curator, tier) = about.unzip();
    let before = state.safes.get(safe);
    let already = before.is_some_and(|b| b.notified && b.owner_notice == notice);
    let send = notice.clone().filter(|_| !already);
    state.safes.insert(
        safe.to_string(),
        SafeDecision {
            decision: decision.to_string(),
            status,
            reason,
            at_unix: now,
            notified: notice.is_some(),
            owner_notice: notice,
            curator,
            tier,
        },
    );
    send
}

/// Orbit recorded a collected payment for `safe`'s `tier` plan with `curator`, paid at
/// `paid_at`: a standing owner notice about that same curator and plan, raised before that
/// payment, no longer describes it, and is cleared here instead of at the next check. A notice
/// about another plan or curator, one whose plan the check could not name, and one raised at
/// or after the payment are left for the next check.
pub(crate) fn payment_recorded(
    state_dir: &Path,
    safe: &str,
    curator: &str,
    tier: &str,
    paid_at: i64,
    now: i64,
) {
    let mut state = load(state_dir);
    let about_this = state.safes.get(safe).is_some_and(|d| {
        d.owner_notice.is_some()
            && d.curator.as_deref() == Some(curator)
            && d.tier.as_deref() == Some(tier)
            && paid_at > d.at_unix
    });
    if !about_this {
        return;
    }
    record_about(
        &mut state,
        safe,
        (
            "renewed",
            "renewed".into(),
            "a payment for this plan was recorded".into(),
            None,
        ),
        Some((curator.to_string(), tier.to_string())),
        now,
    );
    save(state_dir, &state);
}

fn moment(t: Option<i64>) -> Value {
    t.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|d| json!(d.to_rfc3339()))
        .unwrap_or(Value::Null)
}

/// `health_check.renewal`: the last decision per Safe, the next check, and
/// the owner notice when one stands. `None` before the first check.
pub(crate) fn health_view(state_dir: &Path) -> Option<Value> {
    health_view_at(state_dir, chrono::Utc::now().timestamp())
}

/// A planned check whose time has passed (no acting Orbit was running then)
/// is reported as due, never as a past "next" time.
pub(crate) const NEXT_CHECK_DUE: &str =
    "The next renewal check is due and runs shortly after Orbit is running again.";

/// [`health_view`] at `now`.
pub(crate) fn health_view_at(state_dir: &Path, now: i64) -> Option<Value> {
    let s = load(state_dir);
    s.last_check_unix?;
    let overdue = s.next_check_unix.is_some_and(|at| at <= now);
    let notices: Vec<&str> = s
        .safes
        .values()
        .filter_map(|d| d.owner_notice.as_deref())
        .collect();
    let mut v = json!({
        "last_check": moment(s.last_check_unix),
        "next_check": if overdue { Value::Null } else { moment(s.next_check_unix) },
        "safes": s.safes.iter().map(|(safe, d)| json!({
            "safe": safe,
            "decision": d.decision,
            "status": d.status,
            "reason": d.reason,
            "at": moment(Some(d.at_unix)),
        })).collect::<Vec<_>>(),
    });
    if overdue {
        v["next_check_due"] = json!(NEXT_CHECK_DUE);
    }
    if let Some(first) = notices.first() {
        // One plain line: the same notice for several Safes is said once.
        let mut unique: Vec<&str> = Vec::new();
        for n in &notices {
            if !unique.contains(n) {
                unique.push(n);
            }
        }
        v["owner_notice"] = json!(if unique.len() == 1 {
            first.to_string()
        } else {
            unique.join(" ")
        });
    }
    Some(v)
}

/// The owner's existing notification channel: the watchdog's webhook, when
/// configured. No new channel is invented.
fn owner_webhook(state_dir: &Path) -> Option<String> {
    let file = crate::watchdog_runtime::directory(state_dir).join("watchdog.toml");
    let bytes = crate::watchdog_config::read(&file).ok()?;
    crate::watchdog_config::parse(&bytes).ok()?.webhook_url
}

/// Best effort, bounded and off the check's path; the URL is never logged.
fn notify_owner(state_dir: &Path, safe: &str, notice: &str) {
    let Some(url) = owner_webhook(state_dir) else {
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let body = json!({
        "source": "orbit",
        "machine": safe,
        "event": "subscription_renewal_needed",
        "message": notice,
    });
    let safe = safe.to_string();
    handle.spawn(async move {
        let Ok(client) = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
        else {
            return;
        };
        match client.post(&url).json(&body).send().await {
            Ok(r) => tracing::info!(safe, status = %r.status(), "renewal notice sent to the owner's webhook"),
            Err(e) => tracing::warn!(
                safe,
                error = %crate::redact::url(&e.to_string()),
                "renewal notice: the owner's webhook did not answer"
            ),
        }
    });
}

/// One background loop per process.
static SPAWNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Service {
    /// This process holds the acting role (not observing, not a one-shot).
    pub(crate) fn renewal_check_may_act(&self) -> bool {
        matches!(
            *self.inner.lock_role.read().unwrap(),
            Some(crate::single_instance::Role::Acting { .. })
        )
    }

    /// Start the six-hourly renewal check. Called with the acting role's
    /// other background work; a second call is a no-op.
    pub(crate) fn spawn_renewal_watch(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if SPAWNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // One try at start-up for a waiting Terms acceptance, after the
        // same jitter, so upgraded installs don't all post at once.
        let first = self.clone();
        handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(jitter_s(rand::random()))).await;
            if first.renewal_check_may_act() {
                first.spawn_terms_flush();
            }
        });
        let svc = self.clone();
        handle.spawn(async move {
            loop {
                let now = chrono::Utc::now().timestamp();
                // The cadence holds across restarts: a check another run of
                // this Orbit already made is not repeated before its time.
                let state_dir = svc.settings().state_dir();
                let mut state = load(&state_dir);
                let wait = match state.next_check_unix {
                    Some(at) if at > now => (at - now) as u64,
                    _ => {
                        // A missed check gets its new time on record,
                        // so health_check never shows a past one.
                        let wait = jitter_s(rand::random());
                        if state.last_check_unix.is_some() {
                            state.next_check_unix = Some(now + wait as i64);
                            save(&state_dir, &state);
                        }
                        wait
                    }
                };
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                svc.renewal_check_once().await;
                // A Terms acceptance still waiting goes out with the tick.
                if svc.renewal_check_may_act() {
                    svc.spawn_terms_flush();
                }
            }
        });
    }

    /// One check of every Base payer Safe. Does nothing outside the acting
    /// role. Returns the decisions it recorded.
    pub(crate) async fn renewal_check_once(&self) -> Vec<(String, SafeDecision)> {
        if !self.renewal_check_may_act() {
            tracing::debug!("subscription renewal check skipped: this process is not acting");
            return Vec::new();
        }
        let state_dir = self.settings().state_dir();
        let machines: Vec<String> = self
            .settings()
            .machines
            .keys()
            .filter(|m| self.subscription_payer(m).is_ok())
            .cloned()
            .collect();
        let mut decided = Vec::new();
        for machine in machines {
            let now = chrono::Utc::now().timestamp();
            let (classified, tier) = self.renewal_decision(&machine).await;
            let about = self.notice_curator(&machine).zip(tier);
            let (decision, status, reason) = (classified.0, &classified.1, &classified.2);
            if decision == "blocked" {
                tracing::warn!(safe = %machine, decision, status = %status, reason = %crate::redact::scrub(reason), "subscription renewal check");
            } else {
                tracing::info!(safe = %machine, decision, status = %status, reason = %crate::redact::scrub(reason), "subscription renewal check");
            }
            let renewed = decision == "renewed";
            let mut state = load(&state_dir);
            if let Some(notice) = record_about(&mut state, &machine, classified, about, now) {
                notify_owner(&state_dir, &machine, &notice);
            }
            save(&state_dir, &state);
            if let Some(d) = state.safes.get(&machine) {
                decided.push((machine.clone(), d.clone()));
            }
            if renewed {
                // The existing billing-change path: a reconciling billing read
                // records the new period and reopens the paid feeds it covers.
                let _ = self
                    .billing_status(
                        super::BillingStatusArgs {
                            machine: Some(machine.clone()),
                            refresh_index: Some(true),
                        },
                        false,
                    )
                    .await;
            }
        }
        let now = chrono::Utc::now().timestamp();
        let mut state = load(&state_dir);
        state.last_check_unix = Some(now);
        state.next_check_unix = Some(now + next_delay_s(rand::random()) as i64);
        save(&state_dir, &state);
        decided
    }

    /// The curator a renewal notice for this Safe is about: the one curator its installed
    /// packages name. `None` when there is none or more than one.
    fn notice_curator(&self, machine: &str) -> Option<String> {
        let mut ids: Vec<String> = self
            .inner
            .packages
            .list(machine)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.manifest.curator.id)
            .collect();
        ids.sort();
        ids.dedup();
        (ids.len() == 1).then(|| ids.remove(0))
    }

    /// The decision, and the plan (tier) it is about when one is named.
    async fn renewal_decision(&self, machine: &str) -> (Classified, Option<String>) {
        if let Some(signed) = self.renewal_consent(machine) {
            let classified = match self
                .renew_subscription(rmcp::handler::server::wrapper::Parameters(
                    super::renewal_tools::RenewSubscriptionArgs {
                        machine: Some(machine.to_string()),
                    },
                ))
                .await
            {
                Ok(r) => classify(&body(&r)),
                Err(e) => (
                    "blocked",
                    "unread".into(),
                    crate::redact::scrub(&e.message),
                    None,
                ),
            };
            return (classified, Some(signed.tier));
        }
        // No consent: a passive read only — never a collection.
        match self
            .billing_status(
                super::BillingStatusArgs {
                    machine: Some(machine.to_string()),
                    refresh_index: Some(false),
                },
                false,
            )
            .await
        {
            Ok(r) => {
                let billing = body(&r);
                let tier = billing["curators"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find_map(|c| c["renewal"]["tier"].as_str().map(str::to_string));
                (classify_without_consent(&billing), tier)
            }
            Err(e) => (
                (
                    "blocked",
                    "unread".into(),
                    crate::redact::scrub(&e.message),
                    None,
                ),
                None,
            ),
        }
    }
}

fn body(r: &rmcp::model::CallToolResult) -> Value {
    r.content
        .first()
        .and_then(|c| c.as_text())
        .and_then(|t| serde_json::from_str(&t.text).ok())
        .unwrap_or(Value::Null)
}
