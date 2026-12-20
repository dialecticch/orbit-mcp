//! Plain-language rows of a proposed mandate. One renderer on the server, from the
//! engine's own types, shared by both signing pages and by the text an owner signs to
//! activate global limits ([`signed_limit_lines`]): the signed text carries these rows,
//! one per line, ahead of `keccak256(mandate_toml)`.

use serde::Serialize;

/// One plain-language line: what it is, and what it is set to.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub label: String,
    pub value: String,
}

/// How the `Chain scope` row of a Safe the limits name before it exists ends.
const NOT_CREATED_YET: &str = " · not created yet";

/// The limits document marks a Safe it was drafted for before the Safe existed. Once the Safes
/// `created` exist, their "Wallet on <network>" rows no longer say "not created yet": the rows
/// say it only while it is true. Nothing else in the rows changes. A per-wallet (G0) document
/// has no such rows.
pub fn chain_scope_rows_of_created(rows: &mut [Row], mandate_toml: &str, created: &[String]) {
    if !crate::policy::global::is_global_document(mandate_toml) {
        return;
    }
    if let Ok(m) = crate::policy::global::parse_global(mandate_toml) {
        drop_not_created(rows, &m, created);
    }
}

fn drop_not_created(
    rows: &mut [Row],
    m: &crate::policy::global::GlobalMandate,
    created: &[String],
) {
    let Some(scope) = &m.overlay_scope else {
        return;
    };
    for name in created {
        let Some(label) = wallet_label(scope, name) else {
            continue;
        };
        for row in rows.iter_mut().filter(|r| r.label == label) {
            if let Some(v) = row.value.strip_suffix(NOT_CREATED_YET) {
                row.value = v.to_string();
            }
        }
    }
}

/// "Wallet on <network>" for a Safe the limits cover, by its network's display name. When two
/// Safes share a network, each label carries its short address ("Wallet on Base (wallet
/// 0x1234…abcd)"), so no two labels are the same. Never the Safe's internal name.
fn wallet_label(scope: &crate::policy::overlay_scope::OverlayScope, name: &str) -> Option<String> {
    let binding = scope.safes.get(name)?;
    let network = crate::kit_chain::display_name(&binding.chain);
    let shared = scope
        .all_bindings()
        .filter(|(_, b)| b.chain == binding.chain)
        .count()
        > 1;
    if !shared {
        return Some(format!("Wallet on {network}"));
    }
    let full = binding.safe.to_string();
    Some(format!(
        "Wallet on {network} (wallet {}…{})",
        &full[..6],
        &full[full.len() - 4..]
    ))
}

fn push(rows: &mut Vec<Row>, label: &str, value: Option<String>) {
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        rows.push(Row {
            label: label.to_string(),
            value: v,
        });
    }
}

/// The currency a mandate's amounts are shown in at signing time.
///
/// It comes ONLY from the source the policy enforces the caps in: each
/// governed Safe's module accounting currency, read live. Never a snapshot,
/// never a guess: a Safe that cannot be read, or two that disagree, show
/// the amounts in a neutral unit with a note saying why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigningCurrency {
    /// US dollars: the oracle's US-dollar reference (accounting currency
    /// `address(0)`) or this chain's USDC as Orbit's own chain table names it
    /// (never package metadata). Shown as `$125.00`.
    ///
    /// The oracle reference and USDC count as one currency here: a fleet
    /// mixing them reads "$" while USDC holds its peg, though each Safe
    /// enforces in its own unit.
    Dollars,
    /// Another ERC-20 accounting currency, by its own plain ticker.
    Ticker(String),
    /// At least one governed Safe's accounting currency could not be read
    /// just now.
    Unread,
    /// The governed Safes count value in different currencies.
    Mixed,
    /// The amount exactly as the limits document records it, with no unit. Only for the text
    /// the owner signs ([`signed_limit_lines`]): that text is rebuilt from the stored document
    /// alone every time it is verified, so it can't depend on a live read of a Safe's currency.
    AsRecorded,
}

impl SigningCurrency {
    /// One governed Safe's accounting currency as read live from its module:
    /// `address(0)` is the oracle's US-dollar reference; the chain's
    /// canonical USDC is dollars; any other token is its own plain ticker
    /// (letters and digits, at most 11), and an unreadable or odd symbol is
    /// not a name at all.
    pub fn from_module(
        currency: alloy::primitives::Address,
        canonical_usdc: &[alloy::primitives::Address],
        symbol: Option<&str>,
    ) -> Self {
        if currency.is_zero() || canonical_usdc.contains(&currency) {
            return Self::Dollars;
        }
        match symbol.map(str::trim) {
            Some(t)
                if !t.is_empty()
                    && t.len() <= 11
                    && t.bytes().all(|b| b.is_ascii_alphanumeric()) =>
            {
                Self::Ticker(t.to_string())
            }
            _ => Self::Unread,
        }
    }

    /// The one currency of every governed Safe: any unread Safe (or none
    /// at all) is `Unread`, two different currencies are `Mixed`.
    pub fn common<I: IntoIterator<Item = SigningCurrency>>(per_safe: I) -> Self {
        let mut common: Option<SigningCurrency> = None;
        let mut mixed = false;
        for c in per_safe {
            match c {
                Self::Unread => return Self::Unread,
                Self::Mixed => mixed = true,
                c => match &common {
                    None => common = Some(c),
                    Some(k) if *k != c => mixed = true,
                    Some(_) => {}
                },
            }
        }
        match common {
            None => Self::Unread,
            Some(_) if mixed => Self::Mixed,
            Some(c) => c,
        }
    }
}

/// The decoded term for a mandate with no review. It states plainly
/// that no person checks anything before the agent acts.
pub const NO_REVIEW_TERMS: &str = "No review. There is no human checkpoint: your agent acts on \
     its own, without waiting for you, within the limits on this page. The limits, the loss \
     brake and the data-age rules still apply.";

/// An amount of the mandate in [`SigningCurrency`]. The mandate stores bare
/// decimal strings; an unlabelled "500" beside "Most per action" is
/// exactly the kind of number a reader supplies their own units for. The
/// stored digits are shown as they are, because they are what is signed.
pub fn money(value: &str, currency: &SigningCurrency) -> String {
    match currency {
        SigningCurrency::Dollars => format!("${value}"),
        SigningCurrency::Ticker(t) => format!("{value} {t}"),
        // Not an error, a unit still to come.
        SigningCurrency::Unread => {
            format!("{value} (amount shown when Orbit can read your wallet's currency)")
        }
        SigningCurrency::Mixed => {
            format!(
                "{value} in each wallet's accounting currency (your wallets use different ones)"
            )
        }
        SigningCurrency::AsRecorded => value.to_string(),
    }
}

/// The first of the limits lines in the signed text: amounts there carry no unit (see
/// [`SigningCurrency::AsRecorded`]), and this says what they are counted in.
pub const SIGNED_AMOUNTS_LINE: &str = "Amounts: in your wallet's currency";

