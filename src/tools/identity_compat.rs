//! One Safe identity shape across tools.
//!
//! Every Safe-bound tool in the table below takes the Safe the same way: flat
//! `safe` (its configured name) with optional `expected_safe` and
//! `expected_chain_id` checks, plus `expected_module`, `chain`, `source_safe`
//! and `context_revision` where the tool needs them. The tools' own argument
//! structs are unchanged, because several are persisted (the credential review
//! path, protection reviews, checkout drafts): this module translates at the
//! boundary instead, the same way on the MCP wire, the CLI and the console.
//!
//! The older shapes (`identity`, `scope`, `setup_scope`, the add-network and
//! bridge pair fields) are refused with `identity_shape_removed`, the same call in the
//! one shape as `use_instead`, and nothing done. They are not in the published schema.
//!
//! Never a guess: a name selects a Safe, an address never does, and every
//! check the caller states is enforced. The Safe's network comes from its
//! name, so two Safes that share one address on two networks stay apart.
//! Tier A tools (they sign or send with nothing Orbit issued binding the
//! address) are not in the table and keep their required checks.

use crate::onboard::setup_scope::{self, ScopeError, SetupIdentity, refusal};
use crate::settings::{MachineConfig, Settings};
use alloy::primitives::Address;
use rmcp::ErrorData;
use rmcp::model::CallToolResult;
use serde_json::{Map, Value, json};

/// The release that stopped accepting the older shapes.
pub(crate) const REMOVED_IN: &str = "0.1.5";

/// How a tool names the Safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    /// Flat `safe, expected_safe, expected_chain_id` (already canonical).
    Flat,
    /// Nested `identity: {safe, expected_safe, expected_chain_id}`.
    Nested,
    /// Nested `scope: {safe, expected_safe, expected_chain_id, module}`.
    Scope,
    /// Flat with `module` (get_checkout_draft).
    ScopeFlat,
    /// `setup_scope: {...}` beside `chain`.
    Setup,
    /// get_add_chain_context's `destination_*` fields.
    AddChainContext,
    /// set_aside_add_chain's `safe`, which named the SOURCE Safe.
    SetAside,
    /// get_setup_bridge_eligibility's `source` and `destination` objects.
    Pair,
    /// The settings drafts, already `chain` + optional `safe` and `expected_safe` (perp: `safe`).
    /// They gain only the optional `expected_chain_id` check; there is no older form.
    Draft,
}

/// The family table. A tool that is not here is untouched.
pub(crate) fn family(tool: &str) -> Option<Family> {
    use Family::*;
    Some(match tool {
        "get_credential_quote"
        | "get_protection_plan"
        | "get_watchdog_settings"
        | "prepare_operator_guardian_funding"
        | "get_setup_funding_balances"
        | "refresh_bridge_operation"
        | "get_core_hype_top_up_status"
        | "prepare_core_hype_top_up"
        | "get_hyperliquid_signer_status"
        | "prepare_hyperliquid_signer"
        | "prepare_hyperliquid_signer_removal"
        | "run_activation_steps"
        | "get_hyperliquid_account_settings"
        | "get_reviewed_batch_status"
        | "simulate_reviewed_setup"
        | "prepare_gas_return" => Flat,
        "acquire_credential"
        | "enable_guardian_protection"
        | "get_operator_guardian_funding_status"
        | "execute_operator_guardian_funding"
        | "restart_watchdog"
        | "apply_watchdog_settings" => Nested,
        "update_checkout_draft"
        | "prepare_checkout"
        | "finalize_checkout"
        | "close_checkout"
        | "propose_checkout"
        | "get_checkout_review"
        | "get_checkout_status"
        | "get_checkout_export"
        | "get_checkout_proposal"
        | "replace_checkout_review"
        | "rereview_checkout_subscription"
        | "prepare_subscription_approval"
        | "get_subscription_approval"
        | "execute_subscription_approval" => Scope,
        "get_checkout_draft" => ScopeFlat,
        "select_setup_packages"
        | "use_owner_export_for_setup"
        | "use_safe_service_for_setup"
        | "discard_setup_batch"
        | "run_quick_setup"
        | "record_quick_setup_inputs"
        | "record_rpc_profile" => Setup,
        "get_add_chain_context" => AddChainContext,
        "set_aside_add_chain" => SetAside,
        "get_setup_bridge_eligibility" => Pair,
        "get_gas_top_up"
        | "save_gas_top_up_draft"
        | "skip_gas_top_up"
        | "get_erc20_allowlist"
        | "save_erc20_allowlist"
        | "skip_erc20_allowlist"
        | "get_perp_permissions"
        | "get_perp_market_data"
        | "save_perp_markets"
        | "skip_perp_markets" => Draft,
        _ => return None,
    })
}

