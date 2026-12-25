//! Settings approved by the owner's batch signature.
//!
//! A settings value (gas top-up amounts, token transfer destinations, trading markets) is committed
//! in the leaves of the root the owner signs. This module carries the values a composition bound
//! into that batch, shows them in plain words built from the composed positions, and adopts them
//! only when that batch's own root is live and its leaves are proven in the verified live library.
//! Nothing here activates a root or is protocol-specific: every kind is dispatched through [`Store`].
use crate::{Error, Result, compose::CaliberPosition};
use alloy::primitives::{Address, B256, keccak256};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Serializes every settings draft mutation (save, skip, confirm, adopt).
/// Order: `send_lock`, then this lock. Never held across an await.
pub static DRAFT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The snapshot format this release writes.
pub const VERSION: u32 = 1;

pub const HEADING: &str = "Settings you approve with this transaction";
/// The heading of the package-steps section.
pub const ALSO_APPROVED: &str = "Also approved with this transaction";
pub const LEAD: &str = "When you sign this transaction in your Safe, a Safe smart wallet that you control, you also approve the settings below. You won't be asked to confirm them separately.";
/// What the agent is told to do with `owner_text`.
pub const RELAY: &str = "Show owner_text to the user with this batch, word for word. Signing this batch approves these settings; don't ask for a separate confirmation.";
/// The owner page's fail-closed sentence when entries exist but no text can be shown.
pub const UNREADABLE: &str =
    "The settings in this approval couldn't be shown. Ask your agent before you approve.";

pub const ALL_ACTIVE: &str = "Your settings are active.";
pub const CHANGED_SINCE: &str = "Your Safe now runs the settings you signed. The changes you made after that are still waiting for your approval.";
pub const NOT_MATCHED: &str = "Your permissions are active, but Orbit couldn't match some settings to them. Those settings are still waiting. Ask your agent to prepare them again.";
/// Appended when a draft moved on after the earlier batch was prepared.
pub const CHANGES_AFTER_THAT: &str =
    "The changes you made after that are still waiting for your approval.";

pub const STATUS_SAVED: &str = "Saved. You approve these when you sign your next Safe transaction.";
pub const STATUS_WAITING: &str = "Waiting for your approval in your Safe.";
pub const STATUS_APPROVED: &str = "Approved with your Safe transaction.";
pub const STATUS_CHANGED: &str =
    "You changed these after your approval was prepared. Orbit prepares a new one.";

/// A skipped kind whose positions this batch leaves exactly as they are.
pub const NOT_CHANGED: &str = "Not changed by this approval.";

/// The refusal when a draft moved on between compose and batch generation.
pub const CHANGED_AFTER_COMPOSE: &str = "Your settings changed after the permissions were prepared. Orbit needs to prepare them again before you approve.";
pub const CHANGED_AFTER_COMPOSE_CODE: &str = "settings_changed_after_compose";

