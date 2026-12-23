//! Explicitly reviewed operator-native guardian funding. This separate signing
//! path can only send a bounded native amount to the configured guardian EOA.
//! It never spends Safe assets or borrows the Safe's module authority.
// Used by this file's `#[cfg(test)]` submodules via `use super::*`, which the
// unused-import lint does not see through for an anonymous trait import.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use crate::{pipeline::PipelineCtx, watchdog_settings::Identity, writes::nonce_slot};
use alloy::{
    consensus::{Transaction, TxEnvelope, transaction::SignerRecoverable},
    eips::{Decodable2718, Encodable2718},
    network::TransactionBuilder,
    primitives::{Address, B256, Bytes, TxKind, U256},
    providers::{Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;
const TRANSFER_GAS: u64 = super::protection_budget::NATIVE_TRANSFER_GAS;
const QUOTE_SECONDS: i64 = 300;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub identity: Identity,
    pub module: Address,
    pub operator: Address,
    pub guardian: Address,
    pub chain: String,
    pub native_symbol: String,
    pub amount_raw: U256,
    pub guardian_balance_raw: U256,
    pub guardian_reserve_raw: U256,
    pub operator_balance_raw: U256,
    pub operator_reserve_raw: U256,
    pub fee_budget_raw: U256,
    pub operator_required_raw: U256,
    pub operator_shortfall_raw: U256,
    /// Conservative reviewed ceiling; never the bid for a new plan.
    pub gas_price: u128,
    /// The price the amount was worked out at: the price read, or the reviewed plan's own when
    /// that is higher, never past the ceiling. The send judges the amount at it again, so gas
    /// easing after the review doesn't turn the same plan into one that needs less.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_bid: Option<u128>,
    /// The price read when this plan was observed. Never saved: a loaded plan has none (0).
    #[serde(skip)]
    pub price_now: u128,
    pub issued_at: i64,
    pub expires_at: i64,
    /// The most this plan's consent covers sending if gas rises before
    /// it is sent — the same five-pause reserve priced at the reviewed gas
    /// ceiling ([`Plan::gas_price`]) instead of the current price, less the
    /// guardian's balance. Disclosed with the plan; `None` when nothing is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_cap_raw: Option<U256>,
}
impl Plan {
    /// The guardian's level at the price just read, from the shared producer the watchdog and
    /// `verify_setup` read. A saved plan has no such price, and reads as unable to pause.
    pub fn guardian_level(&self) -> crate::setup::GasReserve {
        crate::setup::guardian_reserve(self.guardian_balance_raw, self.price_now)
    }
    /// Would sending this reviewed plan now need more than it was reviewed
    /// for? `fresh` is observed under the reviewed ceiling; `bid` is the
    /// reviewed bid. The one test both `execute` and protection use.
    /// Set when the agent wallet can no longer pay this reviewed amount, its fee
    /// and its own reserve, but can pay the fresh observation, which needs
    /// less (headroom fell back to plain funding): refresh under the same
    /// approval instead of asking the user to fund the agent wallet. When
    /// even plain funding does not fit, the funding step stays.
    /// The agent wallet's reserve is priced at this plan's reviewed ceiling,
    /// so spending during the quote can't leave
    /// it below that reserve.
    pub(crate) fn falls_back_under(&self, fresh: &Plan) -> bool {
        let reserve = fresh.operator_reserve_raw.max(crate::setup::gas_floor_wei(
            crate::setup::GasRole::Operator,
            self.gas_price,
        ));
        fresh.amount_raw < self.amount_raw
            && fresh.operator_shortfall_raw.is_zero()
            && self
                .amount_raw
                .checked_add(self.fee_budget_raw)
                .and_then(|v| v.checked_add(reserve))
                .is_none_or(|needed| fresh.operator_balance_raw < needed)
    }
    /// Today's price is judged against the reviewed ceiling, not the bid: the
    /// transfer is priced from today's fees within that ceiling ([`priced`]),
    /// so gas moving within it changes nothing the owner approved.
    pub(crate) fn needs_more_than(&self, fresh: &Plan) -> bool {
        fresh.amount_raw > self.amount_raw
            || fresh.gas_bid.is_none_or(|price| price > self.gas_price)
            || fresh.gas_price > self.gas_price
            || fresh.fee_budget_raw > self.fee_budget_raw
    }
}
/// The amount to send and its cap, both the guardian's full reserve priced
/// at the plan's `ceiling` (twice the observed price, never past a reviewed
/// ceiling) less its balance. Both are zero when the
/// guardian already holds its full reserve at `price`. Exposed so the
/// watchdog can check it agrees with the plan.
///
/// # Headroom
///
/// The target is the guardian's reserve priced at the plan's own reviewed ceiling rather than
/// the current price: twice the observed price, the existing rule in [`observe`], already
/// disclosed as the plan's funding cap and covered by the same approval. The guardian ends
/// with room for gas to double before it is under its reserve again, and a top-up is still
/// offered only once it is under that reserve.
pub fn funding_amounts(balance: U256, price: u128, ceiling: u128) -> (U256, U256) {
    funding_amounts_judged(balance, price, price, ceiling)
}

/// [`funding_amounts`] with whether a top-up is due judged at `judged`
/// ([`crate::setup::top_up_price`]) while the amount stays priced from
/// today's `price` and `ceiling`, so a cap that falls with gas still falls.
pub(crate) fn funding_amounts_judged(
    balance: U256,
    judged: u128,
    price: u128,
    ceiling: u128,
) -> (U256, U256) {
    use crate::setup::{GasReserve, GasRole, gas_floor_wei, guardian_reserve};
    if guardian_reserve(balance, judged) == GasReserve::Funded {
        return (U256::ZERO, U256::ZERO);
    }
    let target = gas_floor_wei(GasRole::Guardian, ceiling.max(price)).saturating_sub(balance);
    (target, target)
}

/// What the agent wallet sends: the headroom `target` when it can pay that
/// and the fee and still keep its own action reserve priced at the SAME
/// reviewed ceiling (`operator_reserve_at_ceiling`), so it keeps
/// its reserve through the same doubling of gas the guardian gets; otherwise
/// the reserve at the current price (`spot`). Headroom never
/// asks the user to fund the agent wallet more than plain funding would,
/// and never leaves the agent wallet on its own alarm line.
pub(crate) fn affordable_amount(
    target: U256,
    spot: U256,
    fee: U256,
    operator_reserve_at_ceiling: U256,
    operator_balance: U256,
) -> U256 {
    let needed = target
        .checked_add(fee)
        .and_then(|v| v.checked_add(operator_reserve_at_ceiling));
    if needed.is_some_and(|needed| needed <= operator_balance) {
        target
    } else {
        spot.min(target)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    nonce: u64,
    tx_hash: B256,
    signed_raw: Bytes,
    broadcasts: u8,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    plan: Plan,
    /// The transfer sent last.
    attempt: Option<Attempt>,
    /// Earlier attempts at the same nonce that [`attempt`](Record::attempt) replaced, oldest
    /// first. Any of them may still be the one that is mined. Absent in records saved before
    /// replacement existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaced: Vec<Attempt>,
}
/// How many times one transfer may be signed again. Each replacement is the network's
/// replacement step above the last and within the reviewed ceiling, so this is never reached
/// in practice; it only bounds the saved record.
const MAX_REPLACEMENTS: usize = 8;

/// What a transfer is signed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fees {
    /// A network without a base fee: one gas price.
    Legacy(u128),
    /// A fee cap with room for the base fee to rise, and the tip.
    Eip1559 { max_fee: u128, tip: u128 },
}
impl Fees {
    fn cap(self) -> u128 {
        match self {
            Fees::Legacy(price) => price,
            Fees::Eip1559 { max_fee, .. } => max_fee,
        }
    }
    fn tip(self) -> u128 {
        match self {
            Fees::Legacy(price) => price,
            Fees::Eip1559 { tip, .. } => tip,
        }
    }
}
/// Today's fees: the network's gas price, and the next block's base fee where it has one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Network {
    pub price: u128,
    pub base_fee: Option<u128>,
    /// The tip the network suggests (only read with a base fee).
    pub tip: u128,
}
impl Network {
    /// The least a transaction must offer to be included now.
    fn floor(self) -> u128 {
        self.base_fee.unwrap_or(self.price)
    }
}
async fn network(provider: &crate::chain::RootProvider) -> Result<Network> {
    let price = provider
        .get_gas_price()
        .await
        .map_err(|_| "Native gas price is unavailable")?;
    let base_fee = provider
        .get_fee_history(1, alloy::eips::BlockNumberOrTag::Latest, &[])
        .await
        .ok()
        .and_then(|h| h.next_block_base_fee())
        .filter(|b| *b > 0);
    let tip = match base_fee {
        Some(base) => provider
            .get_max_priority_fee_per_gas()
            .await
            .unwrap_or_else(|_| price.saturating_sub(base)),
        None => 0,
    };
    Ok(Network {
        price,
        base_fee,
        tip,
    })
}
/// The transfer's fees from today's network, never above `ceiling` (the reviewed ceiling the
/// owner's approval covers) and never below what is included now. With a base fee: a type-2
/// fee cap of twice the base fee plus the tip, as wallets price it, capped at the ceiling;
/// without one: today's price plus one block's largest base-fee step (an eighth), capped at
/// the ceiling. `None` when today's fees are already past the ceiling.
pub(crate) fn priced(network: Network, ceiling: u128) -> Option<Fees> {
    if network.price == 0 || network.floor() > ceiling {
        return None;
    }
    Some(match network.base_fee {
        Some(base) => {
            let max_fee = base
                .saturating_mul(2)
                .saturating_add(network.tip)
                .min(ceiling);
            Fees::Eip1559 {
                max_fee,
                tip: network.tip.min(max_fee - base),
            }
        }
        None => Fees::Legacy(crate::writes::operator_native::with_headroom(
            network.price,
            ceiling,
        )),
    })
}
/// The fees that replace a saved attempt at `old`: at least today's ([`priced`]) and at least
/// the network's replacement step (a tenth) above the old fee cap and tip, which nodes require
/// before they accept a transaction at the same nonce. `None` when that would pass the ceiling.
pub(crate) fn replacement(old: Fees, fresh: Fees, ceiling: u128) -> Option<Fees> {
    let step = |v: u128| v.saturating_add(v.div_ceil(10));
    let fees = match fresh {
        Fees::Legacy(price) => Fees::Legacy(price.max(step(old.cap())).max(step(old.tip()))),
        Fees::Eip1559 { max_fee, tip } => Fees::Eip1559 {
            max_fee: max_fee.max(step(old.cap())),
            tip: tip.max(step(old.tip())),
        },
    };
    (fees.cap() <= ceiling && fees.tip() <= fees.cap()).then_some(fees)
}
fn fees_of(attempt: &Attempt) -> Option<Fees> {
    match TxEnvelope::decode_2718(&mut attempt.signed_raw.as_ref()).ok()? {
        TxEnvelope::Legacy(tx) => Some(Fees::Legacy(tx.tx().gas_price)),
        TxEnvelope::Eip1559(tx) => Some(Fees::Eip1559 {
            max_fee: tx.tx().max_fee_per_gas,
            tip: tx.tx().max_priority_fee_per_gas,
        }),
        _ => None,
    }
}
/// Can the saved attempt still be included at today's fees?
fn includable(attempt: &Attempt, network: Network) -> Result<bool> {
    let fees = fees_of(attempt).ok_or("Saved funding transaction is invalid")?;
    Ok(fees.cap() >= network.floor())
}
/// Every saved attempt, the last sent first.
fn attempts(record: &Record) -> impl Iterator<Item = &Attempt> {
    record.attempt.iter().chain(record.replaced.iter().rev())
}
/// The saved attempt that was mined, with its receipt: whichever one it is.
async fn mined(
    provider: &crate::chain::RootProvider,
    record: &Record,
) -> Result<Option<(Attempt, alloy::rpc::types::TransactionReceipt)>> {
    for attempt in attempts(record) {
        let Some(receipt) = provider
            .get_transaction_receipt(attempt.tx_hash)
            .await
            .map_err(|_| "Guardian funding receipt is unavailable")?
        else {
            continue;
        };
        if receipt.transaction_hash != attempt.tx_hash
            || receipt.block_hash.is_none()
            || receipt.block_number.is_none()
        {
            return Err("Guardian funding receipt identity is incomplete".into());
        }
        return Ok(Some((attempt.clone(), receipt)));
    }
    Ok(None)
}
/// This plan's ledger row id.
fn row_id(id: B256) -> String {
    format!("guardian-funding:{id}")
}
/// The status while another unresolved Orbit send holds this transfer's nonce: nothing is
/// sent until it settles.
pub(crate) const WAITING_ON_ANOTHER_SEND: &str = "waiting_on_another_send";
/// Whether the node holds one of the saved attempts pending (known, not yet in a block).
async fn pending_on_node(provider: &crate::chain::RootProvider, record: &Record) -> Result<bool> {
    for attempt in attempts(record) {
        let tx: Option<serde_json::Value> = provider
            .raw_request("eth_getTransactionByHash".into(), (attempt.tx_hash,))
            .await
            .map_err(|_| "Guardian funding transaction is unavailable")?;
        if tx.is_some_and(|t| {
            t.get("blockNumber").is_none_or(serde_json::Value::is_null)
                && t.get("hash")
                    .and_then(|h| h.as_str())
                    .and_then(|h| h.parse::<B256>().ok())
                    == Some(attempt.tx_hash)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}
/// How often a saved transfer's bytes are sent without proof that the network lacks them.
const MAX_BROADCASTS: u8 = 3;
/// Where the network says a saved transfer stands while its outcome is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferState {
    /// Proven: every read answered, no saved attempt has a receipt or is known to the network, and
    /// its nonce is still free. Sending the same signed bytes again can't pay twice.
    NotOnNetwork,
    /// The network knows one of the saved attempts.
    OnNetwork,
    /// Neither is proven.
    Unconfirmed,
}
impl TransferState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NotOnNetwork => "not_on_network",
            Self::OnNetwork => "on_network",
            Self::Unconfirmed => "unconfirmed",
        }
    }
}
/// The nonce is read last: an attempt mined between these reads has used it by then.
async fn network_state(
    provider: &crate::chain::RootProvider,
    record: &Record,
) -> Result<TransferState> {
    let Some(attempt) = &record.attempt else {
        return Ok(TransferState::Unconfirmed);
    };
    if mined(provider, record).await?.is_some() {
        return Ok(TransferState::OnNetwork);
    }
    for saved in attempts(record) {
        let known: Option<serde_json::Value> = provider
            .raw_request("eth_getTransactionByHash".into(), (saved.tx_hash,))
            .await
            .map_err(|_| "Guardian funding transaction is unavailable")?;
        if known.is_some() {
            return Ok(TransferState::OnNetwork);
        }
    }
    let next = provider
        .get_transaction_count(record.plan.operator)
        .latest()
        .await
        .map_err(|_| "Operator nonce unavailable")?;
    Ok(if next > attempt.nonce {
        TransferState::Unconfirmed
    } else {
        TransferState::NotOnNetwork
    })
}
/// [`network_state`] of a saved plan, on the network it was reviewed for. A read that fails is
/// [`TransferState::Unconfirmed`], never "not there".
pub(crate) async fn transfer_state(ctx: &PipelineCtx, id: B256) -> TransferState {
    let read = async {
        let record = load(&ctx.settings.state_dir(), id)?;
        let provider = ctx
            .providers
            .get(&record.plan.chain)
            .map_err(|_| "Funding RPC is unavailable")?;
        if provider
            .get_chain_id()
            .await
            .map_err(|_| "Funding RPC identity is unavailable")?
            != record.plan.identity.expected_chain_id
        {
            return Err("Funding RPC chain mismatch".to_string());
        }
        network_state(provider, &record).await
    };
    read.await.unwrap_or(TransferState::Unconfirmed)
}
/// A node can answer a moment behind the send, so "not there" is shown only after this long.
const SHOWN_AFTER: std::time::Duration = std::time::Duration::from_secs(15);
/// [`transfer_state`] as an answer shows it. The record is saved right before every send, so its
/// file's time is the last send's; a time that can't be read counts as just sent.
pub(crate) async fn shown_transfer_state(ctx: &PipelineCtx, id: B256) -> TransferState {
    let settled = std::fs::metadata(path(&ctx.settings.state_dir(), id))
        .and_then(|m| m.modified())
        .is_ok_and(|sent| sent.elapsed().is_ok_and(|ago| ago >= SHOWN_AFTER));
    match transfer_state(ctx, id).await {
        TransferState::NotOnNetwork if !settled => TransferState::Unconfirmed,
        state => state,
    }
}
/// Test: this plan's last send was longer ago than [`SHOWN_AFTER`].
#[cfg(test)]
pub(crate) fn sent_long_ago(state: &Path, id: B256) {
    std::fs::File::options()
        .write(true)
        .open(path(state, id))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - SHOWN_AFTER * 2)
        .unwrap();
}
/// The answer while another transfer of gas to this guardian is on its way.
pub(crate) const GAS_ON_ITS_WAY: &str = "A gas transfer to the guardian on this network is still on its way. Check it with get_gas_send_status before funding the guardian again.";
/// Today's fees or the guardian's need went past what was reviewed.
pub(crate) const REQUIREMENTS_INCREASED: &str =
    "Guardian funding requirements increased; review a fresh plan";
