//! The onboarding state machine Orbit executes — not a flow the agent invents.
//!
//! Stage predicates MUST be the same functions every other surface uses.
//! [`StageFacts`] is filled by one gatherer; predicates are pure over that
//! struct. [`require`] is the ordering gate (`compose_root` needs
//! [`Stage::MandateDrafted`]).

pub(crate) const CREDENTIAL_NEXT: &str = "For the configured Safe and selected chain, call get_credential_quote with the Safe's configured name as safe (expected_safe and expected_chain_id are optional checks); reuse an existing credential when available. Otherwise call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). If it answers refused, relay its owner_words as written and wait; do not retry on your own. Orbit stores the credential internally. Then install_package for the confirmed selection. Do not request a key in chat. An existing key can be registered by the user in their private local register-api-key prompt.";

use serde::{Deserialize, Serialize};

use crate::truth::Tri;

/// The stages, in the order §2.1 defines them.
///
/// `Ord` is derived from declaration order and is load-bearing — [`require`]
/// compares stages, so reordering these variants reorders onboarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    ChainsSelected,
    IdentityOk,
    KeysReady,
    Discovered,
    ScopeSelected,
    CuratorAuth,
    PackagesReady,
    FeedLive,
    MandateDrafted,
    Composed,
    MandateSigned,
    BatchExecuted,
    Funded,
}

impl Stage {
    pub const ALL: [Stage; 13] = [
        Stage::ChainsSelected,
        Stage::IdentityOk,
        Stage::KeysReady,
        Stage::Discovered,
        Stage::ScopeSelected,
        Stage::CuratorAuth,
        Stage::PackagesReady,
        Stage::FeedLive,
        Stage::MandateDrafted,
        Stage::Composed,
        Stage::MandateSigned,
        Stage::BatchExecuted,
        Stage::Funded,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Stage::ChainsSelected => "chains_selected",
            Stage::IdentityOk => "identity_ok",
            Stage::KeysReady => "keys_ready",
            Stage::Discovered => "discovered",
            Stage::ScopeSelected => "scope_selected",
            Stage::CuratorAuth => "curator_auth",
            Stage::PackagesReady => "packages_ready",
            Stage::FeedLive => "feed_live",
            Stage::MandateDrafted => "mandate_drafted",
            Stage::Composed => "composed",
            Stage::MandateSigned => "mandate_signed",
            Stage::BatchExecuted => "batch_executed",
            Stage::Funded => "funded",
        }
    }

    /// Whose action this stage represents — not who must act next. A done
    /// stage still counts, or the human-action total drifts as work completes.
    pub fn actor_in(&self, f: &StageFacts) -> &'static str {
        match self {
            // Unknown holdings must not drop the human from the count.
            Stage::ScopeSelected => match f.holdings_to_choose {
                Tri::Known(false) => "kit",
                _ => "user",
            },
            _ => self.actor(),
        }
    }

    /// Static default when [`Self::actor_in`] has no facts. Prefer `actor_in`.
    pub fn actor(&self) -> &'static str {
        match self {
            // A credential paste is the user's, not an Orbit step.
            Stage::ChainsSelected | Stage::ScopeSelected | Stage::CuratorAuth | Stage::Funded => {
                "user"
            }
            Stage::IdentityOk
            | Stage::KeysReady
            | Stage::Discovered
            | Stage::PackagesReady
            // Observed, not performed — not a human action.
            | Stage::FeedLive
            | Stage::Composed => "kit",
            // Named for the human: a mandate nobody read is the failure mode.
            Stage::MandateDrafted => "user",
            Stage::MandateSigned | Stage::BatchExecuted => "owner",
        }
    }

    fn what(&self) -> &'static str {
        match self {
            Stage::ChainsSelected => "choose which chains this Safe operates on",
            Stage::IdentityOk => "verify the same Safe and module exist on every selected chain",
            Stage::KeysReady => "create the operator and guardian keystores",
            Stage::Discovered => "enumerate existing positions and idle balances",
            // Derived from discovery, not a prompt Orbit does not ask.
            Stage::ScopeSelected => {
                "derive the managed set from discovery (narrow it by composing fewer positions)"
            }
            Stage::CuratorAuth => {
                "register the curator's feed credential locally, BEFORE installing packages"
            }
            Stage::PackagesReady => "install the selected packages and authenticate their feeds",
            Stage::MandateDrafted => "answer the profile and derive the mandate",
            Stage::Composed => "compose the instruction root",
            Stage::MandateSigned => "sign the mandate (EIP-191, owner page)",
            Stage::BatchExecuted => "execute the single owner batch",
            Stage::FeedLive => "confirm the curator feed is serving fresh data",
            // Every address that has to hold something before a first action can run.
            Stage::Funded => {
                "fund the Safe AND the operator/guardian gas, and confirm the portfolio agrees"
            }
        }
    }
}

/// `state` per §2.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageState {
    /// Cannot proceed and the user cannot fix it alone.
    Blocked,
    /// Not yet reached — an earlier stage is outstanding.
    Pending,
    /// This is the stage to work on now.
    Active,
    Done,
    /// The evidence is a read that failed. §2.5: never `done`.
    Unknown,
}

/// One stage, as reported.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageReport {
    pub stage: Stage,
    pub label: &'static str,
    pub state: StageState,
    pub actor: &'static str,
    pub what: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocking_reason: Option<String>,
    pub next_action: String,
    /// REQUIRED when `actor` is a third party, so the user has a way to ask (URL, ticket or SLA).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

/// The answer to "what remains and who must act".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingStatus {
    pub safe: String,
    pub stages: Vec<StageReport>,
    /// The stage to work on now, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Stage>,
    /// All stages done AND nothing blocking.
    pub ready: bool,
    /// `incomplete` vs `blocked_on_third_party`.
    pub disposition: &'static str,
    pub summary: String,
    /// Why readiness is NOT ESTABLISHED, when it is not.
    ///
    /// `ready` includes verify_setup's own verdict, which this surface carries rather than
    /// computes. With no verdict to carry, `ready:false` would look like "a stage is
    /// incomplete" while the paused/suspended state, loss caps, operator authorization, routes
    /// and watchdog liveness were never consulted.
    ///
    /// `None` when readiness IS established either way.
    ///
    /// In owner words, because agents repeat it; the carrier's own reason (which names the
    /// tool to run) is `readiness_detail`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readiness_note: Option<String>,
    /// The carrier's own reason readiness is not established, for the agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readiness_detail: Option<String>,
}