/// Whether this refusal's data is the "settings changed after compose" one.
pub fn is_changed_after_compose(data: Option<&serde_json::Value>) -> bool {
    data.and_then(|d| d.get("code"))
        .and_then(serde_json::Value::as_str)
        == Some(CHANGED_AFTER_COMPOSE_CODE)
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidParams(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    GasTopUp,
    TokenTransfers,
    PerpMarkets,
    /// The generic "Also approved with this transaction" section. Not a settings kind: it binds no
    /// draft, has no store and no entry; it shows the package steps the signed root carries.
    ActivationSteps,
    /// The module's wait between actions of the same kind. Like `ActivationSteps`, not a settings
    /// draft; the section is built from the setter calls the batch carries.
    ModuleCooldowns,
}
impl Kind {
    pub const ALL: [Kind; 3] = [Kind::GasTopUp, Kind::TokenTransfers, Kind::PerpMarkets];
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::GasTopUp => "gas_top_up",
            Kind::TokenTransfers => "token_transfers",
            Kind::PerpMarkets => "perp_markets",
            Kind::ActivationSteps => "activation_steps",
            Kind::ModuleCooldowns => "module_cooldowns",
        }
    }
    /// The owner's section title for this kind on `network`.
    pub fn title(self, network: &str) -> String {
        match self {
            Kind::GasTopUp => format!("Gas top-ups on {network}"),
            Kind::TokenTransfers => format!("Token transfers on {network}"),
            Kind::PerpMarkets => format!("Trading markets on {network}"),
            Kind::ActivationSteps => ALSO_APPROVED.to_string(),
            Kind::ModuleCooldowns => crate::setup::cooldowns::TITLE.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// Confirmed in chat earlier; still shown and still approved by the batch.
    ConfirmedEarlier,
    WithThisBatch,
}

/// One settings kind a composition bound into its batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub kind: Kind,
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    /// The draft revision composed.
    pub revision: String,
    pub approval: Approval,
    /// Canonical bound values: what adoption writes.
    pub values: serde_json::Value,
    /// Positions this entry produced in the composed document.
    pub position_ids: Vec<String>,
    /// This kind's positions the batch removes.
    pub removed_position_ids: Vec<String>,
    /// Over the composed library's actions of `position_ids`.
    pub leaf_digest: B256,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowStatus {
    Added,
    Changed,
    Kept,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub text: String,
    pub status: RowStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Address>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Address>,
    /// The row's longer words (a step's signed text), shown under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub kind: Kind,
    pub title: String,
    pub rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerText {
    pub heading: String,
    pub lead: String,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub version: u32,
    pub root: B256,
    pub entries: Vec<Entry>,
    pub owner_text: OwnerText,
    pub digest: B256,
}

#[derive(Serialize)]
struct Unsealed<'a> {
    version: u32,
    root: B256,
    entries: &'a [Entry],
    owner_text: &'a OwnerText,
}

impl Snapshot {
    /// Seal `entries` and `owner_text` for `root`.
    pub fn seal(root: B256, entries: Vec<Entry>, owner_text: OwnerText) -> Result<Self> {
        let digest = seal_digest(VERSION, root, &entries, &owner_text)?;
        Ok(Self {
            version: VERSION,
            root,
            entries,
            owner_text,
            digest,
        })
    }
    /// The seal recomputes over the entries and the shown text.
    pub fn verify_seal(&self) -> Result<()> {
        if self.version != VERSION
            || seal_digest(self.version, self.root, &self.entries, &self.owner_text)? != self.digest
        {
            return Err(invalid(
                "Settings snapshot seal does not match its contents",
            ));
        }
        Ok(())
    }
    /// The wire `settings_review`: the snapshot without bound values. It is also saved with the
    /// review and compared again later, by earlier builds too, so it has only the snapshot's fields.
    pub fn review(&self) -> serde_json::Value {
        serde_json::json!({
            "digest": self.digest,
            "root": self.root,
            "entries": self.entries.iter().map(|e| serde_json::json!({
                "kind": e.kind,
                "chain": e.chain,
                "revision": e.revision,
                "approval": e.approval,
                "position_ids": e.position_ids,
                "removed_position_ids": e.removed_position_ids,
                "leaf_digest": e.leaf_digest,
            })).collect::<Vec<_>>(),
            "owner_text": self.owner_text,
            "relay": RELAY,
        })
    }
    /// The plain-word lines, for a file description or a chat relay.
    pub fn plain_lines(&self) -> Vec<String> {
        owner_text_lines(&self.owner_text)
    }
}

/// Heading, lead, then each section's title, rows (with change tags) and note.
pub fn owner_text_lines(text: &OwnerText) -> Vec<String> {
    let mut lines = vec![text.heading.clone(), text.lead.clone()];
    for section in &text.sections {
        lines.push(section.title.clone());
        for row in &section.rows {
            lines.push(match tag(row.status) {
                Some(tag) => format!("{tag}: {}", row.text),
                None => row.text.clone(),
            });
            if let Some(detail) = &row.detail {
                lines.push(detail.clone());
            }
        }
        if let Some(note) = &section.note {
            lines.extend(note.lines().map(str::to_owned));
        }
    }
    lines
}

/// The owner's change tag. Unchanged rows have none.
pub fn tag(status: RowStatus) -> Option<&'static str> {
    match status {
        RowStatus::Added => Some("New"),
        RowStatus::Changed => Some("Changed"),
        RowStatus::Removed => Some("Removed"),
        RowStatus::Kept => None,
    }
}

