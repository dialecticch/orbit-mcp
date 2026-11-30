//! Bounded exact-input acquisition of a Safe's wrapped-native shortfall.
//! The route spends canonical USDC only, leaves output in the Safe, and must
//! still pass the normal swap simulation, policy and reviewed fee gates.
use crate::{pipeline::PipelineCtx, writes::CallSpec};
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversion {
    pub quote_id: String,
    pub input_token: Address,
    pub input_amount_raw: U256,
    pub output_token: Address,
    pub required_output_raw: U256,
    pub minimum_output_raw: U256,
    pub expected_output_raw: U256,
    pub expires_at: i64,
    pub call: CallSpec,
}
fn ceil_mul_div(a: U256, b: U256, d: U256) -> Result<U256, String> {
    if d.is_zero() {
        return Err("Conversion price is zero".into());
    }
    let value = a
        .checked_mul(b)
        .ok_or("Conversion amount is out of range")?;
    let quotient = value / d;
    quotient
        .checked_add(if value % d == U256::ZERO {
            U256::ZERO
        } else {
            U256::from(1)
        })
        .ok_or("Conversion amount is out of range".into())
}
fn acceptable(need: U256, quote: &crate::quotes::Quote) -> bool {
    !quote.input_amount.is_zero()
        && quote.min_out >= need
        && quote.expected_out <= need.saturating_mul(U256::from(102)) / U256::from(100)
        && quote
            .price_impact_pct
            .is_some_and(|impact| impact.is_finite() && impact <= 1.0)
}
/// None means this deliberately bounded funding route is unsupported or the
/// known source balance is insufficient. Unavailable price/RPC/quote evidence
/// is an error, never permission to silently choose another funding source.
pub async fn prepare(
    ctx: &PipelineCtx,
    machine: &str,
    wrapped: Address,
    shortfall: U256,
) -> Result<Option<Conversion>, String> {
    if shortfall.is_zero() {
        return Ok(None);
    }
    let cfg = ctx.cfg(machine).map_err(|_| "Funding Safe unavailable")?;
    let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or("Funding chain unavailable")?;
    let (Some(usdc), Some(canonical_wrapped)) = (
        crate::chain::assets::usdc_for(chain_id),
        crate::weth::weth_for(chain_id),
    ) else {
        return Ok(None);
    };
    if wrapped != canonical_wrapped || cfg.swappers.is_empty() {
        return Ok(None);
    }
    let provider = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "Funding RPC unavailable")?;
    if provider
        .get_chain_id()
        .await
        .map_err(|_| "Funding chain identity unavailable")?
        != chain_id
    {
        return Err("Funding chain mismatch".into());
    }
    let token = crate::chain::module::IERC20::new(usdc, provider);
    if token
        .decimals()
        .call()
        .await
        .map_err(|_| "USDC decimals unavailable")?
        != 6
    {
        return Err("Canonical USDC decimals mismatch".into());
    }
    let balance = token
        .balanceOf(cfg.safe)
        .call()
        .await
        .map_err(|_| "Safe USDC balance unavailable")?;
    if balance.is_zero() {
        return Ok(None);
    }
    let mut prices = Vec::new();
    for address in [wrapped, usdc] {
        let price = crate::reads::oracle::read_price(provider, cfg.module, address, None)
            .await
            .map_err(|_| "Funding oracle price unavailable")?;
        if !price.registered {
            return Ok(None);
        }
        prices.push(
            price
                .price
                .and_then(|v| v.parse::<U256>().ok())
                .filter(|v| !v.is_zero())
                .ok_or("Funding oracle price unavailable")?,
        );
    }
    // Reference prices are 18-decimal per whole token; USDC has six decimals,
    // wrapped native eighteen. A 0.5% input buffer covers the quoted slippage.
    let denominator = prices[1]
        .checked_mul(U256::from(10u64.pow(12)))
        .ok_or("Funding price out of range")?;
    let oracle_input = ceil_mul_div(shortfall, prices[0], denominator)?;
    let mut amount = ceil_mul_div(oracle_input, U256::from(10_000), U256::from(9_950))?;
    let maximum = ceil_mul_div(oracle_input, U256::from(102), U256::from(100))?;
    for _ in 0..3 {
        // Never turn a gas shortfall into an instruction to sweep the Safe.
        if amount.is_zero() || amount >= balance || amount > maximum {
            return Ok(None);
        }
        let req = crate::quotes::QuoteRequest {
            chain: &cfg.chain,
            input_token: usdc,
            output_token: wrapped,
            input_amount: amount,
            slippage_bps: 50,
            module: cfg.module,
        };
        let (quote, _) = crate::quotes::best_quote(&ctx.adapters, &req)
            .await
            .map_err(|_| "Funding swap quote unavailable")?;
        if quote.input_token != usdc
            || quote.output_token != wrapped
            || quote.input_amount != amount
        {
            return Err("Funding quote identity mismatch".into());
        }
        if acceptable(shortfall, &quote) {
            if !cfg.swappers.contains_key(quote.adapter) {
                return Ok(None);
            }
            let id = ctx.quotes.put(machine, quote.clone());
            let call = CallSpec::Swap {
                quote_id: Some(id.clone()),
                order: None,
            };
            // Authoritative current module target verification; no auto config.
            crate::pipeline::resolve_call(ctx, machine, cfg, &call)
                .await
                .map_err(|_| "Funding swap route could not be verified")?;
            return Ok(Some(Conversion {
                quote_id: id,
                input_token: usdc,
                input_amount_raw: amount,
                output_token: wrapped,
                required_output_raw: shortfall,
                minimum_output_raw: quote.min_out,
                expected_output_raw: quote.expected_out,
                expires_at: chrono::Utc::now().timestamp()
                    + ctx.settings.mcp.quote_ttl_s.min(quote.valid_hint_s) as i64,
                call,
            }));
        }
        if quote.min_out.is_zero() || quote.min_out >= shortfall {
            return Ok(None);
        }
        amount = ceil_mul_div(amount, shortfall, quote.min_out)?;
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortfall_input_rounds_up_without_floating_point_or_overflow() {
        let need = U256::from(1_000_000_000_000_000u64);
        let eth = U256::from(3_000) * U256::from(10u64.pow(18));
        let dollar = U256::from(10u64.pow(18));
        assert_eq!(
            ceil_mul_div(need, eth, dollar * U256::from(10u64.pow(12))).unwrap(),
            U256::from(3_000_000)
        );
        assert_eq!(
            ceil_mul_div(U256::from(1), U256::from(1), U256::from(2)).unwrap(),
            U256::from(1)
        );
        assert!(ceil_mul_div(U256::MAX, U256::from(2), U256::from(1)).is_err());
        assert!(ceil_mul_div(U256::from(1), U256::from(1), U256::ZERO).is_err());
    }
    #[test]
    fn funding_quote_cannot_underfill_or_hide_large_excess_or_unknown_impact() {
        let mut q = crate::quotes::Quote {
            adapter: "test",
            input_token: Address::repeat_byte(1),
            output_token: Address::repeat_byte(2),
            input_amount: U256::from(10),
            expected_out: U256::from(101),
            min_out: U256::from(100),
            data: Default::default(),
            execution_target: Address::repeat_byte(3),
            approval_target: Address::repeat_byte(3),
            price_impact_pct: Some(0.5),
            valid_hint_s: 30,
            slippage_bps: 50,
        };
        assert!(acceptable(U256::from(100), &q));
        q.min_out = U256::from(99);
        assert!(!acceptable(U256::from(100), &q));
        q.min_out = U256::from(100);
        q.expected_out = U256::from(103);
        assert!(!acceptable(U256::from(100), &q));
        q.expected_out = U256::from(101);
        q.price_impact_pct = None;
        assert!(!acceptable(U256::from(100), &q));
    }
}
