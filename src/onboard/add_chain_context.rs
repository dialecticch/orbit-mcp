//! Shared read-only context for add-chain entry, review and resume.
//! Saved receipts are provenance, never fresh owner/execution/protection evidence.
use super::quick_setup::{QuickSetupInputs, QuickSetupState, Store};
use crate::settings::Settings;
use alloy::primitives::{Address, keccak256};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReturnTo {
    ManageNetworks,
    OnboardingCompletion,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Args {
    /// Exact configured name of the source Safe; never an implicit default.
    pub source_safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_source_safe: Address,
    pub expected_source_chain_id: u64,
    pub destination_chain: String,
    /// Required when multiple configured Safes share the destination chain.
    pub destination_safe: Option<String>,
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_destination_safe: Option<Address>,
    pub return_to: ReturnTo,
}

#[derive(Debug, Serialize)]
pub struct Source {
    pub machine: String,
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    pub module: Option<Address>,
    pub owners: Vec<String>,
    pub threshold: Option<u64>,
    pub owner_provenance: &'static str,
    pub current_verified: bool,
    pub deployment_receipt_matches: bool,
}

fn network(chain: &str) -> Result<&'static crate::kit_chain::KitChain, String> {
    crate::kit_chain::network_by_key(chain).ok_or_else(|| "Unknown add-chain network".into())
}
fn get(
    store: &Store,
    chain: &str,
    state: QuickSetupState,
) -> Result<Option<super::quick_setup::Receipt>, String> {
    store.get(chain, state).map_err(|e| e.to_string())
}
fn owners_valid(owners: &[Address], threshold: u64) -> bool {
    !owners.is_empty()
        && threshold > 0
        && threshold <= owners.len() as u64
        && owners.iter().all(|a| !a.is_zero())
        && owners
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == owners.len()
}

