//! Pluggable policy inputs: market-data staleness and curator severity, with
//! file/static sources for tests and unconfigured machines.

use std::path::PathBuf;

use serde::Serialize;

use crate::policy::mandate::Mandate;

/// How feed staleness applies to one action's scope: the merged age of the
/// governing feeds, and whether a curator feed is expected at all.
/// `expects_feed = false` (content-only packages) makes the staleness rules
/// inert even under `require_market_data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedView {
    pub age_s: Option<u64>,
    pub expects_feed: bool,
    /// A package feed declares this position and serves a feed. Separates
    /// "a curator owes us data and we have none" (fail closed) from "nobody
    /// serves this position" (no freshness demanded).
    pub governed: bool,
}

/// Market-data staleness input. Stub reads `mcp.staleness_file` JSON:
/// `{"<machine>": {"age_s": 7200}}`. `None` = no feed configured at all.
pub trait StalenessSource: Send + Sync {
    fn feed_age_s(&self, machine: &str) -> Option<u64>;

    /// Scope-aware view: per-position resolution through package provenance.
    /// The default is one machine-wide age, with a feed always expected.
    fn feed_view(&self, machine: &str, _position_id: Option<&str>) -> FeedView {
        FeedView {
            age_s: self.feed_age_s(machine),
            expects_feed: true,
            governed: false,
        }
    }
}

pub struct FileStaleness {
    pub path: Option<PathBuf>,
}

impl StalenessSource for FileStaleness {
    fn feed_age_s(&self, machine: &str) -> Option<u64> {
        let path = self.path.as_ref()?;
        let raw = std::fs::read_to_string(path).ok()?;
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        v.get(machine)?.get("age_s")?.as_u64()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StalenessTier {
    /// No feed configured and none required — staleness rules inert.
    None,
    Fresh,
    L1,
    L2,
}

pub fn staleness_tier(m: &Mandate, age: Option<u64>) -> StalenessTier {
    match age {
        None if !m.staleness.require_market_data => StalenessTier::None,
        // Feed required but absent: treat as maximally stale.
        None => StalenessTier::L2,
        Some(a) if a < m.staleness.l1_after_s => StalenessTier::Fresh,
        Some(a) if a < m.staleness.l2_after_s => StalenessTier::L1,
        Some(_) => StalenessTier::L2,
    }
}

/// Tier for a scope-resolved [`FeedView`]. When no curator feed is expected
/// for this scope (content-only governance), staleness is inert regardless of
/// `require_market_data` — demanding a feed nobody serves would brick
/// machines that price via their own oracle routes.
///
/// A governed feed that has never reported (`age_s: None`) is maximally stale,
/// regardless of `require_market_data`.
pub fn effective_tier(m: &Mandate, view: FeedView) -> StalenessTier {
    if !view.expects_feed {
        return StalenessTier::None;
    }
    match view.age_s {
        // A governing feed that has never reported is maximally stale;
        // fail closed regardless of `require_market_data`.
        None if view.governed => StalenessTier::L2,
        age => staleness_tier(m, age),
    }
}

/// L1 is a hard deny of increases, not a review gate.
pub fn l1_staleness_effect() -> &'static str {
    "no position increases"
}

/// Hold and ExitOnly share this L2 effect.
pub fn l2_staleness_effect() -> &'static str {
    "no position increases (exits still run)"
}

/// Machine-wide readiness: is the curator feed serving fresh data?
///
/// Same producer as the engine (`effective_tier` over a [`FeedView`]).
/// `None` means no curator feed is expected (content-only / feedless) —
/// readiness must not treat that as stale, and must not call it fresh data
/// either: the caller maps `None` to "this check does not apply".
pub fn curator_feed_fresh(m: &Mandate, view: FeedView) -> Option<bool> {
    if !view.expects_feed {
        return None;
    }
    Some(matches!(effective_tier(m, view), StalenessTier::Fresh))
}

/// Curator severity signal. Enforcement semantics are fixed:
/// caution → no increases; exit/blacklist → exit-only, exits cadence-exempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Normal,
    Caution,
    Exit,
    Blacklist,
}

