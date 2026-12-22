//! What already exists, presented — not one pinned next action.
//! Reads config and route declarations and reports both, including where
//! they disagree. Neither overwrites the other. Nothing here refuses or decides.

use std::collections::BTreeMap;

use crate::onboard::route;
use crate::settings::MachineConfig;

/// One configured onboarding target: a `[safes.<name>]` block, which is already
/// a `(Safe, chain)` pair.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TargetContext {
    /// The `[safes.<name>]` key — what config, the CLI and the console all
    /// already use to mean this target.
    pub name: String,
    pub chain: String,
    pub safe: String,
    /// Absent rather than `0x0…0`: the placeholder is not a module, and
    /// printing it as one is how a starter config reads as a broken install.
    pub module: Option<String>,
    /// What the USER said, if they ever said anything. Never inferred — an
    /// absent declaration is reported as absent, which is the honest answer
    /// and the one that stops a guess being laundered into a fact.
    pub declared_route: Option<String>,
    pub declared_at_unix: Option<i64>,
    /// Facts worth stating about this target, including any disagreement
    /// between what was declared and what is configured. Never a refusal and
    /// never an instruction.
    pub notes: Vec<String>,
}

/// The placeholder `orbit-mcp init` writes so the server can boot before a Safe
/// exists. It is not a Safe, and saying so is the whole point.
pub(crate) fn is_placeholder(cfg: &MachineConfig) -> bool {
    cfg.safe == alloy::primitives::Address::ZERO
}

/// What a read tool says in place of the placeholder's address.
pub(crate) const NO_SAFE_YET: &str = "No Safe is set up yet.";

/// The Safe address a read tool shows: none for `init`'s zero placeholder,
/// which is not a Safe and must not read as one.
pub(crate) fn shown_safe_address(cfg: &MachineConfig) -> Option<alloy::primitives::Address> {
    (!is_placeholder(cfg)).then_some(cfg.safe)
}

/// Every configured target, with what the user declared about each.
///
/// A declaration that cannot be read is reported as a note rather than dropped: this surface
/// does not withhold what it knows.
pub fn targets(
    machines: &BTreeMap<String, MachineConfig>,
    routes: &route::Store,
) -> Vec<TargetContext> {
    let mut out = Vec::new();
    for (name, cfg) in machines {
        let target = route::Target::Safe(name.clone());
        let (declared_route, declared_at_unix, mut notes) = match routes.get(&target) {
            Ok(Some(d)) => (
                Some(d.route.label().to_string()),
                Some(d.declared_at_unix),
                Vec::new(),
            ),
            Ok(None) => (None, None, Vec::new()),
            Err(e) => (
                None,
                None,
                vec![format!(
                    "the route declaration for this target could not be read: {e}"
                )],
            ),
        };

        if is_placeholder(cfg) {
            notes.push(format!(
                "no Safe is recorded here yet — `[safes.{name}]` still carries the starter's \
                 zero-address placeholder"
            ));
        }

        // The disagreement, stated as the two facts it is made of and not resolved: only the
        // user knows which is current.
        if declared_route.as_deref() == Some("quick_setup") && !is_placeholder(cfg) {
            notes.push(format!(
                "declared route is `quick_setup`, and a Safe is already configured here \
                 ({safe} on {chain}). Quick setup deploys a NEW Safe owned by your operator; it \
                 does not adopt this one.",
                safe = cfg.safe.to_checksum(None),
                chain = cfg.chain,
            ));
        }

        out.push(TargetContext {
            name: name.clone(),
            chain: cfg.chain.clone(),
            safe: cfg.safe.to_checksum(None),
            module: (cfg.module != alloy::primitives::Address::ZERO)
                .then(|| cfg.module.to_checksum(None)),
            declared_route,
            declared_at_unix,
            notes,
        });
    }
    out
}

/// The one sentence both surfaces use when quick setup is about to run on a chain that already
/// has a configured Safe.
///
/// A shared constant so the two surfaces cannot diverge. States facts, not a warning: what the
/// action does and what already exists, with no "are you sure?" tone, since splitting a
/// portfolio across segregated Safes is a legitimate choice.
pub fn deploys_a_new_safe_line(chain: &str, existing: &[(String, String)]) -> Option<String> {
    if existing.is_empty() {
        return None;
    }
    let listed = existing
        .iter()
        .map(|(name, safe)| format!("[safes.{name}] = {safe}"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "This deploys a NEW Safe owned by your operator. `{chain}` already has one configured: \
         {listed}. Quick setup does not adopt an existing Safe."
    ))
}

