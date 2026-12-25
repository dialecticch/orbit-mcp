use super::*;

/// The comparisons as they stood in the checks before they used this module. Frozen: never adapt
/// them to a change here.
mod frozen {
    use super::U256;

    /// `caps.per_tx`, `caps.per_target`
    pub fn over_cap(notional: U256, cap: U256) -> bool {
        notional > cap
    }
    /// `caps.daily_deployment`, `caps.per_target_daily`
    pub fn over_day(spent: U256, notional: U256, cap: U256) -> bool {
        spent + notional > cap
    }
    /// `feed.exit_capacity`
    pub fn over_exit_capacity(after: U256, capacity: U256, pct: u64) -> bool {
        after > capacity * U256::from(pct) / U256::from(100u64)
    }
    /// `caps.concentration` and `global_eval::exceeds`
    pub fn over_share(value: U256, nav: U256, pct: u64) -> bool {
        value * U256::from(100u64) > nav * U256::from(pct)
    }
}

/// A small fixed generator, so that a failure can be repeated.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// From single units up to 2^247: far above any amount, and small enough that the frozen
    /// comparisons don't overflow.
    fn amount(&mut self) -> U256 {
        let bits = self.next() % 248;
        let raw = U256::from_limbs([self.next(), self.next(), self.next(), self.next()]);
        raw >> (256 - bits as usize)
    }
}

/// `at` and its neighbours, where a comparison can go wrong by one.
fn around(at: U256) -> [U256; 4] {
    let one = U256::from(1u64);
    [U256::ZERO, at.saturating_sub(one), at, at + one]
}

#[test]
fn every_limit_decides_exactly_as_before() {
    let mut n = Numbers(0x9e37_79b9_7f4a_7c15);
    let mut refused = [0usize; 4];
    let mut allowed = [0usize; 4];
    let mut same = |rule: usize, now: bool, before: bool, case: String| {
        assert_eq!(now, before, "rule {rule}: {case}");
        if now {
            refused[rule] += 1
        } else {
            allowed[rule] += 1
        }
    };
    for _ in 0..20_000 {
        let (limit, used, other) = (n.amount(), n.amount(), n.amount());
        let pct = n.next() % 256;
        for amount in around(limit).into_iter().chain([other]) {
            same(
                0,
                !fits(amount, left(limit, U256::ZERO)),
                frozen::over_cap(amount, limit),
                format!("{amount} of {limit}"),
            );
        }
        for spent in [used, limit, limit + U256::from(1u64), limit >> 1] {
            for amount in around(limit.saturating_sub(spent))
                .into_iter()
                .chain([other])
            {
                same(
                    1,
                    !fits(amount, left(limit, spent)),
                    frozen::over_day(spent, amount, limit),
                    format!("{spent} + {amount} of {limit}"),
                );
            }
        }
        let edge = share(limit, pct);
        for value in around(edge).into_iter().chain([other]) {
            let case = format!("{value} of {pct}% of {limit}");
            let now = !fits(value, Some(edge));
            same(
                2,
                now,
                frozen::over_exit_capacity(value, limit, pct),
                case.clone(),
            );
            same(3, now, frozen::over_share(value, limit, pct), case);
        }
    }
    // Both answers came up often for every rule.
    for rule in 0..4 {
        assert!(
            refused[rule] > 10_000 && allowed[rule] > 10_000,
            "rule {rule}"
        );
    }
}

/// The share is right for the largest numbers too.
#[test]
fn the_largest_numbers_dont_wrap_round() {
    assert_eq!(share(U256::MAX, 100), U256::MAX);
    assert_eq!(share(U256::MAX, 0), U256::ZERO);
    assert_eq!(share(U256::MAX, 255), U256::MAX);
    assert_eq!(left(U256::from(5u64), U256::MAX), None);
    assert!(!fits(U256::MAX, left(U256::MAX, U256::from(1u64))));
    assert!(!fits(U256::ZERO, None), "passed already: not even zero");
}
