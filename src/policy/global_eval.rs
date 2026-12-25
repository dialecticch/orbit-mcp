//! G1 evaluation: the rules that divide by GLOBAL NAV.
//!
//! Pure on purpose: every function takes pre-gathered facts and returns a
//! decision, so the arithmetic that decides whether real money moves is
//! testable without a pipeline, a fork, or a chain.
//!
//! ## The denominator
//!
//! Every percentage cap divides by global NAV, and by the **conservative**
//! reading (`global.nav.conservative`), which excludes in-flight value that
//! may already be counted at a destination safe: wherever a LARGER NAV would
//! permit more, the smaller number is taken.
//!
//! ## Direction-awareness
//!
//! Exits, repays and deleveraging are never blocked by any of it: not by a
//! degraded denominator, a stale sibling or an `unverifiable` group. Refusing
//! to let someone REDUCE risk because the system is unsure how much risk they
//! have is the failure to avoid.

use alloy::primitives::U256;

use crate::{
    policy::{
        global::{ChainOverlay, GlobalMandate, effective_pct},
        room,
    },
    portfolio::{
        Signed,
        exposure::{ExposureGroup, GLOBAL_SCALE, LEVERAGE_ONE, UNKNOWN_PROTOCOL, UNVERIFIABLE},
    },
};

/// Which NAV reading a check used, recorded on every evaluation.
#[derive(Debug, Clone, PartialEq)]
pub enum NavBasis {
    /// The conservative reading: plain sum minus double-count-at-risk in-flight.
    Conservative,
    /// Siblings excluded because they were unreadable or stale beyond bound:
    /// the tighter denominator.
    Degraded {
        excluded: Vec<String>,
        /// A1: what each excluded Safe held at its last reading (protocol and chain). Its NAV is
        /// out of the total, so a capped increase in a protocol it holds cannot be shown to fit.
        stale_held: Vec<StaleHeld>,
    },
    /// Siblings excluded as stale, and what is left does not stand for the
    /// total: nothing fresh is left, or the fresh subtotal is at or below
    /// zero. The total is UNKNOWN and the refusal names the Safes.
    Unconfirmed { stale: Vec<StaleSafe> },
    /// The total would be known but for governed Safes run here that have never been read: they
    /// are missing from it, so it is UNKNOWN (never counted as zero) and the refusal names their
    /// networks. Set only when no other cause leaves the total unknown.
    Unread { unread: Vec<UnreadSafe> },
}

/// A governed Safe this computer runs that has no reading at all yet.
#[derive(Debug, Clone, PartialEq)]
pub struct UnreadSafe {
    pub safe: String,
    pub chain: String,
}

/// A1: one deployment group a stale (excluded) Safe held at its last reading.
#[derive(Debug, Clone, PartialEq)]
pub struct StaleHeld {
    pub safe: StaleSafe,
    pub protocol: String,
    pub chain: String,
}

/// A Safe left out of the total because its saved reading is too old.
#[derive(Debug, Clone, PartialEq)]
pub struct StaleSafe {
    pub safe: String,
    pub chain: String,
    /// When its balances were last saved, already in words.
    pub saved: String,
    /// Why the last attempt to read it failed, in plain words with no
    /// endpoint, when this process knows (`portfolio::last_refresh_failure`).
    pub why: Option<String>,
}