/// Everything a stage predicate is allowed to look at.
///
/// **This struct is the enforcement mechanism.** Each field is filled by the
/// one gatherer that owns that fact, using the SAME function every other
/// surface calls — `is_placeholder` for rootedness, `governing_mandate` for
/// what governs, `SetupReport::ready` for readiness. A predicate below receives
/// only this, so it has nothing to re-derive from and no provider to read with.
///
/// `Tri` throughout: a fact whose evidence is a chain read that is currently
/// failing must be `unknown`, never `done` (§2.5).
#[derive(Debug, Clone, Default)]
pub struct StageFacts {
    /// Chains configured for this Safe (from `settings.machines`).
    pub chains: Vec<String>,
    /// Same Safe + module verified on every selected chain.
    pub identity_verified: Tri<bool>,
    /// Operator AND guardian keystores exist and are readable.
    pub operator_key: Tri<bool>,
    pub guardian_key: Tri<bool>,
    /// Positions + balances enumerated from the position index. The fact
    /// gatherer always sets this; `None` only in a hand-built facts object.
    pub discovery: Option<Tri<bool>>,
    /// The user has chosen the managed set. Set alongside `discovery`.
    pub scope: Option<Tri<bool>>,
    /// `Known(false)` = nothing to choose; `Known(true)` = a human decides.
    /// Not the same as `scope` (already composed vs empty).
    pub holdings_to_choose: Tri<bool>,
    /// Every curator Orbit must authenticate to has a resolvable credential.
    /// `Unknown` if the store could not be read — never `done` off a failed read.
    pub curator_auth: Tri<bool>,
    /// The curators the user still has to register a credential for, in the
    /// order they should be named. Empty when nothing is outstanding.
    pub curators_needing_auth: Vec<String>,
    /// Installed package count and whether their feeds authenticate.
    pub packages_installed: usize,
    pub feeds_authenticated: Tri<bool>,
    /// A package whose signed manifest needs a mandate (venue positions,
    /// perps), or any optional package beyond the two corridor packages
    /// is installed. With only the corridor packages this is false,
    /// and the 13-stage machine skips `MandateDrafted` / `MandateSigned`.
    pub venue_mandate_required: bool,
    /// A mandate document exists for this fleet (drafted or active).
    pub mandate_drafted: Tri<bool>,
    /// A mandate is ACTIVE and governing — from `governing_mandate`, the same
    /// single resolver `get_portfolio` and the owner page use.
    pub mandate_active: crate::governance::MandateActive,
    /// A mandate document is ON DISK and REFUSED — `Some(note)` carries the
    /// file to fix and the loader's own words.
    ///
    /// A SEPARATE fact from `mandate_active`, which stays `Known(false)` here (no mandate
    /// governs): turning a true fact into an `unknown` to carry a message would make a refusal
    /// arrive as an absence.
    pub mandate_refused: Option<String>,
    /// The safe has a real instruction library — `!is_placeholder`, the same
    /// predicate the per-safe execution gate and verify_setup use.
    pub rooted: crate::instructions::library::Rootedness,
    /// A root for this Safe is composed and waits for the owner batch that installs it: the
    /// same composed-root record and last compose attempt
    /// `batch_prerequisites.composition_available` reads. On a first setup the library is
    /// loaded (`rooted`) only once that batch executes. False once the first setup is
    /// complete (a finished Safe's old record never stands in for a library that did not
    /// load).
    pub root_composed: bool,
    /// The composed root matches on-chain — from `verify::matches`, the
    /// canonical zero-guarded predicate.
    pub root_active_onchain: crate::instructions::verify::RootOnChain,
    /// `SetupReport::ready` — NOT recomputed here.
    pub setup_ready: crate::setup::CarriedReadiness,
    /// NAV is above zero.
    pub funded: Tri<bool>,
    /// The other facts a first action needs; `funded_state` composes them.
    ///
    /// `get_portfolio` agrees that the Safe holds value: a second opinion kept as its own fact
    /// rather than folded into `funded`, since "the snapshot says NAV" and "the live read
    /// agrees" are two claims.
    pub portfolio_agrees: Tri<bool>,
    /// The operator EOA holds gas on every selected chain. It broadcasts every
    /// action and pays for it.
    pub operator_gas: crate::setup::GasSufficiency,
    /// `isGuardian(addr)` is true on chain. A guardian that was never
    /// registered cannot pause, whatever its balance.
    pub guardian_registered: Tri<bool>,
    /// The guardian EOA holds gas. `pause` is a TRANSACTION: a circuit
    /// breaker that can detect a loss and cannot afford to act on it is not a
    /// circuit breaker.
    pub guardian_gas: crate::setup::GasSufficiency,
    /// The curator feed is serving fresh data — `staleness_tier == fresh`.
    /// With no market data ever ingested, staleness degrades to l2 and
    /// nothing can be opened. Exits, repayments and closes still run.
    pub feed_fresh: Tri<bool>,
    /// The installed packages whose curator feed refused with HTTP 402 (the paid plan
    /// lapsed), from the feed cache's own record. Not empty: `feed_live` is `blocked` on the
    /// plan, whatever the freshness read says, and it is not a setup stage left to work on.
    pub feeds_lapsed: Vec<String>,
    /// Blockers whose actor is a third party, with their contact path.
    pub third_party_blockers: Vec<(String, String, Option<String>)>,
    /// `Some` = owner page probed and down (note names the fix). `None` = up,
    /// not applicable, or not probed.
    pub owner_page_down: Option<String>,
    /// The TOKENLESS signing URL (`…/proposed_mandate`), set when the page
    /// answered the probe. Safe to relay in chat by design:
    /// everything behind it is inert without a Safe-owner EIP-191
    /// signature.
    pub owner_page_url: Option<String>,
}

/// Stage facts kept beside [`StageFacts`] (whose every field is classified in
/// `cross_surface`), for the "not yet" answers and the configuration-only Safe. The default is
/// "none of these apply".
#[derive(Debug, Clone, Default)]
pub struct StageExtras {
    /// The Safe answers and its module has no code yet: the owner's setup approval creates
    /// it. Facts about the module are "not yet", never "couldn't check".
    pub module_not_created_yet: bool,
    /// The Safe's config records no module at all (zero
    /// address). Getting one is this Safe's next step whatever the chain
    /// answers, so an unread `identity_ok` keeps the cursor (the screen then
    /// offers `discover-module` / `configure_safe`).
    pub module_unrecorded: bool,
    /// The feed's freshness is defined by the owner's
    /// limits, which are owed and not signed yet.
    pub feed_waits_for_limits: bool,
    /// Every installed package declares no positions
    /// on this network, so no instruction root is owed.
    pub configuration_only: bool,
    /// For a configuration-only Safe, whether its
    /// owner batch ran (the module is enabled on the Safe).
    pub module_enabled_on_safe: Tri<bool>,
}

/// Map a blocker actor to a `'static` str. Closed set (`Fixer`); unknown
/// becomes `"third_party"` — never `Box::leak`.
fn third_party_actor(who: &str) -> &'static str {
    match who {
        "makina" => "makina",
        "curator" => "curator",
        "provider" => "provider",
        _ => "third_party",
    }
}

/// The state of one stage. Pure — a function of [`StageFacts`] alone.
fn state_of(stage: Stage, f: &StageFacts, x: &StageExtras) -> (StageState, Option<String>) {
    // `Tri` → state, with unknown preserved as unknown rather than collapsed to
    // not-done. This is the whole point of taking `Tri` instead of `bool`.
    let from = |t: &Tri<bool>| -> (StageState, Option<String>) {
        match t {
            Tri::Known(true) => (StageState::Done, None),
            Tri::Known(false) => (StageState::Pending, None),
            Tri::Unknown(why) => (StageState::Unknown, Some(why.clone())),
        }
    };

    match stage {
        Stage::ChainsSelected => {
            if f.chains.is_empty() {
                (
                    StageState::Pending,
                    Some("no safe is configured yet".into()),
                )
            } else {
                (StageState::Done, None)
            }
        }
        Stage::IdentityOk if x.module_not_created_yet && !f.identity_verified.is_true() => {
            (StageState::Pending, Some(MODULE_BY_SETUP_APPROVAL.into()))
        }
        Stage::IdentityOk => from(&f.identity_verified),
        Stage::KeysReady => match (&f.operator_key, &f.guardian_key) {
            (Tri::Known(true), Tri::Known(true)) => (StageState::Done, None),
            (Tri::Unknown(w), _) | (_, Tri::Unknown(w)) => (StageState::Unknown, Some(w.clone())),
            (Tri::Known(false), _) => (
                StageState::Pending,
                Some("the operator keystore does not exist yet".into()),
            ),
            _ => (
                StageState::Pending,
                // The guardian is NOT deferrable: without it there is no watchdog rail at all.
                Some(
                    "the guardian keystore does not exist yet — it rides the same batch as the \
                     operator, and deferring it is what left the previous install permanently \
                     without a watchdog"
                        .into(),
                ),
            ),
        },
        // The fact gatherer always sets both of these, so the None arms below cannot fire from
        // the live path; they cover a hand-built facts object that leaves the Option unset,
        // where "was not derived" beats a stale placeholder.
        Stage::Discovered => match &f.discovery {
            Some(t) => from(t),
            None => (
                StageState::Unknown,
                Some("holdings discovery was not derived — refresh state and ask again".into()),
            ),
        },
        Stage::ScopeSelected => match &f.scope {
            Some(t) => from(t),
            None => (
                StageState::Unknown,
                Some("scope selection was not derived — refresh state and ask again".into()),
            ),
        },
        Stage::CuratorAuth => match &f.curator_auth {
            Tri::Known(true) => (StageState::Done, None),
            Tri::Known(false) => (
                StageState::Pending,
                Some(match f.curators_needing_auth.as_slice() {
                    [] => "no feed credential is registered yet".to_string(),
                    names => format!(
                        "no feed credential is registered for {} — authenticate before loading its protected catalog; missing authentication does not establish a package price or chain support",
                        names.join(", ")
                    ),
                }),
            ),
            Tri::Unknown(w) => (StageState::Unknown, Some(w.clone())),
        },
        Stage::PackagesReady => {
            if f.packages_installed == 0 {
                return (
                    StageState::Pending,
                    Some("no package is installed for this safe".into()),
                );
            }
            match &f.feeds_authenticated {
                Tri::Known(true) => (StageState::Done, None),
                Tri::Known(false) => (
                    StageState::Pending,
                    Some("an installed package's data feed is not authenticated".into()),
                ),
                Tri::Unknown(w) => (StageState::Unknown, Some(w.clone())),
            }
        }
        Stage::MandateDrafted => {
            if !f.venue_mandate_required && !f.mandate_drafted.is_true() {
                (
                    StageState::Done,
                    Some(crate::onboard::corridor::no_mandate_reason().into()),
                )
            } else {
                from(&f.mandate_drafted)
            }
        }
        // Nothing to compose is not a missing step.
        Stage::Composed if x.configuration_only && !f.rooted.is_true() => {
            (StageState::Done, Some(CONFIGURATION_ONLY_REASON.into()))
        }
        // Composed and waiting for the owner batch is composed.
        Stage::Composed if f.root_composed && !f.rooted.is_true() => (StageState::Done, None),
        Stage::Composed => from(f.rooted.as_tri()),
        Stage::MandateSigned => {
            if !f.venue_mandate_required
                && !f.mandate_active.is_true()
                && f.mandate_refused.is_none()
            {
                (
                    StageState::Done,
                    Some(crate::onboard::corridor::no_mandate_reason().into()),
                )
            } else {
                from(f.mandate_active.as_tri())
            }
        }
        Stage::BatchExecuted if x.configuration_only && !f.rooted.is_true() => {
            from(&x.module_enabled_on_safe)
        }
        Stage::BatchExecuted => from(f.root_active_onchain.as_tri()),
        Stage::FeedLive if !f.feeds_lapsed.is_empty() => (
            StageState::Blocked,
            Some(format!(
                "the paid plan has lapsed: the curator's feed refuses access (payment required) \
                 for {}",
                f.feeds_lapsed.join(", ")
            )),
        ),
        Stage::FeedLive if x.feed_waits_for_limits => (
            StageState::Pending,
            Some("the feed check starts once the owner's limits are signed".into()),
        ),
        Stage::FeedLive => from(&f.feed_fresh),
        Stage::Funded => funded_state(f, x),
    }
}

