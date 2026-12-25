//! Immutable owner checkout artifacts. The owner_tx pipeline is the sole batch
//! constructor; this module freezes its original output and exact Safe preimage.
use crate::{
    onboard::batch_show::{BatchPreimage, ShownCall},
    owner::checkout_drafts::{self, Draft, Scope},
    owner_tx::TxBuilderBatch,
    pipeline::PipelineCtx,
};
use alloy::{
    primitives::{B256, keccak256},
    providers::Provider,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackagePin {
    pub id: String,
    pub version: String,
    pub content_hash: Option<String>,
    pub manifest_digest: B256,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    pub context_digest: B256,
    pub packages: Vec<PackagePin>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Capture {
    pub sources: Sources,
    pub nonce: u64,
    pub from_block: u64,
    pub safe_code_hash: B256,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frozen {
    pub schema_version: u32,
    pub id: B256,
    pub scope: Scope,
    pub draft_revision: u64,
    pub draft_digest: String,
    pub draft: Draft,
    pub json: String,
    pub preimage: BatchPreimage,
    pub safe_tx_hash: B256,
    pub calls: Vec<String>,
    pub typed_calls: Vec<crate::owner_tx::OwnerCall>,
    pub capture: Capture,
    pub module_assertions: crate::owner::module_settings::checkout::AssertionSnapshot,
    pub proof: Proof,
    pub root: Option<B256>,
    pub root_binding: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_review: Option<super::permission_review::Review>,
    pub subscription: Option<Value>,
    pub created_at: i64,
    pub expires_at: i64,
}
/// Created only after the exact batch has applied and combined postconditions pass.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    batch_hash: B256,
    postconditions_hash: B256,
    root: Option<B256>,
}
pub async fn prove_applied(
    provider: &crate::chain::provider::RootProvider,
    plan: &crate::owner::module_settings::checkout::Plan,
    batch: &TxBuilderBatch,
    root: Option<B256>,
) -> Result<Proof> {
    crate::owner::module_settings::checkout::assert_on_provider(provider, plan, root).await?;
    Ok(Proof {
        batch_hash: hash(batch)?,
        postconditions_hash: hash(&plan.assertions)?,
        root,
    })
}
fn hash<T: Serialize>(v: &T) -> Result<B256> {
    Ok(keccak256(
        serde_jcs::to_vec(v).map_err(|_| "Checkout data is invalid")?,
    ))
}
fn seal(value: &Frozen) -> Result<B256> {
    let mut v = value.clone();
    v.id = B256::ZERO;
    hash(&v)
}
fn directory(state: &Path, scope: &Scope) -> Result<PathBuf> {
    Ok(state
        .join("owner-checkout-reviews")
        .join(format!("{:x}", hash(scope)?)))
}
fn file(state: &Path, scope: &Scope, id: B256) -> Result<PathBuf> {
    Ok(directory(state, scope)?.join(format!("{id:x}.json")))
}
pub fn sources(ctx: &PipelineCtx, scope: &Scope) -> Result<Sources> {
    checkout_drafts::load(ctx, scope)?; // Exact current configuration; stale intents remain readable.
    let cfg = &ctx.settings.machines[&scope.safe];
    let context_digest = hash(
        &json!({"scope":scope,"config":cfg,"rpc":ctx.settings.rpc_urls.get(&cfg.chain),"state":ctx.settings.state_dir(),"registry":ctx.settings.registry_dir(),"operator":ctx.operator}),
    )?;
    let mut packages = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(&scope.safe)
        .map_err(|_| "Installed package provenance is unavailable")?
        .into_iter()
        .map(|p| {
            Ok(PackagePin {
                id: p.package_id,
                version: p.version,
                content_hash: p.content_hash,
                manifest_digest: hash(&p.manifest)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    packages.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Sources {
        context_digest,
        packages,
    })
}
pub async fn capture(ctx: &PipelineCtx, scope: &Scope) -> Result<Capture> {
    let sources = sources(ctx, scope)?;
    let cfg = &ctx.settings.machines[&scope.safe];
    let p = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "Checkout RPC unavailable")?;
    if p.get_chain_id()
        .await
        .map_err(|_| "Checkout chain unavailable")?
        != scope.expected_chain_id
    {
        return Err("Checkout RPC chain mismatch".into());
    }
    let block = p
        .get_block_number()
        .await
        .map_err(|_| "Checkout block unavailable")?;
    let nonce = crate::onboard::batch_show::ISafeHeadless::new(scope.expected_safe, p)
        .nonce()
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Safe nonce unavailable")?
        .try_into()
        .map_err(|_| "Safe nonce exceeds supported range")?;
    let code = p
        .get_code_at(scope.expected_safe)
        .block_id(block.into())
        .await
        .map_err(|_| "Safe bytecode unavailable")?;
    if code.is_empty() {
        return Err("Configured Safe has no bytecode".into());
    }
    Ok(Capture {
        sources,
        nonce,
        from_block: block,
        safe_code_hash: keccak256(code),
    })
}
pub async fn revalidate(ctx: &PipelineCtx, draft: &Draft, before: &Capture) -> Result<()> {
    checkout_drafts::validate(ctx, draft)?;
    let after = capture(ctx, &draft.scope).await?;
    if after.nonce != before.nonce
        || after.safe_code_hash != before.safe_code_hash
        || after.sources != before.sources
    {
        return Err(
            "Safe nonce, code, configuration or packages changed during review; prepare again"
                .into(),
        );
    }
    Ok(())
}
pub(crate) fn preimage(scope: &Scope, nonce: u64, batch: &TxBuilderBatch) -> Result<BatchPreimage> {
    if batch.chain_id() != scope.expected_chain_id.to_string() {
        return Err("Owner batch chain changed".into());
    }
    let calls = batch
        .transactions()
        .iter()
        .map(|t| {
            if t.value != "0" {
                return Err("Configuration checkout cannot transfer native funds".into());
            }
            Ok(ShownCall {
                value: alloy::primitives::U256::ZERO,
                to: t.to.parse().map_err(|_| "Owner call target invalid")?,
                data: t.data.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if calls.is_empty() {
        return Err("No configuration change to review".into());
    }
    Ok(BatchPreimage {
        safe: scope.expected_safe,
        chain_id: scope.expected_chain_id,
        nonce,
        calls,
        value_route: false,
    })
}
pub fn freeze(
    ctx: &PipelineCtx,
    draft: Draft,
    capture: Capture,
    batch: &TxBuilderBatch,
    calls: Vec<String>,
    typed_calls: Vec<crate::owner_tx::OwnerCall>,
    module_assertions: crate::owner::module_settings::checkout::AssertionSnapshot,
    proof: Proof,
    root: Option<B256>,
    subscription: Option<Value>,
    root_binding: Option<Value>,
    permission_review: Option<super::permission_review::Review>,
) -> Result<Frozen> {
    checkout_drafts::validate(ctx, &draft)?;
    let preimage = preimage(&draft.scope, capture.nonce, batch)?;
    let safe_tx_hash = crate::onboard::batch_show::digest(&preimage)?;
    let now = chrono::Utc::now().timestamp();
    let (mut calls, mut typed_calls) = (calls, typed_calls);
    if root.is_none()
        && let Some(index) = crate::setup::cooldowns::keep_copied_line(
            &ctx.settings.state_dir(),
            draft.scope.expected_chain_id,
            draft.scope.module,
            &mut typed_calls,
        )
        && let Some(shown) = calls.get_mut(index)
    {
        *shown = crate::owner_tx::call_summary(index + 1, &typed_calls[index]);
    }
    let mut frozen = Frozen {
        schema_version: 1,
        id: B256::ZERO,
        scope: draft.scope.clone(),
        draft_revision: draft.revision,
        draft_digest: draft.digest.clone(),
        draft,
        json: serde_json::to_string_pretty(batch).map_err(|_| "Owner batch cannot be frozen")?,
        preimage,
        safe_tx_hash,
        calls,
        typed_calls,
        capture,
        module_assertions,
        proof,
        root,
        subscription,
        root_binding,
        permission_review,
        created_at: now,
        expires_at: now + 900,
    };
    frozen.id = seal(&frozen)?;
    validate(&frozen)?;
    let dir = directory(&ctx.settings.state_dir(), &frozen.scope)?;
    checkout_drafts::checked_dir(&ctx.settings.state_dir(), &dir, true)?;
    crate::perms::harden_dir(&dir).map_err(|_| "Checkout directory unavailable")?;
    let bytes = serde_json::to_vec(&frozen).map_err(|_| "Checkout record invalid")?;
    if bytes.len() > 1_048_576 {
        return Err("Combined review is too large".into());
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(&dir).map_err(|_| "Checkout staging unavailable")?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Checkout persistence unavailable")?;
    match temp.persist_noclobber(file(&ctx.settings.state_dir(), &frozen.scope, frozen.id)?) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let old = load(ctx, &frozen.scope, frozen.id)?;
            if serde_json::to_vec(&old).ok() != Some(bytes) {
                return Err("Checkout record collision".into());
            }
        }
        Err(_) => return Err("Checkout persistence unavailable".into()),
    }
    std::fs::File::open(&dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Checkout persistence unverified")?;
    crate::watchdog_config::save(
        &dir.join("latest.json"),
        &serde_json::to_vec(&frozen.id).map_err(|_| "Checkout identity invalid")?,
    )?;
    std::fs::File::open(&dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Checkout reference persistence unverified")?;
    Ok(frozen)
}
fn validate(f: &Frozen) -> Result<()> {
    if f.permission_review
        .as_ref()
        .is_some_and(|review| !review.matches_roots(f.module_assertions.before.state.root, f.root))
    {
        return Err("Permission review belongs to different instruction roots".into());
    }
    if f.schema_version != 1
        || seal(f)? != f.id
        || f.scope != f.draft.scope
        || f.draft_revision != f.draft.revision
        || f.draft_digest != f.draft.digest
    {
        return Err("Frozen checkout identity changed".into());
    }
    let batch: TxBuilderBatch =
        serde_json::from_str(&f.json).map_err(|_| "Frozen owner batch invalid")?;
    if hash(&batch)? != f.proof.batch_hash
        || hash(&f.module_assertions)? != f.proof.postconditions_hash
        || f.root != f.proof.root
    {
        return Err("Frozen batch differs from the verified postconditions".into());
    }
    if f.module_assertions.before.safe != f.scope.expected_safe
        || f.module_assertions.before.module != f.scope.module
        || f.module_assertions.before.chain_id != f.scope.expected_chain_id
    {
        return Err("Frozen module proof scope mismatch".into());
    }
    let p = preimage(&f.scope, f.capture.nonce, &batch)?;
    if f.typed_calls.len() != p.calls.len() {
        return Err("Typed call inventory differs from the verified batch".into());
    }
    for (index, ((typed, call), summary)) in
        f.typed_calls.iter().zip(&p.calls).zip(&f.calls).enumerate()
    {
        let encoded = crate::setup::dyn_call::encode_call(&typed.sig, &typed.args)
            .map_err(|_| "Typed checkout call is invalid")?;
        if typed.to != call.to
            || format!("0x{}", hex::encode(encoded)).to_lowercase() != call.data.to_lowercase()
            || crate::owner_tx::call_summary(index + 1, typed) != *summary
        {
            return Err("Typed call arguments differ from original transaction bytes".into());
        }
    }
    if p != f.preimage
        || crate::onboard::batch_show::digest(&p)? != f.safe_tx_hash
        || f.calls.len() != p.calls.len()
    {
        return Err("Frozen Safe transaction does not match its displayed calls".into());
    }
    Ok(())
}
pub fn load(ctx: &PipelineCtx, scope: &Scope, id: B256) -> Result<Frozen> {
    checkout_drafts::load(ctx, scope)?;
    checkout_drafts::checked_dir(
        &ctx.settings.state_dir(),
        &directory(&ctx.settings.state_dir(), scope)?,
        false,
    )?;
    let bytes = crate::watchdog_config::read(&file(&ctx.settings.state_dir(), scope, id)?)?;
    let frozen: Frozen =
        serde_json::from_slice(&bytes).map_err(|_| "Frozen checkout unavailable")?;
    validate(&frozen)?;
    if frozen.id != id || frozen.scope != *scope {
        return Err("Frozen checkout belongs to another Safe".into());
    }
    Ok(frozen)
}
pub fn latest(ctx: &PipelineCtx, scope: &Scope) -> Result<Option<Frozen>> {
    checkout_drafts::load(ctx, scope)?;
    checkout_drafts::checked_dir(
        &ctx.settings.state_dir(),
        &directory(&ctx.settings.state_dir(), scope)?,
        false,
    )?;
    let path = directory(&ctx.settings.state_dir(), scope)?.join("latest.json");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Checkout reference unavailable".into()),
        Ok(_) => {
            let id: Option<B256> = serde_json::from_slice(&crate::watchdog_config::read(&path)?)
                .map_err(|_| "Checkout reference invalid")?;
            id.map(|id| load(ctx, scope, id)).transpose()
        }
    }
}
pub fn retire_latest(ctx: &PipelineCtx, scope: &Scope, id: B256) -> Result<()> {
    let Some(current) = latest(ctx, scope)? else {
        return Ok(());
    };
    if current.id != id {
        return Err("A different checkout is current; its reference was preserved".into());
    }
    let dir = directory(&ctx.settings.state_dir(), scope)?;
    crate::watchdog_config::save(&dir.join("latest.json"), b"null")?;
    std::fs::File::open(&dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Checkout retirement persistence unverified")?;
    Ok(())
}
fn changes(f: &Frozen) -> Result<Value> {
    fn diff(path: &str, before: &Value, after: &Value, out: &mut Vec<Value>) {
        if before == after {
            return;
        }
        if let (Some(b), Some(a)) = (before.as_object(), after.as_object()) {
            let keys: std::collections::BTreeSet<_> = b.keys().chain(a.keys()).collect();
            for key in keys {
                diff(
                    &if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    },
                    b.get(key).unwrap_or(&Value::Null),
                    a.get(key).unwrap_or(&Value::Null),
                    out,
                );
            }
        } else {
            out.push(json!({"field":path,"before":before,"requested":after}));
        }
    }
    let before = serde_json::to_value(&f.module_assertions.before.state)
        .map_err(|_| "Before state unavailable")?;
    let mut after = serde_json::to_value(&f.module_assertions.after)
        .map_err(|_| "Requested state unavailable")?;
    if let Some(root) = f.root {
        after["root"] = json!(root);
    }
    let mut out = Vec::new();
    diff("", &before, &after, &mut out);
    Ok(json!(out))
}
/// The tokens a review's price rows are keyed by, and each price source whose age limit
/// changes, with the tokens it prices (after the change, else before).
pub fn priced_addresses(
    before: &super::module_settings::State,
    after: &super::module_settings::State,
) -> (
    std::collections::BTreeSet<alloy::primitives::Address>,
    std::collections::BTreeMap<
        alloy::primitives::Address,
        std::collections::BTreeSet<alloy::primitives::Address>,
    >,
) {
    let mut tokens: std::collections::BTreeSet<_> = before
        .feeds
        .keys()
        .chain(after.feeds.keys())
        .filter(|t| before.feeds.get(*t) != after.feeds.get(*t))
        .copied()
        .collect();
    let changed: std::collections::BTreeSet<_> = before
        .feed_thresholds_seconds
        .keys()
        .chain(after.feed_thresholds_seconds.keys())
        .filter(|f| before.feed_thresholds_seconds.get(*f) != after.feed_thresholds_seconds.get(*f))
        .copied()
        .collect();
    let mut feeds: std::collections::BTreeMap<_, std::collections::BTreeSet<_>> =
        Default::default();
    for (token, route) in after.feeds.iter().chain(before.feeds.iter()) {
        for feed in [route.first, route.second] {
            if !feed.is_zero() && changed.contains(&feed) {
                feeds.entry(feed).or_default().insert(*token);
            }
        }
    }
    tokens.extend(feeds.values().flatten().copied());
    (tokens, feeds)
}

/// The review's `labels`: a token gets its name, and a price source gets the
/// names of the tokens it prices. An address with no name is left out, so
/// a label is never an address.
pub fn address_labels(
    names: &std::collections::BTreeMap<alloy::primitives::Address, String>,
    feeds: &std::collections::BTreeMap<
        alloy::primitives::Address,
        std::collections::BTreeSet<alloy::primitives::Address>,
    >,
) -> std::collections::BTreeMap<String, String> {
    let mut out: std::collections::BTreeMap<String, String> = names
        .iter()
        .map(|(a, n)| (format!("0x{a:x}"), n.clone()))
        .collect();
    for (feed, tokens) in feeds {
        let named: Vec<&str> = tokens
            .iter()
            .filter_map(|t| names.get(t).map(String::as_str))
            .collect();
        if !named.is_empty() && named.len() == tokens.len() {
            let label = match named.as_slice() {
                [one] => one.to_string(),
                [a, b] => format!("{a} and {b}"),
                [first, rest @ ..] => format!("{first} and {} others", rest.len()),
                [] => continue,
            };
            out.insert(format!("0x{feed:x}"), label);
        }
    }
    out
}
/// The settings the frozen root binding carries, as the owner page shows
/// them. A binding whose settings cannot be read or fail their seal yields a
/// review with no words, which the page refuses to approve (fail closed).
fn settings_review(root_binding: Option<&Value>, root: Option<B256>) -> Value {
    let Some(raw) = root_binding.map(|b| &b["settings"]) else {
        return Value::Null;
    };
    if raw.is_null() {
        return Value::Null;
    }
    match serde_json::from_value::<crate::settings_consent::Snapshot>(raw.clone()) {
        Ok(s) if s.verify_seal().is_ok() && Some(s.root) == root => s.review(),
        _ => json!({"entries": [], "owner_text": null}),
    }
}

/// The review's settings: the bound root's sealed snapshot, or, for a
/// settings-only review that sets the module waits, the waits it sets, from its own frozen calls.
fn settings_review_of(f: &Frozen) -> Value {
    let bound = settings_review(f.root_binding.as_ref(), f.root);
    if !bound.is_null() {
        return bound;
    }
    crate::setup::cooldowns::settings_only_review(&f.typed_calls, f.scope.module, f.root)
        .unwrap_or(Value::Null)
}

pub fn public(f: &Frozen) -> Result<Value> {
    let tx = crate::onboard::batch_show::safe_tx(&f.preimage)?;
    Ok(
        json!({"id":f.id,"scope":f.scope,"draft_revision":f.draft_revision,"draft_digest":f.draft_digest,"json":f.json,"preimage":f.preimage,"safe_tx_hash":f.safe_tx_hash,"calls":f.calls,"typed_calls":f.typed_calls,"changes":changes(f)?,"simulation":{"verified":true},"module_postconditions":f.module_assertions,"root":f.root,"permission_review":f.permission_review,"settings_review":settings_review_of(f),"subscription":f.subscription,"created_at":f.created_at,"expires_at":f.expires_at,"safe_code_hash":f.capture.safe_code_hash,"packages":f.capture.sources.packages,"owners":f.module_assertions.before.state.owners,"threshold":f.module_assertions.before.state.threshold,"module_code_hash":f.module_assertions.before.state.module_code_hash,
 "safe_tx":{"to":tx.to,"value":tx.value.to_string(),"data":format!("0x{}",hex::encode(&tx.data)),"operation":tx.operation,"safeTxGas":tx.safeTxGas.to_string(),"baseGas":tx.baseGas.to_string(),"gasPrice":tx.gasPrice.to_string(),"gasToken":tx.gasToken,"refundReceiver":tx.refundReceiver,"nonce":tx.nonce.to_string()}}),
    )
}

#[cfg(test)]
#[path = "checkout_review_settings_tests.rs"]
mod settings_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::Address;
    async fn fixture() -> (
        tempfile::TempDir,
        crate::tools::Service,
        Draft,
        Capture,
        TxBuilderBatch,
        Vec<crate::owner_tx::OwnerCall>,
        crate::owner::module_settings::checkout::AssertionSnapshot,
        Proof,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let service =
            crate::tools::tests::offline_service(&dir.path().canonicalize().unwrap()).await;
        let ctx = service.pipeline_snapshot();
        let cfg = &ctx.settings.machines["demo"];
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            module: cfg.module,
        };
        let draft = checkout_drafts::load(&ctx, &scope).unwrap();
        let capture = Capture {
            sources: sources(&ctx, &scope).unwrap(),
            nonce: 7,
            from_block: 100,
            safe_code_hash: keccak256([1]),
        };
        let calls = vec![crate::owner_tx::OwnerCall {
            to: cfg.module,
            sig: "setMaxSwapLossBps(uint256)".into(),
            args: vec!["75".into()],
            summary: "Set swap loss limit to 75 basis points".into(),
        }];
        let (batch, _) = crate::owner_tx::build_batch(
            "checkout-storage-test",
            "Isolated storage fixture",
            1,
            cfg.safe,
            1,
            &calls,
        )
        .unwrap();
        let state = json!({"module_code_hash":keccak256([2]),"owners":[Address::repeat_byte(3)],"threshold":"1","root":B256::repeat_byte(4),"mode":0,"accounting_currency":Address::repeat_byte(5),"feeds":{},"feed_thresholds_seconds":{},"swappers":{}});
        let assertions:crate::owner::module_settings::checkout::AssertionSnapshot=serde_json::from_value(json!({"before":{"machine":"demo","chain":"mainnet","chain_id":1,"safe":cfg.safe,"module":cfg.module,"block":100,"inventory_complete":false,"inventory_note":"Storage-only fixture","state":state},"after":state,"selection":{"tokens":[],"swapper_ids":[],"bridge_ids":[],"bridge_recipients":[]},"extra_feeds":[],"changed_feed_tokens":[],"roles_before":[],"roles_after":[]})).unwrap();
        let proof = Proof {
            batch_hash: hash(&batch).unwrap(),
            postconditions_hash: hash(&assertions).unwrap(),
            root: None,
        };
        (
            dir, service, draft, capture, batch, calls, assertions, proof,
        )
    }
    /// A settings-only review that sets the module waits
    /// lists them in its settings review, from its own frozen calls; one
    /// that sets none carries no settings review.
    #[tokio::test]
    async fn a_settings_only_review_lists_the_waits_it_sets() {
        let (_dir, service, draft, capture, _, calls, assertions, _) = fixture().await;
        let ctx = service.pipeline_snapshot();
        let module = draft.scope.module;
        let (state, chain_id) = (ctx.settings.state_dir(), draft.scope.expected_chain_id);
        let from = crate::setup::cooldowns::CopiedFrom {
            safe: "other".into(),
            chain: "base".into(),
        };
        crate::setup::cooldowns::save_unless_chosen(&state, chain_id, 120, Some(from)).unwrap();
        let mut with_wait = calls.clone();
        with_wait.push(crate::owner_tx::OwnerCall {
            to: module,
            sig: "setSwapCooldownDuration(uint256)".into(),
            args: vec!["120".into()],
            summary: String::new(),
        });
        let (batch, _) = crate::owner_tx::build_batch(
            "checkout-storage-test",
            "Isolated storage fixture",
            1,
            draft.scope.expected_safe,
            1,
            &with_wait,
        )
        .unwrap();
        let proof = Proof {
            batch_hash: hash(&batch).unwrap(),
            postconditions_hash: hash(&assertions).unwrap(),
            root: None,
        };
        let f = freeze(
            &ctx,
            draft,
            capture,
            &batch,
            with_wait
                .iter()
                .enumerate()
                .map(|(i, c)| crate::owner_tx::call_summary(i + 1, c))
                .collect(),
            with_wait.clone(),
            assertions,
            proof,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let review = public(&f).unwrap()["settings_review"].clone();
        let section = &review["owner_text"]["sections"][0];
        assert_eq!(section["kind"], "module_cooldowns", "{review}");
        assert_eq!(
            section["rows"][0]["text"],
            "At most one swap every 2 minutes. Steps inside one action aren't slowed."
        );
        // Copied, and the choice changes afterwards: the approval still names where it came from.
        crate::setup::cooldowns::save(&state, chain_id, 600).unwrap();
        let stored = load(&ctx, &f.scope, f.id).unwrap();
        let section =
            |f: &Frozen| public(f).unwrap()["settings_review"]["owner_text"]["sections"][0].clone();
        assert_eq!(
            section(&stored)["note"],
            "Wait between actions of the same kind: 2 minutes, copied from your wallet on Base.\nYour signature turns this on."
        );
        // Kept inside the call's own summary, so the record has no field an earlier build refuses.
        let call = stored.typed_calls.last().unwrap();
        assert!(call.summary.ends_with("copied from your wallet on Base."));
        // Without the line, as in a review saved before: nothing is claimed.
        let mut older = f.clone();
        older.typed_calls.last_mut().unwrap().summary = String::new();
        assert_eq!(section(&older)["note"], "Your signature turns this on.");
        let none = Frozen {
            typed_calls: calls,
            ..f
        };
        assert!(public(&none).unwrap()["settings_review"].is_null());
    }
    #[tokio::test]
    async fn checkout_frozen_bytes_recover_after_retirement_and_scope_changes_refuse() {
        let (_dir, service, draft, capture, batch, calls, assertions, proof) = fixture().await;
        let ctx = service.pipeline_snapshot();
        let scope = draft.scope.clone();
        assert!(latest(&ctx, &scope).unwrap().is_none());
        let f = freeze(
            &ctx,
            draft,
            capture,
            &batch,
            calls
                .iter()
                .enumerate()
                .map(|(i, c)| crate::owner_tx::call_summary(i + 1, c))
                .collect(),
            calls,
            assertions,
            proof,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(f.json, serde_json::to_string_pretty(&batch).unwrap());
        // Absent evidence remains byte-compatible with legacy sealed records.
        let legacy = serde_json::to_value(&f).unwrap();
        assert!(legacy.get("permission_review").is_none());
        let restored: Frozen = serde_json::from_value(legacy).unwrap();
        assert_eq!(seal(&restored).unwrap(), f.id);
        assert!(public(&restored).unwrap()["permission_review"].is_null());
        assert_eq!(latest(&ctx, &scope).unwrap().unwrap().id, f.id);
        retire_latest(&ctx, &scope, B256::repeat_byte(9)).unwrap_err();
        retire_latest(&ctx, &scope, f.id).unwrap();
        assert!(latest(&ctx, &scope).unwrap().is_none());
        assert_eq!(load(&ctx, &scope, f.id).unwrap().json, f.json);
        let mut other = scope.clone();
        other.module = Address::repeat_byte(10);
        assert!(load(&ctx, &other, f.id).is_err());
        std::fs::write(
            directory(&ctx.settings.state_dir(), &scope)
                .unwrap()
                .join("latest.json"),
            b"corrupt",
        )
        .unwrap();
        assert!(latest(&ctx, &scope).is_err());
    }
    #[tokio::test]
    async fn checkout_resealed_typed_call_or_proof_tampering_is_refused() {
        let (_dir, service, draft, capture, batch, calls, assertions, proof) = fixture().await;
        let ctx = service.pipeline_snapshot();
        let original = freeze(
            &ctx,
            draft,
            capture,
            &batch,
            calls
                .iter()
                .enumerate()
                .map(|(i, c)| crate::owner_tx::call_summary(i + 1, c))
                .collect(),
            calls,
            assertions,
            proof,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let mut mismatched = original.clone();
        mismatched.permission_review = Some(
            serde_json::from_value(json!({
                "before":{"root":B256::repeat_byte(99),"transfers":[],"unverified_actions":[]},
                "requested":{"root":B256::repeat_byte(98),"transfers":[],"unverified_actions":[]},
                "native_symbol":"ETH","gas_revision":null,"erc20_revision":null
            }))
            .unwrap(),
        );
        mismatched.id = seal(&mismatched).unwrap();
        assert!(
            validate(&mismatched)
                .unwrap_err()
                .contains("different instruction roots")
        );
        assert_eq!(mismatched.json, original.json);
        assert_eq!(mismatched.safe_tx_hash, original.safe_tx_hash);
        let mut typed = original.clone();
        typed.typed_calls[0].args[0] = "76".into();
        typed.id = seal(&typed).unwrap();
        assert!(validate(&typed).is_err());
        let mut proof = original.clone();
        proof.proof.batch_hash = B256::ZERO;
        proof.id = seal(&proof).unwrap();
        assert!(validate(&proof).is_err());
        let mut assertion = original.clone();
        assertion.module_assertions.after.mode = 1;
        assertion.id = seal(&assertion).unwrap();
        assert!(validate(&assertion).is_err());
        let mut scope = original;
        scope.preimage.nonce += 1;
        scope.id = seal(&scope).unwrap();
        assert!(validate(&scope).is_err());
    }

    /// The review names a price row by its token and a price
    /// source by the tokens it prices. An address with no name is left out.
    #[test]
    fn price_rows_are_named_by_token_and_a_price_source_by_what_it_prices() {
        use std::collections::{BTreeMap, BTreeSet};
        let (token, unnamed, feed, other_feed) = (
            Address::repeat_byte(0xb2),
            Address::repeat_byte(0xc1),
            Address::repeat_byte(0x78),
            Address::repeat_byte(0x99),
        );
        let state = |feeds: Value, thresholds: Value| -> crate::owner::module_settings::State {
            serde_json::from_value(
                json!({"module_code_hash":B256::ZERO,"owners":[],"threshold":"1",
                "root":B256::ZERO,"mode":1,"accounting_currency":Address::ZERO,"feeds":feeds,
                "feed_thresholds_seconds":thresholds,"swappers":{}}),
            )
            .unwrap()
        };
        let before = state(json!({}), json!({}));
        let after = state(
            json!({ token.to_string(): {"registered":true,"first":feed,"second":Address::ZERO},
                    unnamed.to_string(): {"registered":true,"first":other_feed,"second":Address::ZERO} }),
            json!({ feed.to_string(): "432000", other_feed.to_string(): "432000" }),
        );
        let (tokens, feeds) = priced_addresses(&before, &after);
        assert_eq!(tokens, BTreeSet::from([token, unnamed]));
        assert_eq!(
            feeds,
            BTreeMap::from([
                (feed, BTreeSet::from([token])),
                (other_feed, BTreeSet::from([unnamed]))
            ])
        );
        let labels = address_labels(&BTreeMap::from([(token, "Apple Inc.".to_string())]), &feeds);
        assert_eq!(
            labels,
            BTreeMap::from([
                (format!("0x{token:x}"), "Apple Inc.".to_string()),
                (format!("0x{feed:x}"), "Apple Inc.".to_string()),
            ]),
            "the unnamed token and its price source are left out, never labelled by address"
        );
    }

    /// A price source shared by many tokens keeps a
    /// short label.
    #[test]
    fn a_shared_price_source_is_labelled_by_at_most_two_names() {
        use std::collections::{BTreeMap, BTreeSet};
        let t = |b: u8| Address::repeat_byte(b);
        let names = BTreeMap::from([
            (t(1), "First".to_string()),
            (t(2), "Second".to_string()),
            (t(3), "Third".to_string()),
            (t(4), "Fourth".to_string()),
        ]);
        let label = |tokens: &[u8]| {
            let feed = t(0x90);
            address_labels(
                &names,
                &BTreeMap::from([(feed, tokens.iter().map(|b| t(*b)).collect::<BTreeSet<_>>())]),
            )
            .remove(&format!("0x{feed:x}"))
        };
        assert_eq!(label(&[1]).as_deref(), Some("First"));
        assert_eq!(label(&[1, 2]).as_deref(), Some("First and Second"));
        assert_eq!(label(&[1, 2, 3]).as_deref(), Some("First and 2 others"));
        assert_eq!(label(&[1, 2, 3, 4]).as_deref(), Some("First and 3 others"));
    }
}
