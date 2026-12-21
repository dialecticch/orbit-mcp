//! One chat-rail `next`. After `surface=chat` is recorded, this sentence overrides every other
//! producer.

use alloy::primitives::Address;
use serde::Serialize;

use super::surface::Surface;

/// Where the chat rail is. One value, so `current` and `next` cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RailStep {
    Surface,
    Keystore,
    RpcChoice,
    CollectInputs,
    Deploy,
    Proposer,
    InstallCorridorPackages,
    /// The owner's limits, owed before the setup batch.
    Limits,
    ComposeCorridor,
    ProposeBatch,
    OwnerExecute,
    AhaDeposit,
    AhaSwap,
    FundGuardian,
    PrepareWatchdog,
    /// Free working kit is live. Paid Basic/Pro is a later sitting.
    FreeComplete,
}

impl RailStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Surface => "surface",
            Self::Keystore => "keystore",
            Self::RpcChoice => "rpc_choice",
            Self::CollectInputs => "collect_inputs",
            Self::Deploy => "deploy",
            Self::Proposer => "proposer",
            Self::InstallCorridorPackages => "install_corridor_packages",
            Self::Limits => "limits",
            Self::ComposeCorridor => "compose_corridor",
            Self::ProposeBatch => "propose_batch",
            Self::OwnerExecute => "owner_execute",
            Self::AhaDeposit => "aha_deposit",
            Self::AhaSwap => "aha_swap",
            Self::FundGuardian => "fund_guardian",
            Self::PrepareWatchdog => "prepare_watchdog",
            Self::FreeComplete => "free_complete",
        }
    }
}

/// A failed read is not evidence that registration is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposerReadiness {
    Registered,
    Absent,
    Unknown(String),
    OwnerExport,
}

/// Facts the chat rail needs. Callers gather; this module only decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearFacts {
    pub surface: Option<Surface>,
    pub operator_keystore: bool,
    /// Recorded RPC profile (`onboarding-rpc.json`). Skipped when `collect_inputs` is already true
    /// so an existing Orbit is not blocked at proposer.
    pub rpc_profile: bool,
    pub collect_inputs: bool,
    pub module_deployed: bool,
    pub ownership_transferred: bool,
    pub proposer: ProposerReadiness,
    pub corridor_packages_installed: bool,
    pub corridor_composed: bool,
    pub batch_proposed: bool,
    pub batch_executed: bool,
    pub aha_deposited: bool,
    pub aha_swapped: bool,
    pub guardian_funded: bool,
    pub watchdog_prepared: bool,
    /// Any non-zero balance in the latest snapshot; a funded Safe passes the deposit step without a
    /// recorded receipt.
    pub safe_funded: bool,
    /// The supported first-action tokens for the chain, USDC first, symbols only, for the funding
    /// ask.
    pub first_action_tokens: Vec<String>,
    pub chain: String,
    /// Complete recorded setup selection, including optional and venue packages.
    pub package_ids: Vec<String>,
    pub safe: Option<Address>,
    /// When set, this rail is **add-a-chain** on `chain`, sourced from an
    /// already-running Orbit on `add_chain_from`. Signers/threshold/keys exist;
    /// confirm they are valid on the new chain or collect updates.
    pub add_chain_from: Option<String>,
    pub source_signers: Vec<Address>,
    pub source_threshold: u32,
    /// `source_signers`/`source_threshold` are the source Safe's current owners, read on chain
    /// through Orbit's reference connections, so the new Safe takes them without a separate review.
    /// False: they are the saved copy and the owner reviews them.
    pub source_owners_copied: bool,
    /// The setup batch is with the owner (queued in their Safe app, or its file downloaded) and has
    /// not landed yet.
    pub batch_handed_over: bool,
    /// The owner imports the batch as a file; otherwise it waits in their Safe app.
    pub owner_export: bool,
    /// A Safe connected with configure_safe (configured on this network, and not the Safe this
    /// computer's quick setup created here). Its setup goes install, compose, batch; nothing is
    /// created for it.
    pub adopted: bool,
    /// The operator key exists and the guardian key does not.
    pub guardian_key_missing: bool,
    /// The owner's limits are owed for this setup and not active.
    pub limits_owed: bool,
    /// Owed limits are drafted and wait for the owner's signature.
    pub limits_pending_signature: bool,
    /// The guardian's gas could not be read just now.
    pub guardian_gas_unchecked: bool,
    /// This computer cannot run the watchdog.
    pub watchdog_unsupported: bool,
    /// The configured name of the Safe a network is added from.
    pub add_chain_source_safe: Option<String>,
}

impl LinearFacts {
    pub fn blank_chat() -> Self {
        Self {
            surface: Some(Surface::Chat),
            operator_keystore: false,
            rpc_profile: false,
            collect_inputs: false,
            module_deployed: false,
            ownership_transferred: false,
            proposer: ProposerReadiness::Unknown("Proposer readiness has not been read".into()),
            corridor_packages_installed: false,
            corridor_composed: false,
            batch_proposed: false,
            batch_executed: false,
            aha_deposited: false,
            aha_swapped: false,
            guardian_funded: false,
            watchdog_prepared: false,
            safe_funded: false,
            first_action_tokens: Vec::new(),
            chain: "base".into(),
            package_ids: Vec::new(),
            safe: None,
            add_chain_from: None,
            source_signers: Vec::new(),
            source_threshold: 0,
            source_owners_copied: false,
            batch_handed_over: false,
            owner_export: false,
            adopted: false,
            guardian_key_missing: false,
            limits_owed: false,
            limits_pending_signature: false,
            guardian_gas_unchecked: false,
            watchdog_unsupported: false,
            add_chain_source_safe: None,
        }
    }
}

/// The one sentence a chat host is allowed to follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearNext {
    pub step: RailStep,
    pub next: String,
}

pub fn keystore_next() -> &'static str {
    "Create the operator key now with `create_operator_keystore`; Orbit generates the \
     key and a passphrase pointer. Offer the terminal alternative (`orbit-mcp \
     keystore-create --role operator`) only if the user asks for it. Then \
     `record_rpc_profile`, then `record_quick_setup_inputs`."
}

/// Chat takes over a setup that is already under way.
pub const CONTINUE_IN_CHAT: &str = "Setup continues here in chat from where it was. Call \
     get_onboarding_status and follow its next.";

pub fn collect_inputs_next() -> &'static str {
    // First setup in chat is one reply.
    "Ask the owner ONE question, with the defaults shown as facts first: the wallet \
     address(es) that will control the Safe (and, if more than one, how many approvals are needed); \
     the care level, Cautious unless they change it (Cautious, Balanced or Active; it also \
     sets the wait between actions); roughly how much they will put in (their limits are \
     sized from it); and the packages: \"Orbit's defaults, which I'll name once your wallet \
     exists (Gas Top Up on, Token Transfers off)\". \
     They reply with their address and amount, changing any default or saying yes to the \
     defaults shown. Then record_quick_setup_inputs (signers, threshold, chain, preset, \
     balance_anchor), record the packages with select_setup_packages, and run_quick_setup: \
     it answers with the gas to send. After the gas arrives, tell the owner, \
     ask \"Start?\" and STOP until they reply; then run_quick_setup with \
     owner_started: true. \
     Ask no separate wait question and no limits interview, and do not ask wizard or chat \
     when that answer is already known. \
     Do not ask which paid package. The owner page is served by the session \
     that is already running. If the owner closed it, tell them to reopen the owner page, or reopen it for them with \
     open_owner_wizard; never paste or build its link."
}

/// Confirm existing signers for a second chain, or collect updates.
pub fn add_chain_confirm_inputs_next(
    source_chain: &str,
    target_chain: &str,
    signers: &[Address],
    threshold: u32,
) -> String {
    let listed = if signers.is_empty() {
        "(none recorded on the source chain — collect them for this chain)".into()
    } else {
        signers
            .iter()
            .map(|a| a.to_checksum(None))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "Adding `{target_chain}` to an Orbit that already runs on `{source_chain}`. Confirm these \
         signers and this threshold are valid on `{target_chain}`, or pass updated values: \
         record_quick_setup_inputs chain={target_chain} signers=[{listed}] threshold={threshold}. \
         Do not recut the operator keystore. Do not remint a catalog key if this Safe already \
         holds one. Only if later package installation reports that a credential is required, call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). Then run_quick_setup \
         on `{target_chain}`."
    )
}

/// The new Safe takes the source Safe's current owners, read on chain just now. No separate
/// confirmation: they are shown to the owner as facts, and the owner may still name different ones.
pub fn add_chain_copied_inputs_next(
    source_chain: &str,
    target_chain: &str,
    signers: &[Address],
    threshold: u32,
) -> String {
    let listed = signers
        .iter()
        .map(|a| a.to_checksum(None))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Adding `{target_chain}` to an Orbit that already runs on `{source_chain}`. The new Safe gets the same wallets and approval threshold your `{source_chain}` Safe has now, read from the network just now (add_chain.source_signers). Show them to the owner as facts; do not ask them to confirm. Record them: record_quick_setup_inputs chain={target_chain} signers=[{listed}] threshold={threshold}. Only if the owner asks for different wallets, pass those instead. Do not recut the operator keystore. Do not remint a catalog key if this Safe already holds one. Only if later package installation reports that a credential is required, call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). Then run_quick_setup on `{target_chain}`."
    )
}

pub fn add_chain_rpc_next(target_chain: &str) -> String {
    format!(
        "record_rpc_profile for `{target_chain}`: 1 (recommended) a private network connection \
         address (ask the user for it in those words) — kind=private and url=https://… 2 public \
         (fragile). `{target_chain}` must appear \
         under [rpc_urls] before record_quick_setup_inputs. Follow get_onboarding_status.networks for deployment capability and setup requirements."
    )
}

fn package_scope(facts: &LinearFacts) -> String {
    let ids = if facts.package_ids.is_empty() {
        super::setup_plan::default_for_chain(&facts.chain)
            .map(|p| p.package_ids)
            .unwrap_or_default()
    } else {
        facts.package_ids.clone()
    };
    if ids.is_empty() {
        "the confirmed setup packages for this chain".into()
    } else {
        ids.join(", ")
    }
}

pub fn add_chain_install_next(facts: &LinearFacts) -> String {
    install_corridor_next(facts)
}

pub fn add_chain_done_next(target_chain: &str) -> String {
    format!(
        "`{target_chain}` setup and destination guardian monitoring are verified. The active root determines available actions; run verify_setup for this destination before acting. Reuse the existing credential; do not purchase it again. A deferred Safe deposit is a separate funding choice."
    )
}

const OWNER_PAGE_REOPEN: &str = "The owner page is served by the session that is already running. \
     If the owner closed it, tell them to reopen the owner page, or reopen it for them with \
     open_owner_wizard; never paste or build its link.";

pub fn deploy_next() -> &'static str {
    // No prohibition on opening the owner page: the single-signer fact is stated where it is true.
    "run_quick_setup through Safe + module + ownership transfer. The owner \
     page is served by the session that is already running. If the owner closed it, tell them to reopen the owner page, or reopen it for them with \
     open_owner_wizard; never paste or build its link."
}