/// Severity plus its provenance: a verified curator signal ("wait for the
/// market") is kept distinct from a fail-closed no-data default ("check the
/// feed") so a deny can say which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeverityResolution {
    /// A verified curator payload produced this level. A definite signal.
    Curator(Severity),
    /// A governed position with NO verified payload (empty cache after a
    /// restart / one-shot CLI, feed down, subscription lapsed, sig failed).
    /// Fail-closed to Caution — but this is NOT a curator risk signal.
    NoVerifiedData { reason: String },
    /// A governing feed that is current serves nothing about this position
    /// ("silence is not consent"). Caution, told apart from a caution the
    /// curator serves so the refusal can say which.
    NotCovered,
    /// No feed governs this action (swap, ungoverned position) → Normal.
    Ungoverned,
    /// A restriction that cannot be proven lifted (a removed package's
    /// status, unreadable package records). Not a curator signal.
    Held { level: Severity, reason: String },
}

/// Strictness order of [`Severity`]: Normal < Caution < Exit < Blacklist.
pub fn rank(s: Severity) -> u8 {
    match s {
        Severity::Normal => 0,
        Severity::Caution => 1,
        Severity::Exit => 2,
        Severity::Blacklist => 3,
    }
}

impl SeverityResolution {
    /// The effective level the policy enforces (fail-closed default intact).
    pub fn level(&self) -> Severity {
        match self {
            SeverityResolution::Curator(s) => *s,
            SeverityResolution::NoVerifiedData { .. } | SeverityResolution::NotCovered => {
                Severity::Caution
            }
            SeverityResolution::Ungoverned => Severity::Normal,
            SeverityResolution::Held { level, .. } => *level,
        }
    }
    /// A current governing feed is silent about the position (see
    /// [`SeverityResolution::NotCovered`]).
    pub fn not_covered(&self) -> bool {
        matches!(self, SeverityResolution::NotCovered)
    }

    /// `Some(reason)` when the caution is a fail-closed no-data default, not a
    /// curator signal — shapes the deny wording + code.
    pub fn unverified_reason(&self) -> Option<&str> {
        match self {
            SeverityResolution::NoVerifiedData { reason }
            | SeverityResolution::Held { reason, .. } => Some(reason),
            _ => None,
        }
    }
}

pub trait SeveritySource: Send + Sync {
    /// Severity for one action. `position_id` is `None` for machine-scoped
    /// actions (swaps): the curator feed rates POSITIONS, so a blacklisted
    /// vault must not freeze an unrelated swap.
    fn severity(&self, machine: &str, position_id: Option<&str>) -> Severity;

    /// The same decision with its provenance. The default treats every result
    /// as a curator signal; the feed source overrides it to mark no-data.
    fn severity_resolution(&self, machine: &str, position_id: Option<&str>) -> SeverityResolution {
        SeverityResolution::Curator(self.severity(machine, position_id))
    }

    /// When the curator refused a feed governing this position (HTTP 402), the
    /// one sentence saying so and pointing to billing. `None` for a static source.
    fn feed_refusal(&self, _machine: &str, _position_id: Option<&str>) -> Option<String> {
        None
    }
}

/// Fixed severity, machine-wide. The real source is the curator data feed
/// (`crate::feed::FeedCache`); this remains for tests and for machines with
/// no feed configured.
pub struct StaticSeverity(pub Severity);

impl StaticSeverity {
    /// `ORBIT_SEVERITY_OVERRIDE` is a dev-only escape hatch: outside dev mode an
    /// env var must never forge or suppress a curator's severity.
    pub fn from_env(dev_mode: bool) -> Self {
        if !dev_mode {
            if std::env::var("ORBIT_SEVERITY_OVERRIDE").is_ok() {
                tracing::warn!(
                    "ORBIT_SEVERITY_OVERRIDE is set but IGNORED outside --dev: severity comes from the curator feed"
                );
            }
            return Self(Severity::Normal);
        }
        let s = std::env::var("ORBIT_SEVERITY_OVERRIDE").unwrap_or_default();
        Self(match s.as_str() {
            "caution" => Severity::Caution,
            "exit" => Severity::Exit,
            "blacklist" => Severity::Blacklist,
            _ => Severity::Normal,
        })
    }
}

