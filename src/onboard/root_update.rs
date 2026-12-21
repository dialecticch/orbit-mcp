//! The `next` texts along "add a package after setup", in one place so one test can walk them.
//!
//! The sequence on a Safe that already has permissions (a non-zero on-chain root):
//!
//! 1. `install_package`
//! 2. `compose_root` (include_requirements=true): one reviewed batch with the package's
//!    missing runtime calls and `setAllowedInstrRoot` last.
//! 3. The owner approves exactly that batch: under owner export they import its
//!    `tx_builder_json` in the Safe app; with a registered proposer,
//!    `propose_reviewed_batch` with its `reviewed_batch.safe_tx_hash`.
//! 4. `finalize_root_update` activates the reviewed rootfile.
//! 5. `verify_setup`.
//!
//! `generate_onboarding_batch` (the first-setup path) must not appear in this sequence: its
//! batch would make the reviewed root batch stale.

/// `install_package.next`. compose_root's own `next` names the rest, because
/// only it knows whether this is a first setup or an update.
pub const AFTER_INSTALL: &str = "compose_root the selected packages with \
     include_requirements=true (the default) to review one owner batch containing missing \
     declared runtime calls and the root. A content-only chain section has no managePosition \
     entries; its runtime requirements still need owner activation. Follow compose_root's \
     `next`: it says how that batch reaches the owner and what activates it.";

/// `finalize_root_update.next` once the reviewed root is active.
pub const FINALIZED: &str = "Local root activated. Run verify_setup before using strategy \
     actions; owner execution alone does not prove every runtime requirement.";

/// Where the fleet's mandate stands when a permission update is composed: only a proposal
/// that exists can be presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mandate {
    /// A mandate is active.
    Active,
    /// A global mandate proposal is pending signature.
    Proposed,
    /// Neither: one has to be proposed first.
    Missing,
}

/// `compose_root.next`.
///
/// - `installing` (the on-chain root is zero): the first-setup path, where
///   the onboarding batch carries `setAllowedInstrRoot`.
/// - otherwise a permission update: compose_root's own reviewed batch is the
///   one the owner approves, then `finalize_root_update`.
///
/// `requires_mandate`: the selection needs a mandate. On an update the owner
/// signs it in the same sitting; the text names only the calls that work
/// from `mandate`.
/// `queue`: the update reaches the owner through their Safe app queue
/// (see [`update_goes_to_queue`]); otherwise, on a chain without one, as a file.
pub fn compose_next(
    installing: bool,
    requires_mandate: bool,
    mandate: Mandate,
    queue: bool,
) -> String {
    if installing {
        return if requires_mandate {
            "Root composed. Now `propose_global_mandate` (the owner reviews and signs it), then \
             `generate_onboarding_batch` so `setAllowedInstrRoot` rides the owner batch."
        } else {
            "Root composed. Now `generate_onboarding_batch` so `setAllowedInstrRoot` rides the \
             owner batch."
        }
        .into();
    }
    let mandate = match (requires_mandate, mandate) {
        (false, _) | (true, Mandate::Active) => "",
        (true, Mandate::Proposed) => {
            "The owner also signs the proposed mandate in the same sitting \
             (present_mandate_for_signing, then submit_mandate_signature); nothing it governs \
             runs until both are signed. "
        }
        (true, Mandate::Missing) => {
            "These positions need a mandate: propose_global_mandate (the owner answers the \
             profile), then present_mandate_for_signing and submit_mandate_signature, in the same \
             sitting as this batch; nothing it governs runs until both are signed. "
        }
    };
    let handoff = if queue {
        "Send the owner THIS batch the same way as other owner steps: propose_reviewed_batch \
         with reviewed_batch.safe_tx_hash. It puts the change in their Safe app queue, or, when \
         Orbit is not yet approved to send changes, returns the one-time /sign# approval link: \
         relay that link as given. tx_builder_json is a fallback only: hand it over only if \
         that answer offers the file (export_allowed)."
    } else {
        "Hand the owner THIS batch: this chain has no Safe app queue, so attach \
         tx_builder_json for them to import in the Safe app."
    };
    format!(
        "Permission update composed and reviewed (reviewed_batch). {mandate}{handoff} Do not \
         run generate_onboarding_batch or run_quick_setup for it: they are for a first setup, \
         and executing another batch first makes this one stale. When the owner says it is \
         executed, finalize_root_update, then verify_setup."
    )
}

