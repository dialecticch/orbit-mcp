//! Explicit, durable subscription MODULE-approval continuation. No collection.
//! Calls come only from the shared verified producer, never from API calldata.
// Needed by this file's `#[cfg(test)]` submodules; the unused-import lint
// does not see through the anonymous trait import.
use super::Service;
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use crate::{
    instructions::InstructionLibrary,
    onboard::{paid_progress, subscription_consent as consent},
    owner::{checkout_drafts::Scope, subscription_checkout as producer},
    pipeline,
    settings::{MachineConfig, Settings},
    writes::{
        build::{BuiltCall, build_call},
        execute::{ExecTarget, ExecuteArgsCore},
    },
};
use alloy::{
    consensus::Transaction as _,
    network::TransactionResponse as _,
    primitives::{Address, B256, keccak256},
    providers::Provider,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, String>;
pub(crate) const PREFIX: &str = "subscription-approval:";
const LIMIT: u64 = 262_144;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareArgs {
    pub scope: Scope,
    #[schemars(with = "Option<crate::tools::arg_schema::Bytes32>")]
    pub checkout_id: Option<B256>,
    pub payment: consent::Reference,
    pub tier: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewArgs {
    pub scope: Scope,
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub review_id: B256,
}
/// prepare_subscription_approval's answer. The review's id is `review.id`: the refusal hint for a
/// call that passed another id names this path (#69), pinned by a test.
fn prepared_answer(r: &Review, quote_window: Option<Value>) -> Value {
    json!({"review":r,"operation_id":operation(r.id),"quote_window":quote_window,"collection_performed":false})
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    id: B256,
    scope: Scope,
    checkout_id: Option<B256>,
    owner_proof: Option<Value>,
    pub(crate) plan: producer::Plan,
}
fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::url(&e.to_string()), None)
}
/// A failed approval simulation names its cause as typed data (`cause`: the
/// decoded revert code, such as `price_feed_stale`).
fn approval_simulation_failed(error: Option<&crate::writes::taxonomy::DecodedError>) -> McpError {
    let cause = error.filter(|e| e.known).map(|e| e.code.clone());
    let message = match (&cause, error) {
        (Some(code), Some(e)) => format!(
            "Subscription approval simulation failed ({code}: {}); nothing was dispatched",
            e.explanation
        ),
        _ => "Subscription approval simulation failed; nothing was dispatched".to_string(),
    };
    McpError::invalid_params(
        crate::redact::url(&message),
        Some(json!({"code":"approval_simulation_failed","cause":cause})),
    )
}
/// Plain words for a package whose subscription accounting only its publisher
/// can correct. Nothing was charged.
pub(crate) const PACKAGE_UPDATE_REQUIRED_WORDS: &str = "This subscription package needs an update from its publisher before it can be paid. Nothing was charged, and there is nothing for you to do.";
/// Plain words when the installed package is fine and the Safe's active
/// permissions were approved from an older version of it.
pub(crate) const PERMISSIONS_UPDATE_REQUIRED_WORDS: &str = "Your Safe's permissions predate the updated subscription package. Your next permissions update brings it in; you approve it with your Safe, from chat or under Pending changes on your owner page. Nothing was charged.";
/// The agent's step for `permissions_update_required`.
pub(crate) const PERMISSIONS_UPDATE_NEXT: &str = "Prepare a permissions update with compose_root; the owner approves it with their Safe, from chat (present_batch_for_signing) or under Pending changes on the owner page. Then prepare the subscription approval again.";
/// Plain words when the installed subscription package is older than the
/// version its publisher signed.
pub(crate) const PACKAGE_REINSTALL_REQUIRED_WORDS: &str = "The subscription package on this wallet is older than the version its publisher offers now. Nothing was charged. Reinstalling the package brings in the current version.";
/// The agent's step for `package_reinstall_required`.
pub(crate) const PACKAGE_REINSTALL_NEXT: &str = "Install the subscription package again with install_package (package_id dialectic/basic-ops-subscribe) on this Safe to bring in its current signed version, then try again.";
/// The fix for a plan key that is not tied to the paying Safe.
pub(crate) const BINDING_MISMATCH_NEXT: &str =
    "Register this Safe's own key for the plan's issuer, then try again.";
/// The fix for an issuer registered more than once for the Safe.
pub(crate) const DUPLICATE_ISSUERS_NEXT: &str =
    "Keep one registration of the plan's issuer for this Safe, then try again.";
/// Why `prepare_subscription_approval` could not prepare, for refusals that
/// retrying won't fix: a tool result (`isError`) with a typed code and plain
/// words (`package_update_required`, `permissions_update_required`). Every
/// other refusal is unchanged.
fn prepare_refusal(e: String) -> std::result::Result<CallToolResult, McpError> {
    let body = if e == producer::PACKAGE_UPDATE_REQUIRED {
        json!({
            "code": "package_update_required",
            "message": PACKAGE_UPDATE_REQUIRED_WORDS,
            "collection_performed": false,
        })
    } else if e == producer::PERMISSIONS_UPDATE_REQUIRED {
        json!({
            "code": "permissions_update_required",
            "message": PERMISSIONS_UPDATE_REQUIRED_WORDS,
            "next": PERMISSIONS_UPDATE_NEXT,
            "collection_performed": false,
        })
    } else if e == producer::INSTALLED_PACKAGE_STALE {
        json!({
            "code": "package_reinstall_required",
            "retry": false,
            "package_id": crate::onboard::corridor::BASIC_OPS,
            "message": PACKAGE_REINSTALL_REQUIRED_WORDS,
            "next": PACKAGE_REINSTALL_NEXT,
            "collection_performed": false,
        })
    } else if e == producer::ISSUER_UNAVAILABLE {
        // Not a fault in the binding; the curator did not answer. The renewal check
        // asks again on its next run.
        json!({
            "code": "issuer_unavailable",
            "retry": true,
            "message": producer::ISSUER_UNAVAILABLE,
            "collection_performed": false,
        })
    } else if e == producer::BINDING_MISMATCH {
        json!({
            "code": "issuer_binding_mismatch",
            "retry": false,
            "message": producer::BINDING_MISMATCH,
            "next": BINDING_MISMATCH_NEXT,
            "collection_performed": false,
        })
    } else if e == producer::DUPLICATE_ISSUERS {
        json!({
            "code": "issuer_duplicate",
            "retry": false,
            "message": producer::DUPLICATE_ISSUERS,
            "next": DUPLICATE_ISSUERS_NEXT,
            "collection_performed": false,
        })
    } else {
        return Err(err(e));
    };
    Ok(CallToolResult::error(vec![Content::text(
        super::json_pretty(&body),
    )]))
}
fn output(v: Value) -> std::result::Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        super::json_pretty(&v),
    )]))
}
fn hash(v: &impl Serialize) -> Result<B256> {
    Ok(keccak256(
        serde_jcs::to_vec(v).map_err(|_| "Invalid subscription approval record")?,
    ))
}
fn operation(id: B256) -> String {
    format!("{PREFIX}{id:x}")
}
pub(crate) fn restricted(id: &str) -> bool {
    id.starts_with(PREFIX)
}
fn operation_review(id: &str) -> Result<B256> {
    let raw = id
        .strip_prefix(PREFIX)
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid subscription operation ID")?;
    raw.parse()
        .map_err(|_| "Invalid subscription operation ID".into())
}
fn identity(r: &Review) -> Result<B256> {
    // Stable across observation-only block advancement and proof read timestamp.
    hash(
        &json!({"schema":1,"scope":r.scope,"checkout_id":r.checkout_id,"plan_digest":r.plan.digest}),
    )
}
fn valid(r: &Review) -> Result<()> {
    // One digest implementation, the producer's; it excludes a field the struct
    // carries.
    let expected = producer::digest(&r.plan)?;
    // Each check reports its own name (field names only, never values) so a
    // mismatch is actionable. The checks run in a fixed order.
    let mismatch: Option<&str> = if r.id != identity(r)? {
        Some("the record's own identity")
    } else if r.plan.schema_version != 1 {
        Some("plan schema version")
    } else if r.plan.digest != expected {
        Some("the plan digest — the authorised terms are not the terms in this record")
    } else if r.plan.status != producer::Status::Ready {
        Some("plan status is not Ready")
    } else if r.plan.continuation.is_none() {
        Some("the plan carries no continuation")
    } else if r.plan.required_root != Some(r.plan.installed_root) {
        Some("required root vs installed root — Orbit's packages do not authorise these terms")
    } else if !r.plan.module_enabled {
        Some("the module is not enabled on this Safe")
    } else if !r.plan.operator_enabled {
        Some("the operator is not authorised on this module")
    } else if r.plan.operator.is_none() {
        Some("the plan names no operator")
    } else if r.plan.payment != r.plan.confirmed_quote.reference() {
        Some("payment reference vs the confirmed quote")
    } else if r.plan.expires_at != r.plan.confirmed_quote.expires_at {
        Some("expiry vs the confirmed quote — the quote moved after this record was written")
    } else if r.plan.allowance.owner != r.scope.expected_safe {
        Some("allowance owner vs the Safe in scope")
    } else if r.plan.allowance.token != crate::onboard::subscribe::USDC {
        Some("allowance token is not USDC")
    } else if r.plan.allowance.expected_raw != r.plan.confirmed_quote.terms.amount_raw {
        Some("allowance amount vs the confirmed quote's amount")
    } else if r.plan.confirmed_quote.terms.spender.parse::<Address>().ok()
        != Some(r.plan.allowance.spender)
    {
        Some("allowance spender vs the confirmed quote's spender")
    } else if r.scope.safe != r.plan.payment.payer.safe {
        Some("Safe name in scope vs the payer on record")
    } else if r.scope.expected_safe != r.plan.payment.payer.safe_address {
        Some("Safe address in scope vs the payer on record")
    } else if r.scope.module != r.plan.payment.payer.module_address {
        Some("module address in scope vs the payer on record")
    } else if r.scope.expected_chain_id != r.plan.payment.payer.chain_id {
        Some("chain id in scope vs the payer on record")
    } else if r.checkout_id.is_some() != r.owner_proof.is_some() {
        Some("a checkout id without an owner proof, or the reverse")
    } else if r
        .owner_proof
        .as_ref()
        .is_some_and(|p| p["owner_prerequisite_confirmed"] != true)
    {
        Some("the owner proof does not confirm the prerequisite")
    } else {
        None
    };
    if let Some(which) = mismatch {
        return Err(format!(
            "Subscription approval record does not match its reviewed authority: {which}. Nothing was prepared. Present and confirm the quote again to write a fresh record; if it refuses the same way, that field is the one to look at."
        ));
    }
    r.plan.payment.payer.validate()?;
    Ok(())
}
fn scoped(settings: &Settings, scope: &Scope) -> Result<()> {
    let cfg = settings
        .machines
        .get(&scope.safe)
        .ok_or("Subscription Safe is not configured")?;
    if cfg.safe != scope.expected_safe
        || cfg.module != scope.module
        || crate::chain::chain_id_for(&cfg.chain) != Some(scope.expected_chain_id)
    {
        return Err("Subscription approval scope changed".into());
    }
    Ok(())
}
fn directory(state: &Path) -> Result<PathBuf> {
    let path = state.join("subscription-approvals");
    checked_directory(state, &path, false)?;
    Ok(path)
}
/// The state root is resolved once; a symlink in any component below it, the
/// directory itself included, is refused.
fn checked_directory(state: &Path, path: &Path, create: bool) -> Result<bool> {
    use crate::perms::DirFault;
    crate::perms::checked_dir_below(state, path, create).map_err(|f| {
        match f {
            DirFault::Unsafe => "Subscription approval directory is invalid",
            DirFault::CreateFailed | DirFault::Unavailable => {
                "Subscription approval directory unavailable"
            }
            DirFault::DurabilityUncertain => "Subscription directory durability uncertain",
        }
        .into()
    })
}
fn read_bytes(state: &Path, path: &Path) -> Result<Vec<u8>> {
    let dir = path.parent().ok_or("Invalid approval path")?;
    checked_directory(state, dir, false)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = opts
        .open(path)
        .map_err(|_| "Saved subscription approval unavailable")?;
    let m = f
        .metadata()
        .map_err(|_| "Saved subscription approval unavailable")?;
    if !m.is_file() || m.len() > LIMIT {
        return Err("Saved subscription approval invalid".into());
    }
    let mut bytes = Vec::new();
    f.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Approval read failed")?;
    if bytes.len() as u64 > LIMIT {
        return Err("Saved subscription approval too large".into());
    }
    Ok(bytes)
}
fn immutable(state: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or("Invalid approval path")?;
    checked_directory(state, dir, true)?;
    crate::perms::harden_dir(dir).map_err(|_| "Approval directory permissions unavailable")?;
    if bytes.len() as u64 > LIMIT {
        return Err("Subscription approval too large".into());
    }
    let mut t = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Approval staging unavailable")?;
    t.write_all(bytes)
        .and_then(|_| t.as_file().sync_all())
        .map_err(|_| "Approval save failed")?;
    match t.persist_noclobber(path) {
        Ok(_) => (),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if read_bytes(state, path)? != bytes {
                return Err("Subscription approval immutable record conflict".into());
            }
        }
        Err(_) => return Err("Subscription approval save failed".into()),
    }
    std::fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Subscription approval durability uncertain".into())
}
pub(crate) fn load(state: &Path, id: B256) -> Result<Review> {
    let r: Review = serde_json::from_slice(&read_bytes(
        state,
        &directory(state)?.join(format!("{id:x}.json")),
    )?)
    .map_err(|_| "Saved approval invalid")?;
    valid(&r)?;
    if r.id != id {
        return Err("Subscription approval ID mismatch".into());
    }
    Ok(r)
}
fn save(state: &Path, r: Review) -> Result<Review> {
    valid(&r)?;
    let path = directory(state)?.join(format!("{:x}.json", r.id));
    if path.try_exists().map_err(|_| "Approval read failed")? {
        let old = load(state, r.id)?;
        // Semantic identity is immutable; preserve original observed block/proof.
        if identity(&old)? != identity(&r)? {
            return Err("Subscription approval conflict".into());
        }
        return Ok(old);
    }
    immutable(
        state,
        &path,
        &serde_json::to_vec(&r).map_err(|_| "Invalid approval")?,
    )?;
    Ok(r)
}
fn dispatch_path(state: &Path, id: B256) -> Result<PathBuf> {
    Ok(directory(state)?.join(format!("{id:x}.dispatch.json")))
}
fn requested(state: &Path, r: &Review) -> Result<bool> {
    let path = dispatch_path(state, r.id)?;
    if !path
        .try_exists()
        .map_err(|_| "Approval request unavailable")?
    {
        return Ok(false);
    }
    let value: Value = serde_json::from_slice(&read_bytes(state, &path)?)
        .map_err(|_| "Invalid approval request")?;
    if value != json!({"review_id":r.id,"operation_id":operation(r.id)}) {
        return Err("Approval request scope mismatch".into());
    }
    Ok(true)
}
fn request(state: &Path, r: &Review) -> Result<()> {
    immutable(
        state,
        &dispatch_path(state, r.id)?,
        &serde_json::to_vec(&json!({"review_id":r.id,"operation_id":operation(r.id)}))
            .map_err(|_| "Invalid approval request")?,
    )
}

