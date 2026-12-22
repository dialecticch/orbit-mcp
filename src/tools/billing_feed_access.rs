//! Paid feeds follow the confirmed plan.
//!
//! When a billing read confirms the plan covers a feed marked lapsed, Orbit
//! fetches that feed again at once through the signature-verifying client the
//! poller uses, at most once per the package's `feed_s`. If the curator still
//! refuses, the note matches the plan state: "paid, no new payment is needed"
//! only for a current paid plan. A feed is usable only once a verified payload
//! arrives. The same confirmation lifts the pause on a refused feed's requests
//! (`crate::feed::hold`).
use super::Service;
use serde_json::{Value, json};

/// Which state the confirmed plan is in, for the refused-feed note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirmed {
    /// Paid and not yet due.
    Paid,
    /// Paid, and the next payment is due (grace).
    Due,
    /// Access the curator grants without a payment.
    Granted,
}

impl Confirmed {
    pub(crate) fn of(plan: &crate::onboard::paid_progress::Plan) -> Option<Self> {
        use crate::onboard::paid_progress::Plan;
        match plan {
            Plan::Current { .. } => Some(Self::Paid),
            Plan::Due { .. } => Some(Self::Due),
            Plan::Granted(_) => Some(Self::Granted),
            _ => None,
        }
    }

    /// Only a plan that entitles this caller now (paid and not yet due, or
    /// granted) lifts a paused feed; a due plan does not.
    pub(crate) fn entitles(self) -> bool {
        matches!(self, Self::Paid | Self::Granted)
    }

    /// The note when the curator's feed still refuses.
    pub(crate) fn still_refused(self) -> &'static str {
        match self {
            Self::Paid => {
                "Your plan is paid, but the curator's feed still refuses access for these \
                 packages. No new payment is needed. Orbit asks again later, waiting a little longer \
                 each time (up to 6 hours), and straight away when billing changes."
            }
            Self::Granted => {
                "Your access is provided by the curator, but its feed still refuses access for \
                 these packages. Orbit asks again later, waiting a little longer each time (up to 6 \
                 hours), and straight away when billing changes."
            }
            Self::Due => {
                "The curator's feed still refuses access for these packages. Your plan's next \
                 payment is due; the billing line says what to do."
            }
        }
    }
}

/// The packages of `curator` installed for `machine` whose plan `rank` covers
/// them (`min_tier` at or below it, or none declared).
fn covered<'a>(
    installed: &'a [crate::packages::registry::InstalledPackage],
    curator: &str,
    rank: usize,
) -> Vec<&'a crate::packages::registry::InstalledPackage> {
    installed
        .iter()
        .filter(|p| p.manifest.curator.id == curator)
        .filter(|p| {
            crate::packages::declared_min_tier(&p.manifest)
                .as_deref()
                .map(crate::packages::tier_rank)
                .is_none_or(|need| need.is_some_and(|need| need <= rank))
        })
        .collect()
}

impl Service {
    /// Lift the hold on each feed of `curator` on `machine` that the plan,
    /// confirmed at `rank`, covers. Returns how many were held.
    pub(crate) fn resume_covered_feeds(&self, machine: &str, curator: &str, rank: usize) -> usize {
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        covered(&installed, curator, rank)
            .into_iter()
            .filter(|p| self.inner.feed.holds().resume(machine, &p.package_id, now))
            .count()
    }

    /// Fetch again each feed of `curator` on `machine` that is marked lapsed
    /// while the plan, confirmed at `rank`, covers it. `Null` when no such
    /// feed was lapsed; otherwise each package and whether it is open now.
    pub(crate) async fn reopen_paid_feeds(
        &self,
        machine: &str,
        curator: &str,
        rank: usize,
        plan: Confirmed,
    ) -> Value {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return Value::Null;
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return Value::Null;
        };
        // A plan that entitles this caller now lifts the pause on the feeds it
        // covers; due or in grace, the pause stands.
        if plan.entitles() {
            self.resume_covered_feeds(machine, curator, rank);
        }
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        let mut rows = Vec::new();
        for pkg in covered(&installed, curator, rank) {
            let lapsed = |s: &Self| {
                s.inner
                    .feed
                    .get(machine, &pkg.package_id)
                    .is_some_and(|f| f.lapsed.is_some())
            };
            if !lapsed(self) {
                continue;
            }
            let key = (machine.to_string(), pkg.package_id.clone());
            let last = self
                .inner
                .feed_inline_attempts
                .lock()
                .unwrap()
                .get(&key)
                .copied();
            let feed_s = super::feed_period_s(pkg, chain_id);
            if last.is_none_or(|at| now.saturating_sub(at) > feed_s as i64)
                && let Some(client) =
                    super::feed_client_for(chain_id, pkg, &self.inner.credentials, cfg.safe)
            {
                self.inner
                    .feed_inline_attempts
                    .lock()
                    .unwrap()
                    .insert(key, now);
                // Best effort: a refusal leaves the lapse marked, and is
                // reported below; a verified payload clears it.
                let _ = client.poll_feed(machine, &self.inner.feed).await;
            }
            rows.push(json!({
                "package_id": pkg.package_id,
                "open": !lapsed(self),
            }));
        }
        if rows.is_empty() {
            return Value::Null;
        }
        let refused = rows.iter().any(|r| r["open"] == false);
        let mut out = json!({ "packages": rows });
        if refused {
            out["note"] = json!(plan.still_refused());
        }
        out
    }
}

#[cfg(test)]
#[path = "billing_feed_access_tests.rs"]
pub(crate) mod tests;
