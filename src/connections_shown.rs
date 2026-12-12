//! F3 (0.1.16): the connections a limits signature shows for the networks it first covers.
//!
//! - Which networks: each network of a Safe the limits name that the limits in force don't name
//!   yet, when another network is already governed (a carry-over adding a network), or when its
//!   Safe isn't created yet (named by its predicted address). A first setup's own existing Safe is
//!   not one: no other network is guarded, and before any Safe there is no owner to ask.
//! - What the owner reads: `Connections on <Network>: host, host`, hosts only, in order (never a
//!   scheme, port, path, query or user info, where keys live).
//! - What binds the exact lists: a digest over every shown network's full list. The plain limits
//!   text carries it as `connections_keccak`; the combined setup approval binds it in its staged
//!   question. A list changed after the owner was shown it no longer fits, so nothing is approved.
//! - What the approval writes: [`approve`] (`connections_approved`).

use crate::connections_approved;
use crate::policy::global::GlobalMandate;
use crate::settings::Settings;
use alloy::primitives::{B256, keccak256};

/// One network's connections, as a limits signature shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The config key the list is under (`hyperevm`).
    pub chain: String,
    pub chain_id: u64,
    /// The network's name, as the owner reads it.
    pub network: String,
    /// The exact list, in order. Never shown; bound by [`digest`].
    pub urls: Vec<String>,
    /// Its Safe isn't created yet.
    pub predicted: bool,
}

/// The networks `doc` first covers, with their connections, in network-name order.
pub fn newly_covered(
    settings: &Settings,
    active: Option<&GlobalMandate>,
    doc: &GlobalMandate,
) -> Vec<Shown> {
    let mut out: Vec<Shown> = Vec::new();
    for name in &doc.mandate.safes {
        if active.is_some_and(|a| crate::policy::g1_runtime::names_safe(a, name)) {
            continue;
        }
        let configured = settings.machines.get(name).filter(|c| !c.safe.is_zero());
        let binding = doc.overlay_scope.as_ref().and_then(|s| s.safes.get(name));
        let (chain, predicted) = match (configured, binding) {
            (Some(c), _) => (c.chain.clone(), false),
            (None, Some(b)) if b.predicted => (b.chain.clone(), true),
            _ => continue,
        };
        if active.is_none() && !predicted {
            continue;
        }
        let Some(chain_id) = crate::chain::chain_id_for(&chain) else {
            continue;
        };
        let Some((key, urls)) = list_for(settings, &chain) else {
            continue;
        };
        match out.iter_mut().find(|s| s.chain_id == chain_id) {
            Some(s) => s.predicted &= predicted,
            None => out.push(Shown {
                chain: key,
                chain_id,
                network: crate::kit_chain::display_name(&chain),
                urls,
                predicted,
            }),
        }
    }
    out.sort_by(|a, b| a.network.cmp(&b.network).then(a.chain_id.cmp(&b.chain_id)));
    out
}

/// The list in effect for `chain`, under its own key first, else any key naming the same network.
fn list_for(settings: &Settings, chain: &str) -> Option<(String, Vec<String>)> {
    let id = connections_approved::key(chain);
    let found = settings.rpc_urls.get_key_value(chain).or_else(|| {
        settings
            .rpc_urls
            .iter()
            .find(|(k, _)| connections_approved::key(k) == id)
    })?;
    let urls = found.1.list();
    (!urls.is_empty()).then(|| (found.0.clone(), urls))
}

/// Each entry's host, in order: never the scheme, a port, a path, a query or user info.
pub fn hosts(urls: &[String]) -> Vec<String> {
    urls.iter()
        .map(|u| {
            url::Url::parse(u)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| "(an address Orbit could not read)".into())
        })
        .collect()
}

/// The line the owner signs: `Connections on HyperEVM: rpc.example, other.example`.
pub fn line(s: &Shown) -> String {
    format!(
        "Connections on {}: {}",
        s.network,
        hosts(&s.urls).join(", ")
    )
}

/// The digest over every shown network's exact list: what binds the lists the hosts stand for.
pub fn digest(shown: &[Shown]) -> B256 {
    let lists: Vec<serde_json::Value> = shown
        .iter()
        .map(|s| serde_json::json!({"chain_id": s.chain_id, "urls": s.urls}))
        .collect();
    let canonical = serde_jcs::to_vec(&lists).unwrap_or_default();
    keccak256([b"orbit-connections-shown/1\n".as_slice(), &canonical].concat())
}

/// The plain limits text's binding line, beside `mandate_keccak`.
pub fn keccak_line(shown: &[Shown]) -> String {
    format!("connections_keccak: {:?}", digest(shown))
}

/// What an approval writes, once the limits it covers are active: a shown network with a Safe is
/// approved and guarded; one whose Safe isn't created yet keeps the list for the Safe's arrival.
/// A covered network whose hosts weren't shown (`not_shown`, the text had no room) waits for the
/// owner's wallet. Never fails the approval: a write that fails is logged, and the network keeps
/// today's rule (its list is not approved by this signature).
pub fn approve(settings: &Settings, shown: &[Shown], not_shown: &[Shown]) {
    for s in shown {
        let written = if s.predicted {
            connections_approved::remember_signed(settings, &s.chain, Some(&s.urls))
        } else {
            connections_approved::record_by_signature(settings, &s.chain, &s.urls).map(|_| ())
        };
        if written.is_err() {
            tracing::warn!(chain = %s.chain, "could not record the connections the owner's signature showed");
        }
    }
    for s in not_shown {
        let written = if s.predicted {
            connections_approved::remember_signed(settings, &s.chain, None)
        } else {
            connections_approved::mark_awaiting_owner(settings, &s.chain)
        };
        if written.is_err() {
            tracing::warn!(chain = %s.chain, "could not record connections that wait for the owner");
        }
    }
}

#[cfg(test)]
#[path = "connections_shown_tests.rs"]
mod tests;