fn seal_digest(version: u32, root: B256, entries: &[Entry], text: &OwnerText) -> Result<B256> {
    let bytes = serde_jcs::to_vec(&Unsealed {
        version,
        root,
        entries,
        owner_text: text,
    })
    .map_err(|e| invalid(e.to_string()))?;
    Ok(keccak256(bytes))
}

/// keccak over the sorted `(position_id, qualified_name, leaf_hash, commands,
/// state, bitmap)` of `lib`'s actions whose position is in `ids`. The same
/// instruction fields the preservation proof compares, plus the leaf itself.
pub fn leaf_digest(lib: &crate::instructions::InstructionLibrary, ids: &[String]) -> B256 {
    let wanted: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    let mut rows: Vec<(String, String, String, Vec<String>, Vec<String>, String)> = lib
        .iter()
        .filter_map(|a| {
            let pid = a.instruction.position_id.to_string();
            wanted.contains(pid.as_str()).then(|| {
                (
                    pid,
                    a.qualified_name.clone(),
                    format!("{:#x}", a.leaf_hash),
                    a.instruction
                        .commands
                        .iter()
                        .map(|c| format!("{c:#x}"))
                        .collect(),
                    a.instruction.state.iter().map(|s| s.to_string()).collect(),
                    a.instruction.bitmap.to_string(),
                )
            })
        })
        .collect();
    rows.sort();
    let ids: Vec<&str> = wanted.into_iter().collect();
    keccak256(
        serde_jcs::to_vec(&("settings-leaf-digest-v1", ids, rows)).expect("leaf rows serialize"),
    )
}

/// Every position this entry produced is in `lib` with the same leaves, and
/// none of the positions it removes is still there.
pub fn verify_live(entry: &Entry, lib: &crate::instructions::InstructionLibrary) -> Result<()> {
    let live: BTreeSet<String> = lib
        .iter()
        .map(|a| a.instruction.position_id.to_string())
        .collect();
    if entry.position_ids.iter().any(|id| !live.contains(id)) {
        return Err(invalid("A settings position is absent from the live root"));
    }
    if entry
        .removed_position_ids
        .iter()
        .any(|id| live.contains(id))
    {
        return Err(invalid(
            "A removed settings position is still in the live root",
        ));
    }
    if leaf_digest(lib, &entry.position_ids) != entry.leaf_digest {
        return Err(invalid("Settings leaves differ from the live root"));
    }
    Ok(())
}

/// What a kind needs to describe its positions in plain words.
#[derive(Debug, Clone, Default)]
pub struct RowsContext {
    pub chain: String,
    pub chain_id: u64,
    pub operator: Option<Address>,
    pub guardian: Option<Address>,
    /// The bound values for this kind, when an entry exists.
    pub values: Option<serde_json::Value>,
    /// The leverage sentence trading markets carry.
    pub leverage_sentence: Option<String>,
}
impl RowsContext {
    /// The name a person reads for the network, from the one shared source.
    pub fn network(&self) -> String {
        crate::kit_chain::display_name(&self.chain)
    }
}

/// How an approval was recorded in the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    SignedBatch,
    /// A "without Orbit's signer" choice cleared because the Safe executed a registration of
    /// Orbit's key: `safe_tx_hash` is that registration, not a batch carrying the list.
    SignerRegistered,
    ConfirmedInChat,
    AlreadyActive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerRow {
    pub revision: String,
    pub how: How,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_tx_hash: Option<B256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<B256>,
    pub at: i64,
    /// The signed values were adopted for the live root while the draft had
    /// already moved on to newer, still unapproved values.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft_moved_on: bool,
}

fn ledger_path(state: &Path, safe: Address, kind: Kind, chain: &str) -> Result<PathBuf> {
    if chain.is_empty()
        || !chain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("Invalid settings chain"));
    }
    Ok(state
        .join("settings-approvals")
        .join(format!("{safe:x}"))
        .join(format!("{}-{chain}.json", kind.as_str())))
}