/// Every tool in the table, for tests.
#[cfg(test)]
pub(crate) fn table_tools() -> Vec<&'static str> {
    // Kept beside `family` so a tool cannot be listed in one and not the other
    // (`every_table_tool_is_in_the_family_table` holds them together).
    vec![
        "get_credential_quote",
        "get_protection_plan",
        "get_watchdog_settings",
        "prepare_operator_guardian_funding",
        "get_setup_funding_balances",
        "refresh_bridge_operation",
        "get_core_hype_top_up_status",
        "prepare_core_hype_top_up",
        "get_hyperliquid_signer_status",
        "prepare_hyperliquid_signer",
        "prepare_hyperliquid_signer_removal",
        "run_activation_steps",
        "get_hyperliquid_account_settings",
        "get_reviewed_batch_status",
        "simulate_reviewed_setup",
        "prepare_gas_return",
        "acquire_credential",
        "enable_guardian_protection",
        "get_operator_guardian_funding_status",
        "execute_operator_guardian_funding",
        "restart_watchdog",
        "apply_watchdog_settings",
        "update_checkout_draft",
        "prepare_checkout",
        "finalize_checkout",
        "close_checkout",
        "propose_checkout",
        "get_checkout_review",
        "get_checkout_status",
        "get_checkout_export",
        "get_checkout_proposal",
        "replace_checkout_review",
        "rereview_checkout_subscription",
        "prepare_subscription_approval",
        "get_subscription_approval",
        "execute_subscription_approval",
        "get_checkout_draft",
        "select_setup_packages",
        "use_owner_export_for_setup",
        "use_safe_service_for_setup",
        "discard_setup_batch",
        "run_quick_setup",
        "record_quick_setup_inputs",
        "record_rpc_profile",
        "get_add_chain_context",
        "set_aside_add_chain",
        "get_setup_bridge_eligibility",
        "get_gas_top_up",
        "save_gas_top_up_draft",
        "skip_gas_top_up",
        "get_erc20_allowlist",
        "save_erc20_allowlist",
        "skip_erc20_allowlist",
        "get_perp_permissions",
        "get_perp_market_data",
        "save_perp_markets",
        "skip_perp_markets",
    ]
}

/// One older form: the key, whether it is an object, and how its fields are
/// renamed into the canonical shape (fields not listed keep their name).
struct OldForm {
    key: &'static str,
    object: bool,
    renames: &'static [(&'static str, &'static str)],
}

const SAME: &[(&str, &str)] = &[];

fn old_forms(f: Family) -> &'static [OldForm] {
    match f {
        Family::Flat | Family::Draft => &[],
        Family::Nested => &[OldForm {
            key: "identity",
            object: true,
            renames: SAME,
        }],
        Family::Scope => &[OldForm {
            key: "scope",
            object: true,
            renames: &[("module", "expected_module")],
        }],
        Family::ScopeFlat => &[OldForm {
            key: "module",
            object: false,
            renames: &[("module", "expected_module")],
        }],
        Family::Setup => &[OldForm {
            key: "setup_scope",
            object: true,
            renames: &[
                ("destination_safe", "safe"),
                ("expected_destination_safe", "expected_safe"),
                ("expected_destination_chain_id", "expected_chain_id"),
            ],
        }],
        Family::AddChainContext => &[
            OldForm {
                key: "destination_chain",
                object: false,
                renames: &[("destination_chain", "chain")],
            },
            OldForm {
                key: "destination_safe",
                object: false,
                renames: &[("destination_safe", "safe")],
            },
            OldForm {
                key: "expected_destination_safe",
                object: false,
                renames: &[("expected_destination_safe", "expected_safe")],
            },
        ],
        Family::SetAside => &[OldForm {
            key: "safe",
            object: false,
            renames: &[("safe", "source_safe")],
        }],
        Family::Pair => &[
            OldForm {
                key: "source",
                object: true,
                renames: &[
                    ("safe", "source_safe"),
                    ("expected_safe", "expected_source_safe"),
                    ("expected_chain_id", "expected_source_chain_id"),
                ],
            },
            OldForm {
                key: "destination",
                object: true,
                renames: SAME,
            },
        ],
    }
}

/// The canonical fields an older form stands in for: giving both is refused.
fn exclusive(f: Family) -> &'static [&'static str] {
    match f {
        Family::Flat | Family::Draft => &[],
        Family::Nested => &["safe", "expected_safe", "expected_chain_id"],
        Family::Scope => &[
            "safe",
            "expected_safe",
            "expected_chain_id",
            "expected_module",
        ],
        Family::ScopeFlat => &["expected_module"],
        Family::Setup => SETUP_KEYS,
        Family::AddChainContext => &["chain", "safe", "expected_safe", "expected_chain_id"],
        Family::SetAside => &[
            "source_safe",
            "expected_source_safe",
            "expected_source_chain_id",
        ],
        Family::Pair => &[
            "source_safe",
            "expected_source_safe",
            "expected_source_chain_id",
            "safe",
            "expected_safe",
            "expected_chain_id",
        ],
    }
}

