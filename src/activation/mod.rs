//! The generic activation-step runner.
//!
//! A package declares, in its signed manifest, a one-time step the operator
//! takes once the owner's root is active (`chains.<id>.activation_steps`,
//! [`crate::packages::activation_steps`]). The step is a leaf of that root,
//! fully bound: the operator supplies nothing. This module decides, from the
//! verified live library and the chain alone, whether a step is due, sends it
//! through the normal pipeline at most once per leaf, and records what
//! happened. It knows no protocol: the effect of a step is read by the
//! feature that uses it (`effect`), never claimed here.
//!
//! Rules:
//! - a leaf is sent automatically at most once (`sent` row in the ledger);
//! - nothing is sent while execution is paused;
//! - every `when` check must be true at the head block first;
//! - the sending key must be the operator the leaf names; a Hyperliquid
//!   signer step may instead name Orbit's separate Hyperliquid key (DIA-3417),
//!   still sent by the operator;
//! - an explicit retry of a sent leaf needs proof that a `when` check was
//!   false at the block before it landed (M−1), which is the only proof that
//!   the action was dropped for a missing precondition.
pub mod store;

use std::{collections::BTreeSet, path::Path, time::Duration};

use alloy::primitives::{Address, B256, keccak256};
use serde::Serialize;

use crate::{
    instructions::{Action, InstructionLibrary},
    packages::{
        activation_steps::{Declared, WHEN_VOCABULARY},
        registry::InstalledPackage,
    },
};
use store::{Record, Status};

/// What the runner says about a step's effect: it proves only "sent".
pub const EFFECT: &str = "reported by the feature that uses it";
/// The explicit retry refusal, word for word.
pub const ALREADY_SENT: &str = "Already sent once. If it isn't active, it was refused or removed; it needs your approval again.";
pub const NOT_IN_ROOT: &str = "This step isn't part of the permissions your Safe runs, so Orbit can't take it. It needs your approval in a permissions update.";
pub const STOPPED: &str =
    "You told Orbit to stop using this for your Safe, so it hasn't taken this step.";
pub const PAUSED: &str =
    "Orbit is paused for this Safe, so it hasn't taken this step. It runs once you resume Orbit.";
pub const NOT_THE_OPERATOR: &str = "This step was approved for a different Orbit wallet than the one that would send it, so nothing was sent. It needs your approval again.";
pub const NOT_FIXED: &str =
    "This step takes values when it runs, so Orbit won't take it. Nothing was sent.";
pub const RECORD_UNREADABLE: &str =
    "Orbit couldn't read what it recorded for this step, so nothing was sent.";
/// How long `after_setup` and `background` keep checking a precondition.
pub const WAIT: Duration = Duration::from_secs(30);

