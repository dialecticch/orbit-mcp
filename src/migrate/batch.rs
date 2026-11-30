//! Migration batch generation: snapshot + new-module state → Safe Tx-Builder batch JSON,
//! diff-based and dependency-ordered.
//!
//! Batch A: enableModule → feed routes → setAccountingCurrency → operators → guardians →
//! swapper targets → loss bps → cooldowns → bridge recipients → bridge loss caps → root (only
//! with an explicit new_root) → operating mode last. Batch B (staged, default):
//! `disableModule(prev, old)` alone, run after verify_setup passes against the new module.

use alloy::{
    primitives::{Address, B256, U256},
    providers::Provider,
};
use serde::Serialize;

use crate::{
    Error, Result,
    chain::{
        RootProvider,
        module::{IMakinaXModule, IOracleRegistry, ISafe},
    },
};

use super::ModuleSnapshot;

/// Safe's module linked-list sentinel (`address(0x1)`).
pub fn sentinel() -> Address {
    let mut b = [0u8; 20];
    b[19] = 1;
    Address::from(b)
}

// Tx-Builder batch construction lives in makinax (`makinax::ext::build_batch`, re-exported by
// `crate::owner_tx`); this module only assembles ordered call lists.
pub use makinax::ext::{OwnerCall, TxBuilderBatch, TxEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Batch A enables and configures the new module (old stays active); batch B disables
    /// the old one after verify_setup passes.
    Staged,
    /// One atomic batch for a one-shot cutover (disable last).
    Single,
}

impl Mode {
    pub fn parse(s: Option<&str>) -> Result<Self> {
        match s.unwrap_or("staged") {
            "staged" => Ok(Mode::Staged),
            "single" => Ok(Mode::Single),
            other => Err(Error::InvalidParams(format!(
                "mode `{other}` — use \"staged\" or \"single\""
            ))),
        }
    }
}

/// What the NEW module (and the Safe) already satisfy — the diff baseline.
#[derive(Debug, Clone, Default)]
pub struct NewModuleState {
    pub code_present: bool,
    pub new_enabled: bool,
    pub old_enabled: bool,
    /// Module preceding the OLD one in the Safe's linked list (sentinel when
    /// first) — resolved at generation time; can go STALE if modules change
    /// before signing.
    pub prev_module: Address,
    pub allowed_instr_root: B256,
    pub accounting_currency: Address,
    pub operating_mode: u8,
    pub max_position_increase_loss_bps: String,
    pub max_position_decrease_loss_bps: String,
    pub max_swap_loss_bps: String,
    pub instr_cooldown_s: Option<u64>,
    pub swap_cooldown_s: Option<u64>,
    pub bridge_cooldown_s: Option<u64>,
    pub operators: std::collections::BTreeSet<Address>,
    pub guardians: std::collections::BTreeSet<Address>,
    pub swappers: std::collections::BTreeMap<u16, (Address, Address)>,
    pub feed_routes_registered: std::collections::BTreeSet<Address>,
    pub recipients: std::collections::BTreeSet<(u64, Address)>,
    pub loss_caps: std::collections::BTreeMap<u16, u64>,
}

/// Read the diff baseline from chain. Reads target the NEW module except
/// `isModuleEnabled`/`getModulesPaginated` (Safe).
///
/// Candidates are the union of the snapshot and the functional requirements, matching the
/// emission loops.
pub async fn read_new_module_state(
    provider: &RootProvider,
    snap: &ModuleSnapshot,
    new_module: Address,
    reqs: &FunctionalRequirements,
) -> Result<NewModuleState> {
    let mut st = NewModuleState::default();
    let code = provider
        .get_code_at(new_module)
        .await
        .map_err(|e| Error::Rpc(format!("eth_getCode({new_module:?}): {e}")))?;
    st.code_present = !code.is_empty();
    if !st.code_present {
        return Ok(st); // rails refuse before any further read
    }

    let safe = ISafe::new(snap.safe, provider);
    st.new_enabled = safe
        .isModuleEnabled(new_module)
        .call()
        .await
        .unwrap_or(false);
    st.old_enabled = safe
        .isModuleEnabled(snap.module)
        .call()
        .await
        .unwrap_or(false);
    st.prev_module = sentinel();
    if let Ok(page) = safe
        .getModulesPaginated(sentinel(), U256::from(100))
        .call()
        .await
    {
        // Linked-list order: prev of element i is element i-1 (sentinel for i=0).
        if let Some(idx) = page.array.iter().position(|m| *m == snap.module)
            && idx > 0
        {
            st.prev_module = page.array[idx - 1];
        }
    }

    let m = IMakinaXModule::new(new_module, provider);
    let oracle = IOracleRegistry::new(new_module, provider);
    // Factory `initialize` may have set these at deploy — read, don't assume.
    st.allowed_instr_root = m.allowedInstrRoot().call().await.unwrap_or_default();
    st.accounting_currency = m.accountingCurrency().call().await.unwrap_or_default();
    st.operating_mode = m.operatingMode().call().await.unwrap_or(0);
    st.max_position_increase_loss_bps = m
        .maxPositionIncreaseLossBps()
        .call()
        .await
        .map(|v| v.to_string())
        .unwrap_or_default();
    st.max_position_decrease_loss_bps = m
        .maxPositionDecreaseLossBps()
        .call()
        .await
        .map(|v| v.to_string())
        .unwrap_or_default();
    st.max_swap_loss_bps = m
        .maxSwapLossBps()
        .call()
        .await
        .map(|v| v.to_string())
        .unwrap_or_default();
    st.instr_cooldown_s = m
        .instrCooldownDuration()
        .call()
        .await
        .ok()
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    st.swap_cooldown_s = m
        .swapCooldownDuration()
        .call()
        .await
        .ok()
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    st.bridge_cooldown_s = m
        .bridgeCooldownDuration()
        .call()
        .await
        .ok()
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    let op_candidates: std::collections::BTreeSet<Address> = snap
        .operators
        .iter()
        .copied()
        .chain(reqs.operators.iter().copied())
        .collect();
    for op in op_candidates {
        if m.isOperator(op).call().await.unwrap_or(false) {
            st.operators.insert(op);
        }
    }
    let guard_candidates: std::collections::BTreeSet<Address> = snap
        .guardians
        .iter()
        .map(|g| g.address)
        .chain(reqs.guardians.iter().copied())
        .collect();
    for g in guard_candidates {
        if m.isGuardian(g).call().await.unwrap_or(false) {
            st.guardians.insert(g);
        }
    }
    let swapper_candidates: std::collections::BTreeSet<u16> = snap
        .swappers
        .iter()
        .map(|s| s.swapper_id)
        .chain(reqs.swapper_ids.iter().copied())
        .collect();
    for id in swapper_candidates {
        if let Ok(t) = m.getSwapperTargets(id).call().await
            && (t.approvalTarget != Address::ZERO || t.executionTarget != Address::ZERO)
        {
            st.swappers
                .insert(id, (t.approvalTarget, t.executionTarget));
        }
    }
    let token_candidates: std::collections::BTreeSet<Address> = snap
        .feed_routes
        .iter()
        .map(|f| f.token)
        .chain(reqs.tokens.iter().copied())
        .collect();
    for token in token_candidates {
        if oracle
            .isFeedRouteRegistered(token)
            .call()
            .await
            .unwrap_or(false)
        {
            st.feed_routes_registered.insert(token);
        }
    }
    for r in &snap.bridge_recipients {
        if m.isWhitelistedRecipient(U256::from(r.dest_chain_id), r.recipient)
            .call()
            .await
            .unwrap_or(false)
        {
            st.recipients.insert((r.dest_chain_id, r.recipient));
        }
    }
    let bridge_candidates: std::collections::BTreeSet<u16> = snap
        .bridge_loss_caps
        .iter()
        .map(|c| c.bridge_id)
        .chain(reqs.bridges.iter().copied())
        .collect();
    for id in bridge_candidates {
        if let Ok(bps) = m.getMaxBridgeLossBps(id).call().await {
            let bps = u64::try_from(bps).unwrap_or(u64::MAX);
            if bps > 0 {
                st.loss_caps.insert(id, bps);
            }
        }
    }
    Ok(st)
}