/// Record how the current values of a kind were approved. Reads only: no
/// gate consults the ledger.
pub fn write_ledger(
    state: &Path,
    safe: Address,
    kind: Kind,
    chain: &str,
    row: &LedgerRow,
) -> Result<()> {
    let path = ledger_path(state, safe, kind, chain)?;
    std::fs::create_dir_all(path.parent().expect("ledger parent"))?;
    crate::perms::write_private(
        &path,
        &serde_json::to_vec_pretty(row).map_err(|e| invalid(e.to_string()))?,
    )?;
    Ok(())
}

/// Record an adoption, keeping an earlier approval of the same revision:
/// an unchanged-root compose never overwrites the signed batch that
/// approved these values (or its Safe transaction hash).
pub fn record_adoption(
    state: &Path,
    safe: Address,
    kind: Kind,
    chain: &str,
    row: &LedgerRow,
) -> Result<()> {
    // Only an unchanged-root record yields to an earlier approval of the
    // same revision; a signed batch always writes, so a later batch with the
    // same revision refreshes the Safe transaction hash.
    if row.how == How::AlreadyActive
        && let Some(existing) = read_ledger(state, safe, kind, chain)?
        && existing.revision == row.revision
        && !existing.draft_moved_on
        && !row.draft_moved_on
        && matches!(
            existing.how,
            How::SignedBatch | How::SignerRegistered | How::AlreadyActive
        )
    {
        return Ok(());
    }
    write_ledger(state, safe, kind, chain, row)
}

pub fn read_ledger(
    state: &Path,
    safe: Address,
    kind: Kind,
    chain: &str,
) -> Result<Option<LedgerRow>> {
    match std::fs::read(ledger_path(state, safe, kind, chain)?) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| invalid(format!("Invalid settings approval record: {e}"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn root_path(state: &Path, machine: &str, root: B256) -> PathBuf {
    state
        .join("settings-by-root")
        .join(hex::encode(machine))
        .join(format!("{root:x}.json"))
}

/// Store the snapshot a composition produced for `root`. The latest
/// composition of a root is the one a later batch embeds.
pub fn record_for_root(state: &Path, machine: &str, snapshot: &Snapshot) -> Result<()> {
    snapshot.verify_seal()?;
    let path = root_path(state, machine, snapshot.root);
    let bytes = serde_json::to_vec_pretty(snapshot).map_err(|e| invalid(e.to_string()))?;
    if std::fs::read(&path).is_ok_and(|existing| existing == bytes) {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().expect("settings parent"))?;
    crate::perms::write_private(&path, &bytes)?;
    Ok(())
}

/// The snapshot composed for `root`, sealed, for this Safe and chain only.
/// `Ok(None)` when the root carries no settings record (nothing composed it,
/// or it predates settings records).
pub fn load_for_root(
    state: &Path,
    machine: &str,
    root: B256,
    safe: Address,
    chain_id: u64,
) -> Result<Option<Snapshot>> {
    let bytes = match std::fs::read(root_path(state, machine, root)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let snapshot: Snapshot = serde_json::from_slice(&bytes)
        .map_err(|e| invalid(format!("Invalid settings snapshot: {e}")))?;
    check(&snapshot, root, safe, chain_id)?;
    Ok(Some(snapshot))
}

/// Seal, root, Safe and chain of a snapshot.
pub fn check(snapshot: &Snapshot, root: B256, safe: Address, chain_id: u64) -> Result<()> {
    snapshot.verify_seal()?;
    if snapshot.root != root {
        return Err(invalid("Settings snapshot belongs to a different root"));
    }
    if snapshot
        .entries
        .iter()
        .any(|e| e.safe != safe || e.chain_id != chain_id)
    {
        return Err(invalid(
            "Settings snapshot belongs to a different Safe or network",
        ));
    }
    Ok(())
}

/// The outcome of adopting one entry at finalize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptOutcome {
    Adopted,
    #[serde(rename = "already")]
    AlreadyAdopted,
    #[serde(rename = "draft_changed_since")]
    DraftChanged,
    NotInLiveRoot,
    /// The kind could not adopt a proven entry (an invalid record, an
    /// unreadable draft). Nothing is marked approved.
    AdoptFailed,
    LegacyBinding,
}

/// What a kind's adoption did, and whether its ledger row was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adoption {
    pub outcome: AdoptOutcome,
    pub ledger_recorded: bool,
}
impl Adoption {
    pub fn new(outcome: AdoptOutcome, ledger_recorded: bool) -> Self {
        Self {
            outcome,
            ledger_recorded,
        }
    }
}
impl PartialEq<AdoptOutcome> for Adoption {
    fn eq(&self, other: &AdoptOutcome) -> bool {
        self.outcome == *other
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdoptionRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub outcome: AdoptOutcome,
    /// The values were adopted but their approval record could not be
    /// written: status reads may lag. Absent when the record was written.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ledger_write_failed: bool,
}

/// What an adoption records beside the values.
#[derive(Debug, Clone, Copy)]
pub struct AdoptContext {
    pub how: How,
    pub safe_tx_hash: Option<B256>,
    pub root: B256,
    pub at: i64,
}

/// What a kind's draft says right now, for the approval read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftFacts {
    NotSaved,
    Skipped,
    Saved { revision: String },
}

/// One settings kind's store. Every generic step dispatches through this.
pub trait Store: Sync {
    fn kind(&self) -> Kind;
    /// This kind's settings positions in a composed document.
    fn owns(&self, position: &CaliberPosition) -> bool;
    /// Describe this kind's positions, `before` (the live root's) to `after`
    /// (the composed root's), in the owner's words.
    fn rows(
        &self,
        before: &[CaliberPosition],
        after: &[CaliberPosition],
        ctx: &RowsContext,
    ) -> Section;
    /// Adopt `entry` into the current draft, under [`DRAFT_LOCK`]. Idempotent.
    fn adopt(&self, state: &Path, entry: &Entry, ctx: &AdoptContext) -> Result<Adoption>;
    /// The current draft, for the approval read.
    fn draft_facts(&self, state: &Path, chain: &str, safe: Address) -> Result<DraftFacts>;
}

/// The store for each kind.
pub fn store_for(kind: Kind) -> Option<&'static dyn Store> {
    match kind {
        Kind::GasTopUp => Some(&crate::gas_top_up::STORE),
        Kind::TokenTransfers => Some(&crate::erc20_allowlist::STORE),
        Kind::PerpMarkets => Some(&crate::perp_markets::STORE),
        Kind::ActivationSteps | Kind::ModuleCooldowns => None,
    }
}

fn store(kind: Kind) -> Result<&'static dyn Store> {
    store_for(kind).ok_or_else(|| invalid("This settings kind is unavailable"))
}