/// Whether compose_root's permission update goes to the owner's Safe app queue:
/// whenever the chain has a Safe transaction service. A Safe whose first setup
/// went out as a file still gets later updates through propose_reviewed_batch:
/// the one-time /sign# approval link the first time, the queue after that, the
/// file only as that answer's fallback (#150).
pub fn update_goes_to_queue(chain_has_tx_service: bool) -> bool {
    chain_has_tx_service
}

/// `compose_root.mandate_note` for a permission update (not a first setup).
pub fn update_mandate_note(queue: bool) -> &'static str {
    if queue {
        "SEND this reviewed batch with propose_reviewed_batch (reviewed_batch.safe_tx_hash): the \
         OWNER approves setAllowedInstrRoot in their Safe app, after the one-time /sign# \
         approval if that answer returns one; the file is only for when that answer offers it. \
         After execution call finalize_root_update to verify and activate the exact reviewed \
         rootfile, then verify_setup must go green (root_matches) — the composed package \
         positions become GOVERNED"
    } else {
        "ATTACH the tx_builder_json for the OWNER to sign setAllowedInstrRoot; after \
         execution call finalize_root_update to verify and activate the exact reviewed \
         rootfile, then verify_setup must go green (root_matches) — the composed package \
         positions become GOVERNED"
    }
}

/// `generate_onboarding_batch.next` on a Safe that already has permissions
/// (nothing for run_quick_setup to activate).
///
/// `update_pending`: compose_root's reviewed permission update is waiting for
/// the owner, and it already carries these calls.
pub fn generate_next_rooted(update_pending: bool) -> &'static str {
    if update_pending {
        "A reviewed permission update from compose_root is waiting for the owner, and it \
         already carries these calls with the new root. Do not hand this batch to the owner: \
         executing it first makes that reviewed batch stale. Hand the owner the compose_root \
         batch instead (under owner export they import its tx_builder_json in the Safe app; \
         otherwise propose_reviewed_batch with its reviewed_batch.safe_tx_hash). When the \
         owner says it is executed, finalize_root_update, then verify_setup. If \
         finalize_root_update says that batch is stale, compose_root again for a fresh one."
    } else {
        "Attach the batch and ask the user to confirm sending it to their Safe; on owner_export \
         they import it in the Safe app, otherwise `propose_onboarding_batch`. This batch \
         changes no permissions, so nothing needs activating: when the user says it is \
         executed, verify_setup. To add a package with positions, compose_root instead; its \
         reviewed batch carries these calls and the new root."
    }
}

/// `current` while an executed permission update is being activated by Orbit.
pub const EXECUTED_UPDATE_STATE: &str = "finalize_root_update";

/// A permission update on a Safe whose first setup is complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootUpdate {
    /// No reviewed update is waiting or unactivated.
    None,
    /// compose_root's reviewed update waits for the owner (or went stale).
    Waiting,
    /// The owner executed it; it is not activated yet.
    Executed,
}

