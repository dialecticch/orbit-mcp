//! Deep fork-test: beyond valuation, prove the positions are operable under
//! the new root. On the compose fork (batch already applied), new positions
//! must open (deposit, with the input token dealt to the Safe on the fork) and
//! close; a revert blocks unless accepted. Existing positions get a nominal
//! close attempt; a revert is a warning naming the on-chain reason. Fork-infra
//! failures are `unverified` ("could not test"), never a false pass.

use std::collections::BTreeSet;

use alloy::{
    network::TransactionBuilder,
    primitives::{Address, B256, TxKind, U256},
    providers::{DynProvider, Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
    sol_types::SolCall,
};

use crate::{
    chain::module::IMakinaXModule,
    instructions::{InstructionLibrary, builder, library::ActionKind},
};

/// Status of an unreachable position. `harness_instability` is not a defect of
/// the position and is never reported as one.
pub const STATUS_INSTABILITY: &str = "harness_instability";

/// How many times a probe is repeated before its verdict is trusted. Three is
/// the smallest number that can tell "always fails" from "sometimes fails"; a
/// genuine pass failing every attempt reports as instability, not as a block.
pub const PROBE_ATTEMPTS: usize = 3;

/// Everything captured about a failed probe before the snapshot revert
/// destroys it, so a refusal can be investigated.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PreflightEvidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gas_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gas_used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revert_data: Option<String>,
    /// What the `eth_call` replay did at the same gas limit. When the mined
    /// transaction reverted and this succeeded, the disagreement is the
    /// documented `sim_fallback` infrastructure signature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eth_call_replay: Option<String>,
    /// One entry per attempt, so a reader can see the disagreement itself.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<String>,
    /// The call the revert started in (`debug_traceCall`), when the batch VM
    /// reported no reason; or why it could not be traced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_frame: Option<serde_json::Value>,
}

/// How long the probe waits for the failing call's trace (the action path's
/// own bound in makinax).
const FAILING_FRAME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The plain reason for a batch step the VM reported without one, read from
/// the call the revert started in. When that call is the step's own target and
/// it reverted with an error of its own, the market itself refused (frozen,
/// full, paused). Generic: no protocol's errors are named. `None` for an empty
/// revert, or one raised further down (a token, a price source).
pub fn market_closed_reason(
    d: &crate::writes::DecodedError,
    frame: &crate::writes::trace::FailingFrame,
) -> Option<String> {
    let details = d.details.as_ref()?;
    if d.code != crate::step_reason::FAILED_STEP_CODE
        || details.get("reason_given").and_then(|v| v.as_bool()) != Some(false)
    {
        return None;
    }
    let target = details.get("target")?.as_str()?;
    if frame.output.len() < 4 || !frame.context.eq_ignore_ascii_case(target) {
        return None;
    }
    // A string reason or a panic is not the market's own error.
    let selector = &frame.output[..4];
    if selector == [0x08, 0xc3, 0x79, 0xa0] || selector == [0x4e, 0x48, 0x7b, 0x71] {
        return None;
    }
    Some(format!(
        "the market is closed to this right now (for example frozen, full or paused): it \
         refused with its own error 0x{}",
        alloy::primitives::hex::encode(selector)
    ))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PositionTest {
    pub position_id: String,
    /// `operable` | `warn` | `blocked` | `unverified` | `harness_instability`
    pub status: &'static str,
    pub detail: String,
    /// Present on every non-operable outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<PreflightEvidence>,
    /// The failing leg was the close/withdraw, i.e. the exit.
    ///
    /// `accept_inoperable` may never override this: an entry that cannot be
    /// reversed is never authorized.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exit_leg_failed: bool,
}

impl PositionTest {
    pub fn new(position_id: impl Into<String>, status: &'static str, detail: String) -> Self {
        Self {
            position_id: position_id.into(),
            status,
            detail,
            evidence: None,
            exit_leg_failed: false,
        }
    }

    pub fn with_evidence(mut self, e: PreflightEvidence) -> Self {
        self.evidence = Some(e);
        self
    }

    pub fn exit_leg(mut self) -> Self {
        self.exit_leg_failed = true;
        self
    }

    /// A verdict about the position (as opposed to about the harness).
    pub fn is_position_verdict(&self) -> bool {
        self.status != STATUS_INSTABILITY && self.status != "unverified"
    }
}

/// Why the blocked positions of a probe run refuse the composition.
#[derive(Debug)]
pub enum BlockedRefusal<'a> {
    /// These can be entered but not exited; no flag overrides that.
    CannotExit(Vec<&'a PositionTest>),
    /// These do not work on the fork; `accept_inoperable` may override it.
    Inoperable(Vec<&'a PositionTest>),
}

/// What the blocked positions in `tests` refuse, or `None` to go on.
///
/// An override may never cover a failed EXIT: a position you can enter and
/// cannot leave is a fund trap, and a consent flag does not make it safe.
pub fn blocked_refusal(
    tests: &[PositionTest],
    accept_inoperable: bool,
) -> Option<BlockedRefusal<'_>> {
    let blocked: Vec<&PositionTest> = tests.iter().filter(|t| t.status == "blocked").collect();
    let trapped: Vec<&PositionTest> = blocked
        .iter()
        .copied()
        .filter(|t| t.exit_leg_failed)
        .collect();
    if !trapped.is_empty() {
        return Some(BlockedRefusal::CannotExit(trapped));
    }
    (!blocked.is_empty() && !accept_inoperable).then_some(BlockedRefusal::Inoperable(blocked))
}

/// Pure classification: a revert on a NEW position blocks (unless
/// accepted); on an EXISTING position it warns. Infra = unverified.
pub fn classify_revert(is_new: bool) -> &'static str {
    if is_new { "blocked" } else { "warn" }
}

