//! Perform a step, with two resume rules: write a receipt only after the
//! chain confirms, and never retry an irreversible step on a stale verdict.
//! [`may_perform`] allows `NotDone` only — not `Unknown`.

use super::quick_setup::{ChainSays, QuickSetupState, Receipt, StepVerdict};
use alloy::primitives::Address;
use alloy::providers::Provider;

/// Whether a step may be performed right now, given a FRESH verdict.
///
/// The caller guarantees the verdict is fresh; this refuses everything except an
/// explicit "it has not happened".
pub fn may_perform(state: QuickSetupState, fresh: &StepVerdict) -> Result<(), String> {
    match fresh {
        StepVerdict::NotDone(_) => Ok(()),
        StepVerdict::Done => Err(format!(
            "{} is already done — performing it again would be a second attempt at a step the \
             chain says has already happened",
            state.label()
        )),
        StepVerdict::Unknown { why, .. } => Err(format!(
            "{} cannot be performed because nobody knows whether it already happened: {why}. \
             This is a WAIT, not a go-ahead{}",
            state.label(),
            if state.is_irreversible() {
                " — and this step is irreversible, so acting on a guess deploys a second one"
            } else {
                ""
            }
        )),
        StepVerdict::Contradicted {
            receipt_says,
            chain_says,
        } => Err(format!(
            "{} cannot be performed while the record and the chain disagree. Recorded: \
             {receipt_says}. Actual: {chain_says}",
            state.label()
        )),
        // Refused, so `Skipped` never decays into `Done`: a skip lets the run continue
        // (`may_advance`) but the step must not be performed. `Waiting` is refused for
        // the same reason as `Unknown`: the blocker is a person. The instruction is
        // carried verbatim because the reader acts on it.
        StepVerdict::Waiting { on, .. } => Err(format!(
            "{} is waiting on somebody: {on}. Performing it now would not change that",
            state.label()
        )),
        StepVerdict::Skipped { reason } => Err(format!(
            "{} was SKIPPED and must not be performed: {reason}. A skip is a decision, not a \
             gap to be filled in",
            state.label()
        )),
    }
}

/// The only way to produce a [`Receipt`].
///
/// `chain` must be read after the step was performed. Every branch that is not
/// "the predicted thing is there" refuses, saying which bad outcome it is (retry,
/// wait, or stop and look). Presence cannot distinguish "not there" from "not there
/// yet", so the WAIT branch is applied by [`refusal_with_cause`], which also sees
/// the broadcast's outcome.
pub fn receipt_if_confirmed(
    state: QuickSetupState,
    chain_name: &str,
    predicted: Option<Address>,
    chain: &ChainSays,
) -> Result<Receipt, String> {
    let base = |actual: Option<Address>| Receipt {
        state,
        chain: chain_name.to_string(),
        predicted,
        actual,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    };

    match (predicted, chain) {
        (Some(p), ChainSays::Present(a)) if *a == p => Ok(base(Some(*a))),

        // Something is there, but not what this run predicted: never record it.
        (Some(p), ChainSays::Present(a)) => Err(format!(
            "{} produced {a}, but this run predicted {p} — recording that would attach this run \
             to an artifact it did not create",
            state.label()
        )),

        (_, ChainSays::Absent) => Err(format!(
            "{} did not land — the chain has nothing at the predicted address. No receipt is \
             written, so a retry will judge it fresh",
            state.label()
        )),

        (_, ChainSays::Unreadable { why, .. }) => Err(format!(
            "{} could not be CONFIRMED, so no receipt is written: {why}. The step may well have \
             succeeded; a receipt written now would be a claim nobody checked",
            state.label()
        )),

        // A step with no address of its own; the caller has already confirmed it.
        (None, ChainSays::NotAddressable) => Ok(base(None)),

        (Some(p), ChainSays::NotAddressable) => Err(format!(
            "{} predicted {p} but its confirmation says it has no address to check — one of the \
             two is wrong, and guessing which is how a receipt stops meaning anything",
            state.label()
        )),

        (None, ChainSays::Present(a)) => Err(format!(
            "{} predicted no address, but {a} is what the confirmation names — refusing rather \
             than adopting an address this run cannot account for",
            state.label()
        )),

        // The ownership transfer's confirmation is an owner set, and its receipt must
        // record what the user asked for, which this function does not have.
        (_, ChainSays::OwnerSet { .. }) => Err(format!(
            "{} is confirmed by an owner set, not an address — use \
             `transfer_receipt_if_confirmed`, which records the signers and threshold that were \
             requested",
            state.label()
        )),
    }
}

