//! Curator-signed data for the operator-paid gas route, the one approved
//! protocol-specific integration. Orbit holds no Relay address or URL of its
//! own: the API origin and every contract a quoted deposit may call come from
//! this signed block in the Gas Top Up package.
use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The package name a gas route may be signed in, under its curator's own
/// namespace: `<curator>/gas-top-up`. No curator is named here; a route is
/// trusted only from the curator whose namespace it is, under that curator's
/// pinned key.
pub const NAME: &str = "gas-top-up";

/// The curator namespace of a Gas Top Up package id, or `None` when the id
/// is not one.
pub fn gas_top_up_namespace(package_id: &str) -> Option<&str> {
    package_id
        .split_once('/')
        .filter(|(ns, name)| !ns.is_empty() && *name == NAME)
        .map(|(ns, _)| ns)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GasRoutes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<RelayRoutes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayRoutes {
    /// A bare https origin: no path, query, fragment or credentials.
    pub api_base: String,
    /// Keyed by canonical decimal chain id: the contracts a quoted deposit
    /// may call on that network.
    pub chains: BTreeMap<String, RelayChain>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayChain {
    pub contracts: Vec<Address>,
}

impl RelayRoutes {
    pub fn contracts(&self, chain_id: u64) -> Option<&[Address]> {
        self.chains
            .get(&chain_id.to_string())
            .map(|c| c.contracts.as_slice())
    }
}

pub fn validate(package_id: &str, curator_id: &str, routes: &GasRoutes) -> Result<(), String> {
    if gas_top_up_namespace(package_id) != Some(curator_id) {
        return Err(
            "gas_routes is accepted only in a Gas Top Up package under its own curator's name"
                .into(),
        );
    }
    let Some(relay) = &routes.relay else {
        return Ok(());
    };
    let url = reqwest::Url::parse(&relay.api_base)
        .map_err(|_| "gas_routes.relay.api_base is not a URL".to_string())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err("gas_routes.relay.api_base must be a bare https origin".into());
    }
    if relay.chains.len() < 2 {
        return Err("gas_routes.relay needs a source and a destination network".into());
    }
    for (id, chain) in &relay.chains {
        if id
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == *id)
            .is_none()
        {
            return Err(format!(
                "gas_routes.relay chain key `{id}` is not a canonical chain id"
            ));
        }
        if chain.contracts.is_empty() || chain.contracts.iter().any(|a| a.is_zero()) {
            return Err(format!(
                "gas_routes.relay chain {id} needs nonzero contracts"
            ));
        }
    }
    Ok(())
}

/// A manifest may supply a route only when it is a Gas Top Up package in its
/// own curator's namespace AND its signer is that curator's pinned key. Every
/// manifest handed here already had its signature verified against
/// `curator.pubkey`, so equality with the pin means it verifies against the
/// pinned key. The pin half is the shared rule `catalog::is_pinned`.
pub fn trusted_route_source(
    m: &super::PackageManifest,
    trusted: &BTreeMap<String, Address>,
) -> bool {
    gas_top_up_namespace(&m.package_id) == Some(m.curator.id.as_str())
        && super::catalog::is_pinned(trusted, m)
}

/// What the tools say when two trusted curators each sign a gas route.
pub const TWO_CURATORS: &str = "More than one trusted curator publishes a gas route, so Orbit won't pick one; nothing was sent. Install the Gas Top Up package you want on a Safe, or send gas to that network directly.";

/// The one route a set of signed manifests gives: only trusted sources
/// ([`trusted_route_source`]) count, and routes from two curators refuse
/// plainly rather than pick.
pub fn trusted_relay_routes<'a>(
    manifests: impl IntoIterator<Item = &'a super::PackageManifest>,
    trusted: &BTreeMap<String, Address>,
) -> Result<Option<RelayRoutes>, String> {
    let sources: Vec<&super::PackageManifest> = manifests
        .into_iter()
        .filter(|m| m.gas_routes.as_ref().is_some_and(|r| r.relay.is_some()))
        .filter(|m| trusted_route_source(m, trusted))
        .collect();
    let curators: std::collections::BTreeSet<&str> =
        sources.iter().map(|m| m.curator.id.as_str()).collect();
    if curators.len() > 1 {
        return Err(TWO_CURATORS.into());
    }
    relay_routes(sources)
}