/// GS104 (Safe's "method can only be called from an enabled module") is
/// diagnostic, not a verdict: the fork is modelling the pre-batch world. It
/// classifies as `unverified` with its own reason, never as `blocked`/`warn`,
/// and never behind `accept_inoperable`.
pub fn is_module_not_enabled(revert_detail: &str) -> bool {
    revert_detail.contains("GS104")
}

/// The `unverified` result a GS104 revert must produce, one wording.
pub fn module_not_enabled_result(pid: &str, detail: &str) -> PositionTest {
    PositionTest::new(
        pid,
        "unverified",
        format!(
            "not testable yet: the module is not enabled on the Safe in this fork state \
             (GS104) — this is the PRE-batch world, not a property of the position. \
             {detail}"
        ),
    )
}

/// Infrastructure failure is never a position defect.
///
/// "Reverted when mined but succeeds as `eth_call`" is the signature
/// `example.config.toml` documents for `sim_fallback`; a genuine on-chain
/// revert is never masked.
pub fn is_harness_instability(revert_detail: &str) -> bool {
    revert_detail.contains("reverted when mined but succeeds as eth_call")
}

fn is_open(name: &str) -> bool {
    ["add", "deposit", "supply", "open"]
        .iter()
        .any(|k| name.contains(k))
}
fn is_close(name: &str) -> bool {
    ["withdraw", "redeem", "remove", "close"]
        .iter()
        .any(|k| name.contains(k))
}

#[derive(Debug, Clone)]
enum Sent {
    Ok,
    Reverted(String),
    Infra(String),
    /// The mined transaction reverted but the `eth_call` replay at the same gas
    /// limit succeeded. Never a position defect.
    Instability(String),
}

impl Sent {
    /// A stable identity for comparing attempts; attempts that produce
    /// different kinds are an unstable harness.
    fn kind(&self) -> &'static str {
        match self {
            Sent::Ok => "ok",
            Sent::Reverted(_) => "reverted",
            Sent::Infra(_) => "infra",
            Sent::Instability(_) => "instability",
        }
    }

    fn describe(&self) -> String {
        match self {
            Sent::Ok => "ok".into(),
            Sent::Reverted(r) => format!("reverted: {r}"),
            Sent::Infra(e) => format!("infra: {e}"),
            Sent::Instability(d) => format!("instability: {d}"),
        }
    }
}

/// Send one probe transaction as `from`, budgeting gas exactly as the action
/// path does and capturing the evidence before anything can destroy it.
///
/// The gas margin is the action path's `MARGIN_BPS`, so the probe predicts what
/// the real action will do, and the `eth_call` replay runs at the same limit as
/// the mined send so a disagreement is diagnostic of the harness.
async fn send_as(
    provider: &DynProvider<alloy::network::Ethereum>,
    from: Address,
    to: Address,
    data: Vec<u8>,
    evidence: &mut PreflightEvidence,
) -> Sent {
    let base = TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data);

    // Fresh estimate against the exact call, times the action path's margin.
    let budget = match provider.estimate_gas(base.clone()).await {
        Ok(est) => Some(crate::writes::gas::GasBudget::from_estimate(
            est,
            "fork_preflight",
        )),
        Err(e) => {
            // An estimate failure on a call that would revert is expected; fall
            // through and let the mined send produce the verdict, at anvil's
            // limit.
            tracing::debug!(error = %e, "compose probe: estimate_gas failed, sending unbudgeted");
            None
        }
    };
    let req = match &budget {
        Some(b) => {
            evidence.gas_limit = Some(b.limit);
            base.clone().with_gas_limit(b.limit)
        }
        None => base.clone(),
    };

    let tx: B256 = match provider
        .raw_request("eth_sendTransaction".into(), (req.clone(),))
        .await
    {
        Ok(t) => t,
        Err(e) => return Sent::Infra(format!("eth_sendTransaction: {e}")),
    };
    evidence.tx_hash = Some(format!("{tx:?}"));

    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(tx).await {
            evidence.receipt_status = Some(r.status());
            evidence.gas_used = Some(r.gas_used);
            evidence.block = r.block_number;
            if r.status() {
                return Sent::Ok;
            }
            // Replay at the same budget the mined transaction was sent with.
            return match provider.call(req.clone()).await {
                Err(e) => {
                    let decoded = match e.as_error_resp().and_then(|r| r.as_revert_data()) {
                        Some(b) => {
                            let d = crate::chain::taxonomy::decode_revert(&b);
                            let reason = match no_reason_given(&d) {
                                true => traced_reason(provider, &req, &d, evidence).await,
                                false => None,
                            };
                            format!("[{}] {}", d.code, reason.unwrap_or(d.explanation))
                        }
                        None => format!("reverted; reason not recoverable: {e}"),
                    };
                    evidence.revert_data = Some(decoded.clone());
                    evidence.eth_call_replay = Some("reverted (agrees with the mined tx)".into());
                    Sent::Reverted(decoded)
                }
                Ok(_) => {
                    // The documented sim_fallback signature. Infra, not defect.
                    let detail = "reverted when mined but succeeds as eth_call at the same gas \
                                  limit — the documented sim_fallback infrastructure signature, \
                                  not a property of this position"
                        .to_string();
                    evidence.eth_call_replay =
                        Some("succeeded (DISAGREES with the mined tx)".into());
                    Sent::Instability(detail)
                }
            };
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Sent::Infra("receipt never arrived".into())
}

