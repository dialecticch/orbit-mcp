//! How much still fits under a limit: the one calculation behind the amount limits.
//!
//! The check of an action refuses what doesn't [`fits`]; whoever shows what is left shows the same
//! room. Everything is in the smallest unit of one currency, and shares are rounded down.
use alloy::primitives::U256;

/// What is left of `limit` after `used`. `None`: it is already passed, so nothing fits, not even
/// an action worth zero.
pub fn left(limit: U256, used: U256) -> Option<U256> {
    limit.checked_sub(used)
}

/// Whether `amount` fits into `room`. Exactly the room still fits.
pub fn fits(amount: U256, room: Option<U256>) -> bool {
    room.is_some_and(|r| amount <= r)
}

/// `pct` percent of `total`, rounded down. A value above it is above the share, and one equal to it
/// isn't: `value * 100 > total * pct` for whole numbers.
pub fn share(total: U256, pct: u64) -> U256 {
    let (hundred, pct) = (U256::from(100u64), U256::from(pct));
    // In two parts, so that a large total doesn't overflow.
    let (whole, rest) = total.div_rem(hundred);
    whole
        .saturating_mul(pct)
        .saturating_add(rest * pct / hundred)
}

#[cfg(test)]
#[path = "room_tests.rs"]
mod tests;
