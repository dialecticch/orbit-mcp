//! Whether the person has paused, asked before a change to leverage or margin on Hyperliquid, and
//! before an older stop-loss or take-profit there makes room for a new one.
use std::time::Duration;

use alloy::primitives::Address;
use serde_json::{Value, json};

use crate::{
    chain::{RootProvider, module::IMakinaXModule},
    pipeline::PipelineCtx,
    settings::MachineConfig,
};

/// For each value from each connection.
const MOST: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pause {
    /// Orbit's own: closing usually still works.
    On,
    /// Paused or suspended on the network, where closing is held back too.
    OnNetwork,
    Off,
    Unread,
}

impl Pause {
    fn said(paused: Option<bool>, on: Self) -> Self {
        match paused {
            Some(true) => on,
            Some(false) => Self::Off,
            None => Self::Unread,
        }
    }
}

/// Orbit's own pause, also one set by default.
pub(super) fn own(ctx: &PipelineCtx) -> Pause {
    let default = ctx.settings.mcp.execution_paused;
    let store = ctx.indexer.lock().ok();
    let paused = store.and_then(|s| s.execution_paused(default).ok());
    Pause::said(paused, Pause::On)
}

/// Orbit's own pause and the one on the network. With both on, the network's is the one to name:
/// it holds back more.
pub(super) async fn either(ctx: &PipelineCtx, cfg: &MachineConfig) -> Pause {
    match (own(ctx), on_the_network(ctx, cfg).await) {
        (_, Pause::OnNetwork) => Pause::OnNetwork,
        (Pause::Off, network) => network,
        (own, _) => own,
    }
}

/// One connection that says "paused" is enough. With one silent, the other one's "not paused"
/// counts: a change here has the person's yes, and a silent connection isn't a pause.
pub(super) async fn on_the_network(ctx: &PipelineCtx, cfg: &MachineConfig) -> Pause {
    let asked = connections(ctx, &cfg.chain);
    let said = asked.iter().map(|p| one(p, cfg.module));
    let said = futures::future::join_all(said).await;
    let says = |paused: bool| said.contains(&Some(paused)).then_some(paused);
    Pause::said(says(true).or(says(false)), Pause::OnNetwork)
}

/// The wallet's own connection and one at another service, where there is one.
fn connections(ctx: &PipelineCtx, chain: &str) -> Vec<RootProvider> {
    let own = ctx.providers.endpoints(chain).unwrap_or_default();
    let references = crate::onboard::reference_rpc::rotation(chain);
    let urls = match another(own, &references) {
        Some((first, second)) => vec![first, second],
        None => own.first().map(String::as_str).into_iter().collect(),
    };
    let connect = |url: &str| crate::chain::provider_from_endpoints(&[url.to_owned()], "pause");
    urls.into_iter().filter_map(|u| connect(u).ok()).collect()
}

/// The wallet's own first connection, and the first of `references` at another service. One service
/// that agrees with itself confirms nothing. `None`: there is no other one.
fn another<'a>(own: &'a [String], references: &'a [String]) -> Option<(&'a str, &'a str)> {
    let first = own.first()?;
    let service = service(first)?;
    let other = |url: &&String| self::service(url).is_some_and(|s| s != service);
    Some((first, references.iter().find(other)?))
}

/// The port too: on this computer it's what tells two services apart.
fn service(url: &str) -> Option<(String, Option<u16>)> {
    let url = url::Url::parse(url.trim()).ok()?;
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    Some((host, url.port_or_known_default()))
}

/// The newest state, as HyperEVM doesn't keep to a block that is asked for. The module holds back
/// the same for both values. "Not paused" takes both, from this one connection.
async fn one(p: &RootProvider, module: Address) -> Option<bool> {
    let module = IMakinaXModule::new(module, p);
    let paused = async { module.paused().call().await.ok() };
    let suspended = async { module.suspendedByProvider().call().await.ok() };
    let (paused, suspended) = tokio::join!(
        tokio::time::timeout(MOST, paused),
        tokio::time::timeout(MOST, suspended)
    );
    let both = [paused.ok().flatten(), suspended.ok().flatten()];
    if both.contains(&Some(true)) {
        return Some(true);
    }
    (!both.contains(&None)).then_some(false)
}

/// Whom a stop-loss or take-profit asks before it takes the place of an older one.
#[derive(Clone, Copy)]
pub(super) enum Asks<'a> {
    Wallet(&'a PipelineCtx, &'a MachineConfig),
    /// For what replaces nothing.
    Nobody,
}

impl Asks<'_> {
    pub(super) async fn either(&self) -> Pause {
        match self {
            Self::Wallet(ctx, cfg) => either(ctx, cfg).await,
            Self::Nobody => Pause::Off,
        }
    }

    pub(super) fn own(&self) -> Pause {
        match self {
            Self::Wallet(ctx, _) => own(ctx),
            Self::Nobody => Pause::Off,
        }
    }
}

/// Why an older order stays. With the pause unread it stays too.
pub(super) fn stays_because(pause: Pause) -> &'static str {
    match pause {
        Pause::Unread => "Orbit can't read right now whether your agent is paused",
        _ => "your agent is paused",
    }
}

/// What the agent passes on. `None`: nothing holds the change back.
pub(super) fn refusal(pause: Pause) -> Option<Value> {
    let (state, sentence) = match pause {
        Pause::Off => return None,
        Pause::On => (
            "paused",
            "Nothing was changed: your agent is paused. Until you resume it on the Orbit page, it can't change margin or leverage on Hyperliquid, except to lower leverage on cross margin. Closing or reducing a position usually still works.",
        ),
        Pause::OnNetwork => (
            "paused_on_network",
            "Nothing was changed: your agent's access to your wallet is paused on the network. Until that pause ends, your agent can't close positions, and it can't change margin or leverage on Hyperliquid, except to lower leverage on cross margin.",
        ),
        Pause::Unread => (
            "pause_unread",
            "Nothing was changed: Orbit can't read right now whether your agent is paused. Try again in a moment.",
        ),
    };
    Some(json!({"state": state, "headline": "Nothing was changed", "sentence": sentence}))
}