/// The stop before the first irreversible step. Shared by the first-setup Deploy step, the inputs
/// step and `run_quick_setup`'s `owner_start_needed` refusal, so they say the same thing.
pub const START_STOP: &str = "Funding is not consent. Once the agent's wallet has its gas, \
     tell the owner it arrived and ask \"Start?\". STOP until they reply. Only after they reply start, call \
     run_quick_setup with owner_started: true; it creates the Safe.";

/// The first-setup Deploy step, while no Safe exists yet.
pub fn first_deploy_next() -> String {
    format!(
        "{START_STOP} If the wallet still needs gas, run_quick_setup without owner_started \
         answers with the amount to send. {}",
        OWNER_PAGE_REOPEN
    )
}

/// The stage a deployed Safe whose handoff is unfinished is actually at.
pub fn ownership_transfer_next() -> &'static str {
    "The Safe and its module are deployed; the owner handoff is not finished. \
     Check `quick_setup.<chain>.steps` for `ownership_transferred`, resolve \
     what it names in your Safe app, then `run_quick_setup` again. \
     Nothing is redeployed. The owner page is served by the session that is \
     already running. If the owner closed it, tell them to reopen the owner page, or reopen it for them with \
     open_owner_wizard; never paste or build its link."
}

fn proposer_readiness_next(facts: &LinearFacts) -> Option<LinearNext> {
    let next = match &facts.proposer {
        ProposerReadiness::Registered | ProposerReadiness::OwnerExport => return None,
        ProposerReadiness::Absent => proposer_next(),
        ProposerReadiness::Unknown(reason) => {
            match super::service_reads::service_fault_code(reason) {
                // Safe's service is busy; owner export first, the free key second, never a repeated
                // registration. The service's own text rides in the status `detail`, never in
                // `next`. The key is rotatable and authorises nothing by itself, so the agent takes
                // it.
                Some("rate_limited" | "monthly_quota") => format!(
                    "Safe's service is busy right now. Offer the user exactly two ways on, in this order: continue with owner export by calling `use_owner_export_for_setup` for `{}`, or keep using Safe's service with a free API key from https://developer.safe.global/api-keys, which THEY CAN GIVE YOU HERE — pass it to `set_safe_api_key`, never repeat it back, and never put it in a summary. Do not repeat the registration.",
                    facts.chain,
                ),
                // The service answered and has not seen the new Safe yet: a wait with nothing to
                // do, not an unknown.
                Some("not_indexed") => format!(
                    "Safe's service has not seen the new Safe yet; this usually takes a minute. Nothing to do: wait, then call get_onboarding_status for `{}` again. Do not redeploy the Safe or repeat the registration.",
                    facts.chain,
                ),
                _ => format!(
                    "Proposer readiness is unknown: {reason}. Retry get_onboarding_status for `{}` after the read recovers. This does not establish that registration is missing. The user can explicitly choose owner export to continue without Safe-service submission.",
                    facts.chain,
                ),
            }
        }
    };
    Some(LinearNext {
        step: RailStep::Proposer,
        next,
    })
}

pub fn proposer_next() -> String {
    "The setup batch goes to the owner's Safe app queue. Its one owner step first: \
     an owner approves Orbit's proposal key once, in their own wallet: call \
     present_proposer_registration and paste its signing_link in chat, complete \
     including everything after the #, or they use the Approve button on the owner page. Then \
     submit_proposer_signature with the signature they paste back; Orbit then puts the \
     waiting setup batch in their Safe app queue and answers with the queue link. The \
     proposal key can only queue changes for the owner to approve; it can never sign, \
     approve or execute. If the approval fails, that answer hands over the file instead. \
     Then `run_quick_setup` again to continue setup. No Safe Sign message."
        .into()
}

pub fn install_corridor_next(facts: &LinearFacts) -> String {
    format!(
        "install_package for every selected package on `{}`: {}. Reuse any privately stored credential. A package with no feed on this chain can install without a credential. Only if installation reports that a credential is required, call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). If it answers refused, relay its owner_words as written and wait; do not retry on your own. Once available, retry the authenticated catalog and the interrupted installation. An existing key can be imported by the user with `orbit-mcp register-api-key --curator <name> --safe <your Safe address>` in a private terminal. Keep keys private. Do not generate the owner batch until all selected packages are installed.",
        facts.chain,
        package_scope(facts)
    )
}

pub fn compose_corridor_next(facts: &LinearFacts) -> String {
    format!(
        "compose_root every package in the confirmed setup selection: {}. Preserve the confirmed Gas Top Up and Token Transfers permissions. Follow any selected venue's mandate requirements. Then generate the owner batch so setAllowedInstrRoot rides it.",
        package_scope(facts)
    )
}

/// Where the owner does it, as a link to this Safe rather than the name of a website. Both routes
/// are named because the transport is recorded elsewhere and the sentence already branches on it.
fn safe_app_links(facts: &LinearFacts) -> String {
    let Some(safe) = facts.safe else {
        return "The owner executes it in the Safe app (app.safe.global); the link to this Safe appears here once its address is known.".into();
    };
    match (
        crate::kit_chain::safe_builder_url(&facts.chain, safe),
        crate::kit_chain::safe_queue_url(&facts.chain, safe),
    ) {
        (Some(builder), Some(queue)) => format!(
            "GIVE THE OWNER THE LINK: an exported batch is imported at {builder} (New Transaction, Transaction Builder), and a Safe-service proposal is at {queue}."
        ),
        // No Safe app for this chain, or an address we cannot link: keep the destination the person
        // already had.
        _ => "The owner executes it in their own Safe interface (app.safe.global); this chain has no direct link.".into(),
    }
}

pub fn propose_batch_next(facts: &LinearFacts) -> String {
    format!(
        "Follow the recorded proposal_transport: owner_export means generate_onboarding_batch and have the user import the export, without propose_onboarding_batch or proposer registration; Safe-service means generate_onboarding_batch then propose_onboarding_batch. Use one owner batch with enableModule, operator, guardian, declared feeds and setAllowedInstrRoot for the complete confirmed package selection. Do not propose a thin batch. {}",
        safe_app_links(facts)
    )
}

/// The owner's approval of the setup, in their words, for the one route in use: the batch waits in
/// their Safe app, or they import its file there.
pub fn owner_execute_next(facts: &LinearFacts) -> String {
    let link = |url: fn(&str, Address) -> Option<String>| {
        facts
            .safe
            .and_then(|safe| url(&facts.chain, safe))
            .unwrap_or_else(|| "https://app.safe.global".into())
    };
    let (words, file) = if facts.owner_export {
        (
            format!(
                "Here is your setup as a file. Open {}, add the file, check it, approve it and run it. Tell me when it's done.",
                link(crate::kit_chain::safe_builder_url)
            ),
            " Attach the batch file with it.",
        )
    } else {
        (
            format!(
                "Your setup is waiting for you in your Safe app: {}. Check it, approve it and run it. Tell me when it's done.",
                link(crate::kit_chain::safe_queue_url)
            ),
            "",
        )
    };
    format!(
        "The setup is with the owner now. Tell them: \"{words}\"{file} Do not generate or propose it again. Stay in this chat. Do not start owner-serve."
    )
}

pub fn free_complete_next() -> &'static str {
    crate::onboard::working_kit::free_live_next()
}

/// The guardian key is missing while the operator key exists.
pub fn guardian_key_next() -> &'static str {
    "The operator key exists and the guardian key is missing. Create the guardian key with \
     create_operator_keystore and role: guardian (it never overwrites the operator key), then \
     continue setup from get_onboarding_status."
}

/// The owner's limits come before the setup batch.
pub fn limits_next(facts: &LinearFacts) -> String {
    if facts.limits_pending_signature {
        "The owner's limits come before the setup batch, and they are drafted and waiting for \
         the owner's signature: call present_mandate_for_signing and paste its signing_link in \
         chat, complete including everything after the #, as plain text (or the owner signs on \
         the owner page). Then get_onboarding_status again. Do not compose or generate the batch \
         before they are signed."
            .into()
    } else {
        "The owner's limits come before the setup batch and are not drafted yet: draft them with \
         propose_global_mandate from the owner's recorded answers (batch_prerequisites.mandate \
         says whether answers are still needed; ask only those), then present_mandate_for_signing \
         for the owner's signature. Do not compose or generate the batch before they are signed."
            .into()
    }
}

/// What an add-a-network step passes so it is not refused for a missing source or revision.
fn add_chain_scope_line(facts: &LinearFacts) -> String {
    match facts.add_chain_source_safe.as_deref() {
        Some(source) => format!(
            " This adds a network from the Safe `{source}`: first call get_add_chain_context with \
             source_safe=`{source}` and chain=`{chain}`, then pass setup_scope with \
             source_safe=`{source}` and that answer's revision as context_revision on \
             record_rpc_profile, record_quick_setup_inputs and run_quick_setup.",
            chain = facts.chain
        ),
        None => String::new(),
    }
}

/// The chat rail. `surface` must already be `chat`; callers that have no surface go through
/// `ask_first`.
pub fn chat_next(facts: &LinearFacts) -> LinearNext {
    if !facts.operator_keystore {
        return LinearNext {
            step: RailStep::Keystore,
            next: keystore_next().to_string(),
        };
    }
    if let Some(source) = facts.add_chain_from.as_deref() {
        return add_chain_chat_next(facts, source);
    }
    if facts.guardian_key_missing && !facts.batch_executed {
        return LinearNext {
            step: RailStep::Keystore,
            next: guardian_key_next().to_string(),
        };
    }
    // Once the owner's setup batch has executed, every step before it is behind this Safe, whatever
    // receipts this computer holds for them.
    if facts.batch_executed {
        return after_owner_batch(facts);
    }
    // A connected Safe exists already; nothing is created for it, so its setup is the packages, the
    // limits and the owner batch.
    if facts.adopted {
        return prepare_and_hand_over(facts, false);
    }
    // Signers already recorded: do not block an existing Orbit at RPC.
    if !facts.rpc_profile && !facts.collect_inputs {
        return LinearNext {
            step: RailStep::RpcChoice,
            next: crate::onboard::rpc_choice::rpc_choice_next().to_string(),
        };
    }
    if !facts.collect_inputs {
        return LinearNext {
            step: RailStep::CollectInputs,
            next: if crate::kit_chain::new_safe_support(&facts.chain).is_ok()
                && super::setup_plan::default_for_chain(&facts.chain).is_none()
            {
                format!(
                    "{} {}",
                    collect_inputs_next(),
                    crate::kit_chain::explicit_setup_next(&facts.chain)
                )
            } else {
                collect_inputs_next().to_string()
            },
        };
    }
    if !facts.module_deployed || !facts.ownership_transferred {
        return LinearNext {
            step: RailStep::Deploy,
            // Before the Safe exists, the run that creates it waits for the owner's start.
            next: if facts.safe.is_none() {
                first_deploy_next()
            } else {
                deploy_next().to_string()
            },
        };
    }
    prepare_and_hand_over(facts, false)
}