impl NavBasis {
    /// The `rules_evaluated` token, so a reader never has to parse prose to
    /// learn which denominator bound the decision.
    pub fn rule_token(&self) -> String {
        match self {
            NavBasis::Conservative => "global.nav.conservative".into(),
            NavBasis::Degraded { excluded, .. } => {
                format!("global.nav.degraded_excluding:{}", excluded.join(","))
            }
            NavBasis::Unconfirmed { stale } => format!(
                "global.nav.unknown_stale:{}",
                stale
                    .iter()
                    .map(|s| s.safe.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            NavBasis::Unread { unread } => format!(
                "global.nav.unknown_unread:{}",
                unread
                    .iter()
                    .map(|s| s.safe.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

/// A magnitude already reduced to `GLOBAL_SCALE`, the basis every G1 cap
/// divides against.
///
/// Its only constructor rescales from a source scale, so a value at a safe's
/// native accounting decimals cannot reach a comparison disguised as a
/// global-basis figure. The other `GlobalFacts` magnitudes are parsed at
/// `GLOBAL_SCALE` from humanized strings and never cross scales; this newtype
/// guards the one field that does.
#[derive(Debug, Clone, Copy)]
pub struct GlobalScaled(Signed);

impl GlobalScaled {
    /// Rescale a raw magnitude at `decimals` into the global basis — the same
    /// humanize→re-parse idiom `exposure::roll_up` uses to make cross-safe
    /// figures comparable. `None` when `decimals > GLOBAL_SCALE` (more
    /// fractional digits than the basis carries): the caller then supplies no
    /// value, and the concentration check refuses rather than guessing a scale.
    pub fn from_units(raw: U256, decimals: u8) -> Option<Self> {
        let human = Signed::credit(raw).humanize(decimals);
        Signed::parse_humanized(&human, GLOBAL_SCALE)
            .ok()
            .map(GlobalScaled)
    }

    /// A value that is ALREADY a humanized global-basis figure (the shape the
    /// engine's own NAV parsing produces). Used by tests and any caller that
    /// holds a `GLOBAL_SCALE` string rather than raw units.
    pub fn from_global_humanized(s: &str) -> Option<Self> {
        Signed::parse_humanized(s, GLOBAL_SCALE)
            .ok()
            .map(GlobalScaled)
    }

    pub fn get(self) -> Signed {
        self.0
    }
}

/// Everything a G1 check needs, pre-gathered.
pub struct GlobalFacts<'a> {
    /// The denominator, already reduced to the reading `basis` names.
    /// `None` = no usable global NAV at all.
    pub global_nav: Option<Signed>,
    pub basis: NavBasis,
    /// EVERY safe's deployments, recomputed from live positions, never a
    /// stored copy (a persisted copy can drift from the positions it summarises).
    pub deployments: &'a [ExposureGroup],
    /// The chain the action executes on.
    pub chain: &'a str,
    /// That chain's NAV, for the allocation cap.
    pub chain_nav: Option<Signed>,
    /// The protocol of the position being increased. `None` = no rootfile
    /// action declares it — treated as its own worst case, never exempt.
    pub protocol: Option<&'a str>,
    pub position_id: Option<&'a str>,
    pub is_debt_position: bool,
    /// Post-action value of the position, already at `GLOBAL_SCALE`. The
    /// [`GlobalScaled`] type is the guarantee: the caller cannot hand this a
    /// value at the safe's native decimals.
    pub position_after: Option<GlobalScaled>,
    pub is_increase: bool,
    /// A HyperCore order is on this call. The perp cap runs only for these,
    /// and the lending group-leverage rule never does.
    pub is_core_order: bool,
    /// The HyperCore order is a `buy_spot`: the position is the Safe's HYPE
    /// on Hyperliquid spot after the order (the total includes its Core spot),
    /// and it carries no leverage, so the perp leverage limit is not its rule.
    /// Set only from the order's own account count (`CoreExposure::spot`),
    /// never inferred.
    pub core_spot: bool,
    /// The perp leverage inputs, all at one pinned HyperEVM block, or the
    /// reason they could not be established.
    pub perp: Option<std::result::Result<PerpFacts, String>>,
}

/// Perp leverage inputs at one pinned block, both in 6-decimal USDC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerpFacts {
    /// Σ|position notional| across the DEX + resting non-reduce-only orders
    /// at their limit price + the proposed order at max(limit, mark).
    pub gross_after: U256,
    /// The Core margin account's equity (accountValue), unrealized PnL included.
    pub equity: i128,
    pub block: u64,
    /// True when ANY market on the account is isolated, not only this order's.
    ///
    /// The order's own market is read at `block`; the account-wide half is an
    /// unpinned HTTP read, and `isolation_requested_at` is when that read was
    /// issued. Recorded only: the account's margin summary already counts
    /// isolated positions (their notional and posted margin), so an isolated
    /// market is measured like any other and never refused for its mode.
    pub isolated: bool,
    /// Unix seconds when the account-wide isolation read was ISSUED: the
    /// moment the question was asked, never the moment the answer arrived.
    pub isolation_requested_at: u64,
    /// Each declared perp dex on its own (HIP-3 margin is separate per dex,
    /// and each dex is liquidated on its own), read at the same `block`.
    /// `gross_after` and `equity` above are the sums over these. Empty when
    /// only the default dex is counted: the totals are then that dex.
    pub per_dex: Vec<DexLeverage>,
}

/// One perp dex's leverage inputs, in 6-decimal USDC: that dex's gross
/// notional plus its resting non-reduce-only orders (plus the order, on the
/// order's dex), over that dex's verified equity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DexLeverage {
    pub dex: u32,
    pub gross_after: U256,
    pub equity: i128,
}

/// The rule a perp increase refuses under when one dex alone would be over
/// the limit, even though all dexes together are not.
pub const PERP_DEX_RULE: &str = "global.caps.max_perp_leverage.per_dex";

/// The first declared dex over `cap_2dp` (a dex with exposure and no equity is
/// over any cap), as `(dex, gross × 100 ÷ equity or None)`. A dex with no
/// exposure is never over. Pure.
pub fn dex_over_cap(per_dex: &[DexLeverage], cap_2dp: U256) -> Option<(u32, Option<U256>)> {
    per_dex.iter().find_map(|d| {
        if d.gross_after.is_zero() {
            return None;
        }
        if d.equity <= 0 {
            return Some((d.dex, None));
        }
        let equity = U256::from(d.equity.unsigned_abs());
        (d.gross_after * U256::from(100u64) > equity * cap_2dp)
            .then(|| (d.dex, Some(d.gross_after * U256::from(100u64) / equity)))
    })
}

/// The last segment of the rule a cap refuses under when the total is unknown
/// only because a governed Safe has never been read.
pub const NAV_UNREAD_SAFE: &str = "nav_unread_safe";

#[derive(Debug, Clone, PartialEq)]
pub struct Denial {
    pub rule: String,
    pub explanation: String,
    pub remediation: Option<String>,
}

/// A2: a stored deployment group whose amount does not read refuses the increase, like an
/// unverifiable one (rule 3): the cap cannot be shown to hold without it.
fn group_unreadable(rule_prefix: &str, g: &ExposureGroup, pct: u8) -> Denial {
    deny(
        &format!("{rule_prefix}.group_unreadable"),
        format!(
            "Orbit could not read the saved amount of your {} deployment on {}, so this increase \
             cannot be shown to fit under your {}% limit. Nothing was sent.",
            g.protocol, g.chain, pct
        ),
        "refresh your portfolio reading (refresh_state), then try again",
    )
}

/// A1: the stale Safes whose last reading holds a group that `matches`.
fn stale_holders<'f>(
    f: &'f GlobalFacts<'_>,
    matches: impl Fn(&StaleHeld) -> bool,
) -> Vec<&'f StaleHeld> {
    match &f.basis {
        NavBasis::Degraded { stale_held, .. } => {
            let mut seen: Vec<&StaleHeld> = Vec::new();
            for h in stale_held.iter().filter(|h| matches(h)) {
                if !seen.iter().any(|s| s.safe.safe == h.safe.safe) {
                    seen.push(h);
                }
            }
            seen
        }
        _ => Vec::new(),
    }
}

/// A1: a capped increase in what a stale Safe holds. Its old holdings would sit over a total that
/// leaves it out, so the limit cannot be shown to hold until it is read again.
pub const STALE_HOLDER: &str = "stale_holder";

fn stale_holder(rule_prefix: &str, cap: &str, what: &str, held: &[&StaleHeld]) -> Denial {
    let named: Vec<String> = held
        .iter()
        .map(|h| {
            format!(
                "your Safe `{}` on {} (balances last saved {})",
                h.safe.safe,
                crate::kit_chain::display_name(&h.safe.chain),
                h.safe.saved
            )
        })
        .collect();
    let names: Vec<String> = held.iter().map(|h| format!("`{}`", h.safe.safe)).collect();
    deny(
        &format!("{rule_prefix}.{STALE_HOLDER}"),
        format!(
            "The {cap} limit can't be checked right now: {} also held {what} when it was last \
             read, and its current balances aren't known. Orbit is reading it again. Exits, \
             repays and deleveraging are not affected.",
            named.join("; and ")
        ),
        &format!(
            "refresh with get_portfolio with fresh: true (safe {}), then try again",
            names.join(", ")
        ),
    )
}

fn deny(rule: &str, explanation: String, remediation: &str) -> Denial {
    Denial {
        rule: rule.into(),
        explanation,
        remediation: Some(remediation.into()),
    }
}

/// A cap measured against global NAV cannot be checked while that NAV is
/// unknown, and an unchecked cap is denied, never skipped. Exits are exempt
/// upstream (`evaluate_global`).
fn nav_unknown(rule: &str, cap: &str) -> Denial {
    deny(
        rule,
        format!(
            "The {cap} limit can't be checked right now because the total value of your Safes is \
             not known: a transfer between your accounts may still be on its way, or a holding \
             has no current price. Exits, repays and deleveraging are not affected."
        ),
        "wait for the transfer to arrive or for prices to refresh, then try again",
    )
}

/// The total is unknown because a Safe that may hold the value was left out
/// as stale. Names the Safe, when it was last saved and, when known, why it
/// could not be read, with a `next` that refreshes it. Never the in-flight or
/// missing-price wording of [`nav_unknown`].
fn nav_stale_safe(rule: &str, cap: &str, stale: &[StaleSafe]) -> Denial {
    let named: Vec<String> = stale
        .iter()
        .map(|s| {
            let why = s
                .why
                .as_deref()
                .map(|w| format!(", because {w}"))
                .unwrap_or_default();
            format!(
                "your Safe `{}` on {} (balances last saved {}){why}",
                s.safe,
                crate::kit_chain::display_name(&s.chain),
                s.saved
            )
        })
        .collect();
    let names: Vec<String> = stale.iter().map(|s| format!("`{}`", s.safe)).collect();
    let (its, next) = if stale.len() == 1 {
        (
            "its",
            format!(
                "refresh it with get_portfolio for safe {} with fresh: true, then try again",
                names[0]
            ),
        )
    } else {
        (
            "their",
            format!(
                "refresh each with get_portfolio with fresh: true (safe {}), then try again",
                names.join(", ")
            ),
        )
    };
    deny(
        rule,
        format!(
            "The {cap} limit can't be checked right now because the total value of your Safes \
             isn't known. Orbit couldn't read the current balances of {} just now, so {its} \
             value can't be counted. Exits, repays and deleveraging are not affected.",
            named.join("; and of ")
        ),
        &next,
    )
}

/// The total is unknown only because governed Safes run here have never been
/// read. Names their networks (each once), says Orbit is reading them (the
/// caller starts that reading), and a `next` that reads them. Never the
/// in-flight or missing-price wording of [`nav_unknown`].
pub fn nav_unread_safe(rule: &str, unread: &[UnreadSafe]) -> Denial {
    let mut networks: Vec<String> = Vec::new();
    for s in unread {
        let name = crate::kit_chain::display_name(&s.chain);
        if !networks.contains(&name) {
            networks.push(name);
        }
    }
    let networks = match networks.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let names: Vec<String> = unread.iter().map(|s| format!("`{}`", s.safe)).collect();
    let next = if names.len() == 1 {
        format!(
            "read it with get_portfolio for safe {} with fresh: true, then try again",
            names[0]
        )
    } else {
        format!(
            "read each with get_portfolio with fresh: true (safe {}), then try again",
            names.join(", ")
        )
    };
    // One Safe: the owner-approved sentence. More than one: the same sentence
    // in the plural (owner, 30 Nov 2026).
    let (subject, verb, object) = if unread.len() > 1 {
        ("Your Safes", "haven't", "them")
    } else {
        ("Your Safe", "hasn't", "it")
    };
    deny(
        rule,
        format!(
            "{subject} on {networks} {verb} been read yet, so the total value of your Safes \
             isn't known and this can't be checked against your limits. Orbit is reading \
             {object} now; try again in a minute. Exits, repays and deleveraging are not affected."
        ),
        &next,
    )
}

/// The cap's refusal when the total is not known: the stale-Safe sentence
/// when a stale exclusion is the cause, the unread-Safe sentence when a Safe
/// never read is the only cause, else [`nav_unknown`].
fn nav_not_known(f: &GlobalFacts<'_>, rule_prefix: &str, cap: &str) -> Denial {
    match &f.basis {
        NavBasis::Unconfirmed { stale } if !stale.is_empty() => {
            nav_stale_safe(&format!("{rule_prefix}.nav_stale_safe"), cap, stale)
        }
        NavBasis::Unread { unread } if !unread.is_empty() => {
            nav_unread_safe(&format!("{rule_prefix}.{NAV_UNREAD_SAFE}"), unread)
        }
        _ => nav_unknown(&format!("{rule_prefix}.nav_unverifiable"), cap),
    }
}

/// The no-snapshot case of [`nav_unknown`]: the fleet has no reading at all,
/// so a mandate with a concentration cap refuses increases (`global_gate`).
pub fn concentration_unverifiable_no_snapshot() -> Denial {
    nav_unknown(
        "global.caps.concentration.nav_unverifiable",
        "concentration",
    )
}

/// `value ÷ nav` as a whole percentage, rounded up — only ever shown next to
/// a limit it exceeds, so rounding up never reads as "at the limit".
fn share_pct(value: U256, nav: U256) -> U256 {
    let scaled = value * U256::from(100u64);
    scaled.div_ceil(nav)
}

/// `value ÷ nav > pct/100`, in integer arithmetic. Callers must have
/// established `nav.is_positive()`.
fn exceeds(value: U256, nav: U256, pct: u8) -> bool {
    !room::fits(value, Some(room::share(nav, u64::from(pct))))
}

/// The deployment a position belongs to: its `(protocol, chain)` group.
fn group_of<'a>(f: &GlobalFacts<'a>) -> Option<&'a ExposureGroup> {
    let key = f.protocol.unwrap_or(UNKNOWN_PROTOCOL);
    f.deployments
        .iter()
        .find(|g| g.protocol == key && g.chain == f.chain)
}

