//! The truth model: no boolean may be computed from data that failed to
//! parse. Unknown renders as unknown, everywhere.
//!
//! A surface that cannot complete a check must not answer with a benign
//! default (`unwrap_or(0)`, `unwrap_or(false)`, `unwrap_or(18)`). [`Tri`] makes
//! "unknown" a value the type system carries, so degradation is written on
//! purpose. `Unknown` always carries a reason; no constructor omits it.

use serde::{Deserialize, Serialize};

/// The wire sentinel for an unknown value.
///
/// Matches the string `portfolio::exposure::UNVERIFIABLE` and
/// `RootMatch::unverifiable()` emit. See `serde_output_is_stable`.
pub const UNVERIFIABLE: &str = "unverifiable";

/// A fact that may not be knowable.
///
/// Serialized untagged: `Tri::Known(x)` is a bare `x`, and `Tri::Unknown(why)`
/// is the reason string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Tri<T> {
    Known(T),
    /// Why the value could not be determined. Never empty.
    Unknown(String),
}

impl<T> Tri<T> {
    /// The only way to build an unknown; it requires a reason.
    pub fn unknown(why: impl Into<String>) -> Self {
        let why = why.into();
        debug_assert!(!why.trim().is_empty(), "Tri::unknown requires a reason");
        Tri::Unknown(if why.trim().is_empty() {
            UNVERIFIABLE.to_string()
        } else {
            why
        })
    }

    /// The bare sentinel, for surfaces whose reason travels in `warnings`.
    pub fn unverifiable() -> Self {
        Tri::Unknown(UNVERIFIABLE.to_string())
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Tri::Unknown(_))
    }

    /// The reason, when unknown.
    pub fn why(&self) -> Option<&str> {
        match self {
            Tri::Unknown(w) => Some(w.as_str()),
            Tri::Known(_) => None,
        }
    }

    pub fn known(&self) -> Option<&T> {
        match self {
            Tri::Known(v) => Some(v),
            Tri::Unknown(_) => None,
        }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Tri<U> {
        match self {
            Tri::Known(v) => Tri::Known(f(v)),
            Tri::Unknown(w) => Tri::Unknown(w),
        }
    }

    /// Convert a fallible read into a `Tri`, keeping the error as the reason.
    pub fn from_result<E: std::fmt::Display>(r: Result<T, E>, ctx: &str) -> Self {
        match r {
            Ok(v) => Tri::Known(v),
            Err(e) => Tri::unknown(format!("{ctx}: {e}")),
        }
    }
}

impl Tri<bool> {
    /// True only when known to be true. An unknown is never true.
    ///
    /// Use [`Tri::or_pessimistic`] where unknown must be treated as dangerous.
    pub fn is_true(&self) -> bool {
        matches!(self, Tri::Known(true))
    }

    /// Resolve an unknown to the safe side. Which default is safe depends on the
    /// question, so the caller passes it in.
    pub fn or_pessimistic(&self, unknown_means: bool) -> bool {
        match self {
            Tri::Known(v) => *v,
            Tri::Unknown(_) => unknown_means,
        }
    }
}

impl<T: std::fmt::Display> Tri<T> {
    /// Render for a human-facing string field.
    pub fn render(&self) -> String {
        match self {
            Tri::Known(v) => v.to_string(),
            Tri::Unknown(w) => w.clone(),
        }
    }
}

impl<T> From<T> for Tri<T> {
    fn from(v: T) -> Self {
        Tri::Known(v)
    }
}

/// The default is unknown, never a value.
impl<T> Default for Tri<T> {
    fn default() -> Self {
        Tri::Unknown("not determined (no value was ever supplied)".to_string())
    }
}

