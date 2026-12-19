//! User-reviewed Gas Top Up drafts. These records never activate a root.
use crate::{Error, Result, compose::CaliberPosition, instructions::operational as shape};
use alloy::primitives::{Address, U256, keccak256};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GasTopUpValues {
    pub unit: String,
    /// Legacy pair amounts in native decimal strings, never floating point.
    /// Required for compatibility; when recipients is present its rows alone
    /// determine permissions: a role with a row carries that row's amount, and
    /// a role without one receives nothing (get_gas_top_up lists it under
    /// `legacy_amounts_not_sent`). Preserve these fields from get_gas_top_up.
    pub operator_amount: String,
    pub guardian_amount: String,
    /// Complete fixed recipient set when present; [] proposes removal. None
    /// retains the legacy operator/guardian pair and its revision encoding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipients: Option<Vec<GasRecipient>>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GasRecipient {
    pub recipient: String,
    /// Native decimal units in drafts; base units in confirmations.
    pub amount: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedGasTopUp {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub safe_address: Option<Address>,
    pub chain: String,
    pub operator_address: String,
    pub guardian_address: String,
    /// Fixed per-call amounts in native base units; not cumulative caps.
    pub operator_amount: String,
    pub guardian_amount: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipients: Option<Vec<GasRecipient>>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GasTopUpDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub safe_address: Option<Address>,
    pub chain: String,
    pub values: GasTopUpValues,
    pub revision: String,
    pub confirmed: Option<ConfirmedGasTopUp>,
    #[serde(default)]
    pub skipped: bool,
}
fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidParams(message.into())
}
/// HyperCore's deposit address on HyperEVM: native value sent here credits the
/// sender's Core account, so a forwarder-routed gas top-up credits the forwarder.
pub const CORE_DEPOSIT_ADDRESS: Address =
    alloy::primitives::address!("2222222222222222222222222222222222222222");
pub const CORE_CREDIT_VIA_FORWARDER: &str = "core_credit_via_forwarder";
pub const CORE_CREDIT_VIA_FORWARDER_NOTICE: &str = "This recipient is the HyperCore deposit address. A gas top-up sent through Orbit's forwarder credits the forwarder, not your Safe's Core account, so it cannot fund Core HYPE. Use \"Top up Core HYPE\" instead; keep gas top-ups for wallets.";
/// HyperCore's CoreWriter on HyperEVM: a system contract, never a wallet.
pub const CORE_WRITER_ADDRESS: Address =
    alloy::primitives::address!("3333333333333333333333333333333333333333");
/// A recipient that is one of HyperCore's other system addresses (a token's
/// `0x20…<index>` bridge address or CoreWriter), not a wallet.
pub const CORE_SYSTEM_ADDRESS_NOTICE: &str = "This recipient is a HyperCore system address, not a wallet. HYPE sent there would not reach your wallet or any approval key you control, so Orbit won't send it. To fund Core HYPE, use \"Top up Core HYPE\" instead; keep gas top-ups for wallets.";
/// The chain is HyperEVM, where these addresses mean HyperCore.
fn is_hyperevm(chain: &str) -> bool {
    crate::kit_chain::canonicalize(chain) == "hyperevm"
        || crate::chain::chain_id_for(chain) == Some(999)
}
/// True only where the address means HyperCore: on HyperEVM.
pub fn core_deposit_recipient(chain: &str, recipient: Address) -> bool {
    is_hyperevm(chain) && recipient == CORE_DEPOSIT_ADDRESS
}
/// HyperCore's own addresses on HyperEVM, per Hyperliquid's HyperCore/HyperEVM
/// transfer docs: HYPE's `0x2222…2222`, every token's system address (`0x20`,
/// then zeros, then the token index big-endian in the low 8 bytes), and
/// CoreWriter `0x3333…3333`. None of them is a wallet.
pub fn is_core_system_address(address: Address) -> bool {
    let b = address.as_slice();
    address == CORE_DEPOSIT_ADDRESS
        || address == CORE_WRITER_ADDRESS
        || (b[0] == 0x20 && b[1..12].iter().all(|x| *x == 0))
}
/// A HyperCore system address on HyperEVM (`chain` is a network name).
pub fn core_system_recipient(chain: &str, recipient: Address) -> bool {
    is_hyperevm(chain) && is_core_system_address(recipient)
}
/// The same, by EIP-155 id: the send-time seams carry only the id.
pub fn core_system_recipient_on(chain_id: u64, recipient: Address) -> bool {
    chain_id == 999 && is_core_system_address(recipient)
}
/// The sentence for a refused recipient: the deposit address keeps its own, every
/// other system address gets its own.
pub fn core_system_notice(recipient: &str) -> &'static str {
    match recipient.parse::<Address>() {
        Ok(a) if a == CORE_DEPOSIT_ADDRESS => CORE_CREDIT_VIA_FORWARDER_NOTICE,
        _ => CORE_SYSTEM_ADDRESS_NOTICE,
    }
}
/// Send-time guard for Orbit's own native sends (gas route, gas return,
/// guardian funding): never value to a HyperCore system address on HyperEVM,
/// which would credit the sender's Core account or no wallet at all.
pub fn refuse_native_to_core_system(
    chain_id: u64,
    to: Address,
    value: U256,
) -> std::result::Result<(), String> {
    if !value.is_zero() && core_system_recipient_on(chain_id, to) {
        return Err(CORE_SYSTEM_ADDRESS_NOTICE.into());
    }
    Ok(())
}
pub fn refuse_core_credit_via_forwarder(chain: &str, recipient: Address) -> Result<()> {
    if core_system_recipient(chain, recipient) {
        return Err(Error::CoreCreditViaForwarder {
            chain: crate::kit_chain::canonicalize(chain),
            recipient: recipient.to_checksum(None),
        });
    }
    Ok(())
}
pub fn canonical_chain(chain: &str) -> Result<&'static str> {
    match chain {
        "mainnet" | "ethereum" | "eth" => Ok("eth"),
        "base" => Ok("base"),
        "optimism" | "op" => Ok("op"),
        "hyperevm" => Ok("hyperevm"),
        _ => Err(invalid("unsupported Gas Top Up chain")),
    }
}
/// The network a settings-draft `chain` names, resolved the one way every draft
/// tool and the identity boundary resolve it: the draft spellings (`eth`, `op`,
/// ...) first, then the known-network table.
pub fn feature_network(chain: &str) -> Option<&'static crate::kit_chain::KitChain> {
    let key = match canonical_chain(chain) {
        Ok("eth") => "mainnet",
        Ok("op") => "optimism",
        Ok(key) => key,
        Err(_) => chain,
    };
    crate::kit_chain::network_by_key(key)
}
pub fn defaults(chain: &str) -> Result<GasTopUpValues> {
    let (unit, operator, guardian) = match canonical_chain(chain)? {
        "eth" => ("ETH", "0.005", "0.0025"),
        "base" | "op" => ("ETH", "0.0005", "0.00025"),
        _ => ("HYPE", "0.0025", "0.00125"),
    };
    Ok(GasTopUpValues {
        unit: unit.into(),
        operator_amount: operator.into(),
        guardian_amount: guardian.into(),
        recipients: None,
    })
}
pub fn native_amount_to_base_units(chain: &str, unit: &str, amount: &str) -> Result<String> {
    if unit != defaults(chain)?.unit {
        return Err(invalid("Gas Top Up unit does not match chain"));
    }
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 18
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || (amount.contains('.') && fraction.is_empty())
    {
        return Err(invalid(
            "amount must be a positive decimal string with at most 18 fractional digits",
        ));
    }
    let digits = format!("{}{}{}", whole, fraction, "0".repeat(18 - fraction.len()));
    let value = U256::from_str_radix(digits.trim_start_matches('0'), 10)
        .map_err(|_| invalid("amount must be positive and fit uint256"))?;
    if value.is_zero() {
        return Err(invalid("amount must be positive"));
    }
    Ok(value.to_string())
}

