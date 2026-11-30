//! A refusal that hit one of the module's limits states the user's real values, read when it was
//! refused: the wait set and how long is left, the loss limit and the estimated loss, the expected
//! return and its minimum. Every number comes from the module, the chain or the quote the request
//! was built from.

use alloy::{
    eips::BlockNumberOrTag,
    primitives::{Address, B256, U256},
    providers::Provider,
    rpc::types::Filter,
    sol_types::SolEvent,
};

use super::PipelineCtx;
use crate::chain::module::{IERC20, IMakinaXModule};
use crate::refusals::{Leg, LimitHit, LimitKind, Refusal};
use crate::settings::MachineConfig;
use crate::writes::{CallSpec, DecodedError};

/// Blocks sampled to learn the chain's own block pace before a log read.
const PACE_SAMPLE_BLOCKS: u64 = 100;

/// Which limit a decoded module error names, if it names one Orbit words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    Wait,
    Loss,
    ReturnBelowMinimum,
}

pub(crate) fn hit_for(err: &DecodedError) -> Option<Hit> {
    match err.code.as_str() {
        "max_value_loss_exceeded" => Some(Hit::Loss),
        "amount_out_too_low" => Some(Hit::ReturnBelowMinimum),
        // The cooldown, once Orbit decodes it as itself.
        "ongoing_cooldown" => Some(Hit::Wait),
        _ if err
            .selector
            .eq_ignore_ascii_case(&crate::refusals::ongoing_cooldown_selector()) =>
        {
            Some(Hit::Wait)
        }
        _ => None,
    }
}

/// When the exchange's revert (`swap_failed`) was worded as the swap's minimum, the top-level
/// error code names it (`return_below_minimum`). Only on evidence: the refusal is
/// `return_below_minimum` and carries both values it was judged on (`limit.expected_out_raw` and
/// `limit.min_output_amount_raw`); otherwise `swap_failed` stays. The module's own
/// `amount_out_too_low` is never renamed. The selector and raw revert stay as the evidence.
pub(crate) fn name_the_limit(err: &mut DecodedError, refusal: Option<&Refusal>) {
    let has = |l: &serde_json::Value, k: &str| l[k].as_str().is_some_and(|v| !v.is_empty());
    let evidenced = refusal.is_some_and(|r| {
        r.code == crate::refusals::RETURN_BELOW_MINIMUM
            && r.limit
                .as_ref()
                .is_some_and(|l| has(l, "expected_out_raw") && has(l, "min_output_amount_raw"))
    });
    if err.code == "swap_failed" && evidenced {
        err.code = crate::refusals::RETURN_BELOW_MINIMUM.to_string();
    }
}

/// The limit kind a call is governed by, from its shape and leg.
pub(crate) fn kind_for(call: &CallSpec, leg: Leg) -> Option<LimitKind> {
    match call {
        CallSpec::Swap { .. } => Some(LimitKind::Trade),
        CallSpec::Bridge { .. } => Some(LimitKind::Network),
        CallSpec::ManagePosition { .. } => match leg {
            Leg::In => Some(LimitKind::PositionIn),
            Leg::Out => Some(LimitKind::PositionOut),
            // Which loss limit applies depends on the direction.
            Leg::Other => None,
        },
        _ => None,
    }
}