const SETUP_KEYS: &[&str] = &[
    "safe",
    "expected_safe",
    "expected_chain_id",
    "source_safe",
    "expected_source_safe",
    "expected_source_chain_id",
    "context_revision",
    "return_to",
];

/// The canonical fields resolution reads (the rest pass through untouched).
fn identity_keys(f: Family) -> &'static [&'static str] {
    match f {
        Family::Flat | Family::Nested => &["safe", "expected_safe", "expected_chain_id"],
        Family::Scope | Family::ScopeFlat => &[
            "safe",
            "expected_safe",
            "expected_chain_id",
            "expected_module",
        ],
        Family::Setup => SETUP_KEYS,
        Family::AddChainContext => &[
            "chain",
            "safe",
            "expected_safe",
            "expected_chain_id",
            "source_safe",
            "expected_source_safe",
            "expected_source_chain_id",
            "return_to",
        ],
        Family::SetAside => &[
            "source_safe",
            "expected_source_safe",
            "expected_source_chain_id",
        ],
        Family::Pair => exclusive(Family::Pair),
        // `safe` and `expected_safe` are the draft tools' own fields.
        Family::Draft => &["expected_chain_id"],
    }
}

/// The canonical identity fields, typed. Every field is optional here; what a
/// family requires is checked by name in [`resolve`].
#[derive(Debug, Default, serde::Deserialize)]
struct Given {
    safe: Option<String>,
    expected_safe: Option<Address>,
    expected_chain_id: Option<u64>,
    expected_module: Option<Address>,
    source_safe: Option<String>,
    expected_source_safe: Option<Address>,
    expected_source_chain_id: Option<u64>,
    context_revision: Option<String>,
    return_to: Option<crate::onboard::add_chain_context::ReturnTo>,
    chain: Option<String>,
}

/// What the boundary hands the tool, and what it says about the call.
#[derive(Debug, Clone, Default)]
pub(crate) struct Normalized {
    /// The arguments the tool parses (its own shape).
    pub(crate) args: Option<Map<String, Value>>,
    /// The canonical arguments, for naming gaps against the published schema.
    pub(crate) gap_args: Option<Map<String, Value>>,
    /// Refused before the tool runs.
    pub(crate) refusal: Option<ErrorData>,
}

impl Normalized {
    fn untouched(args: Option<&Map<String, Value>>) -> Self {
        Self {
            args: args.cloned(),
            gap_args: args.cloned(),
            ..Default::default()
        }
    }
}

fn scope_error(e: ScopeError) -> ErrorData {
    ErrorData::invalid_params(e.message, e.data)
}

fn ticked(names: &[&str]) -> String {
    let t: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match t.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// An older shape is refused, with the call in the one shape.
fn removed_refusal(used: &[&str], objects: bool, use_instead: Map<String, Value>) -> ErrorData {
    let kind = match (objects, used.len()) {
        (true, 1) => "object",
        (true, _) => "objects",
        (false, 1) => "field",
        (false, _) => "fields",
    };
    ErrorData::invalid_params(
        format!(
            "Nothing was done: this call names the Safe with the older {} {kind}, which Orbit no longer accepts since {REMOVED_IN}. Call again with use_instead: it is this whole call in the current form.",
            ticked(used)
        ),
        Some(json!({
            "code": "identity_shape_removed",
            "used": used.join(", "),
            "removed_in": REMOVED_IN,
            "use_instead": use_instead,
            "retry": true,
        })),
    )
}

/// The canonical names an older form is refused beside, in the refusal's words.
fn canonical_words(f: Family) -> &'static str {
    match f {
        Family::Flat | Family::Nested => "safe/expected_safe/expected_chain_id",
        Family::Scope => "safe/expected_safe/expected_chain_id/expected_module",
        Family::ScopeFlat => "expected_module",
        Family::Setup => "safe/expected_safe/expected_chain_id/source_safe/context_revision",
        Family::AddChainContext => "chain/safe/expected_safe",
        Family::SetAside => "source_safe",
        Family::Pair => "source_safe/safe",
        Family::Draft => "safe",
    }
}