/// Declare a fact that only the declaring module can affirm.
///
/// The generated tuple struct has a private field, so only the producing
/// module can construct a definite yes-or-no. `unknown` and `Default` are open
/// to everyone. These facts are classified
/// [`crate::cross_surface::FactOrigin::ProducerEnforcedByType`].
///
/// Constructing a known value outside the producer must not compile:
///
/// ```compile_fail
/// use orbit_mcp::{setup::GasSufficiency, truth::Tri};
/// let _forged = GasSufficiency(Tri::Known(true));
/// ```
///
/// Declaring the fact unknown is open to everyone:
///
/// ```
/// use orbit_mcp::setup::GasSufficiency;
/// let honest = GasSufficiency::unknown("could not read the balance");
/// assert!(!honest.is_true());
/// ```
#[macro_export]
macro_rules! produced_fact {
    (
        $(#[$attr:meta])*
        $name:ident, absent = $absent:literal
    ) => {
        $(#[$attr])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name($crate::truth::Tri<bool>);

        impl Default for $name {
            /// Not determined; consumers treat `unknown` as not satisfied.
            fn default() -> Self {
                Self($crate::truth::Tri::unknown($absent))
            }
        }

        impl $name {
            /// Read the value. Reading is unrestricted; only affirming is not.
            pub fn as_tri(&self) -> &$crate::truth::Tri<bool> {
                &self.0
            }

            /// A definite yes; `unknown` is not.
            pub fn is_true(&self) -> bool {
                self.0.is_true()
            }

            /// Declares the fact undetermined.
            pub fn unknown(reason: impl Into<String>) -> Self {
                Self($crate::truth::Tri::Unknown(reason.into()))
            }

            /// Test-only constructor for fixtures that need a chosen state.
            #[cfg(test)]
            pub fn for_test(t: $crate::truth::Tri<bool>) -> Self {
                Self(t)
            }
        }
    };
}

// ── The status contract ─────────────────────────────────────────────────────

/// The one shape every status surface answers in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overall {
    Ready,
    NeedsAttention,
    Blocked,
    Unknown,
}

/// Something that must be acted on, with who acts and how.
///
/// Every refusal names an actor and an actionable remedy, and a third-party
/// actor carries a contact path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub what: String,
    pub why: String,
    /// `user` | `owner` | `operator` | `kit` | `makina` | `curator`.
    pub actor: String,
    pub next_action: String,
    /// REQUIRED when `actor` is a third party (`makina`, `curator`) — enforced
    /// by [`StatusReport::build`], not by review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

impl Issue {
    pub fn new(
        what: impl Into<String>,
        why: impl Into<String>,
        actor: impl Into<String>,
        next_action: impl Into<String>,
    ) -> Self {
        Self {
            what: what.into(),
            why: why.into(),
            actor: actor.into(),
            next_action: next_action.into(),
            contact: None,
        }
    }

    pub fn with_contact(mut self, contact: impl Into<String>) -> Self {
        self.contact = Some(contact.into());
        self
    }

    /// Actors that are neither the user nor Orbit, and therefore need a way
    /// to be reached.
    pub fn is_third_party(&self) -> bool {
        matches!(self.actor.as_str(), "makina" | "curator" | "provider")
    }
}

/// A fact that could not be determined. Never silently benign.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownFact {
    pub what: String,
    pub why_unknown: String,
}

impl UnknownFact {
    pub fn new(what: impl Into<String>, why_unknown: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            why_unknown: why_unknown.into(),
        }
    }
}

/// The status object. `overall` is derived from the contents by
/// [`StatusReport::build`]; no constructor lets a caller assert it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReport {
    pub overall: Overall,
    pub can_read: Tri<bool>,
    pub can_simulate: Tri<bool>,
    pub can_execute: Tri<bool>,
    pub owner_confirmation_available: Tri<bool>,
    pub blocking: Vec<Issue>,
    /// Measured, but worse than intended.
    pub degraded: Vec<Issue>,
    pub unknown: Vec<UnknownFact>,
    pub informational: Vec<Issue>,
}

/// The only way to build a [`StatusReport`].
#[derive(Debug, Default, Clone)]
pub struct StatusBuilder {
    can_read: Option<Tri<bool>>,
    can_simulate: Option<Tri<bool>>,
    can_execute: Option<Tri<bool>>,
    owner_confirmation_available: Option<Tri<bool>>,
    blocking: Vec<Issue>,
    degraded: Vec<Issue>,
    unknown: Vec<UnknownFact>,
    informational: Vec<Issue>,
}