/// One kind a composition bound: its draft revision, how it was approved
/// before (if at all), and the canonical values adoption writes.
#[derive(Debug, Clone)]
pub struct Bound {
    pub kind: Kind,
    pub chain: String,
    pub revision: String,
    pub approval: Approval,
    pub values: serde_json::Value,
}

impl Bound {
    pub fn gas(values: &crate::gas_top_up::ConfirmedGasTopUp, approval: Approval) -> Self {
        Self {
            kind: Kind::GasTopUp,
            chain: values.chain.clone(),
            revision: values.revision.clone(),
            approval,
            values: serde_json::to_value(values).unwrap_or_default(),
        }
    }
    pub fn token_transfers(
        values: &crate::erc20_allowlist::ConfirmedErc20Allowlist,
        approval: Approval,
    ) -> Self {
        Self {
            kind: Kind::TokenTransfers,
            chain: values.chain.clone(),
            revision: values.revision.clone(),
            approval,
            values: serde_json::to_value(values).unwrap_or_default(),
        }
    }
    pub fn perp_markets(draft: &crate::perp_markets::Draft) -> Self {
        Self {
            kind: Kind::PerpMarkets,
            chain: crate::perp_markets::CHAIN.into(),
            revision: draft.revision.clone(),
            approval: if crate::perp_markets::require_confirmed(draft).is_ok() {
                Approval::ConfirmedEarlier
            } else {
                Approval::WithThisBatch
            },
            values: crate::perp_markets::bound_values(draft),
        }
    }
}