/// `funded` is every address that must hold value before a first action can
/// run (Safe assets, operator gas, guardian gas + registration). Unreadable
/// facts are `unknown`, never `done`. One stage: the reason names which
/// address is short.
fn funded_state(f: &StageFacts, x: &StageExtras) -> (StageState, Option<String>) {
    // Every unreadable fact first: a stage that reports `pending` off a failed
    // read tells the user to go do something they may have already done.
    let unknown: Vec<&str> = [
        (&f.funded, "the Safe's balance"),
        (&f.portfolio_agrees, "the latest portfolio reading"),
        (f.operator_gas.as_tri(), "the operator's gas balance"),
        (&f.guardian_registered, "guardian registration on chain"),
        (f.guardian_gas.as_tri(), "the guardian's gas balance"),
    ]
    .into_iter()
    .filter_map(|(t, name)| matches!(t, Tri::Unknown(_)).then_some(name))
    .collect();
    if !unknown.is_empty() {
        // "couldn't check", never "go fund it": the Safe may already hold funds that could
        // not be read just now.
        return (
            StageState::Unknown,
            Some(format!(
                "couldn't check {} just now. This is not a sign the Safe needs funding: the \
                 stage waits for a reading rather than assuming either way",
                unknown.join(", ")
            )),
        );
    }

    let missing: Vec<&str> = [
        (&f.funded, "the Safe holds no assets"),
        (
            &f.portfolio_agrees,
            "the live portfolio read does not agree that the Safe holds value",
        ),
        (
            f.operator_gas.as_tri(),
            "the operator EOA has no gas — it broadcasts every action and pays for it, so the \
             first action fails at broadcast",
        ),
        (
            &f.guardian_registered,
            if x.module_not_created_yet {
                "the guardian is registered by the owner's setup approval, which hasn't run yet"
            } else {
                "the guardian is not registered on chain (`isGuardian` is false) — nothing can pause \
                 this module"
            },
        ),
        (
            f.guardian_gas.as_tri(),
            "the guardian EOA has no gas — `pause()` is a transaction, so the breaker can detect \
             a loss and cannot act on it",
        ),
    ]
    .into_iter()
    .filter_map(|(t, why)| matches!(t, Tri::Known(false)).then_some(why))
    .collect();

    if missing.is_empty() {
        (StageState::Done, None)
    } else {
        (
            StageState::Pending,
            Some(format!(
                "not ready to execute a first action: {}",
                missing.join("; ")
            )),
        )
    }
}

/// A module the owner's setup approval creates.
pub const MODULE_BY_SETUP_APPROVAL: &str =
    "the module is created by the owner's setup approval, which hasn't run yet";

/// The `composed` reason for a configuration-only Safe.
pub const CONFIGURATION_ONLY_REASON: &str = "nothing to compose: every installed package \
     declares no positions on this network, so no instruction root is owed";

/// The keys step when only the guardian key is missing.
pub const GUARDIAN_KEY_NEXT: &str = "create_operator_keystore with role: guardian — the \
     operator key exists; this creates the missing guardian key and never overwrites the \
     operator's";

/// A stage whose answer waits on a later stage (or
/// could not be read) is never the one to work on while a later stage is.
fn waits_on_a_later_stage(stage: Stage, state: StageState, x: &StageExtras) -> bool {
    (state == StageState::Unknown && !(stage == Stage::IdentityOk && x.module_unrecorded))
        || (stage == Stage::IdentityOk && x.module_not_created_yet)
        // Orbit derives the managed set from the composed root.
        || (stage == Stage::ScopeSelected && state == StageState::Pending)
        || (stage == Stage::FeedLive && x.feed_waits_for_limits)
}

/// `funded`'s next action while one of its facts could not be
/// read. It asks for nothing: the Safe may already hold funds.
pub const FUNDED_UNCHECKED_NEXT: &str = "Orbit couldn't check this just now, so don't ask the \
     user to fund anything on this basis. Call get_portfolio for this Safe: if it shows funds, \
     nothing is needed here. Ask again later if it still can't be read.";

/// The opening of any other stage's next action while it
/// could not be read, so `next_action` agrees with the summary.
pub const UNCHECKED_NEXT: &str = "Orbit couldn't check whether this stage is done just now, so \
     don't ask the user to do it on this basis. Ask again later.";

/// `feed_live`'s next action while the paid plan has lapsed.
pub const FEED_LAPSED_NEXT: &str = "The paid plan has lapsed, so the curator's feed refuses its packages' data. Read get_billing_status and follow its line; renewing is the owner's choice. Nothing in setup is waiting, and exits still run.";

fn next_action(stage: Stage) -> &'static str {
    match stage {
        Stage::ChainsSelected => "run `orbit-mcp onboard` and choose your chains (multi-select)",
        Stage::IdentityOk => "`orbit-mcp discover-module --safe <addr> --chain <name>` per chain",
        Stage::KeysReady => {
            "create_operator_keystore (recommended — the agent generates it) or `orbit-mcp \
             keystore-create --role operator` in the user's terminal"
        }
        Stage::Discovered => {
            "`orbit-mcp verify_setup` — holdings are enumerated from the position index"
        }
        // Orbit-derived; must not tell the user to choose.
        Stage::ScopeSelected => {
            "nothing — Orbit derives the managed set from discovery. To manage LESS, compose \
             fewer positions"
        }
        // Refined in `status` with the curator's actual name — this is the
        // fallback for a facts object that names none.
        Stage::CuratorAuth => CREDENTIAL_NEXT,
        Stage::PackagesReady => {
            "install_package for every package in the confirmed setup selection for this chain"
        }
        Stage::MandateDrafted => "answer the profile, then `propose_global_mandate`",
        Stage::Composed => "`orbit-mcp compose_root`",
        Stage::MandateSigned => {
            "present_mandate_for_signing then submit_mandate_signature (EIP-191). Chat never \
             starts owner-serve"
        }
        Stage::BatchExecuted => "the Safe OWNER executes the generated batch in the Safe app",
        // Safe assets and operator/guardian gas are separate fundings.
        Stage::Funded => {
            "deposit into the Safe (assets) — last, so the module is inert until proven. SEPARATELY, fund the operator (and guardian) EOAs with native gas on each selected chain: the operator pays gas for every execution, the guardian for pause. Their addresses are in [signer]/[guardian]; `health_check` shows the operator address."
        }
        // Observed, not a human action. Names what to check if it stays not-done.
        Stage::FeedLive => {
            "Use package_health to distinguish credential rejection from a feed not yet serving this Safe. Call get_credential_quote for the exact Safe and selected chain to check existing access. If no key is held, call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). If it answers refused, relay its owner_words as written and wait; do not retry on your own. Retry authenticated catalog reads after access is restored, then install_package. Never request a key in chat."
        }
    }
}