/// A batch step the VM reported without a reason.
fn no_reason_given(d: &crate::writes::DecodedError) -> bool {
    d.code == crate::step_reason::FAILED_STEP_CODE
        && d.details
            .as_ref()
            .and_then(|x| x.get("reason_given"))
            .and_then(|v| v.as_bool())
            == Some(false)
}

/// Trace the reverted call, keep its failing frame as evidence, and give the
/// plain reason when the market itself refused.
async fn traced_reason(
    provider: &DynProvider<alloy::network::Ethereum>,
    req: &TransactionRequest,
    d: &crate::writes::DecodedError,
    evidence: &mut PreflightEvidence,
) -> Option<String> {
    use crate::writes::trace;
    let traced = tokio::time::timeout(FAILING_FRAME_TIMEOUT, trace::fetch_call(provider, req))
        .await
        .unwrap_or_else(|_| Err("debug_traceCall: timed out".into()));
    match traced.map(|root| trace::failing_frame(&root)) {
        Ok(Some(frame)) => {
            evidence.failing_frame = Some(frame.json());
            market_closed_reason(d, &frame)
        }
        Ok(None) => {
            evidence.failing_frame =
                Some(serde_json::json!({"unavailable": "the traced call did not fail"}));
            None
        }
        Err(e) => {
            evidence.failing_frame = Some(serde_json::json!({"unavailable": e}));
            None
        }
    }
}

/// One managePosition(mgmt, acct-or-empty) from the operator.
async fn manage(
    provider: &DynProvider<alloy::network::Ethereum>,
    module: Address,
    operator: Address,
    lib: &InstructionLibrary,
    action: &crate::instructions::Action,
    amount: &U256,
) -> Result<(Sent, PreflightEvidence), String> {
    let mut params = builder::ParamMap::new();
    for p in &action.params {
        // Single-amount management instructions (the manifest families all
        // are); non-uint slots make the action untestable here.
        params.insert(p.name.clone(), builder::ParamValue::Str(amount.to_string()));
    }
    let mgmt = builder::build_instruction(action, &params).map_err(|e| e.to_string())?;
    let acct = match lib.paired_accounting(&action.instruction.position_id.to_string()) {
        Ok(a) => builder::build_instruction(a, &Default::default()).map_err(|e| e.to_string())?,
        Err(_) => crate::writes::build::empty_accounting_for(&mgmt),
    };
    let data = IMakinaXModule::managePositionCall { mgmt, acct }.abi_encode();
    let mut ev = PreflightEvidence::default();
    let sent = send_as(provider, operator, module, data, &mut ev).await;
    Ok((sent, ev))
}

/// Take an anvil snapshot, returning its id.
async fn snapshot(provider: &DynProvider<alloy::network::Ethereum>) -> Option<String> {
    provider
        .raw_request::<_, serde_json::Value>("evm_snapshot".into(), ())
        .await
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
}

/// Restore an anvil snapshot.
async fn revert_to(provider: &DynProvider<alloy::network::Ethereum>, id: &str) -> bool {
    provider
        .raw_request::<_, serde_json::Value>("evm_revert".into(), (id,))
        .await
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(false)
}

/// Run one probe closure `PROBE_ATTEMPTS` times, each on a pristine fork state,
/// and reduce the attempts to one verdict.
///
/// Any attempt succeeding means the position is operable. Attempts that
/// disagree without any success are `harness_instability`. Only unanimous
/// agreement produces a verdict about the position itself. Each attempt starts
/// from the same snapshot.
async fn probe_repeatedly<F, Fut>(
    provider: &DynProvider<alloy::network::Ethereum>,
    mut attempt: F,
) -> (Sent, PreflightEvidence)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = (Sent, PreflightEvidence)>,
{
    let mut results: Vec<(Sent, PreflightEvidence)> = Vec::with_capacity(PROBE_ATTEMPTS);
    for i in 0..PROBE_ATTEMPTS {
        let snap = snapshot(provider).await;
        let (sent, mut ev) = attempt().await;
        ev.snapshot_id = snap.clone();
        if let Some(id) = &snap {
            // Restore before recording, so the next attempt is independent even
            // if this one left an open position behind.
            if !revert_to(provider, id).await {
                tracing::warn!(
                    attempt = i,
                    "compose probe: evm_revert failed — subsequent attempts are NOT isolated"
                );
            }
        }
        // A success is decisive: stop paying for retries.
        let decisive = matches!(sent, Sent::Ok);
        results.push((sent, ev));
        if decisive {
            break;
        }
    }

    let trail: Vec<String> = results
        .iter()
        .enumerate()
        .map(|(i, (s, _))| format!("attempt {}: {}", i + 1, s.describe()))
        .collect();

    // Any success ⇒ operable.
    if let Some(idx) = results.iter().position(|(s, _)| matches!(s, Sent::Ok)) {
        let (sent, mut ev) = results.swap_remove(idx);
        ev.attempts = trail;
        return (sent, ev);
    }

    let kinds: BTreeSet<&str> = results.iter().map(|(s, _)| s.kind()).collect();
    let (mut sent, mut ev) = results.pop().unwrap_or((
        Sent::Infra("no probe attempt ran".into()),
        PreflightEvidence::default(),
    ));
    // Disagreement across attempts is instability by definition.
    if kinds.len() > 1 {
        sent = Sent::Instability(format!(
            "{PROBE_ATTEMPTS} probes of the SAME call on the SAME fork state disagreed ({}) — a \
             position whose verdict is not reproducible is a harness problem, not a defect",
            kinds.iter().copied().collect::<Vec<_>>().join(" / ")
        ));
    }
    ev.attempts = trail;
    (sent, ev)
}