/// The run_quick_setup summary, with the step's label.
pub fn finishing_sentence(label: &str) -> String {
    format!("Orbit is finishing one more step for {label}. It needs nothing from you.")
}
pub fn waiting_sentence(label: &str) -> String {
    format!("Orbit finishes setting up {label} once your first deposit arrives.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Right after a first setup finalizes: waits up to [`WAIT`].
    AfterSetup,
    /// After a root update finalizes, off the caller's path.
    Background,
    /// `run_activation_steps`: one look, and the retry rule.
    Explicit,
}

/// keccak over the step's position, verb and the leaf's commands, state and
/// bitmap: the ledger key. A new root with different bound values (an
/// operator rotation) is a new digest, sent once in its turn.
pub fn leaf_digest(position_id: &str, verb: &str, a: &Action) -> B256 {
    let commands: Vec<String> = a
        .instruction
        .commands
        .iter()
        .map(|c| format!("{c:#x}"))
        .collect();
    let state: Vec<String> = a.instruction.state.iter().map(|s| s.to_string()).collect();
    keccak256(
        serde_jcs::to_vec(&(
            "activation-leaf-v1",
            position_id,
            verb,
            commands,
            state,
            a.instruction.bitmap.to_string(),
        ))
        .expect("leaf fields serialize"),
    )
}

/// Does this leaf name `who` in its fixed state? The identity rule: the
/// operator resolved into the leaf at compose must be the key that sends.
pub fn leaf_names(a: &Action, who: Address) -> bool {
    let word = who.into_word();
    a.instruction
        .state
        .iter()
        .any(|s| s.as_ref() == word.as_slice())
}

/// The identity rule: the operator sends, and the leaf names it. A Hyperliquid signer step names
/// the Safe's current Hyperliquid key instead, and is refused while there is none: the operator is
/// never registered there, and an older key would put back a wallet the owner replaced. A leaf
/// naming any other address is refused.
pub fn sender_fits(ctx: &Ctx<'_>, d: &Declared, a: &Action) -> bool {
    match (ctx.operator, ctx.signer) {
        (Some(op), Some(signer)) if op == signer => {
            if d.instruction_key == crate::perp_markets::SIGNER_KEY {
                ctx.hyperliquid_key.is_some_and(|key| leaf_names(a, key))
            } else {
                leaf_names(a, signer)
            }
        }
        _ => false,
    }
}

/// One declared step, as found in a library.
#[derive(Debug, Clone)]
pub enum Candidate<'a> {
    Live {
        declared: Declared,
        position_id: String,
        label: Option<String>,
        action: &'a Action,
        digest: B256,
    },
    /// Declared, but no leaf for it is in this library.
    NotInRoot { declared: Declared },
    /// More than one action for one position and verb: never guessed.
    Ambiguous {
        declared: Declared,
        position_id: String,
    },
}

/// Every step the installed packages declare on `chain_id`, located in `lib`.
pub fn candidates<'a>(
    installed: &[InstalledPackage],
    chain_id: u64,
    lib: &'a InstructionLibrary,
) -> Vec<Candidate<'a>> {
    let mut out = Vec::new();
    for d in crate::packages::activation_steps::declarations_for(installed, chain_id) {
        let Some(pkg) = installed.iter().find(|p| p.package_id == d.package_id) else {
            continue;
        };
        let positions: Vec<_> = pkg
            .manifest
            .chain_section(chain_id)
            .into_iter()
            .flat_map(|s| s.positions.iter())
            .filter(|p| p.instruction_key == d.instruction_key)
            .collect();
        let mut found = false;
        for p in positions {
            let actions: Vec<&Action> = lib
                .iter()
                .filter(|a| {
                    a.instruction.position_id.to_string() == p.position_id
                        && a.action == d.step.verb
                })
                .collect();
            match actions.as_slice() {
                [] => {}
                [a] => {
                    found = true;
                    out.push(Candidate::Live {
                        declared: d.clone(),
                        position_id: p.position_id.clone(),
                        label: p
                            .vars
                            .get("label")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        action: a,
                        digest: leaf_digest(&p.position_id, &d.step.verb, a),
                    });
                }
                _ => {
                    found = true;
                    out.push(Candidate::Ambiguous {
                        declared: d.clone(),
                        position_id: p.position_id.clone(),
                    });
                }
            }
        }
        if !found {
            out.push(Candidate::NotInRoot { declared: d });
        }
    }
    out
}

/// The chain and pipeline, as the runner sees them. Production: the tools
/// layer (`tools::activation_tools`). Tests: a script.
#[async_trait::async_trait]
pub trait Chain: std::marker::Send + Sync {
    async fn head(&self) -> Option<u64>;
    /// The raw return of one `eth_call` at a pinned block. `None`: unreadable.
    async fn call(&self, target: Address, data: Vec<u8>, block: u64) -> Option<Vec<u8>>;
    /// Is execution paused? An unreadable answer is "paused".
    fn paused(&self) -> bool;
    /// Send `action` (the library's qualified name) through simulate and
    /// execute with this idempotency key.
    async fn send(&self, action: &str, idempotency_key: &str) -> Sent;
    fn now_ms(&self) -> u64;
    /// Wait for about one block before looking again.
    async fn next_block(&self);
}

/// What one send did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// Its receipt succeeded at `block`.
    Landed { tx: B256, block: u64 },
    /// It was sent and did not succeed, or its outcome is unknown.
    Failed {
        tx: Option<B256>,
        block: Option<u64>,
        error: String,
    },
    /// Nothing was sent: the operator can't pay for gas.
    NoGas,
    /// Nothing was sent: the pipeline refused it (`reason`).
    Refused { reason: String },
}

