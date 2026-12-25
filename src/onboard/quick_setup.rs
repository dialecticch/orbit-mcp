//! Quick Setup spine: states, receipts, and what may count as done.
//! No chain writes live here. The chain is the authority; a receipt is a
//! claim. An unreadable chain leaves the step unknown, never undone.

use serde::{Deserialize, Serialize};

/// The rail's actor vocabulary, used unchanged rather than mirrored.
use super::driver_api::Actor;

/// The states of a quick setup, in the only order they may occur.
/// Order is declaration order (`PartialOrd`); the tests below pin the sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickSetupState {
    /// Signers, threshold, mandate answers, package choices, tx-service key.
    CollectInputs,
    /// Operator keystore exists and is funded on the target chain, checked before
    /// anything is deployed.
    OperatorReady,
    /// Canonical Safe proxy deployed with `setup([operator], 1, …)`.
    SafeDeployed,
    /// `createModuleFree` executed through the safe: the module address is keyed to
    /// `msg.sender`, so this keys module identity to the safe rather than a hot key.
    ModuleDeployed,
    /// The curator mints this Safe's feed credential, paid for by the operator.
    /// The Safe must exist first, since the credential is bound to it. Mints are
    /// additive (each is a new `key_id`, none revokes another), so repeating one
    /// costs another wrap (0.0002 ETH) and destroys nothing. Skippable when the
    /// curator has registration switched off, and the skip is reported as such.
    CuratorKeyMinted,
    /// One atomic batch lands exactly on the user's `{signers, threshold}` and
    /// removes the operator. There is deliberately no state between "operator
    /// owns it" and "the users own it".
    OwnershipTransferred,
    /// The operator is registered as the Safe transaction service's delegate, so it
    /// may propose the setup batch for the owners to sign.
    /// Runs after the handover: a delegate row is qualified by its delegator and the
    /// service drops a delegate whose delegator is no longer an owner, so the
    /// delegator is one of the new owners and this step needs a human signature.
    /// The route is the default where the service is verified; owner export is the
    /// fallback (`setup_plan::default_transport`).
    ProposerSet,
    /// The existing global-mandate ceremony, signed by one of the NEW owners.
    MandateSigned,
    /// The setup batch is proposed to the tx-service for the user to review and
    /// sign in the Safe app.
    BatchProposed,
    Complete,
}

impl QuickSetupState {
    /// Declaration order, which is the only legal order.
    /// `CuratorKeyMinted` is absent: the credential is earned by `install_package`,
    /// and a step that never runs on this route is left off the rail rather than
    /// shown as `skipped`. The variant stays on the enum so an older receipt on disk
    /// still parses; see `an_orphaned_mint_receipt_changes_nothing`.
    pub const ORDER: [QuickSetupState; 9] = [
        QuickSetupState::CollectInputs,
        QuickSetupState::OperatorReady,
        QuickSetupState::SafeDeployed,
        QuickSetupState::ModuleDeployed,
        QuickSetupState::OwnershipTransferred,
        QuickSetupState::ProposerSet,
        QuickSetupState::MandateSigned,
        QuickSetupState::BatchProposed,
        QuickSetupState::Complete,
    ];

    /// The stage's name in the machine's own words, for a human to read.
    /// [`Self::label`] is an identifier a surface routes on; this is the title,
    /// asserted against the contract's labels in
    /// `the_titles_match_the_contracts_own_words`.
    pub fn title(&self) -> &'static str {
        match self {
            QuickSetupState::CollectInputs => "Record your approval keys and threshold",
            QuickSetupState::OperatorReady => "Create the operator key and fund it",
            // Created owned by the owner's wallets.
            QuickSetupState::SafeDeployed => "Create your wallet, controlled by your approval keys",
            // Created by the owner's setup approval, with the rest of setup.
            QuickSetupState::ModuleDeployed => "Set up Orbit for your wallet",
            QuickSetupState::ProposerSet => "Register the operator as proposer",
            QuickSetupState::CuratorKeyMinted => "Mint the feed credential",
            // No handover: the chain is read to confirm it.
            QuickSetupState::OwnershipTransferred => {
                "Confirm your approval keys control the wallet"
            }
            QuickSetupState::MandateSigned => "Sign the mandate",
            QuickSetupState::BatchProposed => "Execute the setup batch",
            QuickSetupState::Complete => "Setup complete",
        }
    }

    /// The name `get_onboarding_status` surfaces, per chain.
    pub fn label(&self) -> &'static str {
        match self {
            QuickSetupState::CollectInputs => "collect_inputs",
            QuickSetupState::OperatorReady => "operator_ready",
            QuickSetupState::SafeDeployed => "safe_deployed",
            QuickSetupState::ModuleDeployed => "module_deployed",
            QuickSetupState::ProposerSet => "proposer_set",
            QuickSetupState::CuratorKeyMinted => "curator_key_minted",
            QuickSetupState::OwnershipTransferred => "ownership_transferred",
            QuickSetupState::MandateSigned => "mandate_signed",
            QuickSetupState::BatchProposed => "batch_proposed",
            QuickSetupState::Complete => "complete",
        }
    }

    /// Whether repeating this step destroys something.
    /// Decides how hard resume must look before repeating it: a step that only
    /// reads or proposes can be retried; a deployment cannot. `CuratorKeyMinted`
    /// is not in the set: mints are additive, so a repeat costs a wrap but
    /// destroys nothing.
    pub fn is_irreversible(&self) -> bool {
        matches!(
            self,
            QuickSetupState::SafeDeployed
                | QuickSetupState::ModuleDeployed
                | QuickSetupState::OwnershipTransferred
        )
    }

    /// Whether a chain provider can answer "did this step happen".
    /// The single producer of that fact: [`chain_says`] branches on it and the rail
    /// composer derives a completed stage's provenance from it. False does not mean
    /// unverifiable: `PROPOSER_SET` and the mint are answered by the tx-service and
    /// the credential store, not from here.
    pub fn is_chain_addressable(&self) -> bool {
        matches!(
            self,
            QuickSetupState::SafeDeployed
                | QuickSetupState::ModuleDeployed
                | QuickSetupState::OwnershipTransferred
        )
    }
}

/// What was written down when a step completed.
/// Records the prediction alongside the result: resume re-derives and compares,
/// so a salt or factory change is caught as a contradiction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub state: QuickSetupState,
    /// Chain name as configured. [`step_verdict`] refuses a receipt whose chain (or
    /// state) is not the one being judged.
    pub chain: String,
    /// The address this step was predicted to produce, where it produces one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predicted: Option<alloy::primitives::Address>,
    /// The address the chain actually produced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<alloy::primitives::Address>,
    /// Free-form provenance: factory, singleton, saltNonce, initializer owner,
    /// sender route. Rendered into the PR-body receipt format.
    #[serde(default)]
    pub detail: std::collections::BTreeMap<String, String>,
    /// For `OwnershipTransferred` only: who the Safe was handed to. Typed because
    /// [`step_verdict`] compares it against the chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_owners: Option<ExpectedOwners>,
    /// For `CollectInputs` only: the answers this chain's run uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<QuickSetupInputs>,
}

/// What the chain says about a step, fetched by the caller.
/// Kept apart from the classification so the decision needs no RPC to test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainSays {
    /// The artifact this step produces exists at this address.
    Present(alloy::primitives::Address),
    /// Asked, and it is not there.
    Absent,
    /// Could not be asked. Never collapse this into `Absent`: re-deploying a Safe
    /// because an RPC timed out is irreversible.
    ///
    /// `actor` is carried, never derived: the rail's `could_not_observe` requires it
    /// and only the failing site knows whose move it is. The test is who can swap the
    /// dependency: [`Actor::User`] when the reader's own config names it (their RPC
    /// provider, keystore, a file they can delete); [`Actor::Curator`] for fixed
    /// counterparty infrastructure (Safe's indexer, transaction service);
    /// [`Actor::Orbit`] when Orbit's own code is the defect.
    Unreadable { why: String, actor: Actor },
    /// This step produces nothing addressable (input collection, mandate
    /// signature, batch proposal), so the receipt is all there is.
    NotAddressable,
    /// The Safe's owner set as the chain holds it now. `OwnershipTransferred`
    /// produces no address, so `Present`/`Absent` cannot express it, and the receipt
    /// alone must not decide whether the Safe was handed over.
    OwnerSet {
        owners: Vec<alloy::primitives::Address>,
        threshold: u64,
    },
}

/// What this build could work out about steps that may not need to run.
///
/// Plain data with no `policy` types: `crate::policy` is write-gated, so a
/// read-only build cannot name a `GlobalMandate`. Undecidable is distinct from
/// "nothing is skipped": the first says whether the step is owed is unknown, the
/// second that it is still owed. A receipt is readable in every build, so a
/// finished ceremony stays `Done`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipDecision {
    /// Worked out: these states do not need to run, each with its cause.
    Decided(Vec<(QuickSetupState, String)>),
    /// This build could not work it out. The rail says so rather than guessing.
    Undecidable { why: String, actor: Actor },
}

impl SkipDecision {
    /// Nothing is skipped: a decided answer, only for callers that evaluated and
    /// found nothing.
    pub fn nothing() -> Self {
        SkipDecision::Decided(Vec::new())
    }

    /// Work it out from the global mandate on disk. The reason string is fixed
    /// wording: it states why and never restates the status.
    /// `chain` is the chain being set up; a mandate names the configured Safe
    /// `<chain>-safe`, so both spellings are checked. `need` is the recorded
    /// selection's: `Required` leaves the step to run in the owner session beside
    /// the setup batch; `Offered` skips it with the offer; `None` skips it with the
    /// first-sitting reason.
    #[cfg(feature = "write")]
    pub fn from_mandate(
        mandate: Option<&crate::policy::global::GlobalMandate>,
        chain: &str,
        need: super::corridor::MandateNeed,
    ) -> Self {
        Self::from_mandate_for(mandate, chain, None, need, None)
    }

    /// [`Self::from_mandate`], also checking the configured Safe's own name: a Safe
    /// configured under a name other than `<chain>-safe` is covered by a mandate
    /// that names it.
    #[cfg(feature = "write")]
    pub fn from_mandate_for(
        mandate: Option<&crate::policy::global::GlobalMandate>,
        chain: &str,
        configured_safe: Option<&str>,
        need: super::corridor::MandateNeed,
        // Where the approved address of a Safe not created yet is checked against
        // the recorded wallets, and the agent key this Orbit uses now.
        state: Option<(&std::path::Path, alloy::primitives::Address)>,
    ) -> Self {
        use super::add_chain::{MandateSkip, may_skip_mandate_in};
        use super::corridor::MandateNeed;
        let skip = |name: &str| may_skip_mandate_in(mandate, name, state) == MandateSkip::Covered;
        let covered = skip(&super::corridor::machine_name(chain))
            || skip(chain)
            || configured_safe.is_some_and(skip);
        let reason = if covered {
            "a signed global mandate already covers this Safe, so signing again is not needed \
             on this run"
                .to_string()
        } else {
            match need {
                // A venue or perps selection signs its mandate in this owner
                // session, beside the setup batch.
                MandateNeed::Required => return SkipDecision::nothing(),
                // A bridge lane alone offers it.
                MandateNeed::Offered => super::corridor::mandate_offer_line().to_string(),
                // Corridor-only selections (approve / transfer / swap) are not venue
                // positions.
                MandateNeed::None => {
                    super::corridor::skip_mandate_first_sitting_reason().to_string()
                }
            }
        };
        SkipDecision::Decided(vec![(QuickSetupState::MandateSigned, reason)])
    }

    /// The one place naming the read-only condition: `crate::policy` is write-gated,
    /// so this build cannot read a mandate. The step is reported as unobserved
    /// rather than owed; a receipt still reads as `Done`.
    #[cfg(not(feature = "write"))]
    pub fn undecidable_without_policy() -> Self {
        SkipDecision::Undecidable {
            why: "this build cannot read mandate state — it is compiled without the policy \
                  module — so whether a signed global mandate already covers this Safe could not \
                  be determined. Run a build that can sign to see this step's real state."
                .to_string(),
            // The reader chooses which build runs; swapping it is their move.
            actor: Actor::User,
        }
    }

    /// The verdict this decision forces for `state`, if any. Asked before the chain:
    /// a skip asserts the step never ran, which no chain read can contradict.
    pub fn verdict_for(&self, state: QuickSetupState) -> Option<StepVerdict> {
        match self {
            SkipDecision::Decided(list) => list
                .iter()
                .find(|(s, _)| *s == state)
                .map(|(_, r)| StepVerdict::Skipped { reason: r.clone() }),
            SkipDecision::Undecidable { why, actor } => (state == QuickSetupState::MandateSigned)
                .then(|| StepVerdict::Unknown {
                    why: why.clone(),
                    actor: *actor,
                }),
        }
    }
}

impl ChainSays {
    /// A chain read that failed: the reader's move, since each is an RPC the
    /// reader's own config names. A constructor so a site that is not the reader's
    /// move has to say so.
    pub fn unreadable_by_user(why: String) -> Self {
        ChainSays::Unreadable {
            why,
            actor: Actor::User,
        }
    }

    /// A read that belongs to the counterparty flow (Safe's transaction service, its
    /// indexer), where only waiting or escalation helps.
    pub fn unreadable_by_curator(why: String) -> Self {
        ChainSays::Unreadable {
            why,
            actor: Actor::Curator,
        }
    }

    /// Not asked here: `PROPOSER_SET` and the mint are answered by the tx-service
    /// and the credential store, and the driver combines that with this. The actor
    /// is [`Actor::Orbit`] because reaching a reader means that combination did not
    /// happen.
    pub fn not_asked_here(why: String) -> Self {
        ChainSays::Unreadable {
            why,
            actor: Actor::Orbit,
        }
    }
}

/// The answers a quick setup is run with.
/// Recorded on the `CollectInputs` receipt per chain: the Safe's address depends
/// on the operator alone, so a shared copy could leave one address with different
/// owner sets on two chains unnoticed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickSetupInputs {
    pub signers: Vec<alloy::primitives::Address>,
    pub threshold: u64,
    /// "free" | "basic" | "pro". Optional with a serde default so older receipts
    /// still read; absent means never asked, which is not the same as answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// The preset pick, as the wire spelling ("cautious" | "balanced" | "active").
    /// A string rather than `RiskTier` because it is stored bytes whose accepted
    /// spellings include an alias ("conservative") that only the record boundary
    /// normalizes; `preset_spellings_match_the_enum` pins the accepted set to the
    /// enum's serde names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// How much value will be kept on the Safe, as the humanized decimal the
    /// mandate's money caps are sized from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_anchor: Option<String>,
    /// The debt answer, recorded only when explicit: silence stays silence, and
    /// derivation (the preset column, the package level) happens at proposal time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_debt: Option<bool>,
}

/// The preset spellings a receipt may carry, normalized. `conservative` is an
/// older wire spelling and maps to the same column. Kept beside the receipt as
/// its boundary rule; `preset_spellings_match_the_enum` pins the set to the
/// enum's serde names.
pub fn normalize_preset(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cautious" | "conservative" => Some("cautious".to_string()),
        "balanced" => Some("balanced".to_string()),
        "active" => Some("active".to_string()),
        _ => None,
    }
}

/// The recorded tier for a chain, read from the collect-inputs receipt (the rail's
/// `tier` producer). `None` when never asked, and never defaulted.
pub fn recorded_tier(store: &Store, chain: &str) -> Option<String> {
    store
        .get(chain, QuickSetupState::CollectInputs)
        .ok()
        .flatten()
        .and_then(|r| r.inputs)
        .and_then(|i| i.tier)
}

/// Upgraded installs: whether a Safe created the earlier way (owned by the
/// agent's key alone) hasn't been handed to the owner's wallets yet.
pub(crate) async fn earlier_safe_still_the_agents<P: alloy::providers::Provider>(
    provider: &P,
    safe: alloy::primitives::Address,
    operator: alloy::primitives::Address,
) -> Result<bool, String> {
    let owners = ISafeOwners::new(safe, provider)
        .getOwners()
        .call()
        .await
        .map_err(|e| format!("could not read getOwners() at {safe}: {e}"))?;
    Ok(owners == vec![operator])
}

/// The Safe this setup creates, from the recorded owner wallets and threshold and
/// this Orbit's agent key. `Ok(None)` before step 1 is recorded; `Err` when the
/// recorded set can't be a Safe's owners (the agent key among them, a repeat, a
/// bad threshold).
pub fn recorded_seed(
    store: &Store,
    chain: &str,
    operator: alloy::primitives::Address,
) -> Result<Option<crate::onboard::deploy::SafeSeed>, String> {
    let inputs = store
        .get(chain, QuickSetupState::CollectInputs)
        .map_err(|e| format!("Could not read the recorded setup inputs: {e}"))?
        .and_then(|r| r.inputs);
    let Some(inputs) = inputs else {
        return Ok(None);
    };
    let seed = crate::onboard::deploy::SafeSeed::new(inputs.signers, inputs.threshold, operator)?;
    Ok(Some(seed.with_earlier_safes(store.safes_created()?)))
}

impl QuickSetupInputs {
    /// The CLI asks only for owners. Resume the remaining recorded answers
    /// without treating omitted flags as a request to erase those answers.
    pub fn for_cli_resume(
        store: &Store,
        chain: &str,
        signers: Vec<alloy::primitives::Address>,
        threshold: u64,
    ) -> Result<Self, String> {
        let Some(receipt) = store
            .get(chain, QuickSetupState::CollectInputs)
            .map_err(|e| format!("Could not read recorded setup inputs: {e}"))?
        else {
            return Ok(Self::d3_only(signers, threshold));
        };
        let recorded = receipt.inputs.ok_or(
            "The setup receipt has no owner inputs; inspect the receipt before continuing.",
        )?;
        if recorded.signers != signers || recorded.threshold != threshold {
            return Err(format!(
                "The requested owner wallets or threshold differ from the recorded setup on `{chain}`. Resume with the recorded owner wallets in their original order and threshold {}. Existing receipts have been preserved.",
                recorded.threshold
            ));
        }
        Ok(recorded)
    }

    /// Signers and threshold only, every gather answer unasked (absent means never
    /// asked).
    pub fn d3_only(signers: Vec<alloy::primitives::Address>, threshold: u64) -> Self {
        Self {
            signers,
            threshold,
            tier: None,
            preset: None,
            balance_anchor: None,
            allow_debt: None,
        }
    }
}

/// What an `OwnershipTransferred` receipt claims the Safe was handed to, recorded
/// when the batch is built so the later check compares the chain against what the
/// user asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedOwners {
    pub signers: Vec<alloy::primitives::Address>,
    pub threshold: u64,
    /// The bootstrap operator, which must be absent from the final set.
    pub operator: alloy::primitives::Address,
}

/// Whether a step may be treated as already done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepVerdict {
    Done,
    NotDone(String),
    /// The receipt and the chain disagree. Never advances, and names both sides.
    Contradicted {
        receipt_says: String,
        chain_says: String,
    },
    /// The chain could not be read, so nothing is known. Distinct from `NotDone`:
    /// the remedies are opposite (retry later versus do the step). Carries `actor`
    /// as [`ChainSays::Unreadable`] documents.
    Unknown {
        why: String,
        actor: Actor,
    },
    /// The step did not run and will not: a complete answer, neither failure nor
    /// success. `Done` would claim work that did not happen and `NotDone` would
    /// invite a resume to perform a deliberately switched-off step. `reason` is
    /// mandatory, so a skip stays distinguishable from work quietly not done.
    Skipped {
        reason: String,
    },
    /// The step cannot proceed until a person does a named thing. Not `NotDone`:
    /// a surface dispatches its card on stage and status kind, so `NotDone` would
    /// read as "nothing for you to do" while the run waits on the person. Not
    /// `Unknown`: that means we could not see, this means a human is needed.
    /// `on` is rendered verbatim by every surface, so it names what to do; `actor`
    /// is carried for the reason [`ChainSays::Unreadable`] carries one.
    Waiting {
        on: String,
        actor: Actor,
    },
}

impl StepVerdict {
    /// The verdicts that let the machine move past this step. An emitter gates on
    /// this rather than `!= NotDone`, or `Contradicted` and `Unknown` become "go
    /// ahead". `Done` and `Skipped` are both here but not interchangeable: this
    /// answers only whether the run may continue, not whether the step's effect
    /// happened; callers that must tell them apart match the variant.
    pub fn may_advance(&self) -> bool {
        matches!(self, StepVerdict::Done | StepVerdict::Skipped { .. })
    }
}

/// The `detail` key that turns a receipt into a record of a step that never ran.
/// Its value is the reason, which is mandatory; see [`StepVerdict::Skipped`].
pub const SKIPPED_DETAIL_KEY: &str = "skipped";

/// Decide whether a step is done, letting the chain win over the receipt. An
/// unreadable chain is `Unknown`, never done.
pub fn step_verdict(
    judging: (QuickSetupState, &str),
    receipt: Option<&Receipt>,
    chain: &ChainSays,
) -> StepVerdict {
    let (state, chain_name) = judging;

    // A receipt must be for this step on this chain before anything else is asked
    // of it. The address comparison below does not cover this: cross-chain setups
    // predict the same address on every chain, so a receipt for another chain
    // would match.
    if let Some(r) = receipt
        && (r.state != state || r.chain != chain_name)
    {
        return StepVerdict::Contradicted {
            receipt_says: format!("this receipt is for {} on `{}`", r.state.label(), r.chain),
            chain_says: format!(
                "but {} on `{chain_name}` is what is being judged — a receipt from another \
                     step or another chain proves nothing about this one, and on this flow the \
                     same address legitimately exists on both chains",
                state.label()
            ),
        };
    }

    // A receipt that records a skip is authoritative and is asked before the
    // chain: a skip asserts the step never ran, which no chain read can
    // contradict, and asking the chain first would turn every skip into `Unknown`
    // on a slow RPC.
    if let Some(r) = receipt
        && let Some(reason) = r.detail.get(SKIPPED_DETAIL_KEY)
    {
        return StepVerdict::Skipped {
            reason: reason.clone(),
        };
    }

    if let ChainSays::Unreadable { why, actor } = chain {
        return StepVerdict::Unknown {
            why: format!(
                "the chain could not be read, so whether this step already happened is unknown \
                 (NOT 'it did not'): {why}"
            ),
            // Carried, never re-decided: the site that failed to read knows what
            // failed.
            actor: *actor,
        };
    }

    match (receipt, chain) {
        // Nothing addressable to check — the receipt is the only evidence there
        // can be, so it is trusted here and only here.
        (Some(_), ChainSays::NotAddressable) => StepVerdict::Done,
        (None, ChainSays::NotAddressable) => {
            StepVerdict::NotDone("no receipt for this step".into())
        }

        (None, ChainSays::Absent) => {
            StepVerdict::NotDone("no receipt, and nothing on chain".into())
        }

        // CREATE2 presence identifies this run's deployment. Proposer presence
        // is a fresh, Safe-and-operator-scoped tx-service read: an owner may
        // register it manually, so absence of our receipt is not a conflict.
        // The rail retains tx-service (unverified), never on-chain provenance.
        (None, ChainSays::Present(addr)) => match state {
            QuickSetupState::SafeDeployed
            | QuickSetupState::ModuleDeployed
            | QuickSetupState::ProposerSet => StepVerdict::Done,
            _ => StepVerdict::Contradicted {
                receipt_says: "no receipt was written for this step".into(),
                chain_says: format!("{addr} already holds code"),
            },
        },

        // The claim outlived its subject.
        (Some(r), ChainSays::Absent) => StepVerdict::Contradicted {
            receipt_says: format!(
                "receipt records {} completed{}",
                r.state.label(),
                r.actual
                    .map(|a| format!(" producing {a}"))
                    .unwrap_or_default()
            ),
            chain_says: match state {
                // A delegate row can legitimately disappear: the service drops a
                // delegate whose delegator stopped being an owner, as the handover
                // does. The reason names the way out; re-registering an existing
                // delegate is harmless.
                QuickSetupState::ProposerSet => {
                    "the tx-service does not list that address as a delegate of this Safe. A delegate registered before the handover does not survive it, because the service drops one whose delegator is no longer an owner. An owner approves it again once in their wallet (present_proposer_registration) — repeating a registration that already exists changes nothing — or the setup continues with owner export, which needs no proposer."
                        .into()
                }
                _ => "nothing is deployed at that address".to_string(),
            },
        },

        (Some(r), ChainSays::Present(addr)) => match r.actual {
            Some(recorded) if recorded == *addr => StepVerdict::Done,
            Some(recorded) => StepVerdict::Contradicted {
                receipt_says: format!("receipt records {recorded}"),
                chain_says: format!("{addr} is what exists — the salt or factory moved"),
            },
            None => StepVerdict::Contradicted {
                receipt_says: "receipt records no produced address".into(),
                chain_says: format!("{addr} holds code"),
            },
        },

        // The verdict is delegated to `transfer::final_owner_set_is_exact`, the
        // predicate the flow uses to decide whether the batch landed, so there is
        // one producer of the fact.
        (Some(r), ChainSays::OwnerSet { owners, threshold }) => match &r.expected_owners {
            Some(expected) => match crate::onboard::transfer::final_owner_set_is_exact(
                owners,
                *threshold,
                expected.operator,
                &expected.signers,
                expected.threshold,
            ) {
                Ok(()) => StepVerdict::Done,
                // An owner set that is not the recorded one still halts and every
                // authority gate still evaluates the strict predicate; the reader is
                // told the drift and the move that resolves it.
                Err(why) => StepVerdict::Contradicted {
                    receipt_says: format!(
                        "receipt records the Safe was handed to {:?} at threshold {}",
                        expected.signers, expected.threshold
                    ),
                    chain_says: match crate::onboard::transfer::owner_set_drift(
                        owners,
                        *threshold,
                        expected.operator,
                        &expected.signers,
                        expected.threshold,
                    )
                    .sentence()
                    {
                        Some(sentence) => format!("{why}. {sentence}"),
                        None => why,
                    },
                },
            },
            None => StepVerdict::Contradicted {
                receipt_says: "the receipt records no expected owner set, so there is nothing to \
                               check the chain against"
                    .into(),
                chain_says: format!("the Safe's owner wallets are {owners:?} at threshold {threshold}"),
            },
        },

        // No receipt. A Safe with one owner at threshold 1 is the shape this flow
        // creates and has not yet transferred: `NotDone`. Anything else is a
        // transfer nobody recorded and is not adopted, since nothing states who the
        // Safe was supposed to go to. A single-owner Safe owned by someone else is
        // caught by `deploy::prevalidated_signature_is_valid` before anything is sent.
        (None, ChainSays::OwnerSet { owners, threshold }) => {
            if owners.len() == 1 && *threshold == 1 {
                StepVerdict::NotDone(
                    "the Safe still has a single owner at threshold 1, which is the shape it was \
                     created with — ownership has not been transferred yet"
                        .into(),
                )
            } else {
                StepVerdict::Contradicted {
                    receipt_says: "no receipt was written for this step".into(),
                    chain_says: format!(
                        "the Safe's owner wallets are already {owners:?} at threshold {threshold} — \
                         somebody transferred it and we did not record it, so there is no record \
                         of who it was meant to go to"
                    ),
                }
            }
        }

        (_, ChainSays::Unreadable { .. }) => unreachable!("handled above"),
    }
}

