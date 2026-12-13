//! Durable, Safe-bound checkout *intents*, not a second transaction planner.
//! No calls, signatures, allowances or execution authority are created here.
//! Source references must be revalidated and actual package versions/calls
//! frozen by the shared planner before simulation and owner approval.
use crate::{onboard::subscription_consent as consent, pipeline::PipelineCtx};
use alloy::primitives::{Address, keccak256};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;
const VERSION: u32 = 1;
const MAX_ITEMS: usize = 128;
const MAX_BYTES: u64 = 262_144;
const MAX_REVISIONS: usize = 4096;
/// The longest package or position list one item carries.
const MAX_LIST: usize = 1024;
/// One package named both to add or update and to remove.
pub const PACKAGE_IN_BOTH_LISTS: &str =
    "A package can't be both added and removed in the same change. Choose one.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // This doc ships in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub module: Address,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Intent {
    ModuleControl {
        review_id: String,
    },
    PermissionRoot {
        gas_top_up_revision: Option<String>,
        erc20_allowlist_revision: Option<String>,
        package_ids: Vec<String>,
        /// #262: the exact displayed perp-market draft revision this change
        /// binds, when it changes the market list. Absent on drafts saved
        /// before 0.1.4 (and then left out of the digest).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        perp_market_revision: Option<String>,
        /// #262: the owner's module wait choice this change carries, when
        /// the update needs one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        module_cooldown_seconds: Option<u64>,
        /// B10: installed packages to take out of this Safe's permissions.
        /// Their positions (those no remaining package also governs) leave
        /// the root; the package is removed from this Orbit once the change
        /// is finished. Absent on older drafts (and then left out of the
        /// digest, the #262 pattern).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remove_package_ids: Option<Vec<String>>,
        /// B10: `package_ids` are package UPDATES (the newer version is
        /// already installed). Composed first without accepting changed
        /// positions; see `confirm_changed_positions`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        update: Option<bool>,
        /// B10 (owner decision D3): removing a position that still holds any
        /// non-zero value is refused (`positions_hold_value`) unless this
        /// lists it: the `position_id`s of the refusal's `data.positions`
        /// the owner confirmed ("I'll handle these positions myself"). A
        /// position holding value that isn't listed is refused again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_positions_with_value: Option<Vec<String>>,
        /// B10 (F6): an update that changes an existing position is refused
        /// (`positions_changed`) unless this lists it: the `position_id`s of
        /// the refusal's `data.changed` the owner confirmed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_changed_positions: Option<Vec<String>>,
    },
    Subscription {
        tier: String,
        payment: consent::Reference,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    pub intent: Intent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub schema_version: u32,
    pub scope: Scope,
    pub revision: u64,
    pub items: Vec<Item>,
    pub digest: String,
}

fn hash<T: Serialize>(value: &T) -> Result<String> {
    Ok(format!(
        "{:x}",
        keccak256(serde_jcs::to_vec(value).map_err(|_| "Invalid checkout data")?)
    ))
}
fn seal(draft: &mut Draft) -> Result<()> {
    draft.digest.clear();
    draft.digest = hash(draft)?;
    Ok(())
}
fn canonical(mut intent: Intent) -> Result<Intent> {
    match &mut intent {
        Intent::ModuleControl { review_id } => {
            if review_id.len() != 64 || !review_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Invalid module review ID".into());
            }
        }
        Intent::PermissionRoot {
            gas_top_up_revision,
            erc20_allowlist_revision,
            package_ids,
            perp_market_revision,
            module_cooldown_seconds,
            remove_package_ids,
            update,
            confirm_positions_with_value,
            confirm_changed_positions,
        } => {
            // One spelling per meaning, so equal changes share a digest: an empty list or a
            // `false` flag is the same as absent.
            if *update == Some(false) {
                *update = None;
            }
            for list in [
                &mut *remove_package_ids,
                &mut *confirm_positions_with_value,
                &mut *confirm_changed_positions,
            ] {
                if let Some(ids) = list.as_mut() {
                    if ids.len() > MAX_LIST
                        || ids.iter().any(|id| {
                            id.is_empty() || id.len() > 256 || id.chars().any(char::is_control)
                        })
                    {
                        return Err("Invalid package selection".into());
                    }
                    ids.sort();
                    ids.dedup();
                }
                if list.as_ref().is_some_and(Vec::is_empty) {
                    *list = None;
                }
            }
            if gas_top_up_revision.is_none()
                && erc20_allowlist_revision.is_none()
                && package_ids.is_empty()
                && perp_market_revision.is_none()
                && module_cooldown_seconds.is_none()
                && remove_package_ids.is_none()
            {
                return Err("Choose at least one permission or package change".into());
            }
            if update.is_some() && package_ids.is_empty() {
                return Err("Choose the package to update".into());
            }
            // Accepting changed positions is only for a package update; a plain add keeps the
            // outright refusal.
            if confirm_changed_positions.is_some() && update.is_none() {
                return Err("Confirming changed positions is only for a package update".into());
            }
            if let Some(removed) = remove_package_ids
                && package_ids.iter().any(|id| removed.contains(id))
            {
                return Err(PACKAGE_IN_BOTH_LISTS.into());
            }
            for revision in [
                gas_top_up_revision,
                erc20_allowlist_revision,
                perp_market_revision,
            ]
            .into_iter()
            .flatten()
            {
                if revision.is_empty() || revision.len() > 256 {
                    return Err("Invalid permission revision".into());
                }
            }
            if package_ids.len() > MAX_ITEMS
                || package_ids
                    .iter()
                    .any(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control))
            {
                return Err("Invalid package selection".into());
            }
            package_ids.sort();
            package_ids.dedup();
        }
        Intent::Subscription { tier, payment } => {
            if !matches!(tier.as_str(), "basic" | "pro")
                || payment.quote_digest.len() != 64
                || !payment.quote_digest.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Invalid subscription reference".into());
            }
            payment.payer.validate()?;
        }
    }
    Ok(intent)
}

fn configured(ctx: &PipelineCtx, scope: &Scope) -> Result<String> {
    if scope.safe.is_empty()
        || scope.safe.len() > 128
        || scope.expected_safe.is_zero()
        || scope.module.is_zero()
    {
        return Err("Select an exact configured Safe".into());
    }
    let cfg = ctx
        .settings
        .machines
        .get(&scope.safe)
        .ok_or("Select a configured Safe")?;
    if cfg.safe != scope.expected_safe
        || cfg.module != scope.module
        || crate::chain::chain_id_for(&cfg.chain) != Some(scope.expected_chain_id)
    {
        return Err("Safe configuration changed; reopen checkout".into());
    }
    Ok(cfg.chain.clone())
}