/// Build the status from gathered facts.
///
/// The FIRST not-done stage is `active`; everything after it is `pending`;
/// everything before it that is not done is reported as it is (a stage can be
/// `unknown` behind a later `active` one — that is information, not a
/// contradiction).
pub fn status(safe: &str, f: &StageFacts) -> OnboardingStatus {
    status_with(safe, f, &StageExtras::default())
}

/// [`status`] with the facts kept beside [`StageFacts`].
pub fn status_with(safe: &str, f: &StageFacts, x: &StageExtras) -> OnboardingStatus {
    let mut stages = Vec::with_capacity(Stage::ALL.len());
    // A lapsed plan is billing, not a setup step: it never becomes
    // the stage to work on now.
    let lapsed = |stage: Stage| stage == Stage::FeedLive && !f.feeds_lapsed.is_empty();
    let open: Vec<(Stage, StageState)> = Stage::ALL
        .into_iter()
        .map(|stage| (stage, state_of(stage, f, x).0))
        .filter(|(stage, state)| *state != StageState::Done && !lapsed(*stage))
        .collect();
    // The first stage that is not done becomes the one to work on, unless its answer waits
    // on a later stage (or could not be read) while a later one can be worked on.
    let current: Option<Stage> = open
        .iter()
        .find(|(stage, state)| !waits_on_a_later_stage(*stage, *state, x))
        .or(open.first())
        .map(|(stage, _)| *stage);

    for stage in Stage::ALL {
        let (mut state, reason) = state_of(stage, f, x);
        let lapsed = lapsed(stage);
        if Some(stage) == current && state == StageState::Pending {
            state = StageState::Active;
        }

        // A third-party blocker attaches to the stage it blocks, WITH its
        // contact path. Without one it is itself a defect (see `disposition`).
        let tp = f
            .third_party_blockers
            .iter()
            .find(|(what, _, _)| what.contains(stage.label()));
        let (blocking_reason, actor, contact) = match tp {
            Some((_, who, contact)) => (
                Some(format!("blocked on {who}")),
                third_party_actor(who),
                contact.clone(),
            ),
            None => (reason, stage.actor_in(f), None),
        };
        if tp.is_some() {
            state = StageState::Blocked;
        }

        // Do not hand a signing URL while the owner page is down.
        let mut next = if lapsed {
            FEED_LAPSED_NEXT.to_string()
        } else if stage == Stage::Funded && state == StageState::Unknown {
            FUNDED_UNCHECKED_NEXT.to_string()
        } else if state == StageState::Unknown {
            // Agrees with the "couldn't check" summary; the
            // stage's own step is kept as how to look into it.
            format!("{UNCHECKED_NEXT} To look into it: {}", next_action(stage))
        } else {
            next_action(stage).to_string()
        };
        let mut blocking_reason = blocking_reason;

        // A refused mandate is blocked whether or not this stage is active.
        // Replace the signing instruction; do not annotate it.
        if stage == Stage::MandateSigned
            && let Some(note) = &f.mandate_refused
        {
            state = StageState::Blocked;
            blocking_reason = Some(note.clone());
            next = format!(
                "FIX the mandate document, do not write a new one — {note}. \
                 Once it loads, this stage continues where it left off."
            );
        } else if stage == Stage::MandateSigned && state == StageState::Active {
            if let Some(note) = &f.owner_page_down {
                blocking_reason = Some(note.clone());
                // Use the same MCP/CLI-only lifecycle guidance as wizard selection.
                next = format!(
                    "bring the owner page up FIRST — {}",
                    crate::host_ops::OWNER_PAGE_GUIDANCE
                );
            } else {
                // The owner may not be at this computer, so no local address is ever offered
                // for signing, and the owner page's tokened link never reaches status or the
                // agent.
                next = "the Safe OWNER signs the mandate in their wallet (EIP-191): call \
                     present_mandate_for_signing and paste its signing_link in chat, \
                     complete including everything after the #, as plain text."
                    .to_string();
            }
        }
        // Only the guardian is missing.
        if stage == Stage::KeysReady
            && state != StageState::Unknown
            && f.operator_key.is_true()
            && !f.guardian_key.is_true()
        {
            next = GUARDIAN_KEY_NEXT.to_string();
        }
        // Name the curator; `<name>` is a placeholder the reader should not resolve.
        if stage == Stage::CuratorAuth
            && state != StageState::Unknown
            && let Some(curator) = f.curators_needing_auth.first()
        {
            next = format!("For curator {curator}: {CREDENTIAL_NEXT}");
        }
        // Corridor-only: these stages are Done because they are not owed,
        // not because a mandate was signed. Leave the signing instruction
        // on them and a free user is still told to draft one.
        if !f.venue_mandate_required
            && matches!(stage, Stage::MandateDrafted | Stage::MandateSigned)
            && state == StageState::Done
            && !f.mandate_drafted.is_true()
            && !f.mandate_active.is_true()
        {
            next = crate::onboard::corridor::no_mandate_reason().to_string();
        }

        stages.push(StageReport {
            stage,
            label: stage.label(),
            state,
            actor,
            what: stage.what(),
            artifact: None,
            blocking_reason,
            next_action: next,
            contact,
        });
    }

    let blocked: Vec<&StageReport> = stages
        .iter()
        .filter(|s| s.state == StageState::Blocked)
        .collect();
    let ready = current.is_none() && blocked.is_empty() && f.setup_ready.is_true();
    // A lapsed plan is the owner's to renew, not a third party's.
    let plan_lapsed = !f.feeds_lapsed.is_empty();
    let blocked_elsewhere = blocked
        .iter()
        .any(|s| !(plan_lapsed && s.stage == Stage::FeedLive));

    // `ready:false` is not one thing: a route only Makina could add is a third-party blocker.
    let disposition = if ready {
        "ready"
    } else if blocked_elsewhere {
        "blocked_on_third_party"
    } else {
        "incomplete"
    };

    let summary = match (&current, ready) {
        (_, true) => "onboarding complete — every stage is done and nothing is blocking".into(),
        // A stage that could not be read asks nothing of
        // anyone; its `what` would read as an instruction.
        (Some(s), _)
            if stages
                .iter()
                .any(|r| r.stage == *s && r.state == StageState::Unknown) =>
        {
            // No stage name: the owner page shows this sentence, and `current` carries it.
            "Orbit couldn't check this wallet's setup just now, so it asks nothing of anyone until \
             it can"
                .to_string()
        }
        (Some(s), _) => format!("next: {} — {} (actor: {})", s.label(), s.what(), s.actor()),
        // Every stage done and still not ready. That is either a third-party blocker or an
        // UNESTABLISHED readiness, and they send the reader to different places.
        (None, _) if plan_lapsed && !blocked_elsewhere => {
            "every setup stage is done, but the paid plan has lapsed, so its packages' data is \
             refused until it is renewed"
                .to_string()
        }
        (None, _) if !blocked.is_empty() => {
            "every stage is done, but readiness is not established — see the blocked entries"
                .to_string()
        }
        (None, _) => match f.setup_ready.as_tri() {
            // Relayed as it stands, so in owner words; the
            // carrier's reason is in `readiness_detail`.
            Tri::Unknown(_) => {
                "every stage is done, but Orbit hasn't finished its full check of this Safe yet"
                    .to_string()
            }
            _ => {
                "every stage is done, but Orbit's full check doesn't report this Safe as ready yet"
                    .to_string()
            }
        },
    };

    OnboardingStatus {
        safe: safe.to_string(),
        stages,
        current,
        ready,
        disposition,
        summary,
        // Only when readiness could not be ESTABLISHED: a definite `false`
        // from a real verdict is established, and needs no note.
        readiness_note: match f.setup_ready.as_tri() {
            Tri::Unknown(_) => {
                Some("Orbit hasn't finished its full check of this Safe yet.".to_string())
            }
            Tri::Known(_) => None,
        },
        readiness_detail: match f.setup_ready.as_tri() {
            Tri::Unknown(why) => Some(why.clone()),
            Tri::Known(_) => None,
        },
    }
}