/// The canonical arguments (pure JSON), or the refusal when an older form was used.
fn convert(f: Family, args: &Map<String, Value>) -> Result<Map<String, Value>, ErrorData> {
    let present: Vec<&OldForm> = old_forms(f)
        .iter()
        .filter(|o| args.get(o.key).is_some_and(|v| !v.is_null()))
        .collect();
    if present.is_empty() {
        let mut canonical = args.clone();
        // An older optional object sent as null means "not given".
        for o in old_forms(f) {
            if canonical.get(o.key).is_some_and(Value::is_null) {
                canonical.remove(o.key);
            }
        }
        return Ok(canonical);
    }
    if exclusive(f).iter().any(|k| args.contains_key(*k)) {
        let old: Vec<&str> = present.iter().map(|o| o.key).collect();
        return Err(ErrorData::invalid_params(
            format!(
                "Give the Safe once: either {} or the older {}, not both.",
                canonical_words(f),
                ticked(&old)
            ),
            Some(json!({"code": "identity_given_twice"})),
        ));
    }
    let rename = |o: &OldForm, k: &str| -> String {
        o.renames
            .iter()
            .find(|(from, _)| *from == k)
            .map_or(k.to_string(), |(_, to)| (*to).to_string())
    };
    // `use_instead` is the whole call in the one shape: every argument the agent
    // sent, with only the Safe's naming converted.
    let mut canonical = args.clone();
    for o in &present {
        let value = canonical.remove(o.key).unwrap_or(Value::Null);
        if o.object {
            let Value::Object(inner) = value else {
                return Err(super::parse_refusal::unreadable_value(&format!(
                    "failed to deserialize parameters: invalid type: {}, expected an object",
                    kind_of(&value)
                )));
            };
            for (k, v) in inner {
                canonical.insert(rename(o, &k), v);
            }
        } else {
            canonical.insert(rename(o, o.key), value);
        }
    }
    let old: Vec<&str> = present.iter().map(|o| o.key).collect();
    let objects = present.iter().all(|o| o.object);
    Err(removed_refusal(&old, objects, canonical))
}

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// A required name is missing: every gap at once, with the fix.
fn missing(
    schema: Option<&Map<String, Value>>,
    canonical: &Map<String, Value>,
    names: &[&str],
) -> ErrorData {
    let mut found = schema
        .map(|s| super::inputs::gaps(&Value::Object(s.clone()), &Value::Object(canonical.clone())))
        .unwrap_or_default();
    found.missing.extend(names.iter().map(|n| n.to_string()));
    found.missing.sort();
    found.missing.dedup();
    let mut e = super::inputs::gap_refusal(&found);
    let mut message = e.message.to_string();
    if names.contains(&"safe") {
        message.push_str(
            " Name the Safe: pass `safe` with its configured name (list_safes shows them).",
        );
    }
    if names.contains(&"source_safe") {
        message.push_str(
            " Name the Safe it is added or bridged from with `source_safe` (list_safes shows them).",
        );
    }
    e.message = message.into();
    e
}

/// A named Safe with its stated checks enforced. `chain_key`, when the tool
/// takes `chain`, is offered as the other fix for a chain mismatch.
fn named<'a>(
    settings: &'a Settings,
    name: &str,
    expected_safe: Option<Address>,
    expected_chain_id: Option<u64>,
    chain_key: Option<&str>,
) -> Result<(&'a MachineConfig, u64), ErrorData> {
    let cfg = settings
        .machines
        .get(name)
        .filter(|c| !c.safe.is_zero())
        .ok_or_else(|| scope_error(refusal::unknown_safe(settings, name)))?;
    let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| {
        ErrorData::invalid_params(
            format!(
                "Nothing was done: \"{name}\" is set up on a network Orbit does not know ({}).",
                cfg.chain
            ),
            Some(json!({"code": "safe_chain_unknown"})),
        )
    })?;
    if let Some(given) = expected_safe
        && given != cfg.safe
    {
        return Err(scope_error(refusal::address_mismatch(
            name, cfg.safe, given,
        )));
    }
    if let Some(given) = expected_chain_id
        && given != chain_id
    {
        return Err(scope_error(refusal::chain_mismatch(
            name, chain_id, given, chain_key,
        )));
    }
    Ok((cfg, chain_id))
}

fn identity_value(name: &str, cfg: &MachineConfig, chain_id: u64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("safe".into(), name.into());
    m.insert("expected_safe".into(), cfg.safe.to_checksum(None).into());
    m.insert("expected_chain_id".into(), chain_id.into());
    m
}

/// Normalize one call (see the module docs). `settings` is read only for a
/// tool in the table.
pub(crate) fn normalize(
    settings: impl FnOnce() -> Settings,
    tool: &str,
    schema: Option<&Map<String, Value>>,
    args: Option<&Map<String, Value>>,
) -> Normalized {
    let Some(f) = family(tool) else {
        return Normalized::untouched(args);
    };
    let original = args.cloned().unwrap_or_default();
    let canonical = match convert(f, &original) {
        Ok(c) => c,
        Err(refusal) => {
            return Normalized {
                refusal: Some(refusal),
                ..Normalized::untouched(args)
            };
        }
    };
    let outcome = resolve(f, &settings(), schema, &canonical);
    let (args, refusal) = match outcome {
        Ok(internal) => (Some(internal), None),
        Err(e) => (None, Some(e)),
    };
    Normalized {
        args,
        gap_args: Some(canonical),
        refusal,
    }
}