impl SeveritySource for StaticSeverity {
    fn severity(&self, _machine: &str, _position_id: Option<&str>) -> Severity {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::mandate::parse_mandate;

    fn mandate() -> Mandate {
        parse_mandate(
            r#"
[mandate]
version = 1
machine = "m"
[caps]
per_tx = "500"
daily_deployment = "2000"
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[staleness]
l1_after_s = 3600
l2_after_s = 21600
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#,
        )
        .unwrap()
    }

    /// A governed feed with `age_s: None` is maximally stale even when
    /// `require_market_data` is false.
    #[test]
    fn a_governed_feed_that_never_reported_is_maximally_stale() {
        let m = mandate(); // require_market_data = false (the default)
        assert!(!m.staleness.require_market_data);

        let governed_dark = FeedView {
            age_s: None,
            expects_feed: true,
            governed: true,
        };
        assert_eq!(
            effective_tier(&m, governed_dark),
            StalenessTier::L2,
            "a curator that owes us data and has never reported must fail CLOSED"
        );

        // A position nobody serves is not dragged closed with it.
        let ungoverned = FeedView {
            age_s: None,
            expects_feed: true,
            governed: false,
        };
        assert_eq!(effective_tier(&m, ungoverned), StalenessTier::None);

        // Content-only governance stays inert (on-chain oracle routes).
        let content_only = FeedView {
            age_s: None,
            expects_feed: false,
            governed: false,
        };
        assert_eq!(effective_tier(&m, content_only), StalenessTier::None);

        // A governed feed that HAS reported is graded on its real age.
        let fresh = FeedView {
            age_s: Some(10),
            expects_feed: true,
            governed: true,
        };
        assert_eq!(effective_tier(&m, fresh), StalenessTier::Fresh);
    }

    #[test]
    fn tier_mapping() {
        let m = mandate();
        assert_eq!(staleness_tier(&m, None), StalenessTier::None);
        assert_eq!(staleness_tier(&m, Some(0)), StalenessTier::Fresh);
        assert_eq!(staleness_tier(&m, Some(3_599)), StalenessTier::Fresh);
        assert_eq!(staleness_tier(&m, Some(3_600)), StalenessTier::L1);
        assert_eq!(staleness_tier(&m, Some(21_600)), StalenessTier::L2);
        let mut req = m.clone();
        req.staleness.require_market_data = true;
        assert_eq!(staleness_tier(&req, None), StalenessTier::L2);
    }

    /// Readiness and the engine share `effective_tier`. Content-only is N/A,
    /// not "stale"; a governed dark feed is not fresh even when the mandate
    /// leaves `require_market_data` off.
    #[test]
    fn curator_feed_fresh_matches_the_engine() {
        let m = mandate();
        assert!(!m.staleness.require_market_data);

        assert_eq!(
            curator_feed_fresh(
                &m,
                FeedView {
                    age_s: None,
                    expects_feed: false,
                    governed: false,
                }
            ),
            None,
            "content-only: no curator feed to wait on"
        );
        assert_eq!(
            curator_feed_fresh(
                &m,
                FeedView {
                    age_s: None,
                    expects_feed: true,
                    governed: true,
                }
            ),
            Some(false),
            "governed never-polled is L2, not inert"
        );
        assert_eq!(
            curator_feed_fresh(
                &m,
                FeedView {
                    age_s: Some(10),
                    expects_feed: true,
                    governed: true,
                }
            ),
            Some(true)
        );
        assert_eq!(
            curator_feed_fresh(
                &m,
                FeedView {
                    age_s: None,
                    expects_feed: true,
                    governed: false,
                }
            ),
            Some(false),
            "ungoverned with no age is not serving fresh data — even if the \
             engine's staleness block is inert"
        );
    }

    #[test]
    fn transition_copy_does_not_invent_a_review_gate_or_an_l2_split() {
        assert_eq!(l1_staleness_effect(), "no position increases");
        assert!(
            !l1_staleness_effect().contains("confirmation"),
            "L1 is a deny, not a review: {}",
            l1_staleness_effect()
        );
        assert_eq!(
            l2_staleness_effect(),
            "no position increases (exits still run)"
        );
        for s in [l1_staleness_effect(), l2_staleness_effect()] {
            assert!(
                !s.contains("hold") && !s.contains("exit_only"),
                "Hold and ExitOnly must not appear as different L2 effects: {s}"
            );
        }
    }
}
