//! Additional native-fee restriction for explicitly reviewed protection actions.
//! A budget grants no execution authority: ordinary policy, simulation and
//! idempotency checks still apply. No signing material is stored here.
use crate::{settings::MachineConfig, writes::build::BuiltCall};
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    providers::Provider,
    rpc::types::TransactionRequest,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub const NATIVE_TRANSFER_GAS: u64 = 21_000;

pub const PREFIX: &str = "watchdog-protection:";
const MAX_RECORD_BYTES: u64 = 16_384;
// Every non-data field of a legacy transaction, including the largest scalar
// widths, signature and RLP framing. Calldata length is added separately.
const LEGACY_OVERHEAD_BYTES: u64 = 256;
type Result<T> = std::result::Result<T, String>;

alloy::sol! {
    #[sol(rpc)]
    interface RollupFeeOracle {
        function getL1FeeUpperBound(uint256 unsignedTxSize) external view returns (uint256);
        function isIsthmus() external view returns (bool);
        function getOperatorFee(uint256 gasUsed) external view returns (uint256);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetReview {
    pub operation_id: String,
    pub machine: String,
    pub safe: Address,
    pub chain: String,
    pub chain_id: u64,
    pub module: Address,
    pub operator: Address,
    pub to: Address,
    pub value: U256,
    pub calldata_hash: B256,
    pub calldata_bytes: u64,
    pub gas_price_cap: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_bid: Option<u128>,
    pub max_native_fee: U256,
    pub min_operator_reserve: U256,
    pub issued_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct EnforcedBudget {
    pub operation_id: String,
    pub chain_id: u64,
    pub gas_price: u128,
    pub gas_limit: u64,
    pub fee_upper_bound: U256,
    pub reviewed_max_native_fee: U256,
    pub retained_operator_reserve: U256,
}
impl EnforcedBudget {
    /// Applied only to a fresh default TransactionRequest from the shared
    /// executor. Reject conflicting envelope fields instead of dropping them.
    pub fn apply(&self, tx: &mut TransactionRequest) -> Result<()> {
        if tx.transaction_type.is_some_and(|v| v != 0)
            || tx.gas_price.is_some_and(|price| price != self.gas_price)
            || tx.max_fee_per_gas.is_some()
            || tx.max_priority_fee_per_gas.is_some()
            || tx.max_fee_per_blob_gas.is_some()
            || tx.access_list.is_some()
            || tx.authorization_list.is_some()
            || tx.blob_versioned_hashes.is_some()
            || tx.sidecar.is_some()
            || tx.chain_id.is_some_and(|v| v != self.chain_id)
            || tx.gas != Some(self.gas_limit)
        {
            return Err(
                "Protection budget requires the exact reviewed legacy transaction envelope".into(),
            );
        }
        tx.transaction_type = Some(0);
        tx.gas_price = Some(self.gas_price);
        tx.chain_id = Some(self.chain_id);
        Ok(())
    }
}

pub fn restricted(operation_id: &str) -> bool {
    operation_id.starts_with(PREFIX)
}

fn valid(review: &BudgetReview) -> Result<()> {
    if !restricted(&review.operation_id)
        || review.operation_id.len() == PREFIX.len()
        || review.operation_id.len() > 256
        || !review.operation_id.bytes().all(|b| b.is_ascii_graphic())
        || review.machine.trim().is_empty()
        || review.machine.len() > 256
        || !matches!(review.chain_id, 1 | 8453 | 999)
        || crate::chain::chain_id_for(&review.chain) != Some(review.chain_id)
        || [review.safe, review.module, review.operator, review.to]
            .iter()
            .any(|a| a.is_zero())
        || review.to != review.module
        || review.calldata_bytes < 4
        || review.calldata_bytes > 1_048_576
        || review.gas_price_cap == 0
        || review
            .gas_bid
            .is_some_and(|bid| bid == 0 || bid > review.gas_price_cap)
        || review.max_native_fee.is_zero()
        || review.min_operator_reserve.is_zero()
        || review.issued_at <= 0
        || review.expires_at <= review.issued_at
    {
        return Err("Invalid reviewed protection gas budget".into());
    }
    Ok(())
}
fn path(state: &Path, id: &str) -> PathBuf {
    state
        .join("protection-budgets")
        .join(format!("{:x}.json", keccak256(id.as_bytes())))
}
fn read(path: &Path) -> Result<Vec<u8>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| "Reviewed protection budget is missing or unreadable")?;
    let meta = file
        .metadata()
        .map_err(|_| "Protection budget metadata is unavailable")?;
    if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
        return Err("Invalid protection budget file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Protection budget is unreadable")?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err("Protection budget is too large".into());
    }
    Ok(bytes)
}
fn load(state: &Path, id: &str) -> Result<BudgetReview> {
    let review: BudgetReview = serde_json::from_slice(&read(&path(state, id))?)
        .map_err(|_| "Protection budget record is invalid")?;
    valid(&review)?;
    if review.operation_id != id {
        return Err("Protection operation identity differs from its reviewed budget".into());
    }
    Ok(review)
}

