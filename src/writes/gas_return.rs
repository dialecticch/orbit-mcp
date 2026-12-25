//! Returns leftover operator or guardian gas to a current owner of that network's Safe, or to the Safe itself, and nowhere else. Owners are read from the chain when the plan is prepared and again right before signing.
//! Approved per plan in chat (no owner signature), with one exception: emptying the guardian while protection is on stops the watchdog's pause, so it also needs the owner's signature ([`protection_stop`], checked by the tool before [`send`]).
//! Signed only through Orbit's reviewed native send (`writes::operator_native`): exact bytes and the slot marker are saved before the broadcast, and rows are `operator_native` (never a bridge, no NAV).
use crate::{
    gas_route::Role,
    pipeline::PipelineCtx,
    watchdog_settings::Identity,
    writes::{
        operator_native::{self as native, Attempt, NativeTx},
        replace_send::{self, Replaces},
    },
};
use alloy::{
    network::{EthereumWallet, TransactionBuilder},
    primitives::{Address, B256, U256},
    providers::Provider,
    rpc::types::TransactionRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;
pub const DIR: &str = "gas-return";
/// The review window guardian funding already uses.
const QUOTE_SECONDS: i64 = 300;
pub const PROTECTION_STOPS: &str = "Protection is on for this Safe. Emptying the guardian's gas means it can no longer pause the Safe. Ask the user to confirm that, then send again with confirm_protection_stops set to true.";
/// A guardian return while protection is on reached the send without the owner's signature.
pub const OWNER_SIGNATURE_NEEDED: &str = "Protection is on, so emptying the guardian's gas needs the owner's signature from their own wallet, not only a reply in chat. Nothing was sent.";
/// What the user is told while a sent return has no confirmed outcome.
pub const UNCONFIRMED: &str = "We can't confirm yet whether this transfer went through.";
/// Said instead of "nothing was sent" once an earlier broadcast of the plan
/// exists.
const RETRY_HELD: &str = "the earlier transfer isn't sent again and is still being confirmed (check get_gas_send_status)";
/// A return whose number another transaction used for good.
const NOT_ON_CHAIN: &str = "This transfer never went through; nothing was moved. Prepare a new plan if gas is still to be returned.";
const NO_GUARDIAN_WALLET: &str =
    "Orbit can't open the guardian wallet here: protection isn't set up on this machine.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipientKind {
    Owner,
    Safe,
}

/// Not `PartialEq`: `Identity` does not implement it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub identity: Identity,
    pub chain: String,
    pub role: Role,
    pub from: Address,
    pub recipient: Address,
    pub recipient_kind: RecipientKind,
    pub balance: U256,
    pub value: U256,
    pub fee_budget: U256,
    pub gas_limit: u64,
    /// Reviewed ceiling (2x the observed price).
    pub gas_price: u128,
    /// The price observed at review. The send signs at the live price, which
    /// must stay within the reviewed ceiling.
    pub gas_bid: u128,
    pub protection_active: bool,
    /// Every configured Safe on this network whose protection relies on this
    /// guardian (named in the sentence). One guardian serves them all.
    #[serde(default)]
    pub protected_safes: Vec<String>,
    /// The earlier gas transfers from this wallet that never went through and whose number this
    /// one takes, so only one of them can go through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Replaces>,
    pub issued_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    pub tx: NativeTx,
    pub attempt: Attempt,
}

type Record = native::Record<Plan, Sent>;

pub fn recipient_kind(
    recipient: Address,
    safe: Address,
    owners: &[Address],
) -> Option<RecipientKind> {
    if recipient.is_zero() {
        None
    } else if recipient == safe {
        Some(RecipientKind::Safe)
    } else if owners.contains(&recipient) {
        Some(RecipientKind::Owner)
    } else {
        None
    }
}

pub fn returnable(balance: U256, fee_budget: U256) -> Option<U256> {
    balance.checked_sub(fee_budget).filter(|v| !v.is_zero())
}

pub fn needs_confirmation(
    plan: &Plan,
    confirmed: Option<bool>,
) -> std::result::Result<(), &'static str> {
    if plan.role == Role::Guardian && plan.protection_active && confirmed != Some(true) {
        Err(PROTECTION_STOPS)
    } else {
        Ok(())
    }
}

/// What the owner signs before the guardian is emptied while protection is on.
pub struct ProtectionStop {
    /// Every configured Safe whose protection relies on this guardian: the signer must control
    /// all of them.
    pub safes: Vec<String>,
    /// The network, the guardian wallet and the full recipient. Not the amount or the plan id:
    /// a plan lives five minutes, and a plan prepared again for the same wallet and recipient is
    /// the same question.
    pub facts: Value,
    pub sentence: String,
}

/// `Some` when sending this plan empties a guardian that a Safe's protection relies on and
/// nothing of it was broadcast yet: the owner's signature is needed first. A retry of a plan
/// already broadcast (signed for once) and every other plan are `None`.
pub fn protection_stop(ctx: &PipelineCtx, id: B256) -> Result<Option<ProtectionStop>> {
    let record = native::load::<Plan, Sent>(&dir(ctx), id)?;
    let p = &record.plan;
    if p.role != Role::Guardian || !p.protection_active || record.sent.is_some() {
        return Ok(None);
    }
    if now() > p.expires_at || now() < p.issued_at {
        return Err(
            "This plan has expired; prepare it again so the user can review fresh figures.".into(),
        );
    }
    let to = match p.recipient_kind {
        RecipientKind::Safe => "your Safe".to_owned(),
        RecipientKind::Owner => {
            let a = format!("{:#x}", p.recipient);
            format!("the owner wallet {}…{}", &a[..6], &a[a.len() - 4..])
        }
    };
    Ok(Some(ProtectionStop {
        safes: if p.protected_safes.is_empty() {
            vec![p.identity.safe.clone()]
        } else {
            p.protected_safes.clone()
        },
        facts: json!({
            "chain_id": p.identity.expected_chain_id,
            "guardian": p.from,
            "recipient": p.recipient,
        }),
        sentence: format!(
            "Orbit will send the gas left in the guardian on {} to {to}.{} Signing this lets it go ahead.",
            crate::kit_chain::display_name(&p.chain),
            protection_words(&p.protected_safes)
                + p.replaces.as_ref().map_or("", |_| replace_send::SENTENCE),
        ),
    }))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn units(chain: &str, wei: U256) -> String {
    format!(
        "{} {}",
        crate::onboard::quick_setup::four_decimals(wei),
        crate::kit_chain::network_by_key(chain)
            .map(|n| n.native_symbol)
            .unwrap_or("gas")
    )
}

fn sentence(p: &Plan) -> String {
    let to = match p.recipient_kind {
        RecipientKind::Safe => "your Safe".to_owned(),
        RecipientKind::Owner => {
            let a = format!("{:#x}", p.recipient);
            format!("the owner wallet {}…{}", &a[..6], &a[a.len() - 4..])
        }
    };
    let mut text = format!(
        "Send {} from {} on {} to {}. {}",
        units(&p.chain, p.value),
        p.role.words(),
        crate::kit_chain::display_name(&p.chain),
        to,
        fee_words(&p.chain, p.fee_budget),
    );
    if p.role == Role::Guardian && p.protection_active {
        text.push_str(&protection_words(&p.protected_safes));
    }
    if p.replaces.is_some() {
        text.push_str(replace_send::SENTENCE);
    }
    text
}

/// The network fee left behind. Below the smallest figure shown (0.0001),
/// rounding up would overstate a tiny fee many times over, so it says
/// "less than" instead.
fn fee_words(chain: &str, fee: U256) -> String {
    if fee < U256::from(10u64).pow(U256::from(14)) {
        format!(
            "Less than {} stays behind for the network fee.",
            units(chain, U256::from(10u64).pow(U256::from(14)))
        )
    } else {
        format!(
            "Up to {} stays behind for the network fee.",
            units(chain, fee)
        )
    }
}

/// The protection clause, naming every Safe that relies on this guardian.
fn protection_words(names: &[String]) -> String {
    match names {
        [] => " Protection is on: after this the guardian can no longer pause the Safe.".into(),
        [one] => format!(
            " Protection is on for your Safe {one}: after this the guardian can no longer pause it."
        ),
        [rest @ .., last] => format!(
            " Protection is on for your Safes {} and {last}: after this the guardian can no longer pause them.",
            rest.join(", ")
        ),
    }
}

fn dir(ctx: &PipelineCtx) -> std::path::PathBuf {
    ctx.settings.state_dir().join(DIR)
}

/// The transfer signed for this plan, as saved.
pub(crate) fn saved_send(state: &std::path::Path, id: B256) -> Option<(NativeTx, Attempt)> {
    let sent = native::load::<Plan, Sent>(&state.join(DIR), id)
        .ok()?
        .sent?;
    Some((sent.tx, sent.attempt))
}

fn return_op(id: B256) -> String {
    format!("gas_return:{id}")
}

pub fn is_return(ctx: &PipelineCtx, id: B256) -> bool {
    dir(ctx).join(format!("{id:x}.json")).exists()
}

fn public(id: B256, record: &Record, status: &str) -> Value {
    let p = &record.plan;
    json!({"plan_id": id, "kind": "gas_return", "status": status, "identity": p.identity,
    "chain": p.chain, "wallet": p.role, "recipient": p.recipient, "recipient_kind": p.recipient_kind,
    "value_raw": p.value.to_string(), "fee_budget_raw": p.fee_budget.to_string(),
    "protection_active": p.protection_active, "expires_at": p.expires_at, "sentence": sentence(p),
    "transaction_hash": record.sent.as_ref().map(|s| s.attempt.tx_hash),
    "next": next_words(p, record.sent.is_some(), status)})
}

/// What the agent does next. Before a send, it asks for the owner's
/// approval; after one, it only tracks the transfer.
fn next_words(p: &Plan, sent: bool, status: &str) -> &'static str {
    if sent {
        "Sent; don't send it again. Tell the user it's on its way and call get_gas_send_status with this plan_id until it's confirmed."
    } else if status == "expired" {
        "This plan's review window has passed. Prepare a new plan if gas is still to be returned."
    } else if p.role == Role::Guardian && p.protection_active {
        "Show the user the sentence, including that protection stops. Call send_prepared_gas with this plan_id and confirm_protection_stops=true only after they approve both. It then returns a signing link: this also needs the owner's signature."
    } else {
        "Show the user the sentence. Call send_prepared_gas with this plan_id only after they approve it in chat."
    }
}