/// The factory's CREATE2 preimage, asked once per connection (`read_cache::proxy_code`).
async fn creation_code<P: alloy::providers::Provider>(
    provider: &P,
) -> Result<alloy::primitives::Bytes, alloy::contract::Error> {
    crate::chain::read_cache::proxy_code(provider, async {
        ISafeProxyFactoryRead::new(super::deploy::SAFE_PROXY_FACTORY, provider)
            .proxyCreationCode()
            .call()
            .await
    })
    .await
}

/// The factory's CREATE2 preimage, for a prediction made outside the step
/// check (`onboard::predicted_safe`).
pub async fn proxy_creation_code<P: alloy::providers::Provider>(
    provider: &P,
) -> Result<Vec<u8>, String> {
    creation_code(provider)
        .await
        .map(|b| b.to_vec())
        .map_err(|_| "the Safe factory couldn't be read".to_string())
}

alloy::sol! {
    #[sol(rpc)]
    #[allow(missing_docs)]
    interface ISafeProxyFactoryRead {
        function proxyCreationCode() external pure returns (bytes);
    }

    #[sol(rpc)]
    #[allow(missing_docs)]
    interface ISafeOwners {
        function getOwners() external view returns (address[]);
        function getThreshold() external view returns (uint256);
    }
}

/// Ask the chain about one step, for one operator. The transport half of
/// [`step_verdict`]. Every failure to read is [`ChainSays::Unreadable`], never
/// `Absent`: on the irreversible steps guessing `Absent` from a timed-out RPC
/// deploys a second Safe. Predictions are derived here, so a caller cannot ask
/// about one address and be answered about another.
/// The operator's funding, as both the runner and the gatherer read it, so a
/// balance is judged in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorFunding {
    Funded(alloy::primitives::U256),
    Unfunded,
    /// Asked and got no answer. Never `Unfunded`: telling someone to send gas
    /// because an RPC timed out asks for money on no evidence.
    Unreadable(String),
}

/// Ask the chain whether the operator can pay for its own transactions.
pub async fn operator_funding(
    provider: &crate::chain::provider::RootProvider,
    operator: alloy::primitives::Address,
) -> OperatorFunding {
    use alloy::providers::Provider as _;
    match (
        provider.get_balance(operator).await,
        crate::setup::going_fee_per_gas(provider).await,
    ) {
        (Ok(b), Ok(price)) if crate::onboard::funding::reserves(price).is_some() => {
            let (required, _) = crate::onboard::funding::reserves(price).unwrap();
            if b < required {
                OperatorFunding::Unfunded
            } else {
                OperatorFunding::Funded(b)
            }
        }
        (_, Ok(_)) => OperatorFunding::Unreadable(
            "Wallet balance or current gas reserve is unavailable".into(),
        ),
        (_, Err(e)) => {
            OperatorFunding::Unreadable(format!("Current gas price is unavailable: {e}"))
        }
    }
}

/// Funding guidance is live; fixed permission amounts do not price setup work.
/// The rail's generic form, used where no funding block is at hand; the tool
/// responses build the exact sentence with [`fund_the_operator_from`].
pub fn fund_the_operator(chain_name: &str) -> String {
    format!(
        "Send the operator wallet its starting gas on {}: get_onboarding_status with chain={chain_name} gives the exact amount, unit and address (the estimate is live; package or registration charges are quoted separately). Wait for the user to say it is sent, then `run_quick_setup` again; Orbit checks the balance and continues.",
        crate::kit_chain::display_name(chain_name)
    )
}

/// The safer of the bounds on the starting gas, from the `operator_funding`
/// block: the one figure both the ask and the note are built from. It is the
/// maximum of the bounds, never a preferred source; an incomplete estimate means
/// the requirement is at least the known shortfall.
/// `Ok(Some(0))` is a bound that was read and says nothing is needed; `Ok(None)`
/// is a response carrying no bound; `Err` is a bound that exists and could not be
/// read, which makes the figure unknown.
pub fn starting_gas_bound(
    funding: &serde_json::Value,
) -> Result<Option<alloy::primitives::U256>, &'static str> {
    if funding.get("unavailable").is_some() {
        return Err("unavailable");
    }
    let mut safest: Option<alloy::primitives::U256> = None;
    for key in ["known_shortfall_wei", "recommended_initial_wei"] {
        match funding.get(key) {
            // The block does not carry this bound at all: nothing was lost.
            None => continue,
            // Present and null, or present and unparseable: this bound exists
            // and could not be read, so no maximum over the others is safe.
            Some(value) => {
                let parsed = value
                    .as_str()
                    .and_then(|w| w.parse::<alloy::primitives::U256>().ok())
                    .ok_or(key)?;
                let parsed = if key == "recommended_initial_wei" {
                    match funding.get("balance_wei") {
                        Some(balance) => parsed.saturating_sub(
                            balance
                                .as_str()
                                .and_then(|b| b.parse::<alloy::primitives::U256>().ok())
                                .ok_or("balance_wei")?,
                        ),
                        None => parsed,
                    }
                } else {
                    parsed
                };
                safest = Some(safest.map_or(parsed, |s: alloy::primitives::U256| s.max(parsed)));
            }
        }
    }
    Ok(safest)
}

/// What the agent does once the owner has the gas ask. Funding is not consent.
const AFTER_THE_GAS_ASK: &str = "When the user says it is sent, read `get_onboarding_status` for this chain; once the gas has arrived, say so and ask \"Start?\". Call `run_quick_setup` with owner_started: true only after they reply start: it creates the Safe.";
/// The same for a network added to a running Orbit, whose run waits for no "Start?".
const AFTER_THE_GAS_ASK_ADDED: &str = "When the user says it is sent, read `get_onboarding_status` for this chain; once the gas has arrived, say so and call `run_quick_setup` again: it creates the Safe.";

/// Says in the funding block that this network is added to a running Orbit.
pub fn mark_added_network(
    funding: &mut serde_json::Value,
    settings: &crate::settings::Settings,
    chain_name: &str,
) {
    if !super::context::set_up_elsewhere(settings, chain_name).is_empty() {
        funding["added_network"] = serde_json::json!(true);
    }
}

fn after_the_gas_ask(funding: &serde_json::Value) -> &'static str {
    if funding["added_network"] == true {
        AFTER_THE_GAS_ASK_ADDED
    } else {
        AFTER_THE_GAS_ASK
    }
}

/// The owner's own sentence for the gas they are asked to send (`tell_the_user`), from the same
/// figure as the agent's `next`. `None` when nobody is asked: nothing is short, the amount isn't
/// known, or Orbit can move the gas itself.
pub fn gas_ask_for_the_owner(chain_name: &str, funding: &serde_json::Value) -> Option<String> {
    let offer = &funding["gas_route_offer"];
    if offer["reason"] == "route_in_flight" || offer["available"] == true {
        return None;
    }
    if offer["funding_plan"] == true && offer["funding_plan_top_up"] == true {
        return None;
    }
    // Orbit may be able to move it itself in a minute, or gas may already be on its way.
    if offer["reason"] == "route_price_pending" || offer["reason"] == "by_hand_unread" {
        return None;
    }
    direct_gas_ask_words(chain_name, funding)
}

fn direct_gas_ask_words(chain_name: &str, funding: &serde_json::Value) -> Option<String> {
    let wei = starting_gas_bound(funding)
        .ok()
        .flatten()
        .filter(|wei| !wei.is_zero())?;
    let address = funding["address"].as_str()?;
    let network = crate::kit_chain::display_name(chain_name);
    let unit = crate::kit_chain::network_by_key(chain_name)
        .map(|n| n.native_symbol)
        .or_else(|| funding["asset"].as_str())?;
    let amount = four_decimals(wei);
    Some(if funding["added_network"] == true {
        format!(
            "Please send {amount} {unit} on {network} to your agent's wallet: {address}. It pays the network fees for adding this network and your agent's first actions there. Tell me when it's sent."
        )
    } else {
        format!(
            "Please send {amount} {unit} on {network} to your agent's wallet: {address}. It pays the network fees for setup and your agent's first actions. Tell me when it's sent. Nothing is created until you say start."
        )
    })
}

/// The funding ask with the computed figure, from the `operator_funding` block
/// (`known_shortfall_wei` when the balance is readable and the estimate complete,
/// else `recommended_initial_wei`), formatted to at most four decimals with the
/// network unit, display name and full address. Never a constant.
fn direct_funding_ask(chain_name: &str, funding: &serde_json::Value) -> String {
    let network = crate::kit_chain::display_name(chain_name);
    let unit = crate::kit_chain::network_by_key(chain_name)
        .map(|n| n.native_symbol.to_string())
        .or_else(|| funding["asset"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "native gas".into());
    let address = funding["address"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| "the operator wallet".into());
    // The figure the user is told to send is the figure that gates the next
    // step: one computation, read twice, never two computations that agree
    // until the day they do not.
    match starting_gas_bound(funding) {
        Ok(Some(wei)) if wei.is_zero() => {
            "This wallet doesn't need funding right now; run `run_quick_setup` again to continue."
                .to_owned()
        }
        Ok(Some(wei)) => format!(
            "Show tell_the_user exactly as written: it asks for {} {unit} on {network} to {address}. {}",
            four_decimals(wei),
            after_the_gas_ask(funding)
        ),
        // No bound at all is not "nothing is needed": the response carries no
        // figure, and the ask says so rather than inventing a zero.
        Ok(None) => format!(
            "The operator wallet {address} on {network} needs {unit} for gas, but the amount could not be estimated; check the network connection and run `get_onboarding_status` with chain={chain_name} again."
        ),
        // A bound that exists and could not be read. This one really is a
        // failure, and the connection really is the thing to check.
        Err(_) => format!(
            "One of the figures this estimate needs couldn't be read, so the amount is unknown. Check the network connection, then read `get_onboarding_status` with chain={chain_name} again. The operator wallet is {address} on {network}, and it needs {unit} for gas."
        ),
    }
}

/// When the agent's gas on Base can fund this network through the signed Relay
/// route, that is offered first; the direct ask always follows. The route may
/// come from the pinned signed catalog; the one approval is the plan's sentence;
/// a transfer already on its way is checked, not repeated.
#[cfg(test)]
mod start_after_gas_tests {
    /// The gas arriving is not consent: the direct ask has the agent say the gas
    /// arrived and ask "Start?" before the run
    /// that creates the Safe.
    #[test]
    fn the_direct_ask_waits_for_start_after_the_gas_arrives() {
        let ask = super::fund_the_operator_from(
            "base",
            &serde_json::json!({
                "address": "0x1111111111111111111111111111111111111111",
                "known_shortfall_wei": "1000000000000000",
                "balance_wei": "0"
            }),
        );
        assert!(ask.contains("0.001 ETH on Base"), "{ask}");
        assert!(ask.starts_with("Show tell_the_user"), "{ask}");
        assert!(!ask.contains("package access amount"), "{ask}");
        assert!(ask.contains("\"Start?\""), "{ask}");
        assert!(ask.contains("only after they reply start"), "{ask}");
    }

    /// While the transfer from Base has no price for a moment, the user is not told to send gas that
    /// Orbit may be able to move itself a minute later.
    #[test]
    fn a_transfer_without_a_price_for_now_is_waited_for() {
        let block = serde_json::json!({
            "address": "0x1111111111111111111111111111111111111111",
            "known_shortfall_wei": "1000000000000000",
            "balance_wei": "0",
            "added_network": true,
            "gas_route_offer": {"available": false, "reason": "route_price_pending",
                "from_chain": "base"}
        });
        assert_eq!(super::gas_ask_for_the_owner("hyperevm", &block), None);
        let next = super::fund_the_operator_from("hyperevm", &block);
        assert!(next.contains("again in a minute, before asking"), "{next}");
        assert!(
            next.contains("If they'd rather send it themselves"),
            "{next}"
        );
        assert!(!next.contains("prepare_gas_route"), "{next}");
    }

    /// Adding a network waits for no "Start?", so nothing promises one.
    #[test]
    fn an_added_network_promises_no_start() {
        let mut block = serde_json::json!({
            "address": "0x1111111111111111111111111111111111111111",
            "known_shortfall_wei": "1000000000000000",
            "balance_wei": "0",
            "added_network": true
        });
        let words = super::gas_ask_for_the_owner("hyperevm", &block).unwrap();
        assert!(words.contains("for adding this network"), "{words}");
        block["gas_route_offer"] = serde_json::json!({"available": true, "from_chain": "base"});
        let offered = super::fund_the_operator_from("hyperevm", &block);
        assert!(offered.contains("for adding this network"), "{offered}");
        for text in [words, offered] {
            assert!(!text.to_lowercase().contains("start"), "{text}");
        }
        // Without an amount the owner is asked for nothing.
        let unknown = super::fund_the_operator_from(
            "hyperevm",
            &serde_json::json!({
                "address": "0x1111111111111111111111111111111111111111",
                "gas_route_offer": {"available": true, "from_chain": "base"}
            }),
        );
        assert!(unknown.contains("prepare_gas_route"), "{unknown}");
        assert!(!unknown.contains("send it themselves"), "{unknown}");
    }
}

pub fn fund_the_operator_from(chain_name: &str, funding: &serde_json::Value) -> String {
    let direct = direct_funding_ask(chain_name, funding);
    let needed = !matches!(starting_gas_bound(funding), Ok(Some(wei)) if wei.is_zero());
    let offer = &funding["gas_route_offer"];
    let network = crate::kit_chain::display_name(chain_name);
    if needed && offer["reason"] == "route_in_flight" {
        let plan = offer["plan_id"]
            .as_str()
            .map(|id| format!(" with plan_id={id}"))
            .unwrap_or_default();
        if offer["may_still_arrive"] == true
            && let Some(send) = direct_gas_ask_words(chain_name, funding)
        {
            return format!(
                "Relay couldn't deliver the agent's gas to {network} yet; it may still arrive or be refunded, so Orbit doesn't send more for up to an hour. Tell the user they can wait, or go on now by sending the gas themselves: \"{send}\" While waiting, call `get_gas_send_status`{plan}; once there is enough gas in the wallet, run `run_quick_setup` again."
            );
        }
        return format!(
            "A gas transfer from the agent's own wallet to {network} is already on its way, so nothing new is sent. Call `get_gas_send_status`{plan} until it says delivered, refunded or failed_for_good, then run `run_quick_setup` again; after a refund Orbit offers the transfer again."
        );
    }
    if needed && offer["reason"] == "by_hand_unread" {
        return format!(
            "Orbit can't read who sends the network fees on {network}, and some may already be on their way, so ask the user to send nothing yet. Ask them to open the owner page and choose there again to send the fees themselves: Orbit then checks what is on its way and says whether to send. Then run `run_quick_setup` again."
        );
    }
    if needed && offer["funding_plan"] == true && offer["funding_plan_top_up"] == true {
        return format!(
            "The spending plan the owner approved covers this: the owner's Safe on Base first tops up the agent's own gas there, then Orbit moves it to {network}. Call `run_funding_plan` (ask nobody to approve or send anything) until the gas to {network} is sent, then `get_gas_send_status` until it says delivered, then run `run_quick_setup` again."
        );
    }
    if needed && offer["reason"] == "route_price_pending" && offer["funding_plan"] == true {
        let from = crate::kit_chain::display_name(offer["from_chain"].as_str().unwrap_or("base"));
        return format!(
            "The spending plan the owner approved covers this: Orbit moves it from the agent's own gas on {from} to {network}, but couldn't get a price for that right now. Call `run_funding_plan` again in a minute (ask nobody to approve or send anything), then `get_gas_send_status` until it says delivered, then run `run_quick_setup` again."
        );
    }
    if needed && offer["reason"] == "route_price_pending" {
        let from = crate::kit_chain::display_name(offer["from_chain"].as_str().unwrap_or("base"));
        let themselves = direct_gas_ask_words(chain_name, funding)
            .map(|words| {
                format!(
                    " If they'd rather send it themselves, tell them: \"{words}\" {}",
                    after_the_gas_ask(funding)
                )
            })
            .unwrap_or_default();
        return format!(
            "Orbit may be able to cover this from the agent's own gas on {from}, but couldn't get a price for that right now. Read `get_onboarding_status` with chain={chain_name} again in a minute, before asking the user to send anything.{themselves}"
        );
    }
    if needed && offer["available"] == true && offer["funding_plan"] == true {
        let from = crate::kit_chain::display_name(offer["from_chain"].as_str().unwrap_or("base"));
        return format!(
            "The spending plan the owner approved covers this: Orbit moves it from the agent's own gas on {from} to {network}. Call `run_funding_plan` (ask nobody to approve or send anything), then `get_gas_send_status` until it says delivered, then run `run_quick_setup` again."
        );
    }
    if needed && offer["available"] == true {
        let from = crate::kit_chain::display_name(offer["from_chain"].as_str().unwrap_or("base"));
        // An unknown amount asks the owner for nothing.
        let themselves = direct_gas_ask_words(chain_name, funding)
            .map(|words| {
                format!(
                    " If they'd rather send it themselves, tell them: \"{words}\" {}",
                    after_the_gas_ask(funding)
                )
            })
            .unwrap_or_default();
        return format!(
            "Orbit can cover this from the agent's own gas on {from} and keep the agent's reserve there. Call `prepare_gas_route` with to_chain={chain_name} and show the user the one sentence it returns: the amount, the most it may cost in network fees, the reserve kept on {from}, and the wallet that receives it. Call `send_prepared_gas` only after they approve that sentence, then `get_gas_send_status` until it says delivered, then run `run_quick_setup` again.{themselves}"
        );
    }
    direct
}

/// The amount to send, as the agent and the owner page both show it:
/// [`starting_gas_bound`] formatted by [`four_decimals`]. `None` when nothing is
/// needed or the figure cannot be worked out.
pub fn send_amount(funding: &serde_json::Value) -> Option<String> {
    match starting_gas_bound(funding) {
        Ok(Some(wei)) if !wei.is_zero() => Some(four_decimals(wei)),
        _ => None,
    }
}

/// The known shortfall alone, formatted like [`send_amount`], whenever it is
/// above zero: the `known_shortfall_amount` field. The owner page shows it, as
/// "at least", when the full figure is not usable.
pub fn known_shortfall_amount(funding: &serde_json::Value) -> Option<String> {
    let known = funding["known_shortfall_wei"]
        .as_str()?
        .parse::<alloy::primitives::U256>()
        .ok()?;
    (!known.is_zero()).then(|| four_decimals(known))
}

/// Wei to a decimal with at most four places, rounded up so the ask is never
/// short of the estimate.
pub fn four_decimals(wei: alloy::primitives::U256) -> String {
    use alloy::primitives::U256;
    let unit = U256::from(10u64).pow(U256::from(14));
    let ten_thousandths = (wei + unit - U256::from(1)) / unit;
    let whole = ten_thousandths / U256::from(10_000);
    let frac = (ten_thousandths % U256::from(10_000)).to_string();
    let frac = format!("{frac:0>4}");
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{frac}")
    }
}

/// What a person must do about a step this build never performs. The single
/// producer: the runner refuses these steps and the rail reports them waiting.
pub fn owner_ceremony_instruction(state: QuickSetupState) -> String {
    match state {
        // True whether or not a proposal exists yet. The corridor drafts one after
        // this stop when it can; `run_quick_setup` names the real step when it could
        // not (`corridor::mandate_not_drafted_*`).
        QuickSetupState::MandateSigned => "the mandate comes next: once a mandate proposal is \
                                           pending, one of the Safe's new owner wallets signs it \
                                           (present_mandate_for_signing). This build does not \
                                           sign for you"
            .to_string(),
        // The runner proposes this to the tx-service for the new owners.
        QuickSetupState::BatchProposed => "review the setup batch, then approve and execute it in your Safe app. \
                                           Use the configured Safe-service or owner-export submission route; \
                                           setup is not executed here"
            .to_string(),
        // Every other step is performed by the run itself; asking about one of them
        // is a caller error.
        other => unreachable!(
            "{} is performed by the run, so it has no owner ceremony",
            other.label()
        ),
    }
}

/// The mandate step's reason while no mandate proposal exists. Nothing is there
/// to sign, so the step is not done yet rather than waiting on an owner;
/// continuing setup drafts the proposal.
pub const MANDATE_NOT_DRAFTED: &str = "no mandate proposal exists yet, so there is nothing to \
     sign. Continuing setup (run_quick_setup) drafts one from the recorded answers; if it \
     cannot, it names the four profile questions and propose_global_mandate";

/// Turn the mandate step's owner wait into "not done yet" when the proposal list
/// was read and holds no pending global proposal. Any other verdict, or an unread
/// list (`None`), is left as it is.
/// `limits_unanswered` is `Some(on)` when the run cannot draft the proposal by
/// itself (the recorded answers do not cover the limits and no signed mandate
/// exists to revise); the step then keeps waiting on the owner, with `on` as the
/// instruction.
pub fn mandate_wait_without_proposal(
    verdicts: &mut [(QuickSetupState, StepVerdict)],
    proposal_pending: Option<bool>,
    limits_unanswered: Option<String>,
) {
    if proposal_pending != Some(false) {
        return;
    }
    for (state, verdict) in verdicts.iter_mut() {
        if *state == QuickSetupState::MandateSigned
            && matches!(
                verdict,
                StepVerdict::Waiting {
                    actor: Actor::User,
                    ..
                }
            )
        {
            *verdict = match &limits_unanswered {
                Some(on) => StepVerdict::Waiting {
                    on: on.clone(),
                    actor: Actor::User,
                },
                None => StepVerdict::NotDone(MANDATE_NOT_DRAFTED.to_string()),
            };
        }
    }
}