/// A custom gas recipient may not be one of Orbit's own wallets. The operator
/// and guardian rows (`roles`) stay allowed. Checked when the draft is saved
/// and again when it is composed.
pub fn refuse_held_recipients(
    rows: Option<&[GasRecipient]>,
    held: &crate::held_addresses::HeldAddresses,
    roles: &[Address],
) -> Result<()> {
    for row in rows.unwrap_or_default() {
        let recipient = crate::owner_targets::parse_checksummed("gas recipient", &row.recipient)
            .map_err(|e| invalid(e.to_string()))?;
        held.refuse_except(recipient, roles)?;
    }
    Ok(())
}
pub fn validate_values(chain: &str, values: &GasTopUpValues) -> Result<()> {
    amounts(chain, values).map(|_| ())
}
fn amounts(chain: &str, values: &GasTopUpValues) -> Result<(String, String)> {
    bound_recipients(chain, values)?;
    Ok((
        native_amount_to_base_units(chain, &values.unit, &values.operator_amount)?,
        native_amount_to_base_units(chain, &values.unit, &values.guardian_amount)?,
    ))
}
fn bound_recipients(chain: &str, values: &GasTopUpValues) -> Result<Option<Vec<GasRecipient>>> {
    values
        .recipients
        .as_ref()
        .map(|rows| {
            if rows.len() > 64 {
                return Err(invalid("At most 64 fixed gas recipients are supported"));
            }
            let mut seen = std::collections::BTreeSet::new();
            rows.iter()
                .map(|row| {
                    let address =
                        crate::owner_targets::parse_checksummed("gas recipient", &row.recipient)
                            .map_err(|e| invalid(e.to_string()))?;
                    if address.is_zero() || !seen.insert(address) {
                        return Err(invalid("Gas recipients must be nonzero and unique"));
                    }
                    refuse_core_credit_via_forwarder(chain, address)?;
                    Ok(GasRecipient {
                        recipient: address.to_checksum(None),
                        amount: native_amount_to_base_units(chain, &values.unit, &row.amount)?,
                    })
                })
                .collect()
        })
        .transpose()
}
fn legacy_revision(chain: &str, values: &GasTopUpValues) -> Result<String> {
    let bytes = serde_json::to_vec(&("gas-top-up-draft-v1", canonical_chain(chain)?, values))
        .map_err(|e| invalid(e.to_string()))?;
    Ok(format!("{:#x}", keccak256(bytes)))
}
fn revision(
    chain: &str,
    values: &GasTopUpValues,
    safe: Option<Address>,
    skipped: bool,
) -> Result<String> {
    let legacy = legacy_revision(chain, values)?;
    match safe {
        None => Ok(legacy),
        Some(safe) if safe.is_zero() => Err(invalid("Draft Safe must be nonzero")),
        Some(safe) => Ok(format!(
            "{:#x}",
            keccak256(
                serde_json::to_vec(&("safe-draft-v1", safe, skipped, legacy))
                    .map_err(|e| invalid(e.to_string()))?
            )
        )),
    }
}
fn path(state: &Path, chain: &str) -> Result<PathBuf> {
    Ok(state
        .join("gas-top-up-drafts")
        .join(format!("{}.json", canonical_chain(chain)?)))
}
fn scoped_path(state: &Path, chain: &str, safe: Option<Address>) -> Result<PathBuf> {
    let legacy = path(state, chain)?;
    match safe {
        None => Ok(legacy),
        Some(safe) if safe.is_zero() => Err(invalid("Draft Safe must be nonzero")),
        Some(safe) => Ok(legacy.with_extension("").join(format!("{safe:x}.json"))),
    }
}
pub fn scoped_exists(state: &Path, chain: &str, safe: Address) -> Result<bool> {
    Ok(scoped_path(state, chain, Some(safe))?.try_exists()?)
}
fn validate(draft: &GasTopUpDraft, chain: &str) -> Result<()> {
    if draft.chain != canonical_chain(chain)?
        || draft.revision != revision(chain, &draft.values, draft.safe_address, draft.skipped)?
    {
        return Err(invalid("Gas Top Up draft chain or revision mismatch"));
    }
    amounts(chain, &draft.values)?;
    if let Some(c) = &draft.confirmed {
        require_confirmed(draft, chain, &c.operator_address, &c.guardian_address)?;
    }
    Ok(())
}
fn persist(state: &Path, draft: &GasTopUpDraft) -> Result<()> {
    let destination = scoped_path(state, &draft.chain, draft.safe_address)?;
    fs::create_dir_all(destination.parent().expect("draft parent"))?;
    crate::perms::write_private(
        &destination,
        &serde_json::to_vec_pretty(draft).map_err(|e| invalid(e.to_string()))?,
    )?;
    Ok(())
}
pub fn load(state: &Path, chain: &str) -> Result<GasTopUpDraft> {
    load_scoped(state, chain, None)
}
pub fn load_scoped(state: &Path, chain: &str, safe: Option<Address>) -> Result<GasTopUpDraft> {
    let destination = scoped_path(state, chain, safe)?;
    match fs::read(destination) {
        Ok(raw) => {
            let draft = serde_json::from_slice(&raw)
                .map_err(|e| invalid(format!("invalid Gas Top Up draft: {e}")))?;
            validate(&draft, chain)?;
            if draft.safe_address != safe {
                return Err(invalid("Draft belongs to a different Safe"));
            }
            Ok(draft)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let values = defaults(chain)?;
            Ok(GasTopUpDraft {
                safe_address: safe,
                chain: canonical_chain(chain)?.into(),
                revision: revision(chain, &values, safe, false)?,
                values,
                confirmed: None,
                skipped: false,
            })
        }
        Err(e) => Err(e.into()),
    }
}
pub fn inherit_legacy(state: &Path, chain: &str, safe: Address) -> Result<GasTopUpDraft> {
    if scoped_exists(state, chain, safe)? {
        return load_scoped(state, chain, Some(safe));
    }
    let mut draft = load(state, chain)?;
    draft.safe_address = Some(safe);
    draft.confirmed = None;
    draft.revision = revision(chain, &draft.values, Some(safe), draft.skipped)?;
    Ok(draft)
}
/// Persist a caller-verified migration without retaining chain-only approval.
pub fn persist_migration(state: &Path, draft: &GasTopUpDraft) -> Result<()> {
    if draft.safe_address.is_none() || draft.confirmed.is_some() {
        return Err(invalid(
            "Migration requires an unconfirmed Safe-bound draft",
        ));
    }
    validate(draft, &draft.chain)?;
    persist(state, draft)
}