/// The pre-action caveat for add-a-chain, when the target chain has no configured Safe but
/// another chain does.
///
/// The sibling of [`deploys_a_new_safe_line`], for the case that line cannot see (it keys on
/// "this chain already has a Safe"). Not [`crate::onboard::add_chain::cross_chain_promise`]:
/// that one needs the Safe and module addresses, which do not exist yet, and this one has to
/// speak before anything is deployed.
///
/// Address equality depends on source provenance and deployment parameters,
/// which this configured-context summary does not establish. State that condition
/// without promising either a matching or a different address.
pub fn adding_a_chain_line(
    target_chain: &str,
    elsewhere: &[(String, String, String)],
) -> Option<String> {
    if elsewhere.is_empty() {
        return None;
    }
    // Plain words: no config-file syntax (`[safes.alpha] = 0x… on base`) and no provenance
    // jargon at the moment the reader decides whether they are about to get a second Safe.
    let listed = elsewhere
        .iter()
        .map(|(name, safe, chain)| format!("{name} on {chain} ({safe})"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "You already have a Safe set up: {listed}. Setting up on {target_chain} creates a SECOND, \
         separate Safe for that network. It starts empty and may have a different address. Orbit \
         shows its address once it's set up and in your wallets' hands; don't send anything to it \
         before then, and nothing about the Safe you already have changes."
    ))
}

/// Configured `(name, safe, chain)` on every chain OTHER than this one,
/// placeholders excluded.
pub fn configured_elsewhere(
    machines: &BTreeMap<String, MachineConfig>,
    target_chain: &str,
) -> Vec<(String, String, String)> {
    machines
        .iter()
        .filter(|(_, cfg)| cfg.chain != target_chain && !is_placeholder(cfg))
        .map(|(name, cfg)| (name.clone(), cfg.safe.to_checksum(None), cfg.chain.clone()))
        .collect()
}

/// [`configured_elsewhere`], without a connected Safe that was never set up: it makes no network an
/// added one.
pub fn set_up_elsewhere(
    settings: &crate::settings::Settings,
    target_chain: &str,
) -> Vec<(String, String, String)> {
    let mut listed = configured_elsewhere(&settings.machines, target_chain);
    listed.retain(|(name, _, _)| {
        settings
            .machines
            .get(name)
            .is_some_and(|c| super::setup_scope::counts_as_set_up(settings, c))
    });
    listed
}