/// The agent wallet can only pay the plain funding now.
pub(crate) const NEEDS_LESS: &str =
    "Guardian funding now needs less than reviewed; review a fresh plan";
/// How the agent-wallet shortfall refusal begins.
pub(crate) const FUND_OPERATOR: &str = "Fund the operator";

fn directory(state: &Path) -> PathBuf {
    state.join("guardian-funding")
}
fn plan_id(plan: &Plan) -> Result<B256> {
    serde_json::to_vec(plan)
        .map(alloy::primitives::keccak256)
        .map_err(|_| "Could not encode guardian funding plan".into())
}
fn path(state: &Path, id: B256) -> PathBuf {
    directory(state).join(format!("{id:x}.json"))
}
fn save(state: &Path, id: B256, record: &Record) -> Result<()> {
    if id.is_zero() {
        return Err(NO_SUCH_PLAN.into());
    }
    if plan_id(&record.plan)? != id {
        return Err("Guardian funding plan identity changed".into());
    }
    let bytes =
        serde_json::to_vec(record).map_err(|_| "Could not encode guardian funding record")?;
    persist_bytes(&path(state, id), &bytes)
}
fn sync_directory(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Could not sync guardian funding directory")?;
    Ok(())
}
fn persist_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::watchdog_config::save(path, bytes)?;
    sync_directory(path.parent().ok_or("Invalid funding record path")?)
}

/// Said when no plan is saved under the id given: the zero id, or one Orbit never saved (#250).
pub(crate) const NO_SUCH_PLAN: &str = "No guardian funding plan is saved under this plan_id. Pass the plan_id prepare_operator_guardian_funding returned, or prepare a new plan.";