impl StatusBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_read(mut self, v: Tri<bool>) -> Self {
        self.can_read = Some(v);
        self
    }
    pub fn can_simulate(mut self, v: Tri<bool>) -> Self {
        self.can_simulate = Some(v);
        self
    }
    pub fn can_execute(mut self, v: Tri<bool>) -> Self {
        self.can_execute = Some(v);
        self
    }
    pub fn owner_confirmation_available(mut self, v: Tri<bool>) -> Self {
        self.owner_confirmation_available = Some(v);
        self
    }
    pub fn blocking(mut self, i: Issue) -> Self {
        self.blocking.push(i);
        self
    }
    pub fn degraded(mut self, i: Issue) -> Self {
        self.degraded.push(i);
        self
    }
    pub fn unknown(mut self, u: UnknownFact) -> Self {
        self.unknown.push(u);
        self
    }
    pub fn informational(mut self, i: Issue) -> Self {
        self.informational.push(i);
        self
    }

    /// Derive `overall` and seal the report.
    ///
    /// Precedence: blocked > unknown > needs_attention > ready. A third-party
    /// issue with no contact path is promoted to a blocking entry.
    pub fn build(mut self) -> StatusReport {
        let mut synthesized = Vec::new();
        for i in self.blocking.iter().chain(self.degraded.iter()) {
            if i.is_third_party() && i.contact.is_none() {
                synthesized.push(Issue::new(
                    format!("no contact path for '{}'", i.what),
                    format!(
                        "this is owned by '{}' and carries no URL, ticket or route, so it cannot \
                         be escalated",
                        i.actor
                    ),
                    "kit",
                    "file this as an Orbit defect: a third-party stage must ship a contact path",
                ));
            }
        }
        self.blocking.extend(synthesized);

        let capabilities = [
            &self.can_read,
            &self.can_simulate,
            &self.can_execute,
            &self.owner_confirmation_available,
        ];
        let capability_unknown = capabilities
            .iter()
            .any(|c| c.as_ref().is_none_or(|t| t.is_unknown()));

        let overall = if !self.blocking.is_empty() {
            Overall::Blocked
        } else if capability_unknown || !self.unknown.is_empty() {
            Overall::Unknown
        } else if !self.degraded.is_empty() {
            Overall::NeedsAttention
        } else {
            Overall::Ready
        };

        // An unset capability is not `false` — it is unknown, and says why.
        let unset = |c: Option<Tri<bool>>, name: &str| {
            c.unwrap_or_else(|| Tri::unknown(format!("{name} was never determined")))
        };

        StatusReport {
            overall,
            can_read: unset(self.can_read, "can_read"),
            can_simulate: unset(self.can_simulate, "can_simulate"),
            can_execute: unset(self.can_execute, "can_execute"),
            owner_confirmation_available: unset(
                self.owner_confirmation_available,
                "owner_confirmation_available",
            ),
            blocking: self.blocking,
            degraded: self.degraded,
            unknown: self.unknown,
            informational: self.informational,
        }
    }
}

// ── NAV-unknown policy binding ──────────────────────────────────────────────

/// What an action does to the governed position, for the NAV-unknown rule.
///
/// Exits, repays and deleveraging are never blocked by a data or governance
/// defect; growing a position that cannot be measured is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExposureDirection {
    /// Deposits, borrows, leverage-up, entering a position.
    Increase,
    /// Withdrawals, repayments, deleveraging, closing a position.
    Decrease,
    /// Neither grows nor shrinks the governed exposure.
    Neutral,
}