/// Rule 1: position concentration at NET.
///
/// A position whose deployment has any debt member is measured at the GROUP
/// NET; one with no debt sibling is measured gross, which equals its net.
/// Measured gross, a looped position reads as its inflated supply leg and a
/// health-factor-improving collateral deposit would be denied; net is the
/// capital actually committed.
pub fn position_concentration(
    m: &GlobalMandate,
    overlay: Option<&ChainOverlay>,
    f: &GlobalFacts<'_>,
) -> Option<Denial> {
    if !f.is_increase || f.position_id.is_none() {
        return None;
    }
    // Debt increases stay exempt: under net semantics growing a borrow only
    // REDUCES exposure to the venue.
    if f.is_debt_position {
        return None;
    }
    let pct = effective_pct(
        m.global.caps.max_position_concentration_pct,
        overlay.and_then(|o| o.max_position_concentration_pct),
    )?;

    let Some(nav) = f.global_nav else {
        return Some(nav_not_known(
            f,
            "global.caps.concentration",
            "position concentration",
        ));
    };
    if !nav.is_positive() {
        return Some(deny(
            "global.caps.concentration.nav_non_positive",
            format!(
                "global NAV is {} — a concentration cap divides by it, and against a \
                 non-positive denominator every position is undefined or infinite \
                 concentration. Measured, not missing: increases are refused while global NAV \
                 is non-positive. Exits, repays and deleveraging are unaffected.",
                nav.humanize(GLOBAL_SCALE)
            ),
            "repay debt or add capital to bring global NAV positive; de-risking is not gated by this",
        ));
    }

    let group = group_of(f);
    // Rule 3: a group we cannot value is its own worst case, named.
    if let Some(g) = group
        && g.is_unverifiable()
    {
        return Some(deny(
            "global.caps.concentration.group_unverifiable",
            format!(
                "the {}:{} deployment's net exposure is `{}` because {} could not be valued — \
                 so this increase cannot be proven to fit under {}% of global NAV. \
                 Unidentifiable is never exempt: a group whose net is unknown is treated as \
                 its own worst case.",
                g.protocol,
                g.chain,
                UNVERIFIABLE,
                g.unvalued_members.join(", "),
                pct
            ),
            "price the named position (register an oracle feed route or a tracked_positions mapping), then retry",
        ));
    }

    // Measured at the group net when a debt sibling exists; otherwise the
    // position's own post-action value (== its net).
    let (measured, what) = match group {
        // A1: the group net is summed over Safes; a stale one's old part sits over a total that
        // leaves it out. A position measured on its own (no debt sibling) is this Safe's alone.
        Some(g)
            if g.gross_debt != "0.00"
                && !stale_holders(f, |h| h.protocol == g.protocol && h.chain == g.chain)
                    .is_empty() =>
        {
            let held = stale_holders(f, |h| h.protocol == g.protocol && h.chain == g.chain);
            return Some(stale_holder(
                "global.caps.concentration",
                "position concentration",
                &format!("positions with {} on {}", g.protocol, g.chain),
                &held,
            ));
        }
        Some(g) if g.gross_debt != "0.00" => match Signed::parse_humanized(&g.net, GLOBAL_SCALE) {
            Ok(net) => (net, format!("{}:{} deployment NET", g.protocol, g.chain)),
            // A2: a stored net that does not read is not a pass.
            Err(_) => return Some(group_unreadable("global.caps.concentration", g, pct)),
        },
        _ => match f.position_after {
            Some(v) => (v.get(), "post-action position value".to_string()),
            None => {
                return Some(deny(
                    "global.caps.concentration.unverifiable",
                    "the mandate caps position concentration but the post-action position value \
                     is unavailable — cannot verify, therefore refused"
                        .into(),
                    "ensure the position is priceable and the snapshot is fresh",
                ));
            }
        },
    };

    // A net at or below zero cannot breach a positive-percentage cap.
    if !measured.is_positive() {
        return None;
    }
    if exceeds(measured.abs(), nav.abs(), pct) {
        // A spot buy counts the HYPE it would hold.
        if f.core_spot {
            return Some(deny(
                "global.caps.concentration",
                format!(
                    "This purchase would bring your HYPE on Hyperliquid spot to {}, {}% of your \
                     total value of {} (your Hyperliquid spot balance included). Your position \
                     concentration limit is {}%. Nothing was sent.",
                    measured.humanize(GLOBAL_SCALE),
                    share_pct(measured.abs(), nav.abs()),
                    nav.humanize(GLOBAL_SCALE),
                    pct
                ),
                "buy a smaller amount of HYPE, or reduce this position first",
            ));
        }
        // A perp position counts by its posted margin, and the total includes
        // the Hyperliquid account. Say it in those terms.
        if f.is_core_order {
            return Some(deny(
                "global.caps.concentration",
                format!(
                    "This order would put {} of margin into this position, {}% of your total \
                     value of {} (your Hyperliquid account included). Your limit is {}%.",
                    measured.humanize(GLOBAL_SCALE),
                    share_pct(measured.abs(), nav.abs()),
                    nav.humanize(GLOBAL_SCALE),
                    pct
                ),
                "use a smaller order, or reduce this position first",
            ));
        }
        // Say what the NAV OMITTED, not just what it is: NAV is built from the
        // balance-scan universe (`rootfile tokens ∪ oracle-feed-registered
        // tokens`), so a token no instruction touches and no feed route covers
        // is absent from it. Orbit cannot name the missing token, so this
        // discloses the basis rather than inventing a symbol. The remedy is to
        // make the idle capital visible.
        return Some(deny(
            "global.caps.concentration",
            format!(
                "{} {} would exceed {}% of global NAV {} (measured at NET per §2b, not gross). \
                 NAV counts only tokens this machine's root touches or that have a registered \
                 oracle feed route — idle balances in any OTHER token are not scanned and are \
                 therefore absent from that figure, so if you are holding cash Orbit cannot \
                 see, this NAV is smaller than your actual position.",
                what,
                measured.humanize(GLOBAL_SCALE),
                pct,
                nav.humanize(GLOBAL_SCALE)
            ),
            "if the NAV above looks too small for what the Safe holds, register an oracle feed \
             route for the idle token so it is counted (that is what puts a token in the balance \
             scan); otherwise reduce the size or diversify across deployments",
        ));
    }
    None
}

/// The largest value a position measured on its own may have under rule 1, at `GLOBAL_SCALE`: the
/// same share the check compares with. `None`: no such limit, a total that isn't known, or a
/// position measured by its group, where the size of the action doesn't decide.
pub fn position_limit(
    m: &GlobalMandate,
    overlay: Option<&ChainOverlay>,
    f: &GlobalFacts<'_>,
) -> Option<U256> {
    if !f.is_increase || f.position_id.is_none() || f.is_debt_position {
        return None;
    }
    let pct = effective_pct(
        m.global.caps.max_position_concentration_pct,
        overlay.and_then(|o| o.max_position_concentration_pct),
    )?;
    let nav = f.global_nav.filter(|n| n.is_positive())?;
    if group_of(f).is_some_and(|g| g.is_unverifiable() || g.gross_debt != "0.00") {
        return None;
    }
    Some(room::share(nav.abs(), u64::from(pct)))
}

/// Rule 2 — protocol concentration: `Σ_chains max(0, deployment_net)` ÷ global
/// NAV. The 4×-Aave cap.
///
/// Floors each deployment at zero BEFORE summing, so being a net borrower on
/// one chain can never cancel real supply on another. Rule 3 applies here too:
/// the `unknown` group is capped as if it were a single venue.
pub fn protocol_concentration(
    m: &GlobalMandate,
    overlay: Option<&ChainOverlay>,
    f: &GlobalFacts<'_>,
) -> Option<Denial> {
    if !f.is_increase || f.is_debt_position {
        return None;
    }
    let pct = effective_pct(
        m.global.caps.max_protocol_concentration_pct,
        overlay.and_then(|o| o.max_protocol_concentration_pct),
    )?;
    let Some(nav) = f.global_nav else {
        return Some(nav_not_known(
            f,
            "global.caps.protocol_concentration",
            "protocol concentration",
        ));
    };
    // A known non-positive NAV denies increases here too, consistent with
    // position concentration: a share of nothing is undefined.
    if !nav.is_positive() {
        return Some(deny(
            "global.caps.protocol_concentration.nav_non_positive",
            format!(
                "The protocol concentration limit can't be checked because the total value of \
                 your Safes is {}, and a share of a total at or below zero has no meaning. New \
                 increases are refused until the total is above zero. Exits, repays and \
                 deleveraging are not affected.",
                nav.humanize(GLOBAL_SCALE)
            ),
            "repay debt or add funds to bring the total above zero; reducing risk is not limited by this",
        ));
    }
    let key = f.protocol.unwrap_or(UNKNOWN_PROTOCOL);

    let mine: Vec<&ExposureGroup> = f.deployments.iter().filter(|g| g.protocol == key).collect();
    if mine.is_empty() {
        return None;
    }
    // Any unverifiable deployment poisons its own protocol's aggregate — an
    // understated aggregate is exactly the failure this cap exists to prevent.
    if let Some(bad) = mine.iter().find(|g| g.is_unverifiable()) {
        return Some(deny(
            "global.caps.protocol_concentration.unverifiable",
            format!(
                "cross-chain exposure to `{key}` cannot be summed: the {}:{} deployment is \
                 `{UNVERIFIABLE}` ({} unvalued). An aggregate missing a member understates it, \
                 and understating is the failure a protocol cap exists to catch.",
                bad.protocol,
                bad.chain,
                bad.unvalued_members.join(", ")
            ),
            "price the named position, then retry",
        ));
    }

    // A1: a stale Safe that held this protocol is in the numerator at an old amount and out of
    // the total; the aggregate cannot be shown to fit.
    let held = stale_holders(f, |h| h.protocol == key);
    if !held.is_empty() {
        return Some(stale_holder(
            "global.caps.protocol_concentration",
            "protocol concentration",
            &format!("positions with {key}"),
            &held,
        ));
    }

    let mut total = Signed::ZERO;
    for g in &mine {
        match Signed::parse_humanized(&g.net_floored, GLOBAL_SCALE) {
            Ok(v) => total = total + v,
            // A2: a member that does not read understates the aggregate; never a pass.
            Err(_) => {
                return Some(group_unreadable(
                    "global.caps.protocol_concentration",
                    g,
                    pct,
                ));
            }
        }
    }
    if exceeds(total.abs(), nav.abs(), pct) {
        if f.core_spot {
            return Some(deny(
                "global.caps.protocol_concentration",
                format!(
                    "This purchase would bring what you hold with {key} to {}, {}% of your total \
                     value of {} (your Hyperliquid spot balance included). Your protocol \
                     concentration limit is {}%. Nothing was sent.",
                    total.humanize(GLOBAL_SCALE),
                    share_pct(total.abs(), nav.abs()),
                    nav.humanize(GLOBAL_SCALE),
                    pct
                ),
                "buy a smaller amount of HYPE, or reduce your positions there first",
            ));
        }
        if f.is_core_order {
            return Some(deny(
                "global.caps.protocol_concentration",
                format!(
                    "This order would bring what you hold with {key} to {}, {}% of your total \
                     value of {} (your Hyperliquid account included, its positions counted by \
                     their margin). Your limit is {}%.",
                    total.humanize(GLOBAL_SCALE),
                    share_pct(total.abs(), nav.abs()),
                    nav.humanize(GLOBAL_SCALE),
                    pct
                ),
                "use a smaller order, or reduce your positions there first",
            ));
        }
        let per_chain: Vec<String> = mine
            .iter()
            .map(|g| format!("{}:{}", g.chain, g.net_floored))
            .collect();
        let named = if key == UNKNOWN_PROTOCOL {
            format!(
                "`{UNKNOWN_PROTOCOL}` (positions no rootfile action declares — treated as ONE \
                 venue's worst case, because an unidentifiable venue cannot be proven to be a \
                 different one)"
            )
        } else {
            format!("`{key}`")
        };
        return Some(deny(
            "global.caps.protocol_concentration",
            format!(
                "cross-chain exposure to {named} is {} ({}), which would exceed {}% of global \
                 NAV {}. Each chain is floored at zero before summing, so a net borrow on one \
                 chain never offsets supply on another.",
                total.humanize(GLOBAL_SCALE),
                per_chain.join(" + "),
                pct,
                nav.humanize(GLOBAL_SCALE)
            ),
            "reduce this venue's exposure on any chain, or diversify to a different protocol",
        ));
    }
    None
}

