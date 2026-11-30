//! Gather the facts the driver decides on. Impure: chain, tx-service, receipts.
//! Policy lives in [`super::quick_setup::step_verdict`] and
//! [`super::driver::next_action`]. A tx-service that did not answer is
//! `Unreadable`, never `Absent`.

use alloy::primitives::Address;

use super::proposer::DelegatePresence;
use super::quick_setup::{
    ChainSays, ExpectedOwners, QuickSetupInputs, QuickSetupState, Receipt, StepVerdict, Store,
    chain_says_with_code, factory_creation_code, step_verdict,
};

/// A tx-service delegate answer, in the vocabulary the verdict speaks.
///
/// The receipt written by `PROPOSER_SET` must record the operator as its `actual`
/// to agree with a `Present`; that coupling is why this lives in one function.
pub fn delegate_presence_as_chain_says(presence: DelegatePresence, operator: Address) -> ChainSays {
    match presence {
        DelegatePresence::Registered => ChainSays::Present(operator),
        DelegatePresence::Absent => ChainSays::Absent,
        DelegatePresence::Unasked(why) => ChainSays::unreadable_by_curator(why),
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook: runs once between the up-front reads and the loop, where a
    /// receipt written by a confirming deployment can land.
    pub(crate) static AFTER_EARLY_READS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

/// Ask about every step and produce the verdict list.
///
/// `safe` is the Safe this run is building; when it is not yet known the delegate
/// question becomes `Unreadable` rather than `Absent`.
///
/// A store read that fails becomes `Unknown` for that step without consulting the
/// chain: an unreadable receipt is not "no receipt".
pub async fn gather(
    provider: &crate::chain::provider::RootProvider,
    _http: &reqwest::Client,
    store: &Store,
    chain_id: u64,
    chain_name: &str,
    operator: Address,
    safe: Option<Address>,
    skip: &super::quick_setup::SkipDecision,
) -> Vec<(QuickSetupState, StepVerdict)> {
    let http = &super::service_reads::Client::for_state(store.state_dir());
    let mut out = Vec::with_capacity(QuickSetupState::ORDER.len());

    // The on-chain steps (Safe, module, ownership) and the owner-batch-landed check
    // are independent reads of this chain, asked up front with the factory's
    // creation code read once. The loop judges them in order; when it writes a
    // receipt a later read depends on, the dependent up-front answers are dropped
    // and asked again in order.
    let walled_required = |state: QuickSetupState, receipt: Option<&Receipt>| {
        state == QuickSetupState::ModuleDeployed
            && receipt.is_none_or(|r| {
                r.detail
                    .get(crate::chain::module_factory::WALLED_RECEIPT_KEY)
                    .is_some_and(|v| v == "WALLED")
            })
    };
    let chain_reads = Box::pin(async {
        let wanted: Vec<(QuickSetupState, Option<Receipt>)> = QuickSetupState::ORDER
            .into_iter()
            .filter(|s| s.is_chain_addressable())
            .filter(|s| skip.verdict_for(*s).is_none())
            .filter_map(|s| store.get(chain_name, s).ok().map(|r| (s, r)))
            .collect();
        let Ok(seed) = super::quick_setup::recorded_seed(store, chain_name, operator) else {
            return Vec::new();
        };
        if wanted.is_empty() {
            return Vec::new();
        }
        // The creation code once, and the module step's clone target once, one
        // request at a time so a page load never crowds the watchdog's polls.
        let module_wanted = wanted
            .iter()
            .any(|(s, _)| *s == QuickSetupState::ModuleDeployed);
        let code =
            crate::read_timing::timed("qs_creation_code", factory_creation_code(provider)).await;
        let target = if module_wanted && seed.is_some() {
            // A module recorded with a source is predicted from that source, not the chain's current one.
            let recorded = wanted
                .iter()
                .find(|(s, _)| *s == QuickSetupState::ModuleDeployed)
                .and_then(|(_, r)| r.as_ref())
                .and_then(|r| super::quick_setup::recorded_module_creation(r, chain_id).ok());
            Some(match recorded {
                Some(creation) => {
                    super::quick_setup::module_clone_target_for(provider, creation.source).await
                }
                None => super::quick_setup::module_clone_target(provider).await,
            })
        } else {
            None
        };
        let mut answers = Vec::with_capacity(wanted.len());
        for (state, receipt) in &wanted {
            let says = chain_says_with_code(
                provider,
                *state,
                seed.as_ref(),
                chain_name,
                &code,
                target.as_ref(),
                receipt.as_ref(),
            )
            .await;
            let walled = match (&says, walled_required(*state, receipt.as_ref())) {
                (ChainSays::Present(module), true) => {
                    Some(crate::chain::module_factory::verify_walled(provider, *module).await)
                }
                _ => None,
            };
            answers.push((*state, receipt.clone(), says, walled));
        }
        answers
    });
    let landed_read = Box::pin(async {
        let module = store
            .get(chain_name, QuickSetupState::ModuleDeployed)
            .ok()
            .flatten()
            .and_then(|r| r.actual);
        match (safe, module) {
            (Some(safe), Some(module))
                if skip.verdict_for(QuickSetupState::BatchProposed).is_none()
                    && matches!(
                        store.get(chain_name, QuickSetupState::BatchProposed),
                        Ok(None)
                    ) =>
            {
                Some((
                    module,
                    crate::read_timing::timed(
                        "qs_batch_landed",
                        onboarding_batch_landed(provider, safe, module, operator),
                    )
                    .await,
                ))
            }
            _ => None,
        }
    });
    // One after the other on the chain's endpoint (see above).
    let mut prefetched = chain_reads.await;
    let mut early_landed = landed_read.await;
    #[cfg(test)]
    AFTER_EARLY_READS.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
    // Receipts this loop wrote. The seed the on-chain steps predict from reads
    // the Safe-deployed receipts; the batch check reads the module receipt.
    let mut wrote: Vec<QuickSetupState> = Vec::new();

    for state in QuickSetupState::ORDER {
        if state == QuickSetupState::Complete {
            continue;
        }
        // The recovery backup never holds the operator step; it is asked once setup
        // is done (`recovery::status.ask_after_setup`).

        // Asked before the receipt and the chain, as `step_verdict` does for a recorded
        // skip: a step that is not going to run has nothing on chain to find.
        if state == QuickSetupState::ProposerSet
            && let Some(v) = owner_export_verdict(store.state_dir(), chain_name, safe, &out)
        {
            out.push((state, v));
            continue;
        }
        // The proposal key is not this setup's question once the setup batch landed,
        // or on the owner page (the key is asked at the first later change that goes
        // to the Safe app). Asked before any service read.
        if state == QuickSetupState::ProposerSet
            && let Some(v) = proposer_not_needed(ProposerFacts {
                proposer_receipt: !matches!(store.get(chain_name, state), Ok(None)),
                batch_landed: matches!(
                    store.get(chain_name, QuickSetupState::BatchProposed),
                    Ok(Some(_))
                ) || early_landed
                    .as_ref()
                    .is_some_and(|(_, landed)| *landed == Some(true)),
                owner_page: super::surface::load(store.state_dir())
                    == Some(super::surface::Surface::Wizard),
                deployed: safe_and_module_ready(safe, &out),
            })
        {
            out.push((state, v));
            continue;
        }
        if let Some(v) = skip.verdict_for(state) {
            out.push((state, v));
            continue;
        }

        let mut receipt = match store.get(chain_name, state) {
            Ok(r) => r,
            Err(e) => {
                out.push((
                    state,
                    StepVerdict::Unknown {
                        why: format!(
                            "the receipt for {} could not be read, so whether it happened is \
                             unknown (NOT 'it did not'): {e}",
                            state.label()
                        ),
                        // A file in the reader's own state directory, which `Store::get`
                        // tells them to delete deliberately: their move.
                        actor: crate::onboard::driver_api::Actor::User,
                    },
                ));
                continue;
            }
        };

        let mut owner_facts: Option<super::proposer::OwnerFacts> = None;
        let mut early_walled: Option<Result<(), String>> = None;
        let mut chain = match state {
            QuickSetupState::ProposerSet => match safe {
                // Indexing first, as the runner asks it: only asking the delegate list
                // gives "absent" for a Safe the service has never heard of, which reads
                // as "register it" while the runner says "wait".
                Some(safe) => match super::propose::safe_is_indexed(http, chain_id, safe).await {
                    super::propose::SafeIndexing::NotYet => {
                        ChainSays::unreadable_by_curator(format!(
                            "{}{safe} yet, so whether the operator is a \
                         registered proposer for it cannot be answered — this is a WAIT, not a \
                         no; the Safe exists on chain and the service will catch up",
                            super::service_reads::NOT_INDEXED_PREFIX
                        ))
                    }
                    super::propose::SafeIndexing::Unasked(why) => {
                        ChainSays::unreadable_by_curator(why)
                    }
                    super::propose::SafeIndexing::Indexed => {
                        // The Safe's propose-only key when Orbit holds one; the operator
                        // for a Safe approved before it.
                        let delegate = super::proposer_key::delegate_for(
                            store.state_dir(),
                            chain_id,
                            safe,
                            operator,
                        );
                        let read = super::proposer::delegate_is_registered_by_current_owner(
                            provider, http, chain_id, safe, delegate,
                        )
                        .await;
                        owner_facts = read.owners;
                        delegate_presence_as_chain_says(read.presence, delegate)
                    }
                },
                None => ChainSays::unreadable_by_user(
                    "the Safe has not been deployed yet, so there is no Safe to ask the \
                     tx-service about a delegate for"
                        .into(),
                ),
            },
            _ => {
                // The Safe is predicted from the recorded owner wallets; an unreadable or
                // invalid record is said, not guessed. The early chain answer stands only
                // for the receipt it was read beside: after a receipt written since, the
                // chain is read again.
                let early = prefetched
                    .iter()
                    .position(|(s, _, _, _)| *s == state)
                    .map(|i| prefetched.swap_remove(i))
                    .filter(|(_, snapshot, _, _)| *snapshot == receipt)
                    .filter(|_| !wrote.contains(&QuickSetupState::SafeDeployed));
                match early {
                    Some((_, _, says, walled)) => {
                        early_walled = walled;
                        says
                    }
                    None => match super::quick_setup::recorded_seed(store, chain_name, operator) {
                        Ok(seed) => {
                            super::quick_setup::chain_says_after_receipt(
                                provider,
                                state,
                                seed.as_ref(),
                                chain_name,
                                receipt.as_ref(),
                            )
                            .await
                        }
                        Err(why) => ChainSays::unreadable_by_user(why),
                    },
                }
            }
        };

        // New deployments (including a confirmed send whose receipt was lost) must
        // read back WALLED; existing receipts are not migrated.
        let require_walled = walled_required(state, receipt.as_ref());
        if require_walled
            && let ChainSays::Present(module) = chain
            && let Err(why) = match early_walled.take() {
                Some(read) => read,
                None => {
                    crate::read_timing::timed(
                        "qs_walled",
                        crate::chain::module_factory::verify_walled(provider, module),
                    )
                    .await
                }
            }
        {
            chain = ChainSays::unreadable_by_user(why);
        }
        // CREATE2 Present without a file: write the receipt we just adopted.
        if receipt.is_none()
            && matches!(
                state,
                QuickSetupState::SafeDeployed | QuickSetupState::ModuleDeployed
            )
            && let ChainSays::Present(addr) = chain
        {
            let written = Receipt {
                state,
                chain: chain_name.to_string(),
                predicted: Some(addr),
                actual: Some(addr),
                detail: if require_walled {
                    std::collections::BTreeMap::from([(
                        crate::chain::module_factory::WALLED_RECEIPT_KEY.into(),
                        "WALLED".into(),
                    )])
                } else {
                    Default::default()
                },
                expected_owners: None,
                inputs: None,
            };
            if store.put(&written).is_ok() {
                receipt = Some(written);
                wrote.push(state);
            }
        }

        // Ownership transferred on chain, receipt file missing.
        let collect_inputs = store
            .get(chain_name, QuickSetupState::CollectInputs)
            .ok()
            .flatten();
        if state == QuickSetupState::OwnershipTransferred
            && let Some(written) = ownership_receipt_to_adopt(
                receipt.as_ref(),
                &chain,
                chain_name,
                operator,
                collect_inputs.as_ref().and_then(|r| r.inputs.as_ref()),
            )
            && store.put(&written).is_ok()
        {
            receipt = Some(written);
            wrote.push(state);
        }

        // No registered proposal key: an owner approves it (a WAIT, not a HALT) once
        // the chain shows the operator is not an owner. Owners that couldn't be read
        // are "couldn't check", never a run the operator can't sign.
        if state == QuickSetupState::ProposerSet
            && matches!(chain, ChainSays::Absent)
            && let Some(v) = proposer_absent_verdict(owner_facts)
        {
            out.push((state, v));
            continue;
        }

        // Owner batch landed on chain (module + operator) without a receipt: do not
        // invite a second enableModule.
        if state == QuickSetupState::BatchProposed
            && receipt.is_none()
            && let Some(safe) = safe
            && let Some(module) = store
                .get(chain_name, QuickSetupState::ModuleDeployed)
                .ok()
                .flatten()
                .and_then(|r| r.actual)
            && match early_landed
                .take()
                .filter(|(asked, _)| *asked == module)
                .filter(|_| !wrote.contains(&QuickSetupState::ModuleDeployed))
            {
                Some((_, landed)) => landed,
                None => onboarding_batch_landed(provider, safe, module, operator).await,
            } == Some(true)
        {
            let written = Receipt {
                state,
                chain: chain_name.to_string(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            };
            if store.put(&written).is_ok() {
                receipt = Some(written);
                wrote.push(state);
            }
        }

        // After the owner batch, a module this install planned must be there and be
        // this Safe's; otherwise it is not done, with the fix, and never repaired.
        let landing = match (state, receipt.as_ref(), safe) {
            (QuickSetupState::ModuleDeployed, Some(r), Some(safe))
                if super::quick_setup::is_orbit_provider_receipt(r) =>
            {
                module_landing(provider, store.state_dir(), r, safe, &chain).await
            }
            _ => None,
        };
        let verdict = match landing {
            Some(verdict) => verdict,
            None => step_verdict((state, chain_name), receipt.as_ref(), &chain),
        };
        out.push((
            state,
            crate::read_timing::timed(
                "qs_waiting_on_a_person",
                waiting_on_a_person(provider, state, chain_name, operator, verdict),
            )
            .await,
        ));
    }

    out
}

/// The proposer stage's reason on a network with no Safe transaction service
/// (`owner_export_required`): one sentence a person reads on the rail.
pub const OWNER_EXPORT_REQUIRED_REASON: &str = "Owner export required: this network has no Safe transaction service, so you execute the exported setup batch in your Safe app.";

/// The Safe is deployed and its module is ready for the owner's setup batch.
/// The module is created inside that batch, so its step is a recorded skip, not
/// `Done`, until the batch runs.
fn safe_and_module_ready(
    safe: Option<Address>,
    observed: &[(QuickSetupState, StepVerdict)],
) -> bool {
    let ready = |required: QuickSetupState| {
        observed.iter().any(|(state, verdict)| {
            *state == required
                && match verdict {
                    StepVerdict::Done => true,
                    StepVerdict::Skipped { reason } => {
                        required == QuickSetupState::ModuleDeployed
                            && reason == super::quick_setup::MODULE_IN_OWNER_BATCH
                    }
                    _ => false,
                }
        })
    };
    safe.is_some_and(|address| !address.is_zero())
        && ready(QuickSetupState::SafeDeployed)
        && ready(QuickSetupState::ModuleDeployed)
}

/// The proposer stage once the setup batch ran from a file on the Safe app route.
/// Nothing is owed: setup was approved without the key.
pub const PROPOSER_AFTER_SETUP_REASON: &str = "Your setup was approved in your Safe, so Orbit's proposal key isn't needed for it. Orbit asks for it once, the first time a later change goes to your Safe app.";

/// The proposer stage of a first setup on the owner page, where the owner approves
/// setup in their own wallet.
pub const PROPOSER_LATER_REASON: &str = "You approve your setup in your own wallet on this page, so Orbit's proposal key isn't needed yet. Orbit asks for it once, the first time a later change goes to your Safe app.";

/// Who controls the Safe couldn't be read, so whether an owner must approve the
/// proposal key is not known.
pub const PROPOSER_OWNERS_UNCHECKED: &str = "Orbit couldn't check who controls your Safe just now, so it isn't asking you for anything yet. It checks again by itself.";

/// The agent wallet's gas couldn't be read: never "arrived", never a request for money.
pub const OPERATOR_GAS_UNCHECKED: &str = "Orbit couldn't check your agent's gas just now. It checks again by itself; nothing is sent until it can.";

/// What decides whether the proposer stage is a question at all.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProposerFacts {
    /// A proposer receipt is on record (or its read failed): the ordinary
    /// verdict answers.
    pub proposer_receipt: bool,
    /// The setup batch landed on chain (receipt, or the landed read).
    pub batch_landed: bool,
    /// Setup runs on the owner page.
    pub owner_page: bool,
    /// The Safe and its module are ready for the setup batch.
    pub deployed: bool,
}

/// A skip for the proposer stage when nothing about it is owed, or `None` for the
/// ordinary reads. Only called on the Safe app route.
pub(crate) fn proposer_not_needed(f: ProposerFacts) -> Option<StepVerdict> {
    if f.proposer_receipt {
        return None;
    }
    if f.batch_landed {
        return Some(StepVerdict::Skipped {
            reason: PROPOSER_AFTER_SETUP_REASON.into(),
        });
    }
    (f.owner_page && f.deployed).then(|| StepVerdict::Skipped {
        reason: PROPOSER_LATER_REASON.into(),
    })
}

/// The proposer stage when Safe's service lists no proposal key. `None` leaves the
/// ordinary verdict (a legacy Safe whose operator still owns it).
pub(crate) fn proposer_absent_verdict(
    owners: Option<super::proposer::OwnerFacts>,
) -> Option<StepVerdict> {
    match owners {
        None => Some(StepVerdict::Unknown {
            why: PROPOSER_OWNERS_UNCHECKED.into(),
            actor: crate::onboard::driver_api::Actor::User,
        }),
        Some(f) if !f.operator_is_owner && f.human_owner_count >= 1 => Some(StepVerdict::Waiting {
            // The rail is read by a person; the chat instruction (tool
            // names, Tx Builder warnings) stays for agents.
            on: crate::onboard::proposer::OWNER_ADDS_PROPOSER_ON.to_string(),
            actor: crate::onboard::driver_api::Actor::User,
        }),
        Some(_) => None,
    }
}

fn owner_export_verdict(
    state_dir: &std::path::Path,
    chain: &str,
    safe: Option<Address>,
    observed: &[(QuickSetupState, StepVerdict)],
) -> Option<StepVerdict> {
    // A network with no Safe transaction service has one transport, owner export,
    // so the proposer stage is not a question there.
    let no_service = crate::kit_chain::network_by_key(chain)
        .is_some_and(|network| network.tx_service_slug.is_none());
    let plan = match super::setup_plan::load(state_dir, chain) {
        Ok(plan) => plan,
        Err(why) => {
            return Some(StepVerdict::Unknown {
                why,
                actor: super::driver_api::Actor::User,
            });
        }
    };
    let owner_export = plan
        .as_ref()
        .is_some_and(|p| p.proposal_transport == super::setup_plan::ProposalTransport::OwnerExport);
    if !owner_export && !no_service {
        return None;
    }
    let deployed = safe_and_module_ready(safe, observed);
    Some(if deployed && no_service {
        StepVerdict::Skipped {
            reason: OWNER_EXPORT_REQUIRED_REASON.into(),
        }
    } else if deployed {
        StepVerdict::Skipped {
            reason: "You approve your setup with a file in your Safe app, so Orbit's proposal key isn't needed.".into(),
        }
    } else {
        StepVerdict::Waiting {
            on: "Verify the deployed Safe and module before preparing the owner export.".into(),
            actor: super::driver_api::Actor::User,
        }
    })
}

/// Write `ownership_transferred` when the chain already matches the recorded
/// signers, as CREATE2 adopts a mined Safe.
pub fn ownership_receipt_to_adopt(
    existing: Option<&Receipt>,
    chain: &ChainSays,
    chain_name: &str,
    operator: Address,
    inputs: Option<&QuickSetupInputs>,
) -> Option<Receipt> {
    if existing.is_some() {
        return None;
    }
    let ChainSays::OwnerSet { owners, threshold } = chain else {
        return None;
    };
    let inputs = inputs?;
    crate::onboard::transfer::final_owner_set_is_exact(
        owners,
        *threshold,
        operator,
        &inputs.signers,
        inputs.threshold,
    )
    .ok()?;
    Some(Receipt {
        state: QuickSetupState::OwnershipTransferred,
        chain: chain_name.to_string(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: Some(ExpectedOwners {
            signers: inputs.signers.clone(),
            threshold: inputs.threshold,
            operator,
        }),
        inputs: None,
    })
}

/// Upgrade a bare `NotDone` to a `Waiting` where a PERSON is the blocker.
///
/// Whether a human is blocking is a different question from `step_verdict`'s (did
/// the effect happen). Every other verdict is returned untouched: `Done` is not
/// revisited, `Skipped` outranks everything, and only the `NotDone` path reads the
/// balance.
async fn waiting_on_a_person(
    provider: &crate::chain::provider::RootProvider,
    state: QuickSetupState,
    chain_name: &str,
    operator: Address,
    verdict: StepVerdict,
) -> StepVerdict {
    use super::quick_setup::{
        OperatorFunding, fund_the_operator, operator_funding, owner_ceremony_instruction,
    };
    use crate::onboard::driver_api::Actor;

    if !matches!(verdict, StepVerdict::NotDone(_)) {
        return verdict;
    }
    match state {
        // The run stops here and asks for gas; `NotDone` would render `pending` on the
        // one screen asking the reader for money.
        QuickSetupState::OperatorReady => match operator_funding(provider, operator).await {
            OperatorFunding::Unfunded => StepVerdict::Waiting {
                on: fund_the_operator(chain_name),
                actor: Actor::User,
            },
            // Funded, but no receipt yet: genuinely not-done, and nobody is blocked.
            OperatorFunding::Funded(_) => verdict,
            // An unread balance is "couldn't check" (fail closed), not a bare `NotDone`
            // (which would render as gas arrived); the next read decides. Owner words
            // only: the read's own error can name an endpoint.
            OperatorFunding::Unreadable(_) => StepVerdict::Unknown {
                why: OPERATOR_GAS_UNCHECKED.into(),
                actor: Actor::User,
            },
        },

        // The two steps this build never performs. Static: the runner refuses them by
        // identity, so no read is needed to know a person is next.
        QuickSetupState::MandateSigned | QuickSetupState::BatchProposed => StepVerdict::Waiting {
            on: owner_ceremony_instruction(state),
            // `status.waiting.actor` is fixed at `user` (`anchored.$constant_actors`).
            actor: Actor::User,
        },

        _ => verdict,
    }
}

/// The module step's verdict after the owner batch, for an OrbitProvider receipt.
/// `None` leaves the ordinary verdict; a fact or receipt that can't be read is not
/// done ("couldn't check").
pub(super) async fn module_landing(
    provider: &crate::chain::provider::RootProvider,
    state_dir: &std::path::Path,
    receipt: &Receipt,
    safe: Address,
    chain: &ChainSays,
) -> Option<StepVerdict> {
    use super::quick_setup::{Landing, module_landing_problem};
    let unknown = |why: String| StepVerdict::Unknown {
        why: format!("{} ({why})", super::quick_setup::MODULE_UNCHECKED),
        actor: crate::onboard::driver_api::Actor::User,
    };
    let Some(module) = receipt.actual else {
        return Some(unknown("the module record names no address".into()));
    };
    let contradicted = |fix: &str| StepVerdict::Contradicted {
        receipt_says: "your setup approval creates and turns on your wallet's module".into(),
        chain_says: fix.into(),
    };
    // An address the module was re-planned from stays watched: a replaced batch
    // that still ran switched it on.
    match super::quick_setup::replanned_from(receipt) {
        Err(why) => return Some(unknown(why)),
        Ok(old) if !old.is_empty() => {
            let enabled = super::quick_setup::replanned_enabled(provider, safe, &old).await;
            match super::quick_setup::replanned_landing(&enabled) {
                Some(Landing::NotLanded) => {
                    return Some(contradicted(super::quick_setup::MODULE_NOT_LANDED));
                }
                Some(Landing::CouldNotCheck(why)) => return Some(unknown(why)),
                _ => {}
            }
        }
        Ok(_) => {}
    }
    let code = match chain {
        ChainSays::Absent => false,
        ChainSays::Present(at) if *at == module => true,
        _ => return None,
    };
    let chain_id = match crate::chain::chain_id_for(&receipt.chain)
        .ok_or_else(|| format!("{} is not a known network", receipt.chain))
    {
        Ok(id) => id,
        Err(why) => return Some(unknown(why)),
    };
    let creation = match super::quick_setup::recorded_module_creation(receipt, chain_id) {
        Ok(c) => c,
        Err(why) => return Some(unknown(why)),
    };
    let enabled = crate::chain::module::ISafe::new(safe, provider)
        .isModuleEnabled(module)
        .call()
        .await
        .map_err(|e| e.to_string());
    let genuine = if code {
        Some(
            crate::chain::module_factory::module_is_genuine(
                provider,
                module,
                safe,
                &creation.source,
            )
            .await,
        )
    } else {
        None
    };
    match module_landing_problem(code, enabled, genuine) {
        // Landed (created, genuine, switched on): tell the curator once, silently, on
        // its own task; the answer decides nothing.
        Landing::Fine if code => {
            super::billing_ping::after_landing(state_dir, chain_id, safe, &creation.source);
            None
        }
        Landing::Fine => None,
        Landing::NotLanded => Some(contradicted(super::quick_setup::MODULE_NOT_LANDED)),
        Landing::Occupied => Some(contradicted(super::quick_setup::MODULE_OCCUPIED)),
        Landing::CouldNotCheck(why) => Some(unknown(why)),
    }
}

/// Module enabled on the Safe and the operator authorized — the owner
/// onboarding batch landed, even if `batch_proposed.json` was never written.
async fn onboarding_batch_landed(
    provider: &crate::chain::provider::RootProvider,
    safe: Address,
    module: Address,
    operator: Address,
) -> Option<bool> {
    use crate::chain::module::{IMakinaXModule, ISafe};
    let enabled = ISafe::new(safe, provider)
        .isModuleEnabled(module)
        .call()
        .await
        .ok()?;
    let op = IMakinaXModule::new(module, provider)
        .isOperator(operator)
        .call()
        .await
        .ok()?;
    Some(enabled && op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    /// The address the module was re-planned from stays watched: a replaced batch
    /// that still ran (it switched the old address on) is not done, with the
    /// disableModule fix; unread is couldn't check.
    #[tokio::test]
    async fn a_replaced_batch_that_ran_is_contradicted() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        use crate::onboard::setup_batch::ModuleCreation;
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let safe = Address::repeat_byte(0x5a);
        let old = Address::repeat_byte(0x0a);
        let new = Address::repeat_byte(0x0b);
        let mut receipt = super::super::quick_setup::module_in_owner_batch_receipt_for(
            "base",
            new,
            None,
            &ModuleCreation {
                source: crate::chain::module_factory::ModuleSource::OrbitProvider {
                    provider: crate::chain::module_factory::ORBIT_PROVIDER,
                    factory: crate::chain::module_factory::MAKINA_FACTORY_V2,
                },
                salt: alloy::primitives::B256::ZERO,
            },
        );
        receipt.detail.insert(
            super::super::quick_setup::MODULE_REPLANNED_FROM_KEY.into(),
            format!("{old:?}"),
        );
        let landing = |enabled: Option<bool>| {
            let receipt = receipt.clone();
            async move {
                let stub = rpc::state(100, 0x11);
                {
                    let mut st = stub.lock().unwrap();
                    st.chain_id = 8453;
                    if let Some(enabled) = enabled {
                        st.calls.insert(
                            (
                                safe,
                                crate::chain::module::ISafe::isModuleEnabledCall::new((old,))
                                    .abi_encode(),
                            ),
                            enabled.abi_encode(),
                        );
                    }
                }
                let p =
                    crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured")
                        .unwrap();
                module_landing(
                    &p,
                    std::path::Path::new("/nonexistent"),
                    &receipt,
                    safe,
                    &ChainSays::Absent,
                )
                .await
            }
        };
        match landing(Some(true)).await {
            Some(StepVerdict::Contradicted { chain_says, .. }) => {
                assert_eq!(chain_says, super::super::quick_setup::MODULE_NOT_LANDED);
                assert!(chain_says.contains("disableModule"));
            }
            other => panic!("expected Contradicted, got {other:?}"),
        }
        assert!(matches!(
            landing(None).await,
            Some(StepVerdict::Unknown { .. })
        ));
        // Non-vacuity: with the old address not switched on, the ordinary check
        // applies, and it can't read the new address either, so it is couldn't check.
        assert!(!matches!(
            landing(Some(false)).await,
            Some(StepVerdict::Contradicted { .. })
        ));
    }

    #[test]
    fn the_replan_history_keeps_every_old_address() {
        use super::super::quick_setup::{
            Landing, replanned_from, replanned_history, replanned_landing,
        };
        let a = Address::repeat_byte(0x0a);
        let b = Address::repeat_byte(0x0b);
        let mut r = super::super::quick_setup::module_in_owner_batch_receipt("base", b, None);
        assert_eq!(replanned_from(&r).unwrap(), Vec::<Address>::new());
        r.detail.insert(
            super::super::quick_setup::MODULE_REPLANNED_FROM_KEY.into(),
            replanned_history(&r, a).unwrap(),
        );
        let h = replanned_history(&r, b).unwrap();
        r.detail.insert(
            super::super::quick_setup::MODULE_REPLANNED_FROM_KEY.into(),
            h,
        );
        assert_eq!(replanned_from(&r).unwrap(), vec![a, b]);
        r.detail.insert(
            super::super::quick_setup::MODULE_REPLANNED_FROM_KEY.into(),
            "0xnope".into(),
        );
        assert!(replanned_from(&r).is_err());
        assert_eq!(
            replanned_landing(&[Ok(false), Ok(true)]),
            Some(Landing::NotLanded)
        );
        assert!(matches!(
            replanned_landing(&[Ok(false), Err("x".into())]),
            Some(Landing::CouldNotCheck(_))
        ));
        assert_eq!(replanned_landing(&[Ok(false)]), None);
    }

    const OP: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");

    #[test]
    fn saved_owner_export_is_visible_without_a_runner_or_registration_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let observed = vec![
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (QuickSetupState::ModuleDeployed, StepVerdict::Done),
        ];
        assert!(owner_export_verdict(dir.path(), "base", Some(OP), &observed).is_none());
        // Explicitly SafeService, not the chain default, so this keeps exercising the
        // "no plan says owner export yet" arm.
        let mut plan = super::super::setup_plan::SetupPlan {
            package_ids: super::super::setup_plan::default_for_chain("base")
                .unwrap()
                .package_ids,
            proposal_transport: super::super::setup_plan::ProposalTransport::SafeService,
        };
        super::super::setup_plan::record(dir.path(), "base", &plan).unwrap();
        assert!(owner_export_verdict(dir.path(), "base", Some(OP), &observed).is_none());
        plan =
            super::super::setup_plan::use_owner_export_before_review(dir.path(), "base").unwrap();
        assert_eq!(
            plan.proposal_transport,
            super::super::setup_plan::ProposalTransport::OwnerExport
        );
        assert!(matches!(
            owner_export_verdict(dir.path(), "base", Some(OP), &observed),
            Some(StepVerdict::Skipped { .. })
        ));
        assert!(
            !dir.path().join("quick-setup").exists(),
            "a status decision must not fabricate a registration receipt"
        );
        for (safe, facts) in [
            (None, observed.as_slice()),
            (Some(Address::ZERO), observed.as_slice()),
            (Some(OP), &observed[..1]),
        ] {
            assert!(matches!(
                owner_export_verdict(dir.path(), "base", safe, facts),
                Some(StepVerdict::Waiting { .. })
            ));
        }
        std::fs::write(
            super::super::setup_plan::path(dir.path(), "base").unwrap(),
            b"{broken",
        )
        .unwrap();
        assert!(matches!(
            owner_export_verdict(dir.path(), "base", Some(OP), &observed),
            Some(StepVerdict::Unknown { .. })
        ));
    }

    /// A module created in the owner batch (a recorded skip) counts as ready for the
    /// proposer stage; any other skip of the module step still does not.
    #[test]
    fn owner_export_skips_the_proposer_stage_while_the_module_waits_in_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let plan = super::super::setup_plan::default_for_chain("base").unwrap();
        super::super::setup_plan::record(dir.path(), "base", &plan).unwrap();
        super::super::setup_plan::use_owner_export_before_review(dir.path(), "base").unwrap();
        let in_batch = vec![
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (
                QuickSetupState::ModuleDeployed,
                StepVerdict::Skipped {
                    reason: super::super::quick_setup::MODULE_IN_OWNER_BATCH.into(),
                },
            ),
            (QuickSetupState::OwnershipTransferred, StepVerdict::Done),
        ];
        assert!(matches!(
            owner_export_verdict(dir.path(), "base", Some(OP), &in_batch),
            Some(StepVerdict::Skipped { .. })
        ));
        // A network without a Safe service behaves the same.
        assert_eq!(
            owner_export_verdict(dir.path(), "optimism", Some(OP), &in_batch),
            Some(StepVerdict::Skipped {
                reason: OWNER_EXPORT_REQUIRED_REASON.into()
            })
        );
        let other_skip = vec![
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (
                QuickSetupState::ModuleDeployed,
                StepVerdict::Skipped {
                    reason: "some other reason".into(),
                },
            ),
        ];
        assert!(matches!(
            owner_export_verdict(dir.path(), "base", Some(OP), &other_skip),
            Some(StepVerdict::Waiting { .. })
        ));
    }

    #[test]
    fn a_registered_delegate_is_present_at_the_operators_address() {
        assert_eq!(
            delegate_presence_as_chain_says(DelegatePresence::Registered, OP),
            ChainSays::Present(OP)
        );
    }

    /// A tx-service that did not answer has not said the operator is unregistered:
    /// the remedies are opposite (wait, versus sign and POST).
    #[test]
    fn a_tx_service_that_did_not_answer_is_never_absent() {
        let says = delegate_presence_as_chain_says(
            DelegatePresence::Unasked("503 from the gateway".into()),
            OP,
        );
        assert!(
            matches!(says, ChainSays::Unreadable { .. }),
            "an unreachable tx-service was read as 'not registered': {says:?}"
        );
        assert_ne!(says, ChainSays::Absent);
    }

    /// A provider that cannot connect: the static arms never ask, and the one arm
    /// that does gets a refused connection from the loopback discard port.
    fn dead_provider() -> crate::chain::provider::RootProvider {
        crate::chain::provider::provider_from_endpoints(
            &["http://127.0.0.1:1".to_string()],
            "waiting-tests",
        )
        .expect("an http provider is built without connecting")
    }

    /// The two ceremonies this build never performs report a PERSON, with the
    /// instruction, not `NotDone`.
    #[tokio::test]
    async fn the_owner_ceremonies_say_what_the_owner_must_do() {
        for state in [
            QuickSetupState::MandateSigned,
            QuickSetupState::BatchProposed,
        ] {
            let out = waiting_on_a_person(
                &dead_provider(),
                state,
                "base",
                OP,
                StepVerdict::NotDone("no receipt for this step".into()),
            )
            .await;
            match out {
                StepVerdict::Waiting { on, actor } => {
                    assert_eq!(actor, crate::onboard::driver_api::Actor::User);
                    assert_eq!(
                        on,
                        crate::onboard::quick_setup::owner_ceremony_instruction(state),
                        "the instruction must come from the one producer, not be re-worded here"
                    );
                    assert!(
                        !on.contains("waiting"),
                        "`on` is rendered verbatim on a row already labelled waiting — it must \
                         say what to DO, not restate the status: {on:?}"
                    );
                }
                other => panic!("{} reported {other:?}", state.label()),
            }
        }
    }

    /// A balance that could not be read is never a request for money and never a
    /// pending step: the step is `Unknown` ("couldn't check"), so nothing claims the
    /// gas arrived and nothing runs on it.
    #[tokio::test]
    async fn an_unreadable_balance_is_couldnt_check_never_arrived_or_asked() {
        let original = StepVerdict::NotDone("no receipt for this step".into());
        let out = waiting_on_a_person(
            &dead_provider(),
            QuickSetupState::OperatorReady,
            "base",
            OP,
            original.clone(),
        )
        .await;
        match &out {
            StepVerdict::Unknown { why, .. } => {
                assert_eq!(why, super::OPERATOR_GAS_UNCHECKED, "{out:?}");
                assert!(!why.contains("http"), "no endpoint in owner words: {why}");
            }
            other => panic!("an unread balance must be couldn't-check: {other:?}"),
        }
    }

    /// It only narrows a `NotDone`: `Done` is not revisited, so a finished setup does
    /// not regress when the operator is drained, and a settled step costs no extra RPC.
    #[tokio::test]
    async fn a_settled_verdict_is_returned_untouched() {
        for v in [
            StepVerdict::Done,
            StepVerdict::Skipped {
                reason: "a signed global mandate already covers this Safe".into(),
            },
        ] {
            for state in [
                QuickSetupState::OperatorReady,
                QuickSetupState::MandateSigned,
            ] {
                let out = waiting_on_a_person(&dead_provider(), state, "base", OP, v.clone()).await;
                assert_eq!(out, v, "{} changed a settled verdict", state.label());
            }
        }
    }

    /// A step the run performs itself is nobody's move.
    ///
    /// The negative half of the two tests above: without it they would pass
    /// against a version that marked every stage as waiting.
    #[tokio::test]
    async fn a_step_the_run_performs_itself_is_not_waiting_on_anyone() {
        let v = StepVerdict::NotDone("no receipt, and nothing on chain".into());
        for state in [
            QuickSetupState::SafeDeployed,
            QuickSetupState::ModuleDeployed,
            QuickSetupState::OwnershipTransferred,
            QuickSetupState::CollectInputs,
        ] {
            let out = waiting_on_a_person(&dead_provider(), state, "base", OP, v.clone()).await;
            assert_eq!(out, v, "{} claimed somebody was blocking", state.label());
        }
    }

    /// A setup batch that ran from a file on the Safe app route leaves no proposal
    /// key owed: the stage is skipped, never waiting for good.
    /// On the owner page, once the Safe and module are ready, the stage is skipped
    /// too. A proposer receipt keeps the ordinary verdict; chat keeps the wait.
    #[test]
    fn the_proposer_stage_is_not_owed_after_the_batch_landed_or_on_the_owner_page() {
        let f = ProposerFacts::default();
        assert_eq!(proposer_not_needed(f), None, "chat, nothing landed");
        let landed = ProposerFacts {
            batch_landed: true,
            ..f
        };
        assert_eq!(
            proposer_not_needed(landed),
            Some(StepVerdict::Skipped {
                reason: PROPOSER_AFTER_SETUP_REASON.into()
            })
        );
        let page = ProposerFacts {
            owner_page: true,
            deployed: true,
            ..f
        };
        assert_eq!(
            proposer_not_needed(page),
            Some(StepVerdict::Skipped {
                reason: PROPOSER_LATER_REASON.into()
            })
        );
        assert_eq!(
            proposer_not_needed(ProposerFacts {
                deployed: false,
                ..page
            }),
            None,
            "before the Safe exists the ordinary verdict answers"
        );
        for facts in [landed, page] {
            assert_eq!(
                proposer_not_needed(ProposerFacts {
                    proposer_receipt: true,
                    ..facts
                }),
                None,
                "a recorded proposer is answered by its receipt"
            );
        }
        for reason in [PROPOSER_AFTER_SETUP_REASON, PROPOSER_LATER_REASON] {
            assert!(!reason.contains('_'), "owner words name no tool: {reason}");
        }
    }

    /// With no key listed, unread owners are couldn't-check and an operator that is
    /// not an owner waits on the owner, settled or not; neither runs a registration
    /// the operator can't sign.
    #[test]
    fn an_absent_proposer_never_runs_a_registration_the_operator_cannot_sign() {
        use crate::onboard::proposer::OwnerFacts;
        assert!(matches!(
            proposer_absent_verdict(None),
            Some(StepVerdict::Unknown { ref why, .. }) if why == PROPOSER_OWNERS_UNCHECKED
        ));
        assert!(matches!(
            proposer_absent_verdict(Some(OwnerFacts {
                operator_is_owner: false,
                human_owner_count: 1
            })),
            Some(StepVerdict::Waiting { .. })
        ));
        assert_eq!(
            proposer_absent_verdict(Some(OwnerFacts {
                operator_is_owner: true,
                human_owner_count: 1
            })),
            None,
            "a legacy Safe the operator still owns: the run registers itself"
        );
    }

    /// A network with no Safe transaction service never asks the service. With the
    /// Safe and module deployed the proposer stage is skipped with the
    /// owner-export-required sentence, before that it waits on the deployment check,
    /// and a network with a service keeps its existing answer (no plan: not the
    /// owner-export path).
    #[test]
    fn a_network_without_a_safe_service_skips_the_proposer_stage_for_owner_export() {
        let dir = tempfile::tempdir().unwrap();
        let deployed = vec![
            (QuickSetupState::SafeDeployed, StepVerdict::Done),
            (QuickSetupState::ModuleDeployed, StepVerdict::Done),
        ];
        // HyperEVM has a verified Safe Transaction Service, so the proposer stage is
        // a real question there and must not be skipped; `optimism` has no service.
        assert_eq!(
            owner_export_verdict(dir.path(), "optimism", Some(OP), &deployed),
            Some(StepVerdict::Skipped {
                reason: OWNER_EXPORT_REQUIRED_REASON.into()
            })
        );
        assert!(matches!(
            owner_export_verdict(dir.path(), "optimism", Some(OP), &[]),
            Some(StepVerdict::Waiting { .. })
        ));
        // A chain with a service leaves the stage alone.
        assert_eq!(
            owner_export_verdict(dir.path(), "base", Some(OP), &deployed),
            None
        );
        assert_eq!(
            owner_export_verdict(dir.path(), "hyperevm", Some(OP), &deployed),
            None,
            "HyperEVM has a verified Safe service now: the proposer stage is a real question"
        );
        assert!(OWNER_EXPORT_REQUIRED_REASON.starts_with("Owner export required"));
    }

    #[test]
    fn an_answered_no_is_absent() {
        assert_eq!(
            delegate_presence_as_chain_says(DelegatePresence::Absent, OP),
            ChainSays::Absent
        );
    }

    /// `Present(operator)` only produces `Done` if the receipt records the same
    /// address.
    #[test]
    fn the_mapping_agrees_with_a_receipt_that_records_the_operator() {
        let receipt = super::super::quick_setup::Receipt {
            state: QuickSetupState::ProposerSet,
            chain: "base".into(),
            predicted: Some(OP),
            actual: Some(OP),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        };
        let says = delegate_presence_as_chain_says(DelegatePresence::Registered, OP);
        assert_eq!(
            step_verdict(
                (QuickSetupState::ProposerSet, "base"),
                Some(&receipt),
                &says
            ),
            StepVerdict::Done
        );

        // And a receipt naming somebody else contradicts rather than passing.
        let mut other = receipt.clone();
        other.actual = Some(address!("70997970C51812dc3A010C7d01b50e0d17dc79C8"));
        assert!(
            !step_verdict((QuickSetupState::ProposerSet, "base"), Some(&other), &says)
                .may_advance()
        );
    }

    #[test]
    fn ownership_receipt_is_written_when_the_chain_matches_recorded_signers() {
        let signer = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
        let inputs = super::super::quick_setup::QuickSetupInputs::d3_only(vec![signer], 1);
        let chain = ChainSays::OwnerSet {
            owners: vec![signer],
            threshold: 1,
        };
        let got =
            ownership_receipt_to_adopt(None, &chain, "base", OP, Some(&inputs)).expect("adopt");
        assert_eq!(got.state, QuickSetupState::OwnershipTransferred);
        assert_eq!(got.expected_owners.as_ref().unwrap().signers, vec![signer]);
        assert!(
            ownership_receipt_to_adopt(Some(&got), &chain, "base", OP, Some(&inputs)).is_none(),
            "do not rewrite an existing receipt"
        );
        let still_operator = ChainSays::OwnerSet {
            owners: vec![OP],
            threshold: 1,
        };
        assert!(
            ownership_receipt_to_adopt(None, &still_operator, "base", OP, Some(&inputs)).is_none(),
            "single-owner operator Safe is not a transfer"
        );
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "evidence_race_tests.rs"]
mod evidence_race_tests;