/// Caller serializes save/confirm with its setup mutation lock.
pub fn save(state: &Path, chain: &str, values: GasTopUpValues) -> Result<GasTopUpDraft> {
    save_scoped(state, chain, values, None)
}
pub fn save_scoped(
    state: &Path,
    chain: &str,
    values: GasTopUpValues,
    safe: Option<Address>,
) -> Result<GasTopUpDraft> {
    amounts(chain, &values)?; // Invalid explicit input never falls back to defaults.
    let mut draft = load_scoped(state, chain, safe)?;
    if draft.values != values {
        draft.values = values;
        draft.revision = revision(chain, &draft.values, draft.safe_address, draft.skipped)?;
        draft.confirmed = None;
    }
    draft.skipped = false;
    draft.revision = revision(chain, &draft.values, safe, false)?;
    persist(state, &draft)?;
    Ok(draft)
}
/// What a draft pays, as (recipient, base units) rows in a fixed order: the rows
/// when present, otherwise the legacy pair to the operator and the guardian.
/// `None` when that can't be known (a role unknown, or an invalid row).
fn paid_rows(
    chain: &str,
    values: &GasTopUpValues,
    roles: (Option<Address>, Option<Address>),
) -> Option<Vec<(Address, String)>> {
    let base = |amount: &str| native_amount_to_base_units(chain, &values.unit, amount).ok();
    let mut rows = match &values.recipients {
        Some(rows) => rows
            .iter()
            .map(|r| Some((Address::from_str(&r.recipient).ok()?, base(&r.amount)?)))
            .collect::<Option<Vec<_>>>()?,
        None => vec![
            (roles.0?, base(&values.operator_amount)?),
            (roles.1?, base(&values.guardian_amount)?),
        ],
    };
    rows.sort();
    Some(rows)
}
/// Do two drafts pay exactly the same wallets the same amounts, in the same
/// unit? Field order, amount spelling ("0.00050"), address case, row order and
/// legacy-pair-versus-rows don't count; anything unknown does.
pub fn same_effect(
    chain: &str,
    a: &GasTopUpValues,
    b: &GasTopUpValues,
    roles: (Option<Address>, Option<Address>),
) -> bool {
    a.unit == b.unit
        && paid_rows(chain, a, roles).is_some_and(|rows| Some(rows) == paid_rows(chain, b, roles))
}
/// Save, unless the saved (not skipped) draft already pays the same wallets the
/// same amounts; then nothing is written and the revision, and any approval
/// prepared from it, stays as it was.
pub fn save_scoped_unless_same(
    state: &Path,
    chain: &str,
    values: GasTopUpValues,
    safe: Option<Address>,
    roles: (Option<Address>, Option<Address>),
) -> Result<GasTopUpDraft> {
    amounts(chain, &values)?;
    if let Some(at) = safe
        && scoped_exists(state, chain, at)?
    {
        let existing = load_scoped(state, chain, safe)?;
        if !existing.skipped && same_effect(chain, &existing.values, &values, roles) {
            return Ok(existing);
        }
    }
    save_scoped(state, chain, values, safe)
}
/// Skip this draft only; callers preserve any existing active root permissions.
pub fn skip(state: &Path, chain: &str) -> Result<GasTopUpDraft> {
    skip_scoped(state, chain, None)
}
pub fn skip_scoped(state: &Path, chain: &str, safe: Option<Address>) -> Result<GasTopUpDraft> {
    let mut draft = load_scoped(state, chain, safe)?;
    draft.skipped = true;
    draft.revision = revision(chain, &draft.values, safe, true)?;
    draft.confirmed = None;
    persist(state, &draft)?;
    Ok(draft)
}
fn recipients(operator: &str, guardian: &str) -> Result<(Address, Address)> {
    let op = Address::from_str(operator).map_err(|_| invalid("invalid operator address"))?;
    let guard = Address::from_str(guardian).map_err(|_| invalid("invalid guardian address"))?;
    if op.is_zero() || guard.is_zero() || op == guard {
        return Err(invalid(
            "operator and guardian must be known, nonzero and different",
        ));
    }
    Ok((op, guard))
}
pub fn confirm(
    state: &Path,
    chain: &str,
    operator: &str,
    guardian: &str,
    expected_revision: &str,
) -> Result<GasTopUpDraft> {
    confirm_scoped(state, chain, operator, guardian, expected_revision, None)
}
pub fn confirm_scoped(
    state: &Path,
    chain: &str,
    operator: &str,
    guardian: &str,
    expected_revision: &str,
    safe: Option<Address>,
) -> Result<GasTopUpDraft> {
    let mut draft = load_scoped(state, chain, safe)?;
    if draft.revision != expected_revision {
        return Err(invalid(
            "Gas Top Up draft changed; review current values before confirming",
        ));
    }
    let (op, guard) = recipients(operator, guardian)?;
    let (operator_amount, guardian_amount) = amounts(chain, &draft.values)?;
    draft.skipped = false;
    draft.revision = revision(chain, &draft.values, safe, false)?;
    draft.confirmed = Some(ConfirmedGasTopUp {
        safe_address: safe,
        chain: draft.chain.clone(),
        operator_address: format!("{op:#x}"),
        guardian_address: format!("{guard:#x}"),
        operator_amount,
        guardian_amount,
        revision: draft.revision.clone(),
        recipients: bound_recipients(chain, &draft.values)?,
    });
    persist(state, &draft)?;
    if let Some(safe) = safe {
        crate::settings_consent::write_ledger(
            state,
            safe,
            crate::settings_consent::Kind::GasTopUp,
            &draft.chain,
            &crate::settings_consent::LedgerRow {
                revision: draft.revision.clone(),
                how: crate::settings_consent::How::ConfirmedInChat,
                safe_tx_hash: None,
                root: None,
                at: chrono::Utc::now().timestamp(),
                draft_moved_on: false,
            },
        )?;
    }
    Ok(draft)
}
pub fn require_confirmed<'a>(
    draft: &'a GasTopUpDraft,
    chain: &str,
    operator: &str,
    guardian: &str,
) -> Result<&'a ConfirmedGasTopUp> {
    if draft.skipped {
        return Err(invalid(
            "Gas Top Up was skipped; no new top-up authority was confirmed",
        ));
    }
    let c = draft
        .confirmed
        .as_ref()
        .ok_or_else(|| invalid("review and confirm Gas Top Up amounts before composition"))?;
    let (op, guard) = recipients(operator, guardian)?;
    let (cop, cguard) = recipients(&c.operator_address, &c.guardian_address)?;
    let (oa, ga) = amounts(chain, &draft.values)?;
    if draft.chain != canonical_chain(chain)?
        || c.safe_address != draft.safe_address
        || c.chain != draft.chain
        || c.revision != draft.revision
        || draft.revision != revision(chain, &draft.values, draft.safe_address, draft.skipped)?
        || (op, guard) != (cop, cguard)
        || c.operator_amount != oa
        || c.guardian_amount != ga
        || c.recipients != bound_recipients(chain, &draft.values)?
    {
        return Err(invalid(
            "Gas Top Up confirmation is stale or does not match current chain, recipients and amounts",
        ));
    }
    Ok(c)
}
/// The values a batch carries for the owner to approve with its signature: the
/// struct a chat confirmation records, built from the current saved draft.
/// Refuses a skipped, stale or invalid draft (including the HyperCore deposit
/// address). `ConfirmedEarlier` when the draft was already confirmed in chat.
pub fn bind_for_batch(
    draft: &GasTopUpDraft,
    chain: &str,
    operator: &str,
    guardian: &str,
) -> Result<(ConfirmedGasTopUp, crate::settings_consent::Approval)> {
    if draft.skipped {
        return Err(invalid(
            "Gas Top Up was skipped; no new top-up authority is carried",
        ));
    }
    if draft.chain != canonical_chain(chain)?
        || draft.revision != revision(chain, &draft.values, draft.safe_address, draft.skipped)?
    {
        return Err(invalid("Gas Top Up draft chain or revision mismatch"));
    }
    let (op, guard) = recipients(operator, guardian)?;
    let (operator_amount, guardian_amount) = amounts(chain, &draft.values)?;
    let bound = ConfirmedGasTopUp {
        safe_address: draft.safe_address,
        chain: draft.chain.clone(),
        operator_address: format!("{op:#x}"),
        guardian_address: format!("{guard:#x}"),
        operator_amount,
        guardian_amount,
        revision: draft.revision.clone(),
        recipients: bound_recipients(chain, &draft.values)?,
    };
    let approval = if require_confirmed(draft, chain, operator, guardian).is_ok() {
        crate::settings_consent::Approval::ConfirmedEarlier
    } else {
        crate::settings_consent::Approval::WithThisBatch
    };
    Ok((bound, approval))
}

/// Adopt the values the owner signed, once that batch's root is live. Only when
/// the draft still has the revision composed; otherwise the newer draft stays
/// pending. Idempotent.
pub fn adopt_scoped(
    state: &Path,
    entry: &crate::settings_consent::Entry,
    ctx: &crate::settings_consent::AdoptContext,
) -> Result<crate::settings_consent::Adoption> {
    use crate::settings_consent::{AdoptOutcome, LedgerRow, write_ledger};
    let _lock = crate::settings_consent::DRAFT_LOCK
        .lock()
        .map_err(|_| invalid("settings lock poisoned"))?;
    let signed: ConfirmedGasTopUp = serde_json::from_value(entry.values.clone())
        .map_err(|e| invalid(format!("invalid bound Gas Top Up values: {e}")))?;
    let row = |draft_moved_on| LedgerRow {
        revision: entry.revision.clone(),
        how: ctx.how,
        safe_tx_hash: ctx.safe_tx_hash,
        root: Some(ctx.root),
        at: ctx.at,
        draft_moved_on,
    };
    let moved_on = |state: &Path| -> Result<crate::settings_consent::Adoption> {
        let recorded = write_ledger(
            state,
            entry.safe,
            crate::settings_consent::Kind::GasTopUp,
            &entry.chain,
            &row(true),
        )
        .is_ok();
        Ok(crate::settings_consent::Adoption::new(
            AdoptOutcome::DraftChanged,
            recorded,
        ))
    };
    if !scoped_exists(state, &entry.chain, entry.safe)? {
        return moved_on(state);
    }
    let mut draft = load_scoped(state, &entry.chain, Some(entry.safe))?;
    if draft.skipped || draft.revision != entry.revision {
        return moved_on(state);
    }
    let (expected, _) = bind_for_batch(
        &draft,
        &entry.chain,
        &signed.operator_address,
        &signed.guardian_address,
    )?;
    if expected != signed {
        return Err(invalid(
            "Bound Gas Top Up values differ from the draft they were composed from",
        ));
    }
    let outcome = if draft.confirmed.as_ref() == Some(&signed) {
        AdoptOutcome::AlreadyAdopted
    } else {
        draft.confirmed = Some(signed);
        persist(state, &draft)?;
        AdoptOutcome::Adopted
    };
    // The values are adopted once persisted; a failed ledger write is flagged, not a failure.
    let recorded = crate::settings_consent::record_adoption(
        state,
        entry.safe,
        crate::settings_consent::Kind::GasTopUp,
        &entry.chain,
        &row(false),
    )
    .is_ok();
    Ok(crate::settings_consent::Adoption::new(outcome, recorded))
}

