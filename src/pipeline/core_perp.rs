//! Native Core order risk from exact fork intent and fresh authoritative reads.
//! CoreWriter receipt events prove enqueue intent only. They never prove fills.
//! Wire/price ABI: Hyperliquid's Interacting with HyperCore docs and CoreWriter.sol / L1Read.sol.
use super::*;
use alloy::providers::Provider;
use alloy::{primitives::Bytes, sol, sol_types::SolValue};
use serde_json::{Value, json};
use std::time::Duration;

pub(crate) const USDC: Address =
    alloy::primitives::address!("b88339cb7199b77e23db6e890353e22632ba630f");
#[cfg(not(feature = "acceptance-fixtures"))]
const INFO: &str = "https://api.hyperliquid.xyz/info";
/// Why a perp increase could not be checked against the value limits. Also what closes, cancels and
/// unread accounts carry as their "value unknown" reason.
pub const NAV_REASON: &str = "Orbit couldn't read your Hyperliquid account just now, so this order can't be checked against your limits. Nothing was sent. Try again shortly; closing or reducing positions is not affected.";
/// A transaction on Hyperliquid's network is not yet behind both the portfolio snapshot and the
/// account read. Refused outright, never counted conservatively. It is usually the user's own last
/// order or send, so it does not claim "a transfer".
pub const SETTLING_REASON: &str = "Your last transaction on Hyperliquid's network is still settling, so Orbit can't count your account yet. Try again shortly. Nothing was sent.";

/// Why the account could not be counted. Each cause has its own sentence and remedy (a retry fixes
/// only the transient ones); the measured detail stays in `ExposureGap::detail` and the logs, never
/// in user text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// A read failed, was stale, or contradicted itself. Transient.
    Unreadable,
    /// A recent transaction is not yet behind both sides.
    Settling,
    /// Positions on another Hyperliquid perp market (DEX).
    OtherDex,
    /// The account's value reads below zero.
    NegativeValue,
    /// The limits are kept in a currency other than HyperEVM USDC and no installed package declares
    /// how Hyperliquid USDC is priced.
    QuoteUndeclared,
    /// The declared reference has no price route on the module yet.
    QuoteRouteMissing,
    /// Installed packages declare different references.
    QuoteConflict,
    /// The declared reference does not match what the chain says about it (decimals, or a quote
    /// token other than the margin token).
    QuoteInvalid,
    /// The price could not be read at the order's block. Transient.
    QuoteUnpriced,
    /// A setting the price check read at the order's block (decimals, the price route) answered
    /// differently at the reference's head: it changed on chain while Orbit was checking.
    SettingChanged,
}

impl Gap {
    /// The token recorded in `rules_evaluated` (structured, not user text).
    pub fn code(self) -> &'static str {
        match self {
            Gap::Unreadable => "unreadable",
            Gap::Settling => "settling",
            Gap::OtherDex => "other_perp_market",
            Gap::NegativeValue => "negative_value",
            Gap::QuoteUndeclared => "quote_undeclared",
            Gap::QuoteRouteMissing => "quote_route_missing",
            Gap::QuoteConflict => "quote_conflict",
            Gap::QuoteInvalid => "quote_invalid",
            Gap::QuoteUnpriced => "quote_unpriced",
            Gap::SettingChanged => "setting_changed",
        }
    }
    pub fn sentence(self) -> &'static str {
        match self {
            Gap::Unreadable => NAV_REASON,
            Gap::Settling => SETTLING_REASON,
            Gap::OtherDex => {
                "You hold positions on another Hyperliquid perp market that Orbit can't value, so this order can't be checked against your limits. Nothing was sent. Closing or reducing positions is not affected."
            }
            Gap::NegativeValue => {
                "Your Hyperliquid account's value is below zero, so Orbit can't open or add to perp positions. Nothing was sent. Closing or reducing positions is not affected."
            }
            Gap::QuoteUndeclared => {
                "Your limits count value in US dollars, and Orbit can't price your Hyperliquid USDC in US dollars yet, so this order can't be checked against your limits. Nothing was sent. Updating the Hyperliquid package fixes this; closing or reducing positions is not affected."
            }
            Gap::QuoteRouteMissing => {
                "Your HyperEVM Safe has no price for Hyperliquid USDC yet, so this order can't be checked against your limits. Nothing was sent. Approving the pending settings change for your HyperEVM Safe fixes this; closing or reducing positions is not affected."
            }
            Gap::QuoteConflict => {
                "Two of your installed packages price your Hyperliquid USDC differently, so this order can't be checked against your limits. Nothing was sent. Updating your Hyperliquid packages fixes this; closing or reducing positions is not affected."
            }
            Gap::QuoteInvalid => {
                "The Hyperliquid package's price for USDC doesn't match what Orbit reads on HyperEVM, so this order can't be checked against your limits. Nothing was sent. Updating the Hyperliquid package fixes this; closing or reducing positions is not affected."
            }
            Gap::QuoteUnpriced => {
                "Orbit couldn't read the price of your Hyperliquid USDC just now, so this order can't be checked against your limits. Nothing was sent. Try again in a few minutes; closing or reducing positions is not affected."
            }
            Gap::SettingChanged => {
                "A setting Orbit checks to price this order changed on the network while Orbit was checking it, so this order can't be checked against your limits. Nothing was sent. Simulate the order again; closing or reducing positions is not affected."
            }
        }
    }
    pub fn remedy(self) -> &'static str {
        match self {
            Gap::Unreadable | Gap::Settling => "try again shortly",
            Gap::OtherDex => "close your positions on the other Hyperliquid perp markets",
            Gap::NegativeValue => "add funds to the trading account or reduce your positions",
            Gap::QuoteUndeclared | Gap::QuoteInvalid => "update the Hyperliquid package",
            Gap::QuoteRouteMissing => "approve the pending settings change for your HyperEVM Safe",
            Gap::QuoteConflict => "update your Hyperliquid packages",
            Gap::QuoteUnpriced => "try again in a few minutes",
            Gap::SettingChanged => "simulate the order again",
        }
    }
}

/// A cause plus the measured detail behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExposureGap {
    pub gap: Gap,
    pub detail: String,
    /// The configured name of the OTHER governed Safe the cause belongs to; `None` when it is the
    /// acting Safe's own.
    pub other_safe: Option<String>,
    /// The cause is a pinned HyperCore read every endpoint failed node-side on both passes: refused
    /// as a read miss (`core_read.unavailable`), not as this cause.
    pub node_side: bool,
}

impl ExposureGap {
    pub fn new(gap: Gap, detail: impl Into<String>) -> Self {
        Self {
            gap,
            detail: detail.into(),
            other_safe: None,
            node_side: false,
        }
    }

    /// An `Unreadable` cause from a failed pinned read, carrying whether the failure was node-side.
    pub fn pinned_read(detail: impl Into<String>, node_side: bool) -> Self {
        Self {
            node_side,
            ..Self::new(Gap::Unreadable, detail)
        }
    }

    /// The same cause, found on another governed Safe called `name`.
    pub fn on_other_safe(mut self, name: &str) -> Self {
        self.other_safe = Some(name.to_string());
        self
    }

    /// The user's sentence: the cause's own, or, for another governed Safe, one that names that Safe.
    pub fn owner_sentence(&self) -> String {
        const TAIL: &str = "Nothing was sent. Closing or reducing positions is not affected.";
        let Some(n) = &self.other_safe else {
            return self.gap.sentence().into();
        };
        match self.gap {
            Gap::Unreadable => format!(
                "Orbit couldn't read the Hyperliquid account of your other HyperEVM Safe, {n}, just now, so this order can't be checked against your limits. Nothing was sent. Try again shortly; closing or reducing positions is not affected."
            ),
            Gap::Settling => format!(
                "The last transaction from your other HyperEVM Safe, {n}, is still settling, so Orbit can't count its Hyperliquid account yet. Nothing was sent. Try again shortly; closing or reducing positions is not affected."
            ),
            Gap::OtherDex => format!(
                "The Hyperliquid account of your other HyperEVM Safe, {n}, holds positions on another Hyperliquid perp market that Orbit can't value, so this order can't be checked against your limits. {TAIL}"
            ),
            Gap::NegativeValue => format!(
                "The Hyperliquid account of your other HyperEVM Safe, {n}, is worth less than zero, so Orbit can't open or add to perp positions. {TAIL}"
            ),
            _ => self.gap.sentence().into(),
        }
    }

    /// The remedy, aimed at the Safe the cause is on.
    pub fn owner_remedy(&self) -> String {
        let Some(n) = &self.other_safe else {
            return self.gap.remedy().into();
        };
        match self.gap {
            Gap::OtherDex => {
                format!("close {n}'s positions on the other Hyperliquid perp markets")
            }
            Gap::NegativeValue => {
                format!("add funds to {n}'s trading account or reduce its positions")
            }
            _ => self.gap.remedy().into(),
        }
    }
}

/// Where the price that converts Core USD (6-decimal USDC, the margin token) into the Safe's
/// accounting currency comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuoteSource {
    /// The accounting currency `token` IS the quote: one whole Core dollar is
    /// one whole unit of it. Never priced.
    Identity { token: Address, decimals: u8 },
    /// Priced by the module's own oracle at the order's block through this reference: the
    /// package-declared one (`declared`), or, with nothing declared, the built-in HyperEVM USDC
    /// through whatever price route is set on the module.
    Reference {
        reference: Address,
        decimals: u8,
        declared: bool,
    },
}

/// A package-declared reference always wins. With nothing declared, the built-in HyperEVM USDC
/// address is matched first as an identity (a USDC-accounted Safe trades 1:1), and otherwise priced
/// only by the module's OWN oracle through the route set on chain; no route, no price, refused. A
/// conflict or an unreadable package store refuses and never falls back. Pure.
pub(crate) fn quote_source(
    declared: std::result::Result<Option<crate::packages::CoreQuoteRef>, &'static str>,
    currency: Address,
) -> std::result::Result<QuoteSource, ExposureGap> {
    match declared {
        Err(why @ "core_quote_reference_conflict") => {
            Err(ExposureGap::new(Gap::QuoteConflict, why))
        }
        Err(why) => Err(ExposureGap::new(Gap::QuoteUnpriced, why)),
        // The perp account's units are the margin token, Core token 0.
        Ok(Some(q)) if q.core_token != 0 => Err(ExposureGap::new(
            Gap::QuoteInvalid,
            format!(
                "declared quote is Core token {}, not the margin token",
                q.core_token
            ),
        )),
        Ok(Some(q)) if q.price_reference == currency => Ok(QuoteSource::Identity {
            token: currency,
            decimals: q.evm_decimals,
        }),
        Ok(Some(q)) => Ok(QuoteSource::Reference {
            reference: q.price_reference,
            decimals: q.evm_decimals,
            declared: true,
        }),
        Ok(None) if currency == USDC => Ok(QuoteSource::Identity {
            token: USDC,
            decimals: 6,
        }),
        // The module's OWN oracle prices the built-in USDC, through the route it has on chain.
        // No route, no price, and the order is refused.
        Ok(None) => Ok(QuoteSource::Reference {
            reference: USDC,
            decimals: 6,
            declared: false,
        }),
    }
}

/// Core USD (6 decimals) into accounting-currency raw units, given the price of ONE WHOLE quote
/// token in those units (the module oracle's convention). The reference's own decimals cancel out.
/// Rounded up: a numerator never shrinks.
pub(crate) fn core_usd_to(raw: U256, price: U256) -> Result<U256> {
    ceil_div(
        raw.checked_mul(price)
            .ok_or_else(|| bad("currency conversion overflow"))?,
        U256::from(1_000_000),
    )
}

/// The typed refusal a perp increase gets when its conversion price cannot be established: the
/// cause's own sentence and remedy, the cause as a rule token. Never the technical detail.
/// `currency` names the limits' accounting currency (`currency_label`); only the "nothing
/// declared" sentence speaks of it.
pub(crate) fn quote_refusal(gap: &ExposureGap, currency: &str) -> Error {
    let explanation = match gap.gap {
        Gap::QuoteUndeclared => format!(
            "Your limits count value in {currency}, and Orbit can't price your Hyperliquid USDC in {currency} yet, so this order can't be checked against your limits. Nothing was sent. Updating the Hyperliquid package fixes this; closing or reducing positions is not affected."
        ),
        other => other.sentence().into(),
    };
    Error::PolicyDenied {
        rule: format!("core_quote.{}", gap.gap.code()),
        explanation,
        remediation: Some(gap.gap.remedy().into()),
    }
}

/// The limits' accounting currency in plain words. The module's oracle reference is US dollars; an
/// ERC-20 is named by its own symbol when that reads as a plain ticker (letters and digits, at most
/// 11), otherwise by a neutral phrase. Pure.
pub(crate) fn currency_label(currency: Address, symbol: Option<String>) -> String {
    if currency == Address::ZERO {
        return "US dollars".into();
    }
    match symbol {
        Some(s)
            if !s.is_empty() && s.len() <= 11 && s.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            s
        }
        _ => "your limits' currency".into(),
    }
}

sol! {
    #[sol(rpc)]
    interface IErc20Symbol {
        function symbol() external view returns (string);
    }
}

/// The installed packages' one declared Core quote reference for HyperEVM.
/// An unreadable store is an error, never "nothing declared".
pub(crate) fn declared_quote(
    ctx: &PipelineCtx,
    machine: &str,
) -> std::result::Result<Option<crate::packages::CoreQuoteRef>, &'static str> {
    crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(machine)
        .map_err(|_| "core_quote_packages_unreadable")
        .and_then(|installed| {
            crate::packages::declared_core_quote(installed.iter().map(|p| &p.manifest), 999)
        })
}

/// The ONE check every quote source passes, the built-in identity match included, at the order's
/// pinned block on the already-verified HyperEVM chain:
/// - the Core margin token's `weiDecimals + evmExtraWeiDecimals` (the same facts the portfolio's
///   declared-reference read checks) equals `decimals`;
/// - the address has contract code;
/// - the address's own `decimals()` equals `decimals`.
///
/// A mismatch refuses as `QuoteInvalid`, a failed read as `QuoteUnpriced`. The Core-linked EVM
/// contract is deliberately NOT required to equal the address: the oracle can price a different
/// HyperEVM USDC than the one Core links, so the signed declaration (or, with none, the built-in
/// identity) names it.
pub(crate) async fn verify_quote(
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    token: Address,
    decimals: u8,
    block: u64,
) -> std::result::Result<(), ExposureGap> {
    let unread = |d: &str| ExposureGap::new(Gap::QuoteUnpriced, d);
    let invalid = |d: String| ExposureGap::new(Gap::QuoteInvalid, d);
    let raw = crate::reads::pinned_call::pinned_call(
        pinned,
        alloy::primitives::address!("000000000000000000000000000000000000080c"),
        Bytes::from(0u32.abi_encode()),
        block,
    )
    .await
    .map_err(|_| unread("margin token info unreadable"))?;
    if raw.len() > 16 * 1024 {
        return Err(invalid("margin token info oversized".into()));
    }
    let info = CoreTokenInfo::abi_decode(&raw)
        .map_err(|_| invalid("margin token info malformed".into()))?;
    let core = i16::from(info.weiDecimals) + i16::from(info.evmExtraWeiDecimals);
    if core != i16::from(decimals) {
        return Err(invalid(format!(
            "the margin token carries {core} decimals on HyperEVM, the quote {decimals}"
        )));
    }
    let provider = pinned.primary;
    // For a live action every read here is repeated on the reference at the same block and must
    // agree.
    let reference =
        crate::reads::pinned_call::confirming_reference().map_err(|_| unread(UNCONFIRMED_QUOTE))?;
    let code = provider
        .get_code_at(token)
        .block_id(block.into())
        .await
        .map_err(|_| unread("quote contract code unreadable"))?;
    // Only a different answer at the same block refuses.
    if let Some(r) = &reference {
        match r.get_code_at(token).block_id(block.into()).await {
            Ok(confirmed) if confirmed != code => {
                crate::reads::pinned_call::mark_contradicted(
                    format!(
                        "the conversion token's code differs from Orbit's reference connection \
                         at block {block}"
                    ),
                    format!("core:code:{token:#x}"),
                );
                return Err(unread(UNCONFIRMED_QUOTE));
            }
            Ok(_) => crate::reads::pinned_call::mark_agreed(format!("core:code:{token:#x}")),
            Err(_) => crate::reads::pinned_call::mark_unconfirmed(),
        }
    }
    if code.is_empty() {
        return Err(invalid("the quote address has no contract code".into()));
    }
    // The configured connection's raw `decimals()` answer, so the head re-read below compares
    // exactly what was read at `block`; the reference refuses only with a different answer there.
    let decimals_call = alloy::rpc::types::TransactionRequest::default()
        .to(token)
        .input(alloy::sol_types::SolCall::abi_encode(&IERC20::decimalsCall {}).into());
    let read_raw = provider
        .call(decimals_call.clone())
        .block(block.into())
        .await
        .map_err(|_| unread("quote decimals unreadable"))?;
    let on_chain =
        <IERC20::decimalsCall as alloy::sol_types::SolCall>::abi_decode_returns(&read_raw)
            .map_err(|_| unread("quote decimals unreadable"))?;
    if let Some(r) = &reference {
        match r.call(decimals_call).block(block.into()).await {
            // Code equality at this block is already confirmed, so an empty `0x` decimals answer
            // where our side has one is refused like a revert. A bare `0x` is not proof: nothing is
            // recorded and nothing agreed.
            Ok(raw_decimals) if raw_decimals.is_empty() => {
                return Err(unread(UNCONFIRMED_QUOTE));
            }
            Ok(raw_decimals) if raw_decimals != read_raw => {
                crate::reads::pinned_call::mark_contradicted(
                    format!(
                        "the conversion token's decimals differ from Orbit's reference \
                         connection at block {block}"
                    ),
                    decimals_fact(token),
                );
                return Err(unread(UNCONFIRMED_QUOTE));
            }
            Ok(_) => crate::reads::pinned_call::mark_agreed(decimals_fact(token)),
            // A value the reference says reverts is refused, not recorded (fail closed).
            Err(e) if crate::onboard::reference_rpc::is_revert_error(&e) => {
                return Err(unread(UNCONFIRMED_QUOTE));
            }
            Err(_) => crate::reads::pinned_call::mark_unconfirmed(),
        }
    }
    if on_chain != decimals {
        return Err(invalid(format!(
            "the quote is {decimals} decimals, the chain says {on_chain}"
        )));
    }
    // These are settings, so they must still stand at the configured connection's head (live
    // orders only).
    if crate::reads::pinned_call::confirming_now() {
        // Over every configured endpoint: the margin token's decimals are a HyperCore read, which
        // some endpoints refuse at an explicit block (issue 264).
        crate::onboard::reference_rpc::settings_unchanged_at_head_on(
            pinned,
            block,
            &[
                (
                    "the margin token's decimals",
                    alloy::primitives::address!("000000000000000000000000000000000000080c"),
                    0u32.abi_encode(),
                    raw.clone(),
                ),
                (
                    "the conversion token's decimals",
                    token,
                    alloy::sol_types::SolCall::abi_encode(&IERC20::decimalsCall {}),
                    read_raw,
                ),
            ],
        )
        .await
        .map_err(setting_gap)?;
    }
    Ok(())
}

/// A setting that changed at the reference head is `SettingChanged`; one the reference did not
/// answer there is unread (`QuoteUnpriced`, try again), never called a change.
fn setting_gap(c: crate::onboard::reference_rpc::SettingCheck) -> ExposureGap {
    match c {
        crate::onboard::reference_rpc::SettingCheck::Changed(why) => {
            ExposureGap::new(Gap::SettingChanged, &why)
        }
        crate::onboard::reference_rpc::SettingCheck::Unconfirmed(why) => {
            ExposureGap::new(Gap::QuoteUnpriced, &why)
        }
    }
}

/// The feed-route answer, confirmed on the reference when the task is confirming; a disagreement or
/// a missing answer is `Err(None)`, and a route that does not stand at the reference head is
/// `Err(Some(..))` saying which.
async fn feed_route_confirmed(
    registry: &IOracleRegistry::IOracleRegistryInstance<&crate::chain::RootProvider>,
    configured: &crate::chain::RootProvider,
    confirm: Option<&crate::chain::RootProvider>,
    module: Address,
    reference: Address,
    block: u64,
) -> std::result::Result<bool, Option<crate::onboard::reference_rpc::SettingCheck>> {
    let route = registry
        .isFeedRouteRegistered(reference)
        .block(block.into())
        .call()
        .await
        .ok();
    // Only two different answers at the same block refuse.
    if let Some(r) = confirm {
        let confirmed = IOracleRegistry::new(module, r)
            .isFeedRouteRegistered(reference)
            .block(block.into())
            .call()
            .await
            .ok();
        match (confirmed, route) {
            (Some(confirmed), Some(read)) if confirmed != read => {
                crate::reads::pinned_call::mark_contradicted(
                    format!(
                        "the conversion price route differs from Orbit's reference connection \
                         at block {block}"
                    ),
                    route_fact(module, reference),
                );
                return Err(None);
            }
            (Some(_), Some(_)) => {
                crate::reads::pinned_call::mark_agreed(route_fact(module, reference))
            }
            (Some(_), None) => {}
            // A value the reference says reverts is refused, not recorded (fail closed).
            (None, Some(_))
                if crate::onboard::reference_rpc::reverts_at(
                    r,
                    module,
                    alloy::sol_types::SolCall::abi_encode(
                        &IOracleRegistry::isFeedRouteRegisteredCall { token: reference },
                    ),
                    block,
                )
                .await =>
            {
                return Err(None);
            }
            (None, _) => crate::reads::pinned_call::mark_unconfirmed(),
        }
    }
    if crate::reads::pinned_call::confirming_now() {
        // A setting, so it must still stand at the configured connection's head.
        if let Some(at_block) = route {
            crate::onboard::reference_rpc::settings_unchanged_at_head(
                configured,
                block,
                &[(
                    "the conversion price route",
                    module,
                    alloy::sol_types::SolCall::abi_encode(
                        &IOracleRegistry::isFeedRouteRegisteredCall { token: reference },
                    ),
                    Bytes::from(<IOracleRegistry::isFeedRouteRegisteredCall as alloy::sol_types::SolCall>::abi_encode_returns(
                        &at_block,
                    )),
                )],
            )
            .await
            .map_err(Some)?;
        }
    }
    route.ok_or(None)
}

/// The keys of the HyperCore path's non-precompile reads, as a pause records the fact that diverged.
fn root_fact(module: Address) -> String {
    crate::reads::pinned_call::core_fact(
        module,
        &alloy::sol_types::SolCall::abi_encode(&IMakinaXModule::allowedInstrRootCall {}),
    )
}

fn decimals_fact(token: Address) -> String {
    crate::reads::pinned_call::core_fact(
        token,
        &alloy::sol_types::SolCall::abi_encode(&IERC20::decimalsCall {}),
    )
}

fn route_fact(module: Address, reference: Address) -> String {
    crate::reads::pinned_call::core_fact(
        module,
        &alloy::sol_types::SolCall::abi_encode(&IOracleRegistry::isFeedRouteRegisteredCall {
            token: reference,
        }),
    )
}

fn price_fact(module: Address, reference: Address, currency: Address) -> String {
    let data = if currency == Address::ZERO {
        alloy::sol_types::SolCall::abi_encode(&IOracleRegistry::getReferencePriceCall {
            token: reference,
        })
    } else {
        alloy::sol_types::SolCall::abi_encode(&IOracleRegistry::getPriceCall {
            baseToken: reference,
            quoteToken: currency,
        })
    };
    crate::reads::pinned_call::core_fact(module, &data)
}

/// Said when a quote fact could not be confirmed on the reference.
const UNCONFIRMED_QUOTE: &str =
    "the conversion price could not be confirmed against Orbit's reference connection";

