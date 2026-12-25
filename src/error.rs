use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

/// The agent's next step for a refusal on a permission set that
/// changed on chain since Orbit loaded it. Only in the error data: the
/// message stays plain because the owner page shows it.
#[cfg(feature = "write")]
pub(crate) const LIBRARY_OUT_OF_DATE_NEXT: &str = "The Safe's permissions changed on chain since Orbit loaded them. Nothing was sent. If the owner just executed a reviewed permission update, run finalize_root_update for this Safe; if the rootfile on disk was replaced, run refresh_state. Then simulate again; until then the same call gets the same answer.";
// The read-only build has no finalize_root_update: the read-write Orbit
// finalizes an executed update.
#[cfg(not(feature = "write"))]
pub(crate) const LIBRARY_OUT_OF_DATE_NEXT: &str = "The Safe's permissions changed on chain since Orbit loaded them. Nothing was sent. If the owner just executed a reviewed permission update, the read-write Orbit finalizes it; if the rootfile on disk was replaced, run refresh_state. Then simulate again; until then the same call gets the same answer.";

#[derive(Debug, Error)]
pub enum Error {
    #[error("{}", crate::redact::scrub(.0))]
    Config(String),

    /// Live actions on a network are paused by Orbit's network check (a
    /// disagreement, or a reading of the Safe through the connection that
    /// failed). The failed read's own error text (no URLs), when there is one,
    /// travels only in the error data (`code: "network_paused"`, `failed_read`).
    #[error("{}", crate::redact::scrub(sentence))]
    NetworkPaused {
        sentence: String,
        failed_read: Option<String>,
    },