/// Who and where.
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    pub state: &'a Path,
    pub safe: Address,
    pub chain_id: u64,
    /// The module: the target of a `when` check that names none.
    pub module: Address,
    /// The operator this machine is configured with.
    pub operator: Option<Address>,
    /// The address of the key that signs and sends.
    pub signer: Option<Address>,
    /// Orbit's separate Hyperliquid key (DIA-3417): a Hyperliquid signer step whose leaf names it
    /// is Orbit's own, like one naming the operator.
    pub hyperliquid_key: Option<Address>,
    /// Instruction keys the owner told Orbit to stop using for this Safe
    /// (supplied by the feature that owns the stop). Their steps never run.
    pub stopped: BTreeSet<String>,
}

/// One step's result, for a tool answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub package_id: String,
    pub instruction_key: String,
    pub verb: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<B256>,
    /// The owner's title for the step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The position label the run_quick_setup sentences name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `sent` | `already_sent` | `waiting_for_precondition` | `waiting_for_gas`
    /// | `paused` | `failed` | `refused` | `not_in_root`.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx: Option<B256>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub effect: &'static str,
}

impl Outcome {
    fn new(d: &Declared, position_id: Option<&str>, digest: Option<B256>) -> Self {
        Self {
            package_id: d.package_id.clone(),
            instruction_key: d.instruction_key.clone(),
            verb: d.step.verb.clone(),
            position_id: position_id.map(str::to_string),
            digest,
            title: d.text().map(|t| t.title.clone()),
            label: None,
            state: "refused",
            tx: None,
            block: None,
            reason: None,
            effect: EFFECT,
        }
    }
    fn with(mut self, state: &'static str, reason: Option<&str>) -> Self {
        self.state = state;
        self.reason = reason.map(str::to_string);
        self
    }
    /// The name the run_quick_setup sentences use.
    pub fn display_label(&self) -> String {
        self.label
            .clone()
            .or_else(|| self.title.clone())
            .unwrap_or_else(|| "this package".into())
    }
}

fn resolve_arg(arg: &str, ctx: &Ctx<'_>) -> Option<String> {
    match arg {
        "${config.caliber_address}" => Some(format!("{:#x}", ctx.safe)),
        "${config.operator_address}" => ctx.operator.map(|a| format!("{a:#x}")),
        a if a.contains("${") || WHEN_VOCABULARY.contains(&a) => None,
        a => Some(a.to_string()),
    }
}

/// `expect` against the first returned word: `true`, `false`, `nonzero` or
/// an exact decimal number or address. Anything else never matches.
pub fn matches_expect(expect: &str, ret: &[u8]) -> bool {
    let Some(word) = ret.get(..32) else {
        return false;
    };
    let nonzero = word.iter().any(|b| *b != 0);
    match expect.trim() {
        "true" => nonzero,
        "false" => !nonzero,
        "nonzero" => nonzero,
        exact => {
            if let Ok(n) = alloy::primitives::U256::from_str_radix(exact, 10) {
                alloy::primitives::U256::from_be_slice(word) == n
            } else if let Ok(a) = exact.parse::<Address>() {
                word[..12].iter().all(|b| *b == 0) && word[12..] == a.as_slice()[..]
            } else {
                false
            }
        }
    }
}

/// HyperEVM's read precompiles (`0x…0800` to `0x…08ff`) take the bare arguments: they have no
/// functions, so a selector in front makes the call fail.
fn is_l1_read(chain_id: u64, target: Address) -> bool {
    chain_id == crate::watchdog_hyperliquid::CHAIN_ID
        && target[..18].iter().all(|b| *b == 0)
        && target[18] == 0x08
}

