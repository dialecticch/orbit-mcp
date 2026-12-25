//! Identity guards for the existing chain-keyed setup store. No read migrates it.
use crate::settings::Settings;
use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

/// Serializes setup mutations across the input, package and runner surfaces.
/// The operator send lock remains required around signing/broadcast boundaries.
pub static MUTATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub destination_safe: Option<String>,
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_destination_safe: Option<Address>,
    pub expected_destination_chain_id: u64,
    /// Add-chain only: the configured name of the Safe this network is being
    /// added FROM. Setting this, or any of expected_source_safe,
    /// expected_source_chain_id, context_revision or return_to, means adding a
    /// network from another Safe. Leave all five out to set up or resume a
    /// Safe on its own network.
    pub source_safe: Option<String>,
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_source_safe: Option<Address>,
    pub expected_source_chain_id: Option<u64>,
    /// Add-chain only: the current `revision` from get_add_chain_context.
    pub context_revision: Option<String>,
    /// Add-chain only: where the owner returns afterwards: `manage_networks` or `onboarding_completion`.
    pub return_to: Option<super::add_chain_context::ReturnTo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub chain: String,
    pub chain_id: u64,
    pub safe: Option<String>,
    pub address: Option<Address>,
    pub module: Option<Address>,
    pub source_safe: Option<String>,
    pub source_address: Option<Address>,
    pub source_chain_id: Option<u64>,
}

/// A scope refusal that can carry the accepted form.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeError {
    pub message: String,
    pub data: Option<serde_json::Value>,
}
impl From<String> for ScopeError {
    fn from(message: String) -> Self {
        Self {
            message,
            data: None,
        }
    }
}
impl From<&str> for ScopeError {
    fn from(message: &str) -> Self {
        Self {
            message: message.into(),
            data: None,
        }
    }
}
impl ScopeError {
    /// Every setup-scope refusal carries plain `owner_words` for the page, and its technical
    /// sentence in `next` for the agent.
    pub fn into_mcp(self) -> rmcp::ErrorData {
        let mut data = match self.data {
            Some(serde_json::Value::Object(o)) => o,
            _ => serde_json::Map::new(),
        };
        let words = scope_owner_words(data.get("code").and_then(|c| c.as_str()).unwrap_or(""));
        data.entry("owner_words")
            .or_insert_with(|| serde_json::json!(words));
        data.entry("next")
            .or_insert_with(|| serde_json::json!(self.message.clone()));
        rmcp::ErrorData::invalid_params(self.message, Some(serde_json::Value::Object(data)))
    }
}

/// Plain words for the page for a setup-scope refusal, by code.
pub fn scope_owner_words(code: &str) -> &'static str {
    match code {
        "safe_required" => {
            "Pick which of your wallets on this network you mean, then continue. Nothing was changed."
        }
        "source_safe_required" => {
            "Pick the wallet you're adding this network to, then continue. Nothing was changed."
        }
        "setup_name_taken" => {
            "A wallet connected here earlier can't be used with Orbit and holds the name the new wallet needs. Ask your agent to take it out of Orbit on this device, then start again. The wallet itself stays as it is, and nothing was changed."
        }
        "context_revision_required" => {
            "This page is out of date. Open Add a network again to continue. Nothing was changed."
        }
        _ => {
            "Orbit couldn't match this step to your saved setup. Reload the page to continue. Nothing was changed."
        }
    }
}

/// The add-chain-only fields present on a scope without `source_safe`.
pub fn add_chain_fields_present(scope: &Scope) -> Vec<&'static str> {
    [
        ("expected_source_safe", scope.expected_source_safe.is_some()),
        (
            "expected_source_chain_id",
            scope.expected_source_chain_id.is_some(),
        ),
        ("context_revision", scope.context_revision.is_some()),
        ("return_to", scope.return_to.is_some()),
    ]
    .into_iter()
    .filter_map(|(name, present)| present.then_some(name))
    .collect()
}

/// A scope as a JSON object with only the fields that are set.
pub fn scope_value(scope: &Scope) -> Result<serde_json::Value, String> {
    let mut v = serde_json::to_value(scope).map_err(|e| e.to_string())?;
    if let Some(o) = v.as_object_mut() {
        o.retain(|_, x| !x.is_null());
    }
    Ok(v)
}

/// The form a refusal can hand back: `{"safe": name}` when exactly one Safe is configured on
/// this network, otherwise the choices (never guess an identity). A Safe added from another
/// Safe also carries its saved `context_revision`, read from its binding, so the form is
/// accepted when fed straight back; if that cannot be read, the refusal points to
/// `get_add_chain_context`.
fn same_chain_form(
    settings: &Settings,
    chain: &str,
    configured: &[(&String, &crate::settings::MachineConfig)],
) -> serde_json::Value {
    let forms: Result<Vec<serde_json::Value>, String> = configured
        .iter()
        .map(|(name, _)| {
            for_configured(settings, chain, name).map(|s| {
                let mut form = serde_json::json!({"safe": name});
                if let Some(revision) = s.source_safe.and(s.context_revision) {
                    form["context_revision"] = revision.into();
                }
                form
            })
        })
        .collect();
    match forms {
        Err(_) => serde_json::json!({"code": "safe_required",
            "next_action": {"tool": "get_add_chain_context"}}),
        Ok(mut forms) if forms.len() == 1 => serde_json::json!({"code": "safe_required",
            "args": forms.remove(0)}),
        Ok(forms) => serde_json::json!({"code": "safe_required", "choices": forms}),
    }
}