fn load(state: &Path, id: B256) -> Result<Record> {
    // The zero id is never a plan's: never looked up, never written (#250).
    if id.is_zero() {
        return Err(NO_SUCH_PLAN.into());
    }
    let file = path(state, id);
    // A plan never saved is "no such plan", not an unreadable record. An existing record that
    // can't be read still says so.
    if matches!(std::fs::symlink_metadata(&file), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(NO_SUCH_PLAN.into());
    }
    let bytes = crate::watchdog_config::read(&file)?;
    let record: Record = serde_json::from_slice(&bytes)
        .map_err(|_| "Guardian funding record is unavailable or invalid")?;
    if plan_id(&record.plan)? != id {
        return Err("Guardian funding plan does not match its reviewed identity".into());
    }
    validate_record(&record)?;
    Ok(record)
}
/// Every saved attempt is the reviewed transfer, all at one nonce.
fn validate_record(record: &Record) -> Result<()> {
    if (record.attempt.is_none() && !record.replaced.is_empty())
        || record.replaced.len() > MAX_REPLACEMENTS
    {
        return Err("Saved funding transaction differs from the reviewed transfer".into());
    }
    let mut nonce = None;
    for attempt in attempts(record) {
        validate_attempt(&record.plan, attempt)?;
        if *nonce.get_or_insert(attempt.nonce) != attempt.nonce {
            return Err("Saved funding transaction differs from the reviewed transfer".into());
        }
    }
    Ok(())
}
fn validate_attempt(plan: &Plan, attempt: &Attempt) -> Result<()> {
    // The guardian is never a HyperCore system address.
    crate::gas_top_up::refuse_native_to_core_system(
        plan.identity.expected_chain_id,
        plan.guardian,
        plan.amount_raw,
    )?;
    let mut bytes = attempt.signed_raw.as_ref();
    let tx =
        TxEnvelope::decode_2718(&mut bytes).map_err(|_| "Saved funding transaction is invalid")?;
    // Legacy (every release) or type 2, at any fee cap within the reviewed
    // ceiling: the approval covers the transfer up to that ceiling.
    let fees = fees_of(attempt);
    if !bytes.is_empty()
        || attempt.signed_raw.len() > 256
        || fees.is_none_or(|f| f.cap() == 0 || f.cap() > plan.gas_price || f.tip() > f.cap())
        || alloy::primitives::keccak256(&attempt.signed_raw) != attempt.tx_hash
        || tx.recover_signer().ok() != Some(plan.operator)
        || tx.chain_id() != Some(plan.identity.expected_chain_id)
        || tx.to() != Some(plan.guardian)
        || tx.value() != plan.amount_raw
        || !tx.input().is_empty()
        || tx.nonce() != attempt.nonce
        || tx.gas_limit() != TRANSFER_GAS
        || plan
            .gas_bid
            .is_some_and(|bid| bid == 0 || bid > plan.gas_price)
        || attempt.broadcasts > MAX_BROADCASTS
    {
        return Err("Saved funding transaction differs from the reviewed transfer".into());
    }
    Ok(())
}
fn scope_matches(ctx: &PipelineCtx, identity: &Identity, plan: &Plan) -> Result<()> {
    let (cfg, operator, guardian) = current(ctx, identity)?;
    if plan.identity.safe != identity.safe
        || plan.identity.expected_safe != identity.expected_safe
        || plan.identity.expected_chain_id != identity.expected_chain_id
        || plan.module != cfg.module
        || plan.chain != cfg.chain
        || plan.operator != operator
        || plan.guardian != guardian
    {
        return Err("Reviewed guardian funding identity changed".into());
    }
    Ok(())
}
fn can_broadcast(ctx: &PipelineCtx) -> Result<()> {
    if ctx.settings.mcp.dev_mode
        || ctx
            .indexer
            .lock()
            .map_err(|_| "Execution status unavailable")?
            .execution_paused(ctx.settings.mcp.execution_paused)
            .map_err(|_| "Execution status unavailable")?
    {
        return Err(
            "Native guardian funding requires a non-dev signer and unpaused execution".into(),
        );
    }
    Ok(())
}
fn ledger(
    ctx: &PipelineCtx,
    record: &Record,
    attempt: &Attempt,
    id: B256,
    status: &str,
) -> Result<()> {
    let p = &record.plan;
    let mut provenance =
        crate::activity::record(&serde_json::json!({"kind":"guardian_funding"}), &p.chain);
    provenance["safe_address"] = serde_json::json!(p.identity.expected_safe);
    let now = chrono::Utc::now().timestamp();
    let row = crate::indexer::store::OperationRow {
        id: row_id(id),
        machine: p.identity.safe.clone(),
        kind: "guardian_funding".into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: Some(attempt.tx_hash.to_string()),
        detail_json: serde_json::json!({"plan_id":id,"identity":p.identity,
            "chain":p.chain,"module":p.module,"funding_source":"operator_native",
            "operator":p.operator,"guardian":p.guardian,"amount_raw":p.amount_raw.to_string(),
            "fee_budget_raw":p.fee_budget_raw.to_string(),"nonce":attempt.nonce,
            // The send's slot, as every Orbit send saves it: the nonce reservation, the cancel's
            // slot check and resolve_operation read it.
            "broadcast_probe":{"from":format!("{:?}", p.operator),"chain":p.chain,
                "nonce":attempt.nonce,"target":"mainnet"},
            "activity_provenance":provenance})
        .to_string(),
        created_unix: p.issued_at,
        updated_unix: now,
    };
    ctx.indexer
        .lock()
        .map_err(|_| "Funding activity store unavailable")?
        .record_operation(&row)
        .map_err(|_| "Could not persist guardian funding activity".into())
}

/// Observe an exact reviewed transfer without signing, broadcasting, or modifying state.
pub async fn status(ctx: &PipelineCtx, id: B256, identity: &Identity) -> Result<serde_json::Value> {
    let record = load(&ctx.settings.state_dir(), id)?;
    scope_matches(ctx, identity, &record.plan)?;
    let provider = ctx
        .providers
        .get(&record.plan.chain)
        .map_err(|_| "Funding RPC unavailable")?;
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Funding RPC identity unavailable")?
        != identity.expected_chain_id
    {
        return Err("Funding RPC chain mismatch".into());
    }
    if record.attempt.is_none() {
        return Ok(public(
            &record,
            id,
            if chrono::Utc::now().timestamp() > record.plan.expires_at {
                "quote_expired"
            } else if record.plan.amount_raw.is_zero() {
                "already_funded"
            } else if record.plan.operator_shortfall_raw.is_zero() {
                "review_required"
            } else {
                "operator_top_up_required"
            },
        ));
    }
    // Whichever saved attempt was mined is the reviewed funding.
    let Some((landed, receipt)) = mined(provider, &record).await? else {
        return Ok(public(&record, id, "submission_unverified"));
    };
    let mut value = public(
        &record,
        id,
        if receipt.status() {
            "transfer_confirmed"
        } else {
            "transfer_reverted"
        },
    );
    value["transaction_hash"] = serde_json::json!(landed.tx_hash);
    value["execution"] = serde_json::json!({"transaction_hash":receipt.transaction_hash,
        "block_number":receipt.block_number,"block_hash":receipt.block_hash});
    Ok(value)
}

fn active_path(state: &Path, plan: &Plan) -> PathBuf {
    let scope = format!(
        "{}:{}:{}",
        plan.identity.expected_chain_id, plan.operator, plan.guardian
    );
    directory(state)
        .join("active")
        .join(format!("{:x}.json", alloy::primitives::keccak256(scope)))
}
fn current(
    ctx: &PipelineCtx,
    identity: &Identity,
) -> Result<(crate::settings::MachineConfig, Address, Address)> {
    let cfg = ctx
        .settings
        .machines
        .get(&identity.safe)
        .ok_or("Funding Safe is no longer configured")?;
    if cfg.safe != identity.expected_safe
        || Some(identity.expected_chain_id) != crate::chain::chain_id_for(&cfg.chain)
    {
        return Err("Funding Safe or chain changed; refresh the exact scope".into());
    }
    if !matches!(identity.expected_chain_id, 1 | 8453 | 999) {
        return Err("Native guardian funding is unsupported on this chain".into());
    }
    let operator = ctx
        .operator
        .filter(|a| !a.is_zero())
        .ok_or("Operator signer identity is unavailable")?;
    let guardian = crate::settings::guardian_address_for(cfg, &ctx.settings.state_dir())
        .map(|g| g.address)
        .filter(|a| !a.is_zero() && *a != operator)
        .ok_or("A separate guardian identity is required")?;
    Ok((cfg.clone(), operator, guardian))
}
/// Compare a fresh service snapshot with the context reviewed by this call.
pub(crate) fn same_context(before: &PipelineCtx, after: &PipelineCtx, identity: &Identity) -> bool {
    let (Ok((a, ao, ag)), Ok((b, bo, bg))) = (current(before, identity), current(after, identity))
    else {
        return false;
    };
    a.module == b.module
        && ao == bo
        && ag == bg
        && before.settings.state_dir() == after.settings.state_dir()
        && before.settings.mcp.dev_mode == after.settings.mcp.dev_mode
        && before.settings.mcp.execution_paused == after.settings.mcp.execution_paused
        && before.settings.rpc_urls.get(&a.chain).map(|v| v.list())
            == after.settings.rpc_urls.get(&b.chain).map(|v| v.list())
}

/// The scope a Safe-independent operator send depends on: same operator,
/// state directory, dev/paused flags and RPC lists.
pub(crate) fn same_settings(before: &PipelineCtx, after: &PipelineCtx) -> bool {
    let rpcs = |c: &PipelineCtx| {
        c.settings
            .rpc_urls
            .iter()
            .map(|(k, v)| (k.clone(), v.list()))
            .collect::<Vec<_>>()
    };
    before.operator == after.operator
        && before.settings.state_dir() == after.settings.state_dir()
        && before.settings.mcp.dev_mode == after.settings.mcp.dev_mode
        && before.settings.mcp.execution_paused == after.settings.mcp.execution_paused
        && rpcs(before) == rpcs(after)
}

fn sum(values: &[U256]) -> Result<U256> {
    values.iter().try_fold(U256::ZERO, |a, b| {
        a.checked_add(*b)
            .ok_or("Guardian funding amount is out of range".into())
    })
}

async fn fees(
    provider: &crate::chain::RootProvider,
    chain_id: u64,
    gas_price: u128,
) -> Result<U256> {
    super::protection_budget::quote_budget(provider, chain_id, TRANSFER_GAS, 0, gas_price).await
}

async fn fee_bounds(
    provider: &crate::chain::RootProvider,
    chain_id: u64,
    gas_price: u128,
) -> Result<super::protection_budget::FeeBounds> {
    super::protection_budget::fee_bounds(provider, chain_id, TRANSFER_GAS, gas_price, 0).await
}

/// What an approved funding plan made before this network's
/// Safe exists caps for the guardian there: the same rule [`observe`]
/// applies (the guardian's reserve priced at twice the current gas price,
/// less what it holds, and the transfer fee at that ceiling) and the agent's
/// own reserve at the current price. `None` when the guardian is funded.
/// Returns `(funding cap, fee cap, agent reserve, gas ceiling)`; a send
/// under the plan is priced at that ceiling again (`prepare_within`).
pub(crate) async fn pre_setup_caps(
    ctx: &PipelineCtx,
    chain: &str,
    guardian: Address,
) -> Result<Option<(U256, U256, U256, u128)>> {
    let chain_id = crate::chain::chain_id_for(chain).ok_or("Unknown funding network")?;
    let provider = ctx
        .providers
        .get(chain)
        .map_err(|_| "Funding RPC is unavailable")?
        .clone();
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Funding RPC identity is unavailable")?
        != chain_id
    {
        return Err("Funding RPC chain mismatch".into());
    }
    let price = provider
        .get_gas_price()
        .await
        .map_err(|_| "Native gas price is unavailable")?;
    let max_price =
        u128::MAX / (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE * 2);
    if price == 0 || price > max_price {
        return Err("Native gas price is invalid".into());
    }
    let balance = provider
        .get_balance(guardian)
        .await
        .map_err(|_| "Guardian balance is unavailable")?;
    let gas_price = price * 2;
    let (_, cap) = funding_amounts(balance, price, gas_price);
    if cap.is_zero() {
        return Ok(None);
    }
    let fee = fees(&provider, chain_id, gas_price).await?;
    let reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, price);
    Ok(Some((cap, fee, reserve, gas_price)))
}

/// The answer when this plan's transaction reverted: final, nothing moved.
pub(crate) const REVERTED: &str = "The guardian funding transaction reverted; inspect its exact receipt before preparing another plan";

/// Whether this funding plan has a signed transaction (sent or
/// not yet confirmed). `false` is a definite "nothing sent".
pub(crate) fn attempted(ctx: &PipelineCtx, id: B256) -> Result<bool> {
    load(&ctx.settings.state_dir(), id).map(|r| r.attempt.is_some())
}

/// The transfer last sent for this plan, while one exists.
pub(crate) fn sent_hash(ctx: &PipelineCtx, id: B256) -> Option<B256> {
    load(&ctx.settings.state_dir(), id)
        .ok()?
        .attempt
        .map(|a| a.tx_hash)
}