/// The receipt for `OWNERSHIP_TRANSFERRED`.
///
/// It carries the request (the signers and threshold the user named); confirmation
/// is [`crate::onboard::transfer::final_owner_set_is_exact`], the same predicate
/// `step_verdict` consults.
pub fn transfer_receipt_if_confirmed(
    chain_name: &str,
    operator: Address,
    signers: &[Address],
    threshold: u64,
    chain: &ChainSays,
) -> Result<Receipt, String> {
    let state = QuickSetupState::OwnershipTransferred;
    match chain {
        ChainSays::OwnerSet {
            owners,
            threshold: on_chain,
        } => {
            crate::onboard::transfer::final_owner_set_is_exact(
                owners, *on_chain, operator, signers, threshold,
            )?;
            Ok(Receipt {
                state,
                chain: chain_name.to_string(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: Some(super::quick_setup::ExpectedOwners {
                    signers: signers.to_vec(),
                    threshold,
                    operator,
                }),
                inputs: None,
            })
        }
        ChainSays::Unreadable { why, .. } => Err(format!(
            "the transfer could not be CONFIRMED, so no receipt is written: {why}"
        )),
        other => Err(format!(
            "the transfer is confirmed by reading the Safe's owner wallets; the chain answered {other:?}"
        )),
    }
}

alloy::sol! {
    #[sol(rpc)]
    #[allow(missing_docs)]
    interface ISafeProxyFactoryExec {
        function createProxyWithNonce(address singleton, bytes initializer, uint256 saltNonce)
            external returns (address);
        function proxyCreationCode() external pure returns (bytes);
    }

    #[sol(rpc)]
    #[allow(missing_docs)]
    interface ISafeExec {
        function getOwners() external view returns (address[]);
        function getThreshold() external view returns (uint256);
        function execTransaction(
            address to, uint256 value, bytes data, uint8 operation,
            uint256 safeTxGas, uint256 baseGas, uint256 gasPrice,
            address gasToken, address refundReceiver, bytes signatures
        ) external returns (bool);
    }
}

/// `provider.createModuleFree(params, salt)` (the provider's own two-argument call,
/// no referral key) simulated from `safe` at `block` must return the module Orbit
/// predicts for the salt it would choose.
async fn provider_creation_preflight(
    reader: &crate::chain::provider::RootProvider,
    source: crate::chain::module_factory::ModuleSource,
    orbit: alloy::primitives::Address,
    safe: alloy::primitives::Address,
    block: u64,
) -> Result<(), String> {
    // Every read of this preflight is at the same pinned block.
    let at = alloy::eips::BlockId::from(block);
    let target = crate::onboard::quick_setup::module_clone_target_at(reader, source, at).await?;
    let (salt, _reused) =
        crate::onboard::quick_setup::select_module_salt_at(reader, target, safe, None, at).await?;
    let expected =
        crate::onboard::quick_setup::predicted_module_checked_at(reader, target, safe, salt, at)
            .await?;
    // A raw eth_call with no gas fields: the Safe doesn't exist yet and holds no ETH,
    // and priced calls would be refused for funds. Unpriced, nodes run it free.
    use alloy::sol_types::SolCall as _;
    let data = crate::chain::module_factory::IOrbitProvider::createModuleFreeCall {
        params: crate::chain::module_factory::walled_init(safe),
        salt,
    }
    .abi_encode();
    let call = serde_json::json!({
        "from": safe,
        "to": orbit,
        "data": alloy::primitives::Bytes::from(data),
    });
    let at = format!("{block:#x}");
    let raw = unpriced_call(reader, call, at, safe).await;
    let simulated = raw
        .and_then(|out| {
            crate::chain::module_factory::IOrbitProvider::createModuleFreeCall::abi_decode_returns(
                &out,
            )
            .map_err(|e| (e.to_string(), None))
        })
        .map_err(|(first, retry)| simulation_failure(&first, retry.as_deref()))?;
    if simulated != expected {
        return Err(format!(
            "the module provider would create {simulated}, but Orbit predicts {expected}; no Safe was deployed"
        ));
    }
    Ok(())
}

/// A raw, unpriced `eth_call` at `at`; on an error, asked once more with a balance
/// override for `safe` only (some nodes charge an unpriced call at the base fee and
/// the Safe-to-be holds no funds). When both fail, both errors are kept.
async fn unpriced_call(
    reader: &crate::chain::provider::RootProvider,
    call: serde_json::Value,
    at: String,
    safe: alloy::primitives::Address,
) -> Result<alloy::primitives::Bytes, (String, Option<String>)> {
    use alloy::providers::Provider as _;
    match reader
        .raw_request::<_, alloy::primitives::Bytes>("eth_call".into(), (call.clone(), at.clone()))
        .await
    {
        Ok(out) => Ok(out),
        Err(first) => {
            let overrides =
                serde_json::json!({ format!("{safe:?}"): { "balance": "0xde0b6b3a7640000" } });
            reader
                .raw_request::<_, alloy::primitives::Bytes>(
                    "eth_call".into(),
                    (call, at, overrides),
                )
                .await
                .map_err(|retry| (first.to_string(), Some(retry.to_string())))
        }
    }
}

/// Why the provider's creation couldn't be simulated. The first error is the
/// reason; when the retry with a balance override failed too, its error is kept
/// beside it (some connections don't take overrides).
pub(crate) fn simulation_failure(first: &str, retry: Option<&str>) -> String {
    match retry {
        None => format!(
            "the module provider's creation could not be simulated before creating a Safe: {first}; no Safe was deployed"
        ),
        Some(retry) => format!(
            "the module provider's creation could not be simulated before creating a Safe: {first}; no Safe was deployed (asked again with a balance override for the Safe-to-be, which also failed, possibly because this connection doesn't support overrides: {retry})"
        ),
    }
}

/// Whether a Safe may be created on a chain whose modules come from Orbit's provider, from the
/// provider's route. A closed route refuses with what the person can do; a route that couldn't be
/// read is a wait. Neither creates a Safe, and neither is answered by using another module source.
pub(crate) fn provider_route_gate(
    route: crate::chain::module_factory::CreationRoute,
) -> Result<(), StepFailure> {
    use crate::chain::module_factory::{
        CreationRoute, PROVIDER_UNCHECKED, provider_closed_next_step,
    };
    match route {
        CreationRoute::Free => Ok(()),
        CreationRoute::ProviderClosed(why) => Err(StepFailure {
            kind: super::runner::StopKind::FactoryClosed,
            broadcast: None,
            message: format!(
                "{why}, so no Safe was created. {}",
                provider_closed_next_step(&why)
            ),
        }),
        CreationRoute::Unasked(why) => Err(StepFailure {
            kind: super::runner::StopKind::Wait,
            broadcast: None,
            message: format!("{PROVIDER_UNCHECKED} No Safe was created. ({why})"),
        }),
        CreationRoute::Restricted => Err(
            "could not verify Orbit's module provider before creating a Safe; no Safe was deployed"
                .to_string()
                .into(),
        ),
    }
}

/// A read before Safe creation that got no usable answer: a wait, never a failed setup.
pub const NETWORK_UNCHECKED: &str =
    "Orbit couldn't check the network just now, so nothing was created. Try again in a moment.";

fn unread(what: &str, e: impl std::fmt::Display) -> StepFailure {
    StepFailure {
        kind: super::runner::StopKind::Wait,
        broadcast: None,
        message: format!("{NETWORK_UNCHECKED}{FAILED_READ}{what}: {e}"),
    }
}

/// Between the stop's sentence and the read behind it, until the run splits them.
const FAILED_READ: &str = "\nFailed read: ";

/// The lines a failed step adds to the run: the read that got no answer first, if that is why, and
/// the stop's own sentence last.
pub(super) fn failure_lines(message: String) -> Vec<String> {
    match message.split_once(FAILED_READ) {
        Some((stop, read)) => vec![unanswered_read(read), stop.to_string()],
        None => vec![message],
    }
}

/// The run line that keeps a read's own error for the agent.
pub(super) fn unanswered_read(why: &str) -> String {
    format!("{} {}", FAILED_READ.trim(), crate::redact::scrub(why))
}

/// The error in a line [`unanswered_read`] wrote.
pub(super) fn read_in_line(line: &str) -> Option<&str> {
    line.strip_prefix(FAILED_READ.trim()).map(str::trim)
}

/// Deploy the quick-setup Safe, and record it only once the chain agrees.
///
/// The send is deliberately not unwrapped into a receipt: a mined transaction
/// is not a confirmed deployment. Confirmation is a fresh `chain_says` read,
/// and [`receipt_if_confirmed`] decides.
pub async fn perform_safe_deployment<P>(
    provider: &P,
    reader: &crate::chain::provider::RootProvider,
    chain_name: &str,
    // The owner's wallets and threshold are the Safe's owners from creation; the
    // agent key (`seed.operator`) sends and pays, and is never an owner.
    seed: &crate::onboard::deploy::SafeSeed,
    // Every configured RPC, for re-reading a receipt the send's own endpoint will not give.
    receipt_rpcs: &[String],
) -> Result<Receipt, StepFailure>
where
    P: alloy::providers::Provider + Clone,
{
    use crate::onboard::deploy;

    let chain_id = provider
        .get_chain_id()
        .await
        .map_err(|e| unread("the chain id", e))?;
    crate::chain::module_factory::refuse_unmeasured_factory(chain_id)?;
    let module_factory = crate::chain::module_factory::measured_factory_for_chain(chain_id)
        .ok_or_else(|| format!("no measured module factory on chain {chain_id}"))?;
    let source = crate::chain::module_factory::module_source_for_chain(chain_id)
        .ok_or_else(|| format!("no measured module factory on chain {chain_id}"))?;
    let block = reader
        .get_block_number()
        .await
        .map_err(|e| unread("the latest block", e))?;
    // A chain whose modules come from Orbit's provider is checked on the provider's
    // route at the same pinned block; a Safe is never created while it is closed.
    if let crate::chain::module_factory::ModuleSource::OrbitProvider { .. } = source {
        provider_route_gate(
            crate::chain::module_factory::read_creation_route_for(
                reader,
                chain_id,
                &source,
                Some(block),
            )
            .await,
        )?;
    }
    // For the Makina factory only; the provider path's route was checked above.
    let free = match source {
        crate::chain::module_factory::ModuleSource::OrbitProvider { .. } => true,
        crate::chain::module_factory::ModuleSource::MakinaFactory { .. } => {
            crate::chain::module_factory::IModuleFactory::new(module_factory, reader)
                .freeDeployment()
                .block(block.into())
                .call()
                .await
                .map_err(|e| unread("whether modules can be created", e))?
        }
    };
    if !free {
        return Err(StepFailure {
            kind: super::runner::StopKind::FactoryClosed,
            broadcast: None,
            message: format!(
                "{} on the configured RPC: factory \
             {module_factory} returned freeDeployment=false on chain {chain_id} at block {block}; \
             no Safe was deployed. If this RPC is a fork or snapshot, check its fork block \
             against the current network before replacing the test state. A disabled flag \
             on a test fork does not establish that production deployment is disabled. \
             If the current network also reports false, its factory administrator must enable it.",
                crate::onboard::runner::MODULE_DEPLOYMENT_DISABLED
            ),
        });
    }

    let factory = ISafeProxyFactoryExec::new(deploy::SAFE_PROXY_FACTORY, provider);
    let creation_code = factory
        .proxyCreationCode()
        .call()
        .await
        .map_err(|e| unread("the Safe factory's code", e))?;
    let operator = seed.operator;
    // The address shown for money is the one this pinned factory deploys to,
    // and the deploy refuses a factory whose creation code isn't that one.
    let predicted = seed.predict_pinned(&creation_code)?;
    // With Orbit's provider, the creation the owner batch will make is simulated
    // first, from the Safe-to-be: it must land where Orbit predicts, or no Safe is
    // created.
    if let crate::chain::module_factory::ModuleSource::OrbitProvider {
        provider: orbit, ..
    } = source
    {
        provider_creation_preflight(reader, source, orbit, predicted, block).await?;
    }
    let (initializer, salt_nonce) = seed.creation(&creation_code);
    if seed.continues_earlier_release(&creation_code) {
        return perform_earlier_release_safe(
            provider,
            reader,
            (chain_name, chain_id),
            seed,
            predicted,
            initializer,
            salt_nonce,
            receipt_rpcs,
        )
        .await;
    }
    let call =
        factory.createProxyWithNonce(deploy::SAFE_L2_SINGLETON, initializer.into(), salt_nonce);
    // A send that errors is not reported as a failed deployment: the transaction
    // may have mined and the error be transport. The nonce is recorded so a dropped
    // transaction can later be proven dropped.
    // transaction can later be proven dropped.
    let nonce = reader.get_transaction_count(operator).pending().await.ok();
    let sent = creating(chain_id, predicted, seed, call.send()).await;
    let broadcast = await_broadcast(sent, receipt_rpcs).await;

    let first = crate::onboard::quick_setup::chain_says(
        reader,
        QuickSetupState::SafeDeployed,
        Some(seed),
        chain_name,
    )
    .await;
    // A confirmed send whose read lags is re-read, not stopped.
    let chain = confirm_after_broadcast(
        &broadcast,
        first,
        |c| !matches!(c, ChainSays::Absent | ChainSays::Unreadable { .. }),
        || {
            crate::onboard::quick_setup::chain_says(
                reader,
                QuickSetupState::SafeDeployed,
                Some(seed),
                chain_name,
            )
        },
    )
    .await;
    receipt_if_confirmed(
        QuickSetupState::SafeDeployed,
        chain_name,
        Some(predicted),
        &chain,
    )
    .map(|r| with_deploy_block(r, &broadcast))
    .map_err(|why| {
        failure(
            QuickSetupState::SafeDeployed,
            why,
            chain_name,
            &chain,
            &broadcast,
        )
        .with_nonce(nonce)
    })
}

/// Sends the transaction that creates the Safe of `seed` at `safe`. A setup run saves it before it
/// leaves (`creation_sent`).
async fn creating<T, E: std::fmt::Display>(
    chain_id: u64,
    safe: Address,
    seed: &crate::onboard::deploy::SafeSeed,
    send: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    #[cfg(feature = "write")]
    return super::creation_sent::expecting(chain_id, safe, seed, send).await;
    #[cfg(not(feature = "write"))]
    {
        let _ = (chain_id, safe, seed);
        send.await
    }
}

/// The block the Safe was created at, from its own creation receipt (#256). The
/// module step copies it, and the Safe is recorded with it, so the activity scan
/// starts there and no endpoint is asked to search old blocks for it. A
/// confirmation without a block number records nothing: never a guessed block.
fn with_deploy_block(mut receipt: Receipt, broadcast: &Broadcast) -> Receipt {
    if let Broadcast::Confirmed { block: Some(block) } = broadcast {
        receipt
            .detail
            .insert("deploy_block".to_string(), block.to_string());
    }
    receipt
}

/// The receipt detail an upgraded install's handed-over Safe carries.
pub const EARLIER_RELEASE_DETAIL: &str = "created_as";

/// A network added by an install whose Safe an earlier release created (owned by
/// the agent's key, then handed over) gets its Safe the same way, at the same
/// address it has everywhere else. Created (or found created), then handed to the
/// owner's wallets at their threshold in one transaction, and recorded only when
/// the chain shows exactly them. Nothing is shown for money before that
/// (`predicted_safe::predict`).
async fn perform_earlier_release_safe<P>(
    provider: &P,
    reader: &crate::chain::provider::RootProvider,
    (chain_name, chain_id): (&str, u64),
    seed: &crate::onboard::deploy::SafeSeed,
    predicted: Address,
    initializer: Vec<u8>,
    salt_nonce: alloy::primitives::U256,
    receipt_rpcs: &[String],
) -> Result<Receipt, StepFailure>
where
    P: alloy::providers::Provider + Clone,
{
    use crate::onboard::{deploy, transfer};
    let operator = seed.operator;
    let state = QuickSetupState::SafeDeployed;
    let read_code = || async {
        match reader.get_code_at(predicted).await {
            Ok(code) if code.is_empty() => ChainSays::Absent,
            Ok(_) => ChainSays::Present(predicted),
            Err(e) => {
                ChainSays::unreadable_by_user(format!("could not read code at {predicted}: {e}"))
            }
        }
    };
    let mut created = read_code().await;
    if let ChainSays::Unreadable { why, .. } = &created {
        return Err(format!("{why}; no Safe was created").into());
    }
    if matches!(created, ChainSays::Absent) {
        let factory = ISafeProxyFactoryExec::new(deploy::SAFE_PROXY_FACTORY, provider);
        let call =
            factory.createProxyWithNonce(deploy::SAFE_L2_SINGLETON, initializer.into(), salt_nonce);
        let nonce = reader.get_transaction_count(operator).pending().await.ok();
        let sent = creating(chain_id, predicted, seed, call.send()).await;
        let broadcast = await_broadcast(sent, receipt_rpcs).await;
        let first = read_code().await;
        created = confirm_after_broadcast(
            &broadcast,
            first,
            |c| matches!(c, ChainSays::Present(_)),
            read_code,
        )
        .await;
        if !matches!(created, ChainSays::Present(_)) {
            return Err(failure(
                state,
                "the Safe wasn't created".into(),
                chain_name,
                &created,
                &broadcast,
            )
            .with_nonce(nonce));
        }
    }
    let read_owner_set = || async {
        let s = ISafeExec::new(predicted, reader);
        match (s.getOwners().call().await, s.getThreshold().call().await) {
            (Ok(owners), Ok(threshold)) => ChainSays::OwnerSet {
                owners,
                threshold: threshold.saturating_to::<u64>(),
            },
            _ => ChainSays::unreadable_by_user(format!(
                "could not read the wallets that control the Safe at {predicted}"
            )),
        }
    };
    let mut owner_set = read_owner_set().await;
    if let ChainSays::OwnerSet { owners, threshold } = &owner_set
        && *owners == vec![operator]
    {
        // The window the agent's pre-validated signature is valid in.
        deploy::prevalidated_signature_is_valid(owners, *threshold, operator, operator)?;
        let batch =
            transfer::owner_transfer_batch(predicted, operator, &seed.owners, seed.threshold)?;
        let safe = ISafeExec::new(predicted, provider);
        let call = safe.execTransaction(
            transfer::MULTISEND_CALL_ONLY,
            alloy::primitives::U256::ZERO,
            batch.into(),
            transfer::BATCH_OPERATION as u8,
            alloy::primitives::U256::ZERO,
            alloy::primitives::U256::ZERO,
            alloy::primitives::U256::ZERO,
            Address::ZERO,
            Address::ZERO,
            deploy::prevalidated_signature(operator).into(),
        );
        let nonce = reader.get_transaction_count(operator).pending().await.ok();
        let broadcast = await_broadcast(call.send().await, receipt_rpcs).await;
        // The handover changes the owners and threshold: no cached Safe details survive it.
        super::service_reads::forget_safe_details(predicted);
        let exact = |c: &ChainSays| match c {
            ChainSays::OwnerSet { owners, threshold } => transfer::final_owner_set_is_exact(
                owners,
                *threshold,
                operator,
                &seed.owners,
                seed.threshold,
            )
            .is_ok(),
            _ => false,
        };
        let first = read_owner_set().await;
        owner_set = confirm_after_broadcast(&broadcast, first, exact, read_owner_set).await;
        if !exact(&owner_set) {
            return Err(failure(
                state,
                "the Safe wasn't handed to your wallets".into(),
                chain_name,
                &ChainSays::Absent,
                &broadcast,
            )
            .with_nonce(nonce));
        }
    }
    match &owner_set {
        ChainSays::OwnerSet { owners, threshold } => transfer::final_owner_set_is_exact(
            owners,
            *threshold,
            operator,
            &seed.owners,
            seed.threshold,
        )
        .map_err(|why| {
            format!("The Safe at {predicted} isn't owned by your recorded wallets ({why}); setup stops here.")
        })?,
        ChainSays::Unreadable { why, .. } => return Err(why.clone().into()),
        _ => return Err("the Safe's wallets couldn't be read".to_string().into()),
    }
    let mut receipt = receipt_if_confirmed(
        state,
        chain_name,
        Some(predicted),
        &ChainSays::Present(predicted),
    )?;
    receipt
        .detail
        .insert(EARLIER_RELEASE_DETAIL.into(), "earlier_release".into());
    Ok(receipt)
}

/// How long a broadcast is given to produce a receipt, and how long the
/// tx-service is given to LIST a delegate it has already accepted.
pub(crate) const CONFIRMATION_WAIT_S: u64 = 120;
const DELEGATE_LIST_WAIT_S: u64 = 30;
const DELEGATE_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// The shortest a wait may ever be: an override of `0` would reinstate the
/// read-after-broadcast race.
const MIN_WAIT_S: u64 = 5;

/// The wait window, overridable so a test can reach the bounded arm without
/// spending the production window on it.
///
/// The override can shorten a wait and never remove one.
fn wait_window(key: &str, default_s: u64) -> std::time::Duration {
    let seconds = std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(default_s)
        .max(MIN_WAIT_S);
    std::time::Duration::from_secs(seconds)
}

/// How long a read that lags our own confirmed broadcast is retried before the run
/// stops with a WAIT. A timing window, not a money threshold;
/// `ORBIT_READ_LAG_WAIT_S` may shorten it, never below `MIN_WAIT_S`.
pub(crate) const READ_LAG_WAIT_S: u64 = 30;

/// Re-read a step the receipt says mined until the endpoint shows it, within
/// [`READ_LAG_WAIT_S`]. Anything but a confirmed broadcast returns `first` untouched.
/// Only a positive read ends the wait early. Nothing is sent again here.
async fn confirm_after_broadcast<F, Fut>(
    broadcast: &Broadcast,
    first: ChainSays,
    settled: impl Fn(&ChainSays) -> bool,
    mut read: F,
) -> ChainSays
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ChainSays>,
{
    if !matches!(broadcast, Broadcast::Confirmed { .. }) || settled(&first) {
        return first;
    }
    let budget = wait_window("ORBIT_READ_LAG_WAIT_S", READ_LAG_WAIT_S);
    let started = tokio::time::Instant::now();
    let mut delay = std::time::Duration::from_millis(500);
    let mut last = first;
    while started.elapsed() + delay <= budget {
        tokio::time::sleep(delay).await;
        last = read().await;
        if settled(&last) {
            break;
        }
        delay = (delay * 2).min(std::time::Duration::from_secs(8));
    }
    last
}

/// What the chain did with a broadcast, as far as this run could establish.
///
/// Four answers rather than two: an erroring or silent send may still have landed,
/// and a transaction that mines and reverts is neither absent nor confirmed.
#[derive(Debug)]
enum Broadcast {
    /// A receipt arrived and its status bit is set.
    Confirmed { block: Option<u64> },
    /// The send call itself failed. The transaction may still have been
    /// accepted by the node, so this is a cause, not a verdict.
    SendFailed(String),
    /// A receipt arrived and the transaction reverted.
    Reverted(String),
    /// Sent, and no receipt arrived inside the wait window.
    Unconfirmed {
        hash: alloy::primitives::B256,
        detail: String,
    },
}

/// A step that did not confirm, with the typed broadcast outcome beside the
/// sentence a person reads. `From<String>` keeps refusals that never sent
/// anything on the same path with no broadcast record.
#[derive(Debug)]
pub struct StepFailure {
    pub message: String,
    pub broadcast: Option<crate::onboard::last_run::BroadcastRecord>,
    /// What kind of stop this is, decided from the typed outcome, never from the
    /// sentence.
    pub kind: super::runner::StopKind,
}

impl From<String> for StepFailure {
    /// A refusal that sent nothing.
    fn from(message: String) -> Self {
        Self {
            message,
            broadcast: None,
            kind: super::runner::StopKind::Failed,
        }
    }
}

/// Whether a step that did not confirm is a WAIT: a broadcast not yet confirmed is,
/// and so is one that mined while the confirmation read found nothing yet or could
/// not answer. A send that failed or reverted, or that produced something else, is not.
fn broadcast_stop_kind(broadcast: &Broadcast, chain: &ChainSays) -> super::runner::StopKind {
    use super::runner::StopKind;
    match (broadcast, chain) {
        (Broadcast::Unconfirmed { .. }, _) => StopKind::Wait,
        (Broadcast::Confirmed { .. }, ChainSays::Absent | ChainSays::Unreadable { .. }) => {
            StopKind::Wait
        }
        (
            Broadcast::Confirmed { .. },
            ChainSays::Present(_) | ChainSays::NotAddressable | ChainSays::OwnerSet { .. },
        ) => StopKind::Failed,
        (Broadcast::Reverted(_) | Broadcast::SendFailed(_), _) => StopKind::Failed,
    }
}

/// The stop kind of a verdict `may_perform` refused.
pub fn may_perform_kind(fresh: &StepVerdict) -> super::runner::StopKind {
    use super::runner::StopKind;
    match fresh {
        StepVerdict::Unknown { .. } | StepVerdict::Waiting { .. } => StopKind::Wait,
        StepVerdict::NotDone(_)
        | StepVerdict::Done
        | StepVerdict::Contradicted { .. }
        | StepVerdict::Skipped { .. } => StopKind::Refused,
    }
}

impl StepFailure {
    /// The nonce the send was made at, on its record.
    fn with_nonce(mut self, nonce: Option<u64>) -> Self {
        if let Some(record) = self.broadcast.as_mut() {
            record.nonce = nonce;
        }
        self
    }
}

impl std::fmt::Display for StepFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn broadcast_record(
    state: QuickSetupState,
    broadcast: &Broadcast,
) -> crate::onboard::last_run::BroadcastRecord {
    let (kind, tx_hash, detail) = match broadcast {
        Broadcast::Confirmed { block } => (
            "confirmed",
            None,
            format!(
                "mined at block {}",
                block.map(|b| b.to_string()).unwrap_or_default()
            ),
        ),
        Broadcast::SendFailed(e) => ("send_failed", None, e.clone()),
        Broadcast::Reverted(hash) => ("reverted", Some(hash.clone()), "mined and reverted".into()),
        Broadcast::Unconfirmed { hash, detail } => {
            ("unconfirmed", Some(format!("{hash:?}")), detail.clone())
        }
    };
    crate::onboard::last_run::BroadcastRecord {
        step: state.label().to_string(),
        state: kind.to_string(),
        tx_hash,
        detail,
        nonce: None,
        at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    }
}

/// The refusal sentence plus the typed outcome it was written from.
fn failure(
    state: QuickSetupState,
    why: String,
    chain_name: &str,
    chain: &ChainSays,
    broadcast: &Broadcast,
) -> StepFailure {
    StepFailure {
        message: refusal_with_cause(state, why, chain_name, chain, broadcast),
        broadcast: Some(broadcast_record(state, broadcast)),
        kind: broadcast_stop_kind(broadcast, chain),
    }
}

/// Broadcast, then wait for the receipt before anyone reads the chain.
///
/// Without this wait the confirmation read runs in the same instant as the send and
/// reads "not there yet" as "it did not happen".
async fn await_broadcast<E: std::fmt::Display>(
    sent: Result<alloy::providers::PendingTransactionBuilder<alloy::network::Ethereum>, E>,
    receipt_rpcs: &[String],
) -> Broadcast {
    let pending = match sent {
        Ok(p) => p,
        Err(e) => return Broadcast::SendFailed(e.to_string()),
    };
    match bounded_receipt(pending, receipt_rpcs).await {
        Ok(receipt) => receipt_outcome(&receipt),
        Err((hash, detail)) => Broadcast::Unconfirmed { hash, detail },
    }
}

/// Waits for a sent transaction's receipt, bounded: the endpoint that sent it for the
/// confirmation window, then a few bounded re-reads of the same endpoint and every other
/// configured one. `Err` carries the hash and why no receipt was found; the transaction
/// was sent either way, so a caller must never report it as "not sent".
pub(crate) async fn bounded_receipt(
    pending: alloy::providers::PendingTransactionBuilder<alloy::network::Ethereum>,
    receipt_rpcs: &[String],
) -> Result<alloy::rpc::types::TransactionReceipt, (alloy::primitives::TxHash, String)> {
    let hash = *pending.tx_hash();
    let same = pending.provider().clone();
    let window = wait_window("ORBIT_CONFIRMATION_WAIT_S", CONFIRMATION_WAIT_S);
    let detail = match tokio::time::timeout(window, pending.get_receipt()).await {
        Ok(Ok(receipt)) => return Ok(receipt),
        Ok(Err(e)) => format!("{hash:?} — the receipt read failed: {e}"),
        Err(_) => format!("{hash:?} — no receipt within {}s", window.as_secs()),
    };
    // One endpoint failing or refusing the receipt read is not "unknown" while another
    // configured endpoint (or the same one a moment later) can answer it. A receipt found
    // this way only replaces the wait: the deployment is still recorded only by the same
    // `chain_says` read on the run's reader that a first-time receipt leads to.
    match tokio::time::timeout(
        RECEIPT_REREAD_BUDGET,
        reread_receipt(&same, hash, receipt_rpcs),
    )
    .await
    {
        Ok(Some(found)) => Ok(found),
        _ => Err((hash, detail)),
    }
}

/// Reads the run's own receipt again: the same endpoint first, then every configured one,
/// for a few rounds. Each read is bounded, because an endpoint that accepts the connection
/// and never answers must not hold the setup run. Errors are dropped, never surfaced: a
/// configured URL can carry a key.
async fn reread_receipt(
    same: &alloy::providers::RootProvider,
    hash: alloy::primitives::TxHash,
    receipt_rpcs: &[String],
) -> Option<alloy::rpc::types::TransactionReceipt> {
    for round in 0..RECEIPT_REREAD_ROUNDS {
        if round > 0 {
            tokio::time::sleep(RECEIPT_REREAD_GAP).await;
        }
        if let Ok(Ok(Some(r))) =
            tokio::time::timeout(RECEIPT_REREAD_READ, same.get_transaction_receipt(hash)).await
        {
            return Some(r);
        }
        for url in receipt_rpcs {
            let Ok(parsed) = url.parse() else { continue };
            let other = alloy::providers::ProviderBuilder::new()
                .connect_client(crate::chain::pacing::client(parsed));
            if let Ok(Ok(Some(r))) =
                tokio::time::timeout(RECEIPT_REREAD_READ, other.get_transaction_receipt(hash)).await
            {
                return Some(r);
            }
        }
    }
    None
}

/// How many times a failed or refused receipt wait is read again, across the same endpoint
/// and every configured one, before the send is reported as unknown.
const RECEIPT_REREAD_ROUNDS: usize = 3;
/// The pause between those rounds.
const RECEIPT_REREAD_GAP: std::time::Duration = std::time::Duration::from_secs(3);
/// The longest one re-read may take.
const RECEIPT_REREAD_READ: std::time::Duration = std::time::Duration::from_secs(4);
/// The longest all re-reads together may add before the send is reported as unknown.
const RECEIPT_REREAD_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

fn receipt_outcome(receipt: &alloy::rpc::types::TransactionReceipt) -> Broadcast {
    if receipt.status() {
        Broadcast::Confirmed {
            block: receipt.block_number,
        }
    } else {
        Broadcast::Reverted(format!("{:?}", receipt.transaction_hash))
    }
}

/// Say WHY a step could not be confirmed, using the broadcast's own outcome.
///
/// The confirmation read decides whether a step landed; a broadcast that went out and
/// has not been confirmed makes `Absent` mean "not yet", whose remedy is to WAIT.
fn refusal_with_cause(
    state: QuickSetupState,
    why: String,
    chain_name: &str,
    chain: &ChainSays,
    broadcast: &Broadcast,
) -> String {
    let resume = crate::onboarding_quick_setup::run_instruction(chain_name, None);
    match (broadcast, chain) {
        // Mined and succeeded, so nothing at the address means the answering endpoint
        // is behind.
        (Broadcast::Confirmed { .. }, ChainSays::Absent) => format!(
            "{} MINED SUCCESSFULLY, and the confirmation read still shows nothing at the \
             predicted address — which says the endpoint that answered is behind, not that the \
             step did not happen. This is a WAIT, not a dead end and nothing to resolve by hand: \
             nothing was recorded for this step, and running quick setup again — {resume} — \
             asks the chain about it again",
            state.label()
        ),
        (Broadcast::Unconfirmed { detail, .. }, ChainSays::Absent) => format!(
            "{} was BROADCAST and is not confirmed yet ({detail}), so the chain having nothing at \
             the predicted address means NOT YET rather than not at all. This is a WAIT, not a \
             dead end and nothing to resolve by hand: nothing was recorded for this step, and \
             running quick setup again — {resume} — picks up from the steps that DID confirm \
             and asks the chain about this one again, once the transaction has had time to mine",
            state.label()
        ),
        (Broadcast::Unconfirmed { detail, .. }, _) => {
            format!("{why}. The broadcast is also unconfirmed: {detail}")
        }
        (Broadcast::Reverted(hash), _) => format!(
            "{why}. The transaction MINED AND REVERTED ({hash}), so it produced nothing — this is \
             not a wait, and re-sending it unchanged reverts again"
        ),
        (Broadcast::SendFailed(e), _) => format!("{why}. The send itself failed: {e}"),
        (Broadcast::Confirmed { .. }, _) => why,
    }
}

/// Register this Safe's propose-only key as its delegate on Safe's Queue
/// Service, signed by the operator while it is still an owner (the delegator).
/// The service refuses a key delegating to itself, so the operator never
/// registers itself. Off-chain EIP-712 only: no funds move on this signature.
/// The operator must be a live owner or no signature is produced. A delegate
/// already listed (copied over from the Transaction Service, or an earlier run)
/// is not posted again. A 2xx on POST is not confirmation: the receipt waits
/// for the delegate list, then the key is recorded as approved, so Orbit
/// proposes with it.
#[allow(clippy::too_many_arguments)]
pub async fn perform_proposer_registration<P, S>(
    provider: &P,
    http: &impl super::service_reads::CredentialSource,
    state_dir: &std::path::Path,
    chain_name: &str,
    chain_id: u64,
    operator: Address,
    safe: Address,
    delegator: &S,
    unix_seconds: u64,
) -> Result<Receipt, StepFailure>
where
    P: alloy::providers::Provider + Clone,
    S: alloy::signers::Signer + Sync,
{
    use super::proposer::{
        DelegatePresence, ProposerRegistration, delegate_is_registered, register_delegate,
        signed_registration,
    };

    // The key that signs must be the operator; a divergence would hand the service
    // a signature from a non-owner.
    if delegator.address() != operator {
        return Err(StepFailure::from(format!(
            "the key that would sign the delegate registration is {}, but this run's operator is \
             {operator} — refusing to sign, because the tx-service accepts a registration only \
             from an OWNER of the Safe and these two are not the same address",
            delegator.address()
        )));
    }

    // Read live, immediately before the key is used.
    let owners = ISafeExec::new(safe, provider)
        .getOwners()
        .call()
        .await
        .map_err(|e| StepFailure {
            // A read that failed before anything was signed is a wait.
            message: format!(
                "could not read the owner wallets of {safe}, so whether the operator may sign a delegate \
                 registration for it is unknown (NOT 'it may not'): {e}"
            ),
            broadcast: None,
            kind: super::runner::StopKind::Wait,
        })?;
    if !owners.contains(&operator) {
        return Err(StepFailure::from(format!(
            "the operator {operator} is NOT an owner of {safe}, so it cannot register a delegate \
             for it — the tx-service takes delegate registrations from owner wallets only. Owner wallets are \
             {owners:?}. Nothing was signed"
        )));
    }

    // The delegate is the Safe's propose-only key; created on first use, an
    // existing one reused.
    let key = proposal_key_for(state_dir, chain_id, safe)
        .map_err(|e| StepFailure::from(crate::redact::scrub(&e)))?;
    if key == operator {
        return Err(StepFailure::from(
            super::proposer::SELF_DELEGATION.to_string(),
        ));
    }

    // Already listed (copied over, or an earlier run): nothing to sign or send.
    if delegate_is_registered(http, chain_id, safe, key).await != DelegatePresence::Registered {
        let body = signed_registration(
            delegator,
            safe,
            key,
            chain_id,
            unix_seconds,
            super::proposer_key::DELEGATE_LABEL,
        )
        .await
        .map_err(StepFailure::from)?;

        let registration = register_delegate(http, chain_id, &body).await;
        let kind = registration_stop_kind(&registration);
        match registration {
            ProposerRegistration::Registered => {}
            // Already the caller's WAIT vocabulary; passed through as its own sentence.
            ProposerRegistration::NotIndexedYet(why) => {
                return Err(StepFailure {
                    message: why,
                    broadcast: None,
                    kind,
                });
            }
            ProposerRegistration::Refused(why) => {
                return Err(StepFailure {
                    message: format!(
                        "the tx-service REFUSED the proposer registration of {key} on {safe}, \
                         and retrying it unchanged will not help: {why}"
                    ),
                    broadcast: None,
                    kind,
                });
            }
            ProposerRegistration::Unreachable(why) => {
                return Err(StepFailure {
                    message: format!(
                        "the proposer registration could not be delivered, so whether {key} is \
                         now a delegate of {safe} is unknown (NOT 'it is not'): {why}"
                    ),
                    broadcast: None,
                    kind,
                });
            }
        }
    }

    // Accepted. Ask the question every later run asks, giving the service time to
    // index the delegate.
    let deadline =
        std::time::Instant::now() + wait_window("ORBIT_DELEGATE_WAIT_S", DELEGATE_LIST_WAIT_S);
    let mut presence = delegate_is_registered(http, chain_id, safe, key).await;
    while presence != DelegatePresence::Registered && std::time::Instant::now() < deadline {
        tokio::time::sleep(DELEGATE_POLL).await;
        presence = delegate_is_registered(http, chain_id, safe, key).await;
    }
    if presence == DelegatePresence::Absent {
        return Err(StepFailure {
            kind: listing_stop_kind(&presence),
            broadcast: None,
            message: format!(
                "the tx-service ACCEPTED the proposer registration of {key} on {safe} and had \
             still not listed it {}s later. No receipt is written, because the list is what every \
             later run reads and a receipt disagreeing with it would halt the next resume. This \
             is a WAIT: re-run to resume — registering a delegate that already exists is \
             harmless",
                wait_window("ORBIT_DELEGATE_WAIT_S", DELEGATE_LIST_WAIT_S).as_secs()
            ),
        });
    }
    let kind = listing_stop_kind(&presence);
    let listed = presence == DelegatePresence::Registered;
    let chain = super::evidence::delegate_presence_as_chain_says(presence, key);
    let receipt = receipt_if_confirmed(QuickSetupState::ProposerSet, chain_name, Some(key), &chain)
        .map_err(|message| StepFailure {
            message,
            broadcast: None,
            kind,
        })?;
    // Listed: from here on Orbit proposes with the key, and the delegate checks
    // ask about it.
    if listed {
        mark_key_approved(state_dir, chain_id, safe, key)
            .map_err(|e| StepFailure::from(crate::redact::scrub(&e)))?;
    }
    Ok(receipt)
}

/// The Safe's propose-only key, created on first use. Only a build that can
/// write holds keys.
#[cfg(feature = "write")]
fn proposal_key_for(
    state_dir: &std::path::Path,
    chain_id: u64,
    safe: Address,
) -> Result<Address, String> {
    super::proposer_key::load_or_create(state_dir, chain_id, safe)
        .map(|k| alloy::signers::Signer::address(&k))
}
#[cfg(not(feature = "write"))]
fn proposal_key_for(
    _state_dir: &std::path::Path,
    _chain_id: u64,
    _safe: Address,
) -> Result<Address, String> {
    Err("this read-only build holds no proposal key, so it registers no proposer".into())
}
#[cfg(feature = "write")]
fn mark_key_approved(
    state_dir: &std::path::Path,
    chain_id: u64,
    safe: Address,
    key: Address,
) -> Result<(), String> {
    super::proposer_key::mark_approved(state_dir, chain_id, safe, key)
}
#[cfg(not(feature = "write"))]
fn mark_key_approved(
    _state_dir: &std::path::Path,
    _chain_id: u64,
    _safe: Address,
    _key: Address,
) -> Result<(), String> {
    Ok(())
}

/// The stop kind of a delegate registration's answer, typed like a broadcast's.
/// Not indexed yet is a wait; a refusal and an undeliverable request stop the run
/// (the Safe-service code, when the service is what failed, rides on the sentence).
fn registration_stop_kind(
    registration: &super::proposer::ProposerRegistration,
) -> super::runner::StopKind {
    use super::proposer::ProposerRegistration as R;
    use super::runner::StopKind;
    match registration {
        R::Registered | R::NotIndexedYet(_) => StopKind::Wait,
        R::Refused(_) | R::Unreachable(_) => StopKind::Failed,
    }
}

/// After the service accepted a registration, whatever its list says next is a
/// wait: not listed yet, or not readable yet. Only a listing that names someone
/// else stops the run.
fn listing_stop_kind(presence: &super::proposer::DelegatePresence) -> super::runner::StopKind {
    use super::proposer::DelegatePresence as D;
    use super::runner::StopKind;
    match presence {
        D::Absent | D::Unasked(_) => StopKind::Wait,
        D::Registered => StopKind::Failed,
    }
}

#[cfg(test)]
mod tests {
    /// When the override retry fails too, both errors are kept and the first is the
    /// reason.
    #[tokio::test]
    async fn a_failed_override_retry_keeps_the_first_error() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let stub = rpc::state(100, 0x11);
        stub.lock().unwrap().revert_message = Some("AccessManagedUnauthorized".into());
        let p =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap();
        let safe = alloy::primitives::Address::repeat_byte(0x5a);
        let call = serde_json::json!({"from": safe, "to": safe, "data": "0x46b4265c"});
        let (first, retry) = super::unpriced_call(&p, call, "0x64".into(), safe)
            .await
            .unwrap_err();
        assert!(first.contains("AccessManagedUnauthorized"), "{first}");
        let retry = retry.expect("the retry's error is kept");
        let why = super::simulation_failure(&first, Some(&retry));
        assert!(
            why.starts_with(&format!(
                "the module provider's creation could not be simulated before creating a Safe: {first}"
            )),
            "{why}"
        );
        assert!(
            why.contains(&retry) && why.contains("balance override"),
            "{why}"
        );
        assert!(!super::simulation_failure(&first, None).contains("override"));
    }
    use super::*;

    #[tokio::test]
    async fn disabled_module_deployment_stops_before_safe_creation() {
        use alloy::providers::{Provider, ProviderBuilder};
        // The Makina factory's own gate, as under `source = "makina"`.
        crate::chain::module_factory::use_makina_sources_on_this_thread();
        let responses = alloy::transports::mock::Asserter::new();
        responses.push_success(&"0x2105");
        responses.push_success(&"0x100");
        responses.push_success(&format!("0x{:064x}", 0));
        let provider = ProviderBuilder::new()
            .connect_mocked_client(responses)
            .erased();
        let seed = crate::onboard::deploy::SafeSeed::new(
            vec![Address::repeat_byte(0xA1)],
            1,
            Address::ZERO,
        )
        .unwrap();
        let error = perform_safe_deployment(&provider, &provider, "base", &seed, &[])
            .await
            .unwrap_err();
        assert!(
            error
                .message
                .contains("permissionless module deployment is disabled"),
            "{error}"
        );
        assert!(error.message.contains("no Safe was deployed"), "{error}");
        assert!(error.message.contains("chain 8453 at block 256"), "{error}");
        assert!(error.message.contains("configured RPC"), "{error}");
        assert!(error.message.contains("fork or snapshot"), "{error}");
        assert!(
            error.broadcast.is_none(),
            "nothing was sent, so no broadcast record"
        );
    }
    /// A read that gets no answer before the Safe exists is a wait. The stop is one plain sentence,
    /// and the error is kept apart from it.
    #[tokio::test]
    async fn an_unanswered_read_before_the_safe_is_a_wait() {
        use crate::onboard::runner::{RunReport, StopKind, failed_read};
        use alloy::providers::{Provider, ProviderBuilder};
        let responses = alloy::transports::mock::Asserter::new();
        responses.push_failure_msg("odd answer");
        let provider = ProviderBuilder::new()
            .connect_mocked_client(responses)
            .erased();
        let seed = crate::onboard::deploy::SafeSeed::new(
            vec![Address::repeat_byte(0xA1)],
            1,
            Address::ZERO,
        )
        .unwrap();
        let error = perform_safe_deployment(&provider, &provider, "base", &seed, &[])
            .await
            .unwrap_err();
        assert_eq!(error.kind, StopKind::Wait);
        let lines = failure_lines(error.message);
        assert_eq!(lines.last().unwrap(), NETWORK_UNCHECKED);
        let report = RunReport {
            chain: "base".into(),
            reached: QuickSetupState::OperatorReady,
            stopped: lines.last().cloned(),
            lines,
            stopped_state: None,
            stop_kind: Some(error.kind),
            complete: false,
            safe: None,
            module: None,
            deploy_block: None,
        };
        let read = failed_read(&report).unwrap();
        assert!(
            read.starts_with("the chain id: ") && read.contains("odd answer"),
            "{read}"
        );
    }
    use alloy::primitives::address;

    const P: Address = address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
    const OTHER: Address = address!("AA88e566532E7f68De49869fba3CB3EEaE1e2671");
    const S: QuickSetupState = QuickSetupState::SafeDeployed;

    #[test]
    fn a_confirmed_deployment_at_the_predicted_address_is_recorded() {
        let r = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Present(P)).unwrap();
        assert_eq!(r.actual, Some(P));
        assert_eq!(r.predicted, Some(P));
        assert_eq!(r.chain, "base");
        assert_eq!(r.state, S);
    }

    /// An unconfirmable step writes nothing: a receipt written now would be a claim
    /// nobody checked.
    #[test]
    fn an_unreadable_chain_writes_no_receipt() {
        let err = receipt_if_confirmed(
            S,
            "base",
            Some(P),
            &ChainSays::unreadable_by_user("rpc 503".into()),
        )
        .unwrap_err();
        assert!(err.contains("could not be CONFIRMED"), "{err}");
        assert!(err.contains("nobody checked"), "{err}");
    }

    #[test]
    fn a_step_that_did_not_land_writes_no_receipt() {
        let err = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Absent).unwrap_err();
        assert!(err.contains("did not land"), "{err}");
        assert!(
            err.contains("judge it fresh"),
            "the message must say a retry is safe: {err}"
        );
    }

    /// Something deployed, but not what we predicted. Recording it would
    /// attach this run to an artifact it did not create.
    #[test]
    fn a_deployment_at_the_wrong_address_is_refused_not_adopted() {
        let err = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Present(OTHER)).unwrap_err();
        assert!(err.contains("did not create"), "{err}");
    }

    #[test]
    fn a_step_with_no_address_records_on_its_callers_confirmation() {
        let r = receipt_if_confirmed(
            QuickSetupState::CollectInputs,
            "base",
            None,
            &ChainSays::NotAddressable,
        )
        .unwrap();
        assert_eq!(r.actual, None);
    }

    /// A prediction and a "nothing to check" answer cannot both be right.
    #[test]
    fn a_prediction_with_no_way_to_check_it_is_refused() {
        assert!(receipt_if_confirmed(S, "base", Some(P), &ChainSays::NotAddressable).is_err());
        assert!(
            receipt_if_confirmed(S, "base", None, &ChainSays::Present(P)).is_err(),
            "an address nobody predicted was adopted"
        );
    }

    #[test]
    fn only_a_not_done_verdict_permits_performing_a_step() {
        assert!(may_perform(S, &StepVerdict::NotDone("nothing there".into())).is_ok());
        assert!(may_perform(S, &StepVerdict::Done).is_err());
        // The message carries the instruction: performing the step would not remove
        // the blocker, which is a person.
        let waiting = may_perform(
            S,
            &StepVerdict::Waiting {
                on: "fund 0xabc on base".into(),
                actor: crate::onboard::driver_api::Actor::User,
            },
        )
        .expect_err("a step waiting on a person must not be performed");
        assert!(
            waiting.contains("fund 0xabc on base"),
            "the refusal dropped the instruction the reader needs: {waiting}"
        );
        assert!(
            may_perform(
                S,
                &StepVerdict::Unknown {
                    why: "rpc timed out".into(),
                    actor: crate::onboard::driver_api::Actor::User
                }
            )
            .is_err(),
            "an unknown step was allowed to run — this is how a second Safe gets deployed"
        );
        assert!(
            may_perform(
                S,
                &StepVerdict::Contradicted {
                    receipt_says: "a".into(),
                    chain_says: "b".into()
                }
            )
            .is_err()
        );
    }

    mod the_transfer_receipt {
        use super::*;

        const OP: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        const S1: Address = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
        const S2: Address = address!("3C44CdDdB6a900fa2b585dd299e03d12FA4293BC");

        /// It records the request, not the chain's answer, so a later resume checks
        /// the chain against what the user asked for.
        #[test]
        fn it_records_what_was_asked_for() {
            let chain = ChainSays::OwnerSet {
                owners: vec![S2, S1],
                threshold: 2,
            };
            let r = transfer_receipt_if_confirmed("base", OP, &[S1, S2], 2, &chain).unwrap();
            let e = r.expected_owners.expect("expected owners recorded");
            assert_eq!(e.signers, vec![S1, S2]);
            assert_eq!(e.threshold, 2);
            assert_eq!(e.operator, OP);
        }

        /// A transfer that did not land writes nothing: the operator is still an owner.
        #[test]
        fn a_reverted_transfer_writes_no_receipt() {
            let chain = ChainSays::OwnerSet {
                owners: vec![OP],
                threshold: 1,
            };
            let err = transfer_receipt_if_confirmed("base", OP, &[S1, S2], 2, &chain).unwrap_err();
            assert!(err.contains("still an owner"), "{err}");
        }

        #[test]
        fn an_unconfirmable_transfer_writes_no_receipt() {
            let err = transfer_receipt_if_confirmed(
                "base",
                OP,
                &[S1],
                1,
                &ChainSays::unreadable_by_user("rpc down".into()),
            )
            .unwrap_err();
            assert!(err.contains("could not be CONFIRMED"), "{err}");
        }

        /// The address-shaped builder refuses the owner set rather than recording a
        /// transfer receipt with no record of the request.
        #[test]
        fn the_address_builder_refuses_an_owner_set() {
            let err = receipt_if_confirmed(
                QuickSetupState::OwnershipTransferred,
                "base",
                None,
                &ChainSays::OwnerSet {
                    owners: vec![S1],
                    threshold: 1,
                },
            )
            .unwrap_err();
            assert!(err.contains("transfer_receipt_if_confirmed"), "{err}");
        }
    }

    /// The refusal message for an irreversible step names the consequence, so
    /// a reader deciding whether to "just retry" sees the cost.
    #[test]
    fn an_unknown_irreversible_step_says_what_retrying_would_cost() {
        let err = may_perform(
            QuickSetupState::SafeDeployed,
            &StepVerdict::Unknown {
                why: "timeout".into(),
                actor: crate::onboard::driver_api::Actor::User,
            },
        )
        .unwrap_err();
        assert!(err.contains("irreversible"), "{err}");
        assert!(err.contains("second one"), "{err}");

        // A reversible step gets the same refusal without the scare.
        let err = may_perform(
            QuickSetupState::BatchProposed,
            &StepVerdict::Unknown {
                why: "timeout".into(),
                actor: crate::onboard::driver_api::Actor::User,
            },
        )
        .unwrap_err();
        assert!(!err.contains("irreversible"), "{err}");
        assert!(err.contains("WAIT"), "{err}");
    }

    // ── The confirmation wait ────────────────────────────────────────────────

    /// A broadcast that went out and was not confirmed makes `Absent` mean not yet,
    /// and the two readings have opposite remedies.
    #[test]
    fn an_unconfirmed_broadcast_turns_absent_into_a_wait() {
        let why = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Absent).unwrap_err();
        assert!(
            why.contains("did not land"),
            "the unadorned refusal is the FINAL one, and that is what makes it wrong here: {why}"
        );

        let waited = refusal_with_cause(
            S,
            why,
            "base",
            &ChainSays::Absent,
            &Broadcast::Unconfirmed {
                hash: alloy::primitives::B256::ZERO,
                detail: "0xabc — no receipt within 120s".into(),
            },
        );
        assert!(waited.contains("WAIT"), "{waited}");
        assert!(
            !waited.contains("did not land"),
            "a transaction that may still mine must not be reported as one that did not: {waited}"
        );
        assert!(
            waited.contains("nothing was recorded for this step"),
            "the reader has to know nothing was recorded: {waited}"
        );
        // "resumes from the receipts" would read as a receipt for this step.
        assert!(
            !waited.contains("resumes from the receipts"),
            "the resume sentence must not imply a receipt this step does not have: {waited}"
        );
        // A refusal names the call that resumes.
        assert!(
            waited.contains("run_quick_setup") && waited.contains("orbit-mcp quick-setup"),
            "the wait must name what to run next, on both surfaces: {waited}"
        );
        assert!(
            waited.contains("owner-serve"),
            "the wait must carry the lock caveat, not a bare CLI: {waited}"
        );
    }

    /// A transaction that mined and reverted is neither absent nor confirmed, so it
    /// is not a wait.
    #[test]
    fn a_reverted_transaction_is_not_a_wait() {
        let why = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Absent).unwrap_err();
        let msg = refusal_with_cause(
            S,
            why,
            "base",
            &ChainSays::Absent,
            &Broadcast::Reverted("0xdead".into()),
        );
        assert!(msg.contains("REVERTED"), "{msg}");
        assert!(!msg.contains("This is a WAIT"), "{msg}");
    }

    /// The rewrite reaches only the `Absent` case: a deployment at the wrong address
    /// is a different problem, and an unconfirmed broadcast must not replace it with
    /// a wait.
    #[test]
    fn the_wait_does_not_swallow_a_wrong_address() {
        let why = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Present(OTHER)).unwrap_err();
        let msg = refusal_with_cause(
            S,
            why,
            "base",
            &ChainSays::Present(OTHER),
            &Broadcast::Unconfirmed {
                hash: alloy::primitives::B256::ZERO,
                detail: "0xabc".into(),
            },
        );
        assert!(msg.contains("did not create"), "{msg}");
        assert!(!msg.contains("This is a WAIT"), "{msg}");
    }

    #[test]
    fn a_confirmed_broadcast_leaves_the_refusal_exactly_as_the_chain_read_wrote_it() {
        let why = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Present(OTHER)).unwrap_err();
        assert_eq!(
            refusal_with_cause(
                S,
                why.clone(),
                "base",
                &ChainSays::Present(OTHER),
                &Broadcast::Confirmed { block: None }
            ),
            why
        );
    }

    /// A receipt with its status bit set and a follow-up read that sees nothing is a
    /// reader that has not caught up, and gets the gentlest refusal.
    #[test]
    fn a_confirmed_broadcast_that_the_reader_cannot_see_yet_is_also_a_wait() {
        let why = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Absent).unwrap_err();
        let msg = refusal_with_cause(
            S,
            why,
            "base",
            &ChainSays::Absent,
            &Broadcast::Confirmed { block: None },
        );
        assert!(msg.contains("WAIT"), "{msg}");
        assert!(msg.contains("MINED SUCCESSFULLY"), "{msg}");
        assert!(
            !msg.contains("did not land"),
            "a mined, successful transaction must never be reported as one that did not: {msg}"
        );
    }

    /// The override may shorten a wait and never remove one.
    #[test]
    fn the_wait_window_cannot_be_switched_off_from_the_environment() {
        let key = "ORBIT_TEST_WAIT_FLOOR_ONLY";
        unsafe { std::env::set_var(key, "0") };
        let floored = wait_window(key, 120);
        unsafe { std::env::remove_var(key) };
        assert_eq!(
            floored.as_secs(),
            MIN_WAIT_S,
            "zero must floor, not disable"
        );
    }

    #[test]
    fn a_failed_send_still_names_its_own_cause() {
        let why = receipt_if_confirmed(S, "base", Some(P), &ChainSays::Absent).unwrap_err();
        let msg = refusal_with_cause(
            S,
            why,
            "base",
            &ChainSays::Absent,
            &Broadcast::SendFailed("nonce too low".into()),
        );
        assert!(
            msg.contains("The send itself failed: nonce too low"),
            "{msg}"
        );
    }

    /// The mechanism, against a node that does not answer on demand.
    ///
    /// Both arms live in one test because they set a process-global variable
    /// `await_broadcast` reads, and parallel test threads would race it.
    #[tokio::test]
    #[ignore = "spawns a local anvil"]
    async fn the_broadcast_wait_waits_for_a_late_receipt_and_gives_up_on_one_that_never_comes() {
        use alloy::providers::{Provider, ProviderBuilder};

        // Neither automine nor an interval: nothing mines until this test says so.
        let anvil = alloy::node_bindings::Anvil::new()
            .arg("--no-mining")
            .try_spawn()
            .expect("anvil spawn (foundry installed?)");
        // Anvil's own unlocked account signs, so this file holds no signing capability.
        let from = anvil.addresses()[0];
        let provider = ProviderBuilder::new()
            .connect_http(anvil.endpoint().parse().expect("endpoint"))
            .erased();

        let transfer = || {
            alloy::rpc::types::TransactionRequest::default()
                .from(from)
                .to(OTHER)
                .value(alloy::primitives::U256::from(1u64))
        };

        // Arm 1: the receipt is late, and the wait catches it.
        let pending = provider.send_transaction(transfer()).await.expect("send");
        let hash = *pending.tx_hash();

        // Positive control: if the chain can already answer at this instant, this test
        // cannot tell a wait from no wait.
        assert!(
            provider
                .get_transaction_receipt(hash)
                .await
                .expect("the receipt read itself must succeed")
                .is_none(),
            "the harness is not slow: the receipt was readable in the same instant as the send"
        );

        let miner = {
            let p = provider.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                p.raw_request::<_, serde_json::Value>("evm_mine".into(), ())
                    .await
                    .expect("evm_mine");
            })
        };
        let outcome = await_broadcast(Ok::<_, String>(pending), &[]).await;
        miner.await.expect("the mining task");
        assert!(
            matches!(outcome, Broadcast::Confirmed { .. }),
            "a receipt that arrived two seconds late must still be Confirmed: {outcome:?}"
        );

        // Arm 2: nothing ever mines, and the wait must end.
        unsafe { std::env::set_var("ORBIT_CONFIRMATION_WAIT_S", "5") };
        let pending = provider.send_transaction(transfer()).await.expect("send");
        let started = std::time::Instant::now();
        let outcome = await_broadcast(Ok::<_, String>(pending), &[]).await;
        let elapsed = started.elapsed();
        unsafe { std::env::remove_var("ORBIT_CONFIRMATION_WAIT_S") };

        assert!(
            matches!(outcome, Broadcast::Unconfirmed { .. }),
            "a transaction nothing will ever mine must be Unconfirmed: {outcome:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(30),
            "the wait is not bounded — a user sitting in front of onboarding waited {elapsed:?}"
        );
    }

    /// #241: the endpoint the send went out through refuses the receipt read (HTTP 403,
    /// as a public endpoint did intermittently), while another configured endpoint has
    /// the receipt. The run must read it there, not stop on "not confirmed".
    #[tokio::test]
    #[ignore = "spawns a local anvil"]
    async fn a_refused_receipt_read_is_read_again_on_the_other_configured_endpoints() {
        use alloy::providers::{Provider, ProviderBuilder};

        let anvil = alloy::node_bindings::Anvil::new()
            .try_spawn()
            .expect("anvil spawn (foundry installed?)");
        let from = anvil.addresses()[0];
        let answering = ProviderBuilder::new()
            .connect_http(anvil.endpoint().parse().expect("endpoint"))
            .erased();
        let tx = alloy::rpc::types::TransactionRequest::default()
            .from(from)
            .to(OTHER)
            .value(alloy::primitives::U256::from(1u64));
        let hash = *answering
            .send_transaction(tx)
            .await
            .expect("send")
            .tx_hash();

        // The endpoint the send went out through: every request refused with a 403.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let refusing = format!("http://{}", listener.local_addr().unwrap());
        crate::chain::pacing::forget(&refusing);
        let app = axum::Router::new().fallback(axum::routing::any(|| async {
            (
                axum::http::StatusCode::FORBIDDEN,
                "archive requests need a token",
            )
        }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let sent_through = ProviderBuilder::new()
            .connect_client(crate::chain::pacing::client(refusing.parse().unwrap()))
            .erased();
        let pending =
            alloy::providers::PendingTransactionBuilder::new(sent_through.root().clone(), hash);

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            await_broadcast(Ok::<_, String>(pending), &[refusing, anvil.endpoint()]),
        )
        .await
        .expect("the wait must end");
        assert!(
            matches!(outcome, Broadcast::Confirmed { .. }),
            "a receipt another configured endpoint has must be read there: {outcome:?}"
        );
    }

    /// #248: a sent transaction whose receipt no endpoint gives is handed back with its
    /// hash, within the wait and the re-read budget, never held forever.
    #[tokio::test(start_paused = true)]
    async fn a_bounded_receipt_wait_ends_with_the_hash_when_nothing_answers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent = format!("http://{}", listener.local_addr().unwrap());
        crate::chain::pacing::forget(&silent);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let sent_through = alloy::providers::RootProvider::new(crate::chain::pacing::client(
            silent.parse().unwrap(),
        ));
        let hash = alloy::primitives::TxHash::repeat_byte(0x48);
        let pending = alloy::providers::PendingTransactionBuilder::new(sent_through, hash);
        let started = tokio::time::Instant::now();
        let outcome = bounded_receipt(pending, &[silent]).await;
        let Err((reported, _)) = outcome else {
            panic!("nothing answered, so no receipt: {outcome:?}");
        };
        assert_eq!(reported, hash, "the caller needs the hash it sent");
        let bound =
            wait_window("ORBIT_CONFIRMATION_WAIT_S", CONFIRMATION_WAIT_S) + RECEIPT_REREAD_BUDGET;
        assert!(
            started.elapsed() <= bound + std::time::Duration::from_secs(1),
            "the wait must be bounded: took {:?}, bound {bound:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn receipt_re_reads_ask_every_connection() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let hash = alloy::primitives::TxHash::repeat_byte(0x24);
        let (without, with) = (rpc::state(100, 0x11), rpc::state(100, 0x11));
        with.lock()
            .unwrap()
            .receipts
            .insert(hash, rpc::receipt(hash, 90, true, &[]));
        let urls = [
            rpc::serve(without.clone()).await,
            rpc::serve(with.clone()).await,
        ];
        let same = alloy::providers::RootProvider::new(crate::chain::pacing::client(
            urls[0].parse().unwrap(),
        ));
        let found = reread_receipt(&same, hash, &urls).await;
        assert_eq!(found.unwrap().transaction_hash, hash);
        assert_eq!(without.lock().unwrap().requests, 2);
        assert_eq!(with.lock().unwrap().requests, 1);
    }

    /// #241 (Security F1): an endpoint that accepts the connection and never answers
    /// must not hold the setup run; the re-reads give up within their budget.
    #[tokio::test(start_paused = true)]
    async fn receipt_re_reads_end_when_an_endpoint_never_answers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent = format!("http://{}", listener.local_addr().unwrap());
        crate::chain::pacing::forget(&silent);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let same = alloy::providers::RootProvider::new(crate::chain::pacing::client(
            silent.parse().unwrap(),
        ));
        let started = tokio::time::Instant::now();
        let found = reread_receipt(
            &same,
            alloy::primitives::TxHash::repeat_byte(0x24),
            &[silent.clone(), silent],
        )
        .await;
        assert!(
            found.is_none(),
            "nothing answered, so nothing was found: {found:?}"
        );
        let rounds = RECEIPT_REREAD_ROUNDS as u32;
        let bound = RECEIPT_REREAD_READ * 3 * rounds + RECEIPT_REREAD_GAP * (rounds - 1);
        assert!(
            started.elapsed() <= bound,
            "each re-read must be bounded: took {:?}, bound {bound:?}",
            started.elapsed()
        );
    }

    // ── The Safe's creation block (#256) ─────────────────────────────────────

    fn safe_receipt_for(p: Address) -> Receipt {
        receipt_if_confirmed(
            QuickSetupState::SafeDeployed,
            "base",
            Some(p),
            &ChainSays::Present(p),
        )
        .unwrap()
    }

    /// A Safe created by this run keeps the block its creation mined at, the
    /// floor its activity scan starts from.
    #[test]
    fn a_created_safe_records_the_block_it_was_created_at() {
        let r = with_deploy_block(
            safe_receipt_for(P),
            &Broadcast::Confirmed { block: Some(7) },
        );
        assert_eq!(r.detail.get("deploy_block").map(String::as_str), Some("7"));
        assert_eq!(r.actual, Some(P));
    }

    /// No block number, or no confirmed send: nothing is recorded, never a guess.
    #[test]
    fn a_safe_without_a_mined_block_records_no_deploy_block() {
        for broadcast in [
            Broadcast::Confirmed { block: None },
            Broadcast::SendFailed("transport".into()),
            Broadcast::Reverted("0x01".into()),
        ] {
            let r = with_deploy_block(safe_receipt_for(P), &broadcast);
            assert!(!r.detail.contains_key("deploy_block"), "{broadcast:?}");
        }
    }

    // ── Re-reading a confirmed send while the endpoint lags ─────────────────

    fn landed(c: &ChainSays) -> bool {
        !matches!(c, ChainSays::Absent | ChainSays::Unreadable { .. })
    }

    /// The receipt says the step mined and the endpoint is behind: re-read instead
    /// of stopping.
    #[tokio::test(start_paused = true)]
    async fn a_confirmed_send_rereads_until_the_endpoint_catches_up() {
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let found = confirm_after_broadcast(
            &Broadcast::Confirmed { block: Some(7) },
            ChainSays::Absent,
            landed,
            || async {
                if reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                    ChainSays::Absent
                } else {
                    ChainSays::Present(P)
                }
            },
        )
        .await;
        assert_eq!(found, ChainSays::Present(P));
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_confirmed_send_is_reread_and_never_past_the_budget() {
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let read = || async {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ChainSays::Absent
        };
        let unconfirmed = Broadcast::Unconfirmed {
            hash: alloy::primitives::B256::ZERO,
            detail: "no receipt".into(),
        };
        assert_eq!(
            confirm_after_broadcast(&unconfirmed, ChainSays::Absent, landed, read).await,
            ChainSays::Absent
        );
        assert_eq!(
            reads.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an unconfirmed send is a WAIT, not a re-read"
        );
        let started = tokio::time::Instant::now();
        let last = confirm_after_broadcast(
            &Broadcast::Confirmed { block: None },
            ChainSays::Absent,
            landed,
            read,
        )
        .await;
        assert_eq!(
            last,
            ChainSays::Absent,
            "a dead endpoint still ends in today's WAIT"
        );
        assert!(started.elapsed() <= std::time::Duration::from_secs(READ_LAG_WAIT_S));
        assert!(reads.load(std::sync::atomic::Ordering::SeqCst) >= 3);
    }
}

