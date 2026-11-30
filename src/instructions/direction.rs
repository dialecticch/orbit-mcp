//! Which way an action moves the portfolio's risk: the single verb table.
//!
//! Shared by the policy engine's classifier and compose's exit-coverage check,
//! which also runs in the read-only build, so it lives here and not in `policy`.

/// Which way an action moves the portfolio's risk, as its own NAME declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Adds exposure: a deposit, a supply, a borrow, entering a loop.
    Increase,
    /// Removes it: a redeem, a withdrawal, a repay, unwinding a loop.
    Decrease,
    /// Moves no position: harvesting, accounting, order bookkeeping.
    Neutral,
}

/// Parse a manifest-declared direction string. The manifest is the authority
/// (see [`resolve_direction`]); an unrecognized string is `None`, never a
/// guessed direction, and the caller warns naming the package.
///
/// Direction is declared rather than inferred from effects, because an
/// evidence gap must not turn an exit into an increase. The verb is
/// trustworthy input: it names an action in the merkle-gated rootfile, and an
/// agent cannot invent one.
pub fn parse_direction(s: &str) -> Option<Direction> {
    match s {
        "increase" => Some(Direction::Increase),
        "decrease" => Some(Direction::Decrease),
        "neutral" => Some(Direction::Neutral),
        _ => None,
    }
}

/// The manifest's own answer for an instruction, with no table fallback (that
/// happens in `classify`, so its deprecation warn can name the governing
/// package). Direction is protocol knowledge, so the manifest is the authority.
pub fn resolve_direction_declared_only(
    manifest_directions: &std::collections::BTreeMap<String, String>,
    qualified_name: &str,
) -> Option<Direction> {
    let verb = qualified_name.split('.').nth(1)?;
    let declared = manifest_directions.get(verb)?;
    match parse_direction(declared) {
        Some(d) => Some(d),
        None => {
            tracing::warn!(
                verb,
                declared,
                "manifest declares an unrecognized direction — ignored (falls through to the built-in table / inference)"
            );
            None
        }
    }
}

/// Where a resolved direction actually came from.
///
/// Recorded because the producers carry different weight: a curator signed the
/// manifest, the table is compiled in, and the name rule only reads a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectionSource {
    /// A governing package's curator-signed manifest declared it.
    Manifest,
    /// The compiled-in transition table below.
    Table,
    /// [`name_rule_direction`] — recognized from the verb's own name.
    NameRule,
}

/// Segments whose presence in a verb name means the action REMOVES exposure.
///
/// A rule over three words, not a per-protocol list.
const EXIT_SEGMENTS: &[&str] = &["withdraw", "redeem", "repay"];

/// The shapes where the name says "exit" and the semantics say otherwise.
///
/// - **`cancel` / `revoke`**: undoing a pending exit is not an exit.
/// - **`request`**: asking to exit is not exiting; async vaults split a
///   withdrawal into a request leg and a claim leg, and only the claim leg
///   moves funds.
///
/// The completing legs (`complete_withdraw`, `withdraw_claim_to_pyusd`) carry
/// no such segment and still resolve `Decrease`.
const NEGATION_SEGMENTS: &[&str] = &["cancel", "revoke", "request"];

/// Recognize an exit from the verb's own name — the last resort before effect
/// inference, and the bridge that lets a protocol be onboarded without either
/// a `.rs` edit or a re-signed manifest.
///
/// It can only answer [`Direction::Decrease`] (its return is `Option<Direction>`
/// built from a `bool`), so it can never authorize an entry; a false negative
/// just falls through to inference. Matching is on `_`-separated segments, not
/// substrings.
pub fn name_rule_direction(qualified_name: &str) -> Option<Direction> {
    // "protocol.verb.TOKEN" — the verb is the middle segment.
    let verb = qualified_name.split('.').nth(1)?;
    let segs: Vec<&str> = verb.split('_').collect();
    let has = |words: &[&str]| {
        segs.iter()
            .any(|s| words.iter().any(|w| s.eq_ignore_ascii_case(w)))
    };
    // Permission unwind: cancel/revoke + approval/allowance/spender is an exit.
    // Runs before generic negation so `cancel_approval` is Decrease while
    // `cancel_withdraw*` stays None.
    if has(&["cancel", "revoke"]) && has(&["approval", "allowance", "spender"]) {
        return Some(Direction::Decrease);
    }
    let mut exit = false;
    for seg in &segs {
        if NEGATION_SEGMENTS
            .iter()
            .any(|n| seg.eq_ignore_ascii_case(n))
        {
            return None;
        }
        if EXIT_SEGMENTS.iter().any(|e| seg.eq_ignore_ascii_case(e)) {
            exit = true;
        }
    }
    exit.then_some(Direction::Decrease)
}