/// The limits of a global document as the lines of the text its owner signs: [`SIGNED_AMOUNTS_LINE`],
/// then every row the owner page and the present tool show, in the same order and words, as
/// `label: value`. Amounts are the document's own digits ([`SigningCurrency::AsRecorded`]); the
/// perpetuals rows are always included when the document sets them.
///
/// Built from the document alone, so every verifier rebuilds the same lines. Refused (never
/// trimmed or partly shown) when there are no rows, or when a row holds a line break, a tab or a
/// character the signing page doesn't sign: a value the agent wrote must not be able to add or
/// hide a line of what the owner signs.
pub fn signed_limit_lines(m: &crate::policy::global::GlobalMandate) -> Result<Vec<String>, String> {
    let rows = global_rows_with(m, &SigningCurrency::AsRecorded, true);
    if rows.is_empty() {
        return Err(UNSIGNABLE_LIMITS.into());
    }
    let mut lines = vec![SIGNED_AMOUNTS_LINE.to_string()];
    for row in rows {
        let line = format!("{}: {}", row.label, row.value);
        if line.contains(['\n', '\t']) || !crate::signing_page::is_printable(&line) {
            return Err(UNSIGNABLE_LIMITS.into());
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Why limits can't be put into a text to sign.
pub const UNSIGNABLE_LIMITS: &str = "These limits hold text that can't be shown in a message to sign, so there is nothing to sign. Nothing was changed. Ask your agent to propose the limits again.";
/// The limits' text would pass the signing page's size.
pub const LIMITS_TOO_LONG: &str = "These limits are too long to show in full in one message to sign, so there is nothing to sign. Nothing was changed. Ask your agent to propose limits with fewer entries.";

/// Flatten a proposed mandate into the rows an owner reads before signing.
///
/// `Err` carries a reason for the page to show. It never returns partial rows
/// beside an error: a page that cannot fully explain what is being signed must
/// say so rather than show a confident-looking subset — the same discipline as
/// `message_for_proposal`'s omit-rather-than-fabricate path.
///
/// `currency` is what the governed Safes count value in (see [`money`]).
pub fn mandate_rows(mandate_toml: &str, currency: &SigningCurrency) -> Result<Vec<Row>, String> {
    mandate_rows_for(mandate_toml, currency, true)
}

/// [`mandate_rows`] for the owner page: the perpetuals rows only
/// when `perps` (a perps package is selected or installed). The signed
/// document and its message are unchanged; the rows are what the owner
/// reads, and a perps limit on a setup with no perps is noise.
pub fn mandate_rows_for(
    mandate_toml: &str,
    currency: &SigningCurrency,
    perps: bool,
) -> Result<Vec<Row>, String> {
    mandate_rows_inner(mandate_toml, currency, perps)
}

/// The label prefix every perpetuals row carries (tests only).
#[cfg(test)]
const PERPS_PREFIX: &str = "Perpetuals (HyperCore)";

fn mandate_rows_inner(
    mandate_toml: &str,
    currency: &SigningCurrency,
    perps: bool,
) -> Result<Vec<Row>, String> {
    // The LOADER's classifier, not a second opinion about what G1 looks like.
    if crate::policy::global::is_global_document(mandate_toml) {
        let m = crate::policy::global::parse_global(mandate_toml)
            .map_err(|e| format!("could not read this G1 mandate: {e}"))?;
        return Ok(global_rows_with(&m, currency, perps));
    }
    let m = crate::policy::mandate::parse_mandate(mandate_toml)
        .map_err(|e| format!("could not read this mandate: {e}"))?;
    Ok(per_chain_rows(&m, currency))
}

fn per_chain_rows(m: &crate::policy::mandate::Mandate, currency: &SigningCurrency) -> Vec<Row> {
    let mut rows = Vec::new();
    push(
        &mut rows,
        "Mandate version",
        Some(m.mandate.version.to_string()),
    );
    push(&mut rows, "Safe", Some(m.mandate.machine.clone()));

    let c = &m.caps;
    push(
        &mut rows,
        "Most per action",
        Some(money(&c.per_tx, currency)),
    );
    push(
        &mut rows,
        "Most per day",
        Some(money(&c.daily_deployment, currency)),
    );
    push(
        &mut rows,
        "Most in one holding",
        c.max_position_concentration_pct
            .map(|p| format!("{p}% of this wallet's value")),
    );
    push(
        &mut rows,
        "Exit-capacity limit",
        Some(format!(
            "{}% of the curator's 24h exit estimate",
            c.exit_capacity_pct
        )),
    );
    if !c.per_token.is_empty() {
        push(
            &mut rows,
            "Per-token caps",
            Some(
                c.per_token
                    .iter()
                    .map(|(t, a)| format!("{t}={}", money(a, currency)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        );
    }
    // Owner-added transfer targets: the recipient address IN FULL — this is
    // money leaving the Safe, and a truncated address is a signature on
    // something the owner cannot check.
    if !c.per_target.is_empty() {
        push(
            &mut rows,
            "Per-target caps (money leaving the Safe, per transfer)",
            Some(
                c.per_target
                    .iter()
                    .map(|(t, a)| format!("{t}={}", money(a, currency)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        );
    }
    if !c.per_target_daily.is_empty() {
        push(
            &mut rows,
            "Per-target caps (money leaving the Safe, per 24h)",
            Some(
                c.per_target_daily
                    .iter()
                    .map(|(t, a)| format!("{t}={}", money(a, currency)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        );
    }

    // `effective_review` rather than reading `[review]` directly.
    match m.effective_review() {
        // The owner chose no review: say so plainly, and show no
        // review numbers that would read as if something waited.
        Some(r) if r.mode == crate::policy::mandate::ReviewMode::None => {
            push(&mut rows, "Review mode", Some(NO_REVIEW_TERMS.into()))
        }
        Some(r) => {
            push(&mut rows, "Review mode", Some(r.mode.label().to_string()));
            push(
                &mut rows,
                "Review above (per-tx)",
                Some(money(&r.above_per_tx, currency)),
            );
            push(
                &mut rows,
                "Review above (daily)",
                Some(money(&r.above_daily, currency)),
            );
            push(&mut rows, "Veto window", Some(format!("{}s", r.window_s)));
            push(&mut rows, "Quiet hours", r.quiet_hours.clone());
            push(
                &mut rows,
                "Unanswered items expire after",
                Some(format!("{}× the window", r.expiry_multiplier)),
            );
        }
        // Not an omission — the absence of a human rail is the single most
        // important thing on this page when it happens.
        None => push(
            &mut rows,
            "Review mode",
            Some("NONE — no human review rail is configured".into()),
        ),
    }

    push(
        &mut rows,
        "Max actions / hour",
        Some(m.cadence.max_actions_per_hour.to_string()),
    );
    push(
        &mut rows,
        "Max actions / day",
        Some(m.cadence.max_actions_per_day.to_string()),
    );

    if m.circuit_breaker_enabled() {
        breaker_rows(&mut rows, m.circuit_breaker.as_ref());
    } else {
        push(
            &mut rows,
            "Loss circuit breaker",
            Some("Off (agent policy only)".into()),
        );
    }
    staleness_rows(&mut rows, &m.staleness);
    scope_rows(&mut rows, &m.scope, "");
    rows
}

/// The derivative limit is its own section, present only when the
/// document sets it; a document without it renders no perp rows at all.
fn perp_rows(rows: &mut Vec<Row>, c: &crate::policy::global::GlobalCaps) {
    let Some(raw) = &c.max_perp_leverage else {
        return;
    };
    let value = match crate::policy::global::perp_leverage_cap(raw) {
        Ok(Some(_)) => format!("{raw}×"),
        Ok(None) => "No perps".into(),
        Err(_) => format!("{raw} (unreadable)"),
    };
    push(
        rows,
        "Perpetuals (HyperCore) · Max perp leverage",
        Some(value),
    );
    push(
        rows,
        "Perpetuals (HyperCore) · How it is measured",
        Some("Gross open notional plus resting orders, divided by the verified equity of the same margin account. Measured after the order the agent proposes, at the moment it proposes it.".into()),
    );
    push(
        rows,
        "Perpetuals (HyperCore) · Counts",
        Some("Open positions and resting orders (reduce-only orders excluded)".into()),
    );
    push(
        rows,
        "Perpetuals (HyperCore) · Equity source",
        Some("Verified Core margin account at the order's block. Orbit refuses orders when Core equity is stale, missing, negative or in an unsupported account mode.".into()),
    );
    push(
        rows,
        "Perpetuals (HyperCore) · Scope",
        Some("HyperEVM · Hyperliquid native DEX · Safe's Core account".into()),
    );
    push(
        rows,
        "Perpetuals (HyperCore) · Modes allowed",
        Some("Cross only. Isolated and other modes are refused.".into()),
    );
    push(
        rows,
        "Perpetuals (HyperCore) · Interaction with concentration caps",
        Some(
            if c.max_position_concentration_pct.is_none()
                && c.max_protocol_concentration_pct.is_none()
            {
                "No concentration caps are set; the perp limit is the only bound on HyperCore exposure.".into()
            } else {
                format!(
                    "Position {} · Protocol {} still apply, on combined Core + EVM value",
                    pct_or_no_limit(c.max_position_concentration_pct),
                    pct_or_no_limit(c.max_protocol_concentration_pct)
                )
            },
        ),
    );
}

/// Label for the networks a G1 document governs.
pub const COVERS_LABEL: &str = "Covers your wallets on";

/// The networks the governed Safes are on, from the document's own signed
/// Safe bindings (`overlay_scope`), as display names ("Base, Ethereum"),
/// deduplicated, in the order the document lists its Safes. A Safe whose
/// network the document does not record is counted, never dropped and never
/// shown by its internal name.
fn covered_networks(m: &crate::policy::global::GlobalMandate) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut unrecorded = 0usize;
    for safe in &m.mandate.safes {
        match m
            .overlay_scope
            .as_ref()
            .and_then(|scope| scope.safes.get(safe))
        {
            Some(binding) => {
                let name = crate::kit_chain::display_name(&binding.chain);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            None => unrecorded += 1,
        }
    }
    if unrecorded > 0 {
        // The fallback for a document that records no network for a Safe
        // (documents signed before the chain scope). "plus" only after
        // network names.
        let wallets = if unrecorded == 1 {
            "1 wallet".to_string()
        } else {
            format!("{unrecorded} wallets")
        };
        let plus = if names.is_empty() { "" } else { "plus " };
        names.push(format!(
            "{plus}{wallets} from older limits that don't say which network"
        ));
    }
    names.join(", ")
}

#[cfg(test)]
fn global_rows(m: &crate::policy::global::GlobalMandate, currency: &SigningCurrency) -> Vec<Row> {
    global_rows_with(m, currency, true)
}

/// [`global_rows`], with the perpetuals rows only when `perps` (decided
/// where the rows are built, not by matching labels).
fn global_rows_with(
    m: &crate::policy::global::GlobalMandate,
    currency: &SigningCurrency,
    perps: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    push(
        &mut rows,
        "How limits count",
        Some("Limits count everything in your Orbit wallets together, not one wallet alone".into()),
    );
    push(
        &mut rows,
        "Limits version",
        Some(m.mandate.version.to_string()),
    );
    // "Covers your wallets on" with the
    // networks' display names, never the internal Safe names. Present
    // whenever the list isn't empty.
    push(
        &mut rows,
        COVERS_LABEL,
        (!m.mandate.safes.is_empty()).then(|| covered_networks(m)),
    );

    let c = &m.global.caps;
    push(
        &mut rows,
        "Most per action",
        Some(money(&c.per_tx, currency)),
    );
    push(
        &mut rows,
        "Most per day",
        Some(money(&c.daily_deployment, currency)),
    );
    // The fleet-wide action limits, beside the amount caps: how much, then how often.
    let cadence = &m.global.cadence;
    push(
        &mut rows,
        "Most actions per hour",
        Some(cadence.max_actions_per_hour.to_string()),
    );
    push(
        &mut rows,
        "Most actions per day",
        Some(cadence.max_actions_per_day.to_string()),
    );
    push(
        &mut rows,
        "Most in one holding",
        Some(pct_or_no_limit(c.max_position_concentration_pct)),
    );
    push(
        &mut rows,
        "Most with one provider",
        Some(pct_or_no_limit(c.max_protocol_concentration_pct)),
    );
    push(
        &mut rows,
        "Most borrowing across your wallets",
        Some(match &c.max_group_leverage {
            Some(l) => format!("{l}×"),
            None => "no limit".into(),
        }),
    );
    push(
        &mut rows,
        "Most of what can be sold in a day",
        Some(format!("{}% of the estimated amount", c.exit_capacity_pct)),
    );
    if perps {
        perp_rows(&mut rows, c);
    }
    if !c.per_token.is_empty() {
        push(
            &mut rows,
            "Most per coin",
            Some(
                c.per_token
                    .iter()
                    .map(|(t, a)| format!("{t}={}", money(a, currency)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        );
    }
    // Owner-added transfer targets: the recipient address IN FULL — this is
    // money leaving the Safe, and a truncated address is a signature on
    // something the owner cannot check.
    if !c.per_target.is_empty() {
        push(
            &mut rows,
            "Most sent to one address, per transfer",
            Some(
                c.per_target
                    .iter()
                    .map(|(t, a)| format!("{t}={}", money(a, currency)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        );
    }
    if !c.per_target_daily.is_empty() {
        push(
            &mut rows,
            "Most sent to one address, per day",
            Some(
                c.per_target_daily
                    .iter()
                    .map(|(t, a)| format!("{t}={}", money(a, currency)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        );
    }

    match &m.global.review {
        Some(r) if r.mode == crate::policy::mandate::ReviewMode::None => {
            push(&mut rows, BIGGER_MOVES, Some(NO_REVIEW_TERMS.into()))
        }
        Some(r) => {
            push(&mut rows, BIGGER_MOVES, Some(bigger_moves(r.mode).into()));
            push(
                &mut rows,
                "Review above (per action)",
                Some(money(&r.above_per_tx, currency)),
            );
            push(
                &mut rows,
                "Review above (daily)",
                Some(money(&r.above_daily, currency)),
            );
            push(
                &mut rows,
                "Time to object",
                Some(duration_words(r.window_s)),
            );
            push(&mut rows, "Quiet hours", r.quiet_hours.clone());
            push(
                &mut rows,
                "Unanswered moves expire after",
                Some(duration_words(
                    r.window_s.saturating_mul(u64::from(r.expiry_multiplier)),
                )),
            );
        }
        // No review rail at all reads the same as "no review": nothing waits for the owner.
        None => push(&mut rows, BIGGER_MOVES, Some(NO_REVIEW_TERMS.into())),
    }

    if m.global.circuit_breaker_enabled == Some(false) {
        push(&mut rows, "Loss guard", Some("Off".into()));
    } else {
        if m.global.circuit_breaker_enabled == Some(true) {
            push(&mut rows, "Loss guard", Some("On".into()));
        }
        breaker_rows(&mut rows, m.global.circuit_breaker.as_ref());
    }
    staleness_words(&mut rows, &m.global.staleness);
    scope_words(&mut rows, &m.global.scope);
    if let Some(a) = &m.global.auto_renew {
        push(
            &mut rows,
            "Automatic subscription renewal",
            Some(format!(
                "{} plan, up to {} USDC per period, one period at a time, with no new signature",
                a.tier, a.max_price_per_period
            )),
        );
    }

    if let Some(scope) = &m.overlay_scope {
        for (name, binding) in scope.all_bindings() {
            let Some(label) = wallet_label(scope, name) else {
                continue;
            };
            push(
                &mut rows,
                &label,
                Some(format!(
                    "{}{}",
                    binding.safe,
                    if binding.predicted {
                        NOT_CREATED_YET
                    } else {
                        ""
                    }
                )),
            );
        }
    }

    // Overlays TIGHTEN a chain against the same global denominator. Named as
    // tightenings so nobody reads them as a second, per-chain risk statement.
    for (chain_key, o) in &m.chains {
        let mut bits: Vec<String> = Vec::new();
        if let Some(d) = o.allow_debt_positions {
            bits.push(
                if d {
                    "borrowing allowed"
                } else {
                    "borrowing not allowed"
                }
                .into(),
            );
        }
        if let Some(p) = o.max_nav_allocation_pct {
            bits.push(format!(
                "at most {p}% of everything in your Orbit wallets on this network"
            ));
        }
        if let Some(p) = o.max_position_concentration_pct {
            bits.push(format!("one holding up to {p}%"));
        }
        if let Some(p) = o.max_protocol_concentration_pct {
            bits.push(format!("one provider up to {p}%"));
        }
        if let Some(n) = o.max_actions_per_hour {
            bits.push(format!("up to {n} moves an hour"));
        }
        if let Some(n) = o.max_actions_per_day {
            bits.push(format!("up to {n} moves a day"));
        }
        if let Some(ids) = &o.denied_position_ids
            && !ids.is_empty()
        {
            bits.push(format!("not allowed: {}", ids.join(", ")));
        }
        if !bits.is_empty() {
            // Overlays are keyed by the network they tighten (a canonical chain key; the engine
            // resolves them by it), so the row names that network. A key that isn't a known
            // network is shown as written, never replaced by a generic line.
            let network = crate::kit_chain::display_name(chain_key);
            push(
                &mut rows,
                &format!("Extra limits on {network}"),
                Some(bits.join("; ")),
            );
        }
    }
    rows
}

/// The label of the row that says what happens to bigger moves.
const BIGGER_MOVES: &str = "Bigger moves";

/// What happens to a move above the review line, in the owner's words.
fn bigger_moves(mode: crate::policy::mandate::ReviewMode) -> &'static str {
    match mode {
        crate::policy::mandate::ReviewMode::None => NO_REVIEW_TERMS,
        crate::policy::mandate::ReviewMode::VetoWindow => {
            "go ahead after the waiting time unless you object"
        }
        crate::policy::mandate::ReviewMode::ExplicitApproval => "wait for your yes",
    }
}

/// A duration in the owner's units, exactly: whole hours, else whole minutes, else seconds.
/// Never rounded, so the words are the document's own number.
fn duration_words(secs: u64) -> String {
    let (n, unit) = if secs > 0 && secs.is_multiple_of(3_600) {
        (secs / 3_600, "hour")
    } else if secs > 0 && secs.is_multiple_of(60) {
        (secs / 60, "minute")
    } else {
        (secs, "second")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// The data-age rules of a G1 document in the owner's words: how long prices may go without an
/// update before no new buys are made (selling always still works), and how a price that was
/// never read, or a holding with no current price, counts.
fn staleness_words(rows: &mut Vec<Row>, st: &crate::policy::mandate::Staleness) {
    // L1 and L2 have the same effect the owner can see (no increases; exits still run), so
    // each reads as the same consequence after its own time. The L2 policy name adds nothing.
    for after in [st.l1_after_s, st.l2_after_s] {
        push(
            rows,
            &format!("Prices out of date for {}", duration_words(after)),
            Some("no new buys; selling still works".into()),
        );
    }
    push(
        rows,
        "A price never read",
        Some("counts as out of date".into()),
    );
    push(
        rows,
        "A holding without a current price",
        Some(
            if st.require_market_data {
                "Orbit won't trade it"
            } else {
                "not counted by these rules"
            }
            .to_string(),
        ),
    );
}

fn pct_or_no_limit(p: Option<u8>) -> String {
    match p {
        Some(p) => format!("{p}% of everything in your Orbit wallets"),
        None => "no limit".into(),
    }
}

fn staleness_rows(rows: &mut Vec<Row>, st: &crate::policy::mandate::Staleness) {
    push(
        rows,
        "Market-data L1 (no increases) after",
        Some(format!("{}s", st.l1_after_s)),
    );
    push(
        rows,
        "Market-data L2 (defensive) after",
        Some(format!("{}s", st.l2_after_s)),
    );
    push(
        rows,
        "L2 policy",
        Some(format!(
            "{} (same L2 effect: no increases; exits still run)",
            st.l2_policy.as_str()
        )),
    );
    push(
        rows,
        "Governed feed never polled counts as",
        Some("L2 stale — no increases; exits still run (fail-closed, even if require_market_data is no)".into()),
    );
    push(
        rows,
        "Ungoverned position with no feed counts as",
        Some(
            if st.require_market_data {
                "L2 stale (refuses to operate blind)"
            } else {
                "inert (no curator governs this position)"
            }
            .to_string(),
        ),
    );
}

/// Whether the agent may borrow across the wallets, and the positions it may never use, in
/// the owner's words (G1). Per-wallet (G0) rows keep [`scope_rows`].
fn scope_words(rows: &mut Vec<Row>, sc: &crate::policy::mandate::Scope) {
    push(
        rows,
        "Borrowing",
        Some(
            if sc.allow_debt_positions {
                "allowed"
            } else {
                "not allowed"
            }
            .to_string(),
        ),
    );
    if !sc.denied_position_ids.is_empty() {
        push(
            rows,
            "Positions not allowed",
            Some(sc.denied_position_ids.join(", ")),
        );
    }
}

fn scope_rows(rows: &mut Vec<Row>, sc: &crate::policy::mandate::Scope, suffix: &str) {
    // Debt positions are rendered in the POSITIVE sense, matching the field the
    // signed TOML carries (`allow_debt_positions`).
    push(
        rows,
        &format!("Debt positions{suffix}"),
        Some(
            if sc.allow_debt_positions {
                "allowed"
            } else {
                "DENIED"
            }
            .to_string(),
        ),
    );
    if !sc.denied_position_ids.is_empty() {
        push(
            rows,
            "Denied position ids",
            Some(sc.denied_position_ids.join(", ")),
        );
    }
}

fn breaker_rows(rows: &mut Vec<Row>, cb: Option<&crate::policy::bleed::CircuitBreaker>) {
    let Some(cb) = cb else {
        push(rows, "Loss guard", Some("defaults apply".into()));
        return;
    };
    // Each setting once, in plain words with its unit.
    push(
        rows,
        "An action counts as losing when it loses",
        Some(format!(
            "{} or more of the most one action may lose",
            percent_of_one(cb.bleed_threshold)
        )),
    );
    push(
        rows,
        "Pause after this many losing actions",
        Some(format!("{} in one loss window", cb.max_bleeding_actions)),
    );
    push(
        rows,
        "Pause when losses in one window reach",
        Some(format!(
            "{} of everything in your Orbit wallets",
            percent_of_bps(cb.max_window_loss_bps_of_nav)
        )),
    );
    push(
        rows,
        "Loss window",
        Some(format!(
            "{} times the wait between actions",
            cb.window_cooldown_multiple
        )),
    );
}

/// 0.3 → "30%" (a share of one, shown as a percentage, trailing zeros off).
fn percent_of_one(share: f64) -> String {
    let text = format!("{:.4}", share * 100.0);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}%")
}

/// 25 basis points → "0.25%".
fn percent_of_bps(bps: u32) -> String {
    let whole = bps / 100;
    let frac = bps % 100;
    if frac == 0 {
        format!("{whole}%")
    } else {
        format!("{whole}.{}%", format!("{frac:02}").trim_end_matches('0'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plain words for the whole-portfolio caps and the breaker settings with
    /// their units; perpetuals rows only when perps are in use.
    #[test]
    fn the_loss_breaker_reads_plainly() {
        assert_eq!(percent_of_one(0.3), "30%");
        assert_eq!(percent_of_one(0.125), "12.5%");
        assert_eq!(percent_of_bps(25), "0.25%");
        assert_eq!(percent_of_bps(250), "2.5%");
        assert_eq!(percent_of_bps(100), "1%");
        let mut rows = Vec::new();
        breaker_rows(
            &mut rows,
            Some(&serde_json::from_value(serde_json::json!({})).unwrap()),
        );
        let text = serde_json::to_string(&rows).unwrap();
        for jargon in ["bps", "NAV", "bleed", "Breaker:", "cooldown"] {
            assert!(!text.contains(jargon), "{jargon}: {text}");
        }
    }

    #[test]
    fn caps_read_plainly_and_perps_rows_follow_the_packages() {
        let doc = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n[global.caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\nmax_position_concentration_pct = 20\nmax_perp_leverage = \"1.00\"\n[global.cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n";
        let rows = mandate_rows_for(doc, &SigningCurrency::Dollars, false).unwrap();
        let text = serde_json::to_string(&rows).unwrap();
        assert!(!text.contains("NAV"), "{text}");
        assert!(
            text.contains("20% of everything in your Orbit wallets"),
            "{text}"
        );
        assert!(rows.iter().all(|r| !r.label.starts_with(PERPS_PREFIX)));
        let with = mandate_rows_for(doc, &SigningCurrency::Dollars, true).unwrap();
        assert!(with.iter().any(|r| r.label.starts_with(PERPS_PREFIX)));
    }

    #[test]
    fn the_renewal_consent_is_shown_only_when_signed() {
        let base = crate::policy::global::parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 6\nsafes = [\"a\"]\n[global.caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\n[global.cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n",
        )
        .unwrap();
        assert!(
            global_rows(&base, &SigningCurrency::Dollars)
                .iter()
                .all(|r| r.label != "Automatic subscription renewal")
        );
        let mut on = base.clone();
        on.global.auto_renew = Some(crate::policy::global::AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "20.00".into(),
        });
        let row = global_rows(&on, &SigningCurrency::Dollars)
            .into_iter()
            .find(|r| r.label == "Automatic subscription renewal")
            .unwrap();
        assert!(
            row.value.contains("pro") && row.value.contains("20.00 USDC"),
            "{}",
            row.value
        );
    }

    fn value_of(rows: &[Row], label: &str) -> Option<String> {
        rows.iter()
            .find(|r| r.label == label)
            .map(|r| r.value.clone())
    }

    const PER_CHAIN: &str = r#"
[mandate]
version = 3
machine = "base-safe"

[caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 20

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[review]
mode = "veto_window"
above_per_tx = "250"
above_daily = "1000"
window_s = 3600

[scope]
allow_debt_positions = false
"#;

    /// A G1 document keeps its policy under `[global.*]` and renders more
    /// than a single row.
    const G1: &str = r#"
[mandate]
schema = "g1"
version = 4
safes = ["base-safe", "arb-safe"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "750"
daily_deployment = "5000"
max_position_concentration_pct = 15
max_protocol_concentration_pct = 30

[global.review]
mode = "explicit_approval"
above_per_tx = "400"
above_daily = "2500"

[global.scope]
allow_debt_positions = true

[chains.base]
max_nav_allocation_pct = 60
max_actions_per_day = 10
"#;

    /// The networks a G1 document covers, by their
    /// display names, deduplicated, in the document's Safe order, never the
    /// internal Safe names; present whenever the Safe list isn't empty.
    #[test]
    fn the_covers_row_names_networks_not_safe_names() {
        let scoped = G1.replace(
            "safes = [\"base-safe\", \"arb-safe\"]",
            "safes = [\"base-safe\", \"arb-safe\", \"base-two\"]",
        ) + r#"
[overlay_scope]
version = 1

[overlay_scope.safes.base-safe]
chain = "base"
chain_id = 8453
safe = "0x0000000000000000000000000000000000001002"

[overlay_scope.safes.arb-safe]
chain = "mainnet"
chain_id = 1
safe = "0x0000000000000000000000000000000000001003"

[overlay_scope.safes.base-two]
chain = "base"
chain_id = 8453
safe = "0x0000000000000000000000000000000000001004"
"#;
        let rows = mandate_rows(&scoped, &SigningCurrency::Dollars).expect("renders");
        let covers = value_of(&rows, COVERS_LABEL).expect("the row is present");
        assert_eq!(covers, "Base, Ethereum");
        for internal in ["base-safe", "arb-safe", "base-two"] {
            assert!(!covers.contains(internal), "{covers}");
        }
        assert!(value_of(&rows, "Governs").is_none());
    }

    /// Every number an owner is authorising appears, with its units, in the
    /// rows the consent page shows. The derivative section exists only when
    /// the document sets it, reads "No perps" for "none", and never re-labels
    /// the lending row.
    #[test]
    fn perp_rows_appear_only_when_the_cap_is_set_and_read_none_as_no_perps() {
        let base = crate::policy::global::parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 6\nsafes = [\"a\"]\n[global.caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\n[global.cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n",
        )
        .unwrap();
        let rows = global_rows(&base, &SigningCurrency::Dollars);
        assert!(
            rows.iter().all(|r| !r.label.contains("Perpetuals")),
            "v6 renders no perp rows"
        );
        assert!(
            rows.iter()
                .any(|r| r.label == "Most borrowing across your wallets" && r.value == "no limit")
        );
        let mut with = base.clone();
        with.global.caps.max_perp_leverage = Some("3.00".into());
        let rows = global_rows(&with, &SigningCurrency::Dollars);
        let perp = rows
            .iter()
            .find(|r| r.label == "Perpetuals (HyperCore) · Max perp leverage")
            .unwrap();
        assert_eq!(perp.value, "3.00×");
        assert!(
            rows.iter()
                .any(|r| r.label == "Perpetuals (HyperCore) · Modes allowed"
                    && r.value.starts_with("Cross only"))
        );
        assert!(
            rows.iter()
                .any(|r| r.label == "Most borrowing across your wallets" && r.value == "no limit"),
            "lending row untouched"
        );
        with.global.caps.max_perp_leverage = Some("no perps".into());
        assert_eq!(
            global_rows(&with, &SigningCurrency::Dollars)
                .iter()
                .find(|r| r.label == "Perpetuals (HyperCore) · Max perp leverage")
                .unwrap()
                .value,
            "No perps"
        );
        // The consequence line before signing, v6 → v7.
        let mut v7 = base.clone();
        v7.mandate.version = 7;
        v7.global.caps.max_perp_leverage = Some("3.00".into());
        let line = crate::policy::global::perp_consequence_line(Some(&base), &v7).unwrap();
        assert!(
            line.starts_with(
                "Your current mandate (v6) sets no leverage cap and no concentration cap."
            ),
            "{line}"
        );
        assert!(
            line.contains("This proposal (v7) adds a perpetuals leverage limit")
                && line.contains("up to 3.00×")
                && line.ends_with("Nothing else in the mandate changes."),
            "{line}"
        );
        assert!(crate::policy::global::perp_consequence_line(Some(&v7), &v7).is_none());
        let removed = crate::policy::global::perp_consequence_line(Some(&v7), &base).unwrap();
        assert!(
            removed.contains("removes the perpetuals leverage limit"),
            "{removed}"
        );
        assert!(rows.iter().any(|r| r.label.contains("Interaction")
            && r.value.starts_with("No concentration caps are set")));
    }

    #[test]
    fn the_tokenless_page_renders_the_caps_the_owner_is_signing() {
        let rows =
            mandate_rows(PER_CHAIN, &SigningCurrency::Dollars).expect("a valid mandate renders");
        assert_eq!(value_of(&rows, "Most per action").as_deref(), Some("$500"));
        assert_eq!(value_of(&rows, "Most per day").as_deref(), Some("$2000"));
        assert_eq!(
            value_of(&rows, "Most in one holding").as_deref(),
            Some("20% of this wallet's value")
        );
        assert_eq!(
            value_of(&rows, "Review mode").as_deref(),
            Some("veto_window")
        );
        assert_eq!(value_of(&rows, "Veto window").as_deref(), Some("3600s"));
        // The field is shown in the positive sense the document uses.
        assert_eq!(value_of(&rows, "Debt positions").as_deref(), Some("DENIED"));
    }

    /// A G1 proposal renders every cap row, not a single "Mandate version"
    /// row.
    #[test]
    fn a_g1_proposal_renders_its_global_rows_on_the_tokenless_page() {
        let rows = mandate_rows(G1, &SigningCurrency::Dollars).expect("a valid G1 mandate renders");
        assert!(
            rows.len() > 1,
            "a G1 mandate must not render as a bare version line: {rows:?}"
        );
        assert_eq!(value_of(&rows, "Most per action").as_deref(), Some("$750"));
        assert_eq!(value_of(&rows, "Most per day").as_deref(), Some("$5000"));
        assert_eq!(
            value_of(&rows, "Most in one holding").as_deref(),
            Some("15% of everything in your Orbit wallets")
        );
        assert_eq!(
            value_of(&rows, "Most with one provider").as_deref(),
            Some("30% of everything in your Orbit wallets")
        );
        // No signed chain scope in this document: the row stays, counting
        // the Safes, and never shows their internal names.
        assert_eq!(
            value_of(&rows, COVERS_LABEL).as_deref(),
            Some("2 wallets from older limits that don't say which network")
        );
        assert!(value_of(&rows, "Governs").is_none());
        assert_eq!(value_of(&rows, "Borrowing").as_deref(), Some("allowed"));
        // The overlay is shown as a tightening of the same denominator, not as
        // a second risk statement.
        let overlay = value_of(&rows, "Extra limits on Base").expect("overlay row");
        assert!(
            overlay.contains("60% of everything in your Orbit wallets on this network"),
            "{overlay}"
        );
        assert!(overlay.contains("up to 10 moves a day"), "{overlay}");
    }

    /// Two directions must both hold: changing what is DISPLAYED does not
    /// move the signed bytes, and changing the TOML does.
    #[test]
    fn the_rendered_rows_are_not_the_signed_bytes() {
        use alloy::primitives::keccak256;
        // What the signature actually binds: keccak of the mandate TOML. This
        // is the property `message_for_proposal` builds on.
        let bound = |toml: &str| format!("{:?}", keccak256(toml.as_bytes()));

        let rows = mandate_rows(PER_CHAIN, &SigningCurrency::Dollars).unwrap();
        let before = bound(PER_CHAIN);

        // (1) Tamper the DISPLAY. Rows are an owned Vec of strings with no
        // path back into the document; mutating them cannot move the digest.
        let mut tampered = rows.clone();
        tampered[0].value = "999999".into();
        tampered.push(Row {
            label: "Most per action".into(),
            value: "$1000000".into(),
        });
        assert_eq!(
            bound(PER_CHAIN),
            before,
            "editing the rendered rows must not be able to move the signed bytes"
        );
        assert_ne!(tampered, rows, "the tamper must actually have changed them");

        // (2) Tamper the DOCUMENT. The digest moves, so the owner's wallet
        // would be signing different bytes — which is the property that makes
        // reading the rows worth anything.
        let edited = PER_CHAIN.replace("per_tx = \"500\"", "per_tx = \"500000\"");
        assert_ne!(edited, PER_CHAIN);
        assert_ne!(
            bound(&edited),
            before,
            "a changed mandate MUST change the signed bytes"
        );
        // …and the rows follow the document, so the change is visible.
        let edited_rows = mandate_rows(&edited, &SigningCurrency::Dollars).unwrap();
        assert_eq!(
            value_of(&edited_rows, "Most per action").as_deref(),
            Some("$500000")
        );
    }

    /// A mandate this server cannot read gets an error, never a partial list
    /// of rows that reads like the whole story — the same rule as
    /// `message_for_proposal`'s omit-rather-than-fabricate path.
    #[test]
    fn an_unreadable_mandate_shows_an_error_rather_than_a_confident_subset() {
        let err = mandate_rows("[mandate]\nversion = 1\n", &SigningCurrency::Dollars)
            .expect_err("incomplete must not render");
        assert!(
            err.contains("could not read"),
            "the page needs a reason to show: {err}"
        );
    }

    /// A G1 document is classified by the LOADER's classifier, not a
    /// hand-rolled test.
    #[test]
    fn the_g1_branch_is_the_loaders_own_classifier() {
        assert!(crate::policy::global::is_global_document(G1));
        assert!(!crate::policy::global::is_global_document(PER_CHAIN));
        // And the rendering follows it: the G1 doc gets global vocabulary.
        assert!(
            value_of(
                &mandate_rows(G1, &SigningCurrency::Dollars).unwrap(),
                "How limits count"
            )
            .is_some()
        );
        assert!(
            value_of(
                &mandate_rows(PER_CHAIN, &SigningCurrency::Dollars).unwrap(),
                "Schema"
            )
            .is_none()
        );
    }

    /// Absence of a human review rail is the single most important thing on
    /// this page when it happens, so it is a ROW, not a missing row.
    #[test]
    fn a_mandate_with_no_review_rail_says_so_loudly() {
        let no_rail = PER_CHAIN.split("[review]").next().unwrap().to_string()
            + "\n[scope]\nallow_debt_positions = false\n";
        let rows =
            mandate_rows(&no_rail, &SigningCurrency::Dollars).expect("still a valid mandate");
        let mode = value_of(&rows, "Review mode").expect("review mode is never omitted");
        assert!(mode.contains("NONE"), "{mode}");
    }

    /// The engine fail-closes a governed never-polled feed to L2 even when
    /// `require_market_data` is off. Calling that "fine" on the signing page
    /// is the same lie as mapping `staleness_tier(_, None)` to inert.
    #[test]
    fn a_dark_governed_feed_is_not_fine_on_the_signing_page() {
        let toml = format!(
            "{PER_CHAIN}\n[staleness]\nl1_after_s = 3600\nl2_after_s = 21600\nrequire_market_data = false\n"
        );
        let rows = mandate_rows(&toml, &SigningCurrency::Dollars).expect("valid");
        assert!(
            value_of(&rows, "No feed configured counts as").is_none(),
            "retired label must not return: {rows:?}"
        );
        let governed = value_of(&rows, "Governed feed never polled counts as")
            .expect("the fail-closed row must be present");
        assert!(governed.contains("L2"), "{governed}");
        assert!(governed.contains("fail-closed"), "{governed}");
        let ungoverned = value_of(&rows, "Ungoverned position with no feed counts as")
            .expect("require_market_data still describes ungoverned positions");
        assert!(
            ungoverned.contains("inert"),
            "require_market_data=no is inert only for ungoverned: {ungoverned}"
        );
        let l2 = value_of(&rows, "L2 policy").expect("l2 policy row");
        assert!(
            l2.contains("same L2 effect"),
            "Hold vs ExitOnly must not look like different L2 outcomes: {l2}"
        );
    }

    /// Amounts name their currency, never "accounting ccy", and
    /// "$" only when the live module reads are dollars and agree.
    #[test]
    fn amounts_say_the_currency() {
        use SigningCurrency::*;
        use alloy::primitives::Address;
        let usdc = Address::repeat_byte(0xc);
        let other = Address::repeat_byte(0xe);
        // Live agreement in the chain's canonical USDC: dollars.
        let both = SigningCurrency::common([
            SigningCurrency::from_module(usdc, &[usdc], Some("USDC")),
            SigningCurrency::from_module(Address::ZERO, &[], None),
        ]);
        assert_eq!(both, Dollars);
        assert_eq!(money("125.00", &both), "$125.00");
        // A token that merely CALLS itself USD or USDC is its ticker, not "$".
        assert_eq!(
            money(
                "125.00",
                &SigningCurrency::from_module(other, &[usdc], Some("USDC"))
            ),
            "125.00 USDC"
        );
        assert_eq!(
            money(
                "125.00",
                &SigningCurrency::from_module(other, &[], Some("USD"))
            ),
            "125.00 USD"
        );
        assert_eq!(
            SigningCurrency::from_module(other, &[], Some("0xabc not a ticker")),
            Unread
        );
        // Disagreement: neutral, no "$".
        let mixed = SigningCurrency::common([Dollars, Ticker("EURC".into())]);
        assert_eq!(mixed, Mixed);
        // One Safe unread (a stale snapshot is never consulted): neutral.
        let unread = SigningCurrency::common([Dollars, Unread]);
        assert_eq!(unread, Unread);
        assert_eq!(SigningCurrency::common(Vec::new()), Unread);
        for c in [&mixed, &unread] {
            let shown = money("125.00", c);
            assert!(!shown.contains('$'), "{shown}");
            assert!(shown.starts_with("125.00 "), "{shown}");
        }
        assert_eq!(
            money("125.00", &mixed),
            "125.00 in each wallet's accounting currency (your wallets use different ones)"
        );
        assert_eq!(
            money("125.00", &unread),
            "125.00 (amount shown when Orbit can read your wallet's currency)"
        );
        for currency in [Dollars, Ticker("EURC".into()), Unread, Mixed] {
            for doc in [PER_CHAIN, G1] {
                let rows = mandate_rows(doc, &currency).unwrap();
                assert!(rows.iter().all(|r| !r.value.contains("ccy")), "{rows:?}");
            }
        }
    }

    /// "$" comes only from Orbit's own chain table. HyperEVM USDC (named only
    /// by package CCTP metadata) reads by its ticker; Base's table USDC reads
    /// "$".
    #[test]
    fn only_the_chain_table_makes_usdc_dollars() {
        use alloy::primitives::Address;
        let table = |chain_id: u64| -> Vec<Address> {
            crate::chain::assets::usdc_for(chain_id)
                .into_iter()
                .collect()
        };
        let hyper_usdc: Address = "0xb88339CB7199b77E23DB6E890353E22632Ba630f"
            .parse()
            .unwrap();
        let shown = money(
            "125.00",
            &SigningCurrency::from_module(hyper_usdc, &table(999), Some("USDC")),
        );
        assert_eq!(shown, "125.00 USDC");
        let base_usdc = crate::chain::assets::usdc_for(8453).unwrap();
        assert_eq!(
            money(
                "125.00",
                &SigningCurrency::from_module(base_usdc, &table(8453), Some("USDC"))
            ),
            "$125.00"
        );
        // The Base address on another chain is not that chain's USDC.
        assert_eq!(
            SigningCurrency::from_module(base_usdc, &table(999), Some("USDC")),
            SigningCurrency::Ticker("USDC".into())
        );
    }

    /// A document with every kind of row: perpetuals, per-token and per-target caps, review with
    /// quiet hours, the loss brake, renewal, three wallets with their chain scope, and overlays.
    fn rich() -> crate::policy::global::GlobalMandate {
        let mut m = crate::policy::global::parse_global(G1).unwrap();
        m.mandate.safes = vec![
            "base-safe".into(),
            "hyperevm-safe".into(),
            "eth-safe".into(),
        ];
        let c = &mut m.global.caps;
        c.max_group_leverage = Some("2.00".into());
        c.max_perp_leverage = Some("3.00".into());
        for (t, a) in [
            ("USDC", "5000"),
            ("WETH", "2500"),
            ("cbBTC", "2500"),
            ("USDT0", "1000"),
        ] {
            c.per_token.insert(t.into(), a.into());
        }
        for i in 1u8..=3 {
            let to = alloy::primitives::Address::repeat_byte(i).to_checksum(None);
            c.per_target.insert(to.clone(), "250".into());
            c.per_target_daily.insert(to, "1000".into());
        }
        if let Some(r) = m.global.review.as_mut() {
            r.quiet_hours = Some("22:00-06:00".into());
        }
        m.global.circuit_breaker_enabled = Some(true);
        m.global.circuit_breaker = Some(Default::default());
        m.global.auto_renew = Some(crate::policy::global::AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "49".into(),
        });
        let binding = |chain: &str, chain_id: u64, n: u8, predicted: bool| {
            crate::policy::overlay_scope::SafeBinding {
                chain: chain.into(),
                chain_id,
                safe: alloy::primitives::Address::repeat_byte(n),
                predicted,
            }
        };
        let mut scope: crate::policy::overlay_scope::OverlayScope = toml::from_str(
            "version = 2\n[safes.base-safe]\nchain = \"base\"\nchain_id = 8453\nsafe = \"0x0000000000000000000000000000000000001002\"\n",
        )
        .unwrap();
        scope
            .safes
            .insert("hyperevm-safe".into(), binding("hyperevm", 999, 0xa1, true));
        scope
            .safes
            .insert("eth-safe".into(), binding("mainnet", 1, 0xa2, false));
        m.overlay_scope = Some(scope);
        // Overlays are keyed by the network (canonical chain key), as a valid document has them.
        let overlay = m.chains.get("base").cloned().unwrap();
        m.chains.insert("hyperevm".into(), overlay.clone());
        m.chains.insert("mainnet".into(), overlay);
        m
    }

    /// Durations read in the owner's units, exactly: whole hours, else whole minutes, else seconds.
    /// Never rounded.
    #[test]
    fn durations_read_in_minutes_and_hours_never_rounded() {
        for (secs, words) in [
            (1_800, "30 minutes"),
            (3_600, "1 hour"),
            (7_200, "2 hours"),
            (5_400, "90 minutes"),
            (60, "1 minute"),
            (90, "90 seconds"),
            (1, "1 second"),
            (86_400, "24 hours"),
        ] {
            assert_eq!(duration_words(secs), words, "{secs}");
        }
    }

    /// What the owner signs reads in plain words (DIA-4910): no config names, no seconds, no
    /// internal Safe names in the rows this change covers, and no curator named. The facts are
    /// the document's own.
    #[test]
    fn the_signed_limits_read_in_plain_words() {
        let m = rich();
        let lines = signed_limit_lines(&m).unwrap();
        let text = lines.join("\n");
        for raw in [
            "Schema",
            "Mandate version",
            "Review mode",
            "explicit_approval",
            "veto_window",
            "Objection window",
            "Unanswered items",
            "Market-data",
            "L1",
            "L2",
            "inert",
            "Governed feed",
            "Ungoverned",
            "Overlay",
            "DENIED",
            "gross ÷ net",
            "Exit-capacity",
            "curator",
            "Dialectic",
            "Per-token caps",
            "Per-target caps",
            "Loss circuit breaker",
            "3600s",
            "14400s",
            "21600s",
        ] {
            assert!(
                !text.contains(raw),
                "{raw} still in the signed text:\n{text}"
            );
        }
        for line in [
            "How limits count: Limits count everything in your Orbit wallets together, not one wallet alone",
            "Limits version: 4",
            "Bigger moves: wait for your yes",
            "Time to object: 4 hours",
            "Unanswered moves expire after: 24 hours",
            "Prices out of date for 1 hour: no new buys; selling still works",
            "Prices out of date for 6 hours: no new buys; selling still works",
            "A price never read: counts as out of date",
            "A holding without a current price: not counted by these rules",
            "Most borrowing across your wallets: 2.00×",
            "Loss guard: On",
        ] {
            assert!(lines.iter().any(|l| l == line), "missing {line:?}:\n{text}");
        }
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Most of what can be sold in a day: ")
                    && l.ends_with("% of the estimated amount")),
            "{text}"
        );
        assert!(
            lines.iter().any(|l| l.starts_with("Most per coin: ")),
            "{text}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Most sent to one address, per transfer: ")),
            "{text}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Most sent to one address, per day: ")),
            "{text}"
        );
        // Extra limits name the network, never the Safe.
        for network in ["Base", "HyperEVM", "Ethereum"] {
            let label = format!("Extra limits on {network}: ");
            let line = lines
                .iter()
                .find(|l| l.starts_with(&label))
                .unwrap_or_else(|| panic!("{label}\n{text}"));
            assert!(line.contains("up to 10 moves a day"), "{line}");
        }
    }

    /// Limits with the loss guard on but no settings of their own say so in the same words.
    #[test]
    fn a_loss_guard_on_defaults_says_loss_guard() {
        let mut m = rich();
        m.global.circuit_breaker = None;
        let lines = signed_limit_lines(&m).unwrap();
        assert!(
            lines.iter().any(|l| l == "Loss guard: defaults apply"),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("Loss circuit breaker")),
            "{lines:?}"
        );
    }

    /// Overlays are keyed by the network they tighten, and their row names that network, from
    /// the key itself: a valid document (checked here) shows "Extra limits on Ethereum" for
    /// `[chains.mainnet]`, never a generic line that hides which network it covers.
    #[test]
    fn extra_limits_name_the_network_of_their_key() {
        let m = rich();
        crate::policy::overlay_scope::validate_document(&m)
            .expect("the fixture is a valid document");
        let rows = global_rows(&m, &SigningCurrency::Dollars);
        let labels: Vec<&str> = rows
            .iter()
            .filter(|r| r.label.starts_with("Extra limits on "))
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(
            labels,
            [
                "Extra limits on Base",
                "Extra limits on HyperEVM",
                "Extra limits on Ethereum"
            ],
            "{rows:?}"
        );
    }

    /// One overlay per network: the document keys overlays by canonical network, so two can't
    /// share one and every label is distinct, whatever networks are covered. A key that is not
    /// a canonical network never reaches the signing text (the document is refused).
    #[test]
    fn extra_limits_labels_are_one_per_network() {
        let mut m = rich();
        let overlay = m.chains.get("base").cloned().unwrap();
        for network in crate::kit_chain::SUPPORTED.iter() {
            m.chains.insert(network.key.into(), overlay.clone());
        }
        let rows = global_rows(&m, &SigningCurrency::Dollars);
        let labels: Vec<&str> = rows
            .iter()
            .filter(|r| r.label.starts_with("Extra limits on "))
            .map(|r| r.label.as_str())
            .collect();
        let distinct: std::collections::BTreeSet<&str> = labels.iter().copied().collect();
        assert_eq!(labels.len(), m.chains.len(), "{labels:?}");
        assert_eq!(distinct.len(), labels.len(), "a label repeats: {labels:?}");
        // An alias or a wallet name as the key is refused before anything is shown or signed.
        for bad in ["ethereum", "base-safe"] {
            let mut d = rich();
            d.chains.insert(bad.into(), overlay.clone());
            assert!(
                crate::policy::overlay_scope::validate_document(&d).is_err(),
                "{bad} must be refused"
            );
        }
    }

    /// Each wallet the limits cover reads "Wallet on <network>: <full address>", with
    /// " · not created yet" while true; borrowing and refused positions read in words.
    #[test]
    fn wallets_and_scope_read_in_plain_words() {
        let mut m = rich();
        let lines = signed_limit_lines(&m).unwrap();
        let text = lines.join("\n");
        assert!(!text.contains("Chain scope"), "{text}");
        assert!(!text.contains("Debt positions"), "{text}");
        let a = |n: u8| alloy::primitives::Address::repeat_byte(n).to_string();
        for line in [
            "Wallet on Base: 0x0000000000000000000000000000000000001002".to_string(),
            format!("Wallet on HyperEVM: {} · not created yet", a(0xa1)),
            format!("Wallet on Ethereum: {}", a(0xa2)),
            "Borrowing: allowed".to_string(),
        ] {
            assert!(lines.contains(&line), "missing {line:?}:\n{text}");
        }
        m.global.scope.allow_debt_positions = false;
        m.global.scope.denied_position_ids = vec!["aave-usdc".into(), "morpho-weth".into()];
        let lines = signed_limit_lines(&m).unwrap();
        assert!(
            lines.contains(&"Borrowing: not allowed".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"Positions not allowed: aave-usdc, morpho-weth".to_string()),
            "{lines:?}"
        );
    }

    /// Two wallets on one network: each label carries its short address, so no two labels
    /// are the same; a network with one wallet keeps the plain label.
    #[test]
    fn a_network_with_two_wallets_names_each_by_its_short_address() {
        let mut m = rich();
        let second = alloy::primitives::Address::repeat_byte(0xb3);
        m.mandate.safes.push("base-safe-2".into());
        m.overlay_scope.as_mut().unwrap().safes.insert(
            "base-safe-2".into(),
            crate::policy::overlay_scope::SafeBinding {
                chain: "base".into(),
                chain_id: 8453,
                safe: second,
                predicted: false,
            },
        );
        let rows = global_rows(&m, &SigningCurrency::Dollars);
        let labels: Vec<&str> = rows
            .iter()
            .filter(|r| r.label.starts_with("Wallet on "))
            .map(|r| r.label.as_str())
            .collect();
        assert!(
            labels.contains(&"Wallet on Base (wallet 0x0000…1002)"),
            "{labels:?}"
        );
        let full = second.to_string();
        let short = format!(
            "Wallet on Base (wallet {}…{})",
            &full[..6],
            &full[full.len() - 4..]
        );
        assert!(
            labels.contains(&short.as_str()),
            "{short} not in {labels:?}"
        );
        assert!(labels.contains(&"Wallet on HyperEVM"), "{labels:?}");
        let distinct: std::collections::BTreeSet<&str> = labels.iter().copied().collect();
        assert_eq!(distinct.len(), labels.len(), "{labels:?}");
    }

    /// Once a Safe the limits were drafted for exists, its row drops "not created yet"; a Safe
    /// still not created keeps it. Matched by the wallet's own label, also when it carries a
    /// short address.
    #[test]
    fn not_created_yet_is_dropped_for_created_wallets_only() {
        let mut m = rich();
        m.overlay_scope
            .as_mut()
            .unwrap()
            .safes
            .get_mut("eth-safe")
            .unwrap()
            .predicted = true;
        let mut rows = global_rows(&m, &SigningCurrency::Dollars);
        drop_not_created(&mut rows, &m, &["hyperevm-safe".to_string()]);
        let value =
            |label: &str| value_of(&rows, label).unwrap_or_else(|| panic!("{label}: {rows:?}"));
        assert!(!value("Wallet on HyperEVM").ends_with(NOT_CREATED_YET));
        assert!(value("Wallet on Ethereum").ends_with(NOT_CREATED_YET));
        assert!(!value("Wallet on Base").ends_with(NOT_CREATED_YET));
    }

    /// A waiting time that is not a whole number of minutes stays in seconds; the object-or-go
    /// review says it goes ahead unless the owner objects.
    #[test]
    fn a_veto_review_says_it_goes_ahead_unless_you_object() {
        let mut m = rich();
        let r = m.global.review.as_mut().unwrap();
        r.mode = crate::policy::mandate::ReviewMode::VetoWindow;
        r.window_s = 90;
        r.expiry_multiplier = 2;
        m.global.staleness.require_market_data = true;
        let lines = signed_limit_lines(&m).unwrap();
        for line in [
            "Bigger moves: go ahead after the waiting time unless you object",
            "Time to object: 90 seconds",
            "Unanswered moves expire after: 3 minutes",
            "A holding without a current price: Orbit won't trade it",
        ] {
            assert!(
                lines.iter().any(|l| l == line),
                "missing {line:?}: {lines:?}"
            );
        }
    }

    /// The limits lines of the signed text are the rows the owner page and the present tool
    /// show: same labels, same order, same words. Only an amount differs, by its unit alone:
    /// the signed text carries the document's own digits, and says so in its first line.
    #[test]
    fn the_signed_limits_are_the_rows_shown() {
        let m = rich();
        let lines = signed_limit_lines(&m).unwrap();
        let shown = global_rows(&m, &SigningCurrency::Dollars);
        assert_eq!(lines[0], SIGNED_AMOUNTS_LINE);
        assert_eq!(lines.len(), shown.len() + 1);
        let mut amounts = 0;
        for (line, row) in lines[1..].iter().zip(&shown) {
            let (label, value) = line.split_once(": ").unwrap();
            assert!(line.starts_with(&format!("{}: ", row.label)), "{line}");
            if *line != format!("{}: {}", row.label, row.value) {
                // An amount row: the same digits, without the "$".
                assert_eq!(value, row.value.replace('$', ""), "{label}");
                amounts += 1;
            }
        }
        assert!(amounts >= 6, "{amounts}");
        assert!(lines.contains(&"Most per action: 750".to_string()));
        assert!(lines.contains(&"Most per day: 5000".to_string()));
        assert!(lines.contains(&"Review above (per action): 400".to_string()));
        assert!(
            lines
                .iter()
                .any(|l| l == "Perpetuals (HyperCore) · Max perp leverage: 3.00×")
        );
        // Built from the document alone: the same lines every time.
        assert_eq!(lines, signed_limit_lines(&m).unwrap());
    }

    /// The fleet-wide action limits are enforced, so the owner sees and signs them: two rows
    /// right after the amount caps, in the owner-approved words, with the document's numbers.
    #[test]
    fn the_signed_limits_show_the_action_limits_after_the_amount_caps() {
        let m = rich();
        let labels: Vec<String> = global_rows(&m, &SigningCurrency::Dollars)
            .into_iter()
            .map(|r| r.label)
            .collect();
        let at = labels.iter().position(|l| l == "Most per day").unwrap();
        assert_eq!(
            labels[at - 1..at + 4],
            [
                "Most per action",
                "Most per day",
                "Most actions per hour",
                "Most actions per day",
                "Most in one holding",
            ]
        );
        let lines = signed_limit_lines(&m).unwrap();
        let at = lines
            .iter()
            .position(|l| l == "Most per day: 5000")
            .unwrap();
        assert_eq!(lines[at + 1], "Most actions per hour: 4");
        assert_eq!(lines[at + 2], "Most actions per day: 20");
        // Each appears once: a per-network override keeps its own row and words.
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.starts_with("Most actions per"))
                .count(),
            2
        );
        assert!(
            lines.iter().any(|l| l.starts_with("Extra limits on Base: ")
                && l.ends_with("; up to 10 moves a day")),
            "{lines:?}"
        );
        // The numbers are the document's own, whatever they are.
        let mut other = m.clone();
        other.global.cadence.max_actions_per_hour = 36;
        other.global.cadence.max_actions_per_day = 60;
        let lines = signed_limit_lines(&other).unwrap();
        assert!(lines.contains(&"Most actions per hour: 36".to_string()));
        assert!(lines.contains(&"Most actions per day: 60".to_string()));
    }

    /// A value the agent wrote can't add a line to the signed text, hide one, or put in a
    /// character the signing page refuses: such limits get no text to sign at all.
    #[test]
    fn a_row_that_would_break_the_signed_text_is_refused() {
        for bad in [
            "22:00-06:00\nMost per action: 5",
            "22:00\t06:00",
            "22:00\r06:00",
            "22:00\u{202e}06:00",
            "22:00\u{200b}06:00",
        ] {
            let mut m = rich();
            m.global.review.as_mut().unwrap().quiet_hours = Some(bad.into());
            assert_eq!(
                signed_limit_lines(&m),
                Err(UNSIGNABLE_LIMITS.to_string()),
                "{bad:?}"
            );
        }
        // A line of exactly 32 bytes is fine: only a whole message of that length is hash-shaped.
        let mut m = rich();
        m.global.caps.per_tx = "123456789012345".into();
        let lines = signed_limit_lines(&m).unwrap();
        assert!(lines.iter().any(|l| l.len() == 32), "{lines:?}");
        let mut m = rich();
        m.global
            .caps
            .per_token
            .insert("USDC\nMost per day".into(), "1".into());
        assert_eq!(signed_limit_lines(&m), Err(UNSIGNABLE_LIMITS.to_string()));
    }

    /// The text with every kind of row fits the signing page with room to spare, holds only
    /// characters the page signs, and every line starts with its label.
    #[test]
    fn the_largest_realistic_limits_fit_the_signing_page() {
        let m = rich();
        let toml = toml::to_string_pretty(&m).unwrap();
        let text = crate::owner::global_limits_message(&m, &toml).unwrap();
        println!(
            "{text}\n-- {} bytes, {} lines",
            text.len(),
            text.lines().count()
        );
        assert!(crate::signing_page::message_is_signable(&text));
        assert!(
            text.len() * 2 < crate::signing_page::MAX_MESSAGE_BYTES,
            "{}",
            text.len()
        );
        assert!(!text.contains('\r') && !text.contains('\t'));
        assert!(
            text.lines()
                .all(|l| l == "makinaX GLOBAL mandate activation" || l.contains(": "))
        );
        assert!(
            crate::signing_page::parse_message_fragment(
                crate::signing_page::message_link(&text)
                    .split_once('#')
                    .unwrap()
                    .1
            )
            .is_ok()
        );
        // More entries than the page takes: no text to sign, never a shortened one.
        let mut huge = rich();
        for i in 0u32..1000 {
            huge.global
                .caps
                .per_token
                .insert(format!("TOKEN{i}"), "100000".into());
        }
        let toml = toml::to_string_pretty(&huge).unwrap();
        assert!(
            crate::owner::global_limits_message(&huge, &toml).is_err_and(|e| e == LIMITS_TOO_LONG)
        );
    }
}
