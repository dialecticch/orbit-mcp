//! Policy engine + mandate: decides whether a simulated action is PERMITTED.
//!
//! Design razor: enforcement stays code; judgment stays with the agent; the
//! agent must never be able to loosen its own constraints. Compiled only with
//! the `write` feature — a build that cannot write has nothing to police.

pub mod bleed;
pub mod engine;
pub mod ever_governed;
pub mod feed_review;
pub mod g1_interview;
pub mod g1_runtime;
pub mod global;
pub mod global_eval;
pub mod interview;
pub mod left_out;
pub mod mandate;
pub mod matrix;
pub mod overlay_scope;
pub mod profile;
pub mod refused_by;
pub mod registry;
pub mod review;
pub mod room;
pub mod sources;
pub mod what_fits;

pub use engine::{ActionFacts, Counters, PolicyResult, Verdict, classify, evaluate};
pub use global::{GlobalMandate, parse_global, validate_global};
pub use mandate::{
    Mandate, MandateDiff, diff_mandates, parse_amount, parse_mandate, validate_mandate,
};
pub use registry::MandateRegistry;
pub use sources::{
    FeedView, FileStaleness, Severity, SeverityResolution, SeveritySource, StalenessSource,
    StalenessTier, StaticSeverity, curator_feed_fresh, effective_tier, l1_staleness_effect,
    l2_staleness_effect, staleness_tier,
};

pub mod overlay_migration;

#[cfg(test)]
mod ever_governed_tests;

#[cfg(test)]
mod zz_acceptance_r28_05;

#[cfg(test)]
mod zz_acceptance_r28_05b;