/// Canonical → the tool's own argument shape, resolved against the config.
fn resolve(
    f: Family,
    settings: &Settings,
    schema: Option<&Map<String, Value>>,
    canonical: &Map<String, Value>,
) -> Result<Map<String, Value>, ErrorData> {
    let mut rest = canonical.clone();
    let mut identity = Map::new();
    for k in identity_keys(f) {
        if let Some(v) = rest.remove(*k) {
            identity.insert((*k).to_string(), v);
        }
    }
    let given: Given = serde_json::from_value(Value::Object(identity.clone())).map_err(|e| {
        super::parse_refusal::unreadable_value(&format!("failed to deserialize parameters: {e}"))
    })?;
    match f {
        Family::Flat | Family::Nested | Family::Scope | Family::ScopeFlat => {
            let Some(name) = given.safe.as_deref() else {
                return Err(missing(schema, canonical, &["safe"]));
            };
            let (cfg, chain_id) = named(
                settings,
                name,
                given.expected_safe,
                given.expected_chain_id,
                None,
            )?;
            let mut id = identity_value(name, cfg, chain_id);
            if matches!(f, Family::Scope | Family::ScopeFlat) {
                if given.expected_module.is_some_and(|m| m != cfg.module) {
                    return Err(ErrorData::invalid_params(
                        "Nothing was done: this Safe's module changed since it was read. Read get_checkout_draft again.",
                        Some(json!({"code": "module_changed",
                            "next_action": {"tool": "get_checkout_draft", "args": {"safe": name}}})),
                    ));
                }
                id.insert("module".into(), cfg.module.to_checksum(None).into());
            }
            match f {
                Family::Nested => {
                    rest.insert("identity".into(), Value::Object(id));
                }
                Family::Scope => {
                    rest.insert("scope".into(), Value::Object(id));
                }
                _ => rest.extend(id),
            }
            Ok(rest)
        }
        Family::Setup => {
            // A call that names nothing but the chain is a plain setup call or a network's
            // connection change: handed over unchanged, so the tool's own guards answer it.
            if identity.values().all(Value::is_null) {
                return Ok(rest);
            }
            let Some(chain) = rest.get("chain").and_then(Value::as_str).map(str::to_owned) else {
                return Err(missing(schema, canonical, &["chain"]));
            };
            let setup = SetupIdentity {
                safe: given.safe,
                expected_safe: given.expected_safe,
                expected_chain_id: given.expected_chain_id,
                source_safe: given.source_safe,
                expected_source_safe: given.expected_source_safe,
                expected_source_chain_id: given.expected_source_chain_id,
                context_revision: given.context_revision,
                return_to: given.return_to,
            };
            if let Some(scope) =
                setup_scope::from_canonical(settings, &chain, &setup).map_err(scope_error)?
            {
                let value = setup_scope::scope_value(&scope)
                    .map_err(|e| ErrorData::internal_error(e, None))?;
                rest.insert("setup_scope".into(), value);
            }
            Ok(rest)
        }
        Family::AddChainContext => {
            let names: Vec<&str> = [
                ("source_safe", given.source_safe.is_none()),
                ("chain", given.chain.is_none()),
            ]
            .into_iter()
            .filter_map(|(n, absent)| absent.then_some(n))
            .collect();
            if !names.is_empty() {
                return Err(missing(schema, canonical, &names));
            }
            let (source, chain) = (given.source_safe.unwrap(), given.chain.unwrap());
            let (scfg, sid) = named(
                settings,
                &source,
                given.expected_source_safe,
                given.expected_source_chain_id,
                None,
            )?;
            rest.insert("source_safe".into(), source.clone().into());
            rest.insert(
                "expected_source_safe".into(),
                scfg.safe.to_checksum(None).into(),
            );
            rest.insert("expected_source_chain_id".into(), sid.into());
            rest.insert("destination_chain".into(), chain.clone().into());
            rest.insert(
                "return_to".into(),
                serde_json::to_value(
                    given
                        .return_to
                        .unwrap_or(crate::onboard::add_chain_context::ReturnTo::ManageNetworks),
                )
                .unwrap_or(Value::Null),
            );
            // An unknown network is the tool's own refusal.
            let network = crate::kit_chain::network_by_key(&chain);
            if let (Some(expected), Some(network)) = (given.expected_chain_id, network)
                && expected != network.chain_id
                && given.safe.is_none()
            {
                return Err(scope_error(refusal::network_mismatch(
                    network.key,
                    network.chain_id,
                    expected,
                )));
            }
            if let Some(name) = &given.safe {
                let (cfg, id) = named(
                    settings,
                    name,
                    given.expected_safe,
                    given.expected_chain_id,
                    None,
                )?;
                if let Some(network) = network
                    && id != network.chain_id
                {
                    return Err(scope_error(refusal::chain_mismatch(
                        name,
                        id,
                        network.chain_id,
                        None,
                    )));
                }
                rest.insert("destination_safe".into(), name.clone().into());
                rest.insert(
                    "expected_destination_safe".into(),
                    cfg.safe.to_checksum(None).into(),
                );
            } else if let Some(expected) = given.expected_safe {
                // A check on whatever destination the network resolves to;
                // it never selects one.
                rest.insert(
                    "expected_destination_safe".into(),
                    expected.to_checksum(None).into(),
                );
            }
            Ok(rest)
        }
        Family::Draft => {
            // Nothing stated beyond the tool's own fields: handed over as is.
            let Some(expected) = given.expected_chain_id else {
                return Ok(rest);
            };
            let chain = rest.get("chain").and_then(Value::as_str);
            let safe = rest.get("safe").and_then(Value::as_str);
            if safe.is_none() && chain.is_none() {
                let mut e = missing(schema, canonical, &[]);
                e.message = format!(
                    "{} The chain check needs a network: pass chain or safe.",
                    e.message.trim_end()
                )
                .into();
                return Err(e);
            }
            if let Some(name) = safe {
                named(settings, name, None, Some(expected), chain)?;
            }
            if let Some(chain) = chain {
                // Resolved exactly as the draft tools resolve it, and fail closed:
                // a stated check is never skipped.
                let Some(network) = crate::gas_top_up::feature_network(chain) else {
                    return Err(ErrorData::invalid_params(
                        format!(
                            "Nothing was done: chain \"{chain}\" is not a network Orbit knows, so expected_chain_id cannot be checked. Pass a supported chain."
                        ),
                        Some(json!({"code": "safe_chain_unknown"})),
                    ));
                };
                if network.chain_id != expected {
                    return Err(scope_error(refusal::network_mismatch(
                        network.key,
                        network.chain_id,
                        expected,
                    )));
                }
            }
            // The tools do not take the field: the check is done here.
            Ok(rest)
        }
        Family::SetAside => {
            let Some(source) = given.source_safe.as_deref() else {
                return Err(missing(schema, canonical, &["source_safe"]));
            };
            named(
                settings,
                source,
                given.expected_source_safe,
                given.expected_source_chain_id,
                None,
            )?;
            rest.insert("safe".into(), source.into());
            Ok(rest)
        }
        Family::Pair => {
            let names: Vec<&str> = [
                ("source_safe", given.source_safe.is_none()),
                ("safe", given.safe.is_none()),
            ]
            .into_iter()
            .filter_map(|(n, absent)| absent.then_some(n))
            .collect();
            if !names.is_empty() {
                return Err(missing(schema, canonical, &names));
            }
            let (source, destination) = (given.source_safe.unwrap(), given.safe.unwrap());
            let (scfg, sid) = named(
                settings,
                &source,
                given.expected_source_safe,
                given.expected_source_chain_id,
                None,
            )?;
            let (dcfg, did) = named(
                settings,
                &destination,
                given.expected_safe,
                given.expected_chain_id,
                None,
            )?;
            rest.insert(
                "source".into(),
                Value::Object(identity_value(&source, scfg, sid)),
            );
            rest.insert(
                "destination".into(),
                Value::Object(identity_value(&destination, dcfg, did)),
            );
            Ok(rest)
        }
    }
}