/// The plain refusal for a setup call that names only the chain while a Safe is set up on it.
fn safe_required(
    settings: &Settings,
    chain: &str,
    configured: &[(&String, &crate::settings::MachineConfig)],
) -> ScopeError {
    let network = crate::kit_chain::display_name(chain);
    let message = match configured {
        [(name, _)] => format!("A Safe is already set up on {network}. Pass \"safe\": \"{name}\"."),
        many => format!(
            "More than one Safe is set up on {network}. Pass \"safe\" with one of: {}.",
            many.iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    ScopeError {
        message,
        data: Some(same_chain_form(settings, chain, configured)),
    }
}

/// Whether a configured Safe counts as set up when a setup call names none. One that was connected
/// without Orbit's module, and that no setup here made, doesn't: it can't be used, so it never
/// stands in the way of setting up a wallet that can. Neither does one Orbit can't confirm as the
/// user's ([`super::connected_safe::mark_stands`]): what it offers instead is a new wallet. A setup
/// record that can't be read counts.
pub(crate) fn counts_as_set_up(settings: &Settings, cfg: &crate::settings::MachineConfig) -> bool {
    if cfg.safe.is_zero() {
        return false;
    }
    let records = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    records.set_up_here(&cfg.chain, cfg.safe) != Ok(false)
        || records.module_recorded_for(&cfg.chain, cfg.safe) != Ok(false)
        || ((!cfg.module.is_zero() || cfg.deploy_block.is_some())
            && !super::connected_safe::mark_stands(settings, cfg))
}

/// Whether any configured Safe [`counts_as_set_up`].
pub(crate) fn any_set_up(settings: &Settings) -> bool {
    settings
        .machines
        .values()
        .any(|c| counts_as_set_up(settings, c))
}

/// Refuse a new setup on `chain`, before anything is created, when a Safe that can't be used holds
/// the name setup gives its own Safe there: the new one could not be saved.
fn name_is_free(settings: &Settings, chain: &str) -> Result<(), ScopeError> {
    let name = super::corridor::machine_name(chain);
    let store = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    let made = store
        .get(chain, super::quick_setup::QuickSetupState::SafeDeployed)
        .map_err(|e| e.to_string())?
        .and_then(|r| r.actual);
    match settings.machines.get(&name) {
        Some(cfg) if !cfg.safe.is_zero() && Some(cfg.safe) != made => Err(ScopeError {
            message: format!(
                "A new wallet can't be set up on {} yet: the wallet \"{name}\" ({}) connected there earlier can't be used with Orbit, and it holds the name the new wallet needs. This step created nothing. Ask the user whether that wallet may be taken out of Orbit on this device; the wallet itself stays as it is. If they agree, call configure_safe with safe=\"{name}\" and disconnect=true, then start setup again. If that is refused, tell the user why; Dialectic can help them further.",
                crate::kit_chain::display_name(chain),
                super::connected_safe::short(&cfg.safe.to_checksum(None)),
            ),
            data: Some(serde_json::json!({"code": "setup_name_taken", "safe": name})),
        }),
        _ => Ok(()),
    }
}

/// Why no new wallet can be set up on `chain` while one that was never set up holds its name, in
/// the words the setup steps refuse with. `None` when nothing is in the way, or when the Safe with
/// that name was set up.
pub(crate) fn name_taken(settings: &Settings, chain: &str) -> Option<String> {
    let network = crate::kit_chain::network_by_key(chain)?;
    let name = super::corridor::machine_name(network.key);
    let holder = settings.machines.get(&name)?;
    if counts_as_set_up(settings, holder) {
        return None;
    }
    name_is_free(settings, network.key)
        .err()
        .filter(|e| e.data.is_some())
        .map(|e| e.message)
}

/// A status on a network where [`name_taken`]: the way out is the next step, and no other step of
/// a setup there is offered.
pub(crate) fn hold_status(body: &mut serde_json::Value, words: &str) {
    body["ready"] = serde_json::json!(false);
    body["disposition"] = serde_json::json!("setup_name_taken");
    body["summary"] = serde_json::json!(scope_owner_words("setup_name_taken"));
    body["next"] = serde_json::json!(words);
    if let Some(map) = body.as_object_mut() {
        map.remove("completion");
    }
    for stage in body["stages"].as_array_mut().into_iter().flatten() {
        if stage.get("next_action").is_some_and(|n| !n.is_null()) {
            stage["next_action"] = serde_json::json!(words);
        }
    }
}

/// The scope an owner page READ uses when its link names no Safe: the one Safe set up on that
/// network, or, of several, the one this installation's setup made there. Otherwise the scope as
/// given, so the read says which Safes there are. Never used for a setup action.
pub fn for_read(settings: &Settings, chain: &str, scope: Option<Scope>) -> Option<Scope> {
    let given = scope.clone().unwrap_or_default();
    let Some(network) = crate::kit_chain::network_by_key(chain) else {
        return scope;
    };
    if given.destination_safe.is_some()
        || given.expected_destination_safe.is_some()
        || given.source_safe.is_some()
        || (scope.is_some() && given.expected_destination_chain_id != network.chain_id)
    {
        return scope;
    }
    let set_up: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, c)| {
            crate::chain::chain_id_for(&c.chain) == Some(network.chain_id)
                && counts_as_set_up(settings, c)
        })
        .collect();
    let chosen = match set_up.as_slice() {
        [one] => Some(one.0),
        _ => {
            let made = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"))
                .get(chain, super::quick_setup::QuickSetupState::SafeDeployed)
                .ok()
                .flatten()
                .and_then(|r| r.actual);
            set_up
                .iter()
                .find(|(_, c)| Some(c.safe) == made)
                .map(|(name, _)| *name)
        }
    };
    chosen
        .and_then(|name| for_configured(settings, chain, name).ok())
        .or(scope)
}

pub fn validate(
    settings: &Settings,
    chain: &str,
    scope: Option<&Scope>,
) -> Result<Identity, String> {
    validate_detailed(settings, chain, scope).map_err(|e| e.message)
}

/// `revision` is checked before an action. It legitimately changes after the
/// action records progress; callers refresh get_add_chain_context between steps.
pub fn validate_detailed(
    settings: &Settings,
    chain: &str,
    scope: Option<&Scope>,
) -> Result<Identity, ScopeError> {
    validate_with(settings, chain, scope, false)
}

/// [`validate`] for the owner page's READ paths (the onboarding rail and the last run): a
/// configured Safe the owner connected, with no setup receipts on its chain, is shown, not
/// refused, so the page loads. Receipts of another Safe still refuse. Every write path keeps
/// [`validate`], which refuses that Safe: a run there would deploy a new Safe from recorded
/// inputs, not adopt the connected one.
pub fn validate_for_read(
    settings: &Settings,
    chain: &str,
    scope: Option<&Scope>,
) -> Result<Identity, String> {
    validate_with(settings, chain, scope, true).map_err(|e| e.message)
}

