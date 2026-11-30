//! Signed accounting amounts: a `U256` magnitude plus a sign, with zero never negative.
//!
//! Supports summing a deployment's positions, flooring a deployment at zero, and
//! keeping a negative net visible while it contributes 0 to the protocol aggregate.
//! Serializes as a signed decimal integer string (`"-7303386"`); `u128` has no
//! `serde_json::Value` arm and f64 is unsuitable for money.

use alloy::primitives::U256;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Error, Result};

/// A signed amount in some currency's raw units. Credit positive, debt
/// negative.
///
/// Construct through the constructors: the invariant `abs == 0 ⇒ !negative`
/// is what makes `PartialEq` mean what it says (there is exactly one zero).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signed {
    negative: bool,
    abs: U256,
}

impl Signed {
    pub const ZERO: Self = Self {
        negative: false,
        abs: U256::ZERO,
    };

    /// A credit contribution.
    pub fn credit(abs: U256) -> Self {
        Self {
            negative: false,
            abs,
        }
    }

    /// A debt contribution (negative exposure). Zero debt is still zero.
    pub fn debt(abs: U256) -> Self {
        Self {
            negative: !abs.is_zero(),
            abs,
        }
    }

    /// `credit − debt`. The same arithmetic `nav_string` renders.
    pub fn from_credit_debt(credit: U256, debt: U256) -> Self {
        if debt <= credit {
            Self::credit(credit - debt)
        } else {
            Self::debt(debt - credit)
        }
    }

    /// Signed by a caller that already knows which side it is on — the
    /// `is_debt` flag every position carries.
    pub fn with_is_debt(abs: U256, is_debt: bool) -> Self {
        if is_debt {
            Self::debt(abs)
        } else {
            Self::credit(abs)
        }
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }
    pub fn is_zero(&self) -> bool {
        self.abs.is_zero()
    }
    pub fn is_positive(&self) -> bool {
        !self.negative && !self.abs.is_zero()
    }
    /// The magnitude. Callers that divide by this MUST check `is_positive` first.
    pub fn abs(&self) -> U256 {
        self.abs
    }

    /// `max(0, self)`: a net borrower of a venue contributes 0 to the cross-chain
    /// protocol aggregate; the negative net stays visible in the per-deployment disclosure.
    pub fn floored(&self) -> U256 {
        if self.negative { U256::ZERO } else { self.abs }
    }

    pub fn sum(items: impl IntoIterator<Item = Self>) -> Self {
        items.into_iter().fold(Self::ZERO, |a, b| a + b)
    }

    /// Signed decimal integer, raw units (the persistence/JSON form).
    pub fn to_raw_string(self) -> String {
        if self.negative {
            format!("-{}", self.abs)
        } else {
            self.abs.to_string()
        }
    }