#[cfg(test)]
mod stop_kind_tests {
    use super::*;
    use crate::onboard::runner::StopKind;

    /// Before a Safe is created on a provider chain: a provider that couldn't be read is a wait,
    /// other code at its address or a missing authorisation refuses with what the person can do.
    #[test]
    fn the_provider_gate_waits_when_unread_and_refuses_when_closed() {
        use crate::chain::module_factory as mf;
        let pin = Some(mf::ORBIT_PROVIDER_CODE_HASH);
        let unreachable = provider_route_gate(mf::provider_route(
            Err("connection refused".into()),
            pin,
            Ok(mf::MAKINA_FACTORY_V2),
            Ok((true, 0)),
        ))
        .unwrap_err();
        assert_eq!(unreachable.kind, StopKind::Wait);
        assert!(unreachable.broadcast.is_none());
        assert!(unreachable.message.starts_with(mf::PROVIDER_UNCHECKED));
        assert!(unreachable.message.contains("No Safe was created"));

        let wrong_code = provider_route_gate(mf::provider_route(
            Ok(Some(alloy::primitives::B256::repeat_byte(0x11))),
            pin,
            Ok(mf::MAKINA_FACTORY_V2),
            Ok((true, 0)),
        ))
        .unwrap_err();
        assert_eq!(wrong_code.kind, StopKind::FactoryClosed);
        assert_eq!(
            wrong_code.message,
            format!(
                "{}, so no Safe was created. Update Orbit, then try again.",
                mf::PROVIDER_NOT_PINNED
            )
        );

        let not_authorised = provider_route_gate(mf::provider_route(
            Ok(pin),
            pin,
            Ok(mf::MAKINA_FACTORY_V2),
            Ok((false, 0)),
        ))
        .unwrap_err();
        assert_eq!(not_authorised.kind, StopKind::FactoryClosed);
        assert_eq!(
            not_authorised.message,
            format!(
                "{}, so no Safe was created. There is nothing to change on your side; try again later.",
                mf::PROVIDER_NOT_AUTHORISED
            )
        );

        assert!(provider_route_gate(mf::CreationRoute::Free).is_ok());
    }