/// The conversion price, every fact read at the order's pinned block. Every source passes
/// `verify_quote` first; identity sources are never priced; a failed price read is told apart from
/// a missing price route, which only the user can add.
pub(crate) async fn conversion_price(
    source: QuoteSource,
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    module: Address,
    currency: Address,
    block: u64,
) -> std::result::Result<U256, ExposureGap> {
    let gap = |g: Gap, d: &str| ExposureGap::new(g, d);
    match source {
        QuoteSource::Identity { token, decimals } => {
            verify_quote(pinned, token, decimals, block).await?;
            U256::from(10u64)
                .checked_pow(U256::from(decimals))
                .ok_or_else(|| gap(Gap::QuoteInvalid, "decimals out of range"))
        }
        QuoteSource::Reference {
            reference,
            decimals,
            declared,
        } => {
            verify_quote(pinned, reference, decimals, block).await?;
            // The price and the feed-route answer are confirmed on the reference at the same block for
            // a live action.
            let confirm = crate::reads::pinned_call::confirming_reference()
                .map_err(|_| gap(Gap::QuoteUnpriced, UNCONFIRMED_QUOTE))?;
            let read_price = |p: &crate::chain::RootProvider| {
                let registry = IOracleRegistry::new(module, p.clone());
                async move {
                    if currency == Address::ZERO {
                        registry
                            .getReferencePrice(reference)
                            .block(block.into())
                            .call()
                            .await
                            .ok()
                    } else {
                        registry
                            .getPrice(reference, currency)
                            .block(block.into())
                            .call()
                            .await
                            .ok()
                    }
                }
            };
            let price = read_price(pinned.primary).await;
            // Only two different answers at the same block refuse.
            if let Some(r) = &confirm {
                match (read_price(r).await, price) {
                    (Some(theirs), Some(ours)) if theirs != ours => {
                        crate::reads::pinned_call::mark_contradicted(
                            format!(
                                "the conversion price differs from Orbit's reference connection \
                                 at block {block}"
                            ),
                            price_fact(module, reference, currency),
                        );
                        return Err(gap(Gap::QuoteUnpriced, UNCONFIRMED_QUOTE));
                    }
                    (Some(_), Some(_)) => crate::reads::pinned_call::mark_agreed(price_fact(
                        module, reference, currency,
                    )),
                    (Some(_), None) => {}
                    // A value the reference says reverts is refused, not recorded (fail closed).
                    (None, Some(_))
                        if crate::onboard::reference_rpc::reverts_at(
                            r,
                            module,
                            if currency == Address::ZERO {
                                alloy::sol_types::SolCall::abi_encode(
                                    &IOracleRegistry::getReferencePriceCall { token: reference },
                                )
                            } else {
                                alloy::sol_types::SolCall::abi_encode(
                                    &IOracleRegistry::getPriceCall {
                                        baseToken: reference,
                                        quoteToken: currency,
                                    },
                                )
                            },
                            block,
                        )
                        .await =>
                    {
                        return Err(gap(Gap::QuoteUnpriced, UNCONFIRMED_QUOTE));
                    }
                    (None, _) => crate::reads::pinned_call::mark_unconfirmed(),
                }
            }
            let registry = IOracleRegistry::new(module, pinned.primary);
            let price = price.ok_or(());
            match price {
                Ok(p) if !p.is_zero() => Ok(p),
                Ok(_) => Err(gap(Gap::QuoteUnpriced, "conversion price is zero")),
                Err(_) => {
                    let route = feed_route_confirmed(
                        &registry,
                        pinned.primary,
                        confirm.as_ref(),
                        module,
                        reference,
                        block,
                    )
                    .await;
                    match route {
                        // A declared reference names the pending settings change; with nothing
                        // declared, the package update is the fix.
                        Ok(false) if declared => Err(gap(
                            Gap::QuoteRouteMissing,
                            "no feed route for the reference",
                        )),
                        Ok(false) => Err(gap(
                            Gap::QuoteUndeclared,
                            "nothing declared and no feed route for the built-in USDC",
                        )),
                        Err(Some(c)) => Err(setting_gap(c)),
                        _ => Err(gap(Gap::QuoteUnpriced, "conversion price unreadable")),
                    }
                }
            }
        }
    }
}

/// The Safe's Hyperliquid account as the value limits count it, every figure read at the order's
/// pinned block and converted into the machine's accounting currency with the order's own
/// conversion price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreExposure {
    /// The perp account's value (`accountValue`, unrealised PnL included) on the default perp DEX.
    /// In unified mode it already holds the spot collateral; Core spot is never
    /// in an EVM snapshot, so nothing is counted twice. Never added to HyperEVM's chain share.
    pub account_value: U256,
    /// Posted margin of this market's position after the order.
    pub position_margin_after: U256,
    /// Posted margin across the account after the order.
    pub account_margin_after: U256,
    /// The rooted action's protocol label (the position's deployment).
    pub protocol: String,
    /// The pinned HyperEVM block every figure above was read at.
    pub block: u64,
    /// For a live order, that block's hash as a reference confirmed it, so a later read set at
    /// `block` (another governed Safe) is confirmed at exactly this block. `None` for a practice
    /// order.
    pub block_hash: Option<alloy::primitives::B256>,
    /// How many perp DEXes the exchange listed at that block (index 0 is the default one); another
    /// governed Safe is read over the same range.
    pub dex_count: u32,
    /// The perp dexes the installed package declares, with the exchange's name for each (the
    /// default dex is `(0, "")`). These are counted; holding anything on any other dex refuses.
    pub declared_dexes: Vec<(u32, String)>,
    /// The order's Core-USD conversion price, so another governed Safe's account is converted
    /// exactly as this one was.
    pub conversion_price: U256,
    /// The pinned block's timestamp, the freshness bound for another governed Safe's unpinned
    /// position-list read.
    pub block_timestamp: u64,
    /// The Info endpoint this account was read from; another governed Safe is read from the same
    /// one.
    pub info: String,
    /// This account was counted for a `buy_spot` order: `account_value` is the Safe's Core SPOT
    /// value (USDC and HYPE at Hyperliquid's spot price), the position is the HYPE held after the
    /// order, and the order carries no leverage.
    pub spot: bool,
}

/// Posted margin after the order, in 6-decimal USDC. Pure.
///
/// - this market: everything the market could hold after the order (its
///   position at mark, its resting non-reduce-only orders and this order —
///   the same `gross_after` the order already reports) ÷ the position's own
///   leverage setting, rounded up;
/// - the account: the margin already posted (`marginUsed`, pinned) plus the
///   margin this order and this market's resting orders add, plus resting
///   orders on OTHER markets at their full notional — their leverage is not
///   read, and margin can never exceed notional, so that is the upper bound
///   rather than a guess.
///
/// Leverage zero is a contradiction (every position has a leverage of at
/// least 1) and refuses.
pub(crate) fn posted_margin(
    margin_used: u64,
    position_now: U256,
    market_gross_after: U256,
    other_markets_resting: U256,
    leverage: u32,
) -> std::result::Result<(U256, U256), &'static str> {
    if leverage == 0 {
        return Err("the market's leverage setting reads as zero");
    }
    if market_gross_after < position_now {
        return Err("the market's exposure after the order reads below its current position");
    }
    let lev = U256::from(leverage);
    let up = |v: U256| ceil_div(v, lev).map_err(|_| "margin arithmetic failed");
    let position = up(market_gross_after)?;
    let added = up(market_gross_after - position_now)?;
    let account = U256::from(margin_used)
        .checked_add(added)
        .and_then(|v| v.checked_add(other_markets_resting))
        .ok_or("margin arithmetic overflow")?;
    Ok((position, account))
}

/// This market's position notional now and the other markets' resting
/// non-reduce-only orders at their limit price, in 6-decimal USDC. The same
/// reads and rules `gross_after` and `leverage_numerator` already use.
fn market_split(
    metadata: &PerpAssetInfo,
    position: &Position,
    resting: &Value,
    mark_wire: U256,
) -> Result<(U256, U256)> {
    let scale = U256::from(10)
        .checked_pow(U256::from(
            8u8.checked_sub(metadata.szDecimals)
                .ok_or_else(|| bad("unsupported Core size precision"))?,
        ))
        .ok_or_else(|| bad("Core scale overflow"))?;
    let size = U256::from(position.szi.unsigned_abs())
        .checked_mul(scale)
        .ok_or_else(|| bad("position scale overflow"))?;
    let now = wire_notional(mark_wire, size)?;
    let rows = resting
        .as_array()
        .filter(|v| v.len() < 1000)
        .ok_or_else(|| bad("Core open-order inventory incomplete"))?;
    let mut other = U256::ZERO;
    for row in rows {
        let coin = row["coin"]
            .as_str()
            .ok_or_else(|| bad("Core open order has no market identity"))?;
        if coin == metadata.coin || !is_perp_order(row)? {
            continue;
        }
        // One parse of this row (`counted_order`); `is_perp_order` above already confirmed that this
        // OTHER market's row is worth the fuller parse (a malformed spot row, or one on an unrelated
        // builder dex, still just skips here).
        let counted = counted_order(row)?;
        if counted.reduce_only {
            continue;
        }
        other = other
            .checked_add(wire_notional(counted.price, counted.size)?)
            .ok_or_else(|| bad("open-order exposure overflow"))?;
    }
    Ok((now, other))
}

/// The account as the limits count it, from the pinned margin summary.
/// Fails closed on the exact contradiction only, with no invented tolerance: a negative account
/// value. Isolated positions are counted, not refused: the margin summary's account value and
/// margin used include them (#158).
///
/// A market this account never traded may read leverage 0. With no position there, its margin is
/// counted at full notional (leverage 1, the upper bound) instead of refusing. Leverage 0 on a HELD
/// position is still a contradiction and refuses.
///
/// `isolated_raw_usd` is the pinned position's `isolatedRawUsd` when the position is on isolated
/// margin. Margin added to an isolated position stays posted to it, so its stake can exceed what
/// its leverage setting implies: the position's margin is then at least the margin posted to it
/// now (its isolated equity at the mark, `isolatedRawUsd + szi × mark`) plus the margin this order
/// adds (#158).
pub(crate) fn exposure_from(
    amounts: &crate::reads::hypercore_margin::MarginAmounts,
    position_now: U256,
    market_gross_after: U256,
    other_markets_resting: U256,
    leverage: u32,
    szi: i64,
    isolated_raw_usd: Option<i64>,
) -> std::result::Result<(U256, U256, U256), ExposureGap> {
    if amounts.account_value < 0 {
        return Err(ExposureGap::new(Gap::NegativeValue, "accountValue < 0"));
    }
    let leverage = if leverage == 0 && szi == 0 {
        1
    } else {
        leverage
    };
    let (position, account) = posted_margin(
        amounts.margin_used,
        position_now,
        market_gross_after,
        other_markets_resting,
        leverage,
    )
    .map_err(|why| ExposureGap::new(Gap::Unreadable, why))?;
    let position = match isolated_raw_usd {
        None => position,
        Some(raw) => {
            let unread = |why| ExposureGap::new(Gap::Unreadable, why);
            let posted_now = isolated_posted(raw, szi, position_now)
                .ok_or_else(|| unread("isolated margin arithmetic overflow"))?;
            let lev = U256::from(leverage);
            let added = ceil_div(market_gross_after - position_now, lev)
                .map_err(|_| unread("margin arithmetic failed"))?;
            let floor = posted_now
                .checked_add(added)
                .ok_or_else(|| unread("margin arithmetic overflow"))?;
            position.max(floor)
        }
    };
    Ok((
        U256::from(amounts.account_value.unsigned_abs()),
        position,
        account,
    ))
}

/// The margin posted to an isolated position now: its isolated equity at the mark,
/// `isolatedRawUsd + sign(szi) × notional`, in the same 6-decimal USD as the notional. Never below
/// zero (a position under water has nothing left posted). `None` on overflow.
fn isolated_posted(raw: i64, szi: i64, position_now: U256) -> Option<U256> {
    let now = i128::try_from(position_now).ok()?;
    let equity = match szi.signum() {
        1 => i128::from(raw).checked_add(now)?,
        -1 => i128::from(raw).checked_sub(now)?,
        _ => i128::from(raw),
    };
    Some(U256::from(u128::try_from(equity.max(0)).ok()?))
}

/// The full HyperCore re-read that alone clears a HyperCore pause recorded without its fact: the
/// module's permissions root, and the Safe's account on every perp DEX the exchange lists (the
/// account summary covers every market the Safe holds there), each read at `block` on the
/// configured connection and on `reference` and identical. Any read missing on either side is no
/// agreement.
pub(crate) async fn full_core_reread(
    configured: &crate::chain::RootProvider,
    reference: &crate::chain::RootProvider,
    module: Address,
    safe: Address,
    block: u64,
) -> bool {
    use alloy::providers::Provider as _;
    let call = |p: &crate::chain::RootProvider, to: Address, data: Vec<u8>| {
        let p = p.clone();
        async move {
            p.call(
                alloy::rpc::types::TransactionRequest::default()
                    .to(to)
                    .input(data.into()),
            )
            .block(block.into())
            .await
            .ok()
        }
    };
    let root = alloy::sol_types::SolCall::abi_encode(&IMakinaXModule::allowedInstrRootCall {});
    match tokio::join!(
        call(configured, module, root.clone()),
        call(reference, module, root)
    ) {
        (Some(a), Some(b)) if a == b && !a.is_empty() => {}
        _ => return false,
    }
    let Ok(Some(header)) = reference.get_block_by_number(block.into()).await else {
        return false;
    };
    let Ok(dexes) = perp_dex_count(&info_endpoint(), header.header.timestamp).await else {
        return false;
    };
    for index in 0..dexes {
        let data = (index, safe).abi_encode();
        let account = alloy::primitives::address!("000000000000000000000000000000000000080f");
        match tokio::join!(
            call(configured, account, data.clone()),
            call(reference, account, data)
        ) {
            (Some(a), Some(b)) if a == b && !a.is_empty() => {}
            _ => return false,
        }
    }
    true
}

/// How many perp DEXes the exchange lists. An unpinned read, so it counts
/// only inside the pinned block's freshness window (the same 60 s the
/// resting-order read uses).
async fn perp_dex_count(
    endpoint: &str,
    block_timestamp: u64,
) -> std::result::Result<u32, ExposureGap> {
    let unread = |d: String| ExposureGap::new(Gap::Unreadable, d);
    let (body, at) = info_body(endpoint, json!({"type":"perpDexs"}))
        .await
        .map_err(|e| unread(format!("perpDexs unreadable: {e}")))?;
    if at.abs_diff(block_timestamp) > 60 {
        return Err(unread("perpDexs not fresh against the pinned block".into()));
    }
    let dexes = body
        .as_array()
        .filter(|d| !d.is_empty() && d[0].is_null())
        .ok_or_else(|| unread("perpDexs malformed".into()))?;
    u32::try_from(dexes.len()).map_err(|_| unread("perpDexs too long".into()))
}

/// Does `account` hold anything on perp DEXes `indices`, read at the pinned
/// block? One read at a time, stopping at the first holding: a rate limit on
/// one call is met by `pinned_call`'s own same-block failover and Retry-After
/// cooldown, not multiplied by N parallel calls. A read that fails on every
/// endpoint refuses (fail closed); `found` says what a holding means.
pub(crate) async fn holds_perps(
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    account: Address,
    indices: impl IntoIterator<Item = u32>,
    block: u64,
    found: Gap,
) -> std::result::Result<(), ExposureGap> {
    for index in indices {
        let raw = crate::reads::pinned_call::pinned_call(
            pinned,
            alloy::primitives::address!("000000000000000000000000000000000000080f"),
            Bytes::from((index, account).abi_encode()),
            block,
        )
        .await
        .map_err(|e| ExposureGap::pinned_read(format!("perp DEX {index}: {e}"), e.node_side))?;
        let amounts = crate::reads::hypercore_margin::decode(&raw)
            .map_err(|e| ExposureGap::new(Gap::Unreadable, format!("perp DEX {index}: {e}")))?;
        if amounts.gross_position_notional > 0 || amounts.margin_used > 0 {
            return Err(ExposureGap::new(
                found,
                format!("perp DEX {index} holds positions"),
            ));
        }
    }
    Ok(())
}

/// Another Safe the mandate governs on HyperEVM, as the gate hands it over: its address, the block
/// of the EVM snapshot the total already counts for it, and every execution recorded for it (or why
/// they could not be read).
pub struct OtherSafe {
    /// Its configured name, used in the user's words.
    pub name: String,
    pub safe: Address,
    pub snapshot_block: Option<u64>,
    pub rows: std::result::Result<Vec<crate::indexer::ExecutionRow>, String>,
}

/// The other governed Safes' Hyperliquid accounts, summed and converted into the acting Safe's
/// accounting currency with the order's own price.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OtherAccounts {
    /// Joins the total value (rounded down: a denominator never grows).
    pub account_value: U256,
    /// Posted margin; joins the protocol numerator (rounded up).
    pub margin: U256,
}

/// Count every OTHER governed HyperEVM Safe's Hyperliquid account, read at the order's pinned block.
/// Each one passes the same rules the acting account does, so nothing that cannot be established is
/// counted (fail closed): the settlement rule against its own snapshot and ledger, a readable
/// non-negative account and no positions on another perp DEX. Isolated margin is counted like any
/// other: the margin summary includes it (#158). Leverage is
/// never summed here: the leverage limit applies per Safe's account. The Safes are read
/// concurrently, each at the same pinned block.
pub async fn count_other_safes(
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    others: Vec<OtherSafe>,
    exposure: &CoreExposure,
) -> std::result::Result<OtherAccounts, ExposureGap> {
    let reads = others.into_iter().map(|other| async move {
        let name = other.name.clone();
        async move {
            let unread = |d: String| ExposureGap::new(Gap::Unreadable, d);
            settlement(other.rows, other.snapshot_block, exposure.block)?;
            // Every declared dex is counted (HIP-3 margin is separate per dex); the default dex is
            // always one of them.
            let declared: Vec<(u32, String)> = if exposure.declared_dexes.is_empty() {
                vec![(0, String::new())]
            } else {
                exposure.declared_dexes.clone()
            };
            let mut accounts = Vec::with_capacity(declared.len());
            for (dex, _) in &declared {
                let raw = crate::reads::pinned_call::pinned_call(
                    pinned,
                    alloy::primitives::address!("000000000000000000000000000000000000080f"),
                    Bytes::from((*dex, other.safe).abi_encode()),
                    exposure.block,
                )
                .await
                .map_err(|e| {
                    ExposureGap::pinned_read(format!("other Safe {}: {e}", other.safe), e.node_side)
                })?;
                let amounts = crate::reads::hypercore_margin::decode(&raw)
                    .map_err(|e| unread(format!("other Safe {}: {e}", other.safe)))?;
                if amounts.account_value < 0 {
                    return Err(ExposureGap::new(
                        Gap::NegativeValue,
                        format!("other Safe {}: accountValue < 0", other.safe),
                    ));
                }
                accounts.push(amounts);
            }
            let counted: std::collections::BTreeSet<u32> =
                declared.iter().map(|(d, _)| *d).collect();
            holds_perps(
                pinned,
                other.safe,
                dex::undeclared(exposure.dex_count, &counted),
                exposure.block,
                Gap::OtherDex,
            )
            .await?;
            let mut value = U256::ZERO;
            let mut margin = U256::ZERO;
            for ((_, dex_name), amounts) in declared.iter().zip(&accounts) {
                let view = isolated_in(other.safe, &exposure.info, "", dex_name)
                    .await
                    .map_err(|e| unread(format!("other Safe {}: {e}", other.safe)))?;
                if view.requested_at.abs_diff(exposure.block_timestamp) > 60 {
                    return Err(unread(format!(
                        "other Safe {}: position list not fresh against the pinned block",
                        other.safe
                    )));
                }
                list_may_carry_a_negative(
                    view.listed,
                    false,
                    amounts.gross_position_notional,
                    false,
                )
                .map_err(|why| unread(format!("other Safe {}: {why}", other.safe)))?;
                // Its resting orders that could still fill (any signer, triggers included unless
                // reduce-only) count at full notional, the most margin they could take, exactly as
                // the acting account's orders on other markets do. Fresh against the pinned block,
                // or the Safe is not counted.
                let (orders, at) = open_orders_in(other.safe, &exposure.info, dex_name)
                    .await
                    .map_err(|e| unread(format!("other Safe {}: {e}", other.safe)))?;
                if at.abs_diff(exposure.block_timestamp) > 60 {
                    return Err(unread(format!(
                        "other Safe {}: order list not fresh against the pinned block",
                        other.safe
                    )));
                }
                let resting = resting_notional(&orders)
                    .map_err(|e| unread(format!("other Safe {}: {e}", other.safe)))?;
                let overflow = || unread("other Safe: margin overflow".into());
                value = value
                    .checked_add(U256::from(amounts.account_value.unsigned_abs()))
                    .ok_or_else(overflow)?;
                margin = margin
                    .checked_add(U256::from(amounts.margin_used))
                    .and_then(|m| m.checked_add(resting))
                    .ok_or_else(overflow)?;
            }
            Ok::<_, ExposureGap>((value, margin))
        }
        .await
        .map_err(|gap| gap.on_other_safe(&name))
    });
    let read = futures::future::try_join_all(reads).await?;
    let overflow = || ExposureGap::new(Gap::Unreadable, "other Safes: arithmetic overflow");
    let (value, margin) = read
        .into_iter()
        .try_fold((U256::ZERO, U256::ZERO), |(v, m), (a, b)| {
            Some((v.checked_add(a)?, m.checked_add(b)?))
        })
        .ok_or_else(overflow)?;
    Ok(OtherAccounts {
        account_value: value
            .checked_mul(exposure.conversion_price)
            .map(|v| v / U256::from(1_000_000))
            .ok_or_else(overflow)?,
        margin: core_usd_to(margin, exposure.conversion_price).map_err(|_| overflow())?,
    })
}

/// What a Core order contributes to the Safe's facts: the account, once settlement is shown, joins
/// the Safe's own value and the position counts by its posted margin. Otherwise the value stays
/// unknown with the user-facing reason, and every limit dividing by it refuses the increase. Pure.
pub struct Counted {
    pub exposure: Option<std::result::Result<CoreExposure, ExposureGap>>,
    pub reason: Option<&'static str>,
    pub position_after: Option<U256>,
    pub nav: Option<crate::portfolio::Signed>,
}

pub fn count_into_safe<E>(
    exposure: Option<std::result::Result<CoreExposure, ExposureGap>>,
    rows: impl FnOnce() -> std::result::Result<Vec<crate::indexer::ExecutionRow>, E>,
    snapshot_block: Option<u64>,
    snapshot_nav: Option<crate::portfolio::Signed>,
    gross_after: Option<U256>,
) -> Counted {
    let exposure = exposure.map(|exposure| {
        exposure.and_then(|e| settlement(rows(), snapshot_block, e.block).map(|()| e))
    });
    match &exposure {
        // The snapshot is the EVM side only: Core is never in it (the
        // portfolio headline that folds Core in is a display figure, not a
        // stored snapshot), so the pinned account is its one source here.
        Some(Ok(e)) => Counted {
            reason: None,
            position_after: Some(e.position_margin_after),
            nav: snapshot_nav.map(|n| n + crate::portfolio::Signed::credit(e.account_value)),
            exposure,
        },
        Some(Err(gap)) => Counted {
            reason: Some(gap.gap.sentence()),
            position_after: gross_after,
            nav: None,
            exposure,
        },
        None => Counted {
            reason: Some(NAV_REASON),
            position_after: gross_after,
            nav: None,
            exposure,
        },
    }
}

