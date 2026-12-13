//! Onboarding fact gatherer — the one producer of [`crate::onboarding::StageFacts`].
//!
//! Lives beside the tool Service because it needs providers, the indexer, the
//! package registry and the credential store. The stage predicates stay pure
//! over the struct this fills.

use super::Service;

/// The identity verdict: both the module and the Safe must answer, and a read
/// that failed is unknown rather than "not verified".
///
/// Pure and separated from the chain reads so the decision is testable without a
/// provider. Its tests do not cover whether the caller performs the Safe read.
fn identity_verdict(
    module: std::result::Result<(), String>,
    safe: std::result::Result<(), String>,
) -> crate::truth::Tri<bool> {
    use crate::truth::Tri;
    match (module, safe) {
        (Ok(()), Ok(())) => Tri::Known(true),
        // Both broken: say both, so nobody fixes the module and only then learns the
        // Safe address is also wrong.
        (Err(m), Err(s)) => Tri::unknown(format!("{m}; and {s}")),
        (Err(m), _) => Tri::unknown(m),
        (_, Err(s)) => Tri::unknown(s),
    }
}

/// What the funding read did before the funded facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FundingRead {
    /// No read was needed (the saved reading is current), or none was asked.
    NotNeeded,
    /// A live read answered and was saved.
    Read,
    /// A live read was needed and did not answer in time.
    Failed,
}

/// Nothing saved, and the read just tried did not answer.
const NOT_READ_YET: &str = "couldn't read the Safe's balance yet";