    /// The live read behind the gate: an endpoint that doesn't answer is unasked, and code that
    /// isn't the pinned build is closed, both before FACTORY() or the authorisation are asked.
    #[tokio::test]
    async fn the_provider_route_read_never_opens_on_no_answer_or_other_code() {
        use crate::chain::module_factory as mf;
        use crate::onboard::rpc_stub_tests_support as rpc;
        let source = mf::ModuleSource::OrbitProvider {
            provider: mf::ORBIT_PROVIDER,
            factory: mf::MAKINA_FACTORY_V2,
        };
        let busy = rpc::state(100, 0x11);
        busy.lock().unwrap().reads_busy = true;
        let reader =
            crate::chain::provider_from_endpoints(&[rpc::serve(busy).await], "configured").unwrap();
        let route = mf::read_creation_route_for(&reader, 8453, &source, Some(100)).await;
        assert!(matches!(route, mf::CreationRoute::Unasked(_)), "{route:?}");
        assert_eq!(provider_route_gate(route).unwrap_err().kind, StopKind::Wait);

        let other = rpc::state(100, 0x11);
        other.lock().unwrap().code_from = Some((mf::ORBIT_PROVIDER, 0));
        let reader =
            crate::chain::provider_from_endpoints(&[rpc::serve(other.clone()).await], "configured")
                .unwrap();
        let route = mf::read_creation_route_for(&reader, 8453, &source, Some(100)).await;
        assert_eq!(
            route,
            mf::CreationRoute::ProviderClosed(mf::PROVIDER_NOT_PINNED.into())
        );
        assert!(
            other.lock().unwrap().call_log.is_empty(),
            "nothing else was asked"
        );

        let empty = rpc::state(100, 0x11);
        let reader =
            crate::chain::provider_from_endpoints(&[rpc::serve(empty).await], "configured")
                .unwrap();
        assert_eq!(
            mf::read_creation_route_for(&reader, 8453, &source, Some(100)).await,
            mf::CreationRoute::ProviderClosed(mf::PROVIDER_NOT_ON_NETWORK.into())
        );
    }