/// Whether this plan's transfer is still unmined and today's fees have priced it out, so
/// [`execute`] would sign it again at its nonce. Read only.
pub(crate) async fn priced_out(ctx: &PipelineCtx, id: B256) -> Result<bool> {
    let record = load(&ctx.settings.state_dir(), id)?;
    let Some(attempt) = &record.attempt else {
        return Ok(false);
    };
    let provider = ctx
        .providers
        .get(&record.plan.chain)
        .map_err(|_| "Funding RPC is unavailable")?;
    if mined(provider, &record).await?.is_some() {
        return Ok(false);
    }
    Ok(!includable(attempt, network(provider).await?)?)
}

/// Whether this funding is proven final: nothing was ever
/// signed, or its transaction has a receipt (landed or reverted) whose block
/// the chain itself calls settled: at or below the connection's `safe`
/// block (its `finalized` block when `safe` gives no answer), and still the
/// block at that height (same hash).
pub(crate) async fn attempt_final(ctx: &PipelineCtx, id: B256) -> Result<bool> {
    let record = load(&ctx.settings.state_dir(), id)?;
    if record.attempt.is_none() {
        return Ok(true);
    }
    let provider = ctx
        .providers
        .get(&record.plan.chain)
        .map_err(|_| "Funding RPC is unavailable")?;
    let mut landed = None;
    for attempt in attempts(&record) {
        if let Some(receipt) = provider
            .get_transaction_receipt(attempt.tx_hash)
            .await
            .map_err(|_| "Guardian funding receipt is unavailable")?
            .filter(|r| r.transaction_hash == attempt.tx_hash && r.block_hash.is_some())
        {
            landed = Some(receipt);
            break;
        }
    }
    let Some(receipt) = landed else {
        return Ok(false);
    };
    let mut settled = None;
    for tag in [
        alloy::eips::BlockNumberOrTag::Safe,
        alloy::eips::BlockNumberOrTag::Finalized,
    ] {
        if let Ok(Some(b)) = provider.get_block_by_number(tag).await {
            settled = Some(b.header.number);
            break;
        }
    }
    if !receipt_settled(receipt.block_number, settled) {
        return Ok(false);
    }
    // Still the block at that height: a receipt from a block that was
    // replaced is not final.
    let Some(number) = receipt.block_number else {
        return Ok(false);
    };
    let canonical = provider
        .get_block_by_number(number.into())
        .await
        .map_err(|_| "Guardian funding receipt is unavailable")?
        .filter(|b| b.header.number == number)
        .map(|b| b.header.hash);
    Ok(canonical.is_some() && canonical == receipt.block_hash)
}

/// A receipt counts as final only once its block is at or below
/// the chain's settled block (`settled`, from its finality signal); no block
/// number, or no settled block, is never final.
pub(crate) fn receipt_settled(block: Option<u64>, settled: Option<u64>) -> bool {
    matches!((block, settled), (Some(b), Some(s)) if b <= s)
}