impl Service {
    /// Gather every fact the onboarding stages read: the one place that touches
    /// config, disk and chain for this purpose.
    ///
    /// Each fact is produced by the same function the corresponding surface already
    /// uses:
    ///
    /// | fact | shared source |
    /// |---|---|
    /// | `rooted` | `InstructionLibrary::is_placeholder` — same as the per-safe execution gate and `verify_setup` |
    /// | `root_active_onchain` | `instructions::verify::matches` — the canonical zero-guarded predicate |
    /// | `mandate_active` | `pipeline::governing_mandate` — the single resolver `get_portfolio` and the owner page use |
    /// | `setup_ready` | `SetupReport::ready` — not recomputed |
    ///
    /// A stage predicate receives only [`crate::onboarding::StageFacts`], so it
    /// has no provider and no registry to consult. It cannot form a second
    /// opinion even by accident.
    ///
    /// `read_funding: false` for a caller that gates on an earlier stage and never
    /// reads `funded`: the saved reading is used as it is, with no chain read.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn onboarding_facts_with(
        &self,
        machine: &str,
        read_funding: bool,
    ) -> crate::onboarding::StageFacts {
        Box::pin(self.onboarding_facts_and_extras(machine, read_funding))
            .await
            .0
    }

    /// [`Self::onboarding_facts_with`] and the facts kept beside them ("not yet"
    /// and configuration-only states).
    pub(crate) async fn onboarding_facts_and_extras(
        &self,
        machine: &str,
        read_funding: bool,
    ) -> (
        crate::onboarding::StageFacts,
        crate::onboarding::StageExtras,
    ) {
        use crate::truth::Tri;
        let mut x = crate::onboarding::StageExtras::default();

        let settings = self.settings();
        let libraries = self.libraries();
        let mut f = crate::onboarding::StageFacts {
            chains: settings
                .machines
                .get(machine)
                .map(|m| vec![m.chain.clone()])
                .unwrap_or_default(),
            ..Default::default()
        };
        let Some(cfg) = settings.machines.get(machine).cloned() else {
            return (f, x);
        };

        // Identity: the Safe and the module must both exist on the configured chain.
        // A read that fails is unknown, never "not verified". The Safe is checked with
        // `getOwners()`, the same call the owner endpoint uses to verify who may sign.
        // The identity probes and the on-chain root read below are independent chain
        // reads, so they run at once; each keeps its own answer and failure wording.
        // The module's root, when the identity probe read it, is the root the check
        // below needs: it is not asked for twice.
        let mut probed_root: Option<alloy::primitives::B256> = None;
        // The Safe answers and the module has no code yet (the setup approval creates
        // it).
        let mut module_absent = false;
        let identity = Box::pin(crate::read_timing::timed("identity", async {
            if cfg.safe == alloy::primitives::Address::ZERO {
                // Do not probe 0x0 as a broken Safe.
                Tri::Known(false)
            } else {
                match self.providers().get(&cfg.chain) {
                    Ok(p) => {
                        use crate::chain::module::{IMakinaXModule, ISafe};
                        let module_call = IMakinaXModule::new(cfg.module, p.clone());
                        let module_call = module_call.allowedInstrRoot();
                        let safe_call = ISafe::new(cfg.safe, p);
                        let safe_call = safe_call.getOwners();
                        // One at a time on the endpoint, so a rate-limited plan is not burst.
                        let module_read = module_call.call().await;
                        probed_root = module_read.as_ref().ok().copied();
                        let safe_read = safe_call.call().await;
                        let module_ok = module_read.map_err(|e| {
                            format!(
                                "module {:?} on {} did not answer allowedInstrRoot: {e}",
                                cfg.module, cfg.chain
                            )
                        });
                        // Probed even when the module failed: both faults are reported at once.
                        let safe_ok = safe_read.map_err(|e| {
                            format!(
                                "safe {:?} on {} did not answer getOwners: {e} — a Safe is a \
                             contract that answers the Safe interface, and this address does \
                             not.{} ",
                                cfg.safe,
                                cfg.chain,
                                if cfg.safe == alloy::primitives::Address::ZERO {
                                    format!(
                                        " That is the starter config's placeholder, so no Safe has \
                                     been set yet. If you do not have one, {}. If you do have a \
                                     Safe, replace the placeholder with its address.",
                                        crate::onboarding_quick_setup::run_instruction(
                                            &cfg.chain, None,
                                        )
                                    )
                                } else {
                                    format!(
                                        " Check the address and that it is deployed on {}.",
                                        cfg.chain
                                    )
                                }
                            )
                        });
                        // A module that does not exist yet is "not yet", not "couldn't check".
                        if module_ok.is_err()
                            && safe_ok.is_ok()
                            && cfg.module != alloy::primitives::Address::ZERO
                            && alloy::providers::Provider::get_code_at(&p, cfg.module)
                                .await
                                .is_ok_and(|code| code.is_empty())
                        {
                            module_absent = true;
                            probed_root = Some(alloy::primitives::B256::ZERO);
                            return Tri::Known(false);
                        }
                        identity_verdict(module_ok.map(|_| ()), safe_ok.map(|_| ()))
                    }
                    Err(e) => Tri::unknown(format!("no provider for {}: {e}", cfg.chain)),
                }
            }
        }));
        let identity = identity.await;
        // Root on chain, through the canonical zero-guarded predicate.
        let root_on_chain = Box::pin(crate::read_timing::timed("root_on_chain", async {
            if cfg.module == alloy::primitives::Address::ZERO {
                crate::instructions::verify::RootOnChain::unknown(
                    "the module is the starter placeholder — no on-chain root to compare",
                )
            } else {
                match (libraries.get(machine), self.providers().get(&cfg.chain)) {
                    (Some(lib), _) if let Some(onchain) = probed_root => {
                        crate::instructions::verify::root_on_chain(lib.root(), onchain)
                    }
                    (Some(lib), Ok(p)) => {
                        match crate::instructions::verify::fetch_onchain_root(p, cfg.module).await {
                            Ok(onchain) => {
                                crate::instructions::verify::root_on_chain(lib.root(), onchain)
                            }
                            Err(e) => crate::instructions::verify::RootOnChain::unknown(format!(
                                "allowedInstrRoot: {e}"
                            )),
                        }
                    }
                    (_, Err(e)) => crate::instructions::verify::RootOnChain::unknown(format!(
                        "no provider for {}: {e}",
                        cfg.chain
                    )),
                    (None, _) => crate::instructions::verify::root_on_chain(
                        alloy::primitives::B256::ZERO,
                        alloy::primitives::B256::ZERO,
                    ),
                }
            }
        }));
        let root_on_chain = root_on_chain.await;
        f.identity_verified = identity;
        f.root_active_onchain = root_on_chain;
        x.module_not_created_yet = module_absent;
        x.module_unrecorded = cfg.module == alloy::primitives::Address::ZERO;
        // A configuration-only Safe's batch ran once its module is enabled on the
        // Safe (there is no root to compare).
        x.configuration_only = self.configuration_only_setup(machine, &cfg);
        if x.configuration_only {
            x.module_enabled_on_safe = if module_absent {
                Tri::Known(false)
            } else {
                match self.providers().get(&cfg.chain) {
                    Ok(p) => match crate::chain::module::ISafe::new(cfg.safe, p)
                        .isModuleEnabled(cfg.module)
                        .call()
                        .await
                    {
                        Ok(enabled) => Tri::Known(enabled),
                        Err(e) => Tri::unknown(format!("isModuleEnabled on {}: {e}", cfg.chain)),
                    },
                    Err(e) => Tri::unknown(format!("no provider for {}: {e}", cfg.chain)),
                }
            };
        }

        // Keys: both keystores, created together.
        let ks = settings.state_dir().join("keystore");
        f.operator_key = Tri::Known(ks.join("operator.json").exists());
        // A keystore whose address nothing knows is not a key that is ready: the key
        // must exist and its public address must be recorded so it can be named.
        let guardian_ks = ks.join("guardian.json");
        f.guardian_key = Tri::Known(
            cfg.guardian_address.is_some()
                || (guardian_ks.exists()
                    && crate::settings::keystore_recorded_address(&guardian_ks).is_some()),
        );

        // Discovery is a local enumeration of the index: a fresh install with nothing
        // is a successful, empty discovery, not a pending one. Scope: the selection is
        // the composition, so the stage is satisfied when there is nothing to choose (no
        // known positions) or once a root exists that the exit-coverage check has
        // already vetted position-by-position.
        match self.inner.indexer.lock() {
            Ok(g) => match g.list_positions(machine) {
                Ok(rows) => {
                    f.discovery = Some(Tri::Known(true));
                    let rooted_now = libraries.get(machine).is_some_and(|l| !l.is_placeholder());
                    let (scope, to_choose) = scope_facts(!rows.is_empty(), rooted_now);
                    f.scope = Some(Tri::Known(scope));
                    f.holdings_to_choose = Tri::Known(to_choose);
                }
                Err(e) => {
                    f.discovery = Some(Tri::unknown(format!(
                        "the position index could not be read: {e}"
                    )));
                    f.scope = Some(Tri::unknown(
                        "scope cannot be selected over holdings that \
                         could not be enumerated",
                    ));
                    f.holdings_to_choose = Tri::unknown(
                        "holdings could not be enumerated, so whether there is a \
                                      scope choice to make is unknown",
                    );
                }
            },
            Err(_) => {
                f.discovery = Some(Tri::unknown("the position index is locked"));
                f.scope = Some(Tri::unknown("the position index is locked"));
                f.holdings_to_choose = Tri::unknown("the position index is locked");
            }
        }

        // Packages + feeds.
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        f.packages_installed = installed.len();
        f.feeds_authenticated = Tri::Known(f.packages_installed > 0);
        // A feed the curator refused with 402 (the paid plan lapsed), from the same
        // cache record billing and market context read.
        f.feeds_lapsed = installed
            .iter()
            .filter(|p| {
                self.inner
                    .feed
                    .get(machine, &p.package_id)
                    .is_some_and(|feed| feed.lapsed.is_some())
            })
            .map(|p| p.package_id.clone())
            .collect();
        // An installed optional package is governed by the owner's limits too, so its
        // mandate stages are owed, not skipped, but only while the first setup is still
        // in progress. A Safe that already finished setup stays quiet. The setup plan's
        // selection counts too while the first setup is in progress, read as
        // compose_root reads it (`setup_limits_owed`), so the stages never say "no
        // mandate needed" before its packages are installed.
        f.venue_mandate_required = self.setup_limits_owed(machine, &cfg);

        // Curator credential, derived from the world: "needs a credential" is a feed
        // plus a paid entitlement, the only thing on a manifest that says a subscriber
        // has to authenticate. A package whose feed is free needs nothing; a declared
        // `min_tier: "free"` answers this positively.
        let needs_auth: Vec<&crate::packages::registry::InstalledPackage> = installed
            .iter()
            .filter(|p| p.manifest.chains.values().any(|c| c.feed.is_some()))
            // `!= Some(false)` deliberately, so unknown is included: `None` means the
            // manifest never declared a tier, and prompting for a credential that turns
            // out to be unnecessary is the cheaper error.
            .filter(|p| crate::packages::requires_paid_entitlement(&p.manifest) != Some(false))
            .collect();
        let mut unsatisfied: Vec<String> = Vec::new();
        let mut unreadable: Option<String> = None;
        for pkg in &needs_auth {
            let curator = &pkg.manifest.curator.id;
            if unsatisfied.contains(curator) {
                continue;
            }
            // A record key from before `register-api-key` existed still counts.
            if pkg.api_key.as_deref().is_some_and(|k| !k.is_empty()) {
                continue;
            }
            match self.inner.credentials.get_for_safe(curator, cfg.safe) {
                Ok(Some(_)) => {}
                Ok(None) => unsatisfied.push(curator.clone()),
                // A failed read is `unknown`, never a confident answer in either direction.
                Err(e) => unreadable = Some(format!("the credential store could not be read: {e}")),
            }
        }
        // "Nothing states a requirement yet" and "everything installed states it needs
        // nothing" are different facts and take different branches below.
        let has_feed_package = installed
            .iter()
            .any(|p| p.manifest.chains.values().any(|c| c.feed.is_some()));
        if needs_auth.is_empty() && has_feed_package {
            // Feeds are installed and every one of them positively declares it needs no
            // entitlement: nothing is left to authenticate, so no curator is named.
            f.curator_auth = Tri::Known(true);
        } else if needs_auth.is_empty() {
            // No feed-bearing package is installed at all; this stage precedes
            // installation, so the question is whether any credential is registered at all.
            // Blank slate with none: not done, and the next action names the curator. This
            // says nothing about any installed manifest. Asked about this Safe, not the
            // directory: `curators()` is a scan with no safe dimension, so a credential
            // registered for another Safe must not count.
            match self.inner.credentials.curators_for_safe(cfg.safe) {
                Ok(have) if !have.is_empty() => f.curator_auth = Tri::Known(true),
                // A recorded selection is installed first; a credential is owed only if
                // installing says so.
                Ok(_)
                    if crate::onboard::setup_plan::selection_recorded(
                        &settings.state_dir(),
                        &cfg.chain,
                    )
                    .unwrap_or(false) =>
                {
                    f.curator_auth = Tri::Known(true)
                }
                Ok(_) => {
                    f.curator_auth = Tri::Known(false);
                    f.curators_needing_auth = match &settings.packages.trusted_curators {
                        m if !m.is_empty() => m.keys().cloned().collect(),
                        _ => crate::packages::catalog::BUILTIN_CURATOR_PINS
                            .iter()
                            .map(|(id, _)| id.to_string())
                            .collect(),
                    };
                }
                Err(e) => {
                    f.curator_auth =
                        Tri::unknown(format!("the credential store could not be read: {e}"));
                }
            }
        } else if let Some(why) = unreadable {
            f.curator_auth = Tri::unknown(why);
        } else {
            f.curator_auth = Tri::Known(unsatisfied.is_empty());
            f.curators_needing_auth = unsatisfied;
        }

        // Rootedness, the same predicate the execution gate uses.
        f.rooted = crate::instructions::InstructionLibrary::rootedness(libraries.get(machine));
        // A composed root waiting for the owner batch, from the same record
        // `batch_prerequisites.composition_available` reads. Only while the first setup
        // is in progress: a finished Safe whose library did not load must not read
        // composed from an old record.
        f.root_composed = !self.first_setup_complete(machine, &cfg)
            && crate::onboard::latest_composed_root(&settings.state_dir(), machine)
                .await
                .is_some()
            && crate::onboard::latest_compose_attempt(&settings.state_dir(), machine)
                == crate::onboard::ComposeAttempt::Composed;

        // What governs: the single resolver, not a second reading.
        #[cfg(feature = "write")]
        {
            let pipeline = self.pipeline();
            f.mandate_active = crate::governance::mandate_active(&pipeline, machine);
            // The reason behind a `mandate_active` of false, when there is one, so a
            // refused document and an absent one are told apart.
            f.mandate_refused = pipeline
                .mandates
                .refused_document_for(machine, "OPEN")
                .map(|r| r.note());
            // Drafted covers active OR a pending proposal.
            let now = chrono::Utc::now().timestamp();
            let has_proposal = self
                .inner
                .indexer
                .lock()
                .ok()
                .and_then(|g| g.list_proposals(now).ok())
                // A global proposal is stored under the reserved `*global*` key, not the
                // safe's name; it drafts the mandate for the whole fleet.
                .is_some_and(|ps| {
                    ps.iter().any(|p| {
                        p.machine == machine
                            || p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY
                    })
                });
            f.mandate_drafted = Tri::Known(f.mandate_active.is_true() || has_proposal);
        }
        #[cfg(not(feature = "write"))]
        {
            f.mandate_active =
                crate::governance::MandateActive::unknown("read-only build has no policy engine");
            f.mandate_drafted = Tri::unknown("read-only build has no policy engine");
        }

        // Probe the owner page whenever the mandate is drafted but not yet active, the
        // window in which the state machine sends a human there. Cheap (one local TCP
        // connect, short timeout), so an instruction to open a page nobody serves is
        // never given.
        #[cfg(feature = "write")]
        {
            let owner = self.settings().owner;
            if owner.enabled
                && f.mandate_drafted.is_true()
                && !f.mandate_active.is_true()
                && let Ok(ip) = crate::owner::resolve_bind_addr(&owner.bind)
            {
                let addr = std::net::SocketAddr::new(ip, owner.port);
                if std::net::TcpStream::connect_timeout(
                    &addr,
                    std::time::Duration::from_millis(400),
                )
                .is_err()
                {
                    // The fact only. The instruction lives at the `next` that
                    // consumes this, from `OWNER_PAGE_GUIDANCE`.
                    f.owner_page_down = Some(format!(
                        "the owner page is NOT up (nothing listening on {addr}) — it is served \
                         by a running Orbit server, and every one-shot CLI command exits, so \
                         something has to be left running."
                    ));
                } else {
                    // Answers: hand the state machine the tokenless signing URL; the agent may
                    // relay it in chat.
                    let host = if owner.bind == "localhost" {
                        "localhost".to_string()
                    } else {
                        ip.to_string()
                    };
                    f.owner_page_url =
                        Some(format!("http://{host}:{}/proposed_mandate", owner.port));
                }
            }
        }

        // The same read `get_portfolio` serves. Both facts below come from the saved
        // reading, so a finished Safe whose background poll had not refreshed it lately
        // is not told to fund itself while `get_portfolio` reads its balance live.
        let funding_read = if read_funding {
            crate::read_timing::timed(
                "funding_refresh",
                self.refresh_funding_reading(machine, &cfg),
            )
            .await
        } else {
            FundingRead::NotNeeded
        };

        // Funded: any non-zero balance Orbit can see.
        f.funded = match self.inner.indexer.lock() {
            Ok(g) => match g.latest_snapshot(machine) {
                // A saved reading past the refresh window cannot say whether the Safe is
                // funded now.
                Ok(Some(row)) => match crate::portfolio::stale_reading(
                    row.ts_unix,
                    chrono::Utc::now().timestamp(),
                    self.settings().mcp.poll_interval_s,
                ) {
                    Some(note) => Tri::unknown(format!(
                        "{note} Call get_portfolio for this Safe to read it again."
                    )),
                    None => Tri::Known(row.nav != "0" && row.nav != crate::truth::UNVERIFIABLE),
                },
                // Nothing saved and the read just tried did not answer is "couldn't read
                // yet", never "empty". A Safe that is empty gets a saved zero reading from a
                // read that answers.
                Ok(None) if funding_read == FundingRead::Failed => Tri::unknown(NOT_READ_YET),
                Ok(None) => Tri::Known(false),
                Err(e) => Tri::unknown(format!("could not read the latest snapshot: {e}")),
            },
            Err(_) => Tri::unknown("the index is locked"),
        };

        crate::read_timing::timed(
            "executability",
            self.gather_executability_facts(machine, &cfg, &mut f, funding_read),
        )
        .await;
        // The setup approval registers the guardian on the module it creates; until
        // then it is "not yet".
        if x.module_not_created_yet {
            f.guardian_registered = Tri::Known(false);
        }

        // Feed live: without ingested market data every governed position sits at
        // `staleness_tier: l2`, so no position can be opened. Exits still run; this
        // stage is about increases.
        #[cfg(feature = "write")]
        {
            f.feed_fresh = self.feed_freshness(machine);
        }
        #[cfg(not(feature = "write"))]
        {
            // Consistent with `mandate_active`: the tier is a policy verdict and the
            // read-only build has no policy engine to give one.
            f.feed_fresh = Tri::unknown("read-only build has no policy engine");
        }
        // With the owner's limits owed and not signed, freshness is not readable yet
        // because it is not defined yet.
        x.feed_waits_for_limits = f.venue_mandate_required
            && !f.mandate_active.is_true()
            && f.mandate_refused.is_none()
            && matches!(f.feed_fresh, Tri::Unknown(_));

        (f, x)
    }

    /// Every fact, the balance read included (tests).
    #[cfg(test)]
    pub(crate) async fn onboarding_facts(&self, machine: &str) -> crate::onboarding::StageFacts {
        self.onboarding_facts_with(machine, true).await
    }

    /// Bring the saved portfolio reading up to date when `get_portfolio` would read
    /// it again: past its refresh window, after a transfer landed, or with nothing
    /// saved (the same `needs_reread`). The same refresh `get_portfolio` runs, under
    /// one deadline, a background poll's, so a read cut short is recorded as a
    /// failure. Only the balance read: no package probes. Never for the starter's
    /// zero-address placeholder, which is not a Safe.
    pub(crate) async fn refresh_funding_reading(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> FundingRead {
        if cfg.safe.is_zero() {
            return FundingRead::NotNeeded;
        }
        let interval = self.settings().mcp.poll_interval_s;
        let saved = self
            .inner
            .indexer
            .lock()
            .ok()
            .and_then(|g| g.latest_snapshot(machine).ok().flatten())
            .map(|row| row.ts_unix);
        let landed = saved.is_some_and(|ts| {
            crate::portfolio::transfer_landed_since(&self.inner.indexer, machine, &cfg.chain, ts)
        });
        if !crate::portfolio::needs_reread(
            saved,
            chrono::Utc::now().timestamp(),
            interval,
            crate::portfolio::Freshness::ReReadIfStale,
            landed,
            false,
        ) {
            return FundingRead::NotNeeded;
        }
        let Ok(libs) = self.library_map(machine) else {
            return FundingRead::Failed;
        };
        let Some(lib) = libs.get(machine) else {
            return FundingRead::Failed;
        };
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            crate::portfolio::note_refresh_failure(
                machine,
                "its network connection isn't set up on this computer".into(),
            );
            return FundingRead::Failed;
        };
        let read = crate::portfolio::reread_within(
            Some(std::time::Duration::from_secs(
                crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S,
            )),
            crate::portfolio::refresh_snapshot_with_event_chunk(
                machine,
                cfg,
                lib,
                provider,
                providers.endpoints(&cfg.chain).unwrap_or(&[]),
                cfg.read_operator(self.signer_operator()),
                &self.inner.indexer,
                interval,
                &[],
                self.settings().mcp.event_chunk_size,
            ),
        )
        .await;
        match read {
            Ok(_) => FundingRead::Read,
            Err(e) => {
                // A read cut short by the deadline never reached the recorder inside the
                // refresh.
                crate::portfolio::note_refresh_failure(
                    machine,
                    crate::portfolio::refresh_failure_words(&e),
                );
                FundingRead::Failed
            }
        }
    }

    /// `staleness_tier == fresh` for this safe's governing feeds.
    ///
    /// Through the same `policy::curator_feed_fresh` / `effective_tier` the engine
    /// gates on (a provenance-scoped [`crate::policy::FeedView`]), so the stage
    /// cannot say "fresh" while the engine refuses an increase for staleness.
    #[cfg(feature = "write")]
    pub(crate) fn feed_freshness(&self, machine: &str) -> crate::truth::Tri<bool> {
        use crate::policy::{StalenessSource, curator_feed_fresh};
        use crate::truth::Tri;
        let pipeline = self.pipeline();
        let Some(governing) = crate::pipeline::governing_mandate(&pipeline, machine, "OPEN") else {
            // Which of the two it is, because the remedies are opposite: no mandate, a
            // refused hybrid document, or an unparseable file.
            return match pipeline.mandates.refused_document_for(machine, "OPEN") {
                Some(r) => Tri::unknown(r.note()),
                None => {
                    let installed = self.inner.packages.list(machine).unwrap_or_default();
                    let venue = crate::onboard::corridor::selection_requires_mandate(
                        installed.iter().map(|p| &p.manifest),
                        &self.fleet_chain_ids(),
                    );
                    if venue {
                        Tri::unknown(
                            "no mandate governs this safe yet, and the staleness tier is defined \
                             by the mandate's own thresholds",
                        )
                    } else {
                        // Free working kit: do not make FeedLive wait on a mandate; basic-ops
                        // positions are ops, not venue yield.
                        let view = crate::feed::ScopedFeedSources::new(
                            pipeline.feed.clone(),
                            pipeline.provenance.clone(),
                        )
                        .feed_view(machine, None);
                        Tri::Known(!view.expects_feed || !view.governed || view.age_s.is_some())
                    }
                }
            };
        };
        // Always the scoped feed view, whether or not a package was installed at boot.
        let view =
            crate::feed::ScopedFeedSources::new(pipeline.feed.clone(), pipeline.provenance.clone())
                .feed_view(machine, None);
        match curator_feed_fresh(&governing.0, view) {
            // Content-only / feedless: no curator feed to wait on. Not a freshness
            // failure; `market_data_check` already skips when there are zero feed-bearing
            // packages.
            None => Tri::Known(true),
            Some(fresh) => Tri::Known(fresh),
        }
    }

    /// The facts that decide whether a first action could actually execute, every
    /// one read from the chain and the feed, never from a config pointer or a
    /// counter. Split out because it is the only part of the gatherer that spends
    /// chain reads on balances.
    async fn gather_executability_facts(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        f: &mut crate::onboarding::StageFacts,
        funding_read: FundingRead,
    ) {
        use crate::truth::Tri;

        // A gas floor, not "> 0": a dust balance passes a nonzero check and still
        // cannot pay for the transaction. The floor is `setup::gas_floor_wei`; this
        // surface has no floor of its own, so every reader of the fact agrees. A gas
        // price we cannot read makes the question undecidable rather than answerable at
        // a fallback constant.
        let providers = self.providers();
        let provider = match providers.get(&cfg.chain) {
            Ok(p) => p,
            Err(e) => {
                let why = format!("no provider for {}: {e}", cfg.chain);
                f.operator_gas = crate::setup::GasSufficiency::unknown(why.clone());
                f.guardian_registered = Tri::unknown(why.clone());
                f.guardian_gas = crate::setup::GasSufficiency::unknown(why.clone());
                f.portfolio_agrees = Tri::unknown(why);
                return;
            }
        };
        // One read at a time on the endpoint.
        #[cfg(feature = "write")]
        let signer_operator = self.signer_state().operator_address;
        #[cfg(not(feature = "write"))]
        let signer_operator: Option<alloy::primitives::Address> = None;
        let operator = cfg.read_operator(signer_operator);
        let guardian = crate::settings::guardian_address_for(cfg, &self.settings().state_dir())
            .map(|guardian| guardian.address);
        let guardian_registry = crate::chain::module::IMakinaXModule::new(cfg.module, &provider);
        // Judged at the fee a send signs with, not the going price.
        let gas_price = crate::setup::send_fee_per_gas(&provider).await;
        let operator_balance = match operator {
            Some(op) => Some(alloy::providers::Provider::get_balance(&provider, op).await),
            None => None,
        };
        let guardian_registered = match guardian {
            Some(g) => Some(guardian_registry.isGuardian(g).call().await),
            None => None,
        };
        let guardian_balance = match guardian {
            Some(g) => Some(alloy::providers::Provider::get_balance(&provider, g).await),
            None => None,
        };

        // Role-parameterised: the operator is measured against its own floor, not the
        // guardian's pause floor (5 x 150k gas, while one real execution costs ~1.2M
        // (`writes::gas`)). The decision itself lives in `setup::gas_sufficiency`, the
        // only thing that can affirm the fact, so this surface has no opinion of its own.
        let gas_price_wei = gas_price.as_ref().ok().copied();
        let balance_ok = |role: crate::setup::GasRole, b: alloy::primitives::U256| {
            crate::setup::gas_sufficiency(role, b, gas_price_wei)
        };

        // Operator gas: it broadcasts every action and pays for it, so zero balance
        // fails the first deposit at broadcast.
        f.operator_gas = match operator.zip(operator_balance) {
            None => crate::setup::GasSufficiency::unknown(
                "no operator address is known — configure `[signer]` or \
                 `[safes.<name>].operator_address`",
            ),
            Some((_, read)) => match read {
                Ok(b) => balance_ok(crate::setup::GasRole::Operator, b),
                Err(e) => crate::setup::GasSufficiency::unknown(format!(
                    "operator balance on {}: {e}",
                    cfg.chain
                )),
            },
        };

        // Guardian: registered and funded, separately: a guardian that was never
        // registered cannot pause whatever its balance, and one with no gas cannot
        // pause however well registered (`pause()` is a transaction). Uses the same
        // declared-address/keystore resolver as the owner batch and verify_setup; a
        // generated guardian need not be repeated in config.
        match guardian.zip(guardian_registered.zip(guardian_balance)) {
            None => {
                let why = "no guardian address is configured or recorded in the keystore, so the guardian cannot be \
                           checked — create it with `create_operator_keystore` (role guardian), or the \
                           owner runs `orbit-mcp keystore-create --role guardian` in their own \
                           terminal; then record its public address";
                f.guardian_registered = Tri::unknown(why);
                f.guardian_gas = crate::setup::GasSufficiency::unknown(why);
            }
            Some((g, (registered, balance))) => {
                f.guardian_registered = match registered {
                    Ok(v) => Tri::Known(v),
                    Err(e) => Tri::unknown(format!("isGuardian({g:?}) on {}: {e}", cfg.chain)),
                };
                f.guardian_gas = match balance {
                    Ok(b) => balance_ok(crate::setup::GasRole::Guardian, b),
                    Err(e) => crate::setup::GasSufficiency::unknown(format!(
                        "guardian balance on {}: {e}",
                        cfg.chain
                    )),
                };
            }
        }

        // A second opinion on funding: `funded` reads the stored snapshot, and a
        // snapshot written before the money moved is a claim about the past. So the
        // snapshot's own freshness is checked, not a second chain read: a stale
        // snapshot cannot support "the Safe is funded", whatever number it holds.
        const SNAPSHOT_MAX_AGE_S: i64 = 3600;
        let now = chrono::Utc::now().timestamp();
        f.portfolio_agrees = match self.inner.indexer.lock() {
            Ok(g) => match g.latest_snapshot(machine) {
                Ok(Some(row)) => {
                    let age = now.saturating_sub(row.ts_unix);
                    if age > SNAPSHOT_MAX_AGE_S {
                        Tri::unknown(format!(
                            "the portfolio snapshot is {age}s old (limit {SNAPSHOT_MAX_AGE_S}s) \
                             — call get_portfolio for this Safe with fresh: true; a stale \
                             snapshot cannot say whether the Safe is funded NOW"
                        ))
                    } else {
                        // Agreement is positions or idle balances: a Safe holding only idle USDC is
                        // funded and has no positions yet, the pre-first-action state this stage
                        // recognises.
                        let has_positions = row.positions_json.trim() != "[]"
                            && !row.positions_json.trim().is_empty();
                        let has_balances = row.balances_json.trim() != "[]"
                            && !row.balances_json.trim().is_empty();
                        Tri::Known(has_positions || has_balances)
                    }
                }
                // As for `funded`.
                Ok(None) if funding_read == FundingRead::Failed => Tri::unknown(NOT_READ_YET),
                Ok(None) => Tri::Known(false),
                Err(e) => Tri::unknown(format!("could not read the latest snapshot: {e}")),
            },
            Err(_) => Tri::unknown("the index is locked"),
        };
    }
}