/// The one signed Relay block across installed packages. Each is validated
/// again here; two different blocks refuse rather than pick.
pub fn relay_routes<'a>(
    manifests: impl IntoIterator<Item = &'a super::PackageManifest>,
) -> Result<Option<RelayRoutes>, String> {
    let mut found: Option<RelayRoutes> = None;
    for m in manifests {
        let Some(routes) = &m.gas_routes else {
            continue;
        };
        validate(&m.package_id, &m.curator.id, routes)?;
        if let Some(relay) = &routes.relay {
            match &found {
                Some(prev) if prev != relay => {
                    return Err(
                        "Two installed packages sign different Relay routes; Orbit won't pick one."
                            .into(),
                    );
                }
                _ => found = Some(relay.clone()),
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGE: &str = "dialectic/gas-top-up";

    fn routes() -> GasRoutes {
        serde_json::from_value(serde_json::json!({"relay": {
            "api_base": "https://relay.example",
            "chains": {"8453": {"contracts": ["0x1111111111111111111111111111111111111111"]},
                       "999": {"contracts": ["0x2222222222222222222222222222222222222222"]}}
        }}))
        .unwrap()
    }

    #[test]
    fn signed_relay_routes_are_validated_strictly() {
        validate(PACKAGE, "dialectic", &routes()).unwrap();
        assert!(
            validate("dialectic/usd-yield", "dialectic", &routes()).is_err(),
            "Gas Top Up only"
        );
        assert!(
            validate(PACKAGE, "acme", &routes()).is_err(),
            "only under its own curator's name"
        );
        validate("acme/gas-top-up", "acme", &routes()).unwrap();
        assert_eq!(gas_top_up_namespace("acme/gas-top-up"), Some("acme"));
        assert_eq!(gas_top_up_namespace("/gas-top-up"), None);
        assert_eq!(gas_top_up_namespace("acme/gas-top-up-2"), None);
        for (field, bad) in [
            ("api_base", serde_json::json!("http://relay.example")),
            ("api_base", serde_json::json!("https://relay.example/v1")),
            (
                "api_base",
                serde_json::json!("https://user:pw@relay.example"),
            ),
            ("api_base", serde_json::json!("https://relay.example?key=1")),
        ] {
            let mut r = serde_json::to_value(routes()).unwrap();
            r["relay"][field] = bad.clone();
            let parsed: GasRoutes = serde_json::from_value(r).unwrap();
            assert!(validate(PACKAGE, "dialectic", &parsed).is_err(), "{bad}");
        }
        let mut zero = routes();
        zero.relay
            .as_mut()
            .unwrap()
            .chains
            .get_mut("999")
            .unwrap()
            .contracts = vec![Address::ZERO];
        assert!(validate(PACKAGE, "dialectic", &zero).is_err());
        let mut one = routes();
        one.relay.as_mut().unwrap().chains.remove("999");
        assert!(
            validate(PACKAGE, "dialectic", &one).is_err(),
            "a route needs two networks"
        );
        let mut odd = routes();
        let chain = odd.relay.as_mut().unwrap().chains.remove("999").unwrap();
        odd.relay
            .as_mut()
            .unwrap()
            .chains
            .insert("0999".into(), chain);
        assert!(
            validate(PACKAGE, "dialectic", &odd).is_err(),
            "canonical chain ids only"
        );
        assert!(
            serde_json::from_value::<GasRoutes>(serde_json::json!({"relay": {
            "api_base": "https://relay.example", "chains": {}, "extra": 1}}))
            .is_err()
        );
        let r = routes();
        let relay = r.relay.as_ref().unwrap();
        assert_eq!(relay.contracts(999).unwrap(), &[Address::repeat_byte(0x22)]);
        assert!(relay.contracts(1).is_none());
    }

    #[test]
    fn old_gas_top_up_manifests_carry_no_routes_and_conflicts_refuse() {
        let mut m: crate::packages::PackageManifest = serde_json::from_str(include_str!(
            "../../tests/fixtures/signed-manifests/dialectic-usd-yield.manifest.json"
        ))
        .unwrap();
        assert!(m.gas_routes.is_none());
        assert_eq!(relay_routes([&m]), Ok(None));
        m.package_id = PACKAGE.into();
        m.gas_routes = Some(routes());
        let same = m.clone();
        assert_eq!(relay_routes([&m, &same]).unwrap(), routes().relay);
        let mut other = m.clone();
        other
            .gas_routes
            .as_mut()
            .unwrap()
            .relay
            .as_mut()
            .unwrap()
            .api_base = "https://other.example".into();
        assert!(relay_routes([&m, &other]).is_err());
    }
}
