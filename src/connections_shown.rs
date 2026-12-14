//! F3 (0.1.16): the connections a limits signature shows for the networks it first covers.
//!
//! - Which networks: each network of a Safe the limits name that the limits in force don't name
//!   yet, when another network is already governed (a carry-over adding a network), or when its
//!   Safe isn't created yet (named by its predicted address). A first setup's own existing Safe is
//!   not one: no other network is guarded, and before any Safe there is no owner to ask.
//! - What the owner reads: `Connections on <Network>: host, host:8545 (not encrypted)`, in order:
//!   the host and a port that isn't the scheme's default; never a scheme, path, query, fragment or
//!   user info, so an entry never equals a configured address and keys never show. A private host
//!   (`redact::host_shown_alone`) reads as [`hidden_address`] (its provider's domain only). A list with an entry Orbit can't read
//!   is never shown nor approved by a signature.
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

/// How a signed or shown text names a connection whose host Orbit keeps hidden (it can be the key,
/// or name a private node).
pub const PRIVATE_ADDRESS: &str = "a private address";

/// One entry as the owner reads it: the host, with the port only when it isn't the scheme's
/// default. Never the scheme (so it never equals a configured address, which the owner page would
/// hide inside the text the owner signs), a path, a query, a fragment or user info (where keys
/// live); a private host reads as [`hidden_address`]. Plain `http` or `ws` to a host other than
/// this computer says `(not encrypted)`. `None`: Orbit can't read it, so it is never shown nor
/// approved by a signature (no raw fallback).
pub fn address(raw: &str) -> Option<String> {
    let (shown, plain) = address_parts(raw)?;
    Some(if plain {
        format!("{shown} (not encrypted)")
    } else {
        shown
    })
}

/// [`address`] without its warning, and whether it is plain http or ws to another computer.
pub fn address_parts(raw: &str) -> Option<(String, bool)> {
    let u = url::Url::parse(raw).ok()?;
    if !matches!(u.scheme(), "https" | "wss" | "http" | "ws") {
        return None;
    }
    let host = u.host()?;
    // A domain is shown whole or not at all (`owner_text::signed_host`): never cut, punycode as
    // it is. One that can't be shown makes the entry unreadable, so it waits for the owner's
    // wallet. An IP address is Orbit's own formatting.
    let shown = match &host {
        url::Host::Domain(d) => crate::owner_text::signed_host(d)?,
        other => other.to_string(),
    };
    let plain = not_encrypted(&u);
    if !u.host_str().is_some_and(crate::redact::host_shown_alone) {
        return Some((hidden_address(&host), plain));
    }
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some((format!("{shown}{port}"), plain))
}

/// Plain `http` or `ws` to a host other than this computer.
pub fn not_encrypted(u: &url::Url) -> bool {
    let loopback = match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    matches!(u.scheme(), "http" | "ws") && !loopback
}

/// How a host Orbit keeps hidden reads: [`PRIVATE_ADDRESS`] at its provider's domain
/// (`a private address at quiknode.pro`), so two private connections at different providers read
/// differently while no subdomain label, where a key can live, ever shows. An IP address, or a
/// host that is its own provider's domain (`my-node.io`: the name itself), reads
/// [`PRIVATE_ADDRESS`] alone.
pub fn hidden_address(host: &url::Host<&str>) -> String {
    match host {
        url::Host::Domain(d) => provider_domain(d)
            .map(|p| format!("{PRIVATE_ADDRESS} at {p}"))
            .unwrap_or_else(|| PRIVATE_ADDRESS.to_string()),
        _ => PRIVATE_ADDRESS.to_string(),
    }
}

/// Public suffixes of two labels a provider registers under (`co.uk`), so its domain is the last
/// three labels there. Kept short on purpose: a suffix missing here only shows one label less.
const TWO_LABEL_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "ltd.uk", "plc.uk", "me.uk", "com.au", "net.au",
    "org.au", "co.nz", "net.nz", "org.nz", "co.jp", "ne.jp", "or.jp", "co.kr", "com.br", "com.cn",
    "net.cn", "com.hk", "com.sg", "com.tw", "co.in", "co.il", "co.za", "com.mx", "com.tr",
];

/// The provider's registrable domain of `host` (its last two labels, three under a
/// [`TWO_LABEL_SUFFIXES`] suffix), only when the host has a label before it. `None` when the host
/// is that domain itself, or the domain can't be shown whole.
fn provider_domain(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    let tail2 = labels[labels.len().saturating_sub(2)..].join(".");
    let keep = if TWO_LABEL_SUFFIXES.contains(&tail2.as_str()) {
        3
    } else {
        2
    };
    if labels.len() <= keep {
        return None;
    }
    crate::owner_text::signed_host(&labels[labels.len() - keep..].join("."))
}

/// Every entry as the owner reads it, in order ([`address`]); `None` when any can't be read. The
/// one function the signed line, the page rows and the chat answer all show.
pub fn addresses(urls: &[String]) -> Option<Vec<String>> {
    urls.iter().map(|u| address(u)).collect()
}

/// Whether every entry of `s` can be shown.
pub fn readable(s: &Shown) -> bool {
    addresses(&s.urls).is_some()
}

/// Split into the networks whose connections can be shown and those that can't (they are never
/// approved by a signature; they wait for the owner's wallet like a network with no room).
pub fn split_readable(all: Vec<Shown>) -> (Vec<Shown>, Vec<Shown>) {
    all.into_iter().partition(readable)
}

/// The line the owner signs: `Connections on HyperEVM: rpc.example, other:8545 (not
/// encrypted)`. Only for a readable network ([`readable`]).
pub fn line(s: &Shown) -> String {
    format!(
        "Connections on {}: {}",
        s.network,
        addresses(&s.urls).unwrap_or_default().join(", ")
    )
}

/// The digest over every shown network's exact list: what binds the lists the addresses stand for (a path-only change fails it).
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
/// A covered network whose connections weren't shown (`not_shown`: no room, or an entry Orbit can't read) waits for the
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