fn scope(ctx: &PipelineCtx, identity: &Identity) -> Result<crate::settings::MachineConfig> {
    let cfg = ctx
        .settings
        .machines
        .get(&identity.safe)
        .ok_or("That Safe is no longer configured")?;
    if cfg.safe != identity.expected_safe
        || crate::chain::chain_id_for(&cfg.chain) != Some(identity.expected_chain_id)
    {
        return Err(
            "The Safe or network differs from the configured Safe; reopen the exact Safe.".into(),
        );
    }
    Ok(cfg.clone())
}

fn wallet_address(
    ctx: &PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    role: Role,
) -> Result<Address> {
    match role {
        Role::Operator => ctx
            .operator
            .filter(|a| !a.is_zero())
            .ok_or_else(|| "The agent's wallet isn't set up".into()),
        Role::Guardian => crate::settings::guardian_address_for(cfg, &ctx.settings.state_dir())
            .map(|g| g.address)
            .filter(|a| !a.is_zero())
            .ok_or_else(|| "No guardian is set up for this Safe".into()),
    }
}

async fn provider_for(
    ctx: &PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    chain_id: u64,
) -> Result<crate::chain::RootProvider> {
    let provider = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "Connect this network first")?
        .clone();
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "The network can't be read right now")?
        != chain_id
    {
        return Err("The network RPC answers for another chain".into());
    }
    Ok(provider)
}

/// The Safe's owners as recorded: the live read must equal the record, and the record decides. Gas goes back only to a wallet the record names, never to one a connection lists.
async fn owners(ctx: &PipelineCtx, safe_name: &str) -> Result<Vec<Address>> {
    crate::owner::owner_pin_gate::pinned_owners(
        ctx,
        safe_name,
        std::time::Duration::from_secs(crate::owner::OWNER_READ_TIMEOUT_S),
    )
    .await
    .map_err(|r| {
        r.fields(safe_name)["explanation"]
            .as_str()
            .unwrap_or("Orbit can't check who controls the Safe right now")
            .to_string()
    })
}

/// "Protection is on" = a module reports this guardian; an unreadable answer
/// counts as on (the safe side). One guardian serves every configured Safe
/// on a network, so EVERY Safe there whose guardian is this wallet is asked;
/// the names of those that rely on it are returned.
async fn protected_safes(
    ctx: &PipelineCtx,
    provider: &crate::chain::RootProvider,
    chain: &str,
    role: Role,
    from: Address,
) -> Vec<String> {
    if role != Role::Guardian {
        return vec![];
    }
    let state = ctx.settings.state_dir();
    let mut names = vec![];
    for (name, c) in &ctx.settings.machines {
        if c.chain != chain
            || c.module.is_zero()
            || crate::settings::guardian_address_for(c, &state).map(|g| g.address) != Some(from)
        {
            continue;
        }
        if crate::chain::module::IMakinaXModule::new(c.module, provider)
            .isGuardian(from)
            .call()
            .await
            .unwrap_or(true)
        {
            names.push(name.clone());
        }
    }
    names
}

/// The fee allowance for one transfer at `gas_price`, in plain words when a
/// network has no fee quote or the quote can't be read.
async fn fee_quote(
    provider: &crate::chain::RootProvider,
    chain: &str,
    chain_id: u64,
    gas_limit: u64,
    gas_price: u128,
) -> Result<U256> {
    if !matches!(chain_id, 1 | 8453 | 999) {
        return Err(format!(
            "Returning gas isn't available on {} yet.",
            crate::kit_chain::display_name(chain)
        ));
    }
    crate::writes::protection_budget::quote_budget(provider, chain_id, gas_limit, 0, gas_price)
        .await
        .map_err(|_| "The network fee can't be worked out right now; try again shortly.".into())
}

/// A gas price the arithmetic can carry (guardian funding's bound), never
/// zero; returns the reviewed 2x ceiling.
fn ceiling_for(price: u128) -> Result<u128> {
    if price == 0
        || price
            > u128::MAX
                / (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE * 2)
    {
        return Err("The network's gas price can't be used right now".into());
    }
    Ok(price * 2)
}

/// Nothing else from this wallet may be on its way: an unmined transaction
/// (an earlier return, a gas route, a guardian pause) would spend from the
/// same balance this plan returns.
async fn nothing_in_flight(provider: &crate::chain::RootProvider, from: Address) -> Result<()> {
    let pending = provider
        .get_transaction_count(from)
        .pending()
        .await
        .map_err(|_| "Nonce unavailable")?;
    let mined = provider
        .get_transaction_count(from)
        .await
        .map_err(|_| "Nonce unavailable")?;
    if pending > mined {
        return Err(
            "Another transfer from this wallet is still on its way; nothing was sent. Try again once it has settled."
                .into(),
        );
    }
    Ok(())
}

pub async fn prepare(
    ctx: &PipelineCtx,
    identity: &Identity,
    role: Role,
    recipient: Address,
) -> Result<Value> {
    let cfg = scope(ctx, identity)?;
    if !matches!(identity.expected_chain_id, 1 | 8453 | 999) {
        return Err(format!(
            "Returning gas isn't available on {} yet.",
            crate::kit_chain::display_name(&cfg.chain)
        ));
    }
    // Refused at plan time too, before any read.
    crate::gas_top_up::refuse_native_to_core_system(
        identity.expected_chain_id,
        recipient,
        U256::from(1u64),
    )?;
    let provider = provider_for(ctx, &cfg, identity.expected_chain_id).await?;
    let from = wallet_address(ctx, &cfg, role)?;
    let recipient_kind = recipient_kind(recipient, cfg.safe, &owners(ctx, &identity.safe).await?)
        .filter(|_| recipient != from)
        .ok_or("Gas can go back only to a current owner of this Safe or to the Safe itself, so the agent can never be asked to send it anywhere you don't control. To use another wallet, return it to your Safe and move it from there in the Safe app.")?;
    let price = provider
        .get_gas_price()
        .await
        .map_err(|_| "Gas price unavailable")?;
    let ceiling = ceiling_for(price)?;
    // One that may still go through is refused at the send.
    let replaces = replace_send::replaceable(ctx, &cfg.chain, identity.expected_chain_id, from)
        .await
        .unwrap_or_default();
    if replaces.as_ref().is_some_and(|r| r.least_price() > ceiling) {
        return Err(replace_send::FEE_TOO_LOW.into());
    }
    // A 1-wei probe to the recipient: a Safe's receive costs more than a
    // plain transfer.
    let gas_limit = provider
        .estimate_gas(
            TransactionRequest::default()
                .with_from(from)
                .with_to(recipient)
                .with_value(U256::from(1u64)),
        )
        .await
        .map_err(|e| {
            format!(
                "The transfer can't be estimated: {}",
                crate::redact::no_urls(&e.to_string())
            )
        })?;
    let fee_budget = fee_quote(
        &provider,
        &cfg.chain,
        identity.expected_chain_id,
        gas_limit,
        ceiling,
    )
    .await?;
    let balance = provider
        .get_balance(from)
        .await
        .map_err(|_| "Balance unavailable")?;
    let value = returnable(balance, fee_budget).ok_or_else(|| {
        format!(
            "Nothing to return on {}: the balance only covers the network fee.",
            crate::kit_chain::display_name(&cfg.chain)
        )
    })?;
    let protected_safes = protected_safes(ctx, &provider, &cfg.chain, role, from).await;
    let protection_active = !protected_safes.is_empty();
    let issued_at = now();
    let plan = Plan {
        identity: identity.clone(),
        chain: cfg.chain.clone(),
        role,
        from,
        recipient,
        recipient_kind,
        balance,
        value,
        fee_budget,
        gas_limit,
        gas_price: ceiling,
        gas_bid: price,
        protection_active,
        protected_safes,
        replaces,
        issued_at,
        expires_at: issued_at + QUOTE_SECONDS,
    };
    let (id, record) = native::create::<Plan, Sent>(&dir(ctx), plan)?;
    Ok(public(
        id,
        &record,
        if record.sent.is_some() {
            "sent"
        } else {
            "prepared"
        },
    ))
}