/// Refuse `action` unless `needed` is done. Unknown never refuses: a stage
/// the build cannot evaluate is not unsatisfied. Callers name the one
/// load-bearing prerequisite — not every preceding stage.
pub fn require(status: &OnboardingStatus, needed: Stage, action: &str) -> Result<(), String> {
    let Some(s) = status.stages.iter().find(|s| s.stage == needed) else {
        return Ok(());
    };
    if s.state == StageState::Done {
        return Ok(());
    }
    // Unknown never refuses here — a refusal must rest on a known fact.
    // Write-path execution still requires an active mandate regardless.
    if s.state == StageState::Unknown {
        return Ok(());
    }
    Err(format!(
        "REFUSED — `{action}` requires the `{}` stage, which is not satisfied ({}). \
         Next: {} Onboarding is ordered so that policy precedes authorization: a root \
         AUTHORIZES actions and a mandate CONSTRAINS them, so composing one before the other \
         exists would authorize actions that nothing yet bounds. Run `get_onboarding_status` \
         for the full sequence.",
        s.label,
        s.blocking_reason
            .clone()
            .unwrap_or_else(|| "not yet done".into()),
        s.next_action,
    ))
}

#[cfg(test)]
#[path = "onboarding_funded_tests.rs"]
pub(crate) mod funded_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything satisfied up to and including the named stage.
    pub(super) fn facts_through(stage: Stage) -> StageFacts {
        let done = |s: Stage| Tri::Known(s <= stage);
        StageFacts {
            chains: vec!["base".into()],
            identity_verified: done(Stage::IdentityOk),
            operator_key: done(Stage::KeysReady),
            guardian_key: done(Stage::KeysReady),
            discovery: Some(done(Stage::Discovered)),
            scope: Some(done(Stage::ScopeSelected)),
            // The blank-slate default: nothing discovered to choose among.
            // Tests that want the with-holdings shape set this to Known(true).
            holdings_to_choose: Tri::Known(false),
            curator_auth: done(Stage::CuratorAuth),
            curators_needing_auth: if Stage::CuratorAuth <= stage {
                Vec::new()
            } else {
                vec!["dialectic".to_string()]
            },
            packages_installed: if Stage::PackagesReady <= stage { 1 } else { 0 },
            feeds_authenticated: done(Stage::PackagesReady),
            venue_mandate_required: true,
            mandate_drafted: done(Stage::MandateDrafted),
            mandate_active: crate::governance::MandateActive::for_test(done(Stage::MandateSigned)),
            mandate_refused: None,
            rooted: crate::instructions::library::Rootedness::for_test(done(Stage::Composed)),
            root_composed: false,
            root_active_onchain: crate::instructions::verify::RootOnChain::for_test(done(
                Stage::BatchExecuted,
            )),
            setup_ready: crate::setup::CarriedReadiness::for_test(done(Stage::Funded)),
            funded: done(Stage::Funded),
            portfolio_agrees: done(Stage::Funded),
            operator_gas: crate::setup::GasSufficiency::for_test(done(Stage::Funded)),
            guardian_registered: done(Stage::Funded),
            guardian_gas: crate::setup::GasSufficiency::for_test(done(Stage::Funded)),
            feed_fresh: done(Stage::FeedLive),
            feeds_lapsed: Vec::new(),
            third_party_blockers: Vec::new(),
            owner_page_down: None,
            owner_page_url: None,
        }
    }

    /// Six human-actor stages on a blank slate, counted from the report.
    #[test]
    fn human_actor_stages_number_six() {
        let st = status("my-safe", &facts_through(Stage::ChainsSelected));
        let human: Vec<&str> = st
            .stages
            .iter()
            .filter(|s| s.actor != "kit")
            .map(|s| s.label)
            .collect();
        assert_eq!(
            human.len(),
            6,
            "a blank slate costs a human SIX actions (Safe address, feed credential, mandate \
             answers, sign, execute, deposit). Reported: {human:?}"
        );
        assert!(
            human.contains(&"curator_auth"),
            "the credential step is a HUMAN action — hiding it inside a `kit` stage is what put a \
             bearer secret in a chat box twice: {human:?}"
        );
    }

    /// Complete only when a first action could actually execute.
    #[test]
    fn onboard_reports_complete_only_when_a_first_action_could_execute() {
        let ready = facts_through(Stage::Funded);
        assert!(
            status("my-safe", &ready).ready,
            "the all-satisfied fixture must be ready, or every assertion below passes for the \
             wrong reason"
        );

        for (name, break_it) in [
            (
                "the guardian holds no gas — the breaker cannot pause",
                Box::new(|f: &mut StageFacts| {
                    f.guardian_gas = crate::setup::GasSufficiency::for_test(Tri::Known(false))
                }) as Box<dyn Fn(&mut StageFacts)>,
            ),
            (
                "the guardian was never registered on chain",
                Box::new(|f: &mut StageFacts| f.guardian_registered = Tri::Known(false)),
            ),
            (
                "the operator holds no gas — the first action fails at broadcast",
                Box::new(|f: &mut StageFacts| {
                    f.operator_gas = crate::setup::GasSufficiency::for_test(Tri::Known(false))
                }),
            ),
            (
                "the portfolio does not agree the Safe holds anything",
                Box::new(|f: &mut StageFacts| f.portfolio_agrees = Tri::Known(false)),
            ),
            (
                "no market data has ever been ingested",
                Box::new(|f: &mut StageFacts| f.feed_fresh = Tri::Known(false)),
            ),
        ] {
            let mut f = facts_through(Stage::Funded);
            break_it(&mut f);
            let st = status("my-safe", &f);
            assert!(
                !st.ready,
                "reported READY while {name} — that is the sentence the ruling exists to make \
                 impossible"
            );
        }

        // §2.5 at the stage where it matters most: `done` here means "you may now put real
        // money in". A fact that could not be READ must be `unknown`, never `done` and never
        // `pending`, which would send the user to do something they may already have done.
        let mut unread = facts_through(Stage::Funded);
        unread.guardian_gas =
            crate::setup::GasSufficiency::unknown("no provider for base: connection refused");
        let st = status("my-safe", &unread);
        let funded = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::Funded)
            .expect("funded is reported");
        assert_eq!(funded.state, StageState::Unknown);
        assert!(
            funded
                .blocking_reason
                .as_deref()
                .unwrap_or_default()
                .contains("guardian"),
            "the reason names WHICH fact could not be read: {:?}",
            funded.blocking_reason
        );
        assert!(!st.ready);
    }

    /// `guardian_armed` / `operator_funded` fold into `funded` because they are ONE human
    /// touchpoint: a single funding step covering the Safe, the operator and the guardian.
    /// What must NOT be lost is which address is short, so that is asserted here directly.
    #[test]
    fn the_funded_stage_names_which_address_is_short() {
        let mut f = facts_through(Stage::Funded);
        f.operator_gas = crate::setup::GasSufficiency::for_test(Tri::Known(false));
        f.guardian_gas = crate::setup::GasSufficiency::for_test(Tri::Known(false));
        let st = status("my-safe", &f);
        let reason = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::Funded)
            .and_then(|s| s.blocking_reason.clone())
            .expect("a blocking reason");

        assert!(reason.contains("operator"), "{reason}");
        assert!(reason.contains("guardian"), "{reason}");
        // The CONSEQUENCE, not just the fact: a balance nobody explains reads
        // as an optional nicety.
        assert!(reason.contains("broadcast"), "{reason}");
        assert!(reason.contains("pause()"), "{reason}");
        // And it must NOT blame the ones that are fine.
        assert!(
            !reason.contains("the Safe holds no assets"),
            "the Safe IS funded in this fixture: {reason}"
        );
    }

    /// `curator_auth` is a derived stage that precedes `packages_ready`. The ORDER is the
    /// point: a credential registered after the installs produces `api_key_rejected` against
    /// records that already existed.
    #[test]
    fn curator_auth_is_a_derived_stage_that_precedes_packages_ready() {
        let labels: Vec<&str> = Stage::ALL.iter().map(|s| s.label()).collect();
        let auth = labels.iter().position(|l| *l == "curator_auth").unwrap();
        let packages = labels.iter().position(|l| *l == "packages_ready").unwrap();
        assert!(
            auth < packages,
            "the credential is registered BEFORE the packages that need it: {labels:?}"
        );

        // On a blank slate it is the stage to work on, and the instruction
        // NAMES the curator and the command rather than describing them.
        let mut blank = facts_through(Stage::ScopeSelected);
        blank.curator_auth = Tri::Known(false);
        blank.curators_needing_auth = vec!["dialectic".into()];
        let st = status("my-safe", &blank);
        let stage = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::CuratorAuth)
            .unwrap();
        assert_eq!(stage.state, StageState::Active);
        assert_eq!(stage.actor, "user");
        assert!(
            stage.next_action.contains("install_package"),
            "the next action must explain authenticated installation, curator named: {}",
            stage.next_action
        );
        assert!(
            stage.next_action.contains("dialectic"),
            "the curator must be named: {}",
            stage.next_action
        );
        assert!(
            !stage.next_action.contains("register-api-key")
                || stage
                    .next_action
                    .contains("private local register-api-key prompt"),
            "register-api-key is not the first-sitting path: {}",
            stage.next_action
        );
        assert!(
            stage.next_action.contains("Do not request a key in chat"),
            "the instruction has to tell the AGENT not to collect it — that is the behaviour that \
             went wrong, and it went wrong in the direction of being helpful: {}",
            stage.next_action
        );
        assert_eq!(
            st.current,
            Some(Stage::CuratorAuth),
            "and it is what Orbit says to do next, ahead of installing anything"
        );

        // §2.5: a credential store that could not be READ is `unknown`, never
        // `done`. Reporting done here would send a user to install packages
        // against a feed that cannot authenticate.
        let mut unreadable = facts_through(Stage::ScopeSelected);
        unreadable.curator_auth = Tri::unknown("the credential store could not be read: EACCES");
        let st = status("my-safe", &unreadable);
        let stage = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::CuratorAuth)
            .unwrap();
        assert_eq!(stage.state, StageState::Unknown);
        assert!(
            stage
                .blocking_reason
                .as_deref()
                .unwrap_or_default()
                .contains("EACCES"),
            "the reason a fact is unknown travels with it"
        );
    }

    #[test]
    fn rendered_status_uses_credential_quotes_without_manual_key_fallback() {
        for curators in [vec![], vec!["dialectic".to_string()]] {
            let mut facts = facts_through(Stage::ScopeSelected);
            facts.curator_auth = Tri::Known(false);
            facts.curators_needing_auth = curators;
            let report = status("ethereum-safe", &facts);
            let rendered = serde_json::to_string(&report).unwrap();
            assert!(!rendered.contains("0.0002"));
            let auth = report
                .stages
                .iter()
                .find(|s| s.stage == Stage::CuratorAuth)
                .unwrap();
            assert!(auth.next_action.contains("get_credential_quote"));
            assert!(
                auth.next_action
                    .contains("sets up the free access key by itself")
            );
            for gone in ["WETH", "payment", "explicit approval", "purchase"] {
                assert!(!auth.next_action.contains(gone), "{gone}");
            }
            assert!(!rendered.contains("packages are paid"));
            assert!(auth.next_action.contains("selected chain"));
            assert!(auth.next_action.contains("reuse an existing credential"));
            let feed = report
                .stages
                .iter()
                .find(|s| s.stage == Stage::FeedLive)
                .unwrap();
            assert!(!feed.next_action.contains("register-api-key"));
            assert!(feed.next_action.contains("package_health"));
            assert!(feed.next_action.contains("get_credential_quote"));
            assert!(
                feed.next_action
                    .contains("sets up the free access key by itself")
            );
            for gone in [
                "WETH",
                "payment",
                "explicit approval",
                "purchase",
                "revision",
            ] {
                assert!(!feed.next_action.contains(gone), "{gone}");
            }
        }
    }

    /// The stage with nothing to choose is not the user's. Pinned to BEHAVIOUR rather than to
    /// the string: with no holdings Orbit derives the managed set and nobody is asked; with
    /// holdings the choice is real and stays the user's.
    #[test]
    fn the_actor_of_a_stage_with_nothing_to_choose_is_not_user() {
        let blank = facts_through(Stage::ChainsSelected);
        let of = |f: &StageFacts| -> &'static str {
            status("my-safe", f)
                .stages
                .iter()
                .find(|s| s.stage == Stage::ScopeSelected)
                .expect("scope_selected is reported")
                .actor
        };
        assert_eq!(
            of(&blank),
            "kit",
            "nothing was discovered to choose among, so no human is involved — labelling it \
             `user` claims an action that never happens"
        );

        let mut holdings = facts_through(Stage::ChainsSelected);
        holdings.holdings_to_choose = Tri::Known(true);
        assert_eq!(
            of(&holdings),
            "user",
            "holdings exist, so the scope decision is a real one and stays the user's"
        );

        // An UNREAD fact must never remove a human from the count.
        let mut unknown = facts_through(Stage::ChainsSelected);
        unknown.holdings_to_choose = Tri::unknown("the position index is locked");
        assert_eq!(
            of(&unknown),
            "user",
            "unknown holdings keep the conservative answer — silently dropping a human because a \
             fact could not be read is the same undercounting defect by another route"
        );
    }

    /// The stage must not describe itself one way and instruct the user another.
    ///
    /// Asserts the PROPERTY (no stage tells a human to do something when Orbit is the actor)
    /// rather than pinning either string, so both stay free to be reworded.
    #[test]
    fn a_kit_stage_never_instructs_the_user_to_choose() {
        let st = status("my-safe", &facts_through(Stage::ChainsSelected));
        for s in st.stages.iter().filter(|s| s.actor == "kit") {
            let next = s.next_action.to_lowercase();
            assert!(
                !next.starts_with("choose") && !next.contains("choose the positions"),
                "`{}` is Orbit's to do, so its next_action must not ask the user to choose: \
                 {:?}",
                s.label,
                s.next_action
            );
        }
    }

    /// The human-action count is a property of the JOURNEY, not of progress: counting the
    /// same journey from different points must give the same answer, so `actor` is not read
    /// as "who must act NEXT".
    #[test]
    fn the_human_action_count_does_not_change_as_stages_complete() {
        let count = |through: Stage| -> usize {
            status("my-safe", &facts_through(through))
                .stages
                .iter()
                .filter(|s| s.actor != "kit")
                .count()
        };
        let blank = count(Stage::ChainsSelected);
        for later in [
            Stage::Discovered,
            Stage::Composed,
            Stage::MandateSigned,
            Stage::Funded,
        ] {
            assert_eq!(
                count(later),
                blank,
                "the human-action count changed between a blank slate and {later:?} — `actor` is \
                 being read as \"who must act NEXT\", which silently drops actions as they \
                 complete and reports a better number than the truth"
            );
        }
    }

    #[test]
    fn signing_and_wizard_share_the_same_page_lifecycle() {
        let mut f = facts_through(Stage::Composed);
        f.owner_page_down = Some("the owner page is NOT up (nothing listening)".into());
        let st = status("my-safe", &f);
        let next = &st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap()
            .next_action;
        assert!(next.ends_with(crate::host_ops::OWNER_PAGE_GUIDANCE));
    }

    #[test]
    fn a_dead_owner_page_blocks_the_signing_instruction() {
        let mut f = facts_through(Stage::Composed);
        f.owner_page_down = Some(
            "the owner page is NOT up (nothing listening on \
                                  127.0.0.1:8437) — run `orbit-mcp owner-serve`"
                .into(),
        );
        let st = status("my-safe", &f);
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert_eq!(signed.state, StageState::Active);
        assert!(
            signed
                .blocking_reason
                .as_deref()
                .is_some_and(|r| r.contains("nothing listening")),
            "{signed:?}"
        );
        assert!(
            signed.next_action.contains("owner-serve"),
            "the instruction must be the remedy, not the dead page: {}",
            signed.next_action
        );

        // Page answers → the CHAT-SAFE tokenless URL becomes the instruction.
        f.owner_page_down = None;
        f.owner_page_url = Some("http://localhost:8437/proposed_mandate".into());
        let st = status("my-safe", &f);
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert!(signed.blocking_reason.is_none(), "{signed:?}");
        assert!(
            signed.next_action.contains("present_mandate_for_signing")
                && signed.next_action.contains("signing_link")
                && signed.next_action.contains("after the #")
                && !signed.next_action.contains("localhost"),
            "{}",
            signed.next_action
        );

        // No bearer link, including loopback, belongs in an agent status response.
        f.owner_page_url = Some("http://localhost:8437/?token=SUPERSECRET".into());
        let st = status("my-safe", &f);
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert!(
            !signed.next_action.contains("SUPERSECRET"),
            "a loopback bearer link reached a next_action: {}",
            signed.next_action
        );

        // Non-localhost tokened links must not be relayed (console can sign).
        f.owner_page_url = Some("http://100.64.0.7:8437/?token=SUPERSECRET".into());
        let st = status("my-safe", &f);
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert!(
            !signed.next_action.contains("SUPERSECRET"),
            "a NON-localhost tokened link reached a next_action: {}",
            signed.next_action
        );
        // The agent is never told to run the command that prints the
        // tokened link; the generic step (present_mandate_for_signing) stands.
        assert!(
            !signed.next_action.contains("owner-url"),
            "{}",
            signed.next_action
        );
        assert!(
            signed.next_action.contains("present_mandate_for_signing"),
            "{}",
            signed.next_action
        );

        // No probe data at all (read-only build, owner disabled) → the
        // generic wording, untouched.
        f.owner_page_url = None;
        let st = status("my-safe", &f);
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert!(
            signed.next_action.contains("present_mandate_for_signing"),
            "{}",
            signed.next_action
        );

        // A dead page while a LATER stage is active must not rewrite a done
        // stage's report.
        let mut f = facts_through(Stage::Funded);
        f.owner_page_down = Some("down".into());
        let st = status("my-safe", &f);
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert_eq!(signed.state, StageState::Done);
        assert!(signed.blocking_reason.is_none());
    }

    /// THE guard: composing before a mandate exists is refused, and the
    /// refusal names the stage.
    #[test]
    fn composing_before_a_mandate_is_refused_by_stage_name() {
        // Everything up to packages is done; the mandate is not.
        let st = status("my-safe", &facts_through(Stage::PackagesReady));
        let err = require(&st, Stage::MandateDrafted, "compose_root")
            .expect_err("compose must be refused before a mandate exists");

        assert!(
            err.contains("mandate_drafted"),
            "the refusal must NAME the missing stage: {err}"
        );
        assert!(
            err.contains("policy precedes authorization"),
            "and say why the order exists: {err}"
        );
        assert!(
            err.contains("propose_global_mandate"),
            "invariant 3: it must carry the next action: {err}"
        );
    }

    /// Free working kit: corridor ops are not a mandate sitting.
    #[test]
    fn corridor_ops_skip_the_mandate_stages() {
        let mut f = facts_through(Stage::PackagesReady);
        f.venue_mandate_required = false;
        f.mandate_drafted = Tri::Known(false);
        f.mandate_active = crate::governance::MandateActive::for_test(Tri::Known(false));
        let st = status("my-safe", &f);
        let drafted = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateDrafted)
            .unwrap();
        assert_eq!(drafted.state, StageState::Done, "{:?}", drafted);
        assert!(
            drafted
                .blocking_reason
                .as_deref()
                .unwrap_or("")
                .contains("do not require a mandate")
                || drafted
                    .blocking_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("approve/transfer"),
            "{:?}",
            drafted.blocking_reason
        );
        assert!(require(&st, Stage::MandateDrafted, "compose_root").is_ok());
        assert_ne!(st.current, Some(Stage::MandateDrafted));
        let signed = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::MandateSigned)
            .unwrap();
        assert_eq!(signed.state, StageState::Done, "{:?}", signed);
        assert!(
            !signed.next_action.contains("present_mandate_for_signing")
                && !signed.next_action.contains("submit_mandate_signature"),
            "a corridor-only fleet must not be told to sign now: {}",
            signed.next_action
        );
        assert!(
            drafted.next_action.contains("do not require a mandate")
                || drafted.next_action.contains("approve/transfer"),
            "a corridor-only fleet must say the mandate is not owed: {}",
            drafted.next_action
        );
    }

    /// A stage the build cannot EVALUATE is Unknown, and Unknown never refuses; only a
    /// known-unsatisfied stage does. The read-only build's `mandate_drafted` is this case (its
    /// evidence is write-gated).
    #[test]
    fn an_unknowable_stage_passes_the_gate_and_a_known_unsatisfied_refuses() {
        // Unknown (the read-only shape): passes.
        let mut f = facts_through(Stage::PackagesReady);
        f.mandate_drafted = Tri::unknown("read-only build has no policy engine");
        let st = status("my-safe", &f);
        assert!(
            require(&st, Stage::MandateDrafted, "compose_root").is_ok(),
            "a refusal must rest on a KNOWN fact — unknown is not unsatisfied"
        );

        // Known(false): refuses, naming the stage.
        let mut f2 = facts_through(Stage::PackagesReady);
        f2.mandate_drafted = Tri::Known(false);
        let st2 = status("my-safe", &f2);
        let err = require(&st2, Stage::MandateDrafted, "compose_root")
            .expect_err("a known-absent mandate still refuses composition");
        assert!(err.contains("mandate_drafted"), "{err}");
    }

    /// Once the mandate is drafted, the same call goes through.
    #[test]
    fn composing_after_a_mandate_is_permitted() {
        let st = status("my-safe", &facts_through(Stage::MandateDrafted));
        assert!(require(&st, Stage::MandateDrafted, "compose_root").is_ok());
    }

    /// The machine answers "what remains and who must act" at every point.
    #[test]
    fn the_status_names_the_current_stage_and_its_actor() {
        let st = status("my-safe", &facts_through(Stage::KeysReady));
        assert_eq!(st.current, Some(Stage::Discovered));
        assert!(!st.ready);
        assert_eq!(st.disposition, "incomplete");

        let active: Vec<&StageReport> = st
            .stages
            .iter()
            .filter(|s| s.state == StageState::Active)
            .collect();
        assert_eq!(active.len(), 1, "exactly one stage is active at a time");
        assert!(!active[0].next_action.is_empty());
        assert!(!active[0].actor.is_empty());
        assert!(st.summary.contains("discovered"), "{}", st.summary);
    }

    /// A stage whose evidence is a chain
    /// read that is currently failing is UNKNOWN, never done.
    #[test]
    fn a_failing_chain_read_makes_a_stage_unknown_not_done() {
        let mut f = facts_through(Stage::Funded);
        f.root_active_onchain =
            crate::instructions::verify::RootOnChain::unknown("allowedInstrRoot: RPC timeout");

        let st = status("my-safe", &f);
        let s = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::BatchExecuted)
            .unwrap();
        assert_eq!(
            s.state,
            StageState::Unknown,
            "an unreadable chain fact must not report as done"
        );
        assert!(
            s.blocking_reason
                .as_deref()
                .unwrap()
                .contains("RPC timeout"),
            "and must carry why: {s:?}"
        );
        assert!(!st.ready, "readiness cannot be claimed over an unknown");
    }

    /// `ready:false` is not one thing. A stage only Makina can satisfy is
    /// `blocked_on_third_party` and carries a contact path.
    #[test]
    fn a_third_party_blocker_is_distinguished_and_carries_contact() {
        let mut f = facts_through(Stage::Funded);
        f.third_party_blockers = vec![(
            "packages_ready: encoder_route WBTC".into(),
            "makina".into(),
            Some("https://makina.example/support".into()),
        )];

        let st = status("my-safe", &f);
        assert!(!st.ready);
        assert_eq!(
            st.disposition, "blocked_on_third_party",
            "this must be distinguishable from merely incomplete — the run ended \
             permanently ready:false on exactly this and could not say so"
        );
        let blocked = st
            .stages
            .iter()
            .find(|s| s.state == StageState::Blocked)
            .expect("the blocked stage must be reported");
        assert_eq!(blocked.actor, "makina");
        assert!(
            blocked.contact.is_some(),
            "a third-party stage MUST carry a way to ask"
        );
    }

    /// **`ready:false` is not one thing, and "unverified" is the third.** Every stage done,
    /// nothing blocked, and readiness merely NOT ESTABLISHED must not send the reader to "the
    /// blocked entries", of which there are none.
    #[test]
    fn an_unestablished_readiness_says_what_would_establish_it() {
        let mut f = facts_through(Stage::Funded);
        f.setup_ready = crate::setup::CarriedReadiness::for_test(Tri::unknown(
            "verify_setup has not run for this safe",
        ));

        let st = status("my-safe", &f);
        assert!(!st.ready, "readiness cannot be claimed over an unknown");
        // PRECONDITION: with nothing blocked, a summary about blocked entries
        // is a dead end rather than a lead.
        assert!(
            st.stages.iter().all(|s| s.state != StageState::Blocked),
            "precondition: nothing is blocked here: {st:?}"
        );
        // The summary is relayed, so it is in owner words; what would establish readiness
        // is named for the agent in the detail.
        assert!(
            st.readiness_detail
                .as_deref()
                .is_some_and(|d| d.contains("verify_setup")),
            "the detail must name the thing that would establish readiness, because the reader \
             cannot act on 'not established': {st:?}"
        );
        assert!(!st.summary.contains("verify_setup"), "{}", st.summary);
        assert!(
            !st.summary.contains("blocked entries"),
            "there are no blocked entries to see: {}",
            st.summary
        );
    }

    /// The happy path terminates.
    #[test]
    fn a_fully_onboarded_safe_is_ready() {
        let st = status("my-safe", &facts_through(Stage::Funded));
        assert!(st.ready, "{st:?}");
        assert_eq!(st.disposition, "ready");
        assert!(st.current.is_none());
        assert!(st.stages.iter().all(|s| s.state == StageState::Done));
    }

    /// The guardian is not deferrable, and the refusal says why.
    #[test]
    fn a_missing_guardian_holds_the_keys_stage_with_the_reason() {
        let mut f = facts_through(Stage::Funded);
        f.guardian_key = Tri::Known(false);

        let st = status("my-safe", &f);
        let keys = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::KeysReady)
            .unwrap();
        assert_ne!(keys.state, StageState::Done);
        assert!(
            keys.blocking_reason
                .as_deref()
                .unwrap()
                .contains("without a watchdog"),
            "the reason must be the consequence, not the field name: {keys:?}"
        );
    }

    /// Stage order is load-bearing: `require` compares stages, so a reordering
    /// silently changes what is enforced.
    #[test]
    fn the_declared_order_is_the_enforced_order() {
        assert!(
            Stage::MandateDrafted < Stage::Composed,
            "policy before authorization"
        );
        assert!(
            Stage::Composed < Stage::BatchExecuted,
            "root before the batch that carries it"
        );
        assert!(Stage::BatchExecuted < Stage::Funded, "D2: money last");
        assert!(
            Stage::KeysReady < Stage::BatchExecuted,
            "D1: both keystores ride the batch"
        );
        let mut sorted = Stage::ALL;
        sorted.sort();
        assert_eq!(sorted, Stage::ALL, "ALL must be in enforced order");
    }
}