/// Can Orbit show that nothing this Safe sent is still settling between the two sides the total adds
/// up? Pure, and it fails CLOSED: anything it cannot establish refuses.
///
/// `rows` is every execution this machine has recorded (no time window, so a window can never miss
/// a transfer), with receipt blocks already filled in where the ledger lacked one
/// (`fill_receipt_blocks`), or the reason the ledger could not be read. It asks the question of
/// EVERY row, since a result recorded before reconciliation may not say whether it was a deposit.
///
/// First, the snapshot must not be NEWER than the pinned Hyperliquid read: a withdrawal from the
/// account debited after the pinned block but credited to the Safe by the snapshot's block would be
/// counted on both sides. Then a row is settled only when:
///
/// - it is terminal and moved nothing (`reverted`, or `lost`: the chain was
///   asked and does not have it); or
/// - it succeeded at a known block `D`, and both sides are past `D`: the EVM
///   snapshot (`snapshot_block >= D`, so a send is no longer counted on the
///   Safe) and the pinned read (`pinned_block > D`). A deposit Core has not
///   yet credited by then is an undercount, which can only tighten a limit.
///
/// Every other row — pending, dropped, unknown, a status this code does not
/// know, a success whose block could not be found — refuses with the
/// "still settling" sentence. A missing snapshot refuses too.
pub fn settlement<E>(
    rows: std::result::Result<Vec<crate::indexer::ExecutionRow>, E>,
    snapshot_block: Option<u64>,
    pinned_block: u64,
) -> std::result::Result<(), ExposureGap> {
    use crate::broadcast_outcome::exec_status;
    let rows =
        rows.map_err(|_| ExposureGap::new(Gap::Unreadable, "execution ledger unreadable"))?;
    let settling = |detail: &str| Err(ExposureGap::new(Gap::Settling, detail));
    if snapshot_block.is_some_and(|s| s > pinned_block) {
        return settling("snapshot block is newer than the pinned read");
    }
    let settled = |row: &crate::indexer::ExecutionRow| match row.status.as_str() {
        exec_status::REVERTED | "lost" => true,
        exec_status::SUCCESS => match (row.block, snapshot_block) {
            (Some(at), Some(snapshot)) => snapshot >= at && pinned_block > at,
            _ => false,
        },
        _ => false,
    };
    match rows.iter().find(|row| !settled(row)) {
        None => Ok(()),
        Some(row) => settling(&format!(
            "execution {} ({})",
            row.idempotency_key, row.status
        )),
    }
}

/// A broadcast first recorded as pending/dropped/unknown and reconciled to `success` before the
/// reconcile kept the block has no block. Look its receipt up once (by hash) and keep the block, so
/// the row can settle; a lookup that fails or finds no receipt leaves it unsettled (fail closed,
/// never assumed). `record` persists a found block.
pub async fn fill_receipt_blocks<F, Fut>(
    mut rows: Vec<crate::indexer::ExecutionRow>,
    lookup: F,
    mut record: impl FnMut(&str, u64),
) -> Vec<crate::indexer::ExecutionRow>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Option<u64>>,
{
    for row in rows.iter_mut() {
        if row.status == crate::broadcast_outcome::exec_status::SUCCESS
            && row.block.is_none()
            && let Some(hash) = row.tx_hash.clone()
            && let Some(block) = lookup(hash).await
        {
            row.block = Some(block);
            record(&row.idempotency_key, block);
        }
    }
    rows
}
sol! {
    struct CoreLimitOrder { uint32 asset; bool isBuy; uint64 limitPx; uint64 sz; bool reduceOnly; uint8 tif; uint128 cloid; }
    struct PerpAssetInfo { string coin; uint32 marginTableId; uint8 szDecimals; uint8 maxLeverage; bool onlyIsolated; }
    struct Position { int64 szi; uint64 entryNtl; int64 isolatedRawUsd; uint32 leverage; bool isIsolated; }
    struct CoreTokenInfo { string name; uint64[] spots; uint64 deployerTradingFeeShare; address deployer; address evmContract; uint8 szDecimals; uint8 weiDecimals; int8 evmExtraWeiDecimals; }
    struct SpotInfo { string name; uint64[2] tokens; }
}
/// A reduce-only order reduces the open position only when its side opposes it: a buy against a
/// short (`szi < 0`), a sell against a long. Sign only, no threshold. HyperCore does nothing with a
/// same-side reduce-only order, so that order is no evidence for the cadence exemption.
fn order_reduces(szi: i64, is_buy: bool) -> bool {
    szi != 0 && is_buy == (szi < 0)
}

pub struct Risk {
    pub direction: Option<crate::policy::engine::Direction>,
    pub notional: Option<U256>,
    pub position_id: String,
    pub gross_after: Option<U256>,
    /// The account-wide leverage inputs at the same pinned block, or why they could not be
    /// established; `None` for closes and cancels.
    pub leverage: Option<std::result::Result<crate::policy::global_eval::PerpFacts, String>>,
    /// Whether this order reduces a position the Safe holds on this market at the pinned block (the
    /// order's side opposes it): the evidence a reduce-only order reduces something. `None` when not
    /// read (cancels, or a failed best-effort read on a close).
    pub open_position: Option<bool>,
    /// A checked `close_position` whose position couldn't be read, or that two connections answer
    /// differently: nobody can say whether it reduces something. It can't open anything.
    pub close_unread: bool,
    /// The Hyperliquid account as the value limits count it, or why it could not be established;
    /// `None` for closes, cancels and reduce-only orders, which never reach a value limit.
    pub exposure: Option<std::result::Result<CoreExposure, ExposureGap>>,
}

/// The typed block a Core order carries on a successful execution: HyperEVM accepted the
/// transaction, so the order is enqueued on HyperCore; fills are reported by Core, never by this
/// receipt.
pub fn enqueued_block(
    evidence: Option<&crate::writes::corewriter::CoreWriterEvidence>,
    safe: Address,
) -> Value {
    let mut block = json!({
        "evm_simulation": "success",
        "intent_capture": "captured",
        "authorization": "allowed",
        "execution": "enqueued",
        "status_line": ENQUEUED_STATUS_LINE,
        "activity_detail": ENQUEUED_ACTIVITY_DETAIL,
    });
    // Record WHAT WAS SENT, so a later read can say whether it filled; without the cloid there is
    // nothing to resolve against. Best-effort: a diagnostic that cannot be built must never fail an
    // execution that already succeeded on chain.
    if let Ok(bytes) = intent_of(evidence, safe)
        && let Some(order) = order_for_record(&bytes)
    {
        block["order"] = json!({
            "cloid": format!("{:#034x}", order.cloid),
            "asset": order.asset,
            "is_buy": order.isBuy,
            "sz_wire": order.sz.to_string(),
            "limit_px_wire": order.limitPx.to_string(),
            "reduce_only": order.reduceOnly,
            "tif": order.tif,
        });
    }
    block
}

/// HyperCore's minimum notional for OPENING a position, in 6-decimal USDC.
/// Closes are exempt — see the check that uses it.
pub const MIN_OPEN_NOTIONAL_6DP: u64 = 10_000_000;

/// Reconcile against orderStatus (queried with the sent cloid), then join
/// documented REST userFills by oid. Recent fills alone cannot prove absence
/// or completeness: the endpoint is capped, and resting orders do not expire
/// merely because our observation window elapsed.
///
/// A client id names a market and a slot, not one order: every HYPE purchase has the same one, and
/// a perp order's comes back once its slot is free. So the order Hyperliquid answers with is judged
/// only when it is this send's ([`is_this_send`]); `recorded_unix` is when Orbit recorded the send.
pub fn order_outcome(
    sent: &Value,
    status: Option<&Value>,
    fills: Option<&Value>,
    recorded_unix: i64,
) -> Value {
    let Some(cloid) = sent["order"]["cloid"].as_str() else {
        return json!({"state":"unresolvable", "status_line":"This legacy order has no recorded identity. Check it on HyperCore."});
    };
    let unknown = || json!({"state":"unreadable", "status_line":"HyperCore could not confirm this order's outcome. It is NOT a non-fill. Check again."});
    let Some(status) = status else {
        return unknown();
    };
    if status["status"] == "unknownOid" {
        return json!({"state":"pending", "status_line":"HyperCore has not found this order identity. Its outcome is still unknown; do not assume it did not fill."});
    }
    let order = &status["order"]["order"];
    if status["status"] != "order"
        || order["cloid"]
            .as_str()
            .is_some_and(|c| !c.eq_ignore_ascii_case(cloid))
    {
        return unknown();
    }
    if !is_this_send(&sent["order"], order, recorded_unix) {
        return json!({"state":"unresolvable", "status_line": ANOTHER_ORDER_LINE});
    }
    let Some(oid) = order["oid"].as_u64() else {
        return unknown();
    };
    let Some(venue) = status["order"]["status"].as_str() else {
        return unknown();
    };
    let (Some(original), Some(remaining)) = (
        order["origSz"].as_str().and_then(|s| decimal_wire(s).ok()),
        order["sz"].as_str().and_then(|s| decimal_wire(s).ok()),
    ) else {
        return unknown();
    };
    if original.is_zero() || remaining > original {
        return unknown();
    }
    if let Some(expected) = sent["order"]["sz_wire"].as_str()
        && expected.parse::<U256>().ok() != Some(original)
    {
        return unknown();
    }
    let matching: Vec<&Value> = fills
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|f| f["oid"].as_u64() == Some(oid))
        .collect();
    let observed = matching.iter().try_fold(U256::ZERO, |sum, f| {
        sum.checked_add(decimal_wire(f["sz"].as_str()?).ok()?)
    });
    let Some(observed) = observed else {
        return unknown();
    };
    if observed > original {
        return unknown();
    }
    let executed = original - remaining;
    let terminal = venue == "canceled"
        || venue == "rejected"
        || venue == "scheduledCancel"
        || venue.ends_with("Canceled")
        || venue.ends_with("Rejected");
    let any_filled = executed > U256::ZERO || observed > U256::ZERO;
    let state = if venue == "filled" {
        "filled"
    } else if any_filled && (venue == "open" || venue == "triggered" || terminal) {
        "partially_filled"
    } else if venue == "open" || venue == "triggered" {
        "open"
    } else if terminal {
        "no_fill"
    } else {
        return unknown();
    };
    // Order status is authoritative for completion; recent fills are a bounded
    // detail view, not necessarily the full history of this order.
    let filled = if venue == "filled" {
        original
    } else {
        executed.max(observed)
    };
    // The same trimmed 8-decimal rendering every other Core size in this file
    // uses ("10", not "10.00000000").
    let quantity = |v| crate::writes::weiroll_diag::units(v, 8);
    let line = match state {
        "filled" => format!("Filled on HyperCore: {} total.", quantity(filled)),
        "partially_filled" => format!(
            "Partially filled on HyperCore: {} of {}; order status: {venue}.",
            quantity(filled),
            quantity(original)
        ),
        "open" => "Order is still open on HyperCore; no fill confirmed yet.".into(),
        _ => format!("HyperCore reports {venue} with no filled quantity for this order."),
    };
    json!({"state":state,"venue_status":venue,"oid":oid,"sz":quantity(filled),
        "remaining_sz":quantity(original-filled),"recent_fills":matching,
        "recent_fills_sz":quantity(observed),"fill_history_complete":observed==filled && fills.is_some_and(Value::is_array),
        "status_line":line,"activity_detail":line})
}
/// Hyperliquid's answer isn't provably about this send: nothing is said about its outcome.
pub const ANOTHER_ORDER_LINE: &str = "Orbit can't tell what became of this order: Hyperliquid's answer doesn't match it. Check it on Hyperliquid before you send another.";

/// How long after Orbit recorded a send its order may be placed: the processing delay the order
/// check uses (`perp_order::CORE_PROCESSING_DELAY_S`). It may be placed
/// [`RECORDED_AFTER_MS`](crate::hl_monitor::RECORDED_AFTER_MS) before: a send is recorded only
/// after its receipt.
const PLACED_AFTER_MS: u64 = 60_000;

/// Two equal orders near each other can't be told apart by what Hyperliquid answers for their one
/// client id.
pub const EQUAL_ORDERS_LINE: &str = "Orbit sent more than one equal order close together and can't tell which one Hyperliquid's answer is about. Check them on Hyperliquid before you send another.";

/// How far from an order's record another send can lie and still be mistaken for it (s).
#[allow(clippy::cast_possible_wrap)]
pub const EQUAL_ORDER_REACH_S: i64 =
    ((crate::hl_monitor::RECORDED_AFTER_MS + PLACED_AFTER_MS) / 1000) as i64;

/// Did Orbit send another order with this one's client id, side, size and price, near enough that
/// Hyperliquid's answer could be about either? `rows`: the Safe's ledger rows around it.
pub fn has_equal_order(
    rows: &[crate::indexer::store::ExecutionRow],
    key: &str,
    sent: &Value,
    recorded_unix: i64,
) -> bool {
    let within = EQUAL_ORDER_REACH_S.unsigned_abs();
    rows.iter()
        .filter(|r| r.idempotency_key != key && r.ts_unix.abs_diff(recorded_unix) <= within)
        .any(|r| {
            // A record that can't be read could be one.
            let Ok(v) = serde_json::from_str::<Value>(&r.result_json) else {
                return true;
            };
            [&v["core_order"]["order"], &v["core_order_sent"]["order"]]
                .into_iter()
                .any(|o| {
                    o.is_object()
                        && ["cloid", "is_buy", "sz_wire", "limit_px_wire"]
                            .iter()
                            .all(|k| o[*k] == sent["order"][*k])
                })
        })
}

/// Is the order Hyperliquid names the one this send placed? Same side, size and limit price (and
/// market, for a spot pair), placed near the moment Orbit recorded the send ([`PLACED_AFTER_MS`]). A field that can't be read is no match.
fn is_this_send(sent: &Value, order: &Value, recorded_unix: i64) -> bool {
    let same = |wire: &str, shown: &str| {
        let sent = sent[wire].as_str().and_then(|w| w.parse::<U256>().ok());
        sent.is_some() && sent == order[shown].as_str().and_then(|w| decimal_wire(w).ok())
    };
    let side = sent["is_buy"].as_bool().map(|b| if b { "B" } else { "A" });
    let pair = sent["asset"]
        .as_u64()
        .and_then(|a| u32::try_from(a).ok())
        .and_then(crate::hl_monitor::spot_coin);
    let near = order["timestamp"].as_i64().is_some_and(|placed_ms| {
        let recorded_ms = recorded_unix.saturating_mul(1000);
        let apart = placed_ms.abs_diff(recorded_ms);
        if placed_ms < recorded_ms {
            apart <= crate::hl_monitor::RECORDED_AFTER_MS
        } else {
            apart <= PLACED_AFTER_MS
        }
    });
    same("sz_wire", "origSz")
        && same("limit_px_wire", "limitPx")
        && side.is_some()
        && order["side"].as_str() == side
        && pair.is_none_or(|p| order["coin"].as_str() == Some(p.as_str()))
        && near
}
pub const ENQUEUED_STATUS_LINE: &str =
    "Order sent to HyperCore. Fills are reported by Core; check the position, not the transaction.";
pub const ENQUEUED_ACTIVITY_DETAIL: &str = "Enqueued on HyperCore · fills reported by Core";

impl Risk {
    pub fn combined_notional(&self, evm: Option<U256>, unpriceable_outflow: bool) -> Option<U256> {
        if unpriceable_outflow {
            return None;
        }
        // Core order risk is additional to separate EVM flow/accounting risk.
        // Never take their maximum or net one against the other.
        match (evm, self.notional) {
            (Some(a), Some(b)) => a.checked_add(b),
            (a, b) => a.or(b),
        }
    }
}
/// The refusal when an open order holds the order's client id.
pub const CLOID_HELD: &str = "An open Hyperliquid order of this Safe already uses this order's slot, so Hyperliquid would drop this one. Nothing was sent. Prepare the order again with prepare_perp_order (it picks a free slot), or cancel the open order first.";

/// Does an open order in this `frontendOpenOrders` answer hold `cloid`? Zero is "no client id" and
/// is never held. A row whose client id can't be read counts as holding it for an order that can
/// open exposure (fail closed, as the counts below do), and never blocks a reduce-only order.
fn cloid_held(orders: &Value, cloid: u128, reduce_only: bool) -> bool {
    if cloid == 0 {
        return false;
    }
    let Some(rows) = orders.as_array() else {
        return !reduce_only;
    };
    rows.iter().any(|row| match &row["cloid"] {
        Value::Null => false,
        Value::String(hex) => hex
            .strip_prefix("0x")
            .and_then(|d| u128::from_str_radix(d, 16).ok())
            .map_or(!reduce_only, |held| held == cloid),
        _ => !reduce_only,
    })
}

fn bad(message: &str) -> Error {
    Error::InvalidParams(format!("Core order risk is unverified: {message}"))
}

/// The one HyperCore action this call would place, or a typed refusal whose
/// sentence is written for the person and whose measurement stays technical.
pub(crate) fn intent_of(
    evidence: Option<&crate::writes::corewriter::CoreWriterEvidence>,
    safe: Address,
) -> Result<Bytes> {
    const NOT_CAPTURED: &str = "The order was simulated on HyperEVM and the transaction succeeds, but Orbit could not observe the HyperCore order it would place, so it cannot check the order against your mandate. Nothing was sent. The order stays unplaced until the simulation backend can capture Core intent.";
    const NO_ACTION: &str = "The order was simulated on HyperEVM and the transaction succeeds, but it reaches no HyperCore action, so there is no order to check against your mandate. Nothing was sent.";
    const AMBIGUOUS: &str = "The simulation produced more than one HyperCore action, so Orbit cannot attribute the order. Nothing was sent. Simulate one order at a time.";
    const FOREIGN: &str = "The HyperCore action the simulation observed was not sent by this Safe or could not be read completely, so Orbit cannot attribute the order. Nothing was sent.";
    const OWNER_BATCH: &str = "You can place this order yourself through an owner-reviewed Safe batch. That bypasses Orbit's risk check for execution only; the mandate still governs every later Orbit action. Ask for the batch to review it.";
    let unverified =
        |reason_code: &str, message: &str, workaround: Option<&str>, technical: &str| {
            Error::CoreOrderUnverified {
                reason_code: reason_code.into(),
                message: message.into(),
                workaround: workaround.map(str::to_string),
                technical: technical.into(),
            }
        };
    let Some(evidence) = evidence else {
        return Err(unverified(
            "core_intent_not_captured",
            NOT_CAPTURED,
            Some(OWNER_BATCH),
            "the fork backend returned no CoreWriter evidence for a successful HyperEVM call",
        ));
    };
    if !evidence.complete || evidence.account != safe {
        return Err(unverified(
            "core_intent_ambiguous",
            FOREIGN,
            None,
            "CoreWriter evidence is incomplete or attributed to another account",
        ));
    }
    match evidence.actions.as_slice() {
        [] => Err(unverified(
            "core_intent_not_captured",
            NO_ACTION,
            Some(OWNER_BATCH),
            "the successful HyperEVM call emitted no RawAction from this Safe",
        )),
        [action] => Ok(action.clone()),
        _ => Err(unverified(
            "core_intent_ambiguous",
            AMBIGUOUS,
            None,
            "more than one RawAction from this Safe in one call",
        )),
    }
}
fn ceil_div(n: U256, d: U256) -> Result<U256> {
    if d.is_zero() {
        return Err(bad("invalid scale"));
    }
    let q = n / d;
    q.checked_add(U256::from(!((n % d).is_zero()) as u8))
        .ok_or_else(|| bad("risk arithmetic overflow"))
}
fn wire_notional(price: U256, size: U256) -> Result<U256> {
    ceil_div(
        price
            .checked_mul(size)
            .ok_or_else(|| bad("risk arithmetic overflow"))?,
        U256::from(10_000_000_000u64),
    )
}
pub(crate) fn decimal_wire(text: &str) -> Result<U256> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || whole.len() > 30
        || fraction.len() > 8
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        || text.ends_with('.')
    {
        return Err(bad("malformed Core size or price"));
    }
    U256::from_str_radix(&format!("{whole}{fraction:0<8}"), 10)
        .map_err(|_| bad("Core size or price overflow"))
}
/// Is this order OFF the market's grid? Pure, so the rule can be pinned without a chain.
///
/// HyperCore quotes size in steps of `lot` and price in steps of `tick`, both derived from the
/// market's `szDecimals` against the 8-decimal wire. An order that misses either grid is not
/// rejected with an error but DROPPED: the EVM transaction still succeeds, and the only visible
/// result is a position that did not move.
pub fn off_market_grid(sz: u64, limit_px: u64, sz_decimals: u8) -> bool {
    let lot = 10u64.pow(u32::from(8 - sz_decimals));
    let tick = 10u64.pow(u32::from(2 + sz_decimals));
    !sz.is_multiple_of(lot) || !limit_px.is_multiple_of(tick)
}

fn order(bytes: &[u8]) -> Result<CoreLimitOrder> {
    if bytes.len() != 4 + 7 * 32 || bytes[..4] != [1, 0, 0, 1] {
        return Err(bad("unsupported or ambiguous Core action payload"));
    }
    let order = CoreLimitOrder::abi_decode(&bytes[4..]).map_err(|_| bad("malformed Core order"))?;
    // Perp asset ids only: the default dex below 10000, a HIP-3 dex at `100000 + dex * 10000 +
    // index`. Which HIP-3 dexes count is the signed block's to say (`dex::order_dex`).
    if order.abi_encode() != bytes[4..]
        || crate::packages::dex_of_asset(order.asset).is_none()
        || order.limitPx == 0
        || order.sz == 0
        || !(1..=3).contains(&order.tif)
    {
        return Err(bad("unsupported market, precision, size or time-in-force"));
    }
    Ok(order)
}

/// The order a payload that was already sent carries, for the record only: a perp order as
/// [`order`] reads it, or a spot order (HYPE bought or sold through the reviewed instructions).
/// It decides nothing about what may be sent; [`order`] keeps refusing spot. A spot order
/// without a client id is not recorded: a record of it could match one the owner placed by hand.
fn order_for_record(bytes: &[u8]) -> Option<CoreLimitOrder> {
    if let Ok(perp) = order(bytes) {
        return Some(perp);
    }
    if bytes.len() != 4 + 7 * 32 || bytes[..4] != [1, 0, 0, 1] {
        return None;
    }
    let spot = CoreLimitOrder::abi_decode(&bytes[4..]).ok()?;
    (spot.abi_encode() == bytes[4..]
        && spot_index(spot.asset).is_some()
        && spot.limitPx != 0
        && spot.sz != 0
        && !spot.reduceOnly
        && spot.tif == 3
        && spot.cloid != 0)
        .then_some(spot)
}

/// The spot pair index of a spot asset id (`10000 + index`), the encoding HyperCore uses for spot
/// orders. `None` for a perp asset: core perps sit below 10 000 and builder-deployed perps at
/// `100_000 + dex * 10_000 + index`, so only `10_000..100_000` is spot.
pub(crate) fn spot_index(asset: u32) -> Option<u32> {
    (10_000..100_000).contains(&asset).then(|| asset - 10_000)
}

#[cfg(test)]
mod spot_index_range_tests {
    use super::spot_index;

    #[test]
    fn only_the_spot_range_is_spot() {
        assert_eq!(spot_index(0), None);
        assert_eq!(spot_index(9_999), None);
        assert_eq!(spot_index(10_107), Some(107));
        assert_eq!(spot_index(99_999), Some(89_999));
        // A builder-deployed perp (dex 1, index 0) is never named as spot.
        assert_eq!(spot_index(110_000), None);
        assert_eq!(spot_index(100_000), None);
    }
}