/// Resolve a source only when it is explicit or unique. Shared by the chat rail.
pub fn source_name(
    settings: &Settings,
    destination: &str,
    requested: Option<&str>,
) -> Result<Option<String>, String> {
    let destination = network(destination)?.chain_id;
    let candidates: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, cfg)| {
            !cfg.safe.is_zero()
                && crate::chain::chain_id_for(&cfg.chain).is_some_and(|id| id != destination)
        })
        .collect();
    if let Some(name) = requested {
        return candidates
            .iter()
            .find(|(n, _)| n.as_str() == name)
            .map(|(n, _)| Some((*n).clone()))
            .ok_or_else(|| "Source Safe is not configured on a different chain".into());
    }
    // Unnamed, only a Safe that was set up can be the one a network is added from.
    let set_up: Vec<_> = candidates
        .into_iter()
        .filter(|(_, cfg)| super::setup_scope::counts_as_set_up(settings, cfg))
        .collect();
    match set_up.as_slice() {
        [] => Ok(None),
        [(name, _)] => Ok(Some((*name).clone())),
        many => Err(format!(
            "Select source_safe explicitly: more than one source Safe is configured ({})",
            many.iter()
                .map(|(name, cfg)| format!(
                    "{name} on {}",
                    crate::kit_chain::canonicalize(&cfg.chain)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

pub fn source(settings: &Settings, name: &str) -> Result<Source, String> {
    let cfg = settings
        .machines
        .get(name)
        .filter(|c| !c.safe.is_zero())
        .ok_or("Source Safe is not configured")?;
    let chain = network(&cfg.chain)?;
    let store = Store::new(settings.state_dir().join("quick-setup"));
    let deployed = get(&store, chain.key, QuickSetupState::SafeDeployed)?;
    let matches = deployed.as_ref().and_then(|r| r.actual) == Some(cfg.safe);
    let mut result = Source {
        machine: name.into(),
        chain: chain.key.into(),
        chain_id: chain.chain_id,
        safe: cfg.safe,
        module: (!cfg.module.is_zero()).then_some(cfg.module),
        owners: vec![],
        threshold: None,
        owner_provenance: "unavailable",
        current_verified: false,
        deployment_receipt_matches: matches,
    };
    // Chain-keyed owner inputs cannot identify an imported or different Safe.
    if !matches {
        return Ok(result);
    }
    let inputs = get(&store, chain.key, QuickSetupState::CollectInputs)?.and_then(|r| r.inputs);
    let transferred = get(&store, chain.key, QuickSetupState::OwnershipTransferred)?
        .and_then(|r| r.expected_owners);
    if let (Some(inputs), Some(transferred)) = (&inputs, &transferred)
        && (inputs.signers != transferred.signers || inputs.threshold != transferred.threshold)
    {
        return Err(
            "Source owner receipts disagree; review the source Safe before inheriting settings"
                .into(),
        );
    }
    let owners = transferred
        .map(|r| (r.signers, r.threshold))
        .or_else(|| inputs.map(|r| (r.signers, r.threshold)));
    if let Some((owners, threshold)) = owners {
        if !owners_valid(&owners, threshold) {
            return Err("Invalid source owner receipt".into());
        }
        result.owners = owners.iter().map(|a| a.to_checksum(None)).collect();
        result.threshold = Some(threshold);
        result.owner_provenance = "saved_receipt";
    }
    Ok(result)
}

/// This function performs only bounded local reads. It never records input,
/// selects an initial chain, starts setup, probes RPC, or copies permissions.
pub fn read(settings: &Settings, args: &Args) -> Result<serde_json::Value, String> {
    let source = source(settings, &args.source_safe)?;
    if source.safe != args.expected_source_safe || source.chain_id != args.expected_source_chain_id
    {
        return Err("Source Safe identity changed; refresh the source selection".into());
    }
    let target = network(&args.destination_chain)?;
    if target.chain_id == source.chain_id {
        return Err("Add-chain destination must differ from the source chain".into());
    }
    let candidates: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, cfg)| {
            !cfg.safe.is_zero() && crate::chain::chain_id_for(&cfg.chain) == Some(target.chain_id)
        })
        .collect();
    let configured = if let Some(name) = &args.destination_safe {
        Some(
            candidates
                .iter()
                .copied()
                .find(|(n, _)| *n == name)
                .ok_or("Destination Safe is not configured on this chain")?,
        )
    } else {
        match candidates.as_slice() {
            [] => None,
            [entry] => Some(*entry),
            _ => return Err("Select destination_safe explicitly: more than one Safe is configured on this chain".into()),
        }
    };
    let store = Store::new(settings.state_dir().join("quick-setup"));
    let mut receipts = Vec::new();
    let mut inputs: Option<QuickSetupInputs> = None;
    let mut deployed = None;
    let mut module = None;
    let mut progressed = false;
    for state in QuickSetupState::ORDER {
        if let Some(receipt) = get(&store, target.key, state)? {
            match state {
                QuickSetupState::CollectInputs => inputs = receipt.inputs.clone(),
                QuickSetupState::SafeDeployed => deployed = receipt.actual.filter(|a| !a.is_zero()),
                QuickSetupState::ModuleDeployed => module = receipt.actual.filter(|a| !a.is_zero()),
                _ => {}
            }
            progressed |= state > QuickSetupState::SafeDeployed;
            receipts.push(serde_json::json!({"state":state,"recorded":true,"predicted":receipt.predicted,"actual":receipt.actual,"current_verified":false}));
        }
    }
    if progressed && deployed.is_none() {
        return Err("Destination progress has no bound Safe deployment receipt; inspect saved state before resuming".into());
    }
    if let Some((_, cfg)) = configured {
        if deployed.is_some_and(|safe| safe != cfg.safe)
            || (deployed.is_none() && !receipts.is_empty())
        {
            return Err("Destination receipts do not identify the selected configured Safe; saved state was preserved".into());
        }
        if module.is_some_and(|m| !cfg.module.is_zero() && m != cfg.module) {
            return Err("Destination module differs from saved deployment receipt".into());
        }
    }
    let safe = configured.map(|(_, cfg)| cfg.safe).or(deployed);
    if args.expected_destination_safe.is_some() && args.expected_destination_safe != safe {
        return Err("Destination Safe identity changed; refresh saved progress".into());
    }
    if let Some(inputs) = &inputs
        && !owners_valid(&inputs.signers, inputs.threshold)
    {
        return Err("Invalid destination owner inputs".into());
    }
    let selection_recorded =
        super::setup_plan::selection_recorded(&settings.state_dir(), target.key)?;
    let plan = super::setup_plan::resolve(&settings.state_dir(), target.key)?;
    let available = crate::kit_chain::new_safe_support(target.key);
    let rpc_configured = settings
        .rpc_urls
        .keys()
        .any(|chain| crate::chain::chain_id_for(chain) == Some(target.chain_id));
    let mut context = serde_json::json!({
        "source":source,
        "destination":{
            "chain":target.key,"chain_id":target.chain_id,"machine":configured.map(|(name,_)|name),
            "safe":safe,"module":configured.and_then(|(_,cfg)|(!cfg.module.is_zero()).then_some(cfg.module)).or(module),
            "recorded_inputs":inputs,"setup_plan":plan,"selection_recorded":selection_recorded,"receipts":receipts,
            "resume_status":if !receipts.is_empty(){"saved_progress"}else if safe.is_some(){"already_configured"}else{"not_started"},
            "rpc_status":if rpc_configured{"configured_unverified"}else{"missing"},
            "capabilities":{"new_safe_setup":available.is_ok(),"unavailable_reason":available.err(),"native_symbol":target.native_symbol,
                "safe_service":target.tx_service_slug.is_some(),"owner_export":true},
            "current_verified":false
        },
        "return_to":{"page":args.return_to,"source_machine":args.source_safe,"source_chain_id":source.chain_id,"source_safe":source.safe},
        "same_address_guaranteed":false,
        "inheritance_requires_review":true
    });
    // One statement about the new Safe's address, the same one the completed setup prints.
    let same = same_address(&source, inputs.as_ref(), safe);
    context["same_address_guaranteed"] = serde_json::json!(same.expected == Some(true));
    context["same_address"] = serde_json::json!({
        "expected": same.expected,
        "address": same.address,
        "note": same.note,
        "rule": SAME_ADDRESS_RULE,
    });
    // Before the spelling below, so a revision from an earlier Orbit still stands.
    context["revision"] = serde_json::json!(revision(&context)?);
    spell_addresses(&mut context);
    Ok(context)
}

/// Writes every address of the answer in checksum form: the calls that take them back in refuse
/// any other. Named one by one, so a wallet's name that looks like an address stays as it is.
fn spell_addresses(context: &mut serde_json::Value) {
    fn spell(v: Option<&mut serde_json::Value>) {
        if let Some(v) = v
            && let Some(address) = v.as_str().and_then(|s| s.parse::<Address>().ok())
        {
            *v = serde_json::json!(address.to_checksum(None));
        }
    }
    for at in [
        "/source/safe",
        "/source/module",
        "/destination/safe",
        "/destination/module",
        "/return_to/source_safe",
        "/same_address/address",
    ] {
        spell(context.pointer_mut(at));
    }
    let destination = &mut context["destination"];
    if let Some(signers) = destination
        .pointer_mut("/recorded_inputs/signers")
        .and_then(|v| v.as_array_mut())
    {
        signers.iter_mut().for_each(|s| spell(Some(s)));
    }
    if let Some(receipts) = destination["receipts"].as_array_mut() {
        for receipt in receipts {
            spell(receipt.get_mut("predicted"));
            spell(receipt.get_mut("actual"));
        }
    }
}

/// When a new network's Safe has the same address as the source's, in one statement. The
/// address comes from the owner wallets, the approval threshold and this Orbit's own key,
/// through the pinned Safe factory (checked on each network before anything is created), so it
/// reproduces only for a Safe this Orbit's setup created.
pub const SAME_ADDRESS_RULE: &str = "A Safe this Orbit's setup created gets the same address on \
     another network when the same owner wallets and approval threshold are recorded there; a \
     Safe set up with an earlier version of Orbit keeps its one address on every network. A Safe \
     brought to Orbit wasn't created by its setup, so a new network gets a new Safe at a \
     different address. Either way, Orbit shows the new address before anything is sent to it.";

/// The case one add-chain context is in.
pub struct SameAddress {
    /// `Some(true)`: the new Safe is (or will be) at the source's address.
    /// `Some(false)`: it is (or will be) at another address. `None`: it
    /// depends on the owner wallets still to be recorded.
    pub expected: Option<bool>,
    /// The address, when it is known without reading the network.
    pub address: Option<Address>,
    pub note: &'static str,
}

const SAME_ADDRESS_DEPLOYED: &str = "The new network's Safe already exists; this is its address.";
const SAME_ADDRESS_BROUGHT: &str = "This Safe wasn't created by this Orbit's setup, so the new \
     network gets a new Safe at a different address.";
const SAME_ADDRESS_MATCHING: &str = "The same owner wallets and approval threshold are recorded \
     for the new network, so its Safe gets the same address as this one.";
const SAME_ADDRESS_PENDING: &str = "The new Safe gets the same address as this one if the same \
     owner wallets and approval threshold are recorded for it.";
const SAME_ADDRESS_DIFFERENT_OWNERS: &str = "Different owner wallets or a different approval \
     threshold are recorded for the new network, so its address may differ; Orbit shows the \
     new address before anything is sent to it.";

/// Which case `source` and the destination's recorded inputs are in.
pub fn same_address(
    source: &Source,
    inputs: Option<&QuickSetupInputs>,
    destination_safe: Option<Address>,
) -> SameAddress {
    if let Some(safe) = destination_safe {
        return SameAddress {
            expected: Some(safe == source.safe),
            address: Some(safe),
            note: SAME_ADDRESS_DEPLOYED,
        };
    }
    if !source.deployment_receipt_matches {
        return SameAddress {
            expected: Some(false),
            address: None,
            note: SAME_ADDRESS_BROUGHT,
        };
    }
    let source_owners: Vec<String> = source.owners.clone();
    match inputs {
        None => SameAddress {
            expected: None,
            address: None,
            note: SAME_ADDRESS_PENDING,
        },
        Some(i)
            if source.threshold == Some(i.threshold)
                && i.signers
                    .iter()
                    .map(|a| a.to_checksum(None))
                    .eq(source_owners.iter().cloned()) =>
        {
            SameAddress {
                expected: Some(true),
                address: Some(source.safe),
                note: SAME_ADDRESS_MATCHING,
            }
        }
        Some(_) => SameAddress {
            expected: None,
            address: None,
            note: SAME_ADDRESS_DIFFERENT_OWNERS,
        },
    }
}

/// The add-chain revision: `<owners>.<step>.<plan>.<confirmed>.<full>`.
/// The first three parts let a refusal say WHAT changed; owners changing is
/// never retried blindly. `confirmed` covers only what the user confirmed (the
/// source Safe and its owners, and the destination's recorded answers and
/// package plan), so Orbit's own setup progress does not make it stale.
pub fn revision(context: &serde_json::Value) -> Result<String, String> {
    let hash = |v: &serde_json::Value| -> Result<alloy::primitives::B256, String> {
        Ok(keccak256(serde_json::to_vec(v).map_err(|e| e.to_string())?))
    };
    let short =
        |v: &serde_json::Value| -> Result<String, String> { Ok(hex::encode(&hash(v)?[..4])) };
    let owners = short(&serde_json::json!([
        context["source"]["owners"],
        context["source"]["threshold"],
        context["destination"]["recorded_inputs"]
    ]))?;
    let plan = short(&context["destination"]["setup_plan"])?;
    let step = context["destination"]["receipts"]
        .as_array()
        .and_then(|r| r.last())
        .and_then(|r| r["state"].as_str())
        .unwrap_or("not_started")
        .to_string();
    // The confirmed part is two full hashes side by side: everything the user
    // confirmed except the package plan, then the plan. A refusal can then say
    // when the plan alone changed (the one change a retry is offered for).
    let confirmed = hash(&confirmed_content(context))?;
    let confirmed_plan = hash(&context["destination"]["setup_plan"])?;
    let full = hash(context)?;
    Ok(format!(
        "{owners}.{step}.{plan}.{}{}.{full:x}",
        hex::encode(confirmed),
        hex::encode(confirmed_plan)
    ))
}

/// What the user confirmed for an add-network setup, apart from the
/// package plan, which the revision hashes beside it. It leaves out the step,
/// receipts, the destination Safe, machine and module, the connection status,
/// capabilities and `return_to`: those are progress or navigation, and the
/// binding and the receipts guard them separately.
fn confirmed_content(context: &serde_json::Value) -> serde_json::Value {
    let (s, d) = (&context["source"], &context["destination"]);
    serde_json::json!({
        "source": {"machine": s["machine"], "chain_id": s["chain_id"], "safe": s["safe"],
                   "owners": s["owners"], "threshold": s["threshold"]},
        "destination": {"chain_id": d["chain_id"], "recorded_inputs": d["recorded_inputs"],
                        "selection_recorded": d["selection_recorded"]},
    })
}

/// The parts of a revision. Only the five-part form is read; an agent holding an older form
/// reads the context again.
struct Parts<'a> {
    owners: &'a str,
    step: &'a str,
    plan: &'a str,
    confirmed: &'a str,
}
fn parts(revision: &str) -> Option<Parts<'_>> {
    let v: Vec<&str> = revision.split('.').collect();
    match v.as_slice() {
        [owners, step, plan, confirmed, _full] => Some(Parts {
            owners,
            step,
            plan,
            confirmed,
        }),
        _ => None,
    }
}

/// Whether `revision` is in the form this build reads (five parts); an older form is answered
/// on its own.
pub fn revision_readable(revision: &str) -> bool {
    parts(revision).is_some()
}

/// Whether a revision the agent holds still stands for the current context:
/// while what the user confirmed is unchanged, whatever the step.
pub fn revision_accepts(previous: &str, current: &str) -> bool {
    match (parts(previous), parts(current)) {
        (Some(p), Some(c)) => previous == current || p.confirmed == c.confirmed,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionChange {
    /// Owners or recorded owner inputs changed, or the earlier revision is not
    /// one this build can read: never offer a one-call retry.
    OwnersChanged,
    /// Something else the user confirmed changed (the source Safe, or
    /// Never retried blindly either.
    ContextChanged,
    Progressed {
        from_step: String,
        to_step: String,
        plan_changed: bool,
    },
}

pub fn revision_change(previous: Option<&str>, current: &str) -> RevisionChange {
    match (previous.and_then(parts), parts(current)) {
        (Some(p), Some(c)) if p.owners == c.owners => {
            // A retry is offered only when the plan alone changed; any other
            // change to confirmed content is not.
            let rest = |x: &str| x.get(..64).map(str::to_owned);
            if rest(p.confirmed).is_none() || rest(p.confirmed) != rest(c.confirmed) {
                return RevisionChange::ContextChanged;
            }
            RevisionChange::Progressed {
                from_step: p.step.to_string(),
                to_step: c.step.to_string(),
                plan_changed: p.plan != c.plan || p.confirmed != c.confirmed,
            }
        }
        _ => RevisionChange::OwnersChanged,
    }
}