/// Packages, limits, permissions and the owner batch, on either rail.
fn prepare_and_hand_over(facts: &LinearFacts, add_chain: bool) -> LinearNext {
    if !facts.corridor_packages_installed {
        return LinearNext {
            step: RailStep::InstallCorridorPackages,
            next: if add_chain {
                add_chain_install_next(facts)
            } else {
                install_corridor_next(facts)
            },
        };
    }
    if facts.limits_owed {
        return LinearNext {
            step: RailStep::Limits,
            next: limits_next(facts),
        };
    }
    if !facts.corridor_composed {
        return LinearNext {
            step: RailStep::ComposeCorridor,
            next: compose_corridor_next(facts),
        };
    }
    // The batch is with the owner: they approve it, nothing is generated or proposed again.
    if facts.batch_handed_over && !facts.batch_proposed {
        return LinearNext {
            step: RailStep::OwnerExecute,
            next: owner_execute_next(facts),
        };
    }
    // The queue route's one owner approval rides the setup-batch stop (the batch is ready by now).
    if !facts.batch_proposed
        && let Some(next) = proposer_readiness_next(facts)
    {
        return next;
    }
    if !facts.batch_proposed {
        return LinearNext {
            step: RailStep::ProposeBatch,
            next: propose_batch_next(facts),
        };
    }
    LinearNext {
        step: RailStep::OwnerExecute,
        next: owner_execute_next(facts),
    }
}

/// The steps after the owner's setup batch executed, on either rail: guardian
/// gas, protection, then (first sitting only) the deposit, then done.
fn after_owner_batch(facts: &LinearFacts) -> LinearNext {
    // An unread balance asks nobody for gas.
    if !facts.guardian_funded && facts.guardian_gas_unchecked {
        return LinearNext {
            step: RailStep::FundGuardian,
            next: GUARDIAN_GAS_UNCHECKED_NEXT.to_string(),
        };
    }
    if !facts.guardian_funded {
        return LinearNext {
            step: RailStep::FundGuardian,
            next: crate::onboard::working_kit::fund_guardian_next().to_string(),
        };
    }
    if !facts.watchdog_prepared {
        return LinearNext {
            step: RailStep::PrepareWatchdog,
            // Said plainly where protection can't run.
            next: if facts.watchdog_unsupported {
                crate::onboard::working_kit::watchdog_unsupported_next().to_string()
            } else {
                crate::onboard::working_kit::prepare_watchdog_next().to_string()
            },
        };
    }
    if facts.add_chain_from.is_some() {
        return LinearNext {
            step: RailStep::FreeComplete,
            next: add_chain_done_next(&facts.chain),
        };
    }
    if !facts.aha_deposited && !facts.safe_funded {
        return LinearNext {
            step: RailStep::AhaDeposit,
            next: fund_safe_next(facts),
        };
    }
    LinearNext {
        step: RailStep::FreeComplete,
        next: free_complete_next().to_string(),
    }
}

/// The guardian's gas could not be read just now.
pub const GUARDIAN_GAS_UNCHECKED_NEXT: &str = "Orbit couldn't check the guardian's gas just now, \
     so don't ask the owner to fund anything on this basis. Call get_onboarding_status again in a \
     minute.";

/// Whether the status's own stage list reports the owner's setup batch as executed (its
/// `batch_executed` stage is `done`). Only meaningful for the Safe the stage list is about; the
/// caller checks that.
pub fn stages_report_batch_executed(body: &serde_json::Value) -> bool {
    body["stages"].as_array().is_some_and(|stages| {
        stages.iter().any(|s| {
            s.get("stage").and_then(|v| v.as_str()) == Some("batch_executed")
                && s.get("state").and_then(|v| v.as_str()) == Some("done")
        })
    })
}

/// The `current_stage_id` of a Safe whose every setup stage is done.
pub const FINISHED_STAGE_ID: &str = "done";

/// The one way an overlay moves the status cursor, so `current` and `current_stage_id` never
/// disagree. `current_stage_id` is the same id as `current` until the owner's setup batch has
/// executed; from then on [`settle_stage_cursor`] makes it the stage row the Safe is at (or
/// `done`). It is never null and never a step not in `stages`. `next` and `summary` change only
/// when given.
pub fn set_cursor(
    body: &mut serde_json::Value,
    current: &str,
    next: Option<&str>,
    summary: Option<&str>,
) {
    body["current"] = serde_json::json!(current);
    body["current_stage_id"] = serde_json::json!(current);
    if let Some(next) = next {
        body["next"] = serde_json::json!(next);
    }
    if let Some(summary) = summary {
        body["summary"] = serde_json::json!(summary);
    }
}

pub fn settle_stage_cursor(body: &mut serde_json::Value, cursor: Option<&str>) {
    if let Some(stages) = body["stages"].as_array_mut() {
        for row in stages {
            if row.get("id").is_none_or(serde_json::Value::is_null)
                && let Some(id) = row.get("stage").filter(|v| v.is_string()).cloned()
            {
                row["id"] = id;
            }
        }
    }
    if !stages_report_batch_executed(body) {
        return;
    }
    let open = body["stages"].as_array().and_then(|stages| {
        stages
            .iter()
            .find(|s| s.get("state").and_then(|v| v.as_str()) != Some("done"))
            .and_then(|s| s.get("stage").and_then(|v| v.as_str()))
            .map(str::to_string)
    });
    let id = cursor
        .map(str::to_string)
        .or(open)
        .unwrap_or_else(|| FINISHED_STAGE_ID.to_string());
    body["current_stage_id"] = serde_json::json!(id);
}

/// The chain and Safe the chat rail is about, as `(focus chain, requested Safe)`. An explicit chain
/// wins (that is how add-a-chain is asked for). Otherwise, when the status is about a deployed Safe
/// (`named`: its name and chain), the rail follows that Safe, never the first sitting's chain.
/// Otherwise nothing changes.
pub fn rail_focus(
    explicit_chain: Option<&str>,
    requested: Option<&str>,
    named: Option<(&str, &str)>,
) -> (Option<String>, Option<String>) {
    match (explicit_chain, named) {
        (Some(chain), _) => (Some(chain.to_string()), requested.map(str::to_string)),
        (None, Some((name, chain))) => (
            Some(crate::kit_chain::canonicalize(chain)),
            Some(name.to_string()),
        ),
        (None, None) => (None, requested.map(str::to_string)),
    }
}

/// The supported first-action tokens for a Safe, from the registered tokens the portfolio snapshot
/// lists: USDC first, symbols only, never the native unit.
pub fn first_action_tokens(doc: &crate::portfolio::PortfolioDoc, native: &str) -> Vec<String> {
    let mut symbols: Vec<String> = doc
        .idle_balances
        .iter()
        .map(|b| b.token.clone())
        .filter(|s| !s.is_empty() && !s.starts_with("0x") && s != native)
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    symbols.retain(|s| seen.insert(s.clone()));
    if let Some(i) = symbols.iter().position(|s| s == "USDC") {
        let usdc = symbols.remove(i);
        symbols.insert(0, usdc);
    }
    symbols
}

/// The funding ask, the moment setup is verified and the Safe is empty: one sentence with network,
/// address and the tokens a first action can use; the agent waits for the user's word, then reads
/// balances once.
pub fn fund_safe_next(facts: &LinearFacts) -> String {
    let address = facts
        .safe
        .map(|a| a.to_checksum(None))
        .unwrap_or_else(|| "the Safe address from get_onboarding_status".into());
    fund_ask(
        &crate::kit_chain::display_name(&facts.chain),
        &address,
        &facts.first_action_tokens,
    )
}

/// The funding ask, shared by the rail's deposit step and the verified completion.
fn fund_ask(network: &str, address: &str, tokens: &[String]) -> String {
    let (listed, send) = if tokens.is_empty() {
        (
            "the ones get_first_action lists; read it first and name them in place of <tokens>"
                .to_string(),
            "<tokens>".to_string(),
        )
    } else {
        (tokens.join(", "), tokens.join(" or "))
    };
    format!(
        "Setup is verified and the Safe is empty. Tell the user: \"Your wallet is ready and empty. To start, send {send} on {network} to {address}. Tell me when it's sent.\" Supported first-action tokens are {listed}. Then wait for the user to say it is sent and read `get_balances` with fresh=true; continue when a balance is non-zero. Do not list verification details."
    )
}

/// What the completion check's balance snapshot says about the Safe's holdings. No threshold of
/// Orbit's own: any balance whose raw amount reads as non-zero is `Funded`. When nothing non-zero
/// is seen but some amount could not be read, it is `Unknown`, and completion keeps the funding
/// ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafeFunding {
    Funded,
    Empty,
    Unknown,
}

impl SafeFunding {
    /// From the snapshot's raw (u256 decimal) amounts.
    pub fn from_raw_amounts<'a>(raws: impl IntoIterator<Item = &'a str>) -> Self {
        let mut unreadable = false;
        for raw in raws {
            match raw.parse::<alloy::primitives::U256>() {
                Ok(v) if !v.is_zero() => return Self::Funded,
                Ok(_) => {}
                Err(_) => unreadable = true,
            }
        }
        if unreadable {
            Self::Unknown
        } else {
            Self::Empty
        }
    }
}

/// The verified completion's `next`. Funded: the menu of next moves. Otherwise (empty, or holdings
/// unreadable): the funding ask.
pub fn completion_next(
    funding: SafeFunding,
    network: &str,
    address: &str,
    suggested: &[String],
) -> String {
    if funding == SafeFunding::Funded {
        "Everything is ready and the Safe holds funds. Offer these five next moves, with the first marked as recommended: Build your portfolio (recommended: a short conversation about goals, time horizon and comfort with risk, then an example split the user decides on; if chosen, follow the orbit-portfolio-construction skill's bootstrap section); make a trade; set up a new chain; view the owner portal (only if `onboarding_access` says the browser link is reachable); subscribe to Basic or Pro packages for DeFi positions, tokenized stocks and Hyperliquid perps. Do not begin any of them before the user picks. Wait for the user's choice.".to_string()
    } else {
        fund_ask(network, address, suggested)
    }
}

/// The completion's funding facts from its balance snapshot, in one pass the call site cannot
/// bypass: the funding state, the non-zero rows (`funded_assets`) and the `next` built from that
/// state.
pub fn completion_from_snapshot(
    balances: Vec<crate::portfolio::StoredBalance>,
    network: &str,
    address: &str,
    suggested: &[String],
) -> (SafeFunding, Vec<crate::portfolio::StoredBalance>, String) {
    let funding = SafeFunding::from_raw_amounts(balances.iter().map(|b| b.raw.as_str()));
    let funded: Vec<_> = balances
        .into_iter()
        .filter(|b| {
            b.raw
                .parse::<alloy::primitives::U256>()
                .is_ok_and(|v| !v.is_zero())
        })
        .collect();
    let next = completion_next(funding, network, address, suggested);
    (funding, funded, next)
}