/// Total block span to search backward from head before giving up.
const HOLDER_SCAN_BLOCKS: u64 = 5_000;
/// Starting window per `get_logs`. Halved on a range/result-cap error, down to
/// `HOLDER_WINDOW_MIN`; the workable width depends on the RPC and the token.
const HOLDER_WINDOW_START: u64 = 500;
const HOLDER_WINDOW_MIN: u64 = 50;

/// Find an address that currently holds at least `amount` of `token`.
///
/// Addresses come from recent `Transfer` logs, never a hardcoded list. Walks
/// backward from head in windows (halving on a result-cap refusal) and returns
/// on the first holder that covers `amount`. Within a window, candidates are
/// tried largest-transfer-first; the decision is always `balanceOf`.
async fn find_holder(
    provider: &DynProvider<alloy::network::Ethereum>,
    token: Address,
    to: Address,
    amount: U256,
) -> Result<Address, String> {
    use alloy::{rpc::types::Filter, sol_types::SolEvent};

    let head = provider
        .get_block_number()
        .await
        .map_err(|e| format!("get_block_number: {e}"))?;
    let floor = head.saturating_sub(HOLDER_SCAN_BLOCKS);
    let erc20 = crate::chain::module::IERC20::new(token, provider);

    let mut to_block = head;
    let mut window = HOLDER_WINDOW_START;
    let mut probed = 0usize;
    let mut seen_any_log = false;
    let mut last_err = String::new();

    while to_block > floor {
        let from_block = to_block.saturating_sub(window - 1).max(floor);
        let filter = Filter::new()
            .address(token)
            .event_signature(crate::chain::module::IERC20::Transfer::SIGNATURE_HASH)
            .from_block(from_block)
            .to_block(to_block);
        let logs = match provider.get_logs(&filter).await {
            Ok(l) => l,
            Err(e) => {
                last_err = format!("get_logs [{from_block}, {to_block}]: {e}");
                if window > HOLDER_WINDOW_MIN {
                    window = (window / 2).max(HOLDER_WINDOW_MIN);
                    continue; // same to_block, narrower window
                }
                return Err(format!(
                    "Transfer log scan for {token:?} failed at the minimum {HOLDER_WINDOW_MIN}-block window: {last_err}"
                ));
            }
        };
        seen_any_log |= !logs.is_empty();

        // Candidate -> its largest single transfer in this window, deduped.
        let mut best: std::collections::BTreeMap<Address, U256> = Default::default();
        for log in &logs {
            let Ok(ev) = log.log_decode::<crate::chain::module::IERC20::Transfer>() else {
                continue;
            };
            let d = ev.inner.data;
            // Never the account being funded, and never the zero address.
            if d.to == to || d.to == Address::ZERO {
                continue;
            }
            let slot = best.entry(d.to).or_insert(U256::ZERO);
            if d.value > *slot {
                *slot = d.value;
            }
        }
        let mut candidates: Vec<(Address, U256)> = best.into_iter().collect();
        candidates.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
        for (holder, _) in candidates.iter().take(25) {
            match erc20.balanceOf(*holder).call().await {
                Ok(bal) if bal >= amount => return Ok(*holder),
                Ok(_) => probed += 1,
                // A balanceOf that will not answer says nothing about this
                // holder; move on rather than count it as insufficient.
                Err(_) => continue,
            }
        }
        if from_block == floor {
            break;
        }
        to_block = from_block.saturating_sub(1);
    }

    if !seen_any_log {
        return Err(format!(
            "no Transfer events for {token:?} in the last {HOLDER_SCAN_BLOCKS} blocks — no holder to fund from{}",
            if last_err.is_empty() {
                String::new()
            } else {
                format!(" (last error: {last_err})")
            }
        ));
    }
    Err(format!(
        "no holder among the {probed} probed over {HOLDER_SCAN_BLOCKS} blocks covers {amount} of \
         {token:?}; v1 does not split a transfer across holders"
    ))
}