/// `(scope, holdings_to_choose)` from the position index and the root.
///
/// The scope stage is satisfied when there is nothing to choose or once a
/// root exists that the exit-coverage check has already vetted.
///
/// `scope` collapses "nothing to choose" and "already chosen by composing" into
/// one `true`, so whether a human is involved is carried separately. For a rooted
/// Safe the known positions are the result of the choice already made, not a
/// choice still to make, so rooted Safes read as before.
pub(crate) fn scope_facts(has_holdings: bool, rooted_now: bool) -> (bool, bool) {
    (!has_holdings || rooted_now, has_holdings && !rooted_now)
}

#[cfg(test)]
mod r3_scope_facts {
    use super::scope_facts;

    /// Setup readiness for rooted Safes does not change when known positions are
    /// listed; a fresh Safe is unchanged too.
    #[test]
    fn rooted_and_fresh_safes_read_as_before() {
        // Rooted, with or without recorded positions: done, no human choice.
        assert_eq!(scope_facts(true, true), (true, false));
        assert_eq!(scope_facts(false, true), (true, false));
        // Fresh: nothing to choose.
        assert_eq!(scope_facts(false, false), (true, false));
        // History without a root: a real choice for the user.
        assert_eq!(scope_facts(true, false), (false, true));
    }
}

