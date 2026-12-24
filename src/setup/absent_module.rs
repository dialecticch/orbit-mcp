//! Reads of a module the owner's setup approval has not created yet.
//!
//! An address without code answers every call with empty data. While such a module is not there,
//! its setup checks get that same answer here instead of asking the network dozens of times, and
//! are not asked again after a pause: a module that isn't there is not a read that failed.
//!
//! Only when this install recorded that the approval creates the module AND the network has just
//! said there is no code at its address. A failed read of the code decides nothing: everything is
//! then asked as usual.

use crate::{
    chain::{Providers, RootProvider},
    settings::{MachineConfig, Settings},
    setup::requirements::Requirement,
};
use alloy::{
    primitives::Address,
    providers::{Provider as _, ProviderBuilder},
    rpc::{
        client::RpcClient,
        json_rpc::{RequestPacket, Response, ResponsePacket, ResponsePayload, SerializedRequest},
    },
    transports::{BoxTransport, TransportError, TransportFut},
};
use std::task::{Context, Poll};
use tower::Service;

/// `providers` with the calls to this Safe's module answered here, when the module is known not to
/// be there yet. `None`: ask the network as usual.
pub(super) async fn providers_without_module(
    providers: &Providers,
    settings: &Settings,
    cfg: &MachineConfig,
) -> Option<Providers> {
    let recorded = crate::onboard::quick_setup::module_in_owner_batch(
        &settings.state_dir(),
        &cfg.chain,
        cfg.module,
    );
    if !recorded || !module_has_no_code(providers, cfg).await {
        return None;
    }
    let provider = providers.get(&cfg.chain).ok()?;
    Some(providers.with_provider(&cfg.chain, answer_without_code(provider, cfg.module)))
}

/// The network answered, and there is no code at the module's address. A failed read is `false`.
pub(super) async fn module_has_no_code(providers: &Providers, cfg: &MachineConfig) -> bool {
    if cfg.module == Address::ZERO {
        return false;
    }
    let Ok(provider) = providers.get(&cfg.chain) else {
        return false;
    };
    provider
        .get_code_at(cfg.module)
        .await
        .is_ok_and(|code| code.is_empty())
}

/// Whether this check starts by calling the Safe's module, so that without the module it can only
/// stay unread. Every kind is named: a new one must be decided here.
pub(super) fn asks_the_module_first(req: &Requirement, cfg: &MachineConfig) -> bool {
    match req {
        Requirement::OperatingMode { .. }
        | Requirement::NotPaused
        | Requirement::NotSuspended
        | Requirement::AccountingCurrencySet
        | Requirement::OperatorAuthorized { .. }
        | Requirement::GuardianAuthorized { .. }
        | Requirement::FeedRoute { .. }
        | Requirement::SwapperTargets { .. }
        | Requirement::SwapperMapping { .. }
        | Requirement::BridgeEncoder { .. }
        | Requirement::BridgeRoute { .. }
        | Requirement::BridgeRecipient { .. }
        | Requirement::BridgeLossCap { .. }
        | Requirement::PositionLossCap { .. }
        | Requirement::ModuleCooldown { .. } => true,
        // A declared price route is always read from the module, whatever its `check` names.
        Requirement::Declared { req, .. } => {
            super::probe::is_feed_route(req)
                || req.check.target.is_none_or(|target| target == cfg.module)
        }
        // These read the module's code, the Safe, another chain or no chain at all. The root
        // counts here because its read tells a module without code from one that didn't answer.
        Requirement::ModuleExists
        | Requirement::RootMatches
        | Requirement::FallbackHandlerSet
        | Requirement::DestSafeConsistent { .. }
        | Requirement::BridgeIntentInvalid { .. }
        | Requirement::BridgeLanesUnverified { .. } => false,
    }
}

/// `provider`, except that a call to `absent` gets the empty answer an address without code gives.
fn answer_without_code(provider: &RootProvider, absent: Address) -> RootProvider {
    let client = RpcClient::new(
        WithoutCode {
            inner: provider.client().transport().clone(),
            absent,
        },
        false,
    )
    .with_poll_interval(provider.client().poll_interval());
    ProviderBuilder::new().connect_client(client).erased()
}

#[derive(Debug, Clone)]
struct WithoutCode {
    inner: BoxTransport,
    absent: Address,
}

impl WithoutCode {
    /// Whether `req` is an `eth_call` to the absent address. Anything unclear is sent on.
    fn answers(&self, req: &SerializedRequest) -> bool {
        #[derive(serde::Deserialize)]
        struct Call {
            to: Option<Address>,
        }
        req.method() == "eth_call"
            && req
                .params()
                .and_then(|p| {
                    serde_json::from_str::<Vec<&serde_json::value::RawValue>>(p.get()).ok()
                })
                .and_then(|p| serde_json::from_str::<Call>(p.first()?.get()).ok())
                .is_some_and(|call| call.to == Some(self.absent))
    }
}

impl Service<RequestPacket> for WithoutCode {
    type Response = ResponsePacket;
    type Error = TransportError;
    type Future = TransportFut<'static>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: RequestPacket) -> Self::Future {
        if let RequestPacket::Single(one) = &req
            && self.answers(one)
            && let Ok(empty) = serde_json::value::to_raw_value("0x")
        {
            let answer = ResponsePacket::Single(Response {
                id: one.id().clone(),
                payload: ResponsePayload::Success(empty),
            });
            return Box::pin(async move { Ok(answer) });
        }
        self.inner.call(req)
    }
}

#[cfg(test)]
#[path = "absent_module_tests.rs"]
mod tests;
