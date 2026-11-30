//! Optional packages route setup into the mandate step.
//!
//! The first sitting always installs the two corridor packages ([`STARTER_KIT`], [`BASIC_OPS`]) and
//! needs no mandate. Any other selected package is optional, and its actions run within limits the
//! owner sets and signs, in the same sitting as the setup batch.
//!
//! Decided from package ids against the two corridor ids: no package's contents, no protocol, and
//! no threshold of its own. A setup with only the corridor packages stays mandate-free.

use super::corridor::{BASIC_OPS, MandateNeed, STARTER_KIT};

/// A package beyond the two corridor packages every first sitting installs.
pub fn is_optional(id: &str) -> bool {
    id != STARTER_KIT && id != BASIC_OPS
}

/// The optional ids of a selection, in its order.
pub fn optional_ids<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> Vec<String> {
    ids.into_iter()
        .filter(|id| is_optional(id.as_ref()))
        .map(|id| id.as_ref().to_string())
        .collect()
}

/// What a selection's optional packages need: the mandate step, or nothing.
/// Combined with the manifest-derived need by taking the larger of the two.
pub fn selection_need<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> MandateNeed {
    if ids.into_iter().any(|id| is_optional(id.as_ref())) {
        MandateNeed::Required
    } else {
        MandateNeed::None
    }
}

/// Why the mandate step is there, in the owner's words. Relayed as is.
pub const WHY_LIMITS: &str = "Your setup includes extra packages. Your agent uses them only \
     within limits you set, so you sign those limits too. It is one more signature, in the \
     same sitting as approving the setup.";

/// [`WHY_LIMITS`] when the selection has an optional package, else nothing; the one gate for every
/// surface that serves the reason.
pub fn why_for<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> Option<&'static str> {
    (selection_need(ids) == MandateNeed::Required).then_some(WHY_LIMITS)
}

/// The limits step is owed for optional packages only while the first setup is still in progress. A
/// Safe that already finished setup stays quiet; the agent may still suggest limits when it next
/// adds a package.
pub fn need_while_setting_up<S: AsRef<str>>(
    first_setup_done: bool,
    ids: impl IntoIterator<Item = S>,
) -> MandateNeed {
    if first_setup_done {
        MandateNeed::None
    } else {
        selection_need(ids)
    }
}

/// [`why_for`], served only while the first setup is still in progress.
pub fn why_while_setting_up<S: AsRef<str>>(
    first_setup_done: bool,
    ids: impl IntoIterator<Item = S>,
) -> Option<&'static str> {
    (!first_setup_done).then(|| why_for(ids)).flatten()
}

/// The agent's next step when the run stopped at the mandate step and the
/// recorded answers do not cover the limits (the free plan never asks them).
pub fn limits_not_answered_next(machine: &str) -> String {
    format!(
        "Setup for `{machine}` is waiting for the owner's limits. Tell the owner: \"{WHY_LIMITS}\" \
         They can set them on the owner page's setup screen. In chat, ask how much value the \
         agent will manage and which preset they want (cautious, balanced or active), then call \
         propose_global_mandate with that profile, present_mandate_for_signing, and run \
         run_quick_setup again to prepare the setup batch."
    )
}

#[cfg(test)]
#[path = "optional_packages_tests.rs"]
mod tests;