struct Meaning {
    digest: String,
    keys: BTreeSet<String>,
}
fn resolve(ctx: &PipelineCtx, scope: &Scope, intent: &Intent) -> Result<Meaning> {
    let chain = configured(ctx, scope)?;
    let mut keys = BTreeSet::new();
    let digest = match intent {
        Intent::ModuleControl { review_id } => {
            use super::module_settings::Edit;
            let review = super::module_settings::load_for_checkout(ctx, &scope.safe, review_id)?;
            match &review.edit {
                Edit::SetControl { field, .. } => {
                    keys.insert(format!("control:{}", hash(field)?));
                }
                Edit::SetBridgeLoss { id, .. } => {
                    keys.insert(format!("bridge_loss:{id}"));
                }
                Edit::SetBridgeRecipient {
                    destination_chain_id,
                    recipient,
                    ..
                } => {
                    keys.insert(format!(
                        "bridge_recipient:{destination_chain_id}:{recipient:x}"
                    ));
                }
                Edit::SetFeed { token, .. } | Edit::RemoveFeed { token } => {
                    keys.insert(format!("feed:{token:x}"));
                }
                Edit::SetSwapper { id, .. } | Edit::RemoveSwapper { id } => {
                    keys.insert(format!("swapper:{id}"));
                }
                Edit::SetGuardian { guardian, .. } => {
                    keys.insert(format!("guardian:{guardian:x}"));
                }
            }
            for feed in review
                .before
                .state
                .feed_thresholds_seconds
                .keys()
                .chain(review.after.feed_thresholds_seconds.keys())
            {
                if review.before.state.feed_thresholds_seconds.get(feed)
                    != review.after.feed_thresholds_seconds.get(feed)
                {
                    keys.insert(format!("feed_threshold:{feed:x}"));
                }
            }
            hash(&(&review.edit, &review.before.state, &review.after))?
        }
        Intent::PermissionRoot {
            gas_top_up_revision,
            erc20_allowlist_revision,
            package_ids,
            perp_market_revision,
            module_cooldown_seconds,
            remove_package_ids,
            // Checked against live state by the checkout tools at
            // update_checkout_draft and prepare_checkout; part of the digest.
            update: _,
            confirm_positions_with_value: _,
            confirm_changed_positions: _,
        } => {
            let state = ctx.settings.state_dir();
            if let Some(revision) = gas_top_up_revision
                && (!crate::gas_top_up::scoped_exists(&state, &chain, scope.expected_safe)
                    .map_err(|_| "Gas Top Up draft unavailable")?
                    || crate::gas_top_up::load_scoped(&state, &chain, Some(scope.expected_safe))
                        .map_err(|_| "Gas Top Up draft invalid")?
                        .revision
                        != *revision)
            {
                return Err("Gas top-up settings changed or are not saved. Save them again; you approve them when you sign this change.".into());
            }
            if let Some(revision) = erc20_allowlist_revision
                && (!crate::erc20_allowlist::scoped_exists(&state, &chain, scope.expected_safe)
                    .map_err(|_| "Token transfer draft unavailable")?
                    || crate::erc20_allowlist::load_scoped(
                        &state,
                        &chain,
                        Some(scope.expected_safe),
                    )
                    .map_err(|_| "Token transfer draft invalid")?
                    .revision
                        != *revision)
            {
                return Err("Token transfer settings changed or are not saved. Save them again; you approve them when you sign this change.".into());
            }
            // The market list's revision, checked against the saved draft the same way.
            if let Some(revision) = perp_market_revision
                && crate::perp_markets::load(&state, scope.expected_safe)
                    .map_err(|_| "Market list draft invalid")?
                    .is_none_or(|d| d.skipped || d.revision != *revision)
            {
                return Err("The market list changed or isn't saved. Save it again; you approve it when you sign this change.".into());
            }
            // One final root can contain independently staged permissions and
            // packages. Only overlapping permission revisions conflict;
            // package dependencies are unioned by the composition planner.
            if gas_top_up_revision.is_some() {
                keys.insert("gas_top_up".into());
            }
            if erc20_allowlist_revision.is_some() {
                keys.insert("erc20_allowlist".into());
            }
            // One market list and one wait choice per root.
            if perp_market_revision.is_some() {
                keys.insert("perp_markets".into());
            }
            if module_cooldown_seconds.is_some() {
                keys.insert("module_cooldown".into());
            }
            if gas_top_up_revision.is_none()
                && erc20_allowlist_revision.is_none()
                && perp_market_revision.is_none()
                && module_cooldown_seconds.is_none()
            {
                keys.extend(package_ids.iter().map(|id| format!("package:{id}")));
            }
            // A package being removed conflicts with any other item that adds, updates or
            // removes it.
            keys.extend(
                remove_package_ids
                    .iter()
                    .flatten()
                    .map(|id| format!("package:{id}")),
            );
            hash(intent)?
        }
        Intent::Subscription { tier, payment } => {
            let payer = &payment.payer;
            if payer.safe != scope.safe
                || payer.safe_address != scope.expected_safe
                || payer.chain_id != scope.expected_chain_id
                || payer.chain != chain
                || payer.module_address != scope.module
            {
                return Err("Subscription payer does not match checkout Safe".into());
            }
            consent::authorize(
                &ctx.settings.state_dir(),
                payment,
                tier,
                chrono::Utc::now().timestamp(),
            )?;
            keys.insert("subscription".into());
            hash(intent)?
        }
    };
    Ok(Meaning { digest, keys })
}

/// Read-only recovery, including stale intents so the user can remove them.
/// This does NOT certify that referenced reviews remain eligible for execution.
pub fn load(ctx: &PipelineCtx, scope: &Scope) -> Result<Draft> {
    configured(ctx, scope)?;
    read_in(
        &ctx.settings.state_dir(),
        &directory(&ctx.settings.state_dir(), scope)?,
        scope,
    )
}

/// Revalidate immutable sources before the planner starts composing. The
/// planner must additionally compare live chain state and freeze actual calls.
pub fn validate(ctx: &PipelineCtx, draft: &Draft) -> Result<()> {
    configured(ctx, &draft.scope)?;
    integrity(draft)?;
    let current = load(ctx, &draft.scope)?;
    if current != *draft {
        return Err("Checkout changed; reload before composing".into());
    }
    let mut seen = BTreeSet::new();
    for item in &draft.items {
        let meaning = resolve(ctx, &draft.scope, &item.intent)?;
        if meaning.keys.iter().any(|key| !seen.insert(key.clone())) {
            return Err("Conflicting checkout intents".into());
        }
    }
    Ok(())
}