    /// Two instruction sources define the same key differently,
    /// so the selected packages cannot be composed together. Only a published
    /// update can fix it; typed so the owner page never parses these words.
    #[error(
        "instruction key collision: `{file}` has different definitions in `{first}` and \
         `{second}`. Publish compatible definitions at reviewed pins; differing definitions \
         cannot share a namespace"
    )]
    InstructionKeyCollision {
        file: String,
        first: String,
        second: String,
    },

    /// A package source could not be downloaded (unreachable, refused, or it
    /// did not finish in time). Nothing was changed and trying again can help;
    /// typed so the owner page and the agent get plain words. `detail` is for
    /// the agent only.
    #[error(
        "the package source could not be downloaded: {}",
        crate::redact::scrub(detail)
    )]
    SourceDownload { detail: String },

    /// A refusal of the caller's own input; `code` names what was wrong, so
    /// the agent is not sent to check Orbit's setup.
    #[error("{}", crate::redact::scrub(message))]
    InputRefused { code: &'static str, message: String },

    #[error("io: {}", crate::redact::scrub(&.0.to_string()))]
    Io(#[from] std::io::Error),

    #[error("rpc: {}", crate::redact::scrub(.0))]
    Rpc(String),

    /// The send itself failed without a usable answer: the transaction may
    /// already be on chain. Typed so the agent is told never to resend it
    /// under a new idempotency key (`code: broadcast_unknown`), where a plain
    /// RPC failure is not.
    #[cfg(feature = "write")]
    #[error("rpc: {}", crate::redact::scrub(.0))]
    BroadcastUnknown(String),

    /// The agent wallet can't pay this action's gas at
    /// the fee its send would sign with. Nothing was signed: Orbit's own check
    /// before the send found it. After a signed send: [`Error::SendRefusedForGas`].
    #[cfg(feature = "write")]
    #[error("{}", operator_gas_short_sentence(chain))]
    OperatorGasShort {
        chain: String,
        have_wei: String,
        need_wei: String,
    },

    /// The network refused a signed send because the agent wallet can't pay its gas. It may still
    /// arrive, so Orbit keeps watching it, and only the same key may go out again.
    #[cfg(feature = "write")]
    #[error("{}", send_refused_for_gas_sentence(chain))]
    SendRefusedForGas {
        chain: String,
        have_wei: String,
        need_wei: String,
        idempotency_key: String,
    },

    #[error("rootfile: {}", crate::redact::scrub(.0))]
    Rootfile(String),

    #[error("merkle: {}", crate::redact::scrub(.0))]
    Merkle(String),

    // Plain words: the owner page shows this message (owner/mod.rs). The
    // agent's next step travels in the error data.
    #[error("library out of date: loaded root {loaded} != onchain root {onchain}")]
    LibraryOutOfDate { loaded: String, onchain: String },

    #[error("unknown machine: {0}")]
    UnknownMachine(String),

    #[error("unknown action: {0}")]
    UnknownAction(String),

    #[error("invalid params: {}", crate::redact::scrub(.0))]
    InvalidParams(String),

    /// The subscription-collection lock is held by another
    /// review, collection or reconciliation; typed so a caller can say so.
    #[error("{}", crate::onboard::subscription_consent::BUSY)]
    SubscriptionBusy,

    /// A runtime param the action does not have. Typed so the refusal carries
    /// `data.code: "unknown_param"` with the action and the param.
    #[error(
        "invalid params: action `{action}` has no runtime param `{param}`; fixed values require a newly composed root"
    )]
    UnknownParam { action: String, param: String },

    /// A gas top-up leaf aimed at the HyperCore deposit address, or any other
    /// HyperCore system address (not a wallet), credits Orbit's forwarder,
    /// never the Safe's Core account. Typed for every seam.
    #[error("{}", crate::gas_top_up::core_system_notice(.recipient))]
    CoreCreditViaForwarder { chain: String, recipient: String },

    #[error(
        "manifest rejected for {package_id}: {reason} — the catalog host is untrusted; only a valid curator signature makes a manifest usable"
    )]
    ManifestRejected { package_id: String, reason: String },

    /// A manifest its curator signed, with a field this Orbit doesn't
    /// know. Newer than this Orbit, not malformed.
    #[error("This package needs a newer version of Orbit. Update Orbit to use it.")]
    OrbitUpdateRequired { package_id: String, field: String },

    /// The catalog was rate limiting when this package was fetched.
    /// Temporary, and nothing is known to be wrong with the package.
    #[error(
        "{package_id} was not installed: {} Nothing was changed.",
        crate::packages::catalog_busy::busy_sentence(reason).map_or_else(|| crate::redact::scrub(reason), str::to_owned)
    )]
    CatalogBusy { package_id: String, reason: String },

    /// An outside service Orbit asked (today only the Merkl rewards service)
    /// answered "too many requests". Temporary and
    /// on the service's side: `retry: true`, with its wait capped.
    #[error("{}", service_busy_sentence(service, *retry_after_s))]
    ServiceBusy {
        service: String,
        retry_after_s: Option<u64>,
    },

    #[error("package not found in catalog: {package_id}")]
    PackageNotFound { package_id: String },

    /// The catalog's latest version of this package is retired by its
    /// curator (deprecated, revoked). Not a rejection: nothing is wrong with
    /// the catalog, and Safes that already have it keep working.
    #[error("{}", crate::packages::catalog::NO_LONGER_OFFERED)]
    PackageNoLongerOffered { package_id: String },

    #[error(
        "catalog unavailable at {}: {}",
        crate::redact::scrub(url),
        crate::redact::scrub(reason)
    )]
    CatalogUnavailable { url: String, reason: String },

    /// A host catalog whose curator has no pin. Typed so the owner page picks
    /// its own sentence.
    #[error(
        "catalog unavailable at {}: {}",
        crate::redact::scrub(url),
        crate::packages::catalog::catalog_unpinned(curator)
    )]
    CatalogUnpinned { url: String, curator: String },

    /// A host catalog whose envelope does not verify against its pin.
    #[error(
        "catalog unavailable at {}: {}",
        crate::redact::scrub(url),
        crate::packages::catalog::CATALOG_UNVERIFIED
    )]
    CatalogUnverified { url: String },

    #[error("package {package_id} is not installed on machine {machine}")]
    PackageNotInstalled { machine: String, package_id: String },

    #[error(
        "package {package_id} does not cover chain {chain} that machine {machine} runs on — pick a package whose manifest lists this chain"
    )]
    PackageChainMismatch {
        package_id: String,
        machine: String,
        chain: String,
    },

    #[error(
        "the curator's feed refused access for package {package_id}{} (HTTP 402) — read get_billing_status for what the plan needs; this package's positions go feed-stale under the existing staleness policy (no new increases; exits are never blocked). Not an infra failure: no retry/failover applies",
        .since.as_ref().map(|s| format!(" since {s}")).unwrap_or_default()
    )]
    SubscriptionLapsed {
        package_id: String,
        since: Option<String>,
    },

    #[cfg(feature = "write")]
    #[error(
        "simulation required: no valid sim_receipt for these exact tx params — call simulate_action first"
    )]
    SimulationRequired,

    #[cfg(feature = "write")]
    #[error(
        "simulation stale: receipt issued at block {issued}, current block {current}, ttl {ttl} blocks — re-simulate"
    )]
    SimulationStale { issued: u64, current: u64, ttl: u64 },

    /// A simulation receipt is valid for one wall-clock window on every chain.
    #[cfg(feature = "write")]
    #[error(
        "Nothing was sent. The simulation is {age_s} seconds old, and one is valid for {window_s} seconds. Simulate again."
    )]
    SimulationExpired { age_s: i64, window_s: i64 },

    // Mainnet execution is authorized by the deliberate acts that already
    // exist — a non-dev signer + an active owner-signed mandate — plus a soft
    // runtime pause. Each failing condition is its own actionable refusal.
    #[cfg(feature = "write")]
    #[error(
        "mainnet execution requires a non-dev signer (keystore or gcp); the private_key/unsigned signers are dev-only"
    )]
    MainnetDevSigner,

    #[cfg(feature = "write")]
    #[error(
        "Nothing was sent. Your limits for `{0}` aren't signed yet, and this needs them on mainnet. The owner sets your limits and signs them in chat or on the owner page, then this can go ahead."
    )]
    MainnetMandateRequired(String),

    #[cfg(feature = "write")]
    #[error(
        "Won't go through yet: your agent is paused, so nothing was sent. Closing or reducing an open position can still go through; resume your agent to send this."
    )]
    ExecutionPaused,

    #[cfg(feature = "write")]
    #[error("simulation failed on-chain — no policy evaluation was performed (policy verdicts only describe policy decisions on successful sims): [{code}] {}{}", crate::redact::scrub(explanation), remediation.as_ref().map(|r| format!(" Remediation: {r}")).unwrap_or_default())]
    SimFailed {
        code: String,
        explanation: String,
        remediation: Option<String>,
        /// The failed simulation's own evidence — for a mined-fork preflight,
        /// the transaction hash, the gas limit it was sent with, the receipt,
        /// the block and the terminal trace frame.
        ///
        /// It travels on the ERROR because the fork snapshot is reverted
        /// immediately after the diagnosis.
        details: Option<serde_json::Value>,
    },

    #[cfg(feature = "write")]
    #[error(
        "fork backend failed for chain `{chain}` during {phase} (fork source: {}): {}. Tune [fork] (timeout_ms/retries/retry_backoff_ms/compute_units_per_second), point fork.source_rpc_urls.{chain} at a faster endpoint, or configure [tenderly] as the facts-sim backend",
        crate::redact::scrub(fork_source),
        crate::redact::scrub(detail)
    )]
    ForkBackend {
        chain: String,
        phase: String,
        fork_source: String,
        detail: String,
    },

    #[cfg(feature = "write")]
    #[error(
        "Nothing was sent. No limits have been signed for this Safe yet, and this action needs them. The owner sets limits by answering a few questions, then signs them in chat or on the owner page."
    )]
    MandateRequired(String),

    #[cfg(feature = "write")]
    #[error(
        "pending confirmation `{0}` expired: the review window lapsed before the outcome could be applied. Nothing was sent. Re-run simulate_action and propose it again if it is still wanted."
    )]
    ReviewExpired(String),

    /// A live trial run Orbit could not do, in Orbit's
    /// own plain sentence with no prefix. `code` names the kind
    /// (`trial_run_unavailable`, `simulator_missing`); no retry is claimed.
    #[cfg(feature = "write")]
    #[error("{}", crate::redact::scrub(message))]
    TrialRunUnavailable { code: &'static str, message: String },

    #[cfg(feature = "write")]
    #[error("{}", crate::redact::scrub(explanation))]
    PolicyDenied {
        rule: String,
        explanation: String,
        remediation: Option<String>,
    },

    /// A HyperCore order or transfer the preflight refuses: nothing was sent
    /// and nothing is authorized. `message` is the person's sentence and
    /// `technical` the measurement; `workaround` names the one documented path.
    #[cfg(feature = "write")]
    #[error("{}", crate::redact::scrub(message))]
    CoreTransferRefused {
        reason_code: String,
        message: String,
        technical: String,
        /// A step that depends on the Safe (its own Core
        /// HYPE top-up), overriding the reason's static step when present.
        next: Option<String>,
    },

    #[cfg(feature = "write")]
    #[error("Core order risk is unverified [{reason_code}]: {message}")]
    CoreOrderUnverified {
        reason_code: String,
        message: String,
        workaround: Option<String>,
        technical: String,
    },

    #[cfg(feature = "write")]
    #[error(
        "quote not found in this process (or expired): `{0}` — call get_swap_quote again, then simulate and execute in the SAME persistent MCP session. Separate CLI invocations do not share quote IDs"
    )]
    QuoteNotFound(String),

    #[cfg(feature = "write")]
    #[error(
        "quote stale: {age_s}s old, ttl {ttl_s}s — re-quote with get_swap_quote (never reuse old calldata; prices moved). minOutputAmount remains the on-chain backstop"
    )]
    QuoteStale { age_s: u64, ttl_s: u64 },

    /// The CONFIG half of a swapper is missing. The remedy is DERIVED from the
    /// module's registered ids, never suggested from a convention — see
    /// `chain::swappers` for why a guess here creates a duplicate registration
    /// and permanent config/on-chain divergence.
    #[cfg(feature = "write")]
    #[error(
        "swap adapter `{adapter}` has no swapperId mapping on machine `{machine}` — a swap needs BOTH a config mapping and an on-chain registration, and the CONFIG half is missing (registering on-chain again cannot fix that half). {remedy}"
    )]
    SwapperNotConfigured {
        machine: String,
        adapter: String,
        /// The id the config line names: the id this router is ALREADY
        /// registered under when the scan found it, otherwise a free id.
        /// `None` when the scan itself failed: there is no derived id then, and
        /// a placeholder would be a guess.
        swapper_id: Option<u16>,
        /// One of `chain::swappers::REG_*` — what the scan established, kept as
        /// the shared constant so the producer and every consumer of this error
        /// cannot drift on what "not registered" was allowed to mean.
        registration: &'static str,
        router: String,
        module: String,
        /// The registration call — `None` when the router is already registered.
        /// A calldata blob sitting beside "already registered" is an invitation
        /// to create the duplicate this error exists to prevent.
        calldata: Option<String>,
        /// The whole remedy, rendered once, so this message and the JSON payload
        /// cannot disagree about what to do.
        remedy: String,
    },

    #[cfg(feature = "write")]
    #[error(
        "swapper `{adapter}` (id {swapper_id}) is not usable on machine `{machine}`: on-chain targets (approval={registered_approval}, execution={registered_execution}) do not match the quoted router {router} (addresses compared as parsed values, never as strings). OWNER RUNBOOK — from the Safe, call module.setSwapperTargets({swapper_id}, {router}, {router}); Tx Builder: to={module}, data={calldata}"
    )]
    SwapperNotRegistered {
        machine: String,
        adapter: String,
        swapper_id: u16,
        router: String,
        registered_approval: String,
        registered_execution: String,
        module: String,
        calldata: String,
    },

    /// A precondition the CALL ITSELF needs is unmet, checked before signing.
    ///
    /// A gate refusal predicts nothing about execution; it says what was not
    /// verified.
    #[cfg(feature = "write")]
    #[error(
        "setup incomplete for `{machine}` — NOTHING WAS SENT. Unmet precondition(s) for THIS call: {}. This is a precondition check, not a simulation result: it makes no claim about whether the transaction would revert. Owner(s) of the gap: {owners}. {}",
        crate::redact::scrub(summary),
        crate::redact::scrub(instructions)
    )]
    SetupIncomplete {
        machine: String,
        summary: String,
        /// The rendered fix steps, "; "-joined (also in checks_json).
        instructions: String,
        /// The distinct `who` of every blocking gap — `safe_owner`, `makina`,
        /// `curator`, `provider`. Carried separately so no consumer has to parse
        /// the summary to find out whether the operator can fix this at all: a
        /// `makina` requirement must never be presented as theirs to remediate.
        owners: String,
        /// Serialized Vec<setup::Check> for machine-readable consumers.
        checks_json: String,
    },

    #[error("internal: {}", crate::redact::scrub(&.0.to_string()))]
    Internal(#[from] eyre::Report),
}