/// `reviewed`: the reviewed gas ceiling and fee budget to keep, when
/// refreshing a plan under an earlier consent. The ceiling bounds the
/// plan only when the current price is at or under it; otherwise the plan
/// gets its usual ceiling of twice the current price, and the refresh falls
/// outside that consent. Within it the plan's ceiling is the lower of the
/// reviewed one and twice the current price, so the funding cap
/// follows gas down and never rises past what was reviewed. Under the kept ceiling, the reviewed fee budget is
/// kept while today's fee is within it ([`FeeBounds::within`]): Base's data
/// fee moves every block, and the budget already carries its buffer.
///
/// [`FeeBounds::within`]: super::protection_budget::FeeBounds::within
async fn observe(ctx: &PipelineCtx, identity: &Identity, reviewed: Reviewed) -> Result<Plan> {
    let Reviewed {
        gas_price: ceiling,
        fee_budget,
        bid,
    } = reviewed;
    let (cfg, operator, guardian) = current(ctx, identity)?;
    let provider = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "Funding RPC is unavailable")?
        .clone();
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Funding RPC identity is unavailable")?
        != identity.expected_chain_id
    {
        return Err("Funding RPC chain mismatch".into());
    }
    if !provider
        .get_code_at(guardian)
        .await
        .map_err(|_| "Guardian account type is unavailable")?
        .is_empty()
    {
        return Err("Operator-native funding requires the configured guardian key's EOA".into());
    }
    if !crate::chain::module::ISafe::new(cfg.safe, &provider)
        .isModuleEnabled(cfg.module)
        .call()
        .await
        .map_err(|_| "Safe module status is unavailable")?
        || !crate::chain::module::IMakinaXModule::new(cfg.module, &provider)
            .isGuardian(guardian)
            .call()
            .await
            .map_err(|_| "Guardian authorization is unavailable")?
    {
        return Err(
            "Execute the reviewed Safe module and guardian configuration before funding protection"
                .into(),
        );
    }
    let price = provider
        .get_gas_price()
        .await
        .map_err(|_| "Native gas price is unavailable")?;
    // Bounds the existing u128 reserve producer as well as the signed fee cap.
    let max_price =
        u128::MAX / (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE * 2);
    if price == 0 || price > max_price {
        return Err("Native gas price is invalid".into());
    }
    let guardian_balance = provider
        .get_balance(guardian)
        .await
        .map_err(|_| "Guardian balance is unavailable")?;
    let operator_balance = provider
        .get_balance(operator)
        .await
        .map_err(|_| "Operator balance is unavailable")?;
    // Whether a top-up is due is judged at the reviewed plan's own price when
    // it is higher, the same rule as the advice and the quote (#155).
    let judged = crate::setup::top_up_price(price, bid);
    let guardian_reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Guardian, judged);
    let operator_reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, price);
    let kept = ceiling
        // Never under the current price, and never past the largest ceiling
        // a fresh plan can carry under the bound above.
        .filter(|c| *c >= price && *c <= max_price * 2);
    // Under a reviewed ceiling the plan is still priced at twice
    // the current price (the usual rule) when that is lower, so its funding
    // cap falls with gas; it never rises past the reviewed ceiling.
    let gas_price = kept.map_or(price * 2, |c| c.min(price * 2));
    let (target, cap) = funding_amounts_judged(guardian_balance, judged, price, gas_price);
    let fee = if target.is_zero() {
        U256::ZERO
    } else {
        fee_bounds(&provider, identity.expected_chain_id, gas_price)
            .await?
            .within(fee_budget.filter(|_| kept.is_some()))
    };
    let amount = affordable_amount(
        target,
        // The plain amount: up to the judged reserve, never past the cap.
        crate::setup::gas_floor_wei(
            crate::setup::GasRole::Guardian,
            judged.min(gas_price.max(price)),
        )
        .saturating_sub(guardian_balance),
        fee,
        crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, gas_price),
        operator_balance,
    );
    let required = sum(&[amount, fee, operator_reserve])?;
    let now = chrono::Utc::now().timestamp();
    Ok(Plan {
        identity: identity.clone(),
        module: cfg.module,
        operator,
        guardian,
        chain: cfg.chain.clone(),
        native_symbol: crate::kit_chain::network_by_key(&cfg.chain)
            .ok_or("Unknown native currency")?
            .native_symbol
            .into(),
        amount_raw: amount,
        guardian_balance_raw: guardian_balance,
        guardian_reserve_raw: guardian_reserve,
        operator_balance_raw: operator_balance,
        operator_reserve_raw: operator_reserve,
        fee_budget_raw: fee,
        operator_required_raw: required,
        operator_shortfall_raw: required.saturating_sub(operator_balance),
        gas_price,
        gas_bid: Some(judged.min(gas_price)),
        price_now: price,
        issued_at: now,
        expires_at: now + QUOTE_SECONDS,
        amount_cap_raw: (!amount.is_zero()).then_some(cap),
    })
}
/// What an earlier review fixed, for a plan priced again under its
/// consent: its gas ceiling and, when known, its fee budget. `default()` is
/// a fresh plan with neither.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Reviewed {
    pub gas_price: Option<u128>,
    pub fee_budget: Option<U256>,
    /// The price the reviewed plan judged its top-up at. Under it, gas
    /// easing below that price does not make the guardian read as funded.
    pub bid: Option<u128>,
}
impl Reviewed {
    /// A reviewed ceiling with no fee budget to keep.
    #[cfg(test)]
    pub(crate) fn ceiling(gas_price: Option<u128>) -> Self {
        Self {
            gas_price,
            fee_budget: None,
            bid: None,
        }
    }
    /// A reviewed ceiling and fee budget.
    pub(crate) fn of(gas_price: u128, fee_budget: U256) -> Self {
        Self {
            gas_price: Some(gas_price),
            fee_budget: Some(fee_budget),
            bid: None,
        }
    }
    /// The same, judged at the reviewed plan's own observed price.
    pub(crate) fn judged_at(self, bid: Option<u128>) -> Self {
        Self { bid, ..self }
    }
}
pub(crate) async fn inspect(ctx: &PipelineCtx, identity: &Identity) -> Result<Plan> {
    inspect_within(ctx, identity, Reviewed::default()).await
}
/// [`inspect`] under a reviewed gas ceiling and fee budget.
pub(crate) async fn inspect_within(
    ctx: &PipelineCtx,
    identity: &Identity,
    reviewed: Reviewed,
) -> Result<Plan> {
    tokio::time::timeout(
        std::time::Duration::from_secs(12),
        observe(ctx, identity, reviewed),
    )
    .await
    .map_err(|_| "Guardian funding observation timed out")?
}
pub(crate) fn reviewed_plan(ctx: &PipelineCtx, id: B256, identity: &Identity) -> Result<Plan> {
    let record = load(&ctx.settings.state_dir(), id)?;
    scope_matches(ctx, identity, &record.plan)?;
    Ok(record.plan)
}
fn public(record: &Record, id: B256, status: &str) -> serde_json::Value {
    let p = &record.plan;
    serde_json::json!({"plan_id":id,"funding_source":"operator_native","status":status,"identity":p.identity,
        "chain":p.chain,"native_symbol":p.native_symbol,"operator":p.operator,"guardian":p.guardian,
        "amount_raw":p.amount_raw.to_string(),"amount_cap_raw":p.amount_cap_raw.map(|c|c.to_string()),"fee_budget_raw":p.fee_budget_raw.to_string(),
        "guardian_balance_raw":p.guardian_balance_raw.to_string(),"guardian_reserve_raw":p.guardian_reserve_raw.to_string(),
        "operator_balance_raw":p.operator_balance_raw.to_string(),"operator_reserve_raw":p.operator_reserve_raw.to_string(),"operator_required_raw":p.operator_required_raw.to_string(),
        "operator_shortfall_raw":p.operator_shortfall_raw.to_string(),"expires_at":p.expires_at,
        "gas_price_note":crate::writes::operator_native::gas_price_note(p.expires_at),
        "transaction_hash":record.attempt.as_ref().map(|a|a.tx_hash),"completion_confirmed":false,
        "next":"Review the exact source, guardian, native amount and fee budget. Explicit enable may fund this plan; a fresh watchdog cycle remains required."})
}
// Atomic create-if-absent also protects against a concurrent lock-free CLI
// preparation beside the long-lived server. Existing signed attempts win.
fn preserve_plan(state: &Path, id: B256, plan: Plan) -> Result<Record> {
    use std::io::Write;
    if plan_id(&plan)? != id {
        return Err("Funding plan identity changed".into());
    }
    let dir = directory(state);
    std::fs::create_dir_all(&dir).map_err(|_| "Could not create funding directory")?;
    crate::perms::harden_dir(&dir).map_err(|_| "Could not secure funding directory")?;
    let record = Record {
        plan,
        attempt: None,
        replaced: vec![],
    };
    let bytes = serde_json::to_vec(&record).map_err(|_| "Could not encode funding plan")?;
    let mut staged =
        tempfile::NamedTempFile::new_in(&dir).map_err(|_| "Could not stage funding plan")?;
    staged
        .write_all(&bytes)
        .and_then(|_| staged.as_file().sync_all())
        .map_err(|_| "Could not save funding plan")?;
    match staged.persist_noclobber(path(state, id)) {
        Ok(_) => {
            sync_directory(&dir)?;
            Ok(record)
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => load(state, id),
        Err(_) => Err("Could not create guardian funding plan".into()),
    }
}
pub async fn prepare(ctx: &PipelineCtx, identity: &Identity) -> Result<serde_json::Value> {
    prepare_within(ctx, identity, Reviewed::default()).await
}
/// [`prepare`] under a reviewed gas ceiling and fee budget.
pub(crate) async fn prepare_within(
    ctx: &PipelineCtx,
    identity: &Identity,
    reviewed: Reviewed,
) -> Result<serde_json::Value> {
    let _guard = ctx.send_lock.lock().await;
    let plan = tokio::time::timeout(
        std::time::Duration::from_secs(12),
        observe(ctx, identity, reviewed),
    )
    .await
    .map_err(|_| "Guardian funding quote timed out")??;
    let id = plan_id(&plan)?;
    let record = preserve_plan(&ctx.settings.state_dir(), id, plan)?;
    Ok(public(
        &record,
        id,
        if record.attempt.is_some() {
            "submission_unverified"
        } else if record.plan.amount_raw.is_zero() {
            "already_funded"
        } else if record.plan.operator_shortfall_raw.is_zero() {
            "review_required"
        } else {
            "operator_top_up_required"
        },
    ))
}

/// Sends at most one transfer for a reviewed plan, at one nonce. Identical-byte
/// retry is safe after cancellation or uncertain transport; a saved transfer the
/// network has priced out is signed again at the same nonce, recipient, value and
/// gas limit, higher and still within the reviewed ceiling ([`replacement`]). A new
/// plan cannot bypass an unresolved transfer to the same guardian. Caller
/// revalidates live identity.
pub async fn execute(
    ctx: PipelineCtx,
    id: B256,
    identity: &Identity,
    is_current: impl Fn() -> bool,
) -> Result<serde_json::Value> {
    execute_within(ctx, id, identity, is_current, false).await
}
/// [`execute`] for an enable request of the approved plan, from the page or the agent: past the
/// limit of three sends, the same bytes still go out while the network provably has none of the
/// saved attempts.
pub(crate) async fn execute_again(
    ctx: PipelineCtx,
    id: B256,
    identity: &Identity,
    is_current: impl Fn() -> bool,
) -> Result<serde_json::Value> {
    execute_within(ctx, id, identity, is_current, true).await
}
async fn execute_within(
    ctx: PipelineCtx,
    id: B256,
    identity: &Identity,
    is_current: impl Fn() -> bool,
    again: bool,
) -> Result<serde_json::Value> {
    let guards: crate::writes::send_gate::SendGuards = (
        ctx.send_lock.clone().lock_owned().await,
        ctx.send_gate.lock().await.map_err(|e| e.to_string())?,
    );
    let state = ctx.settings.state_dir();
    let mut record = load(&state, id)?;
    let (cfg, operator, guardian) = current(&ctx, identity)?;
    scope_matches(&ctx, identity, &record.plan)?;
    if !is_current() {
        return Err("Reviewed guardian funding identity changed".into());
    }
    let provider = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "Funding RPC is unavailable")?
        .clone();
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Funding RPC identity is unavailable")?
        != identity.expected_chain_id
    {
        return Err("Funding RPC chain mismatch".into());
    }
    let active = active_path(&state, &record.plan);
    match std::fs::symlink_metadata(&active) {
        Ok(_) => {
            let bytes = crate::watchdog_config::read(&active)?;
            let previous: B256 = serde_json::from_slice(&bytes)
                .map_err(|_| "Active guardian funding record is invalid")?;
            if previous != id {
                let prior = load(&state, previous)?;
                if active_path(&state, &prior.plan) != active {
                    return Err("Active guardian funding scope mismatch".into());
                }
                if prior.attempt.is_none() {
                    return Err("Active guardian funding has no transaction identity".into());
                }
                if mined(&provider, &prior)
                    .await
                    .map_err(|_| "Previous guardian funding receipt unavailable")?
                    .is_none()
                {
                    return Err(format!(
                        "Another guardian funding plan is unresolved: {previous}. Reconcile that exact transaction before funding again."
                    ));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err("Active guardian funding record is unavailable".into()),
    }
    if let Some(attempt) = record.attempt.clone() {
        if let Some((landed, receipt)) = mined(&provider, &record).await? {
            ledger(
                &ctx,
                &record,
                &landed,
                id,
                if receipt.status() {
                    crate::reliability::status::EXECUTED
                } else {
                    crate::reliability::status::REVERTED
                },
            )?;
            if !receipt.status() {
                return Err(REVERTED.into());
            }
            let mut value = public(&record, id, "transfer_confirmed");
            value["transaction_hash"] = serde_json::json!(landed.tx_hash);
            value["execution"] = serde_json::json!({"transaction_hash":receipt.transaction_hash,"block_number":receipt.block_number,"block_hash":receipt.block_hash});
            return Ok(value);
        }
        // Another Orbit send that saved this same nonce is never overtaken: neither our old
        // bytes nor a replacement go out over it.
        if let Some(holder) = nonce_slot::held_at(
            &*ctx
                .indexer
                .lock()
                .map_err(|_| "Funding activity store unavailable")?,
            operator,
            &cfg.chain,
            attempt.nonce,
            &row_id(id),
        )? {
            let mut value = public(&record, id, WAITING_ON_ANOTHER_SEND);
            value["held_by"] = serde_json::json!({"id": holder.id, "kind": holder.kind});
            value["next"] = serde_json::json!(holder.next());
            return Ok(value);
        }
        let network = network(&provider).await?;
        let priced_out = !includable(&attempt, network)?;
        // Refused sends count too, so the limit alone would end the retries for good.
        let spent = attempt.broadcasts >= MAX_BROADCASTS
            && !(again
                && matches!(
                    network_state(&provider, &record).await,
                    Ok(TransferState::NotOnNetwork)
                ));
        if spent && !priced_out {
            return Ok(public(&record, id, "submission_unverified"));
        }
        // A saved attempt may have failed before send, or its transport may
        // have accepted it. Preserve the exact bytes in both cases, while
        // requiring fresh authority and affordability before retransmission.
        let fresh =
            crate::heap_future::on_heap(|| observe(&ctx, identity, Reviewed::default())).await?;
        // The same rule as a refresh: today's fee within the reviewed
        // budget fits it, buffer or not.
        let current_fee = crate::heap_future::on_heap(|| {
            fee_bounds(&provider, identity.expected_chain_id, record.plan.gas_price)
        })
        .await?
        .within(Some(record.plan.fee_budget_raw));
        if current_fee > record.plan.fee_budget_raw
            || fresh.operator_balance_raw
                < sum(&[
                    record.plan.amount_raw,
                    current_fee,
                    fresh.operator_reserve_raw,
                ])?
        {
            return Err("Funding retry no longer fits the reviewed fee budget and operator reserve; the saved transaction remains unresolved".into());
        }
        if fresh.amount_raw.is_zero() {
            return Ok(public(&record, id, "submission_unverified"));
        }
        if priced_out {
            // Only this transfer's own nonce, and only while nothing has taken it: a mined
            // nonce with none of the saved attempts' receipts is never signed again.
            let mined_nonce = provider
                .get_transaction_count(operator)
                .latest()
                .await
                .map_err(|_| "Operator nonce unavailable")?;
            if mined_nonce > attempt.nonce {
                // Its receipt shows up once the node has it; nothing is sent meanwhile.
                return Ok(public(&record, id, "submission_unverified"));
            }
            // A replacement only replaces our own transfer: one of the saved attempts must be
            // the one the node holds pending at this nonce. When none is (the network dropped
            // it), the last signed bytes are sent again below, never a new signature.
            let ours_pending = pending_on_node(&provider, &record).await?;
            let again = (ours_pending && record.replaced.len() < MAX_REPLACEMENTS)
                .then(|| {
                    let old = fees_of(&attempt)?;
                    replacement(
                        old,
                        priced(network, record.plan.gas_price)?,
                        record.plan.gas_price,
                    )
                })
                .flatten();
            match again {
                Some(fees) => {
                    can_broadcast(&ctx)?;
                    let next = sign(
                        &ctx,
                        &cfg.chain,
                        identity.expected_chain_id,
                        operator,
                        guardian,
                        record.plan.amount_raw,
                        attempt.nonce,
                        fees,
                    )
                    .await?;
                    if !is_current() {
                        return Err("Funding scope changed before submission".into());
                    }
                    record.replaced.push(attempt);
                    record.attempt = Some(next);
                }
                None if spent => {
                    return Ok(public(&record, id, "submission_unverified"));
                }
                None => {}
            }
        }
    } else {
        record
            .plan
            .gas_bid
            .filter(|bid| *bid > 0 && *bid <= record.plan.gas_price)
            .ok_or("Guardian funding fee policy changed; review a fresh plan")?;
        let now = chrono::Utc::now().timestamp();
        if now > record.plan.expires_at || now < record.plan.issued_at {
            return Err("Guardian funding quote expired; review a fresh plan".into());
        }
        // A gas route still on its way to this guardian on
        // this network fills the same shortfall; wait for it. Unreadable plans
        // refuse too.
        match crate::gas_route::route_pending_to(&ctx, identity.expected_chain_id, guardian) {
            Ok(false) => {}
            Ok(true) => {
                return Err(GAS_ON_ITS_WAY.into());
            }
            Err(_) => {
                return Err("Orbit can't read its earlier gas transfers, so it can't confirm them; nothing was sent. Try again later.".into());
            }
        }
        // Observed under this plan's own reviewed ceiling, so a plan
        // refreshed under an earlier consent is judged on its terms.
        let fresh = crate::heap_future::on_heap(|| {
            observe(
                &ctx,
                identity,
                Reviewed::of(record.plan.gas_price, record.plan.fee_budget_raw)
                    .judged_at(record.plan.gas_bid),
            )
        })
        .await?;
        if fresh.amount_raw.is_zero() {
            return Ok(public(&record, id, "already_funded"));
        }
        if record.plan.needs_more_than(&fresh) {
            return Err(REQUIREMENTS_INCREASED.into());
        }
        // The agent wallet can still pay the smaller plain funding;
        // that is a fresh review the agent can make, never a user step.
        if record.plan.falls_back_under(&fresh) {
            return Err(NEEDS_LESS.into());
        }
        let required = sum(&[
            record.plan.amount_raw,
            record.plan.fee_budget_raw,
            fresh.operator_reserve_raw,
        ])?;
        if fresh.operator_balance_raw < required {
            return Err(format!(
                "{FUND_OPERATOR} with at least {} additional {} base units before enabling protection",
                required - fresh.operator_balance_raw,
                record.plan.native_symbol
            ));
        }
        // Today's fees with headroom, within the reviewed ceiling the approval covers.
        let fees = priced(network(&provider).await?, record.plan.gas_price)
            .ok_or(REQUIREMENTS_INCREASED)?;
        can_broadcast(&ctx)?;
        let nonce = provider
            .get_transaction_count(operator)
            .pending()
            .await
            .map_err(|_| "Operator nonce unavailable")?;
        // Never at a nonce another unresolved Orbit send still holds.
        if let Some(holder) = nonce_slot::held_by_another(
            &*ctx
                .indexer
                .lock()
                .map_err(|_| "Funding activity store unavailable")?,
            operator,
            &cfg.chain,
            nonce,
            &row_id(id),
        )? {
            return Err(holder.refusal());
        }
        let attempt = sign(
            &ctx,
            &cfg.chain,
            identity.expected_chain_id,
            operator,
            guardian,
            record.plan.amount_raw,
            nonce,
            fees,
        )
        .await?;
        if !is_current() {
            return Err("Funding scope changed before submission".into());
        }
        record.attempt = Some(attempt);
    }
    can_broadcast(&ctx)?;
    validate_record(&record)?;
    let attempt = record
        .attempt
        .as_mut()
        .ok_or("Funding attempt unavailable")?;
    if alloy::primitives::keccak256(&attempt.signed_raw) != attempt.tx_hash {
        return Err("Funding transaction bytes do not match the saved hash".into());
    }
    // Counted up to the limit only: a saved count above it is refused when the record is read.
    attempt.broadcasts = attempt.broadcasts.saturating_add(1).min(MAX_BROADCASTS);
    let attempt = attempt.clone();
    let raw = attempt.signed_raw.clone();
    let hash = attempt.tx_hash;
    if !is_current() {
        return Err("Funding scope changed before submission".into());
    }
    save(&state, id, &record)?;
    persist_bytes(
        &active,
        &serde_json::to_vec(&id).map_err(|_| "Funding identity unavailable")?,
    )?;
    ledger(
        &ctx,
        &record,
        &attempt,
        id,
        crate::reliability::status::SEND_UNCONFIRMED,
    )?;
    // The spawned broadcast owns BOTH guards, so a cancelled caller cannot
    // release either half while the transaction is still going out.
    let machine = record.plan.identity.safe.clone();
    crate::writes::operator_native::audit_send_requested(
        &ctx,
        "execute_operator_guardian_funding",
        &machine,
        id,
        hash,
    );
    let task = crate::writes::send_gate::spawn_guarded_send(guards, async move {
        let sent = crate::heap_future::on_heap(|| provider.send_raw_transaction(&raw)).await;
        let status = match sent {
            Ok(pending) if *pending.tx_hash() == hash => "submitted",
            // G4a: the answer stays `submission_unverified` (the outcome isn't known), and the
            // send's own error is logged once, so a refusal is never seen nowhere.
            Ok(_) => {
                tracing::warn!(wallet = %machine, "{}", send_unverified_line(None));
                "submission_unverified"
            }
            Err(e) => {
                tracing::warn!(wallet = %machine, "{}", send_unverified_line(Some(&e.to_string())));
                "submission_unverified"
            }
        };
        crate::writes::operator_native::audit_send_outcome(
            &ctx,
            "execute_operator_guardian_funding",
            &machine,
            id,
            hash,
            status,
        );
        let persisted = ledger(
            &ctx,
            &record,
            &attempt,
            id,
            if status == "submitted" {
                crate::reliability::status::PENDING
            } else {
                crate::reliability::status::SEND_UNCONFIRMED
            },
        );
        let mut value = public(&record, id, status);
        if persisted.is_err() {
            value["activity_update_unverified"] = true.into();
        }
        value
    });
    task.await
        .map(|(value, _guards)| value)
        .map_err(|_| "Guardian funding submission outcome is unverified".into())
}

/// Sign the reviewed transfer at `nonce` with `fees`: nothing filled from the
/// network but the chain identity check.
#[allow(clippy::too_many_arguments)]
async fn sign(
    ctx: &PipelineCtx,
    chain: &str,
    chain_id: u64,
    operator: Address,
    guardian: Address,
    amount: U256,
    nonce: u64,
    fees: Fees,
) -> Result<Attempt> {
    let wallet = ctx.wallet.clone().ok_or("Operator signer is unavailable")?;
    let endpoint = ctx
        .settings
        .rpc_urls
        .get(chain)
        .and_then(|e| e.primary())
        .ok_or("Funding RPC unavailable")?;
    let transport = crate::chain::pacing::PacedHttp::new(
        crate::chain::provider::http_client().map_err(|_| "Funding transport unavailable")?,
        endpoint.parse().map_err(|_| "Funding RPC invalid")?,
    );
    let signing = ProviderBuilder::new()
        .wallet(wallet)
        .connect_client(alloy::rpc::client::RpcClient::new(transport, false));
    if signing
        .get_chain_id()
        .await
        .map_err(|_| "Funding RPC identity unavailable")?
        != chain_id
    {
        return Err("Funding signing RPC chain mismatch".into());
    }
    let tx = TransactionRequest::default()
        .with_from(operator)
        .with_kind(TxKind::Call(guardian))
        .with_value(amount)
        .with_input(Bytes::new())
        .with_chain_id(chain_id)
        .with_nonce(nonce)
        .with_gas_limit(TRANSFER_GAS);
    let tx = match fees {
        Fees::Legacy(price) => tx.with_gas_price(price),
        Fees::Eip1559 { max_fee, tip } => tx
            .with_max_fee_per_gas(max_fee)
            .with_max_priority_fee_per_gas(tip),
    };
    let filled = signing
        .fill(tx)
        .await
        .map_err(|_| "Guardian funding transaction could not be signed")?;
    let raw: Bytes = filled
        .as_envelope()
        .ok_or("Guardian funding signature unavailable")?
        .encoded_2718()
        .into();
    if raw.len() > 256 {
        return Err("Guardian funding transaction exceeds its reviewed fee size".into());
    }
    Ok(Attempt {
        nonce,
        tx_hash: alloy::primitives::keccak256(&raw),
        signed_raw: raw,
        broadcasts: 0,
    })
}

#[cfg(test)]
#[path = "guardian_funding_fee_tests.rs"]
mod fee_tests;
#[cfg(test)]
#[path = "guardian_funding_headroom_tests.rs"]
mod headroom_tests;
#[cfg(test)]
#[path = "guardian_funding_plan_tests.rs"]
mod plan_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use alloy::signers::local::PrivateKeySigner;

    /// #250: the zero id is never looked up or written, and an id never saved says "no such
    /// plan" in plain words, never "unreadable". A record that exists but can't be read still
    /// says unreadable.
    #[test]
    fn a_zero_or_unknown_plan_id_is_no_such_plan_never_an_unreadable_record() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        std::fs::create_dir_all(directory(state)).unwrap();
        // A stray zero-named file is ignored, never read.
        std::fs::write(path(state, B256::ZERO), b"{}").unwrap();
        assert_eq!(load(state, B256::ZERO).err().as_deref(), Some(NO_SUCH_PLAN));
        assert_eq!(
            load(state, B256::repeat_byte(7)).err().as_deref(),
            Some(NO_SUCH_PLAN)
        );
        let unreadable = B256::repeat_byte(8);
        std::fs::create_dir_all(path(state, unreadable)).unwrap();
        let e = load(state, unreadable).err().unwrap();
        assert_ne!(e, NO_SUCH_PLAN);
    }
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    pub(super) struct RpcState {
        chain: u64,
        pub(super) price: u128,
        balance: U256,
        guardian_funded: bool,
        /// The guardian's balance, when set; otherwise zero, or `balance` once funded.
        pub(super) guardian_balance: Option<U256>,
        authorized: bool,
        guardian_contract: bool,
        pub(super) sends: Vec<Bytes>,
        receipt: Option<Value>,
        /// Base's fee oracle: the data fee upper bound it reports (no
        /// operator fee). Read only on a Base fixture.
        pub(super) l1_fee: U256,
        /// `eth_gasPrice` answers with an error.
        pub(super) price_unreadable: bool,
        /// The next block's base fee (`eth_feeHistory`); `None`: a network without one.
        pub(super) base_fee: Option<u128>,
        /// `eth_maxPriorityFeePerGas`.
        pub(super) tip: u128,
        /// A receipt per transaction; [`RpcState::receipt`] answers any other hash.
        pub(super) receipts: std::collections::HashMap<B256, Value>,
        /// The agent wallet's mined nonce, when it moved past the pending one.
        pub(super) latest_nonce: Option<u64>,
        /// Transactions the node holds pending (`eth_getTransactionByHash`). Every send is
        /// added; clearing it is a transaction the network dropped.
        pub(super) pool: std::collections::HashSet<B256>,
    }
    async fn rpc(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<RpcState>>>,
        axum::Json(request): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let mut s = state.lock().unwrap();
        let value = match request["method"].as_str().unwrap() {
            "eth_chainId" => json!(format!("0x{:x}", s.chain)),
            "eth_getCode" => json!(if s.guardian_contract { "0x6000" } else { "0x" }),
            "eth_call"
                if request["params"][0]["to"]
                    .as_str()
                    .and_then(|t| t.parse::<Address>().ok())
                    == Some(alloy::primitives::address!(
                        "420000000000000000000000000000000000000f"
                    )) =>
            {
                let input = request["params"][0]["input"]
                    .as_str()
                    .or_else(|| request["params"][0]["data"].as_str())
                    .unwrap();
                let input: Bytes = input.parse().unwrap();
                if input[..4] == alloy::primitives::keccak256("getL1FeeUpperBound(uint256)")[..4] {
                    json!(format!("0x{:064x}", s.l1_fee))
                } else {
                    assert!(input[..4] == alloy::primitives::keccak256("isIsthmus()")[..4]);
                    json!(format!("0x{:064x}", 0))
                }
            }
            "eth_call" => json!(format!("0x{:064x}", u8::from(s.authorized))),
            "eth_gasPrice" if s.price_unreadable => {
                return axum::Json(
                    json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":"unavailable"}}),
                );
            }
            "eth_gasPrice" => json!(format!("0x{:x}", s.price)),
            "eth_getBalance" => {
                let guardian = request["params"][0]
                    .as_str()
                    .unwrap()
                    .parse::<Address>()
                    .unwrap()
                    == Address::repeat_byte(3);
                json!(format!(
                    "0x{:x}",
                    if guardian && let Some(b) = s.guardian_balance {
                        b
                    } else if guardian && !s.guardian_funded {
                        U256::ZERO
                    } else {
                        s.balance
                    }
                ))
            }
            "eth_feeHistory" => match s.base_fee {
                Some(base) => json!({"oldestBlock":"0x10",
                    "baseFeePerGas":[format!("0x{base:x}"),format!("0x{base:x}")],
                    "gasUsedRatio":[0.5]}),
                None => {
                    return axum::Json(
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601,"message":"method not found"}}),
                    );
                }
            },
            "eth_maxPriorityFeePerGas" => json!(format!("0x{:x}", s.tip)),
            "eth_getTransactionCount" => match (request["params"][1].as_str(), s.latest_nonce) {
                (Some("latest"), Some(nonce)) => json!(format!("0x{nonce:x}")),
                _ => json!("0x7"),
            },
            "eth_getTransactionReceipt" => {
                let hash: B256 = request["params"][0].as_str().unwrap().parse().unwrap();
                s.receipts
                    .get(&hash)
                    .cloned()
                    .or_else(|| s.receipt.clone())
                    .unwrap_or(Value::Null)
            }
            "eth_getTransactionByHash" => {
                let hash: B256 = request["params"][0].as_str().unwrap().parse().unwrap();
                if s.pool.contains(&hash) {
                    json!({"hash": hash, "nonce": "0x7", "blockNumber": null})
                } else {
                    Value::Null
                }
            }
            "eth_sendRawTransaction" => {
                let raw: Bytes = request["params"][0].as_str().unwrap().parse().unwrap();
                s.pool.insert(alloy::primitives::keccak256(&raw));
                s.sends.push(raw);
                // The server saw the signed bytes, but the caller cannot know
                // whether a node accepted them. Never invent a fresh nonce.
                return axum::Json(
                    json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":"response unavailable"}}),
                );
            }
            method => panic!("unexpected RPC {method}"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":request["id"],"result":value}))
    }
    pub(super) struct Fixture {
        _dir: tempfile::TempDir,
        pub(super) ctx: PipelineCtx,
        pub(super) identity: Identity,
        pub(super) rpc: Arc<Mutex<RpcState>>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    pub(super) async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let rpc_state = Arc::new(Mutex::new(RpcState {
            chain: 1,
            price: 1_000_000_000,
            balance: U256::from(10u128.pow(20)),
            authorized: true,
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(rpc_state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        ctx.settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        ctx.settings
            .machines
            .get_mut("demo")
            .unwrap()
            .guardian_address = Some(Address::repeat_byte(3));
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        let signer = PrivateKeySigner::random();
        ctx.operator = Some(signer.address());
        ctx.wallet = Some(signer.into());
        let identity = Identity {
            safe: "demo".into(),
            expected_safe: ctx.settings.machines["demo"].safe,
            expected_chain_id: 1,
        };
        Fixture {
            _dir: dir,
            ctx,
            identity,
            rpc: rpc_state,
            server,
        }
    }
    /// The fixture on Base, where the fee includes the data fee the fee
    /// oracle reports, which moves every block.
    pub(super) async fn base_fixture(l1_fee: U256) -> Fixture {
        let mut f = fixture().await;
        let url = f.ctx.settings.rpc_urls["mainnet"].clone();
        f.ctx.settings.rpc_urls.insert("base".into(), url);
        f.ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
        f.ctx.providers = crate::chain::Providers::from_settings(&f.ctx.settings)
            .await
            .unwrap();
        f.identity.expected_chain_id = 8453;
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.chain = 8453;
            rpc.l1_fee = l1_fee;
        }
        f
    }
    pub(super) async fn quote(f: &Fixture) -> B256 {
        prepare(&f.ctx, &f.identity).await.unwrap()["plan_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// The retry of a saved transfer on Base is judged on
    /// today's fee against the reviewed budget. A small data-fee rise still
    /// retransmits the same bytes; a fee past the budget refuses, nothing new
    /// is sent.
    #[tokio::test]
    async fn a_base_retry_fits_the_reviewed_budget_while_todays_fee_does() {
        let l1 = U256::from(10u64.pow(9));
        let f = base_fixture(l1).await;
        let id = quote(&f).await;
        let budget = load(&f.ctx.settings.state_dir(), id)
            .unwrap()
            .plan
            .fee_budget_raw;
        let execution = U256::from(TRANSFER_GAS) * U256::from(2_000_000_000u64);
        assert_eq!(budget, execution + l1 * U256::from(2u64), "buffered");
        execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);
        f.rpc.lock().unwrap().l1_fee = l1 + l1 / U256::from(100u64);
        execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        {
            let sends = &f.rpc.lock().unwrap().sends;
            assert_eq!(sends.len(), 2, "retransmitted");
            assert_eq!(sends[0], sends[1], "the same bytes");
        }
        // Today's fee, counted once, one wei over the budget.
        f.rpc.lock().unwrap().l1_fee = budget - execution + U256::from(1u64);
        let err = execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap_err();
        assert!(err.contains("reviewed fee budget"), "{err}");
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 2);
    }

    #[tokio::test]
    async fn guardian_funding_lost_response_retries_identical_bytes_and_blocks_new_plans() {
        let mut f = fixture().await;
        let id = quote(&f).await;
        let result = execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        assert_eq!(result["status"], "submission_unverified");
        let record = load(&f.ctx.settings.state_dir(), id).unwrap();
        let repeated = preserve_plan(&f.ctx.settings.state_dir(), id, record.plan.clone()).unwrap();
        assert_eq!(
            repeated.attempt.as_ref().unwrap().tx_hash,
            record.attempt.as_ref().unwrap().tx_hash
        );
        let attempt = record.attempt.as_ref().unwrap();
        validate_attempt(&record.plan, attempt).unwrap();
        assert_eq!(attempt.nonce, 7);
        assert_eq!(record.plan.gas_bid, Some(1_000_000_000));
        assert_eq!(record.plan.gas_price, 2_000_000_000);
        let envelope = TxEnvelope::decode_2718(&mut attempt.signed_raw.as_ref()).unwrap();
        // A network without a base fee: today's price plus one block's base-fee step,
        // within the reviewed ceiling.
        assert_eq!(envelope.gas_price(), Some(1_125_000_000));
        assert_eq!(
            record.plan.fee_budget_raw,
            U256::from(TRANSFER_GAS) * U256::from(record.plan.gas_price)
        );
        assert!(!result.to_string().contains("signed_raw"));
        let row = f
            .ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("guardian-funding:{id}"))
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::reliability::status::SEND_UNCONFIRMED);
        assert!(!row.detail_json.contains(&attempt.signed_raw.to_string()));
        let detail: Value = serde_json::from_str(&row.detail_json).unwrap();
        assert_eq!(
            crate::activity::describe(None, Some(&detail), row.tx_hash.as_deref())["label"],
            "Guardian funding from operator"
        );
        let before = std::fs::read(path(&f.ctx.settings.state_dir(), id)).unwrap();
        assert_eq!(
            status(&f.ctx, id, &f.identity).await.unwrap()["status"],
            "submission_unverified"
        );
        assert_eq!(
            before,
            std::fs::read(path(&f.ctx.settings.state_dir(), id)).unwrap()
        );
        f.ctx.settings.mcp.execution_paused = true;
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("unpaused")
        );
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);
        f.ctx.settings.mcp.execution_paused = false;
        let balance = f.rpc.lock().unwrap().balance;
        f.rpc.lock().unwrap().balance = U256::ZERO;
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("reserve")
        );
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);
        f.rpc.lock().unwrap().balance = balance;
        f.rpc.lock().unwrap().price += 1;
        let other = quote(&f).await;
        assert_ne!(id, other);
        assert!(
            execute(f.ctx.clone(), other, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("unresolved")
        );
        for _ in 0..4 {
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap();
        }
        let sends = &f.rpc.lock().unwrap().sends;
        assert_eq!(sends.len(), 3);
        assert!(sends.iter().all(|s| s == &sends[0]));
    }

    /// A gas route still on its way to this guardian on
    /// this network blocks a fresh guardian-funding send.
    #[tokio::test]
    async fn an_unsettled_gas_route_to_the_guardian_blocks_funding() {
        let f = fixture().await;
        let id = quote(&f).await;
        crate::gas_route::write_unsettled_route_for_test(&f.ctx, 1, Address::repeat_byte(3));
        let err = execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap_err();
        assert!(err.contains("gas transfer"), "{err}");
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing was sent");
    }

    #[tokio::test]
    async fn guardian_funding_old_unsent_requires_review_but_signed_retry_preserves_bytes() {
        let f = fixture().await;
        let id = quote(&f).await;
        let mut old = load(&f.ctx.settings.state_dir(), id).unwrap();
        old.plan.gas_bid = None;
        let old_id = plan_id(&old.plan).unwrap();
        save(&f.ctx.settings.state_dir(), old_id, &old).unwrap();
        let before = std::fs::read(path(&f.ctx.settings.state_dir(), old_id)).unwrap();
        assert!(!String::from_utf8_lossy(&before).contains("gas_bid"));
        assert!(
            execute(f.ctx.clone(), old_id, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("fresh plan")
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
        assert_eq!(
            before,
            std::fs::read(path(&f.ctx.settings.state_dir(), old_id)).unwrap()
        );
        let signing = ProviderBuilder::new()
            .wallet(f.ctx.wallet.clone().unwrap())
            .connect_mocked_client(alloy::transports::mock::Asserter::new());
        let filled = signing
            .fill(
                TransactionRequest::default()
                    .with_from(old.plan.operator)
                    .with_to(old.plan.guardian)
                    .with_value(old.plan.amount_raw)
                    .with_input(Bytes::new())
                    .with_chain_id(1)
                    .with_nonce(7)
                    .with_gas_limit(TRANSFER_GAS)
                    .with_gas_price(old.plan.gas_price),
            )
            .await
            .unwrap();
        let raw: Bytes = filled.as_envelope().unwrap().encoded_2718().into();
        old.attempt = Some(Attempt {
            nonce: 7,
            tx_hash: alloy::primitives::keccak256(&raw),
            signed_raw: raw.clone(),
            broadcasts: 1,
        });
        save(&f.ctx.settings.state_dir(), old_id, &old).unwrap();
        execute(f.ctx.clone(), old_id, &f.identity, || true)
            .await
            .unwrap();
        assert_eq!(f.rpc.lock().unwrap().sends, vec![raw.clone()]);
        assert_eq!(
            load(&f.ctx.settings.state_dir(), old_id)
                .unwrap()
                .attempt
                .unwrap()
                .signed_raw,
            raw
        );
    }

    #[tokio::test]
    async fn guardian_funding_refuses_changed_requirements_scope_and_tampered_record() {
        let f = fixture().await;
        let id = quote(&f).await;
        // Past the reviewed ceiling (twice the reviewed price); up to it is within the approval.
        f.rpc.lock().unwrap().price = 2_000_000_001;
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("increased")
        );
        f.rpc.lock().unwrap().price = 1_000_000_000;
        f.rpc.lock().unwrap().balance = U256::ZERO;
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("Fund the operator")
        );
        let mut wrong = f.identity.clone();
        wrong.expected_safe = Address::repeat_byte(4);
        assert!(execute(f.ctx.clone(), id, &wrong, || true).await.is_err());
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || false)
                .await
                .is_err()
        );
        let mut record = load(&f.ctx.settings.state_dir(), id).unwrap();
        record.plan.guardian = Address::repeat_byte(9);
        assert!(save(&f.ctx.settings.state_dir(), id, &record).is_err());
        std::fs::write(
            path(&f.ctx.settings.state_dir(), id),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        assert!(load(&f.ctx.settings.state_dir(), id).is_err());
        assert!(f.rpc.lock().unwrap().sends.is_empty());
        assert!(sum(&[U256::MAX, U256::from(1)]).is_err());
    }

    #[tokio::test]
    async fn guardian_funding_amount_and_fee_caps_refuse_independently() {
        let f = fixture().await;
        let id = quote(&f).await;
        let original = load(&f.ctx.settings.state_dir(), id).unwrap();
        for reduce_amount in [true, false] {
            let mut record = original.clone();
            if reduce_amount {
                record.plan.amount_raw -= U256::from(1);
            } else {
                record.plan.fee_budget_raw -= U256::from(1);
            }
            let revision = plan_id(&record.plan).unwrap();
            save(&f.ctx.settings.state_dir(), revision, &record).unwrap();
            assert!(
                execute(f.ctx.clone(), revision, &f.identity, || true)
                    .await
                    .unwrap_err()
                    .contains("increased")
            );
        }
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    #[tokio::test]
    async fn guardian_funding_already_funded_and_invalid_chain_authority_never_send() {
        let f = fixture().await;
        let id = quote(&f).await;
        f.rpc.lock().unwrap().guardian_funded = true;
        assert_eq!(
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap()["status"],
            "already_funded"
        );
        f.rpc.lock().unwrap().chain = 8453;
        assert!(
            prepare(&f.ctx, &f.identity)
                .await
                .unwrap_err()
                .contains("chain mismatch")
        );
        f.rpc.lock().unwrap().chain = 1;
        f.rpc.lock().unwrap().authorized = false;
        assert!(prepare(&f.ctx, &f.identity).await.is_err());
        f.rpc.lock().unwrap().authorized = true;
        f.rpc.lock().unwrap().guardian_contract = true;
        assert!(
            prepare(&f.ctx, &f.identity)
                .await
                .unwrap_err()
                .contains("EOA")
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    /// #155: the quote said a top-up is due, then gas eased a little before
    /// the send. The guardian's balance did not move, so the send still
    /// tops it up; only a higher balance reads as already funded.
    #[tokio::test]
    async fn gas_easing_after_the_quote_does_not_turn_a_due_top_up_into_already_funded() {
        use crate::setup::{GasReserve, GasRole, gas_floor_wei, guardian_reserve};
        let f = fixture().await;
        let bid = f.rpc.lock().unwrap().price;
        let just_under = gas_floor_wei(GasRole::Guardian, bid) - U256::from(1u64);
        f.rpc.lock().unwrap().guardian_balance = Some(just_under);
        let quoted = prepare(&f.ctx, &f.identity).await.unwrap();
        assert_eq!(quoted["status"], "review_required", "{quoted}");
        let id: B256 = quoted["plan_id"].as_str().unwrap().parse().unwrap();
        // Gas eases 0.1%: at today's price alone the guardian would read as funded.
        let eased = bid - bid / 1000;
        assert_eq!(guardian_reserve(just_under, eased), GasReserve::Funded);
        f.rpc.lock().unwrap().price = eased;
        let sent = execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        assert_ne!(sent["status"], "already_funded", "{sent}");
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);

        // Someone else tops the guardian up before the send: that one is already funded.
        let g = fixture().await;
        g.rpc.lock().unwrap().guardian_balance = Some(just_under);
        let id = quote(&g).await;
        g.rpc.lock().unwrap().guardian_balance = Some(gas_floor_wei(GasRole::Guardian, bid));
        let done = execute(g.ctx.clone(), id, &g.identity, || true)
            .await
            .unwrap();
        assert_eq!(done["status"], "already_funded", "{done}");
        assert!(g.rpc.lock().unwrap().sends.is_empty());
    }

    #[tokio::test]
    async fn guardian_funding_saved_signature_cannot_change_recipient_or_amount() {
        let f = fixture().await;
        let id = quote(&f).await;
        execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        let mut record = load(&f.ctx.settings.state_dir(), id).unwrap();
        record.plan.amount_raw += U256::from(1);
        let new_id = plan_id(&record.plan).unwrap();
        save(&f.ctx.settings.state_dir(), new_id, &record).unwrap();
        assert!(
            load(&f.ctx.settings.state_dir(), new_id)
                .err()
                .unwrap()
                .contains("differs")
        );
    }
    #[tokio::test]
    async fn guardian_funding_receipt_is_exact_and_never_claims_watchdog_completion() {
        let f = fixture().await;
        let id = quote(&f).await;
        let sent = execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        let hash: B256 = serde_json::from_value(sent["transaction_hash"].clone()).unwrap();
        let receipt = json!({"transactionHash":hash,"transactionIndex":"0x0",
            "blockHash":B256::repeat_byte(5),"blockNumber":"0x10","from":f.ctx.operator,
            "to":Address::repeat_byte(3),"cumulativeGasUsed":"0x5208","gasUsed":"0x5208",
            "contractAddress":null,"logs":[],"logsBloom":format!("0x{}","00".repeat(256)),
            "status":"0x1","effectiveGasPrice":"0x77359400","type":"0x0"});
        f.rpc.lock().unwrap().receipt = Some(receipt.clone());
        let result = status(&f.ctx, id, &f.identity).await.unwrap();
        assert_eq!(result["status"], "transfer_confirmed");
        assert_eq!(result["completion_confirmed"], false);
        execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);
        assert_eq!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .get_operation(&format!("guardian-funding:{id}"))
                .unwrap()
                .unwrap()
                .status,
            "executed"
        );
        let mut invalid = receipt.clone();
        invalid["transactionHash"] = json!(B256::repeat_byte(9));
        f.rpc.lock().unwrap().receipt = Some(invalid);
        assert!(status(&f.ctx, id, &f.identity).await.is_err());
        let mut reverted = receipt;
        reverted["status"] = json!("0x0");
        f.rpc.lock().unwrap().receipt = Some(reverted);
        assert_eq!(
            status(&f.ctx, id, &f.identity).await.unwrap()["status"],
            "transfer_reverted"
        );
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("reverted")
        );
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);
    }
    #[tokio::test]
    async fn guardian_funding_expired_and_midflight_scope_changes_refuse_before_send() {
        let f = fixture().await;
        let id = quote(&f).await;
        let mut record = load(&f.ctx.settings.state_dir(), id).unwrap();
        record.plan.issued_at -= 600;
        record.plan.expires_at -= 600;
        let old = plan_id(&record.plan).unwrap();
        save(&f.ctx.settings.state_dir(), old, &record).unwrap();
        assert!(
            execute(f.ctx.clone(), old, &f.identity, || true)
                .await
                .unwrap_err()
                .contains("expired")
        );
        let count = std::cell::Cell::new(0);
        assert!(
            execute(f.ctx.clone(), id, &f.identity, || {
                let i = count.get();
                count.set(i + 1);
                i == 0
            })
            .await
            .unwrap_err()
            .contains("scope changed")
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }
}