/// Everything a composition knows that the snapshot is built from.
pub struct Composition<'a> {
    pub root: B256,
    pub chain_id: u64,
    pub safe: Address,
    pub existing: &'a [CaliberPosition],
    pub composed: &'a [CaliberPosition],
    pub library: &'a crate::instructions::InstructionLibrary,
    pub bound: Vec<Bound>,
    /// Kinds the selection carries but whose draft is skipped.
    pub skipped: Vec<Kind>,
    /// The market list is skipped by the agent (not by the owner's Cancel changes).
    pub agent_skipped_markets: bool,
    pub ctx: RowsContext,
    /// The "Also approved with this transaction" rows (package steps the root carries or drops).
    /// Empty: no such section.
    pub also: Vec<Row>,
}

/// Build and seal the snapshot for a composition. The owner text comes from
/// the composed positions, so what is shown is what is signed. `None`
/// when the composition binds and skips no settings kind.
pub fn build_snapshot(c: Composition<'_>) -> Result<Option<Snapshot>> {
    if c.bound.is_empty() && c.skipped.is_empty() && c.also.is_empty() {
        return Ok(None);
    }
    let mut entries = Vec::new();
    let mut sections = Vec::new();
    for kind in Kind::ALL {
        if let Some(bound) = c.bound.iter().find(|b| b.kind == kind) {
            let s = store(kind)?;
            let before: Vec<CaliberPosition> =
                c.existing.iter().filter(|p| s.owns(p)).cloned().collect();
            let after: Vec<CaliberPosition> =
                c.composed.iter().filter(|p| s.owns(p)).cloned().collect();
            let position_ids: Vec<String> = after
                .iter()
                .map(|p| p.position_id.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let removed_position_ids: Vec<String> = before
                .iter()
                .filter(|p| !position_ids.contains(&p.position_id))
                .map(|p| p.position_id.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mut ctx = c.ctx.clone();
            ctx.values = Some(bound.values.clone());
            sections.push(s.rows(&before, &after, &ctx));
            entries.push(Entry {
                kind,
                chain: bound.chain.clone(),
                chain_id: c.chain_id,
                safe: c.safe,
                revision: bound.revision.clone(),
                approval: bound.approval,
                values: bound.values.clone(),
                leaf_digest: leaf_digest(c.library, &position_ids),
                position_ids,
                removed_position_ids,
            });
        } else if c.skipped.contains(&kind) {
            // A skipped kind adds nothing, but the batch may still remove its
            // live positions (keep_existing:false, remove_position_ids). The
            // words say what the batch does: unchanged only when it is.
            let s = store(kind)?;
            let owned = |ps: &[CaliberPosition]| -> Vec<CaliberPosition> {
                let mut v: Vec<_> = ps.iter().filter(|p| s.owns(p)).cloned().collect();
                v.sort_by(|a, b| a.position_id.cmp(&b.position_id));
                v
            };
            let (before, after) = (owned(c.existing), owned(c.composed));
            let same = serde_json::to_value(&before).ok() == serde_json::to_value(&after).ok();
            let mut section = if same {
                Section {
                    kind,
                    title: kind.title(&c.ctx.network()),
                    rows: Vec::new(),
                    note: Some(NOT_CHANGED.into()),
                }
            } else {
                s.rows(&before, &after, &c.ctx)
            };
            // The agent skipped the market list and no market trades after this batch.
            if kind == Kind::PerpMarkets && c.agent_skipped_markets && after.is_empty() {
                section.note = Some(crate::perp_markets::SKIPPED_BY_AGENT.into());
            }
            sections.push(section);
        }
    }
    if !c.also.is_empty() {
        sections.push(Section {
            kind: Kind::ActivationSteps,
            title: ALSO_APPROVED.into(),
            rows: c.also.clone(),
            note: None,
        });
    }
    Snapshot::seal(
        c.root,
        entries,
        OwnerText {
            heading: HEADING.into(),
            lead: LEAD.into(),
            sections,
        },
    )
    .map(Some)
}

/// `snapshot` with `section` in place of any section of the same kind,
/// sealed again for `root`. A batch whose composition carried no settings
/// gets a snapshot holding only this section.
pub fn with_section(snapshot: Option<Snapshot>, root: B256, section: Section) -> Result<Snapshot> {
    let (entries, mut text) = match snapshot {
        Some(s) => {
            s.verify_seal()?;
            if s.root != root {
                return Err(invalid("Settings snapshot belongs to a different root"));
            }
            (s.entries, s.owner_text)
        }
        None => (
            Vec::new(),
            OwnerText {
                heading: HEADING.into(),
                lead: LEAD.into(),
                sections: Vec::new(),
            },
        ),
    };
    text.sections.retain(|s| s.kind != section.kind);
    text.sections.push(section);
    Snapshot::seal(root, entries, text)
}

/// Adopt every entry of a finalized batch whose root is live (`lib` is the
/// library already verified to equal it). Never blocks activation: every
/// failure is an outcome, never an error.
pub fn adopt_all(
    state: &Path,
    snapshot: Option<&Snapshot>,
    lib: &crate::instructions::InstructionLibrary,
    safe: Address,
    chain_id: u64,
    ctx: &AdoptContext,
) -> Vec<AdoptionRow> {
    let Some(snapshot) = snapshot else {
        return vec![AdoptionRow {
            kind: None,
            revision: None,
            outcome: AdoptOutcome::LegacyBinding,
            ledger_write_failed: false,
        }];
    };
    // Seal, root, and every entry's Safe and network against the binding.
    let sealed = check(snapshot, lib.root(), safe, chain_id).is_ok();
    snapshot
        .entries
        .iter()
        .map(|entry| {
            if sealed {
                adopt_entry(state, entry, lib, ctx)
            } else {
                AdoptionRow {
                    kind: Some(entry.kind),
                    revision: Some(entry.revision.clone()),
                    outcome: AdoptOutcome::NotInLiveRoot,
                    ledger_write_failed: false,
                }
            }
        })
        .collect()
}

/// Adopt one entry whose leaves `lib` must prove. A kind that cannot
/// adopt reports `adopt_failed`; nothing is marked approved.
pub fn adopt_entry(
    state: &Path,
    entry: &Entry,
    lib: &crate::instructions::InstructionLibrary,
    ctx: &AdoptContext,
) -> AdoptionRow {
    let (outcome, ledger_write_failed) = if verify_live(entry, lib).is_err() {
        (AdoptOutcome::NotInLiveRoot, false)
    } else {
        match store(entry.kind).and_then(|s| s.adopt(state, entry, ctx)) {
            Ok(done) => {
                if !done.ledger_recorded {
                    tracing::warn!(
                        kind = entry.kind.as_str(),
                        "settings adopted; approval record not written"
                    );
                }
                (done.outcome, !done.ledger_recorded)
            }
            Err(e) => {
                tracing::warn!(kind = entry.kind.as_str(), error = %e, "settings adoption failed");
                (AdoptOutcome::AdoptFailed, false)
            }
        }
    };
    AdoptionRow {
        kind: Some(entry.kind),
        revision: Some(entry.revision.clone()),
        outcome,
        ledger_write_failed,
    }
}

/// The owner sentence after finalize, or `None` when nothing was carried.
pub fn owner_settings_summary(rows: &[AdoptionRow]) -> Option<&'static str> {
    let carried: Vec<_> = rows
        .iter()
        .filter(|r| r.outcome != AdoptOutcome::LegacyBinding)
        .collect();
    if carried.is_empty() {
        return None;
    }
    if carried.iter().any(|r| {
        matches!(
            r.outcome,
            AdoptOutcome::NotInLiveRoot | AdoptOutcome::AdoptFailed
        )
    }) {
        Some(NOT_MATCHED)
    } else if carried
        .iter()
        .any(|r| r.outcome == AdoptOutcome::DraftChanged)
    {
        Some(CHANGED_SINCE)
    } else {
        Some(ALL_ACTIVE)
    }
}

/// Is any entry's revision different from the current draft's? The stale
/// snapshot refusal at batch generation.
pub fn stale_entries(state: &Path, snapshot: &Snapshot) -> Result<Vec<Kind>> {
    let mut stale = Vec::new();
    for entry in &snapshot.entries {
        let current = store(entry.kind)?.draft_facts(state, &entry.chain, entry.safe)?;
        if !matches!(&current, DraftFacts::Saved { revision, .. } if *revision == entry.revision) {
            stale.push(entry.kind);
        }
    }
    Ok(stale)
}

/// Would a finalize of this binding still adopt something? An entry whose
/// draft still has its revision and whose approval the ledger has not
/// recorded. Read-only; unreadable state counts as pending.
pub fn adoption_pending(state: &Path, snapshot: &Snapshot) -> bool {
    snapshot.entries.iter().any(|e| {
        let same = matches!(
            store(e.kind).and_then(|s| s.draft_facts(state, &e.chain, e.safe)),
            Ok(DraftFacts::Saved { ref revision, .. }) if *revision == e.revision
        );
        let recorded = matches!(
            read_ledger(state, e.safe, e.kind, &e.chain),
            Ok(Some(ref r)) if r.revision == e.revision
                && !r.draft_moved_on
                && matches!(
                    r.how,
                    How::SignedBatch | How::SignerRegistered | How::AlreadyActive
                )
        );
        same && !recorded
    })
}

/// A batch still waiting for the owner, as the approval read sees it.
#[derive(Debug, Clone, Copy)]
pub struct Waiting<'a> {
    pub snapshot: &'a Snapshot,
    pub safe_tx_hash: Option<B256>,
}