// ─── The call paths ─────────────────────────────────────────────────────────

impl super::Service {
    /// The MCP wire's tool call through the identity boundary: normalize, run
    /// the tool on its own argument shape, and name any gap against the
    /// published schema with the canonical arguments.
    pub(crate) async fn call_with_identity(
        &self,
        mut request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let schema = self
            .tool_router
            .get(&request.name)
            .map(|t| t.input_schema.clone());
        let norm = normalize(
            || self.settings(),
            &request.name,
            schema.as_deref(),
            request.arguments.as_ref(),
        );
        if let Some(refusal) = norm.refusal.clone() {
            return Err(refusal);
        }
        request.arguments = norm.args.clone();
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        super::inputs::name_every_gap(
            self.tool_router.call(tcc).await,
            schema.as_deref(),
            norm.gap_args.as_ref(),
        )
    }
}

#[cfg(feature = "write")] // the console is write-build only
/// What a console call carries through its dispatch: the console decodes
/// each action's arguments itself, so the boundary rides in a task-local
/// rather than through every arm.
#[derive(Debug, Clone)]
pub(crate) struct ConsoleCall {
    tool: String,
    gap_args: Option<Map<String, Value>>,
}

#[cfg(feature = "write")]
tokio::task_local! {
    static CONSOLE_CALL: ConsoleCall;
}