fn add_chain_chat_next(facts: &LinearFacts, source: &str) -> LinearNext {
    if let Err(reason) = crate::kit_chain::new_safe_support(&facts.chain) {
        return LinearNext {
            step: RailStep::CollectInputs,
            next: reason,
        };
    }
    if facts.batch_executed {
        return after_owner_batch(facts);
    }
    if !facts.rpc_profile {
        return LinearNext {
            step: RailStep::RpcChoice,
            next: format!(
                "{}{}",
                add_chain_rpc_next(&facts.chain),
                add_chain_scope_line(facts)
            ),
        };
    }
    if !facts.collect_inputs {
        return LinearNext {
            step: RailStep::CollectInputs,
            next: format!(
                "{} {}",
                if facts.source_owners_copied {
                    add_chain_copied_inputs_next(
                        source,
                        &facts.chain,
                        &facts.source_signers,
                        facts.source_threshold,
                    )
                } else {
                    add_chain_confirm_inputs_next(
                        source,
                        &facts.chain,
                        &facts.source_signers,
                        facts.source_threshold,
                    )
                },
                if crate::onboard::setup_plan::default_for_chain(&facts.chain).is_none() {
                    format!(
                        "{}{}",
                        crate::kit_chain::explicit_setup_next(&facts.chain),
                        add_chain_scope_line(facts)
                    )
                } else {
                    add_chain_scope_line(facts)
                }
            ),
        };
    }
    if !facts.module_deployed || !facts.ownership_transferred {
        return LinearNext {
            step: RailStep::Deploy,
            next: format!("{}{}", deploy_next(), add_chain_scope_line(facts)),
        };
    }
    prepare_and_hand_over(facts, true)
}

/// Overlay `next` / `current` / `summary` when the human chose chat.
/// Returns whether it overrode.
pub fn apply_chat_rail(body: &mut serde_json::Value, facts: &LinearFacts) -> bool {
    if facts.surface != Some(Surface::Chat) {
        return false;
    }
    let n = chat_next(facts);
    body["next"] = serde_json::json!(n.next);
    // The Safe service's own words for a proposer read that did not answer sit beside `next`, not
    // inside it.
    if let (RailStep::Proposer, ProposerReadiness::Unknown(reason)) = (&n.step, &facts.proposer) {
        body["detail"] = serde_json::json!(reason);
    }
    body["current"] = serde_json::json!(n.step.as_str());
    body["current_stage_id"] = serde_json::json!(n.step.as_str());
    body["summary"] = serde_json::json!(if n.step == RailStep::FundGuardian
        && facts.guardian_gas_unchecked
    {
        // A wait, never an ask.
        "Orbit couldn't check your guardian's gas just now; it will check again."
    } else {
        owner_line(n.step)
    });
    body["rail"] = serde_json::json!({
        "surface": "chat",
        "step": n.step.as_str(),
        "never_owner_serve": true,
    });
    if let Some(src) = &facts.add_chain_from {
        body["add_chain"] = serde_json::json!({
            "from": src,
            "to": facts.chain,
            "source_signers": facts
                .source_signers
                .iter()
                .map(|a| a.to_checksum(None))
                .collect::<Vec<_>>(),
            "source_threshold": facts.source_threshold,
            // True when these are the source Safe's current owners, read on chain; false when they
            // are the saved copy and the owner reviews them.
            "owners_copied": facts.source_owners_copied,
        });
    }
    true
}

/// Once the first owner batch executed, an explicitly started paid upgrade
/// uses the live mandate/root/readiness stages instead of free-first copy.
pub fn apply_chat_upgrade_rail(
    body: &mut serde_json::Value,
    facts: &LinearFacts,
    confirmed: bool,
    venue_packages_installed: bool,
) -> bool {
    if facts.surface == Some(Surface::Chat)
        && facts.add_chain_from.is_none()
        && facts.batch_executed
        && (confirmed || venue_packages_installed)
    {
        if !venue_packages_installed {
            let next = "Resume the confirmed paid upgrade: get_billing_status first. If the requested tier is already current, install the selected packages; otherwise follow paid_plan.next, checking the existing allowance before proposing any new spend.";
            body["next"] = serde_json::json!(next);
            body["summary"] = serde_json::json!("Next: finish your paid upgrade.");
            body["current"] = serde_json::json!("paid_upgrade");
            body["current_stage_id"] = serde_json::json!("paid_upgrade");
        }
        body["rail"] =
            serde_json::json!({"surface":"chat","step":"paid_upgrade","never_owner_serve":true});
        return true;
    }
    apply_chat_rail(body, facts)
}

/// The one-line `summary` an agent relays for a rail step, in owner words (the agent's instructions
/// are in `next`).
pub fn owner_line(step: RailStep) -> &'static str {
    match step {
        RailStep::Surface if cfg!(feature = "write") => {
            "First, choose where to set up: the setup page in your browser, or here in chat."
        }
        RailStep::Surface => "Setup continues here in chat.",
        RailStep::Keystore => "Next: create your agent's wallet.",
        RailStep::RpcChoice => "Next: choose the network connection Orbit uses.",
        RailStep::CollectInputs => "Next: choose the wallets that control your Safe.",
        RailStep::Deploy => "Next: create your Safe.",
        RailStep::Proposer => "Next: let your agent propose transactions to your Safe.",
        RailStep::InstallCorridorPackages => "Next: install your setup packages.",
        RailStep::Limits => "Next: set your limits.",
        RailStep::ComposeCorridor => "Next: prepare your agent's permissions.",
        RailStep::ProposeBatch => "Next: send the setup to your Safe for approval.",
        RailStep::OwnerExecute => "Next: you approve the setup.",
        // No claim the completion check has not made; a verified completion replaces this with its
        // own line.
        RailStep::AhaDeposit => "Next: add funds to your Safe.",
        RailStep::AhaSwap => "Next: try a first swap.",
        RailStep::FundGuardian => "Next: add a little gas for your guardian.",
        RailStep::PrepareWatchdog => "Next: turn on protection.",
        RailStep::FreeComplete => "Next: choose what to do with your Safe.",
    }
}

/// The working kit is done (the Safe may still be empty), so the status carries `completion`,
/// whichever surface finished setup.
pub fn completion_due(step: RailStep) -> bool {
    matches!(step, RailStep::AhaDeposit | RailStep::FreeComplete)
}

/// Once `completion` is verified ready, nothing else in the status may say otherwise. `ready`,
/// `disposition` and `summary` agree with it, `next` is its `next`, and advice for steps already
/// done is withdrawn.
pub fn settle_completed_status(body: &mut serde_json::Value) {
    if body["completion"]["ready"] != true {
        return;
    }
    body["ready"] = serde_json::json!(true);
    body["disposition"] = serde_json::json!("ready");
    body["summary"] = serde_json::json!("Setup is complete and verified.");
    body["next"] = body["completion"]["next"].clone();
    if let Some(map) = body.as_object_mut() {
        map.remove("readiness_note");
        map.remove("readiness_detail");
    }
    if body["batch_prerequisites"]["execution_confirmed"] == true {
        body["batch_prerequisites"]["next"] =
            serde_json::json!("The setup batch is executed and active.");
    }
    if let Some(stages) = body["stages"].as_array_mut() {
        for stage in stages {
            if stage.get("next_action").is_some() {
                stage["next_action"] = serde_json::Value::Null;
            }
        }
    }
}

/// `done` (or a recorded skip) on a `quick_setup` picture.
pub fn qs_step_done(quick_setup: &serde_json::Value, chain: &str, state: &str) -> bool {
    quick_setup
        .get(chain)
        .and_then(|c| c.get("steps"))
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .find(|s| s.get("state").and_then(|v| v.as_str()) == Some(state))
        .and_then(|s| s.get("verdict").and_then(|v| v.as_str()))
        .is_some_and(|v| v == "done" || v == "skipped")
}

pub fn qs_reached_complete(quick_setup: &serde_json::Value, chain: &str) -> bool {
    let pic = quick_setup.get(chain);
    pic.and_then(|c| c.get("reached").and_then(|v| v.as_str())) == Some("complete")
        || pic.and_then(|c| c.pointer("/next/kind").and_then(|v| v.as_str())) == Some("complete")
}

#[cfg(test)]
#[path = "finished_stage_cursor_tests.rs"]
mod finished_stage_cursor_tests;
#[cfg(test)]
#[path = "linear_status_tests.rs"]
mod status_tests;

#[cfg(test)]
mod tests {
    /// Neither add-network `next` describes a paid key: the key is free and
    /// Orbit sets it up by itself.
    #[test]
    fn the_add_network_next_never_describes_a_paid_key() {
        let signers = [alloy::primitives::Address::repeat_byte(1)];
        for next in [
            super::add_chain_copied_inputs_next("base", "arbitrum", &signers, 1),
            super::add_chain_confirm_inputs_next("base", "arbitrum", &signers, 1),
        ] {
            for paid in [
                "get_credential_quote",
                "explicit approval",
                "does not buy one",
                "WETH",
                "payment",
            ] {
                assert!(!next.contains(paid), "{paid}: {next}");
            }
            assert!(
                next.contains(
                    "call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner)"
                ),
                "{next}"
            );
        }
    }
    use super::*;

    #[test]
    fn agent_next_copy_never_names_the_owner_url_command() {
        // The command is for a person's own terminal and its output is a tokened link; agent text
        // addresses the agent, tells the owner to reopen the page (or reopens it through the tool)
        // and never handles the link.
        for t in [
            collect_inputs_next(),
            deploy_next(),
            ownership_transfer_next(),
        ] {
            assert!(!t.contains("owner-url"), "{t}");
            assert!(
                !t.contains("ask your assistant"),
                "addressed to the agent: {t}"
            );
            assert!(t.contains("tell them to reopen the owner page"), "{t}");
            assert!(t.contains("never paste or build its link"), "{t}");
        }
    }

    #[test]
    fn paid_upgrade_preserves_live_stages_instead_of_free_complete_copy() {
        let mut facts = LinearFacts::blank_chat();
        facts.batch_executed = true;
        let mut body =
            serde_json::json!({"next":"present_mandate_for_signing","current":"mandate_signed"});
        assert!(apply_chat_upgrade_rail(&mut body, &facts, true, true));
        assert_eq!(body["next"], "present_mandate_for_signing");
        assert_eq!(body["current"], "mandate_signed");
        assert!(apply_chat_upgrade_rail(&mut body, &facts, true, false));
        assert!(
            body["next"]
                .as_str()
                .unwrap()
                .contains("get_billing_status first")
        );
        assert!(!body.to_string().contains("unless they ASK"));
        facts.batch_executed = false;
        assert!(apply_chat_upgrade_rail(&mut body, &facts, true, true));
        assert_eq!(body["current"], "keystore");
    }
    use alloy::primitives::address;

    const SAFE: Address = address!("0x9000000000000000000000000000000000000013");

    #[test]
    fn chat_after_surface_asks_for_the_agent_keystore_not_a_terminal() {
        let n = chat_next(&LinearFacts::blank_chat());
        assert_eq!(n.step, RailStep::Keystore);
        assert!(n.next.contains("create_operator_keystore"), "{}", n.next);
        assert!(n.next.contains("Create the operator key now"), "{}", n.next);
        assert!(n.next.contains("record_rpc_profile"), "{}", n.next);
        assert!(
            !n.next.contains("start `orbit-mcp owner-serve`"),
            "{}",
            n.next
        );
    }