/// The Safe of a reviewed operation. `None`: there is no readable review under this ID.
pub(crate) fn safe_of(state: &Path, id: &str) -> Option<Address> {
    load(state, id).ok().map(|review| review.safe)
}

/// Register only after the caller has obtained review of this exact operation.
/// An existing ID is immutable, including expired records. Re-registering the
/// same review is idempotent; different content requires a newly reviewed ID.
pub fn register(state: &Path, review: &BudgetReview) -> Result<()> {
    use std::io::Write;
    valid(review)?;
    let target = path(state, &review.operation_id);
    let dir = target.parent().ok_or("Invalid protection budget path")?;
    std::fs::create_dir_all(dir).map_err(|_| "Could not create protection budget directory")?;
    crate::perms::harden_dir(dir).map_err(|_| "Could not secure protection budget directory")?;
    let bytes = serde_json::to_vec(review).map_err(|_| "Could not encode protection budget")?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err("Protection budget is too large".into());
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Could not stage protection budget")?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Could not save protection budget")?;
    match temp.persist_noclobber(&target) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if load(state, &review.operation_id)? == *review {
                Ok(())
            } else {
                Err("This protection operation already has a different immutable review".into())
            }
        }
        Err(_) => Err("Could not install protection budget".into()),
    }
}

/// A protected policy review may only be queued for the exact reviewed call.
/// The original ID must become the pending ID so every later approval or veto
/// execution reaches the same immutable budget and operation ledger row.
pub fn validate_for_queue(
    state: &Path,
    operation_id: &str,
    machine: &str,
    cfg: &MachineConfig,
    operator: Address,
    built: &BuiltCall,
) -> Result<()> {
    validate_binding(
        &load(state, operation_id)?,
        machine,
        cfg,
        operator,
        built,
        chrono::Utc::now().timestamp(),
    )
}

/// Fail closed before claiming a protected pending review if its original
/// budget disappeared or its Safe/operator scope changed. The executor still
/// checks the materialized call and fresh fee/reserve immediately before send.
pub fn validate_for_approval(
    state: &Path,
    operation_id: &str,
    machine: &str,
    cfg: &MachineConfig,
    operator: Address,
) -> Result<()> {
    let review = load(state, operation_id)?;
    let now = chrono::Utc::now().timestamp();
    if review.machine != machine
        || review.safe != cfg.safe
        || review.module != cfg.module
        || review.chain != cfg.chain
        || Some(review.chain_id) != crate::chain::chain_id_for(&cfg.chain)
        || review.operator != operator
        || now < review.issued_at
        || now > review.expires_at
    {
        return Err(
            "Protected policy review no longer matches its original gas budget or scope".into(),
        );
    }
    Ok(())
}