/// The single decision function for "NAV could not be determined".
///
/// Returns `Some(reason)` when the action must be denied, `None` when it
/// proceeds.
pub fn nav_unknown_denial(nav: &Tri<impl Sized>, dir: ExposureDirection) -> Option<String> {
    let why = match nav {
        Tri::Known(_) => return None,
        Tri::Unknown(w) => w,
    };
    match dir {
        ExposureDirection::Increase => Some(format!(
            "NAV is unknown ({why}), and every NAV-relative cap divides by it. An increase \
             cannot be sized against a denominator that could not be read, so it is denied. \
             Exits, repayments and deleveraging remain permitted."
        )),
        // Exits, repayments and deleveraging are never blocked.
        ExposureDirection::Decrease | ExposureDirection::Neutral => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wire shape of `Tri` matches `RootMatch` and the NAV sentinel.
    #[test]
    fn serde_output_is_stable() {
        assert_eq!(
            serde_json::to_string(&Tri::Known(true)).unwrap(),
            "true",
            "a known bool must serialize as a bare bool"
        );
        assert_eq!(
            serde_json::to_string(&Tri::<bool>::unverifiable()).unwrap(),
            "\"unverifiable\"",
            "an unknown must serialize as the pre-existing sentinel string"
        );
        assert_eq!(
            serde_json::to_string(&Tri::Known("123.45".to_string())).unwrap(),
            "\"123.45\"",
            "a known string must be indistinguishable from a bare string"
        );
        // And it round-trips, which is what lets the guards read surfaces back.
        let back: Tri<bool> = serde_json::from_str("true").unwrap();
        assert_eq!(back, Tri::Known(true));
        let back: Tri<bool> = serde_json::from_str("\"unverifiable\"").unwrap();
        assert!(back.is_unknown());
    }

    #[test]
    fn unknown_is_never_true_and_never_reasonless() {
        let t = Tri::<bool>::unknown("rpc timeout reading paused()");
        assert!(!t.is_true(), "unknown must never read as true");
        assert!(
            !t.why().unwrap().is_empty(),
            "an unknown with no reason is unactionable"
        );
        // The pessimistic direction is the caller's to name, both ways.
        assert!(t.or_pessimistic(true), "unknown-means-dangerous honoured");
        assert!(!t.or_pessimistic(false), "unknown-means-safe honoured");
    }

    #[test]
    fn from_result_keeps_the_error_as_the_reason() {
        let r: Result<u64, String> = Err("connection refused".into());
        let t = Tri::from_result(r, "decimals()");
        assert!(t.is_unknown());
        assert!(
            t.why().unwrap().contains("connection refused"),
            "the cause must survive: got {:?}",
            t.why()
        );
        assert!(t.why().unwrap().contains("decimals()"), "and its context");
    }

    #[test]
    fn overall_is_derived_not_asserted() {
        let ready = StatusBuilder::new()
            .can_read(Tri::Known(true))
            .can_simulate(Tri::Known(true))
            .can_execute(Tri::Known(true))
            .owner_confirmation_available(Tri::Known(true))
            .build();
        assert_eq!(ready.overall, Overall::Ready);

        // One unknown fact outranks a clean bill of health.
        let unknown = StatusBuilder::new()
            .can_read(Tri::Known(true))
            .can_simulate(Tri::Known(true))
            .can_execute(Tri::Known(true))
            .owner_confirmation_available(Tri::Known(true))
            .unknown(UnknownFact::new("nav", "feed row failed to parse"))
            .build();
        assert_eq!(unknown.overall, Overall::Unknown);

        // An unreadable capability is unknown, not false.
        let cap_unknown = StatusBuilder::new()
            .can_read(Tri::Known(true))
            .can_simulate(Tri::unknown("fork provider unreachable"))
            .can_execute(Tri::Known(true))
            .owner_confirmation_available(Tri::Known(true))
            .build();
        assert_eq!(cap_unknown.overall, Overall::Unknown);

        // Blocking outranks everything.
        let blocked = StatusBuilder::new()
            .can_read(Tri::Known(true))
            .can_simulate(Tri::Known(true))
            .can_execute(Tri::Known(true))
            .owner_confirmation_available(Tri::Known(true))
            .unknown(UnknownFact::new("nav", "feed row failed to parse"))
            .blocking(Issue::new(
                "module",
                "not enabled",
                "owner",
                "execute batch",
            ))
            .build();
        assert_eq!(blocked.overall, Overall::Blocked);
    }

    /// A capability nobody set is unknown with a reason, never `false`.
    #[test]
    fn unset_capability_is_unknown_with_a_reason() {
        let s = StatusBuilder::new().build();
        assert_eq!(s.overall, Overall::Unknown);
        assert!(s.can_execute.is_unknown());
        assert!(!s.can_execute.why().unwrap().is_empty());
    }

    /// A third-party blocker with no contact path is promoted to blocking.
    #[test]
    fn third_party_issue_without_contact_is_promoted_to_blocking() {
        let s = StatusBuilder::new()
            .can_read(Tri::Known(true))
            .can_simulate(Tri::Known(true))
            .can_execute(Tri::Known(true))
            .owner_confirmation_available(Tri::Known(true))
            .degraded(Issue::new(
                "encoder_route WBTC",
                "not registered",
                "makina",
                "ask Makina to add the route",
            ))
            .build();
        assert_eq!(s.overall, Overall::Blocked);
        assert!(
            s.blocking
                .iter()
                .any(|i| i.what.contains("no contact path")),
            "a third-party issue with no contact path must be surfaced: {:?}",
            s.blocking
        );

        // With a contact path it stays merely degraded.
        let ok = StatusBuilder::new()
            .can_read(Tri::Known(true))
            .can_simulate(Tri::Known(true))
            .can_execute(Tri::Known(true))
            .owner_confirmation_available(Tri::Known(true))
            .degraded(
                Issue::new(
                    "encoder_route WBTC",
                    "not registered",
                    "makina",
                    "ask Makina to add the route",
                )
                .with_contact("https://makina.example/support"),
            )
            .build();
        assert_eq!(ok.overall, Overall::NeedsAttention);
    }

    /// A NAV-unknown denies increases and permits exits.
    #[test]
    fn nav_unknown_denies_increases_and_permits_exits() {
        let unknown: Tri<u64> = Tri::unknown("feed row for USDC failed to parse");

        let denial = nav_unknown_denial(&unknown, ExposureDirection::Increase);
        assert!(
            denial.is_some(),
            "an increase on unknown NAV must be denied"
        );
        assert!(
            denial.as_ref().unwrap().contains("failed to parse"),
            "the denial must carry why NAV is unknown, not just that it is"
        );

        assert!(
            nav_unknown_denial(&unknown, ExposureDirection::Decrease).is_none(),
            "an EXIT must never be blocked by unknown NAV — the fund-trap asymmetry"
        );
        assert!(
            nav_unknown_denial(&unknown, ExposureDirection::Neutral).is_none(),
            "a neutral action must never be blocked by unknown NAV"
        );

        // A known NAV binds nothing here; the ordinary caps take over.
        let known: Tri<u64> = Tri::Known(1_000);
        assert!(nav_unknown_denial(&known, ExposureDirection::Increase).is_none());
    }
}