#[cfg(test)]
#[path = "mandate_wait_tests.rs"]
mod mandate_wait_tests;

pub async fn chain_says(
    provider: &crate::chain::provider::RootProvider,
    state: QuickSetupState,
    // The Safe is predicted from the owner's recorded wallets and threshold. `None`
    // (nothing recorded yet): no Safe can exist for this setup, which is `Absent`,
    // not unreadable.
    seed: Option<&crate::onboard::deploy::SafeSeed>,
    chain: &str,
) -> ChainSays {
    if let Some(answer) = not_read_on_chain(state) {
        return answer;
    }
    let code = factory_creation_code(provider).await;
    chain_says_with_code(provider, state, seed, chain, &code, None, None).await
}

/// [`chain_says`], receipt first for the module step.
pub async fn chain_says_after_receipt(
    provider: &crate::chain::provider::RootProvider,
    state: QuickSetupState,
    seed: Option<&crate::onboard::deploy::SafeSeed>,
    chain: &str,
    receipt: Option<&Receipt>,
) -> ChainSays {
    if let Some(answer) = not_read_on_chain(state) {
        return answer;
    }
    let code = factory_creation_code(provider).await;
    chain_says_with_code(provider, state, seed, chain, &code, None, receipt).await
}

/// The Safe proxy factory's `proxyCreationCode()` (see [`chain_says`]). One status call takes it
/// once and hands it to every step's [`chain_says_with_code`]; between calls only the pinned code
/// is kept.
pub async fn factory_creation_code(
    provider: &crate::chain::provider::RootProvider,
) -> Result<alloy::primitives::Bytes, String> {
    creation_code(provider)
        .await
        .map_err(|e| format!("could not read proxyCreationCode() from the Safe proxy factory: {e}"))
}

/// [`chain_says`] for a step whose answer needs no chain read; `None` when
/// the step is chain-addressable.
fn not_read_on_chain(state: QuickSetupState) -> Option<ChainSays> {
    // Steps that put nothing on chain: inputs, funding, the tx-service
    // delegate, the mandate signature, the batch proposal.
    match state {
        // The list lives on [`QuickSetupState::is_chain_addressable`], which the rail
        // composer also reads: a step is `verified_on_chain` exactly when a chain
        // read decided it here.
        s if s.is_chain_addressable() => None,

        // PROPOSER_SET is off chain: the delegate registry lives in the Safe
        // transaction service, so a chain provider cannot answer it. `Unreadable`
        // rather than `NotAddressable`, which would let a receipt alone pass a step
        // that never happened. Ask [`crate::onboard::proposer::delegate_is_registered`]
        // and combine the two answers in the driver.
        QuickSetupState::ProposerSet => Some(ChainSays::not_asked_here(
            "whether the operator is a registered proposer is a question for the Safe \
                 transaction service, not for the chain — ask \
                 `onboard::proposer::delegate_is_registered`. This is 'not asked here', not 'no'"
                .into(),
        )),

        // As PROPOSER_SET: `Unreadable`, since a receipt alone must not pass a mint
        // that never happened. The authority is Orbit's own credential store; ask
        // `CredentialStore::get_for_safe` and combine the two answers in the driver.
        QuickSetupState::CuratorKeyMinted => Some(ChainSays::not_asked_here(
            "whether this safe has a curator-minted feed credential is a question for the \
                 credential store, not for the chain — ask \
                 `CredentialStore::get_for_safe` and require KeyScope::Exact. This is 'not \
                 asked here', not 'no'"
                .into(),
        )),

        _ => Some(ChainSays::NotAddressable),
    }
}

/// [`chain_says`] with the factory's creation code already read in this call
/// ([`factory_creation_code`]); a failed read is this step's unreadable answer.
pub async fn chain_says_with_code(
    provider: &crate::chain::provider::RootProvider,
    state: QuickSetupState,
    seed: Option<&crate::onboard::deploy::SafeSeed>,
    chain: &str,
    creation_code: &Result<alloy::primitives::Bytes, String>,
    // The module step's [`module_clone_target`], when this call already read
    // it; `None` reads it here.
    module_target: Option<&Result<CloneTarget, String>>,
    // The module step's receipt is read first: the module it names is the one
    // asked about, rather than a re-prediction from the chain's current source and
    // registry (which may have moved since).
    module_receipt: Option<&Receipt>,
) -> ChainSays {
    use alloy::providers::Provider as _;

    if let Some(answer) = not_read_on_chain(state) {
        return answer;
    }
    // The CREATE2 preimage, read live. A pinned copy predicts a plausible
    // address for a contract that will never exist, and nothing offline
    // notices.
    let creation_code = match creation_code {
        Ok(code) => code.clone(),
        Err(why) => return ChainSays::unreadable_by_user(why.clone()),
    };

    let Some(seed) = seed else {
        return ChainSays::Absent;
    };
    let safe = match seed.predict_pinned(&creation_code) {
        Ok(safe) => safe,
        Err(why) => return ChainSays::unreadable_by_user(why),
    };
    // Upgraded installs: a setup made earlier created its Safe owned by the
    // agent's key and handed it over; the seed knows (from this install's own
    // Safe-deployed receipts) and predicts that address, on the network it was made
    // on and on every network added since.
    let earlier = seed.continues_earlier_release(&creation_code);
    if state == QuickSetupState::SafeDeployed {
        return match provider.get_code_at(safe).await {
            Ok(code) if code.is_empty() => ChainSays::Absent,
            // Created the earlier way but not yet handed to the owner's
            // wallets: the deploy step isn't done, and finishes it.
            Ok(_) if earlier => {
                match earlier_safe_still_the_agents(provider, safe, seed.operator).await {
                    Ok(true) => ChainSays::Absent,
                    Ok(false) => ChainSays::Present(safe),
                    Err(why) => ChainSays::unreadable_by_user(why),
                }
            }
            Ok(_) => ChainSays::Present(safe),
            Err(e) => ChainSays::unreadable_by_user(format!("could not read code at {safe}: {e}")),
        };
    }

    if state == QuickSetupState::OwnershipTransferred {
        // One block for all three reads: the owners and the threshold must come from
        // a single observation, since two reads can straddle a change and describe a
        // set that never existed. A stale read showing exactly the expected set would
        // pass cleanly and the receipt adoption path would write it down, so the reads
        // are pinned: pinning names the height and makes them one observation, and an
        // endpoint without the block errors instead of answering from another.
        // The header, not just the number: a number carries no timestamp to judge the
        // height by. A lagging endpoint's height gives a consistent description of the
        // past, and the verdict is adopted into a durable receipt.
        let head = match provider
            .get_block_by_number(alloy::eips::BlockNumberOrTag::Latest)
            .await
        {
            Ok(Some(head)) => head,
            Ok(None) => {
                return ChainSays::unreadable_by_user(
                    "the current block could not be read before checking the owner set".into(),
                );
            }
            Err(e) => {
                return ChainSays::unreadable_by_user(format!(
                    "could not read the current block before checking the owner set: {e}"
                ));
            }
        };
        if !crate::chain::head_is_recent(head.header.timestamp, crate::chain::clock_now_s()) {
            return ChainSays::unreadable_by_user(format!(
                "the endpoint answering for this chain is behind: its latest block ({}) is too old to judge who owns this Safe. Read again, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page",
                head.header.number
            ));
        }
        // A timestamp inside the window can still leave a head a few blocks behind
        // the tip, where a just-removed owner is invisible. A height below one Orbit
        // has already seen on this chain cannot be the tip, whatever its timestamp
        // says.
        if let Err(seen) = crate::chain::head_floor_admits(chain, head.header.number) {
            return ChainSays::unreadable_by_user(format!(
                "the endpoint answering for this chain is behind: it offers block {} to judge who owns this Safe, but block {seen} has already been seen on this chain, so that answer describes the past. Read again, or change the endpoint: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page",
                head.header.number
            ));
        }
        let at = head.header.number;
        // Read the owners of the Safe this setup would have created. If it
        // does not exist there is nothing to have transferred, and that is a
        // definite `Absent` rather than an unreadable one.
        match provider.get_code_at(safe).block_id(at.into()).await {
            Ok(code) if code.is_empty() => return ChainSays::Absent,
            Ok(_) => {}
            Err(e) => {
                return ChainSays::unreadable_by_user(format!(
                    "could not read code at {safe}: {e}"
                ));
            }
        }
        let s = ISafeOwners::new(safe, provider);
        let owners = match s.getOwners().block(at.into()).call().await {
            Ok(o) => o,
            Err(e) => {
                return ChainSays::unreadable_by_user(format!(
                    "could not read getOwners() at {safe}: {e}"
                ));
            }
        };
        let threshold = match s.getThreshold().block(at.into()).call().await {
            Ok(t) => t.to::<u64>(),
            Err(e) => {
                return ChainSays::unreadable_by_user(format!(
                    "could not read getThreshold() at {safe}: {e}"
                ));
            }
        };
        return ChainSays::OwnerSet { owners, threshold };
    }

    // ModuleDeployed. The clone target is read from the registry at prediction time
    // (see [`predicted_module`]). A Makina-factory Safe re-predicts at salt 0 from the
    // chain's source. Only a Safe whose receipt records the OrbitProvider source is
    // read receipt first; a Makina receipt on a chain switched since is predicted
    // from its recorded source; with no receipt on an OrbitProvider chain nothing is
    // adopted from the chain (a role-2 holder can occupy the salt-0 address), so the
    // step reads as not there.
    let chain_id = crate::chain::chain_id_for(chain);
    let current = chain_id.and_then(crate::chain::module_factory::module_source_for_chain);
    let recorded = match (
        module_receipt.filter(|r| r.state == QuickSetupState::ModuleDeployed),
        chain_id,
    ) {
        (None, _) => None,
        (Some(_), None) => Some(Err(format!("{chain} is not a known network"))),
        (Some(r), Some(id)) => {
            Some(recorded_module_creation(r, id).map(|c| (c, r.actual.or(r.predicted))))
        }
    };
    let module = match module_read_plan(recorded, current) {
        ModuleRead::Unreadable(why) => return ChainSays::unreadable_by_user(why),
        ModuleRead::NotAdopted => return ChainSays::Absent,
        ModuleRead::ReceiptAddress(address) => Ok(address),
        ModuleRead::Recorded(c) => match module_target {
            // The clone target this call already read for the recorded Makina source.
            Some(Ok(target))
                if target.source == c.source
                    && matches!(
                        c.source,
                        crate::chain::module_factory::ModuleSource::MakinaFactory { .. }
                    ) =>
            {
                Ok(predicted_module_from(*target, safe, c.salt))
            }
            _ => predicted_module_with(provider, c.source, safe, c.salt).await,
        },
        ModuleRead::V018 => match module_target {
            Some(target) => target.clone().map(|t| {
                predicted_module_from(t, safe, crate::onboard::deploy::QUICK_SETUP_MODULE_SALT)
            }),
            None => {
                predicted_module(
                    provider,
                    safe,
                    crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
                )
                .await
            }
        },
    };
    let module = match module {
        Ok(module) => module,
        Err(why) => return ChainSays::unreadable_by_user(why),
    };
    match provider.get_code_at(module).await {
        Ok(code) if code.is_empty() => ChainSays::Absent,
        Ok(_) => ChainSays::Present(module),
        Err(e) => ChainSays::unreadable_by_user(format!("could not read code at {module}: {e}")),
    }
}

/// How the module step's chain read finds the module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleRead {
    /// Re-predict at salt 0 from the chain's current source.
    V018,
    /// An OrbitProvider receipt: ask about the address it names.
    ReceiptAddress(alloy::primitives::Address),
    /// A receipt whose source differs from the chain's now: predict from it.
    Recorded(crate::onboard::setup_batch::ModuleCreation),
    /// No receipt on an OrbitProvider chain: nothing adopted from the chain.
    NotAdopted,
    /// The receipt can't be read.
    Unreadable(String),
}

/// The decision behind the module step's chain read. Pure. A Safe whose module
/// comes from the Makina factory, with the chain still on it, re-predicts at salt
/// 0 from the chain's source.
pub fn module_read_plan(
    recorded: Option<
        Result<
            (
                crate::onboard::setup_batch::ModuleCreation,
                Option<alloy::primitives::Address>,
            ),
            String,
        >,
    >,
    current: Option<crate::chain::module_factory::ModuleSource>,
) -> ModuleRead {
    use crate::chain::module_factory::ModuleSource;
    match recorded {
        Some(Err(why)) => ModuleRead::Unreadable(why),
        Some(Ok((c, Some(address)))) if matches!(c.source, ModuleSource::OrbitProvider { .. }) => {
            ModuleRead::ReceiptAddress(address)
        }
        Some(Ok((c, _))) if Some(c.source) != current => ModuleRead::Recorded(c),
        None if matches!(current, Some(ModuleSource::OrbitProvider { .. })) => {
            ModuleRead::NotAdopted
        }
        _ => ModuleRead::V018,
    }
}

/// Whether a module receipt records the OrbitProvider source: the only receipts
/// the landing, re-plan and handover-pin checks act on.
pub fn is_orbit_provider_receipt(receipt: &Receipt) -> bool {
    receipt.detail.get(MODULE_SOURCE_KEY).map(String::as_str)
        == Some(crate::chain::module_factory::SOURCE_ORBIT_PROVIDER)
}

/// Where the Safe's module is (or will be) for `salt`, from the chain's
/// current module source: the Safe's `createModuleFree` clones under
/// `keccak256(abi.encode(safe, salt))` with the source's prediction factory as
/// deployer, and the clone target is read from that factory's registry AT
/// PREDICTION TIME, since a pinned implementation keeps predicting the old
/// address the day the registry moves. One producer for the chain check, the
/// runner (the module is created inside the owner's setup batch) and the batch
/// planner.
pub async fn predicted_module(
    provider: &crate::chain::provider::RootProvider,
    safe: alloy::primitives::Address,
    salt: alloy::primitives::B256,
) -> Result<alloy::primitives::Address, String> {
    let target = module_clone_target(provider).await?;
    predicted_module_checked(provider, target, safe, salt).await
}

/// How a Safe with no module yet will create it, and where: the chain's current
/// source and this Safe's salt. The runner records it in the module receipt, and
/// every later read of this Safe's module uses the receipt, not the chain's
/// (possibly since changed) source.
pub async fn planned_module_creation(
    provider: &crate::chain::provider::RootProvider,
    safe: alloy::primitives::Address,
    // This Safe's own module receipt (its module and creation), if any.
    recorded: Option<(
        alloy::primitives::Address,
        crate::onboard::setup_batch::ModuleCreation,
    )>,
) -> Result<
    (
        alloy::primitives::Address,
        crate::onboard::setup_batch::ModuleCreation,
    ),
    String,
> {
    let target = module_clone_target(provider).await?;
    // The Makina factory keeps a fixed salt 0 (a contract at it still refuses the
    // batch). Salt selection is for the OrbitProvider source, where a role-2
    // holder can occupy an address.
    let salt = match target.source {
        crate::chain::module_factory::ModuleSource::MakinaFactory { .. } => {
            crate::onboard::deploy::QUICK_SETUP_MODULE_SALT
        }
        crate::chain::module_factory::ModuleSource::OrbitProvider { .. } => {
            select_module_salt(provider, target, safe, recorded)
                .await?
                .0
        }
    };
    // A run of taken addresses is visible in the log too.
    if let Some(skipped) = skipped_salts(salt)
        && !skipped.is_empty()
    {
        tracing::warn!(
            %safe,
            skipped = %skipped,
            "this wallet's earlier module addresses were already taken; using the next one"
        );
    }
    let module = predicted_module_checked(provider, target, safe, salt).await?;
    Ok((
        module,
        crate::onboard::setup_batch::ModuleCreation {
            source: target.source,
            salt,
        },
    ))
}

/// The clone target is read from the registry at call time, so if Makina repoints
/// `moduleImplementation()` between planning and the Safe running the batch,
/// `createModuleFree` lands elsewhere and `enableModule(planned)` enables an
/// empty address without reverting. Before a batch that creates the module is
/// handed over, the creation is re-predicted from the live implementation, and
/// anything other than the planned address refuses with
/// [`crate::chain::module_factory::MODULE_UPDATED`].
pub async fn module_creation_still_lands(
    provider: &crate::chain::provider::RootProvider,
    creation: &crate::onboard::setup_batch::ModuleCreation,
    safe: alloy::primitives::Address,
    planned: alloy::primitives::Address,
) -> Result<(), String> {
    let target = module_clone_target_for(provider, creation.source).await?;
    crate::chain::module_factory::creation_lands_where_planned(
        predicted_module_from(target, safe, creation.salt),
        planned,
    )
}

/// What the chain shows after the owner batch, for a module this install
/// planned through Orbit's provider. Pure; an unanswered read is "couldn't
/// check", which is not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing {
    /// Nothing to add: still waiting for the batch, or created and enabled
    /// as planned.
    Fine,
    /// The Safe enabled an address that doesn't hold its module.
    NotLanded,
    /// The planned address holds code the Safe hasn't enabled: the batch
    /// can't run there; prepare setup again (next salt).
    Occupied,
    /// A fact couldn't be read or the receipt couldn't be read.
    CouldNotCheck(String),
}

/// `code`: whether the planned address has code; `enabled`: whether the Safe
/// has it enabled; `genuine`: isOrbitModule + safe(), read only when there is code.
pub fn module_landing_problem(
    code: bool,
    enabled: Result<bool, String>,
    genuine: Option<Result<bool, String>>,
) -> Landing {
    let enabled = match enabled {
        Ok(enabled) => enabled,
        Err(why) => return Landing::CouldNotCheck(why),
    };
    if !code {
        return if enabled {
            Landing::NotLanded
        } else {
            Landing::Fine
        };
    }
    match (genuine, enabled) {
        (Some(Err(why)), _) => Landing::CouldNotCheck(why),
        (None, _) => Landing::CouldNotCheck("the module wasn't checked".into()),
        (Some(Ok(true)), true) => Landing::Fine,
        (Some(Ok(false)), true) => Landing::NotLanded,
        (Some(Ok(_)), false) => Landing::Occupied,
    }
}

/// The owner-facing answer when the setup approval enabled an address that
/// doesn't hold this wallet's module.
pub const MODULE_NOT_LANDED: &str = "Setup isn't finished: your setup approval turned on a module address that doesn't hold your wallet's module (Makina updated its module in between). Your wallet's approval keys need to remove that module (disableModule) in the Safe app, then prepare setup again.";

/// The planned address holds code the Safe hasn't switched on (a role-2
/// holder's module, or one the Safe's own replaced batch created): the
/// owners' approval can't run there. It names no culprit.
pub const MODULE_OCCUPIED: &str = "Setup isn't finished: this wallet's planned module address already holds a contract that isn't switched on for this wallet; Orbit will use the next address. Prepare setup again.";

/// The module step's answer when its facts couldn't be read.
pub const MODULE_UNCHECKED: &str = "Orbit couldn't check your wallet's module just now, so setup isn't marked finished. Try again in a moment.";

/// May this Safe's planned module (an OrbitProvider receipt created by the owner
/// batch) be planned again from the current implementation and salts? Only when
/// the batch never executed. Orbit's batch creates and enables in ONE
/// transaction, so the Safe having the planned address enabled is what
/// "executed" leaves behind:
/// * not enabled, no code: never executed (Makina updated its module);
/// * not enabled, code there: never executed, and someone else occupied the
///   planned address (a role-2 holder can); the next salt is used;
/// * enabled, no code: the MODULE_NOT_LANDED case; refused until the owners
///   disable it, then the first case applies;
/// * enabled, code there: the module step ran; never re-planned.
///
/// A receipt not created by the owner batch, or any fact that couldn't be
/// read, refuses (fail closed).
pub fn replan_decision(
    receipt_in_owner_batch: bool,
    old_code_empty: Result<bool, String>,
    old_enabled: Result<bool, String>,
) -> Result<(), String> {
    if !receipt_in_owner_batch {
        return Err(
            "this wallet's module step has already run, so its module can't be planned again"
                .into(),
        );
    }
    let empty = old_code_empty.map_err(|why| format!("{MODULE_REPLAN_UNREAD} ({why})"))?;
    let enabled = old_enabled.map_err(|why| format!("{MODULE_REPLAN_UNREAD} ({why})"))?;
    match (enabled, empty) {
        (false, _) => Ok(()),
        (true, true) => Err(MODULE_NOT_LANDED.into()),
        (true, false) => {
            Err("this wallet's module is already set up, so it can't be planned again".into())
        }
    }
}

/// The re-plan's fail-closed answer when a fact couldn't be read.
pub const MODULE_REPLAN_UNREAD: &str = "Orbit couldn't check this wallet's planned module just now, so setup wasn't prepared again; try again in a moment";

/// The receipt `detail` key recording the addresses planned before (old → new; the
/// new one is the receipt's `actual`): every earlier planned address,
/// comma-separated, oldest first, since an old reviewed batch may still run and
/// each stays watched.
pub const MODULE_REPLANNED_FROM_KEY: &str = "module_replanned_from";

/// The re-plan's refusal outside the acting Orbit.
pub const MODULE_REPLAN_NOT_ACTING: &str = "Another Orbit is running for this wallet, so this one can't prepare its setup again; ask the running Orbit to prepare setup again";

/// The re-plan wrote the new module, but the settings didn't reload with it.
pub const MODULE_REPLAN_NOT_LOADED: &str = "Orbit planned this wallet's module again but couldn't load the updated settings, so nothing was prepared; try again in a moment";

/// The receipt `detail` key marking a re-plan whose config rewrite hasn't
/// finished: the receipt (written first) already names the new module, and the
/// config may still name this OLD address. The next acting load finishes the
/// rewrite and clears it.
pub const MODULE_REPLAN_PENDING_KEY: &str = "replan_pending";