fn validate_binding(
    review: &BudgetReview,
    machine: &str,
    cfg: &MachineConfig,
    operator: Address,
    built: &BuiltCall,
    now: i64,
) -> Result<()> {
    valid(review)?;
    if review.machine != machine
        || review.safe != cfg.safe
        || review.chain != cfg.chain
        || Some(review.chain_id) != crate::chain::chain_id_for(&cfg.chain)
        || review.module != cfg.module
        || review.operator != operator
        || review.to != built.to
        || review.value != built.value
        || review.calldata_hash != keccak256(&built.data)
        || review.calldata_bytes != built.data.len() as u64
    {
        return Err(
            "Protection call, operator or Safe scope differs from its reviewed gas budget".into(),
        );
    }
    if now < review.issued_at || now > review.expires_at {
        return Err(
            "Protection gas review expired; review a fresh operation before sending".into(),
        );
    }
    Ok(())
}
fn add(values: &[U256]) -> Result<U256> {
    values.iter().try_fold(U256::ZERO, |sum, v| {
        sum.checked_add(*v)
            .ok_or("Protection fee budget is out of range".into())
    })
}

/// Conservative present-time maximum for the exact chosen legacy envelope.
/// Base's data/operator fees cannot be capped in the signed envelope; a 2x
/// buffer is included and rechecked immediately before each new submission.
pub async fn fee_upper_bound<P: Provider>(
    provider: &P,
    chain_id: u64,
    gas_limit: u64,
    gas_price_cap: u128,
    calldata_bytes: u64,
) -> Result<U256> {
    fee_bounds(provider, chain_id, gas_limit, gas_price_cap, calldata_bytes)
        .await
        .map(|b| b.buffered)
}

/// One fee read, two figures: `present` is the fee at the oracle's current
/// figures (Base's data and operator fees counted once); `buffered` is
/// [`fee_upper_bound`], which doubles those two. Off Base they are equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeBounds {
    pub present: U256,
    pub buffered: U256,
}
impl FeeBounds {
    /// The fee budget for a plan priced under an earlier reviewed budget. That budget already
    /// carries the buffer, so while today's fee is within it the plan keeps exactly it; past it,
    /// the buffered fee (above the reviewed one) applies and needs a new approval.
    ///
    /// The margin between this check and what the send pays: `present` prices execution at the
    /// reviewed ceiling while the send pays its bid, and Base's data fee is quoted for the
    /// envelope plus [`LEGACY_OVERHEAD_BYTES`]. No signed field caps Base's data fee, so this is
    /// a check made just before sending, not a hard bound.
    pub fn within(self, reviewed: Option<U256>) -> U256 {
        match reviewed {
            Some(r) if self.present <= r => r,
            _ => self.buffered,
        }
    }
}

/// See [`FeeBounds`].
pub async fn fee_bounds<P: Provider>(
    provider: &P,
    chain_id: u64,
    gas_limit: u64,
    gas_price_cap: u128,
    calldata_bytes: u64,
) -> Result<FeeBounds> {
    if !matches!(chain_id, 1 | 8453 | 999) || gas_limit == 0 || gas_price_cap == 0 {
        return Err("Invalid protection transaction gas budget".into());
    }
    let execution = U256::from(gas_limit) * U256::from(gas_price_cap);
    if chain_id != 8453 {
        return Ok(FeeBounds {
            present: execution,
            buffered: execution,
        });
    }
    let unsigned_size = calldata_bytes
        .checked_add(LEGACY_OVERHEAD_BYTES)
        .ok_or("Protection transaction size is out of range")?;
    let oracle = RollupFeeOracle::new(
        alloy::primitives::address!("420000000000000000000000000000000000000f"),
        provider,
    );
    let data_fee = oracle
        .getL1FeeUpperBound(U256::from(unsigned_size))
        .call()
        .await
        .map_err(|_| "Base protection data fee is unavailable")?;
    let operator_fee = if oracle
        .isIsthmus()
        .call()
        .await
        .map_err(|_| "Base protection fee version is unavailable")?
    {
        oracle
            .getOperatorFee(U256::from(gas_limit))
            .call()
            .await
            .map_err(|_| "Base protection operator fee is unavailable")?
    } else {
        U256::ZERO
    };
    Ok(FeeBounds {
        present: add(&[execution, data_fee, operator_fee])?,
        buffered: add(&[
            execution,
            data_fee
                .checked_mul(U256::from(2))
                .ok_or("Base protection fee is out of range")?,
            operator_fee
                .checked_mul(U256::from(2))
                .ok_or("Base protection fee is out of range")?,
        ])?,
    })
}