/// A service's Retry-After, capped as the curator feed
/// caps one: never more than one status period at the spawn default
/// (`tools::DEFAULT_SEVERITY_S`). No new number.
pub fn capped_retry_after(retry_after_s: Option<u64>) -> Option<u64> {
    retry_after_s.map(|s| s.min(crate::tools::DEFAULT_SEVERITY_S))
}

/// Words for an agent wallet short of gas. No units, no code.
#[cfg(feature = "write")]
pub(crate) fn operator_gas_short_sentence(chain: &str) -> String {
    let native = crate::kit_chain::network_by_key(chain).map_or("gas", |n| n.native_symbol);
    format!(
        "Your agent's wallet doesn't have enough {native} on {} to pay for this action, so \
         nothing was sent. Top it up, then try again.",
        crate::kit_chain::display_name(chain)
    )
}

/// The agent's next step for [`Error::OperatorGasShort`].
#[cfg(feature = "write")]
pub const OPERATOR_GAS_SHORT_NEXT: &str = "Nothing was sent. Tell the user the agent wallet needs gas on this network. get_gas_top_up says whether the Safe can refill it; prepare_gas_route can bring gas from another network. Then simulate again.";

/// In [`send_refused_for_gas_sentence`] only: how a review's stored reason is told apart.
pub(crate) const GAS_REFUSED_MARK: &str = "Orbit keeps watching it";