/// `get_onboarding_status.next` on a Safe whose first setup is complete,
/// whenever the setup view would otherwise send the agent to the
/// first-setup path (see [`status_override`]).
pub fn status_next_rooted(update: RootUpdate) -> &'static str {
    match update {
        RootUpdate::Waiting => {
            "A reviewed permission update from compose_root is waiting. Hand the owner that \
             batch (under owner export they import its tx_builder_json in the Safe app; otherwise \
             propose_reviewed_batch with its reviewed_batch.safe_tx_hash; \
             get_reviewed_batch_status says whether it ran). When the owner says it is executed, \
             finalize_root_update, then verify_setup. If the owner no longer wants it, \
             discard_setup_batch with this chain and Safe withdraws it. If they want another \
             change, or finalize_root_update says it is stale, compose_root again with the \
             packages to keep; that replaces it. Do not generate another setup batch for this Safe."
        }
        RootUpdate::Executed => {
            "The owner executed the reviewed permission update. Orbit activates it by itself; \
             finalize_root_update does it now if asked, then verify_setup. Nothing else is \
             needed from the owner, and this is not unfinished setup."
        }
        RootUpdate::None => {
            "This Safe's first setup is complete; nothing from it is left to run. To add a \
             package, compose_root and hand the owner its reviewed batch, then \
             finalize_root_update, then verify_setup."
        }
    }
}

/// How a first setup's owner batch reaches the owner, said in `generate_onboarding_batch.next`.
/// The owner approves in their Safe app (the queue, or a file under owner export) or on the
/// owner page; the raw-digest route is only for an owner who asks for a terminal or
/// hardware-wallet signature.
pub fn first_setup_handoff(owner_export: bool) -> &'static str {
    if owner_export {
        "Ask the user to confirm sending it to their Safe: they import the attached batch \
         in the Safe app (primary_action), or approve it on the owner page. Use \
         present_batch_for_signing only if the owner asks to sign from a terminal or a \
         hardware wallet; never show them a digest or a command otherwise."
    } else {
        "Ask the user to confirm sending it to their Safe, then `propose_onboarding_batch`: it \
         puts the batch in their Safe app queue. If Orbit's proposal key still needs the \
         owner's one approval, that answer carries the signing link (proposer_approval) to \
         paste in chat; then the owner approves the batch in their Safe app, or on the owner \
         page. Use present_batch_for_signing only if the owner asks to sign from a terminal or \
         a hardware wallet; never show them a digest or a command otherwise."
    }
}

/// `generate_onboarding_batch.next` for a first setup whose batch installs
/// the root: the hand-off, then activation.
pub fn first_setup_generate_next(owner_export: bool) -> String {
    format!(
        "{} When the user says it is executed, `get_onboarding_status`, then `run_quick_setup` \
         to activate the root.",
        first_setup_handoff(owner_export)
    )
}

/// Whether a setup-view `next` points at the first-setup path.
pub fn names_first_setup_path(next: &str) -> bool {
    next.contains("generate_onboarding_batch")
        || next.contains("run_quick_setup")
        || next.starts_with("Generate the batch")
}

/// What Orbit's own setup record says about a Safe's first setup: the reviewed-batch binding
/// finalization writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupRecord {
    /// The binding is readable. `finalized`: its root was activated (set
    /// only after the refresh succeeded). `update`: it is a permission
    /// update, so a first setup was completed before it.
    Binding { finalized: bool, update: bool },
    /// The binding exists but cannot be read: not proof of completion.
    Unreadable,
    /// No binding (a setup older than the record, or an adopted Safe).
    Absent,
}

/// The one predicate get_onboarding_status and generate_onboarding_batch share for "the first
/// setup is complete".
///
/// The config's rootfile is written BEFORE the refresh that activates it,
/// so on its own it is not proof: a refresh that failed leaves it set. The
/// record decides: a finalized initial binding, or any update binding.
/// Without a binding, the activated local root (loaded and in use) is the
/// record.
pub fn first_setup_complete(
    rootfile_set: bool,
    record: SetupRecord,
    local_root_active: bool,
) -> bool {
    rootfile_set
        && match record {
            SetupRecord::Binding { finalized, update } => finalized || update,
            SetupRecord::Unreadable => false,
            SetupRecord::Absent => local_root_active,
        }
}

/// Whether a configured Safe counts toward a signed G1 document's coverage
/// (`MandateRegistry::coverage`).
///
/// Unlike [`first_setup_complete`], this fails closed: only a Safe that is provably not set up
/// drops out. That means all three: no rootfile in its config, no setup record on disk
/// (`record_absent` is true only when the file is known not to exist), and no local root in
/// use.
pub fn counts_toward_coverage(
    rootfile_set: bool,
    record_absent: bool,
    local_root_active: bool,
) -> bool {
    rootfile_set || !record_absent || local_root_active
}