pub fn add(
    ctx: &PipelineCtx,
    scope: &Scope,
    expected_revision: u64,
    intent: Intent,
) -> Result<Draft> {
    mutate(ctx, scope, expected_revision, None, Some(intent))
}
pub fn remove(
    ctx: &PipelineCtx,
    scope: &Scope,
    expected_revision: u64,
    item_id: &str,
) -> Result<Draft> {
    mutate(ctx, scope, expected_revision, Some(item_id), None)
}
/// Explicitly replace one exact item. A conflict with any remaining item is
/// refused; source failures leave the previous revision completely untouched.
pub fn replace(
    ctx: &PipelineCtx,
    scope: &Scope,
    expected_revision: u64,
    item_id: &str,
    intent: Intent,
) -> Result<Draft> {
    mutate(ctx, scope, expected_revision, Some(item_id), Some(intent))
}
fn mutate(
    ctx: &PipelineCtx,
    scope: &Scope,
    expected_revision: u64,
    remove: Option<&str>,
    add: Option<Intent>,
) -> Result<Draft> {
    configured(ctx, scope)?;
    let dir = directory(&ctx.settings.state_dir(), scope)?;
    update_in(
        &ctx.settings.state_dir(),
        &dir,
        scope,
        expected_revision,
        remove,
        add,
        |intent| resolve(ctx, scope, intent),
    )
}