    #[test]
    fn chat_after_keystore_asks_rpc_before_signers() {
        let n = chat_next(&LinearFacts {
            operator_keystore: true,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(n.step, RailStep::RpcChoice);
        assert!(n.next.contains("record_rpc_profile"), "{}", n.next);
        assert!(n.next.contains("private"), "{}", n.next);
        assert!(n.next.contains("record_quick_setup_inputs"), "{}", n.next);
        assert!(!n.next.contains("owner-serve"), "{}", n.next);
    }

    /// Every step whose action happens outside this product, on a Safe we know the address of,
    /// hands over a link to that Safe.
    #[test]
    fn every_off_product_step_carries_a_link_to_this_safe() {
        let base = LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            safe: Some(SAFE),
            ..LinearFacts::blank_chat()
        };
        // The proposer step is not off-product: the owner approves on Orbit's signing page or the
        // owner page.
        let cases = [
            (
                "propose batch",
                LinearFacts {
                    proposer: ProposerReadiness::Registered,
                    corridor_packages_installed: true,
                    corridor_composed: true,
                    ..base.clone()
                },
            ),
            (
                "owner execute",
                LinearFacts {
                    proposer: ProposerReadiness::Registered,
                    corridor_packages_installed: true,
                    corridor_composed: true,
                    batch_proposed: true,
                    ..base.clone()
                },
            ),
        ];
        // The branches with no link must still name a destination, and must
        // not repeat a sentence the caller already made.
        for facts in [
            LinearFacts {
                safe: None,
                ..base.clone()
            },
            LinearFacts {
                chain: "hyperevm".into(),
                ..base.clone()
            },
        ] {
            for sentence in [propose_batch_next(&facts), owner_execute_next(&facts)] {
                assert!(
                    sentence.contains("app.safe.global"),
                    "a step with no link must still name where to go: {sentence}"
                );
                assert!(
                    !sentence.contains("Safe app. The owner executes it in the Safe app"),
                    "the caller and the helper are both writing the same sentence: {sentence}"
                );
            }
        }
        for (label, facts) in cases {
            let n = chat_next(&facts);
            assert!(
                n.next.contains("https://"),
                "the {label} step sends someone to a page and gives them no link: {}",
                n.next
            );
            assert!(
                n.next.contains(&SAFE.to_checksum(None)),
                "the {label} step links a page but not THIS Safe: {}",
                n.next
            );
        }
    }

    #[test]
    fn chat_skips_rpc_when_signers_are_already_recorded() {
        let n = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(n.step, RailStep::Deploy);
    }

    #[test]
    fn chat_after_ownership_is_proposer_approved_in_the_wallet_never_safe_settings() {
        let after_handover = LinearFacts {
            proposer: ProposerReadiness::Absent,
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            safe: Some(SAFE),
            ..LinearFacts::blank_chat()
        };
        // No stop of its own right after the handover; packages first.
        assert_eq!(
            chat_next(&after_handover).step,
            RailStep::InstallCorridorPackages
        );
        let n = chat_next(&LinearFacts {
            corridor_packages_installed: true,
            corridor_composed: true,
            ..after_handover
        });
        assert_eq!(n.step, RailStep::Proposer);
        // The owner approves in their wallet (signing page or owner page); Safe Settings, Proposers
        // sits behind Safe Pro.
        assert!(!n.next.contains("app.safe.global/settings"), "{}", n.next);
        assert!(
            n.next.contains("present_proposer_registration"),
            "{}",
            n.next
        );
        assert!(n.next.contains("submit_proposer_signature"), "{}", n.next);
        assert!(
            !n.next.contains("etherscan"),
            "Etherscan Sign message is out: {}",
            n.next
        );
        // The single-signer fact is stated as a fact; agent text never names `owner-url` (its link
        // carries the owner token).
        assert!(!n.next.contains("owner-url"), "{}", n.next);
        assert!(
            !n.next.contains("Never start `orbit-mcp owner-serve`"),
            "{}",
            n.next
        );
        // The sit is a chat sit: the proposer is added in the Safe app, not here.
        assert!(
            !n.next.contains("Never open the owner portal"),
            "{}",
            n.next
        );
        assert!(!n.next.contains("scroll to Proposers"), "{}", n.next);
        assert!(n.next.contains("in their own wallet"), "{}", n.next);
    }

    fn install_facts(add_chain: bool) -> LinearFacts {
        LinearFacts {
            operator_keystore: true,
            rpc_profile: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            chain: "hyperevm".into(),
            package_ids: vec!["test/no-feed".into()],
            add_chain_from: add_chain.then(|| "base".into()),
            ..LinearFacts::blank_chat()
        }
    }

    #[test]
    fn unknown_proposer_preserves_reason_on_initial_and_add_chain_rails() {
        for add_chain in [false, true] {
            let mut facts = install_facts(add_chain);
            facts.proposer = ProposerReadiness::Unknown("HTTP 503 fixture".into());
            // The proposer question is asked at the setup-batch stop.
            assert_eq!(chat_next(&facts).step, RailStep::InstallCorridorPackages);
            facts.corridor_packages_installed = true;
            facts.corridor_composed = true;
            let next = chat_next(&facts);
            assert_eq!(next.step, RailStep::Proposer);
            assert!(next.next.contains("HTTP 503 fixture"));
            assert!(next.next.contains("Retry get_onboarding_status"));
            assert!(next.next.contains("explicitly choose owner export"));
            assert!(!next.next.contains("present_proposer_registration"));
            facts.proposer = ProposerReadiness::Absent;
            assert!(
                chat_next(&facts)
                    .next
                    .contains("present_proposer_registration")
            );
            for ready in [
                ProposerReadiness::Registered,
                ProposerReadiness::OwnerExport,
            ] {
                facts.proposer = ready;
                assert_eq!(chat_next(&facts).step, RailStep::ProposeBatch);
            }
        }
    }

    #[test]
    fn initial_no_feed_selection_attempts_install_before_any_credential_quote() {
        assert_install_before_conditional_quote(&install_facts(false));
    }

    #[test]
    fn add_chain_no_feed_selection_attempts_install_before_any_credential_quote() {
        assert_install_before_conditional_quote(&install_facts(true));
    }

    fn assert_install_before_conditional_quote(facts: &LinearFacts) {
        let next = chat_next(facts);
        assert_eq!(next.step, RailStep::InstallCorridorPackages);
        assert!(next.next.starts_with("install_package"));
        assert!(next.next.contains("test/no-feed"));
        assert!(
            next.next
                .contains("no feed on this chain can install without a credential")
        );
        let conditional = next
            .next
            .find("Only if installation reports that a credential is required")
            .unwrap();
        assert!(conditional < next.next.find("acquire_credential").unwrap());
    }

    #[test]
    fn required_credential_guidance_preserves_reuse_consent_and_unknown_recovery() {
        let mut facts = install_facts(false);
        facts.chain = "base".into();
        facts.package_ids = vec!["test/feed-required".into()];
        let next = chat_next(&facts).next;
        assert!(next.contains("Only if installation reports that a credential is required"));
        // The key is free: it is set up without a price, an approval or a question,
        // and a refusal is a stop.
        assert!(
            next.contains("sets up the free access key by itself"),
            "{next}"
        );
        assert!(
            next.contains("relay its owner_words as written and wait; do not retry on your own")
        );
        for gone in [
            "WETH",
            "quote",
            "payment",
            "purchase",
            "explicit approval",
            "revision",
        ] {
            assert!(!next.contains(gone), "{gone}: {next}");
        }
    }

    #[test]
    fn chat_after_proposer_installs_both_corridor_packages_not_a_picker() {
        let n = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(n.step, RailStep::InstallCorridorPackages);
        assert!(n.next.contains("dialectic/starter-kit"), "{}", n.next);
        assert!(
            n.next.contains("dialectic/basic-ops-subscribe"),
            "{}",
            n.next
        );
        assert!(
            n.next.contains("sets up the free access key by itself"),
            "{}",
            n.next
        );
        assert!(
            !n.next.contains("list_packages"),
            "list_packages is not a first-install picker: {}",
            n.next
        );
        assert!(
            n.next.contains(
                "An existing key can be imported by the user with `orbit-mcp register-api-key \
                 --curator <name> --safe <your Safe address>`"
            ),
            "{}",
            n.next
        );
        assert!(n.next.contains("do not retry"), "{}", n.next);
        assert!(!n.next.contains("compose_root"), "{}", n.next);
    }

    #[test]
    fn chat_does_not_propose_a_batch_before_corridor_packages() {
        let before = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: false,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(before.step, RailStep::InstallCorridorPackages);
        assert!(
            !before.next.contains("generate_onboarding_batch")
                || before.next.contains("Do not generate")
        );

        let after = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(after.step, RailStep::ComposeCorridor);
        assert!(after.next.contains("compose_root"), "{}", after.next);
        assert!(
            !after.next.contains("propose_global_mandate"),
            "corridor compose has no mandate: {}",
            after.next
        );

        let composed = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(composed.step, RailStep::ProposeBatch);
        assert!(
            composed.next.contains("generate_onboarding_batch"),
            "{}",
            composed.next
        );
        assert!(
            composed.next.contains("setAllowedInstrRoot"),
            "{}",
            composed.next
        );
    }

    #[test]
    fn first_sitting_ends_rooted_then_names_the_working_kit() {
        let n = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            batch_proposed: true,
            batch_executed: true,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(n.step, RailStep::FundGuardian);
        assert!(n.next.contains("native"), "{}", n.next);
        assert!(!n.next.contains("owner-serve"), "{}", n.next);
    }

    #[test]
    fn working_kit_facts_end_on_free_not_paid_collect() {
        let n = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            batch_proposed: true,
            batch_executed: true,
            aha_deposited: true,
            aha_swapped: true,
            guardian_funded: true,
            watchdog_prepared: true,
            ..LinearFacts::blank_chat()
        });
        assert_eq!(n.step, RailStep::FreeComplete);
        // An unfunded Safe stops at the deposit step with the funding ask.
        let unfunded = chat_next(&LinearFacts {
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            batch_proposed: true,
            batch_executed: true,
            guardian_funded: true,
            watchdog_prepared: true,
            safe: Some(Address::repeat_byte(0x42)),
            first_action_tokens: vec!["USDC".into(), "WETH".into()],
            ..LinearFacts::blank_chat()
        });
        assert_eq!(unfunded.step, RailStep::AhaDeposit);
        assert!(
            unfunded
                .next
                .contains("To start, send USDC or WETH on Base to 0x"),
            "{}",
            unfunded.next
        );
        assert!(
            unfunded
                .next
                .contains("0x4242424242424242424242424242424242424242")
        );
        assert!(unfunded.next.contains("USDC, WETH"));
        assert!(unfunded.next.contains("get_balances"));
        let funded = chat_next(&LinearFacts {
            safe_funded: true,
            ..LinearFacts {
                operator_keystore: true,
                collect_inputs: true,
                module_deployed: true,
                ownership_transferred: true,
                proposer: ProposerReadiness::Registered,
                corridor_packages_installed: true,
                corridor_composed: true,
                batch_proposed: true,
                batch_executed: true,
                guardian_funded: true,
                watchdog_prepared: true,
                ..LinearFacts::blank_chat()
            }
        });
        assert_eq!(funded.step, RailStep::FreeComplete);
        // Every continuing step names the next tool.
        assert!(!keystore_next().contains("2 the user runs"));
        assert!(
            keystore_next().contains("Then `record_rpc_profile`, then `record_quick_setup_inputs`")
        );
        let proposer = proposer_next();
        assert!(proposer.contains("`run_quick_setup` again"), "{proposer}");
        let skill = include_str!("../../skills/orbit-onboarding/SKILL.md");
        assert!(skill.contains("in the same turn"));
        assert!(skill.contains("Show the packages with the first-setup question"));
        assert!(skill.contains("five next moves"));
        assert!(!skill.contains("Use the verified `completion` summary for the final capability rundown and ask what the user wants next"));
        let next = n.next.to_ascii_lowercase();
        assert!(next.contains("free"), "{}", n.next);
        assert!(next.contains("paid_plan"), "{}", n.next);
        assert!(
            next.contains("unless they ask to upgrade"),
            "must not force collect on a free sitting: {}",
            n.next
        );
        assert!(!next.contains("owner-serve"), "{}", n.next);
    }

    /// A busy Safe service at the proposer step names owner export first, the free key second (in
    /// the owner page, never in chat), and never a repeated registration; any other unknown keeps
    /// the plain retry sentence.
    #[test]
    fn a_busy_safe_service_at_the_proposer_step_names_owner_export_then_the_key() {
        let busy = |reason: String| {
            chat_next(&LinearFacts {
                proposer: ProposerReadiness::Unknown(reason),
                operator_keystore: true,
                collect_inputs: true,
                module_deployed: true,
                ownership_transferred: true,
                corridor_packages_installed: true,
                corridor_composed: true,
                safe: Some(SAFE),
                ..LinearFacts::blank_chat()
            })
        };
        for reason in [
            super::super::service_reads::RATE_LIMIT_REASON.to_string(),
            format!(
                "whether the tx-service knows about {SAFE} could not be determined: {}",
                super::super::service_reads::MONTHLY_QUOTA_REASON
            ),
        ] {
            let n = busy(reason.clone());
            assert_eq!(n.step, RailStep::Proposer);
            assert!(
                !n.next.contains(&reason),
                "provider prose stays out of next: {}",
                n.next
            );
            assert!(
                n.next.starts_with("Safe's service is busy right now."),
                "{}",
                n.next
            );
            let export = n.next.find("use_owner_export_for_setup").unwrap();
            let key = n.next.find("developer.safe.global/api-keys").unwrap();
            assert!(export < key, "owner export comes first: {}", n.next);
            // The key is rotatable and authorises nothing by itself, so the agent takes it.
            assert!(n.next.contains("set_safe_api_key"), "{}", n.next);
            assert!(
                !n.next.contains("do not ask for it in chat"),
                "the key is accepted here now: {}",
                n.next
            );
            assert!(
                !n.next.contains("owner page"),
                "nothing at this step needs the portal: {}",
                n.next
            );
            assert!(
                n.next.contains("Do not repeat the registration"),
                "{}",
                n.next
            );
            assert!(
                !n.next.contains("present_proposer_registration"),
                "{}",
                n.next
            );
        }
        let plain = busy("RPC is unavailable: connection refused".into());
        assert!(
            plain.next.starts_with("Proposer readiness is unknown"),
            "{}",
            plain.next
        );
        assert!(
            !plain.next.contains("developer.safe.global"),
            "{}",
            plain.next
        );
    }

    /// No `next` this module produces tells a user to stay out of the owner page.
    #[test]
    fn no_next_tells_a_user_to_avoid_the_owner_page() {
        let produced = [
            keystore_next().to_string(),
            deploy_next().to_string(),
            ownership_transfer_next().to_string(),
            collect_inputs_next().to_string(),
            proposer_next(),
            install_corridor_next(&LinearFacts::blank_chat()),
            compose_corridor_next(&LinearFacts::blank_chat()),
        ];
        for next in &produced {
            for banned in [
                "Do not open the owner portal",
                "Do not start `orbit-mcp owner-serve`",
                "Never start `orbit-mcp owner-serve`",
            ] {
                assert!(!next.contains(banned), "{banned} still in: {next}");
            }
        }
        // The stage a deployed Safe with an unfinished handoff is actually at,
        // and it says what to do rather than rewinding to deployment.
        let transfer = ownership_transfer_next();
        assert!(transfer.contains("ownership_transferred"), "{transfer}");
        assert!(transfer.contains("Nothing is redeployed"), "{transfer}");
        assert!(!transfer.contains("deploy the Safe"), "{transfer}");
    }

    #[test]
    fn apply_chat_rail_overrides_a_portal_next() {
        let mut body = serde_json::json!({
            "next": "the Safe OWNER signs on the owner page",
            "current": "mandate_signed",
            "summary": "open owner-serve",
        });
        let facts = LinearFacts {
            proposer: ProposerReadiness::Absent,
            operator_keystore: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            corridor_packages_installed: true,
            corridor_composed: true,
            safe: Some(SAFE),
            ..LinearFacts::blank_chat()
        };
        assert!(apply_chat_rail(&mut body, &facts));
        assert_eq!(body["current"], "proposer");
        assert_eq!(body["rail"]["never_owner_serve"], true);
        let next = body["next"].as_str().unwrap();
        assert!(next.contains("present_proposer_registration"), "{next}");
        assert!(!next.contains("owner-url"), "#49: {next}");
        assert!(
            !next.contains("Never start `orbit-mcp owner-serve`"),
            "{next}"
        );
    }

    #[test]
    fn apply_chat_rail_leaves_wizard_alone() {
        let mut body = serde_json::json!({ "next": "start owner-serve" });
        let facts = LinearFacts {
            surface: Some(Surface::Wizard),
            ..LinearFacts::blank_chat()
        };
        assert!(!apply_chat_rail(&mut body, &facts));
        assert_eq!(body["next"], "start owner-serve");
    }

    #[test]
    fn qs_step_done_reads_the_picture() {
        let qs = serde_json::json!({
            "base": {
                "reached": "module_deployed",
                "steps": [
                    { "state": "ownership_transferred", "verdict": "done" },
                    { "state": "proposer_set", "verdict": "waiting" }
                ]
            }
        });
        assert!(qs_step_done(&qs, "base", "ownership_transferred"));
        assert!(!qs_step_done(&qs, "base", "proposer_set"));
        assert!(!qs_reached_complete(&qs, "base"));
    }

    fn add_chain_facts() -> LinearFacts {
        LinearFacts {
            operator_keystore: true,
            chain: "mainnet".into(),
            add_chain_from: Some("base".into()),
            source_signers: vec![SAFE],
            source_threshold: 1,
            ..LinearFacts::blank_chat()
        }
    }

    #[test]
    fn add_chain_asks_rpc_for_the_target_before_confirming_signers() {
        let n = chat_next(&add_chain_facts());
        assert_eq!(n.step, RailStep::RpcChoice);
        assert!(n.next.contains("record_rpc_profile"), "{}", n.next);
        assert!(n.next.contains("`mainnet`"), "{}", n.next);
        assert!(
            n.next.contains("get_onboarding_status.networks"),
            "{}",
            n.next
        );
        assert!(!n.next.contains("owner-serve"), "{}", n.next);
    }

    #[test]
    fn add_chain_confirms_source_signers_on_the_target() {
        let n = chat_next(&LinearFacts {
            rpc_profile: true,
            ..add_chain_facts()
        });
        assert_eq!(n.step, RailStep::CollectInputs);
        assert!(n.next.contains("Adding `mainnet`"), "{}", n.next);
        assert!(n.next.contains("`base`"), "{}", n.next);
        assert!(n.next.contains(&SAFE.to_checksum(None)), "{}", n.next);
        assert!(n.next.contains("threshold=1"), "{}", n.next);
        assert!(
            n.next.contains("Do not recut the operator keystore"),
            "{}",
            n.next
        );
        assert!(
            n.next.contains("sets up the free access key by itself"),
            "{}",
            n.next
        );
        assert!(
            !n.next.contains("get_credential_quote") && !n.next.contains("explicit approval"),
            "{}",
            n.next
        );
        assert!(!n.next.contains("owner-serve"), "{}", n.next);
    }

    /// Owners read on chain are copied, shown and not re-confirmed; the owner can still name
    /// different ones.
    #[test]
    fn add_chain_copies_the_current_source_owners_without_a_review() {
        let n = chat_next(&LinearFacts {
            rpc_profile: true,
            source_owners_copied: true,
            ..add_chain_facts()
        });
        assert_eq!(n.step, RailStep::CollectInputs);
        assert!(n.next.contains(&SAFE.to_checksum(None)), "{}", n.next);
        assert!(n.next.contains("threshold=1"), "{}", n.next);
        assert!(n.next.contains("do not ask them to confirm"), "{}", n.next);
        assert!(n.next.contains("different wallets"), "{}", n.next);
        assert!(!n.next.contains("Confirm these"), "{}", n.next);
    }

    /// The first-setup Deploy step stops for the owner's start; a resume with the Safe already
    /// there does not re-ask.
    #[test]
    fn the_first_deploy_step_stops_for_the_owners_start() {
        let mut f = LinearFacts::blank_chat();
        f.operator_keystore = true;
        f.rpc_profile = true;
        f.collect_inputs = true;
        let n = chat_next(&f);
        assert_eq!(n.step, RailStep::Deploy);
        for needle in ["\"Start?\"", "STOP until they reply", "owner_started: true"] {
            assert!(n.next.contains(needle), "{needle}: {}", n.next);
        }
        assert!(n.next.contains("open_owner_wizard"), "{}", n.next);
        f.safe = Some(Address::repeat_byte(1));
        let n = chat_next(&f);
        assert_eq!(n.next, deploy_next());
        let t = collect_inputs_next();
        assert!(
            t.contains("STOP until they reply") && t.contains("owner_started: true"),
            "{t}"
        );
    }

    /// First setup in chat asks one question, with the care level defaulting to Cautious.
    #[test]
    fn first_setup_asks_one_question() {
        let t = collect_inputs_next();
        assert!(t.contains("ONE question"), "{t}");
        assert!(t.contains("Cautious unless they change it"), "{t}");
        assert!(
            t.contains("name once your wallet") && t.contains("Gas Top Up on, Token Transfers off"),
            "{t}"
        );
        assert!(t.contains("preset"), "{t}");
        assert!(t.contains("balance_anchor"), "{t}");
        assert!(t.contains("no separate wait question"), "{t}");
        assert!(t.contains("record_quick_setup_inputs"), "{t}");
    }

    #[test]
    fn add_chain_install_does_not_ask_to_wrap_again() {
        let n = chat_next(&LinearFacts {
            rpc_profile: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            ..add_chain_facts()
        });
        assert_eq!(n.step, RailStep::InstallCorridorPackages);
        assert!(n.next.contains("acquire_credential"), "{}", n.next);
        assert!(
            n.next.contains("nothing is paid, nothing to approve"),
            "{}",
            n.next
        );
    }

    #[test]
    fn mainnet_guidance_uses_the_complete_selected_scope_without_base_rail() {
        let mut facts = add_chain_facts();
        facts.package_ids = vec![
            "dialectic/starter-kit",
            "dialectic/eth-yield",
            "dialectic/gas-top-up",
            "dialectic/erc20-transfers",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for next in [
            add_chain_install_next(&facts),
            compose_corridor_next(&facts),
        ] {
            for id in &facts.package_ids {
                assert!(next.contains(id), "{next}");
            }
            assert!(!next.contains("basic-ops-subscribe"), "{next}");
        }
        facts.package_ids.clear();
        assert!(!add_chain_install_next(&facts).contains("basic-ops-subscribe"));
    }

    #[test]
    fn add_chain_skips_the_working_kit_after_the_owner_batch() {
        let n = chat_next(&LinearFacts {
            rpc_profile: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            batch_proposed: true,
            batch_executed: true,
            guardian_funded: true,
            watchdog_prepared: true,
            ..add_chain_facts()
        });
        assert_eq!(n.step, RailStep::FreeComplete);
        assert!(
            n.next
                .contains("`mainnet` setup and destination guardian monitoring are verified"),
            "{}",
            n.next
        );
        let lower = n.next.to_ascii_lowercase();
        assert!(
            !lower.contains("aha") && !n.next.contains("deposit USDC"),
            "add-chain must not restart the working-kit deposit: {}",
            n.next
        );
        assert!(n.next.contains("do not purchase it again"), "{}", n.next);
    }

    #[test]
    fn add_chain_completion_requires_destination_guardian_and_watchdog() {
        let mut facts = LinearFacts {
            rpc_profile: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            batch_proposed: true,
            batch_executed: true,
            ..add_chain_facts()
        };
        assert_eq!(chat_next(&facts).step, RailStep::FundGuardian);
        assert!(chat_next(&facts).next.contains("operator-native fallback"));
        facts.guardian_funded = true;
        assert_eq!(chat_next(&facts).step, RailStep::PrepareWatchdog);
        facts.watchdog_prepared = true;
        assert_eq!(chat_next(&facts).step, RailStep::FreeComplete);
        facts.watchdog_prepared = false;
        assert_eq!(chat_next(&facts).step, RailStep::PrepareWatchdog);
    }

    #[test]
    fn add_chain_refuses_an_unsupported_target_by_name() {
        let n = chat_next(&LinearFacts {
            operator_keystore: true,
            chain: "arbitrum".into(),
            add_chain_from: Some("base".into()),
            ..LinearFacts::blank_chat()
        });
        assert_eq!(n.step, RailStep::CollectInputs);
        assert!(n.next.contains("arbitrum"), "{}", n.next);
        assert!(n.next.contains("will not guess"), "{}", n.next);
    }

    #[test]
    fn apply_chat_rail_publishes_add_chain() {
        let mut body = serde_json::json!({ "next": "portal" });
        let facts = LinearFacts {
            rpc_profile: true,
            ..add_chain_facts()
        };
        assert!(apply_chat_rail(&mut body, &facts));
        assert_eq!(body["add_chain"]["from"], "base");
        assert_eq!(body["add_chain"]["to"], "mainnet");
        assert_eq!(body["add_chain"]["source_threshold"], 1);
        assert_eq!(
            body["add_chain"]["source_signers"][0],
            SAFE.to_checksum(None)
        );
    }

    #[test]
    fn hyper_initial_and_add_chain_request_explicit_plan_without_existing_safe_gate() {
        for source in [None, Some("base".into())] {
            let n = chat_next(&LinearFacts {
                operator_keystore: true,
                rpc_profile: true,
                chain: "hyperevm".into(),
                add_chain_from: source,
                ..LinearFacts::blank_chat()
            });
            assert_eq!(n.step, RailStep::CollectInputs);
            assert!(
                n.next.contains("setup_plan") && n.next.contains("owner_export"),
                "{}",
                n.next
            );
            assert!(!n.next.contains("configure_safe"));
            assert!(!n.next.contains("not new-Safe"));
        }
    }
}