/// Compose ran and the owner batch that installs the root is prepared, not executed. The
/// library loads only once that batch executes. A composed root waiting for the owner batch
/// is composed; with neither, the stage is still owed.
#[cfg(test)]
#[test]
fn a_root_composed_for_the_owner_batch_is_composed() {
    let mut f = tests::facts_through(Stage::MandateSigned);
    f.rooted = crate::instructions::library::Rootedness::for_test(Tri::Known(false));
    let composed = |f: &StageFacts| {
        status("base-safe", f)
            .stages
            .into_iter()
            .find(|s| s.stage == Stage::Composed)
            .unwrap()
            .state
    };
    assert_ne!(composed(&f), StageState::Done, "nothing composed yet");
    f.root_composed = true;
    assert_eq!(composed(&f), StageState::Done);
    let st = status("base-safe", &f);
    assert_eq!(st.current, Some(Stage::BatchExecuted), "{:?}", st.current);
}

/// Stages whose answer waits on a later stage are "not yet" and never the one to work on; a
/// configuration-only Safe is composed and executed without a root; a missing guardian names
/// the guardian.
#[cfg(test)]
mod stable_s1_tests {
    use super::*;

    fn state(st: &OnboardingStatus, stage: Stage) -> (StageState, String) {
        let row = st.stages.iter().find(|s| s.stage == stage).unwrap();
        (row.state, row.next_action.clone())
    }