/// The refusal that states the limit a failed simulation hit, or `None`
/// when the error names no limit or its values could not be read (the
/// plain refusal then stands).
pub(crate) async fn limit_refusal(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    err: Option<&DecodedError>,
) -> Option<Refusal> {
    let err = err?;
    let hit = match hit_for(err) {
        Some(hit) => hit,
        // A swap whose minimum is at or above the return its own quote expected is a minimum
        // refusal, whoever checked it first: no room was left for any price movement.
        None if err.code == "swap_failed" && floor_leaves_no_room(ctx, machine, call) => {
            Hit::ReturnBelowMinimum
        }
        None => return None,
    };
    let leg = super::failed_step_facts(ctx, machine, call).2;
    let kind = match (hit, kind_for(call, leg)) {
        (_, Some(k)) => k,
        // The wait between changes is one setting whichever way it moves.
        (Hit::Wait, None) if matches!(call, CallSpec::ManagePosition { .. }) => {
            LimitKind::PositionIn
        }
        _ => return None,
    };
    let provider = ctx.providers.get(&cfg.chain).ok()?;
    let module = IMakinaXModule::new(cfg.module, provider);
    let u64_of = |v: U256| u64::try_from(v).unwrap_or(u64::MAX);
    let hit = match hit {
        Hit::Wait => {
            let wait_s = u64_of(match kind {
                LimitKind::Trade => module.swapCooldownDuration().call().await.ok()?,
                LimitKind::PositionIn | LimitKind::PositionOut => {
                    module.instrCooldownDuration().call().await.ok()?
                }
                LimitKind::Network => module.bridgeCooldownDuration().call().await.ok()?,
            });
            let left_s = match kind {
                LimitKind::Trade => {
                    wait_left(
                        provider,
                        cfg.module,
                        IMakinaXModule::Swap::SIGNATURE_HASH,
                        None,
                        wait_s,
                    )
                    .await
                }
                LimitKind::PositionIn | LimitKind::PositionOut => {
                    let pid = position_id(ctx, machine, call)?;
                    wait_left(
                        provider,
                        cfg.module,
                        IMakinaXModule::PositionManaged::SIGNATURE_HASH,
                        Some(pid),
                        wait_s,
                    )
                    .await
                }
                // The module records no event for a guarded send.
                LimitKind::Network => None,
            };
            LimitHit::Wait {
                kind,
                wait_s,
                left_s,
            }
        }
        Hit::Loss => {
            let limit_bps = u64_of(match (kind, call) {
                (LimitKind::Trade, _) => module.maxSwapLossBps().call().await.ok()?,
                (LimitKind::PositionIn, _) => {
                    module.maxPositionIncreaseLossBps().call().await.ok()?
                }
                (LimitKind::PositionOut, _) => {
                    module.maxPositionDecreaseLossBps().call().await.ok()?
                }
                (LimitKind::Network, CallSpec::Bridge { order }) => module
                    .getMaxBridgeLossBps(order.bridge_id)
                    .call()
                    .await
                    .ok()?,
                (LimitKind::Network, _) => return None,
            });
            let estimated_bps = match swap_quote(ctx, machine, call) {
                Some(q) => estimated_swap_loss_bps(provider, cfg.module, &q).await,
                None => None,
            };
            LimitHit::Loss {
                kind,
                limit_bps,
                estimated_bps,
            }
        }
        Hit::ReturnBelowMinimum => {
            let CallSpec::Swap {
                order: Some(order), ..
            } = call
            else {
                return None;
            };
            let q = swap_quote(ctx, machine, call)?;
            let minimum: U256 = order.min_output_amount.parse().ok()?;
            let decimals = IERC20::new(q.output_token, provider)
                .decimals()
                .call()
                .await
                .ok()?;
            let symbol = crate::chain::chain_id_for(&cfg.chain).and_then(|id| {
                crate::erc20_allowlist::known_tokens(id)
                    .into_iter()
                    .find(|(a, _)| *a == q.output_token)
                    .map(|(_, s)| s)
            });
            let words = |raw: U256| {
                let n = crate::portfolio::humanize_u256(raw, decimals);
                match symbol {
                    Some(s) => format!("{n} {s}"),
                    None => n,
                }
            };
            LimitHit::ReturnBelowMinimum {
                expected_raw: q.expected_out.to_string(),
                minimum_raw: minimum.to_string(),
                expected_words: words(q.expected_out),
                minimum_words: words(minimum),
            }
        }
    };
    Some(crate::refusals::for_limit(&hit))
}