/// The re-plan keys a module receipt carries (the pending marker and the
/// history), to keep when the receipt is written again.
pub fn replan_keys(receipt: &Receipt) -> std::collections::BTreeMap<String, String> {
    [MODULE_REPLAN_PENDING_KEY, MODULE_REPLANNED_FROM_KEY]
        .into_iter()
        .filter_map(|k| receipt.detail.get(k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

/// [`replan_keys`] only when `receipt` is `safe`'s own (its [`MODULE_SAFE_KEY`]; a
/// receipt without the key is not trusted to be).
pub fn carried_replan_keys(
    receipt: &Receipt,
    safe: alloy::primitives::Address,
) -> std::collections::BTreeMap<String, String> {
    if module_receipt_safe(receipt, None) == Some(safe) {
        replan_keys(receipt)
    } else {
        Default::default()
    }
}

/// The addresses this receipt's module was re-planned from (empty when never
/// re-planned). A garbled entry is an error (fail closed).
pub fn replanned_from(receipt: &Receipt) -> Result<Vec<alloy::primitives::Address>, String> {
    match receipt.detail.get(MODULE_REPLANNED_FROM_KEY) {
        None => Ok(Vec::new()),
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(|a| {
                a.parse()
                    .map_err(|_| format!("the module record names an unreadable old address `{a}`"))
            })
            .collect(),
    }
}

/// The history to record when re-planning away from `old`: the receipt's earlier
/// addresses plus `old`.
pub fn replanned_history(
    receipt: &Receipt,
    old: alloy::primitives::Address,
) -> Result<String, String> {
    let mut list = replanned_from(receipt)?;
    if !list.contains(&old) {
        list.push(old);
    }
    Ok(list
        .iter()
        .map(|a| format!("{a:?}"))
        .collect::<Vec<_>>()
        .join(","))
}

/// What the old planned addresses say. A batch built for one of them that still
/// ran enabled it: NOT done, with the disableModule fix. An unanswered read is
/// "couldn't check". `None`: none is enabled.
pub fn replanned_landing(enabled: &[Result<bool, String>]) -> Option<Landing> {
    if enabled.iter().any(|e| matches!(e, Ok(true))) {
        return Some(Landing::NotLanded);
    }
    enabled
        .iter()
        .find_map(|e| e.as_ref().err())
        .map(|why| Landing::CouldNotCheck(why.clone()))
}

/// Read whether the Safe has any of `old` enabled.
pub async fn replanned_enabled(
    provider: &crate::chain::provider::RootProvider,
    safe: alloy::primitives::Address,
    old: &[alloy::primitives::Address],
) -> Vec<Result<bool, String>> {
    let mut out = Vec::with_capacity(old.len());
    for module in old {
        out.push(
            crate::chain::module::ISafe::new(safe, provider)
                .isModuleEnabled(*module)
                .call()
                .await
                .map_err(|e| e.to_string()),
        );
    }
    out
}

/// The salt this Safe's module will be at, tried from 0: no code, use it; code that
/// this Safe's own module receipt names (exactly that address, source and salt) AND
/// that reads as genuine (isOrbitModule and safe()), reuse it; any other code, try
/// the next; all occupied, or a read that doesn't answer, refuse.
/// A module is never adopted on chain reads alone, nor on the receipt alone: the
/// receipt says only what Orbit planned, and a role-2 holder can occupy a planned
/// address. Free modules cost nothing, so taking the next salt is always safe.
/// `true` when the recorded module is reused.
pub async fn select_module_salt(
    provider: &crate::chain::provider::RootProvider,
    target: CloneTarget,
    safe: alloy::primitives::Address,
    recorded: Option<(
        alloy::primitives::Address,
        crate::onboard::setup_batch::ModuleCreation,
    )>,
) -> Result<(alloy::primitives::B256, bool), String> {
    select_module_salt_at(
        provider,
        target,
        safe,
        recorded,
        alloy::eips::BlockId::latest(),
    )
    .await
}

/// [`select_module_salt`] with every read at `at`. The genuineness reads of a
/// named module are made at the latest block.
pub async fn select_module_salt_at(
    provider: &crate::chain::provider::RootProvider,
    target: CloneTarget,
    safe: alloy::primitives::Address,
    recorded: Option<(
        alloy::primitives::Address,
        crate::onboard::setup_batch::ModuleCreation,
    )>,
    at: alloy::eips::BlockId,
) -> Result<(alloy::primitives::B256, bool), String> {
    use crate::chain::module_factory::{MODULE_SALT_TRIES, choose_module_salt, module_salt};
    use alloy::providers::Provider as _;
    let mut slots = Vec::new();
    for n in 0..MODULE_SALT_TRIES {
        let salt = module_salt(n);
        let module = predicted_module_from(target, safe, salt);
        let named = recorded_names(recorded, module, target.source, salt);
        let slot = match provider.get_code_at(module).block_id(at).await {
            Err(e) => Err(format!("could not read code at {module}: {e}")),
            Ok(code) if code.is_empty() => salt_slot(true, named, None),
            Ok(_) if !named => salt_slot(false, false, None),
            Ok(_) => salt_slot(
                false,
                true,
                Some(module_created_by_this_safe(provider, module, safe, &target.source).await),
            ),
        };
        slots.push(slot);
        match choose_module_salt(&slots) {
            Ok((n, reused)) => return Ok((module_salt(n), reused)),
            Err(Some(why)) => return Err(why),
            Err(None) => continue,
        }
    }
    Err("no module salt could be chosen".into())
}

/// Whether `module` was created by THIS Safe's own setup batch. Genuineness
/// (isOrbitModule and safe()) is necessary but not enough: a role-2 holder calling
/// 0xDB29.createModule directly can name the provider and this Safe, and passes
/// both. What it cannot do is enable the module on the Safe: only the owners can,
/// and Orbit's batch creates and enables in one atomic transaction. So: genuine
/// AND enabled. An unanswered read is unknown (`Err`).
pub async fn module_created_by_this_safe(
    provider: &crate::chain::provider::RootProvider,
    module: alloy::primitives::Address,
    safe: alloy::primitives::Address,
    source: &crate::chain::module_factory::ModuleSource,
) -> Result<bool, String> {
    if !crate::chain::module_factory::module_is_genuine(provider, module, safe, source).await? {
        return Ok(false);
    }
    crate::chain::module::ISafe::new(safe, provider)
        .isModuleEnabled(module)
        .call()
        .await
        .map_err(|e| format!("could not read whether the wallet has {module} enabled: {e}"))
}

/// Whether this Safe's module receipt names exactly `module`, `source` and
/// `salt`.
pub fn recorded_names(
    recorded: Option<(
        alloy::primitives::Address,
        crate::onboard::setup_batch::ModuleCreation,
    )>,
    module: alloy::primitives::Address,
    source: crate::chain::module_factory::ModuleSource,
    salt: alloy::primitives::B256,
) -> bool {
    recorded.is_some_and(|(address, creation)| {
        address == module
            && creation == crate::onboard::setup_batch::ModuleCreation { source, salt }
    })
}

/// One candidate slot. Code is this Safe's module only when its receipt names
/// it (`named`) AND it was created by this Safe's batch
/// ([`module_created_by_this_safe`]); an unanswered read stops the search.
/// Pure.
pub fn salt_slot(
    code_empty: bool,
    named: bool,
    genuine: Option<Result<bool, String>>,
) -> Result<crate::chain::module_factory::SaltSlot, String> {
    use crate::chain::module_factory::SaltSlot;
    if code_empty {
        return Ok(SaltSlot::Empty);
    }
    match (named, genuine) {
        (true, Some(Ok(true))) => Ok(SaltSlot::ThisSafes),
        (true, Some(Err(why))) => Err(why),
        _ => Ok(SaltSlot::Occupied),
    }
}

/// [`predicted_module`] for a given source (a Safe's recorded one).
pub async fn predicted_module_with(
    provider: &crate::chain::provider::RootProvider,
    source: crate::chain::module_factory::ModuleSource,
    safe: alloy::primitives::Address,
    salt: alloy::primitives::B256,
) -> Result<alloy::primitives::Address, String> {
    let target = module_clone_target_for(provider, source).await?;
    predicted_module_checked(provider, target, safe, salt).await
}

/// The prediction, cross-checked against `provider.predict(safe, salt)` when
/// the source is an OrbitProvider: a disagreement (or an unanswered
/// `predict`) refuses rather than picks one.
async fn predicted_module_checked(
    provider: &crate::chain::provider::RootProvider,
    target: CloneTarget,
    safe: alloy::primitives::Address,
    salt: alloy::primitives::B256,
) -> Result<alloy::primitives::Address, String> {
    predicted_module_checked_at(provider, target, safe, salt, alloy::eips::BlockId::latest()).await
}

/// [`predicted_module_checked`] at a given block.
pub async fn predicted_module_checked_at(
    provider: &crate::chain::provider::RootProvider,
    target: CloneTarget,
    safe: alloy::primitives::Address,
    salt: alloy::primitives::B256,
    at: alloy::eips::BlockId,
) -> Result<alloy::primitives::Address, String> {
    let ours = predicted_module_from(target, safe, salt);
    if let Some(orbit_provider) = target.source.expected_provider() {
        let theirs = crate::chain::module_factory::IOrbitProvider::new(orbit_provider, provider)
            .predict(safe, salt)
            .block(at)
            .call()
            .await
            .map_err(|e| format!("could not read the module provider's predict(): {e}"))?;
        if theirs != ours {
            return Err(format!(
                "the module provider predicts {theirs} for this Safe, but Orbit predicts {ours}; \
                 nothing is created while the two disagree"
            ));
        }
    }
    Ok(ours)
}

/// What a module prediction is read from: the source (which names the
/// CREATE2 deployer) and its registry's current clone target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloneTarget {
    pub source: crate::chain::module_factory::ModuleSource,
    pub implementation: alloy::primitives::Address,
}

/// The chain's current source and the clone target [`predicted_module`] predicts
/// from, read live and independent of the Safe, so one call can ask for them
/// alongside the Safe's own prediction. Never kept past the call.
pub async fn module_clone_target(
    provider: &crate::chain::provider::RootProvider,
) -> Result<CloneTarget, String> {
    let chain_id = crate::chain::read_cache::chain_id(&provider)
        .await
        .map_err(|e| format!("could not read the chain id: {e}"))?;
    let source =
        crate::chain::module_factory::module_source_for_chain(chain_id).ok_or_else(|| {
            format!(
                "no module factory has been measured on chain {chain_id}, so where a module \
                 would be cannot be predicted — this is 'not asked', not 'not there'"
            )
        })?;
    module_clone_target_for(provider, source).await
}

/// [`module_clone_target`] for a given source.
pub async fn module_clone_target_for(
    provider: &crate::chain::provider::RootProvider,
    source: crate::chain::module_factory::ModuleSource,
) -> Result<CloneTarget, String> {
    module_clone_target_at(provider, source, alloy::eips::BlockId::latest()).await
}

/// [`module_clone_target_for`] at a given block.
pub async fn module_clone_target_at(
    provider: &crate::chain::provider::RootProvider,
    source: crate::chain::module_factory::ModuleSource,
    at: alloy::eips::BlockId,
) -> Result<CloneTarget, String> {
    let factory = source.prediction_factory();
    let registry = crate::chain::module_factory::IModuleFactory::new(factory, provider)
        .registry()
        .block(at)
        .call()
        .await
        .map_err(|e| format!("could not read factory.registry(): {e}"))?;
    let implementation =
        crate::chain::module_factory::IModuleImplementationRegistry::new(registry, provider)
            .moduleImplementation()
            .block(at)
            .call()
            .await
            .map_err(|e| format!("could not read registry.moduleImplementation(): {e}"))?;
    Ok(CloneTarget {
        source,
        implementation,
    })
}

/// [`predicted_module`] from an already-read [`module_clone_target`]. Pure:
/// it does not cross-check an OrbitProvider's own `predict`.
pub fn predicted_module_from(
    target: CloneTarget,
    safe: alloy::primitives::Address,
    salt: alloy::primitives::B256,
) -> alloy::primitives::Address {
    crate::chain::module_factory::predict_module_for(
        &target.source,
        target.implementation,
        safe,
        salt,
    )
}

/// The module step's receipt. The module is created by the owner's setup
/// approval, in the same batch as everything else, so this step sends nothing: it
/// records where the module will be as a skip with its reason, which
/// [`step_verdict`] honours before the chain.
pub const MODULE_IN_OWNER_BATCH: &str =
    "Created by your setup approval, together with the rest of setup.";
/// The module stage's reason on the rail, in the owner's words. The receipt keeps
/// [`MODULE_IN_OWNER_BATCH`] byte for byte.
pub const MODULE_IN_YOUR_APPROVAL: &str = "It's created in the setup you approve.";
pub fn module_in_owner_batch_receipt(
    chain: &str,
    module: alloy::primitives::Address,
    safe_deploy_block: Option<u64>,
) -> Receipt {
    module_in_owner_batch_receipt_inner(chain, module, safe_deploy_block, None)
}

/// [`module_in_owner_batch_receipt`] recording how the module is created (its
/// source and salt), which every later read of this Safe's module uses rather
/// than the chain's current source.
pub fn module_in_owner_batch_receipt_for(
    chain: &str,
    module: alloy::primitives::Address,
    safe_deploy_block: Option<u64>,
    creation: &crate::onboard::setup_batch::ModuleCreation,
) -> Receipt {
    module_in_owner_batch_receipt_inner(chain, module, safe_deploy_block, Some(creation))
}

fn module_in_owner_batch_receipt_inner(
    chain: &str,
    module: alloy::primitives::Address,
    safe_deploy_block: Option<u64>,
    creation: Option<&crate::onboard::setup_batch::ModuleCreation>,
) -> Receipt {
    let mut detail = std::collections::BTreeMap::from([
        (
            SKIPPED_DETAIL_KEY.to_string(),
            MODULE_IN_OWNER_BATCH.to_string(),
        ),
        (IN_OWNER_BATCH_KEY.to_string(), "true".to_string()),
    ]);
    if let Some(creation) = creation {
        detail.extend(module_creation_detail(creation));
    }
    // The module is created after the Safe, so the Safe's block is a safe
    // floor for the event scan.
    if let Some(block) = safe_deploy_block {
        detail.insert("deploy_block".to_string(), block.to_string());
    }
    Receipt {
        state: QuickSetupState::ModuleDeployed,
        chain: chain.to_string(),
        predicted: Some(module),
        actual: Some(module),
        detail,
        expected_owners: None,
        inputs: None,
    }
}

/// The module receipt's `detail` key for its source
/// ([`crate::chain::module_factory::SOURCE_MAKINA`] or `SOURCE_ORBIT_PROVIDER`).
pub const MODULE_SOURCE_KEY: &str = "module_source";
/// The source's call target (the factory, or the provider).
pub const MODULE_SOURCE_ADDRESS_KEY: &str = "module_source_address";
/// The salt the module is created with, before the per-Safe namespacing.
pub const MODULE_SALT_KEY: &str = "module_salt";

/// The receipt `detail` entries that record `creation`.
pub fn module_creation_detail(
    creation: &crate::onboard::setup_batch::ModuleCreation,
) -> Vec<(String, String)> {
    let mut out = vec![
        (
            MODULE_SOURCE_KEY.to_string(),
            creation.source.kind().to_string(),
        ),
        (
            MODULE_SOURCE_ADDRESS_KEY.to_string(),
            format!("{:?}", creation.source.call_target()),
        ),
        (MODULE_SALT_KEY.to_string(), format!("{:?}", creation.salt)),
    ];
    // The salts passed over because their address was already taken, so a run of
    // squats is visible in the record.
    if let Some(skipped) = skipped_salts(creation.salt)
        && !skipped.is_empty()
    {
        out.push((MODULE_SALTS_SKIPPED_KEY.to_string(), skipped));
    }
    out
}

/// The receipt `detail` key naming the Safe whose module this is. The store holds
/// one module receipt per NETWORK, so a second wallet on the same network must
/// never be judged by, or inherit from, the first one's receipt.
pub const MODULE_SAFE_KEY: &str = "module_safe";

/// The refusal when a second wallet on a network would need its module planned
/// while the network's module record is another wallet's (one record per network).
pub const MODULE_ONE_WALLET_PER_NETWORK: &str = "Orbit can set up only one wallet per network with Orbit's module provider in this version; this wallet's module isn't set up yet";

/// The Safe a module receipt belongs to: its [`MODULE_SAFE_KEY`], or, for a receipt
/// written before the key existed, the install's Safe receipt (`fallback`, `None`
/// to trust the key only).
pub fn module_receipt_safe(
    receipt: &Receipt,
    fallback: Option<&Receipt>,
) -> Option<alloy::primitives::Address> {
    match receipt.detail.get(MODULE_SAFE_KEY) {
        Some(v) => v.parse().ok(),
        None => fallback.and_then(|r| r.actual),
    }
}

/// The receipt `detail` key listing the salt numbers skipped as taken before this
/// module's salt (e.g. "0,1").
pub const MODULE_SALTS_SKIPPED_KEY: &str = "module_salts_skipped";

/// Salt selection takes the first free salt from 0, so every salt before
/// the chosen one was taken. `None` for a salt outside the tried range.
fn skipped_salts(salt: alloy::primitives::B256) -> Option<String> {
    use crate::chain::module_factory::{MODULE_SALT_TRIES, module_salt};
    let n = (0..MODULE_SALT_TRIES).find(|n| module_salt(*n) == salt)?;
    Some((0..n).map(|k| k.to_string()).collect::<Vec<_>>().join(","))
}

/// How a module receipt says its module is created. A receipt with none of the
/// keys is the Makina factory with salt 0. A receipt that names something this
/// build cannot read is an error, never a guess.
pub fn recorded_module_creation(
    receipt: &Receipt,
    chain_id: u64,
) -> Result<crate::onboard::setup_batch::ModuleCreation, String> {
    use crate::chain::module_factory::{
        KNOWN_MODULE_FACTORIES, MAKINA_FACTORY_V2, ModuleSource, SOURCE_MAKINA,
        SOURCE_ORBIT_PROVIDER,
    };
    let salt = match receipt.detail.get(MODULE_SALT_KEY) {
        None => crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
        Some(s) => s
            .parse()
            .map_err(|_| format!("the module receipt's salt `{s}` can't be read"))?,
    };
    let address = || -> Result<alloy::primitives::Address, String> {
        let raw = receipt
            .detail
            .get(MODULE_SOURCE_ADDRESS_KEY)
            .ok_or("the module receipt names a source but not its address")?;
        raw.parse()
            .map_err(|_| format!("the module receipt's source address `{raw}` can't be read"))
    };
    let source = match receipt.detail.get(MODULE_SOURCE_KEY).map(String::as_str) {
        None => ModuleSource::makina_for_chain(chain_id)
            .ok_or_else(|| format!("no module factory has been measured on chain {chain_id}"))?,
        Some(SOURCE_MAKINA) => {
            let factory = address()?;
            if !KNOWN_MODULE_FACTORIES.contains(&factory) {
                return Err(format!(
                    "the module receipt names {factory:?}, which is not a known module factory"
                ));
            }
            ModuleSource::MakinaFactory { factory }
        }
        Some(SOURCE_ORBIT_PROVIDER) => {
            // Only the provider recorded for this chain, or the one this Orbit runs
            // with (a dev-mode fork override). Anything else fails closed, as an
            // unknown factory does.
            let provider = address()?;
            let running = matches!(
                crate::chain::module_factory::module_source_for_chain(chain_id),
                Some(ModuleSource::OrbitProvider { provider: p, .. }) if p == provider
            );
            if crate::chain::module_factory::orbit_provider_for_chain(chain_id) != Some(provider)
                && !running
            {
                return Err(format!(
                    "the module receipt names {provider:?}, which is not Orbit's module provider \
                     on this network"
                ));
            }
            ModuleSource::OrbitProvider {
                provider,
                factory: MAKINA_FACTORY_V2,
            }
        }
        Some(other) => {
            return Err(format!(
                "the module receipt names a source this version doesn't know (`{other}`)"
            ));
        }
    };
    Ok(crate::onboard::setup_batch::ModuleCreation { source, salt })
}

/// Whether this install recorded creating `module` on `chain` for exactly
/// `safe`: its module receipt names that module, names that Safe by its own
/// [`MODULE_SAFE_KEY`] (no fallback), and its creation can be read. A local
/// fact only; anything absent or unreadable answers `false`.
pub fn module_recorded_for_safe(
    state_dir: &std::path::Path,
    chain: &str,
    safe: alloy::primitives::Address,
    module: alloy::primitives::Address,
) -> bool {
    if module.is_zero() || safe.is_zero() {
        return false;
    }
    let Some(receipt) = Store::new(state_dir.join("quick-setup"))
        .get(chain, QuickSetupState::ModuleDeployed)
        .ok()
        .flatten()
        .filter(|r| r.actual == Some(module))
    else {
        return false;
    };
    module_receipt_safe(&receipt, None) == Some(safe)
        && crate::chain::chain_id_for(chain)
            .is_some_and(|id| recorded_module_creation(&receipt, id).is_ok())
}

/// The recorded creation of `module` on `chain`, when this install's module
/// receipt names that module. `None` when there is no such receipt.
pub fn recorded_module_creation_for(
    state_dir: &std::path::Path,
    chain: &str,
    module: alloy::primitives::Address,
) -> Option<Result<crate::onboard::setup_batch::ModuleCreation, String>> {
    let receipt = Store::new(state_dir.join("quick-setup"))
        .get(chain, QuickSetupState::ModuleDeployed)
        .ok()
        .flatten()
        .filter(|r| r.actual == Some(module))?;
    let chain_id = crate::chain::chain_id_for(chain)?;
    Some(recorded_module_creation(&receipt, chain_id))
}

/// The `detail` key [`module_in_owner_batch_receipt`] marks with "true".
pub const IN_OWNER_BATCH_KEY: &str = "in_owner_batch";

/// Is `module` recorded, on `chain`, as created by the owner's setup
/// batch ([`module_in_owner_batch_receipt`])? A local fact only: it says
/// where the module comes from, never whether the batch ran. An absent or
/// unreadable receipt, or one for another address, answers `false`, so
/// every caller keeps its ordinary (loud) failure.
pub fn module_in_owner_batch(
    state_dir: &std::path::Path,
    chain: &str,
    module: alloy::primitives::Address,
) -> bool {
    Store::new(state_dir.join("quick-setup"))
        .get(chain, QuickSetupState::ModuleDeployed)
        .ok()
        .flatten()
        .is_some_and(|r| {
            r.detail.get(IN_OWNER_BATCH_KEY).map(String::as_str) == Some("true")
                && r.actual == Some(module)
        })
}

/// Whether `operator` is the module's operator now, for
/// the setup status. A module still in the owner's setup batch (recorded as
/// created by it, not enabled on the Safe, no code) has no operator yet:
/// `false`, as the review's `operator_active_at` answers for the review. Any other
/// failed read keeps its error, so the status still says it couldn't check.
pub async fn operator_now_or_not_yet<P>(
    provider: &P,
    state_dir: &std::path::Path,
    chain: &str,
    safe: alloy::primitives::Address,
    module: alloy::primitives::Address,
    operator: alloy::primitives::Address,
) -> Result<bool, alloy::contract::Error>
where
    P: alloy::providers::Provider<alloy::network::Ethereum>,
{
    let contract = crate::chain::module::IMakinaXModule::new(module, provider);
    match contract.isOperator(operator).call().await {
        Ok(active) => Ok(active),
        Err(e) => {
            if module_pending_in_owner_batch(provider, state_dir, chain, safe, module, None).await {
                Ok(false)
            } else {
                Err(e)
            }
        }
    }
}

/// The module is still waiting for the owner's setup batch. All of:
/// it is recorded as created by that batch ([`module_in_owner_batch`]); the
/// Safe reads, successfully, that the module is NOT enabled (before the batch
/// runs it is not; after it runs it is, whether or not code appeared there);
/// and a code read that succeeded finds no code. Both reads at `block`
/// (`None` = latest). Only then may a read that needs the module answer
/// "not yet" instead of failing. A failed read, a module recorded any other
/// way, an enabled module with no code (a wrong address: a real fault), or a
/// module with code all answer `false`.
pub async fn module_pending_in_owner_batch<P>(
    provider: &P,
    state_dir: &std::path::Path,
    chain: &str,
    safe: alloy::primitives::Address,
    module: alloy::primitives::Address,
    block: Option<u64>,
) -> bool
where
    P: alloy::providers::Provider<alloy::network::Ethereum>,
{
    if !module_in_owner_batch(state_dir, chain, module) {
        return false;
    }
    let safe_contract = crate::chain::module::ISafe::new(safe, provider);
    let enabled = safe_contract.isModuleEnabled(module);
    let enabled = match block {
        Some(b) => enabled.block(b.into()),
        None => enabled,
    };
    if !matches!(enabled.call().await, Ok(false)) {
        return false;
    }
    let code = provider.get_code_at(module);
    let code = match block {
        Some(b) => code.block_id(b.into()),
        None => code,
    };
    matches!(code.await, Ok(c) if c.is_empty())
}

/// The typed code a read answers while the module waits for the owner's setup
/// batch.
pub const MODULE_PENDING_CODE: &str = "module_pending_in_owner_batch";

/// The furthest state this run may legally be considered to have reached.
/// Walks the order and stops at the first step that is not `Done`; it does not
/// skip a failed step to reach a later one that looks complete. Returns the
/// reached state and, when it stopped early, why.
pub fn reached(verdicts: &[(QuickSetupState, StepVerdict)]) -> (QuickSetupState, Option<String>) {
    let mut reached = QuickSetupState::CollectInputs;
    for state in QuickSetupState::ORDER {
        let Some((_, v)) = verdicts.iter().find(|(s, _)| *s == state) else {
            return (
                reached,
                Some(format!("{} was never evaluated", state.label())),
            );
        };
        if v.may_advance() {
            reached = state;
            continue;
        }
        let why = match v {
            StepVerdict::NotDone(w) => format!("{} is not done: {w}", state.label()),
            StepVerdict::Unknown { why: w, .. } => format!("{} is unknown: {w}", state.label()),
            // The instruction verbatim: it is what a reader acts on, and
            // re-summarising it would be a second wording of one action.
            StepVerdict::Waiting { on, .. } => {
                format!("{} is waiting on somebody: {on}", state.label())
            }
            StepVerdict::Contradicted {
                receipt_says,
                chain_says,
            } => format!(
                "{} REFUSES to advance — the receipt and the chain disagree. \
                 Receipt: {receipt_says}. Chain: {chain_says}. Resolve this by hand; \
                 Orbit will not guess which is right, because one guess redeploys \
                 over a live Safe and the other builds on one that is not there.",
                state.label()
            ),
            // Both advance, so both were consumed by the `may_advance` branch above.
            // Named together rather than with a wildcard, which would swallow the
            // next verdict added.
            StepVerdict::Done | StepVerdict::Skipped { .. } => {
                unreachable!("advancing verdicts are handled above")
            }
        };
        return (reached, Some(why));
    }
    (reached, None)
}

/// A receipt store keyed by `(chain, state)`, on disk under the state dir.
/// [`Store::get`] derives the path from the key it was asked for and re-checks the
/// loaded receipt against it; [`step_verdict`] also refuses a receipt for another
/// `(state, chain)`.
pub struct Store {
    root: std::path::PathBuf,
}

impl Store {
    pub fn state_dir(&self) -> &std::path::Path {
        self.root.parent().unwrap_or(&self.root)
    }
    /// `<state_dir>/quick-setup/<chain>/<state>.json`.
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The default location, beside the rest of Orbit's state.
    pub fn at_state_dir() -> Self {
        Self::new(crate::settings::state_dir().join("quick-setup"))
    }

    /// Chain names come from config keys; keep the path component tame the way
    /// the credential store and package registry do.
    fn tame(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    fn path(&self, chain: &str, state: QuickSetupState) -> std::path::PathBuf {
        self.root
            .join(Self::tame(chain))
            .join(format!("{}.json", state.label()))
    }

    /// Load the receipt for exactly this `(chain, state)`. A file that exists but
    /// records a different `(chain, state)` is an error, never `Ok(None)`: "no
    /// receipt" and "a receipt that is not for this step" send an operator to
    /// opposite places. A hand-edit, restored backup or copied state dir can produce
    /// it.
    /// Where a receipt lives on disk, derived the same way `get`/`put` derive it, so
    /// a surface can name the file rather than the store root.
    pub fn path_for(&self, chain: &str, state: QuickSetupState) -> std::path::PathBuf {
        self.path(chain, state)
    }

    /// Where a run records that it is currently on a step; see
    /// [`crate::onboard::progress`]. Not a receipt and never read by the store; it
    /// lives here so the directory is derived once. The `_` prefix keeps it out of
    /// the state namespace (`the_run_marker_cannot_collide_with_any_state_receipt`
    /// asserts it).
    pub fn running_path(&self, chain: &str) -> std::path::PathBuf {
        self.root.join(Self::tame(chain)).join("_running.json")
    }

    /// Where the last `run_quick_setup` invocation writes its lines and stop
    /// reason — see [`crate::onboard::last_run`]. Same `_` prefix as the run
    /// marker, so it cannot collide with a receipt label.
    pub fn last_run_path(&self, chain: &str) -> std::path::PathBuf {
        self.root
            .join(Self::tame(chain))
            .join(crate::onboard::last_run::FILE_NAME)
    }

    /// The full final result of the last `run_quick_setup`: the corridor block and
    /// owner batch `_last_run.json` does not hold. Same `_` prefix, so it cannot
    /// collide with a receipt label.
    pub fn last_result_path(&self, chain: &str) -> std::path::PathBuf {
        self.root.join(Self::tame(chain)).join("_last_result.json")
    }

    /// The typed outcome of the last broadcast attempt for this chain.
    pub fn last_broadcast_path(&self, chain: &str) -> std::path::PathBuf {
        self.root
            .join(Self::tame(chain))
            .join(crate::onboard::last_run::BROADCAST_FILE_NAME)
    }

    /// Upgraded installs: every Safe this install's setup created, on any
    /// network (each network's Safe-deployed receipt). An unreadable receipt
    /// is an error, never "none": it decides which address a new network's
    /// Safe gets.
    pub fn safes_created(&self) -> Result<Vec<alloy::primitives::Address>, String> {
        let mut safes: Vec<alloy::primitives::Address> = self
            .safes_created_on_chains()?
            .into_iter()
            .map(|(_, safe)| safe)
            .collect();
        safes.sort();
        safes.dedup();
        Ok(safes)
    }

    /// Every Safe this install's setup created, with the chain id of the network it
    /// was created on. A fresh install has one address on every network, so
    /// "created" is a fact about a (chain id, address) pair. A receipt whose network
    /// doesn't resolve to a chain id carries `None`: the caller treats it as
    /// matching any network (fail closed).
    pub fn safes_created_on_chains(
        &self,
    ) -> Result<Vec<(Option<u64>, alloy::primitives::Address)>, String> {
        const UNREADABLE: &str = "Orbit couldn't read which Safes this setup already created.";
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(UNREADABLE.into()),
        };
        let mut safes = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| UNREADABLE.to_string())?;
            if !entry.path().is_dir() {
                continue;
            }
            let path = entry
                .path()
                .join(format!("{}.json", QuickSetupState::SafeDeployed.label()));
            let raw = match std::fs::read_to_string(&path) {
                Ok(raw) => raw,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(UNREADABLE.into()),
            };
            let receipt: Receipt =
                serde_json::from_str(&raw).map_err(|_| UNREADABLE.to_string())?;
            if receipt.state != QuickSetupState::SafeDeployed {
                return Err(UNREADABLE.into());
            }
            if let Some(safe) = receipt.actual.filter(|a| !a.is_zero()) {
                safes.push((crate::chain::chain_id_for(&receipt.chain), safe));
            }
        }
        safes.sort();
        safes.dedup();
        Ok(safes)
    }

    /// Whether this installation's own setup made `safe`, or its module, on `chain`'s network. Only a
    /// record that names this Safe says so. One that can't be read is an error, never "no".
    pub fn set_up_here(
        &self,
        chain: &str,
        safe: alloy::primitives::Address,
    ) -> Result<bool, String> {
        let network = crate::chain::chain_id_for(chain);
        let created = self
            .safes_created_on_chains()?
            .into_iter()
            .any(|(id, s)| s == safe && id.is_some() && id == network);
        Ok(created || self.module_record(chain, |s| s == Some(safe))?)
    }

    /// Whether a setup record names a module for `safe` on `chain`'s network. A record that can't be
    /// read is an error, never "none"; one that doesn't say whose module it is counts as this Safe's.
    pub fn module_recorded_for(
        &self,
        chain: &str,
        safe: alloy::primitives::Address,
    ) -> Result<bool, String> {
        self.module_record(chain, |s| s.is_none_or(|s| s == safe))
    }

    /// Whether a module recorded on `chain`'s network belongs to a Safe that `whose` accepts; it gets
    /// `None` for a record that names none.
    fn module_record(
        &self,
        chain: &str,
        whose: impl Fn(Option<alloy::primitives::Address>) -> bool,
    ) -> Result<bool, String> {
        const UNREADABLE: &str = "Orbit couldn't read which modules its setup recorded.";
        let read = |dir: &std::path::Path, state: QuickSetupState| match std::fs::read_to_string(
            dir.join(format!("{}.json", state.label())),
        ) {
            Ok(raw) => serde_json::from_str::<Receipt>(&raw)
                .ok()
                .filter(|r| r.state == state)
                .map(Some)
                .ok_or_else(|| UNREADABLE.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(UNREADABLE.to_string()),
        };
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(UNREADABLE.into()),
        };
        let network = crate::chain::chain_id_for(chain);
        for entry in entries {
            let dir = entry.map_err(|_| UNREADABLE.to_string())?.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(module) = read(&dir, QuickSetupState::ModuleDeployed)? else {
                continue;
            };
            let recorded_on = crate::chain::chain_id_for(&module.chain);
            if recorded_on.is_some() && network.is_some() && recorded_on != network {
                continue;
            }
            if !module
                .actual
                .or(module.predicted)
                .is_some_and(|m| !m.is_zero())
            {
                continue;
            }
            let created = read(&dir, QuickSetupState::SafeDeployed)?;
            if whose(module_receipt_safe(&module, created.as_ref())) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn get(&self, chain: &str, state: QuickSetupState) -> crate::Result<Option<Receipt>> {
        let path = self.path(chain, state);
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&path)?;
        let receipt: Receipt = serde_json::from_str(&raw).map_err(|e| {
            crate::Error::Config(format!(
                "quick-setup receipt at {} is unreadable: {e}. It is NOT treated as absent — \
                 delete it deliberately if the step should be re-run.",
                path.display()
            ))
        })?;
        if receipt.state != state || receipt.chain != chain {
            return Err(crate::Error::Config(format!(
                "quick-setup receipt at {} records {} on `{}`, but it was loaded as {} on `{chain}`. \
                 The file was moved, hand-edited, or copied from another state dir; resolve it by \
                 hand rather than letting a step be skipped on another chain's evidence.",
                path.display(),
                receipt.state.label(),
                receipt.chain,
                state.label()
            )));
        }
        Ok(Some(receipt))
    }

    /// Write a receipt, refusing one whose own fields disagree with the key.
    /// [`Self::put`] through a temporary file and a rename, so a reader sees the old
    /// receipt or the new one, never half of one.
    pub fn put_atomic(&self, receipt: &Receipt) -> crate::Result<()> {
        let path = self.path(&receipt.chain, receipt.state);
        let body = serde_json::to_string_pretty(receipt)
            .map_err(|e| crate::Error::Config(format!("serialize quick-setup receipt: {e}")))?;
        // Also syncs the folder, so a receipt written right after a send survives a power loss
        // rather than reading as absent.
        crate::atomic_file::write_atomic(&path, body.as_bytes())?;
        Ok(())
    }

    /// Every receipt is written as [`Self::put_atomic`] does: a reader that catches a write in
    /// progress sees the old receipt or the new one, never an empty file.
    pub fn put(&self, receipt: &Receipt) -> crate::Result<()> {
        self.put_atomic(receipt)
    }
}

#[cfg(test)]
mod tests {
    /// The amount is formatted once, here, and the owner page shows this same
    /// string.
    #[test]
    fn the_amount_to_send_is_one_string_for_the_agent_and_the_page() {
        let block = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","status":"partial","known_shortfall_wei":"5320000000000000","balance_wei":"0","recommended_initial_wei":"500000000000000"});
        assert_eq!(send_amount(&block).as_deref(), Some("0.0054"));
        assert!(fund_the_operator_from("base", &block).contains(" 0.0054 ETH on Base"));
        assert_eq!(
            gas_ask_for_the_owner("base", &block).as_deref(),
            Some(
                "Please send 0.0054 ETH on Base to your agent's wallet: 0x1111111111111111111111111111111111111111. It pays the network fees for setup and your agent's first actions. Tell me when it's sent. Nothing is created until you say start."
            )
        );
        let covered = serde_json::json!({"known_shortfall_wei":"0","balance_wei":"900000000000000","recommended_initial_wei":"500000000000000"});
        assert_eq!(send_amount(&covered), None);
        assert_eq!(gas_ask_for_the_owner("base", &covered), None);
        assert_eq!(send_amount(&serde_json::json!({"unavailable":"x"})), None);
    }

    /// The agent is short on Base and the approved spending plan has its Safe top it
    /// up first: the agent runs the plan and asks nobody to send anything.
    #[test]
    fn a_plan_that_tops_up_first_asks_nobody() {
        let block = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","status":"partial","known_shortfall_wei":"5320000000000000","balance_wei":"0",
            "gas_route_offer": {"available": false, "funding_plan": true, "funding_plan_top_up": true, "from_chain": "base"}});
        let ask = fund_the_operator_from("mainnet", &block);
        assert!(ask.contains("run_funding_plan"), "{ask}");
        assert!(ask.contains("Safe on Base first tops up"), "{ask}");
        assert!(!ask.contains("tell_the_user"), "{ask}");
        assert_eq!(gas_ask_for_the_owner("mainnet", &block), None);
        // Without the plan's top-up, the owner is asked as before.
        let mut short = block.clone();
        short["gas_route_offer"] = serde_json::json!({"available": false});
        assert!(fund_the_operator_from("mainnet", &short).starts_with("Show tell_the_user"));
        assert!(gas_ask_for_the_owner("mainnet", &short).is_some());
    }

    /// A stray `recommendation_unavailable` key from an old block does not change
    /// the figure.
    #[test]
    fn a_stray_conversion_key_no_longer_changes_the_figure() {
        let block = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","status":"partial","known_shortfall_wei":"1000000000000000","balance_wei":"0","recommendation_unavailable":"x"});
        assert_eq!(
            starting_gas_bound(&block),
            Ok(Some(alloy::primitives::U256::from(
                1_000_000_000_000_000u64
            )))
        );
        assert_eq!(send_amount(&block).as_deref(), Some("0.001"));
    }

    #[test]
    fn funding_uses_live_estimate_and_keeps_actual_charges_separate() {
        let ask = fund_the_operator("base");
        assert!(ask.contains("get_onboarding_status"));
        assert!(ask.contains("Base"));
        assert!(ask.contains("then `run_quick_setup` again"));
        assert!(
            !ask.contains("0.0005"),
            "the generic form carries no constant"
        );
        // The amount comes from the funding block, with unit, network and address;
        // it is the larger bound, so a live shortfall below the recommendation does
        // not lower the ask.
        let block = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":"350000000000000","estimate_complete":true,"recommended_initial_wei":"500000000000000"});
        let exact = fund_the_operator_from("base", &block);
        assert!(
            exact.contains("0.0005 ETH on Base to 0x1111111111111111111111111111111111111111.")
        );
        assert!(exact.contains("with owner_started: true only after they reply start"));
        let above = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":"900000000000000","estimate_complete":true,"recommended_initial_wei":"500000000000000"});
        assert!(fund_the_operator_from("base", &above).contains(" 0.0009 ETH on Base"));
        let partial = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":"1","estimate_complete":false,"recommended_initial_wei":"500000000000000"});
        assert!(fund_the_operator_from("base", &partial).contains(" 0.0005 ETH on Base"));
        // Three answers, kept apart. A response carrying no bound has no figure and
        // says so; a bound that was read and is zero is a wallet that needs nothing,
        // and must not be told the amount could not be estimated.
        let none = serde_json::json!({"address":"0x1111111111111111111111111111111111111111"});
        assert!(fund_the_operator_from("base", &none).contains("could not be estimated"));
        let covered = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":"0"});
        let nothing_needed = fund_the_operator_from("base", &covered);
        assert!(
            nothing_needed.contains("doesn't need funding right now"),
            "{nothing_needed}"
        );
        assert!(
            !nothing_needed.contains("check the network"),
            "{nothing_needed}"
        );
        assert!(
            !nothing_needed.contains("tell_the_user"),
            "{nothing_needed}"
        );
        // A bound that is there and unreadable does not drop out of the maximum: it
        // makes the figure unknown, because the surviving number would look computed
        // and be too small.
        for unreadable in [
            serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":null,"recommended_initial_wei":"500000000000000"}),
            serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":"900000000000000","recommended_initial_wei":"not a number"}),
        ] {
            assert!(starting_gas_bound(&unreadable).is_err(), "{unreadable}");
            let sentence = fund_the_operator_from("base", &unreadable);
            assert!(sentence.contains("couldn't be read"), "{sentence}");
            assert!(sentence.contains("the amount is unknown"), "{sentence}");
            assert!(
                sentence.contains("Check the network connection"),
                "{sentence}"
            );
            assert!(!sentence.contains("doesn't need funding"), "{sentence}");
            assert!(!sentence.contains("0.0005"), "{sentence}");
            assert!(!sentence.contains("0.0009"), "{sentence}");
        }
        // A bound the block does not carry at all is absent, not unreadable:
        // the ask is still the maximum of the ones that are there.
        let only_shortfall = serde_json::json!({"address":"0x1111111111111111111111111111111111111111","known_shortfall_wei":"900000000000000"});
        assert!(fund_the_operator_from("base", &only_shortfall).contains(" 0.0009 ETH"));
        assert_eq!(
            four_decimals(alloy::primitives::U256::from(1_000_000_000_000_000u128)),
            "0.001"
        );
        assert_eq!(
            four_decimals(alloy::primitives::U256::from(123_456_789_012_345_678u128)),
            "0.1235"
        );
    }

    use super::*;
    use alloy::primitives::address;

    /// A receipt the old serializer actually wrote, committed as bytes
    /// (`tests/fixtures/quick-setup/pre-widening-collect-inputs.json`) rather than a
    /// hand-trimmed modern value, so it pins how older installs' receipts read.
    #[test]
    fn a_pre_widening_receipt_reads_with_every_gather_answer_never_asked() {
        let old_bytes = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/quick-setup/pre-widening-collect-inputs.json"
        ));
        let r: Receipt = serde_json::from_str(old_bytes)
            .expect("a pre-widening receipt must keep reading — those installs are real");
        let inputs = r.inputs.expect("the fixture carries inputs");
        assert_eq!(inputs.threshold, 2);
        assert_eq!(inputs.signers.len(), 2);
        // Never asked, all four: not defaulted, not derived. Absent means the
        // gather re-asks on resume.
        assert_eq!(inputs.tier, None);
        assert_eq!(inputs.preset, None);
        assert_eq!(inputs.balance_anchor, None);
        assert_eq!(inputs.allow_debt, None);
    }

    /// A receipt written now round-trips its gather answers, and a silent debt
    /// answer is absent from the serialized form, not `null`.
    #[test]
    fn a_widened_receipt_round_trips_and_silence_serializes_as_absence() {
        let mut inputs = QuickSetupInputs::d3_only(vec![A, B], 2);
        inputs.tier = Some("free".into());
        inputs.preset = Some("cautious".into());
        inputs.balance_anchor = Some("10000".into());
        // allow_debt stays None: the user said nothing.
        let r = Receipt {
            state: QuickSetupState::CollectInputs,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: Some(inputs.clone()),
        };
        let bytes = serde_json::to_string(&r).unwrap();
        assert!(
            !bytes.contains("allow_debt"),
            "silence is ABSENCE in the bytes, never a null that a reader could \
             mistake for an answer: {bytes}"
        );
        let back: Receipt = serde_json::from_str(&bytes).unwrap();
        assert_eq!(back.inputs, Some(inputs));
    }

    const A: alloy::primitives::Address = address!("0118c2E5F6091Ea7C37AEf12da15a48625B2aac6");
    const B: alloy::primitives::Address = address!("253aDf2dcBA86fFfdfcfC6f03C447640Efaf4aEa");

    #[test]
    fn cli_resume_preserves_gather_answers_across_address_casing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let mut inputs = QuickSetupInputs::d3_only(vec![A, B], 2);
        inputs.tier = Some("free".into());
        inputs.preset = Some("cautious".into());
        inputs.balance_anchor = Some("10000".into());
        inputs.allow_debt = Some(false);
        let mut saved = receipt(QuickSetupState::CollectInputs, None);
        saved.inputs = Some(inputs.clone());
        store.put(&saved).unwrap();
        for owners in [
            vec![A.to_checksum(None), B.to_checksum(None)],
            vec![A.to_string().to_lowercase(), B.to_string().to_lowercase()],
        ] {
            let parsed = owners.iter().map(|s| s.parse().unwrap()).collect();
            assert_eq!(
                QuickSetupInputs::for_cli_resume(&store, "base", parsed, 2).unwrap(),
                inputs
            );
        }
        for (owners, threshold) in [(vec![A, B], 1), (vec![B, A], 2), (vec![A], 1)] {
            assert!(QuickSetupInputs::for_cli_resume(&store, "base", owners, threshold).is_err());
        }
        assert_eq!(
            store
                .get("base", QuickSetupState::CollectInputs)
                .unwrap()
                .unwrap()
                .inputs,
            Some(inputs)
        );
    }

    #[test]
    fn cli_resume_refuses_broken_receipts_and_only_defaults_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(
            QuickSetupInputs::for_cli_resume(&store, "base", vec![A], 1).unwrap(),
            QuickSetupInputs::d3_only(vec![A], 1)
        );
        store
            .put(&receipt(QuickSetupState::CollectInputs, None))
            .unwrap();
        assert!(QuickSetupInputs::for_cli_resume(&store, "base", vec![A], 1).is_err());
        std::fs::write(store.path("base", QuickSetupState::CollectInputs), "broken").unwrap();
        assert!(QuickSetupInputs::for_cli_resume(&store, "base", vec![A], 1).is_err());
    }

    /// A write cut off half-way (a crash, a power loss) leaves only a stray temporary file: the
    /// receipt already on disk still reads whole, and the next write replaces it whole.
    #[test]
    fn a_receipt_write_cut_off_half_way_never_replaces_the_old_receipt() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let old = receipt(QuickSetupState::CollectInputs, None);
        store.put(&old).unwrap();
        let path = store.path("base", QuickSetupState::CollectInputs);
        let parent = path.parent().unwrap();

        let next = receipt(QuickSetupState::CollectInputs, Some(A));
        let body = serde_json::to_string_pretty(&next).unwrap();
        let mut cut = tempfile::NamedTempFile::new_in(parent).unwrap();
        cut.write_all(&body.as_bytes()[..body.len() / 2]).unwrap();
        let (_, stray) = cut.keep().unwrap();

        assert_eq!(
            store.get("base", QuickSetupState::CollectInputs).unwrap(),
            Some(old),
            "a half-written receipt must never be read in place of the whole one"
        );
        store.put(&next).unwrap();
        assert_eq!(
            store.get("base", QuickSetupState::CollectInputs).unwrap(),
            Some(next)
        );
        assert!(
            stray.exists(),
            "the stray file is left alone, not read as the receipt"
        );
    }

    fn receipt(state: QuickSetupState, actual: Option<alloy::primitives::Address>) -> Receipt {
        Receipt {
            state,
            chain: "base".into(),
            predicted: actual,
            actual,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        }
    }

    mod the_owner_set_is_judged_against_what_the_user_asked_for {
        use super::*;

        const OP: alloy::primitives::Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        const S1: alloy::primitives::Address = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
        const S2: alloy::primitives::Address = address!("3C44CdDdB6a900fa2b585dd299e03d12FA4293BC");
        const S3: alloy::primitives::Address = address!("90F79bf6EB2c4f870365E785982E1f101E93b906");

        fn transferred_receipt(
            signers: Vec<alloy::primitives::Address>,
            threshold: u64,
        ) -> Receipt {
            Receipt {
                state: QuickSetupState::OwnershipTransferred,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: Some(ExpectedOwners {
                    signers,
                    threshold,
                    operator: OP,
                }),
                inputs: None,
            }
        }

        fn judge(receipt: Option<&Receipt>, chain: &ChainSays) -> StepVerdict {
            step_verdict(
                (QuickSetupState::OwnershipTransferred, "base"),
                receipt,
                chain,
            )
        }

        /// The chain's answer from the fork test's success case: the owner order
        /// differs from the add order, because Safe prepends.
        #[test]
        fn the_measured_success_case_is_done() {
            let r = transferred_receipt(vec![S1, S2, S3], 2);
            let chain = ChainSays::OwnerSet {
                owners: vec![S3, S2, S1],
                threshold: 2,
            };
            assert_eq!(judge(Some(&r), &chain), StepVerdict::Done);
        }

        /// The reverted-batch shape. This is the one that must never read as
        /// done: the operator still controls the user's Safe.
        #[test]
        fn an_operator_still_in_the_owner_set_is_never_done() {
            let r = transferred_receipt(vec![S1, S2, S3], 2);
            let chain = ChainSays::OwnerSet {
                owners: vec![OP],
                threshold: 1,
            };
            let v = judge(Some(&r), &chain);
            assert!(!v.may_advance(), "a reverted transfer advanced the machine");
            match v {
                StepVerdict::Contradicted { chain_says, .. } => {
                    assert!(chain_says.contains("still an owner"), "{chain_says}")
                }
                other => panic!("expected Contradicted, got {other:?}"),
            }
        }

        #[test]
        fn an_owner_set_that_is_not_the_one_asked_for_is_contradicted() {
            let r = transferred_receipt(vec![S1, S2], 2);
            // S3 was never asked for. Containment would let this pass.
            let chain = ChainSays::OwnerSet {
                owners: vec![S1, S2, S3],
                threshold: 2,
            };
            assert!(!judge(Some(&r), &chain).may_advance());
        }

        #[test]
        fn the_threshold_is_part_of_the_answer() {
            let r = transferred_receipt(vec![S1, S2, S3], 2);
            let chain = ChainSays::OwnerSet {
                owners: vec![S3, S2, S1],
                threshold: 1,
            };
            assert!(!judge(Some(&r), &chain).may_advance());
        }

        /// A receipt that recorded no expected set cannot be checked against
        /// anything, so it does not get the benefit of the doubt.
        #[test]
        fn a_receipt_with_no_expected_owners_is_contradicted_not_trusted() {
            let mut r = transferred_receipt(vec![S1], 1);
            r.expected_owners = None;
            let chain = ChainSays::OwnerSet {
                owners: vec![S1],
                threshold: 1,
            };
            assert!(
                !judge(Some(&r), &chain).may_advance(),
                "a receipt with nothing to check was treated as proof"
            );
        }

        /// The untransferred shape: this is a step still to do, not a conflict.
        #[test]
        fn a_single_owner_at_threshold_one_is_simply_not_done_yet() {
            let chain = ChainSays::OwnerSet {
                owners: vec![OP],
                threshold: 1,
            };
            assert!(matches!(judge(None, &chain), StepVerdict::NotDone(_)));
        }

        /// Somebody transferred it and we have no record of who it was meant
        /// to go to. Refuse rather than adopt: "the owners look plausible" is
        /// not a check when there is nothing to compare them against.
        #[test]
        fn an_unrecorded_transfer_is_not_adopted() {
            let chain = ChainSays::OwnerSet {
                owners: vec![S1, S2, S3],
                threshold: 2,
            };
            match judge(None, &chain) {
                StepVerdict::Contradicted { .. } => {}
                other => panic!("an unrecorded transfer was judged {other:?}"),
            }
        }

        /// An unreadable chain is still UNKNOWN on this step. The remedies are
        /// opposite: wait, versus re-run a batch that moves ownership.
        #[test]
        fn a_chain_that_could_not_be_read_is_unknown_not_not_done() {
            let r = transferred_receipt(vec![S1], 1);
            let v = judge(Some(&r), &ChainSays::unreadable_by_user("rpc 503".into()));
            assert!(matches!(v, StepVerdict::Unknown { .. }), "got {v:?}");
        }
    }

    /// A receipt from another chain must not count, and the address comparison
    /// cannot be what catches it: the same operator and salts give the same
    /// addresses on every chain, so a Base receipt judged against Ethereum would
    /// pass every other check.
    #[test]
    fn a_receipt_from_another_chain_is_refused_even_when_the_address_matches() {
        let base_receipt = receipt(QuickSetupState::SafeDeployed, Some(A));
        let v = step_verdict(
            (QuickSetupState::SafeDeployed, "ethereum"),
            Some(&base_receipt),
            // Same address on the other chain, by design.
            &ChainSays::Present(A),
        );
        assert!(
            !v.may_advance(),
            "a base receipt was accepted for ethereum: {v:?}"
        );
        let StepVerdict::Contradicted {
            receipt_says,
            chain_says,
        } = &v
        else {
            panic!("expected Contradicted, got {v:?}");
        };
        assert!(receipt_says.contains("base"), "{receipt_says}");
        assert!(chain_says.contains("ethereum"), "{chain_says}");
    }

    /// The step-mismatch half: for a `NotAddressable` step there is no address to
    /// disagree about, so any receipt would otherwise count as Done.
    #[test]
    fn a_receipt_for_another_step_is_refused_including_where_nothing_is_addressable() {
        let v = step_verdict(
            (QuickSetupState::MandateSigned, "base"),
            Some(&receipt(QuickSetupState::BatchProposed, None)),
            &ChainSays::NotAddressable,
        );
        assert!(
            !v.may_advance(),
            "a batch_proposed receipt satisfied mandate_signed: {v:?}"
        );

        // And the matching one still works, so the check is not simply refusing
        // everything.
        let ok = step_verdict(
            (QuickSetupState::MandateSigned, "base"),
            Some(&receipt(QuickSetupState::MandateSigned, None)),
            &ChainSays::NotAddressable,
        );
        assert_eq!(ok, StepVerdict::Done);
    }

    /// The row this function exists for: a receipt claiming a deployment that
    /// is not on chain. Advancing here would build a module for a Safe that
    /// does not exist.
    #[test]
    fn a_receipt_that_outlived_its_subject_refuses_to_advance() {
        let v = step_verdict(
            (QuickSetupState::SafeDeployed, "base"),
            Some(&receipt(QuickSetupState::SafeDeployed, Some(A))),
            &ChainSays::Absent,
        );
        assert!(!v.may_advance(), "{v:?}");
        let StepVerdict::Contradicted {
            receipt_says,
            chain_says,
        } = &v
        else {
            panic!("expected Contradicted, got {v:?}");
        };
        assert!(receipt_says.contains("safe_deployed"), "{receipt_says}");
        assert!(chain_says.contains("nothing is deployed"), "{chain_says}");
    }

    /// An unreadable chain must never read as "not done" — the remedy for one
    /// is to wait, and for the other is to DEPLOY.
    #[test]
    fn an_unreadable_chain_is_unknown_and_never_absent() {
        let v = step_verdict(
            (QuickSetupState::SafeDeployed, "base"),
            Some(&receipt(QuickSetupState::SafeDeployed, Some(A))),
            &ChainSays::unreadable_by_user("timed out".into()),
        );
        assert!(matches!(v, StepVerdict::Unknown { .. }), "{v:?}");
        assert!(!v.may_advance());
        // And with no receipt either — still unknown, still not "go deploy".
        let v2 = step_verdict(
            (QuickSetupState::SafeDeployed, "base"),
            None,
            &ChainSays::unreadable_by_user("timed out".into()),
        );
        assert!(matches!(v2, StepVerdict::Unknown { .. }), "{v2:?}");
    }

    /// `chain_says` only reports Present at this operator's CREATE2 address.
    /// A mined deploy with a lost receipt is this run — Done, not HALT.
    #[test]
    fn a_predicted_deploy_without_a_receipt_is_this_run() {
        let v = step_verdict(
            (QuickSetupState::SafeDeployed, "base"),
            None,
            &ChainSays::Present(A),
        );
        assert!(matches!(v, StepVerdict::Done), "{v:?}");
        let v = step_verdict(
            (QuickSetupState::ModuleDeployed, "base"),
            None,
            &ChainSays::Present(A),
        );
        assert!(matches!(v, StepVerdict::Done), "{v:?}");
    }

    /// Manual registration satisfies the step only after a fresh service read.
    #[test]
    fn an_unrecorded_delegate_verified_by_the_service_is_done() {
        let verdict = |evidence: &ChainSays| {
            step_verdict((QuickSetupState::ProposerSet, "base"), None, evidence)
        };
        assert!(matches!(verdict(&ChainSays::Present(A)), StepVerdict::Done));
        assert!(matches!(
            verdict(&ChainSays::Absent),
            StepVerdict::NotDone(_)
        ));
        assert!(matches!(
            verdict(&ChainSays::not_asked_here("service unavailable".into())),
            StepVerdict::Unknown { .. }
        ));
    }

    /// The salt or the factory moved: the chain holds a different address than
    /// the one we recorded.
    #[test]
    fn a_different_address_than_recorded_is_a_contradiction() {
        let v = step_verdict(
            (QuickSetupState::ModuleDeployed, "base"),
            Some(&receipt(QuickSetupState::ModuleDeployed, Some(A))),
            &ChainSays::Present(B),
        );
        let StepVerdict::Contradicted { chain_says, .. } = &v else {
            panic!("expected Contradicted, got {v:?}");
        };
        assert!(chain_says.contains("salt or factory moved"), "{chain_says}");
    }

    #[test]
    fn matching_receipt_and_chain_is_the_only_done() {
        let v = step_verdict(
            (QuickSetupState::SafeDeployed, "base"),
            Some(&receipt(QuickSetupState::SafeDeployed, Some(A))),
            &ChainSays::Present(A),
        );
        assert_eq!(v, StepVerdict::Done);
        assert!(v.may_advance());
    }

    /// `may_advance` is what the machine gates on. Walked exhaustively so a new
    /// verdict cannot be added without deciding this for it. `Skipped` advances (a
    /// step switched off must not block) while `may_perform` refuses a skipped step;
    /// both halves are asserted.
    #[test]
    fn advancing_verdicts_are_done_and_skipped_and_a_new_verdict_must_choose() {
        for v in [
            StepVerdict::Done,
            StepVerdict::NotDone("x".into()),
            StepVerdict::Unknown {
                why: "x".into(),
                actor: Actor::User,
            },
            StepVerdict::Contradicted {
                receipt_says: "x".into(),
                chain_says: "y".into(),
            },
            StepVerdict::Skipped {
                reason: "x402 registration is not enabled for this curator".into(),
            },
            StepVerdict::Waiting {
                on: "fund the operator".into(),
                actor: Actor::User,
            },
        ] {
            let expected = match v {
                StepVerdict::Done => true,
                StepVerdict::Skipped { .. } => true,
                StepVerdict::NotDone(_) => false,
                StepVerdict::Unknown { .. } => false,
                StepVerdict::Contradicted { .. } => false,
                // Does not advance: a run that advanced past it would finish a setup
                // with a step nobody performed.
                StepVerdict::Waiting { .. } => false,
            };
            assert_eq!(v.may_advance(), expected, "{v:?}");
        }
    }

    /// The machine's titles and the contract's stage labels are one fact: every
    /// sample stage whose `id` names a `QuickSetupState` must carry that state's
    /// `title` verbatim. Matched by id over ids that appear in both; the samples
    /// contain stages this route has no state for (`routing`, `safe_found`,
    /// `safe_contradicted`). The contract's `batch_executed` and the machine's
    /// `batch_proposed` do not match by id and go unchecked.
    #[test]
    fn the_titles_match_the_contracts_own_words() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/wizard-driver-contract/samples.json");
        let raw = std::fs::read_to_string(&p).expect("the contract artifact is vendored");
        let s: serde_json::Value = serde_json::from_str(&raw).expect("it is JSON");

        let mut labels: Vec<(String, String)> = Vec::new();
        fn walk(v: &serde_json::Value, out: &mut Vec<(String, String)>) {
            match v {
                serde_json::Value::Object(m) => {
                    if let (Some(id), Some(label)) = (m.get("id"), m.get("label"))
                        && let (Some(id), Some(label)) = (id.as_str(), label.as_str())
                    {
                        out.push((id.to_string(), label.to_string()));
                    }
                    for x in m.values() {
                        walk(x, out);
                    }
                }
                serde_json::Value::Array(a) => {
                    for x in a {
                        walk(x, out);
                    }
                }
                _ => {}
            }
        }
        walk(&s["samples"], &mut labels);
        assert!(!labels.is_empty(), "no stages found — the scan moved");

        let mut checked = 0;
        for (id, label) in &labels {
            let Some(state) = QuickSetupState::ORDER
                .into_iter()
                .find(|st| st.label() == id)
            else {
                continue; // not this route's stage to name
            };
            assert_eq!(
                state.title(),
                label,
                "`{id}`: the machine says {:?} and the ratified contract says {label:?} — one \
                 fact, two producers, and the contract's whole label rule exists to stop that",
                state.title()
            );
            checked += 1;
        }
        assert!(
            checked >= 4,
            "only {checked} stage titles were compared against the contract; the samples carry \
             more than that, so the id match has drifted and this test is measuring almost nothing"
        );
    }

    /// The actor survives the journey, and `step_verdict` never re-decides it: each
    /// actor arrives intact, and since `step_verdict` does not know what failed to
    /// read, a verdict that picked its own actor would collapse the inputs onto one
    /// output.
    #[test]
    fn the_actor_rides_from_the_site_that_failed_to_read_and_is_never_re_decided() {
        use crate::onboard::driver_api::Actor;

        let cases = [
            (ChainSays::unreadable_by_user("rpc 503".into()), Actor::User),
            (
                ChainSays::unreadable_by_curator("the tx-service has not indexed it".into()),
                Actor::Curator,
            ),
            (
                ChainSays::not_asked_here("ask the credential store".into()),
                Actor::Orbit,
            ),
        ];

        let mut seen = Vec::new();
        for (says, expected) in cases {
            let v = step_verdict((QuickSetupState::SafeDeployed, "base"), None, &says);
            let StepVerdict::Unknown { why, actor } = v else {
                panic!("an unreadable chain must be Unknown, got {v:?}");
            };
            assert_eq!(
                actor, expected,
                "the actor the site chose did not survive `step_verdict`"
            );
            // The site's own words must survive too — an actor with a
            // rewritten cause names the right party about the wrong thing.
            assert!(
                why.contains("rpc 503")
                    || why.contains("has not indexed it")
                    || why.contains("credential store"),
                "the site's reason was lost on the way: {why}"
            );
            seen.push(actor);
        }

        seen.dedup();
        assert_eq!(
            seen.len(),
            3,
            "three different sites produced fewer than three different actors — `step_verdict` \
             is deciding the actor itself, which makes the whole carried field decorative"
        );
    }

    /// A recorded skip is authoritative and beats an unreadable chain: for a
    /// switched-off step there is nothing to look for, so `Absent` and `Unreadable`
    /// are both what a skip predicts. The control strips the marker on the same
    /// unreadable chain, which must come back `Unknown`.
    #[test]
    fn a_recorded_skip_outranks_the_chain_it_could_never_be_read_from() {
        let skipped = Receipt {
            state: QuickSetupState::CuratorKeyMinted,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: std::collections::BTreeMap::from([(
                SKIPPED_DETAIL_KEY.to_string(),
                "this run did not attempt a mint".to_string(),
            )]),
            expected_owners: None,
            inputs: None,
        };
        let unreadable = ChainSays::unreadable_by_user("rpc timed out".into());

        let v = step_verdict(
            (QuickSetupState::CuratorKeyMinted, "base"),
            Some(&skipped),
            &unreadable,
        );
        let StepVerdict::Skipped { reason } = &v else {
            panic!("a recorded skip must read as Skipped, got {v:?}");
        };
        assert!(
            reason.contains("did not attempt"),
            "the reason must survive onto the verdict — a skip with no cause is \
             indistinguishable from work quietly not done: {reason}"
        );

        // CONTROL: strip the marker, change nothing else.
        let mut plain = skipped.clone();
        plain.detail.clear();
        assert!(
            matches!(
                step_verdict(
                    (QuickSetupState::CuratorKeyMinted, "base"),
                    Some(&plain),
                    &unreadable
                ),
                StepVerdict::Unknown { .. }
            ),
            "without the marker the same receipt on the same chain must be Unknown, or this \
             test is measuring the chain rather than the skip"
        );

        // And a skip still identifies itself as this step on this chain — the
        // marker must not become a way past the identity check.
        assert!(
            matches!(
                step_verdict(
                    (QuickSetupState::CuratorKeyMinted, "ethereum"),
                    Some(&skipped),
                    &unreadable
                ),
                StepVerdict::Contradicted { .. }
            ),
            "a skip receipt from another chain must still be refused"
        );
    }

    /// Advancing is not having happened: `Skipped` is the only verdict that lets the
    /// run continue while the step's effect does not exist, and `may_perform` is the
    /// seam that stops it being treated as ordinary progress (filling in the mint
    /// would spend money an operator chose not to).
    #[test]
    fn a_skipped_step_advances_the_run_and_is_still_refused_by_the_executor() {
        let skip = StepVerdict::Skipped {
            reason: "x402 registration is not enabled for this curator".into(),
        };
        assert!(
            skip.may_advance(),
            "the run must not stall on a disabled step"
        );

        let e = crate::onboard::executor::may_perform(QuickSetupState::CuratorKeyMinted, &skip)
            .expect_err("a skipped step must never be performed");
        assert!(e.contains("SKIPPED"), "{e}");
        assert!(
            e.contains("not enabled"),
            "the refusal must carry the skip's own reason, or the operator cannot tell it from \
             a failure: {e}"
        );

        // Non-vacuity: the same step IS performable when genuinely not done,
        // so the refusal above is about the SKIP and not about the step.
        assert!(
            crate::onboard::executor::may_perform(
                QuickSetupState::CuratorKeyMinted,
                &StepVerdict::NotDone("no credential stored".into()),
            )
            .is_ok()
        );
    }

    /// A later step looking complete does not carry the machine past an earlier
    /// one that is not. A module deployed for an unconfirmed Safe is not
    /// progress.
    #[test]
    fn a_later_step_does_not_rescue_an_earlier_failure() {
        let verdicts = vec![
            (QuickSetupState::CollectInputs, StepVerdict::Done),
            (QuickSetupState::OperatorReady, StepVerdict::Done),
            (
                QuickSetupState::SafeDeployed,
                StepVerdict::Contradicted {
                    receipt_says: "recorded 0xA".into(),
                    chain_says: "nothing there".into(),
                },
            ),
            (QuickSetupState::ModuleDeployed, StepVerdict::Done),
            (QuickSetupState::ProposerSet, StepVerdict::Done),
        ];
        let (reached_state, why) = reached(&verdicts);
        assert_eq!(reached_state, QuickSetupState::OperatorReady);
        let why = why.expect("must say why it stopped");
        assert!(why.contains("REFUSES to advance"), "{why}");
        assert!(why.contains("safe_deployed"), "{why}");
    }

    /// A dead `proposer_set` delegate row is reported as a contradiction but must
    /// not block the handover: `proposer_set` runs after `ownership_transferred`, so
    /// the temporary operator is not left as the Safe's only owner behind it.
    #[test]
    fn a_vanished_delegate_contradicts_without_holding_the_safe_hostage() {
        let operator = alloy::primitives::Address::repeat_byte(7);
        let receipt = Receipt {
            state: QuickSetupState::ProposerSet,
            chain: "base".into(),
            predicted: Some(operator),
            actual: Some(operator),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        let v = step_verdict(
            (QuickSetupState::ProposerSet, "base"),
            Some(&receipt),
            &ChainSays::Absent,
        );
        let StepVerdict::Contradicted { chain_says, .. } = &v else {
            panic!("a delegate the service no longer lists must contradict, got {v:?}");
        };
        // It must name the CAUSE, not only the state: a delegate dies with its
        // delegator, which is what the handover does to the operator.
        assert!(chain_says.contains("does not survive"), "{chain_says}");
        assert!(chain_says.contains("delegator"), "{chain_says}");
        // ...and a way out.
        assert!(chain_says.contains("approves it again"), "{chain_says}");
        assert!(chain_says.contains("owner export"), "{chain_says}");

        // The proposer is contradicted and everything before it is done: the machine
        // still reaches the handover.
        let verdicts = [
            (QuickSetupState::CollectInputs, StepVerdict::Done),
            (QuickSetupState::OperatorReady, StepVerdict::Done),
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (QuickSetupState::ModuleDeployed, StepVerdict::Done),
            (QuickSetupState::OwnershipTransferred, StepVerdict::Done),
            (QuickSetupState::ProposerSet, v),
        ];
        let (reached_state, _) = reached(&verdicts);
        assert_eq!(
            reached_state,
            QuickSetupState::OwnershipTransferred,
            "the Safe must already be the owners' before a delegate can strand anything"
        );
    }

    /// The order is load-bearing: the proposer must not be registered before
    /// the handover, and nothing may precede input collection.
    #[test]
    fn the_declared_order_is_the_one_the_flow_requires() {
        let order = QuickSetupState::ORDER;
        let idx = |s: QuickSetupState| order.iter().position(|x| *x == s).unwrap();
        assert!(idx(QuickSetupState::OperatorReady) < idx(QuickSetupState::SafeDeployed));
        assert!(idx(QuickSetupState::SafeDeployed) < idx(QuickSetupState::ModuleDeployed));
        // The proposer is registered after the handover: a delegate is qualified by
        // its delegator, the handover removes the operator from the owner set, and
        // the service drops a delegate whose delegator is no longer an owner
        // (`Service::proposer_facts`). Registering afterwards costs a signature from
        // a new owner.
        assert!(idx(QuickSetupState::OwnershipTransferred) < idx(QuickSetupState::ProposerSet));
        // `CuratorKeyMinted` is not in `ORDER` (the credential is earned by
        // `install_package`), so no ordering is asserted over it; `idx` on a state
        // outside `ORDER` would panic.
        assert!(
            !order.contains(&QuickSetupState::CuratorKeyMinted),
            "the mint is back in ORDER — mint-at-install means this route does not perform it, \
             and a step that by design never runs here is ABSENT from the rail, not eternally \
             skipped"
        );
        // The mandate is signed by one of the NEW owners.
        assert!(idx(QuickSetupState::OwnershipTransferred) < idx(QuickSetupState::MandateSigned));
        assert_eq!(order[0], QuickSetupState::CollectInputs);
        assert_eq!(order[order.len() - 1], QuickSetupState::Complete);
        assert_eq!(order.len(), 9, "a state was added or removed");
    }

    /// The steps that cannot be undone, named so resume treats them with extra care.
    /// `CuratorKeyMinted` is not in the set: mints are additive. The set is asserted
    /// as an exact list in order, so a state wrongly added or restored fails here.
    #[test]
    fn the_irreversible_steps_are_the_deployments_and_the_handover() {
        let irreversible: Vec<_> = QuickSetupState::ORDER
            .iter()
            .filter(|s| s.is_irreversible())
            .copied()
            .collect();
        assert_eq!(
            irreversible,
            vec![
                QuickSetupState::SafeDeployed,
                QuickSetupState::ModuleDeployed,
                QuickSetupState::OwnershipTransferred,
            ],
            "the set is asserted in ORDER, so a state added in the wrong place fails here too"
        );
        assert!(
            !QuickSetupState::CuratorKeyMinted.is_irreversible(),
            "the mint is repeatable under additive mints (§5) — restoring it here would make \
             resume treat a repeatable HTTP call like a deployment"
        );
    }

    /// The store's half of the identity guarantee: a receipt filed under one key
    /// cannot be read under another, because `get` re-checks what it loaded. The file
    /// is planted rather than written through `put`, which derives the path from the
    /// receipt and so cannot create this state.
    #[test]
    fn a_receipt_filed_under_the_wrong_key_is_an_error_not_an_absence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());

        // A legitimate base receipt, written the normal way.
        let base = Receipt {
            state: QuickSetupState::SafeDeployed,
            chain: "base".into(),
            predicted: Some(A),
            actual: Some(A),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        store.put(&base).unwrap();
        assert_eq!(
            store.get("base", QuickSetupState::SafeDeployed).unwrap(),
            Some(base.clone())
        );

        // Plant those same bytes where ethereum's receipt lives (a copied state dir).
        // The address matches, which is why the address cannot be the check.
        let eth_path = dir.path().join("ethereum");
        std::fs::create_dir_all(&eth_path).unwrap();
        std::fs::write(
            eth_path.join("safe_deployed.json"),
            serde_json::to_string(&base).unwrap(),
        )
        .unwrap();

        let err = store
            .get("ethereum", QuickSetupState::SafeDeployed)
            .expect_err("a base receipt must not load as ethereum's");
        let msg = err.to_string();
        assert!(msg.contains("records safe_deployed on `base`"), "{msg}");
        assert!(
            msg.contains("loaded as safe_deployed on `ethereum`"),
            "{msg}"
        );
    }

    /// A reader never catches a receipt half-written: while one thread keeps rewriting it, another
    /// keeps reading it, and every read is either absent (before the first write) or the receipt.
    #[test]
    fn a_receipt_read_during_a_write_is_never_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(Store::new(dir.path()));
        let receipt = Receipt {
            state: QuickSetupState::BatchProposed,
            chain: "hyperevm".into(),
            predicted: Some(B),
            actual: Some(B),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (store, done) = (store.clone(), done.clone());
            std::thread::spawn(move || {
                for _ in 0..2000 {
                    store.put(&receipt).unwrap();
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        };
        let mut reads = 0u32;
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            if let Err(e) = store.get("hyperevm", QuickSetupState::BatchProposed) {
                panic!("read {reads} caught a receipt mid-write: {e}");
            }
            reads += 1;
        }
        writer.join().unwrap();
        // Nothing but the receipt is left behind.
        let left: Vec<_> = std::fs::read_dir(dir.path().join("hyperevm"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    /// `put` cannot file a receipt under a key that disagrees with it, which is
    /// what makes the mismatch unrepresentable on the normal path.
    #[test]
    fn put_files_by_the_receipts_own_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store
            .put(&Receipt {
                state: QuickSetupState::ModuleDeployed,
                chain: "ethereum".into(),
                predicted: Some(B),
                actual: Some(B),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        assert!(
            dir.path().join("ethereum/module_deployed.json").exists(),
            "receipt was not filed under its own (chain, state)"
        );
        // And it is not visible under any other key.
        assert_eq!(
            store.get("base", QuickSetupState::ModuleDeployed).unwrap(),
            None
        );
        assert_eq!(
            store
                .get("ethereum", QuickSetupState::SafeDeployed)
                .unwrap(),
            None
        );
    }

    /// A corrupt receipt is an error, never a silent `None`. "No receipt" means
    /// do the step — and the step deploys a Safe.
    #[test]
    fn an_unreadable_receipt_never_reads_as_no_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let p = dir.path().join("base");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("safe_deployed.json"), "{ this is not json").unwrap();
        let err = store
            .get("base", QuickSetupState::SafeDeployed)
            .expect_err("corrupt receipt must not read as absent");
        assert!(err.to_string().contains("NOT treated as absent"), "{err}");
    }

    /// Labels are the surface `get_onboarding_status` shows per chain, so they
    /// must be distinct and stable.
    #[test]
    fn every_state_has_a_distinct_label() {
        let mut seen = std::collections::BTreeSet::new();
        for s in QuickSetupState::ORDER {
            assert!(seen.insert(s.label()), "duplicate label {}", s.label());
        }
        assert_eq!(seen.len(), QuickSetupState::ORDER.len());
    }
}

#[cfg(test)]
mod the_off_chain_step_is_named_not_skipped {
    use super::*;

    /// PROPOSER_SET must not be passable from a chain read: `NotAddressable` would
    /// make a receipt sufficient. The registry is off chain, so the chain reader must
    /// say so rather than guess.
    #[test]
    fn proposer_set_blocks_the_machine_and_says_why() {
        let receipt = Receipt {
            state: QuickSetupState::ProposerSet,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        // Even WITH a receipt claiming it is done.
        let v = step_verdict(
            (QuickSetupState::ProposerSet, "base"),
            Some(&receipt),
            &ChainSays::not_asked_here("off chain — ask the tx-service".into()),
        );
        assert!(
            !v.may_advance(),
            "an off-chain step advanced the machine on the strength of a receipt alone"
        );
        assert!(matches!(v, StepVerdict::Unknown { .. }), "got {v:?}");
    }

    /// And `reached` stops there rather than reporting a later state.
    #[test]
    fn reached_stops_at_the_unimplemented_step() {
        let verdicts = [
            (QuickSetupState::CollectInputs, StepVerdict::Done),
            (QuickSetupState::OperatorReady, StepVerdict::Done),
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (QuickSetupState::ModuleDeployed, StepVerdict::Done),
            (QuickSetupState::OwnershipTransferred, StepVerdict::Done),
            (
                QuickSetupState::ProposerSet,
                StepVerdict::Unknown {
                    why: "off chain — ask the tx-service".into(),
                    actor: crate::onboard::driver_api::Actor::Orbit,
                },
            ),
            // Even though a later step would read as done: an unanswerable step stops
            // the machine where it stands, and a later Done does not reach back over it.
            (QuickSetupState::MandateSigned, StepVerdict::Done),
        ];
        let (state, why) = reached(&verdicts);
        assert_eq!(state, QuickSetupState::OwnershipTransferred);
        assert!(why.expect("a reason").contains("proposer_set"));
    }
}

#[cfg(test)]
mod acceptance_spec5_gas {
    //! The operator-gas ask: amount from known_shortfall_wei when readable
    //! (estimate_complete != false) else recommended_initial_wei, four-decimal
    //! round-up, and never a bare "0 gas"; the sentence always carries amount, unit,
    //! network and address.
    use super::*;
    use serde_json::json;
    const ADDR: &str = "0x00000000000000000000000000000000000000a1";

    #[test]
    fn four_decimals_rounds_up_never_truncates() {
        use alloy::primitives::U256;
        let e = |p: u32| U256::from(10u64).pow(U256::from(p));
        assert_eq!(four_decimals(e(14)), "0.0001"); // exactly one ten-thousandth
        assert_eq!(four_decimals(e(14) + U256::from(1)), "0.0002"); // any remainder rounds up
        assert_eq!(four_decimals(U256::from(1)), "0.0001"); // 1 wei still rounds up, never "0"
        assert_eq!(four_decimals(e(14) / U256::from(2)), "0.0001"); // 0.5e-4 rounds up
        assert_eq!(four_decimals(e(18)), "1"); // 1.0 trims to whole
        assert_eq!(four_decimals(e(18) + e(17) * U256::from(5)), "1.5");
        assert_eq!(four_decimals(e(14) * U256::from(12345)), "1.2345");
        assert_eq!(
            four_decimals(e(14) * U256::from(12345) + U256::from(1)),
            "1.2346"
        ); // ceil
    }

    #[test]
    fn the_gas_ask_names_the_safer_bound_and_carries_amount_unit_network_address() {
        // The ask is the larger of the two bounds, so with a recommendation above the
        // shortfall it names the recommendation …
        let f = json!({"address": ADDR, "known_shortfall_wei": "150000000000000000",
                       "recommended_initial_wei": "1000000000000000000", "estimate_complete": true});
        let s = fund_the_operator_from("base", &f);
        assert!(s.contains(" 1 ETH"), "{s}");
        assert!(!s.contains("0.15"), "{s}");
        // … and with the shortfall above it, the shortfall.
        let bigger_shortfall = json!({"address": ADDR, "known_shortfall_wei": "1000000000000000000",
                       "recommended_initial_wei": "150000000000000000", "estimate_complete": true});
        let s = fund_the_operator_from("base", &bigger_shortfall);
        assert!(s.contains(" 1 ETH"), "{s}");
        assert!(s.contains("ETH"), "{s}"); // unit
        assert!(s.contains("Base"), "{s}"); // network display name
        assert!(s.contains(ADDR), "{s}"); // the full address
        assert!(s.contains("run_quick_setup"), "{s}"); // the next tool
    }

    #[test]
    fn an_incomplete_estimate_uses_the_recommended_amount_only_when_it_is_larger() {
        // The fallback is legitimate here because it is the bigger figure; it is never
        // a preference.
        let f = json!({"address": ADDR, "known_shortfall_wei": "150000000000000000",
                       "recommended_initial_wei": "1000000000000000000", "estimate_complete": false});
        let s = fund_the_operator_from("base", &f);
        assert!(s.contains(" 1 ETH"), "{s}");
        assert!(!s.contains("0.15"), "{s}");
    }

    /// An incomplete estimate must never reduce the ask below something Orbit already
    /// knows is needed: funding the recommended 0.0005 here would leave the user
    /// 0.0039 short at the next step.
    #[test]
    fn the_ask_never_names_less_than_a_known_shortfall() {
        let f = json!({"address": ADDR, "known_shortfall_wei": "4413909805265936",
                       "recommended_initial_wei": "500000000000000", "estimate_complete": false});
        let s = fund_the_operator_from("base", &f);
        assert!(s.contains(" 0.0045 ETH"), "{s}");
        assert!(!s.contains("0.0005"), "{s}");
        // And with the estimate complete, the same rule gives the same answer.
        let complete = json!({"address": ADDR, "known_shortfall_wei": "4413909805265936",
                              "recommended_initial_wei": "500000000000000", "estimate_complete": true});
        assert!(fund_the_operator_from("base", &complete).contains(" 0.0045 ETH"));
    }

    #[test]
    fn a_missing_estimate_key_is_treated_as_readable() {
        // No estimate_complete key at all -> != false -> shortfall used.
        let f = json!({"address": ADDR, "known_shortfall_wei": "250000000000000000"});
        let s = fund_the_operator_from("base", &f);
        assert!(s.contains("0.25"), "{s}");
    }

    #[test]
    fn no_readable_figure_asks_to_retry_and_never_says_zero_gas() {
        // Neither wei parses: the ask names unit/network/address and points back
        // to get_onboarding_status; it never fabricates a "0" amount.
        let f = json!({"address": ADDR, "estimate_complete": true});
        let s = fund_the_operator_from("base", &f);
        assert!(s.contains("could not be estimated"), "{s}");
        assert!(s.contains("get_onboarding_status"), "{s}");
        assert!(
            s.contains("ETH") && s.contains("Base") && s.contains(ADDR),
            "{s}"
        );
        assert!(
            !s.contains("0 ETH") && !s.contains("0 gas"),
            "no bare zero: {s}"
        );
        // A zero shortfall does not become an ask for 0 ETH.
        let z = json!({"address": ADDR, "known_shortfall_wei": "0",
                       "recommended_initial_wei": "1000000000000000000", "estimate_complete": true});
        let sz = fund_the_operator_from("base", &z);
        assert!(!sz.contains("for 0 ETH"), "{sz}");
    }
}

/// The setup rail's owner check and its receipt over one chain seen at two depths.
/// The extra owner was added at block 180. Both endpoints serve the true owner set
/// for any height they are asked and refuse a height they have not reached, as a
/// lagging node does.
#[cfg(test)]
mod acceptance_stale_setup_owner_check {
    use alloy::primitives::Address;
    use alloy::sol_types::SolValue;
    use serde_json::{Value, json};

    fn signer() -> Address {
        Address::repeat_byte(0xA1)
    }
    /// Added after handover, to sign a mandate.
    fn added() -> Address {
        Address::repeat_byte(0xA2)
    }
    /// The Safe these tests ask about: owned by one wallet, seeded by the test
    /// operator.
    fn seed() -> crate::onboard::deploy::SafeSeed {
        crate::onboard::deploy::SafeSeed::new(vec![Address::repeat_byte(0xA1)], 1, operator())
            .unwrap()
    }

    fn operator() -> Address {
        Address::repeat_byte(0x0E)
    }
    const ADDED_AT: u64 = 180;
    /// The chain's real tip and block time: a lagging endpoint's head is an old block
    /// with an old timestamp, so a fixture that stamps every head with `now` cannot
    /// tell a working staleness bound from a broken one.
    const TIP: u64 = 200;
    const BLOCK_S: u64 = 2;

    fn owners_at(block: u64) -> Vec<Address> {
        if block >= ADDED_AT {
            vec![signer(), added()]
        } else {
            vec![signer()]
        }
    }

    async fn endpoint(head: u64, delay_ms: u64) -> (String, tokio::task::JoinHandle<()>) {
        endpoint_with(head, delay_ms, owners_at).await
    }

    async fn endpoint_with(
        head: u64,
        delay_ms: u64,
        owners_fn: fn(u64) -> Vec<Address>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let handler = move |axum::Json(req): axum::Json<Value>| async move {
            if delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or("");
            let asked = |p: &Value| -> u64 {
                match p.as_str() {
                    Some("latest") | None => head,
                    Some(h) => u64::from_str_radix(h.trim_start_matches("0x"), 16).unwrap_or(head),
                }
            };
            if method == "eth_call" || method == "eth_getCode" {
                // Both carry the block in the same position; one lookup.
                let at = asked(&req["params"][1]);
                if at > head {
                    return axum::Json(json!({"jsonrpc":"2.0","id":id,
                        "error":{"code":-32000,"message":"header not found"}}));
                }
                if method == "eth_getCode" {
                    return axum::Json(json!({"jsonrpc":"2.0","id":id,"result":"0x6080"}));
                }
                let input = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .unwrap_or("0x");
                let sel = &input[2..10.min(input.len())];
                let out = if sel == "a0e67e2b" {
                    alloy::hex::encode(owners_fn(at).abi_encode())
                } else if sel == "53e5d935" {
                    // The pinned factory's real creation code (a prediction is only
                    // made from it).
                    alloy::hex::encode(
                        alloy::primitives::Bytes::from(
                            alloy::hex::decode(
                                include_str!(
                                    "../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex"
                                )
                                .trim(),
                            )
                            .unwrap(),
                        )
                        .abi_encode(),
                    )
                } else {
                    alloy::hex::encode(alloy::primitives::U256::from(1u64).abi_encode())
                };
                return axum::Json(json!({"jsonrpc":"2.0","id":id,"result":format!("0x{out}")}));
            }
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_blockNumber" => json!(format!("0x{head:x}")),
                // The rail judges the head's own timestamp against the wall clock, so
                // this must track the test clock; a fixed constant would make every case
                // refuse as stale.
                "eth_getBlockByNumber" => {
                    let mut b =
                        alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                    b.header.inner.number = head;
                    b.header.inner.timestamp = u64::try_from(chrono::Utc::now().timestamp())
                        .unwrap()
                        .saturating_sub(TIP.saturating_sub(head) * BLOCK_S);
                    serde_json::to_value(b).unwrap()
                }
                _ => json!("0x1"),
            };
            axum::Json(json!({"jsonrpc":"2.0","id":id,"result":result}))
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, handle)
    }

    /// The same endpoint, with code only at `code_at` (any address when None).
    async fn endpoint_code_at(
        head: u64,
        delay_ms: u64,
        owners_fn: fn(u64) -> Vec<Address>,
        code_at: Option<Address>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let handler = move |axum::Json(req): axum::Json<Value>| async move {
            if delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or("");
            let asked = |p: &Value| -> u64 {
                match p.as_str() {
                    Some("latest") | None => head,
                    Some(h) => u64::from_str_radix(h.trim_start_matches("0x"), 16).unwrap_or(head),
                }
            };
            if method == "eth_call" || method == "eth_getCode" {
                // Both carry the block in the same position; one lookup.
                let at = asked(&req["params"][1]);
                if at > head {
                    return axum::Json(json!({"jsonrpc":"2.0","id":id,
                        "error":{"code":-32000,"message":"header not found"}}));
                }
                if method == "eth_getCode" {
                    let a: Address = req["params"][0]
                        .as_str()
                        .unwrap_or_default()
                        .parse()
                        .unwrap_or_default();
                    let code = if code_at.is_none_or(|c| c == a) {
                        "0x6080"
                    } else {
                        "0x"
                    };
                    return axum::Json(json!({"jsonrpc":"2.0","id":id,"result":code}));
                }
                let input = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .unwrap_or("0x");
                let sel = &input[2..10.min(input.len())];
                let out = if sel == "a0e67e2b" {
                    alloy::hex::encode(owners_fn(at).abi_encode())
                } else if sel == "53e5d935" {
                    // The pinned factory's real creation code (a prediction is only
                    // made from it).
                    alloy::hex::encode(
                        alloy::primitives::Bytes::from(
                            alloy::hex::decode(
                                include_str!(
                                    "../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex"
                                )
                                .trim(),
                            )
                            .unwrap(),
                        )
                        .abi_encode(),
                    )
                } else {
                    alloy::hex::encode(alloy::primitives::U256::from(1u64).abi_encode())
                };
                return axum::Json(json!({"jsonrpc":"2.0","id":id,"result":format!("0x{out}")}));
            }
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_blockNumber" => json!(format!("0x{head:x}")),
                // The rail judges the head's own timestamp against the wall clock, so
                // this must track the test clock; a fixed constant would make every case
                // refuse as stale.
                "eth_getBlockByNumber" => {
                    let mut b =
                        alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                    b.header.inner.number = head;
                    b.header.inner.timestamp = u64::try_from(chrono::Utc::now().timestamp())
                        .unwrap()
                        .saturating_sub(TIP.saturating_sub(head) * BLOCK_S);
                    serde_json::to_value(b).unwrap()
                }
                _ => json!("0x1"),
            };
            axum::Json(json!({"jsonrpc":"2.0","id":id,"result":result}))
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, handle)
    }

    /// A timestamp inside the window still admits a head a few blocks behind the
    /// tip, and an owner removed in those seconds is invisible. A height below one
    /// already proven to exist on this chain cannot be the tip. This does not close
    /// the first read of a session, which is why the removal test below stays
    /// ignored; it closes every read after one.
    /// A Safe an earlier release created for this operator (agent-owned, then handed
    /// over) is still recognised, and its setup still reads as done. The install's
    /// own receipts say it has that Safe (`with_earlier_safes`); a contract a
    /// stranger put at that address on a network this install never set up is never
    /// adopted, and one still the agent's isn't done.
    #[tokio::test]
    async fn a_safe_set_up_by_an_earlier_release_is_still_recognised() {
        let code = alloy::hex::decode(
            include_str!("../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex").trim(),
        )
        .unwrap();
        let legacy = crate::onboard::deploy::legacy_operator_safe(&code, operator());
        assert_ne!(legacy, seed().predict(&code));
        let upgraded = seed().with_earlier_safes([legacy]);
        assert_eq!(upgraded.predict(&code), legacy);
        let (url, _h) =
            endpoint_code_at(TIP, 0, |_| vec![Address::repeat_byte(0xA1)], Some(legacy)).await;
        let p = provider_over(&url, &url);
        let deployed = super::chain_says(
            &p,
            super::QuickSetupState::SafeDeployed,
            Some(&upgraded),
            "legacy-safe",
        )
        .await;
        assert_eq!(deployed, super::ChainSays::Present(legacy), "{deployed:?}");
        let owned = super::chain_says(
            &p,
            super::QuickSetupState::OwnershipTransferred,
            Some(&upgraded),
            "legacy-safe",
        )
        .await;
        assert!(
            matches!(owned, super::ChainSays::OwnerSet { ref owners, threshold: 1 } if owners == &vec![Address::repeat_byte(0xA1)]),
            "{owned:?}"
        );
        // A fresh install never takes the earlier address, even with a
        // contract there.
        let fresh = super::chain_says(
            &p,
            super::QuickSetupState::SafeDeployed,
            Some(&seed()),
            "legacy-safe",
        )
        .await;
        assert_eq!(fresh, super::ChainSays::Absent, "{fresh:?}");
        // Created the earlier way but still the agent's: not done yet.
        let (agents, _a) = endpoint_code_at(TIP, 0, |_| vec![operator()], Some(legacy)).await;
        let pending = super::chain_says(
            &provider_over(&agents, &agents),
            super::QuickSetupState::SafeDeployed,
            Some(&upgraded),
            "legacy-agents",
        )
        .await;
        assert_eq!(pending, super::ChainSays::Absent, "{pending:?}");
        // Nothing at either address: still absent.
        let (none, _n) =
            endpoint_code_at(TIP, 0, |_| vec![], Some(Address::repeat_byte(0x99))).await;
        let absent = super::chain_says(
            &provider_over(&none, &none),
            super::QuickSetupState::SafeDeployed,
            Some(&upgraded),
            "legacy-none",
        )
        .await;
        assert_eq!(absent, super::ChainSays::Absent, "{absent:?}");
    }

    #[tokio::test]
    async fn a_head_below_one_already_seen_on_this_chain_is_refused() {
        let key = "b2-floor";
        let (tip, _t) = endpoint(TIP, 0).await;
        let at_tip = super::chain_says(
            &provider_over(&tip, &tip),
            super::QuickSetupState::OwnershipTransferred,
            Some(&seed()),
            key,
        )
        .await;
        assert!(
            matches!(at_tip, super::ChainSays::OwnerSet { .. }),
            "the control must read the owner set at the tip: {at_tip:?}"
        );

        // Same chain, an endpoint ten blocks behind. Its timestamp is inside
        // the recency window, so this is exactly the case the clock lets past.
        let (behind, _b) = endpoint(TIP - 10, 0).await;
        let later = super::chain_says(
            &provider_over(&behind, &behind),
            super::QuickSetupState::OwnershipTransferred,
            Some(&seed()),
            key,
        )
        .await;
        let super::ChainSays::Unreadable { why, .. } = &later else {
            panic!("a head below one already seen was trusted to say who owns this Safe: {later:?}")
        };
        assert!(why.contains(&format!("block {}", TIP)), "{why}");
        assert!(why.contains("describes the past"), "{why}");

        // A fork restarted lower is the one legitimate step backwards, and it
        // is a deliberate act: after the reset the same endpoint is read.
        crate::chain::reset_head_floor(key);
        let after_reset = super::chain_says(
            &provider_over(&behind, &behind),
            super::QuickSetupState::OwnershipTransferred,
            Some(&seed()),
            key,
        )
        .await;
        assert!(
            matches!(after_reset, super::ChainSays::OwnerSet { .. }),
            "a deliberate reset must let a legitimately lower chain be read: {after_reset:?}"
        );
    }

    fn provider_over(primary: &str, secondary: &str) -> crate::chain::provider::RootProvider {
        crate::chain::provider::provider_from_endpoints(
            &[primary.to_owned(), secondary.to_owned()],
            "mainnet",
        )
        .unwrap()
    }

    fn inputs() -> super::QuickSetupInputs {
        serde_json::from_value(json!({"signers":[format!("{:#x}", signer())],"threshold":1}))
            .unwrap()
    }
    fn receipt() -> super::Receipt {
        serde_json::from_value(json!({
            "state":"ownership_transferred","chain":"mainnet",
            "expected_owners":{"signers":[format!("{:#x}", signer())],"threshold":1,
                               "operator":format!("{:#x}", operator())}}))
        .unwrap()
    }

    async fn observe(fresh_head: u64, stale_head: u64) -> super::ChainSays {
        // Fresh endpoint slow, lagging endpoint instant.
        let (fresh, _f) = endpoint(fresh_head, 400).await;
        let (stale, _s) = endpoint(stale_head, 0).await;
        let provider = provider_over(&fresh, &stale);
        super::chain_says(
            &provider,
            super::QuickSetupState::OwnershipTransferred,
            Some(&seed()),
            "b2-stale-add",
        )
        .await
    }

    /// The owner was added at 180. A lagging endpoint at 160 must not produce a
    /// clean verdict against the handover set.
    #[tokio::test]
    async fn a_stale_owner_read_does_not_produce_a_done_verdict() {
        let chain = observe(200, 160).await;
        let r = receipt();
        let verdict = super::step_verdict(
            (super::QuickSetupState::OwnershipTransferred, "mainnet"),
            Some(&r),
            &chain,
        );
        assert!(
            !matches!(verdict, super::StepVerdict::Done),
            "a lagging endpoint decided the height, and the rail called the step \
             Done against an owner set that is 20 blocks out of date: {chain:?}"
        );
    }

    /// The consequential half: the stale verdict must not become durable.
    #[tokio::test]
    async fn a_stale_owner_read_cannot_be_adopted_into_a_receipt() {
        let chain = observe(200, 160).await;
        let adopted = crate::onboard::evidence::ownership_receipt_to_adopt(
            None,
            &chain,
            "mainnet",
            operator(),
            Some(&inputs()),
        );
        assert!(
            adopted.is_none(),
            "a stale read was written into a receipt, so every later step now \
             trusts an owner set that is no longer on chain: {adopted:?}"
        );
    }

    /// The dangerous direction: a receipt written from a reading that still lists an
    /// owner who was removed asserts authority that no longer exists, and later steps
    /// trust it. Handover was to {signer, second}. `second` is removed at block 195.
    /// A lagging endpoint at 190 still lists them, which is exactly the recorded set,
    /// so the strict predicate is satisfied and the receipt adopts.
    #[ignore = "rc.30 DISCLOSED LIMITATION, not a fix target: twenty seconds of block time behind is inside the recency bound, so a receipt can still be written from a reading that lists a removed owner. This is the direction that matters — it asserts authority that does not exist, and persists — and it is the next release's starting point."]
    #[tokio::test]
    async fn a_receipt_is_never_written_from_a_reading_that_still_lists_a_removed_owner() {
        let (fresh, _f) = removal_endpoint(TIP, 400).await;
        let (stale, _s) = removal_endpoint(TIP - 10, 0).await;
        let provider = provider_over(&fresh, &stale);
        let chain = super::chain_says(
            &provider,
            super::QuickSetupState::OwnershipTransferred,
            Some(&seed()),
            "b2-stale-removal",
        )
        .await;
        let inputs: super::QuickSetupInputs = serde_json::from_value(json!({
            "signers":[format!("{:#x}", signer()), format!("{:#x}", added())],
            "threshold":1}))
        .unwrap();
        let adopted = crate::onboard::evidence::ownership_receipt_to_adopt(
            None,
            &chain,
            "mainnet",
            operator(),
            Some(&inputs),
        );
        assert!(
            adopted.is_none(),
            "a receipt was written recording {:#x} as an owner from a reading \
             taken before they were removed: the record now asserts authority \
             that does not exist, and later steps trust it: {adopted:?}",
            added()
        );
    }

    /// The owner set for the REMOVAL story: both are owners until block 195,
    /// after which `added` is gone.
    fn owners_after_removal(block: u64) -> Vec<Address> {
        if block >= 195 {
            vec![signer()]
        } else {
            vec![signer(), added()]
        }
    }

    async fn removal_endpoint(head: u64, delay_ms: u64) -> (String, tokio::task::JoinHandle<()>) {
        endpoint_with(head, delay_ms, owners_after_removal).await
    }

    /// Control: when both endpoints have caught up, the verdict must still be Done
    /// and the receipt must still adopt. The owner set is the handover set, unchanged
    /// since.
    fn owners_unchanged(_block: u64) -> Vec<Address> {
        vec![signer()]
    }

    #[tokio::test]
    async fn an_owner_set_both_endpoints_agree_on_is_still_done_and_still_adopts() {
        // Both at the tip: agreement in the ordinary case happens at the tip, and a
        // control must assert that, or it tests the staleness bound instead.
        let (a, _a) = endpoint_with(TIP, 400, owners_unchanged).await;
        let (b, _b) = endpoint_with(TIP, 0, owners_unchanged).await;
        let provider = provider_over(&a, &b);
        let chain = super::chain_says(
            &provider,
            super::QuickSetupState::OwnershipTransferred,
            Some(&seed()),
            "b2-agreeing-tip",
        )
        .await;
        let r = receipt();
        let verdict = super::step_verdict(
            (super::QuickSetupState::OwnershipTransferred, "mainnet"),
            Some(&r),
            &chain,
        );
        assert!(
            matches!(verdict, super::StepVerdict::Done),
            "agreeing endpoints report the recorded owner set: {chain:?} {verdict:?}"
        );
        assert!(
            crate::onboard::evidence::ownership_receipt_to_adopt(
                None,
                &chain,
                "mainnet",
                operator(),
                Some(&inputs()),
            )
            .is_some(),
            "agreeing endpoints must still adopt"
        );
    }
}

#[cfg(test)]
mod w5_gas_route_offer_tests {
    use super::*;

    fn needs(offer: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"address": "0x1111111111111111111111111111111111111111",
            "balance_wei": "0", "known_shortfall_wei": "1000000000000000",
            "status": "partial", "gas_route_offer": offer})
    }

    #[test]
    fn the_base_gas_route_is_offered_first_when_it_can_pay() {
        let ask = fund_the_operator_from(
            "hyperevm",
            &needs(serde_json::json!({"available": true, "from_chain": "base"})),
        );
        assert!(
            ask.starts_with("Orbit can cover this from the agent's own gas on Base"),
            "{ask}"
        );
        assert!(ask.contains("prepare_gas_route") && ask.contains("send_prepared_gas"));
        assert!(
            ask.contains("0.001 HYPE on HyperEVM"),
            "the direct ask stays: {ask}"
        );
        // The owner is asked for the one approval, not for the gas.
        assert!(ask.contains("Please send 0.001 HYPE on HyperEVM"), "{ask}");
        assert_eq!(
            gas_ask_for_the_owner(
                "hyperevm",
                &needs(serde_json::json!({"available": true, "from_chain": "base"}))
            ),
            None
        );
        let ask =
            fund_the_operator_from("hyperevm", &needs(serde_json::json!({"available": false})));
        assert!(!ask.contains("prepare_gas_route"), "{ask}");
        let mut funded = needs(serde_json::json!({"available": true, "from_chain": "base"}));
        funded["known_shortfall_wei"] = serde_json::json!("0");
        assert!(!fund_the_operator_from("hyperevm", &funded).contains("prepare_gas_route"));
    }

    /// The add-network stop names the route offer in plain words: the call, the one
    /// approval and what it covers, then setup again.
    #[test]
    fn the_add_network_stop_names_the_route_offer_and_its_one_approval() {
        let ask = fund_the_operator_from(
            "hyperevm",
            &needs(serde_json::json!({"available": true, "from_chain": "base",
                "next_call": "prepare_gas_route", "arguments": {"to_chain": "hyperevm"}})),
        );
        for part in [
            "`prepare_gas_route` with to_chain=hyperevm",
            "the amount",
            "network fees",
            "the reserve kept on Base",
            "the wallet that receives it",
            "`send_prepared_gas` only after they approve",
            "run `run_quick_setup` again",
        ] {
            assert!(ask.contains(part), "{part}: {ask}");
        }
        assert!(!ask.contains("Gas Top Up"), "no install is asked: {ask}");
    }

    /// No signed route for the pair keeps the direct sentence.
    #[test]
    fn without_a_signed_route_the_stop_is_the_direct_ask() {
        let ask = fund_the_operator_from(
            "hyperevm",
            &needs(serde_json::json!({"available": false, "reason": "no_signed_route"})),
        );
        assert!(
            ask.starts_with("Show tell_the_user") && ask.contains("0.001 HYPE on HyperEVM"),
            "{ask}"
        );
        assert!(!ask.contains("prepare_gas_route"), "{ask}");
    }

    /// A resumed setup checks the transfer already on its way.
    #[test]
    fn a_route_already_on_its_way_is_checked_not_planned_again() {
        let ask = fund_the_operator_from(
            "hyperevm",
            &needs(
                serde_json::json!({"available": false, "reason": "route_in_flight",
                "plan_id": "0xabc"}),
            ),
        );
        assert!(
            ask.contains("`get_gas_send_status` with plan_id=0xabc"),
            "{ask}"
        );
        assert!(!ask.contains("prepare_gas_route"), "{ask}");
    }
}