#[cfg(test)]
mod acceptance_spec5_rail {
    //! The funding ask names the Safe address, the first-action tokens and one fresh get_balances;
    //! the deposit rail sits between guardian funding and completion and flips on any non-zero
    //! snapshot balance (safe_funded) or a recorded deposit.
    use super::*;
    use alloy::primitives::address;
    const SAFE: Address = address!("0x9000000000000000000000000000000000000013");

    fn ready() -> LinearFacts {
        LinearFacts {
            operator_keystore: true,
            rpc_profile: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            proposer: ProposerReadiness::Registered,
            corridor_packages_installed: true,
            corridor_composed: true,
            batch_proposed: true,
            batch_executed: true,
            guardian_funded: true,
            watchdog_prepared: true,
            package_ids: vec!["test/x".into()],
            safe: Some(SAFE),
            chain: "base".into(),
            first_action_tokens: vec!["USDC".into(), "WETH".into()],
            ..LinearFacts::blank_chat()
        }
    }

    #[test]
    fn the_funding_ask_names_address_tokens_and_one_fresh_balance_read() {
        let n = fund_safe_next(&ready());
        assert!(n.contains(&SAFE.to_checksum(None)), "{n}"); // the Safe address
        assert!(n.contains("USDC, WETH"), "{n}"); // the first-action tokens
        assert!(
            n.contains("get_balances") && n.contains("fresh=true"),
            "{n}"
        );
        assert!(n.contains("non-zero"), "{n}");
        assert!(n.contains("Base"), "{n}"); // the network
        // When no tokens are known, it points at get_first_action, never a blank list.
        let mut empty = ready();
        empty.first_action_tokens.clear();
        assert!(
            fund_safe_next(&empty).contains("get_first_action"),
            "{}",
            fund_safe_next(&empty)
        );
    }

