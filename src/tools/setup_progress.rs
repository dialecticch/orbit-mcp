//! The limits step for optional packages is owed only while a setup is still
//! in progress. This answers "is the first setup of this chain's Safe
//! finished?" for the surfaces that know only the chain (the setup rail and
//! run_quick_setup), through the same predicate the status surfaces use
//! (`first_setup_complete`).

use super::Service;

impl Service {
    /// Whether the first setup on `chain` is complete, for surfaces that know
    /// only the chain.
    ///
    /// The per-Safe status asks the same predicate per Safe, so
    /// the two must agree when one chain has two Safes:
    /// - the chain's setup Safe (`<chain>-safe`, the name the setup run and
    ///   its installed packages use) answers when it is configured;
    /// - otherwise every Safe configured on the chain must have finished.
    ///   With one finished and one unfinished, the step stays owed, which is
    ///   what the unfinished Safe's own status says.
    ///
    /// No configured Safe on the chain is a setup still in progress.
    pub(crate) fn first_setup_complete_for_chain(&self, chain: &str) -> bool {
        let settings = self.settings();
        let setup_safe = crate::onboard::corridor::machine_name(chain);
        if let Some(cfg) = settings.machines.get(&setup_safe) {
            return self.first_setup_complete(&setup_safe, cfg);
        }
        let chain = crate::kit_chain::canonicalize(chain);
        let mut on_chain = settings
            .machines
            .iter()
            .filter(|(_, c)| crate::kit_chain::canonicalize(&c.chain) == chain && !c.safe.is_zero())
            .peekable();
        on_chain.peek().is_some()
            && on_chain.all(|(name, cfg)| self.first_setup_complete(name, cfg))
    }
}

#[cfg(test)]
#[path = "setup_progress_tests.rs"]
mod tests;