    /// Inverse of `to_raw_string`. Rejects anything that is not an optional
    /// `-` followed by digits, rather than salvaging a number out of it.
    pub fn parse_raw(s: &str) -> Result<Self> {
        let s = s.trim();
        let (negative, digits) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(Error::InvalidParams(format!("invalid signed amount `{s}`")));
        }
        let abs: U256 = digits
            .parse()
            .map_err(|e| Error::InvalidParams(format!("invalid signed amount `{s}`: {e}")))?;
        Ok(if negative {
            Self::debt(abs)
        } else {
            Self::credit(abs)
        })
    }

    /// Accounting-style rendering with the sign preserved, the same shape as `nav_string`.
    pub fn humanize(self, decimals: u8) -> String {
        let mag = super::humanize_u256(self.abs, decimals);
        if self.negative {
            format!("-{mag}")
        } else {
            mag
        }
    }

    /// Parse a rendered accounting amount (`"-1.50"`) back to raw units.
    ///
    /// The sign is removed, the magnitude parsed, and the sign restored.
    pub fn parse_humanized(s: &str, decimals: u8) -> Result<Self> {
        let s = s.trim();
        match s.strip_prefix('-') {
            Some(mag) => Ok(Self::debt(Self::parse_units(mag, decimals)?)),
            None => Ok(Self::credit(Self::parse_units(s, decimals)?)),
        }
    }

    /// UNSIGNED decimal amount string to raw units at `decimals`. Rejects
    /// negatives, junk, and more fractional digits than `decimals`.
    ///
    /// `policy::mandate::parse_amount` is this function; error strings are
    /// surfaced by mandate activation.
    pub fn parse_units(s: &str, decimals: u8) -> Result<U256> {
        let s = s.trim();
        if s.is_empty() || s.starts_with('-') {
            return Err(Error::InvalidParams(format!("invalid amount `{}`", s)));
        }
        let (int_part, frac_part) = match s.split_once('.') {
            Some((i, f)) => (i, f),
            None => (s, ""),
        };
        if frac_part.len() > decimals as usize {
            return Err(Error::InvalidParams(format!(
                "amount `{}` has more than {} decimal places",
                s, decimals
            )));
        }
        if !int_part.chars().all(|c| c.is_ascii_digit())
            || !frac_part.chars().all(|c| c.is_ascii_digit())
        {
            return Err(Error::InvalidParams(format!("invalid amount `{}`", s)));
        }
        let scale = U256::from(10u64).pow(U256::from(decimals as u64));
        let int_v: U256 = if int_part.is_empty() {
            U256::ZERO
        } else {
            int_part
                .parse()
                .map_err(|e| Error::InvalidParams(format!("invalid amount `{}`: {}", s, e)))?
        };
        let frac_scaled = if frac_part.is_empty() {
            U256::ZERO
        } else {
            let frac_v: U256 = frac_part
                .parse()
                .map_err(|e| Error::InvalidParams(format!("invalid amount `{}`: {}", s, e)))?;
            frac_v * U256::from(10u64).pow(U256::from((decimals as usize - frac_part.len()) as u64))
        };
        Ok(int_v * scale + frac_scaled)
    }
}

impl std::ops::Neg for Signed {
    type Output = Self;
    fn neg(self) -> Self {
        Self {
            negative: !self.negative && !self.abs.is_zero(),
            abs: self.abs,
        }
    }
}

impl std::ops::Add for Signed {
    type Output = Self;
    /// Sign-aware addition; every branch re-checks `!abs.is_zero()` so zero is never negative.
    fn add(self, other: Self) -> Self {
        if self.negative == other.negative {
            let abs = self.abs + other.abs;
            Self {
                negative: self.negative && !abs.is_zero(),
                abs,
            }
        } else if self.abs >= other.abs {
            let abs = self.abs - other.abs;
            Self {
                negative: self.negative && !abs.is_zero(),
                abs,
            }
        } else {
            let abs = other.abs - self.abs;
            Self {
                negative: other.negative && !abs.is_zero(),
                abs,
            }
        }
    }
}

impl std::ops::Sub for Signed {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        self + (-other)
    }
}

impl std::iter::Sum for Signed {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, |a, b| a + b)
    }
}

impl Serialize for Signed {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_raw_string())
    }
}