/// Every `when` check of `d` at `block`: `Some(true)` when all hold,
/// `Some(false)` when one is false, `None` when one can't be read.
pub async fn when_holds(
    chain: &dyn Chain,
    ctx: &Ctx<'_>,
    d: &Declared,
    block: u64,
) -> Option<bool> {
    let mut all = true;
    for check in &d.step.when {
        let args: Option<Vec<String>> = check.args.iter().map(|a| resolve_arg(a, ctx)).collect();
        let target = check.target.unwrap_or(ctx.module);
        let mut data = crate::setup::dyn_call::encode_call(&check.fn_sig, &args?).ok()?;
        if is_l1_read(ctx.chain_id, target) {
            data.drain(..4);
        }
        let ret = chain.call(target, data, block).await?;
        if !matches_expect(check.expect.as_deref().unwrap_or("true"), &ret) {
            all = false;
        }
    }
    Some(all)
}

/// Was a `when` check false at `block` (and every check readable)? The proof
/// a sent action was dropped for a missing precondition.
pub async fn dropped_for_precondition(
    chain: &dyn Chain,
    ctx: &Ctx<'_>,
    d: &Declared,
    block: u64,
) -> bool {
    !d.step.when.is_empty() && when_holds(chain, ctx, d, block).await == Some(false)
}