/// Whether the operation is PROVEN never to have sent anything, so the
/// approval may be retried or replaced by a new quote.
///
/// `attempts` is the operation's full attempt history (`None` when it could
/// not be read). The operation row is only the latest state; the history is
/// how it got there, and both must agree that nothing went out.
fn proven_no_dispatch(
    row: Option<&crate::indexer::store::OperationRow>,
    execution: Option<&crate::indexer::store::ExecutionRow>,
    pending: Option<&crate::indexer::store::PendingConfirmation>,
    attempts: Option<&[crate::indexer::store::AttemptRow]>,
) -> bool {
    use crate::reliability::status as st;
    // A policy review that ended without sending (re-check refused it, or its
    // window lapsed) is terminal; the row and history below still decide whether
    // anything went out. An open or executed review never counts.
    let review_ended = pending.map(|p| p.status.as_str());
    execution.is_none()
        && matches!(review_ended, None | Some("failed" | "expired"))
        && row.is_none_or(|o| {
            o.tx_hash.is_none()
                && (matches!(
                    o.status.as_str(),
                    st::SIM_FAILED
                        | st::RPC_UNAVAILABLE
                        | st::PRECONDITION_MISSING
                        | st::NEVER_BROADCAST
                        // The execution-time policy re-check refused the approval before
                        // anything was signed.
                        | st::POLICY_DENIED
                        // A person's attested finding that nothing went out, recorded through
                        // `resolve_operation` with evidence and an attester. `executed_attested`
                        // is deliberately not accepted: it is the opposite finding.
                        | st::NOT_EXECUTED_ATTESTED
                )
                // The review's window lapsed before anything was sent; only under a
                // pending row that itself expired.
                || (o.status == st::REVIEW_EXPIRED && review_ended == Some("expired"))
                // A settled (cleared) attempt changes the status only and appends its prior
                // status to the history, so it is accepted only on a non-empty history that
                // proves nothing went out, and its prior status (the last attempt row) must
                // itself be an accepted pre-send status; review_expired, reverted and
                // executed never are.
                || (o.status == st::SETTLED
                    && attempts
                        .and_then(|a| a.last())
                        .is_some_and(|last| pre_send_status(&last.status))))
        })
        && history_proves_no_dispatch(attempts)
}

/// The statuses that prove a pre-send end on their own; a settled row's
/// pre-settle status must come from this set.
fn pre_send_status(status: &str) -> bool {
    use crate::reliability::status as st;
    matches!(
        status,
        st::SIM_FAILED
            | st::RPC_UNAVAILABLE
            | st::PRECONDITION_MISSING
            | st::NEVER_BROADCAST
            | st::POLICY_DENIED
            | st::NOT_EXECUTED_ATTESTED
    )
}

/// The attempt history under one operation proves nothing went out.
///
/// Every attempt must be a pre-send refusal, except that an operation-wide
/// finding that nothing went out (reconcile's `never_broadcast`, a person's
/// `not_executed_attested`) settles the uncertain attempts before it. A finding
/// that something did go out (`executed_attested`, `executed`, `reverted`,
/// `cancelled`) is never settled by a later one. An unreadable history proves
/// nothing. Walked in insertion order, not by timestamp.
///
/// `review_expired` is neutral here; as a row status [`proven_no_dispatch`]
/// accepts it only under a pending review that itself expired.
fn history_proves_no_dispatch(attempts: Option<&[crate::indexer::store::AttemptRow]>) -> bool {
    use crate::reliability::status as st;
    let Some(attempts) = attempts else {
        return false;
    };
    let mut may_have_gone_out = false;
    for a in attempts {
        match a.status.as_str() {
            st::EXECUTED_ATTESTED | st::EXECUTED | st::REVERTED | st::CANCELLED => return false,
            st::NEVER_BROADCAST | st::NOT_EXECUTED_ATTESTED => may_have_gone_out = false,
            st::SIM_FAILED
            | st::RPC_UNAVAILABLE
            | st::PRECONDITION_MISSING
            | st::POLICY_DENIED
            | st::REVIEW_EXPIRED => {}
            _ => may_have_gone_out = true,
        }
    }
    !may_have_gone_out
}
fn payment_clear(state: &Path, r: &Review) -> Result<()> {
    let consent = consent::authorize(
        state,
        &r.plan.payment,
        &r.plan.tier,
        chrono::Utc::now().timestamp(),
    )?;
    for tier in ["basic", "pro"] {
        if let Some(p) = paid_progress::load(
            state,
            r.scope.expected_safe,
            &r.plan.confirmed_quote.curator,
            &r.plan.confirmed_quote.endpoint,
            tier,
        )? {
            if p.safe != r.scope.expected_safe
                || p.tier != tier
                || p.curator != r.plan.confirmed_quote.curator
                || p.endpoint != r.plan.confirmed_quote.endpoint
            {
                return Err("Payment recovery scope mismatch".into());
            }
            if !matches!(
                p.state.as_str(),
                "not_collected"
                    | "expired"
                    | "active"
                    | "sending"
                    | "pending"
                    | "awaiting_index"
                    | "unknown"
            ) || matches!(
                p.state.as_str(),
                "sending" | "pending" | "awaiting_index" | "unknown"
            ) || tier == r.plan.tier
                && !paid_progress::renewal_allowed(
                    &p,
                    consent
                        .confirmed_at
                        .ok_or("Explicit subscription consent missing")?,
                    r.plan.renewal_period.as_ref(),
                )
                && paid_progress::blocks(
                    &p,
                    consent
                        .confirmed_at
                        .ok_or("Explicit subscription consent missing")?,
                )
            {
                return Err(
                    "Reconcile the prior subscription payment before changing its allowance".into(),
                );
            }
        }
    }
    Ok(())
}

/// Restricted IDs are not usable by generic execute/queued-policy without the
/// immutable review AND the separate explicit dispatch request. Caller holds
/// the existing subscription lock; never acquire it again here.
pub(crate) fn validate_dispatch(
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    operator: Address,
    lib: &InstructionLibrary,
    built: &BuiltCall,
    id: &str,
) -> Result<()> {
    if !restricted(id) {
        return Ok(());
    }
    let r = load(&settings.state_dir(), operation_review(id)?)?;
    scoped(settings, &r.scope)?;
    let now = chrono::Utc::now().timestamp();
    if !requested(&settings.state_dir(), &r)?
        || now >= r.plan.expires_at
        || r.scope.safe != machine
        || cfg.safe != r.scope.expected_safe
        || cfg.module != r.scope.module
        || r.plan.operator != Some(operator)
        || Some(lib.root()) != r.plan.required_root
    {
        return Err("Subscription approval is not explicitly requested or its reviewed scope expired/changed".into());
    }
    let c = r
        .plan
        .continuation
        .as_ref()
        .ok_or("No subscription continuation")?;
    let expected =
        build_call(cfg, lib, &c.call).map_err(|_| "Reviewed subscription call cannot be built")?;
    if built.to != cfg.module
        || !built.value.is_zero()
        || built.data != expected.data
        || keccak256(&built.data) != c.calldata_hash
    {
        return Err("Subscription execution differs from the reviewed module call".into());
    }
    let packages = crate::packages::registry::PackageRegistry::new(settings.registry_dir())
        .list(machine)
        .map_err(|_| "Subscription package registry unavailable")?;
    let matches: Vec<_> = packages
        .iter()
        .filter(|p| p.package_id == r.plan.package.package_id)
        .collect();
    if matches.len() != 1
        || matches[0].version != r.plan.package.version
        || matches[0].content_hash.as_ref() != Some(&r.plan.package.content_hash)
    {
        return Err("Reviewed subscription package version changed".into());
    }
    let action = lib
        .iter()
        .find(|a| a.leaf_hash == c.management_leaf)
        .ok_or("Subscription management leaf changed")?;
    if !lib.iter().any(|a| a.leaf_hash == c.accounting_leaf)
        || consent::approval_reference(&settings.state_dir(), &r.plan.payment.payer, action, now)?
            .as_ref()
            != Some(&r.plan.payment)
    {
        return Err("Subscription approval authority changed".into());
    }
    payment_clear(&settings.state_dir(), &r)
}