/// The one spot order a `sell_spot` call may place. The position must be a composed
/// `hyperliquid-spot-sale` prototype from a perps template package whose `asset` is the order's,
/// and the order must be exactly what the reviewed leaf fixes: a sell, not reduce-only,
/// immediate-or-cancel. Anything else is refused.
pub(crate) fn spot_sale_order(
    bytes: &[u8],
    position_id: &str,
    composed: &[crate::compose::CaliberPosition],
) -> Result<CoreLimitOrder> {
    let position = composed
        .iter()
        .find(|p| p.position_id == position_id && crate::perp_markets::is_spot_sale_position(p))
        .ok_or_else(|| bad("a spot sale must come from the reviewed spot-sale instruction"))?;
    if bytes.len() != 4 + 7 * 32 || bytes[..4] != [1, 0, 0, 1] {
        return Err(bad("unsupported or ambiguous Core action payload"));
    }
    let order = CoreLimitOrder::abi_decode(&bytes[4..]).map_err(|_| bad("malformed Core order"))?;
    if order.abi_encode() != bytes[4..]
        || spot_index(order.asset).is_none()
        || position.vars.get("asset") != Some(&order.asset.to_string())
        || order.limitPx == 0
        || order.sz == 0
    {
        return Err(bad("unsupported spot market, precision or size"));
    }
    // The reviewed market pair is re-checked here, not trusted from template validation alone (a
    // manifest without the template opt-in is never validated against it).
    let var = |k: &str| position.vars.get(k).map(String::as_str).unwrap_or("");
    if !crate::perp_markets::SPOT_SALE_MARKETS.contains(&(var("asset"), var("sz_scale_factor"))) {
        return Err(bad("this spot market is not a reviewed spot sale"));
    }
    if order.isBuy || order.reduceOnly || order.tif != 3 {
        return Err(bad("a spot sale must be a sell-only IOC order"));
    }
    // HyperCore's own price rule: it drops an order that breaks it instead of rejecting it, so it
    // is refused before anything is sent.
    if !within_significant_figures(order.limitPx) {
        return Err(Error::InvalidParams(format!(
            "Hyperliquid can't take a price as precise as {} USDC {}",
            crate::pipeline::core_transfer::units_8(order.limitPx),
            SPOT_PRICE_FIGURES
        )));
    }
    Ok(order)
}

/// What a spot sale's floor price is refused with when it breaks HyperCore's significant-figure
/// rule; the caller puts "Hyperliquid can't take a price as precise as {price} USDC" first.
pub const SPOT_PRICE_FIGURES: &str = "and would cancel this sale without selling anything. Nothing was sent. Choose a lowest price with at most 5 digits, like 20.123.";

/// HyperCore's price rule: a whole price is always allowed; otherwise at
/// most 5 significant figures. `wire` is the 8-decimal wire price.
pub fn within_significant_figures(wire: u64) -> bool {
    if wire.is_multiple_of(100_000_000) {
        return true;
    }
    let mut digits = wire;
    while digits.is_multiple_of(10) {
        digits /= 10;
    }
    digits < 100_000
}

/// HyperCore's spot grid: size in steps of `10^(8 - szDecimals)` and price with at most
/// `8 - szDecimals` decimals on the 8-decimal wire (a step of `10^szDecimals`). Pure, like
/// [`off_market_grid`].
pub fn off_spot_grid(sz: u64, limit_px: u64, sz_decimals: u8) -> bool {
    let lot = 10u64.pow(u32::from(8 - sz_decimals));
    let tick = 10u64.pow(u32::from(sz_decimals));
    !sz.is_multiple_of(lot) || !limit_px.is_multiple_of(tick)
}

/// A spot sale's risk. It only turns a token the account already holds into USDC, so like a close
/// it is a decrease, carries no notional and reads no value limit; the market's grid is checked
/// from the chain at the pinned block so an order HyperCore would drop is refused before it is sent.
async fn spot_sale_risk(
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    number: u64,
    order: &CoreLimitOrder,
    action: &crate::instructions::Action,
    built: &BuiltCall,
    sim: &SimulationResult,
) -> Result<Option<Risk>> {
    let index = spot_index(order.asset).ok_or_else(|| bad("not a spot market"))?;
    let raw = read(pinned, 0x80b, index.abi_encode(), number).await?;
    let spot = SpotInfo::abi_decode(&raw).map_err(|_| bad("invalid Core spot market metadata"))?;
    let raw = read(pinned, 0x80c, spot.tokens[0].abi_encode(), number).await?;
    let base = CoreTokenInfo::abi_decode(&raw).map_err(|_| bad("invalid Core token metadata"))?;
    if base.name.is_empty() || base.szDecimals > 8 {
        return Err(bad("unsupported Core spot market identity or scale"));
    }
    if off_spot_grid(order.sz, order.limitPx, base.szDecimals) {
        let d = base.szDecimals;
        return Err(bad(&format!(
            "sale size or price does not match `{}`'s spot market precision. This market allows \
             {d} decimal place(s) of size and {} of price. HyperCore DISCARDS an off-grid order \
             rather than rejecting it, so sending this would mine successfully and never fill.",
            base.name,
            8 - d
        )));
    }
    Ok(Some(Risk {
        // As for a close: an EVM-side outflow would make it an increase.
        direction: Some(if takes_money_out(built, sim) {
            crate::policy::engine::Direction::Increase
        } else {
            crate::policy::engine::Direction::Decrease
        }),
        notional: None,
        position_id: action.instruction.position_id.to_string(),
        gross_after: None,
        leverage: None,
        open_position: None,
        close_unread: false,
        exposure: None,
    }))
}

/// Hyperliquid's own minimum spot order value, in 8-decimal units of the pair's quote token (USDC
/// here; the buy refuses any other quote): `MinTradeSpotNtl`, "Order must have minimum value of 10
/// {quote_token}" in Hyperliquid's API error responses. No live figure is served and the signed
/// manifest carries none, so the documented value is cited, like [`MIN_OPEN_NOTIONAL_6DP`] for
/// perps. Checked before sending because HyperCore drops a smaller order after the HyperEVM
/// transaction succeeds.
pub const SPOT_MIN_ORDER_VALUE_8DP: u64 = 1_000_000_000;

/// The one spot order a `buy_spot` call may place, the mirror of [`spot_sale_order`]. The position
/// must be a composed `hyperliquid-spot-buy` prototype from a perps template package whose `asset`
/// is the order's, and the order must be exactly what the reviewed leaf fixes: a buy, not
/// reduce-only, immediate-or-cancel, at a price HyperCore accepts. The agent chooses the size and
/// the highest price; both meet the spot grid in [`spot_buy_bounds`]. Anything else is refused.
pub(crate) fn spot_buy_order(
    bytes: &[u8],
    position_id: &str,
    composed: &[crate::compose::CaliberPosition],
) -> Result<CoreLimitOrder> {
    let position = composed
        .iter()
        .find(|p| p.position_id == position_id && crate::perp_markets::is_spot_buy_position(p))
        .ok_or_else(|| bad("a spot buy must come from the reviewed spot-buy instruction"))?;
    if bytes.len() != 4 + 7 * 32 || bytes[..4] != [1, 0, 0, 1] {
        return Err(bad("unsupported or ambiguous Core action payload"));
    }
    let order = CoreLimitOrder::abi_decode(&bytes[4..]).map_err(|_| bad("malformed Core order"))?;
    if order.abi_encode() != bytes[4..]
        || spot_index(order.asset).is_none()
        || position.vars.get("asset") != Some(&order.asset.to_string())
        || order.limitPx == 0
        || order.sz == 0
    {
        return Err(bad("unsupported spot market, precision or size"));
    }
    // As for the sale: the reviewed pair is re-checked here, not trusted from template validation
    // alone.
    let var = |k: &str| position.vars.get(k).map(String::as_str).unwrap_or("");
    if !crate::perp_markets::SPOT_BUY_MARKETS.contains(&(var("asset"), var("sz_scale_factor"))) {
        return Err(bad("this spot market is not a reviewed spot buy"));
    }
    if !order.isBuy || order.reduceOnly || order.tif != 3 {
        return Err(bad("a spot buy must be a buy-only IOC order"));
    }
    if !within_significant_figures(order.limitPx) {
        return Err(Error::InvalidParams(format!(
            "Hyperliquid can't take a price as precise as {} USDC and would cancel this purchase without buying anything. Nothing was sent. Choose a highest price with at most 5 digits, like 20.123.",
            crate::pipeline::core_transfer::units_8(order.limitPx),
        )));
    }
    Ok(order)
}

/// A spot buy's bounds against the market at the pinned block. Pure. `mid_wire` is Hyperliquid's own
/// spot price for the pair on the 8-decimal wire; `slippage_bps` is the curator's signed
/// `market_slippage_bps` (the same allowance a stop-loss sells at market within). Refuses an order
/// HyperCore would drop (off the spot grid), a highest price above `mid × (1 + bps/10000)`, no
/// signed allowance, and an order worth less than Hyperliquid's minimum order value. Returns the
/// order's worst-case notional (size × highest price) in 6-decimal USDC, rounded up.
pub(crate) fn spot_buy_bounds(
    order: &CoreLimitOrder,
    sz_decimals: u8,
    mid_wire: u64,
    slippage_bps: Option<u32>,
) -> Result<U256> {
    if off_spot_grid(order.sz, order.limitPx, sz_decimals) {
        return Err(bad(&format!(
            "the purchase price does not match HYPE's spot market precision. This market allows \
             {} decimal place(s) of price. HyperCore DISCARDS an off-grid order rather than \
             rejecting it, so sending this would mine successfully and never fill.",
            8 - sz_decimals
        )));
    }
    if mid_wire == 0 {
        return Err(bad("Hyperliquid's spot price for HYPE is unreadable"));
    }
    let Some(bps) = slippage_bps.filter(|b| (1..10_000).contains(b)) else {
        return Err(bad(
            "the Hyperliquid package declares no price allowance for a market purchase, so \
             Orbit can't bound this buy. Nothing was sent.",
        ));
    };
    let limit = U256::from(order.limitPx) * U256::from(10_000u64);
    let bound = U256::from(mid_wire) * U256::from(10_000 + u64::from(bps));
    if limit > bound {
        return Err(Error::InvalidParams(format!(
            "The highest price {} USDC is above the package's price allowance for this purchase (Hyperliquid's HYPE price is {} USDC). Nothing was sent. The highest price allowed right now is {} USDC.",
            crate::pipeline::core_transfer::units_8(order.limitPx),
            crate::pipeline::core_transfer::units_8(mid_wire),
            crate::pipeline::core_transfer::units_8(highest_on_grid(
                u64::try_from(bound / U256::from(10_000u64)).unwrap_or(0),
                sz_decimals
            )),
        )));
    }
    // Hyperliquid checks size × price against its minimum order value; the
    // value here rounds DOWN so an order just under the minimum is refused.
    let value_8dp = U256::from(order.limitPx) * U256::from(order.sz) / U256::from(100_000_000u64);
    if value_8dp < U256::from(SPOT_MIN_ORDER_VALUE_8DP) {
        // The hint: the smallest size on the market's lot that reaches the
        // minimum at this highest price (Hyperliquid's figure, not Orbit's).
        let lot = U256::from(10u64.pow(u32::from(8 - sz_decimals)));
        let need = ceil_div(
            U256::from(SPOT_MIN_ORDER_VALUE_8DP) * U256::from(100_000_000u64),
            U256::from(order.limitPx),
        )?;
        let need = ceil_div(need, lot)? * lot;
        return Err(Error::InvalidParams(format!(
            "This purchase is worth about {} USDC, below Hyperliquid's minimum order value of {} USDC, so Hyperliquid would reject it. Nothing was sent. At this highest price, buy at least {} HYPE.",
            crate::pipeline::core_transfer::units_8(u64::try_from(value_8dp).unwrap_or(u64::MAX)),
            crate::pipeline::core_transfer::units_8(SPOT_MIN_ORDER_VALUE_8DP),
            crate::pipeline::core_transfer::units_8(u64::try_from(need).unwrap_or(u64::MAX)),
        )));
    }
    wire_notional(U256::from(order.limitPx), U256::from(order.sz))
}

/// The highest price at or below `wire` that Hyperliquid's spot market takes: on its decimal grid
/// ([`off_spot_grid`]) and with at most 5 significant figures, or whole
/// ([`within_significant_figures`]).
fn highest_on_grid(wire: u64, sz_decimals: u8) -> u64 {
    let tick = 10u64.pow(u32::from(sz_decimals));
    let figures = wire
        .checked_ilog10()
        .map_or(1, |digits| 10u64.pow(digits.saturating_sub(4)));
    // Above 5 whole digits a whole price is the finer step.
    let step = tick.max(figures.min(100_000_000));
    wire - wire % step
}

/// [`spot_buy_bounds`] with the lower and the higher of the two connections' prices: the order must
/// pass with both. One that passes with only one of them is refused as a price that moved.
pub(crate) fn spot_buy_bounds_at_both(
    order: &CoreLimitOrder,
    sz_decimals: u8,
    mids: (u64, u64),
    slippage_bps: Option<u32>,
) -> Result<U256> {
    let bounds = |mid| spot_buy_bounds(order, sz_decimals, mid, slippage_bps);
    match (bounds(mids.0), bounds(mids.1)) {
        (Err(_), Ok(_)) => Err(Error::InvalidParams(PRICE_MOVED.into())),
        // The lower price's refusal names a highest price that fits both.
        (Err(low), Err(_)) => Err(low),
        (low, high) => high.and(low),
    }
}

/// Said when an order passes with one connection's price but not with the other's.
const PRICE_MOVED: &str = "Hyperliquid's price moved while Orbit checked this order, and the order \
     fits only one of the two prices. Nothing was sent. Try again.";

/// The curator's signed `market_slippage_bps` from the installed perps template packages (the
/// source a stop-loss's worst price uses). An unreadable store or a conflict is `None`, which
/// refuses.
fn signed_buy_allowance(ctx: &PipelineCtx, machine: &str) -> Option<u32> {
    let installed = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(machine)
        .ok()?;
    crate::packages::declared_protective_orders(
        installed
            .iter()
            .map(|p| &p.manifest)
            .filter(|m| crate::perp_markets::is_template_package(&m.package_id)),
        999,
    )
    .ok()
    .flatten()
    .and_then(|p| p.market_slippage_bps)
}

/// A spot buy's risk. It adds a HYPE position, so it is an increase: its worst-case notional is
/// converted with the installed packages' signed quote reference and meets every value limit an
/// increase meets. The market's grid, Hyperliquid's own spot price and the token metadata are read
/// from the chain at the pinned block; any failed read refuses. Spot USDC is checked by the Core
/// preflight (`core_transfer::gather`), which also keeps the before-balance execute confirms the
/// purchase against.
#[allow(clippy::too_many_arguments)]
async fn spot_buy_risk(
    ctx: &PipelineCtx,
    machine: &str,
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    number: u64,
    order: &CoreLimitOrder,
    action: &crate::instructions::Action,
    currency: Address,
    provider: &crate::chain::RootProvider,
    at: SpotBuyBlock<'_>,
) -> Result<Option<Risk>> {
    let index = spot_index(order.asset).ok_or_else(|| bad("not a spot market"))?;
    let raw = read(pinned, 0x80b, index.abi_encode(), number).await?;
    let spot = SpotInfo::abi_decode(&raw).map_err(|_| bad("invalid Core spot market metadata"))?;
    if spot.tokens[1] != 0 {
        return Err(bad("the spot buy's market is not quoted in USDC"));
    }
    let raw = read(pinned, 0x80c, spot.tokens[0].abi_encode(), number).await?;
    let base = CoreTokenInfo::abi_decode(&raw).map_err(|_| bad("invalid Core token metadata"))?;
    if base.name.is_empty() || base.szDecimals > 8 {
        return Err(bad("unsupported Core spot market identity or scale"));
    }
    // Hyperliquid's spot price precompile answers in 10^(8 - szDecimals)
    // units of USDC per token; the order wire carries 8 decimals.
    let (low, high) = read_price(
        pinned,
        crate::reads::pinned_call::SPOT_PRICE,
        index.abi_encode(),
        number,
    )
    .await?;
    let wire = |px: u64| {
        px.checked_mul(10u64.pow(u32::from(base.szDecimals)))
            .ok_or_else(|| bad("Core spot price overflow"))
    };
    let mids = (wire(low)?, wire(high)?);
    let quote = spot_buy_bounds_at_both(
        order,
        base.szDecimals,
        mids,
        signed_buy_allowance(ctx, machine),
    )?;
    let conversion = match quote_source(declared_quote(ctx, machine), currency) {
        Ok(source) => {
            conversion_price(source, pinned, ctx.cfg(machine)?.module, currency, number).await
        }
        Err(gap) => Err(gap),
    };
    let price = match conversion {
        Ok(price) => price,
        Err(gap) => {
            tracing::info!(cause = gap.gap.code(), detail = %gap.detail, "spot buy: no conversion price");
            let symbol = if gap.gap == Gap::QuoteUndeclared && currency != Address::ZERO {
                IErc20Symbol::new(currency, provider)
                    .symbol()
                    .block(number.into())
                    .call()
                    .await
                    .ok()
            } else {
                None
            };
            return Err(quote_refusal(&gap, &currency_label(currency, symbol)));
        }
    };
    // The Safe's Core spot is counted for this order only, from the same spot read the preflight
    // uses; any failed read leaves the total unknown (`Gap::Unreadable`), and a cap that divides by
    // it refuses.
    let exposure = async {
        let unread = |d: String| ExposureGap::new(Gap::Unreadable, d);
        let read = crate::reads::hypercore::safe_core_spot_and_escrow(at.safe).await;
        let spot = read.as_ref().map(|(spot, _)| spot.clone());
        let escrow = read.and_then(|(_, escrow)| escrow);
        let margin = crate::reads::hypercore_margin::read_at(pinned, at.safe, 0, number)
            .await
            .map_err(|e| unread(format!("perp margin unreadable: {e}")))?;
        let (value, position, account) = spot_buy_exposure(
            spot.as_ref(),
            escrow.as_deref(),
            at.timestamp,
            order,
            mids,
            margin.amounts.margin_used,
        )?;
        // The declared HIP-3 dexes add their posted margin and resting orders to the account (never
        // their value: as for the default dex, leaving perp value out can only tighten a cap). Any
        // other dex holding anything refuses.
        let declared = dex::declared_dexes(
            dex::declared_block(ctx, machine)
                .map_err(|why| unread(why.into()))?
                .as_ref(),
        );
        let (names, dex_count) = if declared.len() > 1 {
            dex::dex_names(at.endpoint, at.timestamp, &declared).await?
        } else {
            (
                vec![(0, String::new())],
                perp_dex_count(at.endpoint, at.timestamp).await?,
            )
        };
        holds_perps(
            pinned,
            at.safe,
            dex::undeclared(dex_count, &declared),
            number,
            Gap::OtherDex,
        )
        .await?;
        let others = dex::other_dexes(
            pinned,
            at.safe,
            at.endpoint,
            number,
            at.timestamp,
            &names,
            0,
        )
        .await
        .map_err(unread)?;
        let (_, other_margin) = dex::others_exposure(&others)?;
        let account = account
            .checked_add(other_margin)
            .ok_or_else(|| unread("margin overflow".into()))?;
        let convert = |raw: U256| core_usd_to(raw, price).map_err(|e| unread(e.to_string()));
        Ok::<_, ExposureGap>(CoreExposure {
            // As for a perp order: the denominator rounds DOWN, the
            // position rounds UP.
            account_value: value
                .checked_mul(price)
                .map(|v| v / U256::from(1_000_000))
                .ok_or_else(|| unread("conversion overflow".into()))?,
            position_margin_after: convert(position)?,
            account_margin_after: convert(account)?,
            protocol: action.protocol.clone(),
            block: number,
            block_hash: at.hash,
            dex_count,
            declared_dexes: names,
            conversion_price: price,
            block_timestamp: at.timestamp,
            info: at.endpoint.to_string(),
            spot: true,
        })
    }
    .await;
    Ok(Some(Risk {
        direction: Some(crate::policy::engine::Direction::Increase),
        notional: Some(core_usd_to(quote, price)?),
        position_id: action.instruction.position_id.to_string(),
        gross_after: None,
        leverage: None,
        open_position: None,
        close_unread: false,
        exposure: Some(exposure),
    }))
}

/// The pinned block a spot buy's account count hangs off.
pub(crate) struct SpotBuyBlock<'a> {
    pub safe: Address,
    pub timestamp: u64,
    pub hash: Option<alloy::primitives::B256>,
    pub endpoint: &'a str,
}

/// What a spot buy adds to the Safe's value and position, in 6-decimal USD, from
/// `safe_core_spot`'s answer `(usdc, hype, observed_at_ms)`. Pure.
/// `mids` is the lower and the higher of the two connections' spot prices: the value takes the
/// lower, the position the higher.
/// - value: spot USDC plus spot HYPE at Hyperliquid's spot price (rounded
///   down). The perp account is NOT added: in unified mode its value can
///   already hold the spot collateral, and counting it twice would loosen
///   every cap; leaving it out can only tighten them.
/// - position: the HYPE held after the order, (held + size) at the higher of
///   the spot price and the order's highest price (rounded up).
/// - account: the position plus the perp margin in use (`margin_used`), so
///   the venue's share is never understated.
///
/// An unreadable balance, or one read more than 60 s from the pinned block,
/// is `Gap::Unreadable`, never zero.
pub(crate) fn spot_buy_exposure(
    spot: Option<&(String, String, u64)>,
    // A3: HYPE on its way from HyperEVM to Core (`evmEscrows`) from the same answer; `None` when
    // the answer carries an escrow Orbit cannot read.
    escrow_hype: Option<&str>,
    block_timestamp: u64,
    order: &CoreLimitOrder,
    mids: (u64, u64),
    margin_used: u64,
) -> std::result::Result<(U256, U256, U256), ExposureGap> {
    let unread = |d: &str| ExposureGap::new(Gap::Unreadable, d);
    let (usdc, hype, at_ms) = spot.ok_or_else(|| unread("Core spot balance unreadable"))?;
    let (Some(usdc), Some(hype)) = (
        crate::perp_markets::decimal_8(usdc),
        crate::perp_markets::decimal_8(hype),
    ) else {
        return Err(unread("Core spot balance unparsable"));
    };
    if (at_ms / 1000).abs_diff(block_timestamp) > 60 {
        return Err(unread(
            "Core spot read is not fresh against the pinned block",
        ));
    }
    let scale = U256::from(10_000_000_000u64);
    let value =
        U256::from(usdc) / U256::from(100u64) + U256::from(hype) * U256::from(mids.0) / scale;
    let escrow = escrow_hype
        .and_then(crate::perp_markets::decimal_8)
        .ok_or_else(|| unread("HYPE on its way to Core unreadable"))?;
    // A3: HYPE in transit is held for the cap (numerator), and left out of the total (`value`):
    // it may still show on the EVM side too, and an undercount there only tightens.
    let held_after = U256::from(hype) + U256::from(escrow) + U256::from(order.sz);
    let px = U256::from(mids.1.max(order.limitPx));
    let position = ceil_div(held_after * px, scale).map_err(|e| unread(&e.to_string()))?;
    Ok((value, position, position + U256::from(margin_used)))
}

/// [`read`] for a price: the lower and the higher of the two connections' answers.
async fn read_price(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    price: Address,
    data: Vec<u8>,
    block: u64,
) -> Result<(u64, u64)> {
    crate::reads::pinned_call::pinned_price(ep, price, Bytes::from(data), block)
        .await
        .map_err(|e| {
            crate::pipeline::reference_unavailable::core_read_refusal(&e)
                .unwrap_or_else(|| bad(&format!("Core price read failed: {e}")))
        })
}