fn validate_with(
    settings: &Settings,
    chain: &str,
    scope: Option<&Scope>,
    read_only: bool,
) -> Result<Identity, ScopeError> {
    let network = crate::kit_chain::network_by_key(chain).ok_or("Unknown setup chain")?;
    let configured: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, c)| {
            !c.safe.is_zero() && crate::chain::chain_id_for(&c.chain) == Some(network.chain_id)
        })
        .collect();
    // Only a Safe that was set up needs naming; the others can be named.
    let in_the_way = configured
        .iter()
        .any(|(_, c)| counts_as_set_up(settings, c));
    let scope = match scope {
        Some(s) => s.clone(),
        None if !in_the_way => Scope {
            expected_destination_chain_id: network.chain_id,
            ..Default::default()
        },
        None => return Err(safe_required(settings, chain, &configured)),
    };
    if scope.expected_destination_chain_id != network.chain_id {
        return Err("Destination chain identity changed".into());
    }
    if !in_the_way
        && scope.destination_safe.is_none()
        && scope.source_safe.is_none()
        && any_set_up(settings)
    {
        return Err(source_safe_required(settings, network.key));
    }
    let selected = match scope.destination_safe.as_ref() {
        Some(name) => Some(
            configured
                .iter()
                .copied()
                .find(|(n, _)| *n == name)
                .ok_or("Destination Safe is not configured on this chain")?,
        ),
        None if !in_the_way => {
            if !read_only {
                name_is_free(settings, network.key)?;
            }
            None
        }
        None => return Err(safe_required(settings, chain, &configured)),
    };
    let store = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    let deployed = store
        .get(chain, super::quick_setup::QuickSetupState::SafeDeployed)
        .map_err(|e| e.to_string())?
        .and_then(|r| r.actual);
    let module = store
        .get(chain, super::quick_setup::QuickSetupState::ModuleDeployed)
        .map_err(|e| e.to_string())?
        .and_then(|r| r.actual);
    if let Some((_, cfg)) = selected {
        if scope.expected_destination_safe != Some(cfg.safe) {
            return Err("Destination Safe identity changed".into());
        }
        // Receipts of another Safe never carry over. No receipts at all is a Safe the owner
        // connected: shown on a read, refused for any setup action.
        let unreceipted_read = read_only && deployed.is_none();
        if deployed != Some(cfg.safe) && !unreceipted_read {
            return Err("Chain-keyed setup receipts do not belong to this Safe; existing state was preserved".into());
        }
        if module.is_some_and(|m| !cfg.module.is_zero() && m != cfg.module) {
            return Err("Destination module differs from setup receipts".into());
        }
    } else if scope.expected_destination_safe.is_some()
        && scope.expected_destination_safe != deployed
    {
        return Err("Saved destination Safe identity changed".into());
    }
    let mut id = Identity {
        chain: chain.into(),
        chain_id: network.chain_id,
        safe: selected.map(|(n, _)| n.clone()),
        address: selected.map(|(_, c)| c.safe).or(deployed),
        module: selected.map(|(_, c)| c.module).or(module),
        source_safe: scope.source_safe.clone(),
        source_address: scope.expected_source_safe,
        source_chain_id: scope.expected_source_chain_id,
    };
    if let Some(source) = &scope.source_safe {
        let args = super::add_chain_context::Args {
            source_safe: source.clone(),
            expected_source_safe: scope
                .expected_source_safe
                .ok_or("Expected source Safe is required")?,
            expected_source_chain_id: scope
                .expected_source_chain_id
                .ok_or("Expected source chain is required")?,
            destination_chain: chain.into(),
            destination_safe: scope.destination_safe.clone(),
            expected_destination_safe: scope.expected_destination_safe,
            return_to: scope
                .return_to
                .ok_or("Add-chain return context is required")?,
        };
        let Some(held) = scope.context_revision.as_deref() else {
            return Err(missing_revision(chain, source));
        };
        let current = super::add_chain_context::read(settings, &args)?;
        let current_revision = current["revision"].as_str().unwrap_or_default().to_string();
        // A five-part revision stands while what the user confirmed is unchanged; Orbit's own
        // progress does not make it stale. A four-part revision can't be compared and is
        // refused as such.
        if !super::add_chain_context::revision_readable(held) {
            return Err(ScopeError {
                message: "This add-network reference is from an older Orbit and can't be checked any more. Nothing was done. Read the add-network details again and confirm them with the user before continuing.".into(),
                data: Some(serde_json::json!({"code": "add_chain_revision_outdated",
                    "next_action": {"tool": "get_add_chain_context"}})),
            });
        }
        if !super::add_chain_context::revision_accepts(held, &current_revision) {
            use super::add_chain_context::{RevisionChange, revision_change};
            return Err(match revision_change(Some(held), &current_revision) {
                RevisionChange::ContextChanged => ScopeError {
                    message: "Add-chain context changed: what the user confirmed (the source Safe or the package choice) is not what was read. Read the add-network details again and confirm them with the user before continuing.".into(),
                    data: Some(serde_json::json!({"code": "add_chain_context_changed",
                        "next_action": {"tool": "get_add_chain_context"}})),
                },
                RevisionChange::OwnersChanged => ScopeError {
                    message: "Add-chain context changed: the owner list or the recorded setup answers are not what was read. Read the add-network details again and confirm them with the user before continuing.".into(),
                    data: Some(serde_json::json!({"code": "add_chain_owners_changed",
                        "next_action": {"tool": "get_add_chain_context"}})),
                },
                RevisionChange::Progressed { from_step, to_step, plan_changed } => ScopeError {
                    message: "Add-chain context changed: setup moved on since this was read. Retry with data.current_revision.".into(),
                    data: Some(serde_json::json!({"code": "add_chain_revision_changed",
                        "current_revision": current_revision,
                        "changed": {"from_step": from_step, "to_step": to_step,
                                    "package_selection_changed": plan_changed}})),
                },
            });
        }
    } else if !add_chain_fields_present(&scope).is_empty() {
        return Err(ScopeError {
            message: "Incomplete add-chain source context: these fields are only for adding a network from another Safe. Remove them to set up this Safe on its own network, or add source_safe to add a network.".into(),
            data: Some(serde_json::json!({"code": "add_chain_fields_without_source",
                "present": add_chain_fields_present(&scope)})),
        });
    }
    let binding = binding_path(settings, chain);
    match std::fs::read(&binding) {
        Ok(raw) => {
            let saved: Identity =
                serde_json::from_slice(&raw).map_err(|_| "Setup scope binding is unreadable")?;
            if saved.chain_id != id.chain_id
                || saved.source_safe != id.source_safe
                || saved.source_address != id.source_address
                || saved.source_chain_id != id.source_chain_id
                || saved.address.is_some_and(|a| id.address != Some(a))
                || saved
                    .safe
                    .as_ref()
                    .is_some_and(|n| id.safe.as_ref() != Some(n))
                || saved
                    .module
                    .filter(|m| !m.is_zero())
                    .is_some_and(|m| id.module != Some(m))
            {
                return Err("Setup scope belongs to another source or destination; no chain store was reassigned".into());
            }
            // Once deployed, enrich the response only. Reads never rewrite a binding.
            if id.module == Some(Address::ZERO) {
                id.module = saved.module;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Setup scope could not be read: {e}").into()),
    }
    Ok(id)
}

/// Adding a network with no source Safe named.
fn source_safe_required(settings: &Settings, chain: &str) -> ScopeError {
    ScopeError {
        message: format!(
            "Adding {} needs the explicit source Safe: pass source_safe with the configured name of the Safe it is added from (list_safes shows them).",
            crate::kit_chain::display_name(chain)
        ),
        data: Some(serde_json::json!({"code": "source_safe_required",
            "choices": refusal::names(settings)})),
    }
}

/// An add-network write without the revision the user confirmed.
fn missing_revision(chain: &str, source: &str) -> ScopeError {
    ScopeError {
        message: format!(
            "Adding {} from {source} needs context_revision: pass the revision from get_add_chain_context or from the last add-network answer.",
            crate::kit_chain::display_name(chain)
        ),
        data: Some(serde_json::json!({"code": "context_revision_required",
            "next_action": {"tool": "get_add_chain_context",
                "args": {"source_safe": source, "chain": crate::kit_chain::canonicalize(chain)}}})),
    }
}

/// The canonical setup identity: flat fields, all optional, the chain
/// passed beside it. See [`from_canonical`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct SetupIdentity {
    pub safe: Option<String>,
    pub expected_safe: Option<Address>,
    pub expected_chain_id: Option<u64>,
    pub source_safe: Option<String>,
    pub expected_source_safe: Option<Address>,
    pub expected_source_chain_id: Option<u64>,
    pub context_revision: Option<String>,
    pub return_to: Option<super::add_chain_context::ReturnTo>,
}

/// Plain refusals shared by every surface that resolves a Safe by name.
/// Each names the exact fix.
pub(crate) mod refusal {
    use super::ScopeError;
    use crate::settings::Settings;
    use alloy::primitives::Address;