/// Words for a signed send that the network refused for want of gas.
#[cfg(feature = "write")]
pub(crate) fn send_refused_for_gas_sentence(chain: &str) -> String {
    let native = crate::kit_chain::network_by_key(chain).map_or("gas", |n| n.native_symbol);
    format!(
        "The network refused this action because your agent's wallet doesn't have enough {native} \
         on {}. It hasn't gone through as far as Orbit knows, and Orbit keeps watching it. Top the \
         wallet up, then have your agent repeat this same action, not start a new one.",
        crate::kit_chain::display_name(chain)
    )
}

/// The agent's next step for [`Error::SendRefusedForGas`].
#[cfg(feature = "write")]
pub const SEND_REFUSED_FOR_GAS_NEXT: &str = "The network refused the signed transaction for want of gas, and it may still go through. Tell the user the agent wallet needs gas on this network. get_gas_top_up says whether the Safe can refill it; prepare_gas_route can bring gas from another network. Then simulate again and execute with this same idempotency_key, never a new one: a new one could do the action twice.";

/// Owner-facing (relayed by the agent).
fn service_busy_sentence(service: &str, retry_after_s: Option<u64>) -> String {
    // makinax names the service in lowercase ("merkl"); owners read a name.
    let mut chars = service.chars();
    let service = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect::<String>(),
        None => String::new(),
    };
    match retry_after_s {
        Some(s) => format!("The {service} service is busy right now; try again in {s} seconds."),
        None => format!("The {service} service is busy right now; try again shortly."),
    }
}

impl Error {
    /// The typed `data` of a refusal the caller can act on, sent
    /// as invalid params (-32602). Retrying the same call unchanged gets the
    /// same answer, so each says `retry: false`.
    pub(crate) fn refusal_data(&self) -> Option<serde_json::Value> {
        Some(match self {
            Error::LibraryOutOfDate { loaded, onchain } => serde_json::json!({
                "code": "library_out_of_date",
                "loaded_root": loaded,
                "onchain_root": onchain,
                "retry": false,
                "next": LIBRARY_OUT_OF_DATE_NEXT,
            }),
            Error::PackageChainMismatch {
                package_id,
                machine,
                chain,
            } => serde_json::json!({
                "code": "package_chain_mismatch",
                "package_id": package_id,
                "machine": machine,
                "chain": chain,
                "retry": false,
                "next": "Pick a package that covers this Safe's network: list_packages with `chain` set to it lists them.",
            }),
            Error::OrbitUpdateRequired { package_id, field } => serde_json::json!({
                "code": "orbit_update_required",
                "package_id": package_id,
                "field": field,
                "retry": false,
                "next": "Update Orbit (update_orbit), then try again.",
            }),
            Error::PackageNotFound { package_id } => serde_json::json!({
                "code": "package_not_found",
                "package_id": package_id,
                "retry": false,
                "next": "Check the id against list_packages; the catalog has no package by this id.",
            }),
            Error::PackageNoLongerOffered { package_id } => serde_json::json!({
                "code": "package_no_longer_offered",
                "package_id": package_id,
                "retry": false,
                "next": "Pick a package from list_packages; its `no_longer_offered` list names the ones the curator retired.",
            }),
            _ => return None,
        })
    }

    /// The `data` of a failure on Orbit's side or a dependency's
    /// (sent as -32603), when Orbit can name it. `retry: true`
    /// only where waiting can change the answer.
    pub(crate) fn server_side_data(&self) -> Option<serde_json::Value> {
        Some(match self {
            // An RPC error also carries permanent answers (a zero price, an
            // out-of-range decimals read), so it claims nothing about retry.
            Error::Rpc(_) => serde_json::json!({ "code": "rpc_error" }),
            // Waiting does not fix it, so no retry is claimed.
            #[cfg(feature = "write")]
            Error::TrialRunUnavailable { code, .. } => serde_json::json!({ "code": code }),
            // The transaction may be on chain: never "retry" with a new key.
            #[cfg(feature = "write")]
            Error::BroadcastUnknown(_) => serde_json::json!({
                "code": "broadcast_unknown",
                "retry": false,
                "next": crate::writes::execute::UNCERTAIN_NEXT,
            }),
            Error::ServiceBusy {
                service,
                retry_after_s,
            } => serde_json::json!({
                "code": "service_busy",
                "service": service,
                "retry": true,
                "retry_after_s": retry_after_s,
            }),
            Error::CatalogBusy { package_id, .. } => serde_json::json!({
                "code": "catalog_busy",
                "package_id": package_id,
                "retry": true,
            }),
            Error::CatalogUnavailable { .. } => {
                serde_json::json!({ "code": "catalog_unavailable", "retry": true })
            }
            Error::CatalogUnpinned { .. } => {
                serde_json::json!({ "code": "catalog_unpinned", "retry": false })
            }
            Error::CatalogUnverified { .. } => {
                serde_json::json!({ "code": "catalog_unverified", "retry": false })
            }
            _ => return None,
        })
    }
}

impl From<config::ConfigError> for Error {
    fn from(e: config::ConfigError) -> Self {
        Error::Config(e.to_string())
    }
}

impl From<toml::de::Error> for Error {
    fn from(e: toml::de::Error) -> Self {
        Error::Config(e.to_string())
    }
}