/// Whether `machine`'s reviewed-setup record (the binding `generate_onboarding_batch` writes
/// before the setup batch is signed) is provably absent. Only "not found" is absence; any
/// other answer counts as present.
pub fn setup_record_absent(state: &std::path::Path, machine: &str) -> bool {
    matches!(
        std::fs::symlink_metadata(super::zero_root_update::binding_path(state, machine)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    )
}

/// The setup view's override for a permission update. It runs only once the first setup is
/// complete (`first_setup_done`: a local root was activated, i.e. the Safe's config carries a
/// rootfile). Until then a non-zero on-chain root is the first setup's own batch waiting for
/// run_quick_setup to activate it, and that text is kept.
///
/// `body` is the get_onboarding_status answer (`next`,
/// `batch_prerequisites`).
pub fn status_override(
    body: &mut serde_json::Value,
    first_setup_done: bool,
    live_root_nonzero: bool,
    update: RootUpdate,
) {
    if !(first_setup_done && live_root_nonzero) {
        return;
    }
    let next = status_next_rooted(update);
    if update != RootUpdate::None || body["next"].as_str().is_some_and(names_first_setup_path) {
        body["next"] = serde_json::json!(next);
    }
    // An executed update is Orbit's to finish; it never reads as the first setup's
    // `finalize_setup`.
    if update == RootUpdate::Executed {
        super::linear::set_cursor(
            body,
            EXECUTED_UPDATE_STATE,
            None,
            Some("Orbit is finishing your change by itself."),
        );
        if let Some(stages) = body["stages"].as_array_mut() {
            for row in stages {
                if row["stage"] == "batch_executed" && row["state"] != "done" {
                    row["actor"] = serde_json::json!("kit");
                    row["blocking_reason"] = serde_json::Value::Null;
                    row["next_action"] = serde_json::json!(next);
                }
            }
        }
    }
    let prereq = &mut body["batch_prerequisites"];
    if prereq.is_object() {
        if update != RootUpdate::None || prereq["next"].as_str().is_some_and(names_first_setup_path)
        {
            prereq["next"] = serde_json::json!(next);
        }
        if update == RootUpdate::Waiting {
            // Generating another batch would make the reviewed one stale.
            prereq["can_generate"] = serde_json::json!(false);
        }
        if update == RootUpdate::Executed {
            // The first setup is done and Orbit finishes this update itself; the owner page reads
            // this so it never sends the owner back into setup.
            prereq["root_update"] = serde_json::json!({"state": "executed"});
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every tool a `next` can point at in this flow.
    const TOOLS: &[&str] = &[
        "install_package",
        "compose_root",
        "propose_global_mandate",
        "present_mandate_for_signing",
        "submit_mandate_signature",
        "generate_onboarding_batch",
        "propose_onboarding_batch",
        "propose_reviewed_batch",
        "run_quick_setup",
        "finalize_root_update",
        "verify_setup",
    ];

    /// The tools a `next` tells the agent to use, in order. Sentences that
    /// warn against a tool ("Do not run …") are not steps.
    fn steps(next: &str) -> Vec<&'static str> {
        let mut out = Vec::new();
        for sentence in next.split(". ") {
            if sentence.trim_start().starts_with("Do not") {
                continue;
            }
            let mut found: Vec<(usize, &'static str)> = TOOLS
                .iter()
                .filter_map(|t| sentence.find(t).map(|i| (i, *t)))
                .collect();
            found.sort();
            out.extend(found.into_iter().map(|(_, t)| t));
        }
        out
    }

    const FIRST_SETUP_ACTIVATE: &str = "Owner execution is confirmed. Run run_quick_setup for \
         this chain to verify and activate the exact reviewed local rootfile, then verify_setup. \
         No new owner transaction is needed.";

    /// Follow `next` from install_package to verify_setup on a Safe whose first setup is
    /// complete. Each hop must name the next tool of the working sequence and never the
    /// first-setup path (generate_onboarding_batch, run_quick_setup). A needed and missing
    /// mandate is proposed first.
    #[test]
    fn adding_a_package_after_setup_walks_the_sequence_that_works() {
        let forbidden = [
            "generate_onboarding_batch",
            "run_quick_setup",
            "propose_onboarding_batch",
        ];
        for (requires, mandate) in [
            (false, Mandate::Missing),
            (true, Mandate::Active),
            (true, Mandate::Proposed),
            (true, Mandate::Missing),
        ] {
            let compose = compose_next(false, requires, mandate, true);
            let hops: [(&str, String); 3] = [
                ("install_package", AFTER_INSTALL.to_string()),
                ("compose_root", compose.clone()),
                ("finalize_root_update", FINALIZED.to_string()),
            ];
            let mut walked = vec!["install_package"];
            for (tool, next) in &hops {
                assert_eq!(walked.last(), Some(tool), "the walk reached {tool}");
                let named = steps(next);
                for f in forbidden {
                    assert!(!named.contains(&f), "{tool}.next leads to {f}: {next}");
                }
                let hop = named
                    .iter()
                    .copied()
                    .find(|t| {
                        matches!(*t, "compose_root" | "finalize_root_update" | "verify_setup")
                    })
                    .unwrap_or_else(|| panic!("{tool}.next names no next step: {next}"));
                walked.push(hop);
            }
            assert_eq!(
                walked,
                [
                    "install_package",
                    "compose_root",
                    "finalize_root_update",
                    "verify_setup"
                ]
            );
            // Between compose_root and finalize_root_update the owner
            // approves THAT batch through propose_reviewed_batch (queue or /sign#).
            let named = steps(&compose);
            let at = |t: &str| named.iter().position(|n| *n == t);
            let finalize = at("finalize_root_update").unwrap();
            assert!(
                named[..finalize].contains(&"propose_reviewed_batch"),
                "{compose}"
            );
            assert!(compose.contains("/sign#"), "{compose}");
            // A mandate step only when one is needed and not active; a proposal is made before
            // anything is presented.
            let signs = requires && mandate != Mandate::Active;
            assert_eq!(
                at("present_mandate_for_signing").is_some(),
                signs,
                "{compose}"
            );
            assert_eq!(
                at("propose_global_mandate").is_some(),
                requires && mandate == Mandate::Missing,
                "{compose}"
            );
            if requires && mandate == Mandate::Missing {
                assert!(
                    at("propose_global_mandate") < at("present_mandate_for_signing"),
                    "{compose}"
                );
            }
            if signs {
                assert!(
                    at("present_mandate_for_signing") < at("submit_mandate_signature"),
                    "{compose}"
                );
            }
        }
        // A detour through generate_onboarding_batch leads back to the same
        // sequence, never to run_quick_setup.
        let detour = steps(generate_next_rooted(true));
        assert!(!detour.contains(&"run_quick_setup"), "{detour:?}");
        assert!(!detour.contains(&"propose_onboarding_batch"), "{detour:?}");
        let i = detour
            .iter()
            .position(|t| *t == "finalize_root_update")
            .expect("names finalize_root_update");
        assert_eq!(detour.get(i + 1), Some(&"verify_setup"));
        assert!(!steps(generate_next_rooted(false)).contains(&"run_quick_setup"));
        // get_onboarding_status once first setup is complete: a waiting,
        // executed or absent update follows the same sequence, through the
        // override the setup view applies.
        for update in [RootUpdate::Waiting, RootUpdate::Executed, RootUpdate::None] {
            let mut body = serde_json::json!({
                "current": "owner_batch",
                "next": "Prepare the selected signed packages, generate_onboarding_batch, and \
                         have the user import and execute the exported batch.",
                "batch_prerequisites": {"can_generate": true,
                    "next": "Generate the batch for review; generation still validates and simulates it."},
            });
            status_override(&mut body, true, true, update);
            for next in [&body["next"], &body["batch_prerequisites"]["next"]] {
                let status = steps(next.as_str().unwrap());
                for f in forbidden {
                    assert!(!status.contains(&f), "{f}: {status:?}");
                }
                let i = status
                    .iter()
                    .position(|t| *t == "finalize_root_update")
                    .expect("names finalize_root_update");
                assert_eq!(status.get(i + 1), Some(&"verify_setup"), "{status:?}");
            }
            assert_eq!(
                body["batch_prerequisites"]["can_generate"],
                update != RootUpdate::Waiting,
                "{body}"
            );
            let status = steps(body["next"].as_str().unwrap());
            match update {
                RootUpdate::Waiting => {
                    let at = |t: &str| status.iter().position(|n| *n == t);
                    assert!(
                        at("propose_reviewed_batch").is_some()
                            && at("propose_reviewed_batch") < at("finalize_root_update"),
                        "{status:?}"
                    );
                    // A stale or unwanted update names how to replace it.
                    assert!(status.contains(&"compose_root"), "{status:?}");
                }
                // Already executed: straight to finalize_root_update.
                RootUpdate::Executed => assert_eq!(status[0], "finalize_root_update"),
                RootUpdate::None => assert_eq!(status[0], "compose_root"),
            }
        }
    }

    /// During a first setup the executed onboarding batch makes the on-chain root non-zero
    /// before run_quick_setup activates it. The setup view keeps its own "run_quick_setup …
    /// activate" step there; the permission-update override must not fire.
    #[test]
    fn a_first_setup_awaiting_activation_keeps_run_quick_setup() {
        let original = serde_json::json!({
            "current": "finalize_setup",
            "next": FIRST_SETUP_ACTIVATE,
            "batch_prerequisites": {"can_generate": false,
                "next": "Prepare the required packages and instruction root before owner approval."},
        });
        for update in [RootUpdate::None, RootUpdate::Waiting, RootUpdate::Executed] {
            let mut body = original.clone();
            // First setup not complete (no activated local root yet), live
            // root non-zero: nothing is rewritten.
            status_override(&mut body, false, true, update);
            assert_eq!(body, original, "{update:?}");
            assert_eq!(
                steps(body["next"].as_str().unwrap()),
                ["run_quick_setup", "verify_setup"]
            );
        }
        // A zero root is never a permission update either.
        let mut body = original.clone();
        status_override(&mut body, true, false, RootUpdate::None);
        assert_eq!(body, original);
        // Only once the first setup is complete does the same text become
        // the update path (run_quick_setup refuses an update there).
        let mut body = original.clone();
        status_override(&mut body, true, true, RootUpdate::Executed);
        assert_eq!(
            steps(body["next"].as_str().unwrap()),
            ["finalize_root_update", "verify_setup"]
        );
    }

    /// An executed update, after a complete first setup, is typed for the owner page (Orbit
    /// finishes it; not setup).
    #[test]
    fn an_executed_update_is_orbits_to_finish_never_unfinished_setup() {
        // The first-setup `finalize_setup` and the stage row's "the Safe OWNER executes" must not
        // read as unfinished setup after a package change that already ran.
        let mut body = serde_json::json!({
            "current": "finalize_setup",
            "current_stage_id": "batch_executed",
            "next": FIRST_SETUP_ACTIVATE,
            "summary": "next: batch_executed",
            "stages": [{"stage": "batch_executed", "state": "active", "actor": "owner",
                "next_action": "the Safe OWNER executes the generated batch in the Safe app"}],
            "batch_prerequisites": {"can_generate": false, "next": FIRST_SETUP_ACTIVATE},
        });
        status_override(&mut body, true, true, RootUpdate::Executed);
        assert_eq!(body["current"], EXECUTED_UPDATE_STATE);
        assert_eq!(body["current_stage_id"], EXECUTED_UPDATE_STATE);
        assert_eq!(body["summary"], "Orbit is finishing your change by itself.");
        let row = &body["stages"][0];
        assert_eq!(row["actor"], "kit");
        assert!(
            !row["next_action"]
                .as_str()
                .unwrap()
                .contains("OWNER executes")
        );
        assert!(
            body["next"]
                .as_str()
                .unwrap()
                .contains("not unfinished setup")
        );
        // Waiting stays the owner's.
        let mut waiting = serde_json::json!({"current": "x", "stages": []});
        status_override(&mut waiting, true, true, RootUpdate::Waiting);
        assert_eq!(waiting["current"], "x");
    }

    #[test]
    fn an_executed_update_is_typed_for_the_page() {
        let original = serde_json::json!({
            "current": "finalize_setup",
            "next": FIRST_SETUP_ACTIVATE,
            "batch_prerequisites": {"can_generate": false, "next": FIRST_SETUP_ACTIVATE},
        });
        let mut body = original.clone();
        status_override(&mut body, true, true, RootUpdate::Executed);
        assert_eq!(
            body["batch_prerequisites"]["root_update"],
            serde_json::json!({"state": "executed"})
        );
        for update in [RootUpdate::None, RootUpdate::Waiting] {
            let mut body = original.clone();
            status_override(&mut body, true, true, update);
            assert!(
                body["batch_prerequisites"]["root_update"].is_null(),
                "{update:?}"
            );
        }
        // A first setup still waiting for activation is not an update.
        let mut body = original.clone();
        status_override(&mut body, false, true, RootUpdate::Executed);
        assert!(body["batch_prerequisites"]["root_update"].is_null());
    }

    /// The rootfile is written into the config before the refresh that activates it. A first
    /// setup whose refresh did not complete (rootfile present, initial binding not finalized,
    /// local root not active) is not complete, and its run_quick_setup text is kept.
    #[test]
    fn a_rootfile_written_before_a_failed_refresh_keeps_run_quick_setup() {
        let initial_unfinalized = SetupRecord::Binding {
            finalized: false,
            update: false,
        };
        assert!(!first_setup_complete(true, initial_unfinalized, false));
        let original = serde_json::json!({
            "current": "finalize_setup",
            "next": FIRST_SETUP_ACTIVATE,
            "batch_prerequisites": {"can_generate": false, "next": "Prepare."},
        });
        let mut body = original.clone();
        status_override(
            &mut body,
            first_setup_complete(true, initial_unfinalized, false),
            true,
            RootUpdate::None,
        );
        assert_eq!(body, original);
        // Unreadable record, or no rootfile: never complete.
        assert!(!first_setup_complete(true, SetupRecord::Unreadable, true));
        assert!(!first_setup_complete(
            false,
            SetupRecord::Binding {
                finalized: true,
                update: true
            },
            true
        ));
        // Complete: a finalized initial binding, an update binding, or (no
        // binding) an activated local root.
        assert!(first_setup_complete(
            true,
            SetupRecord::Binding {
                finalized: true,
                update: false
            },
            false
        ));
        assert!(first_setup_complete(
            true,
            SetupRecord::Binding {
                finalized: false,
                update: true
            },
            false
        ));
        assert!(first_setup_complete(true, SetupRecord::Absent, true));
        assert!(!first_setup_complete(true, SetupRecord::Absent, false));
    }

    /// The first-setup path carries the root in the onboarding batch.
    #[test]
    fn a_first_setup_still_rides_the_onboarding_batch() {
        assert!(
            compose_next(true, false, Mandate::Missing, true).contains("generate_onboarding_batch")
        );
        assert!(
            compose_next(true, true, Mandate::Missing, true).contains("propose_global_mandate")
        );
    }

    /// A permission update on a chain with a Safe queue goes the way other owner steps go:
    /// propose_reviewed_batch (queue, or the one-time /sign# approval link), the file only
    /// as that answer's fallback, also when the first setup went out as a file (#150).
    /// Only a chain without a Safe queue gets the file.
    #[test]
    fn a_permission_update_goes_to_the_queue_not_the_file() {
        assert!(update_goes_to_queue(true));
        assert!(!update_goes_to_queue(false));
        for (requires, mandate) in [
            (false, Mandate::Missing),
            (true, Mandate::Proposed),
            (true, Mandate::Missing),
        ] {
            let queued = compose_next(false, requires, mandate, true);
            assert!(queued.contains("propose_reviewed_batch"), "{queued}");
            assert!(queued.contains("/sign#"), "{queued}");
            assert!(queued.contains("fallback only"), "{queued}");
            assert!(!queued.contains("attach tx_builder_json"), "{queued}");
            let file = compose_next(false, requires, mandate, false);
            assert!(file.contains("attach tx_builder_json"), "{file}");
            assert!(!file.contains("propose_reviewed_batch"), "{file}");
        }
        let note = update_mandate_note(true);
        assert!(
            note.starts_with("SEND") && note.contains("propose_reviewed_batch"),
            "{note}"
        );
        assert!(note.contains("finalize_root_update"), "{note}");
        assert!(update_mandate_note(false).starts_with("ATTACH"));
    }

    /// Only a Safe that is provably not set up (no rootfile, no record, no local root) leaves
    /// coverage. Each signal alone keeps it in.
    #[test]
    fn coverage_drops_only_a_provably_unset_safe() {
        assert!(!counts_toward_coverage(false, true, false));
        assert!(
            counts_toward_coverage(true, true, false),
            "connected / pre-record Safe"
        );
        assert!(
            counts_toward_coverage(false, false, false),
            "record present or unreadable"
        );
        assert!(
            counts_toward_coverage(false, true, true),
            "local root in use"
        );
    }

    /// The record's absence is proven only by "not found"; a path that cannot be inspected is
    /// not proof, so the Safe counts.
    #[test]
    fn an_uninspectable_record_is_not_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert!(setup_record_absent(dir.path(), "new"));
        // The record directory is a FILE: the path cannot be inspected
        // (ENOTDIR), deterministic even when tests run as root.
        std::fs::write(dir.path().join("onboarding-finalization"), b"x").unwrap();
        assert!(!setup_record_absent(dir.path(), "new"));
        std::fs::remove_file(dir.path().join("onboarding-finalization")).unwrap();
        let path = crate::onboard::zero_root_update::binding_path(dir.path(), "new");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not json").unwrap();
        assert!(
            !setup_record_absent(dir.path(), "new"),
            "unreadable record counts"
        );
    }

    /// A first setup's `generate_onboarding_batch.next` sends the owner to the Safe app (the
    /// queue route names the proposal call and its signing link) or the owner page. The
    /// raw-digest tool is named only as the route an owner asks for; no command or keystore
    /// appears in the words.
    #[test]
    fn first_setup_next_names_the_safe_app_or_page_never_a_terminal() {
        for owner_export in [false, true] {
            let next = first_setup_generate_next(owner_export);
            assert!(next.contains("owner page"), "{next}");
            assert!(next.contains("Safe app"), "{next}");
            for banned in ["cast ", "keystore", "personal_sign", "--ledger"] {
                assert!(!next.contains(banned), "{banned}: {next}");
            }
            let headless = next.find("present_batch_for_signing").unwrap();
            assert!(
                next[..headless].ends_with("Use "),
                "named only as the route the owner asks for: {next}"
            );
            assert!(
                next[headless..].starts_with(
                    "present_batch_for_signing only if the owner asks to sign from a terminal"
                ),
                "{next}"
            );
            assert!(next.contains("run_quick_setup"), "activation stays: {next}");
        }
        let queue = first_setup_generate_next(false);
        let propose = queue.find("propose_onboarding_batch").unwrap();
        let link = queue.find("signing link").unwrap();
        let headless = queue.find("present_batch_for_signing").unwrap();
        assert!(propose < link && link < headless, "{queue}");
        assert!(
            !first_setup_generate_next(true).contains("propose_onboarding_batch"),
            "owner export imports the file; nothing is proposed"
        );
    }
}