    /// Every broadcast outcome against every confirmation read has a kind. The
    /// "could not be CONFIRMED ... broadcast is also unconfirmed" stop is a WAIT, not a
    /// refusal. The matches are exhaustive: a new outcome or read does not compile
    /// until it is classified here.
    #[test]
    fn every_unconfirmed_or_unread_broadcast_is_a_wait() {
        let hash = alloy::primitives::B256::ZERO;
        let broadcasts = [
            Broadcast::Confirmed { block: Some(1) },
            Broadcast::SendFailed("refused".into()),
            Broadcast::Reverted("0x1".into()),
            Broadcast::Unconfirmed {
                hash,
                detail: "no receipt".into(),
            },
        ];
        let reads = [
            ChainSays::Present(Address::repeat_byte(1)),
            ChainSays::Absent,
            ChainSays::Unreadable {
                why: "rpc down".into(),
                actor: crate::onboard::driver_api::Actor::Orbit,
            },
            ChainSays::NotAddressable,
        ];
        for b in &broadcasts {
            for c in &reads {
                let expected = match (b, c) {
                    (Broadcast::Unconfirmed { .. }, _) => StopKind::Wait,
                    (
                        Broadcast::Confirmed { .. },
                        ChainSays::Absent | ChainSays::Unreadable { .. },
                    ) => StopKind::Wait,
                    (Broadcast::Confirmed { .. }, _) => StopKind::Failed,
                    (Broadcast::SendFailed(_) | Broadcast::Reverted(_), _) => StopKind::Failed,
                };
                let f = failure(QuickSetupState::SafeDeployed, "why".into(), "mainnet", c, b);
                assert_eq!(f.kind, expected, "{b:?} / {c:?}: {}", f.message);
            }
        }
        // Unreadable read plus unconfirmed broadcast.
        let m5 = failure(
            QuickSetupState::SafeDeployed,
            "safe_deployed could not be CONFIRMED".into(),
            "mainnet",
            &reads[2],
            &broadcasts[3],
        );
        assert_eq!(m5.kind, StopKind::Wait, "{}", m5.message);
        // Verdicts may_perform refuses: unknown and waiting are waits.
        use StepVerdict as V;
        assert_eq!(
            may_perform_kind(&V::Unknown {
                why: "x".into(),
                actor: crate::onboard::driver_api::Actor::Orbit
            }),
            StopKind::Wait
        );
        assert_eq!(may_perform_kind(&V::Done), StopKind::Refused);

        // Registration outcomes, typed the same way.
        use crate::onboard::proposer::{DelegatePresence as D, ProposerRegistration as R};
        for r in [
            R::Registered,
            R::NotIndexedYet("x".into()),
            R::Refused("x".into()),
            R::Unreachable("x".into()),
        ] {
            let expected = match &r {
                R::Registered | R::NotIndexedYet(_) => StopKind::Wait,
                R::Refused(_) | R::Unreachable(_) => StopKind::Failed,
            };
            assert_eq!(registration_stop_kind(&r), expected, "{r:?}");
        }
        // Accepted but not listed yet (or the list not readable yet): a wait.
        for p in [D::Registered, D::Absent, D::Unasked("x".into())] {
            let expected = match &p {
                D::Absent | D::Unasked(_) => StopKind::Wait,
                D::Registered => StopKind::Failed,
            };
            assert_eq!(listing_stop_kind(&p), expected, "{p:?}");
        }
    }
}