/// Fold the neutral library's error into this product's richer one.
///
/// Variant-to-variant where a home exists; `ForkBackend` and
/// `SwapperNotConfigured` map losslessly (no field dropped or defaulted),
/// since this product's logic matches on these fields. Makinax variants
/// (`SimFailed`, `ForkBackend`, `QuoteNotFound`, `QuoteStale`,
/// `SwapperNotConfigured`, `HookRefused`) whose root targets are
/// `#[cfg(feature = "write")]`-only fold into `Error::Internal` under the
/// read-only build, where nothing constructs them.
impl From<makinax::ext::Error> for Error {
    fn from(e: makinax::ext::Error) -> Self {
        match e {
            makinax::ext::Error::Config(m) => Error::Config(crate::redact::scrub(&m)),
            makinax::ext::Error::Io(e) => Error::Io(e),
            // makinax builds these from alloy/reqwest
            // errors, whose text carries the full request URL.
            makinax::ext::Error::Rpc(m) => Error::Rpc(crate::redact::scrub(&m)),
            makinax::ext::Error::Rootfile(m) => Error::Rootfile(crate::redact::scrub(&m)),
            makinax::ext::Error::Merkle(m) => Error::Merkle(m),
            makinax::ext::Error::RootMismatch { loaded, onchain } => {
                Error::LibraryOutOfDate { loaded, onchain }
            }
            makinax::ext::Error::UnknownModule(m) => Error::UnknownMachine(m),
            makinax::ext::Error::UnknownAction(m) => Error::UnknownAction(m),
            makinax::ext::Error::InvalidParams(m) => Error::InvalidParams(crate::redact::scrub(&m)),
            // Keeps this product's exact wording; makinax's own `MetaTypeSlot`
            // Display is neutral. Pinned by
            // `meta_type_slot_restores_the_exact_pre_split_wording` below. Same
            // for `UnknownParam`, pinned by
            // `unknown_param_restores_the_exact_pre_split_wording`.
            makinax::ext::Error::UnknownParam { action, param } => {
                Error::UnknownParam { action, param }
            }
            makinax::ext::Error::MetaTypeSlot { action, slot } => Error::InvalidParams(format!(
                "action `{}` has a meta-type slot `{}` (not supported in Phase 1)",
                action, slot
            )),
            // Keeps this product's exact wording; makinax's own `ArgCount`
            // Display is neutral ("N supplied"). This is the one place "manifest
            // supplies" is spelled out, pinned by
            // `arg_count_restores_the_exact_pre_split_wording` below.
            makinax::ext::Error::ArgCount {
                sig,
                expected,
                supplied,
            } => Error::Config(format!(
                "declared requirement: `{sig}` takes {expected} args, manifest supplies {supplied}"
            )),
            // No root variant is FetchRefused-shaped; InvalidParams is the
            // closest existing home (a fetched-data mismatch IS an invalid
            // param from the caller's point of view).
            makinax::ext::Error::FetchRefused(m) => Error::InvalidParams(crate::redact::scrub(&m)),
            // A fetch service answered HTTP 429 (today only the Merkl rewards
            // fetcher). Not the caller's input: a typed, retryable refusal.
            makinax::ext::Error::FetchRateLimited {
                service,
                retry_after_s,
            } => Error::ServiceBusy {
                service,
                retry_after_s: capped_retry_after(retry_after_s),
            },

            #[cfg(feature = "write")]
            makinax::ext::Error::SimFailed { code, explanation } => Error::SimFailed {
                code,
                explanation,
                // makinax carries no remediation/trace payload for this
                // variant; the default is "none".
                remediation: None,
                details: None,
            },
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::SimFailed { code, explanation } => {
                Error::Internal(eyre::eyre!("simulation failed: [{code}] {explanation}"))
            }

            #[cfg(feature = "write")]
            makinax::ext::Error::ForkBackend {
                chain,
                phase,
                fork_source,
                detail,
            } => Error::ForkBackend {
                chain,
                phase,
                // The source endpoint keeps only scheme+host.
                fork_source: crate::redact::url(&fork_source),
                detail: crate::redact::url(&detail),
            },
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::ForkBackend {
                chain,
                phase,
                fork_source,
                detail,
            } => Error::Internal(eyre::eyre!(
                "fork backend failed for chain `{chain}` during {phase} (fork source: {}): {}",
                crate::redact::url(&fork_source),
                crate::redact::url(&detail)
            )),

            #[cfg(feature = "write")]
            makinax::ext::Error::SimulationRequired => Error::SimulationRequired,
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::SimulationRequired => Error::Internal(eyre::eyre!(
                "simulation required: no valid receipt for these exact call params"
            )),

            #[cfg(feature = "write")]
            makinax::ext::Error::SimulationStale {
                issued,
                current,
                ttl,
            } => Error::SimulationStale {
                issued,
                current,
                ttl,
            },
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::SimulationStale {
                issued,
                current,
                ttl,
            } => Error::Internal(eyre::eyre!(
                "simulation stale: receipt issued at block {issued}, current block {current}, ttl {ttl} blocks"
            )),

            // The mainnet-on-dev refusals map to `Error::Config` with this
            // product's exact text, including the "Restart the MCP server" remedy
            // makinax's own text cannot name.
            makinax::ext::Error::MainnetOnDevEndpoint { chain } => Error::Config(format!(
                "refusing to run a MAINNET-targeted simulation on chain `{chain}`'s dev endpoint: \
                 `dev_rpc_urls.{chain}` is configured and every facts sim resolves to it, so the \
                 answer would describe dev state while the transaction goes to the live chain. \
                 Remove `dev_rpc_urls.{chain}` for mainnet operation, or configure [tenderly] as \
                 the facts-sim backend."
            )),
            makinax::ext::Error::MainnetOnDevFork { chain, dev_writes } => Error::Config(format!(
                "refusing to run a MAINNET-targeted simulation on chain `{chain}`'s warm fork: it \
                 has taken {dev_writes} dev execution(s), so it no longer re-anchors and is frozen \
                 with dev state applied. Restart the MCP server for a clean fork (dev-write marks \
                 are in-memory), or configure [tenderly] as the facts-sim backend."
            )),

            #[cfg(feature = "write")]
            makinax::ext::Error::QuoteNotFound(m) => Error::QuoteNotFound(m),
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::QuoteNotFound(m) => {
                Error::Internal(eyre::eyre!("quote not found: {m}"))
            }

            #[cfg(feature = "write")]
            makinax::ext::Error::QuoteStale { age_s, ttl_s } => Error::QuoteStale { age_s, ttl_s },
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::QuoteStale { age_s, ttl_s } => {
                Error::Internal(eyre::eyre!("quote stale: {age_s}s old, ttl {ttl_s}s"))
            }

            #[cfg(feature = "write")]
            makinax::ext::Error::SwapperNotConfigured {
                machine,
                adapter,
                swapper_id,
                registration,
                router,
                module,
                calldata,
                remedy,
            } => Error::SwapperNotConfigured {
                machine,
                adapter,
                swapper_id,
                registration,
                router,
                module,
                calldata,
                remedy,
            },
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::SwapperNotConfigured {
                adapter,
                machine,
                remedy,
                ..
            } => Error::Internal(eyre::eyre!(
                "swap adapter `{adapter}` has no swapperId mapping on machine `{machine}`: {remedy}"
            )),

            #[cfg(feature = "write")]
            makinax::ext::Error::HookRefused(explanation) => Error::PolicyDenied {
                rule: "pre_send_hook".to_string(),
                explanation,
                remediation: None,
            },
            #[cfg(not(feature = "write"))]
            makinax::ext::Error::HookRefused(explanation) => {
                Error::Internal(eyre::eyre!("send refused by pre-send hook: {explanation}"))
            }

            makinax::ext::Error::Internal(report) => Error::Internal(report),
        }
    }
}