/// The rule a borrow refuses under when it would pass the signed borrowing limit.
pub const BORROW_RULE: &str = "global.caps.max_group_leverage";
const BORROW_STAYS: &str =
    "This borrow wasn't sent. Paying back and adding collateral are not affected.";
const BORROW_REMEDY: &str = "borrow less, add collateral first, or change the limit on your Orbit \
                             page, under Rules (Most borrowing in one protocol)";

/// A borrow whose effect can't be measured is not shown to fit the signed limit: refused, never
/// skipped.
pub fn borrow_unverifiable() -> Denial {
    deny(
        &format!("{BORROW_RULE}.unverifiable"),
        format!(
            "Orbit couldn't read what you have put in and borrowed there just now, so this borrow \
             can't be checked against your borrowing limit. {BORROW_STAYS}"
        ),
        "refresh your portfolio reading (refresh_state), then try again",
    )
}

/// Rule 4 — `max_group_leverage`: `gross_credit ÷ net` of one provider on one network, as a
/// borrow would leave it.
///
/// Judges borrows only. For a borrow, `deployments` carries the group AFTER it
/// (`pipeline::borrow_limit`), so the first borrow is judged like any other. Adding collateral Δ
/// raises gross and net equally and `(g+Δ)/(n+Δ) < g/n` whenever `g > n`, so collateral is never
/// refused here; a repay is no increase.
pub fn group_leverage(m: &GlobalMandate, f: &GlobalFacts<'_>) -> Option<Denial> {
    if !f.is_increase || !f.is_debt_position {
        return None;
    }
    let cap_raw = m.global.caps.max_group_leverage.as_ref()?;
    let read = || {
        let cap = Signed::parse_units(cap_raw, 2).ok()?;
        let g = group_of(f).filter(|g| !g.is_unverifiable())?;
        let credit = Signed::parse_humanized(&g.gross_credit, GLOBAL_SCALE).ok()?;
        let net = Signed::parse_humanized(&g.net, GLOBAL_SCALE).ok()?;
        Some((cap, g, credit.abs(), net))
    };
    let Some((cap, g, credit, net)) = read() else {
        return Some(borrow_unverifiable());
    };
    // Compared exactly: credit ÷ net > cap ⇔ credit × 100 > net × cap(2dp).
    let (Some(hundredfold), Some(bound)) = (
        credit.checked_mul(U256::from(100u64)),
        net.abs().checked_mul(cap),
    ) else {
        return Some(borrow_unverifiable());
    };
    if net.is_positive() && hundredfold <= bound {
        return None;
    }
    let network = crate::kit_chain::display_name(&g.chain);
    let limit = if cap == LEVERAGE_ONE {
        "Your limits allow no borrowing (Most borrowing in one protocol: 1×).".to_string()
    } else {
        format!(
            "Your limit \"Most borrowing in one protocol\" is {}×.",
            crate::portfolio::humanize_u256(cap, 2)
        )
    };
    let after = if net.is_positive() {
        // Rounded up, so a refused figure never reads as equal to the limit.
        format!(
            "bring you to {}× at {} on {network}",
            crate::portfolio::humanize_u256(hundredfold.div_ceil(net.abs()), 2),
            g.protocol
        )
    } else {
        format!(
            "make you owe at least as much at {} on {network} as you have put in there",
            g.protocol
        )
    };
    Some(deny(
        BORROW_RULE,
        format!("{limit} This borrow would {after}. {BORROW_STAYS}"),
        BORROW_REMEDY,
    ))
}

pub const PERP_RULE: &str = "global.caps.max_perp_leverage";
/// Recorded when the group leverage limit is the one applied to a perp order,
/// because the mandate sets no perp leverage limit.
pub const PERP_FROM_GROUP_RULE: &str = "global.caps.max_perp_leverage.from_group_leverage";

/// Which leverage limit binds a perp order, and how to name it to the owner.
/// The perp limit when set; otherwise the group limit (the same ratio,
/// compared the same way); `None` when the mandate sets neither, which leaves
/// perps without a leverage limit.
pub fn perp_leverage_source(m: &GlobalMandate) -> Option<(&str, &'static str)> {
    match (
        &m.global.caps.max_perp_leverage,
        &m.global.caps.max_group_leverage,
    ) {
        (Some(raw), _) => Some((raw.as_str(), "your perp leverage limit")),
        (None, Some(raw)) => Some((
            raw.as_str(),
            "your group leverage limit, which also covers perps,",
        )),
        (None, None) => None,
    }
}
/// USDC on HyperCore carries 6 decimals on the wire: the basis of the perp
/// risk module's notionals and of the margin precompile's USD fields.
pub const CORE_USD_DECIMALS: u8 = 6;

/// Perp leverage: gross open notional after the order ÷ verified
/// Core equity, on risk-increasing HyperCore orders only. Refuses, never
/// guesses, when the equity read is missing, stale or non-positive. Isolated
/// positions count like cross ones: the margin summary includes them.
pub fn perp_leverage(m: &GlobalMandate, f: &GlobalFacts<'_>) -> Option<Denial> {
    if !f.is_increase || !f.is_core_order {
        return None;
    }
    let (raw, limit) = perp_leverage_source(m)?;
    // Every refusal below is owner text in plain words. The measured detail
    // (block, raw figures, the read error) goes to the log only. The limit
    // applies to this Safe's own Hyperliquid account.
    const EXITS: &str = "Nothing was sent. Closing or reducing positions is not affected.";
    let cap = match super::global::perp_leverage_cap(raw) {
        Ok(Some(cap)) => cap,
        Ok(None) => {
            return Some(deny(
                &format!("{PERP_RULE}.disallowed"),
                format!(
                    "Your limits don't allow perp positions, so Orbit can't open or add to one. {EXITS}"
                ),
                "propose a new mandate version with a perp leverage limit if you want perps",
            ));
        }
        Err(why) => {
            tracing::info!(raw, why = %why, "perp leverage limit unreadable");
            return Some(deny(
                PERP_RULE,
                format!(
                    "Orbit can't read {limit} as written, so this order can't be checked against it. {EXITS}"
                ),
                "propose a corrected mandate version",
            ));
        }
    };
    let facts = match &f.perp {
        Some(Ok(facts)) => facts,
        unread => {
            if let Some(Err(why)) = unread {
                // The provider's nodes couldn't serve the pinned read, twice:
                // a read miss, retryable, not the limit.
                if crate::reads::pinned_call::node_side_text(why) {
                    return Some(crate::pipeline::reference_unavailable::core_read_denial(
                        why,
                    ));
                }
                tracing::info!(why = %crate::redact::no_urls(why), "perp leverage: account not read");
            }
            return Some(deny(
                &format!("{PERP_RULE}.unverifiable"),
                format!(
                    "Orbit couldn't read your Hyperliquid account just now, so this order can't be checked against {limit}. {EXITS}"
                ),
                "try again shortly",
            ));
        }
    };
    if facts.equity <= 0 {
        tracing::info!(
            equity = facts.equity,
            block = facts.block,
            "perp leverage: account value not positive"
        );
        return Some(deny(
            &format!("{PERP_RULE}.equity_non_positive"),
            format!(
                "Your Hyperliquid account has no value left to measure leverage against, so Orbit can't open or add to perp positions. {EXITS}"
            ),
            "add funds to the trading account or reduce your positions",
        ));
    }
    let equity = U256::from(facts.equity.unsigned_abs());
    // gross ÷ equity > cap  ⇔  gross × 100 > equity × cap(2dp)
    let cap_2dp = cap;
    if facts.gross_after * U256::from(100u64) > equity * cap_2dp {
        let ratio = facts.gross_after * U256::from(100u64) / equity;
        tracing::info!(
            gross = %facts.gross_after,
            equity = %equity,
            block = facts.block,
            "perp leverage over the limit"
        );
        return Some(deny(
            PERP_RULE,
            format!(
                "This order would put this Safe's Hyperliquid leverage at {}×; {limit} is {}×. {EXITS}",
                crate::portfolio::humanize_u256(ratio, 2),
                crate::portfolio::humanize_u256(cap_2dp, 2),
            ),
            "make the order smaller, cancel resting orders, or add funds to the trading account",
        ));
    }
    // Each dex on its own too: gross over total equity alone could hide one
    // dex far above the limit. The words are the account's own.
    match dex_over_cap(&facts.per_dex, cap_2dp) {
        None => None,
        Some((dex, None)) => {
            tracing::info!(
                dex,
                block = facts.block,
                "perp leverage: a dex has exposure and no value"
            );
            Some(deny(
                &format!("{PERP_DEX_RULE}.equity_non_positive"),
                format!(
                    "Your Hyperliquid account has no value left to measure leverage against, so Orbit can't open or add to perp positions. {EXITS}"
                ),
                "add funds to the trading account or reduce your positions",
            ))
        }
        Some((dex, Some(ratio))) => {
            tracing::info!(
                dex,
                block = facts.block,
                "perp leverage over the limit on one dex"
            );
            Some(deny(
                PERP_DEX_RULE,
                format!(
                    "This order would put this Safe's Hyperliquid leverage at {}×; {limit} is {}×. {EXITS}",
                    crate::portfolio::humanize_u256(ratio, 2),
                    crate::portfolio::humanize_u256(cap_2dp, 2),
                ),
                "make the order smaller, cancel resting orders, or add funds to the trading account",
            ))
        }
    }
}