#[cfg(all(test, feature = "write"))]
mod mandate_step_tests {
    use super::*;
    use crate::onboard::corridor::MandateNeed;

    fn skipped_reason(d: &SkipDecision) -> Option<String> {
        match d.verdict_for(QuickSetupState::MandateSigned) {
            Some(StepVerdict::Skipped { reason }) => Some(reason),
            _ => None,
        }
    }

    /// With no covering mandate, the mandate step is skipped only when the recorded
    /// selection needs none; a venue/perps selection stops at it, in the same session
    /// as the setup batch.
    #[test]
    fn the_mandate_step_runs_only_when_the_selection_needs_one() {
        assert!(
            skipped_reason(&SkipDecision::from_mandate(None, "base", MandateNeed::None)).is_some()
        );
        assert!(
            SkipDecision::from_mandate(None, "base", MandateNeed::Required)
                .verdict_for(QuickSetupState::MandateSigned)
                .is_none(),
            "nothing forced: the step runs and the run stops for a person"
        );
    }

    /// A bridge lane alone offers the mandate: the step does not stop the run, and
    /// its row says the owner can set limits now or at the first move between
    /// networks.
    #[test]
    fn a_lane_only_selection_offers_the_mandate_without_stopping() {
        let reason = skipped_reason(&SkipDecision::from_mandate(
            None,
            "base",
            MandateNeed::Offered,
        ))
        .expect("an offer never stops the run");
        assert_eq!(reason, crate::onboard::corridor::mandate_offer_line());
    }