/// The guardian signs with the watchdog's own configured signer, checked
/// against the reviewed address.
pub(crate) async fn guardian_wallet(
    ctx: &PipelineCtx,
    expected: Address,
) -> Result<EthereumWallet> {
    let path = crate::watchdog_runtime::directory(&ctx.settings.state_dir()).join("watchdog.toml");
    let bytes = crate::watchdog_config::read(&path).map_err(|_| NO_GUARDIAN_WALLET)?;
    let cfg = crate::watchdog_config::parse(&bytes).map_err(|_| NO_GUARDIAN_WALLET)?;
    let wallet = crate::chain::signer::build_wallet(&cfg.guardian, false)
        .await
        .map_err(|_| "The guardian wallet can't be opened right now")?
        .ok_or(NO_GUARDIAN_WALLET)?;
    let address = <EthereumWallet as alloy::network::NetworkWallet<alloy::network::Ethereum>>::default_signer_address(&wallet);
    if address != expected {
        return Err("The guardian wallet on this machine differs from the reviewed one".into());
    }
    Ok(wallet)
}

/// What a fresh signature and a retry must both still satisfy, re-derived from live configuration and the chain: the Safe, the sending wallet, the recipient being a current owner (or the Safe), and protection not having turned on since a review that said it was off.
async fn still_authorized(
    ctx: &PipelineCtx,
    p: &Plan,
    retry: bool,
) -> Result<(crate::settings::MachineConfig, crate::chain::RootProvider)> {
    // After an earlier broadcast, never claim nothing was sent.
    let outcome = if retry {
        RETRY_HELD
    } else {
        "nothing was sent"
    };
    let cfg = scope(ctx, &p.identity)?;
    if cfg.chain != p.chain || p.expires_at - p.issued_at != QUOTE_SECONDS {
        return Err("The plan differs from the configured Safe; prepare it again.".into());
    }
    let provider = provider_for(ctx, &cfg, p.identity.expected_chain_id).await?;
    if wallet_address(ctx, &cfg, p.role)? != p.from
        || p.recipient == p.from
        || recipient_kind(
            p.recipient,
            cfg.safe,
            // Not on record (or not readable): treated as changed.
            &owners(ctx, &p.identity.safe).await.unwrap_or_default(),
        ) != Some(p.recipient_kind)
    {
        return Err(format!(
            "The wallet or the Safe's owner wallets changed since the review; {outcome}. Prepare the plan again."
        ));
    }
    // A Safe now relying on this guardian that the reviewed sentence did not
    // name: the user must see it first.
    if protected_safes(ctx, &provider, &cfg.chain, p.role, p.from)
        .await
        .iter()
        .any(|name| !p.protected_safes.contains(name))
    {
        return Err(format!(
            "Protection was turned on since the review; {outcome}. Prepare the plan again so the user sees what changes."
        ));
    }
    Ok((cfg, provider))
}

/// A saved or fresh transaction is exactly the reviewed transfer.
fn sent_within_plan(p: &Plan, sent: &Sent) -> Result<()> {
    let tx = &sent.tx;
    if tx.chain != p.chain
        || tx.chain_id != p.identity.expected_chain_id
        || tx.from != p.from
        || tx.to != p.recipient
        || tx.value != p.value
        || !tx.data.is_empty()
        || tx.gas_limit != p.gas_limit
        || tx.gas_price > p.gas_price
        || p.replaces
            .as_ref()
            .is_some_and(|r| sent.attempt.nonce != r.nonce || tx.gas_price < r.least_price())
    {
        return Err("The saved transfer differs from the reviewed plan".into());
    }
    native::validate_attempt(tx, &sent.attempt)
}

fn machine_ledger(ctx: &PipelineCtx, id: B256, p: &Plan, sent: &Sent, status: &str) -> Result<()> {
    native::ledger(
        ctx,
        id,
        &p.identity.safe,
        "gas_return",
        &sent.tx,
        &sent.attempt,
        status,
        json!({"role": p.role, "recipient_kind": p.recipient_kind}),
    )
}

/// Send one approved return. Fresh path: every check again (owners read on
/// chain, fee, balance, nothing else in flight), sign once at the live price
/// within the reviewed ceiling. Retry path: identical bytes only, inside the
/// review window. Both: pause and dev mode are checked right before the
/// broadcast, and the signed bytes plus the slot marker are saved first.
/// `owner_signed` is the owner whose signature the tool verified for
/// [`protection_stop`]; without it a guardian is never emptied while
/// protection is on.
pub async fn send(
    ctx: PipelineCtx,
    id: B256,
    confirmed: Option<bool>,
    owner_signed: Option<Address>,
    is_current: impl Fn() -> bool,
) -> Result<Value> {
    let guards: crate::writes::send_gate::SendGuards = (
        ctx.send_lock.clone().lock_owned().await,
        ctx.send_gate.lock().await.map_err(|e| e.to_string())?,
    );
    let mut record = native::load::<Plan, Sent>(&dir(&ctx), id)?;
    let p = record.plan.clone();
    let retry = record.sent.is_some();
    needs_confirmation(&p, confirmed)?;
    // The agent's word is not enough to stop protection: the first broadcast needs the owner's
    // verified signature. A retry rebroadcasts the bytes that signature already allowed.
    if p.role == Role::Guardian && p.protection_active && !retry && owner_signed.is_none() {
        return Err(OWNER_SIGNATURE_NEEDED.into());
    }
    let (_cfg, provider) = still_authorized(&ctx, &p, retry).await?;
    let expired = now() > p.expires_at || now() < p.issued_at;
    if let Some(sent) = &record.sent {
        sent_within_plan(&p, sent)?;
        if matches!(
            native::mined(&provider, sent.attempt.tx_hash).await,
            Ok(Some(_))
        ) || sent.attempt.broadcasts >= native::MAX_BROADCASTS
        {
            return Ok(public(id, &record, "sent"));
        }
        if expired {
            return Err(
                "This plan's review window has passed, so its saved transfer is not sent again. Check get_gas_send_status; prepare a new plan if gas is still to be returned."
                    .into(),
            );
        }
        native::can_broadcast(&ctx)?;
    } else {
        if expired {
            return Err(
                "This plan has expired; prepare it again so the user can review fresh figures."
                    .into(),
            );
        }
        native::can_broadcast(&ctx)?;
        nothing_in_flight(&provider, p.from).await?;
        let price = provider
            .get_gas_price()
            .await
            .map_err(|_| "Gas price unavailable")?;
        ceiling_for(price)?;
        if price > p.gas_price {
            return Err(
                "Network fees rose past what was reviewed; nothing was sent. Prepare the plan again."
                    .into(),
            );
        }
        // Today's price with headroom, so a small rise right after the send does not leave
        // it stuck; never above the reviewed ceiling the approval covers.
        let price = native::with_headroom(price, p.gas_price);
        // Above the transfer it replaces, or a node that still has that one refuses this one.
        let price = p
            .replaces
            .as_ref()
            .map_or(price, |r| price.max(r.least_price()));
        if price > p.gas_price {
            return Err(replace_send::FEE_TOO_LOW.into());
        }
        // No overdraw at the price the transfer is signed at (Base's data and
        // operator fees included): the reviewed amount plus the worst-case
        // fee must fit the live balance. A small fee rise since the review
        // is fine; the amount is the one approved.
        let fee = fee_quote(
            &provider,
            &p.chain,
            p.identity.expected_chain_id,
            p.gas_limit,
            price,
        )
        .await?;
        let balance = provider
            .get_balance(p.from)
            .await
            .map_err(|_| "Balance unavailable")?;
        if p.value.checked_add(fee).is_none_or(|need| need > balance) {
            return Err(
                "The balance no longer covers this amount plus the network fee; nothing was sent. Prepare the plan again."
                    .into(),
            );
        }
        let wallet = match p.role {
            Role::Operator => ctx
                .wallet
                .clone()
                .ok_or("The agent's wallet is unavailable")?,
            // The watchdog is a separate process and can race this send for the guardian's nonce; reachable only after the user confirmed that protection stops.
            Role::Guardian => guardian_wallet(&ctx, p.from).await?,
        };
        let endpoint = ctx
            .settings
            .rpc_urls
            .get(&p.chain)
            .and_then(|e| e.primary())
            .ok_or("RPC unavailable")?;
        let nonce = replace_send::number_for(
            &ctx,
            &p.chain,
            p.identity.expected_chain_id,
            p.from,
            p.replaces.as_ref(),
            &return_op(id),
        )
        .await?;
        let tx = NativeTx {
            chain: p.chain.clone(),
            chain_id: p.identity.expected_chain_id,
            from: p.from,
            to: p.recipient,
            value: p.value,
            data: Default::default(),
            gas_limit: p.gas_limit,
            gas_price: price,
        };
        let attempt = native::sign(wallet, endpoint, &tx, nonce).await?;
        let fresh = Sent { tx, attempt };
        sent_within_plan(&p, &fresh)?;
        record.sent = Some(fresh);
    }
    if !is_current() {
        return Err(if retry {
            format!("Orbit's configuration changed, so {RETRY_HELD}.")
        } else {
            "Orbit's configuration changed before sending; nothing was sent.".into()
        });
    }
    // A pause can be set while the reads above were in flight: look again
    // immediately before the broadcast, on both paths.
    native::can_broadcast(&ctx)?;
    let sent = record.sent.as_mut().ok_or("Nothing to send")?;
    sent.attempt.broadcasts += 1;
    // Signed bytes and the slot marker are saved before the broadcast: a lost response is retried with identical bytes, and the cancel's slot check sees this send at its nonce.
    native::save(&dir(&ctx), id, &record)?;
    let sent = record.sent.clone().ok_or("Nothing to send")?;
    machine_ledger(
        &ctx,
        id,
        &p,
        &sent,
        crate::reliability::status::SEND_UNCONFIRMED,
    )?;
    native::audit_send_requested(
        &ctx,
        "return_gas",
        &p.identity.safe,
        id,
        sent.attempt.tx_hash,
    );
    let task = crate::writes::send_gate::spawn_guarded_send(guards, async move {
        let outcome = native::broadcast(&provider, &sent.attempt).await;
        native::audit_send_outcome(
            &ctx,
            "return_gas",
            &p.identity.safe,
            id,
            sent.attempt.tx_hash,
            outcome,
        );
        let persisted = machine_ledger(
            &ctx,
            id,
            &p,
            &sent,
            if outcome == "submitted" {
                crate::reliability::status::PENDING
            } else {
                crate::reliability::status::SEND_UNCONFIRMED
            },
        );
        let mut value = public(id, &record, outcome);
        if persisted.is_err() {
            value["activity_update_unverified"] = true.into();
        }
        value
    });
    task.await
        .map(|(value, _guards)| value)
        .map_err(|_| "The send's outcome is unverified; check get_gas_send_status.".into())
}