fn directory(state: &Path, scope: &Scope) -> Result<PathBuf> {
    Ok(state.join("owner-checkout-drafts").join(hash(scope)?))
}
/// The state root is resolved once; a symlink in any component below it, the directory itself
/// included, is refused. `state` is the root.
pub(super) fn checked_dir(state: &Path, path: &Path, create: bool) -> Result<bool> {
    use crate::perms::DirFault;
    crate::perms::checked_dir_below(state, path, create).map_err(|f| {
        match f {
            DirFault::Unsafe => "Checkout directory is not a regular directory",
            DirFault::CreateFailed => "Checkout directory could not be created",
            DirFault::DurabilityUncertain => "Checkout directory durability uncertain",
            DirFault::Unavailable => "Checkout directory unavailable",
        }
        .into()
    })
}
fn integrity(draft: &Draft) -> Result<()> {
    let mut verified = draft.clone();
    seal(&mut verified)?;
    if draft.schema_version != VERSION
        || verified.digest != draft.digest
        || draft.items.len() > MAX_ITEMS
    {
        return Err("Checkout snapshot is invalid".into());
    }
    let mut ids = BTreeSet::new();
    for item in &draft.items {
        if canonical(item.intent.clone())? != item.intent
            || hash(&item.intent)? != item.id
            || !ids.insert(&item.id)
        {
            return Err("Checkout item is invalid".into());
        }
    }
    Ok(())
}
fn read_in(state: &Path, dir: &Path, scope: &Scope) -> Result<Draft> {
    let mut empty = Draft {
        schema_version: VERSION,
        scope: scope.clone(),
        revision: 0,
        items: vec![],
        digest: String::new(),
    };
    seal(&mut empty)?;
    if !checked_dir(state, dir, false)? {
        return Ok(empty);
    }
    let mut revisions = BTreeSet::new();
    for (count, entry) in fs::read_dir(dir)
        .map_err(|_| "Checkout unavailable")?
        .enumerate()
    {
        if count > MAX_REVISIONS * 2 {
            return Err("Checkout history needs maintenance".into());
        }
        let entry = entry.map_err(|_| "Checkout unavailable")?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("Invalid checkout filename")?;
        if name == "lock" || name.starts_with(".tmp") {
            continue;
        }
        let revision = name
            .strip_suffix(".json")
            .filter(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or("Invalid checkout revision filename")?;
        if revision == 0 || !revisions.insert(revision) || revisions.len() > MAX_REVISIONS {
            return Err("Checkout history needs maintenance".into());
        }
    }
    let Some(revision) = revisions.last().copied() else {
        return Ok(empty);
    };
    if revisions.len() as u64 != revision {
        return Err("Checkout revision history is incomplete".into());
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts
        .open(dir.join(format!("{revision:020}.json")))
        .map_err(|_| "Checkout snapshot unavailable")?;
    let md = file
        .metadata()
        .map_err(|_| "Checkout snapshot unavailable")?;
    if !md.is_file() || md.len() > MAX_BYTES {
        return Err("Checkout snapshot invalid".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Checkout snapshot unavailable")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Checkout snapshot invalid".into());
    }
    let draft: Draft = serde_json::from_slice(&bytes).map_err(|_| "Checkout snapshot invalid")?;
    integrity(&draft)?;
    if draft.scope != *scope || draft.revision != revision {
        return Err("Checkout scope or revision mismatch".into());
    }
    Ok(draft)
}

fn update_in(
    state: &Path,
    dir: &Path,
    scope: &Scope,
    expected: u64,
    remove: Option<&str>,
    add: Option<Intent>,
    resolve: impl Fn(&Intent) -> Result<Meaning>,
) -> Result<Draft> {
    checked_dir(state, dir, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|_| "Checkout directory permissions unavailable")?;
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let lock = opts
        .open(dir.join("lock"))
        .map_err(|_| "Checkout lock unavailable")?;
    if !lock
        .metadata()
        .map_err(|_| "Checkout lock unavailable")?
        .is_file()
    {
        return Err("Invalid checkout lock".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        lock.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| "Checkout lock permissions unavailable")?;
    }
    // Explicit unlock on drop (file_lock): a concurrently spawned child's
    // inherited descriptor never keeps the edit lock held.
    let lock = match crate::file_lock::ExclusiveFileLock::try_lock(lock) {
        Ok(Some(lock)) => lock,
        _ => return Err("Checkout is being edited; reload and retry".into()),
    };
    let original = read_in(state, dir, scope)?;
    if original.revision != expected {
        return Err("Checkout revision changed; reload before editing".into());
    }
    let mut draft = original.clone();
    if let Some(id) = remove {
        let position = draft
            .items
            .iter()
            .position(|i| i.id == id)
            .ok_or("Checkout item no longer exists")?;
        draft.items.remove(position);
    }
    if let Some(intent) = add {
        let intent = canonical(intent)?;
        let incoming = resolve(&intent)?;
        let mut duplicate = false;
        for item in &draft.items {
            let existing = resolve(&item.intent)?;
            if item.intent == intent || existing.digest == incoming.digest {
                duplicate = true;
            } else if !existing.keys.is_disjoint(&incoming.keys) {
                return Err(
                    "Conflicting checkout change; explicitly replace the existing item".into(),
                );
            }
        }
        if !duplicate {
            draft.items.push(Item {
                id: hash(&intent)?,
                intent,
            });
        }
    }
    if draft == original {
        return Ok(original);
    }
    if draft.items.len() > MAX_ITEMS || draft.revision >= MAX_REVISIONS as u64 {
        return Err("Checkout history or item limit reached".into());
    }
    draft.revision += 1;
    seal(&mut draft)?;
    let bytes = serde_json::to_vec(&draft).map_err(|_| "Checkout serialization failed")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Checkout snapshot too large".into());
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".tmp")
        .tempfile_in(dir)
        .map_err(|_| "Checkout could not be saved")?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Checkout could not be saved")?;
    temp.persist_noclobber(dir.join(format!("{:020}.json", draft.revision)))
        .map_err(|_| "Checkout revision already exists; reload")?;
    fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Checkout durability uncertain; reload before retrying")?;
    drop(lock);
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Scope {
        Scope {
            safe: "demo".into(),
            expected_safe: Address::with_last_byte(1),
            expected_chain_id: 8453,
            module: Address::with_last_byte(2),
        }
    }
    fn root(packages: &[&str]) -> Intent {
        Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            package_ids: packages.iter().map(|s| s.to_string()).collect(),
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        }
    }
    fn meaning(intent: &Intent) -> Result<Meaning> {
        Ok(Meaning {
            digest: hash(intent)?,
            keys: BTreeSet::from(["root".into()]),
        })
    }
    /// A draft saved without a market revision or wait choice still loads, keeps its digest, and
    /// a cooldown-only change is a valid change of its own.
    #[test]
    fn an_old_permission_draft_still_loads_and_a_cooldown_only_change_is_valid() {
        let old = serde_json::json!({"kind":"permission_root","gas_top_up_revision":null,
            "erc20_allowlist_revision":null,"package_ids":["dialectic/hyperliquid-perps"]});
        let intent: Intent = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(intent, root(&["dialectic/hyperliquid-perps"]));
        // Absent fields stay absent, so an old draft's digest is unchanged.
        assert_eq!(serde_json::to_value(&intent).unwrap(), old);
        assert_eq!(hash(&intent).unwrap(), hash(&old).unwrap());
        let cooldown_only = Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            package_ids: vec![],
            perp_market_revision: Some("rev".into()),
            module_cooldown_seconds: Some(86_400),
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        let v = serde_json::to_value(&cooldown_only).unwrap();
        assert_eq!(v["module_cooldown_seconds"], 86_400);
        assert_eq!(v["perp_market_revision"], "rev");
        assert_eq!(serde_json::from_value::<Intent>(v).unwrap(), cooldown_only);
        assert!(canonical(cooldown_only).is_ok());
        assert!(canonical(root(&[])).is_err());
    }
    fn change(
        add: &[&str],
        remove: Option<&[&str]>,
        update: Option<bool>,
        confirm_value: Option<&[&str]>,
        confirm_changed: Option<&[&str]>,
    ) -> Intent {
        let list = |l: Option<&[&str]>| l.map(|l| l.iter().map(|s| s.to_string()).collect());
        let Intent::PermissionRoot {
            gas_top_up_revision,
            erc20_allowlist_revision,
            package_ids,
            perp_market_revision,
            module_cooldown_seconds,
            ..
        } = root(add)
        else {
            unreachable!()
        };
        Intent::PermissionRoot {
            gas_top_up_revision,
            erc20_allowlist_revision,
            package_ids,
            perp_market_revision,
            module_cooldown_seconds,
            remove_package_ids: remove.map(|r| r.iter().map(|s| s.to_string()).collect()),
            update,
            confirm_positions_with_value: list(confirm_value),
            confirm_changed_positions: list(confirm_changed),
        }
    }
    /// A removal-only item is a change; the new fields are left out when absent, so older
    /// drafts keep their digest.
    #[test]
    fn b10_a_removal_only_item_is_a_change_and_old_digests_hold() {
        let removal = serde_json::json!({"kind":"permission_root","gas_top_up_revision":null,
            "erc20_allowlist_revision":null,"package_ids":[],"remove_package_ids":["a/x"]});
        let intent: Intent = serde_json::from_value(removal.clone()).unwrap();
        assert_eq!(intent, change(&[], Some(&["a/x"]), None, None, None));
        assert_eq!(canonical(intent.clone()).unwrap(), intent);
        assert_eq!(serde_json::to_value(&intent).unwrap(), removal);
        // Old shape: no new key appears in the serialised (digested) form.
        let old = serde_json::to_value(root(&["a/x"])).unwrap();
        for key in [
            "remove_package_ids",
            "update",
            "confirm_positions_with_value",
            "confirm_changed_positions",
        ] {
            assert!(old.get(key).is_none(), "{key}");
        }
        // One add and one remove in the same item: one batch, one signature.
        assert!(canonical(change(&["a/y"], Some(&["a/x"]), None, None, None)).is_ok());
    }
    /// `false` and `[]` mean absent, so they cannot fork the digest.
    #[test]
    fn b10_false_flags_and_empty_lists_are_absent() {
        assert_eq!(
            canonical(change(
                &["a/x"],
                Some(&[]),
                Some(false),
                Some(&[]),
                Some(&[])
            ))
            .unwrap(),
            root(&["a/x"])
        );
        assert!(canonical(change(&[], Some(&[]), None, None, None)).is_err());
        let set = canonical(change(
            &["a/x"],
            Some(&["b/z", "b/y", "b/z"]),
            Some(true),
            Some(&["9", "1", "9"]),
            Some(&["3"]),
        ))
        .unwrap();
        let Intent::PermissionRoot {
            remove_package_ids,
            update,
            confirm_positions_with_value,
            ..
        } = &set
        else {
            unreachable!()
        };
        assert_eq!(
            remove_package_ids.as_deref(),
            Some(&["b/y".to_string(), "b/z".to_string()][..])
        );
        assert_eq!(
            confirm_positions_with_value.as_deref(),
            Some(&["1".to_string(), "9".to_string()][..])
        );
        assert_eq!(*update, Some(true));
    }
    /// The confirms carry the confirmed position ids; a boolean or any other type is invalid.
    #[test]
    fn b10_a_confirm_is_a_list_of_position_ids_not_a_boolean() {
        let base = serde_json::json!({"kind":"permission_root","gas_top_up_revision":null,
            "erc20_allowlist_revision":null,"package_ids":[],"remove_package_ids":["a/x"]});
        for field in ["confirm_positions_with_value", "confirm_changed_positions"] {
            for bad in [
                serde_json::json!(true),
                serde_json::json!("7"),
                serde_json::json!([7]),
            ] {
                let mut v = base.clone();
                v[field] = bad;
                assert!(serde_json::from_value::<Intent>(v).is_err(), "{field}");
            }
            let mut v = base.clone();
            v[field] = serde_json::json!(["7"]);
            assert!(serde_json::from_value::<Intent>(v).is_ok());
        }
    }
    /// Refusals: a package in both lists, an update naming nothing.
    #[test]
    fn b10_a_package_in_both_lists_or_an_empty_update_is_refused() {
        assert_eq!(
            canonical(change(&["a/x"], Some(&["a/x"]), None, None, None)).unwrap_err(),
            PACKAGE_IN_BOTH_LISTS
        );
        assert!(canonical(change(&[], Some(&["a/x"]), Some(true), None, None)).is_err());
        assert!(canonical(change(&["a/x"], None, Some(true), None, None)).is_ok());
        // Changed positions can be confirmed only on an update.
        assert!(canonical(change(&["a/x"], None, None, None, Some(&["1"]))).is_err());
        assert!(canonical(change(&[], Some(&["b/y"]), None, None, Some(&["1"]))).is_err());
        assert!(canonical(change(&["a/x"], None, Some(true), None, Some(&["1"]))).is_ok());
    }
    /// Test shorthand: the state folder is two levels above the directory,
    /// as `directory()` lays it out.
    fn state_for(dir: &Path) -> &Path {
        dir.ancestors().nth(2).unwrap_or(dir)
    }
    fn read(dir: &Path, scope: &Scope) -> Result<Draft> {
        read_in(state_for(dir), dir, scope)
    }
    fn update(
        dir: &Path,
        scope: &Scope,
        expected: u64,
        remove: Option<&str>,
        add: Option<Intent>,
        resolve: impl Fn(&Intent) -> Result<Meaning>,
    ) -> Result<Draft> {
        update_in(state_for(dir), dir, scope, expected, remove, add, resolve)
    }
    fn temp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("checkout-test-")
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn checkout_lock_is_released_even_while_a_forked_child_holds_the_descriptor() {
        use std::{
            cell::Cell,
            os::{fd::AsRawFd, unix::net::UnixStream},
        };
        let t = temp();
        let dir = t.path().join("draft");
        let (reader, mut writer) = UnixStream::pair().unwrap();
        let child = Cell::new(-1);
        let first = update(&dir, &scope(), 0, None, Some(root(&["a"])), |intent| {
            let pid = unsafe { libc::fork() };
            if pid == 0 {
                // Only async-signal-safe syscalls in the fork child: it holds
                // the inherited lock descriptor until the parent releases it.
                unsafe {
                    libc::close(writer.as_raw_fd());
                    let mut byte = 0u8;
                    libc::read(reader.as_raw_fd(), (&mut byte as *mut u8).cast(), 1);
                    libc::_exit(0);
                }
            }
            assert!(pid > 0);
            child.set(pid);
            meaning(intent)
        })
        .unwrap();
        let second = update(
            &dir,
            &scope(),
            first.revision,
            None,
            Some(root(&["a"])),
            meaning,
        );
        writer.write_all(&[1]).unwrap();
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(child.get(), &mut status, 0) },
            child.get()
        );
        assert_eq!(status, 0);
        assert_eq!(
            second.unwrap(),
            first,
            "a completed edit must release its lock even before child exec"
        );
    }

    #[test]
    fn readonly_cas_dedup_explicit_replace_remove_and_restart() {
        let t = temp();
        let dir = t.path().join("draft");
        let scope = scope();
        assert_eq!(read(&dir, &scope).unwrap().revision, 0);
        assert!(!dir.exists());
        let first = update(&dir, &scope, 0, None, Some(root(&["a", "b", "a"])), meaning).unwrap();
        assert_eq!(first.items[0].intent, root(&["a", "b"]));
        let bytes = fs::read(dir.join("00000000000000000001.json")).unwrap();
        assert_eq!(
            update(&dir, &scope, 1, None, Some(root(&["b", "a"])), meaning).unwrap(),
            first
        );
        assert!(update(&dir, &scope, 0, None, Some(root(&["c"])), meaning).is_err());
        assert!(
            update(&dir, &scope, 1, None, Some(root(&["c"])), meaning)
                .unwrap_err()
                .contains("Conflicting")
        );
        let second = update(
            &dir,
            &scope,
            1,
            Some(&first.items[0].id),
            Some(root(&["c"])),
            meaning,
        )
        .unwrap();
        assert_eq!(second.revision, 2);
        assert_eq!(second.items.len(), 1);
        assert_eq!(
            fs::read(dir.join("00000000000000000001.json")).unwrap(),
            bytes
        );
        assert_eq!(read(&dir, &scope).unwrap(), second);
        // Stale source cannot prevent removal/recovery; resolver must not run.
        let removed = update(&dir, &scope, 2, Some(&second.items[0].id), None, |_| {
            panic!("removal resolved a stale source")
        })
        .unwrap();
        assert!(removed.items.is_empty());
        assert_eq!(removed.revision, 3);
        assert!(update(&dir, &scope, 3, Some(&second.items[0].id), None, meaning).is_err());
    }

    #[test]
    fn failed_source_or_replace_preserves_previous_snapshot() {
        let t = temp();
        let dir = t.path().join("draft");
        let scope = scope();
        let first = update(&dir, &scope, 0, None, Some(root(&["a"])), meaning).unwrap();
        assert!(
            update(
                &dir,
                &scope,
                1,
                Some(&first.items[0].id),
                Some(root(&["b"])),
                |_| Err("expired".into())
            )
            .is_err()
        );
        assert_eq!(read(&dir, &scope).unwrap(), first);
        assert!(!dir.join("00000000000000000002.json").exists());
    }

    #[test]
    fn publication_never_clobbers_an_existing_revision() {
        let t = temp();
        let dir = t.path().join("draft");
        let destination = dir.join("00000000000000000001.json");
        let sentinel = b"another writer's immutable bytes";
        let result = update(&dir, &scope(), 0, None, Some(root(&["a"])), |intent| {
            fs::write(&destination, sentinel).unwrap();
            meaning(intent)
        });
        assert!(result.unwrap_err().contains("already exists"));
        assert_eq!(fs::read(destination).unwrap(), sentinel);
    }

    #[test]
    fn malformed_or_oversized_items_cannot_be_saved() {
        let t = temp();
        let dir = t.path().join("draft");
        let bad = Intent::ModuleControl {
            review_id: "../outside".into(),
        };
        assert!(
            update(&dir, &scope(), 0, None, Some(bad), |_| panic!(
                "invalid input resolved"
            ))
            .is_err()
        );
        let many = Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            package_ids: vec!["x".into(); MAX_ITEMS + 1],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        assert!(update(&dir, &scope(), 0, None, Some(many), meaning).is_err());
        assert_eq!(read(&dir, &scope()).unwrap().revision, 0);
    }

    #[test]
    fn simultaneous_cas_has_one_winner() {
        let t = temp();
        let dir = t.path().join("draft");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|n| {
                let dir = dir.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    update(
                        &dir,
                        &scope(),
                        0,
                        None,
                        Some(root(&[&n.to_string()])),
                        meaning,
                    )
                })
            })
            .collect();
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap().is_ok() as usize)
                .sum::<usize>(),
            1
        );
        assert_eq!(read(&dir, &scope()).unwrap().revision, 1);
    }

    #[test]
    fn scope_corruption_missing_history_and_symlinks_fail_closed() {
        let t = temp();
        let dir = t.path().join("draft");
        let scope = scope();
        update(&dir, &scope, 0, None, Some(root(&["a"])), meaning).unwrap();
        let mut other = scope.clone();
        other.expected_safe = Address::repeat_byte(9);
        assert!(read(&dir, &other).is_err());
        let path = dir.join("00000000000000000001.json");
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"{}").unwrap();
        assert!(read(&dir, &scope).is_err());
        fs::write(&path, &original).unwrap();
        fs::rename(&path, dir.join("00000000000000000002.json")).unwrap();
        assert!(read(&dir, &scope).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let alias = t.path().join("alias");
            symlink(&dir, &alias).unwrap();
            assert!(read(&alias, &scope).is_err());
            fs::rename(dir.join("00000000000000000002.json"), &path).unwrap();
            fs::rename(&path, t.path().join("outside")).unwrap();
            symlink(t.path().join("outside"), &path).unwrap();
            assert!(read(&dir, &scope).is_err());
        }
    }

    /// A linked state folder works. The state root is resolved once; a symlink anywhere below
    /// it, the checkout directory included, is refused.
    #[cfg(unix)]
    #[test]
    fn a_linked_state_folder_works_but_a_link_below_it_is_refused() {
        use std::os::unix::fs::symlink;
        let t = temp();
        let real = t.path().join("real-home");
        fs::create_dir(&real).unwrap();
        let linked = t.path().join("linked-home");
        symlink(&real, &linked).unwrap();
        let state = linked.join("state");
        fs::create_dir(&state).unwrap();
        let scope = scope();
        let dir = directory(&state, &scope).unwrap();
        // A linked parent above the state root is accepted.
        let first = update(&dir, &scope, 0, None, Some(root(&["a"])), meaning).unwrap();
        assert_eq!(read(&dir, &scope).unwrap(), first);
        // A symlink swapped in for the checkout directory is refused.
        let moved = t.path().join("elsewhere");
        fs::rename(&dir, &moved).unwrap();
        symlink(&moved, &dir).unwrap();
        assert!(read(&dir, &scope).is_err());
        assert!(update(&dir, &scope, 1, None, Some(root(&["b"])), meaning).is_err());
        // So is one for a folder between the root and the checkout directory.
        fs::remove_file(&dir).unwrap();
        let parent = dir.parent().unwrap().to_path_buf();
        let parent_moved = t.path().join("parent-moved");
        fs::rename(&parent, &parent_moved).unwrap();
        symlink(&parent_moved, &parent).unwrap();
        assert!(read(&dir, &scope).is_err());
        assert!(update(&dir, &scope, 0, None, Some(root(&["b"])), meaning).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn persisted_files_are_private_and_lock_symlink_is_rejected() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let t = temp();
        let dir = t.path().join("draft");
        update(&dir, &scope(), 0, None, Some(root(&["a"])), meaning).unwrap();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(dir.join("00000000000000000001.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        fs::remove_file(dir.join("lock")).unwrap();
        symlink(t.path().join("outside"), dir.join("lock")).unwrap();
        assert!(update(&dir, &scope(), 1, None, Some(root(&["b"])), meaning).is_err());
        assert!(!t.path().join("outside").exists());
    }

    async fn context(dir: &Path) -> PipelineCtx {
        let mut ctx = crate::tools::tests::offline_service(dir)
            .await
            .pipeline_snapshot();
        ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
        ctx
    }
    fn review(
        ctx: &PipelineCtx,
        token: Address,
        created: u64,
    ) -> super::super::module_settings::Review {
        use super::super::module_settings::*;
        let scope = scope();
        let before_state = State {
            controls: None,
            module_code_hash: Default::default(),
            owners: vec![scope.expected_safe],
            threshold: "1".into(),
            root: Default::default(),
            mode: 2,
            accounting_currency: Address::ZERO,
            feeds: Default::default(),
            feed_thresholds_seconds: Default::default(),
            swappers: Default::default(),
        };
        let mut after = before_state.clone();
        after.feeds.insert(
            token,
            FeedRoute {
                registered: true,
                first: Address::repeat_byte(7),
                second: Address::ZERO,
            },
        );
        let review = Review {
            id: String::new(),
            created_at: created,
            edit: Edit::SetFeed {
                token,
                first: FeedLeg {
                    feed: Address::repeat_byte(7),
                    staleness_seconds: 600,
                },
                second: None,
            },
            selection: Selection {
                tokens: vec![token],
                ..Default::default()
            },
            before: Snapshot {
                machine: "demo".into(),
                chain: "base".into(),
                chain_id: 8453,
                safe: scope.expected_safe,
                module: scope.module,
                block: 1,
                inventory_complete: true,
                inventory_note: String::new(),
                state: before_state,
            },
            after,
            affected_known_tokens: vec![],
            warnings: vec![],
            feed_evidence: None,
        };
        let _ = ctx;
        review
    }
    fn save_review(ctx: &PipelineCtx, mut review: super::super::module_settings::Review) -> Intent {
        review.id.clear();
        review.id = format!("{:x}", keccak256(serde_json::to_vec(&review).unwrap()));
        let dir = ctx.settings.state_dir().join("module-settings-reviews");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{}.json", review.id)),
            serde_json::to_vec(&review).unwrap(),
        )
        .unwrap();
        Intent::ModuleControl {
            review_id: review.id,
        }
    }

    #[tokio::test]
    async fn real_module_reviews_bind_scope_expiry_cancellation_and_feed_conflicts() {
        let t = temp();
        let mut ctx = context(t.path()).await;
        let scope = scope();
        let now = chrono::Utc::now().timestamp() as u64;
        let one = save_review(&ctx, review(&ctx, Address::repeat_byte(3), now));
        let first = add(&ctx, &scope, 0, one.clone()).unwrap();
        validate(&ctx, &first).unwrap();
        let mut equivalent = review(&ctx, Address::repeat_byte(3), now);
        equivalent.before.block = 2;
        let equivalent = save_review(&ctx, equivalent);
        assert_eq!(add(&ctx, &scope, 1, equivalent).unwrap(), first);
        let mut conflicting = review(&ctx, Address::repeat_byte(3), now);
        conflicting
            .after
            .feeds
            .get_mut(&Address::repeat_byte(3))
            .unwrap()
            .first = Address::repeat_byte(8);
        assert!(
            add(&ctx, &scope, 1, save_review(&ctx, conflicting))
                .unwrap_err()
                .contains("Conflicting")
        );
        assert!(
            add(
                &ctx,
                &scope,
                1,
                save_review(&ctx, review(&ctx, Address::repeat_byte(4), now - 3601))
            )
            .unwrap_err()
            .contains("expired")
        );
        let Intent::ModuleControl { review_id } = &one else {
            panic!()
        };
        super::super::module_settings::cancel(&ctx, "demo", review_id).unwrap();
        assert!(validate(&ctx, &first).unwrap_err().contains("cancelled"));
        assert_eq!(load(&ctx, &scope).unwrap(), first);
        remove(&ctx, &scope, 1, &first.items[0].id).unwrap();
        ctx.settings.machines.get_mut("demo").unwrap().module = Address::repeat_byte(99);
        assert!(
            load(&ctx, &scope)
                .unwrap_err()
                .contains("configuration changed")
        );
    }

    #[tokio::test]
    async fn shared_feed_threshold_writes_conflict_even_for_different_tokens() {
        let t = temp();
        let ctx = context(t.path()).await;
        let now = chrono::Utc::now().timestamp() as u64;
        let mut one = review(&ctx, Address::repeat_byte(3), now);
        one.after
            .feed_thresholds_seconds
            .insert(Address::repeat_byte(7), "600".into());
        let mut two = review(&ctx, Address::repeat_byte(4), now);
        two.after
            .feed_thresholds_seconds
            .insert(Address::repeat_byte(7), "900".into());
        let first = add(&ctx, &scope(), 0, save_review(&ctx, one)).unwrap();
        assert!(
            add(&ctx, &scope(), 1, save_review(&ctx, two))
                .unwrap_err()
                .contains("Conflicting")
        );
        assert_eq!(load(&ctx, &scope()).unwrap(), first);
    }

    #[tokio::test]
    async fn actual_review_missing_tampered_wrong_scope_or_future_is_refused() {
        let t = temp();
        let ctx = context(t.path()).await;
        assert!(
            add(
                &ctx,
                &scope(),
                0,
                Intent::ModuleControl {
                    review_id: "a".repeat(64)
                }
            )
            .is_err()
        );
        let now = chrono::Utc::now().timestamp() as u64;
        assert!(
            add(
                &ctx,
                &scope(),
                0,
                save_review(&ctx, review(&ctx, Address::repeat_byte(3), now + 3600))
            )
            .unwrap_err()
            .contains("expired")
        );
        let mut wrong = review(&ctx, Address::repeat_byte(3), now);
        wrong.before.safe = Address::repeat_byte(9);
        assert!(
            add(&ctx, &scope(), 0, save_review(&ctx, wrong))
                .unwrap_err()
                .contains("configuration changed")
        );
        let intent = save_review(&ctx, review(&ctx, Address::repeat_byte(3), now));
        let Intent::ModuleControl { ref review_id } = intent else {
            panic!()
        };
        let path = ctx
            .settings
            .state_dir()
            .join("module-settings-reviews")
            .join(format!("{review_id}.json"));
        let mut payload: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        payload["after"]["mode"] = serde_json::json!(0);
        fs::write(path, serde_json::to_vec(&payload).unwrap()).unwrap();
        assert!(
            add(&ctx, &scope(), 0, intent)
                .unwrap_err()
                .contains("identity")
        );
    }

    #[tokio::test]
    async fn package_gas_erc_and_feed_stage_edit_remove_and_reload_independently() {
        let t = temp();
        let ctx = context(t.path()).await;
        let scope = scope();
        let package = root(&["dialectic/starter-kit"]);
        let first = add(&ctx, &scope, 0, package.clone()).unwrap();
        let values = crate::gas_top_up::load_scoped(t.path(), "base", Some(scope.expected_safe))
            .unwrap()
            .values;
        let gas = crate::gas_top_up::save_scoped(
            t.path(),
            "base",
            values.clone(),
            Some(scope.expected_safe),
        )
        .unwrap();
        let gas_intent = Intent::PermissionRoot {
            gas_top_up_revision: Some(gas.revision),
            erc20_allowlist_revision: None,
            package_ids: vec!["dialectic/gas-top-up".into()],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        let second = add(&ctx, &scope, first.revision, gas_intent.clone()).unwrap();
        let erc = crate::erc20_allowlist::save_scoped(
            t.path(),
            "base",
            vec![],
            Some(scope.expected_safe),
        )
        .unwrap();
        let erc_intent = Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: Some(erc.revision),
            package_ids: vec!["dialectic/erc20-transfers".into()],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        let third = add(&ctx, &scope, second.revision, erc_intent.clone()).unwrap();
        let feed = save_review(
            &ctx,
            review(
                &ctx,
                Address::repeat_byte(3),
                chrono::Utc::now().timestamp() as u64,
            ),
        );
        let fourth = add(&ctx, &scope, third.revision, feed.clone()).unwrap();
        for (draft, count) in [(&first, 1), (&second, 2), (&third, 3), (&fourth, 4)] {
            assert_eq!(draft.items.len(), count);
        }
        validate(&ctx, &fourth).unwrap();
        assert_eq!(
            add(&ctx, &scope, fourth.revision, package.clone()).unwrap(),
            fourth
        );
        let mut updated_values = values;
        updated_values.operator_amount = "0.00002".into();
        let updated = crate::gas_top_up::save_scoped(
            t.path(),
            "base",
            updated_values,
            Some(scope.expected_safe),
        )
        .unwrap();
        let changed_gas = Intent::PermissionRoot {
            gas_top_up_revision: Some(updated.revision),
            erc20_allowlist_revision: None,
            package_ids: vec!["dialectic/gas-top-up".into()],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        let gas_id = fourth
            .items
            .iter()
            .find(|item| item.intent == gas_intent)
            .unwrap()
            .id
            .clone();
        assert!(replace(&ctx, &scope, third.revision, &gas_id, changed_gas.clone()).is_err());
        assert_eq!(load(&ctx, &scope).unwrap(), fourth);
        let edited = replace(&ctx, &scope, fourth.revision, &gas_id, changed_gas.clone()).unwrap();
        assert_eq!(edited.items.len(), 4);
        validate(&ctx, &edited).unwrap();
        let erc_id = edited
            .items
            .iter()
            .find(|item| item.intent == erc_intent)
            .unwrap()
            .id
            .clone();
        let removed = remove(&ctx, &scope, edited.revision, &erc_id).unwrap();
        assert_eq!(removed.items.len(), 3);
        for wanted in [package, changed_gas, feed] {
            assert!(removed.items.iter().any(|item| item.intent == wanted));
        }
        let reloaded = load(&ctx, &scope).unwrap();
        assert_eq!(reloaded, removed);
        validate(&ctx, &reloaded).unwrap();
        assert!(
            crate::erc20_allowlist::scoped_exists(t.path(), "base", scope.expected_safe).unwrap(),
            "unstaging is not deleting the permission draft"
        );
    }

    #[tokio::test]
    async fn permission_references_require_actual_safe_scoped_durable_revision() {
        let t = temp();
        let ctx = context(t.path()).await;
        let scope = scope();
        let default =
            crate::gas_top_up::load_scoped(t.path(), "base", Some(scope.expected_safe)).unwrap();
        let intent = Intent::PermissionRoot {
            gas_top_up_revision: Some(default.revision.clone()),
            erc20_allowlist_revision: None,
            package_ids: vec![],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        assert!(add(&ctx, &scope, 0, intent.clone()).is_err()); // missing cannot be inferred from defaults
        crate::gas_top_up::save(t.path(), "base", default.values.clone()).unwrap();
        assert!(add(&ctx, &scope, 0, intent.clone()).is_err()); // chain-only legacy draft not authority
        crate::gas_top_up::save_scoped(
            t.path(),
            "base",
            default.values.clone(),
            Some(scope.expected_safe),
        )
        .unwrap();
        let staged = add(&ctx, &scope, 0, intent).unwrap();
        validate(&ctx, &staged).unwrap();
        let mut changed = default.values;
        changed.operator_amount = "0.00002".into();
        crate::gas_top_up::save_scoped(t.path(), "base", changed, Some(scope.expected_safe))
            .unwrap();
        assert!(validate(&ctx, &staged).is_err());
        assert_eq!(load(&ctx, &scope).unwrap(), staged);
    }

    #[tokio::test]
    async fn erc_revision_and_same_chain_safes_are_independent() {
        let t = temp();
        let mut ctx = context(t.path()).await;
        let a = scope();
        let mut config = ctx.settings.machines["demo"].clone();
        config.safe = Address::repeat_byte(9);
        config.module = Address::repeat_byte(8);
        ctx.settings.machines.insert("second".into(), config);
        let b = Scope {
            safe: "second".into(),
            expected_safe: Address::repeat_byte(9),
            module: Address::repeat_byte(8),
            ..a.clone()
        };
        let erc =
            crate::erc20_allowlist::save_scoped(t.path(), "base", vec![], Some(a.expected_safe))
                .unwrap();
        let intent = Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: Some(erc.revision),
            package_ids: vec![],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        };
        assert!(add(&ctx, &b, 0, intent.clone()).is_err());
        let draft = add(&ctx, &a, 0, intent).unwrap();
        assert_eq!(load(&ctx, &b).unwrap().revision, 0);
        let second = add(&ctx, &b, 0, root(&["test/package"])).unwrap();
        assert_eq!(load(&ctx, &a).unwrap(), draft);
        assert_eq!(load(&ctx, &b).unwrap(), second);
        crate::erc20_allowlist::save_scoped(
            t.path(),
            "base",
            vec![crate::erc20_allowlist::Erc20AllowlistEntry {
                token_address: Address::repeat_byte(3).to_string(),
                recipient: Address::repeat_byte(4).to_string(),
            }],
            Some(a.expected_safe),
        )
        .unwrap();
        assert!(validate(&ctx, &draft).is_err());
        assert!(validate(&ctx, &second).is_ok());
    }

    #[tokio::test]
    async fn subscription_payer_cannot_switch_to_another_configured_safe() {
        let t = temp();
        let mut ctx = context(t.path()).await;
        let a = scope();
        let payer = consent::Payer {
            safe: a.safe.clone(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: a.expected_safe,
            module_address: a.module,
        };
        let mut cfg = ctx.settings.machines["demo"].clone();
        cfg.safe = Address::repeat_byte(9);
        ctx.settings.machines.insert("second".into(), cfg);
        let b = Scope {
            safe: "second".into(),
            expected_safe: Address::repeat_byte(9),
            ..a
        };
        let intent = Intent::Subscription {
            tier: "basic".into(),
            payment: consent::Reference {
                payer,
                quote_digest: "a".repeat(64),
            },
        };
        assert!(
            add(&ctx, &b, 0, intent)
                .unwrap_err()
                .contains("payer does not match")
        );
        assert_eq!(load(&ctx, &b).unwrap().revision, 0);
    }

    #[tokio::test]
    async fn actual_subscription_consent_not_quote_allowance_or_global_tier() {
        let t = temp();
        let ctx = context(t.path()).await;
        let scope = scope();
        let now = chrono::Utc::now().timestamp();
        let payer = consent::Payer {
            safe: scope.safe.clone(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: scope.expected_safe,
            module_address: scope.module,
        };
        let index = serde_json::json!({"curator":{"id":"test"},"tiers":[{"id":"free","rank":0},
            {"id":"basic","rank":1,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(3),"amount":"1","period_s":60,"grace_s":0}]},
            {"id":"pro","rank":2,"currency":crate::onboard::subscribe::USDC,"hub_chain":8453,"decimals":6,"terms":[{"from_ts":0,"receiver":Address::repeat_byte(4),"amount":"2","period_s":60,"grace_s":0}]}]});
        let quote = consent::from_verified_catalog(
            payer,
            "https://issuer.example".into(),
            &index,
            "basic",
            now,
        )
        .unwrap();
        let _lock = consent::lock(t.path()).unwrap();
        let staged = consent::stage_locked(t.path(), quote, now).unwrap();
        let intent = Intent::Subscription {
            tier: "basic".into(),
            payment: staged.quote.reference(),
        };
        assert!(add(&ctx, &scope, 0, intent.clone()).is_err());
        consent::confirm_locked(t.path(), &staged.quote.reference(), &staged.quote, now).unwrap();
        let draft = add(&ctx, &scope, 0, intent).unwrap();
        validate(&ctx, &draft).unwrap();
        let pro = consent::from_verified_catalog(
            staged.quote.payer,
            "https://issuer.example".into(),
            &index,
            "pro",
            now,
        )
        .unwrap();
        consent::stage_locked(t.path(), pro, now).unwrap();
        assert!(validate(&ctx, &draft).is_err());
        assert_eq!(load(&ctx, &scope).unwrap(), draft);
        remove(&ctx, &scope, 1, &draft.items[0].id).unwrap();
    }
}