    /// A Safe configured under its own name (not `<chain>-safe`) is covered when the
    /// run passes that name.
    #[test]
    fn a_mandate_covering_a_safe_with_its_own_name_skips_the_step() {
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "1000".into(),
            risk: crate::policy::profile::RiskTier::Balanced,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut doc = crate::policy::profile::derive(&profile, vec!["treasury".into()], 1).unwrap();
        doc.mandate.activated_at = Some("2026-10-10T00:00:00Z".into());
        let covered = SkipDecision::from_mandate_for(
            Some(&doc),
            "base",
            Some("treasury"),
            MandateNeed::Required,
            None,
        );
        assert!(skipped_reason(&covered).is_some_and(|r| r.contains("already covers")));
        assert!(
            SkipDecision::from_mandate(Some(&doc), "base", MandateNeed::Required)
                .verdict_for(QuickSetupState::MandateSigned)
                .is_none(),
            "without the name, the step stays owed (fail safe)"
        );
        assert!(
            SkipDecision::from_mandate_for(
                Some(&doc),
                "base",
                Some("other"),
                MandateNeed::Required,
                None
            )
            .verdict_for(QuickSetupState::MandateSigned)
            .is_none(),
            "a Safe the document does not name is not covered"
        );
    }

    /// The runner passes the CHAIN; the mandate names the configured Safe
    /// (`<chain>-safe`). A signed mandate covering that Safe must skip the
    /// step, or a resumed run would stop at a ceremony already done.
    #[test]
    fn a_mandate_covering_the_chains_safe_skips_the_step() {
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "1000".into(),
            risk: crate::policy::profile::RiskTier::Balanced,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut doc =
            crate::policy::profile::derive(&profile, vec!["base-safe".into()], 1).unwrap();
        doc.mandate.activated_at = Some("2026-10-10T00:00:00Z".into());
        let reason = skipped_reason(&SkipDecision::from_mandate(
            Some(&doc),
            "base",
            MandateNeed::Required,
        ))
        .expect("covered");
        assert!(reason.contains("already covers"), "{reason}");
        assert!(
            SkipDecision::from_mandate(Some(&doc), "hyperevm", MandateNeed::Required)
                .verdict_for(QuickSetupState::MandateSigned)
                .is_none(),
            "a Safe the document does not name is not covered"
        );
    }
}