#[cfg(feature = "write")] // the console is write-build only
/// The console's dispatch through the same boundary as the MCP wire. `refuse`
/// turns a refusal into the console's outcome; `run` dispatches the tool's
/// own arguments. A body that is not an object is the console's own refusal,
/// so it is handed on untouched.
pub(crate) async fn console_call<O, Fut: std::future::Future<Output = O>>(
    service: &super::Service,
    tool: &str,
    input: Value,
    refuse: impl FnOnce(Result<CallToolResult, ErrorData>) -> O,
    run: impl FnOnce(Value) -> Fut,
) -> O {
    let Value::Object(args) = &input else {
        return run(input).await;
    };
    if family(tool).is_none() {
        return run(input).await;
    }
    // The published schema, as on the wire, so a refusal names every gap.
    let schema = service
        .tool_router
        .get(tool)
        .map(|t| t.input_schema.clone());
    let norm = normalize(|| service.settings(), tool, schema.as_deref(), Some(args));
    if let Some(refusal) = norm.refusal.clone() {
        return refuse(Err(refusal));
    }
    let call = ConsoleCall {
        tool: tool.to_string(),
        gap_args: norm.gap_args.clone(),
    };
    let input = Value::Object(norm.args.unwrap_or_default());
    CONSOLE_CALL.scope(call, run(input)).await
}

#[cfg(feature = "write")] // the console is write-build only
/// The schema and arguments a console parse failure names its gaps against:
/// the published schema and the canonical arguments inside [`console_call`],
/// the tool's own otherwise.
pub(crate) fn console_gap_context(
    internal: &Map<String, Value>,
    args: &Map<String, Value>,
) -> (Map<String, Value>, Map<String, Value>) {
    CONSOLE_CALL
        .try_with(|c| {
            (
                published_schema(&c.tool, internal),
                c.gap_args.clone().unwrap_or_else(|| args.clone()),
            )
        })
        .unwrap_or_else(|_| (internal.clone(), args.clone()))
}

// ─── Published schema ───────────────────────────────────────────────────────

const SAFE_DOC: &str = "Configured name of the Safe this call acts on (list_safes shows them). The name fixes the network, so an address shared by two networks is never ambiguous.";
const SETUP_SAFE_DOC: &str = "Configured name of the Safe being set up on chain, once it exists (list_safes shows them). Leave it out for a first setup.";
const EXPECTED_SAFE_DOC: &str =
    "Optional check. If given and it is not this Safe's address, nothing is done.";
const EXPECTED_CHAIN_DOC: &str = "Optional check: the EIP-155 chain id of this Safe's network, as a number (list_safes `chain_id`). If given and it is not this Safe's chain, nothing is done.";
const EXPECTED_MODULE_DOC: &str = "Optional check of the Safe's module. If given and it is not this Safe's module, nothing is done.";
const SOURCE_SAFE_DOC: &str = "Adding a network only: configured name of the Safe the network is added from (list_safes shows them).";
const PAIR_SOURCE_DOC: &str =
    "Configured name of the Safe the funds are bridged from (list_safes shows them).";
const PAIR_SAFE_DOC: &str =
    "Configured name of the Safe the funds are bridged to (list_safes shows them).";
const SET_ASIDE_SOURCE_DOC: &str =
    "Configured name of the Safe the network was being added from (list_safes shows them).";
const EXPECTED_SOURCE_SAFE_DOC: &str =
    "Optional check. If given and it is not the source Safe's address, nothing is done.";
const EXPECTED_SOURCE_CHAIN_DOC: &str =
    "Optional check. If given and it is not the source Safe's chain, nothing is done.";
const CONTEXT_REVISION_DOC: &str = "Adding a network only, and required there: the revision from get_add_chain_context or from the last add-network answer.";
const RETURN_TO_DOC: &str = "Adding a network only, optional: where the owner returns afterwards, manage_networks (default) or onboarding_completion.";
const ADD_CHAIN_DOC: &str = "The network being added.";

fn string_prop(doc: &str) -> Value {
    json!({"type": "string", "description": doc})
}
fn address_prop(doc: &str) -> Value {
    json!({"$ref": "#/$defs/EvmAddress", "description": doc})
}
fn chain_id_prop(doc: &str) -> Value {
    json!({"type": "integer", "format": "uint64", "minimum": 1, "description": doc})
}