/// Deal `amount` of `token` to `to` on the fork.
///
/// `anvil_dealERC20` first, since it is one call and works for ordinary
/// tokens. It cannot work for some (Base USDC packs the blacklist flag into
/// the balance word, so Anvil's slot probe cannot verify its write), so the
/// fallback impersonates a current holder and has it `transfer`, which is
/// layout-independent. When neither path can fund, the caller records
/// `unverified`.
async fn deal(
    provider: &DynProvider<alloy::network::Ethereum>,
    token: Address,
    to: Address,
    amount: U256,
) -> Result<(), String> {
    if provider
        .raw_request::<_, serde_json::Value>("anvil_dealERC20".into(), (token, to, amount))
        .await
        .is_ok()
    {
        return Ok(());
    }
    let holder = find_holder(provider, token, to, amount).await?;

    // Impersonation is process-global on the fork, so it is released on every
    // exit path below.
    let stop = |p: &DynProvider<alloy::network::Ethereum>| {
        let p = p.clone();
        async move {
            let _ = p
                .raw_request::<_, serde_json::Value>(
                    "anvil_stopImpersonatingAccount".into(),
                    (holder,),
                )
                .await;
        }
    };
    for (method, params) in [
        (
            "anvil_impersonateAccount",
            serde_json::json!([format!("{holder:?}")]),
        ),
        (
            "anvil_setBalance",
            serde_json::json!([format!("{holder:?}"), "0xde0b6b3a7640000"]), // 1 ether for gas
        ),
    ] {
        if let Err(e) = provider
            .raw_request::<_, serde_json::Value>(method.into(), params)
            .await
        {
            stop(provider).await;
            return Err(format!("{method} for holder {holder:?}: {e}"));
        }
    }
    let data = crate::chain::module::IERC20::transferCall { to, amount }.abi_encode();
    let mut ev = PreflightEvidence::default();
    let sent = send_as(provider, holder, token, data, &mut ev).await;
    stop(provider).await;
    match sent {
        Sent::Ok => Ok(()),
        Sent::Reverted(r) => Err(format!(
            "holder {holder:?} transfer of {amount} {token:?} reverted: {r}"
        )),
        Sent::Infra(r) => Err(format!(
            "holder {holder:?} transfer of {amount} {token:?} could not be sent: {r}"
        )),
        // Dealing test funds is harness setup, not a position verdict; an
        // unstable transfer is an infrastructure failure.
        Sent::Instability(r) => Err(format!(
            "holder {holder:?} transfer of {amount} {token:?} was not reproducible: {r}"
        )),
    }
}

alloy::sol! {
    #[sol(rpc)]
    interface ISafeModules {
        function isModuleEnabled(address module) external view returns (bool);
        function enableModule(address module) external;
    }
}

/// Make the fork model the post-batch world.
///
/// At real execution time the module is enabled (the onboarding batch's first
/// call is `Safe.enableModule`), so probing the pre-batch world would test a
/// state that will not exist. If the module is not enabled on the fork's Safe,
/// impersonate the Safe and have it call `enableModule` on itself, on
/// fork-local state only. Returns whether the module was already enabled; an
/// error means the post-batch world could not be modelled, and the caller
/// reports `unverified`, never `inoperable`.
pub async fn ensure_module_enabled_on_fork(
    provider: &DynProvider<alloy::network::Ethereum>,
    safe: Address,
    module: Address,
) -> Result<bool, String> {
    let s = ISafeModules::new(safe, provider);
    match s.isModuleEnabled(module).call().await {
        Ok(true) => return Ok(true),
        Ok(false) => {}
        Err(e) => return Err(format!("isModuleEnabled unreadable on the fork: {e}")),
    }
    for (method, params) in [
        (
            "anvil_impersonateAccount",
            serde_json::json!([format!("{safe:?}")]),
        ),
        (
            "anvil_setBalance",
            serde_json::json!([format!("{safe:?}"), "0xde0b6b3a7640000"]),
        ),
    ] {
        provider
            .raw_request::<_, serde_json::Value>(method.into(), params)
            .await
            .map_err(|e| format!("{method} for the Safe: {e}"))?;
    }
    let data = ISafeModules::enableModuleCall { module }.abi_encode();
    let mut ev = PreflightEvidence::default();
    let sent = send_as(provider, safe, safe, data, &mut ev).await;
    let _ = provider
        .raw_request::<_, serde_json::Value>(
            "anvil_stopImpersonatingAccount".into(),
            (format!("{safe:?}"),),
        )
        .await;
    match sent {
        Sent::Ok => {}
        Sent::Reverted(r) => return Err(format!("Safe.enableModule reverted on the fork: {r}")),
        Sent::Infra(r) | Sent::Instability(r) => {
            return Err(format!(
                "Safe.enableModule could not be sent on the fork: {r}"
            ));
        }
    }
    match s.isModuleEnabled(module).call().await {
        Ok(true) => Ok(false),
        Ok(false) => Err("enableModule sent but isModuleEnabled still false on the fork".into()),
        Err(e) => Err(format!("isModuleEnabled unreadable after enabling: {e}")),
    }
}