/// Whether this unseen return is proven never to have been on the network; its row says so then.
/// One ever read as mined is never asked again.
async fn never_sent(ctx: &PipelineCtx, id: B256, p: &Plan, sent: &Sent) -> bool {
    let op = return_op(id);
    let recorded = ctx
        .indexer
        .lock()
        .ok()
        .and_then(|store| store.get_operation(&op).ok().flatten())
        .map(|row| row.status);
    let closed = crate::reliability::status::NOT_ON_CHAIN;
    match recorded.as_deref() {
        Some(status) if status == closed => return true,
        Some(crate::reliability::status::EXECUTED | crate::reliability::status::REVERTED)
        | None => return false,
        Some(_) => {}
    }
    replace_send::never_on_chain(ctx, &op, &sent.tx, &sent.attempt).await
        && machine_ledger(ctx, id, p, sent, closed).is_ok()
}

/// One return that is still open after its review window, looked at like the status tool does, so
/// it is settled without anyone asking. The one looked at longest ago comes first.
pub(crate) async fn look(
    ctx: &PipelineCtx,
    looked: &mut std::collections::BTreeMap<B256, i64>,
    at: i64,
) {
    let open: std::collections::BTreeMap<B256, i64> = ctx
        .indexer
        .lock()
        .ok()
        .and_then(|store| store.pending_operations().ok())
        .unwrap_or_default()
        .iter()
        .filter(|row| at.saturating_sub(row.created_unix) > QUOTE_SECONDS)
        .filter_map(|row| {
            let id = row.id.strip_prefix("gas_return:")?.parse().ok()?;
            Some((id, row.created_unix))
        })
        .collect();
    looked.retain(|id, _| open.contains_key(id));
    let next = open
        .iter()
        .min_by_key(|(id, created)| (looked.get(*id).copied().unwrap_or(i64::MIN), **created));
    if let Some((id, _)) = next {
        looked.insert(*id, at);
        if let Err(e) = status(ctx, *id).await {
            tracing::debug!(plan = %id, reason = %crate::redact::scrub(&e), "an open gas return could not be checked");
        }
    }
}