/// The tool's input schema as published: the canonical properties only, and `required`
/// without any older field. A tool outside the table is returned unchanged.
pub(crate) fn published_schema(tool: &str, internal: &Map<String, Value>) -> Map<String, Value> {
    let Some(f) = family(tool) else {
        return internal.clone();
    };
    let mut schema = internal.clone();
    let mut required: Vec<String> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| {
            r.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut props = schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // The older forms are not published. (For set_aside_add_chain the older `safe` is
    // replaced by `source_safe`.)
    for o in old_forms(f) {
        props.remove(o.key);
        required.retain(|r| r != o.key);
    }
    let mut add = |k: &str, v: Value| {
        props.insert(k.into(), v);
    };
    match f {
        Family::Flat | Family::Nested | Family::Scope | Family::ScopeFlat => {
            add("safe", string_prop(SAFE_DOC));
            add("expected_safe", address_prop(EXPECTED_SAFE_DOC));
            add("expected_chain_id", chain_id_prop(EXPECTED_CHAIN_DOC));
            if matches!(f, Family::Scope | Family::ScopeFlat) {
                add("expected_module", address_prop(EXPECTED_MODULE_DOC));
            }
            required.retain(|r| r != "expected_safe" && r != "expected_chain_id");
            // `safe` is required on every tool that acts on a Safe.
            if !required.iter().any(|r| r == "safe") {
                required.insert(0, "safe".into());
            }
        }
        Family::Setup => {
            add("safe", string_prop(SETUP_SAFE_DOC));
            add("expected_safe", address_prop(EXPECTED_SAFE_DOC));
            add("expected_chain_id", chain_id_prop(EXPECTED_CHAIN_DOC));
            add("source_safe", string_prop(SOURCE_SAFE_DOC));
            add(
                "expected_source_safe",
                address_prop(EXPECTED_SOURCE_SAFE_DOC),
            );
            add(
                "expected_source_chain_id",
                chain_id_prop(EXPECTED_SOURCE_CHAIN_DOC),
            );
            add("context_revision", string_prop(CONTEXT_REVISION_DOC));
            add("return_to", return_to_prop());
        }
        Family::AddChainContext => {
            add("chain", string_prop(ADD_CHAIN_DOC));
            add("safe", string_prop(SETUP_SAFE_DOC));
            add("expected_safe", address_prop(EXPECTED_SAFE_DOC));
            add("expected_chain_id", chain_id_prop(EXPECTED_CHAIN_DOC));
            add("source_safe", string_prop(SOURCE_SAFE_DOC));
            add(
                "expected_source_safe",
                address_prop(EXPECTED_SOURCE_SAFE_DOC),
            );
            add(
                "expected_source_chain_id",
                chain_id_prop(EXPECTED_SOURCE_CHAIN_DOC),
            );
            add("return_to", return_to_prop());
            required.retain(|r| r == "source_safe");
            for name in ["source_safe", "chain"] {
                if !required.iter().any(|r| r == name) {
                    required.push(name.into());
                }
            }
        }
        Family::SetAside => {
            add("source_safe", string_prop(SET_ASIDE_SOURCE_DOC));
            if !required.iter().any(|r| r == "source_safe") {
                required.push("source_safe".into());
            }
            add(
                "expected_source_safe",
                address_prop(EXPECTED_SOURCE_SAFE_DOC),
            );
            add(
                "expected_source_chain_id",
                chain_id_prop(EXPECTED_SOURCE_CHAIN_DOC),
            );
        }
        Family::Draft => {
            add("expected_chain_id", chain_id_prop(EXPECTED_CHAIN_DOC));
        }
        Family::Pair => {
            for name in ["source_safe", "safe"] {
                if !required.iter().any(|r| r == name) {
                    required.push(name.into());
                }
            }
            add("source_safe", string_prop(PAIR_SOURCE_DOC));
            add(
                "expected_source_safe",
                address_prop(EXPECTED_SOURCE_SAFE_DOC),
            );
            add(
                "expected_source_chain_id",
                chain_id_prop(EXPECTED_SOURCE_CHAIN_DOC),
            );
            add("safe", string_prop(PAIR_SAFE_DOC));
            add("expected_safe", address_prop(EXPECTED_SAFE_DOC));
            add("expected_chain_id", chain_id_prop(EXPECTED_CHAIN_DOC));
        }
    }
    schema.insert("properties".into(), Value::Object(props));
    schema.insert(
        "required".into(),
        Value::Array(required.into_iter().map(Value::String).collect()),
    );
    let defs = schema
        .entry("$defs")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(defs) = defs {
        defs.entry("EvmAddress").or_insert_with(evm_address_def);
    }
    schema
}

fn return_to_prop() -> Value {
    json!({"type": "string", "enum": ["manage_networks", "onboarding_completion"],
           "description": RETURN_TO_DOC})
}

fn evm_address_def() -> Value {
    let mut v = serde_json::to_value(schemars::schema_for!(super::arg_schema::EvmAddress))
        .unwrap_or_else(|_| json!({"type": "string"}));
    if let Value::Object(o) = &mut v {
        o.remove("$schema");
        o.remove("title");
    }
    v
}

#[cfg(test)]
#[path = "identity_compat_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "identity_compat_emitters_tests.rs"]
mod emitters_tests;
