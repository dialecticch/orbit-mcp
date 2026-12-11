//! One typed state projection for combined module reviews and root requirements.
//! This module neither builds batches nor stores, signs, or broadcasts them.
// Used only by this file's `#[cfg(test)]` submodules via `use super::*`.
use super::*;
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use crate::owner_tx::OwnerCall;

/// A frozen postcondition, not proof of a transaction or owner approval. The
/// checkout record must bind this value to its exact simulated calls/receipt.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssertionSnapshot {
    pub before: Snapshot,
    pub after: State,
    selection: Selection,
    extra_feeds: Vec<Address>,
    changed_feed_tokens: Vec<Address>,
    roles_before: Vec<RoleObservation>,
    roles_after: Vec<RoleObservation>,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub review_ids: Vec<String>,
    pub before: Snapshot,
    pub after: State,
    /// Ordered module calls only. The root setter is inserted separately.
    pub calls: Vec<OwnerCall>,
    pub assertions: AssertionSnapshot,
    requirements: Vec<OwnerCall>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Operator,
    Guardian,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleObservation {
    role: Role,
    account: Address,
    enabled: bool,
}
#[derive(Clone, Debug)]
enum Change {
    Module(Edit, Option<Targets>),
    AccountingCurrency(Address),
    AddRole(Role, Address),
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Control(controls::Control),
    Feed(Address),
    Threshold(Address),
    Swapper(u16),
    BridgeLoss(u16),
    Recipient(String, Address),
    AccountingCurrency,
    Role(Role, Address),
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Assigned {
    Text(String),
    Feed(FeedRoute),
    Targets(Targets),
    Bool(bool),
    Address(Address),
}

fn address(raw: &str) -> Result<Address> {
    raw.parse()
        .map_err(|_| "Requirement address is invalid".into())
}
fn nonzero(raw: &str) -> Result<Address> {
    let a = address(raw)?;
    if a.is_zero() {
        return Err("Requirement address must be nonzero".into());
    }
    Ok(a)
}
fn number(raw: &str) -> Result<U256> {
    controls::uint(raw)
}
fn id16(raw: &str) -> Result<u16> {
    number(raw)?
        .try_into()
        .map_err(|_| "Requirement ID exceeds uint16".into())
}
fn seconds(raw: &str) -> Result<u64> {
    number(raw)?
        .try_into()
        .map_err(|_| "Requirement feed tolerance exceeds uint64".into())
}
fn argc(call: &OwnerCall, count: usize) -> Result<()> {
    if call.args.len() != count {
        return Err("Requirement argument count is invalid".into());
    }
    Ok(())
}

/// Exact signatures used by the owner requirement planner or typed settings
/// reviews. Unknown calls, token approvals, factory calls and root setters are
/// deliberately not projected by guessing which fields they might affect.
fn requirement(call: &OwnerCall, module: Address) -> Result<Change> {
    if call.to != module {
        return Err("Combined module requirement targets another contract".into());
    }
    let a = &call.args;
    let edit = match call.sig.as_str() {
        "setFeedRoute(address,address,uint256,address,uint256)" => {
            argc(call, 5)?;
            let second = address(&a[3])?;
            let second_seconds = seconds(&a[4])?;
            if second.is_zero() && second_seconds != 0 {
                return Err("Absent second feed must have zero tolerance".into());
            }
            Edit::SetFeed {
                token: nonzero(&a[0])?,
                first: FeedLeg {
                    feed: nonzero(&a[1])?,
                    staleness_seconds: seconds(&a[2])?,
                },
                second: (!second.is_zero()).then_some(FeedLeg {
                    feed: second,
                    staleness_seconds: second_seconds,
                }),
            }
        }
        "clearFeedRoute(address)" => {
            argc(call, 1)?;
            Edit::RemoveFeed {
                token: nonzero(&a[0])?,
            }
        }
        "setSwapperTargets(uint16,address,address)" => {
            argc(call, 3)?;
            let targets = Targets {
                approval: address(&a[1])?,
                execution: address(&a[2])?,
            };
            if targets.approval.is_zero() != targets.execution.is_zero() {
                return Err(
                    "Requirement swapper targets must both be set or both be cleared".into(),
                );
            }
            // No quote identity is invented for a package requirement. Its
            // explicit targets remain part of the owner-reviewed call.
            return Ok(Change::Module(
                Edit::RemoveSwapper { id: id16(&a[0])? },
                Some(targets),
            ));
        }
        "setMaxBridgeLossBps(uint16,uint256)" => {
            argc(call, 2)?;
            Edit::SetBridgeLoss {
                id: id16(&a[0])?,
                bps: id16(&a[1])?,
            }
        }
        "addRecipient(uint256,address)" | "removeRecipient(uint256,address)" => {
            argc(call, 2)?;
            Edit::SetBridgeRecipient {
                destination_chain_id: number(&a[0])?.to_string(),
                recipient: nonzero(&a[1])?,
                allowed: call.sig.starts_with("addRecipient"),
            }
        }
        "setAccountingCurrency(address)" => {
            argc(call, 1)?;
            return Ok(Change::AccountingCurrency(nonzero(&a[0])?));
        }
        "addOperator(address)" | "addGuardian(address)" => {
            argc(call, 1)?;
            return Ok(Change::AddRole(
                if call.sig.starts_with("addOperator") {
                    Role::Operator
                } else {
                    Role::Guardian
                },
                nonzero(&a[0])?,
            ));
        }
        signature => {
            let field = [
                controls::Control::PositionIncreaseLossBps,
                controls::Control::PositionDecreaseLossBps,
                controls::Control::SwapLossBps,
                controls::Control::InstructionCooldownSeconds,
                controls::Control::SwapCooldownSeconds,
                controls::Control::BridgeCooldownSeconds,
            ]
            .into_iter()
            .find(|f| f.setter() == signature)
            .ok_or("Unsupported module requirement; its postconditions cannot be verified")?;
            argc(call, 1)?;
            Edit::SetControl {
                field,
                value: number(&a[0])?.to_string(),
            }
        }
    };
    validate_shape(&edit)?;
    Ok(Change::Module(edit, None))
}

fn selection_for(change: &Change, selection: &mut Selection, extra: &mut Vec<Address>) {
    match change {
        Change::Module(edit, _) => {
            extra.extend(edit_feeds(edit));
            match edit {
                Edit::SetFeed { token, .. } | Edit::RemoveFeed { token } => {
                    selection.tokens.push(*token)
                }
                Edit::SetSwapper { id, .. } | Edit::RemoveSwapper { id } => {
                    selection.swapper_ids.push(*id)
                }
                Edit::SetBridgeLoss { id, .. } => selection.bridge_ids.push(*id),
                Edit::SetBridgeRecipient {
                    destination_chain_id,
                    recipient,
                    ..
                } => selection.bridge_recipients.push(controls::Recipient {
                    destination_chain_id: destination_chain_id.clone(),
                    recipient: *recipient,
                }),
                Edit::SetGuardian { guardian, .. } => selection.guardians.push(*guardian),
                _ => (),
            }
        }
        Change::AccountingCurrency(token) => selection.tokens.push(*token),
        Change::AddRole(..) => (),
    }
}
fn assignments(change: &Change) -> Result<Vec<(Key, Assigned)>> {
    Ok(match change {
        Change::AccountingCurrency(a) => vec![(Key::AccountingCurrency, Assigned::Address(*a))],
        Change::AddRole(role, a) => vec![(Key::Role(*role, *a), Assigned::Bool(true))],
        Change::Module(edit, targets) => match edit {
            Edit::SetControl { field, value } => {
                vec![(Key::Control(*field), Assigned::Text(value.clone()))]
            }
            Edit::SetBridgeLoss { id, bps } => {
                vec![(Key::BridgeLoss(*id), Assigned::Text(bps.to_string()))]
            }
            Edit::SetBridgeRecipient {
                destination_chain_id,
                recipient,
                allowed,
            } => vec![(
                Key::Recipient(destination_chain_id.clone(), *recipient),
                Assigned::Bool(*allowed),
            )],
            Edit::SetGuardian {
                guardian,
                authorized,
            } => vec![(
                Key::Role(Role::Guardian, *guardian),
                Assigned::Bool(*authorized),
            )],
            Edit::SetFeed {
                token,
                first,
                second,
            } => {
                let mut v = vec![(
                    Key::Feed(*token),
                    Assigned::Feed(FeedRoute {
                        registered: true,
                        first: first.feed,
                        second: second.as_ref().map(|f| f.feed).unwrap_or(Address::ZERO),
                    }),
                )];
                v.extend(std::iter::once(first).chain(second.iter()).map(|f| {
                    (
                        Key::Threshold(f.feed),
                        Assigned::Text(f.staleness_seconds.to_string()),
                    )
                }));
                v
            }
            Edit::RemoveFeed { token } => vec![(
                Key::Feed(*token),
                Assigned::Feed(FeedRoute {
                    registered: false,
                    first: Address::ZERO,
                    second: Address::ZERO,
                }),
            )],
            Edit::SetSwapper { id, .. } | Edit::RemoveSwapper { id } => vec![(
                Key::Swapper(*id),
                Assigned::Targets(targets.clone().unwrap_or(Targets {
                    approval: Address::ZERO,
                    execution: Address::ZERO,
                })),
            )],
        },
    })
}
fn register_assignments(writes: &mut BTreeMap<Key, Assigned>, change: &Change) -> Result<()> {
    for (key, value) in assignments(change)? {
        if writes.get(&key).is_some_and(|v| *v != value) {
            return Err(
                "Combined settings contain conflicting writes to the same control, route, aggregator, swapper or bridge key".into()
            );
        }
        writes.insert(key, value);
    }
    Ok(())
}
fn apply(state: &State, change: &Change) -> Result<State> {
    match change {
        Change::Module(Edit::RemoveSwapper { id }, Some(targets)) => {
            let mut after = state.clone();
            after.swappers.insert(*id, targets.clone());
            Ok(after)
        }
        Change::Module(edit, targets) => match expected_state(state, edit, targets.clone()) {
            // Repeated identical writes and requirements already satisfied by
            // another review are safe to dedupe; all other validation remains.
            Err(e) if e == "These settings are already active" => Ok(state.clone()),
            result => result,
        },
        Change::AccountingCurrency(currency) => {
            let mut after = state.clone();
            after.accounting_currency = *currency;
            Ok(after)
        }
        Change::AddRole(..) => Ok(state.clone()),
    }
}
fn stage(call: &OwnerCall) -> u8 {
    match call.sig.split('(').next().unwrap_or("") {
        "setFeedRoute" | "clearFeedRoute" => 1,
        "setAccountingCurrency" => 2,
        "addOperator" => 3,
        // A guardian move adds the new one before it removes the old one.
        "addGuardian" => 4,
        "removeGuardian" => 5,
        "setSwapperTargets" => 6,
        "addRecipient" | "removeRecipient" => 8,
        "setMaxBridgeLossBps" => 9,
        _ => 7,
    }
}
fn same_calls(a: &[OwnerCall], b: &[OwnerCall]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.to == b.to && a.sig == b.sig && a.args == b.args)
}
/// Compare the exact reviewed inventory, not unrelated entries introduced by
/// the union. Global state and every previously read shared threshold remain.
fn subset_matches(current: &State, expected: &State) -> bool {
    let mut selected = current.clone();
    selected
        .feeds
        .retain(|key, _| expected.feeds.contains_key(key));
    selected
        .feed_thresholds_seconds
        .retain(|key, _| expected.feed_thresholds_seconds.contains_key(key));
    selected
        .swappers
        .retain(|key, _| expected.swappers.contains_key(key));
    if let (Some(c), Some(e)) = (&mut selected.controls, &expected.controls) {
        c.bridge_loss_bps
            .retain(|key, _| e.bridge_loss_bps.contains_key(key));
        c.bridge_recipients.retain(|r| {
            e.bridge_recipients
                .iter()
                .any(|v| v.recipient == r.recipient)
        });
        c.guardians
            .retain(|g| e.guardians.iter().any(|v| v.guardian == g.guardian));
    }
    selected == *expected
}
fn live_review(ctx: &PipelineCtx, machine: &str, id: &str) -> Result<Review> {
    let review = read_review(ctx, machine, id)?;
    if cancelled(ctx, id)? {
        return Err("A combined settings review was cancelled".into());
    }
    if review.created_at > now() || now().saturating_sub(review.created_at) > REVIEW_LIFETIME_S {
        return Err("A combined settings review expired".into());
    }
    Ok(review)
}
async fn read_roles(
    provider: &RootProvider,
    module: Address,
    block: u64,
    selected: &[(Role, Address)],
) -> Result<Vec<RoleObservation>> {
    let read = async {
        let module = IMakinaXModule::new(module, provider);
        let mut values = Vec::new();
        for (role, account) in selected {
            let enabled = match role {
                Role::Operator => module
                    .isOperator(*account)
                    .block(block.into())
                    .call()
                    .await
                    .map_err(|_| "Operator permission could not be verified")?,
                Role::Guardian => module
                    .isGuardian(*account)
                    .block(block.into())
                    .call()
                    .await
                    .map_err(|_| "Guardian permission could not be verified")?,
            };
            values.push(RoleObservation {
                role: *role,
                account: *account,
                enabled,
            });
        }
        Ok(values)
    };
    tokio::time::timeout(std::time::Duration::from_secs(25), read)
        .await
        .map_err(|_| "Role permission read timed out")?
}