alloy::sol! { #[sol(rpc)] interface ApprovalAllowance {function allowance(address owner,address spender) external view returns(uint256);} }
/// Last read-only on-chain check under the executor's existing subscription
/// and send locks. There are no external issuer POSTs or new locks here.
pub(crate) async fn validate_before_send<P: Provider>(
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    operator: Address,
    lib: &InstructionLibrary,
    built: &BuiltCall,
    id: &str,
    provider: &P,
) -> Result<()> {
    if !restricted(id) {
        return Ok(());
    }
    validate_dispatch(settings, machine, cfg, operator, lib, built, id)?;
    let r = load(&settings.state_dir(), operation_review(id)?)?;
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Approval chain unavailable")?
        != r.scope.expected_chain_id
    {
        return Err("Approval chain mismatch".into());
    }
    let block = provider
        .get_block_number()
        .await
        .map_err(|_| "Approval block unavailable")?;
    let module = crate::chain::module::IMakinaXModule::new(cfg.module, provider);
    let root = module
        .allowedInstrRoot()
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Approval root unavailable")?;
    let enabled = module
        .isOperator(operator)
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Approval operator unavailable")?;
    let safe = crate::chain::module::ISafe::new(cfg.safe, provider)
        .isModuleEnabled(cfg.module)
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Approval module binding unavailable")?;
    let code = provider
        .get_code_at(cfg.module)
        .block_id(block.into())
        .await
        .map_err(|_| "Approval module code unavailable")?;
    let current = ApprovalAllowance::new(r.plan.allowance.token, provider)
        .allowance(cfg.safe, r.plan.allowance.spender)
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Approval allowance unavailable")?;
    if Some(root) != r.plan.required_root
        || !enabled
        || !safe
        || keccak256(code) != r.plan.module_code_hash
        || current.to_string() != r.plan.allowance.current_raw
    {
        return Err(
            "Reviewed subscription root/module/operator/allowance changed before dispatch".into(),
        );
    }
    validate_dispatch(settings, machine, cfg, operator, lib, built, id)
}

impl Service {
    /// Read-only across prior quote references. Expired consent never hides an
    /// unresolved original approval or collection. Does not authorize a send.
    pub(crate) async fn subscription_rereview_guard(
        &self,
        scope: &Scope,
        payment: &consent::Reference,
    ) -> std::result::Result<(), McpError> {
        let ctx = self.pipeline();
        let guard = consent::lock(&ctx.settings.state_dir())?;
        self.subscription_rereview_guard_locked(scope, payment, &guard)
            .await
    }
    /// Caller holds this Service state directory's existing subscription lock
    /// THROUGH guard plus quote/pointer CAS. Never reacquires the lock.
    pub(crate) async fn subscription_rereview_guard_locked(
        &self,
        scope: &Scope,
        payment: &consent::Reference,
        guard: &crate::watchdog_runtime::StartupLock,
    ) -> std::result::Result<(), McpError> {
        self.subscription_review_conflicts_locked(scope, payment, guard, None)
            .await
    }
    /// The only exclusion is the exact original review being resumed, never
    /// another review with the same quote/payer or a different checkout ID.
    async fn subscription_review_conflicts_locked(
        &self,
        scope: &Scope,
        payment: &consent::Reference,
        _guard: &crate::watchdog_runtime::StartupLock,
        original_review: Option<B256>,
    ) -> std::result::Result<(), McpError> {
        let ctx = self.pipeline();
        scoped(&ctx.settings, scope).map_err(err)?;
        if payment.payer.safe != scope.safe
            || payment.payer.safe_address != scope.expected_safe
            || payment.payer.module_address != scope.module
            || payment.payer.chain_id != scope.expected_chain_id
        {
            return Err(err("Subscription rereview payer mismatch"));
        }
        let dir = directory(&ctx.settings.state_dir()).map_err(err)?;
        if dir.try_exists().map_err(err)? {
            for (count, entry) in std::fs::read_dir(&dir).map_err(err)?.enumerate() {
                if count > 8192 {
                    return Err(err("Subscription approval history requires maintenance"));
                }
                let entry = entry.map_err(err)?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    return Err(err("Invalid approval history filename"));
                };
                if name.starts_with(".tmp") || name.ends_with(".dispatch.json") {
                    continue;
                }
                let id = name
                    .strip_suffix(".json")
                    .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(|| err("Invalid approval history filename"))?
                    .parse()
                    .map_err(err)?;
                let r = load(&ctx.settings.state_dir(), id).map_err(err)?;
                if r.scope != *scope || Some(r.id) == original_review {
                    continue;
                }
                let (row, pending, execution, attempts) = {
                    let s = ctx.indexer.lock().map_err(err)?;
                    (
                        s.get_operation(&operation(id)).map_err(err)?,
                        s.get_pending(&operation(id)).map_err(err)?,
                        s.get_execution(&operation(id)).map_err(err)?,
                        // Unreadable history: not proven (fail closed).
                        s.attempts_in_insertion_order(&operation(id)).ok(),
                    )
                };
                if row.as_ref().is_some_and(|p| p.machine != scope.safe)
                    || pending.as_ref().is_some_and(|p| p.machine != scope.safe)
                {
                    return Err(err("Prior approval scope mismatch"));
                }
                if pending.as_ref().is_some_and(|p| {
                    !matches!(
                        p.status.as_str(),
                        "rejected" | "expired" | "failed" | "vetoed" | "executed"
                    )
                }) {
                    return Err(err(
                        "Reconcile the original pending subscription policy review before changing its quote",
                    ));
                }
                if !requested(&ctx.settings.state_dir(), &r).map_err(err)?
                    && row.is_none()
                    && pending.is_none()
                {
                    continue;
                }
                let observed = self.approval_status(&r).await.map_err(err)?;
                let no_dispatch = proven_no_dispatch(
                    row.as_ref(),
                    execution.as_ref(),
                    pending.as_ref(),
                    attempts.as_deref(),
                );
                // A terminal pre-send row can still resume its ORIGINAL
                // operation while this consent is current. A second review
                // must not race that resume before a new send journal row.
                let other_can_resume = original_review.is_some()
                    && no_dispatch
                    && r.plan.expires_at > chrono::Utc::now().timestamp()
                    && consent::load(&ctx.settings.state_dir(), &r.plan.payment.payer)
                        .map_err(err)?
                        .is_some_and(|c| {
                            c.confirmed_at.is_some() && c.quote.reference() == r.plan.payment
                        });
                let resolved = matches!(
                    observed["status"].as_str(),
                    Some("approval_confirmed" | "allowance_changed" | "reverted")
                ) || no_dispatch
                    && !other_can_resume
                    && (row.is_some() || r.plan.expires_at <= chrono::Utc::now().timestamp())
                    || row.is_none()
                        && pending.as_ref().is_some_and(|p| {
                            matches!(
                                p.status.as_str(),
                                "rejected" | "expired" | "failed" | "vetoed"
                            )
                        });
                // A cleared (settled) attempt is never attested; its history decides. When
                // that can't show nothing went out, the way out is a person with the full
                // record.
                if !resolved
                    && row
                        .as_ref()
                        .is_some_and(|r| r.status == crate::reliability::status::SETTLED)
                {
                    return Err(err(format!(
                        "An earlier subscription approval was cleared, and its record can't show that nothing was sent, so a new quote can't be prepared yet. Nothing is wrong with your Safe and no payment is outstanding. Write a support bundle (orbit-mcp support-bundle) and ask Dialectic support to check {} on chain; Orbit doesn't guess.",
                        operation(id)
                    )));
                }
                if !resolved {
                    // Name the remedy: nothing is wrong with the Safe, and for this status
                    // there is no automatic route, so the person needs to be told how.
                    return Err(err(format!(
                        "An earlier subscription approval is unresolved, so a new quote cannot be prepared yet. Nothing is wrong with your Safe and no payment is outstanding. Find {} with list_incomplete_operations, establish on chain whether that approval went out, and record it with resolve_operation — finding=\"not_executed\" with evidence (for example the operator's nonce still unconsumed, or the spender's allowance unchanged) if nothing was sent, finding=\"executed\" with the transaction hash if it was.",
                        operation(id)
                    )));
                }
                // Even a completed approval can have an unresolved collection.
                for tier in ["basic", "pro"] {
                    if let Some(p) = paid_progress::load(
                        &ctx.settings.state_dir(),
                        scope.expected_safe,
                        &r.plan.confirmed_quote.curator,
                        &r.plan.confirmed_quote.endpoint,
                        tier,
                    )
                    .map_err(err)?
                        && (p.safe != scope.expected_safe
                            || p.tier != tier
                            || p.curator != r.plan.confirmed_quote.curator
                            || p.endpoint != r.plan.confirmed_quote.endpoint
                            || !matches!(p.state.as_str(), "not_collected" | "expired" | "active"))
                    {
                        let (msg, data) = paid_progress::earlier_payment_refusal(&scope.safe, tier);
                        return Err(McpError::invalid_params(msg, Some(data)));
                    }
                }
            }
        }
        // Collection can exist without an approval record (preexisting exact allowance).
        if let Some(q) = consent::load(&ctx.settings.state_dir(), &payment.payer).map_err(err)? {
            for tier in ["basic", "pro"] {
                if let Some(p) = paid_progress::load(
                    &ctx.settings.state_dir(),
                    scope.expected_safe,
                    &q.quote.curator,
                    &q.quote.endpoint,
                    tier,
                )
                .map_err(err)?
                    && (p.safe != scope.expected_safe
                        || p.tier != tier
                        || p.curator != q.quote.curator
                        || p.endpoint != q.quote.endpoint
                        || !matches!(p.state.as_str(), "not_collected" | "expired" | "active"))
                {
                    let (msg, data) = paid_progress::earlier_payment_refusal(&scope.safe, tier);
                    return Err(McpError::invalid_params(msg, Some(data)));
                }
            }
        }
        let latest = self.pipeline();
        scoped(&latest.settings, scope).map_err(err)?;
        if latest.settings.state_dir() != ctx.settings.state_dir() {
            return Err(err("Subscription rereview context changed"));
        }
        Ok(())
    }
    /// Serialized with other approval requests and collection. A prepared
    /// review alone does not reserve the payer; the first explicit request
    /// does, including the interval before the pipeline records an operation.
    async fn request_subscription_approval_locked(
        &self,
        review: &Review,
        state: &Path,
        guard: &crate::watchdog_runtime::StartupLock,
    ) -> std::result::Result<(), McpError> {
        if self.pipeline().settings.state_dir() != state {
            return Err(err("Approval context changed"));
        }
        self.subscription_review_conflicts_locked(
            &review.scope,
            &review.plan.payment,
            guard,
            Some(review.id),
        )
        .await?;
        if self.pipeline().settings.state_dir() != state {
            return Err(err("Approval context changed"));
        }
        payment_clear(state, review).map_err(err)?;
        request(state, review).map_err(err)
    }
    async fn approval_proof(&self, r: &Review) -> Result<()> {
        if let Some(id) = r.checkout_id {
            let proof = self
                .checkout_subscription_prerequisite(&r.scope, id, &r.plan.payment, &r.plan.tier)
                .await
                .map_err(|e| e.message.to_string())?;
            if proof["owner_prerequisite_confirmed"] != true {
                return Err("Exact owner checkout prerequisite is not confirmed".into());
            }
        }
        Ok(())
    }
    async fn approval_status(&self, r: &Review) -> Result<Value> {
        let ctx = self.pipeline();
        scoped(&ctx.settings, &r.scope)?;
        let id = operation(r.id);
        let (row, execution, pending, attempts) = {
            let store = ctx
                .indexer
                .lock()
                .map_err(|_| "Approval ledger unavailable")?;
            (
                store
                    .get_operation(&id)
                    .map_err(|_| "Approval operation unavailable")?,
                store
                    .get_execution(&id)
                    .map_err(|_| "Approval execution unavailable")?,
                store
                    .get_pending(&id)
                    .map_err(|_| "Approval policy review unavailable")?,
                // Unreadable history: not proven (fail closed).
                store.attempts_in_insertion_order(&id).ok(),
            )
        };
        if row.as_ref().is_some_and(|o| o.machine != r.scope.safe)
            || execution
                .as_ref()
                .is_some_and(|o| o.machine != r.scope.safe)
            || pending.as_ref().is_some_and(|o| o.machine != r.scope.safe)
        {
            return Err("Approval operation payer mismatch".into());
        }
        let hashes: Vec<_> = [
            row.as_ref().and_then(|o| o.tx_hash.as_deref()),
            execution.as_ref().and_then(|o| o.tx_hash.as_deref()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if hashes.windows(2).any(|w| w[0] != w[1]) {
            return Err("Approval transaction identities conflict".into());
        }
        let no_dispatch = proven_no_dispatch(
            row.as_ref(),
            execution.as_ref(),
            pending.as_ref(),
            attempts.as_deref(),
        );
        let mut state = if pending.is_some() && !no_dispatch {
            "policy_review"
        } else if row.is_some() && no_dispatch {
            "not_dispatched"
        } else if row.is_some() || execution.is_some() {
            "unknown"
        } else if requested(&ctx.settings.state_dir(), r)? {
            "not_dispatched"
        } else {
            "review"
        };
        let mut tx_hash = None;
        let mut exact_receipt = false;
        let mut allowance_raw = None;
        if let Some(hash) = hashes.first() {
            let hash: B256 = hash
                .parse()
                .map_err(|_| "Approval transaction hash invalid")?;
            tx_hash = Some(hash);
            let provider = ctx
                .providers
                .get(&r.plan.payment.payer.chain)
                .map_err(|_| "Approval RPC unavailable")?;
            if provider
                .get_chain_id()
                .await
                .map_err(|_| "Approval chain unavailable")?
                != r.scope.expected_chain_id
            {
                return Err("Approval receipt chain mismatch".into());
            }
            if let Some(receipt) = provider
                .get_transaction_receipt(hash)
                .await
                .map_err(|_| "Approval receipt unavailable")?
            {
                let tx = provider
                    .get_transaction_by_hash(hash)
                    .await
                    .map_err(|_| "Approval transaction unavailable")?
                    .ok_or("Approval transaction unavailable")?;
                let block = receipt.block_number.ok_or("Approval receipt not mined")?;
                let canonical = provider
                    .get_block_by_number(block.into())
                    .await
                    .map_err(|_| "Approval canonical block unavailable")?
                    .ok_or("Approval canonical block unavailable")?;
                let c = r
                    .plan
                    .continuation
                    .as_ref()
                    .ok_or("Approval continuation missing")?;
                if receipt.transaction_hash != hash
                    || receipt.block_hash != Some(canonical.header.hash)
                    || tx.tx_hash() != hash
                    || tx.from() != r.plan.operator.ok_or("Approval operator missing")?
                    || tx.to() != Some(r.scope.module)
                    || !tx.value().is_zero()
                    || keccak256(tx.input()) != c.calldata_hash
                    || tx.chain_id() != Some(r.scope.expected_chain_id)
                    || tx.block_hash != receipt.block_hash
                    || tx.block_number != receipt.block_number
                {
                    return Err(
                        "Approval receipt/calldata does not match the exact reviewed transaction"
                            .into(),
                    );
                }
                exact_receipt = true;
                if receipt.status() {
                    let token = ApprovalAllowance::new(r.plan.allowance.token, provider);
                    let at = token
                        .allowance(r.scope.expected_safe, r.plan.allowance.spender)
                        .block(block.into())
                        .call()
                        .await
                        .map_err(|_| "Approval receipt-block allowance unavailable")?;
                    let current = token
                        .allowance(r.scope.expected_safe, r.plan.allowance.spender)
                        .call()
                        .await
                        .map_err(|_| "Current approval allowance unavailable")?;
                    allowance_raw = Some(current.to_string());
                    state = if at.to_string() != r.plan.allowance.expected_raw {
                        "postcondition_failed"
                    } else if current.to_string() != r.plan.allowance.expected_raw {
                        "allowance_changed"
                    } else {
                        "approval_confirmed"
                    };
                } else {
                    state = "reverted"
                }
            } else {
                state = "unknown"
            }
        }
        let latest = self.pipeline();
        scoped(&latest.settings, &r.scope)?;
        if latest.settings.state_dir() != ctx.settings.state_dir()
            || serde_json::to_value(&latest.settings.rpc_urls).ok()
                != serde_json::to_value(&ctx.settings.rpc_urls).ok()
        {
            return Err("Approval context changed during recovery".into());
        }
        let can_resume = state == "not_dispatched"
            && r.plan.expires_at > chrono::Utc::now().timestamp()
            && payment_clear(&latest.settings.state_dir(), r).is_ok()
            && latest.operator == r.plan.operator
            && latest
                .libraries
                .get(&r.scope.safe)
                .is_some_and(|l| Some(l.root()) == r.plan.required_root);
        Ok(
            json!({"review_id":r.id,"operation_id":id,"status":state,"tx_hash":tx_hash,"exact_receipt":exact_receipt,"allowance_raw":allowance_raw,"can_resume":can_resume,"collection_performed":false,"pending_policy":pending.map(|p|json!({"id":p.id,"status":p.status}))}),
        )
    }
}

/// The time left on the price quote this approval rests on, so the agent can
/// present a fresh one before it runs out. `None` when no such quote is stored.
fn quote_window(state: &Path, r: &Review) -> Option<Value> {
    consent::window(state, &r.plan.payment, chrono::Utc::now().timestamp())
        .map(|(expires_at, valid_for_s)| json!({"expires_at":expires_at,"valid_for_s":valid_for_s}))
}

#[tool_router(router=subscription_checkout_tool_router,vis="pub(crate)")]
impl Service {
    #[tool(
        description = "LOCAL REVIEW WRITE ONLY. Prepare an immutable exact one-period subscription module approval from confirmed quote and active signed package/root. Optional checkout ID must prove exact completed owner prerequisites. Never confirms consent, dispatches an approval or collects payment. The answer's quote_window.valid_for_s is the time left on the price quote; present a fresh quote before it runs out. Name the payer Safe with safe and pass tier for the requested subscription; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn prepare_subscription_approval(
        &self,
        Parameters(args): Parameters<PrepareArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        scoped(&ctx.settings, &args.scope).map_err(err)?;
        self.subscription_rereview_guard(&args.scope, &args.payment)
            .await?;
        let plan = match producer::prepare(self, &args.payment, &args.tier).await {
            Ok(plan) => plan,
            Err(e) => return prepare_refusal(e),
        };
        if args.scope.safe != plan.payment.payer.safe
            || args.scope.expected_safe != plan.payment.payer.safe_address
            || args.scope.module != plan.payment.payer.module_address
            || args.scope.expected_chain_id != plan.payment.payer.chain_id
        {
            return Err(err("Approval scope and quote payer differ"));
        }
        let proof = if let Some(id) = args.checkout_id {
            Some(
                self.checkout_subscription_prerequisite(&args.scope, id, &args.payment, &args.tier)
                    .await?,
            )
        } else {
            None
        };
        if proof
            .as_ref()
            .is_some_and(|p| p["owner_prerequisite_confirmed"] != true)
        {
            return Err(err("Exact owner prerequisite is not confirmed"));
        }
        if plan.status != producer::Status::Ready {
            return output(json!({"plan":plan,"review":null,"collection_performed":false}));
        }
        let mut r = Review {
            id: B256::ZERO,
            scope: args.scope,
            checkout_id: args.checkout_id,
            owner_proof: proof,
            plan,
        };
        r.id = identity(&r).map_err(err)?;
        let latest = self.pipeline();
        scoped(&latest.settings, &r.scope).map_err(err)?;
        if latest.settings.state_dir() != ctx.settings.state_dir() {
            return Err(err("Approval storage context changed"));
        }
        let r = save(&latest.settings.state_dir(), r).map_err(err)?;
        let quote_window = quote_window(&latest.settings.state_dir(), &r);
        output(prepared_answer(&r, quote_window))
    }
    #[tool(
        description = "READ ONLY. Recover the original subscription approval and exact original operation, receipt and current allowance. Works after review expiry; never resimulates, broadcasts or recollects. quote_window.valid_for_s shows the time left on the price quote. Name the Safe with safe and pass the original review_id; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn get_subscription_approval(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        scoped(&ctx.settings, &args.scope).map_err(err)?;
        let r = load(&ctx.settings.state_dir(), args.review_id).map_err(err)?;
        if r.scope != args.scope {
            return Err(err("Approval review scope mismatch"));
        }
        let status = self.approval_status(&r).await.map_err(err)?;
        let quote_window = quote_window(&ctx.settings.state_dir(), &r);
        output(json!({"review":r,"execution":status,"quote_window":quote_window}))
    }
    #[tool(
        description = "EXPLICIT APPROVAL EXECUTION ONLY. Simulate and execute the exact persisted subscription module-approval review through the existing signed pipeline. No raw call input. Retries recover the original operation; uncertain sends are never repeated. Never collects subscription payment. Name the Safe with safe and pass the original review_id; expected_safe, expected_chain_id and expected_module are optional checks."
    )]
    pub(crate) async fn execute_subscription_approval(
        &self,
        Parameters(args): Parameters<ReviewArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        scoped(&ctx.settings, &args.scope).map_err(err)?;
        let r = load(&ctx.settings.state_dir(), args.review_id).map_err(err)?;
        if r.scope != args.scope {
            return Err(err("Approval review scope mismatch"));
        }
        // Existing operations/requests are observed before expiry or new quote
        // checks, and are NEVER retried by issuing a new operation identity.
        let status = self.approval_status(&r).await.map_err(err)?;
        if status["status"] != "review" && status["status"] != "not_dispatched" {
            return output(json!({"review":r,"execution":status,"recovery_only":true}));
        }
        // The price quote is checked before the slow fork simulation, by the rule
        // the send itself uses, so a lapsed quote fails quickly with the plain reason.
        consent::authorize(
            &ctx.settings.state_dir(),
            &r.plan.payment,
            &r.plan.tier,
            chrono::Utc::now().timestamp(),
        )
        .map_err(err)?;
        self.approval_proof(&r).await.map_err(err)?;
        producer::revalidate(self, &r.plan).await.map_err(err)?;
        // Then against the catalog's current terms, before the slow simulation (the
        // send re-checks in `writes::execute`).
        crate::onboard::subscription_terms::still_current(
            &ctx.settings,
            &r.plan.payment,
            chrono::Utc::now().timestamp(),
        )
        .await
        .map_err(err)?;
        self.ensure_feeds_fresh(&r.scope.safe).await;
        self.ensure_nav_fresh(&r.scope.safe).await;
        let ctx = self.pipeline();
        scoped(&ctx.settings, &r.scope).map_err(err)?;
        let call = &r
            .plan
            .continuation
            .as_ref()
            .ok_or_else(|| err("No approval continuation"))?
            .call;
        let stall = crate::writes::timings::StallMarker::new();
        let sim = pipeline::simulate_with_policy(
            &ctx,
            &r.scope.safe,
            call,
            None,
            r.plan.operator.ok_or_else(|| err("Operator unavailable"))?,
            ExecTarget::Mainnet,
            &stall,
        )
        .await
        .map_err(err)?;
        if !sim.success {
            return Err(approval_simulation_failed(sim.error.as_ref()));
        }
        self.approval_proof(&r).await.map_err(err)?;
        producer::revalidate(self, &r.plan).await.map_err(err)?;
        let fresh = self.pipeline();
        scoped(&fresh.settings, &r.scope).map_err(err)?;
        if fresh.settings.state_dir() != ctx.settings.state_dir() {
            return Err(err("Approval context changed"));
        }
        {
            let guard = consent::lock(&fresh.settings.state_dir())?;
            self.request_subscription_approval_locked(&r, &fresh.settings.state_dir(), &guard)
                .await?;
        }
        // Existing executor acquires its own non-reentrant subscription lock;
        // do not hold the outer request lock across this call.
        let result = pipeline::execute_with_policy(
            &fresh,
            &r.scope.safe,
            call,
            ExecuteArgsCore {
                sim_receipt: sim.sim_receipt.id,
                idempotency_key: operation(r.id),
                initiator: "human".into(),
                target: ExecTarget::Mainnet,
            },
            &stall,
        )
        .await;
        let observed = self.approval_status(&r).await.map_err(err)?;
        let (outcome, error) = match result {
            Ok(v) => (Some(v), None),
            Err(e) => (None, Some(e)),
        };
        // A lock held by a collection is named by its code.
        let error_code = error
            .as_ref()
            .filter(|e| matches!(e, crate::Error::SubscriptionBusy))
            .map(|_| "subscription_busy");
        let error = error.map(|e| crate::redact::url(&e.to_string()));
        output(
            json!({"review":r,"execution":observed,"pipeline":outcome,"pipeline_error":error,"pipeline_error_code":error_code,"collection_performed":false}),
        )
    }
}