/// The configured `(name, checksummed safe)` pairs on a chain, placeholders
/// excluded — a zero-address block is not a Safe that exists.
pub fn configured_on_chain(
    machines: &BTreeMap<String, MachineConfig>,
    chain: &str,
) -> Vec<(String, String)> {
    machines
        .iter()
        .filter(|(_, cfg)| cfg.chain == chain && !is_placeholder(cfg))
        .map(|(name, cfg)| (name.clone(), cfg.safe.to_checksum(None)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::{Address, address};

    const SAFE: Address = address!("e599729C1Ac4c6B6B34c6693Ad0Cc9Bc1a9d8E44");
    const MODULE: Address = address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");

    /// Cloned from the repo's demo config rather than hand-built, so a new
    /// required field cannot make this file the only place that compiles.
    fn machine(chain: &str, safe: Address, module: Address) -> MachineConfig {
        let mut c =
            crate::setup::requirements::tests_support::demo_settings(false).machines["demo"]
                .clone();
        c.chain = chain.into();
        c.safe = safe;
        c.module = module;
        c
    }

    fn store() -> (tempfile::TempDir, route::Store) {
        let d = tempfile::tempdir().unwrap();
        let s = route::Store::new(d.path().join("onboarding-route"));
        (d, s)
    }

    #[test]
    fn every_configured_target_is_listed_with_its_chain() {
        let (_d, routes) = store();
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));
        m.insert("mainnet-safe".to_string(), machine("mainnet", SAFE, MODULE));

        let t = targets(&m, &routes);
        assert_eq!(t.len(), 2, "both targets, not just the default context");
        let chains: Vec<&str> = t.iter().map(|x| x.chain.as_str()).collect();
        assert!(
            chains.contains(&"base") && chains.contains(&"mainnet"),
            "the P1 replay counts occurrences of `base`, and it was ZERO: {chains:?}"
        );
    }

    /// The placeholder is not a module, and `0x0…0` printed as one reads as a
    /// broken install rather than a fresh one.
    #[test]
    fn a_zero_module_is_absent_rather_than_printed_as_an_address() {
        let (_d, routes) = store();
        let mut m = BTreeMap::new();
        m.insert(
            "fresh".to_string(),
            machine("base", SAFE, alloy::primitives::Address::ZERO),
        );
        assert_eq!(targets(&m, &routes)[0].module, None);
    }

    #[test]
    fn a_placeholder_safe_says_so_rather_than_reporting_an_address() {
        let (_d, routes) = store();
        let mut m = BTreeMap::new();
        m.insert(
            "my-safe".to_string(),
            machine("base", alloy::primitives::Address::ZERO, MODULE),
        );
        let t = &targets(&m, &routes)[0];
        assert!(
            t.notes
                .iter()
                .any(|n| n.contains("zero-address placeholder")),
            "{:?}",
            t.notes
        );
    }

    /// An undeclared target reports the absence; no route is inferred.
    #[test]
    fn an_undeclared_target_reports_absence_rather_than_a_guess() {
        let (_d, routes) = store();
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));
        let t = &targets(&m, &routes)[0];
        assert_eq!(t.declared_route, None);
        assert_eq!(t.declared_at_unix, None);
    }

    /// The two-fields-can-disagree design, surfaced. Both facts are stated and
    /// NEITHER is resolved — the declaration still reads `quick_setup`.
    #[test]
    fn a_declaration_that_disagrees_with_config_is_stated_not_resolved() {
        let (_d, routes) = store();
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));
        routes
            .put(
                &route::Target::Safe("base-safe".into()),
                route::Route::QuickSetup,
                1_700_000_000,
            )
            .unwrap();

        let t = &targets(&m, &routes)[0];
        assert_eq!(
            t.declared_route.as_deref(),
            Some("quick_setup"),
            "the declaration is REPORTED, not corrected"
        );
        let note = t
            .notes
            .iter()
            .find(|n| n.contains("quick_setup"))
            .expect("the disagreement is stated");
        assert!(note.contains("deploys a NEW Safe"), "{note}");
        assert!(note.contains(&SAFE.to_checksum(None)), "names it: {note}");
    }

    /// A declaration that cannot be read is a NOTE, not a silent absence.
    #[test]
    fn an_unreadable_declaration_is_reported_rather_than_dropped() {
        let (_d, routes) = store();
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));
        let p = routes.path_for(&route::Target::Safe("base-safe".into()));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{ not json").unwrap();

        let t = &targets(&m, &routes)[0];
        assert!(
            t.notes.iter().any(|n| n.contains("could not be read")),
            "{:?}",
            t.notes
        );
    }

    // ── the shared line ─────────────────────────────────────────────────────

    #[test]
    fn the_line_names_the_action_and_what_already_exists() {
        let line = deploys_a_new_safe_line("base", &[("base-safe".into(), SAFE.to_checksum(None))])
            .expect("there is an existing Safe, so there is a line");
        assert!(line.contains("NEW Safe"), "{line}");
        assert!(line.contains("[safes.base-safe]"), "{line}");
        assert!(line.contains(&SAFE.to_checksum(None)), "{line}");
        assert!(line.contains("base"), "{line}");
    }

    /// The line must not read as "are you sure?": splitting a portfolio across segregated
    /// Safes is a legitimate choice, so no refusal tone.
    #[test]
    fn the_line_states_facts_and_never_asks_the_user_to_reconsider() {
        let line = deploys_a_new_safe_line("base", &[("base-safe".into(), SAFE.to_checksum(None))])
            .unwrap();
        // Non-vacuity: every banned word below is absent from an empty line too, so first
        // prove there is a sentence, and that it is about the chain it was asked about.
        assert!(
            line.contains("base"),
            "the line does not name its chain: {line}"
        );
        assert!(line.len() > 40, "there is no sentence to judge: {line:?}");
        assert!(
            !line.contains('?'),
            "a question mark turns a statement into a challenge: {line}"
        );
        for banned in [
            "are you sure",
            "warning",
            "careful",
            "did you mean",
            "instead",
            "should you",
            "beware",
            "caution",
            "really want",
        ] {
            assert!(
                !line.to_ascii_lowercase().contains(banned),
                "`{banned}` reads as a refusal wearing a statement's clothes: {line}"
            );
        }
    }

    // ── add-a-chain: the ADJACENT case ──────────────────────────────────────

    /// A Safe on Base, quick setup on mainnet: the existing-Safe line keys on "this chain has
    /// one" and does not fire, so this line carries the caveat.
    #[test]
    fn adding_a_chain_names_the_consequence_in_the_users_terms() {
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));

        let line = adding_a_chain_line("mainnet", &configured_elsewhere(&m, "mainnet"))
            .expect("a Safe exists elsewhere, so there is a caveat");
        // The consequence, not the jargon: the assertions require the meaning and forbid the
        // provenance wording and the config file's `[safes.name]` syntax.
        assert!(line.contains("different address"), "{line}");
        assert!(!line.contains("provenance"), "jargon is back: {line}");
        assert!(!line.contains("[safes."), "config syntax is back: {line}");
        assert!(!line.contains("NOT have the same address"), "{line}");
        assert!(
            line.contains("SECOND, separate Safe"),
            "the consequence is a second Safe, and it must be unmissable: {line}"
        );
        assert!(
            line.contains("nothing about the Safe you already have changes"),
            "the reassurance is the other half of the consequence: {line}"
        );
        assert!(line.contains("base-safe"), "names WHICH Safe: {line}");
        assert!(line.contains("base"), "and which chain it is on: {line}");
        assert!(
            line.contains("mainnet"),
            "and which chain is being acted on: {line}"
        );
    }

    /// Same bar as the existing-Safe line: adding a chain to an adopted Safe
    /// may be exactly what someone wants.
    #[test]
    fn the_add_a_chain_line_states_facts_and_never_hedges() {
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));
        let line = adding_a_chain_line("mainnet", &configured_elsewhere(&m, "mainnet")).unwrap();
        // Non-vacuity: as above — an empty line hedges at nothing.
        assert!(
            line.contains("mainnet"),
            "the line does not name its chain: {line}"
        );
        assert!(line.len() > 40, "there is no sentence to judge: {line:?}");
        assert!(!line.contains('?'), "{line}");
        // A warning at a decision point must not look like machine output: no baked-in
        // indentation (`message_hygiene` flags 12 consecutive spaces).
        assert!(
            !line.contains("   "),
            "the sentence carries baked-in indentation and reads as machine noise: {line:?}"
        );
        for banned in [
            "are you sure",
            "warning",
            "careful",
            "did you mean",
            "beware",
            "caution",
            "really want",
            "should you",
        ] {
            assert!(
                !line.to_ascii_lowercase().contains(banned),
                "`{banned}`: {line}"
            );
        }
    }

    /// The two lines cover DISJOINT cases and must not both fire, or the user
    /// reads two overlapping paragraphs about one action.
    #[test]
    fn the_two_lines_are_disjoint_by_construction() {
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));

        // Acting on the chain that HAS the Safe: existing-Safe line only.
        assert!(deploys_a_new_safe_line("base", &configured_on_chain(&m, "base")).is_some());
        assert!(adding_a_chain_line("base", &configured_elsewhere(&m, "base")).is_none());

        // Acting on a chain that does NOT: add-a-chain line only.
        assert!(deploys_a_new_safe_line("mainnet", &configured_on_chain(&m, "mainnet")).is_none());
        assert!(adding_a_chain_line("mainnet", &configured_elsewhere(&m, "mainnet")).is_some());
    }

    /// A blank slate gets neither. Someone with no Safe anywhere is doing the
    /// thing quick setup is for, and noise is how the sentence that matters
    /// gets skipped.
    #[test]
    fn a_blank_slate_gets_no_caveat_at_all() {
        let m = BTreeMap::new();
        assert_eq!(
            adding_a_chain_line("mainnet", &configured_elsewhere(&m, "mainnet")),
            None
        );
        assert_eq!(
            deploys_a_new_safe_line("mainnet", &configured_on_chain(&m, "mainnet")),
            None
        );
    }

    /// A placeholder is not a Safe that exists, so it must not trigger the
    /// caveat — `orbit-mcp init` writes one on every fresh install.
    #[test]
    fn a_placeholder_elsewhere_does_not_trigger_the_caveat() {
        let mut m = BTreeMap::new();
        m.insert(
            "my-safe".to_string(),
            machine("base", alloy::primitives::Address::ZERO, MODULE),
        );
        assert_eq!(
            adding_a_chain_line("mainnet", &configured_elsewhere(&m, "mainnet")),
            None
        );
    }

    /// No existing Safe, no line. Saying "this deploys a new Safe" to someone
    /// who has none is noise, and noise is how the sentence that matters gets
    /// skipped.
    #[test]
    fn there_is_no_line_when_nothing_is_configured_on_that_chain() {
        assert_eq!(deploys_a_new_safe_line("base", &[]), None);
    }

    #[test]
    fn configured_on_chain_excludes_placeholders_and_other_chains() {
        let mut m = BTreeMap::new();
        m.insert("base-safe".to_string(), machine("base", SAFE, MODULE));
        m.insert("mainnet-safe".to_string(), machine("mainnet", SAFE, MODULE));
        m.insert(
            "fresh".to_string(),
            machine("base", alloy::primitives::Address::ZERO, MODULE),
        );

        let on_base = configured_on_chain(&m, "base");
        assert_eq!(
            on_base.len(),
            1,
            "the placeholder is not a Safe that exists: {on_base:?}"
        );
        assert_eq!(on_base[0].0, "base-safe");
    }
}