    /// The configured names with a real address.
    pub(crate) fn names(settings: &Settings) -> Vec<String> {
        settings
            .machines
            .iter()
            .filter(|(_, c)| !c.safe.is_zero())
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// `Base (8453)`, or `chain 12345` for an id Orbit does not know.
    pub(crate) fn chain_label(chain_id: u64) -> String {
        crate::kit_chain::SUPPORTED
            .iter()
            .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
            .find(|c| c.chain_id == chain_id)
            .map(|c| format!("{} ({chain_id})", crate::kit_chain::display_name(c.key)))
            .unwrap_or_else(|| format!("chain {chain_id}"))
    }

    pub(crate) fn unknown_safe(settings: &Settings, name: &str) -> ScopeError {
        let names = names(settings);
        ScopeError {
            message: if names.is_empty() {
                format!("No Safe named \"{name}\" is set up in Orbit, and no Safe is set up yet.")
            } else {
                format!(
                    "No Safe named \"{name}\" is set up in Orbit. Use one of: {}.",
                    names.join(", ")
                )
            },
            data: Some(serde_json::json!({"code": "safe_not_configured", "choices": names})),
        }
    }

    pub(crate) fn address_mismatch(name: &str, configured: Address, given: Address) -> ScopeError {
        let (configured, given) = (configured.to_checksum(None), given.to_checksum(None));
        ScopeError {
            message: format!(
                "Nothing was done: the Safe named \"{name}\" is at {configured}, not {given}. Use the name of the Safe at {given} (list_safes), or check with the user which Safe they mean."
            ),
            data: Some(serde_json::json!({"code": "safe_address_mismatch"})),
        }
    }

    /// The chain named and the chain id stated disagree, with no Safe named.
    pub(crate) fn network_mismatch(chain_key: &str, chain_id: u64, given: u64) -> ScopeError {
        ScopeError {
            message: format!(
                "Nothing was done: chain \"{chain_key}\" is {}, not {}. Pass the chain you mean, or leave out expected_chain_id.",
                chain_label(chain_id),
                chain_label(given)
            ),
            data: Some(serde_json::json!({"code": "safe_chain_mismatch"})),
        }
    }

    /// `chain_key`, when the tool takes `chain`, is offered as the other fix.
    pub(crate) fn chain_mismatch(
        name: &str,
        configured: u64,
        given: u64,
        chain_key: Option<&str>,
    ) -> ScopeError {
        let wanted = crate::kit_chain::SUPPORTED
            .iter()
            .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
            .find(|c| c.chain_id == given)
            .map(|c| crate::kit_chain::display_name(c.key))
            .unwrap_or_else(|| format!("chain {given}"));
        let mut message = format!(
            "Nothing was done: \"{name}\" is set up on {}, not {}. Pass the Safe set up on {wanted}",
            chain_label(configured),
            chain_label(given)
        );
        match chain_key {
            Some(key) => message.push_str(&format!(", or chain \"{key}\".")),
            None => message.push('.'),
        }
        ScopeError {
            message,
            data: Some(serde_json::json!({"code": "safe_chain_mismatch"})),
        }
    }
}

/// Resolve the canonical setup identity into the scope the setup guards
/// read. Never a guess: a name selects a Safe, an address never does, and the
/// chain is always the one passed. `Ok(None)` is a plain first setup.
pub fn from_canonical(
    settings: &Settings,
    chain: &str,
    given: &SetupIdentity,
) -> Result<Option<Scope>, ScopeError> {
    let network = crate::kit_chain::network_by_key(chain).ok_or("Unknown setup chain")?;
    let label = crate::kit_chain::display_name(network.key);
    let chain_id_of = |cfg: &crate::settings::MachineConfig| crate::chain::chain_id_for(&cfg.chain);
    let configured: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, c)| !c.safe.is_zero() && chain_id_of(c) == Some(network.chain_id))
        .collect();
    // The destination: by name only.
    let destination = match &given.safe {
        Some(name) => {
            let cfg = settings
                .machines
                .get(name)
                .filter(|c| !c.safe.is_zero())
                .ok_or_else(|| refusal::unknown_safe(settings, name))?;
            let id = chain_id_of(cfg).ok_or("Unknown setup chain")?;
            if id != network.chain_id {
                return Err(ScopeError {
                    message: format!(
                        "{name} is set up on {}. To add {label} from it, pass it as source_safe.",
                        crate::kit_chain::display_name(&cfg.chain)
                    ),
                    data: Some(serde_json::json!({"code": "safe_on_another_chain",
                        "args": {"source_safe": name, "chain": network.key}})),
                });
            }
            if let Some(expected) = given.expected_safe
                && expected != cfg.safe
            {
                return Err(refusal::address_mismatch(name, cfg.safe, expected));
            }
            Some((name.clone(), cfg.safe))
        }
        None if configured
            .iter()
            .any(|(_, c)| counts_as_set_up(settings, c)) =>
        {
            return Err(safe_required(settings, chain, &configured));
        }
        None => None,
    };
    if let Some(expected) = given.expected_chain_id
        && expected != network.chain_id
    {
        return Err(match &destination {
            Some((name, _)) => refusal::chain_mismatch(name, network.chain_id, expected, None),
            None => refusal::network_mismatch(network.key, network.chain_id, expected),
        });
    }
    // The source: by name, or from the network's saved binding (exact evidence).
    let saved: Option<Identity> = match std::fs::read(binding_path(settings, network.key)) {
        Ok(raw) => {
            Some(serde_json::from_slice(&raw).map_err(|_| "Setup scope binding is unreadable")?)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Setup scope could not be read: {e}").into()),
    };
    let source = match &given.source_safe {
        Some(name) => {
            let cfg = settings
                .machines
                .get(name)
                .filter(|c| !c.safe.is_zero())
                .ok_or_else(|| refusal::unknown_safe(settings, name))?;
            if let Some(expected) = given.expected_source_safe
                && expected != cfg.safe
            {
                return Err(refusal::address_mismatch(name, cfg.safe, expected));
            }
            let id = chain_id_of(cfg).ok_or("Unknown source chain")?;
            if let Some(expected) = given.expected_source_chain_id
                && expected != id
            {
                return Err(refusal::chain_mismatch(name, id, expected, None));
            }
            Some((name.clone(), cfg.safe, id))
        }
        None => match saved.as_ref().and_then(|b| {
            Some((
                b.source_safe.clone()?,
                b.source_address?,
                b.source_chain_id?,
            ))
        }) {
            Some((name, address, chain_id)) => {
                // A check the caller stated is compared, never overwritten
                // by the binding's own values.
                if let Some(expected) = given.expected_source_safe
                    && expected != address
                {
                    return Err(refusal::address_mismatch(&name, address, expected));
                }
                if let Some(expected) = given.expected_source_chain_id
                    && expected != chain_id
                {
                    return Err(refusal::chain_mismatch(&name, chain_id, expected, None));
                }
                Some((name, address, chain_id))
            }
            None if destination.is_none() && any_set_up(settings) => {
                return Err(source_safe_required(settings, network.key));
            }
            None => None,
        },
    };
    if let Some((name, _, _)) = &source
        && given.context_revision.is_none()
    {
        return Err(missing_revision(network.key, name));
    }
    let scope = Scope {
        destination_safe: destination.as_ref().map(|(n, _)| n.clone()),
        expected_destination_safe: destination
            .as_ref()
            .map(|(_, a)| *a)
            .or(given.expected_safe),
        expected_destination_chain_id: network.chain_id,
        source_safe: source.as_ref().map(|(n, _, _)| n.clone()),
        expected_source_safe: source
            .as_ref()
            .map(|(_, a, _)| *a)
            .or(given.expected_source_safe),
        expected_source_chain_id: source
            .as_ref()
            .map(|(_, _, id)| *id)
            .or(given.expected_source_chain_id),
        context_revision: given.context_revision.clone(),
        return_to: given.return_to.or(source
            .as_ref()
            .map(|_| super::add_chain_context::ReturnTo::ManageNetworks)),
    };
    let empty = Scope {
        expected_destination_chain_id: network.chain_id,
        ..Default::default()
    };
    Ok((scope_value(&scope)? != scope_value(&empty)?).then_some(scope))
}

/// An add-network call that changed what the user confirmed answers
/// with the new `context_revision`, so the next call carries it instead of
/// re-reading get_add_chain_context. Called under [`MUTATION`], after the
/// write. Outside an add-network setup the answer is left as it is.
pub fn add_context_revision(
    answer: &mut serde_json::Value,
    settings: &Settings,
    chain: &str,
    scope: Option<&Scope>,
) {
    let Some(scope) = scope.filter(|s| s.source_safe.is_some()) else {
        return;
    };
    let (Some(source), Some(address), Some(chain_id), Some(return_to)) = (
        scope.source_safe.clone(),
        scope.expected_source_safe,
        scope.expected_source_chain_id,
        scope.return_to,
    ) else {
        return;
    };
    let args = super::add_chain_context::Args {
        source_safe: source,
        expected_source_safe: address,
        expected_source_chain_id: chain_id,
        destination_chain: chain.into(),
        destination_safe: scope.destination_safe.clone(),
        expected_destination_safe: scope.expected_destination_safe,
        return_to,
    };
    if let Ok(context) = super::add_chain_context::read(settings, &args)
        && let Some(revision) = context["revision"].as_str()
        && let Some(obj) = answer.as_object_mut()
    {
        obj.insert("context_revision".into(), revision.into());
    }
}

/// Resolve a destination-only entry back to its persisted source-bound journey.
/// Reads never enrich/reassign the saved binding; the normal guards verify both
/// configured identities and the destination deployment receipts before return.
pub fn resume_for_configured(settings: &Settings, name: &str) -> Result<Option<Identity>, String> {
    let cfg = settings
        .machines
        .get(name)
        .ok_or("Destination Safe is not configured")?;
    let chain = crate::kit_chain::network_by_key(&cfg.chain)
        .ok_or("Unknown setup chain")?
        .key;
    let scope = for_configured(settings, chain, name)?;
    if scope.source_safe.is_none() {
        return Ok(None);
    }
    validate(settings, chain, Some(&scope)).map(Some)
}