    /// A Safe with no module recorded keeps `identity_ok` as the step even while the chain
    /// can't be read, so the way to get a module is what the screen offers.
    #[test]
    fn an_unrecorded_module_keeps_the_identity_step_current() {
        let mut f = tests::facts_through(Stage::ChainsSelected);
        f.identity_verified = Tri::Unknown("no answer".into());
        let unread = status_with("s", &f, &StageExtras::default());
        assert_ne!(unread.current, Some(Stage::IdentityOk), "M12 as before");
        let x = StageExtras {
            module_unrecorded: true,
            ..Default::default()
        };
        let st = status_with("s", &f, &x);
        assert_eq!(st.current, Some(Stage::IdentityOk), "{:?}", st.current);
    }

    #[test]
    fn an_unread_stage_is_not_current_while_a_later_one_can_be_worked_on() {
        let mut f = tests::facts_through(Stage::PackagesReady);
        f.discovery = Some(Tri::unknown("index locked"));
        let st = status("s", &f);
        assert_eq!(st.current, Some(Stage::FeedLive), "{:?}", st.current);
        assert!(!st.summary.contains("couldn't check"), "{}", st.summary);
        assert_eq!(state(&st, Stage::Discovered).0, StageState::Unknown);
        // Nothing else to work on: the unread stage is still named.
        let mut all_unknown = tests::facts_through(Stage::Funded);
        all_unknown.funded = Tri::unknown("busy");
        all_unknown.setup_ready = crate::setup::CarriedReadiness::default();
        let st = status("s", &all_unknown);
        assert_eq!(st.current, Some(Stage::Funded));
    }