#[cfg(test)]
mod module_receipt_source {
    use super::*;
    use crate::chain::module_factory::{BASE_MODULE_FACTORY, MAKINA_FACTORY_V2, ModuleSource};
    use crate::onboard::setup_batch::ModuleCreation;
    use alloy::primitives::{Address, B256};

    const MODULE: Address = Address::repeat_byte(0x11);

    /// A receipt with no module source key reads as the Makina factory with salt 0,
    /// so existing Safes' module evidence is unchanged.
    #[test]
    fn an_old_receipt_is_the_makina_factory_with_salt_0() {
        let old = module_in_owner_batch_receipt("base", MODULE, Some(7));
        assert!(!old.detail.contains_key(MODULE_SOURCE_KEY));
        assert_eq!(
            recorded_module_creation(&old, 8453),
            Ok(ModuleCreation {
                source: ModuleSource::MakinaFactory {
                    factory: BASE_MODULE_FACTORY
                },
                salt: B256::ZERO,
            })
        );
    }

    #[test]
    fn a_new_receipt_reads_back_its_source_and_salt() {
        for creation in [
            ModuleCreation::makina(8453).unwrap(),
            ModuleCreation {
                source: ModuleSource::OrbitProvider {
                    provider: crate::chain::module_factory::ORBIT_PROVIDER,
                    factory: MAKINA_FACTORY_V2,
                },
                salt: B256::with_last_byte(2),
            },
        ] {
            let r = module_in_owner_batch_receipt_for("base", MODULE, None, &creation);
            assert_eq!(r.actual, Some(MODULE));
            // Survives the store's JSON round trip.
            let r: Receipt = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            assert_eq!(recorded_module_creation(&r, 8453), Ok(creation));
        }
    }