/// Is this a Gas Top Up settings position?
pub fn is_gas_position(p: &CaliberPosition) -> bool {
    p.instruction_key == "gas-top-up" && p.source == "package:dialectic/gas-top-up"
}

fn position_recipient(
    p: &CaliberPosition,
    operator: Option<Address>,
    guardian: Option<Address>,
) -> Option<Address> {
    match p.vars.get("to").map(String::as_str) {
        Some("${config.operator_address}") => operator,
        Some("${config.guardian_address}") => guardian,
        Some(value) => value.parse().ok(),
        None => None,
    }
}

/// A minimum interval in plain words, to follow "every": whole hours when it divides
/// evenly ("8 hours", "hour"), otherwise hours and minutes ("1 hour 30 minutes").
pub fn plain_interval(seconds: u64) -> String {
    let count = |n: u64, unit: &str| match n {
        1 => format!("1 {unit}"),
        n => format!("{n} {unit}s"),
    };
    let (hours, minutes, rest) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    if hours == 1 && minutes == 0 && rest == 0 {
        return "hour".into();
    }
    let parts: Vec<String> = [(hours, "hour"), (minutes, "minute"), (rest, "second")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| count(n, unit))
        .collect();
    if parts.is_empty() {
        return count(0, "second");
    }
    parts.join(" ")
}

/// The key a position's rate limit must use: the operator's or the guardian's for the two
/// role prototypes, the recipient's own for any other wallet. `None` when the recipient
/// cannot be read.
fn expected_cooldown_key(p: &CaliberPosition) -> Option<alloy::primitives::B256> {
    match p.vars.get("to").map(String::as_str) {
        Some("${config.operator_address}") => Some(shape::COOLDOWN_KEY_OPERATOR),
        Some("${config.guardian_address}") => Some(shape::COOLDOWN_KEY_GUARDIAN),
        Some(value) => value.parse().ok().map(shape::cooldown_key_for),
        None => None,
    }
}

/// The minimum interval the Gas Top Up positions carry, checked: `Ok(None)` when none of
/// them carries one (the two-call shape), `Ok(Some(seconds))` when every one carries the
/// same interval with the store, helpers and key Orbit accepts on this chain. A mix, or
/// any value Orbit does not accept, is refused.
pub fn checked_interval(chain_id: u64, positions: &[CaliberPosition]) -> Result<Option<u64>> {
    let mut found: Option<Option<u64>> = None;
    for p in positions.iter().filter(|p| is_gas_position(p)) {
        let key = expected_cooldown_key(p)
            .ok_or_else(|| invalid("Gas Top Up recipient cannot be read"))?;
        let interval =
            shape::check_cooldown_vars(chain_id, key, |k| p.vars.get(k).map(String::as_str))
                .map_err(invalid)?;
        if found.is_some_and(|f| f != interval) {
            return Err(invalid(
                "Gas Top Up positions must all carry the same minimum interval, or none",
            ));
        }
        found = Some(interval);
    }
    Ok(found.flatten())
}

/// The minimum interval an installed Gas Top Up package carries on `chain_id`; `None` when
/// it carries none or its values are not ones Orbit accepts.
pub fn package_interval(manifest: &crate::packages::PackageManifest, chain_id: u64) -> Option<u64> {
    let positions: Vec<CaliberPosition> = manifest
        .chain_section(chain_id)?
        .positions
        .iter()
        .map(|p| crate::compose::package_leaf(&manifest.package_id, p))
        .collect();
    checked_interval(chain_id, &positions).ok().flatten()
}

/// What the agent is told about how often a fixed amount can be sent.
pub fn agent_amount_rule(interval: Option<u64>) -> String {
    match interval {
        Some(seconds) => format!(
            "Each fixed amount is per call and is not a cumulative spending cap. The Safe allows one top-up per wallet every {}.",
            plain_interval(seconds)
        ),
        None => "Each fixed amount is per call, repeatable, and is not a cumulative spending cap."
            .into(),
    }
}

/// Before a root with a rate-limited Gas Top Up is composed: the store and the three
/// helpers must carry, on this chain, exactly the code Orbit expects. The call that enforces
/// the interval returns nothing, so an address without code would let every send pass.
/// Anything that cannot be read refuses; nothing is assumed.
pub async fn verify_cooldown_contracts(
    provider: &crate::chain::RootProvider,
    chain_id: u64,
    positions: &[CaliberPosition],
) -> Result<()> {
    use alloy::providers::Provider;
    if checked_interval(chain_id, positions)?.is_none() {
        return Ok(());
    }
    let expected = shape::cooldown_code_hashes(chain_id)
        .ok_or_else(|| invalid("Gas Top Up helpers are unknown on this network"))?;
    for (address, hash) in expected {
        let code = provider.get_code_at(address).await.map_err(|e| {
            invalid(format!(
                "Could not read the Gas Top Up helper {address:#x} on chain {chain_id}, so nothing was composed. Try again. ({e})"
            ))
        })?;
        if keccak256(&code) != hash {
            return Err(invalid(format!(
                "The Gas Top Up helper {address:#x} on chain {chain_id} is {}, so the wait between top-ups would not be enforced. Nothing was composed.",
                if code.is_empty() {
                    "not deployed"
                } else {
                    "not the contract Orbit expects"
                }
            )));
        }
    }
    Ok(())
}

alloy::sol! {
    #[sol(rpc)]
    interface GasTopUpStore {
        function getFor(address caller, bytes32 key) external view returns (bytes32);
    }
}

/// Where one rate-limited top-up stands for one Safe, read from the chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownStatus {
    pub interval: u64,
    /// The block time of this Safe's last send under this key; `None` if it never sent.
    pub last: Option<u64>,
    /// The earliest block time the next send can succeed; `None` if it never sent.
    pub next_allowed: Option<u64>,
    /// The latest block's time, the clock the leaf itself reads.
    pub now: u64,
}

impl CooldownStatus {
    pub fn new(interval: u64, last: u64, now: u64) -> Self {
        Self {
            interval,
            last: (last > 0).then_some(last),
            next_allowed: (last > 0).then(|| last.saturating_add(interval)),
            now,
        }
    }
    /// Seconds until the next send can succeed; 0 when it can now.
    pub fn wait_seconds(&self) -> u64 {
        self.next_allowed
            .map_or(0, |next| next.saturating_sub(self.now))
    }
    pub fn too_early(&self) -> bool {
        self.wait_seconds() > 0
    }
    /// The next allowed time as an RFC 3339 UTC time; `None` if it never sent.
    pub fn next_allowed_utc(&self) -> Option<String> {
        self.next_allowed.and_then(utc)
    }
    /// When the next top-up is possible, for a status read; `None` when it can go now.
    pub fn wait_notice(&self) -> Option<String> {
        let next = self.next_allowed.filter(|_| self.too_early())?;
        Some(next_top_up_sentence(next, self.now))
    }
    /// The answer for a send Orbit did not make because the Safe would refuse it.
    pub fn too_early_notice(&self) -> Option<String> {
        self.wait_notice().map(|n| format!("{n} Nothing was sent."))
    }
    /// The fields every surface reports for a rate-limited top-up.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "min_interval_seconds": self.interval,
            "last_top_up_at": self.last.and_then(utc),
            "next_top_up_at": self.next_allowed_utc(),
            "next_top_up_unix": self.next_allowed,
            "possible_now": !self.too_early(),
            "wait_seconds": self.wait_seconds(),
        })
    }
}