/// Generation options.
#[derive(Debug, Clone, Default)]
pub struct GenerateOpts {
    pub new_root: Option<B256>,
    /// Carry the OLD module's root unchanged, read live from `allowedInstrRoot()` at generation
    /// time (roots rotate). Requires a module-independent rootfile and the fork proof.
    pub carry_root: Option<B256>,
    /// Explicit acknowledgments to drop CARRIED entries, e.g. deliberately
    /// retiring a break-glass key. Formats: "operator:0x…", "guardian:0x…".
    pub drop: Vec<String>,
    /// Emit despite functional gaps (each still listed as a BLOCKING warning).
    pub allow_incomplete: bool,
}

/// What Orbit's reference connection says about a migration target (`new_module`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewModuleCheck {
    /// A module one of this network's known sources created for this Safe.
    Genuine,
    /// Every source answered, and none created it for this Safe.
    NotThisWallets,
    /// A read went unanswered, or no reference connection answered: unknown, never genuine.
    Unchecked(String),
    /// The network has no module source Orbit knows, so the question cannot be asked.
    NoSource,
}

/// The refusal for a `new_module` that is not a module of this Safe. Names no address.
pub const NEW_MODULE_NOT_THIS_WALLETS: &str = "The new module address isn't a Makina module created for this wallet, so Orbit won't migrate to it. Check the address.";
/// The refusal when the target could not be checked. A wait, not a verdict.
pub const NEW_MODULE_UNCHECKED: &str =
    "Orbit couldn't check the new module just now, so nothing was changed. Try again in a moment.";
/// The refusal on a network where Orbit has no module source to ask.
pub const NEW_MODULE_NO_SOURCE: &str =
    "Orbit can't check modules on this network, so it can't migrate to a new module here.";

impl NewModuleCheck {
    /// `Ok` for a genuine target; otherwise the refusal sentence and its code.
    pub fn refusal(&self) -> std::result::Result<(), (&'static str, &'static str)> {
        match self {
            NewModuleCheck::Genuine => Ok(()),
            NewModuleCheck::NotThisWallets => {
                Err((NEW_MODULE_NOT_THIS_WALLETS, "new_module_not_this_wallets"))
            }
            NewModuleCheck::Unchecked(_) => Err((NEW_MODULE_UNCHECKED, "new_module_unchecked")),
            NewModuleCheck::NoSource => Err((NEW_MODULE_NO_SOURCE, "new_module_no_source")),
        }
    }
}