#[cfg(test)]
mod makinax_error_mapping_tests {
    use super::*;

    /// On both builds: the typed data of the refusals an agent
    /// can act on, and of a dependency Orbit couldn't reach.
    #[test]
    fn actionable_and_server_side_errors_carry_codes() {
        let e = Error::LibraryOutOfDate {
            loaded: "0xa".into(),
            onchain: "0xb".into(),
        };
        assert_eq!(e.refusal_data().unwrap()["code"], "library_out_of_date");
        assert!(e.server_side_data().is_none());
        let e = Error::Rpc("x".into());
        assert!(e.refusal_data().is_none());
        assert_eq!(
            e.server_side_data(),
            Some(serde_json::json!({"code": "rpc_error"})),
            "an RPC error claims nothing about retry"
        );
        assert!(Error::Config("x".into()).refusal_data().is_none());
        assert!(Error::Config("x".into()).server_side_data().is_none());
    }

    #[test]
    fn root_mismatch_becomes_library_out_of_date() {
        let e: Error = makinax::ext::Error::RootMismatch {
            loaded: "0xaaa".into(),
            onchain: "0xbbb".into(),
        }
        .into();
        match e {
            Error::LibraryOutOfDate { loaded, onchain } => {
                assert_eq!(loaded, "0xaaa");
                assert_eq!(onchain, "0xbbb");
            }
            other => panic!("expected LibraryOutOfDate, got {other:?}"),
        }
    }

    #[test]
    fn meta_type_slot_restores_the_exact_pre_split_wording() {
        let e: Error = makinax::ext::Error::MetaTypeSlot {
            action: "p.swap.usdc".into(),
            slot: "route".into(),
        }
        .into();
        match &e {
            Error::InvalidParams(m) => assert_eq!(
                m,
                "action `p.swap.usdc` has a meta-type slot `route` (not supported in Phase 1)"
            ),
            other => panic!("expected InvalidParams, got {other:?}"),
        }
        assert_eq!(
            e.to_string(),
            "invalid params: action `p.swap.usdc` has a meta-type slot `route` (not supported in Phase 1)"
        );
    }

    /// A fetch service's 429 is a
    /// busy, retryable answer on the service's side, and the wait it asks
    /// for is capped as the curator feed caps a Retry-After.
    #[test]
    fn a_rate_limited_fetch_is_busy_and_retryable_with_a_capped_wait() {
        let e: Error = makinax::ext::Error::FetchRateLimited {
            service: "merkl".into(),
            retry_after_s: Some(30),
        }
        .into();
        assert_eq!(
            e.to_string(),
            "The Merkl service is busy right now; try again in 30 seconds."
        );
        let data = e.server_side_data().expect("typed");
        assert_eq!(data["code"], "service_busy");
        assert_eq!(data["retry"], true);
        assert_eq!(data["retry_after_s"], 30);
        assert!(e.refusal_data().is_none(), "not the caller's input");

        let hostile: Error = makinax::ext::Error::FetchRateLimited {
            service: "merkl".into(),
            retry_after_s: Some(4_294_967_295),
        }
        .into();
        let cap = crate::tools::DEFAULT_SEVERITY_S;
        assert_eq!(hostile.server_side_data().unwrap()["retry_after_s"], cap);
        assert_eq!(
            hostile.to_string(),
            format!("The Merkl service is busy right now; try again in {cap} seconds.")
        );
        let none: Error = makinax::ext::Error::FetchRateLimited {
            service: "merkl".into(),
            retry_after_s: None,
        }
        .into();
        assert_eq!(
            none.to_string(),
            "The Merkl service is busy right now; try again shortly."
        );
    }

    #[test]
    fn unknown_param_restores_the_exact_pre_split_wording() {
        let e: Error = makinax::ext::Error::UnknownParam {
            action: "p.deposit.usdc".into(),
            param: "bogus".into(),
        }
        .into();
        assert!(matches!(&e, Error::UnknownParam { .. }), "{e:?}");
        assert_eq!(
            e.to_string(),
            "invalid params: action `p.deposit.usdc` has no runtime param `bogus`; fixed values require a newly composed root"
        );
    }

    #[test]
    fn unknown_action_keeps_its_name() {
        let e: Error = makinax::ext::Error::UnknownAction("nope.nope".into()).into();
        match e {
            Error::UnknownAction(m) => assert_eq!(m, "nope.nope"),
            other => panic!("expected UnknownAction, got {other:?}"),
        }
    }

    #[test]
    fn unknown_module_becomes_unknown_machine() {
        let e: Error = makinax::ext::Error::UnknownModule("m1".into()).into();
        match e {
            Error::UnknownMachine(m) => assert_eq!(m, "m1"),
            other => panic!("expected UnknownMachine, got {other:?}"),
        }
    }