    #[test]
    fn a_module_the_setup_approval_creates_is_not_yet_not_unknown() {
        let mut f = tests::facts_through(Stage::ChainsSelected);
        f.identity_verified = Tri::Known(false);
        f.guardian_registered = Tri::Known(false);
        let x = StageExtras {
            module_not_created_yet: true,
            ..Default::default()
        };
        let st = status_with("s", &f, &x);
        let identity = st
            .stages
            .iter()
            .find(|s| s.stage == Stage::IdentityOk)
            .unwrap();
        assert_eq!(identity.state, StageState::Pending);
        assert_eq!(
            identity.blocking_reason.as_deref(),
            Some(MODULE_BY_SETUP_APPROVAL)
        );
        assert_ne!(st.current, Some(Stage::IdentityOk));
        let funded = st.stages.iter().find(|s| s.stage == Stage::Funded).unwrap();
        assert!(
            funded
                .blocking_reason
                .as_deref()
                .is_some_and(|r| r.contains("registered by the owner's setup approval")),
            "{funded:?}"
        );
    }

    #[test]
    fn a_feed_waiting_for_the_limits_does_not_hold_the_limits_step() {
        let mut f = tests::facts_through(Stage::PackagesReady);
        f.feed_fresh = Tri::unknown("no mandate governs this safe yet");
        let x = StageExtras {
            feed_waits_for_limits: true,
            ..Default::default()
        };
        let st = status_with("s", &f, &x);
        assert_eq!(state(&st, Stage::FeedLive).0, StageState::Pending);
        assert_eq!(st.current, Some(Stage::MandateDrafted));
    }

    #[test]
    fn a_configuration_only_safe_owes_no_root() {
        let mut f = tests::facts_through(Stage::MandateSigned);
        f.rooted = crate::instructions::library::Rootedness::for_test(Tri::Known(false));
        let mut x = StageExtras {
            configuration_only: true,
            module_enabled_on_safe: Tri::Known(false),
            ..Default::default()
        };
        let st = status_with("s", &f, &x);
        assert_eq!(state(&st, Stage::Composed).0, StageState::Done);
        assert_eq!(st.current, Some(Stage::BatchExecuted));
        x.module_enabled_on_safe = Tri::Known(true);
        let st = status_with("s", &f, &x);
        assert_eq!(state(&st, Stage::BatchExecuted).0, StageState::Done);
    }

    #[test]
    fn only_the_guardian_key_missing_names_the_guardian() {
        let mut f = tests::facts_through(Stage::IdentityOk);
        f.operator_key = Tri::Known(true);
        f.guardian_key = Tri::Known(false);
        let (_, next) = state(&status("s", &f), Stage::KeysReady);
        assert_eq!(next, GUARDIAN_KEY_NEXT);
        f.operator_key = Tri::Known(false);
        let (_, next) = state(&status("s", &f), Stage::KeysReady);
        assert!(
            next.starts_with("create_operator_keystore (recommended"),
            "{next}"
        );
    }
}