    /// A receipt naming any other provider fails closed.
    #[test]
    fn a_receipt_naming_another_provider_is_refused() {
        let r = module_in_owner_batch_receipt_for(
            "base",
            MODULE,
            None,
            &ModuleCreation {
                source: ModuleSource::OrbitProvider {
                    provider: Address::repeat_byte(0xF0),
                    factory: MAKINA_FACTORY_V2,
                },
                salt: B256::ZERO,
            },
        );
        let err = recorded_module_creation(&r, 8453).unwrap_err();
        assert!(err.contains("not Orbit's module provider"), "{err}");
    }

    /// Fail closed: a source this build can't read is an error, not Makina.
    #[test]
    fn an_unreadable_recorded_source_is_refused() {
        let mut r = module_in_owner_batch_receipt_for(
            "base",
            MODULE,
            None,
            &ModuleCreation::makina(8453).unwrap(),
        );
        r.detail
            .insert(MODULE_SOURCE_KEY.into(), "somewhere_else".into());
        assert!(recorded_module_creation(&r, 8453).is_err());

        let mut r = module_in_owner_batch_receipt_for(
            "base",
            MODULE,
            None,
            &ModuleCreation::makina(8453).unwrap(),
        );
        r.detail.insert(
            MODULE_SOURCE_ADDRESS_KEY.into(),
            format!("{:?}", Address::repeat_byte(0x99)),
        );
        let err = recorded_module_creation(&r, 8453).unwrap_err();
        assert!(err.contains("not a known module factory"), "{err}");
    }

    #[test]
    fn the_recorded_creation_is_found_only_for_its_own_module() {
        let dir = tempfile::tempdir().unwrap();
        let creation = ModuleCreation::makina(8453).unwrap();
        Store::new(dir.path().join("quick-setup"))
            .put(&module_in_owner_batch_receipt_for(
                "base", MODULE, None, &creation,
            ))
            .unwrap();
        assert_eq!(
            recorded_module_creation_for(dir.path(), "base", MODULE),
            Some(Ok(creation))
        );
        assert_eq!(
            recorded_module_creation_for(dir.path(), "base", Address::repeat_byte(0x22)),
            None
        );
    }
}

#[cfg(test)]
mod salt_slot_security {
    use super::*;
    use crate::chain::module_factory::{MAKINA_FACTORY_V2, ModuleSource, SaltSlot};
    use crate::onboard::setup_batch::ModuleCreation;
    use alloy::primitives::{Address, B256};

    const MODULE: Address = Address::repeat_byte(0x11);

    fn orbit() -> ModuleSource {
        ModuleSource::OrbitProvider {
            provider: Address::repeat_byte(0xF0),
            factory: MAKINA_FACTORY_V2,
        }
    }

    /// No receipt names it: occupied, whatever the chain says (no read).
    #[test]
    fn code_no_receipt_names_is_skipped() {
        assert_eq!(salt_slot(false, false, None), Ok(SaltSlot::Occupied));
        assert_eq!(
            salt_slot(false, false, Some(Ok(true))),
            Ok(SaltSlot::Occupied)
        );
    }

    /// The receipt alone is never proof: named but not genuine is occupied; named
    /// and genuine is reused; an unanswered read refuses.
    #[test]
    fn a_named_module_is_reused_only_when_genuine() {
        assert_eq!(
            salt_slot(false, true, Some(Ok(true))),
            Ok(SaltSlot::ThisSafes)
        );
        assert_eq!(
            salt_slot(false, true, Some(Ok(false))),
            Ok(SaltSlot::Occupied)
        );
        assert_eq!(salt_slot(false, true, None), Ok(SaltSlot::Occupied));
        assert!(salt_slot(false, true, Some(Err("x".into()))).is_err());
        assert_eq!(salt_slot(true, true, None), Ok(SaltSlot::Empty));
    }

    #[test]
    fn a_receipt_names_only_its_exact_address_source_and_salt() {
        let creation = ModuleCreation {
            source: orbit(),
            salt: B256::with_last_byte(1),
        };
        let r = Some((MODULE, creation));
        assert!(recorded_names(r, MODULE, orbit(), creation.salt));
        assert!(!recorded_names(
            r,
            Address::repeat_byte(0x22),
            orbit(),
            creation.salt
        ));
        assert!(!recorded_names(r, MODULE, orbit(), B256::ZERO));
        let other = ModuleSource::OrbitProvider {
            provider: Address::repeat_byte(0xF1),
            factory: MAKINA_FACTORY_V2,
        };
        assert!(!recorded_names(r, MODULE, other, creation.salt));
        assert!(!recorded_names(None, MODULE, orbit(), creation.salt));
    }
}

#[cfg(test)]
mod module_landing_after_the_batch {
    use super::*;

    /// Post-exec: the batch enabled the predicted address and nothing was
    /// created there: NOT done, with the fix.
    #[test]
    fn an_enabled_empty_predicted_address_is_not_done_with_the_fix() {
        assert_eq!(
            module_landing_problem(false, Ok(true), None),
            Landing::NotLanded
        );
        // The occupied answer names no culprit.
        assert!(MODULE_OCCUPIED.contains(
            "This wallet's planned module address already holds a contract that isn't switched on for this wallet; Orbit will use the next address."
                .trim_start_matches('T')
        ));
        assert!(!MODULE_OCCUPIED.contains("another module"));
        assert!(MODULE_NOT_LANDED.starts_with("Setup isn't finished"));
        assert!(MODULE_NOT_LANDED.contains("disableModule"));
        assert!(MODULE_NOT_LANDED.contains("prepare setup again"));
    }

    #[test]
    fn an_enabled_module_that_is_not_this_safes_is_not_done() {
        assert_eq!(
            module_landing_problem(true, Ok(true), Some(Ok(false))),
            Landing::NotLanded
        );
    }

    /// A module at the planned address the Safe hasn't enabled was not made
    /// by its atomic batch, even when it reads as genuine (a role-2 squat).
    #[test]
    fn code_the_safe_has_not_enabled_is_occupied() {
        assert_eq!(
            module_landing_problem(true, Ok(false), Some(Ok(true))),
            Landing::Occupied
        );
        assert_eq!(
            module_landing_problem(true, Ok(false), Some(Ok(false))),
            Landing::Occupied
        );
    }

    #[test]
    fn waiting_or_landed_is_fine() {
        assert_eq!(
            module_landing_problem(false, Ok(false), None),
            Landing::Fine
        );
        assert_eq!(
            module_landing_problem(true, Ok(true), Some(Ok(true))),
            Landing::Fine
        );
    }

    /// An unread fact is not done ("couldn't check").
    #[test]
    fn an_unread_fact_is_could_not_check() {
        assert!(matches!(
            module_landing_problem(false, Err("x".into()), None),
            Landing::CouldNotCheck(_)
        ));
        assert!(matches!(
            module_landing_problem(true, Ok(true), Some(Err("x".into()))),
            Landing::CouldNotCheck(_)
        ));
    }
}

#[cfg(test)]
mod module_replan {
    use super::*;

    /// The re-plan after a MODULE_UPDATED refusal: never executed, so it may
    /// be planned again.
    #[test]
    fn a_never_executed_module_is_planned_again() {
        assert_eq!(replan_decision(true, Ok(true), Ok(false)), Ok(()));
    }

    /// An enabled old address is refused, with the fix, until the owners
    /// disable it; after that the same re-plan applies.
    #[test]
    fn an_enabled_old_address_waits_until_it_is_disabled() {
        assert_eq!(
            replan_decision(true, Ok(true), Ok(true)),
            Err(MODULE_NOT_LANDED.to_string())
        );
        assert_eq!(replan_decision(true, Ok(true), Ok(false)), Ok(()));
    }

    #[test]
    fn an_executed_module_is_never_planned_again() {
        assert!(replan_decision(false, Ok(true), Ok(false)).is_err());
        assert!(replan_decision(true, Ok(false), Ok(true)).is_err());
    }

    /// Code at the planned address that the Safe doesn't have enabled was
    /// not made by its (atomic) batch: someone occupied it; planned again.
    #[test]
    fn an_occupied_planned_address_is_planned_again() {
        assert_eq!(replan_decision(true, Ok(false), Ok(false)), Ok(()));
    }

    #[test]
    fn an_unread_fact_refuses() {
        let e = replan_decision(true, Err("timeout".into()), Ok(false)).unwrap_err();
        assert!(e.starts_with(MODULE_REPLAN_UNREAD), "{e}");
        assert!(replan_decision(true, Ok(true), Err("timeout".into())).is_err());
    }
}

#[cfg(test)]
mod default_path_is_v018 {
    use super::*;
    use crate::chain::module_factory::{MAKINA_FACTORY_V2, ModuleSource};
    use crate::onboard::setup_batch::ModuleCreation;
    use alloy::primitives::{Address, B256};

    const MODULE: Address = Address::repeat_byte(0x11);

    fn makina() -> ModuleSource {
        ModuleSource::makina_for_chain(8453).unwrap()
    }
    fn orbit() -> ModuleSource {
        ModuleSource::OrbitProvider {
            provider: Address::repeat_byte(0xF0),
            factory: MAKINA_FACTORY_V2,
        }
    }

    /// The receipts the Makina-factory path writes read back unchanged.
    #[test]
    fn old_fixtures_read_as_v018() {
        // The module receipt the Makina path writes, key for key.
        let r = module_in_owner_batch_receipt("base", MODULE, Some(7));
        assert_eq!(
            r.detail.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["deploy_block", IN_OWNER_BATCH_KEY, SKIPPED_DETAIL_KEY]
        );
        assert!(!is_orbit_provider_receipt(&r));
        let old = recorded_module_creation(&r, 8453).map(|c| (c, r.actual));
        // A Makina-source receipt, chain on Makina: re-predicted from the chain.
        assert_eq!(
            module_read_plan(Some(old.clone()), Some(makina())),
            ModuleRead::V018
        );
        // No receipt, chain on Makina: adopted from the chain.
        assert_eq!(module_read_plan(None, Some(makina())), ModuleRead::V018);
        // An unmeasured chain: the Makina path.
        assert_eq!(module_read_plan(None, None), ModuleRead::V018);
        // A Makina receipt on a chain switched since: its recorded source.
        assert_eq!(
            module_read_plan(Some(old), Some(orbit())),
            ModuleRead::Recorded(ModuleCreation {
                source: makina(),
                salt: B256::ZERO
            })
        );
    }

    #[test]
    fn only_orbit_provider_receipts_take_the_new_paths() {
        let c = ModuleCreation {
            source: orbit(),
            salt: B256::with_last_byte(1),
        };
        let r = module_in_owner_batch_receipt_for("base", MODULE, None, &c);
        assert!(is_orbit_provider_receipt(&r));
        assert_eq!(
            module_read_plan(Some(Ok((c, Some(MODULE)))), Some(orbit())),
            ModuleRead::ReceiptAddress(MODULE)
        );
        assert_eq!(
            module_read_plan(None, Some(orbit())),
            ModuleRead::NotAdopted
        );
        assert_eq!(
            module_read_plan(Some(Err("x".into())), Some(makina())),
            ModuleRead::Unreadable("x".into())
        );
    }
}

/// A receipt records the salts skipped as taken.
#[cfg(test)]
mod skipped_salts_tests {
    use super::*;
    use crate::chain::module_factory::{
        MAKINA_FACTORY_V2, ModuleSource, ORBIT_PROVIDER, module_salt,
    };

    fn receipt(n: u8) -> Receipt {
        module_in_owner_batch_receipt_for(
            "base",
            alloy::primitives::Address::repeat_byte(1),
            None,
            &crate::onboard::setup_batch::ModuleCreation {
                source: ModuleSource::OrbitProvider {
                    provider: ORBIT_PROVIDER,
                    factory: MAKINA_FACTORY_V2,
                },
                salt: module_salt(n),
            },
        )
    }

    #[test]
    fn the_receipt_lists_the_salts_skipped_as_taken() {
        assert_eq!(
            receipt(2).detail.get(MODULE_SALTS_SKIPPED_KEY).unwrap(),
            "0,1"
        );
        assert_eq!(
            receipt(1).detail.get(MODULE_SALTS_SKIPPED_KEY).unwrap(),
            "0"
        );
        assert!(!receipt(0).detail.contains_key(MODULE_SALTS_SKIPPED_KEY));
        // Still read back as the same creation.
        assert_eq!(
            recorded_module_creation(&receipt(2), 8453).unwrap().salt,
            module_salt(2)
        );
    }
}

/// Another wallet's re-plan marker and history never ride onto this wallet's
/// receipt.
#[cfg(test)]
mod carried_keys_tests {
    use super::*;
    use alloy::primitives::Address;

    #[test]
    fn only_this_safes_markers_are_carried() {
        let a = Address::repeat_byte(0xa0);
        let b = Address::repeat_byte(0xb0);
        let mut r = module_in_owner_batch_receipt("base", Address::repeat_byte(1), None);
        r.detail
            .insert(MODULE_REPLAN_PENDING_KEY.into(), "0xold".into());
        r.detail
            .insert(MODULE_REPLANNED_FROM_KEY.into(), "0xold".into());
        // No owner recorded: nothing carried.
        assert!(carried_replan_keys(&r, b).is_empty());
        r.detail.insert(MODULE_SAFE_KEY.into(), format!("{a:?}"));
        assert!(
            carried_replan_keys(&r, b).is_empty(),
            "A's markers never reach B"
        );
        assert_eq!(carried_replan_keys(&r, a).len(), 2, "A keeps its own");
    }
}

/// Before a Safe is created the agent's wallet must hold what its sends really cost: base fee and
/// tip. `eth_gasPrice` alone let a wallet pass that couldn't pay once people paid tips.
#[cfg(test)]
mod operator_funding_tip_tests {
    use super::{OperatorFunding, operator_funding};
    use alloy::primitives::{Address, U256};
    use alloy::providers::{Provider as _, ProviderBuilder, mock::Asserter};

    async fn judged(balance: U256, tip: u64) -> OperatorFunding {
        let a = Asserter::new();
        a.push_success(&balance);
        a.push_success(&U256::from(100_000_000u64));
        a.push_success(
            &serde_json::json!({"oldestBlock": "0x1", "gasUsedRatio": [0.5],
            "baseFeePerGas": ["0x5f5e100", "0x5f5e100"], "reward": [[format!("{tip:#x}")]]}),
        );
        let p = ProviderBuilder::default().connect_mocked_client(a).erased();
        operator_funding(&p, Address::repeat_byte(1)).await
    }

    #[tokio::test]
    async fn a_wallet_that_only_covers_the_base_fee_is_short_when_tips_are_paid() {
        let (enough, _) = crate::onboard::funding::reserves(100_000_000).unwrap();
        assert_eq!(judged(enough, 0).await, OperatorFunding::Funded(enough));
        assert_eq!(
            judged(enough, 2_000_000_000).await,
            OperatorFunding::Unfunded
        );
        let (more, _) = crate::onboard::funding::reserves(2_100_000_000).unwrap();
        assert_eq!(
            judged(more, 2_000_000_000).await,
            OperatorFunding::Funded(more)
        );
    }
}