    #[test]
    fn fetch_refused_becomes_invalid_params() {
        let e: Error = makinax::ext::Error::FetchRefused("recipient mismatch".into()).into();
        match e {
            Error::InvalidParams(m) => assert_eq!(m, "recipient mismatch"),
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    /// Pins this product's wording for the arity check: makinax's own
    /// `ArgCount` says "N supplied"; only this mapping says "manifest supplies
    /// N".
    #[test]
    fn arg_count_restores_the_exact_pre_split_wording() {
        let e: Error = makinax::ext::Error::ArgCount {
            sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
            expected: 5,
            supplied: 2,
        }
        .into();
        match e {
            Error::Config(m) => assert_eq!(
                m,
                "declared requirement: `setFeedRoute(address,address,uint256,address,uint256)` \
                 takes 5 args, manifest supplies 2"
            ),
            other => panic!("expected Config, got {other:?}"),
        }
    }

    #[test]
    fn config_io_and_internal_pass_through() {
        let e: Error = makinax::ext::Error::Config("bad config".into()).into();
        assert!(matches!(e, Error::Config(m) if m == "bad config"));

        let io = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        let e: Error = makinax::ext::Error::Io(io).into();
        assert!(matches!(e, Error::Io(_)));

        let e: Error = makinax::ext::Error::Internal(eyre::eyre!("boom")).into();
        assert!(e.to_string().contains("boom"));
    }

    /// The receipt refusals map variant-to-variant, so this product's own
    /// Display (naming `simulate_action`) is what renders.
    #[cfg(feature = "write")]
    #[test]
    fn simulation_required_and_stale_map_losslessly() {
        let e: Error = makinax::ext::Error::SimulationRequired.into();
        assert!(matches!(e, Error::SimulationRequired));
        assert_eq!(
            e.to_string(),
            "simulation required: no valid sim_receipt for these exact tx params — call simulate_action first"
        );
        let e: Error = makinax::ext::Error::SimulationStale {
            issued: 100,
            current: 121,
            ttl: 20,
        }
        .into();
        match e {
            Error::SimulationStale {
                issued,
                current,
                ttl,
            } => assert_eq!((issued, current, ttl), (100, 121, 20)),
            other => panic!("expected SimulationStale, got {other:?}"),
        }
    }

    /// Read-only build: the root has no `SimulationRequired`/`SimulationStale`
    /// variants (write-only), but makinax's are ungated and so constructible
    /// here; they fold into `Internal`, keeping every field in the text.
    #[cfg(not(feature = "write"))]
    #[test]
    fn simulation_required_and_stale_fold_into_internal_in_read_only() {
        let e: Error = makinax::ext::Error::SimulationRequired.into();
        match e {
            Error::Internal(r) => assert_eq!(
                r.to_string(),
                "simulation required: no valid receipt for these exact call params"
            ),
            other => panic!("expected Internal, got {other:?}"),
        }
        let e: Error = makinax::ext::Error::SimulationStale {
            issued: 100,
            current: 121,
            ttl: 20,
        }
        .into();
        match e {
            Error::Internal(r) => assert_eq!(
                r.to_string(),
                "simulation stale: receipt issued at block 100, current block 121, ttl 20 blocks"
            ),
            other => panic!("expected Internal, got {other:?}"),
        }
    }

    /// Pins this product's exact text for the mainnet-on-dev refusals.
    #[test]
    fn mainnet_on_dev_refusals_restore_the_exact_config_text() {
        let e: Error = makinax::ext::Error::MainnetOnDevEndpoint {
            chain: "base".into(),
        }
        .into();
        match e {
            Error::Config(m) => assert_eq!(
                m,
                "refusing to run a MAINNET-targeted simulation on chain `base`'s dev endpoint: `dev_rpc_urls.base` is configured and every facts sim resolves to it, so the answer would describe dev state while the transaction goes to the live chain. Remove `dev_rpc_urls.base` for mainnet operation, or configure [tenderly] as the facts-sim backend."
            ),
            other => panic!("expected Config, got {other:?}"),
        }
        let e: Error = makinax::ext::Error::MainnetOnDevFork {
            chain: "mainnet".into(),
            dev_writes: 3,
        }
        .into();
        match e {
            Error::Config(m) => assert_eq!(
                m,
                "refusing to run a MAINNET-targeted simulation on chain `mainnet`'s warm fork: it has taken 3 dev execution(s), so it no longer re-anchors and is frozen with dev state applied. Restart the MCP server for a clean fork (dev-write marks are in-memory), or configure [tenderly] as the facts-sim backend."
            ),
            other => panic!("expected Config, got {other:?}"),
        }
    }

    #[cfg(feature = "write")]
    #[test]
    fn hook_refused_becomes_policy_denied_pre_send_hook() {
        let e: Error = makinax::ext::Error::HookRefused("refused by hook".into()).into();
        match e {
            Error::PolicyDenied {
                rule,
                explanation,
                remediation,
            } => {
                assert_eq!(rule, "pre_send_hook");
                assert_eq!(explanation, "refused by hook");
                assert!(remediation.is_none());
            }
            other => panic!("expected PolicyDenied, got {other:?}"),
        }
    }

    #[cfg(feature = "write")]
    #[test]
    fn sim_failed_fills_extra_fields_with_none() {
        let e: Error = makinax::ext::Error::SimFailed {
            code: "REVERT".into(),
            explanation: "insufficient balance".into(),
        }
        .into();
        match e {
            Error::SimFailed {
                code,
                explanation,
                remediation,
                details,
            } => {
                assert_eq!(code, "REVERT");
                assert_eq!(explanation, "insufficient balance");
                assert!(remediation.is_none());
                assert!(details.is_none());
            }
            other => panic!("expected SimFailed, got {other:?}"),
        }
    }

    /// The mapping is LOSSLESS: makinax's `ForkBackend` carries the same four
    /// fields as root's, and every one of them must land untouched.
    #[cfg(feature = "write")]
    #[test]
    fn fork_backend_maps_all_four_fields_losslessly() {
        let e: Error = makinax::ext::Error::ForkBackend {
            chain: "base".into(),
            phase: "spawn".into(),
            fork_source: "https://example.invalid".into(),
            detail: "timed out".into(),
        }
        .into();
        match e {
            Error::ForkBackend {
                chain,
                phase,
                fork_source,
                detail,
            } => {
                assert_eq!(chain, "base");
                assert_eq!(phase, "spawn");
                // A private host is not shown.
                assert_eq!(fork_source, "[endpoint]");
                assert_eq!(detail, "timed out");
            }
            other => panic!("expected ForkBackend, got {other:?}"),
        }
    }

    #[cfg(feature = "write")]
    #[test]
    fn quote_not_found_round_trips() {
        let e: Error = makinax::ext::Error::QuoteNotFound("q-123".into()).into();
        assert!(matches!(e, Error::QuoteNotFound(m) if m == "q-123"));
    }

    #[cfg(feature = "write")]
    #[test]
    fn quote_stale_round_trips_both_fields() {
        let e: Error = makinax::ext::Error::QuoteStale {
            age_s: 42,
            ttl_s: 30,
        }
        .into();
        match e {
            Error::QuoteStale { age_s, ttl_s } => {
                assert_eq!(age_s, 42);
                assert_eq!(ttl_s, 30);
            }
            other => panic!("expected QuoteStale, got {other:?}"),
        }
    }

    /// Same losslessness requirement as `ForkBackend` above, for the 8-field
    /// `SwapperNotConfigured` — including `registration`, the `&'static str`
    /// shared via `makinax::ext::swappers`.
    #[cfg(feature = "write")]
    #[test]
    fn swapper_not_configured_maps_every_field_losslessly() {
        let e: Error = makinax::ext::Error::SwapperNotConfigured {
            machine: "demo".into(),
            adapter: "kyber".into(),
            swapper_id: Some(3),
            registration: crate::chain::swappers::REG_ABSENT,
            router: "0xrouter".into(),
            module: "0xmodule".into(),
            calldata: Some("0xdeadbeef".into()),
            remedy: "register it".into(),
        }
        .into();
        match e {
            Error::SwapperNotConfigured {
                machine,
                adapter,
                swapper_id,
                registration,
                router,
                module,
                calldata,
                remedy,
            } => {
                assert_eq!(machine, "demo");
                assert_eq!(adapter, "kyber");
                assert_eq!(swapper_id, Some(3));
                assert_eq!(registration, crate::chain::swappers::REG_ABSENT);
                assert_eq!(router, "0xrouter");
                assert_eq!(module, "0xmodule");
                assert_eq!(calldata.as_deref(), Some("0xdeadbeef"));
                assert_eq!(remedy, "register it");
            }
            other => panic!("expected SwapperNotConfigured, got {other:?}"),
        }
    }

    #[cfg(not(feature = "write"))]
    #[test]
    fn write_only_variants_fold_into_internal_on_the_read_only_build() {
        let e: Error = makinax::ext::Error::HookRefused("refused by hook".into()).into();
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
        let e: Error = makinax::ext::Error::SimFailed {
            code: "REVERT".into(),
            explanation: "insufficient balance".into(),
        }
        .into();
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
        let e: Error = makinax::ext::Error::ForkBackend {
            chain: "base".into(),
            phase: "spawn".into(),
            fork_source: "https://example.invalid".into(),
            detail: "timed out".into(),
        }
        .into();
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
        let e: Error = makinax::ext::Error::QuoteNotFound("q-123".into()).into();
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
        let e: Error = makinax::ext::Error::QuoteStale {
            age_s: 42,
            ttl_s: 30,
        }
        .into();
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
        let e: Error = makinax::ext::Error::SwapperNotConfigured {
            machine: "demo".into(),
            adapter: "kyber".into(),
            swapper_id: Some(3),
            registration: crate::chain::swappers::REG_ABSENT,
            router: "0xrouter".into(),
            module: "0xmodule".into(),
            calldata: None,
            remedy: "register it".into(),
        }
        .into();
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
    }
}

/// A refusal reads as a sentence, never behind a "config:" label; a policy
/// refusal shows the sentence only (the rule id travels in the structured
/// payload).
#[cfg(test)]
mod refusal_prefix_tests {
    use super::*;

    #[test]
    fn a_config_refusal_has_no_config_prefix() {
        let e = Error::Config("no config file at the usual place".into());
        assert_eq!(e.to_string(), "no config file at the usual place");
    }

    #[test]
    fn a_secret_in_a_config_refusal_is_still_scrubbed() {
        let e = Error::Config("rpc https://x.example/v2/abcdefabcdefabcdefabcdef12345678".into());
        assert!(
            !e.to_string().contains("abcdefabcdefabcdefabcdef12345678"),
            "{e}"
        );
    }

    #[test]
    fn no_typed_config_variant_starts_with_config() {
        let collision = Error::InstructionKeyCollision {
            file: "a.yaml".into(),
            first: "p1".into(),
            second: "p2".into(),
        };
        for e in [collision, Error::SubscriptionBusy] {
            assert!(!e.to_string().starts_with("config:"), "{e}");
        }
    }

    #[test]
    fn makinax_config_errors_reach_the_owner_without_the_prefix() {
        let e: Error = makinax::ext::Error::Config("module address unset".into()).into();
        assert_eq!(e.to_string(), "module address unset");
        let e: Error = makinax::ext::Error::MainnetOnDevEndpoint {
            chain: "base".into(),
        }
        .into();
        assert!(e.to_string().starts_with("refusing to run"), "{e}");
    }

    #[cfg(feature = "write")]
    #[test]
    fn a_policy_refusal_shows_only_the_owner_sentence() {
        let e = Error::PolicyDenied {
            rule: "core_quote.quote_undeclared".into(),
            explanation: "Your Hyperliquid package doesn't say how to price this.".into(),
            remediation: None,
        };
        assert_eq!(
            e.to_string(),
            "Your Hyperliquid package doesn't say how to price this."
        );
    }
}

impl Error {
    /// The text an audit line records. The owner-facing `Display` of a policy
    /// refusal is the plain sentence only; the audit keeps the rule id
    /// beside it, so a refusal can still be traced to the rule that made it.
    pub fn audit_text(&self) -> String {
        match self {
            #[cfg(feature = "write")]
            Error::PolicyDenied {
                rule, explanation, ..
            } => format!(
                "policy denied [{rule}]: {}",
                crate::redact::scrub(explanation)
            ),
            other => other.to_string(),
        }
    }
}