/// Run the deep test for every position under the (already-applied) new root.
/// `existing` = kept position ids; everything else counts as new.
pub async fn fork_test_positions(
    fork_url: &str,
    module: Address,
    safe: Address,
    operator: Option<Address>,
    lib: &InstructionLibrary,
    existing: &BTreeSet<String>,
    // `Some(set)` = probe ONLY these position ids; the rest report
    // `unverified` / `probe_disabled (scoped out)`. `None` = probe everything.
    probe_scope: Option<&BTreeSet<String>>,
) -> Vec<PositionTest> {
    let mut out = Vec::new();
    let Some(operator) = operator else {
        return vec![PositionTest::new(
            "*",
            "unverified",
            "no operator configured — management-path tests need the operator identity".into(),
        )];
    };
    let Ok(url) = fork_url.parse::<reqwest::Url>() else {
        return vec![PositionTest::new("*", "unverified", "bad fork url".into())];
    };
    let provider = ProviderBuilder::new().connect_http(url).erased();
    // Model the post-batch world before probing anything: a pre-batch fork
    // reports GS104 for every position. Failure here is `unverified` for
    // everything, never `inoperable`.
    if let Err(e) = ensure_module_enabled_on_fork(&provider, safe, module).await {
        return vec![PositionTest::new(
            "*",
            "unverified",
            format!(
                "could not model the post-batch world on the fork ({e}) — operability is NOT \
                 testable in the pre-batch state, and untestable is not inoperable"
            ),
        )];
    }
    // Operator sends state-changing calls on the fork: impersonate + gas.
    for (method, arg) in [
        ("anvil_impersonateAccount", operator),
        ("anvil_setBalance", operator),
    ] {
        let res = if method == "anvil_setBalance" {
            provider
                .raw_request::<_, serde_json::Value>(
                    method.into(),
                    (arg, U256::from(10u64).pow(U256::from(19u64))),
                )
                .await
                .map(|_| ())
        } else {
            provider
                .raw_request::<_, serde_json::Value>(method.into(), (arg,))
                .await
                .map(|_| ())
        };
        if let Err(e) = res {
            return vec![PositionTest::new(
                "*",
                "unverified",
                format!(
                    "could not impersonate the operator on the fork ({method}: {e}) — \
                     operability not tested"
                ),
            )];
        }
    }

    // Group actions by position id.
    let mut pids: BTreeSet<String> = BTreeSet::new();
    for a in lib.iter() {
        pids.insert(a.instruction.position_id.to_string());
    }
    for pid in pids {
        if let Some(scope) = probe_scope
            && !scope.contains(&pid)
        {
            out.extend(disabled_probe_results(
                std::iter::once(pid.as_str()),
                "scoped out by probe_positions",
            ));
            continue;
        }
        let actions: Vec<&crate::instructions::Action> = lib
            .iter()
            .filter(|a| {
                a.instruction.position_id.to_string() == pid && a.kind == ActionKind::Management
            })
            .collect();
        let open = actions
            .iter()
            .find(|a| is_open(&a.action) && a.params.len() == 1);
        let close = actions
            .iter()
            .find(|a| is_close(&a.action) && a.params.len() == 1);
        let is_new = !existing.contains(&pid);
        let input_token = actions
            .first()
            .and_then(|a| a.instruction.affected_tokens.first().copied());

        // Nominal unit from the input token's decimals (default 1e6).
        let unit = match input_token {
            Some(t) => match crate::packages::audit::probe(&provider, t, "decimals()", &[]).await {
                crate::packages::audit::ProbeAnswer::Responds(b) if b.len() >= 32 => {
                    let d = u64::from(b[31].min(30));
                    U256::from(10u64).pow(U256::from(d))
                }
                _ => U256::from(1_000_000u64),
            },
            None => U256::from(1_000_000u64),
        };

        if is_new {
            let (Some(open), Some(close)) = (open, close) else {
                out.push(PositionTest::new(pid, "unverified", "no single-amount open/close management pair recognized — operability not provable here".into()));
                continue;
            };
            let Some(token) = input_token else {
                out.push(PositionTest::new(
                    pid,
                    "unverified",
                    "no input token to deal".into(),
                ));
                continue;
            };
            if let Err(e) = deal(&provider, token, safe, unit * U256::from(4u64)).await {
                out.push(PositionTest::new(
                    pid,
                    "unverified",
                    format!(
                        "could not fund the fork Safe with the input token — {e}; open/close not \
                         tested"
                    ),
                ));
                continue;
            }
            // The open+close pair is one probe: a position is operable when it
            // can be entered and exited, so both legs run inside a single
            // isolated attempt and the pair is what gets repeated.
            let (sent, ev) = probe_repeatedly(&provider, || async {
                match manage(&provider, module, operator, lib, open, &unit).await {
                    Err(e) => (Sent::Infra(e), PreflightEvidence::default()),
                    Ok((Sent::Ok, _)) => {
                        let half = unit / U256::from(2u64);
                        match manage(&provider, module, operator, lib, close, &half).await {
                            Err(e) => (
                                Sent::Infra(format!("close: {e}")),
                                PreflightEvidence::default(),
                            ),
                            Ok((s, ev)) => match s {
                                Sent::Ok => (Sent::Ok, ev),
                                Sent::Reverted(r) => {
                                    (Sent::Reverted(format!("opens but CLOSE reverts: {r}")), ev)
                                }
                                Sent::Instability(d) => {
                                    (Sent::Instability(format!("close leg: {d}")), ev)
                                }
                                Sent::Infra(e) => (Sent::Infra(format!("close: {e}")), ev),
                            },
                        }
                    }
                    Ok((s, ev)) => match s {
                        Sent::Reverted(r) => {
                            (Sent::Reverted(format!("OPEN (deposit) reverts: {r}")), ev)
                        }
                        Sent::Instability(d) => (Sent::Instability(format!("open leg: {d}")), ev),
                        other => (other, ev),
                    },
                }
            })
            .await;

            out.push(match sent {
                Sent::Ok => PositionTest::new(
                    pid,
                    "operable",
                    "open (deposit) + close (withdraw) both succeed on the fork".into(),
                ),
                // Infra is not a defect: the position is not blocked.
                Sent::Instability(d) => PositionTest::new(
                    pid,
                    STATUS_INSTABILITY,
                    format!(
                        "operability could not be established reliably: {d}. This is NOT a \
                         property of the position and must not be recorded as one — re-run the \
                         composition, and if it persists the fork provider is the suspect."
                    ),
                )
                .with_evidence(ev),
                Sent::Reverted(r) if is_module_not_enabled(&r) => {
                    // Pre-batch world, not a position verdict.
                    module_not_enabled_result(&pid, &r).with_evidence(ev)
                }
                Sent::Reverted(r) => {
                    let exit_failed = r.contains("CLOSE reverts");
                    let t = PositionTest::new(
                        pid,
                        classify_revert(true),
                        format!(
                            "{r} — reproduced on all {PROBE_ATTEMPTS} isolated attempts, so this \
                             is the position, not the harness; a new position you cannot operate"
                        ),
                    )
                    .with_evidence(ev);
                    if exit_failed { t.exit_leg() } else { t }
                }
                Sent::Infra(e) => PositionTest::new(pid, "unverified", format!("open/close: {e}"))
                    .with_evidence(ev),
            });
        } else {
            // Existing: nominal close attempt; a revert is a warning with the
            // venue condition surfaced (never a block, since funds are there).
            let Some(close) = close else {
                out.push(PositionTest::new(
                    pid,
                    "unverified",
                    "no close action recognized".into(),
                ));
                continue;
            };
            // Repeated and isolated like the new-position path, since a flaky
            // "cannot exit" on an existing position is the costliest false
            // alarm.
            let (sent, ev) = probe_repeatedly(&provider, || async {
                match manage(&provider, module, operator, lib, close, &unit).await {
                    Err(e) => (Sent::Infra(e), PreflightEvidence::default()),
                    Ok(pair) => pair,
                }
            })
            .await;

            match sent {
                Sent::Ok => out.push(PositionTest::new(
                    pid,
                    "operable",
                    "nominal withdraw succeeds on the fork".into(),
                )),
                Sent::Instability(d) => out.push(
                    PositionTest::new(
                        pid,
                        STATUS_INSTABILITY,
                        format!(
                            "exitability could not be established reliably: {d}. NOT a finding \
                             about this position — do not act on it as if the funds were stuck."
                        ),
                    )
                    .with_evidence(ev),
                ),
                Sent::Reverted(r) if is_module_not_enabled(&r) => {
                    // Pre-batch world, not an exit-liquidity fact.
                    out.push(module_not_enabled_result(&pid, &r).with_evidence(ev))
                }
                Sent::Reverted(r) => {
                    // Surface the venue's own limit when readable.
                    let max_w = match actions
                        .first()
                        .and_then(|a| a.instruction.position_tokens.first().copied())
                    {
                        Some(vault) => match crate::packages::audit::probe(
                            &provider,
                            vault,
                            "maxWithdraw(address)",
                            &[format!("{safe:?}")],
                        )
                        .await
                        {
                            crate::packages::audit::ProbeAnswer::Responds(b) if b.len() >= 32 => {
                                format!(
                                    "; vault maxWithdraw(safe) = {}",
                                    U256::from_be_slice(&b[..32])
                                )
                            }
                            _ => String::new(),
                        },
                        None => String::new(),
                    };
                    out.push(
                        PositionTest::new(
                            pid,
                            classify_revert(false),
                            format!(
                                "existing position cannot exit RIGHT NOW: {r}{max_w} — reproduced \
                                 on all {PROBE_ATTEMPTS} attempts; exit liquidity is a \
                                 time-varying venue condition, monitor before relying on it"
                            ),
                        )
                        .with_evidence(ev)
                        .exit_leg(),
                    );
                }
                Sent::Infra(e) => out.push(
                    PositionTest::new(pid, "unverified", format!("withdraw test: {e}"))
                        .with_evidence(ev),
                ),
            }
        }
    }
    let _ = provider
        .raw_request::<_, serde_json::Value>("anvil_stopImpersonatingAccount".into(), (operator,))
        .await;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm_no_reason(target: &str) -> crate::writes::DecodedError {
        crate::writes::DecodedError {
            code: crate::step_reason::FAILED_STEP_CODE.into(),
            selector: "0x".into(),
            explanation: "Weiroll command #1 reverted calling X: the contract refused without \
                          giving a reason"
                .into(),
            remediation: None,
            raw: "0x".into(),
            known: true,
            details: Some(serde_json::json!({
                "command_index": "1",
                "target": target,
                "inner_message": "the contract refused without giving a reason",
                "reason_given": false,
            })),
        }
    }

    fn frame(context: &str, output: Vec<u8>) -> crate::writes::trace::FailingFrame {
        crate::writes::trace::FailingFrame {
            depth: 3,
            call_type: "DELEGATECALL".into(),
            to: "0x00000000000000000000000000000000000000ee".into(),
            output,
            revert_reason: None,
            context: context.into(),
            path: vec![],
        }
    }

    /// A market that refuses with its own error (a frozen reserve, a full
    /// supply cap) reads as closed, not as "refused without a reason".
    #[test]
    fn a_market_refusing_with_its_own_error_reads_as_closed() {
        let pool = "0xA238Dd80C259a72e81d7e4664a9801593F98d1c5";
        let d = vm_no_reason(pool);
        let r = market_closed_reason(
            &d,
            &frame(&pool.to_lowercase(), vec![0x6d, 0x30, 0x5c, 0x7e]),
        )
        .expect("the market refused");
        assert_eq!(
            r,
            "the market is closed to this right now (for example frozen, full or paused): it \
             refused with its own error 0x6d305c7e"
        );
        assert!(!r.contains("without"));
        // An empty revert, or one from another contract (the token), stays.
        assert!(market_closed_reason(&d, &frame(pool, vec![])).is_none());
        assert!(
            market_closed_reason(
                &d,
                &frame(
                    "0x00000000000000000000000000000000000000aa",
                    vec![1, 2, 3, 4]
                )
            )
            .is_none()
        );
        // A string reason or a panic is not the market's own error.
        assert!(market_closed_reason(&d, &frame(pool, vec![0x08, 0xc3, 0x79, 0xa0, 0])).is_none());
        assert!(market_closed_reason(&d, &frame(pool, vec![0x4e, 0x48, 0x7b, 0x71, 0])).is_none());
        // A step that gave its own reason is never re-read.
        let mut given = vm_no_reason(pool);
        given.details.as_mut().unwrap()["reason_given"] = serde_json::json!(true);
        assert!(market_closed_reason(&given, &frame(pool, vec![1, 2, 3, 4])).is_none());
        assert!(no_reason_given(&d) && !no_reason_given(&given));
    }

    /// New-position reverts block, existing ones warn.
    #[test]
    fn revert_classification_new_blocks_existing_warns() {
        assert_eq!(classify_revert(true), "blocked");
        assert_eq!(classify_revert(false), "warn");
        assert!(is_open("add_collateral") && is_open("deposit") && !is_open("withdraw_collateral"));
        assert!(
            is_close("withdraw_collateral") && is_close("redeem") && !is_close("add_collateral")
        );
    }

    /// A module-not-enabled revert is diagnostic: it reports `unverified` with
    /// its own reason, never `blocked`/`warn`, so `accept_inoperable` is never
    /// the way past it.
    #[test]
    fn gs104_is_unverifiable_never_a_verdict() {
        assert!(is_module_not_enabled("[revert_string] Revert: GS104"));
        assert!(!is_module_not_enabled("[revert_string] Revert: GS013"));
        let t = module_not_enabled_result("171525", "open (deposit) leg");
        assert_eq!(t.status, "unverified");
        assert!(
            t.detail.contains("PRE-batch world") && t.detail.contains("GS104"),
            "{}",
            t.detail
        );
        assert!(
            !t.is_position_verdict(),
            "GS104 must never persist as a statement about the position"
        );
    }

    /// `deal` funds an account with real Base USDC on a fork.
    ///
    /// `anvil_dealERC20` fails on this token (Circle's `FiatTokenV2_2` packs
    /// the blacklist flag into the balance word), so a mintable mock would not
    /// exercise the fallback. Asserts that `balanceOf(to)` increased by exactly
    /// `amount`.
    ///
    /// Needs anvil + a Base RPC, so it is ignored by default:
    ///   ORBIT_E2E_RPC_BASE=<url> cargo test --features write \
    ///     deal_funds_real_base_usdc -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "requires anvil and a Base RPC"]
    async fn deal_funds_real_base_usdc() {
        use alloy::node_bindings::Anvil;

        const USDC_BASE: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
        let fork_rpc = std::env::var("ORBIT_E2E_RPC_BASE")
            .unwrap_or_else(|_| "https://mainnet.base.org".to_string());
        let anvil = Anvil::new()
            .fork(&fork_rpc)
            .try_spawn()
            .expect("anvil spawn (foundry installed?)");
        let provider = ProviderBuilder::new()
            .connect_http(anvil.endpoint().parse().unwrap())
            .erased();

        let token: Address = USDC_BASE.parse().unwrap();
        // An address with no special role — funding must not depend on who.
        let to = Address::repeat_byte(0x42);
        let amount = U256::from(1_000_000_000u64); // 1,000 USDC (6dp)
        let erc20 = crate::chain::module::IERC20::new(token, &provider);
        let before = erc20.balanceOf(to).call().await.expect("balanceOf before");

        // Confirm the premise this fallback exists for: if the cheat ever
        // starts working on this token, the fast path takes over.
        let cheat = provider
            .raw_request::<_, serde_json::Value>("anvil_dealERC20".into(), (token, to, amount))
            .await;
        println!("anvil_dealERC20 on Base USDC -> {cheat:?}");

        deal(&provider, token, to, amount)
            .await
            .expect("deal must fund real Base USDC");

        let after = erc20.balanceOf(to).call().await.expect("balanceOf after");
        assert_eq!(
            after - before,
            amount,
            "balance must increase by EXACTLY the amount dealt (before {before}, after {after})"
        );
        println!("USDC {to:?}: {before} -> {after} (+{amount})");
    }
}