/// Rule 5: chain allocation: chain NAV ÷ global NAV, on increases on that
/// chain. The per-chain risk statement (chain/bridge risk).
pub fn chain_allocation(overlay: Option<&ChainOverlay>, f: &GlobalFacts<'_>) -> Option<Denial> {
    if !f.is_increase {
        return None;
    }
    let pct = overlay?.max_nav_allocation_pct?;
    if f.global_nav.is_none()
        && let NavBasis::Unconfirmed { stale } = &f.basis
        && !stale.is_empty()
    {
        return Some(nav_stale_safe(
            "chains.max_nav_allocation_pct.nav_stale_safe",
            "chain allocation",
            stale,
        ));
    }
    if f.global_nav.is_none()
        && let NavBasis::Unread { unread } = &f.basis
        && !unread.is_empty()
    {
        return Some(nav_unread_safe(
            &format!("chains.max_nav_allocation_pct.{NAV_UNREAD_SAFE}"),
            unread,
        ));
    }
    let (Some(nav), Some(chain_nav)) = (f.global_nav.filter(|n| n.is_positive()), f.chain_nav)
    else {
        return Some(allocation_unverifiable_here(f));
    };
    if !chain_nav.is_positive() {
        return None;
    }
    if exceeds(chain_nav.abs(), nav.abs(), pct) {
        return Some(deny(
            "chains.max_nav_allocation_pct",
            format!(
                "chain `{}` holds {} of global NAV {}, above its {}% allocation cap — no further \
                 increases on this chain. This is chain/bridge risk, deliberately separate from \
                 venue concentration.",
                f.chain,
                chain_nav.humanize(GLOBAL_SCALE),
                nav.humanize(GLOBAL_SCALE),
                pct
            ),
            "deploy on another chain, or bridge value off this one first",
        ));
    }
    None
}

/// No governed Safe has a portfolio snapshot at all — the fleet has not been
/// read yet, as opposed to having been read and come back unpriceable.
pub fn allocation_unverifiable() -> Denial {
    deny(
        "chains.max_nav_allocation_pct.unverifiable",
        "The chain allocation cap cannot be checked: no governed Safe has a portfolio snapshot \
         yet, so there is no global NAV to measure this chain against."
            .into(),
        "start or wait for the portfolio poller, then retry",
    )
}

/// The fleet HAS been read and the answer is still not usable. Says which
/// half is missing and, when the reason is holdings that could not be priced,
/// NAMES THEM; a refresh cannot make a stale feed fresh, so the remedy points
/// at pricing them.
fn allocation_unverifiable_here(f: &GlobalFacts<'_>) -> Denial {
    let mut blocking: Vec<&str> = f
        .deployments
        .iter()
        .filter(|g| g.chain == f.chain)
        .flat_map(|g| g.unvalued_members.iter().map(String::as_str))
        .collect();
    blocking.sort_unstable();
    blocking.dedup();

    let named = if blocking.is_empty() {
        String::new()
    } else {
        let shown: Vec<&str> = blocking.iter().take(6).copied().collect();
        let more = blocking.len().saturating_sub(shown.len());
        format!(
            " The positions with no accounting-currency value on `{}` are: {}{}.",
            f.chain,
            shown.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        )
    };

    let (which, remedy) = if f.global_nav.filter(|n| n.is_positive()).is_none() {
        (
            "global NAV across the governed Safes is not positive or could not be established",
            "establish a positive global NAV — check the governed Safes' snapshots and the feeds \
             behind them",
        )
    } else {
        (
            "this chain's NAV could not be established",
            "price the positions named above, or remove them from this chain, before increasing \
             here. Refreshing a snapshot does not make a stale feed fresh.",
        )
    };

    deny(
        "chains.max_nav_allocation_pct.unverifiable",
        format!(
            "The chain allocation cap cannot be checked because {which}.{named} Exits, repays and \
             deleveraging are NOT affected by this."
        ),
        remedy,
    )
}