    #[test]
    fn the_deposit_rail_is_between_guardian_funding_and_completion() {
        // Guardian not yet funded: the rail is at FundGuardian, not the deposit.
        let mut before = ready();
        before.guardian_funded = false;
        assert_eq!(chat_next(&before).step, RailStep::FundGuardian);
        // Guardian funded, watchdog prepared, Safe still empty: the deposit sit.
        let unfunded = ready();
        let n = chat_next(&unfunded);
        assert_eq!(n.step, RailStep::AhaDeposit);
        assert!(n.next.contains("get_balances"), "{}", n.next);
    }

    #[test]
    fn a_non_zero_snapshot_balance_completes_without_a_recorded_deposit() {
        // safe_funded (any non-zero snapshot balance) flips the deposit sit to done.
        let mut funded = ready();
        funded.safe_funded = true;
        assert_eq!(chat_next(&funded).step, RailStep::FreeComplete);
        // A recorded aha_deposit receipt also completes it.
        let mut deposited = ready();
        deposited.aha_deposited = true;
        assert_eq!(chat_next(&deposited).step, RailStep::FreeComplete);
        // Neither: still the deposit sit.
        assert_eq!(chat_next(&ready()).step, RailStep::AhaDeposit);
    }

    #[test]
    fn every_mid_flow_step_names_its_next_tool() {
        // Each pre-completion sit points at a concrete tool or Safe action; only
        // FreeComplete is a terminal wait on the user's choice.
        // (facts, the tool that sit must name). Tool names appear in prose, not
        // always in backticks, so assert the concrete tool for each sit.
        let cases: [(LinearFacts, &str); 4] = [
            (LinearFacts::blank_chat(), "create_operator_keystore"),
            (
                LinearFacts {
                    operator_keystore: true,
                    ..LinearFacts::blank_chat()
                },
                "record_rpc_profile",
            ),
            (
                {
                    let mut f = ready();
                    f.guardian_funded = false;
                    f
                },
                "get_protection_plan",
            ),
            (ready(), "get_balances"),
        ];
        for (f, tool) in cases {
            let n = chat_next(&f);
            assert_ne!(n.step, RailStep::FreeComplete);
            assert!(
                n.next.contains(tool),
                "step {:?} does not name {tool}: {}",
                n.step,
                n.next
            );
        }
    }
}

#[cfg(test)]
mod completion_status_tests {
    use super::*;

    /// Once the working kit is done (funded or not), the status carries `completion`, whichever
    /// surface finished setup.
    #[test]
    fn completion_is_due_once_the_working_kit_is_done() {
        assert!(completion_due(RailStep::AhaDeposit));
        assert!(completion_due(RailStep::FreeComplete));
        for step in [
            RailStep::OwnerExecute,
            RailStep::FundGuardian,
            RailStep::PrepareWatchdog,
        ] {
            assert!(!completion_due(step));
        }
    }

    /// A verified completion leaves nothing in the status that says otherwise: ready, the one next
    /// step, no stale stage or batch advice.
    #[test]
    fn a_verified_completion_settles_the_whole_status() {
        let mut body = serde_json::json!({
            "ready": false,
            "disposition": "incomplete",
            "summary": "fund the Safe AND the operator/guardian gas",
            "readiness_note": "Orbit hasn't finished its full check of this Safe yet.",
            "readiness_detail": "verify_setup has not run",
            "next": "Selected-package setup is confirmed on chain. Review the package's action and risk requirements before execution",
            "batch_prerequisites": {"execution_confirmed": true, "next": "Generate the batch for review"},
            "stages": [{"stage": "curator_auth", "next_action": "run `orbit-mcp onboard`"}],
            "recovery_backup": {"saved_by_user": true, "next": "The recovery backup is saved; nothing more to ask."},
            "completion": {"ready": true, "next": "Setup is verified and the Safe is empty. Tell the user they can fund it now."}
        });
        settle_completed_status(&mut body);
        assert_eq!(body["ready"], true);
        assert_eq!(body["disposition"], "ready");
        assert_eq!(body["next"], body["completion"]["next"]);
        assert!(body.get("readiness_note").is_none_or(|v| v.is_null()));
        let text = body.to_string();
        for stale in [
            "Generate the batch",
            "orbit-mcp onboard",
            "operator/guardian gas",
            "Review the package",
        ] {
            assert!(!text.contains(stale), "{stale}: {text}");
        }
    }

    const NETWORK: &str = "Base";
    const ADDRESS: &str = "0x00000000000000000000000000000000000000Aa";

    fn suggested() -> Vec<String> {
        vec!["USDC".to_string(), "WETH".to_string()]
    }

    /// The funding ask for an empty or unreadable Safe, word for word.
    fn funding_ask() -> String {
        format!(
            "Setup is verified and the Safe is empty. Tell the user: \"Your wallet is ready and empty. To start, send USDC or WETH on {NETWORK} to {ADDRESS}. Tell me when it's sent.\" Supported first-action tokens are USDC, WETH. Then wait for the user to say it is sent and read `get_balances` with fresh=true; continue when a balance is non-zero. Do not list verification details."
        )
    }