/// A block time as a person reads it, in UTC.
pub fn utc(unix: u64) -> Option<String> {
    chrono::DateTime::from_timestamp(i64::try_from(unix).ok()?, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
}

/// When the store's record of the last top-up cannot be read.
pub const TIMER_UNREAD: &str =
    "Orbit couldn't read when this wallet was last topped up. Try again in a moment.";

/// "The next gas top-up for this wallet is possible at 14:30 UTC." The time alone when it
/// is within a day of `now`, with its date when it is further away.
pub fn next_top_up_sentence(next: u64, now: u64) -> String {
    format!(
        "The next gas top-up for this wallet is possible at {}.",
        clock(next, now).unwrap_or_else(|| "a later time".into())
    )
}

/// "One top-up of 0.002 ETH can be sent now. The rest needs gas sent to the wallet directly."
pub fn one_top_up_sentence(amount: &str) -> String {
    format!(
        "One top-up of {amount} can be sent now. The rest needs gas sent to the wallet directly."
    )
}

fn clock(at: u64, now: u64) -> Option<String> {
    let t = chrono::DateTime::from_timestamp(i64::try_from(at).ok()?, 0)?;
    Some(if at.saturating_sub(now) < 86_400 {
        t.format("%H:%M UTC").to_string()
    } else {
        t.format("%-d %b %Y, %H:%M UTC").to_string()
    })
}

/// Read where a rate-limited top-up stands for `safe`: the store's record under the leaf's
/// key and the latest block's time. An error when either cannot be read; never a guess.
pub async fn cooldown_status<P: alloy::providers::Provider>(
    provider: &P,
    safe: Address,
    cooldown: &shape::Cooldown,
) -> std::result::Result<CooldownStatus, String> {
    let last = GasTopUpStore::new(cooldown.contracts.store, provider)
        .getFor(safe, cooldown.key)
        .call()
        .await
        .map_err(|e| format!("could not read the last top-up time: {e}"))?;
    let block = provider
        .get_block_by_number(alloy::eips::BlockNumberOrTag::Latest)
        .await
        .map_err(|e| format!("could not read the latest block: {e}"))?
        .ok_or("could not read the latest block")?;
    // A record that is no plausible time (it is only ever written by the leaf) is not read as "never".
    let last = u64::try_from(U256::from_be_bytes(last.0))
        .map_err(|_| "the last top-up time on chain is not a time".to_string())?;
    Ok(CooldownStatus::new(
        cooldown.interval,
        last,
        block.header.timestamp,
    ))
}

/// The owner's plain words for gas top-ups, from the composed positions.
pub fn rows(
    before: &[CaliberPosition],
    after: &[CaliberPosition],
    ctx: &crate::settings_consent::RowsContext,
) -> crate::settings_consent::Section {
    use crate::settings_consent::{Kind, Row, RowStatus, Section, native_amount};
    let unit = defaults(&ctx.chain)
        .map(|d| d.unit)
        .unwrap_or_else(|_| "ETH".into());
    // The amount with the wait it is sent under: a wait added to the same amount is a change.
    let read = |positions: &[CaliberPosition]| -> Vec<(Option<Address>, (String, String))> {
        positions
            .iter()
            .filter(|p| is_gas_position(p))
            .map(|p| {
                (
                    position_recipient(p, ctx.operator, ctx.guardian),
                    (
                        p.vars.get("amount").cloned().unwrap_or_default(),
                        p.vars.get("min_interval").cloned().unwrap_or_default(),
                    ),
                )
            })
            .collect()
    };
    let (old, new) = (read(before), read(after));
    // The interval the new positions carry, read as written: compose has checked it.
    let interval = after
        .iter()
        .filter(|p| is_gas_position(p))
        .map(|p| {
            p.vars
                .get("min_interval")
                .and_then(|v| v.parse::<u64>().ok())
        })
        .reduce(|a, b| if a == b { a } else { None })
        .flatten()
        .filter(|s| *s > 0);
    let shown = |a: Option<Address>| a.map_or_else(|| "unknown".into(), |a| a.to_checksum(None));
    let mut rows = Vec::new();
    for (to, sent) in &new {
        let amount = &sent.0;
        let who = if to.is_some() && *to == ctx.operator {
            "your agent wallet"
        } else if to.is_some() && *to == ctx.guardian {
            "your protection wallet"
        } else {
            "the wallet"
        };
        let status = match old.iter().find(|(o, _)| o == to) {
            None => RowStatus::Added,
            Some((_, was)) if was != sent => RowStatus::Changed,
            Some(_) => RowStatus::Kept,
        };
        rows.push(Row {
            text: format!(
                "{} {unit} each time to {who} {}",
                native_amount(amount),
                shown(*to)
            ),
            status,
            address: *to,
            token: None,
            detail: None,
        });
    }
    if new.is_empty() {
        rows.push(Row {
            text: "None. Your agent won't be able to top up gas.".into(),
            status: RowStatus::Kept,
            address: None,
            token: None,
            detail: None,
        });
    }
    for (to, _) in &old {
        if !new.iter().any(|(n, _)| n == to) {
            rows.push(Row {
                text: format!("No more gas top-ups to {}.", shown(*to)),
                status: RowStatus::Removed,
                address: *to,
                token: None,
                detail: None,
            });
        }
    }
    Section {
        kind: Kind::GasTopUp,
        title: Kind::GasTopUp.title(&ctx.network()),
        rows,
        note: Some(settings_note(interval)),
    }
}

/// The line under the owner's gas top-up rows. With a minimum interval it says so.
pub fn settings_note(interval: Option<u64>) -> String {
    match interval {
        Some(seconds) => format!(
            "Each amount is sent per top-up, at most once every {} for each wallet. It is not a total. Receiving gas gives no control over your Safe.",
            plain_interval(seconds)
        ),
        None => "Each amount is sent per top-up, as often as needed. It is not a total. Receiving gas gives no control over your Safe.".into(),
    }
}

pub struct GasStore;
pub static STORE: GasStore = GasStore;
impl crate::settings_consent::Store for GasStore {
    fn kind(&self) -> crate::settings_consent::Kind {
        crate::settings_consent::Kind::GasTopUp
    }
    fn owns(&self, position: &CaliberPosition) -> bool {
        is_gas_position(position)
    }
    fn rows(
        &self,
        before: &[CaliberPosition],
        after: &[CaliberPosition],
        ctx: &crate::settings_consent::RowsContext,
    ) -> crate::settings_consent::Section {
        rows(before, after, ctx)
    }
    fn adopt(
        &self,
        state: &Path,
        entry: &crate::settings_consent::Entry,
        ctx: &crate::settings_consent::AdoptContext,
    ) -> Result<crate::settings_consent::Adoption> {
        adopt_scoped(state, entry, ctx)
    }
    fn draft_facts(
        &self,
        state: &Path,
        chain: &str,
        safe: Address,
    ) -> Result<crate::settings_consent::DraftFacts> {
        use crate::settings_consent::DraftFacts;
        if !scoped_exists(state, chain, safe)? {
            return Ok(DraftFacts::NotSaved);
        }
        let draft = load_scoped(state, chain, Some(safe))?;
        if draft.skipped {
            return Ok(DraftFacts::Skipped);
        }
        Ok(DraftFacts::Saved {
            revision: draft.revision,
        })
    }
}

/// Composition only: preserve recipient bindings and all unrelated vars. No runtime override.
pub fn apply_confirmed(
    positions: &mut Vec<CaliberPosition>,
    chain: &str,
    operator: &str,
    guardian: &str,
    confirmed: &ConfirmedGasTopUp,
) -> Result<()> {
    let current = recipients(operator, guardian)?;
    // Typed before any template lookup: a confirmation carrying the Core
    // deposit address binds nothing, template or not.
    for row in confirmed.recipients.iter().flatten() {
        if let Ok(address) = row.recipient.parse::<Address>() {
            refuse_core_credit_via_forwarder(chain, address)?;
        }
    }
    if confirmed.chain != canonical_chain(chain)?
        || current != recipients(&confirmed.operator_address, &confirmed.guardian_address)?
    {
        return Err(invalid(
            "Gas Top Up confirmation recipient or chain mismatch",
        ));
    }
    for value in [&confirmed.operator_amount, &confirmed.guardian_amount]
        .into_iter()
        .chain(confirmed.recipients.iter().flatten().map(|r| &r.amount))
    {
        if value.is_empty()
            || !value.bytes().all(|b| b.is_ascii_digit())
            || U256::from_str_radix(value, 10).map_or(true, |v| v.is_zero())
        {
            return Err(invalid("confirmed Gas Top Up base-unit amount is invalid"));
        }
    }
    let mut operator_index = None;
    let mut guardian_index = None;
    for (index, position) in positions.iter().enumerate().filter(|(_, p)| {
        p.instruction_key == "gas-top-up" && p.source == "package:dialectic/gas-top-up"
    }) {
        let slot = match position.vars.get("to").map(String::as_str) {
            Some("${config.operator_address}") => &mut operator_index,
            Some("${config.guardian_address}") => &mut guardian_index,
            _ => {
                return Err(invalid(
                    "Gas Top Up requires exact operator/guardian config recipient bindings",
                ));
            }
        };
        if slot.replace(index).is_some() {
            return Err(invalid("duplicate Gas Top Up recipient operation"));
        }
    }
    match (operator_index, guardian_index) {
        (None, None) => Ok(()),
        (Some(op), Some(guard)) => {
            if let Some(rows) = &confirmed.recipients {
                let template = positions[op].clone();
                let mut seen = std::collections::BTreeSet::new();
                let mut bound = Vec::new();
                for row in rows {
                    let recipient =
                        crate::owner_targets::parse_checksummed("gas recipient", &row.recipient)
                            .map_err(|e| invalid(e.to_string()))?;
                    if recipient.is_zero() || !seen.insert(recipient) {
                        return Err(invalid("Gas recipients must be nonzero and unique"));
                    }
                    refuse_core_credit_via_forwarder(chain, recipient)?;
                    let id = U256::from_be_bytes(
                        keccak256(format!(
                            "gas-fixed-recipient-v1:{}:{recipient:#x}",
                            canonical_chain(chain)?
                        ))
                        .0,
                    )
                    .to_string();
                    let mut position = if recipient == current.0 {
                        positions[op].clone()
                    } else if recipient == current.1 {
                        positions[guard].clone()
                    } else {
                        template.clone()
                    };
                    if recipient != current.0 && recipient != current.1 {
                        position.position_id = id.clone();
                        position.group_id = id;
                        position.description =
                            format!("Gas recipient {}", recipient.to_checksum(None));
                        position
                            .vars
                            .insert("label".into(), position.description.clone());
                        position
                            .vars
                            .insert("to".into(), recipient.to_checksum(None));
                        // With a minimum interval, each recipient has a timer of its own.
                        if position.vars.contains_key("cooldown_key") {
                            position.vars.insert(
                                "cooldown_key".into(),
                                format!("{:#x}", shape::cooldown_key_for(recipient)),
                            );
                        }
                    }
                    position.vars.insert("amount".into(), row.amount.clone());
                    bound.push(position);
                }
                let mut index = 0;
                positions.retain(|_| {
                    let keep = index != op && index != guard;
                    index += 1;
                    keep
                });
                positions.extend(bound);
                return Ok(());
            }
            positions[op]
                .vars
                .insert("amount".into(), confirmed.operator_amount.clone());
            positions[guard]
                .vars
                .insert("amount".into(), confirmed.guardian_amount.clone());
            Ok(())
        }
        _ => Err(invalid(
            "Gas Top Up needs both operator and guardian operations",
        )),
    }
}

/// The legacy amount fields that are NOT sent: with recipient rows, a role
/// (operator or guardian) that has no row of its own.
pub fn legacy_amounts_not_sent(
    values: &GasTopUpValues,
    operator: Option<Address>,
    guardian: Option<Address>,
) -> Vec<&'static str> {
    let Some(rows) = &values.recipients else {
        return Vec::new();
    };
    let has_row = |who: Option<Address>| {
        who.is_some_and(|who| {
            rows.iter()
                .any(|row| row.recipient.parse::<Address>().ok() == Some(who))
        })
    };
    let mut out = Vec::new();
    if !has_row(operator) {
        out.push("operator_amount");
    }
    if !has_row(guardian) {
        out.push("guardian_amount");
    }
    out
}