impl<'de> Deserialize<'de> for Signed {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Signed::parse_raw(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(v: u64) -> U256 {
        U256::from(v)
    }

    /// There is exactly one zero.
    #[test]
    fn zero_is_never_negative() {
        assert!(!Signed::debt(U256::ZERO).is_negative());
        assert_eq!(Signed::debt(U256::ZERO), Signed::credit(U256::ZERO));
        assert_eq!(Signed::credit(u(5)) + Signed::debt(u(5)), Signed::ZERO);
        assert!(!(Signed::credit(u(5)) + Signed::debt(u(5))).is_negative());
        assert_eq!(-Signed::ZERO, Signed::ZERO);
        assert_eq!(Signed::ZERO.to_raw_string(), "0");
    }

    /// Supply 10, borrow 5, re-supply the 5: gross grows, net does not.
    #[test]
    fn looping_nets_to_committed_capital() {
        let legs = [
            Signed::credit(u(10)), // supply 10
            Signed::debt(u(5)),    // borrow 5
            Signed::credit(u(5)),  // re-supply the borrowed 5
        ];
        assert_eq!(Signed::sum(legs), Signed::credit(u(10)), "net must be 10");
        let gross_credit: U256 = legs
            .iter()
            .filter(|s| !s.is_negative())
            .map(|s| s.abs())
            .sum();
        let gross_debt: U256 = legs
            .iter()
            .filter(|s| s.is_negative())
            .map(|s| s.abs())
            .sum();
        assert_eq!(gross_credit, u(15));
        assert_eq!(gross_debt, u(5));
    }

    /// A net borrower of a venue contributes 0 to that protocol's aggregate,
    /// but the negative net itself is not destroyed.
    #[test]
    fn floor_hides_the_contribution_not_the_fact() {
        let net = Signed::credit(u(3)) + Signed::debt(u(8));
        assert!(net.is_negative());
        assert_eq!(net.humanize(0), "-5.00");
        assert_eq!(net.floored(), U256::ZERO);
        assert_eq!(Signed::credit(u(4)).floored(), u(4));
    }

    /// Round trip of the rendered form in both directions at USDC decimals (6).
    #[test]
    fn humanized_round_trip_preserves_sign() {
        for raw in ["-1500000", "1500000", "0", "-1"] {
            let s = Signed::parse_raw(raw).unwrap();
            let rendered = s.humanize(6);
            let back = Signed::parse_humanized(&rendered, 6).unwrap();
            assert_eq!(back, s, "round trip lost {raw} (rendered {rendered})");
        }
        // The exact shape `nav_string` emits for a negative NAV.
        let nav = super::super::nav_string(u(100), u(250), 2);
        assert_eq!(nav, "-1.50");
        let parsed = Signed::parse_humanized(&nav, 2).unwrap();
        assert!(
            parsed.is_negative(),
            "a negative NAV must read back negative"
        );
        assert_eq!(parsed.abs(), u(150));
        // Stripping the sign turns a 1.50 hole into 1.50 of headroom;
        // `parse_units` is what `policy::mandate::parse_amount` calls.
        assert_eq!(
            Signed::parse_units(nav.trim_start_matches('-'), 2).unwrap(),
            u(150),
            "documents the defect: magnitude identical, meaning inverted"
        );
    }

    #[test]
    fn parse_raw_rejects_junk() {
        for bad in ["", "-", "1.5", "abc", "- 5", "0x10", "+5"] {
            assert!(Signed::parse_raw(bad).is_err(), "`{bad}` must not parse");
        }
        assert_eq!(Signed::parse_raw("  -42 ").unwrap(), Signed::debt(u(42)));
    }

    #[test]
    fn serde_is_the_raw_string() {
        let v = Signed::debt(u(7_303_386));
        let j = serde_json::to_string(&v).unwrap();
        assert_eq!(j, "\"-7303386\"");
        assert_eq!(serde_json::from_str::<Signed>(&j).unwrap(), v);
        // A JSON number must not deserialize.
        assert!(serde_json::from_str::<Signed>("-7303386").is_err());
    }

    #[test]
    fn add_is_commutative_and_associative_on_mixed_signs() {
        let a = Signed::credit(u(10));
        let b = Signed::debt(u(25));
        let c = Signed::credit(u(7));
        assert_eq!(a + b, b + a);
        assert_eq!((a + b) + c, a + (b + c));
        assert_eq!(a + b + c, Signed::debt(u(8)));
        assert_eq!(a - c, Signed::credit(u(3)));
        assert_eq!(c - a, Signed::debt(u(3)));
    }

    /// `with_is_debt` makes a `PositionEntry` an exposure; the flag is the single source of the sign.
    #[test]
    fn is_debt_flag_is_the_source_of_sign() {
        assert_eq!(Signed::with_is_debt(u(9), true), Signed::debt(u(9)));
        assert_eq!(Signed::with_is_debt(u(9), false), Signed::credit(u(9)));
        assert!(!Signed::with_is_debt(U256::ZERO, true).is_negative());
    }
}