/// Market details (0x80a to 0x80c): a close needs them too, so their refusal never says that
/// it doesn't hold one back.
async fn read(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    address: u16,
    data: Vec<u8>,
    block: u64,
) -> Result<Bytes> {
    let mut raw = [0u8; 20];
    raw[18..].copy_from_slice(&address.to_be_bytes());
    // A read every endpoint failed node-side, twice, is a read miss (retryable), never "Core order
    // risk is unverified".
    crate::reads::pinned_call::pinned_call(ep, Address::from(raw), Bytes::from(data), block)
        .await
        .map_err(|e| {
            if e.differs {
                return order_refusal(
                    crate::pipeline::core_transfer::CORE_MARKET_DIFFERS,
                    "Your two network connections report different market data right now, so \
                     Orbit didn't place this order. Nothing was sent. Check again with \
                     recheck_network_pause in a moment.",
                    &e,
                );
            }
            crate::pipeline::reference_unavailable::core_read_refusal(&e)
                .unwrap_or_else(|| bad(&format!("Core precompile read failed: {e}")))
        })
}

/// The position a new order starts from. Refused in plain words when the two connections differ or
/// the read failed. A close doesn't read it this way, so neither refusal holds one back.
async fn read_position(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    data: Vec<u8>,
    block: u64,
) -> Result<Bytes> {
    let position = crate::reads::pinned_call::POSITION;
    crate::reads::pinned_call::pinned_call(ep, position, Bytes::from(data), block)
        .await
        .map_err(|e| {
            crate::pipeline::reference_unavailable::core_read_refusal(&e)
                .unwrap_or_else(|| position_refusal(&e))
        })
}

/// Only a difference pauses the network, so only that sentence names `recheck_network_pause`.
fn position_refusal(e: &crate::reads::pinned_call::PinnedReadError) -> Error {
    use crate::pipeline::core_transfer::{CORE_POSITION_DIFFERS, CORE_POSITION_UNREAD};
    let (reason_code, message) = if e.differs {
        (
            CORE_POSITION_DIFFERS,
            "Your two network connections report different positions right now, so Orbit didn't \
             place this order. Nothing was sent. Check again with recheck_network_pause in a \
             moment. This doesn't stop you from closing positions.",
        )
    } else {
        (
            CORE_POSITION_UNREAD,
            "Orbit couldn't read your position just now, so it didn't place this order. Nothing \
             was sent. Try again in a moment. This doesn't stop you from closing positions.",
        )
    };
    order_refusal(reason_code, message, e)
}

fn order_refusal(
    reason_code: &str,
    message: &str,
    e: &crate::reads::pinned_call::PinnedReadError,
) -> Error {
    Error::CoreTransferRefused {
        reason_code: reason_code.into(),
        message: message.into(),
        technical: crate::redact::no_urls(&e.to_string()),
        next: None,
    }
}

/// One Info query for the account, with the wall-clock second it was made,
/// so an unpinned REST read can be checked against the pinned block.
async fn info_query(account: Address, endpoint: &str, kind: &str) -> Result<(Value, u64)> {
    info_query_in(account, endpoint, kind, "").await
}

/// [`info_query`] on one named perp dex (`""` is the default dex).
async fn info_query_in(
    account: Address,
    endpoint: &str,
    kind: &str,
    dex: &str,
) -> Result<(Value, u64)> {
    info_body(endpoint, json!({"type":kind,"user":account,"dex":dex})).await
}

/// Whether a Core Info read at `endpoint` must use https. A release build always does. A test
/// build (unit tests, or acceptance-fixtures, the `test_build` flag) may use plain http only for a
/// loopback stand-in; anything else stays https-only.
pub(crate) fn info_https_only(endpoint: &str, test_build: bool) -> bool {
    !(test_build
        && endpoint.trim().starts_with("http://")
        && crate::onboard::rpc_choice::is_loopback_rpc(endpoint.trim()))
}