/// The swap's minimum is at or above what its quote expected it to return (a zero slippage
/// allowance, or less).
fn floor_leaves_no_room(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> bool {
    let CallSpec::Swap {
        order: Some(order), ..
    } = call
    else {
        return false;
    };
    let Ok(minimum) = order.min_output_amount.parse::<U256>() else {
        return false;
    };
    swap_quote(ctx, machine, call).is_some_and(|q| floor_at_or_above(minimum, q.expected_out))
}

/// The floor leaves no room below the expected return.
pub(crate) fn floor_at_or_above(minimum: U256, expected: U256) -> bool {
    !expected.is_zero() && minimum >= expected
}

/// The quote a resolved swap order was built from (same router calldata),
/// whatever its age: only its expected return is read, never sent.
fn swap_quote(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> Option<crate::quotes::Quote> {
    let CallSpec::Swap {
        order: Some(order), ..
    } = call
    else {
        return None;
    };
    let data = alloy::primitives::hex::decode(order.data.trim_start_matches("0x")).ok()?;
    ctx.quotes.find_by_calldata(machine, &data)
}

fn position_id(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> Option<U256> {
    let CallSpec::ManagePosition { mgmt_action, .. } = call else {
        return None;
    };
    let lib = ctx.lib(machine).ok()?;
    let action = lib.get(mgmt_action).ok()?;
    action.instruction.position_id.to_string().parse().ok()
}

/// The swap's loss as the module values it: the input's value less the
/// expected return's value, over the input's value, rounded up.
async fn estimated_swap_loss_bps(
    provider: &crate::chain::RootProvider,
    module: Address,
    q: &crate::quotes::Quote,
) -> Option<u64> {
    let (acct, _) = super::ccy_context(provider, module).await.ok()?;
    let dec_in = IERC20::new(q.input_token, provider)
        .decimals()
        .call()
        .await
        .ok()?;
    let dec_out = IERC20::new(q.output_token, provider)
        .decimals()
        .call()
        .await
        .ok()?;
    let value_in = super::price_token(
        provider,
        module,
        acct,
        q.input_token,
        q.input_amount,
        dec_in,
    )
    .await?;
    let value_out = super::price_token(
        provider,
        module,
        acct,
        q.output_token,
        q.expected_out,
        dec_out,
    )
    .await?;
    loss_bps(value_in, value_out)
}

/// `(in − out) / in` in basis points, rounded up; 0 when nothing is lost.
pub(crate) fn loss_bps(value_in: U256, value_out: U256) -> Option<u64> {
    if value_in.is_zero() {
        return None;
    }
    let lost = value_in.saturating_sub(value_out);
    let bps = (lost * U256::from(10_000u64)).div_ceil(value_in);
    u64::try_from(bps).ok()
}

/// How long is left of the module's swap wait (`wait_s`) after its last swap, from its `Swap`
/// events read over the blocks that span the wait at the chain's own pace. `None` when none is
/// running or it cannot be read.
pub(crate) async fn swap_wait_left(
    provider: &crate::chain::RootProvider,
    module: Address,
    wait_s: u64,
) -> Option<u64> {
    wait_left(
        provider,
        module,
        IMakinaXModule::Swap::SIGNATURE_HASH,
        None,
        wait_s,
    )
    .await
}

async fn wait_left(
    provider: &crate::chain::RootProvider,
    module: Address,
    event: B256,
    position_id: Option<U256>,
    wait_s: u64,
) -> Option<u64> {
    if wait_s == 0 {
        return None;
    }
    let head = provider
        .get_block_by_number(BlockNumberOrTag::Latest)
        .await
        .ok()??;
    let (h, now) = (head.header.number, head.header.timestamp);
    let back = PACE_SAMPLE_BLOCKS.min(h);
    if back == 0 {
        return None;
    }
    let older = provider
        .get_block_by_number(BlockNumberOrTag::Number(h - back))
        .await
        .ok()??;
    let span = now.saturating_sub(older.header.timestamp).max(1);
    let blocks = (wait_s.saturating_mul(back)).div_ceil(span) + 1;
    let mut filter = Filter::new()
        .address(module)
        .from_block(h.saturating_sub(blocks))
        .to_block(h)
        .event_signature(event);
    if let Some(pid) = position_id {
        // PositionManaged(withValuation, withAccountingChecks, positionId):
        // only a guarded change starts the wait.
        filter = filter
            .topic2(B256::from(U256::from(1u8)))
            .topic3(B256::from(pid));
    }
    let logs = provider.get_logs(&filter).await.ok()?;
    let last = logs.iter().filter_map(|l| l.block_number).max()?;
    let at = match logs
        .iter()
        .find(|l| l.block_number == Some(last))
        .and_then(|l| l.block_timestamp)
    {
        Some(t) => t,
        None => {
            provider
                .get_block_by_number(BlockNumberOrTag::Number(last))
                .await
                .ok()??
                .header
                .timestamp
        }
    };
    left_of(wait_s, now, at)
}

/// The wait less the time since `at`; `None` once it has passed.
pub(crate) fn left_of(wait_s: u64, now: u64, at: u64) -> Option<u64> {
    let elapsed = now.saturating_sub(at);
    (elapsed < wait_s).then(|| wait_s - elapsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(code: &str, selector: &str) -> DecodedError {
        DecodedError {
            code: code.into(),
            selector: selector.into(),
            explanation: String::new(),
            remediation: None,
            raw: selector.into(),
            known: false,
            details: None,
        }
    }

    #[test]
    fn the_three_limits_are_recognised_by_their_module_errors() {
        let cooldown = crate::refusals::ongoing_cooldown_selector();
        assert_eq!(cooldown.len(), 10);
        assert_eq!(hit_for(&decoded("unknown", &cooldown)), Some(Hit::Wait));
        assert_eq!(
            hit_for(&decoded(
                "unknown",
                &cooldown.to_uppercase().replace("0X", "0x")
            )),
            Some(Hit::Wait)
        );
        assert_eq!(
            hit_for(&decoded("max_value_loss_exceeded", "0x01020304")),
            Some(Hit::Loss)
        );
        assert_eq!(
            hit_for(&decoded("amount_out_too_low", "0x01020304")),
            Some(Hit::ReturnBelowMinimum)
        );
        assert_eq!(hit_for(&decoded("unknown", "0xdeadbeef")), None);
        assert_eq!(hit_for(&decoded("price_feed_stale", "0x01020304")), None);
    }

    #[test]
    fn a_call_names_the_limit_kind_by_its_shape_and_leg() {
        let swap = CallSpec::Swap {
            quote_id: None,
            order: None,
        };
        assert_eq!(kind_for(&swap, Leg::Other), Some(LimitKind::Trade));
        let manage = CallSpec::ManagePosition {
            mgmt_action: "a.b".into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        assert_eq!(kind_for(&manage, Leg::In), Some(LimitKind::PositionIn));
        assert_eq!(kind_for(&manage, Leg::Out), Some(LimitKind::PositionOut));
        assert_eq!(kind_for(&manage, Leg::Other), None);
        let raw = CallSpec::Raw {
            to: "0x".into(),
            data: "0x".into(),
            value: None,
        };
        assert_eq!(kind_for(&raw, Leg::Other), None);
    }

    /// The cooldown is a wait whether makinax decoded it or Orbit did.
    #[test]
    fn the_decoded_cooldown_is_a_wait() {
        assert_eq!(
            hit_for(&decoded("ongoing_cooldown", "0x5c418636")),
            Some(Hit::Wait)
        );
    }

    /// When the worded refusal is the minimum, the top-level error code says so too; the selector
    /// stays as evidence.
    #[test]
    fn the_minimum_refusal_names_the_top_level_code() {
        let minimum = crate::refusals::for_limit(&LimitHit::ReturnBelowMinimum {
            expected_raw: "356683".into(),
            minimum_raw: "356683".into(),
            expected_words: "0.356683 USDC".into(),
            minimum_words: "0.356683 USDC".into(),
        });
        let mut err = decoded("swap_failed", "0x81ceff30");
        name_the_limit(&mut err, Some(&minimum));
        assert_eq!(err.code, crate::refusals::RETURN_BELOW_MINIMUM);
        assert_eq!(err.selector, "0x81ceff30");
        // A real swap failure keeps its code.
        let mut real = decoded("swap_failed", "0x81ceff30");
        name_the_limit(&mut real, None);
        assert_eq!(real.code, "swap_failed");
        // Another limit's refusal doesn't rename the error.
        let wait = crate::refusals::for_limit(&LimitHit::Wait {
            kind: LimitKind::Trade,
            wait_s: 600,
            left_s: Some(60),
        });
        let mut waited = decoded("swap_failed", "0x81ceff30");
        name_the_limit(&mut waited, Some(&wait));
        assert_eq!(waited.code, "swap_failed");
        // The module's own code is already specific: unchanged.
        let mut module = decoded("amount_out_too_low", "0x01020304");
        name_the_limit(&mut module, Some(&minimum));
        assert_eq!(module.code, "amount_out_too_low");
        assert_eq!(module.selector, "0x01020304");
        // A minimum refusal without the values it was judged on is not
        // evidence: the exchange's code stays.
        let bare = Refusal {
            limit: None,
            ..minimum.clone()
        };
        let mut unproven = decoded("swap_failed", "0x81ceff30");
        name_the_limit(&mut unproven, Some(&bare));
        assert_eq!(unproven.code, "swap_failed");
        let half = Refusal {
            limit: Some(serde_json::json!({"expected_out_raw": "356683"})),
            ..minimum.clone()
        };
        let mut unproven = decoded("swap_failed", "0x81ceff30");
        name_the_limit(&mut unproven, Some(&half));
        assert_eq!(unproven.code, "swap_failed");
    }

    /// A minimum equal to the quote's expected return leaves no room.
    #[test]
    fn a_floor_at_the_expected_return_leaves_no_room() {
        let expected = U256::from(352_448u64);
        assert!(floor_at_or_above(expected, expected));
        assert!(floor_at_or_above(expected + U256::from(1u8), expected));
        assert!(!floor_at_or_above(U256::from(350_686u64), expected));
        assert!(!floor_at_or_above(U256::ZERO, U256::ZERO));
    }

    #[test]
    fn time_left_is_the_wait_less_the_time_since_the_last_action() {
        assert_eq!(left_of(600, 1_000, 760), Some(360));
        assert_eq!(left_of(600, 1_000, 400), None);
        assert_eq!(left_of(600, 1_000, 401), Some(1));
    }

    #[test]
    fn the_loss_estimate_rounds_up_and_never_goes_below_zero() {
        assert_eq!(
            loss_bps(U256::from(10_000u64), U256::from(9_880u64)),
            Some(120)
        );
        assert_eq!(loss_bps(U256::from(3u64), U256::from(2u64)), Some(3_334));
        assert_eq!(loss_bps(U256::from(100u64), U256::from(101u64)), Some(0));
        assert_eq!(loss_bps(U256::ZERO, U256::from(1u64)), None);
    }
}