/// Every source a module on `chain_id` may genuinely come from: the chain's current source for
/// new modules, Orbit's provider, and the measured Makina factory.
pub fn new_module_sources(chain_id: u64) -> Vec<crate::chain::module_factory::ModuleSource> {
    use crate::chain::module_factory::{
        ModuleSource, module_source_for_chain, orbit_provider_source_for_chain,
    };
    let mut sources = Vec::new();
    for source in [
        module_source_for_chain(chain_id),
        orbit_provider_source_for_chain(chain_id),
        ModuleSource::makina_for_chain(chain_id),
    ]
    .into_iter()
    .flatten()
    {
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

/// Whether `new_module` is a genuine module of `safe`
/// ([`crate::chain::module_factory::module_is_genuine`]) by any of the chain's sources, read on
/// `reference`. A contract passes a fork simulation by mimicking a module; it cannot make the
/// factory or the provider vouch for it.
pub async fn check_new_module_on(
    reference: Option<&RootProvider>,
    chain: &str,
    new_module: Address,
    safe: Address,
) -> NewModuleCheck {
    let sources = crate::chain::chain_id_for(chain)
        .map(new_module_sources)
        .unwrap_or_default();
    if sources.is_empty() {
        return NewModuleCheck::NoSource;
    }
    let Some(reference) = reference else {
        return NewModuleCheck::Unchecked("no reference connection answered".into());
    };
    // No code on the reference yet (a module created moments ago): unknown, not a no.
    match reference.get_code_at(new_module).await {
        Err(e) => return NewModuleCheck::Unchecked(format!("could not read code: {e}")),
        Ok(code) if code.is_empty() => {
            return NewModuleCheck::Unchecked("the reference connection sees no contract".into());
        }
        Ok(_) => {}
    }
    let mut unread = None;
    for source in &sources {
        match crate::chain::module_factory::module_is_genuine(reference, new_module, safe, source)
            .await
        {
            Ok(true) => return NewModuleCheck::Genuine,
            Ok(false) => {}
            Err(why) => unread = Some(why),
        }
    }
    match unread {
        Some(why) => NewModuleCheck::Unchecked(why),
        None => NewModuleCheck::NotThisWallets,
    }
}

/// How long the migration target's check may take before it counts as unanswered.
const NEW_MODULE_CHECK_BOUND: std::time::Duration = std::time::Duration::from_secs(20);

/// [`check_new_module_on`] on `reference`, which the caller takes from Orbit's built-in reference
/// connections (never the configured connection), with whether the Safe has the module switched
/// on there (`None`: not answered, or the target is not genuine).
pub async fn check_new_module(
    reference: Option<&RootProvider>,
    chain: &str,
    new_module: Address,
    safe: Address,
) -> (NewModuleCheck, Option<bool>) {
    let reads = async {
        let check = check_new_module_on(reference, chain, new_module, safe).await;
        let enabled = match (&check, reference) {
            (NewModuleCheck::Genuine, Some(reference)) => ISafe::new(safe, reference)
                .isModuleEnabled(new_module)
                .call()
                .await
                .ok(),
            _ => None,
        };
        (check, enabled)
    };
    tokio::time::timeout(NEW_MODULE_CHECK_BOUND, reads)
        .await
        .unwrap_or_else(|_| {
            (
                NewModuleCheck::Unchecked("the reference connection took too long".into()),
                None,
            )
        })
}

/// What the machine functionally needs on the new module, computed from the loaded rootfile,
/// installed packages and machine config, independently of the snapshot.
#[derive(Debug, Clone, Default)]
pub struct FunctionalRequirements {
    /// Tokens needing feed routes: rootfile affected+position tokens ∪
    /// package-declared feed-route tokens ∪ the accounting currency.
    pub tokens: std::collections::BTreeSet<Address>,
    /// Swapper ids referenced by config/packages.
    pub swapper_ids: std::collections::BTreeSet<u16>,
    /// Bridge ids the machine uses (config intents ∪ package bridges ∪
    /// old-module loss caps).
    pub bridges: std::collections::BTreeSet<u16>,
    /// Operators/guardians the machine needs (config ∪ old module).
    pub operators: std::collections::BTreeSet<Address>,
    pub guardians: std::collections::BTreeSet<Address>,
}

fn drop_ack(drop: &[String], kind: &str, addr: Address) -> bool {
    let needle = format!("{kind}:{addr:?}").to_ascii_lowercase();
    drop.iter().any(|d| d.to_ascii_lowercase() == needle)
}

/// The functional-completeness gate: the new module's current state plus the emitted calls
/// must satisfy every known requirement. Checked over the structural call list, independent
/// of the emission loops.
fn functional_gaps(
    snap: &ModuleSnapshot,
    st: &NewModuleState,
    calls: &[OwnerCall],
    reqs: &FunctionalRequirements,
    drop: &[String],
) -> Vec<String> {
    use std::collections::BTreeSet;
    let mut gaps = Vec::new();
    let arg = |c: &OwnerCall, i: usize| c.args.get(i).cloned().unwrap_or_default();
    let addr_arg = |c: &OwnerCall, i: usize| arg(c, i).parse::<Address>().ok();

    // Coverage sets from the EMITTED calls.
    let mut routes: BTreeSet<Address> = st.feed_routes_registered.clone();
    let mut acct_set = st.accounting_currency;
    let mut operators: BTreeSet<Address> = st.operators.clone();
    let mut guardians: BTreeSet<Address> = st.guardians.clone();
    let mut swappers: BTreeSet<u16> = st.swappers.keys().copied().collect();
    let mut recipients = st.recipients.len();
    let mut caps: BTreeSet<u16> = st
        .loss_caps
        .iter()
        .filter(|(_, b)| **b > 0)
        .map(|(id, _)| *id)
        .collect();
    for c in calls {
        match c.sig.as_str() {
            "setFeedRoute(address,address,uint256,address,uint256)" => {
                routes.extend(addr_arg(c, 0));
            }
            "setAccountingCurrency(address)" => {
                if let Some(a) = addr_arg(c, 0) {
                    acct_set = a;
                }
            }
            "addOperator(address)" => {
                operators.extend(addr_arg(c, 0));
            }
            "addGuardian(address)" => {
                guardians.extend(addr_arg(c, 0));
            }
            "setSwapperTargets(uint16,address,address)" => {
                if let Ok(id) = arg(c, 0).parse::<u16>() {
                    swappers.insert(id);
                }
            }
            "addRecipient(uint256,address)" => recipients += 1,
            "setMaxBridgeLossBps(uint16,uint256)" => {
                if let (Ok(id), Ok(bps)) = (arg(c, 0).parse::<u16>(), arg(c, 1).parse::<u64>())
                    && bps > 0
                {
                    caps.insert(id);
                }
            }
            _ => {}
        }
    }

    // Accounting currency + its route.
    let acct = snap.scalars.accounting_currency;
    if acct != Address::ZERO {
        if acct_set != acct {
            gaps.push(format!(
                "accounting currency {acct:?} is neither set on the new module nor in the batch"
            ));
        }
        if !routes.contains(&acct) {
            gaps.push(format!("feed route for the ACCOUNTING CURRENCY {acct:?} is missing — setAccountingCurrency reverts without it and nothing can be valued"));
        }
    }
    // Feed routes for every required token.
    for token in &reqs.tokens {
        if !routes.contains(token) {
            gaps.push(format!("feed route for {token:?} (required by rootfile/packages) is neither on the new module nor in the batch — valuation for it would revert"));
        }
    }
    // Swapper targets.
    for id in &reqs.swapper_ids {
        if !swappers.contains(id) {
            gaps.push(format!("swapper id {id} (configured/required) has no targets on the new module and none in the batch — swaps via it would revert"));
        }
    }
    // ALL carried + required operators/guardians (drop needs explicit ack).
    let mut want_ops: BTreeSet<Address> = reqs.operators.clone();
    want_ops.extend(snap.operators.iter().copied());
    for op in want_ops {
        if operators.contains(&op) {
            continue;
        }
        if drop_ack(drop, "operator", op) {
            continue;
        }
        gaps.push(format!("operator {op:?} (carried from the old module/config) is missing — pass drop=[\"operator:{op:?}\"] ONLY if you are deliberately retiring it"));
    }
    let mut want_guards: BTreeSet<Address> = reqs.guardians.clone();
    want_guards.extend(snap.guardians.iter().map(|g| g.address));
    for g in want_guards {
        if guardians.contains(&g) {
            continue;
        }
        if drop_ack(drop, "guardian", g) {
            continue;
        }
        gaps.push(format!("guardian {g:?} (carried from the old module/config) is missing — pass drop=[\"guardian:{g:?}\"] ONLY if you are deliberately retiring it"));
    }
    // Bridges: recipient + NONZERO loss cap per configured bridge (a
    // cooldown alone is not bridge config).
    let mut want_bridges: BTreeSet<u16> = reqs.bridges.clone();
    want_bridges.extend(snap.bridge_loss_caps.iter().map(|c| c.bridge_id));
    for id in &want_bridges {
        if !caps.contains(id) {
            gaps.push(format!("bridge {id}: no NONZERO loss cap on the new module or in the batch — bridge sends would be uncapped/refused"));
        }
    }
    if !want_bridges.is_empty() && recipients == 0 {
        gaps.push("bridging is configured but NO whitelisted recipient is on the new module or in the batch (a cooldown/loss-cap alone is not bridge config) — likely an export gap: recipients have no on-chain enumerator".into());
    }
    gaps
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrationPlan {
    pub batch_a: TxBuilderBatch,
    /// Staged mode only: `disableModule` alone — run after verify_setup
    /// passes against the new module. Rollback = don't run it.
    pub batch_b: Option<TxBuilderBatch>,
    /// Call-by-call, with the SOURCE of every parameter value.
    pub summary: Vec<String>,
    pub warnings: Vec<String>,
    pub nothing_to_do: bool,
}

fn push(
    calls: &mut Vec<OwnerCall>,
    to: Address,
    sig: &'static str,
    args: Vec<String>,
    summary: String,
) {
    calls.push(OwnerCall {
        to,
        sig: sig.into(),
        args,
        summary,
    });
}

/// Pure generator: snapshot + baseline → dependency-ordered, diff-based plan.
pub fn generate(
    snap: &ModuleSnapshot,
    new_module: Address,
    st: &NewModuleState,
    mode: Mode,
    opts: &GenerateOpts,
    reqs: &FunctionalRequirements,
    now_ms: u64,
) -> Result<MigrationPlan> {
    let new_root = opts.new_root;
    let mut warnings: Vec<String> = Vec::new();
    let mut calls: Vec<OwnerCall> = Vec::new();
    // Full-disclosure ledger: everything not emitted (already-set omissions, explicit drops) is named.
    let mut omissions: Vec<String> = Vec::new();
    let zero = B256::ZERO;

    // 1. enableModule (Safe self-call) — skipped when already enabled.
    if !st.new_enabled {
        push(
            &mut calls,
            snap.safe,
            "enableModule(address)",
            vec![format!("{new_module:?}")],
            format!(
                "Safe.enableModule({new_module:?}) — activate the new module (old stays enabled for now)"
            ),
        );
    } else {
        omissions.push(format!(
            "[omitted] enableModule({new_module:?}) — already enabled on the Safe"
        ));
    }
    // 2. Feed routes FIRST (setAccountingCurrency reverts without the
    //    currency's route).
    for f in &snap.feed_routes {
        if st.feed_routes_registered.contains(&f.token) {
            omissions.push(format!("[omitted] setFeedRoute({:?}, …) — already registered on the new module (initialize or earlier run)", f.token));
            continue;
        }
        // Every route here carries on-chain or package provenance (export refuses invented
        // tolerances); the emission boundary still checks the value, e.g. a zero tolerance.
        let route = super::types::FeedRouteArgs {
            token: f.token,
            feed1: f.feed1,
            staleness1_s: f.staleness1_s,
            feed2: f.feed2,
            staleness2_s: f.staleness2_s,
        };
        let fatal = route.unemittable_legs();
        if !fatal.is_empty() {
            omissions.push(format!(
                "[REFUSED] setFeedRoute({:?}, …) — {} (staleness source: {})",
                f.token,
                fatal.join("; "),
                f.staleness_source
            ));
            continue;
        }
        for warn in route.implausible_legs() {
            warnings.push(format!("feed route {:?}: {warn}", f.token));
        }
        push(
            &mut calls,
            new_module,
            "setFeedRoute(address,address,uint256,address,uint256)",
            vec![
                format!("{:?}", f.token),
                format!("{:?}", f.feed1),
                f.staleness1_s.to_string(),
                format!("{:?}", f.feed2),
                f.staleness2_s.to_string(),
            ],
            format!(
                "setFeedRoute({:?}, {:?}, {}s, {:?}, {}s) — from old module (staleness source: {})",
                f.token, f.feed1, f.staleness1_s, f.feed2, f.staleness2_s, f.staleness_source
            ),
        );
    }
    // 3. Accounting currency (after its route).
    if snap.scalars.accounting_currency != Address::ZERO
        && st.accounting_currency == snap.scalars.accounting_currency
    {
        omissions.push(format!(
            "[omitted] setAccountingCurrency({:?}) — already set on the new module",
            snap.scalars.accounting_currency
        ));
    }
    if snap.scalars.accounting_currency != Address::ZERO
        && st.accounting_currency != snap.scalars.accounting_currency
    {
        push(
            &mut calls,
            new_module,
            "setAccountingCurrency(address)",
            vec![format!("{:?}", snap.scalars.accounting_currency)],
            format!(
                "setAccountingCurrency({:?}) — from old module (must FOLLOW its feed route)",
                snap.scalars.accounting_currency
            ),
        );
    }
    // 4. Operators / 5. Guardians — the emission loops cover the same union the completeness
    // gate checks (exported ∪ config/runtime-required).
    let op_sources: Vec<(Address, &str)> = snap
        .operators
        .iter()
        .map(|op| (*op, "event-scanned + getter-verified on old module"))
        .chain(
            reqs.operators
                .iter()
                .filter(|op| !snap.operators.contains(op))
                .map(|op| {
                    (
                        *op,
                        "required by machine config/runtime (not in the old module's exported set)",
                    )
                }),
        )
        .collect();
    for (op, source) in op_sources {
        if st.operators.contains(&op) {
            omissions.push(format!(
                "[omitted] addOperator({op:?}) — already an operator on the new module"
            ));
        } else if drop_ack(&opts.drop, "operator", op) {
            omissions.push(format!("[DROPPED by explicit acknowledgment] operator {op:?} — NOT carried to the new module"));
        } else {
            push(
                &mut calls,
                new_module,
                "addOperator(address)",
                vec![format!("{op:?}")],
                format!("addOperator({op:?}) — {source}"),
            );
        }
    }
    let guard_sources: Vec<(Address, String)> = snap
        .guardians
        .iter()
        .map(|g| (g.address, format!("source: {}", g.source)))
        .chain(
            reqs.guardians
                .iter()
                .filter(|g| !snap.guardians.iter().any(|sg| sg.address == **g))
                .map(|g| {
                    (
                        *g,
                        "required by machine config/runtime (not in the old module's exported set)"
                            .into(),
                    )
                }),
        )
        .collect();
    for (g, source) in guard_sources {
        if st.guardians.contains(&g) {
            omissions.push(format!(
                "[omitted] addGuardian({g:?}) — already a guardian on the new module"
            ));
        } else if drop_ack(&opts.drop, "guardian", g) {
            omissions.push(format!("[DROPPED by explicit acknowledgment] guardian {g:?} — NOT carried to the new module"));
        } else {
            push(
                &mut calls,
                new_module,
                "addGuardian(address)",
                vec![format!("{g:?}")],
                format!("addGuardian({g:?}) — {source}"),
            );
        }
    }
    // 6. Swapper targets.
    for s in &snap.swappers {
        if st.swappers.get(&s.swapper_id) == Some(&(s.approval_target, s.execution_target)) {
            omissions.push(format!("[omitted] setSwapperTargets({}, …) — identical targets already set on the new module", s.swapper_id));
            continue;
        }
        push(
            &mut calls,
            new_module,
            "setSwapperTargets(uint16,address,address)",
            vec![
                s.swapper_id.to_string(),
                format!("{:?}", s.approval_target),
                format!("{:?}", s.execution_target),
            ],
            format!(
                "setSwapperTargets({}, {:?}, {:?}) — from old module",
                s.swapper_id, s.approval_target, s.execution_target
            ),
        );
    }
    // 7. Loss bps.
    for (sig, old_v, new_v, label) in [
        (
            "setMaxPositionIncreaseLossBps(uint256)",
            &snap.scalars.max_position_increase_loss_bps,
            &st.max_position_increase_loss_bps,
            "position-increase",
        ),
        (
            "setMaxPositionDecreaseLossBps(uint256)",
            &snap.scalars.max_position_decrease_loss_bps,
            &st.max_position_decrease_loss_bps,
            "position-decrease",
        ),
        (
            "setMaxSwapLossBps(uint256)",
            &snap.scalars.max_swap_loss_bps,
            &st.max_swap_loss_bps,
            "swap",
        ),
    ] {
        if !old_v.is_empty() && old_v != new_v {
            push(
                &mut calls,
                new_module,
                sig,
                vec![old_v.clone()],
                format!(
                    "{label} loss cap → {old_v} bps — from old module (new module currently has {new_v})",
                    new_v = if new_v.is_empty() {
                        "unreadable"
                    } else {
                        new_v
                    }
                ),
            );
        }
    }
    // 8. Cooldowns (only those the old module exposed).
    for (sig, old_v, new_v, label) in [
        (
            "setInstrCooldownDuration(uint256)",
            snap.scalars.instr_cooldown_s,
            st.instr_cooldown_s,
            "instruction",
        ),
        (
            "setSwapCooldownDuration(uint256)",
            snap.scalars.swap_cooldown_s,
            st.swap_cooldown_s,
            "swap",
        ),
        (
            "setBridgeCooldownDuration(uint256)",
            snap.scalars.bridge_cooldown_s,
            st.bridge_cooldown_s,
            "bridge",
        ),
    ] {
        if let Some(v) = old_v
            && new_v != Some(v)
        {
            push(
                &mut calls,
                new_module,
                sig,
                vec![v.to_string()],
                format!("{label} cooldown → {v}s — from old module"),
            );
        }
    }
    // 9. Bridge recipients + 10. loss caps.
    for r in &snap.bridge_recipients {
        if !st.recipients.contains(&(r.dest_chain_id, r.recipient)) {
            push(
                &mut calls,
                new_module,
                "addRecipient(uint256,address)",
                vec![r.dest_chain_id.to_string(), format!("{:?}", r.recipient)],
                format!(
                    "addRecipient(chain {}, {:?}) — source: {}",
                    r.dest_chain_id, r.recipient, r.source
                ),
            );
        }
    }
    for c in &snap.bridge_loss_caps {
        if st.loss_caps.get(&c.bridge_id) != Some(&c.bps) {
            push(
                &mut calls,
                new_module,
                "setMaxBridgeLossBps(uint16,uint256)",
                vec![c.bridge_id.to_string(), c.bps.to_string()],
                format!(
                    "setMaxBridgeLossBps(bridge {}, {} bps) — source: {}",
                    c.bridge_id, c.bps, c.source
                ),
            );
        }
    }
    // 11. Root — NEVER auto-copied. carry_root is the Part B path: the
    //     LIVE-read old-module root, valid only under the fork proof.
    if let Some(root) = opts.carry_root {
        if new_root.is_some() {
            return Err(Error::InvalidParams(
                "pass either new_root (re-transpile) or carry_root, not both".into(),
            ));
        }
        if st.allowed_instr_root != root {
            push(
                &mut calls,
                new_module,
                "setAllowedInstrRoot(bytes32)",
                vec![format!("{root:?}")],
                format!(
                    "setAllowedInstrRoot({root:?}) — CARRIED root, read LIVE from the old module at generation (module-independent rootfile); validity against this module VERSION is proven by the fork probes"
                ),
            );
        }
    }
    match if opts.carry_root.is_some() {
        None
    } else {
        new_root
    } {
        Some(root) => {
            if st.allowed_instr_root != root {
                push(
                    &mut calls,
                    new_module,
                    "setAllowedInstrRoot(bytes32)",
                    vec![format!("{root:?}")],
                    format!(
                        "setAllowedInstrRoot({root:?}) — EXPLICIT new_root input (re-transpiled for the new module)"
                    ),
                );
            }
            if root == snap.scalars.allowed_instr_root {
                warnings.push("new_root EQUALS the old module's root — only correct if the transpile output is genuinely address-independent for this caliber; double-check the re-transpile actually ran against the NEW module address".into());
            }
        }
        None if opts.carry_root.is_some() => {}
        None => {
            if st.allowed_instr_root == zero {
                warnings.push(format!(
                    "ROOT NOT INCLUDED: the merkle root may embed the module address inside instructions, so the old root ({:?}) is NOT valid for the new module. Re-transpile in the Safe app / composition API against the new module, then re-run generate_migration with new_root=<0x…> (or set it separately). The new module currently has NO root — nothing can execute until one is set.",
                    snap.scalars.allowed_instr_root
                ));
            } else {
                warnings.push("ROOT NOT INCLUDED (no new_root input): the new module already has a root set at deploy — verify it matches a re-transpile for the NEW module before relying on it".into());
            }
        }
    }
    // 12. Operating mode LAST.
    if st.operating_mode != snap.scalars.operating_mode {
        push(
            &mut calls,
            new_module,
            "setOperatingMode(uint8)",
            vec![snap.scalars.operating_mode.to_string()],
            format!(
                "setOperatingMode({}) [{}] — LAST: enter {} only after everything else is in place",
                snap.scalars.operating_mode,
                snap.scalars.operating_mode_label,
                snap.scalars.operating_mode_label
            ),
        );
    }

    // ── FUNCTIONAL-COMPLETENESS GATE ────
    let gaps = functional_gaps(snap, st, &calls, reqs, &opts.drop);
    if !gaps.is_empty() {
        if !opts.allow_incomplete {
            return Err(Error::Config(format!(
                "REFUSED — the batch would leave the module FUNCTIONALLY INCOMPLETE ({} gap(s)). An export-snapshot gap must surface here, not as a silently smaller batch. Gaps:\n- {}\nFix the inputs (re-run export_module_state, install the packages, pin config) or pass allow_incomplete=true to emit anyway (each gap becomes a BLOCKING warning).",
                gaps.len(),
                gaps.join("\n- ")
            )));
        }
        for g in &gaps {
            warnings.push(format!("BLOCKING (allow_incomplete): {g}"));
        }
    }

    // Report-only old-module state that does not carry.
    if snap.scalars.paused {
        warnings.push("old module is PAUSED — pause state does not carry to the new module; re-pause there if intended".into());
    }
    if snap.scalars.suspended_by_provider {
        warnings.push("old module is suspendedByProvider — the provider relationship is per-module and does NOT carry; coordinate with the provider before cutting over".into());
    }
    warnings.push("mandate/policy state is machine-keyed in Orbit and carries over — but health_check + verify_setup must pass against the NEW module before resuming execution".into());

    // ── assemble batches ────────────────────────────────────────────────────
    let disable_needed = st.old_enabled;
    let config_calls = !calls.is_empty();
    let nothing_to_do = !config_calls && !disable_needed && st.new_enabled;

    let mut summary: Vec<String> = Vec::new();
    for gap in snap.gaps.iter().chain(snap.package_gaps.iter()) {
        summary.push(format!("[snapshot] {gap}"));
    }
    // Staged batch B / single-mode tail: the disable call. The prev pointer must reflect the
    // list after batch A: Safe.enableModule prepends, so an old module at the head has the new
    // module as prev by disable time (GS103 otherwise).
    let disable_prev = if !st.new_enabled && st.prev_module == sentinel() {
        new_module
    } else {
        st.prev_module
    };
    let disable_call = || OwnerCall {
        to: snap.safe,
        sig: "disableModule(address,address)".into(),
        args: vec![format!("{disable_prev:?}"), format!("{:?}", snap.module)],
        summary: format!(
            "Safe.disableModule(prev={disable_prev:?}, old={:?}) — prev accounts for batch A's enableModule prepend; STALE if the Safe's module list changes between generation and signing",
            snap.module
        ),
    };
    let mut a_calls = calls;
    let mut b_calls: Vec<OwnerCall> = Vec::new();
    match (mode, disable_needed) {
        (Mode::Staged, true) => b_calls.push(disable_call()),
        (Mode::Single, true) => a_calls.push(disable_call()),
        (_, false) => {
            if !st.new_enabled || config_calls {
                warnings.push(
                    "old module is already disabled on the Safe — no disable step emitted".into(),
                );
            }
        }
    }
    let (batch_a, mut a_summary) = makinax::ext::build_batch(
        &format!("makina-migrate-{}-A", snap.machine),
        &format!(
            "Module migration for machine `{}` ({} → {new_module:?}), batch A: enable + configure. {}",
            snap.machine,
            snap.module,
            super::FUNDS_NEVER_MOVE
        ),
        snap.chain_id,
        snap.safe,
        now_ms,
        &a_calls,
    )?;
    a_summary = a_summary
        .into_iter()
        .map(|l| format!("[A{}", &l[1..]))
        .collect();
    summary.extend(a_summary);
    let batch_b = if b_calls.is_empty() {
        None
    } else {
        let (b, b_summary) = makinax::ext::build_batch(
            &format!("makina-migrate-{}-B", snap.machine),
            &format!(
                "Module migration for machine `{}`, batch B: disable the OLD module ({:?}). Run ONLY after verify_setup passes against the new module. Not running this batch is the rollback. {}",
                snap.machine,
                snap.module,
                super::FUNDS_NEVER_MOVE
            ),
            snap.chain_id,
            snap.safe,
            now_ms,
            &b_calls,
        )?;
        summary.extend(b_summary.into_iter().map(|l| format!("[B{}", &l[1..])));
        Some(b)
    };

    summary.extend(omissions);
    if nothing_to_do {
        summary.push("nothing to do: the new module is enabled, every exported value is already set, and the old module is already disabled".into());
    }

    Ok(MigrationPlan {
        batch_a,
        batch_b,
        summary,
        warnings,
        nothing_to_do,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::demo_snapshot;

    fn new_module() -> Address {
        "0x00000000000000000000000000000000000000AA"
            .parse()
            .unwrap()
    }

    /// Baseline where the new module is factory-fresh (nothing set, not
    /// enabled) and the old module is still enabled.
    fn fresh_state(snap: &ModuleSnapshot) -> NewModuleState {
        NewModuleState {
            code_present: true,
            new_enabled: false,
            old_enabled: true,
            prev_module: sentinel(),
            allowed_instr_root: B256::ZERO,
            operating_mode: 0,
            max_position_increase_loss_bps: "0".into(),
            max_position_decrease_loss_bps: "0".into(),
            max_swap_loss_bps: "0".into(),
            instr_cooldown_s: Some(0),
            ..Default::default()
        }
        .tap_none(snap)
    }

    trait Tap {
        fn tap_none(self, _snap: &ModuleSnapshot) -> Self;
    }
    impl Tap for NewModuleState {
        fn tap_none(self, _snap: &ModuleSnapshot) -> Self {
            self
        }
    }

    fn opts(new_root: Option<B256>) -> GenerateOpts {
        GenerateOpts {
            new_root,
            carry_root: None,
            drop: vec![],
            allow_incomplete: true,
        }
    }

    /// Requirements matching demo_snapshot exactly (no extra gaps).
    fn reqs_for(snap: &ModuleSnapshot) -> FunctionalRequirements {
        let mut r = FunctionalRequirements::default();
        r.tokens.insert(snap.scalars.accounting_currency);
        for f in &snap.feed_routes {
            r.tokens.insert(f.token);
        }
        r.swapper_ids
            .extend(snap.swappers.iter().map(|s| s.swapper_id));
        r.bridges
            .extend(snap.bridge_loss_caps.iter().map(|c| c.bridge_id));
        r.operators.extend(snap.operators.iter().copied());
        r.guardians.extend(snap.guardians.iter().map(|g| g.address));
        r
    }

    fn sigs_of(plan: &MigrationPlan) -> Vec<String> {
        // First 4 bytes of each tx's data identify the call.
        plan.batch_a
            .transactions()
            .iter()
            .map(|t| t.data[..10].to_string())
            .collect()
    }

    fn selector(sig: &str) -> String {
        // The first 4 bytes of any encoding of `sig` are its selector.
        let f = alloy::json_abi::Function::parse(sig).unwrap();
        format!("0x{}", alloy::hex::encode(f.selector()))
    }

    #[test]
    fn ordering_feed_routes_before_accounting_currency_mode_last() {
        let snap = demo_snapshot("demo", 100);
        let st = fresh_state(&snap);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let sigs = sigs_of(&plan);
        let pos = |sel: &str| sigs.iter().position(|s| s == sel);
        let enable = pos(&selector("enableModule(address)")).expect("enable present");
        let route = pos(&selector(
            "setFeedRoute(address,address,uint256,address,uint256)",
        ))
        .expect("routes present");
        let acct = pos(&selector("setAccountingCurrency(address)")).expect("acct present");
        let mode = pos(&selector("setOperatingMode(uint8)")).expect("mode present");
        assert!(enable < route, "enable first");
        assert!(
            route < acct,
            "feed routes MUST precede setAccountingCurrency"
        );
        assert_eq!(mode, sigs.len() - 1, "operating mode LAST");
        // Staged: no disableModule in batch A at all.
        assert!(pos(&selector("disableModule(address,address)")).is_none());
        let b = plan.batch_b.expect("staged has batch B");
        assert_eq!(b.transactions().len(), 1, "batch B is disableModule ALONE");
        assert!(
            b.transactions()[0]
                .data
                .starts_with(&selector("disableModule(address,address)"))
        );
        // Fresh migration + old module at the head: prev is the NEW module
        // (batch A's enableModule prepends it) — see the GS103 test below.
        assert_eq!(
            disable_prev_arg(&b.transactions()[0].data),
            format!("{:?}", new_module()).to_lowercase()
        );
    }

    /// First 32-byte arg word of disableModule calldata as a lowercase
    /// 0x-prefixed address ("0x" + chars 8..72 of the hex body, last 40).
    fn disable_prev_arg(data: &str) -> String {
        let body = data.trim_start_matches("0x");
        format!("0x{}", &body[8 + 24..8 + 64])
    }

    /// An operator required by machine config/runtime but absent from the old module's exported
    /// set is emitted by the generator, not only flagged by the completeness gate.
    #[test]
    fn required_config_operator_is_emitted_and_drop_requires_ack() {
        let snap = demo_snapshot("demo", 100);
        let st = fresh_state(&snap);
        let cfg_op: Address = "0x00000000000000000000000000000000000000DD"
            .parse()
            .unwrap();
        assert!(
            !snap.operators.contains(&cfg_op),
            "fixture sanity: config op not exported"
        );
        let mut reqs = reqs_for(&snap);
        reqs.operators.insert(cfg_op);
        let word = "00000000000000000000000000000000000000dd";

        // STRICT mode must succeed: the emission loop covers the union.
        let strict = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![],
            allow_incomplete: false,
        };
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &strict,
            &reqs,
            1_000,
        )
        .unwrap();
        assert!(
            plan.batch_a
                .transactions()
                .iter()
                .any(|t| t.data.starts_with(&selector("addOperator(address)"))
                    && t.data.contains(word)),
            "config-required operator must be emitted in batch A"
        );
        // Labeled by its true source, not as event-scanned from the old module.
        let label = plan
            .summary
            .iter()
            .find(|l| l.contains("addOperator") && l.to_lowercase().contains(word))
            .expect("summary line for the config operator");
        assert!(
            label.contains("config"),
            "labels the config/runtime source: {label}"
        );
        assert!(
            !label.contains("event-scanned"),
            "must not claim event provenance: {label}"
        );

        // Retiring it still demands the explicit ack…
        let dropped = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![format!("operator:{cfg_op:?}")],
            allow_incomplete: false,
        };
        let plan2 = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &dropped,
            &reqs,
            1_000,
        )
        .unwrap();
        assert!(
            !plan2
                .batch_a
                .transactions()
                .iter()
                .any(|t| t.data.starts_with(&selector("addOperator(address)"))
                    && t.data.contains(word)),
            "acknowledged drop must not emit the operator"
        );
        assert!(
            plan2
                .summary
                .iter()
                .any(|l| l.contains("DROPPED") && l.to_lowercase().contains(word)),
            "drop is disclosed in the summary"
        );
    }

    /// For a fresh migration, batch A's enableModule prepends the new module to the Safe's list,
    /// so batch B's prev for an old module at the head is the new module (a sentinel reverts with
    /// GS103).
    #[test]
    fn batch_b_prev_module_accounts_for_batch_a_enable() {
        let snap = demo_snapshot("demo", 100);

        // Fresh (new module not enabled) + old at head → prev = NEW module.
        let st = fresh_state(&snap);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let b = plan.batch_b.expect("staged has batch B");
        assert_eq!(
            disable_prev_arg(&b.transactions()[0].data),
            format!("{:?}", new_module()).to_lowercase(),
            "fresh migration: prev must be the post-enable head (the new module), not the sentinel"
        );

        // New module ALREADY enabled (idempotent re-run): batch A emits no
        // enableModule, so the chain-read pointer stands as-is.
        let mut st2 = fresh_state(&snap);
        st2.new_enabled = true;
        let plan2 = generate(
            &snap,
            new_module(),
            &st2,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let b2 = plan2.batch_b.expect("staged has batch B");
        assert_eq!(
            disable_prev_arg(&b2.transactions()[0].data),
            format!("{:?}", sentinel()).to_lowercase(),
            "already-enabled: chain-read prev stands"
        );

        // Old module NOT at the head: the prepend does not touch its prev.
        let deeper: Address = "0x00000000000000000000000000000000000000BB"
            .parse()
            .unwrap();
        let mut st3 = fresh_state(&snap);
        st3.prev_module = deeper;
        let plan3 = generate(
            &snap,
            new_module(),
            &st3,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let b3 = plan3.batch_b.expect("staged has batch B");
        assert_eq!(
            disable_prev_arg(&b3.transactions()[0].data),
            format!("{deeper:?}").to_lowercase(),
            "old module deeper in the list: prev unchanged"
        );

        // Single mode: enable and disable share a batch, enable still
        // executes first — same adjustment applies to the tail call.
        let st4 = fresh_state(&snap);
        let plan4 = generate(
            &snap,
            new_module(),
            &st4,
            Mode::Single,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let last = plan4.batch_a.transactions().last().unwrap();
        assert_eq!(
            disable_prev_arg(&last.data),
            format!("{:?}", new_module()).to_lowercase(),
            "single mode fresh migration: same prepend adjustment"
        );
    }

    #[test]
    fn diff_skips_values_already_set() {
        let snap = demo_snapshot("demo", 100);
        let mut st = fresh_state(&snap);
        // New module already has: the operator, one feed route, the accounting
        // currency, the swapper, matching loss caps except swap.
        st.operators.extend(snap.operators.iter().copied());
        st.feed_routes_registered.insert(snap.feed_routes[0].token);
        st.accounting_currency = snap.scalars.accounting_currency;
        st.swappers.insert(
            1,
            (
                snap.swappers[0].approval_target,
                snap.swappers[0].execution_target,
            ),
        );
        st.max_position_increase_loss_bps = snap.scalars.max_position_increase_loss_bps.clone();
        st.max_position_decrease_loss_bps = snap.scalars.max_position_decrease_loss_bps.clone();
        st.instr_cooldown_s = snap.scalars.instr_cooldown_s;
        st.guardians.insert(snap.guardians[0].address);
        st.recipients
            .insert((1, snap.bridge_recipients[0].recipient));
        st.loss_caps.insert(1, 50);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let sigs = sigs_of(&plan);
        assert!(
            !sigs.contains(&selector("addOperator(address)")),
            "already-set operator omitted"
        );
        assert!(!sigs.contains(&selector("setAccountingCurrency(address)")));
        assert!(!sigs.contains(&selector("setSwapperTargets(uint16,address,address)")));
        assert!(!sigs.contains(&selector("addGuardian(address)")));
        assert!(!sigs.contains(&selector("addRecipient(uint256,address)")));
        assert!(!sigs.contains(&selector("setMaxBridgeLossBps(uint16,uint256)")));
        assert!(!sigs.contains(&selector("setMaxPositionIncreaseLossBps(uint256)")));
        // Only ONE feed route remains (the WETH one) + swap loss + enable + mode.
        assert_eq!(
            sigs.iter().filter(|s| **s == selector("setFeedRoute(address,address,uint256,address,uint256)")).count(),
            1
        );
        assert!(
            sigs.contains(&selector("setMaxSwapLossBps(uint256)")),
            "differing value still emitted"
        );
    }

    #[test]
    fn empty_diff_nothing_to_do_no_enable_disable_spam() {
        let snap = demo_snapshot("demo", 100);
        let mut st = fresh_state(&snap);
        st.new_enabled = true;
        st.old_enabled = false; // batch B already ran
        st.allowed_instr_root = snap.scalars.allowed_instr_root;
        st.accounting_currency = snap.scalars.accounting_currency;
        st.operating_mode = snap.scalars.operating_mode;
        st.max_position_increase_loss_bps = snap.scalars.max_position_increase_loss_bps.clone();
        st.max_position_decrease_loss_bps = snap.scalars.max_position_decrease_loss_bps.clone();
        st.max_swap_loss_bps = snap.scalars.max_swap_loss_bps.clone();
        st.instr_cooldown_s = snap.scalars.instr_cooldown_s;
        st.operators.extend(snap.operators.iter().copied());
        st.guardians.insert(snap.guardians[0].address);
        st.swappers.insert(
            1,
            (
                snap.swappers[0].approval_target,
                snap.swappers[0].execution_target,
            ),
        );
        for f in &snap.feed_routes {
            st.feed_routes_registered.insert(f.token);
        }
        st.recipients
            .insert((1, snap.bridge_recipients[0].recipient));
        st.loss_caps.insert(1, 50);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        assert!(
            plan.nothing_to_do,
            "re-run after full application must be a no-op"
        );
        assert!(
            plan.batch_a.transactions().is_empty(),
            "no enable/config spam"
        );
        assert!(plan.batch_b.is_none(), "no disable spam");
    }

    #[test]
    fn single_mode_one_batch_disable_last() {
        let snap = demo_snapshot("demo", 100);
        let st = fresh_state(&snap);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Single,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        assert!(plan.batch_b.is_none());
        let last = plan.batch_a.transactions().last().unwrap();
        assert!(
            last.data
                .starts_with(&selector("disableModule(address,address)")),
            "disable LAST in single mode"
        );
    }

    #[test]
    fn root_included_only_with_new_root_never_copied() {
        let snap = demo_snapshot("demo", 100);
        let st = fresh_state(&snap);
        // Without new_root: excluded + loud warning; the OLD root never appears.
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let root_sel = selector("setAllowedInstrRoot(bytes32)");
        assert!(
            !sigs_of(&plan).contains(&root_sel),
            "no root call without new_root"
        );
        let old_root_hex = alloy::hex::encode(snap.scalars.allowed_instr_root);
        assert!(
            !plan
                .batch_a
                .transactions()
                .iter()
                .any(|t| t.data.contains(&old_root_hex)),
            "the OLD root must NEVER appear in any generated calldata"
        );
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("ROOT NOT INCLUDED")),
            "{:?}",
            plan.warnings
        );
        // With new_root: included.
        let new_root = B256::from([0x22; 32]);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(Some(new_root)),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        assert!(sigs_of(&plan).contains(&root_sel));
        assert!(
            plan.batch_a
                .transactions()
                .iter()
                .any(|t| t.data.contains(&alloy::hex::encode(new_root)))
        );
        // new_root == old root: allowed but warned.
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(Some(snap.scalars.allowed_instr_root)),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("EQUALS the old module's root"))
        );
    }

    /// A snapshot missing feed routes, swapper targets, accounting-currency coverage, an operator
    /// and the bridge recipient+cap makes the gate refuse, naming each gap.
    #[test]
    fn batch_a_incident_regression_refused_with_named_gaps() {
        let full = demo_snapshot("demo", 100);
        // Stripped snapshot: missing routes, swappers, operators and bridge config.
        let mut stripped = full.clone();
        stripped.feed_routes.clear();
        stripped.swappers.clear();
        stripped.scalars.accounting_currency = Address::ZERO;
        stripped.operators.clear(); // second operator (and first) missing
        stripped.bridge_recipients.clear();
        stripped.bridge_loss_caps.clear();
        // Requirements come from rootfile/packages/config — the FULL picture.
        let mut reqs = reqs_for(&full);
        let second_op: Address = "0x00000000000000000000000000000000000000B2"
            .parse()
            .unwrap();
        reqs.operators.insert(second_op);
        let st = fresh_state(&stripped);
        let strict = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![],
            allow_incomplete: false,
        };
        let err = generate(
            &stripped,
            new_module(),
            &st,
            Mode::Staged,
            &strict,
            &reqs,
            1_000,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("FUNCTIONALLY INCOMPLETE"), "{err}");
        for needle in [
            "feed route",   // routes missing
            "swapper id 1", // swapper targets missing
            "loss cap",     // bridge cap missing
        ] {
            assert!(err.contains(needle), "gap `{needle}` must be named: {err}");
        }
        // The second operator is not a gap: the emission loop covers config/runtime-required operators.
        assert!(
            !err.contains("0x00000000000000000000000000000000000000b2"),
            "{err}"
        );
        // The COMPLETE snapshot passes the gate strictly — and the
        // config-required second operator is emitted, not merely gated.
        let st = fresh_state(&full);
        let plan = generate(
            &full,
            new_module(),
            &st,
            Mode::Staged,
            &strict,
            &reqs,
            1_000,
        )
        .expect("complete batch passes the gate");
        assert!(
            plan.warnings.iter().all(|w| !w.contains("BLOCKING")),
            "{:?}",
            plan.warnings
        );
        assert!(
            plan.batch_a
                .transactions()
                .iter()
                .any(|t| t.data.starts_with(&selector("addOperator(address)"))
                    && t.data.contains("00000000000000000000000000000000000000b2")),
            "config-required operator emitted in the complete batch"
        );
    }

    #[test]
    fn dropping_a_carried_operator_requires_explicit_ack() {
        let snap = demo_snapshot("demo", 100);
        let op = snap.operators[0];
        // A required operator is never silently excluded: the emission loop covers it from reqs;
        // only an explicit drop acknowledgment excludes it (and is logged).
        let mut stripped = snap.clone();
        stripped.operators.clear();
        let mut reqs = reqs_for(&snap);
        reqs.operators.insert(op);
        let strict = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![],
            allow_incomplete: false,
        };
        let plan = generate(
            &stripped,
            new_module(),
            &fresh_state(&stripped),
            Mode::Staged,
            &strict,
            &reqs,
            1_000,
        )
        .expect("required operator auto-covered from reqs");
        assert!(
            sigs_of(&plan).contains(&selector("addOperator(address)")),
            "emitted despite the export gap"
        );
        // With the explicit ack, it is excluded and the drop is LOGGED.
        let ack = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![format!("operator:{op:?}")],
            allow_incomplete: false,
        };
        let plan = generate(
            &stripped,
            new_module(),
            &fresh_state(&stripped),
            Mode::Staged,
            &ack,
            &reqs,
            1_000,
        )
        .expect("explicit drop acknowledged");
        assert!(!sigs_of(&plan).contains(&selector("addOperator(address)")));
        assert!(
            plan.summary.iter().any(|l| l.contains("DROPPED")),
            "drop disclosed"
        );
    }

    #[test]
    fn bridge_cooldown_without_recipient_or_cap_is_a_named_gap() {
        let mut snap = demo_snapshot("demo", 100);
        // Old module had bridge cooldown + a cap entry, but export found no
        // recipient (no enumerator exists) — cooldown alone is not bridge config.
        snap.bridge_recipients.clear();
        snap.scalars.bridge_cooldown_s = Some(600);
        let reqs = reqs_for(&snap);
        let strict = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![],
            allow_incomplete: false,
        };
        let err = generate(
            &snap,
            new_module(),
            &fresh_state(&snap),
            Mode::Staged,
            &strict,
            &reqs,
            1_000,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("NO whitelisted recipient"), "{err}");
        assert!(err.contains("export gap"), "{err}");
    }

    /// The summary discloses every emitted call with its source, every already-set omission and snapshot gap.
    #[test]
    fn summary_contains_calls_sources_omissions_and_snapshot_gaps() {
        let mut snap = demo_snapshot("demo", 100);
        snap.gaps
            .push("TEST-GAP: something the export could not see".into());
        let mut st = fresh_state(&snap);
        st.operators.extend(snap.operators.iter().copied()); // → omission entry
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let joined = plan.summary.join("\n");
        assert!(
            joined.contains("[snapshot] TEST-GAP"),
            "snapshot gaps echoed: {joined}"
        );
        assert!(
            joined.contains("[omitted] addOperator"),
            "already-set omissions listed: {joined}"
        );
        assert!(
            joined.contains("staleness source: package:dialectic/usd-yield"),
            "per-call sources: {joined}"
        );
        // Every emitted tx has a summary line.
        let call_lines = plan.summary.iter().filter(|l| l.starts_with("[A")).count();
        assert_eq!(
            call_lines,
            plan.batch_a.transactions().len(),
            "one line per call"
        );
    }

    // ── Part B: root portability + carry_root ───────────────────────────────

    /// Scanner on real transpiled data: the module address is absent, while an address embedded
    /// in instruction state is found.
    #[tokio::test]
    async fn portability_scan_on_real_rootfile() {
        use crate::migrate::{RootPortability, root_portability};
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let module: Address = "0x5AfE00000000000000000000000000000000b001"
            .parse()
            .unwrap();
        assert_eq!(
            root_portability(&lib, module),
            RootPortability::Independent,
            "the live finding: the module address appears ZERO times"
        );
        // 0xe599… IS in the instruction state (a target contract) — the
        // scanner must find embedded addresses.
        let embedded: Address = "0xe599729C2EF323B5758211ee4908CF384Eb18E44"
            .parse()
            .unwrap();
        match root_portability(&lib, embedded) {
            RootPortability::EmbedsModule { occurrences } => assert!(occurrences > 0),
            other => panic!("embedded address must be detected, got {other:?}"),
        }
    }

    /// Roots rotate: the carried value is the LIVE-read root passed in, never
    /// the snapshot's cached one.
    #[test]
    fn carried_root_is_live_value_not_snapshot() {
        let snap = demo_snapshot("demo", 100); // snapshot root = 0x1111…
        let st = fresh_state(&snap);
        let live_root = B256::from([0x77; 32]); // rotated since the export
        let o = GenerateOpts {
            new_root: None,
            carry_root: Some(live_root),
            drop: vec![],
            allow_incomplete: true,
        };
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &o,
            &reqs_for(&snap),
            1_000,
        )
        .unwrap();
        let root_sel = selector("setAllowedInstrRoot(bytes32)");
        assert!(sigs_of(&plan).contains(&root_sel), "carried root included");
        let live_hex = alloy::hex::encode(live_root);
        let stale_hex = alloy::hex::encode(snap.scalars.allowed_instr_root);
        assert!(
            plan.batch_a
                .transactions()
                .iter()
                .any(|t| t.data.contains(&live_hex)),
            "the LIVE value wins"
        );
        assert!(
            !plan
                .batch_a
                .transactions()
                .iter()
                .any(|t| t.data.contains(&stale_hex)),
            "the snapshot's cached root must NOT appear"
        );
        assert!(
            plan.summary
                .iter()
                .any(|l| l.contains("CARRIED root, read LIVE")),
            "{:?}",
            plan.summary
        );
        assert!(
            !plan
                .warnings
                .iter()
                .any(|w| w.contains("ROOT NOT INCLUDED")),
            "no exclusion warning when carrying: {:?}",
            plan.warnings
        );
    }

    #[test]
    fn carry_and_new_root_mutually_exclusive() {
        let snap = demo_snapshot("demo", 100);
        let st = fresh_state(&snap);
        let o = GenerateOpts {
            new_root: Some(B256::from([0x22; 32])),
            carry_root: Some(B256::from([0x77; 32])),
            drop: vec![],
            allow_incomplete: true,
        };
        let err = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &o,
            &reqs_for(&snap),
            1_000,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("not both"), "{err}");
    }

    #[test]
    fn batch_json_schema_roundtrip() {
        let snap = demo_snapshot("demo", 100);
        let st = fresh_state(&snap);
        let plan = generate(
            &snap,
            new_module(),
            &st,
            Mode::Staged,
            &opts(None),
            &reqs_for(&snap),
            1_753_300_000_000,
        )
        .unwrap();
        let json = serde_json::to_value(&plan.batch_a).unwrap();
        // Exact Tx-Builder import field names (camelCase).
        assert_eq!(json["version"], "1.0");
        assert_eq!(json["chainId"], "8453");
        assert_eq!(json["createdAt"], 1_753_300_000_000u64);
        // Version field is pinned in owner_tx's own tests.
        assert!(
            json["meta"]["createdFromSafeAddress"]
                .as_str()
                .unwrap()
                .starts_with("0x")
        );
        assert!(
            json["meta"]["description"]
                .as_str()
                .unwrap()
                .contains("Funds never move")
        );
        for t in json["transactions"].as_array().unwrap() {
            assert!(t["to"].as_str().unwrap().starts_with("0x"));
            assert_eq!(t["value"], "0");
            assert!(t["data"].as_str().unwrap().starts_with("0x"));
        }
        // Round-trip.
        let back: TxBuilderBatch = serde_json::from_value(json).unwrap();
        assert_eq!(back.transactions().len(), plan.batch_a.transactions().len());
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;
    use crate::migrate::demo_snapshot;

    /// The diff baseline point-checks the union of snapshot and functional-requirement
    /// candidates: a config-required operator already registered on the new module lands in
    /// `st.operators`, so generate() omits it.
    #[tokio::test]
    async fn read_state_point_checks_reqs_only_candidates() {
        use alloy::providers::ProviderBuilder;
        let mut snap = demo_snapshot("demo", 100);
        // Strip everything enumerable so the only candidates come from reqs.
        snap.operators.clear();
        snap.guardians.clear();
        snap.swappers.clear();
        snap.feed_routes.clear();
        snap.bridge_recipients.clear();
        snap.bridge_loss_caps.clear();
        let cfg_op: Address = "0x00000000000000000000000000000000000000DD"
            .parse()
            .unwrap();
        let mut reqs = FunctionalRequirements::default();
        reqs.operators.insert(cfg_op);

        let word_true = format!("0x{:0>64}", "1");
        let asserter = alloy::transports::mock::Asserter::new();
        // Read order: getCode, then isModuleEnabled x2 + getModulesPaginated
        // + root + acct + mode + 3 loss-bps + 3 cooldowns (12 reads, all
        // tolerated as failures/defaults) — then the operator point-check
        // must be TRUE.
        asserter.push_success(&"0x6001");
        for _ in 0..12 {
            asserter.push_failure_msg("nope");
        }
        asserter.push_success(&word_true); // isOperator(cfg_op) on the new module
        let provider = ProviderBuilder::new()
            .connect_mocked_client(asserter.clone())
            .erased();

        let st = read_new_module_state(
            &provider,
            &snap,
            "0x00000000000000000000000000000000000000AA"
                .parse()
                .unwrap(),
            &reqs,
        )
        .await
        .unwrap();
        assert!(
            st.operators.contains(&cfg_op),
            "reqs-only operator already on the new module must be in the baseline: {:?}",
            st.operators
        );
        // And generate() then OMITS it — the resumable path.
        let strict = GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![],
            allow_incomplete: true,
        };
        let plan = generate(
            &snap,
            "0x00000000000000000000000000000000000000AA"
                .parse()
                .unwrap(),
            &st,
            Mode::Staged,
            &strict,
            &reqs,
            1_000,
        )
        .unwrap();
        assert!(
            !plan
                .batch_a
                .transactions()
                .iter()
                .any(|t| t.data.contains("00000000000000000000000000000000000000dd")),
            "already-registered operator must NOT be re-emitted"
        );
        assert!(
            plan.summary
                .iter()
                .any(|l| l.contains("[omitted]") && l.to_lowercase().contains("dd")),
            "{:?}",
            plan.summary
        );
    }
}