    /// "Funded" is the existing snapshot read reporting a non-zero raw amount; no threshold of
    /// Orbit's own. Unreadable amounts with nothing non-zero beside them are unknown, not empty and
    /// not funded.
    #[test]
    fn safe_funding_comes_from_the_snapshot_amounts_alone() {
        assert_eq!(
            SafeFunding::from_raw_amounts(["0", "1"]),
            SafeFunding::Funded
        );
        assert_eq!(
            SafeFunding::from_raw_amounts(["garbled", "5"]),
            SafeFunding::Funded
        );
        assert_eq!(
            SafeFunding::from_raw_amounts(["0", "0"]),
            SafeFunding::Empty
        );
        assert_eq!(SafeFunding::from_raw_amounts([]), SafeFunding::Empty);
        assert_eq!(
            SafeFunding::from_raw_amounts(["0", "garbled"]),
            SafeFunding::Unknown
        );
    }

    /// A verified completion with a funded Safe offers five next moves, "Build your portfolio"
    /// first and recommended, routed to the portfolio-construction skill. The user picks; the agent
    /// does not start it by itself.
    #[test]
    fn a_funded_completion_recommends_building_the_portfolio_first() {
        let next = completion_next(SafeFunding::Funded, NETWORK, ADDRESS, &suggested());
        for needle in [
            "five next moves",
            "Build your portfolio",
            "recommended",
            "orbit-portfolio-construction",
            "make a trade",
            "set up a new chain",
            "view the owner portal",
            "subscribe",
            "Wait for the user's choice",
        ] {
            assert!(next.contains(needle), "`{needle}` missing: {next}");
        }
        let build = next.find("Build your portfolio").unwrap();
        let trade = next.find("make a trade").unwrap();
        assert!(
            build < trade,
            "portfolio construction is listed first: {next}"
        );
        for stale in [
            "four next moves",
            "nothing else",
            "Start the",
            "start it now",
        ] {
            assert!(!next.contains(stale), "`{stale}` in: {next}");
        }
        // The settled status relays it as its own `next`.
        let mut body = serde_json::json!({"completion": {"ready": true, "next": next}});
        settle_completed_status(&mut body);
        assert_eq!(body["next"], body["completion"]["next"]);
    }

    fn snapshot(raws: &[&str]) -> Vec<crate::portfolio::StoredBalance> {
        serde_json::from_value(serde_json::Value::Array(
            raws.iter()
                .enumerate()
                .map(|(i, raw)| {
                    serde_json::json!({
                        "address": format!("0x{:040x}", i + 1),
                        "symbol": "USDC",
                        "decimals": 6,
                        "raw": raw,
                        "amount": raw,
                    })
                })
                .collect(),
        ))
        .expect("snapshot rows")
    }

    /// The wiring from the stored snapshot to `next`. The call site hands the snapshot over whole,
    /// so hard-wiring "empty" (or "funded") anywhere on that path turns one of these red.
    #[test]
    fn completion_from_the_snapshot_follows_what_the_snapshot_holds() {
        let (funding, funded, next) =
            completion_from_snapshot(snapshot(&["0", "2500000"]), NETWORK, ADDRESS, &suggested());
        assert_eq!(funding, SafeFunding::Funded);
        assert_eq!(funded.len(), 1);
        assert_eq!(funded[0].raw, "2500000");
        assert!(next.contains("orbit-portfolio-construction"), "{next}");

        let (funding, funded, next) =
            completion_from_snapshot(snapshot(&["0", "0"]), NETWORK, ADDRESS, &suggested());
        assert_eq!(funding, SafeFunding::Empty);
        assert!(funded.is_empty());
        assert_eq!(next, funding_ask());

        let (funding, _, next) =
            completion_from_snapshot(snapshot(&["0", "n/a"]), NETWORK, ADDRESS, &suggested());
        assert_eq!(funding, SafeFunding::Unknown);
        assert_eq!(next, funding_ask());
    }

    /// An empty Safe keeps the funding ask and names no skill.
    #[test]
    fn an_unfunded_completion_keeps_the_funding_ask() {
        let next = completion_next(SafeFunding::Empty, NETWORK, ADDRESS, &suggested());
        assert_eq!(next, funding_ask());
        assert!(!next.contains("orbit-portfolio-construction"), "{next}");
        assert!(!next.contains("Build your portfolio"), "{next}");
    }

    /// When the holdings cannot be read, completion keeps its funding `next` and adds nothing.
    #[test]
    fn an_unreadable_completion_keeps_todays_next() {
        let next = completion_next(SafeFunding::Unknown, NETWORK, ADDRESS, &suggested());
        assert_eq!(next, funding_ask());
        let fallback = completion_next(SafeFunding::Unknown, NETWORK, ADDRESS, &[]);
        assert!(
            fallback.contains("the ones get_first_action lists"),
            "{fallback}"
        );
        assert!(
            !fallback.contains("orbit-portfolio-construction"),
            "{fallback}"
        );
    }
}

/// The chat rail's overlay states and the one cursor setter.
#[cfg(test)]
mod stable_s1_tests {
    use super::*;

    fn ready_for_batch() -> LinearFacts {
        LinearFacts {
            operator_keystore: true,
            rpc_profile: true,
            collect_inputs: true,
            module_deployed: true,
            ownership_transferred: true,
            corridor_packages_installed: true,
            corridor_composed: true,
            proposer: ProposerReadiness::Registered,
            safe: Some(Address::repeat_byte(0x11)),
            ..LinearFacts::blank_chat()
        }
    }

    #[test]
    fn set_cursor_moves_current_and_its_stage_id_together() {
        let mut body = serde_json::json!({"current": "a", "current_stage_id": "b", "next": "n"});
        set_cursor(&mut body, "finalize_setup", None, Some("s"));
        assert_eq!(body["current"], "finalize_setup");
        assert_eq!(body["current_stage_id"], "finalize_setup");
        assert_eq!(body["next"], "n", "next changes only when given");
        assert_eq!(body["summary"], "s");
    }

    #[test]
    fn a_batch_with_the_owner_is_approved_not_proposed_again() {
        let f = ready_for_batch();
        assert_eq!(chat_next(&f).step, RailStep::ProposeBatch);
        let handed = LinearFacts {
            batch_handed_over: true,
            ..f
        };
        let n = chat_next(&handed);
        assert_eq!(n.step, RailStep::OwnerExecute);
        assert!(
            n.next.contains("Do not generate or propose it again"),
            "{}",
            n.next
        );
        assert_eq!(owner_line(n.step), "Next: you approve the setup.");
    }

    #[test]
    fn an_adopted_safe_goes_to_its_packages_never_to_inputs_or_creation() {
        let adopted = LinearFacts {
            operator_keystore: true,
            adopted: true,
            safe: Some(Address::repeat_byte(0x22)),
            ..LinearFacts::blank_chat()
        };
        let n = chat_next(&adopted);
        assert_eq!(n.step, RailStep::InstallCorridorPackages, "{}", n.next);
        assert!(!n.next.contains("record_quick_setup_inputs"), "{}", n.next);
        let installed = LinearFacts {
            corridor_packages_installed: true,
            ..adopted
        };
        assert_eq!(chat_next(&installed).step, RailStep::ComposeCorridor);
    }

    #[test]
    fn only_the_guardian_missing_names_the_guardian_key() {
        let f = LinearFacts {
            operator_keystore: true,
            guardian_key_missing: true,
            ..LinearFacts::blank_chat()
        };
        let n = chat_next(&f);
        assert_eq!(n.step, RailStep::Keystore);
        assert!(n.next.contains("role: guardian"), "{}", n.next);
        assert!(
            !n.next.contains("Create the operator key now"),
            "{}",
            n.next
        );
    }

    /// The approval step gives the owner one route: their Safe app queue, or the file.
    #[test]
    fn the_approval_step_names_only_the_route_in_use() {
        let queue = LinearFacts {
            safe: Some(Address::repeat_byte(1)),
            ..LinearFacts::blank_chat()
        };
        let next = owner_execute_next(&queue);
        assert!(
            next.contains("\"Your setup is waiting for you in your Safe app: https://app.safe.global/transactions/queue?safe=base:"),
            "{next}"
        );
        assert!(!next.contains("file") && !next.contains("import"), "{next}");
        let file = LinearFacts {
            owner_export: true,
            ..queue
        };
        let next = owner_execute_next(&file);
        assert!(
            next.contains(
                "\"Here is your setup as a file. Open https://app.safe.global/apps/open?safe=base:"
            ),
            "{next}"
        );
        assert!(
            !next.contains("waiting for you") && !next.contains("queue"),
            "{next}"
        );
    }

    #[test]
    fn owed_limits_come_before_composing_and_the_batch() {
        let f = LinearFacts {
            corridor_composed: false,
            limits_owed: true,
            ..ready_for_batch()
        };
        let n = chat_next(&f);
        assert_eq!(n.step, RailStep::Limits);
        assert!(n.next.contains("propose_global_mandate"), "{}", n.next);
        let pending = LinearFacts {
            limits_pending_signature: true,
            ..f
        };
        assert!(
            chat_next(&pending)
                .next
                .contains("present_mandate_for_signing")
        );
        assert_eq!(owner_line(RailStep::Limits), "Next: set your limits.");
    }

    #[test]
    fn unread_guardian_gas_asks_for_nothing() {
        let f = LinearFacts {
            operator_keystore: true,
            batch_executed: true,
            guardian_gas_unchecked: true,
            ..LinearFacts::blank_chat()
        };
        let n = chat_next(&f);
        assert_eq!(n.step, RailStep::FundGuardian);
        assert!(n.next.contains("couldn't check"), "{}", n.next);
        assert!(!n.next.contains("get_protection_plan"), "{}", n.next);
        let mut body = serde_json::json!({});
        apply_chat_rail(&mut body, &f);
        assert!(body["summary"].as_str().unwrap().contains("couldn't check"));
    }

    #[test]
    fn a_host_without_the_watchdog_says_setup_cannot_finish_here() {
        let f = LinearFacts {
            operator_keystore: true,
            batch_executed: true,
            guardian_funded: true,
            watchdog_unsupported: true,
            ..LinearFacts::blank_chat()
        };
        let n = chat_next(&f);
        assert_eq!(n.step, RailStep::PrepareWatchdog);
        assert!(n.next.contains("can't finish here"), "{}", n.next);
        assert!(
            n.next.contains("Do not call prepare_watchdog"),
            "{}",
            n.next
        );
    }

    #[test]
    fn add_a_network_steps_name_the_source_and_the_revision() {
        let f = LinearFacts {
            operator_keystore: true,
            chain: "mainnet".into(),
            add_chain_from: Some("base".into()),
            add_chain_source_safe: Some("base-safe".into()),
            ..LinearFacts::blank_chat()
        };
        for facts in [
            f.clone(),
            LinearFacts {
                rpc_profile: true,
                ..f.clone()
            },
            LinearFacts {
                rpc_profile: true,
                collect_inputs: true,
                ..f.clone()
            },
        ] {
            let n = chat_next(&facts);
            assert!(n.next.contains("source_safe=`base-safe`"), "{}", n.next);
            assert!(n.next.contains("get_add_chain_context"), "{}", n.next);
            assert!(n.next.contains("context_revision"), "{}", n.next);
        }
    }
}