/// Every G1 cap, first-deny-wins, with the rules that ran recorded.
///
/// The NAV basis token is always pushed, even when nothing denies: which
/// denominator bound a decision is provenance, not an error detail.
pub fn evaluate_global(m: &GlobalMandate, f: &GlobalFacts<'_>) -> (Option<Denial>, Vec<String>) {
    let mut rules = vec![f.basis.rule_token()];

    if !f.is_increase {
        // Direction-awareness: value caps apply to deployments only. An exit,
        // repay or deleverage is never gated by a global-NAV question.
        rules.push("global.direction.exit_exempt".into());
        return (None, rules);
    }

    let overlay = match super::overlay_scope::resolve(m, f.chain) {
        Ok(overlay) => overlay,
        Err(reason) => {
            rules.push(super::overlay_scope::RULE.into());
            return (
                Some(deny(
                    super::overlay_scope::RULE,
                    reason,
                    "review a corrective chain-scoped proposal and re-sign",
                )),
                rules,
            );
        }
    };

    rules.push("global.caps.concentration".into());
    if let Some(d) = position_concentration(m, overlay, f) {
        return (Some(d), rules);
    }
    rules.push("global.caps.protocol_concentration".into());
    if let Some(d) = protocol_concentration(m, overlay, f) {
        return (Some(d), rules);
    }
    if f.core_spot {
        // An unleveraged spot holding; neither leverage rule measures it.
        rules.push("global.caps.leverage.spot_exempt".into());
    } else if f.is_core_order {
        if m.global.caps.max_perp_leverage.is_some() {
            rules.push(PERP_RULE.into());
            if let Some(d) = perp_leverage(m, f) {
                return (Some(d), rules);
            }
        } else if m.global.caps.max_group_leverage.is_some() {
            // No perp leverage limit but a group leverage limit: the group
            // limit binds perps with the same comparison. With neither, perps
            // carry no leverage limit.
            rules.push(PERP_RULE.into());
            rules.push(PERP_FROM_GROUP_RULE.into());
            if let Some(d) = perp_leverage(m, f) {
                return (Some(d), rules);
            }
        }
    } else if m.global.caps.max_group_leverage.is_some() {
        rules.push("global.caps.max_group_leverage".into());
        if let Some(d) = group_leverage(m, f) {
            return (Some(d), rules);
        }
    }
    if overlay.and_then(|o| o.max_nav_allocation_pct).is_some() {
        rules.push("chains.max_nav_allocation_pct".into());
        if let Some(d) = chain_allocation(overlay, f) {
            return (Some(d), rules);
        }
    }
    (None, rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portfolio::exposure::group_positions;
    use crate::portfolio::{PositionEntry, VALUATION_ACCOUNTING, VALUATION_UNPRICED};

    /// Real position ids from the shipped `mainnet_rootfile.toml`.
    const AAVE_USDC_POS: &str = "190354774460700706313461980309120708444";

    /// Values are given in whole accounting units and scaled to the 18dp
    /// canonical basis the global layer works in.
    fn pos(id: &str, protocol: Option<&str>, units: f64) -> PositionEntry {
        let raw = U256::from((units.abs() * 100.0).round() as u128)
            * U256::from(10u64).pow(U256::from(16u64)); // 2dp → 18dp
        PositionEntry {
            display: Default::default(),
            position_id: id.into(),
            label: "aavev3.account.USDC".into(),
            description: "d".into(),
            value: format!("{:.2}", units.abs()),
            unit: None,
            valuation_source: VALUATION_ACCOUNTING.into(),
            is_debt: units < 0.0,
            group_id: "0".into(),
            last_accounted_block: 1,
            exposure_raw: Some(Signed::with_is_debt(raw, units < 0.0)),
            protocol: protocol.map(String::from),
        }
    }

    fn unpriced(id: &str, protocol: Option<&str>) -> PositionEntry {
        let mut p = pos(id, protocol, 1.0);
        p.exposure_raw = None;
        p.valuation_source = VALUATION_UNPRICED.into();
        p
    }

    fn nav(units: f64) -> Option<Signed> {
        Some(Signed::credit(
            U256::from((units.abs() * 100.0).round() as u128)
                * U256::from(10u64).pow(U256::from(16u64)),
        ))
    }

    fn mandate(extra: &str) -> GlobalMandate {
        crate::policy::global::parse_global(&format!(
            r#"
[mandate]
schema = "g1"
version = 1
safes = ["mainnet_safe", "base_safe"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "1000"
daily_deployment = "5000"
{extra}
[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
        ))
        .expect("test mandate parses")
    }

    fn facts<'a>(
        deployments: &'a [ExposureGroup],
        chain: &'a str,
        protocol: Option<&'a str>,
        global_nav: Option<Signed>,
    ) -> GlobalFacts<'a> {
        GlobalFacts {
            global_nav,
            basis: NavBasis::Conservative,
            deployments,
            chain,
            chain_nav: None,
            protocol,
            position_id: Some(AAVE_USDC_POS),
            is_debt_position: false,
            position_after: None,
            is_increase: true,
            is_core_order: false,
            core_spot: false,
            perp: None,
        }
    }

    /// Cents: `perp(450, 100, _)` is 4.50 USDC gross against 1.00 USDC equity.
    fn perp(gross_cents: u64, equity_cents: i128, isolated: bool) -> PerpFacts {
        PerpFacts {
            isolation_requested_at: 0,
            per_dex: vec![],
            gross_after: U256::from(gross_cents) * U256::from(10_000u64),
            equity: equity_cents * 10_000,
            block: 100,
            isolated,
        }
    }

    fn core_facts<'a>(perp: Option<Result<PerpFacts, String>>, increase: bool) -> GlobalFacts<'a> {
        GlobalFacts {
            global_nav: nav(1_000.0),
            basis: NavBasis::Conservative,
            deployments: &[],
            chain: "hyperevm",
            chain_nav: None,
            protocol: Some("hyperliquid"),
            position_id: Some("perp-pos"),
            is_debt_position: false,
            position_after: None,
            is_increase: increase,
            is_core_order: true,
            core_spot: false,
            perp,
        }
    }

    /// The perp cap runs only on risk-increasing Core orders, from
    /// pinned-block equity; it refuses instead of guessing, and never touches
    /// the lending rule (nor is touched by it).
    #[test]
    fn perp_leverage_cap_gates_core_increases_from_verified_equity_and_refuses_the_unverifiable() {
        let m = mandate("max_perp_leverage = \"3.00\"\n");
        // 4.50 gross ÷ 1.00 equity = 4.50× > 3.00× → denied with the numbers.
        let (d, rules) = evaluate_global(&m, &core_facts(Some(Ok(perp(450, 100, false))), true));
        let d = d.expect("denied");
        assert_eq!(d.rule, PERP_RULE);
        assert!(
            d.explanation.contains("leverage at 4.50×")
                && d.explanation.contains("your perp leverage limit is 3.00×"),
            "{}",
            d.explanation
        );
        assert!(
            rules.iter().any(|r| r == PERP_RULE)
                && !rules.iter().any(|r| r == "global.caps.max_group_leverage")
        );
        // Under the cap passes; a 10× cap passes the same numbers.
        assert!(
            evaluate_global(&m, &core_facts(Some(Ok(perp(250, 100, false))), true))
                .0
                .is_none()
        );
        let loose = mandate("max_perp_leverage = \"10.00\"\n");
        assert!(
            evaluate_global(&loose, &core_facts(Some(Ok(perp(450, 100, false))), true))
                .0
                .is_none()
        );
        // Exits are exempt even above the cap.
        let (d, rules) = evaluate_global(&m, &core_facts(Some(Ok(perp(450, 100, false))), false));
        assert!(d.is_none() && rules.iter().any(|r| r == "global.direction.exit_exempt"));
        // Unverifiable and non-positive equity refuse, never a ratio.
        for (facts, token) in [
            (core_facts(None, true), ".unverifiable"),
            (
                core_facts(Some(Err("reads disagree by block".into())), true),
                ".unverifiable",
            ),
            (
                core_facts(Some(Ok(perp(0, 0, false))), true),
                ".equity_non_positive",
            ),
            (
                core_facts(Some(Ok(perp(10, -1, false))), true),
                ".equity_non_positive",
            ),
        ] {
            let d = evaluate_global(&m, &facts).0.expect(token);
            assert_eq!(d.rule, format!("{PERP_RULE}{token}"));
            assert!(
                !d.explanation.contains('×'),
                "no ratio in a refusal: {}",
                d.explanation
            );
        }
        // An account read the provider's nodes couldn't serve (both passes) is
        // a read miss, retryable, not the cap.
        let node_side = format!(
            "Core margin observation unavailable: {}precompile failed: out of gas",
            crate::reads::pinned_call::NODE_SIDE_MARK
        );
        let d = evaluate_global(&m, &core_facts(Some(Err(node_side)), true))
            .0
            .expect("refused");
        assert_eq!(
            d.rule,
            crate::pipeline::reference_unavailable::CORE_READ_RULE
        );
        assert_eq!(
            d.explanation,
            crate::pipeline::reference_unavailable::CORE_READ_SENTENCE
        );
        // "none" disallows every Core increase.
        let none = mandate("max_perp_leverage = \"no perps\"\n");
        assert_eq!(
            evaluate_global(&none, &core_facts(Some(Ok(perp(1, 10_000, false))), true))
                .0
                .unwrap()
                .rule,
            format!("{PERP_RULE}.disallowed")
        );
        // No perp cap: no perp rule token and nothing denied on cap grounds.
        let v6 = mandate("");
        let (d, rules) = evaluate_global(&v6, &core_facts(Some(Ok(perp(450, 100, false))), true));
        assert!(d.is_none() && !rules.iter().any(|r| r.starts_with(PERP_RULE)));
        // A lending increase never runs the perp rule, even with both caps set.
        let both = mandate("max_perp_leverage = \"3.00\"\nmax_group_leverage = \"2\"\n");
        let (_, rules) = evaluate_global(&both, &facts(&[], "base", Some("aavev3"), nav(1_000.0)));
        assert!(
            rules.iter().any(|r| r == "global.caps.max_group_leverage")
                && !rules.iter().any(|r| r.starts_with(PERP_RULE))
        );
        let (_, rules) =
            evaluate_global(&both, &core_facts(Some(Ok(perp(1, 10_000, false))), true));
        assert!(
            rules.iter().any(|r| r == PERP_RULE)
                && !rules.iter().any(|r| r == "global.caps.max_group_leverage")
        );
    }

    // ───────────────────── looped positions at net ─────────────────────

    /// A health-factor-improving collateral deposit on a looped Aave position
    /// passes: gross collateral $21.88, debt $7.30, net $14.58. Measured gross
    /// (21.88/14.58 = 150%) it would be denied.
    #[test]
    fn hermes_p0_a_health_improving_collateral_deposit_passes() {
        let positions = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 21.88),
            pos("weth-debt-leg", Some("aavev3"), -7.30),
        ];
        let groups = group_positions(&positions, "mainnet", 18);
        assert_eq!(groups[0].gross_credit, "21.88");
        assert_eq!(groups[0].gross_debt, "7.30");
        assert_eq!(groups[0].net, "14.58", "net is the committed capital");

        // Gross ÷ NAV = 150%.
        let m = mandate("max_position_concentration_pct = 100\n");
        let f = facts(&groups, "mainnet", Some("aavev3"), nav(14.58));

        let (denial, rules) = evaluate_global(&m, &f);
        assert_eq!(
            denial, None,
            "the exact denied deposit must now PASS at net: {denial:?}"
        );
        assert!(rules.iter().any(|r| r == "global.caps.concentration"));

        // And it is genuinely the net/gross distinction doing the work: the
        // same numbers measured gross would breach.
        assert!(
            exceeds(
                Signed::parse_humanized("21.88", GLOBAL_SCALE)
                    .unwrap()
                    .abs(),
                Signed::parse_humanized("14.58", GLOBAL_SCALE)
                    .unwrap()
                    .abs(),
                100
            ),
            "gross 21.88 over NAV 14.58 must exceed 100% — otherwise this test proves nothing"
        );
    }

    /// The general property: collateral up, debt unchanged ⇒ leverage moves
    /// TOWARD 1, so the leverage rule can never punish a top-up or a repay.
    /// Arithmetic, not a carve-out: (g+d)/(n+d) < g/n whenever g > n.
    #[test]
    fn collateral_up_debt_unchanged_never_raises_leverage() {
        let m = mandate("max_group_leverage = \"1.40\"\n");
        let mut last: Option<u128> = None;
        for topup in [0.0, 5.0, 20.0, 100.0] {
            let positions = vec![
                pos(AAVE_USDC_POS, Some("aavev3"), 21.88 + topup),
                pos("debt", Some("aavev3"), -7.30),
            ];
            let groups = group_positions(&positions, "mainnet", 18);
            let lev: u128 = groups[0]
                .leverage
                .as_ref()
                .and_then(|l| Signed::parse_units(l, 2).ok())
                .map(|v| u128::from_le_bytes(v.to_le_bytes::<32>()[..16].try_into().unwrap()))
                .expect("leverage defined");
            if let Some(prev) = last {
                assert!(
                    lev < prev,
                    "adding collateral must LOWER leverage: {lev} !< {prev}"
                );
            }
            last = Some(lev);
            // At 1.50 a further borrow is over the bound; a top-up never is.
            let f = facts(&groups, "mainnet", Some("aavev3"), nav(14.58 + topup));
            let d = group_leverage(&m, &f);
            assert_eq!(d, None, "a top-up is never refused by this rule");
        }
    }

    /// A repay is never denied — it is not an increase at all.
    #[test]
    fn a_repay_is_never_denied_by_any_global_cap() {
        let positions = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 21.88),
            pos("debt", Some("aavev3"), -7.30),
        ];
        let groups = group_positions(&positions, "mainnet", 18);
        let m = mandate(
            "max_position_concentration_pct = 1\nmax_protocol_concentration_pct = 1\nmax_group_leverage = \"1.01\"\n",
        );
        let mut f = facts(&groups, "mainnet", Some("aavev3"), nav(14.58));
        f.is_increase = false;
        let (d, rules) = evaluate_global(&m, &f);
        assert_eq!(
            d, None,
            "impossibly tight caps must still not block a repay"
        );
        assert!(
            rules.iter().any(|r| r == "global.direction.exit_exempt"),
            "{rules:?}"
        );
    }

    // ───────────────────────── looping ─────────────────────────

    /// The looping acceptance: supply 10 → borrow 5 → re-supply 5 nets to 10,
    /// so the re-supply passes a cap that the 15 gross would breach; a
    /// `max_group_leverage = 2` then denies the next round's borrow.
    #[test]
    fn looping_passes_at_net_until_the_leverage_bound_bites() {
        let after_loop = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 10.0),
            pos("debt", Some("aavev3"), -5.0),
            pos("resupply", Some("aavev3"), 5.0),
        ];
        let g = group_positions(&after_loop, "mainnet", 18);
        assert_eq!(g[0].gross_credit, "15.00");
        assert_eq!(g[0].net, "10.00");
        assert_eq!(g[0].leverage.as_deref(), Some("1.50"));

        // 100% of a 10.00 NAV: net 10.00 passes, gross 15.00 would not.
        let m = mandate("max_position_concentration_pct = 100\nmax_group_leverage = \"2\"\n");
        let f = facts(&g, "mainnet", Some("aavev3"), nav(10.0));
        assert_eq!(
            evaluate_global(&m, &f).0,
            None,
            "1.50x is under the 2x bound"
        );

        // Another round: 20 gross / 10 net = 2.00... still at the bound; one
        // more takes it over.
        let deeper = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 10.0),
            pos("debt", Some("aavev3"), -12.5),
            pos("resupply", Some("aavev3"), 12.5),
        ];
        let g2 = group_positions(&deeper, "mainnet", 18);
        assert_eq!(g2[0].net, "10.00");
        assert_eq!(g2[0].leverage.as_deref(), Some("2.25"));
        let mut f2 = facts(&g2, "mainnet", Some("aavev3"), nav(10.0));
        assert_eq!(
            group_leverage(&m, &f2),
            None,
            "supplying again is never what this rule refuses"
        );
        f2.is_debt_position = true;
        let d = group_leverage(&m, &f2).expect("the borrow to 2.25x must breach a 2x bound");
        assert_eq!(d.rule, "global.caps.max_group_leverage");
        assert!(d.explanation.contains("2.25"), "{}", d.explanation);
        assert!(
            d.explanation.contains("adding collateral"),
            "the refusal must say what stays possible: {}",
            d.explanation
        );
    }

    // ───────────────────── cross-chain no-netting ─────────────────────

    /// Cross-chain no-netting AT THE ENGINE LEVEL: debt on mainnet must never
    /// offset credit on Base for the protocol cap.
    #[test]
    fn debt_on_one_chain_never_offsets_credit_on_another() {
        let mainnet = group_positions(&[pos("a", Some("aavev3"), -6.0)], "mainnet", 18);
        let base = group_positions(&[pos("b", Some("aavev3"), 9.0)], "base", 18);
        let all: Vec<ExposureGroup> = mainnet.into_iter().chain(base).collect();

        // Aggregate is 0 + 9 = 9, NOT 9 - 6 = 3. Against a NAV of 10 that is
        // 90%: a 50% cap must DENY, which it could not if netting happened.
        let m = mandate("max_protocol_concentration_pct = 50\n");
        let f = facts(&all, "base", Some("aavev3"), nav(10.0));
        let d = protocol_concentration(&m, None, &f).expect("90% must breach a 50% cap");
        assert!(d.explanation.contains("9.00"), "{}", d.explanation);
        assert!(
            d.explanation.contains("floored at zero"),
            "{}",
            d.explanation
        );
        // If it had netted to 3.00 (30%), it would have passed — prove the
        // distinction is load-bearing.
        assert!(!exceeds(
            Signed::parse_humanized("3.00", GLOBAL_SCALE).unwrap().abs(),
            Signed::parse_humanized("10.00", GLOBAL_SCALE)
                .unwrap()
                .abs(),
            50
        ));
    }

    /// Half of a total of 10, which passes, and one smallest unit more, which doesn't.
    fn half_and_one_more() -> [(U256, bool); 2] {
        let half = U256::from(5u64) * U256::from(10u64).pow(U256::from(18u64));
        [(half, true), (half + U256::from(1u64), false)]
    }

    #[test]
    fn a_protocol_share_passes_exactly_at_its_limit_and_not_one_unit_above() {
        let m = mandate("max_protocol_concentration_pct = 50\n");
        for (value, passes) in half_and_one_more() {
            let mut held = pos("a", Some("aavev3"), 5.0);
            held.exposure_raw = Some(Signed::credit(value));
            let groups = group_positions(&[held], "base", 18);
            let f = facts(&groups, "base", Some("aavev3"), nav(10.0));
            let denied = protocol_concentration(&m, None, &f).map(|d| d.rule);
            let rule = "global.caps.protocol_concentration";
            assert_eq!(denied.as_deref(), (!passes).then_some(rule), "{value}");
        }
    }

    #[test]
    fn a_network_share_passes_exactly_at_its_limit_and_not_one_unit_above() {
        let overlay: ChainOverlay = toml::from_str("max_nav_allocation_pct = 50\n").unwrap();
        for (value, passes) in half_and_one_more() {
            let mut f = facts(&[], "base", None, nav(10.0));
            f.chain_nav = Some(Signed::credit(value));
            let denied = chain_allocation(Some(&overlay), &f).map(|d| d.rule);
            let rule = "chains.max_nav_allocation_pct";
            assert_eq!(denied.as_deref(), (!passes).then_some(rule), "{value}");
        }
    }

    // ───────────────────────── unknown group ─────────────────────────

    /// The `unknown` group is its own worst case: an increase into a position
    /// no rootfile action declares is capped as if `unknown` were one venue,
    /// and the refusal names the missing identity.
    #[test]
    fn an_unidentified_position_is_capped_as_its_own_worst_case() {
        let groups = group_positions(
            &[pos("mystery", None, 8.0), pos("other-mystery", None, 1.0)],
            "mainnet",
            18,
        );
        assert_eq!(groups[0].protocol, UNKNOWN_PROTOCOL);

        let m = mandate("max_protocol_concentration_pct = 50\n");
        let f = facts(&groups, "mainnet", None, nav(10.0));
        let d = protocol_concentration(&m, None, &f).expect("90% of NAV must breach 50%");
        assert_eq!(d.rule, "global.caps.protocol_concentration");
        assert!(
            d.explanation.contains(UNKNOWN_PROTOCOL),
            "{}",
            d.explanation
        );
        assert!(
            d.explanation.contains("no rootfile action declares"),
            "must name WHY the identity is missing: {}",
            d.explanation
        );
    }

    /// A group with an unvaluable member denies and names the member — an
    /// increase can never proceed on an exposure nobody could measure.
    #[test]
    fn an_unverifiable_group_denies_naming_what_could_not_be_proven() {
        let groups = group_positions(
            &[
                pos(AAVE_USDC_POS, Some("aavev3"), 5.0),
                unpriced("stuck", Some("aavev3")),
            ],
            "mainnet",
            18,
        );
        let m = mandate("max_position_concentration_pct = 90\n");
        let f = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        let d = position_concentration(&m, None, &f).expect("unverifiable must deny");
        assert_eq!(d.rule, "global.caps.concentration.group_unverifiable");
        assert!(
            d.explanation.contains("stuck"),
            "must NAME it: {}",
            d.explanation
        );
        assert!(d.explanation.contains("never exempt"), "{}", d.explanation);

        // …and the same position as an EXIT is not blocked.
        let mut f2 = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        f2.is_increase = false;
        assert_eq!(
            evaluate_global(&m, &f2).0,
            None,
            "exits are never gated by this"
        );
    }

    // ───────────────────── A1/A2: stale holders, unreadable groups ─────────────────────

    fn stale(protocol: &str, chain: &str) -> StaleHeld {
        StaleHeld {
            safe: StaleSafe {
                safe: "base_safe".into(),
                chain: "base".into(),
                saved: "20 Dec 2026, 08:00 UTC".into(),
                why: None,
            },
            protocol: protocol.into(),
            chain: chain.into(),
        }
    }

    /// A1: in degraded mode a stale Safe's old holdings would sit over a total that leaves it out.
    /// A capped increase in a protocol it held refuses; one it did not hold, and any exit, do not.
    #[test]
    fn a_stale_sibling_holding_the_protocol_refuses_a_capped_increase() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aavev3"), 10.0)], "mainnet", 18);
        let m = mandate("max_protocol_concentration_pct = 50\n");
        let mut f = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        f.basis = NavBasis::Degraded {
            excluded: vec!["base_safe".into()],
            stale_held: vec![stale("aavev3", "base")],
        };
        let d = evaluate_global(&m, &f)
            .0
            .expect("a stale holder of aavev3 refuses");
        assert_eq!(
            d.rule,
            format!("global.caps.protocol_concentration.{STALE_HOLDER}")
        );
        assert!(d.explanation.contains("`base_safe`"), "{}", d.explanation);
        assert!(
            d.explanation
                .contains("Exits, repays and deleveraging are not affected")
        );

        // A stale sibling that held something else does not stop normal use.
        f.basis = NavBasis::Degraded {
            excluded: vec!["base_safe".into()],
            stale_held: vec![stale("morpho", "base")],
        };
        assert_eq!(evaluate_global(&m, &f).0, None, "10 of 100 fits under 50%");

        // An exit is never blocked.
        f.basis = NavBasis::Degraded {
            excluded: vec!["base_safe".into()],
            stale_held: vec![stale("aavev3", "base")],
        };
        f.is_increase = false;
        assert_eq!(evaluate_global(&m, &f).0, None);
    }

    /// A1 for position concentration: only the group-NET branch sums Safes, so only there does a
    /// stale holder of the same protocol on the same chain refuse.
    #[test]
    fn a_stale_sibling_in_the_same_net_group_refuses_position_concentration() {
        let debt = ExposureGroup {
            protocol: "aavev3".into(),
            chain: "mainnet".into(),
            gross_credit: "30.00".into(),
            gross_debt: "20.00".into(),
            net: "10.00".into(),
            net_floored: "10.00".into(),
            leverage: None,
            members: 2,
            unvalued_members: vec![],
        };
        let groups = [debt];
        let m = mandate("max_position_concentration_pct = 50\n");
        let mut f = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        assert_eq!(evaluate_global(&m, &f).0, None);
        f.basis = NavBasis::Degraded {
            excluded: vec!["base_safe".into()],
            stale_held: vec![stale("aavev3", "mainnet")],
        };
        let d = evaluate_global(&m, &f).0.expect("refused");
        assert_eq!(d.rule, format!("global.caps.concentration.{STALE_HOLDER}"));
        f.basis = NavBasis::Degraded {
            excluded: vec!["base_safe".into()],
            stale_held: vec![stale("aavev3", "base")],
        };
        assert_eq!(
            evaluate_global(&m, &f).0,
            None,
            "another chain's group is not this one"
        );
    }

    /// A2: a saved group amount that does not read refuses (it used to pass the cap unchecked).
    #[test]
    fn a_saved_group_amount_that_does_not_read_refuses() {
        let bad = |net: &str, debt: &str| ExposureGroup {
            protocol: "aavev3".into(),
            chain: "mainnet".into(),
            gross_credit: "30.00".into(),
            gross_debt: debt.into(),
            net: net.into(),
            net_floored: net.into(),
            leverage: None,
            members: 2,
            unvalued_members: vec![],
        };
        let groups = [bad("ten", "0.00")];
        let m = mandate("max_protocol_concentration_pct = 50\n");
        let f = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        let d = evaluate_global(&m, &f).0.expect("protocol cap refuses");
        assert_eq!(
            d.rule,
            "global.caps.protocol_concentration.group_unreadable"
        );

        let groups = [bad("ten", "20.00")];
        let m = mandate("max_position_concentration_pct = 50\n");
        let f = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        let d = evaluate_global(&m, &f).0.expect("position cap refuses");
        assert_eq!(d.rule, "global.caps.concentration.group_unreadable");
    }

    // ───────────────────── degraded denominator ─────────────────────

    /// Degraded mode: a stale sibling is EXCLUDED, which shrinks the
    /// denominator (the tighter reading), the basis is recorded in
    /// `rules_evaluated`, and the same action as an exit still passes.
    #[test]
    fn a_stale_sibling_tightens_the_denominator_and_says_so() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aavev3"), 6.0)], "mainnet", 18);
        let m = mandate("max_position_concentration_pct = 50\n");

        // Both safes readable: 6.00 of 20.00 = 30% — passes.
        let mut f = facts(&groups, "mainnet", Some("aavev3"), nav(20.0));
        f.position_after = GlobalScaled::from_global_humanized("6.00");
        assert_eq!(evaluate_global(&m, &f).0, None);

        // Base stale ⇒ excluded ⇒ denominator is mainnet's 10.00 alone.
        // 6.00/10.00 = 60% > 50%: the tighter reading denies.
        let mut degraded = facts(&groups, "mainnet", Some("aavev3"), nav(10.0));
        degraded.position_after = GlobalScaled::from_global_humanized("6.00");
        degraded.basis = NavBasis::Degraded {
            excluded: vec!["base_safe".into()],
            stale_held: vec![],
        };
        let (d, rules) = evaluate_global(&m, &degraded);
        assert!(d.is_some(), "the excluded denominator must bind");
        assert!(
            rules
                .iter()
                .any(|r| r == "global.nav.degraded_excluding:base_safe"),
            "the basis must be recorded, not inferred: {rules:?}"
        );

        // The same degradation must NOT block the exit.
        let mut exit = degraded;
        exit.is_increase = false;
        assert_eq!(
            evaluate_global(&m, &exit).0,
            None,
            "exits survive degradation"
        );
    }

    #[test]
    fn the_nav_basis_is_always_recorded_even_when_nothing_denies() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aavev3"), 1.0)], "mainnet", 18);
        let m = mandate("");
        let f = facts(&groups, "mainnet", Some("aavev3"), nav(100.0));
        let (_, rules) = evaluate_global(&m, &f);
        assert_eq!(
            rules[0], "global.nav.conservative",
            "provenance is not an error detail"
        );
    }

    /// With global NAV unknown, concentration caps deny increases instead
    /// of being skipped; exits pass; with no cap there is nothing to check.
    #[test]
    fn concentration_caps_deny_increases_when_global_nav_is_unknown() {
        let m =
            mandate("max_position_concentration_pct = 20\nmax_protocol_concentration_pct = 30\n");
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aave"), 10.0)], "mainnet", 18);
        let f = facts(&groups, "mainnet", Some("aave"), None);
        let d = position_concentration(&m, None, &f).expect("position cap must deny");
        assert_eq!(d.rule, "global.caps.concentration.nav_unverifiable");
        assert!(d.explanation.contains("Exits"), "{}", d.explanation);
        assert!(!d.explanation.contains("0x"));
        let d = protocol_concentration(&m, None, &f).expect("protocol cap must deny");
        assert_eq!(
            d.rule,
            "global.caps.protocol_concentration.nav_unverifiable"
        );
        let mut exit = facts(&groups, "mainnet", Some("aave"), None);
        exit.is_increase = false;
        assert!(
            evaluate_global(&m, &exit).0.is_none(),
            "exits are never blocked"
        );
        let plain = mandate("");
        assert!(position_concentration(&plain, None, &f).is_none());
        assert!(protocol_concentration(&plain, None, &f).is_none());
    }

    /// A total left unknown by a stale Safe refuses increases with a sentence
    /// that names the Safe, its saved time and why it could not be read, and a
    /// `next` that refreshes it. Never the in-flight wording, and never "add
    /// funds". Exits pass.
    #[test]
    fn an_unknown_total_from_a_stale_safe_names_the_safe_and_how_to_refresh() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aave"), 10.0)], "mainnet", 18);
        let m =
            mandate("max_position_concentration_pct = 20\nmax_protocol_concentration_pct = 30\n");
        let mut f = facts(&groups, "mainnet", Some("aave"), None);
        f.basis = NavBasis::Unconfirmed {
            stale: vec![StaleSafe {
                safe: "base-safe".into(),
                chain: "base".into(),
                saved: "17 Oct 2026, 14:06 UTC".into(),
                why: Some("its network connection couldn't read the Safe's past activity".into()),
            }],
        };
        for d in [
            position_concentration(&m, None, &f).expect("position cap denies"),
            protocol_concentration(&m, None, &f).expect("protocol cap denies"),
        ] {
            assert!(d.rule.ends_with(".nav_stale_safe"), "{}", d.rule);
            for needle in [
                "`base-safe`",
                "on Base",
                "17 Oct 2026, 14:06 UTC",
                "past activity",
                "Exits",
            ] {
                assert!(
                    d.explanation.contains(needle),
                    "{needle}: {}",
                    d.explanation
                );
            }
            for absent in [
                "on its way",
                "no current price",
                "add funds",
                "http",
                "0.00",
            ] {
                assert!(
                    !d.explanation.contains(absent),
                    "{absent}: {}",
                    d.explanation
                );
            }
            let next = d.remediation.clone().unwrap();
            assert!(next.contains("get_portfolio"), "{next}");
            assert!(next.contains("`base-safe`"), "{next}");
            assert!(next.contains("fresh: true"), "{next}");
        }
        let (d, rules) = evaluate_global(&m, &f);
        assert_eq!(d.unwrap().rule, "global.caps.concentration.nav_stale_safe");
        assert_eq!(rules[0], "global.nav.unknown_stale:base-safe");
        f.is_increase = false;
        assert!(
            evaluate_global(&m, &f).0.is_none(),
            "exits are never blocked"
        );
    }

    /// The chain allocation cap refuses an unknown total from a stale Safe
    /// with the same named sentence, under its own rule.
    #[test]
    fn chain_allocation_names_the_stale_safe_too() {
        let overlay: ChainOverlay = toml::from_str("max_nav_allocation_pct = 60\n").unwrap();
        let mut f = facts(&[], "mainnet", None, None);
        f.basis = NavBasis::Unconfirmed {
            stale: vec![StaleSafe {
                safe: "base-safe".into(),
                chain: "base".into(),
                saved: "17 Oct 2026, 14:06 UTC".into(),
                why: None,
            }],
        };
        let d = chain_allocation(Some(&overlay), &f).expect("refused while unknown");
        assert_eq!(d.rule, "chains.max_nav_allocation_pct.nav_stale_safe");
        assert!(
            d.explanation.contains("`base-safe` on Base"),
            "{}",
            d.explanation
        );
        assert!(d.remediation.unwrap().contains("fresh: true"));
        // A plain unknown total keeps the existing refusal.
        f.basis = NavBasis::Conservative;
        assert_eq!(
            chain_allocation(Some(&overlay), &f).unwrap().rule,
            "chains.max_nav_allocation_pct.unverifiable"
        );
    }

    /// A known non-positive global NAV denies a protocol-concentration
    /// increase too, consistent with position concentration; exits pass.
    #[test]
    fn a_non_positive_global_nav_denies_protocol_concentration_increases() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aave"), 5.0)], "mainnet", 18);
        let m = mandate("max_protocol_concentration_pct = 30\n");
        for nav in [Signed::ZERO, Signed::debt(U256::from(1u64))] {
            let mut f = facts(&groups, "mainnet", Some("aave"), Some(nav));
            let d = protocol_concentration(&m, None, &f).expect("non-positive NAV denies");
            assert_eq!(
                d.rule,
                "global.caps.protocol_concentration.nav_non_positive"
            );
            assert!(d.explanation.contains("Exits"), "{}", d.explanation);
            f.is_increase = false;
            assert!(
                evaluate_global(&m, &f).0.is_none(),
                "exits are never blocked"
            );
        }
    }

    /// A non-positive global NAV denies increases as a MEASURED fact, and the
    /// message says so — distinct from "we could not read it".
    #[test]
    fn a_non_positive_global_nav_denies_increases_only() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aavev3"), 5.0)], "mainnet", 18);
        let m = mandate("max_position_concentration_pct = 50\n");
        let mut f = facts(
            &groups,
            "mainnet",
            Some("aavev3"),
            Some(Signed::debt(U256::from(1u64))),
        );
        f.position_after = GlobalScaled::from_global_humanized("5.00");
        let d = position_concentration(&m, None, &f).expect("non-positive NAV denies");
        assert_eq!(d.rule, "global.caps.concentration.nav_non_positive");
        assert!(
            d.explanation.contains("Measured, not missing"),
            "{}",
            d.explanation
        );

        f.is_increase = false;
        assert_eq!(evaluate_global(&m, &f).0, None);
    }

    /// A concentration denial says what the NAV omitted: NAV is built from the
    /// balance-scan universe (`rootfile tokens ∪ oracle-feed-registered
    /// tokens`), so a token no instruction touches and no feed route covers is
    /// absent from it. Asserts the disclosure and the remedy, not the exact
    /// prose.
    #[test]
    fn a_concentration_denial_discloses_what_the_nav_left_out() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aavev3"), 5.0)], "mainnet", 18);
        let m = mandate("max_position_concentration_pct = 25\n");
        let mut f = facts(&groups, "mainnet", Some("aavev3"), nav(1.0));
        f.position_after = GlobalScaled::from_global_humanized("5.00");
        let d = position_concentration(&m, None, &f).expect("over the cap, so it denies");
        assert_eq!(d.rule, "global.caps.concentration");

        // 1. The figure is still stated; the disclosure adds to it.
        assert!(
            d.explanation.contains("global NAV"),
            "the NAV must still be named: {}",
            d.explanation
        );
        // 2. What the NAV counts, so a user holding invisible cash can tell
        //    this from a cap that is genuinely too tight.
        assert!(
            d.explanation.contains("feed route") || d.explanation.contains("not scanned"),
            "NAV counts only scanned tokens and the denial must say so; publishing the number without what it omitted is the defect: {}",
            d.explanation
        );
        // 3. The remedy names the thing that actually helps.
        let remedy = d.remediation.clone().unwrap_or_default();
        assert!(
            remedy.contains("feed route"),
            "the remedy must name a feed route; diversifying is impossible on a first deposit: {remedy}"
        );
    }

    /// A tightening overlay actually binds tighter than the global value at
    /// evaluation time.
    #[test]
    fn a_tightening_overlay_binds_at_evaluation() {
        let groups = group_positions(&[pos(AAVE_USDC_POS, Some("aavev3"), 3.0)], "mainnet", 18);
        let m = mandate(
            "max_position_concentration_pct = 50\n\n[chains.mainnet]\nmax_position_concentration_pct = 20\n",
        );
        let mut f = facts(&groups, "mainnet", Some("aavev3"), nav(10.0));
        f.position_after = GlobalScaled::from_global_humanized("3.00");
        // 30% passes the global 50% but breaches the mainnet overlay's 20%.
        let d = position_concentration(&m, m.chains.get("mainnet"), &f)
            .expect("the tighter overlay must bind");
        assert!(d.explanation.contains("20%"), "{}", d.explanation);
    }
}

#[cfg(test)]
#[path = "global_eval_issue158_test.rs"]
mod issue158_tests;
#[cfg(test)]
#[path = "global_eval_per_dex_test.rs"]
mod per_dex_tests;
#[cfg(test)]
#[path = "global_eval_perp_words_test.rs"]
mod perp_words_tests;
#[cfg(test)]
#[path = "global_eval_spot_buy_test.rs"]
mod spot_buy_tests;
#[cfg(test)]
#[path = "global_eval_unread_test.rs"]
mod unread_tests;