/// With fixed recipient rows, the rows alone decide what is sent. A role with no
/// row receives nothing: its legacy value stays (the schema requires a positive
/// amount) but is not sent, and the read names it in `legacy_amounts_not_sent`.
/// Without rows, the pair is the real amounts.
pub fn sync_legacy_amounts(
    values: &mut GasTopUpValues,
    operator: Option<Address>,
    guardian: Option<Address>,
) {
    let Some(rows) = &values.recipients else {
        return;
    };
    let amount_for = |who: Option<Address>| {
        who.and_then(|who| {
            rows.iter()
                .find(|row| row.recipient.parse::<Address>().ok() == Some(who))
                .map(|row| row.amount.clone())
        })
    };
    let (op, guard) = (amount_for(operator), amount_for(guardian));
    if let Some(amount) = op {
        values.operator_amount = amount;
    }
    if let Some(amount) = guard {
        values.guardian_amount = amount;
    }
}

#[cfg(test)]
#[path = "gas_top_up_settings_tests.rs"]
mod settings_tests;

#[cfg(test)]
mod tests {
    use super::*;
    const OP: &str = "0x0000000000000000000000000000000000000011";
    const GUARD: &str = "0x0000000000000000000000000000000000000022";
    #[test]
    fn exact_conversion_and_approved_defaults() {
        for (chain, unit, op, guard) in [
            ("mainnet", "ETH", "5000000000000000", "2500000000000000"),
            ("eth", "ETH", "5000000000000000", "2500000000000000"),
            ("base", "ETH", "500000000000000", "250000000000000"),
            ("op", "ETH", "500000000000000", "250000000000000"),
            ("hyperevm", "HYPE", "2500000000000000", "1250000000000000"),
        ] {
            let d = defaults(chain).unwrap();
            assert_eq!(d.unit, unit);
            assert_eq!(amounts(chain, &d).unwrap(), (op.into(), guard.into()));
        }
        assert_eq!(
            native_amount_to_base_units("base", "ETH", "0.000000000000000001").unwrap(),
            "1"
        );
        assert_eq!(
            native_amount_to_base_units("base", "ETH", "0001.20").unwrap(),
            "1200000000000000000"
        );
        for bad in [
            "0",
            "0.0",
            "-1",
            "+1",
            "1e-3",
            " 1",
            "1 ",
            ".1",
            "1.",
            "1.2.3",
            "NaN",
            "0.0000000000000000001",
            "115792089237316195423570985008687907853269984665640564039458",
        ] {
            assert!(
                native_amount_to_base_units("base", "ETH", bad).is_err(),
                "{bad}"
            );
        }
        assert!(native_amount_to_base_units("base", "HYPE", "1").is_err());
        assert!(defaults("../eth").is_err());
        let max = "115792089237316195423570985008687907853269984665640564039457.584007913129639935";
        assert_eq!(
            native_amount_to_base_units("eth", "ETH", max).unwrap(),
            U256::MAX.to_string()
        );
        assert!(native_amount_to_base_units("eth", "ETH", &max.replace("935", "936")).is_err());
    }
    #[test]
    fn edits_reload_stale_confirmation_and_explicit_preservation() {
        let dir = tempfile::tempdir().unwrap();
        let initial = load(dir.path(), "base").unwrap();
        assert!(initial.confirmed.is_none());
        let mut custom = initial.values.clone();
        custom.operator_amount = "0.007".into();
        let draft = save(dir.path(), "base", custom.clone()).unwrap();
        assert_eq!(load(dir.path(), "base").unwrap(), draft);
        assert!(confirm(dir.path(), "base", OP, GUARD, &initial.revision).is_err());
        let approved = confirm(dir.path(), "base", OP, GUARD, &draft.revision).unwrap();
        assert_eq!(
            approved.confirmed.as_ref().unwrap().operator_amount,
            "7000000000000000"
        );
        assert_eq!(save(dir.path(), "base", custom.clone()).unwrap(), approved);
        custom.operator_amount = "invalid".into();
        assert!(save(dir.path(), "base", custom.clone()).is_err());
        assert_eq!(load(dir.path(), "base").unwrap(), approved);
        custom.operator_amount = "0.008".into();
        let edited = save(dir.path(), "base", custom).unwrap();
        assert!(edited.confirmed.is_none());
        assert!(confirm(dir.path(), "base", OP, GUARD, &approved.revision).is_err());
        assert!(require_confirmed(&approved, "eth", OP, GUARD).is_err());
        assert!(require_confirmed(&approved, "base", GUARD, OP).is_err());
        assert!(confirm(dir.path(), "base", OP, OP, &edited.revision).is_err());
        assert!(
            confirm(
                dir.path(),
                "base",
                "0x0000000000000000000000000000000000000000",
                GUARD,
                &edited.revision
            )
            .is_err()
        );
        let mut tampered = approved.clone();
        tampered.confirmed.as_mut().unwrap().operator_amount = "1".into();
        assert!(require_confirmed(&tampered, "base", OP, GUARD).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path(dir.path(), "base").unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[test]
    fn skip_is_persistent_and_never_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let d = load(dir.path(), "base").unwrap();
        assert!(!d.skipped);
        confirm(dir.path(), "base", OP, GUARD, &d.revision).unwrap();
        let skipped = skip(dir.path(), "base").unwrap();
        assert!(skipped.skipped);
        assert!(skipped.confirmed.is_none());
        assert!(require_confirmed(&skipped, "base", OP, GUARD).is_err());
        assert_eq!(load(dir.path(), "base").unwrap(), skipped);
        let resumed = save(dir.path(), "base", d.values).unwrap();
        assert!(!resumed.skipped);
        assert!(resumed.confirmed.is_none());
        let confirmed = confirm(dir.path(), "base", OP, GUARD, &resumed.revision).unwrap();
        assert!(!confirmed.skipped);
    }
    #[test]
    fn fixed_recipient_sets_bind_edits_removals_and_preserve_legacy_roles() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = load(dir.path(), "base").unwrap();
        assert!(
            !serde_json::to_string(&legacy.values)
                .unwrap()
                .contains("recipients")
        );
        let mut values = legacy.values.clone();
        values.recipients = Some(vec![
            GasRecipient {
                recipient: OP.into(),
                amount: values.operator_amount.clone(),
            },
            GasRecipient {
                recipient: GUARD.into(),
                amount: values.guardian_amount.clone(),
            },
            GasRecipient {
                recipient: "0x0000000000000000000000000000000000000033".into(),
                amount: "0.001".into(),
            },
            GasRecipient {
                recipient: "0x0000000000000000000000000000000000000044".into(),
                amount: "0.002".into(),
            },
        ]);
        let d = save(dir.path(), "base", values.clone()).unwrap();
        assert!(require_confirmed(&d, "base", OP, GUARD).is_err());
        let confirmed = confirm(dir.path(), "base", OP, GUARD, &d.revision).unwrap();
        assert!(require_confirmed(&confirmed, "mainnet", OP, GUARD).is_err());
        let mut roles = vec![
            position("${config.operator_address}"),
            position("${config.guardian_address}"),
        ];
        roles[1].position_id = "2".into();
        let legacy_confirmed = confirm(
            dir.path(),
            "mainnet",
            OP,
            GUARD,
            &load(dir.path(), "mainnet").unwrap().revision,
        )
        .unwrap();
        assert!(legacy_confirmed.confirmed.unwrap().recipients.is_none());
        let mut bound = roles.clone();
        apply_confirmed(
            &mut bound,
            "base",
            OP,
            GUARD,
            confirmed.confirmed.as_ref().unwrap(),
        )
        .unwrap();
        assert_eq!(bound.len(), 4);
        assert_eq!(bound[0].vars["to"], roles[0].vars["to"]);
        assert_eq!(bound[1].position_id, roles[1].position_id);
        assert_eq!(
            bound[2].vars["to"],
            "0x0000000000000000000000000000000000000033"
        );
        assert_eq!(bound[2].vars["amount"], "1000000000000000");
        values.recipients.as_mut().unwrap()[2].amount = "0.003".into();
        let edited = save(dir.path(), "base", values.clone()).unwrap();
        assert!(edited.confirmed.is_none());
        assert!(confirm(dir.path(), "base", OP, GUARD, &d.revision).is_err());
        let edited = confirm(dir.path(), "base", OP, GUARD, &edited.revision).unwrap();
        let mut changed = roles.clone();
        apply_confirmed(
            &mut changed,
            "base",
            OP,
            GUARD,
            edited.confirmed.as_ref().unwrap(),
        )
        .unwrap();
        assert_eq!(changed[2].position_id, bound[2].position_id);
        assert_ne!(changed[2].vars["amount"], bound[2].vars["amount"]);
        values.recipients = Some(vec![]);
        let empty = save(dir.path(), "base", values).unwrap();
        let empty = confirm(dir.path(), "base", OP, GUARD, &empty.revision).unwrap();
        apply_confirmed(
            &mut roles,
            "base",
            OP,
            GUARD,
            empty.confirmed.as_ref().unwrap(),
        )
        .unwrap();
        assert!(roles.is_empty());
        assert!(
            load(dir.path(), "mainnet")
                .unwrap()
                .values
                .recipients
                .is_none()
        );
    }
    #[test]
    /// The HyperCore deposit address is refused as a gas recipient on HyperEVM at
    /// save and at confirm, and is an ordinary wallet everywhere else.
    fn core_deposit_address_is_refused_as_a_gas_recipient_on_hyperevm_only() {
        let core = CORE_DEPOSIT_ADDRESS.to_checksum(None);
        let dir = tempfile::tempdir().unwrap();
        let mut v = defaults("hyperevm").unwrap();
        v.recipients = Some(vec![GasRecipient {
            recipient: core.clone(),
            amount: "0.01".into(),
        }]);
        let refused = save(dir.path(), "hyperevm", v.clone()).unwrap_err();
        assert!(
            matches!(&refused, Error::CoreCreditViaForwarder { chain, recipient } if chain == "hyperevm" && *recipient == core),
            "{refused:?}"
        );
        assert_eq!(refused.to_string(), CORE_CREDIT_VIA_FORWARDER_NOTICE);
        assert!(!scoped_exists(dir.path(), "hyperevm", Address::repeat_byte(1)).unwrap());
        assert!(core_deposit_recipient("HyperEVM", CORE_DEPOSIT_ADDRESS));
        assert!(core_deposit_recipient("hyperliquid", CORE_DEPOSIT_ADDRESS));
        assert!(core_deposit_recipient("999", CORE_DEPOSIT_ADDRESS));
        assert!(!core_deposit_recipient("base", CORE_DEPOSIT_ADDRESS));
        assert!(!core_deposit_recipient(
            "hyperevm",
            Address::repeat_byte(0x23)
        ));
        let mut on_base = defaults("base").unwrap();
        on_base.recipients = v.recipients.clone();
        assert!(save(dir.path(), "base", on_base).is_ok());
        // Compose: a confirmation carrying the address never binds a leaf.
        let confirmed = ConfirmedGasTopUp {
            safe_address: None,
            chain: "hyperevm".into(),
            operator_address: OP.into(),
            guardian_address: GUARD.into(),
            operator_amount: "1".into(),
            guardian_amount: "1".into(),
            revision: "r".into(),
            recipients: Some(vec![GasRecipient {
                recipient: core,
                amount: "10000000000000000".into(),
            }]),
        };
        let mut positions = vec![
            position("${config.operator_address}"),
            position("${config.guardian_address}"),
        ];
        let refused =
            apply_confirmed(&mut positions, "hyperevm", OP, GUARD, &confirmed).unwrap_err();
        assert!(
            matches!(refused, Error::CoreCreditViaForwarder { .. }),
            "{refused:?}"
        );
        // Without any gas template the confirmation is still refused, never a silent no-op.
        let mut none: Vec<CaliberPosition> = Vec::new();
        let refused = apply_confirmed(&mut none, "hyperevm", OP, GUARD, &confirmed).unwrap_err();
        assert!(
            matches!(refused, Error::CoreCreditViaForwarder { .. }),
            "{refused:?}"
        );
    }
    #[test]
    /// Every HyperCore system address on HyperEVM, not only HYPE's `0x2222…2222`,
    /// is refused as a gas recipient at save and at compose; a near miss and the
    /// same addresses on Base stay ordinary wallets.
    fn other_core_system_addresses_are_refused_as_gas_recipients_on_hyperevm() {
        let system = [
            "0x2000000000000000000000000000000000000000",
            "0x20000000000000000000000000000000000000c8",
            "0x200000000000000000000000000000000000ffff",
            "0x3333333333333333333333333333333333333333",
        ];
        let dir = tempfile::tempdir().unwrap();
        for raw in system {
            let address: Address = raw.parse().unwrap();
            let recipient = address.to_checksum(None);
            let mut v = defaults("hyperevm").unwrap();
            v.recipients = Some(vec![GasRecipient {
                recipient: recipient.clone(),
                amount: "0.01".into(),
            }]);
            let refused = save(dir.path(), "hyperevm", v.clone()).unwrap_err();
            assert!(
                matches!(&refused, Error::CoreCreditViaForwarder { chain, .. } if chain == "hyperevm"),
                "{raw}: {refused:?}"
            );
            assert!(
                refused
                    .to_string()
                    .contains("HyperCore system address, not a wallet"),
                "{raw}: {refused}"
            );
            let confirmed = ConfirmedGasTopUp {
                safe_address: None,
                chain: "hyperevm".into(),
                operator_address: OP.into(),
                guardian_address: GUARD.into(),
                operator_amount: "1".into(),
                guardian_amount: "1".into(),
                revision: "r".into(),
                recipients: Some(vec![GasRecipient {
                    recipient,
                    amount: "10000000000000000".into(),
                }]),
            };
            let mut positions = vec![
                position("${config.operator_address}"),
                position("${config.guardian_address}"),
            ];
            assert!(
                matches!(
                    apply_confirmed(&mut positions, "hyperevm", OP, GUARD, &confirmed),
                    Err(Error::CoreCreditViaForwarder { .. })
                ),
                "{raw}"
            );
            let mut on_base = defaults("base").unwrap();
            on_base.recipients = v.recipients.clone();
            assert!(save(dir.path(), "base", on_base).is_ok(), "{raw} on base");
        }
        for near in [
            "0x2001000000000000000000000000000000000000",
            "0x2222222222222222222222222222222222222223",
            "0x3333333333333333333333333333333333333334",
        ] {
            let mut v = defaults("hyperevm").unwrap();
            v.recipients = Some(vec![GasRecipient {
                recipient: near.parse::<Address>().unwrap().to_checksum(None),
                amount: "0.01".into(),
            }]);
            assert!(save(dir.path(), "hyperevm", v).is_ok(), "{near}");
        }
    }
    #[test]
    /// The send-time guard every Orbit-wallet native send calls (gas route
    /// destination, gas return, guardian funding, the signer itself).
    fn native_send_guard_refuses_value_to_core_system_addresses_on_999_only() {
        let core = CORE_DEPOSIT_ADDRESS;
        let token: Address = "0x20000000000000000000000000000000000000c8"
            .parse()
            .unwrap();
        let one = U256::from(1u64);
        for to in [core, token, CORE_WRITER_ADDRESS] {
            assert_eq!(
                refuse_native_to_core_system(999, to, one).unwrap_err(),
                CORE_SYSTEM_ADDRESS_NOTICE
            );
            assert!(refuse_native_to_core_system(999, to, U256::ZERO).is_ok());
            assert!(refuse_native_to_core_system(8453, to, one).is_ok());
            assert!(refuse_native_to_core_system(1, to, one).is_ok());
        }
        assert!(refuse_native_to_core_system(999, Address::repeat_byte(0x21), one).is_ok());
        assert_eq!(
            core_system_notice(&core.to_checksum(None)),
            CORE_CREDIT_VIA_FORWARDER_NOTICE
        );
        assert_eq!(
            core_system_notice(&token.to_checksum(None)),
            CORE_SYSTEM_ADDRESS_NOTICE
        );
    }
    #[test]
    fn recipient_validation_refuses_duplicates_zero_and_runtime_values() {
        let dir = tempfile::tempdir().unwrap();
        for recipient in [
            "0x0000000000000000000000000000000000000000",
            "${runtime.to}",
            "not-an-address",
        ] {
            let mut v = defaults("base").unwrap();
            v.recipients = Some(vec![GasRecipient {
                recipient: recipient.into(),
                amount: "1".into(),
            }]);
            assert!(save(dir.path(), "base", v).is_err());
        }
        let mut v = defaults("base").unwrap();
        v.recipients = Some(vec![
            GasRecipient {
                recipient: OP.into(),
                amount: "1".into()
            };
            2
        ]);
        assert!(save(dir.path(), "base", v).is_err());
    }
    fn position(to: &str) -> CaliberPosition {
        CaliberPosition {
            position_id: "1".into(),
            group_id: "1".into(),
            description: "Gas".into(),
            instruction_key: "gas-top-up".into(),
            vars: [
                ("to".into(), to.into()),
                ("amount".into(), "999".into()),
                ("helper".into(), "fixed".into()),
            ]
            .into(),
            position_tokens: vec![],
            tags: vec![],
            source: "package:dialectic/gas-top-up".into(),
            also_from: Vec::new(),
        }
    }
    #[test]
    fn composition_binds_exact_pair_without_partial_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let draft = load(dir.path(), "base").unwrap();
        let approved = confirm(dir.path(), "base", OP, GUARD, &draft.revision).unwrap();
        let c = require_confirmed(&approved, "base", OP, GUARD).unwrap();
        let mut positions = vec![
            position("${config.operator_address}"),
            position("${config.guardian_address}"),
        ];
        let mut unrelated = position("any");
        unrelated.instruction_key = "transfer-native".into();
        positions.push(unrelated);
        apply_confirmed(&mut positions, "base", OP, GUARD, c).unwrap();
        assert_eq!(positions[0].vars["amount"], "500000000000000");
        assert_eq!(positions[1].vars["amount"], "250000000000000");
        assert_eq!(positions[0].vars["to"], "${config.operator_address}");
        assert_eq!(positions[0].vars["helper"], "fixed");
        assert_eq!(positions[2].vars["amount"], "999");
        for bad in [OP, "${config.other_address}"] {
            let mut positions = vec![position("${config.operator_address}"), position(bad)];
            assert!(apply_confirmed(&mut positions, "base", OP, GUARD, c).is_err());
            assert_eq!(positions[0].vars["amount"], "999");
        }
        let mut duplicate = vec![
            position("${config.operator_address}"),
            position("${config.operator_address}"),
        ];
        assert!(apply_confirmed(&mut duplicate, "base", OP, GUARD, c).is_err());
        assert!(apply_confirmed(&mut positions, "eth", OP, GUARD, c).is_err());
        assert!(apply_confirmed(&mut positions, "base", GUARD, OP, c).is_err());
    }

    /// The protection plan takes the Safe's Gas Top Up only when its fixed amount covers the
    /// protection wallet's reserve at today's price (`protection_tools::protection_plan`:
    /// `amount >= reserve_shortfall`, the reserve being `gas_floor_wei(Guardian, price)`). On Base
    /// that holds at real fees and fails at anvil's default 1 gwei minimum tip, which is why no
    /// fork test with default fees ever takes the Safe route. Pinned so a change to the reserve or
    /// to the setup's amount can't silently take the Safe route away from real Base.
    #[test]
    fn base_top_up_covers_an_empty_protection_wallet_at_real_fees_but_not_at_anvils_tip() {
        use crate::setup::{GasRole, gas_floor_wei};
        let d = defaults("base").unwrap();
        let (_, guardian) = amounts("base", &d).unwrap();
        let amount: alloy::primitives::U256 = guardian.parse().unwrap();
        let covers = |price_wei: u128| amount >= gas_floor_wei(GasRole::Guardian, price_wei);
        // Real Base: a few hundredths of a gwei.
        assert!(covers(10_000_000), "0.01 gwei: the Safe pays");
        assert!(covers(50_000_000), "0.05 gwei: the Safe pays");
        // An anvil fork with its default minimum tip (1 gwei) on top of Base's base fee.
        assert!(
            !covers(1_000_000_000),
            "1 gwei: only the agent's wallet can pay"
        );
        // The exact threshold: amount / (pause gas x reserve multiple).
        let threshold = 250_000_000_000_000u128 / (150_000 * 5);
        assert!(covers(threshold));
        assert!(!covers(threshold + 1));
    }
}