/// Planner-facing quote, using the same conservative envelope-size and Base
/// fee components as enforcement. This function itself stores no review.
pub async fn quote_budget<P: Provider>(
    provider: &P,
    chain_id: u64,
    gas_limit: u64,
    calldata_size: usize,
    gas_price: u128,
) -> Result<U256> {
    let calldata_bytes =
        u64::try_from(calldata_size).map_err(|_| "Protection calldata size is out of range")?;
    fee_upper_bound(provider, chain_id, gas_limit, gas_price, calldata_bytes).await
}

/// Called under the executor's send lock, after duplicate/unknown recovery and
/// chosen gas-limit calculation, before any signing or pre-send ledger row.
/// Unrelated operation IDs incur no I/O and remain unchanged.
#[allow(clippy::too_many_arguments)]
pub async fn enforce<P: Provider>(
    state: &Path,
    operation_id: &str,
    machine: &str,
    cfg: &MachineConfig,
    operator: Address,
    built: &BuiltCall,
    gas_limit: u64,
    provider: &P,
) -> Result<Option<EnforcedBudget>> {
    if !restricted(operation_id) {
        return Ok(None);
    }
    let review = load(state, operation_id)?;
    validate_binding(
        &review,
        machine,
        cfg,
        operator,
        built,
        chrono::Utc::now().timestamp(),
    )?;
    let bid = review
        .gas_bid
        .ok_or("Protection fee policy changed; review a fresh plan")?;
    let chain_id = provider
        .get_chain_id()
        .await
        .map_err(|_| "Protection RPC chain identity is unavailable")?;
    if chain_id != review.chain_id {
        return Err("Protection RPC chain differs from the reviewed chain".into());
    }
    let price = provider
        .get_gas_price()
        .await
        .map_err(|_| "Protection gas price is unavailable")?;
    // The approved fee budget is priced at
    // `gas_price_cap` (the "Estimated transaction fee" shown with the plan);
    // the bid is the price observed at plan time and is never shown. Any
    // price up to and including the cap stays within what was approved, and
    // `max_native_fee` below still bounds the whole fee at the cap.
    if price == 0
        || price > review.gas_price_cap
        || price
            > u128::MAX / (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE)
    {
        return Err("Current gas price exceeds the reviewed protection limit or is invalid".into());
    }
    let fee = fee_upper_bound(
        provider,
        chain_id,
        gas_limit,
        review.gas_price_cap,
        review.calldata_bytes,
    )
    .await?;
    let reserve = review.min_operator_reserve.max(crate::setup::gas_floor_wei(
        crate::setup::GasRole::Operator,
        price,
    ));
    let balance = provider
        .get_balance(operator)
        .await
        .map_err(|_| "Operator balance is unavailable for protection funding")?;
    if fee > review.max_native_fee {
        return Err(
            "Chosen transaction gas or Base fees exceed the reviewed protection fee budget".into(),
        );
    }
    if balance < add(&[fee, built.value, reserve])? {
        return Err(
            "Protection action would leave less than the reviewed operator gas reserve".into(),
        );
    }
    // An awaited RPC must not extend the review window or permit file mutation.
    validate_binding(
        &review,
        machine,
        cfg,
        operator,
        built,
        chrono::Utc::now().timestamp(),
    )?;
    if load(state, operation_id)? != review {
        return Err("Protection review changed during gas verification".into());
    }
    Ok(Some(EnforcedBudget {
        operation_id: operation_id.into(),
        chain_id,
        // Never under the current price, so a rise past the bid is not sent
        // underpriced; never over the cap (checked above, and bid <= cap).
        gas_price: bid.max(price),
        gas_limit,
        fee_upper_bound: fee,
        reviewed_max_native_fee: review.max_native_fee,
        retained_operator_reserve: reserve,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::{
        network::{EthereumWallet, TransactionBuilder},
        primitives::Bytes,
        providers::ProviderBuilder,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    /// Under a reviewed budget, today's fee within it keeps exactly
    /// that budget; past it, the buffered fee, which is above it. Never above
    /// the reviewed budget while today's fee fits.
    #[test]
    fn a_reviewed_fee_budget_is_kept_while_todays_fee_fits_it() {
        let b = |present: u64, buffered: u64| FeeBounds {
            present: U256::from(present),
            buffered: U256::from(buffered),
        };
        let r = Some(U256::from(100u64));
        assert_eq!(b(60, 102).within(r), U256::from(100u64), "kept");
        assert_eq!(
            b(100, 140).within(r),
            U256::from(100u64),
            "kept at the edge"
        );
        assert_eq!(
            b(40, 80).within(r),
            U256::from(100u64),
            "the reviewed budget"
        );
        assert_eq!(b(101, 150).within(r), U256::from(150u64), "past it");
        assert_eq!(b(60, 102).within(None), U256::from(102u64), "fresh plan");
    }

    fn call() -> BuiltCall {
        BuiltCall {
            to: Address::repeat_byte(2),
            data: Bytes::from(vec![0x11; 80]),
            value: U256::ZERO,
            label: "swap",
            summary_json: "{}".into(),
            affected_tokens: vec![],
            is_manage_position: false,
            has_real_accounting: false,
        }
    }
    fn config(chain: &str) -> MachineConfig {
        serde_json::from_value(
            json!({"chain":chain,"safe":Address::repeat_byte(1),"module":Address::repeat_byte(2)}),
        )
        .unwrap()
    }
    fn review(chain: &str) -> BudgetReview {
        let c = call();
        let now = chrono::Utc::now().timestamp();
        BudgetReview {
            operation_id: format!("{PREFIX}disposable-test"),
            machine: "example".into(),
            safe: Address::repeat_byte(1),
            chain: chain.into(),
            chain_id: crate::chain::chain_id_for(chain).unwrap(),
            module: c.to,
            operator: Address::repeat_byte(3),
            to: c.to,
            value: c.value,
            calldata_hash: keccak256(&c.data),
            calldata_bytes: c.data.len() as u64,
            gas_price_cap: 20,
            gas_bid: Some(10),
            max_native_fee: U256::from(100_000),
            min_operator_reserve: U256::from(50_000_000),
            issued_at: now,
            expires_at: now + 300,
        }
    }

    #[test]
    fn review_is_immutable_and_concurrent_registration_cannot_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let original = review("mainnet");
        register(dir.path(), &original).unwrap();
        register(dir.path(), &original).unwrap();
        let before = std::fs::read(path(dir.path(), &original.operation_id)).unwrap();
        let mut altered = original.clone();
        altered.max_native_fee += U256::from(1);
        assert!(register(dir.path(), &altered).is_err());
        assert_eq!(
            before,
            std::fs::read(path(dir.path(), &original.operation_id)).unwrap()
        );
        let shared = tempfile::tempdir().unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut jobs = vec![];
        for candidate in [original.clone(), altered] {
            let location = shared.path().to_path_buf();
            let barrier = barrier.clone();
            jobs.push(std::thread::spawn(move || {
                barrier.wait();
                register(&location, &candidate)
            }));
        }
        let success = jobs
            .into_iter()
            .map(|j| j.join().unwrap().is_ok())
            .filter(|ok| *ok)
            .count();
        assert_eq!(success, 1);
        let stored = load(shared.path(), &original.operation_id).unwrap();
        assert!(
            stored.max_native_fee == original.max_native_fee
                || stored.max_native_fee == original.max_native_fee + U256::from(1)
        );
    }

    #[test]
    fn scope_call_value_and_expiry_are_bound_to_the_exact_review() {
        let r = review("mainnet");
        let cfg = config("mainnet");
        let built = call();
        validate_binding(&r, "example", &cfg, r.operator, &built, r.issued_at).unwrap();
        for changed in 0..7 {
            let mut candidate = r.clone();
            match changed {
                0 => candidate.machine = "other".into(),
                1 => candidate.safe = Address::repeat_byte(4),
                2 => candidate.operator = Address::repeat_byte(4),
                3 => candidate.calldata_hash = B256::ZERO,
                4 => candidate.value = U256::from(1),
                5 => candidate.module = Address::repeat_byte(4),
                _ => candidate.calldata_bytes += 1,
            }
            assert!(
                validate_binding(&candidate, "example", &cfg, r.operator, &built, r.issued_at)
                    .is_err()
            );
        }
        assert!(
            validate_binding(&r, "example", &cfg, r.operator, &built, r.expires_at + 1).is_err()
        );
        assert!(
            validate_binding(&r, "example", &cfg, r.operator, &built, r.issued_at - 1).is_err()
        );
        assert!(
            validate_binding(
                &r,
                "example",
                &config("base"),
                r.operator,
                &built,
                r.issued_at
            )
            .is_err()
        );
    }

    #[derive(Default)]
    struct Rpc {
        chain: u64,
        price: u128,
        balance: U256,
        data_fee: U256,
        operator_fee: U256,
        calls: Vec<String>,
        fee_inputs: Vec<(String, U256)>,
    }
    struct Fixture {
        state: Arc<Mutex<Rpc>>,
        provider: crate::chain::RootProvider,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    async fn rpc(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<Rpc>>>,
        axum::Json(req): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let mut s = state.lock().unwrap();
        let method = req["method"].as_str().unwrap();
        s.calls.push(method.into());
        let result = match method {
            "eth_chainId" => json!(format!("0x{:x}", s.chain)),
            "eth_gasPrice" => json!(format!("0x{:x}", s.price)),
            "eth_getBalance" => json!(format!("0x{:x}", s.balance)),
            "eth_call" => {
                let input = req["params"][0]
                    .get("input")
                    .or_else(|| req["params"][0].get("data"))
                    .unwrap()
                    .as_str()
                    .unwrap();
                let bytes = alloy::primitives::hex::decode(input).unwrap();
                let selector = &bytes[..4];
                let l1 = keccak256("getL1FeeUpperBound(uint256)");
                let op = keccak256("getOperatorFee(uint256)");
                let version = keccak256("isIsthmus()");
                let value = if selector == &l1[..4] {
                    s.fee_inputs
                        .push(("data".into(), U256::from_be_slice(&bytes[4..])));
                    s.data_fee
                } else if selector == &op[..4] {
                    s.fee_inputs
                        .push(("operator".into(), U256::from_be_slice(&bytes[4..])));
                    s.operator_fee
                } else {
                    assert_eq!(selector, &version[..4]);
                    U256::from(1)
                };
                json!(format!("0x{value:064x}"))
            }
            other => panic!("unexpected RPC {other}"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }
    async fn fixture(chain: u64) -> Fixture {
        let state = Arc::new(Mutex::new(Rpc {
            chain,
            price: 10,
            balance: U256::from(1_000_000_000u64),
            data_fee: U256::from(100),
            operator_fee: U256::from(20),
            ..Default::default()
        }));
        let app = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let provider = crate::chain::provider_from_endpoints(&[url], "disposable fixture").unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Fixture {
            state,
            provider,
            server,
        }
    }
    async fn enforce_review(
        dir: &Path,
        r: &BudgetReview,
        f: &Fixture,
        gas: u64,
    ) -> Result<Option<EnforcedBudget>> {
        enforce(
            dir,
            &r.operation_id,
            "example",
            &config(&r.chain),
            r.operator,
            &call(),
            gas,
            &f.provider,
        )
        .await
    }

    #[tokio::test]
    async fn unrelated_operations_do_no_io_and_missing_or_corrupt_reviews_refuse() {
        let f = fixture(1).await;
        let dir = tempfile::tempdir().unwrap();
        let r = review("mainnet");
        assert!(
            enforce(
                dir.path(),
                "ordinary-operation",
                "example",
                &config("mainnet"),
                r.operator,
                &call(),
                1,
                &f.provider
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap_err()
                .contains("missing")
        );
        assert!(f.state.lock().unwrap().calls.is_empty());
        std::fs::create_dir_all(dir.path().join("protection-budgets")).unwrap();
        std::fs::write(path(dir.path(), &r.operation_id), b"{").unwrap();
        assert!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap_err()
                .contains("invalid")
        );
        assert!(f.state.lock().unwrap().calls.is_empty());
    }

    #[tokio::test]
    async fn fresh_chain_gas_fee_limit_and_operator_reserve_are_enforced() {
        let f = fixture(1).await;
        let dir = tempfile::tempdir().unwrap();
        let r = review("mainnet");
        register(dir.path(), &r).unwrap();
        let bound = enforce_review(dir.path(), &r, &f, 1000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bound.fee_upper_bound, U256::from(20_000));
        assert_eq!(bound.retained_operator_reserve, r.min_operator_reserve);
        f.state.lock().unwrap().balance = r.min_operator_reserve + U256::from(19_999);
        assert!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap_err()
                .contains("reserve")
        );
        f.state.lock().unwrap().balance = U256::from(1_000_000_000u64);
        assert!(
            enforce_review(dir.path(), &r, &f, 10_000)
                .await
                .unwrap_err()
                .contains("fee budget")
        );
        // Above the bid, still within the reviewed cap: allowed, and
        // signed at the current price. The cap itself is the boundary.
        for price in [11, r.gas_price_cap] {
            f.state.lock().unwrap().price = price;
            let bound = enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(bound.gas_price, price);
            assert_eq!(bound.fee_upper_bound, U256::from(20_000));
        }
        f.state.lock().unwrap().price = r.gas_price_cap + 1;
        assert_eq!(
            enforce_review(dir.path(), &r, &f, 1000).await.unwrap_err(),
            "Current gas price exceeds the reviewed protection limit or is invalid"
        );
        f.state.lock().unwrap().price = 9; // Under the bid: still signed at the bid.
        assert_eq!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap()
                .unwrap()
                .gas_price,
            10
        );
        f.state.lock().unwrap().price = r.gas_price_cap + 1;
        f.state.lock().unwrap().chain = 8453;
        assert!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap_err()
                .contains("RPC chain")
        );
        assert!(
            !f.state
                .lock()
                .unwrap()
                .calls
                .iter()
                .any(|m| m.contains("send"))
        );
    }

    #[tokio::test]
    async fn base_quote_and_enforcement_use_actual_gas_and_calldata_size() {
        let f = fixture(8453).await;
        let dir = tempfile::tempdir().unwrap();
        let r = review("base");
        register(dir.path(), &r).unwrap();
        let quoted = quote_budget(&f.provider, 8453, 1000, call().data.len(), r.gas_price_cap)
            .await
            .unwrap();
        assert_eq!(quoted, U256::from(20_240));
        let bound = enforce_review(dir.path(), &r, &f, 1000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(quoted, bound.fee_upper_bound);
        let input = f.state.lock().unwrap().fee_inputs.clone();
        assert!(input.contains(&("data".into(), U256::from(80 + LEGACY_OVERHEAD_BYTES))));
        assert!(input.contains(&("operator".into(), U256::from(1000))));
        f.state.lock().unwrap().data_fee = U256::from(50_000);
        assert!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap_err()
                .contains("fee budget")
        );
    }

    #[tokio::test]
    async fn old_unsent_budget_requires_review_and_bid_cannot_exceed_ceiling() {
        let f = fixture(1).await;
        let dir = tempfile::tempdir().unwrap();
        let mut r = review("mainnet");
        r.gas_bid = Some(r.gas_price_cap + 1);
        assert!(register(dir.path(), &r).is_err());
        r.gas_bid = None;
        register(dir.path(), &r).unwrap();
        let before = std::fs::read(path(dir.path(), &r.operation_id)).unwrap();
        assert!(!String::from_utf8_lossy(&before).contains("gas_bid"));
        assert!(
            enforce_review(dir.path(), &r, &f, 1000)
                .await
                .unwrap_err()
                .contains("fresh plan")
        );
        assert_eq!(
            before,
            std::fs::read(path(dir.path(), &r.operation_id)).unwrap()
        );
    }

    #[tokio::test]
    async fn applied_fee_policy_signs_reviewed_bid_below_ceiling_and_rejects_conflicts() {
        use alloy::{consensus::Transaction, eips::Encodable2718};
        let f = fixture(1).await;
        let dir = tempfile::tempdir().unwrap();
        let mut r = review("mainnet");
        let signer = alloy::signers::local::PrivateKeySigner::random();
        r.operator = signer.address();
        register(dir.path(), &r).unwrap();
        let budget = enforce_review(dir.path(), &r, &f, 1000)
            .await
            .unwrap()
            .unwrap();
        let mut tx = TransactionRequest::default()
            .with_from(r.operator)
            .with_to(r.to)
            .with_input(call().data)
            .with_value(r.value)
            .with_nonce(7)
            .with_gas_limit(1000);
        budget.apply(&mut tx).unwrap();
        let mut conflict = tx.clone();
        conflict.max_fee_per_gas = Some(40);
        assert!(budget.apply(&mut conflict).is_err());
        let signing = ProviderBuilder::new()
            .wallet(EthereumWallet::from(signer))
            .connect_mocked_client(alloy::transports::mock::Asserter::new());
        let filled = signing.fill(tx).await.unwrap();
        let envelope = filled.as_envelope().unwrap();
        assert!(matches!(envelope, alloy::consensus::TxEnvelope::Legacy(_)));
        assert_eq!(envelope.gas_price(), r.gas_bid);
        assert!(envelope.gas_price().unwrap() < r.gas_price_cap);
        assert_eq!(envelope.chain_id(), Some(1));
        assert_eq!(envelope.gas_limit(), 1000);
        assert!(
            envelope.encoded_2718().len() <= call().data.len() + LEGACY_OVERHEAD_BYTES as usize
        );
    }

    /// With the current price above the bid and within the
    /// cap, the signed transaction carries the current price (the higher of
    /// the two), never the stale bid and never more than the cap.
    #[tokio::test]
    async fn applied_fee_policy_signs_the_current_price_when_it_is_above_the_bid() {
        use alloy::consensus::Transaction;
        let f = fixture(1).await;
        let dir = tempfile::tempdir().unwrap();
        let mut r = review("mainnet");
        let signer = alloy::signers::local::PrivateKeySigner::random();
        r.operator = signer.address();
        register(dir.path(), &r).unwrap();
        f.state.lock().unwrap().price = 15; // Bid 10, cap 20.
        let budget = enforce_review(dir.path(), &r, &f, 1000)
            .await
            .unwrap()
            .unwrap();
        let mut tx = TransactionRequest::default()
            .with_from(r.operator)
            .with_to(r.to)
            .with_input(call().data)
            .with_value(r.value)
            .with_nonce(7)
            .with_gas_limit(1000);
        budget.apply(&mut tx).unwrap();
        let signing = ProviderBuilder::new()
            .wallet(EthereumWallet::from(signer))
            .connect_mocked_client(alloy::transports::mock::Asserter::new());
        let filled = signing.fill(tx).await.unwrap();
        let envelope = filled.as_envelope().unwrap();
        assert!(matches!(envelope, alloy::consensus::TxEnvelope::Legacy(_)));
        assert_eq!(envelope.gas_price(), Some(15));
        assert!(envelope.gas_price() > r.gas_bid);
        assert!(envelope.gas_price().unwrap() <= r.gas_price_cap);
    }
}
