//! Facts that more than one readiness surface answers.
//!
//! `verify_setup` produces a [`crate::setup::Check`] per requirement and a `ready` verdict;
//! `get_onboarding_status` produces [`StageFacts`]. Where their questions overlap, the answer
//! must come from one producer.
//!
//! [`classify`] destructures `StageFacts` exhaustively, with no `..`, so adding a field breaks
//! the build until it is classified.
//!
//! A classification names a producer; it cannot prove that producer is the only one. Search for
//! the fact (who else answers this question), not for the function.

use crate::onboarding::StageFacts;

/// Where a `StageFacts` field's answer comes from, relative to the other readiness surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactOrigin {
    /// Both surfaces answer this question through the one producer named here (a
    /// function or method path, so it greps). This is a claim: nothing checks the name against
    /// the call graph until the fact is converted to [`Self::ProducerEnforcedByType`].
    SharedProducer(&'static str),
    /// Both surfaces answer this question through the one producer named here, and the fact's
    /// own type has a private field and no public constructor, so only the producer can mint a
    /// value. Reserved for facts that decide money or readiness (it costs a wrapper type per fact).
    ProducerEnforcedByType(&'static str),
    /// The other surface answers a nearby question that is not this one. Recording why they
    /// legitimately differ stops them being unified into a wrong single answer.
    Overlapping {
        /// The other surface's check, by its requirement label.
        other: &'static str,
        /// Why these are genuinely different questions, and how they can
        /// legitimately disagree.
        why_different: &'static str,
    },
    /// Only `get_onboarding_status` answers this. The reason is mandatory.
    SurfaceOnly(&'static str),
}

/// How many facts [`classify`] returns.
///
/// A tripwire: adding a field without adding an entry (e.g. with `field: _`) fails a test.
pub const CLASSIFIED_FACTS: usize = 29;

/// Classify every `StageFacts` field by where its answer comes from.
///
/// The destructure has no `..` and must not grow one. Every binding is consumed by its
/// `fact(..)` call, so an unclassified field is an unused variable (CI runs `-D warnings`).
pub fn classify(f: &StageFacts) -> Vec<(&'static str, FactOrigin)> {
    use FactOrigin::*;

    let StageFacts {
        chains,
        identity_verified,
        operator_key,
        guardian_key,
        discovery,
        scope,
        holdings_to_choose,
        curator_auth,
        curators_needing_auth,
        packages_installed,
        feeds_authenticated,
        venue_mandate_required,
        mandate_drafted,
        mandate_active,
        mandate_refused,
        rooted,
        root_composed,
        root_active_onchain,
        setup_ready,
        funded,
        portfolio_agrees,
        operator_gas,
        guardian_registered,
        guardian_gas,
        feed_fresh,
        feeds_lapsed,
        third_party_blockers,
        owner_page_down,
        owner_page_url,
    } = f;

    vec![
        fact(
            "chains",
            chains,
            SurfaceOnly(
                "a config value read straight from `settings.machines[].chain`, not a computed \
             verdict — and a machine IS one chain, so there is nothing to reconcile",
            ),
        ),
        // Two probes of "is there a real module at this address" that can legitimately differ.
        fact(
            "identity_verified",
            identity_verified,
            Overlapping {
                other: "module_exists",
                why_different: "`identity_verified` asks whether the module ANSWERS (allowedInstrRoot) and the \
                 Safe is Safe-shaped; `module_exists` asks whether it is ours: THIS FACTORY \
                 created it (isMakinaXModule), or, for a module this install created through \
                 Orbit's module provider, the provider owns it (isOrbitModule), its safe() is this Safe AND this Safe has it enabled (code there that the Safe hasn't enabled is occupied, never ours). A contract can answer allowedInstrRoot without being ours — \
                 a fork, or a module from another deployment — so `identity_verified` true with \
                 `module_exists` missing is a REAL state, not a bug. Do not unify them: one is \
                 `does it work`, the other is `is it ours`",
            },
        ),
        fact(
            "operator_key",
            operator_key,
            SurfaceOnly(
                "keystore files on disk; verify_setup reads the chain and never the keystore",
            ),
        ),
        fact(
            "guardian_key",
            guardian_key,
            SurfaceOnly(
                "keystore files on disk; verify_setup reads the chain and never the keystore",
            ),
        ),
        fact(
            "discovery",
            discovery,
            SurfaceOnly("the position index, which verify_setup does not read"),
        ),
        fact(
            "scope",
            scope,
            SurfaceOnly("a choice recorded locally; nothing on chain answers it"),
        ),
        fact(
            "holdings_to_choose",
            holdings_to_choose,
            SurfaceOnly("Whether the scope decision is a REAL one a human makes. Local only"),
        ),
        fact(
            "curator_auth",
            curator_auth,
            SurfaceOnly("the credential store; verify_setup does not check curator credentials"),
        ),
        fact(
            "curators_needing_auth",
            curators_needing_auth,
            SurfaceOnly("the list behind `curator_auth`; same source, same surface"),
        ),
        fact(
            "packages_installed",
            packages_installed,
            SurfaceOnly(
                "a count from the package registry. verify_setup DERIVES requirements from the same \
             registry, but reports no count, so there is no second answer to disagree with",
            ),
        ),
        fact(
            "feeds_authenticated",
            feeds_authenticated,
            SurfaceOnly("derived from the installed count"),
        ),
        fact(
            "venue_mandate_required",
            venue_mandate_required,
            SurfaceOnly(
                "whether installed packages need a mandate: a manifest that requires one, or \
                 any optional package beyond the two corridor packages (#120)",
            ),
        ),
        fact(
            "mandate_drafted",
            mandate_drafted,
            SurfaceOnly(
                "whether a mandate DOCUMENT exists; verify_setup only asks whether one GOVERNS",
            ),
        ),
        fact(
            "mandate_active",
            mandate_active,
            ProducerEnforcedByType("governance::mandate_active ← governing_mandate"),
        ),
        fact(
            "rooted",
            rooted,
            ProducerEnforcedByType("InstructionLibrary::rootedness ← is_placeholder"),
        ),
        fact(
            "root_composed",
            root_composed,
            SurfaceOnly(
                "The composed-root record and last compose attempt under the state dir, \
                 the same files batch_prerequisites.composition_available reads; verify_setup \
                 reads the loaded library and the chain, not a root waiting for the owner batch",
            ),
        ),
        fact(
            "root_active_onchain",
            root_active_onchain,
            ProducerEnforcedByType("instructions::verify::root_on_chain ← matches"),
        ),
        // A shared value rather than a shared producer: `get_onboarding_status` carries the
        // other surface's verdict through `setup::carried_verdict`, or reports `unknown`.
        // `setup::CarriedReadiness` has a private field, so `carried_verdict` is the only
        // thing that can mint one.
        fact(
            "setup_ready",
            setup_ready,
            ProducerEnforcedByType("setup::carried_verdict ← SetupReport::ready"),
        ),
        fact(
            "funded",
            funded,
            SurfaceOnly("NAV from the portfolio; verify_setup has no NAV opinion"),
        ),
        fact(
            "portfolio_agrees",
            portfolio_agrees,
            SurfaceOnly("the stored snapshot's freshness against the live portfolio; local"),
        ),
        fact(
            "operator_gas",
            operator_gas,
            // Both surfaces judge operator funding through the same producer, which takes
            // the role as an argument. Reserves differ by role: the guardian's five covers
            // retries of one event, the operator's three covers acting again after it has acted.
            ProducerEnforcedByType("setup::gas_sufficiency ← gas_floor_wei"),
        ),
        fact(
            "guardian_registered",
            guardian_registered,
            SharedProducer("IMakinaXModule::isGuardian — one on-chain source, read by both"),
        ),
        fact(
            "guardian_gas",
            guardian_gas,
            ProducerEnforcedByType("setup::gas_sufficiency ← gas_floor_wei"),
        ),
        fact(
            "feed_fresh",
            feed_fresh,
            SharedProducer("Service::feed_freshness"),
        ),
        fact(
            "feeds_lapsed",
            feeds_lapsed,
            SharedProducer("FeedCache::get → MachineFeed::lapsed"),
        ),
        fact(
            "third_party_blockers",
            third_party_blockers,
            SurfaceOnly("narrative blockers assembled for the onboarding narrative only"),
        ),
        fact(
            "owner_page_down",
            owner_page_down,
            SurfaceOnly("the local owner-page process"),
        ),
        fact(
            "mandate_refused",
            mandate_refused,
            SharedProducer("MandateRegistry::refused_document_for"),
        ),
        fact(
            "owner_page_url",
            owner_page_url,
            SurfaceOnly("a local URL, not a verdict"),
        ),
    ]
}

/// Binds one classified fact so that every destructured binding is consumed.
fn fact<T>(name: &'static str, _value: &T, origin: FactOrigin) -> (&'static str, FactOrigin) {
    (name, origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adding a `StageFacts` field requires adding a `classify` entry, not silencing the compiler.
    #[test]
    fn every_stage_fact_is_classified() {
        let facts = StageFacts::default();
        let classified = classify(&facts);
        assert_eq!(
            classified.len(),
            CLASSIFIED_FACTS,
            "a StageFacts field was added or removed without classifying it. Do NOT bump \
             CLASSIFIED_FACTS to make this pass — add the entry to `classify` saying where the \
             answer comes from, and if the other surface also answers it, name the ONE producer"
        );
        let mut names: Vec<&str> = classified.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(
            before,
            names.len(),
            "two entries classify the same field name"
        );
    }

    /// Every classification carries a reason or a greppable producer path.
    #[test]
    fn no_classification_is_empty() {
        for (name, origin) in classify(&StageFacts::default()) {
            match &origin {
                FactOrigin::SharedProducer(p) | FactOrigin::ProducerEnforcedByType(p) => {
                    assert!(
                        p.contains("::"),
                        "`{name}` must name its producer as a path that GREPS, not a description: \
                         {p:?}"
                    )
                }
                FactOrigin::SurfaceOnly(r) => assert!(
                    r.len() > 20,
                    "`{name}` is surface-only for no stated reason, which is how a fact that \
                     should be shared hides: {r:?}"
                ),
                FactOrigin::Overlapping {
                    other,
                    why_different,
                } => {
                    assert!(!other.is_empty(), "`{name}` overlaps with nothing named");
                    assert!(
                        why_different.len() > 20,
                        "`{name}` overlaps `{other}` with no stated difference — an unexplained \
                         near-miss is an invitation to unify them wrongly: {why_different:?}"
                    );
                }
            }
        }
    }

    /// Guards against `classify` calling everything `SurfaceOnly`.
    #[test]
    fn the_shared_facts_are_actually_recorded_as_shared() {
        let classified = classify(&StageFacts::default());
        let shared: Vec<&str> = classified
            .iter()
            .filter(|(_, o)| {
                matches!(
                    o,
                    FactOrigin::SharedProducer(_) | FactOrigin::ProducerEnforcedByType(_)
                )
            })
            .map(|(n, _)| *n)
            .collect();

        // Both surfaces call the named producer for each of these.
        for want in [
            "mandate_active",
            "rooted",
            "root_active_onchain",
            "setup_ready",
            "guardian_registered",
            "guardian_gas",
            "feed_fresh",
        ] {
            assert!(
                shared.contains(&want),
                "`{want}` is answered by BOTH surfaces and must name its single producer: {shared:?}"
            );
        }
        assert!(
            shared.len() >= 7,
            "if this shrinks, a shared fact was reclassified as surface-only — which is how the \
             guardian_gas divergence would have been written down as legitimate: {shared:?}"
        );
    }

    /// `setup_ready` is enforced by its type, not by a string.
    #[test]
    fn setup_ready_is_enforced_by_its_type_not_by_a_string() {
        let classified = classify(&StageFacts::default());
        let (_, origin) = classified
            .iter()
            .find(|(n, _)| *n == "setup_ready")
            .expect("classified");
        assert!(
            matches!(origin, FactOrigin::ProducerEnforcedByType(_)),
            "`setup_ready` must be enforced by `CarriedReadiness`'s private constructor, not \
             asserted by a string: {origin:?}"
        );
    }

    /// The money-and-readiness facts are enforced by type. Each has a wrapper type whose
    /// constructor is private to its producing module.
    #[test]
    fn every_money_or_readiness_fact_is_enforced_by_its_type() {
        let classified = classify(&StageFacts::default());
        for want in [
            "setup_ready",
            "mandate_active",
            "rooted",
            "root_active_onchain",
            "guardian_gas",
            "operator_gas",
        ] {
            let (_, origin) = classified
                .iter()
                .find(|(n, _)| *n == want)
                .unwrap_or_else(|| panic!("`{want}` is not classified at all"));
            assert!(
                matches!(origin, FactOrigin::ProducerEnforcedByType(_)),
                "`{want}` decides money or readiness, so its producer must be enforced by a \
                 private constructor rather than asserted by a string: {origin:?}"
            );
        }
    }

    /// The enforced variant is used, but not for every fact.
    #[test]
    fn the_enforced_variant_is_reserved_and_not_universal() {
        let classified = classify(&StageFacts::default());
        let enforced = classified
            .iter()
            .filter(|(_, o)| matches!(o, FactOrigin::ProducerEnforcedByType(_)))
            .count();
        assert!(enforced >= 1, "the variant must actually be used");
        assert!(
            enforced < classified.len(),
            "if EVERY fact claims type-enforcement, the claim is being made rather than earned — \
             each one costs a wrapper type with a private constructor"
        );
    }

    /// `guardian_gas` names the single gas floor.
    #[test]
    fn guardian_gas_names_the_one_floor() {
        let classified = classify(&StageFacts::default());
        let (_, origin) = classified
            .iter()
            .find(|(n, _)| *n == "guardian_gas")
            .expect("classified");
        assert_eq!(
            *origin,
            FactOrigin::ProducerEnforcedByType("setup::gas_sufficiency ← gas_floor_wei"),
            "both surfaces judge guardian funding; #214 shipped a second floor and #215 removed \
             it. One producer"
        );
    }

    /// `operator_gas` asks the same question as `guardian_gas` about a different key, so it
    /// names the same producer.
    #[test]
    fn operator_gas_names_the_one_floor_too() {
        let classified = classify(&StageFacts::default());
        let (_, origin) = classified
            .iter()
            .find(|(n, _)| *n == "operator_gas")
            .expect("classified");
        assert_eq!(
            *origin,
            FactOrigin::ProducerEnforcedByType("setup::gas_sufficiency ← gas_floor_wei"),
            "both surfaces judge operator funding now. The floor is ROLE-PARAMETERISED — one \
             producer that takes the role as an argument — never a second function that happens \
             to agree today"
        );
    }
}