#[cfg(test)]
#[path = "subscription_package_update_tests.rs"]
mod package_update_tests;
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloy::primitives::{Bytes, FixedBytes, U128, U256};
    use std::{collections::BTreeMap, sync::Arc};
    /// A failed approval simulation carries its decoded cause as typed data.
    #[test]
    fn a_failed_approval_simulation_names_its_cause() {
        let mut revert =
            alloy::primitives::keccak256("PriceFeedStale(address,uint256)")[..4].to_vec();
        revert.extend([0u8; 64]);
        let decoded = crate::writes::decode_revert(&revert);
        assert_eq!(decoded.code, "price_feed_stale");
        let e = approval_simulation_failed(Some(&decoded));
        assert_eq!(
            e.data,
            Some(json!({"code":"approval_simulation_failed","cause":"price_feed_stale"}))
        );
        assert!(e.message.contains("nothing was dispatched"));
        let unknown = approval_simulation_failed(None);
        assert_eq!(
            unknown.data,
            Some(json!({"code":"approval_simulation_failed","cause":null}))
        );
    }
    fn temp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap()
    }
    async fn fixture(dir: &Path) -> (Service, Review, BuiltCall) {
        let service = crate::tools::tests::offline_service(dir).await;
        let mut ctx = service.pipeline();
        ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
        ctx.operator = Some(Address::repeat_byte(5));
        let cfg = &ctx.settings.machines["demo"];
        let payer = consent::Payer {
            safe: "demo".into(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: cfg.safe,
            module_address: cfg.module,
        };
        let index = json!({"curator":{"id":"dialectic"},"tiers":[{"id":"free","rank":0},{"id":"basic","rank":1,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(3),"amount":"1","period_s":60,"grace_s":0}]},{"id":"pro","rank":2,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(4),"amount":"2","period_s":60,"grace_s":0}]}]});
        let now = chrono::Utc::now().timestamp();
        let quote = consent::from_verified_catalog(
            payer,
            "https://issuer.example".into(),
            &index,
            "basic",
            now,
        )
        .unwrap();
        let quote = {
            let _g = consent::lock(dir).unwrap();
            let q = consent::stage_locked(dir, quote, now).unwrap().quote;
            consent::confirm_locked(dir, &q.reference(), &q, now).unwrap();
            q
        };
        let mut command = [0u8; 32];
        command[..4].copy_from_slice(&keccak256("approve(address,uint256)")[..4]);
        command[4..12].copy_from_slice(&[1, 0, 1, 255, 0, 0, 0, 255]);
        command[12..].copy_from_slice(crate::onboard::subscribe::USDC.as_slice());
        let mut receiver = [0u8; 32];
        receiver[12..].fill(3);
        let management = transpiler::types::MakinaInstruction {
            position_id: U256::from(1001),
            description: None,
            tags: vec![],
            is_debt: false,
            group_id: U256::ZERO,
            instruction_type: transpiler::types::InstructionType::Management,
            affected_tokens: vec![],
            position_tokens: vec![],
            commands: vec![FixedBytes::from(command)],
            state: vec![
                Bytes::copy_from_slice(&receiver),
                Bytes::copy_from_slice(&U256::from(1_000_000).to_be_bytes::<32>()),
            ],
            bitmap: U128::from(3u128 << 126),
            inputs_slots: vec![],
        };
        let mut acct = management.clone();
        acct.instruction_type = transpiler::types::InstructionType::Accounting;
        let mut read = [0u8; 32];
        read[..4].copy_from_slice(&keccak256("decimals()")[..4]);
        read[4] = 1;
        read[5] = 255;
        read[11] = 255;
        read[12..].copy_from_slice(crate::onboard::subscribe::USDC.as_slice());
        acct.commands = vec![FixedBytes::from(read)];
        acct.state = vec![
            Bytes::copy_from_slice(&[0u8; 32]),
            Bytes::copy_from_slice(&[255u8; 32]),
        ];
        let root = transpiler::types::Rootfile::from(vec![
            transpiler::types::NamedMakinaInstruction {
                protocol_name: "approve".into(),
                instruction_name: "approve_spender".into(),
                token_name: "basic".into(),
                inner: management,
            },
            transpiler::types::NamedMakinaInstruction {
                protocol_name: "approve".into(),
                instruction_name: "account_approval".into(),
                token_name: "basic".into(),
                inner: acct,
            },
        ]);
        let rootpath = dir.join("subscription-root.toml");
        std::fs::write(&rootpath, toml::to_string(&root).unwrap()).unwrap();
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(rootpath))
            .await
            .unwrap();
        let call = crate::writes::CallSpec::ManagePosition {
            mgmt_action: "approve.approve_spender.basic".into(),
            mgmt_params: Default::default(),
            acct_action: Some("approve.account_approval.basic".into()),
            acct_params: Default::default(),
        };
        let built = build_call(cfg, &lib, &call).unwrap();
        let mut manifest =
            crate::packages::test_support::demo_manifest(crate::onboard::corridor::BASIC_OPS, None);
        manifest["chains"]["8453"]["positions"] =
            json!([{"instructionKey":"approve","positionId":"1001","vars":{}}]);
        crate::packages::test_support::sign_manifest(
            &mut manifest,
            crate::packages::test_support::VECTORS_KEY,
        );
        let verified = crate::packages::verify_manifest(&manifest).unwrap();
        let package = crate::packages::registry::InstalledPackage {
            package_id: verified.package_id.clone(),
            version: verified.version.clone(),
            installed_at_unix: now,
            api_key: None,
            manifest: verified.clone(),
            content_hash: crate::packages::raw_manifest_content_hash(&manifest),
            signed_manifest: None,
        };
        crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
            .install("demo", package.clone())
            .unwrap();
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 8453,
            module: cfg.module,
        };
        let mut plan = producer::Plan {
            schema_version: 1,
            library_present: true,
            payment: quote.reference(),
            tier: "basic".into(),
            confirmed_quote: quote.clone(),
            package: producer::PackageSnapshot {
                package_id: package.package_id,
                version: package.version,
                content_hash: package.content_hash.unwrap(),
                curator: verified.curator.id,
                signer: verified.curator.pubkey,
            },
            status: producer::Status::Ready,
            renewal_period: None,
            observed_block: 1,
            module_code_hash: keccak256([1u8]),
            module_enabled: true,
            operator: ctx.operator,
            operator_enabled: true,
            installed_root: lib.root(),
            required_root: Some(lib.root()),
            allowance: producer::Allowance {
                token: crate::onboard::subscribe::USDC,
                owner: cfg.safe,
                spender: Address::repeat_byte(3),
                current_raw: "0".into(),
                expected_raw: "1000000".into(),
            },
            continuation: Some(producer::Continuation {
                call,
                management_leaf: lib.get("approve.approve_spender.basic").unwrap().leaf_hash,
                accounting_leaf: lib.get("approve.account_approval.basic").unwrap().leaf_hash,
                calldata_hash: keccak256(&built.data),
            }),
            expires_at: quote.expires_at,
            digest: String::new(),
        };
        seal_plan(&mut plan);
        let mut r = Review {
            id: B256::ZERO,
            scope,
            checkout_id: None,
            owner_proof: None,
            plan,
        };
        r.id = identity(&r).unwrap();
        ctx.libraries = Arc::new(BTreeMap::from([("demo".into(), lib)]));
        let mut provenance = crate::packages::provenance::MachineProvenance::default();
        provenance.governors.insert(
            "1001".into(),
            vec![crate::packages::provenance::PackageRef {
                package_id: crate::onboard::corridor::BASIC_OPS.into(),
                has_feed: false,
                directions: Default::default(),
                egress: vec![],
            }],
        );
        ctx.provenance
            .write()
            .unwrap()
            .insert("demo".into(), provenance);
        *service.pipeline_handle().write().unwrap() = ctx;
        (service, r, built)
    }
    /// Seal a fixture the way production seals one, with the producer's digest.
    /// #69: the refusal hint names `prepare_subscription_approval` and `review.id` for the review
    /// id; the answer carries it there, and that value is what get/execute take as `review_id`.
    #[tokio::test]
    async fn the_prepared_answer_carries_the_review_id_where_the_hint_says() {
        let dir = temp();
        let (_service, r, _) = fixture(dir.path()).await;
        let answer = prepared_answer(&r, None);
        let hint = crate::tools::inputs::gaps(
            &serde_json::to_value(schemars::schema_for!(ReviewArgs)).unwrap(),
            &json!({"scope": r.scope, "checkout_id": r.id}),
        )
        .wanted_from;
        assert_eq!(hint.len(), 1);
        assert_eq!(hint[0].tool, "prepare_subscription_approval");
        let path = format!("/{}", hint[0].path.replace('.', "/"));
        let id = answer
            .pointer(&path)
            .cloned()
            .expect("the answer carries the path");
        let taken: ReviewArgs =
            serde_json::from_value(json!({"scope": r.scope, "review_id": id})).unwrap();
        assert_eq!(taken.review_id, r.id);
        assert_ne!(
            answer["operation_id"], answer["review"]["id"],
            "a different id"
        );
    }
    fn seal_plan(p: &mut producer::Plan) {
        p.digest.clear();
        p.digest = producer::digest(p).unwrap();
    }
    fn response(r: CallToolResult) -> Value {
        r.content
            .iter()
            .filter_map(|c| c.as_text())
            .find_map(|t| serde_json::from_str(&t.text).ok())
            .unwrap()
    }
    fn args(r: &Review) -> Parameters<ReviewArgs> {
        Parameters(ReviewArgs {
            scope: r.scope.clone(),
            review_id: r.id,
        })
    }
    fn gate(service: &Service, r: &Review, built: &BuiltCall) -> Result<()> {
        let ctx = service.pipeline();
        validate_dispatch(
            &ctx.settings,
            "demo",
            &ctx.settings.machines["demo"],
            ctx.operator.unwrap(),
            &ctx.libraries["demo"],
            built,
            &operation(r.id),
        )
    }
    pub(crate) async fn requested_fixture(dir: &Path) -> (Service, String, BuiltCall) {
        let (service, r, b) = fixture(dir).await;
        save(dir, r.clone()).unwrap();
        request(dir, &r).unwrap();
        (service, operation(r.id), b)
    }
    #[derive(Clone)]
    struct Rpc {
        inner: Arc<std::sync::Mutex<RpcState>>,
    }
    struct RpcState {
        chain: u64,
        root: B256,
        code: String,
        current: u64,
        at: u64,
        receipt: Value,
        tx: Value,
        block: Value,
        methods: Vec<String>,
    }
    async fn rpc(
        axum::extract::State(state): axum::extract::State<Rpc>,
        axum::Json(v): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let mut s = state.inner.lock().unwrap();
        let method = v["method"].as_str().unwrap();
        s.methods.push(method.into());
        let result = match method {
            "eth_chainId" => json!(format!("0x{:x}", s.chain)),
            "eth_blockNumber" => json!("0x10"),
            "eth_getCode" => json!(s.code),
            "eth_getTransactionReceipt" => s.receipt.clone(),
            "eth_getTransactionByHash" => s.tx.clone(),
            "eth_getBlockByNumber" => s.block.clone(),
            "eth_call" => {
                let raw = v["params"][0]["input"]
                    .as_str()
                    .or_else(|| v["params"][0]["data"].as_str())
                    .unwrap();
                let bytes: Bytes = raw.parse().unwrap();
                if bytes[..4] == keccak256("allowedInstrRoot()")[..4] {
                    json!(s.root)
                } else if bytes[..4] == keccak256("allowance(address,address)")[..4] {
                    let n = if v["params"][1] == "latest" {
                        s.current
                    } else {
                        s.at
                    };
                    json!(format!("0x{n:064x}"))
                } else {
                    assert!(
                        ["isOperator(address)", "isModuleEnabled(address)"]
                            .iter()
                            .any(|sig| bytes[..4] == keccak256(sig)[..4])
                    );
                    json!(format!("0x{:064x}", 1))
                }
            }
            _ => panic!("unexpected/non-read RPC: {method}"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":v["id"],"result":result}))
    }
    async fn loopback(
        dir: &Path,
    ) -> (
        Service,
        Review,
        BuiltCall,
        Rpc,
        tokio::task::JoinHandle<()>,
        B256,
    ) {
        use alloy::{
            consensus::transaction::Recovered,
            eips::Encodable2718,
            network::{EthereumWallet, TransactionBuilder},
            rpc::types::{Transaction as RpcTransaction, TransactionRequest},
        };
        let (service, mut r, built) = fixture(dir).await;
        let signer = alloy::signers::local::PrivateKeySigner::random();
        let operator = signer.address();
        let wallet = EthereumWallet::from(signer);
        r.plan.operator = Some(operator);
        seal_plan(&mut r.plan);
        r.id = identity(&r).unwrap();
        let envelope = TransactionRequest::default()
            .with_from(operator)
            .with_to(r.scope.module)
            .with_value(U256::ZERO)
            .with_input(built.data.clone())
            .with_chain_id(8453)
            .with_nonce(7)
            .with_gas_limit(100_000)
            .with_gas_price(2_000_000_000)
            .build(&wallet)
            .await
            .unwrap();
        let txhash = keccak256(envelope.encoded_2718());
        let blockhash = B256::repeat_byte(5);
        let tx = RpcTransaction {
            inner: Recovered::new_unchecked(envelope, operator),
            block_hash: Some(blockhash),
            block_number: Some(16),
            transaction_index: Some(0),
            effective_gas_price: Some(2_000_000_000),
        };
        let receipt = json!({"transactionHash":txhash,"transactionIndex":"0x0","blockHash":blockhash,"blockNumber":"0x10","from":operator,"to":r.scope.module,"cumulativeGasUsed":"0x5208","gasUsed":"0x5208","contractAddress":null,"logs":[],"logsBloom":format!("0x{}","00".repeat(256)),"status":"0x1","effectiveGasPrice":"0x77359400","type":"0x0"});
        let mut block = alloy::rpc::types::Block::<RpcTransaction>::default();
        block.header.hash = blockhash;
        block.header.inner.number = 16;
        let state = Rpc {
            inner: Arc::new(std::sync::Mutex::new(RpcState {
                chain: 8453,
                root: r.plan.installed_root,
                code: "0x01".into(),
                current: 0,
                at: 0,
                receipt,
                tx: serde_json::to_value(tx).unwrap(),
                block: serde_json::to_value(block).unwrap(),
                methods: vec![],
            })),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut ctx = service.pipeline();
        ctx.operator = Some(operator);
        ctx.wallet = Some(wallet);
        ctx.settings
            .rpc_urls
            .insert("base".into(), crate::settings::Endpoints::One(url));
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        *service.pipeline_handle().write().unwrap() = ctx;
        (service, r, built, state, server, txhash)
    }
    #[tokio::test]
    async fn actual_presend_guard_reads_exact_root_chain_module_and_allowance_under_lock() {
        let t = temp();
        let (s, r, b, rpc, server, _) = loopback(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        let ctx = s.pipeline();
        let provider = ctx.providers.get("base").unwrap();
        let _lock = consent::lock(t.path()).unwrap();
        validate_before_send(
            &ctx.settings,
            "demo",
            ctx.cfg("demo").unwrap(),
            ctx.operator.unwrap(),
            &ctx.libraries["demo"],
            &b,
            &operation(r.id),
            provider,
        )
        .await
        .unwrap();
        for wrong in ["chain", "root", "allowance", "code"] {
            {
                let mut p = rpc.inner.lock().unwrap();
                p.chain = 8453;
                p.root = r.plan.installed_root;
                p.at = 0;
                p.code = "0x01".into();
                match wrong {
                    "chain" => p.chain = 1,
                    "root" => p.root = B256::ZERO,
                    "allowance" => p.at = 1,
                    _ => p.code = "0x02".into(),
                }
            }
            assert!(
                validate_before_send(
                    &ctx.settings,
                    "demo",
                    ctx.cfg("demo").unwrap(),
                    ctx.operator.unwrap(),
                    &ctx.libraries["demo"],
                    &b,
                    &operation(r.id),
                    provider
                )
                .await
                .is_err(),
                "accepted {wrong}"
            );
        }
        assert!(rpc.inner.lock().unwrap().methods.iter().all(|m| {
            ["eth_chainId", "eth_blockNumber", "eth_getCode", "eth_call"].contains(&m.as_str())
        }));
        server.abort();
    }
    #[tokio::test]
    async fn actual_service_late_receipt_is_exact_and_never_resends_or_collects_after_expiry() {
        let t = temp();
        let (s, mut r, _, rpc, server, txhash) = loopback(t.path()).await;
        r.plan.confirmed_quote.expires_at = 1;
        r.plan.expires_at = 1;
        seal_plan(&mut r.plan);
        r.id = identity(&r).unwrap();
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        s.pipeline()
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: operation(r.id),
                machine: "demo".into(),
                kind: "execute".into(),
                status: "send_unconfirmed".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some(txhash.to_string()),
                detail_json: "{}".into(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let receipt = rpc.inner.lock().unwrap().receipt.clone();
        rpc.inner.lock().unwrap().receipt = Value::Null;
        let pending = response(s.execute_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(pending["recovery_only"], true);
        assert_eq!(pending["execution"]["status"], "unknown");
        assert_eq!(pending["execution"]["can_resume"], false);
        {
            let mut p = rpc.inner.lock().unwrap();
            p.receipt = receipt;
            p.at = 1_000_000;
            p.current = 1_000_000;
        }
        let shown = response(s.execute_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["execution"]["status"], "approval_confirmed");
        assert_eq!(shown["execution"]["exact_receipt"], true);
        assert_eq!(shown["execution"]["operation_id"], operation(r.id));
        let original_tx = rpc.inner.lock().unwrap().tx.clone();
        for field in [
            "from",
            "to",
            "input",
            "value",
            "hash",
            "blockHash",
            "chainId",
        ] {
            {
                let mut p = rpc.inner.lock().unwrap();
                p.tx = original_tx.clone();
                p.tx[field] = match field {
                    "from" | "to" => json!(Address::repeat_byte(9)),
                    "input" => json!("0x1234"),
                    "value" => json!("0x1"),
                    "chainId" => json!("0x1"),
                    _ => json!(B256::repeat_byte(9)),
                };
            }
            assert!(
                s.get_subscription_approval(args(&r)).await.is_err(),
                "accepted wrong {field}"
            );
        }
        {
            let mut p = rpc.inner.lock().unwrap();
            p.tx = original_tx;
            p.current = 1;
        }
        assert_eq!(
            response(s.get_subscription_approval(args(&r)).await.unwrap())["execution"]["status"],
            "allowance_changed"
        );
        {
            let mut p = rpc.inner.lock().unwrap();
            p.at = 1;
            p.current = 1_000_000;
        }
        assert_eq!(
            response(s.get_subscription_approval(args(&r)).await.unwrap())["execution"]["status"],
            "postcondition_failed"
        );
        assert!(!t.path().join("subscription-progress").exists());
        assert!(rpc.inner.lock().unwrap().methods.iter().all(|m| {
            [
                "eth_chainId",
                "eth_getTransactionReceipt",
                "eth_getTransactionByHash",
                "eth_getBlockByNumber",
                "eth_call",
            ]
            .contains(&m.as_str())
        }));
        server.abort();
    }
    #[tokio::test]
    async fn rereview_guard_preserves_original_dispatch_across_quotes_and_collection_without_approval()
     {
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        let mut newer = r.plan.payment.clone();
        newer.quote_digest = "a".repeat(64);
        s.subscription_rereview_guard(&r.scope, &newer)
            .await
            .unwrap();
        request(t.path(), &r).unwrap();
        let blocked = s
            .subscription_rereview_guard(&r.scope, &newer)
            .await
            .unwrap_err()
            .message;
        // Assert the durable parts (which approval, and what to do about it), not a
        // phrase, so a rewording cannot make the guard vacuous.
        assert!(blocked.contains(&operation(r.id)), "{blocked}");
        assert!(blocked.contains("resolve_operation"), "{blocked}");
        let ctx = s.pipeline();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: operation(r.id),
                machine: "demo".into(),
                kind: "execute".into(),
                status: "never_broadcast".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        s.subscription_rereview_guard(&r.scope, &newer)
            .await
            .unwrap();
        let q = &r.plan.confirmed_quote;
        paid_progress::save(
            t.path(),
            &paid_progress::Progress {
                safe: r.scope.expected_safe,
                curator: q.curator.clone(),
                endpoint: q.endpoint.clone(),
                tier: "basic".into(),
                confirmation_unix: 0,
                started_unix: 0,
                state: "unknown".into(),
                tx_hash: None,
                indexed_as_of: None,
                entitled_until: None,
                observed_unix: 0,
                paid_at: None,
                renewal_period: None,
            },
        )
        .unwrap();
        assert_eq!(
            s.subscription_rereview_guard(&r.scope, &newer)
                .await
                .unwrap_err()
                .data
                .expect("typed")["code"],
            paid_progress::EARLIER_PAYMENT_UNCONFIRMED
        );
    }
    #[tokio::test]
    async fn distinct_reviews_serialize_request_only_and_unknown_approval_before_dispatch() {
        let t = temp();
        let (s, first, _) = fixture(t.path()).await;
        let mut second = first.clone();
        second.checkout_id = Some(B256::repeat_byte(17));
        second.owner_proof = Some(json!({"owner_prerequisite_confirmed":true}));
        second.id = identity(&second).unwrap();
        assert_ne!(first.id, second.id);
        assert_ne!(operation(first.id), operation(second.id));
        assert_eq!(first.plan.payment, second.plan.payment);
        save(t.path(), first.clone()).unwrap();
        save(t.path(), second.clone()).unwrap();
        // Both reviews can be prepared before either explicitly requests dispatch.
        // Exercise the exact production request critical section.
        let guard = consent::lock(t.path()).unwrap();
        s.request_subscription_approval_locked(&first, t.path(), &guard)
            .await
            .unwrap();
        assert!(consent::lock(t.path()).is_err());
        drop(guard);
        assert!(requested(t.path(), &first).unwrap());
        assert!(!requested(t.path(), &second).unwrap());
        let guard = consent::lock(t.path()).unwrap();
        let blocked = s
            .request_subscription_approval_locked(&second, t.path(), &guard)
            .await
            .unwrap_err()
            .message;
        assert!(blocked.contains(&operation(first.id)), "{blocked}");
        assert!(blocked.contains("resolve_operation"), "{blocked}");
        // Exact original-operation resume remains possible; quote equality
        // alone did not exempt the second distinct immutable review above.
        s.request_subscription_approval_locked(&first, t.path(), &guard)
            .await
            .unwrap();
        drop(guard);
        let ctx = s.pipeline();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: operation(first.id),
                machine: first.scope.safe.clone(),
                kind: "execute".into(),
                status: "never_broadcast".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let guard = consent::lock(t.path()).unwrap();
        // A resumable pre-send row is not permission for another review to
        // race the original resume. Rereview may supersede it separately.
        assert!(
            s.request_subscription_approval_locked(&second, t.path(), &guard)
                .await
                .is_err()
        );
        s.request_subscription_approval_locked(&first, t.path(), &guard)
            .await
            .unwrap();
        let mut unknown = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&operation(first.id))
            .unwrap()
            .unwrap();
        unknown.status = "send_unconfirmed".into();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&unknown)
            .unwrap();
        assert!(
            s.request_subscription_approval_locked(&second, t.path(), &guard)
                .await
                .is_err()
        );
        assert!(!requested(t.path(), &second).unwrap());
        drop(guard);
        let recovered = response(s.execute_subscription_approval(args(&first)).await.unwrap());
        assert_eq!(recovered["execution"]["status"], "unknown");
        assert_eq!(recovered["recovery_only"], true);
        assert_eq!(recovered["execution"]["operation_id"], operation(first.id));
    }
    #[tokio::test]
    async fn immutable_review_stable_block_durable_request_and_no_implicit_dispatch() {
        let t = temp();
        let (s, r, b) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        assert!(gate(&s, &r, &b).is_err());
        assert!(!requested(t.path(), &r).unwrap());
        let mut later = r.clone();
        later.plan.observed_block = 99;
        assert_eq!(save(t.path(), later).unwrap().plan.observed_block, 1);
        request(t.path(), &r).unwrap();
        assert!(gate(&s, &r, &b).is_ok());
        assert!(requested(t.path(), &load(t.path(), r.id).unwrap()).unwrap());
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["execution"]["status"], "not_dispatched");
        assert_eq!(shown["execution"]["operation_id"], operation(r.id));
        assert!(!t.path().join("subscription-progress").exists());
    }
    #[tokio::test]
    async fn calldata_scope_root_operator_package_and_expiry_guards_are_exact() {
        let t = temp();
        let (s, r, b) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        let mut wrong = b.clone();
        wrong.data = Bytes::from_static(&[1, 2, 3, 4]);
        assert!(gate(&s, &r, &wrong).is_err());
        wrong = b.clone();
        wrong.value = U256::from(1);
        assert!(gate(&s, &r, &wrong).is_err());
        let mut ctx = s.pipeline();
        ctx.operator = Some(Address::repeat_byte(6));
        assert!(
            validate_dispatch(
                &ctx.settings,
                "demo",
                &ctx.settings.machines["demo"],
                ctx.operator.unwrap(),
                &ctx.libraries["demo"],
                &b,
                &operation(r.id)
            )
            .is_err()
        );
        ctx.settings.machines.get_mut("demo").unwrap().safe = Address::repeat_byte(8);
        assert!(
            validate_dispatch(
                &ctx.settings,
                "demo",
                &ctx.settings.machines["demo"],
                r.plan.operator.unwrap(),
                &ctx.libraries["demo"],
                &b,
                &operation(r.id)
            )
            .is_err()
        );
        let mut altered = r.clone();
        altered.plan.digest = "0".repeat(64);
        assert!(valid(&altered).is_err());
        assert!(operation_review("subscription-approval:../../bad").is_err());
        assert!(
            validate_dispatch(
                &ctx.settings,
                "demo",
                &ctx.settings.machines["demo"],
                r.plan.operator.unwrap(),
                &ctx.libraries["demo"],
                &b,
                "ordinary-transfer"
            )
            .is_ok()
        );
    }
    #[tokio::test]
    async fn renewal_allowance_requires_due_proof_and_fresh_consent_without_unblocking_sends() {
        let t = temp();
        let (_, mut r, _) = fixture(t.path()).await;
        let now = chrono::Utc::now().timestamp();
        let mut p = paid_progress::Progress {
            safe: r.scope.expected_safe,
            curator: r.plan.confirmed_quote.curator.clone(),
            endpoint: r.plan.confirmed_quote.endpoint.clone(),
            tier: r.plan.tier.clone(),
            confirmation_unix: 1,
            started_unix: 1,
            state: "active".into(),
            tx_hash: Some("0xprior".into()),
            indexed_as_of: None,
            entitled_until: Some(now + 600),
            observed_unix: now,
            paid_at: None,
            renewal_period: None,
        };
        paid_progress::save(t.path(), &p).unwrap();
        assert!(payment_clear(t.path(), &r).is_err());
        r.plan.renewal_period = Some(paid_progress::PaymentPeriod {
            last_payment_at: now - 240,
            next_payment_due: now - 120,
            paid_until: now + 600,
        });
        assert!(payment_clear(t.path(), &r).is_ok());
        p.confirmation_unix = consent::load(t.path(), &r.plan.payment.payer)
            .unwrap()
            .unwrap()
            .confirmed_at
            .unwrap();
        paid_progress::save(t.path(), &p).unwrap();
        assert!(payment_clear(t.path(), &r).is_err());
        p.confirmation_unix = 1;
        for state in ["sending", "pending", "unknown", "awaiting_index"] {
            p.state = state.into();
            paid_progress::save(t.path(), &p).unwrap();
            assert!(payment_clear(t.path(), &r).is_err());
        }
    }
    #[tokio::test]
    async fn pending_collection_blocks_approval_under_existing_nonreentrant_lock() {
        let t = temp();
        let (s, r, b) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        let _g = consent::lock(t.path()).unwrap();
        assert!(gate(&s, &r, &b).is_ok());
        let q = &r.plan.confirmed_quote;
        for state in [
            "sending",
            "pending",
            "unknown",
            "awaiting_index",
            "unexpected",
        ] {
            paid_progress::save(
                t.path(),
                &paid_progress::Progress {
                    safe: r.scope.expected_safe,
                    curator: q.curator.clone(),
                    endpoint: q.endpoint.clone(),
                    tier: "pro".into(),
                    confirmation_unix: 0,
                    started_unix: 0,
                    state: state.into(),
                    tx_hash: None,
                    indexed_as_of: None,
                    entitled_until: None,
                    observed_unix: 0,
                    paid_at: None,
                    renewal_period: None,
                },
            )
            .unwrap();
            assert!(gate(&s, &r, &b).is_err());
        }
    }
    /// The time left on the price quote is shown with the approval, and a quote
    /// that is no longer confirmed refuses before any simulation work, in plain
    /// words.
    #[tokio::test]
    async fn the_approval_shows_the_quote_window_and_checks_the_quote_first() {
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        let left = shown["quote_window"]["valid_for_s"].as_i64().unwrap();
        assert!(left > 0 && left <= consent::QUOTE_TTL, "{shown}");
        assert!(shown["quote_window"]["expires_at"].as_i64().is_some());
        std::fs::remove_dir_all(t.path().join("subscription-consent")).unwrap();
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        assert!(shown["quote_window"].is_null(), "{shown}");
        let refused = s.execute_subscription_approval(args(&r)).await.unwrap_err();
        assert!(
            refused.message.contains("not confirmed"),
            "{}",
            refused.message
        );
    }
    /// A price quote that lapsed after it was confirmed refuses the approval at
    /// once, in plain words, before any simulation work.
    #[tokio::test]
    async fn an_expired_quote_refuses_the_approval_before_any_simulation() {
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        consent::backdate(
            t.path(),
            &r.plan.confirmed_quote.payer,
            consent::QUOTE_TTL + 60,
        );
        let refused = s.execute_subscription_approval(args(&r)).await.unwrap_err();
        assert_eq!(refused.message, consent::QUOTE_EXPIRED);
        // Nothing was simulated or recorded under the approval's operation.
        assert!(
            s.pipeline()
                .indexer
                .lock()
                .unwrap()
                .get_operation(&operation(r.id))
                .unwrap()
                .is_none()
        );
    }
    #[tokio::test]
    async fn actual_service_expired_unknown_and_pending_recovery_never_redispatch() {
        let t = temp();
        let (s, mut r, _) = fixture(t.path()).await;
        r.plan.confirmed_quote.expires_at = 1;
        r.plan.expires_at = 1;
        seal_plan(&mut r.plan);
        r.id = identity(&r).unwrap();
        save(t.path(), r.clone()).unwrap();
        assert!(
            s.execute_subscription_approval(args(&r))
                .await
                .unwrap_err()
                .message
                .contains("expired")
        );
        // A request whose plan expired before the mandatory send journal row
        // can be retired under the same subscription lock, not stranded.
        request(t.path(), &r).unwrap();
        let guard = consent::lock(t.path()).unwrap();
        s.subscription_rereview_guard_locked(&r.scope, &r.plan.payment, &guard)
            .await
            .unwrap();
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
        drop(guard);
        s.subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .unwrap();
        let ctx = s.pipeline();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: operation(r.id),
                machine: "demo".into(),
                kind: "execute".into(),
                status: "send_unconfirmed".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let shown = response(s.execute_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["recovery_only"], true);
        assert_eq!(shown["execution"]["status"], "unknown");
        assert_eq!(load(t.path(), r.id).unwrap().plan.expires_at, 1);
        assert!(requested(t.path(), &r).unwrap());
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
        // The status reached when the operator's nonce was consumed by something
        // else is `manual_check_required`, which reconciliation excludes by design;
        // a person's attested finding that nothing went out resolves it.
        let row = |status: &str| crate::indexer::store::OperationRow {
            id: operation(r.id),
            machine: "demo".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: 1,
            updated_unix: 1,
        };
        let record = |status: &str| {
            ctx.indexer
                .lock()
                .unwrap()
                .record_operation(&row(status))
                .unwrap();
        };
        record(crate::reliability::status::MANUAL_CHECK_REQUIRED);
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err(),
            "a row Orbit could not settle by itself still blocks"
        );
        record(crate::reliability::status::NOT_EXECUTED_ATTESTED);
        s.subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .expect("an attested finding that nothing went out resolves the approval");
        // The opposite finding must NOT resolve it: something did execute.
        record(crate::reliability::status::EXECUTED_ATTESTED);
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err(),
            "an attestation that it DID execute is not a reason to quote again"
        );
        record("send_unconfirmed");

        let mut bad = args(&r);
        bad.0.scope.expected_safe = Address::repeat_byte(9);
        assert!(s.get_subscription_approval(bad).await.is_err());
    }
    fn attempt(status: &str) -> crate::indexer::store::AttemptRow {
        crate::indexer::store::AttemptRow {
            ts_unix: 1,
            status: status.into(),
            reason_code: None,
            reason: None,
        }
    }
    fn hashless_row(id: &str, status: &str) -> crate::indexer::store::OperationRow {
        crate::indexer::store::OperationRow {
            id: id.into(),
            machine: "demo".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: 1,
            updated_unix: 1,
        }
    }
    /// `resolve_operation` on a cleared row refuses it as not attestable and names
    /// the real way out, a support bundle.
    #[tokio::test]
    async fn a_cleared_attempt_is_never_attested_and_its_refusal_names_the_way_out() {
        use crate::reliability::status as st;
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut row = hashless_row("sub-cleared", st::POLICY_DENIED);
        row.updated_unix = 1;
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .record_operation(&row)
            .unwrap();
        assert!(
            crate::reliability::settle_one(
                &svc.pipeline().indexer.lock().unwrap(),
                "sub-cleared",
                2
            )
            .unwrap()
        );
        let e = svc
            .resolve_operation(rmcp::handler::server::wrapper::Parameters(
                crate::tools::write_tools::ResolveOperationArgs {
                    operation_id: "sub-cleared".into(),
                    finding: "not_executed".into(),
                    evidence: "nonce unconsumed".into(),
                    attested_by: "owner".into(),
                },
            ))
            .await
            .unwrap_err();
        assert_eq!(e.data.as_ref().unwrap()["code"], "not_attestable", "{e:?}");
        assert!(e.message.contains("orbit-mcp support-bundle"), "{e:?}");
    }

    /// A settled attempt whose earlier refusal was a policy refusal (nothing
    /// signed) still lets a new quote through; one that may have gone out does not
    /// (and is never attested: its refusal names a support bundle).
    #[test]
    fn a_settled_refusal_still_lets_a_new_quote_through() {
        use crate::reliability::status as st;
        let s = crate::indexer::IndexerStore::open(std::path::Path::new(":memory:")).unwrap();
        let now = 1_800_000_000;
        let old = now - crate::reliability::settle::SETTLE_AFTER_S - 60;
        let mut row = hashless_row("sub", st::POLICY_DENIED);
        row.updated_unix = old;
        row.created_unix = old;
        s.record_operation(&row).unwrap();
        s.record_attempt("sub", old, st::POLICY_DENIED, None, None)
            .unwrap();
        assert_eq!(
            crate::reliability::settle::settle_stale(&s, now).unwrap(),
            1
        );
        let settled = s.get_operation("sub").unwrap().unwrap();
        assert_eq!(settled.status, st::SETTLED);
        let attempts = s.attempts_in_insertion_order("sub").unwrap();
        assert!(proven_no_dispatch(
            Some(&settled),
            None,
            None,
            Some(&attempts)
        ));
        // A settled row whose history may have sent proves nothing.
        let uncertain = [attempt(st::SEND_UNCONFIRMED), attempt(st::RPC_UNAVAILABLE)];
        assert!(!proven_no_dispatch(
            Some(&settled),
            None,
            None,
            Some(&uncertain)
        ));
        // A settled row with no history proves nothing either.
        assert!(!proven_no_dispatch(Some(&settled), None, None, Some(&[])));
        // A reverted, executed or expired one settles too, and never counts.
        for before in [st::REVERTED, st::EXECUTED, st::REVIEW_EXPIRED] {
            assert!(
                !proven_no_dispatch(Some(&settled), None, None, Some(&[attempt(before)])),
                "{before}"
            );
        }
        // A settled row with a transaction hash never frees a quote.
        let mut hashed = settled.clone();
        hashed.tx_hash = Some("0x01".into());
        assert!(!proven_no_dispatch(
            Some(&hashed),
            None,
            None,
            Some(&attempts)
        ));
    }
    /// Each status already accepted stays accepted with a clean or empty history,
    /// and the attempt history guards all of them alike: the row is only the latest
    /// state.
    #[test]
    fn every_accepted_status_still_needs_a_history_that_proves_nothing_went_out() {
        use crate::reliability::status as st;
        let pre_send = [
            st::SIM_FAILED,
            st::RPC_UNAVAILABLE,
            st::PRECONDITION_MISSING,
            st::NEVER_BROADCAST,
            st::POLICY_DENIED,
            st::NOT_EXECUTED_ATTESTED,
        ];
        for status in pre_send {
            let row = hashless_row("op", status);
            // No history and a history of the row's own refusal both prove it.
            assert!(
                proven_no_dispatch(Some(&row), None, None, Some(&[])),
                "{status}"
            );
            assert!(
                proven_no_dispatch(Some(&row), None, None, Some(&[attempt(status)])),
                "{status}"
            );
            // An earlier attempt that may have gone out: a refusal on top of it proves
            // nothing, but an operation-wide finding that nothing went out (reconcile's
            // `never_broadcast`, a person's `not_executed_attested`) settles it. A
            // finding that it did go out is never settled (see the cases below).
            let settles = matches!(status, st::NEVER_BROADCAST | st::NOT_EXECUTED_ATTESTED);
            for earlier in [
                st::SEND_UNCONFIRMED,
                st::RECEIPT_UNCONFIRMED,
                st::MANUAL_CHECK_REQUIRED,
                st::PENDING,
                "unrecognised",
            ] {
                assert_eq!(
                    proven_no_dispatch(
                        Some(&row),
                        None,
                        None,
                        Some(&[attempt(earlier), attempt(status)])
                    ),
                    settles,
                    "{earlier} then {status}"
                );
                // A pre-send refusal after the uncertain attempt never does.
                assert!(
                    !proven_no_dispatch(
                        Some(&row),
                        None,
                        None,
                        Some(&[attempt(earlier), attempt(st::SIM_FAILED), attempt(status)])
                    ) || settles,
                    "{earlier} then sim_failed then {status}"
                );
            }
            // (c) An unreadable history proves nothing.
            assert!(
                !proven_no_dispatch(Some(&row), None, None, None),
                "{status}"
            );
            // A hash still disqualifies the row.
            let mut hashed = row.clone();
            hashed.tx_hash = Some("0x01".into());
            assert!(!proven_no_dispatch(Some(&hashed), None, None, Some(&[])));
        }
        // Statuses that may have sent are never accepted, history or not.
        for status in [
            st::SEND_UNCONFIRMED,
            st::MANUAL_CHECK_REQUIRED,
            st::EXECUTED_ATTESTED,
            st::PENDING,
            st::REVIEW_EXPIRED,
        ] {
            let row = hashless_row("op", status);
            assert!(
                !proven_no_dispatch(Some(&row), None, None, Some(&[])),
                "{status}"
            );
        }
        // An operation-wide finding that nothing went out settles the attempts
        // before it: a manual check resolved by a person, and reconcile proving a
        // lost send never left.
        let attested = hashless_row("op", st::NOT_EXECUTED_ATTESTED);
        assert!(proven_no_dispatch(
            Some(&attested),
            None,
            None,
            Some(&[
                attempt(st::SEND_UNCONFIRMED),
                attempt(st::MANUAL_CHECK_REQUIRED),
                attempt(st::NOT_EXECUTED_ATTESTED),
            ])
        ));
        let refused = hashless_row("op", st::POLICY_DENIED);
        assert!(proven_no_dispatch(
            Some(&refused),
            None,
            None,
            Some(&[
                attempt(st::SEND_UNCONFIRMED),
                attempt(st::NEVER_BROADCAST),
                attempt(st::POLICY_DENIED),
            ])
        ));
        // ...but not an uncertain attempt AFTER that finding.
        assert!(!proven_no_dispatch(
            Some(&refused),
            None,
            None,
            Some(&[
                attempt(st::NOT_EXECUTED_ATTESTED),
                attempt(st::SEND_UNCONFIRMED),
                attempt(st::POLICY_DENIED),
            ])
        ));
        // A finding that something did go out is never settled by a later "nothing
        // went out": `never_broadcast` only proves the latest probe's nonce.
        for went_out in [
            st::EXECUTED_ATTESTED,
            st::EXECUTED,
            st::REVERTED,
            st::CANCELLED,
        ] {
            for settled_by in [st::NEVER_BROADCAST, st::NOT_EXECUTED_ATTESTED] {
                let row = hashless_row("op", settled_by);
                assert!(
                    !proven_no_dispatch(
                        Some(&row),
                        None,
                        None,
                        Some(&[
                            attempt(went_out),
                            attempt(st::POLICY_DENIED),
                            attempt(settled_by)
                        ])
                    ),
                    "{went_out} then {settled_by}"
                );
            }
        }
        // No row: still needs a readable history.
        assert!(proven_no_dispatch(None, None, None, Some(&[])));
        assert!(!proven_no_dispatch(None, None, None, None));
    }
    /// The curator dropped the plan after a settled, indexed payment. The record
    /// held `awaiting_index`; once the curator's answer ends the plan, a fresh
    /// quote is allowed at once.
    #[tokio::test]
    async fn a_plan_the_curator_ended_allows_a_fresh_quote() {
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        let q = &r.plan.confirmed_quote;
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let paid = now - 2 * 86_400;
        let mut p = paid_progress::Progress {
            safe: r.scope.expected_safe,
            curator: q.curator.clone(),
            endpoint: q.endpoint.clone(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: paid - 5,
            state: "awaiting_index".into(),
            tx_hash: Some("0xpaid".into()),
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: None,
            paid_at: None,
        };
        paid_progress::observe(
            &mut p,
            &json!({"safe":r.scope.expected_safe,"indexed_as_of":stamp(paid + 60),"layers":[{
                "tier":"pro","state":"current","entitled":true,"last_payment_at":stamp(paid),
                "next_payment_due":stamp(now + 3_600),"paid_until":stamp(now + 4 * 86_400)}]}),
        );
        assert_eq!(p.state, "active");
        // The stuck record: Orbit's own date still ahead.
        p.state = "awaiting_index".into();
        paid_progress::save(t.path(), &p).unwrap();
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
        paid_progress::observe(
            &mut p,
            &json!({"safe":r.scope.expected_safe,"indexed_as_of":stamp(now),"layers":[],
                "effective_tier":{"id":"free"}}),
        );
        assert_eq!(p.state, "expired");
        paid_progress::save(t.path(), &p).unwrap();
        s.subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .expect("a plan the curator ended never blocks a fresh quote");
    }
    /// Pro paid and settled, then lapsed; the curator's own record settles it and
    /// a new plan may be quoted. A payment that may really be under way still
    /// refuses, typed, naming the step.
    #[tokio::test]
    async fn n_s9_a_lapsed_plans_stale_record_clears_and_an_open_payment_refuses_typed() {
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        let q = &r.plan.confirmed_quote;
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let paid = now - 5 * 86_400;
        let lapsed = json!({"safe":r.scope.expected_safe,"indexed_as_of":stamp(now - 60),
            "effective_tier":{"id":"free","rank":0},"layers":[{"tier":"pro","state":"lapsed",
            "entitled":false,"last_payment_at":stamp(paid),"next_payment_due":stamp(paid + 172_800),
            "paid_until":stamp(paid + 345_600)}]});
        // The record as left by the lapse.
        let mut p = paid_progress::Progress {
            safe: r.scope.expected_safe,
            curator: q.curator.clone(),
            endpoint: q.endpoint.clone(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: paid - 5,
            state: "unknown".into(),
            tx_hash: Some("0xpaid".into()),
            indexed_as_of: None,
            entitled_until: Some(now + 86_400),
            observed_unix: now - 600,
            renewal_period: None,
            paid_at: Some(paid),
        };
        paid_progress::save(t.path(), &p).unwrap();
        let refused = s
            .subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .expect_err("an unknown record refuses until it is settled");
        let data = refused.data.clone().expect("typed");
        assert_eq!(data["code"], paid_progress::EARLIER_PAYMENT_UNCONFIRMED);
        assert_eq!(data["next"]["tool"], "get_billing_status");
        for word in ["Reconcile", "reconcile", "Try again", "try again"] {
            assert!(!refused.message.contains(word), "{}", refused.message);
        }
        assert!(refused.message.contains("get_billing_status"));
        // The reconciling read settles it on the curator's own record.
        paid_progress::observe(&mut p, &lapsed);
        assert_eq!(p.state, "expired");
        paid_progress::save(t.path(), &p).unwrap();
        s.subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .expect("a lapsed plan's settled record never blocks a new plan");
        // A later plain read keeps it ended.
        paid_progress::observe(&mut p, &lapsed);
        assert_eq!(p.state, "expired");
        // A send whose outcome is open stays refused (never paid twice).
        let mut open = p.clone();
        open.state = "unknown".into();
        open.paid_at = None;
        open.entitled_until = None;
        open.tx_hash = None;
        paid_progress::observe(&mut open, &lapsed);
        assert_eq!(open.state, "unknown");
        paid_progress::save(t.path(), &open).unwrap();
        let refused = s
            .subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .expect_err("a payment that may be under way still refuses");
        assert_eq!(
            refused.data.expect("typed")["code"],
            paid_progress::EARLIER_PAYMENT_UNCONFIRMED
        );
    }
    /// Orbit itself refused the approval before sending anything (`policy_denied`,
    /// no hash). The same review can be sent again, and a new price can be
    /// prepared once the old one has lapsed.
    #[tokio::test]
    async fn a_pre_send_refusal_of_the_approval_allows_a_retry_and_a_new_quote() {
        use crate::reliability::status as st;
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        {
            let ctx = s.pipeline();
            let g = ctx.indexer.lock().unwrap();
            g.record_operation(&hashless_row(&operation(r.id), st::POLICY_DENIED))
                .unwrap();
            g.record_attempt(
                &operation(r.id),
                1,
                st::POLICY_DENIED,
                Some("module_root_unconfirmed"),
                Some(
                    "Orbit's reference connection could not confirm the module's permissions root",
                ),
            )
            .unwrap();
        }
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        // `execute_subscription_approval` goes through to a fresh send for
        // exactly this status, rather than answering recovery-only.
        assert_eq!(shown["execution"]["status"], "not_dispatched", "{shown}");
        // While the quote is current, the original review is the way on.
        assert!(
            s.subscription_review_conflicts_locked(
                &r.scope,
                &r.plan.payment,
                &consent::lock(t.path()).unwrap(),
                Some(r.id),
            )
            .await
            .is_ok()
        );
        // A new quote is not blocked by the refused approval.
        s.subscription_rereview_guard(&r.scope, &r.plan.payment)
            .await
            .expect("a refusal before sending never blocks a new quote");
    }
    /// An earlier attempt under the same operation may have gone out
    /// (`send_unconfirmed`); a later pre-send refusal on top of it proves nothing.
    /// The approval still waits to be checked.
    #[tokio::test]
    async fn a_refusal_after_a_send_that_may_have_left_still_waits_to_be_checked() {
        use crate::reliability::status as st;
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        {
            let ctx = s.pipeline();
            let g = ctx.indexer.lock().unwrap();
            g.record_operation(&hashless_row(&operation(r.id), st::POLICY_DENIED))
                .unwrap();
            g.record_attempt(&operation(r.id), 1, st::SEND_UNCONFIRMED, None, None)
                .unwrap();
            g.record_attempt(&operation(r.id), 2, st::POLICY_DENIED, None, None)
                .unwrap();
        }
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["execution"]["status"], "unknown", "{shown}");
        assert_eq!(shown["execution"]["can_resume"], false, "{shown}");
        let again = response(s.execute_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(again["recovery_only"], true, "{again}");
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
    }
    /// Through the real writers: a person records that the approval did go out
    /// (hash-less `executed_attested`, via `resolve_operation`); a later attempt
    /// refused before sending must not overwrite that row, and the approval keeps
    /// waiting to be checked, with no retry and no new quote.
    #[tokio::test]
    async fn an_attested_send_is_kept_through_a_later_refusal_and_blocks_a_new_quote() {
        use crate::reliability::status as st;
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        let op = operation(r.id);
        let ctx = s.pipeline();
        // A hashless "executed" row (it can no longer be made through
        // resolve_operation) is kept as recorded.
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&hashless_row(&op, st::EXECUTED_ATTESTED))
            .unwrap();
        ctx.indexer
            .lock()
            .unwrap()
            .record_attempt(&op, 1, st::EXECUTED_ATTESTED, None, None)
            .unwrap();
        let attested = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&op)
            .unwrap()
            .unwrap();
        assert_eq!(attested.status, st::EXECUTED_ATTESTED);
        assert!(attested.tx_hash.is_none());
        let call = &r.plan.continuation.as_ref().unwrap().call;
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: op.clone(),
            initiator: "human".into(),
            target: ExecTarget::Mainnet,
        };
        let denied = crate::Error::PolicyDenied {
            rule: "module_root_unconfirmed".into(),
            explanation:
                "Orbit's reference connection could not confirm the module's permissions root"
                    .into(),
            remediation: None,
        };
        pipeline::record_operation_outcome(&ctx, &r.scope.safe, &core, call, Err(&denied));
        {
            let g = ctx.indexer.lock().unwrap();
            let row = g.get_operation(&op).unwrap().unwrap();
            assert_eq!(
                row.status,
                st::EXECUTED_ATTESTED,
                "the attested row is held"
            );
            assert_eq!(
                g.attempts_in_insertion_order(&op)
                    .unwrap()
                    .iter()
                    .map(|a| a.status.as_str())
                    .collect::<Vec<_>>(),
                [st::EXECUTED_ATTESTED, st::POLICY_DENIED]
            );
        }
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["execution"]["status"], "unknown", "{shown}");
        assert_eq!(shown["execution"]["can_resume"], false, "{shown}");
        let again = response(s.execute_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(again["recovery_only"], true, "{again}");
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
    }
    /// An "executed" finding on a plan payment operation needs a transaction
    /// hash; other kinds are unchanged.
    #[tokio::test]
    async fn an_executed_finding_on_a_plan_payment_needs_a_transaction_hash() {
        use crate::reliability::status as st;
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        let op = operation(r.id);
        let ctx = s.pipeline();
        {
            let g = ctx.indexer.lock().unwrap();
            g.record_operation(&hashless_row(&op, st::SEND_UNCONFIRMED))
                .unwrap();
            g.record_operation(&hashless_row("ordinary", st::SEND_UNCONFIRMED))
                .unwrap();
        }
        let resolve = |id: &str, evidence: &str| {
            Parameters(crate::tools::write_tools::ResolveOperationArgs {
                operation_id: id.into(),
                finding: "executed".into(),
                evidence: evidence.into(),
                attested_by: "owner".into(),
            })
        };
        let e = s
            .resolve_operation(resolve(
                &op,
                "the spender allowance was set at block 21000000",
            ))
            .await
            .unwrap_err();
        assert!(e.message.contains("transaction hash"), "{e:?}");
        assert_eq!(
            e.data.as_ref().and_then(|d| d["code"].as_str()),
            Some("transaction_hash_required"),
            "{e:?}"
        );
        let row = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&op)
            .unwrap()
            .unwrap();
        assert_eq!(row.status, st::SEND_UNCONFIRMED, "nothing recorded");
        // A valid 0x hash is accepted: the finding is recorded, never as a
        // plain machine-observed `executed` (no receipt is found offline).
        {
            let g = ctx.indexer.lock().unwrap();
            g.record_operation(&hashless_row(&format!("{op}-b"), st::SEND_UNCONFIRMED))
                .unwrap();
        }
        let hash = format!("{:#x}", B256::repeat_byte(0x22));
        s.resolve_operation(resolve(&format!("{op}-b"), &hash))
            .await
            .expect("a transaction hash is accepted");
        let kept = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("{op}-b"))
            .unwrap()
            .unwrap();
        assert_eq!(kept.status, st::EXECUTED_ATTESTED);
        // "not executed" is unchanged, and so is every other kind.
        s.resolve_operation(Parameters(
            crate::tools::write_tools::ResolveOperationArgs {
                operation_id: op.clone(),
                finding: "not_executed".into(),
                evidence: "nonce 41 unconsumed at block 21000000".into(),
                attested_by: "owner".into(),
            },
        ))
        .await
        .unwrap();
        s.resolve_operation(resolve("ordinary", "allowance seen at block 21000000"))
            .await
            .unwrap();
    }
    /// A history that cannot be read proves nothing.
    #[tokio::test]
    async fn an_unreadable_attempt_history_never_proves_nothing_went_out() {
        use crate::reliability::status as st;
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        {
            let ctx = s.pipeline();
            let g = ctx.indexer.lock().unwrap();
            g.record_operation(&hashless_row(&operation(r.id), st::POLICY_DENIED))
                .unwrap();
            g.exec_for_test("DROP TABLE operation_attempts").unwrap();
        }
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["execution"]["status"], "unknown", "{shown}");
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
    }
    fn pending_row(id: &str, status: &str) -> crate::indexer::store::PendingConfirmation {
        crate::indexer::store::PendingConfirmation {
            id: id.into(),
            machine: "demo".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "r".into(),
            initiator: "agent".into(),
            created_unix: 1,
            expires_unix: 2,
            status: status.into(),
            result_json: None,
            mode: "explicit_approval".into(),
            resolve_after: None,
            target: "mainnet".into(),
        }
    }
    /// A review that ended `failed` or `expired` with no hash, no execution and a
    /// clean history counts as not dispatched; anything that may have sent, or a
    /// review still open, does not.
    #[test]
    fn a_review_that_ended_before_sending_counts_as_not_dispatched() {
        use crate::reliability::status as st;
        let failed = pending_row("op", "failed");
        let expired = pending_row("op", "expired");
        let denied = hashless_row("op", st::POLICY_DENIED);
        let lapsed = hashless_row("op", st::REVIEW_EXPIRED);
        assert!(proven_no_dispatch(
            Some(&denied),
            None,
            Some(&failed),
            Some(&[attempt(st::POLICY_DENIED)])
        ));
        assert!(proven_no_dispatch(
            Some(&lapsed),
            None,
            Some(&expired),
            Some(&[attempt(st::REVIEW_EXPIRED)])
        ));
        // A lapsed row is only accepted under a pending row that expired.
        assert!(!proven_no_dispatch(
            Some(&lapsed),
            None,
            None,
            Some(&[attempt(st::REVIEW_EXPIRED)])
        ));
        assert!(!proven_no_dispatch(
            Some(&lapsed),
            None,
            Some(&failed),
            Some(&[attempt(st::REVIEW_EXPIRED)])
        ));
        // A review still open, or one that executed, never counts.
        for open in [
            "pending",
            "executed",
            "broadcast_pending",
            "unresolved",
            "dropped",
        ] {
            assert!(
                !proven_no_dispatch(
                    Some(&denied),
                    None,
                    Some(&pending_row("op", open)),
                    Some(&[attempt(st::POLICY_DENIED)])
                ),
                "{open}"
            );
        }
        // A hash, an execution row, a send that may have left, an unreadable
        // history: all still block.
        let mut hashed = denied.clone();
        hashed.tx_hash = Some("0x01".into());
        assert!(!proven_no_dispatch(
            Some(&hashed),
            None,
            Some(&failed),
            Some(&[])
        ));
        assert!(!proven_no_dispatch(
            Some(&denied),
            None,
            Some(&failed),
            Some(&[attempt(st::SEND_UNCONFIRMED), attempt(st::POLICY_DENIED)])
        ));
        assert!(!proven_no_dispatch(
            Some(&denied),
            None,
            Some(&failed),
            None
        ));
        assert!(!proven_no_dispatch(
            Some(&hashless_row("op", st::SEND_UNCONFIRMED)),
            None,
            Some(&failed),
            Some(&[attempt(st::SEND_UNCONFIRMED)])
        ));
        // An expired review whose history shows an earlier send that may have
        // left is not proven.
        assert!(!proven_no_dispatch(
            Some(&lapsed),
            None,
            Some(&expired),
            Some(&[attempt(st::SEND_UNCONFIRMED), attempt(st::REVIEW_EXPIRED)])
        ));
    }
    /// Through the real readers, a review the policy re-check refused (pending
    /// `failed`) or that lapsed (pending `expired`) lets the approval be shown as
    /// not sent and a new quote be prepared.
    #[tokio::test]
    async fn a_refused_or_expired_review_never_blocks_a_new_quote() {
        use crate::reliability::status as st;
        for (pending_status, row_status) in [
            ("failed", st::POLICY_DENIED),
            ("expired", st::REVIEW_EXPIRED),
        ] {
            let t = temp();
            let (s, r, _) = fixture(t.path()).await;
            save(t.path(), r.clone()).unwrap();
            request(t.path(), &r).unwrap();
            {
                let ctx = s.pipeline();
                let g = ctx.indexer.lock().unwrap();
                g.insert_pending(&pending_row(&operation(r.id), pending_status))
                    .unwrap();
                g.record_operation(&hashless_row(&operation(r.id), row_status))
                    .unwrap();
                g.record_attempt(&operation(r.id), 1, row_status, None, None)
                    .unwrap();
            }
            let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
            assert_eq!(
                shown["execution"]["status"], "not_dispatched",
                "{pending_status}: {shown}"
            );
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .unwrap_or_else(|e| panic!("{pending_status}: {e:?}"));
        }
        // A review still open keeps blocking.
        let t = temp();
        let (s, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        request(t.path(), &r).unwrap();
        {
            let ctx = s.pipeline();
            let g = ctx.indexer.lock().unwrap();
            g.insert_pending(&pending_row(&operation(r.id), "pending"))
                .unwrap();
        }
        let shown = response(s.get_subscription_approval(args(&r)).await.unwrap());
        assert_eq!(shown["execution"]["status"], "policy_review", "{shown}");
        assert!(
            s.subscription_rereview_guard(&r.scope, &r.plan.payment)
                .await
                .is_err()
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn immutable_storage_rejects_symlink_and_never_replaces_record() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let t = temp();
        let (_, r, _) = fixture(t.path()).await;
        save(t.path(), r.clone()).unwrap();
        let path = directory(t.path())
            .unwrap()
            .join(format!("{:x}.json", r.id));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(immutable(t.path(), &path, b"{}").is_err());
        let other = t.path().join("link");
        symlink(path, &other).unwrap();
        assert!(read_bytes(t.path(), &other).is_err());
    }
}