/// The read-only approval state of one kind. Precedence: an approval of the
/// current revision recorded in the ledger, then a waiting batch carrying the
/// kind, then signed values adopted while the draft moved on, then an earlier
/// chat confirmation, then saved. Anything unreadable is `unknown`.
pub fn approval_state(
    state: &Path,
    kind: Kind,
    chain: &str,
    safe: Address,
    waiting: Option<Waiting<'_>>,
) -> serde_json::Value {
    let answer = |name: &str, sentence: Option<&str>, hash: Option<B256>, root: Option<B256>| serde_json::json!({"state": name, "safe_tx_hash": hash, "root": root, "sentence": sentence});
    let Ok(s) = store(kind) else {
        return answer("unknown", None, None, None);
    };
    let (facts, ledger) = match (
        s.draft_facts(state, chain, safe),
        read_ledger(state, safe, kind, chain),
    ) {
        (Ok(f), Ok(l)) => (f, l),
        _ => return answer("unknown", None, None, None),
    };
    let revision = match facts {
        DraftFacts::NotSaved => return answer("not_saved", None, None, None),
        DraftFacts::Skipped => return answer("skipped", None, None, None),
        DraftFacts::Saved { revision } => revision,
    };
    if let Some(row) = ledger
        .as_ref()
        .filter(|r| r.revision == revision && r.how != How::ConfirmedInChat)
    {
        let name = if matches!(row.how, How::SignedBatch | How::SignerRegistered) {
            "approved_with_batch"
        } else {
            "already_active"
        };
        return answer(name, Some(STATUS_APPROVED), row.safe_tx_hash, row.root);
    }
    if let Some(w) = waiting
        && let Some(entry) = w
            .snapshot
            .entries
            .iter()
            .find(|e| e.kind == kind && e.safe == safe)
    {
        let (name, sentence) = if entry.revision == revision {
            ("in_waiting_batch", STATUS_WAITING)
        } else {
            ("changed_after_batch", STATUS_CHANGED)
        };
        return answer(name, Some(sentence), w.safe_tx_hash, Some(w.snapshot.root));
    }
    if let Some(row) = ledger.as_ref().filter(|r| r.draft_moved_on) {
        return answer(
            "changed_after_batch",
            Some(STATUS_CHANGED),
            row.safe_tx_hash,
            row.root,
        );
    }
    answer("saved", Some(STATUS_SAVED), None, None)
}

/// The agent's `next` for a settings read.
pub const READ_NEXT: &str = "Save the values and show them to the user, then compose. The user approves them when they sign the batch.";

/// Native base units as a plain decimal amount (18 decimals), without
/// trailing zeros. Unparseable input is shown as given.
pub fn native_amount(base_units: &str) -> String {
    if base_units.is_empty() || !base_units.bytes().all(|b| b.is_ascii_digit()) {
        return base_units.to_string();
    }
    let digits = base_units.trim_start_matches('0');
    if digits.is_empty() {
        return "0".into();
    }
    let padded = format!("{digits:0>19}");
    let (whole, fraction) = padded.split_at(padded.len() - 18);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

#[cfg(test)]
#[path = "settings_consent_tests.rs"]
mod tests;