#[cfg(test)]
mod cc131_u1_identity {
    use super::identity_verdict;
    use crate::truth::Tri;

    /// A Safe that does not answer must never read as verified, however healthy the
    /// module is.
    #[test]
    fn a_safe_that_does_not_answer_is_never_verified() {
        let v = identity_verdict(
            Ok(()),
            Err("safe 0x…C0DE1e55 did not answer getOwners".into()),
        );
        assert!(
            !matches!(v, Tri::Known(true)),
            "a module that answers cannot vouch for a Safe that does not: {v:?}"
        );
        match v {
            Tri::Known(_) => panic!("a failed read is UNKNOWN, never a confident negative"),
            other => assert!(
                format!("{other:?}").contains("getOwners"),
                "the reason must name what was probed: {other:?}"
            ),
        }
    }

    /// Both broken reports BOTH, in one answer.
    #[test]
    fn two_faults_are_reported_together_not_one_at_a_time() {
        let v = identity_verdict(
            Err("module did not answer allowedInstrRoot".into()),
            Err("safe did not answer getOwners".into()),
        );
        let text = format!("{v:?}");
        assert!(
            text.contains("allowedInstrRoot") && text.contains("getOwners"),
            "fixing the module only to discover the Safe is also wrong is the expensive shape: \
             {text}"
        );
    }

    /// The module keeps its own veto.
    #[test]
    fn a_module_that_does_not_answer_still_holds_the_stage() {
        let v = identity_verdict(Err("module did not answer allowedInstrRoot".into()), Ok(()));
        assert!(!matches!(v, Tri::Known(true)), "{v:?}");
    }

    /// Both answering is the only way through.
    #[test]
    fn both_answering_is_the_only_verified_state() {
        assert!(matches!(identity_verdict(Ok(()), Ok(())), Tri::Known(true)));
    }
}