/// The add-a-network setups in progress FROM `source`: a binding whose source is that Safe
/// (name, address and chain id), whose run has started and not completed or whose setup
/// answers were recorded before any run, whose destination Safe has not finished its first
/// setup, and which has not been set aside. [`set_aside`] removes it from this list without
/// touching any receipt; a later run brings it back.
///
/// `setup_complete` is Orbit's own first-setup predicate (`Service::first_setup_complete`).
/// The run record alone cannot say a setup is done: a run stops at the owner's setup batch,
/// which the owner executes in the Safe app, and finishing setup afterwards never rewrites it.
pub fn in_progress_for_source(
    settings: &Settings,
    source: &str,
    setup_complete: impl Fn(&str, &crate::settings::MachineConfig) -> bool,
) -> Vec<Identity> {
    let Some(source_cfg) = settings.machines.get(source) else {
        return Vec::new();
    };
    let source_chain_id = crate::chain::chain_id_for(&source_cfg.chain);
    let store = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    // Every network a Safe can be added on, as `bind` and `set_aside` accept it.
    crate::kit_chain::SUPPORTED
        .iter()
        .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
        .filter_map(|chain| {
            let raw = std::fs::read(binding_path(settings, chain.key)).ok()?;
            let id: Identity = serde_json::from_slice(&raw).ok()?;
            // A run has started, or the setup answers were recorded under this binding before
            // the first run.
            let complete = match super::last_run::read(&store, chain.key) {
                Some(run) => run.complete,
                // A record that exists but cannot be read proves nothing; never list it from
                // the answers alone.
                None if store.last_run_path(chain.key).exists() => return None,
                None => !matches!(
                    store.get(
                        chain.key,
                        super::quick_setup::QuickSetupState::CollectInputs
                    ),
                    Ok(Some(super::quick_setup::Receipt {
                        inputs: Some(_),
                        ..
                    }))
                ),
            };
            // The destination Safe this binding names, on this network at this address, has
            // finished its first setup.
            let finished = id
                .safe
                .as_deref()
                .and_then(|name| settings.machines.get_key_value(name))
                .filter(|(_, cfg)| {
                    crate::chain::chain_id_for(&cfg.chain) == Some(id.chain_id)
                        && !cfg.safe.is_zero()
                        && id.address.is_none_or(|a| a == cfg.safe)
                })
                .is_some_and(|(name, cfg)| setup_complete(name, cfg));
            let set_aside = std::fs::read(set_aside_path(settings, chain.key))
                .is_ok_and(|marker| marker == raw);
            (id.source_safe.as_deref() == Some(source)
                && id.source_address == Some(source_cfg.safe)
                && id.source_chain_id.is_some()
                && id.source_chain_id == source_chain_id
                && !complete
                && !finished
                && !set_aside)
                .then_some(id)
        })
        .collect()
}

/// A Safe with a real address is configured on this network. Its
/// connection can change without setup scope, whatever setup progress is saved.
pub fn configured_on(settings: &Settings, chain: &str) -> bool {
    let Some(network) = crate::kit_chain::network_by_key(chain) else {
        return false;
    };
    settings.machines.values().any(|c| {
        !c.safe.is_zero() && crate::chain::chain_id_for(&c.chain) == Some(network.chain_id)
    })
}

/// Setup progress is saved for this network and its last run did not
/// finish: a scope binding, receipts, answers or a run log exist. Read only;
/// used for wording, never to change or judge that progress.
pub fn setup_progress_saved(settings: &Settings, chain: &str) -> bool {
    let Some(network) = crate::kit_chain::network_by_key(chain) else {
        return false;
    };
    let chain = network.key;
    let store = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    if super::last_run::read(&store, chain).is_some_and(|run| run.complete) {
        return false;
    }
    binding_path(settings, chain).exists()
        || store
            .last_run_path(chain)
            .parent()
            .and_then(|dir| std::fs::read_dir(dir).ok())
            .is_some_and(|mut entries| entries.next().is_some())
}

/// The add-a-network destination on `chain`, from exact
/// evidence only: the network's source-bound binding and its `SafeDeployed`
/// receipt. Returns the configured machine at the receipt's address, with the
/// binding (whose `source_*` fields identify the source). Never an address
/// guess: an owner-brought source's new Safe has a different address.
pub fn recorded_destination(settings: &Settings, chain: &str) -> Option<(String, Identity)> {
    let chain = crate::kit_chain::network_by_key(chain)?.key;
    let raw = std::fs::read(binding_path(settings, chain)).ok()?;
    let id: Identity = serde_json::from_slice(&raw).ok()?;
    id.source_safe.as_ref()?;
    let store = super::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    // A finished setup no longer names its destination.
    if super::last_run::read(&store, chain).is_some_and(|run| run.complete) {
        return None;
    }
    let deployed = store
        .get(chain, super::quick_setup::QuickSetupState::SafeDeployed)
        .ok()??
        .actual?;
    if id.address.is_some_and(|a| a != deployed) {
        return None;
    }
    settings
        .machines
        .iter()
        .find(|(_, cfg)| {
            crate::kit_chain::canonicalize(&cfg.chain) == chain
                && cfg.safe == deployed
                && cfg.module != Address::ZERO
        })
        .map(|(name, _)| (name.clone(), id))
}

fn set_aside_path(settings: &Settings, chain: &str) -> std::path::PathBuf {
    settings
        .state_dir()
        .join("quick-setup")
        .join(format!("_scope_{}.set_aside", hex::encode(chain)))
}

/// Set an unfinished add-a-network setup aside.
/// Only the resume suggestion changes: the binding and every receipt stay, so
/// choosing that network again resumes from what was already done. Refused
/// unless the binding is `source`'s.
pub fn set_aside(settings: &Settings, source: &str, chain: &str) -> Result<(), String> {
    let chain = crate::kit_chain::network_by_key(chain)
        .ok_or("Unknown network")?
        .key;
    let raw = std::fs::read(binding_path(settings, chain))
        .map_err(|_| "There is no add-a-network setup in progress on this network.")?;
    let id: Identity = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let source_cfg = settings
        .machines
        .get(source)
        .ok_or("That Safe is not configured.")?;
    if id.source_safe.as_deref() != Some(source)
        || id.source_address != Some(source_cfg.safe)
        || id.source_chain_id.is_none()
        || id.source_chain_id != crate::chain::chain_id_for(&source_cfg.chain)
    {
        return Err("That setup belongs to another Safe.".into());
    }
    crate::perms::write_private(&set_aside_path(settings, chain), &raw).map_err(|e| e.to_string())
}

fn binding_path(settings: &Settings, chain: &str) -> std::path::PathBuf {
    settings
        .state_dir()
        .join("quick-setup")
        .join(format!("_scope_{}.json", hex::encode(chain)))
}