/// `PROPOSER_SET` against a loopback Queue Service and RPC: the Safe's
/// propose-only key is the delegate and the operator the delegator, never the
/// operator delegating to itself; an approval already listed (copied over)
/// is not posted again. The service host is a process-wide env seam, so each
/// case runs in its own child process.
#[cfg(all(test, feature = "write"))]
mod proposer_set_option_a {
    use super::*;
    use alloy::signers::local::PrivateKeySigner;
    use axum::{
        body::Bytes,
        extract::State,
        http::{Method, StatusCode, Uri},
        response::IntoResponse,
    };
    use std::sync::{Arc, Mutex};

    const SAFE: Address = Address::repeat_byte(0x11);
    const HUMAN: Address = Address::repeat_byte(0x44);

    fn operator() -> PrivateKeySigner {
        PrivateKeySigner::from_bytes(&alloy::primitives::B256::repeat_byte(0x33)).unwrap()
    }

    #[derive(Default)]
    struct Queue {
        rows: Vec<serde_json::Value>,
        posts: Vec<serde_json::Value>,
        paths: Vec<String>,
    }

    async fn stub(
        State(q): State<Arc<Mutex<Queue>>>,
        method: Method,
        uri: Uri,
        bytes: Bytes,
    ) -> axum::response::Response {
        let path = uri.path().to_owned();
        let mut q = q.lock().unwrap();
        q.paths.push(format!("{method} {path}"));
        if path == "/rpc" {
            let rpc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let result = match rpc["method"].as_str().unwrap() {
                "eth_chainId" => "0x2105".to_string(),
                // getOwners(): the operator and one human owner.
                "eth_call" => format!(
                    "0x{:064x}{:064x}{:0>64}{:0>64}",
                    32,
                    2,
                    alloy::hex::encode(operator().address()),
                    alloy::hex::encode(HUMAN)
                ),
                other => panic!("unexpected RPC {other}; nothing is broadcast here"),
            };
            return axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
                .into_response();
        }
        assert_eq!(path, "/queue/api/v1/delegates", "only the Queue Service");
        if method == Method::POST {
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            q.posts.push(body.clone());
            if body["delegate"] == body["delegator"] {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    axum::Json(serde_json::json!({"detail": "delegate equal to the delegator"})),
                )
                    .into_response();
            }
            q.rows.push(
                serde_json::json!({"safe": body["safe"], "delegate": body["delegate"],
                "delegator": body["delegator"], "label": body["label"],
                "chainId": body["chainId"].as_u64().unwrap().to_string()}),
            );
            return (StatusCode::CREATED, axum::Json(serde_json::json!({}))).into_response();
        }
        let delegate = uri
            .query()
            .unwrap()
            .split('&')
            .find_map(|kv| kv.strip_prefix("delegate="))
            .unwrap()
            .to_lowercase();
        assert!(uri.query().unwrap().contains("chainId=8453"), "{uri}");
        let rows: Vec<_> = q
            .rows
            .iter()
            .filter(|r| r["delegate"].as_str().unwrap().to_lowercase() == delegate)
            .cloned()
            .collect();
        axum::Json(serde_json::json!({"count": rows.len(), "next": null, "results": rows}))
            .into_response()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_proposal_key_is_the_delegate_and_the_operator_the_delegator() {
        for mode in ["fresh", "carried"] {
            let output = tokio::task::spawn_blocking(move || {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "onboard::executor::proposer_set_option_a::probe",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env("ORBIT_TEST_PROPOSER_SET_MODE", mode)
                    .env_remove("ORBIT_TX_SERVICE_URL")
                    .env_remove("ORBIT_SAFE_SERVICE_TOKEN_FILE")
                    .env_remove("ORBIT_SAFE_SERVICE_ORIGIN")
                    .output()
                    .unwrap()
            })
            .await
            .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{mode}: {stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[tokio::test]
    #[ignore = "invoked in an isolated process by the_proposal_key_is_the_delegate_and_the_operator_the_delegator"]
    async fn probe() {
        let mode = std::env::var("ORBIT_TEST_PROPOSER_SET_MODE").unwrap();
        let queue = Arc::new(Mutex::new(Queue::default()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let shared = queue.clone();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new()
                    .fallback(axum::routing::any(stub))
                    .with_state(shared),
            )
            .await
            .unwrap()
        });
        // Alone in this process: nothing else reads the env.
        unsafe { std::env::set_var("ORBIT_TX_SERVICE_URL", &origin) };
        let dir = tempfile::tempdir().unwrap();
        let key = super::super::proposer_key::load_or_create(dir.path(), 8453, SAFE)
            .unwrap()
            .address();
        if mode == "carried" {
            // The approval Safe copied over from the Transaction Service.
            queue
                .lock()
                .unwrap()
                .rows
                .push(serde_json::json!({"safe": SAFE, "delegate": key,
                "delegator": HUMAN, "label": "copied", "chainId": "8453"}));
        }
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http(format!("{origin}/rpc").parse().unwrap());
        let receipt = perform_proposer_registration(
            &provider,
            &reqwest::Client::new(),
            dir.path(),
            "base",
            8453,
            operator().address(),
            SAFE,
            &operator(),
            1_786_987_777,
        )
        .await
        .unwrap_or_else(|e| panic!("{mode}: {}", e.message));
        server.abort();
        let q = queue.lock().unwrap();
        assert_eq!(
            receipt.actual,
            Some(key),
            "{mode}: the receipt names the key"
        );
        assert_eq!(
            super::super::proposer_key::delegate_for(dir.path(), 8453, SAFE, operator().address()),
            key,
            "{mode}: Orbit proposes with the key from here on"
        );
        if mode == "carried" {
            assert!(
                q.posts.is_empty(),
                "an approval already listed is not posted: {:?}",
                q.posts
            );
            return;
        }
        assert_eq!(q.posts.len(), 1, "{:?}", q.paths);
        let body = &q.posts[0];
        let delegate: Address = body["delegate"].as_str().unwrap().parse().unwrap();
        let delegator: Address = body["delegator"].as_str().unwrap().parse().unwrap();
        assert_eq!(delegate, key, "the propose-only key is the delegate");
        assert_eq!(delegator, operator().address(), "the operator approves it");
        assert_ne!(delegate, delegator, "never a self-delegation");
        assert_eq!(body["chainId"], 8453);
        assert_eq!(body["label"], super::super::proposer_key::DELEGATE_LABEL);
        let named: Address = body["safe"].as_str().unwrap().parse().unwrap();
        assert_eq!(named, SAFE);
        // Signed over the Queue Service's typed data for this Safe and network.
        let candidates = super::super::proposer::delegate_candidates(
            key,
            8453,
            SAFE,
            1_786_987_777,
            body["signature"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(candidates[0].1, operator().address());
    }
}