async fn info_body(endpoint: &str, body: Value) -> Result<(Value, u64)> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .https_only(info_https_only(
            endpoint,
            cfg!(any(test, feature = "acceptance-fixtures")),
        ))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| bad("Core read client unavailable"))?;
    let at = u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0);
    let mut response = client
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|_| bad("Core read unavailable"))?;
    // Name WHICH failure this was: a non-2xx and an oversized body need opposite responses. A 429
    // means back off and retry; an oversized body means this account's Core state does not fit the
    // read and retrying will not help. The order has not been sent at this point.
    let status = response.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(bad(
            "HyperCore rate-limited the risk read (HTTP 429). Nothing was sent, and this is not a \
             verdict on your order or its price — wait a few seconds and try again",
        ));
    }
    if !status.is_success() {
        return Err(bad(&format!(
            "the HyperCore risk read answered HTTP {}. Nothing was sent, and this is not a verdict \
             on your order or its price",
            status.as_u16()
        )));
    }
    if response.content_length().is_some_and(|n| n > 512 * 1024) {
        return Err(bad(
            "the HyperCore risk read is larger than the 512 KiB Orbit will hold. Nothing was \
             sent; retrying will not change it",
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| bad("Core read interrupted"))?
    {
        if bytes.len() + chunk.len() > 512 * 1024 {
            return Err(bad(
                "the HyperCore risk read is larger than the 512 KiB Orbit will hold. Nothing was \
                 sent; retrying will not change it",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = serde_json::from_slice(&bytes).map_err(|_| bad("malformed Core read"))?;
    Ok((body, at))
}
/// `user_fills` against Orbit's own info endpoint.
pub async fn user_fills_default(account: Address) -> Option<Value> {
    user_fills(account, &info_endpoint()).await
}

/// Resolve the recorded cloid to the venue's order id and lifecycle status.
pub async fn order_status_default(account: Address, cloid: &str) -> Option<Value> {
    info_body(
        &info_endpoint(),
        json!({"type":"orderStatus","user":account,"oid":cloid}),
    )
    .await
    .ok()
    .map(|(body, _)| body)
}

/// Recent fills for this account, joined to orderStatus by oid.
pub async fn user_fills(account: Address, endpoint: &str) -> Option<Value> {
    info_query(account, endpoint, "userFills")
        .await
        .ok()
        .map(|(body, _)| body)
}

async fn open_orders(account: Address, endpoint: &str) -> Result<(Value, u64)> {
    open_orders_in(account, endpoint, "").await
}

/// [`open_orders`] on one named perp dex.
async fn open_orders_in(account: Address, endpoint: &str, dex: &str) -> Result<(Value, u64)> {
    // `frontendOpenOrders`, not `openOrders`: the same rows plus the trigger fields `resting_price`
    // needs.
    let (body, at) = info_query_in(account, endpoint, "frontendOpenOrders", dex).await?;
    if body.get("error").is_some() {
        return Err(bad("Core open orders unavailable"));
    }
    Ok((body, at))
}
/// Isolation is an account property, read from clearinghouseState and recorded on the facts. It
/// does not refuse by itself: the margin summary the limits measure already counts isolated
/// positions (#158). A read that cannot be trusted still refuses as unverifiable.
///
/// The second the read was ISSUED comes back with it and is carried onto the facts. It is NOT a
/// freshness bound: it is stamped before the request is sent, so it measures when Orbit asked, not
/// how old the answer is.
///
/// What the list carries is counted here; whether the list may carry a NEGATIVE is decided against
/// the pinned block by `list_may_carry_a_negative`.
struct IsolationView {
    /// Any listed position on isolated margin.
    isolated: bool,
    /// The second Orbit ASKED. Never a freshness bound; see above.
    requested_at: u64,
    /// How many positions the exchange listed.
    listed: usize,
    /// Whether the list contains the market this order touches.
    lists_market: bool,
}
/// One named perp dex's isolation view (`""` is the default dex).
async fn isolated_in(
    account: Address,
    endpoint: &str,
    coin: &str,
    dex: &str,
) -> Result<IsolationView> {
    let (body, at) = info_query_in(account, endpoint, "clearinghouseState", dex).await?;
    let rows = body["assetPositions"]
        .as_array()
        .ok_or_else(|| bad("Core positions unavailable for the isolation check"))?;
    Ok(IsolationView {
        isolated: rows.iter().any(position_is_isolated),
        requested_at: at,
        listed: rows.len(),
        lists_market: rows
            .iter()
            .any(|row| row["position"]["coin"].as_str() == Some(coin)),
    })
}

/// "No other market is on isolated margin" is a NEGATIVE concluded from a list, and a list
/// establishes a negative only if it is complete. The pinned block is the corroborating witness,
/// and two of its contradictions are exact, so no threshold is invented: the exchange listing
/// nothing at all while the chain says the account holds position notional, and the exchange
/// omitting the very market this order touches while the chain says there is a position in it.
/// Either one proves the list incomplete. Sizes are deliberately NOT compared, only the presence
/// of a position, which drift between an unpinned REST view and a pinned block cannot manufacture
/// or erase.
///
/// This is asked only when the list came back saying nothing is isolated; a list that already
/// found isolation has given the conservative answer.
pub(crate) fn list_may_carry_a_negative(
    listed: usize,
    lists_market: bool,
    pinned_gross_notional: u64,
    pinned_holds_market: bool,
) -> std::result::Result<(), &'static str> {
    if listed == 0 && pinned_gross_notional > 0 {
        return Err(
            "the exchange listed no open positions while the pinned block shows the account \
             holding position notional, so the list is incomplete and cannot show that no market \
             is on isolated margin",
        );
    }
    if pinned_holds_market && !lists_market {
        return Err(
            "the exchange's position list omits the market this order touches, which the pinned \
             block shows the account holding, so the list is incomplete and cannot show that no \
             market is on isolated margin",
        );
    }
    Ok(())
}
/// One definition with the account-settings rows: the cap's isolation check and the "agent orders
/// paused" caption read the same predicate over the same `clearinghouseState` rows.
pub(crate) fn position_is_isolated(row: &Value) -> bool {
    crate::reads::hypercore_account::leverage_is_isolated(
        row["position"]["leverage"]["type"].as_str(),
    )
}
fn gross_after(
    order: &CoreLimitOrder,
    metadata: &PerpAssetInfo,
    position: &Position,
    resting: &Value,
    mark_wire: U256,
) -> Result<U256> {
    let scale = U256::from(10)
        .checked_pow(U256::from(
            8u8.checked_sub(metadata.szDecimals)
                .ok_or_else(|| bad("unsupported Core size precision"))?,
        ))
        .ok_or_else(|| bad("Core scale overflow"))?;
    let size = U256::from(position.szi.unsigned_abs())
        .checked_mul(scale)
        .ok_or_else(|| bad("position scale overflow"))?;
    let mut total = wire_notional(mark_wire, size)?;
    let rows = resting
        .as_array()
        .filter(|v| v.len() < 1000)
        .ok_or_else(|| bad("Core open-order inventory incomplete"))?;
    for row in rows {
        let coin = row["coin"]
            .as_str()
            .ok_or_else(|| bad("Core open order has no market identity"))?;
        if coin != metadata.coin {
            continue;
        }
        // Reduce-only orders cannot increase exposure and are excluded; every other resting order
        // counts, opposing ones included. No assumed fill, cancellation or netting. One parse of
        // this row (`counted_order`); the coin check above already guarantees this is the current
        // market's own perp coin, so no `is_perp_order` pre-check is needed here.
        let counted = counted_order(row)?;
        if counted.reduce_only {
            continue;
        }
        let price = counted.price.max(mark_wire);
        total = total
            .checked_add(wire_notional(price, counted.size)?)
            .ok_or_else(|| bad("open-order exposure overflow"))?;
    }
    total
        .checked_add(wire_notional(
            mark_wire.max(U256::from(order.limitPx)),
            U256::from(order.sz),
        )?)
        .ok_or_else(|| bad("post-order exposure overflow"))
}

/// The shared parse returns a structured code, not a sentence; this maps it to the words this
/// policy reader refuses with. Only the codes `parse_resting_order`/`classify_market` can return
/// reach this function (the display-only codes in `reads::hypercore_account::render_order` are
/// never produced by the shared parse); the catch-all passes any other code through.
fn describe(code: &'static str) -> &'static str {
    match code {
        "order_market_unreadable" => "Core open order market cannot be classified",
        "order_size_unreadable" => "Core open order size missing",
        "order_price_unreadable" => "Core open order price missing",
        "order_reduce_only_unreadable" => "Core open order has a malformed reduce-only flag",
        "order_trigger_flag_unreadable" => "Core open order has no readable trigger flag",
        "order_trigger_price_unreadable" => "Core trigger order price missing",
        "order_whole_position_not_reduce_only" => {
            "a whole-position stop or take-profit is not marked reduce-only"
        }
        "order_children_unreadable" => "Core open order has no readable grouped orders",
        "order_child_not_reduce_only" => {
            "an order grouped with a resting order is not marked reduce-only"
        }
        other => other,
    }
}

/// Is this resting order left out of the numerators? Only when it cannot open anything: the
/// exchange marks it reduce-only AND every order grouped under it (`children`, a TP/SL attached to
/// it) is marked reduce-only too. A child that is not could open or flip a position once the
/// parent fills, so the increase is refused rather than counted. A missing or unreadable
/// `children` field refuses as well.
///
/// One call into the SAME shared parse the open-orders display surface uses
/// (`reads::hypercore_account::parse_resting_order`), so the two never disagree about what a
/// resting order is; by the time it returns `Ok`, every child is known reduce-only. The counting
/// loops use `counted_order`; this exists for the parity test, which exercises it by name.
#[cfg(test)]
fn excluded(row: &Value) -> Result<bool> {
    let order =
        crate::reads::hypercore_account::parse_resting_order(row).map_err(|c| bad(describe(c)))?;
    Ok(order.reduce_only)
}

/// Is this resting order on a PERP market? Spot orders open no perp exposure and are left out of
/// the perp numerators. Delegates to the SAME classification
/// (`reads::hypercore_account::classify_market`) the open-orders display surface uses, so the two
/// never disagree about which markets open perp exposure: `@<index>` (a spot pair by index) or
/// `BASE/QUOTE` (a named pair) are spot; a plain name, or `dex:NAME` on a builder-deployed market,
/// is perp. A coin that is none of these refuses (fail closed): it is never guessed into either
/// side.
fn is_perp_order(row: &Value) -> Result<bool> {
    let coin = row["coin"]
        .as_str()
        .ok_or_else(|| bad("Core open order has no market identity"))?;
    Ok(matches!(
        crate::reads::hypercore_account::classify_market(coin).map_err(|c| bad(describe(c)))?,
        crate::reads::hypercore_account::OrderMarket::Perp { .. }
    ))
}

/// The price a resting order that is NOT reduce-only is counted at, read from
/// `frontendOpenOrders`. A plain order counts at its limit price. A trigger order (stop or
/// take-profit, placed by any signer) can open exposure once it fires, and a sell stop fires ABOVE
/// its limit, so it counts at the higher of its trigger and limit prices (`openOrders` carries no
/// trigger price and would undercount it).
///
/// Delegates to the shared parse, which fails closed on a missing or malformed trigger flag, a
/// trigger with no trigger price, and a whole-position stop (its size of zero means "the position")
/// that the exchange does not mark reduce-only. Only the trigger PRICE is needed here; the
/// direction text is display-only. Production call sites go through `counted_order`; this is kept
/// for the parity test, which exercises it by name.
#[cfg(test)]
fn resting_price(row: &Value) -> Result<U256> {
    let order =
        crate::reads::hypercore_account::parse_resting_order(row).map_err(|c| bad(describe(c)))?;
    let limit = decimal_wire(&order.limit_price)?;
    match order.trigger {
        None => Ok(limit),
        Some(trigger) => Ok(limit.max(decimal_wire(&trigger.price)?)),
    }
}

/// Parses a counted perp row exactly once and returns every fact the counting loops need
/// (exclusion flag, price AND size) from the parsed `order` rather than from raw JSON. Only called
/// once a row has passed the narrow, cheap `is_perp_order` check (classification alone, no further
/// validation), so a malformed SPOT row (or one on an unrelated builder dex) is skipped rather than
/// refusing the whole computation over a market policy never counts. `is_perp_order`, `excluded`
/// and `resting_price` remain for call sites that need only one fact and for the parity tests.
struct CountedOrder {
    reduce_only: bool,
    price: U256,
    size: U256,
}
fn counted_order(row: &Value) -> Result<CountedOrder> {
    let order =
        crate::reads::hypercore_account::parse_resting_order(row).map_err(|c| bad(describe(c)))?;
    let limit = decimal_wire(&order.limit_price)?;
    let price = match &order.trigger {
        None => limit,
        Some(trigger) => limit.max(decimal_wire(&trigger.price)?),
    };
    Ok(CountedOrder {
        reduce_only: order.reduce_only,
        price,
        size: decimal_wire(&order.size)?,
    })
}

/// Every resting order that is not reduce-only, across all markets, at full
/// notional (`resting_price` x size): an upper bound on the margin they
/// could take once filled. Fails closed on any unreadable row.
fn resting_notional(resting: &Value) -> Result<U256> {
    let rows = resting
        .as_array()
        .filter(|v| v.len() < 1000)
        .ok_or_else(|| bad("Core open-order inventory incomplete"))?;
    let mut total = U256::ZERO;
    for row in rows {
        if row["coin"].as_str().is_none() {
            return Err(bad("Core open order has no market identity"));
        }
        if !is_perp_order(row)? {
            continue;
        }
        // One parse of this row (`counted_order`); `is_perp_order` above already confirmed that
        // this row's market is worth the fuller parse.
        let counted = counted_order(row)?;
        if counted.reduce_only {
            continue;
        }
        total = total
            .checked_add(wire_notional(counted.price, counted.size)?)
            .ok_or_else(|| bad("open-order exposure overflow"))?;
    }
    Ok(total)
}

/// Numerator: Σ|position notional| across the DEX (`ntl_pos`, the margin precompile's gross
/// position notional) + resting non-reduce-only orders at their limit price + the proposed order at
/// max(limit, mark). Nothing is netted and nothing is assumed filled.
pub fn leverage_numerator(
    ntl_pos: U256,
    resting: &Value,
    order: &CoreLimitOrder,
    mark_wire: U256,
) -> Result<U256> {
    let rows = resting
        .as_array()
        .filter(|v| v.len() < 1000)
        .ok_or_else(|| bad("Core open-order inventory incomplete"))?;
    let mut total = ntl_pos;
    for row in rows {
        if row["coin"].as_str().is_none() {
            return Err(bad("Core open order has no market identity"));
        }
        if !is_perp_order(row)? {
            continue;
        }
        // One parse of this row (`counted_order`).
        let counted = counted_order(row)?;
        if counted.reduce_only {
            continue;
        }
        total = total
            .checked_add(wire_notional(counted.price, counted.size)?)
            .ok_or_else(|| bad("open-order exposure overflow"))?;
    }
    total
        .checked_add(wire_notional(
            mark_wire.max(U256::from(order.limitPx)),
            U256::from(order.sz),
        )?)
        .ok_or_else(|| bad("post-order exposure overflow"))
}

/// Hyperliquid's Info endpoint. Tests that drive the full policy verdict
/// point it at a local double through `TEST_INFO`; production is always the
/// constant (the override does not exist outside test builds).
fn info_endpoint() -> String {
    #[cfg(test)]
    if let Some(local) = TEST_INFO.lock().unwrap().clone() {
        return local;
    }
    // A test build (acceptance-fixtures) reads only the loopback stand-in, never Hyperliquid.
    #[cfg(feature = "acceptance-fixtures")]
    return crate::reads::hypercore::info_url();
    #[cfg(not(feature = "acceptance-fixtures"))]
    INFO.to_string()
}
/// The Info address the pipeline's own reads use, for pins.
#[cfg(all(test, feature = "acceptance-fixtures"))]
pub(crate) fn info_endpoint_for_tests() -> String {
    info_endpoint()
}

#[cfg(test)]
pub(crate) static TEST_INFO: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// `TEST_INFO` is process-global: the tests that point it at their own double take turns.
#[cfg(test)]
pub(crate) static INFO_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Whether `sim` is a successful HyperEVM fork run of exactly the call `built`.
fn exact_fork_call(cfg: &MachineConfig, built: &BuiltCall, sim: &SimulationResult) -> bool {
    crate::chain::chain_id_for(&cfg.chain) == Some(999)
        && sim.success
        && sim.backend == "fork"
        && built.to == cfg.module
        && sim.call.value.parse::<U256>().ok() == Some(built.value)
        && sim.call.to.parse::<Address>().ok() == Some(built.to)
        && sim.call.data.parse::<Bytes>().ok().as_ref() == Some(&built.data)
}

/// Whether the call sends the native coin along or lowers any balance the simulation followed. An
/// unreadable change counts as one.
fn takes_money_out(built: &BuiltCall, sim: &SimulationResult) -> bool {
    !built.value.is_zero()
        || sim
            .balance_diffs
            .iter()
            .any(|d| d.delta.parse::<i128>().map_or(true, |v| v < 0))
}

/// Whether all this call does is one reduce-only IOC order of this Safe on HyperCore, read from the
/// order the simulated transaction sent, never from the action's name.
pub(crate) fn only_closes(cfg: &MachineConfig, built: &BuiltCall, sim: &SimulationResult) -> bool {
    exact_fork_call(cfg, built, sim)
        && !takes_money_out(built, sim)
        && intent_of(sim.core_writer.as_ref(), cfg.safe)
            .and_then(|bytes| order(&bytes))
            .is_ok_and(|o| o.reduceOnly && o.tif == 3)
}

#[allow(clippy::too_many_arguments)]
pub async fn gather(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    sim: &SimulationResult,
    currency: Address,
    // A practice action (requested before the simulation) reads its own fork; a live one has every
    // Core read confirmed.
    dev: bool,
) -> (Result<Option<Risk>>, crate::reads::pinned_call::Noted) {
    let endpoint = info_endpoint();
    // Boxed: `confirming_noted` nests four task-local scopes, each holding its own copy of this
    // whole state machine, so boxing keeps the gather future small for every caller (simulate,
    // execute, approvals).
    let run = Box::pin(gather_at(
        ctx, machine, cfg, call, built, sim, currency, &endpoint,
    ));
    if dev {
        (run.await, Default::default())
    } else {
        // Whether any read went ahead without a reference confirming it, for the result and the
        // audit row, and any difference a reference proved, to record.
        crate::reads::pinned_call::confirming_noted(run).await
    }
}
#[allow(clippy::too_many_arguments)]
async fn gather_at(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    sim: &SimulationResult,
    currency: Address,
    endpoint: &str,
) -> Result<Option<Risk>> {
    let action_name = match call {
        CallSpec::ManagePosition { mgmt_action, .. } => Some(mgmt_action),
        CallSpec::Harvest { action, .. } => Some(action),
        _ => None,
    };
    let action = action_name
        .map(|name| ctx.lib(machine)?.get(name))
        .transpose()?;
    let declared_core = action.is_some_and(|a| {
        a.protocol == "hyperliquid"
            && matches!(
                a.action.as_str(),
                "place_limit_order"
                    | "close_position"
                    | "cancel_order"
                    | "cancel_order_by_oid"
                    | crate::perp_markets::SPOT_SALE_VERB
                    | crate::perp_markets::SPOT_BUY_VERB
            )
    });
    // Cash transfers retain their existing accounting path. Any order mixed with another Core
    // action is still rejected by the single-intent check. `complete` also goes false for
    // CoreWriter traffic belonging to someone ELSE (a funding deposit emits under the deposit
    // wallet, not the Safe), so `!e.complete` alone does not make an order. `dropped_ours` is the
    // half that matters: a drop that could hide an order THIS Safe sent still forces the Core path.
    let emitted = sim.core_writer.as_ref().is_some_and(|e| {
        e.dropped_ours
            || e.actions.iter().any(|data| {
                data.len() < 4 || data[..3] != [1, 0, 0] || matches!(data[3], 1 | 10 | 11)
            })
    });
    if !declared_core && !emitted {
        return Ok(None);
    }
    let action = action.ok_or_else(|| bad("Core intent requires a rooted action"))?;
    if !exact_fork_call(cfg, built, sim) {
        return Err(bad("exact successful HyperEVM fork call is required"));
    }
    let intent = intent_of(sim.core_writer.as_ref(), cfg.safe)?;
    let provider = ctx.providers.get(&cfg.chain)?;
    let state_dir = ctx.settings.state_dir();
    let urls = ctx.providers.endpoints(&cfg.chain).unwrap_or(&[]);
    let pinned = crate::reads::pinned_call::PinnedEndpoints {
        primary: provider,
        urls,
        cooldown_dir: Some(&state_dir),
    };
    if provider
        .get_chain_id()
        .await
        .map_err(|_| bad("source chain identity unavailable"))?
        != 999
    {
        return Err(bad("Core source chain mismatch"));
    }
    // For a live action, the mark, oracle, position and market metadata policy reads are confirmed,
    // read by read, on a reference connection at this same block, after the block itself is
    // checked. That block is a reference's head, never the configured connection's own; a
    // connection that has not reached it within its budget is refused as behind.
    let facts_denied = |why: String| Error::PolicyDenied {
        rule: crate::onboard::reference_rpc::facts_rule_for(&why).into(),
        explanation: why,
        remediation: Some("Nothing was done. Try again in a moment.".into()),
    };
    // Only a practice order (not confirming) reads its own practice copy's
    // newest block: it is not the chain, and no money moves there.
    let pin = if crate::reads::pinned_call::confirming_now() {
        let pin = crate::onboard::reference_rpc::pin_to_reference(
            provider,
            &cfg.chain,
            crate::onboard::reference_rpc::kept(&sim.sim_receipt.id),
        )
        .await
        .map_err(facts_denied)?;
        // With no reference to confirm the block, the reads are the configured connection's own
        // (nothing disagreed).
        match &pin.reference {
            Some(r) => crate::reads::pinned_call::confirm_with(r.clone()),
            None => crate::reads::pinned_call::confirm_unavailable(),
        }
        Some(pin)
    } else {
        None
    };
    let reference = pin.as_ref().and_then(|p| p.reference.clone());
    let block = provider
        .get_block_by_number(
            pin.as_ref()
                .map_or(alloy::rpc::types::BlockNumberOrTag::Latest, |p| {
                    alloy::rpc::types::BlockNumberOrTag::Number(p.block)
                }),
        )
        .await
        .map_err(|e| {
            bad(&format!(
                "current source block unavailable: {}",
                crate::redact::no_urls(&e.to_string())
            ))
        })?
        .ok_or_else(|| bad("current source block unavailable"))?;
    // The header the connection returned must be the pinned block itself (number and hash), or
    // nothing is read from it.
    if let Some(p) = &pin {
        p.check_header(block.header.number, block.header.hash)
            .map_err(facts_denied)?;
    }
    let now = u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0);
    if block.header.timestamp > now + 5 || now.saturating_sub(block.header.timestamp) > 60 {
        return Err(bad("Core source block is stale"));
    }
    let number = block.header.number;
    let current_root = IMakinaXModule::new(cfg.module, provider)
        .allowedInstrRoot()
        .block(number.into())
        .call()
        .await
        .map_err(|_| bad("current instruction root unavailable"))?;
    // Only a different answer at the same block refuses; a reference that does not answer leaves the
    // root unconfirmed.
    if let Some(r) = &reference {
        match IMakinaXModule::new(cfg.module, r)
            .allowedInstrRoot()
            .block(number.into())
            .call()
            .await
        {
            Ok(confirmed) if confirmed != current_root => {
                crate::reads::pinned_call::mark_contradicted(
                    format!(
                        "the module's permissions root differs from Orbit's reference \
                         connection at block {number}"
                    ),
                    root_fact(cfg.module),
                );
                return Err(bad("current instruction root could not be confirmed"));
            }
            Ok(_) => crate::reads::pinned_call::mark_agreed(root_fact(cfg.module)),
            // A value the reference says reverts is refused, not recorded (fail closed).
            Err(e) if crate::onboard::reference_rpc::is_call_revert(&e) => {
                return Err(bad("current instruction root could not be confirmed"));
            }
            Err(_) => crate::reads::pinned_call::mark_unconfirmed(),
        }
    }
    if pin.is_some() {
        // The root is a setting, so it must still stand at the configured connection's head (market
        // values stay compared at `number`).
        crate::onboard::reference_rpc::settings_unchanged_at_head(
            provider,
            number,
            &[(
                "the module's permissions root",
                cfg.module,
                alloy::sol_types::SolCall::abi_encode(&IMakinaXModule::allowedInstrRootCall {}),
                Bytes::from(<IMakinaXModule::allowedInstrRootCall as alloy::sol_types::SolCall>::abi_encode_returns(
                    &current_root,
                )),
            )],
        )
        .await
        // The words say which it was ("changed" only for a different answer, "could not confirm" for
        // none).
        .map_err(|c| facts_denied(c.into_why()))?;
    }
    if current_root != ctx.lib(machine)?.root() {
        return Err(bad(
            "rooted action no longer matches the current module root",
        ));
    }
    let bytes = &intent;
    // The installed package's signed `hyperliquid` block: the HIP-3 dexes and markets Orbit counts.
    // Unreadable reads as none, so only a HIP-3 action depends on it (refused); the default dex is
    // judged exactly as before.
    let declared = dex::declared_block(ctx, machine).ok().flatten();
    // The sell-only spot sale has its own path. Only this action, on a position composed from the
    // reviewed `hyperliquid-spot-sale` instruction, may reach a spot market; every other action
    // keeps the perp-only check.
    if action.action == crate::perp_markets::SPOT_SALE_VERB {
        let root = format!("{:?}", ctx.lib(machine)?.root());
        let composed = crate::compose::load_caliber_for_root(&state_dir, machine, &root)
            .map(|c| c.doc.positions)
            .unwrap_or_default();
        let order = spot_sale_order(
            bytes,
            &action.instruction.position_id.to_string(),
            &composed,
        )?;
        return spot_sale_risk(&pinned, number, &order, action, built, sim).await;
    }
    // The bounded HYPE buy has its own path too, the mirror of the sale: only this action, on a
    // composed `hyperliquid-spot-buy` position, may buy on a spot market.
    if action.action == crate::perp_markets::SPOT_BUY_VERB {
        let root = format!("{:?}", ctx.lib(machine)?.root());
        let composed = crate::compose::load_caliber_for_root(&state_dir, machine, &root)
            .map(|c| c.doc.positions)
            .unwrap_or_default();
        let order = spot_buy_order(
            bytes,
            &action.instruction.position_id.to_string(),
            &composed,
        )?;
        return spot_buy_risk(
            ctx,
            machine,
            &pinned,
            number,
            &order,
            action,
            currency,
            provider,
            SpotBuyBlock {
                safe: cfg.safe,
                timestamp: block.header.timestamp,
                hash: pin.as_ref().map(|p| p.hash),
                endpoint,
            },
        )
        .await;
    }
    if matches!(
        action.action.as_str(),
        "cancel_order" | "cancel_order_by_oid"
    ) {
        let expected = if action.action == "cancel_order" {
            11
        } else {
            10
        };
        if bytes.len() != 68 || bytes[..4] != [1, 0, 0, expected] {
            return Err(bad("cancel intent does not match the rooted action"));
        }
        let (asset, id) =
            <(u32, U256)>::abi_decode(&bytes[4..]).map_err(|_| bad("malformed cancel intent"))?;
        let max_id = if expected == 11 {
            U256::from(u128::MAX)
        } else {
            U256::from(u64::MAX)
        };
        if dex::cancel_dex(asset, declared.as_ref()).is_none()
            || id > max_id
            || (asset, id).abi_encode() != bytes[4..]
        {
            return Err(bad("unsupported cancel market or identifier"));
        }
        return Ok(Some(Risk {
            direction: None,
            notional: None,
            position_id: action.instruction.position_id.to_string(),
            gross_after: None,
            leverage: None,
            open_position: None,
            close_unread: false,
            exposure: None,
        }));
    }
    let order = order(bytes)?;
    // A HIP-3 market only on a dex the signed block declares, and only a market it lists. An
    // undeclared dex stays refused.
    let order_dex = dex::order_dex(order.asset, declared.as_ref())?;
    let listed = declared.as_ref().and_then(|b| b.market(order.asset));
    if order_dex != 0 && !order.reduceOnly && listed.is_some_and(|m| !m.cross) {
        return Err(bad(
            "this market is isolated-only, and Orbit places no isolated orders and never switches \
             margin mode",
        ));
    }
    if action.action == "close_position" && (!order.reduceOnly || order.tif != 3) {
        return Err(bad("close must be a reduce-only IOC order"));
    }
    let direction = super::manifest_direction(
        ctx,
        machine,
        Some(&action.instruction.position_id.to_string()),
        call,
    );
    if !order.reduceOnly
        && matches!(
            direction,
            Some(
                crate::policy::engine::Direction::Decrease
                    | crate::policy::engine::Direction::Neutral
            )
        )
    {
        return Err(bad(
            "risk-increasing order conflicts with its declared direction",
        ));
    }
    // EVERY order sits on the market's grid, CLOSES INCLUDED: HyperCore silently drops an off-grid
    // order after the EVM transaction succeeds. Only the market metadata is read here (an eth_call
    // to the 0x80a precompile); the info-API reads stay below the early return on purpose, so a
    // close does not depend on an endpoint that rate-limits.
    //
    // A HIP-3 market's grid comes from the signed block (its size decimals, verified against
    // Hyperliquid's metadata at selection and again below for an increase), so an exit there needs
    // no read at all.
    let metadata = if order_dex == 0 {
        let market_meta = read(&pinned, 0x80a, order.asset.abi_encode(), number).await?;
        PerpAssetInfo::abi_decode(&market_meta).map_err(|_| bad("invalid Core market metadata"))?
    } else {
        let m =
            listed.ok_or_else(|| bad("unsupported market, precision, size or time-in-force"))?;
        PerpAssetInfo {
            // For the words only; the exchange's name replaces it once read.
            coin: if m.name.is_empty() {
                format!("market {}", order.asset)
            } else {
                m.name.clone()
            },
            marginTableId: 0,
            szDecimals: m.sz_decimals,
            maxLeverage: 0,
            onlyIsolated: !m.cross,
        }
    };
    if metadata.coin.is_empty() || metadata.szDecimals > 6 {
        return Err(bad("unsupported Core market identity or scale"));
    }
    if off_market_grid(order.sz, order.limitPx, metadata.szDecimals) {
        // Say what IS allowed, not only that this is not.
        let d = metadata.szDecimals;
        let lot = 10u64.pow(u32::from(8 - d));
        let tick = 10u64.pow(u32::from(2 + d));
        let mut wrong: Vec<String> = Vec::new();
        if !order.sz.is_multiple_of(lot) {
            wrong.push(format!(
                "size {} has more than {d} decimal place(s); nearest allowed is {}",
                crate::pipeline::core_transfer::units_8(order.sz),
                crate::pipeline::core_transfer::units_8(order.sz / lot * lot)
            ));
        }
        if !order.limitPx.is_multiple_of(tick) {
            wrong.push(format!(
                "price {} has more than {} decimal place(s); nearest allowed is {}",
                crate::pipeline::core_transfer::units_8(order.limitPx),
                6 - d,
                crate::pipeline::core_transfer::units_8(order.limitPx / tick * tick)
            ));
        }
        return Err(bad(&format!(
            "order size or price does not match `{}`'s market precision: {}. This market allows \
             {d} decimal place(s) of size and {} of price. HyperCore DISCARDS an off-grid order \
             rather than rejecting it, so sending this would mine successfully and never fill.",
            metadata.coin,
            wrong.join("; "),
            6 - d
        )));
    }
    // HyperCore refuses an OPENING order below a minimum notional (`minTradeNtlRejected`, documented
    // as $10). Checking it here tells the operator the size they need instead of paying gas to be
    // refused by the venue.
    //
    // REDUCE-ONLY IS EXEMPT, deliberately: a minimum that applies to closes would strand anyone
    // holding a position smaller than it. HyperCore exempts them for the same reason.
    if !order.reduceOnly {
        let notional = wire_notional(U256::from(order.limitPx), U256::from(order.sz))?;
        if notional < U256::from(MIN_OPEN_NOTIONAL_6DP) {
            let need = ceil_div(
                U256::from(MIN_OPEN_NOTIONAL_6DP) * U256::from(10_000_000_000u64),
                U256::from(order.limitPx.max(1)),
            )?;
            return Err(bad(&format!(
                "this order is worth about {} USDC, below HyperCore's {} USDC minimum for opening \
                 a position, so the venue would reject it. At this price you need about {} units. \
                 Closing a position has no minimum.",
                crate::reads::hypercore::units_6(u64::try_from(notional).unwrap_or(u64::MAX)),
                MIN_OPEN_NOTIONAL_6DP / 1_000_000,
                crate::pipeline::core_transfer::units_8(u64::try_from(need).unwrap_or(u64::MAX))
            )));
        }
    }
    // One condition, not two: the refusal above has already established that a `close_position` IS
    // reduce-only IOC. The info-API reads below stay separate on purpose: an exit must not depend
    // on a rate-limited endpoint. The action name is safe to branch on because the set is closed:
    // `packages::hyperliquid_native_perps_v1` rejects a manifest whose perp directions are not
    // exactly these eight names.
    if action.action == "close_position" {
        // Whether there is a position to close, as evidence for the cadence exemption only. Best
        // effort, on the same pinned block and the EVM position precompile (not the info API): a
        // failed read never holds the close back.
        // Where the reference gives another position, both must say the same about this order: one
        // of them may only be behind.
        let open_position = if order_dex == 0 {
            let input = Bytes::from((cfg.safe, order.asset).abi_encode());
            crate::reads::pinned_call::position_for_a_close(&pinned, input, number)
                .await
                .ok()
                .and_then(|(ours, theirs)| {
                    let read = |raw: &Bytes| {
                        let p = Position::abi_decode(raw).ok()?;
                        Some(order_reduces(p.szi, order.isBuy))
                    };
                    let ours = read(&ours)?;
                    let theirs = theirs.as_ref().map_or(Some(ours), read)?;
                    (ours == theirs).then_some(ours)
                })
        } else {
            // A HIP-3 dex has no pinned position read; its own dex's position list, best effort.
            dex::position_now(
                cfg.safe,
                endpoint,
                block.header.timestamp,
                order_dex,
                order.asset,
            )
            .await
            .map(|p| order_reduces(p.szi, order.isBuy))
        };
        return Ok(Some(Risk {
            direction: Some(if takes_money_out(built, sim) {
                crate::policy::engine::Direction::Increase
            } else {
                crate::policy::engine::Direction::Decrease
            }),
            notional: None,
            position_id: action.instruction.position_id.to_string(),
            gross_after: None,
            leverage: None,
            open_position,
            close_unread: open_position.is_none(),
            exposure: None,
        }));
    }
    // The grid check already ran above, before the close early return, and read `metadata` with it;
    // these are the reads only a live order needs.
    let declared_set = dex::declared_dexes(declared.as_ref());
    // The exchange's dex names, read once when a HIP-3 dex is declared.
    let mut names: Option<(Vec<(u32, String)>, u32)> = None;
    let mut mark_low: Option<U256> = None;
    let (metadata, mark_wire, position, orders, orders_observed_at, dex_name) = if order_dex == 0 {
        use crate::reads::pinned_call::{MARK_PRICE, ORACLE_PRICE};
        let asset = order.asset.abi_encode();
        let (mark, oracle, position, orders) = tokio::try_join!(
            read_price(&pinned, MARK_PRICE, asset.clone(), number),
            read_price(&pinned, ORACLE_PRICE, asset, number),
            read_position(&pinned, (cfg.safe, order.asset).abi_encode(), number),
            open_orders(cfg.safe, endpoint)
        )?;
        let (orders, orders_observed_at) = orders;
        let price_scale = U256::from(10).pow(U256::from(2 + metadata.szDecimals));
        let wire = |price: u64| {
            U256::from(price)
                .checked_mul(price_scale)
                .ok_or_else(|| bad("Core price overflow"))
        };
        // The higher answer everywhere; the lower one only where a lower price is stricter.
        let mark_wire = wire(mark.1.max(oracle.1))?;
        mark_low = Some(wire(mark.0.max(oracle.0))?);
        let position =
            Position::abi_decode(&position).map_err(|_| bad("Core position is unavailable"))?;
        (
            metadata,
            mark_wire,
            position,
            orders,
            orders_observed_at,
            String::new(),
        )
    } else {
        // A HIP-3 dex: the market, its mark and the Safe's position there come from that dex's
        // Info reads, each fresh against the pinned block.
        let read_names = dex::dex_names(endpoint, block.header.timestamp, &declared_set)
            .await
            .map_err(|gap| bad(&gap.detail))?;
        let name = read_names
            .0
            .iter()
            .find(|(d, _)| *d == order_dex)
            .map(|(_, n)| n.clone())
            .ok_or_else(|| bad("the market's perp DEX is not listed"))?;
        names = Some(read_names);
        let index = dex::index_in_dex(order.asset, order_dex)
            .ok_or_else(|| bad("unsupported market, precision, size or time-in-force"))?;
        let fresh = |at: u64, what: &str| {
            if at.abs_diff(block.header.timestamp) > 60 {
                Err(bad(&format!("{what} not fresh against the pinned block")))
            } else {
                Ok(())
            }
        };
        let (ctxs, at) = info_body(endpoint, json!({"type":"metaAndAssetCtxs","dex":name})).await?;
        fresh(at, "market data")?;
        let market = dex::dex_market(&ctxs, index)?;
        if market.info.szDecimals != metadata.szDecimals {
            return Err(bad(
                "the market's precision differs from the signed package; nothing was sent",
            ));
        }
        if market.only_isolated && !order.reduceOnly {
            return Err(bad(
                "this market is isolated-only, and Orbit places no isolated orders and never \
                 switches margin mode",
            ));
        }
        let (state, at) = info_query_in(cfg.safe, endpoint, "clearinghouseState", &name).await?;
        fresh(at, "position list")?;
        let position = dex::dex_position(&state, &market.info.coin, market.info.szDecimals)?;
        let (orders, orders_observed_at) = open_orders_in(cfg.safe, endpoint, &name).await?;
        (
            market.info,
            market.mark_wire,
            position,
            orders,
            orders_observed_at,
            name,
        )
    };
    // Hyperliquid drops an order whose client id an open order already holds, while the HyperEVM
    // transaction still succeeds and reads as enqueued. Refused here, whatever prepared the call.
    if cloid_held(&orders, order.cloid, order.reduceOnly) {
        return Err(Error::InvalidParams(CLOID_HELD.into()));
    }
    let quote = wire_notional(
        U256::from(order.limitPx).max(mark_wire),
        U256::from(order.sz),
    )?;
    // A reduce-only order reaches no value limit and carries no exposure figure, so the
    // resting-order rules (grouped orders, triggers, market classification) never get to refuse it.
    // Reduces are never blocked.
    let gross = if order.reduceOnly {
        None
    } else {
        Some(gross_after(
            &order, &metadata, &position, &orders, mark_wire,
        )?)
    };
    // The pinned margin summary the leverage cap reads is also the account the value limits count;
    // kept here so both use the same read.
    let mut margin_seen: Option<crate::reads::hypercore_margin::MarginAmounts> = None;
    // The other declared dexes as the leverage read found them, for the value limits too.
    let mut others_seen: Vec<dex::DexAccount> = Vec::new();
    // The declared dexes with the exchange's names, as counted.
    let mut names_seen: Vec<(u32, String)> = vec![(0, String::new())];
    // The account-wide leverage inputs at the same pinned block: the order's dex, every other
    // declared dex, and their totals. A failed read is carried as the reason so the cap refuses,
    // never guesses.
    let leverage = if order.reduceOnly {
        None
    } else {
        Some(
            async {
                // The resting-order leg is a REST read with no block pin: it counts only when read
                // within the pinned block's freshness window. The block is at most 60 s old here,
                // so this fires only when the reads outlast the block's remaining freshness; the
                // earlier block-stale refusal covers the common case.
                if orders_observed_at.abs_diff(block.header.timestamp) > 60 {
                    return Err("resting-order read is not fresh against the pinned block".into());
                }
                let view = isolated_in(cfg.safe, endpoint, &metadata.coin, &dex_name)
                    .await
                    .map_err(|e| format!("isolation mode unverifiable: {e}"))?;
                let margin =
                    crate::reads::hypercore_margin::read_at(&pinned, cfg.safe, order_dex, number)
                        .await
                        .map_err(|e| e.to_string())?;
                // The exchange's list may carry its negative only once the pinned block agrees it
                // could be complete. Asked only when nothing was found isolated, and never for the
                // market's own flag, which is pinned already.
                if !view.isolated
                    && let Err(why) = list_may_carry_a_negative(
                        view.listed,
                        view.lists_market,
                        margin.amounts.gross_position_notional,
                        position.szi != 0,
                    )
                {
                    return Err(format!("isolation mode unverifiable: {why}"));
                }
                let gross_this = leverage_numerator(
                    U256::from(margin.amounts.gross_position_notional),
                    &orders,
                    &order,
                    mark_wire,
                )
                .map_err(|e| e.to_string())?;
                // Every other declared dex, read at the same block. Only when the block declares
                // one: the default dex alone is judged exactly as before.
                let others = if declared_set.len() > 1 {
                    let listed_names = match &names {
                        Some((n, _)) => n.clone(),
                        None => {
                            dex::dex_names(endpoint, block.header.timestamp, &declared_set)
                                .await
                                .map_err(|gap| gap.detail)?
                                .0
                        }
                    };
                    let others = dex::other_dexes(
                        &pinned,
                        cfg.safe,
                        endpoint,
                        number,
                        block.header.timestamp,
                        &listed_names,
                        order_dex,
                    )
                    .await?;
                    names_seen = listed_names;
                    others
                } else {
                    Vec::new()
                };
                let this = crate::policy::global_eval::DexLeverage {
                    dex: order_dex,
                    gross_after: gross_this,
                    equity: i128::from(margin.amounts.account_value),
                };
                let (gross_after, equity, rows) = dex::combine(this, &others)?;
                let isolated =
                    position.isIsolated || view.isolated || others.iter().any(|o| o.isolated);
                margin_seen = Some(margin.amounts.clone());
                others_seen = others;
                Ok::<_, String>(crate::policy::global_eval::PerpFacts {
                    gross_after,
                    equity,
                    block: margin.evm_block,
                    isolated,
                    // The account-wide half of this flag came from an unpinned read; the facts now
                    // say when it was asked for, which a later completeness check hangs off. See
                    // `isolated_anywhere`.
                    isolation_requested_at: view.requested_at,
                    per_dex: if declared_set.len() > 1 { rows } else { vec![] },
                })
            }
            .await,
        )
    };
    // The conversion price comes from the installed packages' signed quote reference, read at the
    // pinned block. When it cannot be established, an increase is refused in plain words; a
    // reduce-only order is NEVER blocked by it: it carries no notional, like a close, and reaches
    // no value limit.
    let conversion = match quote_source(declared_quote(ctx, machine), currency) {
        Ok(source) => conversion_price(source, &pinned, cfg.module, currency, number).await,
        Err(gap) => Err(gap),
    };
    let conversion_price = match conversion {
        Ok(price) => price,
        Err(gap) if order.reduceOnly => {
            tracing::info!(cause = gap.gap.code(), detail = %gap.detail, "reduce-only order: no conversion price, carried without a notional");
            return Ok(Some(Risk {
                direction: Some(crate::policy::engine::Direction::Decrease),
                notional: None,
                position_id: action.instruction.position_id.to_string(),
                gross_after: None,
                leverage: None,
                open_position: Some(order_reduces(position.szi, order.isBuy)),
                close_unread: false,
                exposure: None,
            }));
        }
        Err(gap) => {
            tracing::info!(cause = gap.gap.code(), detail = %gap.detail, "perp increase: no conversion price");
            // Only the "nothing declared" sentence names the currency; its
            // symbol is read for that refusal alone, best-effort.
            let symbol = if gap.gap == Gap::QuoteUndeclared && currency != Address::ZERO {
                IErc20Symbol::new(currency, provider)
                    .symbol()
                    .block(number.into())
                    .call()
                    .await
                    .ok()
            } else {
                None
            };
            return Err(quote_refusal(&gap, &currency_label(currency, symbol)));
        }
    };
    let convert = |raw: U256| core_usd_to(raw, conversion_price);
    let notional = convert(quote)?;
    // The account as the value limits count it. Built only for an order the leverage read accepted,
    // and before the block recheck below, so a reorg or a stale block after these reads still
    // refuses the order.
    let exposure = match (&leverage, margin_seen) {
        (None, _) => None,
        (Some(Err(why)), _) => Some(Err(ExposureGap::pinned_read(
            why.clone(),
            crate::reads::pinned_call::node_side_text(why),
        ))),
        (Some(Ok(_)), None) => Some(Err(ExposureGap::new(Gap::Unreadable, "account not read"))),
        (Some(Ok(_)), Some(amounts)) => Some(
            async {
                let unread = |e: Error| ExposureGap::new(Gap::Unreadable, e.to_string());
                let at = |mark: U256, gross: U256| {
                    let (position_now, other_resting) =
                        market_split(&metadata, &position, &orders, mark).map_err(unread)?;
                    exposure_from(
                        &amounts,
                        position_now,
                        gross,
                        other_resting,
                        position.leverage,
                        position.szi,
                        position.isIsolated.then_some(position.isolatedRawUsd),
                    )
                };
                let gross_high = gross
                    .ok_or_else(|| ExposureGap::new(Gap::Unreadable, "exposure not computed"))?;
                let (value, mut position_margin, mut account_margin) = at(mark_wire, gross_high)?;
                // An isolated short has MORE margin posted at the lower price.
                if let Some(low) = mark_low.filter(|low| *low < mark_wire) {
                    let gross_low =
                        gross_after(&order, &metadata, &position, &orders, low).map_err(unread)?;
                    let (_, position_low, account_low) = at(low, gross_low)?;
                    position_margin = position_margin.max(position_low);
                    account_margin = account_margin.max(account_low);
                }
                // The other declared dexes join the account: their value, and their posted margin
                // plus resting orders at full notional.
                let (other_value, other_margin) = dex::others_exposure(&others_seen)?;
                let overflow = || ExposureGap::new(Gap::Unreadable, "account arithmetic overflow");
                let value = value.checked_add(other_value).ok_or_else(overflow)?;
                let account_margin = account_margin
                    .checked_add(other_margin)
                    .ok_or_else(overflow)?;
                let dex_count = perp_dex_count(endpoint, block.header.timestamp).await?;
                // Anything held on a dex the signed block does not declare still refuses.
                holds_perps(
                    &pinned,
                    cfg.safe,
                    dex::undeclared(dex_count, &declared_set),
                    number,
                    Gap::OtherDex,
                )
                .await?;
                Ok::<_, ExposureGap>(CoreExposure {
                    // The denominator rounds DOWN, the margins round UP: each
                    // in the direction that can only tighten a limit.
                    account_value: value
                        .checked_mul(conversion_price)
                        .map(|v| v / U256::from(1_000_000))
                        .ok_or_else(|| ExposureGap::new(Gap::Unreadable, "conversion overflow"))?,
                    position_margin_after: convert(position_margin).map_err(unread)?,
                    account_margin_after: convert(account_margin).map_err(unread)?,
                    protocol: action.protocol.clone(),
                    block: number,
                    block_hash: pin.as_ref().map(|p| p.hash),
                    dex_count,
                    declared_dexes: names_seen.clone(),
                    conversion_price,
                    block_timestamp: block.header.timestamp,
                    info: endpoint.to_string(),
                    spot: false,
                })
            }
            .await,
        ),
    };
    let gross = gross.map(convert).transpose()?;
    let after = provider
        .get_block_by_number(number.into())
        .await
        .map_err(|_| bad("source block verification unavailable"))?
        .ok_or_else(|| bad("source block disappeared"))?;
    if after.header.hash != block.header.hash
        || u64::try_from(chrono::Utc::now().timestamp())
            .unwrap_or(0)
            .saturating_sub(block.header.timestamp)
            > 60
    {
        return Err(bad("Core risk source changed or became stale"));
    }
    Ok(Some(Risk {
        // A REDUCE-ONLY order cannot increase exposure: HyperCore enforces that, and the bit is read
        // from the payload Orbit is about to send, not from a name. Saying so keeps it out of the
        // deployment gates; leaving it `None` falls through to the engine's effect-inference
        // default, which is "increase".
        direction: Some(if order.reduceOnly {
            crate::policy::engine::Direction::Decrease
        } else {
            crate::policy::engine::Direction::Increase
        }),
        notional: Some(notional),
        position_id: action.instruction.position_id.to_string(),
        gross_after: gross,
        leverage,
        open_position: Some(order_reduces(position.szi, order.isBuy)),
        close_unread: false,
        exposure,
    }))
}

#[cfg(test)]
mod tests {
    /// An open order's client id refuses the same id; zero is no id; an unreadable id refuses only
    /// an order that can open exposure.
    #[test]
    fn an_open_orders_client_id_refuses_the_same_id_and_only_that() {
        use serde_json::json;
        let book = json!([
            {"coin": "BTC", "cloid": null},
            {"coin": "ETH", "cloid": "0x00000000000000000000000000000011"},
        ]);
        assert!(super::cloid_held(&book, 0x11, false));
        assert!(
            super::cloid_held(&book, 0x11, true),
            "a reduce too: it would be dropped"
        );
        assert!(!super::cloid_held(&book, 0x12, false));
        assert!(!super::cloid_held(&book, 0, false), "zero is no client id");
        let odd = json!([{"coin": "BTC", "cloid": 17}]);
        assert!(
            super::cloid_held(&odd, 0x12, false),
            "unreadable: fail closed"
        );
        assert!(
            !super::cloid_held(&odd, 0x12, true),
            "never blocks a reduce"
        );
        assert!(super::cloid_held(&json!({"oops": 1}), 0x12, false));
        assert!(!super::cloid_held(&json!({"oops": 1}), 0x12, true));
    }

    /// A reduce-only order reduces something only when its side opposes the open position (buy
    /// against a short, sell against a long). Same-side or no position: nothing to reduce.
    #[test]
    fn a_reduce_only_order_reduces_only_against_the_opposite_side() {
        assert!(super::order_reduces(-100, true), "buy against a short");
        assert!(super::order_reduces(100, false), "sell against a long");
        assert!(!super::order_reduces(100, true), "buy against a long");
        assert!(!super::order_reduces(-100, false), "sell against a short");
        assert!(!super::order_reduces(0, true) && !super::order_reduces(0, false));
    }

    #[test]
    fn the_cap_and_the_settings_rows_agree_on_what_isolated_means() {
        use crate::reads::hypercore_account::{
            AccountIdentity, AccountKind, Observation, parse_account,
        };
        for (kind, expected) in [
            ("isolated", true),
            ("ISOLATED", true),
            ("cross", false),
            ("other", false),
        ] {
            let row = serde_json::json!({"type":"oneWay","position":{"coin":"ETH","szi":"1","leverage":{"type":kind,"value":5}}});
            let body = serde_json::json!({"time":99_000,"marginSummary":{"accountValue":"1"},"assetPositions":[row.clone()]});
            let parsed = parse_account(
                AccountIdentity::configured(
                    "0x1111111111111111111111111111111111111111",
                    AccountKind::Master,
                )
                .unwrap(),
                None,
                None,
                Some(&Observation {
                    queried_account: "0x1111111111111111111111111111111111111111",
                    observed_at_ms: 100_000,
                    body: &body,
                }),
                100_000,
                5_000,
            );
            let settings_says = parsed
                .native_perps
                .positions
                .rows
                .first()
                .and_then(|p| p.leverage.as_ref())
                .is_some_and(|l| l.kind == "isolated");
            assert_eq!(super::position_is_isolated(&row), expected, "{kind}");
            assert_eq!(
                settings_says, expected,
                "{kind}: the settings rows must agree with the cap"
            );
        }
    }

    use super::*;
    fn sample() -> CoreLimitOrder {
        CoreLimitOrder {
            asset: 0,
            isBuy: true,
            limitPx: 10_000_000_000_000,
            sz: 100_000,
            reduceOnly: false,
            tif: 2,
            cloid: 1,
        }
    }
    #[test]
    fn mixed_core_and_evm_risk_adds_and_unknown_or_overflow_refuses() {
        let risk = Risk {
            direction: Some(crate::policy::engine::Direction::Increase),
            notional: Some(U256::from(100)),
            position_id: "1101".into(),
            gross_after: None,
            leverage: None,
            open_position: None,
            close_unread: false,
            exposure: None,
        };
        assert_eq!(
            risk.combined_notional(Some(U256::from(200)), false),
            Some(U256::from(300))
        );
        assert_eq!(risk.combined_notional(None, false), Some(U256::from(100)));
        assert!(
            risk.combined_notional(Some(U256::from(200)), true)
                .is_none()
        );
        assert!(risk.combined_notional(Some(U256::MAX), false).is_none());
    }
    #[test]
    fn btc_wire_order_values_gross_not_margin_or_structural_zero() {
        let order = sample(); // 0.001 BTC at 100,000 quote units = 100 USDC.
        assert_eq!(
            wire_notional(U256::from(order.limitPx), U256::from(order.sz)).unwrap(),
            U256::from(100_000_000)
        );
        let mut bytes = vec![1, 0, 0, 1];
        bytes.extend(order.abi_encode());
        assert_eq!(super::order(&bytes).unwrap().sz, 100_000);
        assert_eq!(decimal_wire("0.001").unwrap(), U256::from(100_000));
        assert_eq!(
            wire_notional(U256::from(1), U256::from(1)).unwrap(),
            U256::from(1),
            "round up so small actions never consume zero cap"
        );
    }
    #[test]
    fn malformed_and_unbounded_orders_stay_unpriceable() {
        let mut order = sample();
        order.asset = 10000;
        let mut bytes = vec![1, 0, 0, 1];
        bytes.extend(order.abi_encode());
        assert!(super::order(&bytes).is_err());
        order.asset = 0;
        order.sz = 0;
        bytes.truncate(4);
        bytes.extend(order.abi_encode());
        assert!(super::order(&bytes).is_err());
        assert!(decimal_wire("NaN").is_err());
        assert!(decimal_wire("-1").is_err());
        assert!(decimal_wire("0.000000001").is_err());
        assert!(wire_notional(U256::MAX, U256::from(2)).is_err());
    }
    #[test]
    fn current_position_and_resting_orders_are_counted_without_netting() {
        let order = sample();
        let metadata = PerpAssetInfo {
            coin: "BTC".into(),
            marginTableId: 0,
            szDecimals: 5,
            maxLeverage: 40,
            onlyIsolated: false,
        };
        let position = Position {
            szi: -100,
            entryNtl: 0,
            isolatedRawUsd: 0,
            leverage: 10,
            isIsolated: true,
        }; // -0.001 BTC
        let orders = json!([{"coin":"BTC","children":[], "isTrigger":false, "limitPx":"100000","sz":"0.001","side":"B"},{"coin":"BTC","children":[], "isTrigger":false, "limitPx":"90000","sz":"0.001","side":"A","reduceOnly":true}]);
        assert_eq!(
            gross_after(
                &order,
                &metadata,
                &position,
                &orders,
                U256::from(order.limitPx)
            )
            .unwrap(),
            U256::from(300_000_000),
            "R28-05: the reduce-only resting order is excluded; position, resting buy and the order count"
        );
        assert!(
            gross_after(
                &order,
                &metadata,
                &position,
                &json!([{"coin":"BTC","sz":"0.001"}]),
                U256::from(order.limitPx)
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod leverage_tests {
    use super::*;
    use serde_json::json;
    /// Worked example: positions 4500 + 1000 (ntlPos), resting non-reduce-only at limit 3100 + 990 +
    /// 3200 (opposing counted, never netted), reduce-only 1450 excluded, intent 1 ETH @ 3050 with
    /// mark 3000 → 3050. Total 15840 USDC.
    #[test]
    fn numerator_is_account_wide_counts_non_reduce_only_resting_and_never_fills() {
        let usd = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let orders = json!([
            {"coin":"ETH","children":[], "isTrigger":false, "limitPx":"3100","sz":"1","reduceOnly":false,"side":"B"},
            {"coin":"ETH","children":[], "isTrigger":false, "limitPx":"2900","sz":"0.5","reduceOnly":true,"side":"B"},
            {"coin":"BTC","children":[], "isTrigger":false, "limitPx":"99000","sz":"0.01","reduceOnly":false,"side":"B"},
            {"coin":"ETH","children":[], "isTrigger":false, "limitPx":"3200","sz":"1","side":"A"}
        ]);
        // Prices and sizes are 8-decimal on the wire (decimal_wire's basis).
        let order = CoreLimitOrder {
            asset: 1,
            isBuy: true,
            limitPx: 3050 * 100_000_000,
            sz: 100_000_000,
            reduceOnly: false,
            tif: 2,
            cloid: 0,
        };
        let mark = U256::from(3000u64 * 100_000_000);
        let total = leverage_numerator(usd(5500), &orders, &order, mark).unwrap();
        assert_eq!(total, usd(15_840));
        assert_ne!(total, usd(15_840 + 1450), "reduce-only excluded");
        assert_ne!(
            total,
            usd(15_840 - 3200 - 3200),
            "opposing order never netted"
        );
        // A mark above the limit prices the intent at mark.
        let lower = CoreLimitOrder {
            limitPx: 2950 * 100_000_000,
            ..order.clone()
        };
        assert_eq!(
            leverage_numerator(usd(5500), &orders, &lower, mark).unwrap(),
            usd(15_840 - 3050 + 3000)
        );
        // A missing flag counts (fail closed); a string flag is malformed, never excluded.
        let malformed = json!([{"coin":"ETH","children":[], "isTrigger":false, "limitPx":"3100","sz":"1","reduceOnly":"true"}]);
        assert!(
            leverage_numerator(usd(0), &malformed, &order, mark)
                .unwrap_err()
                .to_string()
                .contains("reduce-only")
        );
        assert!(leverage_numerator(usd(0), &json!({"error":"429"}), &order, mark).is_err());
        let block = enqueued_block(None, Address::repeat_byte(0x11));
        assert_eq!(block["execution"], "enqueued");
        assert!(!serde_json::to_string(&block).unwrap().contains("filled"));
    }
}

#[path = "core_dex.rs"]
pub(crate) mod dex;

#[cfg(test)]
#[path = "core_perp_isolated_limits_e2e_test.rs"]
mod isolated_limits_e2e;

#[cfg(all(test, feature = "write"))]
#[path = "core_perp_test.rs"]
mod integration_tests;

#[cfg(test)]
#[path = "core_perp_spot_buy_test.rs"]
mod spot_buy_tests;
#[cfg(test)]
#[path = "core_perp_spot_sale_test.rs"]
mod spot_sale_tests;

#[cfg(test)]
#[path = "core_perp_quote_test.rs"]
mod quote_tests;

#[cfg(test)]
#[path = "core_perp_trigger_test.rs"]
mod trigger_tests;

#[cfg(all(test, feature = "write"))]
#[path = "core_perp_quote_gather_test.rs"]
mod quote_gather_tests;

#[cfg(test)]
mod min_open_notional {
    use super::*;

    /// An OPEN worth ~$9.57 is below the venue's documented $10 floor (`minTradeNtlRejected`) and
    /// ~14.5 units clears it; Orbit says so before broadcast.
    #[test]
    fn an_open_below_ten_dollars_is_refused_and_a_close_never_is() {
        // ETHFI at 0.66073 (8dp wire), szDecimals 1.
        let px = 66_073_000u64;
        let sz = |units: f64| (units * 1e8).round() as u64;

        // 13.8 units at 0.66073 = $9.12, below the floor.
        let below = wire_notional(U256::from(px), U256::from(sz(13.8))).unwrap();
        assert!(
            below < U256::from(MIN_OPEN_NOTIONAL_6DP),
            "13.8 units is {below} (6dp), which must be under the $10 floor"
        );

        // 15.2 units clears it.
        let above = wire_notional(U256::from(px), U256::from(sz(15.2))).unwrap();
        assert!(above >= U256::from(MIN_OPEN_NOTIONAL_6DP));

        // The floor is $10 expressed in 6-decimal USDC, not 8.
        assert_eq!(MIN_OPEN_NOTIONAL_6DP, 10_000_000);
    }
}

/// The parity test: every row of a real capture, plus synthetic edge rows for shapes the capture
/// does not carry (a builder-dex perp, an unclassifiable coin, a reduce-only parent with a
/// verified-safe child and one with an unverified child), run through BOTH readers. It lives here
/// because `is_perp_order`/`excluded` are private to this module.
#[cfg(test)]
mod parity_tests {
    use super::*;
    use crate::reads::hypercore_account::{OrderMarket, parse_resting_order};

    const REAL_FRONTEND: &str =
        include_str!("../../tests/fixtures/real/hyperliquid/frontendOpenOrders.json");

    fn edge_rows() -> Vec<Value> {
        vec![
            json!({"coin":"xyz:TSLA","side":"B","limitPx":"250","sz":"1","isTrigger":false,
                "reduceOnly":false,"children":[]}),
            json!({"coin":"a:b:c","side":"B","limitPx":"1","sz":"1","isTrigger":false,
                "reduceOnly":false,"children":[]}),
            json!({"coin":"ETH","side":"A","limitPx":"2000","sz":"2","isTrigger":false,
                "reduceOnly":false,"children":[{"coin":"ETH","reduceOnly":true}]}),
            json!({"coin":"ETH","side":"A","limitPx":"2000","sz":"2","isTrigger":false,
                "reduceOnly":false,"children":[{"coin":"ETH","reduceOnly":false}]}),
            // A perp amount past `decimal_wire`'s own shape (more than 8 fraction digits): the shared
            // parse refuses it before `decimal_wire` ever sees it.
            json!({"coin":"ETH","side":"A","limitPx":"2000","sz":"1.123456789","isTrigger":false,
                "reduceOnly":false,"children":[]}),
        ]
    }

    #[test]
    fn display_and_policy_agree_on_every_real_and_synthetic_row() {
        let mut rows: Vec<Value> = serde_json::from_str(REAL_FRONTEND).unwrap();
        rows.extend(edge_rows());
        assert!(rows.len() >= 7, "{}", rows.len());
        for row in &rows {
            let shared = parse_resting_order(row);
            match &shared {
                Ok(order) => {
                    // When the shared parse succeeds, policy's two gates
                    // must read the exact same classification and
                    // exclusion facts off it -- never a second opinion.
                    assert_eq!(
                        is_perp_order(row).unwrap(),
                        matches!(order.market, OrderMarket::Perp { .. }),
                        "{row}"
                    );
                    assert_eq!(excluded(row).unwrap(), order.reduce_only, "{row}");
                    // The counting loops reach a counted row's price through `counted_order`'s ONE
                    // parse; pinned here to equal what `resting_price` counts a perp row at.
                    if matches!(order.market, OrderMarket::Perp { .. }) {
                        assert_eq!(
                            resting_price(row).unwrap(),
                            counted_order(row).unwrap().price,
                            "{row}"
                        );
                    }
                }
                Err(_) => {
                    // `excluded` is nothing but a call into this same shared parse; asserted here so
                    // the two cannot be decoupled unnoticed.
                    assert!(
                        excluded(row).is_err(),
                        "{row}: policy accepted what display refused"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod order_resolution {
    use super::*;
    const C: &str = "0x00000000000000434c4f494400000790";
    fn sent() -> Value {
        json!({"order":{"cloid":C,"asset":121,"is_buy":true,"sz_wire":"1000000000","limit_px_wire":"10100000000"}})
    }
    /// When Orbit recorded the send.
    const AT: i64 = 1_000;
    fn order_outcome(sent: &Value, status: Option<&Value>, fills: Option<&Value>) -> Value {
        super::order_outcome(sent, status, fills, AT)
    }
    fn status(state: &str, remaining: &str) -> Value {
        json!({"status":"order","order":{"status":state,"order":{"oid":42,"cloid":C,"coin":"X","side":"B","limitPx":"101.0","timestamp":1_003_000,"origSz":"10","sz":remaining}}})
    }
    fn fills() -> Value {
        json!([
            {"oid":42,"sz":"2","px":"100","tid":1},
            {"oid":42,"sz":"3","px":"101","tid":2},
            {"oid":99,"sz":"8","px":"999","tid":3}
        ])
    }
    #[test]
    fn joins_real_rest_fills_by_oid_and_aggregates_partial_quantity() {
        let out = order_outcome(&sent(), Some(&status("open", "5")), Some(&fills()));
        assert_eq!(out["state"], "partially_filled");
        assert_eq!(out["sz"], "5");
        assert_eq!(out["recent_fills"].as_array().unwrap().len(), 2);
        assert_eq!(out["remaining_sz"], "5");
    }
    #[test]
    fn explicit_fill_status_is_terminal_even_when_recent_history_is_truncated() {
        let out = order_outcome(&sent(), Some(&status("filled", "0")), Some(&fills()));
        assert_eq!(out["state"], "filled");
        assert_eq!(out["sz"], "10");
        assert_eq!(out["fill_history_complete"], false);
    }
    #[test]
    fn cancellation_keeps_partial_fills_and_only_zero_execution_is_no_fill() {
        for venue in ["canceled", "marginCanceled", "iocCancelRejected"] {
            let partial = order_outcome(&sent(), Some(&status(venue, "5")), Some(&fills()));
            assert_eq!(partial["state"], "partially_filled");
            assert_eq!(partial["venue_status"], venue);
            let empty = order_outcome(&sent(), Some(&status(venue, "10")), Some(&json!([])));
            assert_eq!(empty["state"], "no_fill");
        }
    }
    #[test]
    fn resting_and_absent_orders_never_turn_into_no_fill_by_age() {
        assert_eq!(
            order_outcome(&sent(), Some(&status("open", "10")), Some(&json!([])))["state"],
            "open"
        );
        assert_eq!(
            order_outcome(
                &sent(),
                Some(&json!({"status":"unknownOid"})),
                Some(&json!([]))
            )["state"],
            "pending"
        );
    }
    #[test]
    fn missing_malformed_foreign_or_inconsistent_status_is_unknown() {
        let mut wrong = status("filled", "0");
        wrong["order"]["order"]["cloid"] = json!("foreign");
        for response in [
            None,
            Some(json!({})),
            Some(wrong),
            Some(status("futureStatus", "10")),
            Some(status("open", "11")),
        ] {
            assert_eq!(
                order_outcome(&sent(), response.as_ref(), Some(&json!({"error":"bad"})))["state"],
                "unreadable"
            );
        }
        assert_eq!(
            order_outcome(&json!({}), None, None)["state"],
            "unresolvable"
        );
    }
    #[test]
    fn cloid_case_does_not_change_identity() {
        let mut query = sent();
        query["order"]["cloid"] = json!(C.to_uppercase());
        assert_eq!(
            order_outcome(&query, Some(&status("filled", "0")), None)["state"],
            "filled"
        );
    }
}

#[cfg(test)]
mod market_grid {
    use super::*;

    /// `close_position` must reach the grid rule too: an off-tick close would be encoded,
    /// broadcast, mined successfully, and dropped by HyperCore with no order, no fill and no error.
    ///
    /// ETHFI has szDecimals 1, so tick = 10^(2+1) = 1000 against the 8-decimal wire.
    #[test]
    fn the_three_ethfi_prices_from_the_rc35_retest_answer_as_they_did_live() {
        let sz = 1_380_000_000u64; // 13.8 at 8dp — on the lot grid either way
        let px = |dollars: f64| (dollars * 1e8).round() as u64;

        // The off-tick close: refused.
        assert!(
            off_market_grid(sz, px(0.668544), 1),
            "0.668544 is 400 wire units off a 1000 tick — this is the order rc.35 sent"
        );
        // An off-tick IOC order: refused with the same message.
        assert!(
            off_market_grid(sz, px(0.660278), 1),
            "0.660278 is 800 off — refused live, and the refusal was correct"
        );
        // An on-tick IOC order.
        assert!(
            !off_market_grid(sz, px(0.66073), 1),
            "0.66073 is exactly on the tick — this one filled"
        );
    }

    /// Size has its own grid, and it is the OTHER direction from price: more
    /// size decimals means a finer lot and a coarser tick.
    #[test]
    fn size_and_price_grids_move_opposite_ways_with_sz_decimals() {
        // szDecimals 1: lot 10^7, tick 10^3.
        assert!(!off_market_grid(1_380_000_000, 66_073_000, 1));
        assert!(off_market_grid(1_380_000_001, 66_073_000, 1), "off the lot");

        // szDecimals 4: lot 10^4 (finer size), tick 10^6 (coarser price).
        assert!(!off_market_grid(1_380_010_000, 66_000_000, 4));
        assert!(
            off_market_grid(1_380_010_000, 66_073_000, 4),
            "a price that is fine for szDecimals 1 is off the grid at 4"
        );
    }

    /// A zero-decimal market is the widest tick and the finest lot; neither
    /// exponent may be computed the other way round.
    #[test]
    fn the_exponents_are_not_interchangeable() {
        // szDecimals 0: lot 10^8, tick 10^2.
        assert!(!off_market_grid(100_000_000, 66_073_000, 0));
        assert!(
            off_market_grid(50_000_000, 66_073_000, 0),
            "half a unit is off the lot"
        );
        assert!(
            off_market_grid(100_000_000, 66_073_001, 0),
            "one wire unit is off the tick"
        );
    }
}

#[cfg(test)]
mod intent_of_tests {
    use super::{intent_of, list_may_carry_a_negative};
    use crate::writes::corewriter::CoreWriterEvidence;
    use alloy::primitives::{Address, Bytes};

    fn code(err: crate::Error) -> String {
        match err {
            crate::Error::CoreOrderUnverified {
                reason_code,
                message,
                ..
            } => {
                assert!(
                    !message.contains("fork backend"),
                    "person copy names no backend: {message}"
                );
                assert!(message.contains("Nothing was sent"), "{message}");
                reason_code
            }
            other => panic!("expected a typed refusal, got {other}"),
        }
    }

    #[test]
    fn one_intent_from_this_safe_is_the_order_and_everything_else_is_typed() {
        let safe = Address::repeat_byte(1);
        let one = CoreWriterEvidence {
            dropped_ours: false,
            account: safe,
            actions: vec![Bytes::from(vec![1, 0, 0, 1])],
            complete: true,
        };
        assert_eq!(
            intent_of(Some(&one), safe).unwrap(),
            Bytes::from(vec![1, 0, 0, 1])
        );
        assert_eq!(
            code(intent_of(None, safe).unwrap_err()),
            "core_intent_not_captured"
        );
        let none = CoreWriterEvidence {
            dropped_ours: false,
            account: safe,
            actions: vec![],
            complete: true,
        };
        assert_eq!(
            code(intent_of(Some(&none), safe).unwrap_err()),
            "core_intent_not_captured"
        );
        let two = CoreWriterEvidence {
            dropped_ours: false,
            account: safe,
            actions: vec![Bytes::from(vec![1, 0, 0, 1]), Bytes::from(vec![1, 0, 0, 7])],
            complete: true,
        };
        assert_eq!(
            code(intent_of(Some(&two), safe).unwrap_err()),
            "core_intent_ambiguous"
        );
        let foreign = CoreWriterEvidence {
            dropped_ours: false,
            account: Address::repeat_byte(2),
            ..one.clone()
        };
        assert_eq!(
            code(intent_of(Some(&foreign), safe).unwrap_err()),
            "core_intent_ambiguous"
        );
        let partial = CoreWriterEvidence {
            dropped_ours: false,
            complete: false,
            ..one
        };
        assert_eq!(
            code(intent_of(Some(&partial), safe).unwrap_err()),
            "core_intent_ambiguous"
        );
    }

    // Each case judges a position list against the pinned block.
    #[test]
    fn a_position_list_carries_its_negative_only_when_the_pinned_block_agrees_it_is_complete() {
        // The ordinary case: the exchange listed the market, the chain agrees
        // there is a position in it, nothing is missing.
        assert!(list_may_carry_a_negative(1, true, 4_500_000, true).is_ok());
        // A genuinely flat account: nothing listed, nothing held. Silence here
        // is an answer, not a gap.
        assert!(list_may_carry_a_negative(0, false, 0, false).is_ok());
        // A position in another market only: this market is not listed and the
        // chain does not claim it is held.
        assert!(list_may_carry_a_negative(2, false, 9_000_000, false).is_ok());

        // The lagging node: an empty list while the chain shows notional.
        let empty = list_may_carry_a_negative(0, false, 4_500_000, true).unwrap_err();
        assert!(empty.contains("listed no open positions"));
        // The partial list: this market is missing from it, and the chain says
        // the account holds it.
        let missing = list_may_carry_a_negative(3, false, 9_000_000, true).unwrap_err();
        assert!(missing.contains("omits the market this order touches"));

        // Both sentences end in the same place: the list cannot establish the
        // negative. Neither claims the account IS isolated — the cap refuses
        // for want of evidence, and says which evidence.
        for why in [empty, missing] {
            assert!(why.contains("incomplete"));
            assert!(why.contains("no market is on isolated margin"));
            assert!(!why.contains("is on isolated margin,"));
        }
    }
}

/// How a perp increase is counted against the value limits.
#[cfg(test)]
mod r12_exposure {
    use super::*;
    use crate::reads::hypercore_margin::MarginAmounts;

    fn amounts(account_value: i64, margin_used: u64) -> MarginAmounts {
        MarginAmounts {
            account_value,
            margin_used,
            gross_position_notional: 0,
            raw_usd: 0,
        }
    }

    /// The position counts by its posted margin (exposure ÷ its own leverage, rounded up), the
    /// account by the margin already posted plus what this order adds; resting orders on other
    /// markets count at full notional, the most margin they could ever take.
    #[test]
    fn posted_margin_counts_the_position_and_the_account_by_margin() {
        // $300 of exposure on this market after the order ($100 held now), 5x.
        let (position, account) = posted_margin(
            20_000_000,
            U256::from(100_000_000u64),
            U256::from(300_000_000u64),
            U256::from(7_000_000u64),
            5,
        )
        .unwrap();
        assert_eq!(position, U256::from(60_000_000u64));
        // 20 posted + (300-100)/5 added + 7 resting elsewhere.
        assert_eq!(account, U256::from(67_000_000u64));
        // Rounded up, never down.
        let (position, _) =
            posted_margin(0, U256::ZERO, U256::from(10_000_001u64), U256::ZERO, 2).unwrap();
        assert_eq!(position, U256::from(5_000_001u64));
        // 1x: margin is the notional.
        let (position, account) =
            posted_margin(0, U256::ZERO, U256::from(12_000_000u64), U256::ZERO, 1).unwrap();
        assert_eq!(
            (position, account),
            (U256::from(12_000_000u64), U256::from(12_000_000u64))
        );
    }

    #[test]
    fn contradictory_reads_refuse_instead_of_guessing() {
        assert!(posted_margin(0, U256::ZERO, U256::from(1u64), U256::ZERO, 0).is_err());
        assert!(posted_margin(0, U256::from(2u64), U256::from(1u64), U256::ZERO, 3).is_err());
        let negative = exposure_from(
            &amounts(-1, 0),
            U256::ZERO,
            U256::from(1u64),
            U256::ZERO,
            1,
            0,
            None,
        )
        .unwrap_err();
        assert_eq!(negative.gap, Gap::NegativeValue);
        // An account holding an isolated position is measured, not refused: its margin is in
        // the summary's margin used and counts toward the account's margin (#158).
        let (_, _, without) = exposure_from(
            &amounts(1_000_000_000, 0),
            U256::ZERO,
            U256::from(20_000_000u64),
            U256::ZERO,
            2,
            0,
            None,
        )
        .unwrap();
        let (_, _, with_isolated) = exposure_from(
            &amounts(1_000_000_000, 4_000_000),
            U256::ZERO,
            U256::from(20_000_000u64),
            U256::ZERO,
            2,
            0,
            None,
        )
        .unwrap();
        assert_eq!(with_isolated, without + U256::from(4_000_000u64));
        // Leverage 0 on a HELD position is a contradiction.
        let held = exposure_from(
            &amounts(5, 0),
            U256::from(1u64),
            U256::from(2u64),
            U256::ZERO,
            0,
            7,
            None,
        )
        .unwrap_err();
        assert_eq!(held.gap, Gap::Unreadable);
        let (value, position, account) = exposure_from(
            &amounts(1_000_000_000, 0),
            U256::ZERO,
            U256::from(20_000_000u64),
            U256::ZERO,
            2,
            0,
            None,
        )
        .unwrap();
        assert_eq!(value, U256::from(1_000_000_000u64));
        assert_eq!(position, U256::from(10_000_000u64));
        assert_eq!(account, U256::from(10_000_000u64));
    }

    #[test]
    fn the_market_split_separates_this_market_from_resting_orders_elsewhere() {
        let metadata = PerpAssetInfo {
            coin: "HYPE".into(),
            marginTableId: 1,
            szDecimals: 2,
            maxLeverage: 10,
            onlyIsolated: false,
        };
        let position = Position {
            szi: -300, // 3.00 HYPE short
            entryNtl: 0,
            isolatedRawUsd: 0,
            leverage: 3,
            isIsolated: false,
        };
        // Mark 40 on the 8-decimal wire.
        let mark = U256::from(4_000_000_000u64);
        let resting = json!([
            {"coin":"HYPE","children":[], "isTrigger":false, "limitPx":"41","sz":"1"},
            {"coin":"BTC","children":[], "isTrigger":false, "limitPx":"100000","sz":"0.001"},
            {"coin":"ETH","children":[], "isTrigger":false, "limitPx":"4000","sz":"1","reduceOnly":true},
        ]);
        let (now, other) = market_split(&metadata, &position, &resting, mark).unwrap();
        assert_eq!(now, U256::from(120_000_000u64)); // 3 × 40
        assert_eq!(other, U256::from(100_000_000u64)); // BTC only; reduce-only excluded
    }

    fn row(status: &str, block: Option<u64>, result: Value) -> crate::indexer::ExecutionRow {
        crate::indexer::ExecutionRow {
            idempotency_key: "k".into(),
            machine: "m".into(),
            initiator: "agent".into(),
            sim_receipt_id: "s".into(),
            tx_hash: None,
            status: status.into(),
            gas_used: None,
            block,
            decoded_events_json: "[]".into(),
            result_json: result.to_string(),
            ts_unix: 0,
            policy_json: None,
        }
    }

    fn deposit(block: u64) -> crate::indexer::ExecutionRow {
        row(
            "success",
            Some(block),
            json!({"core_transfer":{"kind":"deposit","execution":"evm_confirmed"}}),
        )
    }

    fn settled(
        rows: Vec<crate::indexer::ExecutionRow>,
        snapshot: Option<u64>,
        pinned: u64,
    ) -> bool {
        settlement::<()>(Ok(rows), snapshot, pinned).is_ok()
    }

    /// A snapshot at N, a transfer to the account at N+5, a Core read at N+10: the USDC may be on
    /// both sides, so refuse. Once the snapshot is taken after the transfer, it counts once.
    #[test]
    fn a_transfer_to_the_account_settles_only_once_both_sides_are_past_it() {
        let n = 1_000;
        assert!(!settled(vec![deposit(n + 5)], Some(n), n + 10));
        assert!(settled(vec![deposit(n + 5)], Some(n + 10), n + 10));
        assert!(settled(vec![deposit(n + 5)], Some(n + 5), n + 6));
        // The Core read must be past the transfer's block.
        assert!(!settled(vec![deposit(n + 5)], Some(n + 10), n + 5));
        assert!(
            settled(vec![], None, n),
            "no transactions: nothing in flight"
        );
        let refusal = settlement::<()>(Ok(vec![deposit(n + 5)]), Some(n), n + 10).unwrap_err();
        assert_eq!(refusal.gap, Gap::Settling);
    }

    /// A snapshot NEWER than the pinned read could hold a withdrawal credited to the Safe that the
    /// pinned read still shows on the account.
    #[test]
    fn a_snapshot_newer_than_the_pinned_read_refuses() {
        let p = 1_000;
        let err = settlement::<()>(Ok(vec![deposit(p - 1)]), Some(p + 3), p).unwrap_err();
        assert_eq!(err.gap, Gap::Settling);
        // Even with nothing recorded: the two sides are not one moment.
        assert!(!settled(vec![], Some(p + 1), p));
        assert!(settled(vec![deposit(p - 1)], Some(p), p));
        assert!(settled(vec![deposit(p - 1)], Some(p - 1), p));
    }

    /// #158 F1: margin added to an isolated position stays posted to it. Its margin is then at
    /// least what is posted now (isolated equity at the mark) plus what the order adds, not only
    /// the figure its leverage setting implies. Long and short read the same; a position under
    /// water has nothing posted; a cross position is unchanged.
    #[test]
    fn an_isolated_position_counts_the_margin_posted_to_it() {
        // $100 held at the mark, $10 more ordered, 5x: the leverage figure is $22.
        let held = U256::from(100_000_000u64);
        let after = U256::from(110_000_000u64);
        let measure = |raw: Option<i64>, szi: i64| {
            exposure_from(
                &amounts(1_000_000_000, 60_000_000),
                held,
                after,
                U256::ZERO,
                5,
                szi,
                raw,
            )
            .unwrap()
            .1
        };
        assert_eq!(measure(None, 100), U256::from(22_000_000u64));
        // $60 posted on a long entered at $100: rawUsd = 60 - 100.
        assert_eq!(measure(Some(-40_000_000), 100), U256::from(62_000_000u64));
        // The same $60 on a short: rawUsd = 60 + 100.
        assert_eq!(measure(Some(160_000_000), -100), U256::from(62_000_000u64));
        // Posted no more than the leverage figure: the leverage figure stands.
        assert_eq!(measure(Some(-85_000_000), 100), U256::from(22_000_000u64));
        // Under water: nothing posted, the leverage figure stands.
        assert_eq!(measure(Some(-150_000_000), 100), U256::from(22_000_000u64));
        // The account margin is the summary's, isolated or not.
        let account = |raw| {
            exposure_from(
                &amounts(1_000_000_000, 60_000_000),
                held,
                after,
                U256::ZERO,
                5,
                100,
                raw,
            )
            .unwrap()
            .2
        };
        assert_eq!(account(Some(-40_000_000)), account(None));
    }

    /// A market never traded may read leverage 0; with no position there its margin counts at full
    /// notional instead of refusing.
    #[test]
    fn a_never_traded_market_with_leverage_zero_counts_at_full_notional() {
        let (_, position, account) = exposure_from(
            &amounts(1_000_000_000, 5_000_000),
            U256::ZERO,
            U256::from(30_000_000u64),
            U256::ZERO,
            0,
            0,
            None,
        )
        .unwrap();
        assert_eq!(position, U256::from(30_000_000u64));
        assert_eq!(account, U256::from(35_000_000u64));
    }

    /// A broadcast saved as `pending` with no block, later reconciled to `success` by the poller:
    /// the reconcile keeps the receipt block, so the row settles once both sides pass it.
    #[test]
    fn a_reconciled_success_keeps_its_block_and_settles() {
        use crate::broadcast_outcome::ReceiptProbe;
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Mutex::new(
            crate::indexer::IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        );
        let mut pending = row("pending", None, json!({}));
        pending.tx_hash = Some("0xbeef".into());
        store.lock().unwrap().insert_execution(&pending).unwrap();
        let rows = || {
            store
                .lock()
                .unwrap()
                .executions(Some("m"), i64::MIN, u32::MAX)
                .unwrap()
        };
        assert!(!settled(rows(), Some(110), 111), "pending: still settling");
        crate::indexer::event_sync::reconcile_dropped_budget(&store, "m", 10, 1_800, |_| {
            ReceiptProbe::Mined(true, Some(105))
        })
        .unwrap();
        let after = rows();
        assert_eq!(
            (after[0].status.as_str(), after[0].block),
            ("success", Some(105))
        );
        assert!(settled(after, Some(110), 111));
    }

    /// Rows reconciled before the block was kept: the receipt is looked up by hash and the block
    /// recorded; a lookup that finds nothing leaves the row unsettled (fail closed).
    #[tokio::test]
    async fn a_success_without_a_block_is_placed_by_its_receipt_or_refuses() {
        let mut legacy = row("success", None, json!({}));
        legacy.tx_hash = Some("0xbeef".into());
        let mut recorded = vec![];
        let found = fill_receipt_blocks(
            vec![legacy.clone()],
            |hash| async move { (hash == "0xbeef").then_some(105) },
            |key, block| recorded.push((key.to_string(), block)),
        )
        .await;
        assert_eq!(recorded, vec![("k".to_string(), 105)]);
        assert!(settled(found, Some(110), 111));
        let unread = fill_receipt_blocks(vec![legacy], |_| async { None }, |_, _| {}).await;
        assert!(!settled(unread, Some(110), 111));
        // Only blockless successes are looked up.
        let looked = std::cell::Cell::new(0);
        fill_receipt_blocks(
            vec![deposit(5), row("pending", None, json!({}))],
            |_| {
                looked.set(looked.get() + 1);
                async { Some(1) }
            },
            |_, _| {},
        )
        .await;
        assert_eq!(looked.get(), 0);
    }

    fn exposure(value: u64, margin: u64) -> CoreExposure {
        CoreExposure {
            account_value: U256::from(value),
            position_margin_after: U256::from(margin),
            account_margin_after: U256::from(margin),
            protocol: "hyperliquid".into(),
            block: 100,
            block_hash: None,
            dex_count: 2,
            declared_dexes: vec![(0, String::new())],
            conversion_price: U256::from(1_000_000u64),
            block_timestamp: 0,
            info: String::new(),
            spot: false,
        }
    }

    /// The wiring `gather_facts` runs: the Safe's snapshot value gains the
    /// account exactly once, the position is its margin; settling or an
    /// unread account leaves the value unknown with the matching reason.
    #[test]
    fn the_account_joins_the_safe_value_once_or_leaves_it_unknown() {
        use crate::portfolio::Signed;
        let nav = Some(Signed::credit(U256::from(10_000_000_000u64)));
        let gross = Some(U256::from(200_000_000u64));
        let ok = count_into_safe::<()>(
            Some(Ok(exposure(1_000_000_000, 40_000_000))),
            || Ok(vec![deposit(99)]),
            Some(100),
            nav,
            gross,
        );
        assert_eq!(ok.reason, None);
        assert_eq!(ok.nav, Some(Signed::credit(U256::from(11_000_000_000u64))));
        assert_eq!(ok.position_after, Some(U256::from(40_000_000u64)));
        // A transfer in the read's own block: still settling.
        let settling = count_into_safe::<()>(
            Some(Ok(exposure(1_000_000_000, 40_000_000))),
            || Ok(vec![deposit(100)]),
            Some(100),
            nav,
            gross,
        );
        assert_eq!(settling.reason, Some(SETTLING_REASON));
        assert_eq!(settling.nav, None);
        assert!(matches!(&settling.exposure, Some(Err(g)) if g.gap == Gap::Settling));
        // The ledger could not be read: unknown, never counted.
        let unread = count_into_safe::<&str>(
            Some(Ok(exposure(1_000_000_000, 40_000_000))),
            || Err("locked"),
            Some(100),
            nav,
            gross,
        );
        assert_eq!((unread.reason, unread.nav), (Some(NAV_REASON), None));
        // The account itself was not established; a close or cancel.
        for e in [Some(Err(ExposureGap::new(Gap::NegativeValue, "x"))), None] {
            let c = count_into_safe::<()>(e, || panic!("not read"), Some(100), nav, gross);
            let want = if c.exposure.is_some() {
                Gap::NegativeValue.sentence()
            } else {
                NAV_REASON
            };
            assert_eq!(
                (c.reason, c.nav, c.position_after),
                (Some(want), None, gross)
            );
        }
        // No snapshot value: the sum is unknown, not the account alone.
        let no_nav = count_into_safe::<()>(
            Some(Ok(exposure(1_000_000_000, 40_000_000))),
            || Ok(vec![]),
            None,
            None,
            gross,
        );
        assert_eq!(no_nav.nav, None);
    }

    /// Every input the check cannot establish refuses.
    #[test]
    fn every_unknown_input_of_the_settlement_check_refuses() {
        let n = 1_000;
        // The ledger could not be read.
        let unreadable = settlement::<&str>(Err("locked"), Some(n), n + 10).unwrap_err();
        assert_eq!(unreadable.gap, Gap::Unreadable);
        // No snapshot: cannot show the Safe no longer counts the transfer.
        assert!(!settled(vec![deposit(n - 5)], None, n + 10));
        // A success with no block.
        assert!(!settled(
            vec![row(
                "success",
                None,
                json!({"core_transfer":{"kind":"deposit"}})
            )],
            Some(n),
            n + 10
        ));
        // Unresolved or unknown outcomes, whatever the row says it was.
        for status in [
            "pending",
            "dropped",
            "unknown_broadcast",
            "some_new_status",
            "",
        ] {
            assert!(
                !settled(vec![row(status, Some(n - 5), json!({}))], Some(n), n + 10),
                "{status}"
            );
        }
        // A result recorded before reconciliation may not name the transfer:
        // every recent success is asked the same question, marker or not.
        for result in [
            json!({}),
            json!(null),
            json!({"core_order":{}}),
            json!({"core_transfer":{"kind":"withdraw_to_evm"}}),
        ] {
            assert!(!settled(
                vec![row("success", Some(n + 5), result.clone())],
                Some(n),
                n + 10
            ));
            assert!(settled(
                vec![row("success", Some(n + 5), result)],
                Some(n + 10),
                n + 10
            ));
        }
        let mut garbled = deposit(n + 5);
        garbled.result_json = "not json".into();
        assert!(!settled(vec![garbled], Some(n), n + 10));
        // No time window: an old row is still judged, never skipped.
        let mut old = deposit(n + 5);
        old.ts_unix = 0;
        assert!(!settled(vec![old], Some(n), n + 10));
        // One unsettled row among settled ones refuses.
        assert!(!settled(
            vec![deposit(n - 50), deposit(n + 5)],
            Some(n),
            n + 10
        ));
        // Terminal outcomes that moved nothing never block.
        assert!(settled(
            vec![
                row("reverted", Some(n + 5), json!({})),
                row("lost", None, json!({}))
            ],
            Some(n),
            n + 10
        ));
    }
}

#[cfg(test)]
mod info_https_tests {
    use super::info_https_only;

    /// Both sides pinned without depending on how the test itself was built: a release build
    /// never reads Core Info over http, a test build reads only a loopback stand-in over http.
    #[test]
    fn a_core_info_read_uses_http_only_for_a_loopback_stand_in_in_a_test_build() {
        for stand_in in [
            "http://127.0.0.1:18700/info",
            "http://localhost:9/info",
            "http://[::1]:9/info",
        ] {
            assert!(info_https_only(stand_in, false), "release: {stand_in}");
            assert!(!info_https_only(stand_in, true), "test build: {stand_in}");
        }
        for elsewhere in [
            "http://api.hyperliquid.xyz/info",
            "http://10.0.0.5:18703/info",
            "http://127.0.0.1.evil.example/info",
        ] {
            assert!(info_https_only(elsewhere, false), "{elsewhere}");
            assert!(info_https_only(elsewhere, true), "{elsewhere}");
        }
        assert!(info_https_only("https://api.hyperliquid.xyz/info", false));
        assert!(info_https_only("https://api.hyperliquid.xyz/info", true));
    }
}