/// The results a composition reports when its probe was disabled
/// (`probe=false`) or a position was scoped out (`probe_positions`).
///
/// A skipped probe is `unverified` with reason `probe_disabled`, never
/// `operable`; the publish gate and the e2e read this distinction back.
pub fn disabled_probe_results<'a>(
    position_ids: impl Iterator<Item = &'a str>,
    why: &str,
) -> Vec<PositionTest> {
    position_ids
        .map(|pid| {
            PositionTest::new(
                pid,
                "unverified",
                format!(
                    "probe_disabled: operability was NOT tested ({why}) — this is a skipped \
                     check, not a passed one; run compose_root with the probe enabled before \
                     relying on these positions"
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod disabled_probe_tests {
    use super::*;

    /// A skipped probe is never `operable`, is not a position verdict, and says
    /// why.

    #[test]
    fn a_skipped_probe_is_never_operable_and_says_so() {
        let out = disabled_probe_results(["p-a", "p-b"].into_iter(), "probe=false");
        assert_eq!(out.len(), 2);
        for t in &out {
            assert_eq!(t.status, "unverified", "never operable, never blocked");
            assert!(
                t.detail.contains("probe_disabled"),
                "the reason must be machine-findable: {}",
                t.detail
            );
            assert!(
                !t.is_position_verdict(),
                "a skipped check is not a finding about the position"
            );
        }
    }
}