pub async fn status(ctx: &PipelineCtx, id: B256) -> Result<Value> {
    let record = native::load::<Plan, Sent>(&dir(ctx), id)?;
    let p = &record.plan;
    let Some(sent) = &record.sent else {
        return Ok(public(
            id,
            &record,
            if now() > p.expires_at {
                "expired"
            } else {
                "prepared"
            },
        ));
    };
    sent_within_plan(p, sent)?;
    let provider = match ctx.providers.get(&p.chain) {
        Ok(provider)
            if provider.get_chain_id().await.ok() == Some(p.identity.expected_chain_id) =>
        {
            Some(provider)
        }
        _ => None,
    };
    // No receipt is never read as "nothing moved": without a confirmed
    // outcome the status says plainly that it can't confirm yet.
    let mined = match provider {
        // A failed read and a `null` receipt are both "can't confirm yet".
        Some(provider) => native::mined(provider, sent.attempt.tx_hash)
            .await
            .unwrap_or_default(),
        None => None,
    };
    // Dust, said plainly: what is still in the wallet once the return landed.
    let left = match (mined, provider) {
        (Some(true), Some(provider)) => provider.get_balance(p.from).await.ok(),
        _ => None,
    };
    if let Some(ok) = mined {
        // Best effort: the row follows the receipt.
        let _ = machine_ledger(
            ctx,
            id,
            p,
            sent,
            if ok {
                crate::reliability::status::EXECUTED
            } else {
                crate::reliability::status::REVERTED
            },
        );
    }
    // No sign of it: the transfer it replaces went through instead, it is proven never to have
    // been on the network, or a new plan can replace it.
    let earlier = mined.is_none()
        && replace_send::earlier_went_through(ctx, &p.chain, p.replaces.as_ref()).await;
    let gone = mined.is_none() && never_sent(ctx, id, p, sent).await;
    let can_be_replaced = mined.is_none()
        && !earlier
        && !gone
        && now() > p.expires_at
        && replace_send::replaceable(ctx, &p.chain, p.identity.expected_chain_id, p.from)
            .await
            .is_ok_and(|r| r.is_some_and(|r| r.hashes.contains(&sent.attempt.tx_hash)));
    let unseen = replace_send::unseen_words(ctx, &format!("gas_return:{id}"), UNCONFIRMED);
    let line = match (mined, left) {
        (Some(true), Some(left)) if left.is_zero() => {
            format!("Returned. Nothing is left in {}.", p.role.words())
        }
        (Some(true), Some(left)) => format!(
            "Returned. {} is left in {}, the unused part of the fee allowance; it is too little to send back on its own.",
            units(&p.chain, left),
            p.role.words()
        ),
        (Some(true), None) => {
            "Returned. A little may be left behind from the fee allowance.".to_owned()
        }
        (Some(false), _) => {
            "The transfer failed on chain; nothing was moved. Prepare a new plan.".to_owned()
        }
        (None, _) if earlier => replace_send::EARLIER_WENT_THROUGH.to_owned(),
        (None, _) if gone => NOT_ON_CHAIN.to_owned(),
        (None, _) if can_be_replaced => replace_send::CAN_BE_REPLACED.to_owned(),
        (None, _) => unseen.0,
    };
    let mut value = public(id, &record, if gone { "not_on_chain" } else { "sent" });
    value["source_confirmed"] = if gone { json!(false) } else { json!(mined) };
    if can_be_replaced {
        value["can_be_replaced"] = json!(true);
    }
    value["left_raw"] = json!(left.map(|l| l.to_string()));
    value["status_line"] = json!(line);
    value["next"] = json!(if can_be_replaced {
        "Tell the user the status_line. If they still want it, call prepare_gas_return for the same wallet again and show them the new plan; it needs their approval like any other."
    } else if mined.is_none() && !gone && !earlier {
        unseen.1
    } else if earlier {
        "Tell the user the status_line. Call get_gas_send_status again later."
    } else {
        "Tell the user the status_line. Nothing more to track for this plan."
    });
    Ok(value)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn plan(role: Role, protection_active: bool) -> Plan {
        Plan {
            identity: crate::watchdog_settings::Identity {
                safe: "demo".into(),
                expected_safe: Address::repeat_byte(5),
                expected_chain_id: 1,
            },
            chain: "mainnet".into(),
            role,
            from: Address::repeat_byte(1),
            recipient: Address::repeat_byte(5),
            recipient_kind: RecipientKind::Safe,
            balance: U256::from(100u64),
            value: U256::from(90u64),
            fee_budget: U256::from(10u64),
            gas_limit: 30_000,
            gas_price: 2,
            gas_bid: 1,
            protection_active,
            protected_safes: if protection_active {
                vec!["demo".into()]
            } else {
                vec![]
            },
            replaces: None,
            issued_at: 1,
            expires_at: 301,
        }
    }

    #[test]
    fn gas_goes_back_only_to_a_current_owner_or_the_safe() {
        let safe = Address::repeat_byte(5);
        let owners = [Address::repeat_byte(7), Address::repeat_byte(8)];
        assert_eq!(
            recipient_kind(safe, safe, &owners),
            Some(RecipientKind::Safe)
        );
        assert_eq!(
            recipient_kind(owners[1], safe, &owners),
            Some(RecipientKind::Owner)
        );
        assert_eq!(recipient_kind(Address::repeat_byte(9), safe, &owners), None);
        assert_eq!(recipient_kind(Address::ZERO, safe, &[Address::ZERO]), None);
    }

    #[test]
    fn the_amount_is_the_balance_less_the_fee_budget_and_never_zero() {
        assert_eq!(
            returnable(U256::from(100u64), U256::from(10u64)),
            Some(U256::from(90u64))
        );
        assert_eq!(returnable(U256::from(10u64), U256::from(10u64)), None);
        assert_eq!(returnable(U256::from(5u64), U256::from(10u64)), None);
    }

    #[test]
    fn emptying_the_guardian_while_protection_is_on_needs_confirmation() {
        let guarded = plan(Role::Guardian, true);
        assert_eq!(needs_confirmation(&guarded, None), Err(PROTECTION_STOPS));
        assert_eq!(
            needs_confirmation(&guarded, Some(false)),
            Err(PROTECTION_STOPS)
        );
        assert_eq!(needs_confirmation(&guarded, Some(true)), Ok(()));
        assert_eq!(
            needs_confirmation(&plan(Role::Guardian, false), None),
            Ok(())
        );
        assert_eq!(
            needs_confirmation(&plan(Role::Operator, true), None),
            Ok(())
        );
        assert!(
            sentence(&guarded).contains("can no longer pause"),
            "said before approval"
        );
        assert!(!sentence(&plan(Role::Operator, false)).contains("pause"));
    }

    #[test]
    fn a_tiny_fee_is_not_rounded_up_into_a_real_cost() {
        let mut p = plan(Role::Operator, false);
        p.fee_budget = U256::from(258_333_865_502u64); // 0.00000026 ETH
        assert!(sentence(&p).contains("Less than 0.0001 ETH stays behind"));
        p.fee_budget = U256::from(10u64).pow(U256::from(14)) * U256::from(3u64);
        assert!(sentence(&p).contains("Up to 0.0003 ETH stays behind"));
    }

    #[test]
    fn after_a_send_next_only_tracks_it() {
        let p = plan(Role::Guardian, true);
        assert!(next_words(&p, false, "prepared").contains("only after they approve both"));
        assert!(next_words(&p, false, "prepared").contains("the owner's signature"));
        let after = next_words(&p, true, "submitted");
        assert!(after.contains("get_gas_send_status") && !after.contains("Call send_prepared_gas"));
        assert!(!next_words(&p, false, "expired").contains("send_prepared_gas"));
    }

    #[test]
    fn a_return_plan_refuses_unknown_fields() {
        let mut value = serde_json::to_value(plan(Role::Operator, false)).unwrap();
        assert!(serde_json::from_value::<Plan>(value.clone()).is_ok());
        value["recipient_override"] = serde_json::json!("0x01");
        assert!(serde_json::from_value::<Plan>(value).is_err());
    }

    // ── End to end against a local RPC stub (no network) ───────────────

    use crate::chain::ProvidersExt as _;
    use alloy::{
        consensus::{Transaction as _, TxEnvelope},
        eips::Decodable2718 as _,
        primitives::Bytes,
        signers::local::PrivateKeySigner,
        sol_types::SolValue,
    };
    use std::sync::{Arc, Mutex};

    const SAFE: Address = Address::repeat_byte(0);
    const PRICE: u128 = 1_000_000_000;
    const GAS: u64 = 30_000;

    pub(crate) fn safe() -> Address {
        "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap()
    }
    fn module() -> Address {
        "0x0000000000000000000000000000000000000002"
            .parse()
            .unwrap()
    }
    fn other_safe() -> Address {
        Address::repeat_byte(0x0b)
    }
    fn other_module() -> Address {
        Address::repeat_byte(0x0c)
    }
    const ORACLE: Address = alloy::primitives::address!("420000000000000000000000000000000000000f");

    pub(crate) struct Stub {
        chain_id: u64,
        /// Base's L1 data fee, as the rollup fee oracle quotes it.
        l1_fee: u128,
        /// The second Safe's module (`other_module()`); `None` unreadable.
        other_is_guardian: Option<bool>,
        owners: Vec<Address>,
        /// `None`: the module can't be read.
        pub(crate) is_guardian: Option<bool>,
        pub(crate) balance: U256,
        pub(crate) price: u128,
        pub(crate) pending_nonce: u64,
        pub(crate) latest_nonce: u64,
        pub(crate) mined: Option<bool>,
        /// Only this transaction has the receipt; `None`: every one asked about.
        pub(crate) mined_hash: Option<B256>,
        /// The network has the transaction, though it isn't mined.
        pub(crate) known: bool,
        /// The network takes nothing that is sent to it.
        pub(crate) refuses: bool,
        pub(crate) finalized: u64,
        /// The newest "safe" block and its age in seconds; `None`: the same as the final one.
        pub(crate) safe: Option<(u64, u64)>,
        /// How old the final one is, in seconds.
        pub(crate) block_age: u64,
        receipt_error: bool,
        sends: Vec<Bytes>,
        on_nonce: Option<Box<dyn Fn() + Send>>,
    }

    impl Stub {}

    pub(crate) type Shared = Arc<Mutex<Stub>>;

    fn is_mined(s: &Stub, hash: &Value) -> Option<bool> {
        s.mined
            .filter(|_| s.mined_hash.is_none_or(|h| *hash == json!(h)))
    }

    /// Who signed the transaction `hash` that was sent here, and at which number.
    fn sent_as(s: &Stub, hash: &Value) -> Option<(Address, u64)> {
        use alloy::consensus::transaction::SignerRecoverable as _;
        let raw = s
            .sends
            .iter()
            .find(|raw| *hash == json!(alloy::primitives::keccak256(raw)))?;
        let tx = TxEnvelope::decode_2718(&mut raw.as_ref()).ok()?;
        Some((tx.recover_signer().ok()?, tx.nonce()))
    }

    fn answer(s: &mut Stub, req: &Value) -> Value {
        let word = |n: u128| json!(format!("0x{n:x}"));
        match req["method"].as_str().unwrap() {
            "eth_chainId" => word(s.chain_id as u128),
            "eth_blockNumber" => word(0x10),
            "eth_gasPrice" => word(s.price),
            "eth_estimateGas" => word(GAS as u128),
            "eth_getBalance" => json!(format!("0x{:x}", s.balance)),
            "eth_call" => {
                let to: Address = req["params"][0]["to"].as_str().unwrap().parse().unwrap();
                let input = req["params"][0]["input"]
                    .as_str()
                    .or(req["params"][0]["data"].as_str())
                    .unwrap_or("0x");
                if to == ORACLE {
                    // isIsthmus() carries no argument: answer false; else
                    // getL1FeeUpperBound(size).
                    if input.len() == 10 {
                        json!(Bytes::from(false.abi_encode()))
                    } else {
                        json!(Bytes::from(U256::from(s.l1_fee).abi_encode()))
                    }
                } else if to == other_module() {
                    match s.other_is_guardian {
                        Some(on) => json!(Bytes::from(on.abi_encode())),
                        None => json!("0x"),
                    }
                } else if (to == safe() || to == other_safe()) && input.starts_with("0xe75235b8") {
                    // getThreshold(), read with the owners.
                    json!(Bytes::from(U256::from(1).abi_encode()))
                } else if to == safe() || to == other_safe() {
                    json!(Bytes::from((s.owners.clone(),).abi_encode_params()))
                } else if to == module() {
                    match s.is_guardian {
                        Some(on) => json!(Bytes::from(on.abi_encode())),
                        None => json!("0x"),
                    }
                } else {
                    panic!("unexpected call to {to}")
                }
            }
            "eth_getTransactionCount" => {
                if req["params"][1] == "pending" {
                    if let Some(hook) = &s.on_nonce {
                        hook();
                    }
                    word(s.pending_nonce as u128)
                } else {
                    word(s.latest_nonce as u128)
                }
            }
            "eth_sendRawTransaction" => {
                let raw: Bytes = req["params"][0].as_str().unwrap().parse().unwrap();
                let hash = alloy::primitives::keccak256(&raw);
                s.sends.push(raw);
                if s.refuses {
                    return json!(B256::ZERO);
                }
                json!(hash)
            }
            "eth_getTransactionByHash" => {
                let own = sent_as(s, &req["params"][0]);
                if s.known {
                    json!({"hash": req["params"][0], "blockNumber": null})
                } else if let (Some((from, nonce)), Some(_)) = (own, is_mined(s, &req["params"][0]))
                {
                    json!({"hash": req["params"][0], "blockNumber": "0x10",
                        "blockHash": B256::repeat_byte(5), "from": from,
                        "nonce": format!("0x{nonce:x}")})
                } else {
                    Value::Null
                }
            }
            "eth_getBlockByNumber" => {
                let (number, age) = s
                    .safe
                    .filter(|_| req["params"][0] == "safe")
                    .unwrap_or((s.finalized, s.block_age));
                let now = chrono::Utc::now().timestamp() as u64;
                json!({"number": format!("0x{number:x}"),
                    "timestamp": format!("0x{:x}", now - age),
                    "hash": B256::repeat_byte(9), "transactions": []})
            }
            "eth_feeHistory" => json!({"oldestBlock": "0xf", "gasUsedRatio": [0.5],
                "baseFeePerGas": [word(s.price), word(s.price)], "reward": [["0x1"]]}),
            "eth_getTransactionReceipt" => match is_mined(s, &req["params"][0]) {
                None => Value::Null,
                Some(ok) => json!({"transactionHash": req["params"][0],
                    "transactionIndex": "0x0", "blockHash": B256::repeat_byte(5),
                    "blockNumber": "0x10", "to": SAFE,
                    "from": sent_as(s, &req["params"][0]).map_or(SAFE, |(from, _)| from),
                    "cumulativeGasUsed": "0x5208", "gasUsed": "0x5208",
                    "contractAddress": null, "logs": [],
                    "logsBloom": format!("0x{}", "00".repeat(256)),
                    "status": if ok { "0x1" } else { "0x0" },
                    "effectiveGasPrice": "0x3b9aca00", "type": "0x0"}),
            },
            method => panic!("unexpected RPC {method}"),
        }
    }

    pub(crate) struct Fixture {
        pub(crate) dir: tempfile::TempDir,
        /// The tool surface over the same state directory; a test that goes through a tool
        /// first copies `ctx` into it.
        pub(crate) service: crate::tools::Service,
        pub(crate) ctx: PipelineCtx,
        pub(crate) stub: Shared,
        pub(crate) url: String,
        /// The Safe's one owner on record: the Anvil #0 test key's address.
        pub(crate) owner: Address,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    pub(crate) async fn fixture() -> Fixture {
        use axum::{Json, Router, extract::State, routing::post};
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let operator = PrivateKeySigner::random();
        let owner: Address = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
            .parse()
            .unwrap();
        let stub: Shared = Arc::new(Mutex::new(Stub {
            chain_id: 1,
            l1_fee: 1_000,
            other_is_guardian: Some(false),
            owners: vec![owner],
            is_guardian: Some(true),
            balance: U256::from(10u128.pow(16)),
            price: PRICE,
            pending_nonce: 4,
            latest_nonce: 4,
            mined: None,
            mined_hash: None,
            known: false,
            refuses: false,
            finalized: 0x10,
            safe: None,
            block_age: 60,
            receipt_error: false,
            sends: vec![],
            on_nonce: None,
        }));
        let app = Router::new()
            .route(
                "/",
                post(
                    |State(s): State<Shared>, Json(req): Json<Value>| async move {
                        let mut s = s.lock().unwrap();
                        if s.receipt_error && req["method"] == "eth_getTransactionReceipt" {
                            return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                            "error": {"code": -32000, "message": "upstream unavailable"}}));
                        }
                        let result = answer(&mut s, &req);
                        Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
                    },
                ),
            )
            .with_state(stub.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        ctx.settings.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::One(url.clone()),
        );
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        ctx.operator = Some(operator.address());
        ctx.wallet = Some(operator.into());
        // The demo Safe's owners on record.
        let pin = crate::onboard::owner_pin::OwnerPin::new(
            1,
            safe(),
            &[owner],
            1,
            crate::onboard::owner_pin::PinSource::SetupBatch,
        )
        .unwrap();
        crate::onboard::owner_pin::save_first(dir.path(), "mainnet", &pin).unwrap();
        Fixture {
            dir,
            service,
            ctx,
            stub,
            url,
            owner,
            server,
        }
    }

    pub(crate) fn identity() -> Identity {
        Identity {
            safe: "demo".into(),
            expected_safe: safe(),
            expected_chain_id: 1,
        }
    }

    pub(crate) fn sends(f: &Fixture) -> Vec<Bytes> {
        f.stub.lock().unwrap().sends.clone()
    }

    pub(crate) fn id_of(v: &Value) -> B256 {
        v["plan_id"].as_str().unwrap().parse().unwrap()
    }

    /// The watchdog's own guardian signer (an encrypted keystore with a 0600
    /// passphrase file), declared as this Safe's guardian.
    pub(crate) fn install_guardian(f: &mut Fixture) -> Address {
        let keys = f.dir.path().join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let (signer, _) = PrivateKeySigner::new_keystore(
            &keys,
            &mut rand::thread_rng(),
            "test-passphrase",
            Some("guardian.json"),
        )
        .unwrap();
        // As Orbit's own keystore-create writes it: the public address beside the encrypted key.
        let file = keys.join("guardian.json");
        let mut keystore: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        keystore["address"] = json!(signer.address());
        std::fs::write(&file, keystore.to_string()).unwrap();
        let pass = keys.join("guardian.pass");
        std::fs::write(&pass, "test-passphrase").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&pass, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let runtime = crate::watchdog_runtime::directory(&f.ctx.settings.state_dir());
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("watchdog.toml"),
            format!(
                "[rpc_urls]\nmainnet = \"{}\"\n\n[safes.demo]\nchain = \"mainnet\"\nmodule = \"{:#x}\"\nsafe = \"{:#x}\"\n\n[guardian]\ntype = \"keystore\"\npath = \"{}\"\npassphrase_file = \"{}\"\n",
                f.url,
                module(),
                safe(),
                keys.join("guardian.json").display(),
                pass.display()
            ),
        )
        .unwrap();
        f.ctx
            .settings
            .machines
            .get_mut("demo")
            .unwrap()
            .guardian_address = Some(signer.address());
        signer.address()
    }

    #[tokio::test]
    async fn a_reviewed_return_goes_to_the_safe_tracked_as_operator_native() {
        let f = fixture().await;
        let v = prepare(&f.ctx, &identity(), Role::Operator, safe())
            .await
            .unwrap();
        assert_eq!(v["status"], "prepared", "{v}");
        let fee = U256::from(GAS) * U256::from(PRICE * 2);
        let value = U256::from(10u128.pow(16)) - fee;
        assert_eq!(
            v["value_raw"],
            value.to_string(),
            "balance less the fee budget"
        );
        assert_eq!(v["recipient_kind"], "safe");
        assert!(!v["sentence"].as_str().unwrap().contains("pause"));
        let id = id_of(&v);
        let out = send(f.ctx.clone(), id, None, None, || true).await.unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        let raw = sends(&f);
        assert_eq!(raw.len(), 1);
        let tx = TxEnvelope::decode_2718(&mut raw[0].as_ref()).unwrap();
        assert_eq!(tx.to(), Some(safe()));
        assert_eq!(tx.value(), value);
        assert!(tx.input().is_empty());
        assert_eq!(tx.nonce(), 4);
        let row = f
            .ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("gas_return:{id}"))
            .unwrap()
            .unwrap();
        assert_eq!(row.kind, "operator_native", "never a bridge");
        assert_eq!(row.status, crate::reliability::status::PENDING);
        let probe = crate::reliability::parse_broadcast_probe(&row.detail_json)
            .expect("slot marker saved with the send");
        assert_eq!(probe.nonce, 4);
        // A second send of the same plan rebroadcasts the identical bytes.
        send(f.ctx.clone(), id, None, None, || true).await.unwrap();
        assert_eq!(sends(&f)[1], raw[0]);
        // Unconfirmed: said plainly, never read as "nothing moved", even
        // once the wallet's nonce has moved on, and a failed receipt read
        // is the same "can't confirm yet".
        f.stub.lock().unwrap().latest_nonce = 9;
        let st = status(&f.ctx, id).await.unwrap();
        assert!(crate::writes::replace_send::tests::says(&st, UNCONFIRMED));
        f.stub.lock().unwrap().receipt_error = true;
        let st = status(&f.ctx, id).await.unwrap();
        assert!(crate::writes::replace_send::tests::says(&st, UNCONFIRMED));
        assert_eq!(st["source_confirmed"], Value::Null);
        f.stub.lock().unwrap().receipt_error = false;
        // Mined: what is left (the unused fee allowance) is said plainly.
        {
            let mut s = f.stub.lock().unwrap();
            s.mined = Some(true);
            s.balance = U256::from(12_345_000_000_000u64);
        }
        let st = status(&f.ctx, id).await.unwrap();
        let line = st["status_line"].as_str().unwrap();
        assert!(line.starts_with("Returned."), "{line}");
        assert!(line.contains("is left in the agent's wallet"), "{line}");
        assert_eq!(st["left_raw"], "12345000000000");
    }

    #[tokio::test]
    async fn no_one_but_a_current_owner_or_the_safe_receives_gas() {
        let f = fixture().await;
        let err = prepare(
            &f.ctx,
            &identity(),
            Role::Operator,
            Address::repeat_byte(0x99),
        )
        .await
        .unwrap_err();
        assert!(err.contains("current owner"), "{err}");
        let v = prepare(&f.ctx, &identity(), Role::Operator, f.owner)
            .await
            .unwrap();
        assert_eq!(v["recipient_kind"], "owner");
        // The owner is removed between the review and the send: re-read on
        // chain, refused, nothing signed.
        f.stub.lock().unwrap().owners = vec![Address::repeat_byte(0x78)];
        let err = send(f.ctx.clone(), id_of(&v), None, None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("owner wallets changed"), "{err}");
        assert!(sends(&f).is_empty());
    }

    #[tokio::test]
    async fn nothing_to_return_when_the_balance_only_covers_the_fee() {
        let f = fixture().await;
        f.stub.lock().unwrap().balance = U256::from(GAS) * U256::from(PRICE * 2);
        let err = prepare(&f.ctx, &identity(), Role::Operator, safe())
            .await
            .unwrap_err();
        assert!(err.starts_with("Nothing to return"), "{err}");
    }

    #[tokio::test]
    async fn a_pause_set_right_before_signing_sends_nothing() {
        let f = fixture().await;
        let id = id_of(
            &prepare(&f.ctx, &identity(), Role::Operator, safe())
                .await
                .unwrap(),
        );
        let indexer = f.ctx.indexer.clone();
        let hook: Box<dyn Fn() + Send> = Box::new(move || {
            indexer
                .lock()
                .unwrap()
                .set_flag("execution_paused", "true")
                .unwrap();
        });
        f.stub.lock().unwrap().on_nonce = Some(hook);
        let err = send(f.ctx.clone(), id, None, None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("unpaused"), "{err}");
        assert!(sends(&f).is_empty(), "nothing broadcast");
    }

    #[tokio::test]
    async fn another_transfer_still_on_its_way_blocks_a_return() {
        let f = fixture().await;
        let id = id_of(
            &prepare(&f.ctx, &identity(), Role::Operator, safe())
                .await
                .unwrap(),
        );
        f.stub.lock().unwrap().pending_nonce = 5;
        let err = send(f.ctx.clone(), id, None, None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("still on its way"), "{err}");
        assert!(sends(&f).is_empty());
    }

    #[tokio::test]
    async fn the_guardian_is_emptied_only_after_the_user_confirms_protection_stops() {
        let mut f = fixture().await;
        let guardian = install_guardian(&mut f);
        let v = prepare(&f.ctx, &identity(), Role::Guardian, f.owner)
            .await
            .unwrap();
        assert_eq!(v["protection_active"], true);
        assert!(
            v["sentence"]
                .as_str()
                .unwrap()
                .contains("can no longer pause it")
        );
        let id = id_of(&v);
        for confirmed in [None, Some(false)] {
            let err = send(f.ctx.clone(), id, confirmed, None, || true)
                .await
                .unwrap_err();
            assert_eq!(err, PROTECTION_STOPS);
        }
        assert!(sends(&f).is_empty());
        // The agent's own confirmation is not enough while protection is on: without the
        // owner's verified signature nothing is signed or sent.
        let err = send(f.ctx.clone(), id, Some(true), None, || true)
            .await
            .unwrap_err();
        assert_eq!(err, OWNER_SIGNATURE_NEEDED);
        assert!(sends(&f).is_empty());
        let out = send(f.ctx.clone(), id, Some(true), Some(f.owner), || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        let raw = sends(&f);
        let tx = TxEnvelope::decode_2718(&mut raw[0].as_ref()).unwrap();
        use alloy::consensus::transaction::SignerRecoverable as _;
        assert_eq!(
            tx.recover_signer().unwrap(),
            guardian,
            "the watchdog's own signer"
        );
        assert_eq!(tx.to(), Some(f.owner));
        // A retry rebroadcasts the bytes that signature allowed; it asks for no second one.
        send(f.ctx.clone(), id, Some(true), None, || true)
            .await
            .unwrap();
        assert_eq!(sends(&f)[1], raw[0]);
    }

    /// What the owner signs names the network, where the gas goes and which Safes lose their
    /// pause; it carries no amount or plan id, so a plan prepared again asks the same question.
    #[tokio::test]
    async fn the_owner_is_asked_only_when_a_protecting_guardian_is_emptied() {
        let mut f = fixture().await;
        let guardian = install_guardian(&mut f);
        let operator = id_of(
            &prepare(&f.ctx, &identity(), Role::Operator, f.owner)
                .await
                .unwrap(),
        );
        assert!(protection_stop(&f.ctx, operator).unwrap().is_none());
        let first = id_of(
            &prepare(&f.ctx, &identity(), Role::Guardian, f.owner)
                .await
                .unwrap(),
        );
        let stop = protection_stop(&f.ctx, first).unwrap().unwrap();
        assert_eq!(stop.safes, ["demo"]);
        assert_eq!(
            stop.sentence,
            "Orbit will send the gas left in the guardian on Ethereum to the owner wallet 0xf39f…2266. Protection is on for your Safe demo: after this the guardian can no longer pause it. Signing this lets it go ahead."
        );
        assert_eq!(
            stop.facts,
            json!({"chain_id": 1, "guardian": guardian, "recipient": f.owner})
        );
        // Another balance, another plan: the same question.
        f.stub.lock().unwrap().balance += U256::from(1u64);
        let second = id_of(
            &prepare(&f.ctx, &identity(), Role::Guardian, f.owner)
                .await
                .unwrap(),
        );
        assert_ne!(first, second);
        let again = protection_stop(&f.ctx, second).unwrap().unwrap();
        assert_eq!(
            (again.safes, again.facts, again.sentence),
            (stop.safes, stop.facts, stop.sentence)
        );
        // Protection off: no owner question, as before.
        f.stub.lock().unwrap().is_guardian = Some(false);
        let off = id_of(
            &prepare(&f.ctx, &identity(), Role::Guardian, safe())
                .await
                .unwrap(),
        );
        assert!(protection_stop(&f.ctx, off).unwrap().is_none());
        let out = send(f.ctx.clone(), off, None, None, || true).await.unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
    }

    #[tokio::test]
    async fn an_unreadable_module_counts_as_protection_on() {
        let mut f = fixture().await;
        install_guardian(&mut f);
        f.stub.lock().unwrap().is_guardian = None;
        let v = prepare(&f.ctx, &identity(), Role::Guardian, safe())
            .await
            .unwrap();
        assert_eq!(v["protection_active"], true);
    }

    #[tokio::test]
    async fn protection_turned_on_after_the_review_needs_a_new_review() {
        let mut f = fixture().await;
        install_guardian(&mut f);
        f.stub.lock().unwrap().is_guardian = Some(false);
        let id = id_of(
            &prepare(&f.ctx, &identity(), Role::Guardian, safe())
                .await
                .unwrap(),
        );
        f.stub.lock().unwrap().is_guardian = Some(true);
        let err = send(f.ctx.clone(), id, Some(true), None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("Protection was turned on"), "{err}");
        assert!(sends(&f).is_empty());
    }

    #[tokio::test]
    async fn without_the_watchdogs_signer_the_guardian_wallet_is_not_opened() {
        let f = fixture().await;
        let mut ctx = f.ctx.clone();
        ctx.settings
            .machines
            .get_mut("demo")
            .unwrap()
            .guardian_address = Some(Address::repeat_byte(0x44));
        f.stub.lock().unwrap().is_guardian = Some(false);
        let id = id_of(
            &prepare(&ctx, &identity(), Role::Guardian, safe())
                .await
                .unwrap(),
        );
        let err = send(ctx, id, None, None, || true).await.unwrap_err();
        assert_eq!(err, NO_GUARDIAN_WALLET);
        assert!(sends(&f).is_empty());
    }

    /// Move the demo Safe to another network served by the same stub.
    async fn move_to(f: &mut Fixture, chain: &str, chain_id: u64) -> Identity {
        f.stub.lock().unwrap().chain_id = chain_id;
        f.ctx.settings.machines.get_mut("demo").unwrap().chain = chain.into();
        f.ctx
            .settings
            .rpc_urls
            .insert(chain.into(), crate::settings::Endpoints::One(f.url.clone()));
        f.ctx.providers = crate::chain::Providers::from_settings(&f.ctx.settings)
            .await
            .unwrap();
        // The Safe's owners on record on that network too.
        let pin = crate::onboard::owner_pin::OwnerPin::new(
            chain_id,
            safe(),
            &[f.owner],
            1,
            crate::onboard::owner_pin::PinSource::SetupBatch,
        )
        .unwrap();
        crate::onboard::owner_pin::save_first(f.dir.path(), chain, &pin).unwrap();
        Identity {
            safe: "demo".into(),
            expected_safe: safe(),
            expected_chain_id: chain_id,
        }
    }

    /// A second Safe on the same network, protected by the same guardian.
    fn add_other_safe(f: &mut Fixture, guardian: Address) {
        let mut other = f.ctx.settings.machines["demo"].clone();
        other.safe = other_safe();
        other.module = other_module();
        other.guardian_address = Some(guardian);
        f.ctx.settings.machines.insert("savings".into(), other);
    }

    /// One guardian serves every Safe on a network; protection on any of them needs the confirmation, and the sentence names them.
    #[tokio::test]
    async fn a_guardian_shared_with_another_protected_safe_needs_confirmation() {
        let mut f = fixture().await;
        let guardian = install_guardian(&mut f);
        add_other_safe(&mut f, guardian);
        {
            let mut s = f.stub.lock().unwrap();
            s.is_guardian = Some(false);
            s.other_is_guardian = Some(true);
        }
        let v = prepare(&f.ctx, &identity(), Role::Guardian, safe())
            .await
            .unwrap();
        assert_eq!(v["protection_active"], true, "{v}");
        let sentence = v["sentence"].as_str().unwrap();
        assert!(sentence.contains("savings"), "{sentence}");
        assert!(sentence.contains("can no longer pause"), "{sentence}");
        let err = send(f.ctx.clone(), id_of(&v), None, None, || true)
            .await
            .unwrap_err();
        assert_eq!(err, PROTECTION_STOPS);
        assert!(sends(&f).is_empty());
        // Unreadable on the other Safe counts as on.
        f.stub.lock().unwrap().other_is_guardian = None;
        let v = prepare(&f.ctx, &identity(), Role::Guardian, f.owner)
            .await
            .unwrap();
        assert_eq!(v["protection_active"], true);
        // Off everywhere at review, then on for the other Safe: a new review.
        f.stub.lock().unwrap().other_is_guardian = Some(false);
        let id = id_of(
            &prepare(&f.ctx, &identity(), Role::Guardian, safe())
                .await
                .unwrap(),
        );
        f.stub.lock().unwrap().other_is_guardian = Some(true);
        let err = send(f.ctx.clone(), id, Some(true), None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("Protection was turned on"), "{err}");
        assert!(sends(&f).is_empty());
    }

    /// A guardian transfer the network dropped keeps its nonce until it is resolved: a return
    /// never signs at it.
    #[tokio::test]
    async fn a_return_never_takes_a_nonce_a_guardian_transfer_holds() {
        let f = fixture().await;
        let v = prepare(&f.ctx, &identity(), Role::Operator, safe())
            .await
            .unwrap();
        let now = chrono::Utc::now().timestamp();
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "guardian-funding:held".into(),
                machine: "demo".into(),
                kind: "guardian_funding".into(),
                status: crate::reliability::status::PENDING.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: json!({"operator": f.ctx.operator.unwrap(), "chain": "mainnet",
                    "nonce": 4})
                .to_string(),
                created_unix: now,
                updated_unix: now,
            })
            .unwrap();
        let err = send(f.ctx.clone(), id_of(&v), None, None, || true)
            .await
            .unwrap_err();
        assert!(err.starts_with(crate::writes::nonce_slot::HELD), "{err}");
        let data = crate::writes::nonce_slot::refusal_data(&err).unwrap();
        assert_eq!(data["operation"]["id"], "guardian-funding:held");
        assert!(sends(&f).is_empty());
    }

    /// The return is signed at today's price with headroom (one block's base-fee step), so a
    /// small rise right after does not leave it stuck; never above the reviewed ceiling.
    #[tokio::test]
    async fn a_return_is_signed_with_headroom_within_the_ceiling() {
        for (today, signed) in [(PRICE, PRICE + PRICE / 8), (PRICE * 19 / 10, PRICE * 2)] {
            let f = fixture().await;
            let v = prepare(&f.ctx, &identity(), Role::Operator, safe())
                .await
                .unwrap();
            f.stub.lock().unwrap().price = today;
            send(f.ctx.clone(), id_of(&v), None, None, || true)
                .await
                .unwrap();
            let tx = TxEnvelope::decode_2718(&mut sends(&f)[0].as_ref()).unwrap();
            assert_eq!(tx.gas_price(), Some(signed), "today {today}");
        }
    }

    /// On Base the data fee moves every L1 block; a small rise since the review still sends, as long as the balance covers amount plus the fee at the live price.
    #[tokio::test]
    async fn a_base_return_survives_a_small_rise_in_the_data_fee() {
        let mut f = fixture().await;
        let identity = move_to(&mut f, "base", 8453).await;
        let v = prepare(&f.ctx, &identity, Role::Operator, safe())
            .await
            .unwrap();
        f.stub.lock().unwrap().l1_fee = 1_001;
        let out = send(f.ctx.clone(), id_of(&v), None, None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
    }

    #[tokio::test]
    async fn a_return_never_overdraws_at_the_live_fee() {
        let mut f = fixture().await;
        let identity = move_to(&mut f, "base", 8453).await;
        let v = prepare(&f.ctx, &identity, Role::Operator, safe())
            .await
            .unwrap();
        let value: U256 = v["value_raw"].as_str().unwrap().parse().unwrap();
        // Only the amount is left: amount plus any fee can't be covered.
        f.stub.lock().unwrap().balance = value;
        let err = send(f.ctx.clone(), id_of(&v), None, None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("balance"), "{err}");
        assert!(sends(&f).is_empty());
    }

    /// A network without a fee quote gets plain words.
    #[tokio::test]
    async fn a_network_without_a_fee_quote_says_so_plainly() {
        let mut f = fixture().await;
        let identity = move_to(&mut f, "optimism", 10).await;
        let err = prepare(&f.ctx, &identity, Role::Operator, safe())
            .await
            .unwrap_err();
        assert_eq!(err, "Returning gas isn't available on Optimism yet.");
    }

    /// A retry after an earlier broadcast never claims nothing was sent.
    #[tokio::test]
    async fn a_refused_retry_says_the_earlier_send_is_still_being_confirmed() {
        let f = fixture().await;
        let id = id_of(
            &prepare(&f.ctx, &identity(), Role::Operator, f.owner)
                .await
                .unwrap(),
        );
        send(f.ctx.clone(), id, None, None, || true).await.unwrap();
        f.stub.lock().unwrap().owners = vec![Address::repeat_byte(0x78)];
        let err = send(f.ctx.clone(), id, None, None, || true)
            .await
            .unwrap_err();
        assert!(!err.contains("nothing was sent"), "{err}");
        assert!(err.contains("still being confirmed"), "{err}");
        assert_eq!(sends(&f).len(), 1);
    }
}
