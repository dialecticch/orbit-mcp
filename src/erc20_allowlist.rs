//! Optional reviewed ERC-20 destinations. Draft edits never change active permissions.
use crate::{
    Error, Result,
    compose::CaliberPosition,
    owner_targets::{OwnerTarget, TargetKind, parse_checksummed},
};
use alloy::primitives::{Address, keccak256};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub const AMOUNT_POLICY: &str = "operator_selected_repeatable";
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Erc20AllowlistEntry {
    pub token_address: String,
    pub recipient: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedErc20Allowlist {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub safe_address: Option<Address>,
    pub chain: String,
    pub entries: Vec<Erc20AllowlistEntry>,
    pub revision: String,
    /// Fixed token and recipient; operator-selected repeatable amount, without an invented cap.
    pub amount_policy: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Erc20AllowlistDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub safe_address: Option<Address>,
    pub chain: String,
    pub entries: Vec<Erc20AllowlistEntry>,
    pub revision: String,
    #[serde(default)]
    pub skipped: bool,
    pub confirmed: Option<ConfirmedErc20Allowlist>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Erc20AllowlistDiff {
    pub added: Vec<Erc20AllowlistEntry>,
    pub removed: Vec<Erc20AllowlistEntry>,
}
fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidParams(message.into())
}
fn chain(chain: &str) -> Result<&'static str> {
    crate::gas_top_up::canonical_chain(chain)
}
pub fn validate_entries(entries: &[Erc20AllowlistEntry]) -> Result<()> {
    normalized(entries).map(|_| ())
}
/// No recipient may be a wallet Orbit keeps on this computer. Checked
/// when the destinations are saved and again when they are composed.
pub fn refuse_held(
    entries: &[Erc20AllowlistEntry],
    held: &crate::held_addresses::HeldAddresses,
) -> Result<()> {
    for entry in entries {
        held.refuse(parse_checksummed("Recipient", &entry.recipient)?)?;
    }
    Ok(())
}
fn normalized(entries: &[Erc20AllowlistEntry]) -> Result<Vec<Erc20AllowlistEntry>> {
    if entries.len() > 64 {
        return Err(invalid(
            "At most 64 token/recipient pairs are supported per draft",
        ));
    }
    let mut seen = BTreeSet::new();
    for entry in entries {
        let token = parse_checksummed("Token", &entry.token_address)?;
        let recipient = parse_checksummed("Recipient", &entry.recipient)?;
        if token.is_zero() || recipient.is_zero() {
            return Err(invalid("Token and recipient must be nonzero"));
        }
        let canonical = Erc20AllowlistEntry {
            token_address: token.to_checksum(None),
            recipient: recipient.to_checksum(None),
        };
        if &canonical != entry {
            return Err(invalid(
                "Token and recipient addresses must be canonical checksummed strings without whitespace",
            ));
        }
        if !seen.insert(canonical) {
            return Err(invalid("duplicate token/recipient pair"));
        }
    }
    Ok(seen.into_iter().collect())
}
fn legacy_revision(chain_name: &str, entries: &[Erc20AllowlistEntry]) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        "erc20-allowlist-draft-v1",
        chain(chain_name)?,
        AMOUNT_POLICY,
        normalized(entries)?,
    ))
    .map_err(|e| invalid(e.to_string()))?;
    Ok(format!("{:#x}", keccak256(bytes)))
}
fn revision(
    chain_name: &str,
    entries: &[Erc20AllowlistEntry],
    safe: Option<Address>,
    skipped: bool,
) -> Result<String> {
    let legacy = legacy_revision(chain_name, entries)?;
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
fn path(state: &Path, chain_name: &str) -> Result<PathBuf> {
    Ok(state
        .join("erc20-allowlist-drafts")
        .join(format!("{}.json", chain(chain_name)?)))
}
fn scoped_path(state: &Path, chain_name: &str, safe: Option<Address>) -> Result<PathBuf> {
    let legacy = path(state, chain_name)?;
    match safe {
        None => Ok(legacy),
        Some(safe) if safe.is_zero() => Err(invalid("Draft Safe must be nonzero")),
        Some(safe) => Ok(legacy.with_extension("").join(format!("{safe:x}.json"))),
    }
}
pub fn scoped_exists(state: &Path, chain_name: &str, safe: Address) -> Result<bool> {
    Ok(scoped_path(state, chain_name, Some(safe))?.try_exists()?)
}
fn validate(draft: &Erc20AllowlistDraft, chain_name: &str) -> Result<()> {
    if draft.chain != chain(chain_name)?
        || draft.entries != normalized(&draft.entries)?
        || draft.revision
            != revision(
                chain_name,
                &draft.entries,
                draft.safe_address,
                draft.skipped,
            )?
    {
        return Err(invalid(
            "Token Transfers allowlist chain, entries or revision mismatch",
        ));
    }
    if draft.confirmed.is_some() {
        require_confirmed(draft, chain_name)?;
    }
    Ok(())
}
fn persist(state: &Path, draft: &Erc20AllowlistDraft) -> Result<()> {
    crate::perms::write_private(
        &scoped_path(state, &draft.chain, draft.safe_address)?,
        &serde_json::to_vec_pretty(draft).map_err(|e| invalid(e.to_string()))?,
    )?;
    Ok(())
}
pub fn load(state: &Path, chain_name: &str) -> Result<Erc20AllowlistDraft> {
    load_scoped(state, chain_name, None)
}
pub fn load_scoped(
    state: &Path,
    chain_name: &str,
    safe: Option<Address>,
) -> Result<Erc20AllowlistDraft> {
    match fs::read(scoped_path(state, chain_name, safe)?) {
        Ok(raw) => {
            let draft = serde_json::from_slice(&raw)
                .map_err(|e| invalid(format!("invalid Token Transfers draft: {e}")))?;
            validate(&draft, chain_name)?;
            if draft.safe_address != safe {
                return Err(invalid("Draft belongs to a different Safe"));
            }
            Ok(draft)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Erc20AllowlistDraft {
            safe_address: safe,
            chain: chain(chain_name)?.into(),
            entries: vec![],
            revision: revision(chain_name, &[], safe, false)?,
            skipped: false,
            confirmed: None,
        }),
        Err(e) => Err(e.into()),
    }
}

pub fn inherit_legacy(
    state: &Path,
    chain_name: &str,
    safe: Address,
) -> Result<Erc20AllowlistDraft> {
    if scoped_exists(state, chain_name, safe)? {
        return load_scoped(state, chain_name, Some(safe));
    }
    let mut draft = load(state, chain_name)?;
    draft.safe_address = Some(safe);
    draft.confirmed = None;
    draft.revision = revision(chain_name, &draft.entries, Some(safe), draft.skipped)?;
    Ok(draft)
}
/// Persist a caller-verified migration without retaining chain-only approval.
pub fn persist_migration(state: &Path, draft: &Erc20AllowlistDraft) -> Result<()> {
    if draft.safe_address.is_none() || draft.confirmed.is_some() {
        return Err(invalid(
            "Migration requires an unconfirmed Safe-bound draft",
        ));
    }
    validate(draft, &draft.chain)?;
    persist(state, draft)
}

/// Initialize only a never-edited optional draft, after a caller verifies the
/// sole Safe owner on the selected chain. Later empty drafts stay empty.
pub fn initialize_for_owner(state: &Path, chain_name: &str, owners: &[Address]) -> Result<()> {
    initialize_for_owner_scoped(state, chain_name, owners, None)
}
pub fn initialize_for_owner_scoped(
    state: &Path,
    chain_name: &str,
    owners: &[Address],
    safe: Option<Address>,
) -> Result<()> {
    if scoped_path(state, chain_name, safe)?.try_exists()?
        || path(state, chain_name)?.try_exists()?
        || owners.len() != 1
        || owners[0].is_zero()
    {
        return Ok(());
    }
    let Some(token) =
        crate::chain::chain_id_for(chain_name).and_then(crate::chain::assets::usdc_for)
    else {
        return Ok(());
    };
    save_scoped(
        state,
        chain_name,
        vec![Erc20AllowlistEntry {
            token_address: token.to_checksum(None),
            recipient: owners[0].to_checksum(None),
        }],
        safe,
    )?;
    Ok(())
}
/// Caller serializes draft mutations with the setup lock.
pub fn save(
    state: &Path,
    chain_name: &str,
    entries: Vec<Erc20AllowlistEntry>,
) -> Result<Erc20AllowlistDraft> {
    save_scoped(state, chain_name, entries, None)
}
pub fn save_scoped(
    state: &Path,
    chain_name: &str,
    entries: Vec<Erc20AllowlistEntry>,
    safe: Option<Address>,
) -> Result<Erc20AllowlistDraft> {
    let entries = normalized(&entries)?;
    let mut draft = load_scoped(state, chain_name, safe)?;
    if entries != draft.entries {
        draft.entries = entries;
        draft.revision = revision(
            chain_name,
            &draft.entries,
            draft.safe_address,
            draft.skipped,
        )?;
        draft.confirmed = None;
    }
    draft.skipped = false;
    draft.revision = revision(chain_name, &draft.entries, safe, false)?;
    persist(state, &draft)?;
    Ok(draft)
}
/// Skipping adds no permissions. The caller preserves existing active leaves; skip is not revocation.
pub fn skip(state: &Path, chain_name: &str) -> Result<Erc20AllowlistDraft> {
    skip_scoped(state, chain_name, None)
}
pub fn skip_scoped(
    state: &Path,
    chain_name: &str,
    safe: Option<Address>,
) -> Result<Erc20AllowlistDraft> {
    let mut draft = load_scoped(state, chain_name, safe)?;
    draft.skipped = true;
    draft.revision = revision(chain_name, &draft.entries, safe, true)?;
    draft.confirmed = None;
    persist(state, &draft)?;
    Ok(draft)
}
pub fn confirm(
    state: &Path,
    chain_name: &str,
    expected_revision: &str,
) -> Result<Erc20AllowlistDraft> {
    confirm_scoped(state, chain_name, expected_revision, None)
}
pub fn confirm_scoped(
    state: &Path,
    chain_name: &str,
    expected_revision: &str,
    safe: Option<Address>,
) -> Result<Erc20AllowlistDraft> {
    let mut draft = load_scoped(state, chain_name, safe)?;
    if draft.revision != expected_revision {
        return Err(invalid(
            "Token Transfers allowlist changed; review current entries before confirming",
        ));
    }
    draft.skipped = false;
    draft.revision = revision(chain_name, &draft.entries, safe, false)?;
    draft.confirmed = Some(ConfirmedErc20Allowlist {
        safe_address: safe,
        chain: draft.chain.clone(),
        entries: draft.entries.clone(),
        revision: draft.revision.clone(),
        amount_policy: AMOUNT_POLICY.into(),
    });
    persist(state, &draft)?;
    if let Some(safe) = safe {
        crate::settings_consent::write_ledger(
            state,
            safe,
            crate::settings_consent::Kind::TokenTransfers,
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
    draft: &'a Erc20AllowlistDraft,
    chain_name: &str,
) -> Result<&'a ConfirmedErc20Allowlist> {
    if draft.skipped {
        return Err(invalid(
            "Token Transfers skipped; no new permission confirmed",
        ));
    }
    let c = draft.confirmed.as_ref().ok_or_else(|| {
        invalid("review and confirm Token Transfers destinations before composition")
    })?;
    if draft.chain != chain(chain_name)?
        || draft.revision
            != revision(
                chain_name,
                &draft.entries,
                draft.safe_address,
                draft.skipped,
            )?
        || c.safe_address != draft.safe_address
        || c.chain != draft.chain
        || c.revision != draft.revision
        || c.entries != draft.entries
        || c.amount_policy != AMOUNT_POLICY
    {
        return Err(invalid(
            "Token Transfers confirmation is stale or mismatched",
        ));
    }
    Ok(c)
}
/// The destinations a batch carries for approval with its signature: the same
/// record a chat confirmation makes, from the current saved draft. Refuses a
/// skipped or stale draft.
pub fn bind_for_batch(
    draft: &Erc20AllowlistDraft,
    chain_name: &str,
) -> Result<(ConfirmedErc20Allowlist, crate::settings_consent::Approval)> {
    if draft.skipped {
        return Err(invalid(
            "Token Transfers skipped; no new permission is carried",
        ));
    }
    if draft.chain != chain(chain_name)?
        || draft.entries != normalized(&draft.entries)?
        || draft.revision
            != revision(
                chain_name,
                &draft.entries,
                draft.safe_address,
                draft.skipped,
            )?
    {
        return Err(invalid(
            "Token Transfers allowlist chain, entries or revision mismatch",
        ));
    }
    let bound = ConfirmedErc20Allowlist {
        safe_address: draft.safe_address,
        chain: draft.chain.clone(),
        entries: draft.entries.clone(),
        revision: draft.revision.clone(),
        amount_policy: AMOUNT_POLICY.into(),
    };
    let approval = if require_confirmed(draft, chain_name).is_ok() {
        crate::settings_consent::Approval::ConfirmedEarlier
    } else {
        crate::settings_consent::Approval::WithThisBatch
    };
    Ok((bound, approval))
}

/// Adopt the destinations that were signed, once that batch's root is
/// live, and only while the draft still has the composed revision. Idempotent.
pub fn adopt_scoped(
    state: &Path,
    entry: &crate::settings_consent::Entry,
    ctx: &crate::settings_consent::AdoptContext,
) -> Result<crate::settings_consent::Adoption> {
    use crate::settings_consent::{AdoptOutcome, Kind, LedgerRow, write_ledger};
    let _lock = crate::settings_consent::DRAFT_LOCK
        .lock()
        .map_err(|_| invalid("settings lock poisoned"))?;
    let signed: ConfirmedErc20Allowlist = serde_json::from_value(entry.values.clone())
        .map_err(|e| invalid(format!("invalid bound Token Transfers values: {e}")))?;
    let row = |draft_moved_on| LedgerRow {
        revision: entry.revision.clone(),
        how: ctx.how,
        safe_tx_hash: ctx.safe_tx_hash,
        root: Some(ctx.root),
        at: ctx.at,
        draft_moved_on,
    };
    let draft = if scoped_exists(state, &entry.chain, entry.safe)? {
        Some(load_scoped(state, &entry.chain, Some(entry.safe))?)
    } else {
        None
    };
    let Some(mut draft) = draft.filter(|d| !d.skipped && d.revision == entry.revision) else {
        let recorded = write_ledger(
            state,
            entry.safe,
            Kind::TokenTransfers,
            &entry.chain,
            &row(true),
        )
        .is_ok();
        return Ok(crate::settings_consent::Adoption::new(
            AdoptOutcome::DraftChanged,
            recorded,
        ));
    };
    if bind_for_batch(&draft, &entry.chain)?.0 != signed {
        return Err(invalid(
            "Bound Token Transfers values differ from the draft they were composed from",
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
        Kind::TokenTransfers,
        &entry.chain,
        &row(false),
    )
    .is_ok();
    Ok(crate::settings_consent::Adoption::new(outcome, recorded))
}

pub const SOURCE: &str = "package:dialectic/erc20-transfers";

/// The owner's plain words for token transfers, from the composed positions.
pub fn rows(
    before: &[CaliberPosition],
    after: &[CaliberPosition],
    ctx: &crate::settings_consent::RowsContext,
) -> crate::settings_consent::Section {
    use crate::settings_consent::{Kind, Row, RowStatus, Section};
    let known = known_tokens(ctx.chain_id);
    let read = |positions: &[CaliberPosition]| -> Vec<(Option<Address>, Option<Address>)> {
        positions
            .iter()
            .filter(|p| p.source == SOURCE)
            .map(|p| {
                let address = |key: &str| p.vars.get(key).and_then(|v| v.parse::<Address>().ok());
                (address("asset_address"), address("to"))
            })
            .collect()
    };
    let shown = |a: Option<Address>| a.map_or_else(|| "unknown".into(), |a| a.to_checksum(None));
    let symbol = |token: Option<Address>| {
        token.and_then(|t| known.iter().find(|(a, _)| *a == t).map(|(_, s)| *s))
    };
    let (old, new) = (read(before), read(after));
    let mut rows = Vec::new();
    for (token, to) in &new {
        let what = match symbol(*token) {
            Some(sym) => format!("{sym} ({})", shown(*token)),
            None => format!("the token {}", shown(*token)),
        };
        rows.push(Row {
            text: format!(
                "Your agent can send {what} to {}, any amount each time.",
                shown(*to)
            ),
            status: if old.contains(&(*token, *to)) {
                RowStatus::Kept
            } else {
                RowStatus::Added
            },
            address: *to,
            token: *token,
            detail: None,
        });
    }
    if new.is_empty() {
        rows.push(Row {
            text: "None. Your agent can't send tokens from your Safe with this setting.".into(),
            status: RowStatus::Kept,
            address: None,
            token: None,
            detail: None,
        });
    }
    for (token, to) in &old {
        if !new.contains(&(*token, *to)) {
            let what = match symbol(*token) {
                Some(sym) => sym.to_string(),
                None => format!("the token {}", shown(*token)),
            };
            rows.push(Row {
                text: format!("Your agent can no longer send {what} to {}.", shown(*to)),
                status: RowStatus::Removed,
                address: *to,
                token: *token,
                detail: None,
            });
        }
    }
    Section {
        kind: Kind::TokenTransfers,
        title: Kind::TokenTransfers.title(&ctx.network()),
        rows,
        note: Some("Your agent chooses each amount. This setting has no total limit.".into()),
    }
}

pub struct Erc20Store;
pub static STORE: Erc20Store = Erc20Store;
impl crate::settings_consent::Store for Erc20Store {
    fn kind(&self) -> crate::settings_consent::Kind {
        crate::settings_consent::Kind::TokenTransfers
    }
    fn owns(&self, position: &CaliberPosition) -> bool {
        position.source == SOURCE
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
        chain_name: &str,
        safe: Address,
    ) -> Result<crate::settings_consent::DraftFacts> {
        use crate::settings_consent::DraftFacts;
        if !scoped_exists(state, chain_name, safe)? {
            return Ok(DraftFacts::NotSaved);
        }
        let draft = load_scoped(state, chain_name, Some(safe))?;
        if draft.skipped {
            return Ok(DraftFacts::Skipped);
        }
        Ok(DraftFacts::Saved {
            revision: draft.revision,
        })
    }
}

pub fn diff(
    active: &[Erc20AllowlistEntry],
    proposed: &[Erc20AllowlistEntry],
) -> Result<Erc20AllowlistDiff> {
    let active: BTreeSet<_> = normalized(active)?.into_iter().collect();
    let proposed: BTreeSet<_> = normalized(proposed)?.into_iter().collect();
    Ok(Erc20AllowlistDiff {
        added: proposed.difference(&active).cloned().collect(),
        removed: active.difference(&proposed).cloned().collect(),
    })
}
/// Reuse the existing reviewed transfer composer; it pins token and recipient while
/// leaving the template's runtime amount semantics intact. No owner-target store writes.
/// The caller must first verify the selected installed signed `dialectic/erc20-transfers`
/// package. Its existing direction, egress and pipeline policy remains authoritative;
/// the saved draft supplies the fixed token/recipient configuration, which
/// is approved with the batch signature.
pub fn compose_positions(
    draft: &Erc20AllowlistDraft,
    chain_name: &str,
    safe_name: &str,
    safe_address: Address,
    module_address: Address,
    integrations_dir: &str,
    held: &crate::held_addresses::HeldAddresses,
) -> Result<Vec<CaliberPosition>> {
    let (c, _) = bind_for_batch(draft, chain_name)?;
    let c = &c;
    if draft.safe_address.is_some_and(|s| s != safe_address) {
        return Err(invalid("Token Transfers draft belongs to a different Safe"));
    }
    if safe_address.is_zero() || module_address.is_zero() {
        return Err(invalid(
            "known Safe and module required for Token Transfers composition",
        ));
    }
    let mut targets = Vec::with_capacity(c.entries.len());
    for entry in &c.entries {
        let recipient = parse_checksummed("Recipient", &entry.recipient)?;
        if recipient == safe_address || recipient == module_address {
            return Err(invalid("Recipient cannot be the Safe or module"));
        }
        held.refuse(recipient)?;
        let token = parse_checksummed("Token", &entry.token_address)?;
        let hash =
            keccak256(serde_json::to_vec(&(&c.chain, &entry)).map_err(|e| invalid(e.to_string()))?);
        targets.push(OwnerTarget {
            safe: safe_name.into(),
            label: format!("erc20-allowlist-{hash:x}"),
            recipient,
            kind: TargetKind::Erc20,
            token: Some(token),
            added_unix: 0,
            added_via: "confirmed-onboarding-draft".into(),
        });
    }
    let mut positions = crate::compose::owner_leaf_positions(integrations_dir, &targets)?;
    for (position, entry) in positions.iter_mut().zip(&c.entries) {
        position.source = "package:dialectic/erc20-transfers".into();
        position.tags.retain(|tag| tag != "owner-target");
        position.description = format!(
            "Token Transfers: user-confirmed token {} → recipient {} on {}; operator-selected repeatable amount",
            entry.token_address, entry.recipient, c.chain
        );
    }
    Ok(positions)
}

/// The tokens Orbit already knows on a network, by symbol, for the picker. The same canonical addresses Orbit's first-action example
/// uses; no other source decides what "USDC" is.
pub fn known_tokens(chain_id: u64) -> Vec<(alloy::primitives::Address, &'static str)> {
    let rows: &[(&str, &str)] = match chain_id {
        1 => &[
            ("0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48", "USDC"),
            ("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2", "WETH"),
        ],
        8453 => &[
            ("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", "USDC"),
            ("0x4200000000000000000000000000000000000006", "WETH"),
        ],
        10 => &[
            ("0x0b2C639c533813f4Aa9D7837CAf62653d097Ff85", "USDC"),
            ("0x4200000000000000000000000000000000000006", "WETH"),
        ],
        // HyperEVM USDC, the address Orbit already uses for perps.
        999 => &[("0xb88339CB7199b77E23DB6E890353E22632Ba630f", "USDC")],
        _ => &[],
    };
    rows.iter()
        .filter_map(|(a, s)| Some((a.parse().ok()?, *s)))
        .collect()
}

#[cfg(test)]
#[path = "erc20_allowlist_settings_tests.rs"]
mod settings_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn verified_owner_default_does_not_recreate_deleted_entries() {
        let state = tempfile::tempdir().unwrap();
        let owner = alloy::primitives::address!("1111111111111111111111111111111111111111");
        initialize_for_owner(state.path(), "base", &[owner]).unwrap();
        let draft = load(state.path(), "base").unwrap();
        assert_eq!(draft.entries.len(), 1);
        assert_eq!(draft.entries[0].recipient, owner.to_checksum(None));
        assert_eq!(
            draft.entries[0].token_address,
            "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
        );
        assert!(draft.confirmed.is_none());
        save(state.path(), "base", vec![]).unwrap();
        initialize_for_owner(state.path(), "base", &[owner]).unwrap();
        assert!(load(state.path(), "base").unwrap().entries.is_empty());
        let ambiguous = tempfile::tempdir().unwrap();
        initialize_for_owner(
            ambiguous.path(),
            "base",
            &[owner, alloy::primitives::Address::ZERO],
        )
        .unwrap();
        assert!(load(ambiguous.path(), "base").unwrap().entries.is_empty());
        initialize_for_owner(ambiguous.path(), "hyperevm", &[owner]).unwrap();
        assert!(
            load(ambiguous.path(), "hyperevm")
                .unwrap()
                .entries
                .is_empty()
        );
    }
    use super::*;
    #[test]
    fn hyperevm_knows_usdc_from_the_address_orbit_already_uses() {
        let tokens = known_tokens(999);
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].1, "USDC");
        assert_eq!(
            tokens[0].0,
            alloy::primitives::address!("b88339cb7199b77e23db6e890353e22632ba630f")
        );
        #[cfg(feature = "write")]
        assert_eq!(tokens[0].0, crate::pipeline::core_perp::USDC);
    }
    fn entry(n: u8) -> Erc20AllowlistEntry {
        Erc20AllowlistEntry {
            token_address: Address::from([1; 20]).to_checksum(None),
            recipient: Address::from([n; 20]).to_checksum(None),
        }
    }
    #[test]
    fn canonical_unique_nonzero_pairs_and_chain() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save(dir.path(), "base", vec![entry(2), entry(2)]).is_err());
        let mut bad = entry(2);
        bad.token_address = format!("{:#x}", Address::ZERO);
        assert!(save(dir.path(), "base", vec![bad]).is_err());
        let mut bad = entry(2);
        bad.recipient = "recipient.eth".into();
        assert!(save(dir.path(), "base", vec![bad]).is_err());
        let mut bad = entry(2);
        bad.recipient = format!(" {}", bad.recipient);
        assert!(save(dir.path(), "base", vec![bad]).is_err());
        assert!(load(dir.path(), "../../base").is_err());
        assert_eq!(load(dir.path(), "mainnet").unwrap().chain, "eth");
    }
    #[test]
    fn edits_confirm_skip_and_diff_preserve_inert_state() {
        let dir = tempfile::tempdir().unwrap();
        let initial = load(dir.path(), "base").unwrap();
        let draft = save(dir.path(), "base", vec![entry(3), entry(2)]).unwrap();
        assert!(confirm(dir.path(), "base", &initial.revision).is_err());
        let confirmed = confirm(dir.path(), "base", &draft.revision).unwrap();
        assert_eq!(
            save(dir.path(), "base", vec![entry(2), entry(3)]).unwrap(),
            confirmed
        );
        assert_eq!(load(dir.path(), "base").unwrap(), confirmed);
        assert_eq!(
            require_confirmed(&confirmed, "base").unwrap().amount_policy,
            AMOUNT_POLICY
        );
        assert!(require_confirmed(&confirmed, "eth").is_err());
        let change = diff(&confirmed.entries, &[entry(3), entry(4)]).unwrap();
        assert_eq!(change.added, vec![entry(4)]);
        assert_eq!(change.removed, vec![entry(2)]);
        let edited = save(dir.path(), "base", vec![entry(3), entry(4)]).unwrap();
        assert!(edited.confirmed.is_none());
        assert!(confirm(dir.path(), "base", &confirmed.revision).is_err());
        assert!(skip(dir.path(), "base").unwrap().skipped);
        assert!(require_confirmed(&load(dir.path(), "base").unwrap(), "base").is_err());
        let mut tampered = confirmed.clone();
        tampered.confirmed.as_mut().unwrap().amount_policy = "capped".into();
        assert!(require_confirmed(&tampered, "base").is_err());
        assert!(!dir.path().join("owner_targets.toml").exists());
    }
    #[test]
    fn existing_template_pins_addresses_without_inventing_amount() {
        let dir = tempfile::tempdir().unwrap();
        let templates = dir.path().join("integrations/instructions-x");
        fs::create_dir_all(&templates).unwrap();
        fs::write(templates.join("transfer.yaml"), "- name: transfer_to_address\n  label: ${position.label}\n  token: ${position.asset_address}\n  to: ${position.to}\n").unwrap();
        let draft = save(dir.path(), "base", vec![entry(2)]).unwrap();
        // A saved draft composes without a chat confirmation; a skipped one never does.
        let skipped = skip(dir.path(), "base").unwrap();
        assert!(
            compose_positions(
                &skipped,
                "base",
                "safe",
                Address::from([3; 20]),
                Address::from([4; 20]),
                dir.path().join("integrations").to_str().unwrap(),
                &Default::default(),
            )
            .is_err()
        );
        let draft = save(dir.path(), "base", draft.entries).unwrap();
        let positions = compose_positions(
            &draft,
            "base",
            "safe",
            Address::from([3; 20]),
            Address::from([4; 20]),
            dir.path().join("integrations").to_str().unwrap(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(positions.len(), 1);
        assert_eq!(positions[0].instruction_key, "transfer");
        assert_eq!(positions[0].source, "package:dialectic/erc20-transfers");
        assert!(!positions[0].tags.iter().any(|tag| tag == "owner-target"));
        assert!(positions[0].description.contains("user-confirmed token"));
        assert!(positions[0].description.contains(&entry(2).token_address));
        assert!(positions[0].description.contains(&entry(2).recipient));
        assert_eq!(positions[0].vars.len(), 3);
        assert_eq!(positions[0].vars["to"], entry(2).recipient);
        assert_eq!(positions[0].vars["asset_address"], entry(2).token_address);
        assert!(!positions[0].vars.contains_key("amount"));
        assert!(
            compose_positions(
                &draft,
                "base",
                "safe",
                Address::from([2; 20]),
                Address::from([4; 20]),
                "unused",
                &Default::default(),
            )
            .is_err()
        );
    }
}