/// Run every candidate step that is due. Never returns an error: each step's
/// result is an [`Outcome`], and nothing here blocks the caller beyond
/// [`WAIT`].
pub async fn run_due(
    ctx: &Ctx<'_>,
    chain: &dyn Chain,
    candidates: &[Candidate<'_>],
    mode: Mode,
) -> Vec<Outcome> {
    let mut out = Vec::new();
    for c in candidates {
        match c {
            Candidate::NotInRoot { declared } => {
                if mode == Mode::Explicit {
                    out.push(
                        Outcome::new(declared, None, None).with("not_in_root", Some(NOT_IN_ROOT)),
                    );
                }
            }
            Candidate::Ambiguous {
                declared,
                position_id,
            } => out.push(
                Outcome::new(declared, Some(position_id), None).with("refused", Some(NOT_FIXED)),
            ),
            Candidate::Live {
                declared,
                position_id,
                label,
                action,
                digest,
            } => {
                let mut o = run_one(ctx, chain, declared, position_id, action, *digest, mode).await;
                o.label = label.clone();
                out.push(o);
            }
        }
    }
    out
}

async fn run_one(
    ctx: &Ctx<'_>,
    chain: &dyn Chain,
    d: &Declared,
    position_id: &str,
    action: &Action,
    digest: B256,
    mode: Mode,
) -> Outcome {
    let base = Outcome::new(d, Some(position_id), Some(digest));
    let record = match store::load(ctx.state, ctx.safe, ctx.chain_id, digest) {
        Ok(r) => r,
        Err(_) => return base.with("refused", Some(RECORD_UNREADABLE)),
    };
    if !action.params.is_empty() {
        return base.with("refused", Some(NOT_FIXED));
    }
    match record.as_ref().map(|r| r.status) {
        Some(Status::Sent) => {
            let r = record.as_ref().expect("matched");
            if mode != Mode::Explicit {
                let mut o = base.with("already_sent", None);
                o.tx = r.tx;
                o.block = r.block;
                return o;
            }
            // The retry rule: only proof of a missing precondition at M−1.
            let allowed = match r.block {
                Some(m) if m > 0 => dropped_for_precondition(chain, ctx, d, m - 1).await,
                _ => false,
            };
            if !allowed {
                let mut o = base.with("already_sent", Some(ALREADY_SENT));
                o.tx = r.tx;
                o.block = r.block;
                return o;
            }
        }
        // A failed send is never re-sent by itself; the agent asks for it.
        Some(Status::Failed) if mode != Mode::Explicit => {
            let r = record.as_ref().expect("matched");
            let mut o = base.with("failed", r.error.as_deref());
            o.tx = r.tx;
            o.block = r.block;
            return o;
        }
        _ => {}
    }
    if ctx.stopped.contains(&d.instruction_key) {
        return base.with("paused", Some(STOPPED));
    }
    if chain.paused() {
        return base.with("paused", Some(PAUSED));
    }
    // The key that sends is the operator the leaf names, or, for the Hyperliquid signer step,
    // the operator sends a leaf naming Orbit's separate Hyperliquid key.
    if !sender_fits(ctx, d, action) {
        return base.with("refused", Some(NOT_THE_OPERATOR));
    }
    // Due only when every check holds at the head block.
    let started = chain.now_ms();
    let waits = mode != Mode::Explicit;
    loop {
        let holds = match chain.head().await {
            Some(h) => when_holds(chain, ctx, d, h).await,
            None => None,
        };
        if holds == Some(true) {
            break;
        }
        if !waits || chain.now_ms().saturating_sub(started) >= WAIT.as_millis() as u64 {
            let o = base.clone().with("waiting_for_precondition", None);
            let _ = write(ctx, d, position_id, action, digest, record.as_ref(), |r| {
                if r.status != Status::Sent {
                    r.status = Status::WaitingForPrecondition;
                }
            });
            return o;
        }
        chain.next_block().await;
    }
    let sends = record.as_ref().map_or(0, |r| r.sends);
    let key = if sends == 0 {
        format!("activation-{:x}-{digest:x}", ctx.safe)
    } else {
        format!("activation-{:x}-{digest:x}-{sends}", ctx.safe)
    };
    match chain.send(&action.qualified_name, &key).await {
        Sent::Landed { tx, block } => {
            let _ = write(ctx, d, position_id, action, digest, record.as_ref(), |r| {
                r.status = Status::Sent;
                r.tx = Some(tx);
                r.block = Some(block);
                r.error = None;
                r.sends += 1;
                r.effect_confirmed_at_ms = None;
            });
            let mut o = base.with("sent", None);
            o.tx = Some(tx);
            o.block = Some(block);
            o
        }
        Sent::Failed { tx, block, error } => {
            let _ = write(ctx, d, position_id, action, digest, record.as_ref(), |r| {
                r.status = Status::Failed;
                r.tx = tx;
                r.block = block;
                r.error = Some(error.clone());
                r.sends += 1;
            });
            let mut o = base.with("failed", Some(&error));
            o.tx = tx;
            o.block = block;
            o
        }
        Sent::NoGas => {
            let _ = write(ctx, d, position_id, action, digest, record.as_ref(), |r| {
                if r.status != Status::Sent {
                    r.status = Status::WaitingForGas;
                }
            });
            base.with("waiting_for_gas", None)
        }
        Sent::Refused { reason } => base.with("refused", Some(&reason)),
    }
}

fn write(
    ctx: &Ctx<'_>,
    d: &Declared,
    position_id: &str,
    action: &Action,
    digest: B256,
    existing: Option<&Record>,
    edit: impl FnOnce(&mut Record),
) -> crate::Result<()> {
    // Re-read: another run may have written since this one started.
    let current = store::load(ctx.state, ctx.safe, ctx.chain_id, digest)?;
    let mut r = current.or_else(|| existing.cloned()).unwrap_or(Record {
        digest,
        safe: ctx.safe,
        chain_id: ctx.chain_id,
        package_id: d.package_id.clone(),
        version: d.version.clone(),
        instruction_key: d.instruction_key.clone(),
        position_id: position_id.to_string(),
        verb: d.step.verb.clone(),
        action: action.qualified_name.clone(),
        status: Status::WaitingForPrecondition,
        tx: None,
        block: None,
        error: None,
        sends: 0,
        updated_at_ms: 0,
        effect_confirmed_at_ms: None,
    });
    edit(&mut r);
    r.updated_at_ms = ctx_now();
    store::save(ctx.state, &r)
}

/// The feature that uses a step found its effect already there, though Orbit never sent this leaf:
/// the key was registered another way. Recorded as done, so the leaf is never sent and leaves the
/// root at the next update. Returns whether anything was recorded.
pub fn already_in_effect(
    state: &Path,
    safe: Address,
    chain_id: u64,
    step: &Candidate<'_>,
    now_ms: u64,
) -> crate::Result<bool> {
    let Candidate::Live {
        declared,
        position_id,
        action,
        digest,
        ..
    } = step
    else {
        return Ok(false);
    };
    let before = store::load(state, safe, chain_id, *digest)?;
    if before.as_ref().is_some_and(|r| r.status == Status::Sent) {
        return Ok(false);
    }
    store::save(
        state,
        &Record {
            digest: *digest,
            safe,
            chain_id,
            package_id: declared.package_id.clone(),
            version: declared.version.clone(),
            instruction_key: declared.instruction_key.clone(),
            position_id: position_id.to_string(),
            verb: declared.step.verb.clone(),
            action: action.qualified_name.clone(),
            status: Status::Sent,
            tx: None,
            block: None,
            error: None,
            sends: before.map_or(0, |r| r.sends),
            updated_at_ms: now_ms,
            effect_confirmed_at_ms: Some(now_ms),
        },
    )?;
    Ok(true)
}

fn ctx_now() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// The ledger rows for the steps of `lib`, for status reads: each live
/// step's record (or none yet).
pub fn status_rows(
    state: &Path,
    safe: Address,
    chain_id: u64,
    installed: &[InstalledPackage],
    lib: &InstructionLibrary,
) -> Vec<serde_json::Value> {
    candidates(installed, chain_id, lib)
        .into_iter()
        .filter_map(|c| match c {
            Candidate::Live {
                declared,
                position_id,
                digest,
                ..
            } => {
                let record = store::load(state, safe, chain_id, digest);
                Some(serde_json::json!({
                    "package_id": declared.package_id,
                    "position_id": position_id,
                    "verb": declared.step.verb,
                    "title": declared.text().map(|t| t.title.clone()),
                    "digest": digest,
                    "state": match &record {
                        Ok(Some(r)) => r.status.as_str(),
                        Ok(None) => "not_started",
                        Err(_) => "unreadable",
                    },
                    "effect_confirmed": matches!(&record, Ok(Some(r)) if r.effect_confirmed_at_ms.is_some()),
                    "effect": EFFECT,
                }))
            }
            _ => None,
        })
        .collect()
}

/// What a composition does with package steps, generically:
/// - `declined`: packages whose steps the owner chose not to have; their
///   step positions are left out of what the composition adds, and any the
///   live root has are dropped;
/// - a step whose effect the feature that uses it has confirmed for the live
///   leaf leaves the root at this update, with no extra signature.
///
/// Returns the position ids to keep out of `add` and the ones to remove.
pub fn compose_changes(
    state: &Path,
    safe: Address,
    chain_id: u64,
    installed: &[InstalledPackage],
    existing: &[crate::compose::CaliberPosition],
    current: &InstructionLibrary,
    declined: &BTreeSet<String>,
) -> ComposeChanges {
    let declared = crate::packages::activation_steps::declarations_for(installed, chain_id);
    let mut changes = ComposeChanges::default();
    for d in &declared {
        let declined = declined.contains(&d.package_id);
        if declined {
            changes
                .exclude_keys
                .insert((d.source(), d.instruction_key.clone()));
        }
        for p in existing.iter().filter(|p| d.covers(p)) {
            let done = current
                .iter()
                .filter(|a| {
                    a.instruction.position_id.to_string() == p.position_id
                        && a.action == d.step.verb
                })
                .any(|a| {
                    store::load(
                        state,
                        safe,
                        chain_id,
                        leaf_digest(&p.position_id, &d.step.verb, a),
                    )
                    .ok()
                    .flatten()
                    .is_some_and(|r| r.effect_confirmed_at_ms.is_some())
                });
            if declined || done {
                changes.remove.insert(p.position_id.clone());
                changes
                    .exclude_keys
                    .insert((d.source(), d.instruction_key.clone()));
            }
        }
    }
    changes
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposeChanges {
    /// (source, instruction key) pairs kept out of what a composition adds.
    pub exclude_keys: BTreeSet<(String, String)>,
    /// Live positions this composition drops.
    pub remove: BTreeSet<String>,
}

impl ComposeChanges {
    /// Is `p` (a position about to be added) a step position kept out?
    pub fn excludes(&self, p: &crate::compose::CaliberPosition) -> bool {
        self.exclude_keys
            .iter()
            .any(|(source, key)| &p.instruction_key == key && p.sources().any(|s| s == source))
    }
}

#[cfg(test)]
mod tests;
