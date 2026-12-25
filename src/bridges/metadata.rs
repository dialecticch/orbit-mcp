//! Signed deployment facts and explicitly directed CCTP paths (manifest v5).
//! These are discovery facts, not a replacement for root or spending permission.

use std::collections::{BTreeMap, BTreeSet};

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

use crate::packages::{PackageManifest, registry::InstalledPackage};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeConfiguration {
    pub version: u32,
    pub protocol: String,
    pub deployments: BTreeMap<String, Deployment>,
    pub paths: Vec<DirectedPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub domain: u32,
    pub usdc: Address,
    pub token_messenger: Address,
    pub message_transmitter: Address,
    pub registry: Address,
    pub encoder: Address,
    pub bridge_id: u16,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub standard: bool,
    pub fast: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Finality {
    Standard,
    Fast,
}

impl Finality {
    pub fn supported_by(self, deployment: &Deployment) -> bool {
        match self {
            Self::Standard => deployment.capabilities.standard,
            Self::Fast => deployment.capabilities.fast,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectedPath {
    pub from_chain: u64,
    pub to_chain: u64,
    pub enabled: bool,
    pub finality: Finality,
}

/// Persist with a sent operation: a later package edit must not retarget its claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub from_chain: u64,
    pub to_chain: u64,
    pub source: Deployment,
    pub destination: Deployment,
    pub finality: Finality,
    /// Sending module captured with the operation, not a manifest deployment field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_sender: Option<Address>,
}

const MAX_CHAIN_ID: u64 = (1 << 53) - 1;

impl BridgeConfiguration {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.protocol != "cctp-v2" {
            return Err("bridge_configuration requires version 1 and protocol cctp-v2".into());
        }
        let mut domains = BTreeSet::new();
        for (key, deployment) in &self.deployments {
            let id: u64 = key.parse().map_err(|_| "invalid deployment chain ID")?;
            if id == 0 || id > MAX_CHAIN_ID || id.to_string() != *key {
                return Err(format!("non-canonical deployment chain ID {key}"));
            }
            if !domains.insert(deployment.domain) {
                return Err(format!("duplicate CCTP domain {}", deployment.domain));
            }
            if deployment.bridge_id != super::BridgeKind::CctpV2.id() {
                return Err(format!("chain {id}: CCTP requires registry bridge ID 3"));
            }
            for (field, address) in [
                ("usdc", deployment.usdc),
                ("token_messenger", deployment.token_messenger),
                ("message_transmitter", deployment.message_transmitter),
                ("registry", deployment.registry),
                ("encoder", deployment.encoder),
            ] {
                if address.is_zero() {
                    return Err(format!("chain {id}: {field} must be nonzero"));
                }
            }
        }
        let mut seen = BTreeSet::new();
        for path in &self.paths {
            if path.from_chain == 0
                || path.to_chain == 0
                || path.from_chain > MAX_CHAIN_ID
                || path.to_chain > MAX_CHAIN_ID
                || path.from_chain == path.to_chain
            {
                return Err("bridge path requires distinct positive safe-integer chain IDs".into());
            }
            if !seen.insert((path.from_chain, path.to_chain)) {
                return Err("duplicate directed bridge path".into());
            }
            let source = self.deployments.get(&path.from_chain.to_string());
            if source.is_none() || !self.deployments.contains_key(&path.to_chain.to_string()) {
                return Err("bridge path is missing a deployment endpoint".into());
            }
            if !path.finality.supported_by(source.unwrap()) {
                return Err("bridge path finality is unsupported by its source deployment".into());
            }
        }
        Ok(())
    }

    pub fn route(&self, from: u64, to: u64) -> Option<Route> {
        self.paths
            .iter()
            .find(|p| p.enabled && p.from_chain == from && p.to_chain == to)?;
        self.declared_route(from, to)
    }

    fn declared_route(&self, from: u64, to: u64) -> Option<Route> {
        let path = self
            .paths
            .iter()
            .find(|p| p.from_chain == from && p.to_chain == to)?;
        Some(Route {
            from_chain: from,
            to_chain: to,
            source: self.deployments.get(&from.to_string())?.clone(),
            destination: self.deployments.get(&to.to_string())?.clone(),
            finality: path.finality,
            message_sender: None,
        })
    }
}

/// Reject disagreement with the permissions a consumer of `bridges` would see.
///
/// The manifest's top-level sections. A module's `additional_registries`
/// entry is checked the same way when [`super::selection::select`] picks it.
pub fn validate_manifest(manifest: &PackageManifest) -> Result<(), String> {
    validate_sections(
        &manifest.schema_version,
        &super::selection::select(manifest, &super::selection::BridgeScope::Published),
    )
}

/// [`validate_manifest`] over one selected set of bridge sections.
pub fn validate_sections(
    schema_version: &str,
    sections: &super::selection::BridgeSections<'_>,
) -> Result<(), String> {
    let Some(config) = sections.configuration else {
        return if schema_version.split('.').next() == Some("5") {
            Err("schema-5 manifests require bridge_configuration".into())
        } else {
            Ok(())
        };
    };
    // Schema 6 is a superset of 5: the configuration is optional there.
    if schema_version != "5" && schema_version != "6" {
        return Err("bridge_configuration requires manifest schema_version 5".into());
    }
    config.validate()?;
    let mut expected: BTreeSet<(u64, u64)> = config
        .paths
        .iter()
        .filter(|p| p.enabled)
        .map(|p| (p.from_chain, p.to_chain))
        .collect();
    for lane in sections
        .bridges
        .iter()
        .filter(|b| b.bridge_id == 3 || b.protocol.as_deref() == Some("cctp-v2"))
    {
        if lane.bridge_id != 3 || lane.protocol.as_deref() != Some("cctp-v2") {
            return Err("schema-5 CCTP lanes require protocol cctp-v2 and bridge ID 3".into());
        }
        if !expected.remove(&(lane.from_chain, lane.to_chain)) {
            return Err("CCTP lane has no unique enabled explicit path".into());
        }
        let source = &config.deployments[&lane.from_chain.to_string()];
        if lane
            .token
            .as_deref()
            .and_then(|t| t.parse::<Address>().ok())
            != Some(source.usdc)
        {
            return Err("CCTP lane token differs from its source deployment USDC".into());
        }
    }
    if !expected.is_empty() {
        return Err("enabled CCTP path has no corresponding permission lane".into());
    }
    Ok(())
}

/// Do not pick the first package when signed deployment facts disagree.
///
/// The deployment facts a send uses (USDC, token messenger, domains) come only from installs
/// whose stored signed manifest verifies against the curator's pinned key
/// ([`InstalledPackage::pinned_trust`]). An unpinned, self-signed, mismatched or
/// signed-bytes-less install is ignored; when it is the one that declares this path, the
/// refusal says so and names the next step.
///
/// `scope` is the sending module's registry: only the sections
/// [`super::selection::select`] picks for it are read.
pub fn route_from_installed(
    packages: &[InstalledPackage],
    trusted: &BTreeMap<String, Address>,
    scope: &super::selection::BridgeScope,
    from: u64,
    to: u64,
) -> Result<Route, String> {
    let pinned = crate::packages::registry::PinnedInstalls::of(packages, trusted);
    route_from_manifests(&pinned.manifests, scope, from, to).map_err(|refusal| {
        let declares = |m: &PackageManifest| {
            super::selection::select(m, scope)
                .configuration
                .is_some_and(|c| c.route(from, to).is_some())
        };
        let legacy: Vec<&str> = pinned
            .needs_reverification
            .iter()
            .filter(|p| declares(&p.manifest))
            .map(|p| p.package_id.as_str())
            .collect();
        if !legacy.is_empty() {
            return crate::packages::registry::reverification_message(&legacy);
        }
        let untrusted: Vec<&str> = pinned
            .untrusted
            .iter()
            .filter(|(id, _)| {
                packages
                    .iter()
                    .any(|p| &p.package_id == id && declares(&p.manifest))
            })
            .map(|(id, _)| id.as_str())
            .collect();
        if !untrusted.is_empty() {
            return format!(
                "{refusal}. `{}` declares this path but is not signed by a curator Orbit \
                 trusts, so Orbit does not use it to move funds",
                untrusted.join("`, `")
            );
        }
        refusal
    })
}

/// [`route_from_installed`] over manifests that already passed the pin check.
fn route_from_manifests(
    manifests: &[PackageManifest],
    scope: &super::selection::BridgeScope,
    from: u64,
    to: u64,
) -> Result<Route, String> {
    let mut deployments: BTreeMap<String, Deployment> = BTreeMap::new();
    let mut domains: BTreeMap<u32, String> = BTreeMap::new();
    let mut route = None;
    let mut unverified: Vec<String> = Vec::new();
    for manifest in manifests {
        let sections = super::selection::select(manifest, scope);
        if let Some(why) = sections.unverified() {
            unverified.push(why.to_string());
            continue;
        }
        validate_sections(&manifest.schema_version, &sections)?;
        let Some(config) = sections.configuration else {
            continue;
        };
        for (chain, deployment) in &config.deployments {
            if deployments.get(chain).is_some_and(|old| old != deployment)
                || domains
                    .get(&deployment.domain)
                    .is_some_and(|old| old != chain)
            {
                return Err("installed packages disagree on CCTP deployment identity".into());
            }
            deployments.insert(chain.clone(), deployment.clone());
            domains.insert(deployment.domain, chain.clone());
        }
        if let Some(candidate) = config.route(from, to) {
            if route.as_ref().is_some_and(|old| old != &candidate) {
                return Err("installed packages disagree on directed CCTP path".into());
            }
            route = Some(candidate);
        }
    }
    route.ok_or_else(|| {
        if unverified.is_empty() {
            format!("no enabled signed CCTP path {from} → {to}; install a compatible schema-5 package and review its root permissions")
        } else {
            format!(
                "no verified CCTP path {from} → {to}: {}",
                unverified.join("; ")
            )
        }
    })
}

pub fn route_for_machine(
    settings: &crate::settings::Settings,
    machine: &str,
    scope: &super::selection::BridgeScope,
    to: u64,
) -> crate::Result<Route> {
    let cfg = settings
        .machines
        .get(machine)
        .ok_or_else(|| crate::Error::UnknownMachine(machine.into()))?;
    let from = crate::chain::chain_id_for(&cfg.chain)
        .ok_or_else(|| crate::Error::InvalidParams("unknown CCTP source chain".into()))?;
    let packages =
        crate::packages::registry::PackageRegistry::new(settings.registry_dir()).list(machine)?;
    route_from_installed(
        &packages,
        &settings.packages.trusted_curators,
        scope,
        from,
        to,
    )
    .map_err(crate::Error::InvalidParams)
}

/// Disabled send paths remain usable to observe and recover transfers already burned.
///
/// Deliberately not narrowed to pinned installs: these routes only find and finish transfers
/// that already left the Safe. A send takes its facts from [`route_for_machine`]; a claim uses
/// the route recorded with its send when there is one, and must match Circle's attested message.
///
/// `scope` is the module's registry; a package whose sections for it
/// cannot be established contributes no route.
pub fn tracking_routes(
    settings: &crate::settings::Settings,
    machine: &str,
    scope: &super::selection::BridgeScope,
) -> crate::Result<Vec<Route>> {
    let cfg = settings
        .machines
        .get(machine)
        .ok_or_else(|| crate::Error::UnknownMachine(machine.into()))?;
    let from = crate::chain::chain_id_for(&cfg.chain)
        .ok_or_else(|| crate::Error::InvalidParams("unknown CCTP source chain".into()))?;
    let packages =
        crate::packages::registry::PackageRegistry::new(settings.registry_dir()).list(machine)?;
    let mut routes = BTreeMap::new();
    for package in &packages {
        let sections = super::selection::select(&package.manifest, scope);
        if sections.unverified().is_some() {
            continue;
        }
        validate_sections(&package.manifest.schema_version, &sections)
            .map_err(crate::Error::InvalidParams)?;
        let Some(config) = sections.configuration else {
            continue;
        };
        for path in config.paths.iter().filter(|p| p.from_chain == from) {
            let route = config
                .declared_route(from, path.to_chain)
                .expect("validated endpoints");
            if routes
                .values()
                .any(|old: &Route| old.source != route.source)
                || routes.get(&path.to_chain).is_some_and(|old| old != &route)
            {
                return Err(crate::Error::InvalidParams(
                    "conflicting CCTP tracking deployment metadata".into(),
                ));
            }
            routes.insert(path.to_chain, route);
        }
    }
    Ok(routes.into_values().collect())
}

impl Route {
    pub fn validate(&self) -> Result<(), String> {
        BridgeConfiguration {
            version: 1,
            protocol: "cctp-v2".into(),
            deployments: BTreeMap::from([
                (self.from_chain.to_string(), self.source.clone()),
                (self.to_chain.to_string(), self.destination.clone()),
            ]),
            paths: vec![DirectedPath {
                from_chain: self.from_chain,
                to_chain: self.to_chain,
                enabled: true,
                finality: self.finality,
            }],
        }
        .validate()
    }

    /// Bind the Circle v2 message to this route and the recorded recipient/token/amount.
    /// Header: version, source/destination domains, nonce, sender, recipient,
    /// destinationCaller, finality fields. Burn body: version, token, recipient,
    /// amount, sender, maxFee, feeExecuted, expirationBlock, optional hook data.
    pub fn matches_message(
        &self,
        message: &[u8],
        recipient: Address,
        amount: alloy::primitives::U256,
        minimum: alloy::primitives::U256,
    ) -> Result<(), String> {
        self.validate()?;
        if message.len() < 376 {
            return Err("truncated CCTP v2 message".into());
        }
        let sender = self
            .message_sender
            .ok_or("CCTP message has no recorded source module")?;
        let max_fee = amount
            .checked_sub(minimum)
            .ok_or("CCTP recorded output floor exceeds input")?;
        let threshold = match self.finality {
            Finality::Standard => 2000,
            Finality::Fast => 1000,
        };
        let word32 =
            |offset: usize| u32::from_be_bytes(message[offset..offset + 4].try_into().unwrap());
        let address_word = |offset: usize, address: Address| {
            message[offset..offset + 32] == address.into_word()[..]
        };
        if word32(0) != 1
            || word32(4) != self.source.domain
            || word32(8) != self.destination.domain
            || !address_word(44, self.source.token_messenger)
            || !address_word(76, self.destination.token_messenger)
            || word32(140) != threshold
            || word32(144) < threshold
            || word32(148) != 1
            || !address_word(152, self.source.usdc)
            || !address_word(184, recipient)
            || alloy::primitives::U256::from_be_slice(&message[216..248]) != amount
            || !address_word(248, sender)
            || alloy::primitives::U256::from_be_slice(&message[280..312]) != max_fee
            || alloy::primitives::U256::from_be_slice(&message[312..344]) > max_fee
        {
            return Err("CCTP message differs from recorded deployment, sender, recipient, amount, fee budget or finality".into());
        }
        Ok(())
    }

    /// [`Self::matches_message`], and anyone may claim it: what every claim needs.
    pub fn verify_message(
        &self,
        message: &[u8],
        recipient: Address,
        amount: alloy::primitives::U256,
        minimum: alloy::primitives::U256,
    ) -> Result<(), String> {
        self.matches_message(message, recipient, amount, minimum)?;
        if message[108..140].iter().any(|v| *v != 0) {
            return Err(super::claim_pass::NAMED_CLAIMER.into());
        }
        Ok(())
    }
}

/// The claim and its rendered manual remedy share exactly the same binding checks.
pub fn verify_pending_message(p: &super::PendingBridge, message: &[u8]) -> Result<(), String> {
    check_pending_message(p, message, Route::verify_message)
}

/// The same for watching only: the message is this transfer's, whoever may claim it.
pub fn matches_pending_message(p: &super::PendingBridge, message: &[u8]) -> Result<(), String> {
    check_pending_message(p, message, Route::matches_message)
}

/// The destination block from which on the attestation is no longer accepted; `None` when the
/// message sets none.
///
/// Before adding a network built on Arbitrum: Circle counts this in Ethereum blocks there, not in
/// the network's own, so comparing it with the network's newest block would be wrong. Orbit
/// supports none of them today.
pub(crate) fn expiration_block(message: &[u8]) -> Option<alloy::primitives::U256> {
    let block = alloy::primitives::U256::from_be_slice(message.get(344..376)?);
    (!block.is_zero()).then_some(block)
}

fn check_pending_message(
    p: &super::PendingBridge,
    message: &[u8],
    check: impl Fn(
        &Route,
        &[u8],
        Address,
        alloy::primitives::U256,
        alloy::primitives::U256,
    ) -> Result<(), String>,
) -> Result<(), String> {
    let route = p
        .cctp_route
        .as_ref()
        .ok_or("CCTP claim requires recorded deployment metadata")?;
    if crate::chain::chain_id_for(&p.source_chain) != Some(route.from_chain)
        || crate::chain::chain_id_for(&p.dest_chain) != Some(route.to_chain)
        || p.dest_chain_id != route.to_chain
        || p.input_token.parse::<Address>().ok() != Some(route.source.usdc)
        || p.output_token.parse::<Address>().ok() != Some(route.destination.usdc)
    {
        return Err("CCTP recorded token or chain differs from deployment".into());
    }
    check(
        route,
        message,
        p.recipient
            .parse()
            .map_err(|_| "invalid recorded claim recipient")?,
        p.input_amount
            .parse()
            .map_err(|_| "invalid recorded claim amount")?,
        p.min_output_amount
            .parse()
            .map_err(|_| "invalid recorded output floor")?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{
        test_support::{VECTORS_KEY, demo_manifest, sign_manifest},
        verify_manifest,
    };
    use serde_json::{Value, json};

    fn fixture() -> Value {
        let mut value = demo_manifest("test/bridges", None);
        value["schema_version"] = json!("5");
        value["access"] = json!({"min_tier":"free"});
        let mut deployments = serde_json::Map::new();
        for (chain, domain, suffix) in [(1, 0, 11), (8453, 6, 12), (999, 19, 13)] {
            deployments.insert(
                chain.to_string(),
                json!({
                    "domain":domain, "usdc":format!("0x{suffix:040x}"),
                    "token_messenger":"0x0000000000000000000000000000000000000021",
                    "message_transmitter":"0x0000000000000000000000000000000000000022",
                    "registry":"0x0000000000000000000000000000000000000023",
                    "encoder":"0x0000000000000000000000000000000000000024",
                    "bridge_id":3,"capabilities":{"standard":true,"fast":chain!=999}
                }),
            );
        }
        let mut paths = vec![];
        let mut lanes = vec![];
        for from in [1, 8453, 999] {
            for to in [1, 8453, 999] {
                if from != to {
                    paths.push(json!({"from_chain":from,"to_chain":to,"enabled":true,"finality":"standard"}));
                    lanes.push(json!({"bridgeId":3,"protocol":"cctp-v2","from_chain":from,"to_chain":to,"token":deployments[&from.to_string()]["usdc"],"requirements":[]}));
                }
            }
        }
        value["bridge_configuration"] =
            json!({"version":1,"protocol":"cctp-v2","deployments":deployments,"paths":paths});
        value["bridges"] = json!(lanes);
        value
    }

    fn signed(mut value: Value) -> crate::Result<PackageManifest> {
        sign_manifest(&mut value, VECTORS_KEY);
        verify_manifest(&value)
    }

    #[test]
    fn exact_producer_fixtures_verify_with_only_enabled_paths() {
        for (bytes, enabled) in [
            (
                include_str!("../../tests/fixtures/cctp-migrated-paths.unsigned.json"),
                2,
            ),
            (
                include_str!("../../tests/fixtures/cctp-six-paths.unsigned.json"),
                6,
            ),
        ] {
            let mut value: Value = serde_json::from_str(bytes).unwrap();
            // The producer file is unsigned. Preserve its bridge data exactly;
            // substitute only a disposable curator identity for signature tests.
            value["curator"]["pubkey"] = json!(crate::packages::test_support::VECTORS_ADDR);
            let original_lanes = value["bridges"].clone();
            let manifest = signed(value).unwrap();
            let config = manifest.bridge_configuration.as_ref().unwrap();
            assert_eq!(config.paths.iter().filter(|p| p.enabled).count(), enabled);
            assert_eq!(
                manifest.bridges.iter().filter(|b| b.bridge_id == 3).count(),
                enabled
            );
            // Keep all requirements/caps/other protocols byte-for-byte in the signed source.
            fn without_absent_optionals(mut value: Value) -> Value {
                match &mut value {
                    Value::Object(fields) => {
                        fields.retain(|_, v| !v.is_null());
                        for v in fields.values_mut() {
                            *v = without_absent_optionals(v.take());
                        }
                    }
                    Value::Array(items) => {
                        for v in items {
                            *v = without_absent_optionals(v.take());
                        }
                    }
                    _ => {}
                }
                value
            }
            assert!(
                without_absent_optionals(serde_json::to_value(&manifest.bridges).unwrap())
                    == original_lanes,
                "producer lane requirements/caps must be retained"
            );
        }
    }

    #[test]
    fn signed_six_direction_configuration_and_access_verify() {
        let manifest = signed(fixture()).unwrap();
        let config = manifest.bridge_configuration.as_ref().unwrap();
        assert_eq!(config.paths.len(), 6);
        for (from, to) in [
            (1, 8453),
            (1, 999),
            (8453, 1),
            (8453, 999),
            (999, 1),
            (999, 8453),
        ] {
            assert!(config.route(from, to).is_some());
        }
        assert!(!crate::packages::requires_paid_entitlement(&manifest).unwrap());
    }

    #[test]
    fn disabled_path_emits_no_permission_and_never_disables_reverse() {
        let mut value = fixture();
        value["bridge_configuration"]["paths"][0]["enabled"] = json!(false);
        assert!(
            signed(value.clone()).is_err(),
            "retaining the disabled lane must refuse"
        );
        value["bridges"].as_array_mut().unwrap().remove(0);
        let manifest = signed(value).unwrap();
        let config = manifest.bridge_configuration.unwrap();
        assert!(config.route(1, 8453).is_none());
        assert!(config.route(8453, 1).is_some());
    }

    #[test]
    fn disabled_all_or_absent_reverse_never_expands_permissions() {
        let mut value = fixture();
        value["bridge_configuration"]["paths"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        value["bridges"].as_array_mut().unwrap().truncate(1);
        let manifest = signed(value.clone()).unwrap();
        assert!(
            manifest
                .bridge_configuration
                .unwrap()
                .route(8453, 1)
                .is_none()
        );
        value["bridge_configuration"]["paths"][0]["enabled"] = json!(false);
        value["bridges"] = json!([]);
        assert!(
            signed(value)
                .unwrap()
                .bridge_configuration
                .unwrap()
                .route(1, 8453)
                .is_none()
        );
    }

    #[test]
    fn unsupported_shapes_and_mismatched_permissions_refuse_even_when_signed() {
        for mutate in [
            |v: &mut Value| v["schema_version"] = json!("4"),
            |v: &mut Value| v["schema_version"] = json!("5.0"),
            |v: &mut Value| v["schema_version"] = json!("5.foo"),
            |v: &mut Value| {
                v.as_object_mut().unwrap().remove("bridge_configuration");
                v["bridges"] = json!([]);
            },
            |v: &mut Value| v["bridges"][0]["protocol"] = json!("across"),
            |v: &mut Value| {
                v["bridges"][0].as_object_mut().unwrap().remove("protocol");
            },
            |v: &mut Value| v["bridges"][0]["bridgeId"] = json!(1),
            |v: &mut Value| v["bridge_configuration"]["version"] = json!(2),
            |v: &mut Value| v["bridge_configuration"]["unknown"] = json!(true),
            |v: &mut Value| v["bridge_configuration"]["paths"][0]["to_chain"] = json!(1),
            |v: &mut Value| v["bridge_configuration"]["deployments"]["999"]["domain"] = json!(6),
            |v: &mut Value| {
                v["bridge_configuration"]["deployments"]["999"]["encoder"] =
                    json!("0x0000000000000000000000000000000000000000")
            },
            |v: &mut Value| v["bridge_configuration"]["paths"][4]["finality"] = json!("fast"),
            |v: &mut Value| {
                v["bridges"][0]["token"] = json!("0x0000000000000000000000000000000000000099")
            },
            |v: &mut Value| v["bridges"].as_array_mut().unwrap().truncate(1),
            |v: &mut Value| v["bridge_configuration"] = Value::Null,
        ] {
            let mut value = fixture();
            mutate(&mut value);
            assert!(signed(value).is_err());
        }
    }

    #[test]
    fn deployment_tampering_invalidates_the_manifest_signature() {
        let mut value = fixture();
        sign_manifest(&mut value, VECTORS_KEY);
        value["bridge_configuration"]["deployments"]["999"]["encoder"] =
            json!("0x0000000000000000000000000000000000000099");
        assert!(verify_manifest(&value).is_err());
    }

    // ── installed deployment facts are taken only from pinned installs ──

    fn pin_to_vectors() -> BTreeMap<String, Address> {
        BTreeMap::from([(
            "dialectic".to_string(),
            crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
        )])
    }

    /// An install as `install_package` records it: the parsed manifest and
    /// the signed bytes it came from.
    fn installed_from(value: &Value, keep_bytes: bool) -> InstalledPackage {
        let manifest = verify_manifest(value).unwrap();
        InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: keep_bytes.then(|| serde_json::to_string(value).unwrap()),
        }
    }

    fn signed_value(mut value: Value, key: &str) -> Value {
        sign_manifest(&mut value, key);
        value
    }

    #[test]
    fn a_pinned_install_supplies_the_route() {
        let pkg = installed_from(&signed_value(fixture(), VECTORS_KEY), true);
        let route = route_from_installed(
            &[pkg],
            &pin_to_vectors(),
            &crate::bridges::selection::BridgeScope::Published,
            1,
            8453,
        )
        .unwrap();
        assert_eq!(route.from_chain, 1);
        assert_eq!(route.to_chain, 8453);
    }

    #[test]
    fn route_from_installed_ignores_an_unpinned_or_self_signed_install() {
        // Curator `dialectic` signed by a key that is not its pin: the
        // shipped pin applies when config pins nothing.
        let wrong_key = installed_from(&signed_value(fixture(), VECTORS_KEY), true);
        let err = route_from_installed(
            &[wrong_key],
            &BTreeMap::new(),
            &crate::bridges::selection::BridgeScope::Published,
            1,
            8453,
        )
        .unwrap_err();
        assert!(
            err.contains("not signed by a curator Orbit trusts"),
            "{err}"
        );

        // A curator with no pin anywhere: self-signed, integrity only.
        let mut value = fixture();
        value["curator"]["id"] = json!("someone-new");
        let self_signed = installed_from(&signed_value(value, VECTORS_KEY), true);
        let err = route_from_installed(
            std::slice::from_ref(&self_signed),
            &pin_to_vectors(),
            &crate::bridges::selection::BridgeScope::Published,
            1,
            8453,
        )
        .unwrap_err();
        assert!(
            err.contains("not signed by a curator Orbit trusts"),
            "{err}"
        );

        // An unpinned install never contributes facts beside a pinned one
        // either: its deployments would otherwise have conflicted.
        let mut other = fixture();
        other["package_id"] = json!("someone/other");
        other["curator"]["id"] = json!("someone-new");
        other["bridge_configuration"]["deployments"]["8453"]["token_messenger"] =
            json!("0x00000000000000000000000000000000000000ee");
        let rogue = installed_from(&signed_value(other, VECTORS_KEY), true);
        let pinned = installed_from(&signed_value(fixture(), VECTORS_KEY), true);
        let route = route_from_installed(
            &[rogue, pinned],
            &pin_to_vectors(),
            &crate::bridges::selection::BridgeScope::Published,
            1,
            8453,
        )
        .unwrap();
        assert_eq!(
            route.destination.token_messenger,
            "0x0000000000000000000000000000000000000021"
                .parse::<Address>()
                .unwrap()
        );
    }

    #[test]
    fn a_record_that_differs_from_its_signed_bytes_is_not_used() {
        let value = signed_value(fixture(), VECTORS_KEY);
        let mut pkg = installed_from(&value, true);
        // The parsed copy is edited after install; the signed bytes win, and
        // a record whose bytes are not its own refuses.
        pkg.version = "9.9.9".into();
        assert!(
            route_from_installed(
                &[pkg],
                &pin_to_vectors(),
                &crate::bridges::selection::BridgeScope::Published,
                1,
                8453
            )
            .is_err()
        );
        let mut tampered = value.clone();
        tampered["bridge_configuration"]["deployments"]["8453"]["usdc"] =
            json!("0x00000000000000000000000000000000000000ff");
        let mut pkg = installed_from(&value, true);
        pkg.signed_manifest = Some(serde_json::to_string(&tampered).unwrap());
        assert!(
            route_from_installed(
                &[pkg],
                &pin_to_vectors(),
                &crate::bridges::selection::BridgeScope::Published,
                1,
                8453
            )
            .is_err()
        );
    }

    /// A record written without its signed bytes is not used for a send, even when its
    /// curator is pinned, and the refusal names the one step that fixes it.
    #[test]
    fn a_legacy_install_without_signed_bytes_needs_checking_again() {
        let legacy = installed_from(&signed_value(fixture(), VECTORS_KEY), false);
        let err = route_from_installed(
            &[legacy],
            &pin_to_vectors(),
            &crate::bridges::selection::BridgeScope::Published,
            1,
            8453,
        )
        .unwrap_err();
        assert!(crate::packages::registry::is_reverification(&err), "{err}");
        assert!(err.contains("`test/bridges`"), "{err}");
        assert!(err.contains("install_package"), "{err}");
        assert!(err.contains("changes nothing on your Safe"), "{err}");
    }

    /// Exits and recovery: finding and finishing a transfer that already left
    /// the Safe keeps working for a legacy install; only new sends need the
    /// pinned check.
    #[test]
    fn tracking_routes_still_serve_a_legacy_install() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings: crate::settings::Settings = serde_json::from_value(json!({
            "safes": {"source": {"chain": "mainnet",
                "safe": "0x0000000000000000000000000000000000000001",
                "module": "0x0000000000000000000000000000000000000002"}}
        }))
        .unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        let legacy = installed_from(&signed_value(fixture(), VECTORS_KEY), false);
        crate::packages::registry::PackageRegistry::new(settings.registry_dir())
            .install("source", legacy)
            .unwrap();
        let routes = tracking_routes(
            &settings,
            "source",
            &crate::bridges::selection::BridgeScope::Published,
        )
        .unwrap();
        assert!(routes.iter().any(|r| r.to_chain == 8453), "{routes:?}");
        assert!(
            route_for_machine(
                &settings,
                "source",
                &crate::bridges::selection::BridgeScope::Published,
                8453
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_other_protocol_lanes_are_not_rewritten() {
        let mut value = fixture();
        let legacy =
            json!({"bridgeId":1,"from_chain":1,"to_chain":8453,"token":"USDC","requirements":[]});
        value["bridges"].as_array_mut().unwrap().push(legacy);
        let manifest = signed(value).unwrap();
        assert_eq!(manifest.bridges.last().unwrap().bridge_id, 1);
        assert_eq!(
            manifest.bridges.last().unwrap().token.as_deref(),
            Some("USDC")
        );
    }
}