/// Load durable reviews, validate fresh exact baselines and adapter targets,
/// and project known root requirements into a single union snapshot. Caller
/// owns the shared send lock/fork session and inserts the root setter itself.
pub async fn prepare(
    ctx: &PipelineCtx,
    machine: &str,
    review_ids: &[String],
    requirements: &[OwnerCall],
) -> Result<Plan> {
    // Root-only checkouts still need a complete fresh baseline; their caller
    // appends the root setter after this module plan has been prepared.
    if review_ids.len() > MAX_ITEMS || requirements.len() > 256 {
        return Err("Select a bounded set of module reviews or requirements".into());
    }
    let cfg = ctx.cfg(machine).map_err(|_| "Select a configured Safe")?;
    let mut ids = review_ids.to_vec();
    ids.sort();
    ids.dedup();
    let reviews: Vec<Review> = ids
        .iter()
        .map(|id| live_review(ctx, machine, id))
        .collect::<Result<_>>()?;
    let required: Vec<Change> = requirements
        .iter()
        .map(|c| requirement(c, cfg.module))
        .collect::<Result<_>>()?;
    // Checked again where the batch is frozen, for saved reviews and derived requirements alike.
    for edit in reviews
        .iter()
        .map(|r| &r.edit)
        .chain(required.iter().filter_map(|c| match c {
            Change::Module(edit, _) => Some(edit),
            _ => None,
        }))
    {
        super::refuse_held_bridge_recipient(ctx, edit)?;
    }
    let mut selection = Selection::default();
    let mut extra = Vec::new();
    for r in &reviews {
        selection.tokens.extend(&r.selection.tokens);
        selection.swapper_ids.extend(&r.selection.swapper_ids);
        selection.bridge_ids.extend(&r.selection.bridge_ids);
        selection
            .bridge_recipients
            .extend(r.selection.bridge_recipients.clone());
        selection.guardians.extend(&r.selection.guardians);
        extra.extend(r.before.state.feed_thresholds_seconds.keys());
        selection_for(
            &Change::Module(r.edit.clone(), None),
            &mut selection,
            &mut extra,
        );
    }
    for change in &required {
        selection_for(change, &mut selection, &mut extra);
    }
    let mut selection = bound_selection(ctx, machine, selection)?;
    extra.sort();
    extra.dedup();
    if extra.len() > MAX_ITEMS * 4 {
        return Err("Too many shared aggregator thresholds in checkout".into());
    }
    let before = inspect_inner(ctx, machine, &selection, &extra).await?;
    selection.tokens.extend(before.state.feeds.keys());
    let selection = clean_selection(selection)?;
    let mut changes = Vec::new();
    let mut calls = Vec::new();
    for review in &reviews {
        if review.before.inventory_complete && !before.inventory_complete {
            return Err("Complete active-feed inventory could not be revalidated".into());
        }
        if before.block < review.before.block
            || !subset_matches(&before.state, &review.before.state)
        {
            return Err("Settings changed since one of the combined reviews".into());
        }
        let validation = validate_edit(ctx, &before, &review.edit).await?;
        if expected_state(
            &review.before.state,
            &review.edit,
            validation.targets.clone(),
        )? != review.after
        {
            return Err("Verified review targets changed; prepare a new review".into());
        }
        if review.before.state == review.after {
            return Err("A selected settings review is already active".into());
        }
        changes.push(Change::Module(review.edit.clone(), validation.targets));
        calls.push(owner_call(review)?);
    }
    changes.extend(required);
    calls.extend_from_slice(requirements);
    let mut assignments = BTreeMap::new();
    let mut after = before.state.clone();
    for change in &changes {
        register_assignments(&mut assignments, change)?;
        after = apply(&after, change)?;
    }
    // A removal may not erase the final accounting currency even when that
    // currency is installed by a requirement in this same combined checkout.
    if changes.iter().any(|c| matches!(c, Change::Module(Edit::RemoveFeed { token }, _) if *token == after.accounting_currency)) {
        return Err("Combined checkout removes its final accounting-currency feed".into());
    }
    let mut roles = changes
        .iter()
        .filter_map(|c| {
            if let Change::AddRole(role, a) = c {
                Some((*role, *a))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    roles.sort();
    roles.dedup();
    let provider = ctx
        .providers
        .get(&before.chain)
        .map_err(|_| "RPC is unavailable")?;
    let roles_before = read_roles(provider, before.module, before.block, &roles).await?;
    let roles_after = roles
        .iter()
        .map(|(role, account)| RoleObservation {
            role: *role,
            account: *account,
            enabled: true,
        })
        .collect();
    // Exact encoded calls dedupe address spelling and retain the first summary.
    let mut seen = BTreeSet::new();
    let mut merged = Vec::new();
    for call in calls {
        let bytes = crate::setup::dyn_call::encode_call(&call.sig, &call.args)
            .map_err(|_| "Module requirement could not be encoded")?;
        if seen.insert((call.to, bytes.to_vec())) {
            merged.push(call);
        }
    }
    let mut calls = merged;
    calls.sort_by_key(stage);
    let mut changed_feed_tokens = changes
        .iter()
        .filter_map(|c| match c {
            Change::Module(Edit::SetFeed { token, .. }, _) => Some(*token),
            _ => None,
        })
        .collect::<Vec<_>>();
    // Shared aggregator tolerance edits also change the price validity of
    // every known route using that feed, not only the route being installed.
    let changed_aggregators = assignments
        .keys()
        .filter_map(|key| match key {
            Key::Threshold(feed)
                if before.state.feed_thresholds_seconds.get(feed)
                    != after.feed_thresholds_seconds.get(feed) =>
            {
                Some(*feed)
            }
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    changed_feed_tokens.extend(
        after
            .feeds
            .iter()
            .filter(|(_, route)| {
                route.registered
                    && (changed_aggregators.contains(&route.first)
                        || changed_aggregators.contains(&route.second))
            })
            .map(|(token, _)| *token),
    );
    if after.accounting_currency != before.state.accounting_currency {
        changed_feed_tokens.push(after.accounting_currency);
    }
    // Clearing/replacing a route does not erase the global tolerance of its
    // old aggregator. Keep those keys in the post-state read inventory.
    extra.extend(before.state.feed_thresholds_seconds.keys());
    extra.sort();
    extra.dedup();
    if extra.len() > MAX_ITEMS * 4 {
        return Err("Too many shared aggregator thresholds in checkout".into());
    }
    changed_feed_tokens.sort();
    changed_feed_tokens.dedup();
    let assertions = AssertionSnapshot {
        before: before.clone(),
        after: after.clone(),
        selection,
        extra_feeds: extra,
        changed_feed_tokens,
        roles_before,
        roles_after,
    };
    // Cancellation or expiry can occur while validation is awaiting adapters.
    for id in &ids {
        live_review(ctx, machine, id)?;
    }
    Ok(Plan {
        review_ids: ids,
        before,
        after,
        calls,
        assertions,
        requirements: requirements.to_vec(),
    })
}

/// Re-read live baselines and saved reviews after the combined fork simulation.
/// This never extends review expiry and never accepts the simulated after-state
/// as permission to overlook a concurrent live configuration change.
pub async fn revalidate(ctx: &PipelineCtx, machine: &str, plan: &Plan) -> Result<()> {
    plan_consistent(plan)?;
    let fresh = prepare(ctx, machine, &plan.review_ids, &plan.requirements).await?;
    if plan.before.inventory_complete && !fresh.before.inventory_complete {
        return Err("Complete active-feed inventory could not be revalidated".into());
    }
    if fresh.before.machine != plan.before.machine
        || fresh.before.safe != plan.before.safe
        || fresh.before.module != plan.before.module
        || fresh.before.chain != plan.before.chain
        || fresh.before.chain_id != plan.before.chain_id
        || fresh.before.state != plan.before.state
        || fresh.after != plan.after
        || !same_calls(&fresh.calls, &plan.calls)
        || serde_json::to_value(&fresh.assertions.roles_before).ok()
            != serde_json::to_value(&plan.assertions.roles_before).ok()
    {
        return Err("Combined module plan changed during simulation".into());
    }
    Ok(())
}
/// Current configured RPC preflight for a recovered immutable export. Frozen
/// same-fork assertions deliberately do not attempt a new historical scan.
/// The caller still owns draft/capture/nonce/expiry/source revalidation.
pub async fn revalidate_baseline_snapshot(
    ctx: &PipelineCtx,
    machine: &str,
    assertion: &AssertionSnapshot,
) -> Result<()> {
    revalidate_current_snapshot(
        ctx,
        machine,
        assertion,
        &assertion.before.state,
        &assertion.roles_before,
    )
    .await?;
    Ok(())
}
/// Re-enumerate the configured current chain for a saved checkout's status.
/// State equality is not transaction/receipt evidence; callers must separately
/// prove exact Safe execution before reporting completion.
pub async fn revalidate_post_snapshot(
    ctx: &PipelineCtx,
    machine: &str,
    assertion: &AssertionSnapshot,
    expected_root: Option<B256>,
) -> Result<()> {
    let mut expected = assertion.after.clone();
    if let Some(root) = expected_root {
        expected.root = root;
    }
    let block =
        revalidate_current_snapshot(ctx, machine, assertion, &expected, &assertion.roles_after)
            .await?;
    let provider = ctx
        .providers
        .get(&assertion.before.chain)
        .map_err(|_| "RPC is unavailable")?;
    let oracle = IOracleRegistry::new(assertion.before.module, provider);
    for token in &assertion.changed_feed_tokens {
        let price = oracle
            .getReferencePrice(*token)
            .block(block.into())
            .call()
            .await
            .map_err(|_| "Combined feed route could not price the token")?;
        if price.is_zero() {
            return Err("Combined feed route produced a zero price".into());
        }
    }
    Ok(())
}
async fn revalidate_current_snapshot(
    ctx: &PipelineCtx,
    machine: &str,
    assertion: &AssertionSnapshot,
    expected: &State,
    roles: &[RoleObservation],
) -> Result<u64> {
    let fresh = inspect_inner(ctx, machine, &assertion.selection, &assertion.extra_feeds).await?;
    let before = &assertion.before;
    if fresh.machine != before.machine
        || fresh.chain != before.chain
        || fresh.chain_id != before.chain_id
        || fresh.safe != before.safe
        || fresh.module != before.module
        || fresh.state != *expected
        || fresh.block < before.block
    {
        return Err("Frozen module state or scope changed".into());
    }
    if before.inventory_complete && !fresh.inventory_complete {
        return Err("Complete active-feed inventory could not be revalidated".into());
    }
    let keys = roles
        .iter()
        .map(|r| (r.role, r.account))
        .collect::<Vec<_>>();
    let provider = ctx
        .providers
        .get(&fresh.chain)
        .map_err(|_| "RPC is unavailable")?;
    if read_roles(provider, fresh.module, fresh.block, &keys).await? != roles {
        return Err("Frozen operator/guardian state changed".into());
    }
    Ok(fresh.block)
}

fn plan_consistent(plan: &Plan) -> Result<()> {
    if serde_json::to_value(&plan.before).ok() != serde_json::to_value(&plan.assertions.before).ok()
        || plan.after != plan.assertions.after
    {
        return Err("Combined module plan and assertions differ".into());
    }
    Ok(())
}
async fn assert_state(
    provider: &RootProvider,
    assertion: &AssertionSnapshot,
    expected: &State,
    roles: &[RoleObservation],
) -> Result<u64> {
    let s = &assertion.before;
    let (block, actual) = read_state(
        provider,
        s.chain_id,
        s.safe,
        s.module,
        &assertion.selection,
        &assertion.extra_feeds,
        crate::onboard::reference_reads::Tuning::default(),
    )
    .await?;
    if actual != *expected {
        return Err("Combined fork did not produce exactly the intended module state".into());
    }
    let keys = roles
        .iter()
        .map(|r| (r.role, r.account))
        .collect::<Vec<_>>();
    if read_roles(provider, s.module, block, &keys).await? != roles {
        return Err(
            "Combined fork did not produce the intended operator/guardian permissions".into(),
        );
    }
    Ok(block)
}
/// Run on the exact fork that will apply the single combined batch.
pub async fn assert_baseline_on_provider(provider: &RootProvider, plan: &Plan) -> Result<()> {
    plan_consistent(plan)?;
    assert_baseline_snapshot_on_provider(provider, &plan.assertions).await
}
/// Recheck the original complete baseline from a frozen review before export.
/// This does not validate review expiry, source references, Safe nonce or draft
/// identity; callers must independently revalidate those review bindings.
pub async fn assert_baseline_snapshot_on_provider(
    provider: &RootProvider,
    assertion: &AssertionSnapshot,
) -> Result<()> {
    assert_state(
        provider,
        assertion,
        &assertion.before.state,
        &assertion.roles_before,
    )
    .await?;
    Ok(())
}
pub async fn assert_on_provider(
    provider: &RootProvider,
    plan: &Plan,
    expected_root: Option<B256>,
) -> Result<()> {
    plan_consistent(plan)?;
    assert_snapshot_on_provider(provider, &plan.assertions, expected_root).await
}
/// Frozen state assertions remain usable after review expiry. A caller must
/// independently verify its exact receipt/transaction before claiming success.
pub async fn assert_snapshot_on_provider(
    provider: &RootProvider,
    assertion: &AssertionSnapshot,
    expected_root: Option<B256>,
) -> Result<()> {
    let mut expected = assertion.after.clone();
    if let Some(root) = expected_root {
        expected.root = root;
    }
    let block = assert_state(provider, assertion, &expected, &assertion.roles_after).await?;
    let oracle = IOracleRegistry::new(assertion.before.module, provider);
    for token in &assertion.changed_feed_tokens {
        let price = oracle
            .getReferencePrice(*token)
            .block(block.into())
            .call()
            .await
            .map_err(|_| "Combined feed route could not price the token")?;
        if price.is_zero() {
            return Err("Combined feed route produced a zero price".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod checkout_tests {
    use super::*;
    use alloy::{primitives::Bytes, sol_types::SolValue};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn state() -> State {
        let fields = [
            controls::Control::PositionIncreaseLossBps,
            controls::Control::PositionDecreaseLossBps,
            controls::Control::SwapLossBps,
            controls::Control::InstructionCooldownSeconds,
            controls::Control::SwapCooldownSeconds,
            controls::Control::BridgeCooldownSeconds,
        ];
        State {
            controls: Some(controls::ControlState {
                values: fields
                    .into_iter()
                    .map(|f| (f, Some(if f.is_bps() { "50" } else { "0" }.into())))
                    .collect(),
                bridge_loss_bps: BTreeMap::new(),
                bridge_recipients: vec![],
                guardians: vec![],
            }),
            module_code_hash: keccak256([0x60, 0x00]),
            owners: vec![Address::repeat_byte(1)],
            threshold: "1".into(),
            root: B256::repeat_byte(9),
            mode: 2,
            accounting_currency: Address::repeat_byte(4),
            feeds: BTreeMap::from([
                (
                    Address::repeat_byte(5),
                    FeedRoute {
                        registered: true,
                        first: Address::repeat_byte(6),
                        second: Address::ZERO,
                    },
                ),
                (
                    Address::repeat_byte(7),
                    FeedRoute {
                        registered: true,
                        first: Address::repeat_byte(6),
                        second: Address::ZERO,
                    },
                ),
            ]),
            feed_thresholds_seconds: BTreeMap::from([(Address::repeat_byte(6), "600".into())]),
            swappers: BTreeMap::new(),
        }
    }
    fn call(sig: &str, args: &[&str]) -> OwnerCall {
        OwnerCall {
            to: Address::repeat_byte(2),
            sig: sig.into(),
            args: args.iter().map(|s| (*s).into()).collect(),
            summary: "fixture requirement".into(),
        }
    }
    #[test]
    fn checkout_conflicts_are_per_exact_control_feed_threshold_swapper_and_bridge_key() {
        let feed = |token, seconds| {
            Change::Module(
                Edit::SetFeed {
                    token: Address::repeat_byte(token),
                    first: FeedLeg {
                        feed: Address::repeat_byte(6),
                        staleness_seconds: seconds,
                    },
                    second: None,
                },
                None,
            )
        };
        let mut writes = BTreeMap::new();
        register_assignments(&mut writes, &feed(5, 600)).unwrap();
        register_assignments(&mut writes, &feed(7, 600)).unwrap();
        assert!(
            register_assignments(&mut writes, &feed(8, 601)).is_err(),
            "shared aggregator tolerance conflicts across different tokens"
        );
        for (left, right) in [
            (
                Change::Module(
                    Edit::SetControl {
                        field: controls::Control::SwapLossBps,
                        value: "75".into(),
                    },
                    None,
                ),
                Change::Module(
                    Edit::SetControl {
                        field: controls::Control::SwapLossBps,
                        value: "80".into(),
                    },
                    None,
                ),
            ),
            (
                Change::Module(Edit::SetBridgeLoss { id: 2, bps: 5 }, None),
                Change::Module(Edit::SetBridgeLoss { id: 2, bps: 6 }, None),
            ),
            (
                Change::Module(
                    Edit::SetBridgeRecipient {
                        destination_chain_id: "8453".into(),
                        recipient: Address::repeat_byte(3),
                        allowed: true,
                    },
                    None,
                ),
                Change::Module(
                    Edit::SetBridgeRecipient {
                        destination_chain_id: "8453".into(),
                        recipient: Address::repeat_byte(3),
                        allowed: false,
                    },
                    None,
                ),
            ),
            (
                Change::Module(
                    Edit::RemoveSwapper { id: 2 },
                    Some(Targets {
                        approval: Address::repeat_byte(8),
                        execution: Address::repeat_byte(8),
                    }),
                ),
                Change::Module(Edit::RemoveSwapper { id: 2 }, None),
            ),
            (
                feed(5, 600),
                Change::Module(
                    Edit::RemoveFeed {
                        token: Address::repeat_byte(5),
                    },
                    None,
                ),
            ),
        ] {
            let mut writes = BTreeMap::new();
            register_assignments(&mut writes, &left).unwrap();
            register_assignments(&mut writes, &left).unwrap();
            assert!(register_assignments(&mut writes, &right).is_err());
        }
    }
    #[test]
    fn checkout_unknown_targets_signatures_and_noncanonical_values_refuse() {
        for item in [
            call(
                "approve(address,uint256)",
                &["0x0000000000000000000000000000000000000003", "1"],
            ),
            call("setAllowedInstrRoot(bytes32)", &["0x00"]),
            call(
                "enableModule(address)",
                &["0x0000000000000000000000000000000000000002"],
            ),
            call("setOperatingMode(uint8)", &["0"]),
            call("setMaxSwapLossBps(uint256)", &["10001"]),
            call("setMaxSwapLossBps(uint256)", &["01"]),
            call("setMaxBridgeLossBps(uint16,uint256)", &["65536", "1"]),
            call(
                "setFeedRoute(address,address,uint256,address,uint256)",
                &[
                    "0x0000000000000000000000000000000000000005",
                    "0x0000000000000000000000000000000000000006",
                    "600",
                    "0x0000000000000000000000000000000000000000",
                    "600",
                ],
            ),
        ] {
            assert!(
                requirement(&item, Address::repeat_byte(2)).is_err(),
                "accepted {}",
                item.sig
            );
        }
        let mut wrong = call("setMaxSwapLossBps(uint256)", &["75"]);
        wrong.to = Address::repeat_byte(3);
        assert!(requirement(&wrong, Address::repeat_byte(2)).is_err());
    }

    struct RpcState {
        state: State,
        role_enabled: bool,
        zero_prices: BTreeSet<Address>,
        prices_read: Vec<Address>,
        reads: Vec<Value>,
    }
    async fn rpc(
        axum::extract::State(s): axum::extract::State<Arc<Mutex<RpcState>>>,
        axum::Json(req): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let mut s = s.lock().unwrap();
        s.reads.push(req.clone());
        let output = match req["method"].as_str().unwrap() {
            "eth_chainId" => json!("0x1"),
            "eth_blockNumber" => json!("0x10"),
            "eth_getBlockByNumber" => Value::Null, // This fixture intentionally has no full history.
            "eth_getCode" => json!("0x6000"),
            "eth_call" => {
                let input: Bytes = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .unwrap()
                    .parse()
                    .unwrap();
                let is = |sig: &str| input[..4] == keccak256(sig)[..4];
                let arg_address = |index: usize| {
                    Address::from_slice(&input[4 + index * 32 + 12..4 + (index + 1) * 32])
                };
                let arg_uint = |index: usize| {
                    U256::from_be_slice(&input[4 + index * 32..4 + (index + 1) * 32])
                };
                let result = if is("getOwners()") {
                    s.state.owners.abi_encode()
                } else if is("getThreshold()") {
                    s.state.threshold.parse::<U256>().unwrap().abi_encode()
                } else if is("isModuleEnabled(address)") {
                    true.abi_encode()
                } else if is("allowedInstrRoot()") {
                    s.state.root.abi_encode()
                } else if is("operatingMode()") {
                    U256::from(s.state.mode).abi_encode()
                } else if is("accountingCurrency()") {
                    s.state.accounting_currency.abi_encode()
                } else if is("isFeedRouteRegistered(address)") {
                    s.state
                        .feeds
                        .get(&arg_address(0))
                        .is_some_and(|r| r.registered)
                        .abi_encode()
                } else if is("getFeedRoute(address)") {
                    let r = &s.state.feeds[&arg_address(0)];
                    (r.first, r.second).abi_encode()
                } else if is("getFeedStaleThreshold(address)") {
                    s.state
                        .feed_thresholds_seconds
                        .get(&arg_address(0))
                        .map(|v| v.parse::<U256>().unwrap())
                        .unwrap_or(U256::ZERO)
                        .abi_encode()
                } else if is("getSwapperTargets(uint16)") {
                    let t = s
                        .state
                        .swappers
                        .get(&arg_uint(0).to::<u16>())
                        .cloned()
                        .unwrap_or(Targets {
                            approval: Address::ZERO,
                            execution: Address::ZERO,
                        });
                    (t.approval, t.execution).abi_encode()
                } else if is("getMaxBridgeLossBps(uint16)") {
                    s.state
                        .controls
                        .as_ref()
                        .unwrap()
                        .bridge_loss_bps
                        .get(&arg_uint(0).to::<u16>())
                        .and_then(|v| v.as_ref())
                        .map(|v| v.parse::<U256>().unwrap())
                        .unwrap_or(U256::ZERO)
                        .abi_encode()
                } else if is("isWhitelistedRecipient(uint256,address)") {
                    s.state
                        .controls
                        .as_ref()
                        .unwrap()
                        .bridge_recipients
                        .iter()
                        .find(|r| {
                            r.recipient.destination_chain_id == arg_uint(0).to_string()
                                && r.recipient.recipient == arg_address(1)
                        })
                        .and_then(|r| r.allowed)
                        .unwrap_or(false)
                        .abi_encode()
                } else if is("isGuardian(address)") {
                    // A guardian the state lists answers from it (a guardian move); else the flag.
                    s.state
                        .controls
                        .as_ref()
                        .and_then(|c| c.guardians.iter().find(|g| g.guardian == arg_address(0)))
                        .and_then(|g| g.authorized)
                        .unwrap_or(s.role_enabled)
                        .abi_encode()
                } else if is("isOperator(address)") {
                    s.role_enabled.abi_encode()
                } else if is("decimals()") {
                    U256::from(18).abi_encode()
                } else if is("description()") {
                    "Disposable price feed".to_string().abi_encode()
                } else if is("latestRoundData()") {
                    (
                        U256::from(1),
                        U256::from(100),
                        U256::from(now() - 1),
                        U256::from(now() - 1),
                        U256::from(1),
                    )
                        .abi_encode()
                } else if is("getReferencePrice(address)") {
                    let token = arg_address(0);
                    s.prices_read.push(token);
                    U256::from(if s.zero_prices.contains(&token) {
                        0
                    } else {
                        100
                    })
                    .abi_encode()
                } else {
                    let getters = [
                        (
                            "maxPositionIncreaseLossBps()",
                            controls::Control::PositionIncreaseLossBps,
                        ),
                        (
                            "maxPositionDecreaseLossBps()",
                            controls::Control::PositionDecreaseLossBps,
                        ),
                        ("maxSwapLossBps()", controls::Control::SwapLossBps),
                        (
                            "instrCooldownDuration()",
                            controls::Control::InstructionCooldownSeconds,
                        ),
                        (
                            "swapCooldownDuration()",
                            controls::Control::SwapCooldownSeconds,
                        ),
                        (
                            "bridgeCooldownDuration()",
                            controls::Control::BridgeCooldownSeconds,
                        ),
                    ];
                    let (_, field) = getters
                        .iter()
                        .find(|(sig, _)| is(sig))
                        .unwrap_or_else(|| panic!("unexpected read {input}"));
                    s.state.controls.as_ref().unwrap().values[field]
                        .as_ref()
                        .unwrap()
                        .parse::<U256>()
                        .unwrap()
                        .abi_encode()
                };
                json!(Bytes::from(result))
            }
            method => panic!("unexpected method {method}: checkout must never submit"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":output}))
    }
    struct Adapter(Arc<Mutex<Address>>);
    #[async_trait::async_trait]
    impl crate::quotes::QuoteAdapter for Adapter {
        fn name(&self) -> &'static str {
            "kyber"
        }
        async fn quote(
            &self,
            req: &crate::quotes::QuoteRequest<'_>,
        ) -> makinax::ext::Result<crate::quotes::Quote> {
            let target = *self.0.lock().unwrap();
            Ok(crate::quotes::Quote {
                adapter: "kyber",
                input_token: req.input_token,
                output_token: req.output_token,
                input_amount: req.input_amount,
                expected_out: U256::from(100),
                min_out: U256::from(90),
                data: Bytes::new(),
                execution_target: target,
                approval_target: target,
                price_impact_pct: Some(0.0),
                valid_hint_s: 60,
                slippage_bps: 50,
            })
        }
    }
    struct Fixture {
        dir: tempfile::TempDir,
        ctx: PipelineCtx,
        rpc: Arc<Mutex<RpcState>>,
        adapter: Arc<Mutex<Address>>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let state = Arc::new(Mutex::new(RpcState {
            state: state(),
            role_enabled: false,
            zero_prices: BTreeSet::new(),
            prices_read: vec![],
            reads: vec![],
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        ctx.settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        let cfg = ctx.settings.machines.get_mut("demo").unwrap();
        cfg.safe = Address::repeat_byte(1);
        cfg.module = Address::repeat_byte(2);
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        let adapter = Arc::new(Mutex::new(Address::repeat_byte(8)));
        ctx.adapters = vec![Arc::new(Adapter(adapter.clone()))];
        Fixture {
            dir,
            ctx,
            rpc: state,
            adapter,
            server,
        }
    }
    async fn control_review(f: &Fixture, value: &str) -> Review {
        let before = super::super::inspect(&f.ctx, "demo", Selection::default())
            .await
            .unwrap();
        super::super::prepare(
            &f.ctx,
            "demo",
            Edit::SetControl {
                field: controls::Control::SwapLossBps,
                value: value.into(),
            },
            Selection::default(),
            Some(before),
        )
        .await
        .unwrap()
    }
    #[tokio::test]
    async fn checkout_combines_dedupes_and_checks_one_whole_fork_state() {
        let f = fixture().await;
        let review = control_review(&f, "75").await;
        let requirements = [
            call("setMaxSwapLossBps(uint256)", &["75"]),
            call("setMaxBridgeLossBps(uint16,uint256)", &["2", "3"]),
            call(
                "addGuardian(address)",
                &["0x0303030303030303030303030303030303030303"],
            ),
        ];
        let plan = prepare(&f.ctx, "demo", &[review.id], &requirements)
            .await
            .unwrap();
        assert_eq!(plan.calls.len(), 3, "identical control write dedupes");
        let provider = f.ctx.providers.get("mainnet").unwrap();
        assert_baseline_on_provider(provider, &plan).await.unwrap();
        revalidate(&f.ctx, "demo", &plan).await.unwrap();
        let root = B256::repeat_byte(10);
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.state = plan.after.clone();
            rpc.state.root = root;
            rpc.role_enabled = true;
        }
        assert_on_provider(provider, &plan, Some(root))
            .await
            .unwrap();
        assert!(
            assert_on_provider(provider, &plan, None).await.is_err(),
            "root change is explicit"
        );
        assert!(
            revalidate(&f.ctx, "demo", &plan).await.is_err(),
            "live after-state is not the reviewed baseline"
        );
        let frozen: AssertionSnapshot =
            serde_json::from_value(serde_json::to_value(&plan.assertions).unwrap()).unwrap();
        assert_snapshot_on_provider(provider, &frozen, Some(root))
            .await
            .unwrap();
        f.rpc.lock().unwrap().state.mode = 0;
        assert!(
            assert_snapshot_on_provider(provider, &frozen, Some(root))
                .await
                .is_err(),
            "unrelated mode change cannot be ignored"
        );
    }
    #[tokio::test]
    async fn checkout_multiple_saved_controls_conflict_and_cancellation_or_expiry_refuses() {
        let f = fixture().await;
        let a = control_review(&f, "75").await;
        let b = control_review(&f, "80").await;
        assert!(
            prepare(&f.ctx, "demo", &[a.id.clone(), b.id], &[])
                .await
                .unwrap_err()
                .contains("conflicting")
        );
        let plan = prepare(&f.ctx, "demo", std::slice::from_ref(&a.id), &[])
            .await
            .unwrap();
        super::super::cancel(&f.ctx, "demo", &a.id).unwrap();
        assert!(
            revalidate(&f.ctx, "demo", &plan)
                .await
                .unwrap_err()
                .contains("cancelled")
        );
        let mut old = a.clone();
        old.created_at = now() - REVIEW_LIFETIME_S - 1;
        old.id = review_hash(&old).unwrap();
        write_review(&f.ctx, &old).unwrap();
        assert!(
            prepare(&f.ctx, "demo", &[old.id], &[])
                .await
                .unwrap_err()
                .contains("expired")
        );
        let mut changed_ctx = f.ctx.clone();
        changed_ctx.settings.machines.get_mut("demo").unwrap().safe = Address::repeat_byte(9);
        assert!(
            prepare(&changed_ctx, "demo", &plan.review_ids, &[])
                .await
                .is_err()
        );
        assert!(f.dir.path().join("module-settings-reviews").is_dir());
    }
    #[tokio::test]
    async fn checkout_shared_feed_thresholds_conflict_and_affected_prices_are_verified() {
        let f = fixture().await;
        let edit = Edit::SetFeed {
            token: Address::repeat_byte(5),
            first: FeedLeg {
                feed: Address::repeat_byte(6),
                staleness_seconds: 700,
            },
            second: None,
        };
        let selection = Selection {
            tokens: vec![Address::repeat_byte(5), Address::repeat_byte(7)],
            ..Default::default()
        };
        let review = super::super::prepare(&f.ctx, "demo", edit, selection, None)
            .await
            .unwrap();
        let conflict = call(
            "setFeedRoute(address,address,uint256,address,uint256)",
            &[
                "0x0707070707070707070707070707070707070707",
                "0x0606060606060606060606060606060606060606",
                "800",
                "0x0000000000000000000000000000000000000000",
                "0",
            ],
        );
        assert!(
            prepare(
                &f.ctx,
                "demo",
                std::slice::from_ref(&review.id),
                &[conflict]
            )
            .await
            .unwrap_err()
            .contains("conflicting")
        );
        let plan = prepare(&f.ctx, "demo", &[review.id], &[]).await.unwrap();
        let provider = f.ctx.providers.get("mainnet").unwrap();
        f.rpc.lock().unwrap().state = plan.after.clone();
        assert_on_provider(provider, &plan, None).await.unwrap();
        assert!(
            f.rpc
                .lock()
                .unwrap()
                .prices_read
                .contains(&Address::repeat_byte(7)),
            "shared route price must also survive"
        );
        f.rpc
            .lock()
            .unwrap()
            .zero_prices
            .insert(Address::repeat_byte(7));
        assert!(
            assert_on_provider(provider, &plan, None)
                .await
                .unwrap_err()
                .contains("zero price")
        );
    }
    #[tokio::test]
    async fn checkout_route_clear_keeps_old_global_thresholds_and_router_requote_is_fresh() {
        let f = fixture().await;
        let clear = call(
            "clearFeedRoute(address)",
            &["0x0505050505050505050505050505050505050505"],
        );
        let plan = prepare(&f.ctx, "demo", &[], &[clear]).await.unwrap();
        assert_eq!(
            plan.after.feed_thresholds_seconds[&Address::repeat_byte(6)],
            "600"
        );
        f.rpc.lock().unwrap().state = plan.after.clone();
        assert_on_provider(f.ctx.providers.get("mainnet").unwrap(), &plan, None)
            .await
            .unwrap();
        let edit = Edit::SetSwapper {
            id: 17,
            adapter: "kyber".into(),
            input_token: Address::repeat_byte(5),
            output_token: Address::repeat_byte(7),
            input_amount_raw: "100".into(),
        };
        let review = super::super::prepare(&f.ctx, "demo", edit, Selection::default(), None)
            .await
            .unwrap();
        let plan = prepare(&f.ctx, "demo", &[review.id], &[]).await.unwrap();
        *f.adapter.lock().unwrap() = Address::repeat_byte(10);
        assert!(
            revalidate(&f.ctx, "demo", &plan)
                .await
                .unwrap_err()
                .contains("targets changed")
        );
    }
    #[tokio::test]
    async fn checkout_root_only_plan_preserves_complete_baseline() {
        let f = fixture().await;
        let plan = prepare(&f.ctx, "demo", &[], &[]).await.unwrap();
        assert!(plan.review_ids.is_empty());
        assert!(plan.calls.is_empty());
        assert_eq!(plan.before.state, plan.after);
        revalidate(&f.ctx, "demo", &plan).await.unwrap();
        let provider = f.ctx.providers.get("mainnet").unwrap();
        assert_baseline_on_provider(provider, &plan).await.unwrap();
        let root = B256::repeat_byte(11);
        f.rpc.lock().unwrap().state.root = root;
        assert_on_provider(provider, &plan, Some(root))
            .await
            .unwrap();
        assert!(assert_baseline_on_provider(provider, &plan).await.is_err());
        assert!(revalidate(&f.ctx, "demo", &plan).await.is_err());
        f.rpc.lock().unwrap().state.mode = 0;
        assert!(
            assert_on_provider(provider, &plan, Some(root))
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn checkout_recovered_export_asserts_before_state_and_roles() {
        let f = fixture().await;
        let review = control_review(&f, "75").await;
        let plan = prepare(
            &f.ctx,
            "demo",
            &[review.id],
            &[call(
                "addGuardian(address)",
                &["0x0303030303030303030303030303030303030303"],
            )],
        )
        .await
        .unwrap();
        let frozen: AssertionSnapshot =
            serde_json::from_slice(&serde_json::to_vec(&plan.assertions).unwrap()).unwrap();
        let provider = f.ctx.providers.get("mainnet").unwrap();
        assert_baseline_snapshot_on_provider(provider, &frozen)
            .await
            .unwrap();
        f.rpc.lock().unwrap().role_enabled = true;
        assert!(
            assert_baseline_snapshot_on_provider(provider, &frozen)
                .await
                .is_err()
        );
        f.rpc.lock().unwrap().role_enabled = false;
        f.rpc.lock().unwrap().state = plan.after.clone();
        assert!(
            assert_baseline_snapshot_on_provider(provider, &frozen)
                .await
                .is_err(),
            "matching intended postconditions cannot authorize a stale original export"
        );
        f.rpc.lock().unwrap().state = plan.before.state.clone();
        assert_baseline_snapshot_on_provider(provider, &frozen)
            .await
            .unwrap();
        f.rpc
            .lock()
            .unwrap()
            .state
            .owners
            .push(Address::repeat_byte(12));
        assert!(
            assert_baseline_snapshot_on_provider(provider, &frozen)
                .await
                .is_err()
        );
    }

    /// DIA-3421: a guardian move on a set-up Safe stages one Safe change in Pending changes:
    /// addGuardian for the new guardian and removeGuardian for the old one the module lists. The
    /// move is not in effect, and the old guardian is still reported, until the module says so.
    #[tokio::test]
    async fn a_guardian_move_is_one_safe_change_and_not_in_effect_until_the_module_agrees() {
        let f = fixture().await;
        let (old, new) = (Address::repeat_byte(0x31), Address::repeat_byte(0x32));
        let listed = |s: &mut RpcState, g: Address, on: bool| {
            let c = s.state.controls.as_mut().unwrap();
            c.guardians.retain(|x| x.guardian != g);
            c.guardians.push(controls::GuardianState {
                guardian: g,
                authorized: Some(on),
            });
        };
        {
            let mut rpc = f.rpc.lock().unwrap();
            listed(&mut rpc, old, true);
            listed(&mut rpc, new, false);
        }
        let cfg = f.ctx.settings.machines["demo"].clone();
        let record = crate::guardian_move::MoveRecord {
            safe: cfg.safe,
            module: cfg.module,
            previous: vec![old],
            to: new,
            at_unix: 1,
        };
        let staged =
            crate::tools::guardian_location::stage_guardian_change(&f.ctx, "demo", &cfg, &record)
                .await;
        assert_eq!(staged["staged"], true, "{staged}");
        assert_eq!(staged["calls"].as_array().unwrap().len(), 2, "{staged}");
        // The draft holds both; the combined checkout is one batch, new guardian first.
        let scope = crate::owner::checkout_drafts::Scope {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: 1,
            module: cfg.module,
        };
        let draft = crate::owner::checkout_drafts::load(&f.ctx, &scope).unwrap();
        let ids: Vec<String> = draft
            .items
            .iter()
            .filter_map(|i| match &i.intent {
                crate::owner::checkout_drafts::Intent::ModuleControl { review_id } => {
                    Some(review_id.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        let plan = prepare(&f.ctx, "demo", &ids, &[]).await.unwrap();
        let calls: Vec<(&str, &str)> = plan
            .calls
            .iter()
            .map(|c| (c.sig.as_str(), c.args[0].as_str()))
            .collect();
        let (new_s, old_s) = (format!("{new:?}"), format!("{old:?}"));
        assert_eq!(
            calls,
            vec![
                ("addGuardian(address)", new_s.as_str()),
                ("removeGuardian(address)", old_s.as_str()),
            ]
        );
        assert!(plan.calls.iter().all(|c| c.to == cfg.module));
        // Staging again replaces the items, never doubles them.
        let again =
            crate::tools::guardian_location::stage_guardian_change(&f.ctx, "demo", &cfg, &record)
                .await;
        assert_eq!(again["staged"], true, "{again}");
        assert_eq!(
            crate::owner::checkout_drafts::load(&f.ctx, &scope)
                .unwrap()
                .items
                .len(),
            2
        );
        // Not in effect until the module lists the new guardian; the old one is still reported.
        let provider = f.ctx.providers.get("mainnet").unwrap();
        let read = || crate::guardian_move::observe(provider, cfg.module, &record);
        let s = crate::guardian_move::status(&record, &read().await);
        assert_eq!(s["in_effect"], false, "{s}");
        assert_eq!(s["old_guardian_still_authorized"], true, "{s}");
        assert!(
            s["tell_the_user"]
                .as_str()
                .unwrap()
                .contains("Approve it in the Safe app")
        );
        // The Safe ran the batch: the stub now answers the plan's after-state.
        f.rpc.lock().unwrap().state = plan.after.clone();
        assert_on_provider(provider, &plan, None).await.unwrap();
        let s = crate::guardian_move::status(&record, &read().await);
        assert_eq!(s["in_effect"], true, "{s}");
        assert_eq!(s["old_guardian_still_authorized"], false, "{s}");
        assert!(s["tell_the_user"].is_null(), "{s}");
        // Added but the old one left listed (say, approved separately): still reported.
        listed(&mut f.rpc.lock().unwrap(), old, true);
        let s = crate::guardian_move::status(&record, &read().await);
        assert_eq!(s["in_effect"], true);
        assert_eq!(s["old_guardian_still_authorized"], true);
        assert_eq!(
            s["old_guardians_still_authorized"],
            serde_json::json!([old.to_checksum(None)])
        );
        // Nothing left to stage once the module agrees on both.
        listed(&mut f.rpc.lock().unwrap(), old, false);
        let again =
            crate::tools::guardian_location::stage_guardian_change(&f.ctx, "demo", &cfg, &record)
                .await;
        assert_eq!(again["needed"], false, "{again}");
    }
}