/// Compiled-in verb table, consulted by [`resolve_direction`] only when the
/// governing package (or none) declares nothing. A verb not listed returns
/// `None` and falls back to effect-based inference.
pub fn declared_direction(qualified_name: &str) -> Option<Direction> {
    // "protocol.verb.TOKEN" — the verb is the middle segment.
    let verb = qualified_name.split('.').nth(1)?;
    Some(match verb {
        // ── adds exposure ────────────────────────────────────────────────
        "add_collateral"            // 515
        | "deposit_vault"           // 411
        | "deposit"                 // 271
        | "loop_in"                 // 354
        | "borrow"                  // 181
        | "supply"
        | "mint"
        | "approve_spender" => Direction::Increase,

        // ── removes it ───────────────────────────────────────────────────
        "withdraw_collateral"       // 790
        | "redeem_vault"            // 411  ← the production case
        | "redeem_vault_relative"   // 409
        | "loop_out"                // 255
        | "close_loop"              // 245
        | "repay_asset"             // 234
        | "withdraw_vault"          // 155
        | "emergency_redeem_vault"  // 133
        | "withdraw_balanced_relative" // 113
        | "withdraw_balanced"       // 113
        | "withdraw"                // 82
        | "redeem"
        | "repay"
        | "cancel_approval" => Direction::Decrease,

        // ── moves no position ────────────────────────────────────────────
        "harvest"                   // 1128
        | "account"                 // 397
        | "account_vault"           // 411
        | "account_cl"              // 112
        | "account_in_coin"         // 108
        | "account_equity" => Direction::Neutral,

        // Absent on purpose: `place_limit_order`, `cancel_order_by_oid`,
        // `flashloan_request` depend on the order, not the verb.
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name rule answers `Decrease` or nothing, never `Increase`.
    #[test]
    fn the_name_rule_answers_decrease_or_nothing() {
        // Verbs containing an exit word, plus shapes that must not match.
        const NAMES: &[&str] = &[
            "morpho.withdraw_from_market.USDC",
            "morpho.redeem_from_market_relative.USDC",
            "p.withdraw.T",
            "p.withdraw_collateral.T",
            "p.repay_asset.T",
            "p.emergency_redeem_vault_v2.T",
            "p.unstake_and_withdraw_vault.T",
            "p.claim_redeem.T",
            "p.deposit.T",
            "p.loop_in.T",
            "p.harvest.T",
            "p.evacuate.T",
            "p.cancel_withdraw_request.T",
            "p.revoke_redeem.T",
            "nodots",
            "p.withdrawal_router_address.T",
            "ops.cancel_approval.USDC",
            "ops.approve_spender.USDC",
        ];
        for n in NAMES {
            assert!(
                matches!(name_rule_direction(n), None | Some(Direction::Decrease)),
                "the name rule answered something other than Decrease for `{n}`"
            );
        }
    }

    /// Matching is by segment: `withdrawal_router_address` is a config key
    /// shape, not a withdrawal.
    #[test]
    fn the_name_rule_matches_words_not_substrings() {
        for exit in [
            "morpho.withdraw_from_market.USDC",
            "morpho.redeem_from_market_relative.USDC",
            "p.repay_asset.T",
            "p.withdraw.T",
            "p.emergency_redeem_vault_v2.T",
            "clearstar.unstake_and_redeem_vault_relative.USDC",
        ] {
            assert_eq!(
                name_rule_direction(exit),
                Some(Direction::Decrease),
                "`{exit}` is an exit by name"
            );
        }
        for not_exit in [
            "p.withdrawal_router_address.T",
            "p.redeemer.T",
            "p.deposit_vault.T",
            "p.harvest.T",
            "nodots",
            "p",
        ] {
            assert_eq!(name_rule_direction(not_exit), None, "`{not_exit}`");
        }
    }

    /// Undoing a pending exit is not an exit, wherever the negating word sits.
    #[test]
    fn cancelling_an_exit_is_not_an_exit() {
        for n in [
            "p.cancel_withdraw_request.T",
            "p.withdraw_cancel.T",
            "p.revoke_redeem.T",
            "p.cancel_redeem_relative.T",
        ] {
            assert_eq!(
                name_rule_direction(n),
                None,
                "`{n}` undoes an exit — it must not read as one"
            );
        }
    }

    #[test]
    fn cancel_approval_is_a_permission_unwind_exit() {
        assert_eq!(
            name_rule_direction("ops.cancel_approval.USDC"),
            Some(Direction::Decrease)
        );
        assert_eq!(
            name_rule_direction("ops.revoke_allowance.USDC"),
            Some(Direction::Decrease)
        );
        assert_eq!(
            name_rule_direction("ops.cancel_spender.USDC"),
            Some(Direction::Decrease)
        );
        assert_eq!(
            declared_direction("ops.cancel_approval.USDC"),
            Some(Direction::Decrease)
        );
        assert_eq!(
            declared_direction("ops.approve_spender.USDC"),
            Some(Direction::Increase)
        );
    }

    /// Requesting an exit is not exiting, but completing one is: the request
    /// legs of async vaults must not resolve, the completing legs must.
    #[test]
    fn requesting_an_exit_is_not_exiting_but_completing_one_is() {
        for req in [
            "p.withdraw_request.T",
            "p.redeem_request.T",
            "p.redeem_request_relative.T",
            "p.request_redeem.T",
            "p.request_redeem_relative.T",
            "p.request_withdraw.T",
            "p.request_withdraw_relative.T",
        ] {
            assert_eq!(
                name_rule_direction(req),
                None,
                "`{req}` only ASKS to exit — the funds move at the claim leg"
            );
            assert_eq!(
                declared_direction(req),
                None,
                "and the compiled table never named it either, which is why a \
                 position carrying only `{req}` refuses today — the guard keeps \
                 that true"
            );
        }
        for claim in [
            "p.complete_withdraw.T",
            "p.withdraw_claim_to_pyusd.T",
            "p.withdraw_claim_to_usdai.T",
            "p.claim_redeem.T",
            "p.claim_instant_redeem.T",
            "p.instant_withdraw.T",
        ] {
            assert_eq!(
                name_rule_direction(claim),
                Some(Direction::Decrease),
                "`{claim}` completes an exit and must still resolve — a guard that \
                 swallowed the claim legs would refuse every async vault"
            );
        }
    }

    /// Two known edges of the `request` guard.
    #[test]
    fn the_request_guard_has_two_known_edges() {
        // A genuine exit carrying `request` in its name falls through to
        // inference (safe direction to fail in).
        assert_eq!(
            name_rule_direction("morpho.withdraw_collateral_and_request_maple_redeem.USDC"),
            None,
            "a real exit whose name mentions a request loses the shortcut — accepted cost"
        );
        // A request leg spelled `start_*` is not caught; a curator declaration covers it.
        assert_eq!(
            name_rule_direction("p.start_redeem_relative.T"),
            Some(Direction::Decrease),
            "known uncovered shape — if this ever matters, DECLARE the verb"
        );
    }

    /// The table outranks the rule where both answer, and they never disagree.
    #[test]
    fn the_table_and_the_rule_agree_wherever_both_answer() {
        for verb in [
            "withdraw_collateral",
            "redeem_vault",
            "redeem_vault_relative",
            "repay_asset",
            "withdraw_vault",
            "emergency_redeem_vault",
            "withdraw_balanced",
            "withdraw",
            "redeem",
            "repay",
        ] {
            let qn = format!("p.{verb}.T");
            assert_eq!(declared_direction(&qn), Some(Direction::Decrease));
            assert_eq!(
                name_rule_direction(&qn),
                Some(Direction::Decrease),
                "`{verb}`: the table says exit and the rule must not contradict it"
            );
        }
        // The rule stays silent on every entry the table calls an entry.
        for verb in [
            "add_collateral",
            "deposit_vault",
            "deposit",
            "loop_in",
            "borrow",
            "supply",
            "mint",
        ] {
            assert_eq!(
                name_rule_direction(&format!("p.{verb}.T")),
                None,
                "`{verb}`"
            );
        }
    }

    /// `declared_direction` and `resolve_direction` (empty governors) are one
    /// table. `classify` maps that table onto the engine's three labels.
    #[test]
    fn the_compiled_table_is_one_verb_table() {
        const ROWS: &[(&str, Direction, &str)] = &[
            ("add_collateral", Direction::Increase, "increase"),
            ("deposit_vault", Direction::Increase, "increase"),
            ("deposit", Direction::Increase, "increase"),
            ("loop_in", Direction::Increase, "increase"),
            ("borrow", Direction::Increase, "increase"),
            ("supply", Direction::Increase, "increase"),
            ("mint", Direction::Increase, "increase"),
            ("withdraw_collateral", Direction::Decrease, "exit"),
            ("redeem_vault", Direction::Decrease, "exit"),
            ("redeem_vault_relative", Direction::Decrease, "exit"),
            ("loop_out", Direction::Decrease, "exit"),
            ("close_loop", Direction::Decrease, "exit"),
            ("repay_asset", Direction::Decrease, "exit"),
            ("withdraw_vault", Direction::Decrease, "exit"),
            ("emergency_redeem_vault", Direction::Decrease, "exit"),
            ("withdraw_balanced_relative", Direction::Decrease, "exit"),
            ("withdraw_balanced", Direction::Decrease, "exit"),
            ("withdraw", Direction::Decrease, "exit"),
            ("redeem", Direction::Decrease, "exit"),
            ("repay", Direction::Decrease, "exit"),
            ("harvest", Direction::Neutral, "neutral"),
            ("account", Direction::Neutral, "neutral"),
            ("account_vault", Direction::Neutral, "neutral"),
            ("account_cl", Direction::Neutral, "neutral"),
            ("account_in_coin", Direction::Neutral, "neutral"),
            ("account_equity", Direction::Neutral, "neutral"),
        ];
        for (verb, dir, label) in ROWS {
            let qn = format!("p.{verb}.T");
            assert_eq!(declared_direction(&qn), Some(*dir), "{verb}");
            let (got, src) = crate::packages::provenance::resolve_direction(&[], &qn)
                .unwrap_or_else(|| panic!("{verb} must resolve from the table"));
            assert_eq!(got, *dir, "{verb}");
            assert_eq!(src, DirectionSource::Table, "{verb}");
            let classified = match dir {
                Direction::Increase => "increase",
                Direction::Decrease => "exit",
                Direction::Neutral => "neutral",
            };
            assert_eq!(classified, *label, "{verb}");
        }
    }
}