/// The WARN line for a guardian-funding send whose outcome is left unknown: what the network said
/// (scrubbed: no key material, no keyed RPC address), or that it answered with another
/// transaction id. The wallet is named by its label in the line's `wallet` field.
pub(crate) fn send_unverified_line(error: Option<&str>) -> String {
    match error {
        Some(e) => format!(
            "guardian funding: the send was refused or not answered ({}); its outcome is left unknown (submission_unverified) and reconcile checks it",
            crate::redact::no_urls(e)
        ),
        None => "guardian funding: the network answered with a different transaction id; the outcome is left unknown (submission_unverified) and reconcile checks it".into(),
    }
}

#[cfg(test)]
mod send_unverified_line_tests {
    use super::send_unverified_line;

    /// G4a: the refusal is in the log with its own words; the answer is unchanged.
    #[test]
    fn a_send_error_is_logged_and_the_answer_stays_unverified() {
        let line = send_unverified_line(Some("nonce too low"));
        assert!(
            line.contains("nonce too low") && line.contains("submission_unverified"),
            "{line}"
        );
        let keyed = send_unverified_line(Some(
            "error sending request for url (https://rpc.example/v2/0123456789abcdef0123456789abcdef)",
        ));
        assert!(
            !keyed.contains("0123456789abcdef0123456789abcdef"),
            "{keyed}"
        );
        assert!(send_unverified_line(None).contains("different transaction id"));
        let src = include_str!("guardian_funding.rs");
        let arms = &src[src.find("let status = match sent {").unwrap()..];
        let arms = &arms[..arms.find("};").unwrap()];
        assert_eq!(
            arms.matches("\"submission_unverified\"").count(),
            2,
            "{arms}"
        );
        assert_eq!(arms.matches("send_unverified_line(").count(), 2, "{arms}");
        assert!(!arms.contains("not_sent"));
    }
}