/// Called under MUTATION after validation, before the first chain-store write.
pub fn bind(settings: &Settings, id: &Identity) -> Result<(), String> {
    use std::io::Write;
    // A run on this network makes it active again.
    let _ = std::fs::remove_file(set_aside_path(settings, &id.chain));
    let path = binding_path(settings, &id.chain);
    let parent = path.parent().ok_or("Missing setup scope directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let _guard = {
        use std::os::unix::fs::OpenOptionsExt;
        let guard = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(parent.join("_scope.lock"))
            .map_err(|e| e.to_string())?;
        match crate::file_lock::ExclusiveFileLock::try_lock(guard) {
            Ok(Some(lock)) => lock,
            _ => {
                return Err(
                    "Another setup scope mutation is running; retry after it finishes".into(),
                );
            }
        }
    };
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec(id).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    match file.persist_noclobber(&path) {
        Ok(_) => {
            std::fs::File::open(parent)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let saved: Identity =
                serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if saved.chain_id != id.chain_id
                || saved.source_safe != id.source_safe
                || saved.source_address != id.source_address
                || saved.source_chain_id != id.source_chain_id
                || saved.address.is_some_and(|a| id.address != Some(a))
                || saved
                    .safe
                    .as_ref()
                    .is_some_and(|s| id.safe.as_ref() != Some(s))
            {
                return Err(
                    "Concurrent setup scope changed; existing chain store preserved".into(),
                );
            }
            if (saved.address.is_none() && id.address.is_some())
                || (saved.safe.is_none() && id.safe.is_some())
                || (saved.module.is_none() && id.module.is_some())
            {
                crate::perms::write_private(
                    &path,
                    &serde_json::to_vec(id).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
                std::fs::File::open(parent)
                    .and_then(|f| f.sync_all())
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

pub fn from_query(q: &std::collections::BTreeMap<String, String>) -> Result<Option<Scope>, String> {
    let Some(raw) = q.get("setup_scope") else {
        return Ok(None);
    };
    serde_json::from_str(raw)
        .map(Some)
        .map_err(|e| format!("Invalid setup_scope: {e}"))
}

/// A named reviewed artifact owns its own identity, unlike the legacy
/// chain-wide runner receipts. Imported Safes and replacement roots therefore
/// do not need to claim another Safe's Quick Setup store to recover a review.
pub fn validate_artifact(
    settings: &Settings,
    chain: &str,
    scope: Option<&Scope>,
) -> Result<Identity, String> {
    let scope = scope.ok_or("Exact destination scope is required")?;
    if scope.source_safe.is_some() {
        return validate(settings, chain, Some(scope));
    }
    if scope.expected_source_safe.is_some()
        || scope.expected_source_chain_id.is_some()
        || scope.context_revision.is_some()
        || scope.return_to.is_some()
    {
        return Err("Incomplete add-chain context".into());
    }
    let name = scope
        .destination_safe
        .as_ref()
        .ok_or("Exact destination Safe is required")?;
    let cfg = settings
        .machines
        .get(name)
        .ok_or("Unknown destination Safe")?;
    let chain_id = crate::chain::chain_id_for(chain).ok_or("Unknown destination chain")?;
    if scope.expected_destination_chain_id != chain_id
        || crate::chain::chain_id_for(&cfg.chain) != Some(chain_id)
        || scope.expected_destination_safe != Some(cfg.safe)
        || cfg.safe.is_zero()
    {
        return Err("Reviewed destination identity changed".into());
    }
    Ok(Identity {
        chain: cfg.chain.clone(),
        chain_id,
        safe: Some(name.clone()),
        address: Some(cfg.safe),
        module: Some(cfg.module),
        source_safe: None,
        source_address: None,
        source_chain_id: None,
    })
}

/// Internal callers already hold the exact Safe mutation guard. This does not
/// expose an implicit-destination wire fallback; legacy ambiguous stores refuse.
pub fn for_configured(settings: &Settings, chain: &str, name: &str) -> Result<Scope, String> {
    let cfg = settings.machines.get(name).ok_or("Unknown destination")?;
    let mut scope = Scope {
        destination_safe: Some(name.into()),
        expected_destination_safe: Some(cfg.safe),
        expected_destination_chain_id: crate::chain::chain_id_for(chain).ok_or("Unknown chain")?,
        ..Default::default()
    };
    if let Ok(raw) = std::fs::read(binding_path(settings, chain)) {
        let saved: Identity = serde_json::from_slice(&raw).map_err(|_| "Unreadable setup scope")?;
        if let Some(source) = saved.source_safe {
            let args = super::add_chain_context::Args {
                source_safe: source.clone(),
                expected_source_safe: saved.source_address.ok_or("Missing source identity")?,
                expected_source_chain_id: saved.source_chain_id.ok_or("Missing source chain")?,
                destination_chain: chain.into(),
                destination_safe: Some(name.into()),
                expected_destination_safe: Some(cfg.safe),
                return_to: super::add_chain_context::ReturnTo::ManageNetworks,
            };
            let current = super::add_chain_context::read(settings, &args)?;
            scope.source_safe = Some(source);
            scope.expected_source_safe = Some(args.expected_source_safe);
            scope.expected_source_chain_id = Some(args.expected_source_chain_id);
            scope.return_to = Some(args.return_to);
            scope.context_revision = current["revision"].as_str().map(str::to_owned);
        }
    }
    Ok(scope)
}

/// Recheck after awaits without requiring the old destination-progress revision.
/// A changed source context before writes is checked with validate; after a
/// runner advances receipts only immutable source/destination identities remain.
pub fn same_identity(before: &Identity, after: &Identity) -> bool {
    before.chain_id == after.chain_id
        && before.safe == after.safe
        && before.address == after.address
        && before.module == after.module
        && before.source_safe == after.source_safe
        && before.source_address == after.source_address
        && before.source_chain_id == after.source_chain_id
}

#[cfg(all(test, feature = "write"))]
mod tests {
    use super::*;
    use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
    fn deployed(settings: &Settings, name: &str) {
        let cfg = &settings.machines[name];
        Store::new(settings.state_dir().join("quick-setup"))
            .put(&Receipt {
                state: QuickSetupState::SafeDeployed,
                chain: cfg.chain.clone(),
                actual: Some(cfg.safe),
                predicted: Some(cfg.safe),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }
    fn source_scope(settings: &Settings) -> Scope {
        let cfg = &settings.machines["demo"];
        let args = super::super::add_chain_context::Args {
            source_safe: "demo".into(),
            expected_source_safe: cfg.safe,
            expected_source_chain_id: 1,
            destination_chain: "base".into(),
            destination_safe: None,
            expected_destination_safe: None,
            return_to: super::super::add_chain_context::ReturnTo::ManageNetworks,
        };
        let read = super::super::add_chain_context::read(settings, &args).unwrap();
        Scope {
            source_safe: Some("demo".into()),
            expected_source_safe: Some(cfg.safe),
            expected_source_chain_id: Some(1),
            context_revision: read["revision"].as_str().map(str::to_owned),
            return_to: Some(args.return_to),
            expected_destination_chain_id: 8453,
            ..Default::default()
        }
    }
    #[tokio::test]
    async fn configured_destination_resumes_only_its_saved_source_without_rebinding() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = svc.pipeline().settings.clone();
        let scope = source_scope(&settings);
        let identity = validate(&settings, "base", Some(&scope)).unwrap();
        bind(&settings, &identity).unwrap();
        let raw = std::fs::read(binding_path(&settings, "base")).unwrap();
        let mut destination = settings.machines["demo"].clone();
        destination.chain = "base".into();
        settings
            .machines
            .insert("base-safe".into(), destination.clone());
        deployed(&settings, "base-safe");
        let direct = Scope {
            destination_safe: Some("base-safe".into()),
            expected_destination_safe: Some(destination.safe),
            expected_destination_chain_id: 8453,
            ..Default::default()
        };
        assert!(validate(&settings, "base", Some(&direct)).is_err());
        let resumed = resume_for_configured(&settings, "base-safe")
            .unwrap()
            .unwrap();
        assert_eq!(resumed.safe.as_deref(), Some("base-safe"));
        assert_eq!(resumed.source_safe.as_deref(), Some("demo"));
        assert_eq!(resumed.address, resumed.source_address); // same address, distinct chains
        assert_eq!(resumed.chain_id, 8453);
        assert_eq!(resumed.source_chain_id, Some(1));
        assert_eq!(std::fs::read(binding_path(&settings, "base")).unwrap(), raw);
        settings.machines.get_mut("base-safe").unwrap().safe = Address::repeat_byte(88);
        assert!(resume_for_configured(&settings, "base-safe").is_err());
        settings.machines.insert("base-safe".into(), destination);
        settings.machines.get_mut("demo").unwrap().safe = Address::repeat_byte(99);
        assert!(resume_for_configured(&settings, "base-safe").is_err());
        assert_eq!(std::fs::read(binding_path(&settings, "base")).unwrap(), raw);
    }

    /// Through the real context: setup moving on does not make a five-part revision stale;
    /// the recorded answers changing still refuse with no blind retry.
    #[tokio::test]
    async fn progress_keeps_the_revision_but_changed_owner_answers_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.pipeline().settings.clone();
        let scope = source_scope(&settings);
        let store = Store::new(settings.state_dir().join("quick-setup"));
        let receipt = |state, actual: Option<Address>, inputs| Receipt {
            state,
            chain: "base".into(),
            actual,
            predicted: actual,
            detail: Default::default(),
            expected_owners: None,
            inputs,
        };
        // Setup moves on (a Safe was deployed): the same revision still stands.
        store
            .put(&receipt(
                QuickSetupState::SafeDeployed,
                Some(Address::repeat_byte(0x44)),
                None,
            ))
            .unwrap();
        assert!(validate_detailed(&settings, "base", Some(&scope)).is_ok());
        // The recorded owner answers change: no blind retry is offered.
        let inputs: crate::onboard::quick_setup::QuickSetupInputs = serde_json::from_value(
            serde_json::json!({"signers": [format!("{:?}", Address::repeat_byte(0x55))], "threshold": 1}),
        )
        .unwrap();
        store
            .put(&receipt(QuickSetupState::CollectInputs, None, Some(inputs)))
            .unwrap();
        let err = validate_detailed(&settings, "base", Some(&scope)).unwrap_err();
        let data = err.data.expect("structured");
        assert_eq!(data["code"], "add_chain_owners_changed");
        assert!(data.get("current_revision").is_none());
        assert_eq!(data["next_action"]["tool"], "get_add_chain_context");
    }

    /// The form handed back by a refusal is accepted when fed straight back, for a plain Safe
    /// and for one added from another Safe.
    #[tokio::test]
    async fn the_prefilled_form_is_accepted_when_fed_back() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = svc.pipeline().settings.clone();
        let fed_back = |settings: &Settings, chain: &str, data: &serde_json::Value| {
            let given: SetupIdentity = serde_json::from_value(data["args"].clone()).unwrap();
            let scope = from_canonical(settings, chain, &given).unwrap();
            validate(settings, chain, scope.as_ref())
        };
        // Plain same-chain Safe.
        deployed(&settings, "demo");
        let err = validate_detailed(&settings, "mainnet", None).unwrap_err();
        let data = err.data.unwrap();
        assert_eq!(data["args"], serde_json::json!({"safe": "demo"}));
        assert!(fed_back(&settings, "mainnet", &data).is_ok());
        // A Safe added from another Safe: the form carries its revision.
        let scope = source_scope(&settings);
        let identity = validate(&settings, "base", Some(&scope)).unwrap();
        bind(&settings, &identity).unwrap();
        let mut destination = settings.machines["demo"].clone();
        destination.chain = "base".into();
        settings.machines.insert("base-safe".into(), destination);
        deployed(&settings, "base-safe");
        let err = validate_detailed(&settings, "base", None).unwrap_err();
        let data = err.data.unwrap();
        assert_eq!(data["args"]["safe"], "base-safe");
        assert!(data["args"]["context_revision"].is_string(), "{data}");
        assert!(fed_back(&settings, "base", &data).is_ok(), "{data}");
    }

    #[tokio::test]
    async fn initial_read_is_inert_and_configured_destinations_are_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = svc.pipeline().settings.clone();
        assert!(validate(&settings, "mainnet", None).is_err());
        let scope = for_configured(&settings, "mainnet", "demo").unwrap();
        assert!(
            validate(&settings, "mainnet", Some(&scope)).is_err(),
            "unbound receipts cannot migrate to this Safe"
        );
        deployed(&settings, "demo");
        assert!(validate(&settings, "mainnet", Some(&scope)).is_ok());
        let cfg = settings.machines["demo"].clone();
        settings.machines.insert(
            "second".into(),
            crate::settings::MachineConfig {
                safe: Address::repeat_byte(8),
                ..cfg
            },
        );
        assert!(validate(&settings, "mainnet", None).is_err());
        assert!(
            validate(
                &settings,
                "mainnet",
                Some(&for_configured(&settings, "mainnet", "second").unwrap())
            )
            .is_err()
        );
        settings.machines.clear();
        let before = std::fs::read_dir(dir.path()).unwrap().count();
        assert!(validate(&settings, "base", None).is_ok());
        assert_eq!(before, std::fs::read_dir(dir.path()).unwrap().count());
        assert!(!binding_path(&settings, "base").exists());
    }
    #[tokio::test]
    async fn add_chain_revision_source_and_resume_binding_are_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = svc.pipeline().settings.clone();
        let scope = source_scope(&settings);
        assert!(validate(&settings, "base", None).is_err());
        let identity = validate(&settings, "base", Some(&scope)).unwrap();
        bind(&settings, &identity).unwrap();
        let raw = std::fs::read(binding_path(&settings, "base")).unwrap();
        assert_eq!(validate(&settings, "base", Some(&scope)).unwrap(), identity);
        assert_eq!(std::fs::read(binding_path(&settings, "base")).unwrap(), raw);
        let mut stale = scope.clone();
        stale.context_revision = Some("old".into());
        assert!(validate(&settings, "base", Some(&stale)).is_err());
        stale = scope.clone();
        stale.expected_source_safe = Some(Address::repeat_byte(9));
        assert!(validate(&settings, "base", Some(&stale)).is_err());
        // The source module is not part of what the user confirmed.
        settings.machines.get_mut("demo").unwrap().module = Address::repeat_byte(8);
        assert!(validate(&settings, "base", Some(&scope)).is_ok());
        let mut moved = settings.clone();
        moved.machines.get_mut("demo").unwrap().safe = Address::repeat_byte(7);
        assert!(
            validate(&moved, "base", Some(&scope)).is_err(),
            "a source address change invalidates the scope"
        );
        let fresh = source_scope(&settings);
        assert!(validate(&settings, "base", Some(&fresh)).is_ok());
        settings
            .machines
            .insert("other".into(), settings.machines["demo"].clone());
        let mut other = fresh.clone();
        other.source_safe = Some("other".into());
        let args = super::super::add_chain_context::Args {
            source_safe: "other".into(),
            expected_source_safe: other.expected_source_safe.unwrap(),
            expected_source_chain_id: 1,
            destination_chain: "base".into(),
            destination_safe: None,
            expected_destination_safe: None,
            return_to: other.return_to.unwrap(),
        };
        other.context_revision =
            super::super::add_chain_context::read(&settings, &args).unwrap()["revision"]
                .as_str()
                .map(str::to_owned);
        assert!(
            validate(&settings, "base", Some(&other))
                .unwrap_err()
                .contains("no chain store was reassigned")
        );
        assert_eq!(std::fs::read(binding_path(&settings, "base")).unwrap(), raw);
    }
    #[tokio::test]
    async fn unavailable_scope_is_not_absent_and_query_rejects_untrusted_fields() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.pipeline().settings.clone();
        let scope = source_scope(&settings);
        let path = binding_path(&settings, "base");
        std::fs::create_dir_all(&path).unwrap();
        assert!(
            validate(&settings, "base", Some(&scope))
                .unwrap_err()
                .contains("could not be read")
        );
        let mut query = std::collections::BTreeMap::new();
        query.insert("setup_scope".into(), "{\"approve\":true}".into());
        assert!(from_query(&query).is_err());
    }

    #[tokio::test]
    async fn queued_input_write_rechecks_destination_before_any_mutation() {
        use std::{future::Future, task::Poll};
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.pipeline().settings.clone();
        let scope = crate::tools::tests::fixture_setup_scope(&svc);
        let pipeline = svc.pipeline();
        let guard = pipeline.send_lock.lock().await;
        let args = crate::tools::RecordQuickSetupInputsArgs {
            setup_scope: Some(scope),
            chain: "mainnet".into(),
            setup_plan: None,
            signers: vec![settings.machines["demo"].safe.to_checksum(None)],
            threshold: 1,
            tier: Some("free".into()),
            preset: None,
            balance_anchor: None,
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        };
        let mut write = std::pin::pin!(
            svc.record_quick_setup_inputs(rmcp::handler::server::wrapper::Parameters(args))
        );
        std::future::poll_fn(|cx| {
            assert!(write.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        let store = Store::new(settings.state_dir().join("quick-setup"));
        let mut receipt = store
            .get("mainnet", QuickSetupState::SafeDeployed)
            .unwrap()
            .unwrap();
        receipt.actual = Some(Address::repeat_byte(9));
        store.put(&receipt).unwrap();
        drop(guard);
        assert!(write.await.unwrap_err().message.contains("do not belong"));
        assert!(
            store
                .get("mainnet", QuickSetupState::CollectInputs)
                .unwrap()
                .is_none()
        );
        assert!(!binding_path(&settings, "mainnet").exists());
    }
}

#[cfg(test)]
mod in_progress_tests {
    use super::*;

    /// Coming back to Add a network mid-setup resumes it instead of asking for the network
    /// again; a finished one is not resumed.
    #[test]
    fn a_source_finds_its_unfinished_add_network_setup() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings: Settings = toml::from_str("").unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        let source_address = Address::repeat_byte(0x11);
        let mut source: crate::settings::MachineConfig = toml::from_str(&format!(
            "chain = \"base\"\nsafe = \"{source_address}\"\nmodule = \"{}\"\n",
            Address::repeat_byte(0x12)
        ))
        .unwrap();
        source.default_context = true;
        settings.machines.insert("base-safe".into(), source);
        let id = Identity {
            chain: "mainnet".into(),
            chain_id: 1,
            safe: None,
            address: None,
            module: None,
            source_safe: Some("base-safe".into()),
            source_address: Some(source_address),
            source_chain_id: Some(8453),
        };
        bind(&settings, &id).unwrap();
        // Bound but nothing recorded: not in progress (never a guess).
        assert!(in_progress_for_source(&settings, "base-safe", |_, _| false).is_empty());
        let store = super::super::quick_setup::Store::new(dir.path().join("quick-setup"));
        // The setup answers were recorded and the user left before the first run (for example
        // at the fund step): resumed from the binding.
        store
            .put(&super::super::quick_setup::Receipt {
                state: super::super::quick_setup::QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(super::super::quick_setup::QuickSetupInputs::d3_only(
                    vec![Address::repeat_byte(0x33)],
                    1,
                )),
            })
            .unwrap();
        assert_eq!(
            in_progress_for_source(&settings, "base-safe", |_, _| false),
            vec![id.clone()]
        );
        // Set aside before any run: not suggested;
        // choosing the network again brings it back.
        set_aside(&settings, "base-safe", "mainnet").unwrap();
        assert!(in_progress_for_source(&settings, "base-safe", |_, _| false).is_empty());
        bind(&settings, &id).unwrap();
        assert_eq!(
            in_progress_for_source(&settings, "base-safe", |_, _| false),
            vec![id.clone()]
        );
        // An unreadable last-run record proves nothing: never listed from the
        // answers alone (it may record a finished setup).
        std::fs::create_dir_all(store.last_run_path("mainnet").parent().unwrap()).unwrap();
        std::fs::write(store.last_run_path("mainnet"), b"corrupt").unwrap();
        assert!(in_progress_for_source(&settings, "base-safe", |_, _| false).is_empty());
        let run = |complete| {
            super::super::last_run::record(
                &store,
                &super::super::last_run::LastRun::now(
                    "mainnet",
                    "fund",
                    complete,
                    None,
                    None,
                    vec![],
                ),
            )
        };
        run(false);
        assert_eq!(
            in_progress_for_source(&settings, "base-safe", |_, _| false),
            vec![id.clone()]
        );
        assert!(in_progress_for_source(&settings, "other", |_, _| false).is_empty());
        // Another Safe under the same name (re-pointed source) does not match.
        let mut repointed = settings.clone();
        repointed.machines.get_mut("base-safe").unwrap().safe = Address::repeat_byte(0x22);
        assert!(in_progress_for_source(&repointed, "base-safe", |_, _| false).is_empty());
        // Set aside by the owner: not suggested; a later run brings it back.
        assert!(set_aside(&settings, "other", "mainnet").is_err());
        set_aside(&settings, "base-safe", "mainnet").unwrap();
        assert!(in_progress_for_source(&settings, "base-safe", |_, _| false).is_empty());
        bind(&settings, &id).unwrap();
        assert_eq!(
            in_progress_for_source(&settings, "base-safe", |_, _| false),
            vec![id.clone()]
        );
        // Completed: not in progress.
        run(true);
        assert!(in_progress_for_source(&settings, "base-safe", |_, _| false).is_empty());
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "setup_scope_canonical_tests.rs"]
mod canonical_tests;

#[cfg(test)]
mod scope_error_tests {
    #[tokio::test]
    async fn a_missing_scope_returns_the_accepted_same_chain_form() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let settings = svc.settings();
        let chain = settings.machines["demo"].chain.clone();
        let err = super::validate_detailed(&settings, &chain, None).unwrap_err();
        assert_eq!(
            err.message, "A Safe is already set up on Ethereum. Pass \"safe\": \"demo\".",
            "{}",
            err.message
        );
        let data = err.data.expect("structured");
        assert_eq!(data["code"], "safe_required");
        assert_eq!(
            data["args"],
            serde_json::json!({"safe": "demo"}),
            "same-chain form carries no source fields"
        );
        assert!(
            super::validate(&settings, &chain, None).is_err(),
            "String API unchanged"
        );
    }

    #[test]
    fn add_chain_fields_without_a_source_say_which_mode_they_imply() {
        let scope = super::Scope {
            expected_destination_chain_id: 8453,
            return_to: Some(crate::onboard::add_chain_context::ReturnTo::ManageNetworks),
            ..Default::default()
        };
        assert_eq!(super::add_chain_fields_present(&scope), vec!["return_to"]);
    }
}

#[cfg(test)]
mod owner_words_tests {
    /// Scope refusals carry plain words for the page and keep the technical sentence in `next`.
    #[test]
    fn scope_refusals_carry_owner_words() {
        let plain = super::ScopeError::from("Source context unavailable").into_mcp();
        let data = plain.data.unwrap();
        assert_eq!(data["next"], "Source context unavailable");
        let words = data["owner_words"].as_str().unwrap();
        assert!(
            words.contains("Nothing was changed") && !words.contains('_'),
            "{words}"
        );
        let coded = super::ScopeError {
            message: "Adding Ethereum needs the explicit source Safe: pass source_safe".into(),
            data: Some(
                serde_json::json!({"code": "source_safe_required", "choices": ["base-safe"]}),
            ),
        }
        .into_mcp();
        let data = coded.data.unwrap();
        assert_eq!(data["code"], "source_safe_required");
        assert_eq!(data["choices"][0], "base-safe");
        let words = data["owner_words"].as_str().unwrap();
        assert!(words.starts_with("Pick the wallet"), "{words}");
        assert!(
            !words.contains("source_safe") && !words.contains("-safe"),
            "{words}"
        );
        assert!(data["next"].as_str().unwrap().contains("source_safe"));
    }
}
