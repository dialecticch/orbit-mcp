//! Last-good oracle prices for display only. Never added to NAV or policy values.
use super::humanize_u256;
use alloy::primitives::{Address, U256};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub chain: String,
    pub safe: Address,
    pub module: Address,
    pub token: Address,
    pub currency: Address,
    pub token_decimals: u8,
    pub currency_decimals: u8,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedPrice {
    pub identity: Identity,
    pub raw: U256,
    pub block: u64,
    pub observed_unix: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndicativeValue {
    pub amount: String,
    pub price: VerifiedPrice,
    pub age_seconds: i64,
    pub source: String,
}
impl VerifiedPrice {
    pub fn indicative(
        &self,
        identity: &Identity,
        quantity: U256,
        block: u64,
        now: i64,
    ) -> Option<IndicativeValue> {
        if &self.identity != identity
            || self.raw.is_zero()
            || self.block > block
            || self.observed_unix > now
        {
            return None;
        }
        let scale = U256::from(10).checked_pow(U256::from(identity.token_decimals))?;
        let value = quantity.checked_mul(self.raw)?.checked_div(scale)?;
        Some(IndicativeValue {
            amount: humanize_u256(value, identity.currency_decimals),
            price: self.clone(),
            age_seconds: now.checked_sub(self.observed_unix)?,
            source: "last_good_module_oracle_display_only".into(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn identity() -> Identity {
        Identity {
            chain: "base".into(),
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            token: Address::repeat_byte(3),
            currency: Address::ZERO,
            token_decimals: 6,
            currency_decimals: 8,
        }
    }
    #[test]
    fn reprices_current_units_only_with_exact_identity_and_reports_original_age() {
        let id = identity();
        let price = VerifiedPrice {
            identity: id.clone(),
            raw: U256::from(200_000_000),
            block: 10,
            observed_unix: 100,
        };
        let shown = price
            .indicative(&id, U256::from(3_000_000), 11, 160)
            .unwrap();
        assert_eq!(shown.amount, "6.00");
        assert_eq!(shown.age_seconds, 60);
        assert_eq!(shown.price.block, 10);
        let mut changed = id.clone();
        changed.currency = Address::repeat_byte(4);
        assert!(price.indicative(&changed, U256::from(3), 11, 160).is_none());
        changed = id.clone();
        changed.safe = Address::repeat_byte(4);
        assert!(price.indicative(&changed, U256::from(3), 11, 160).is_none());
        changed = id.clone();
        changed.chain = "mainnet".into();
        assert!(price.indicative(&changed, U256::from(3), 11, 160).is_none());
        assert!(price.indicative(&id, U256::from(3), 9, 160).is_none());
        assert!(price.indicative(&id, U256::from(3), 11, 99).is_none());
        assert!(price.indicative(&id, U256::MAX, 11, 160).is_none());
    }
}
