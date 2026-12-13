//! Text from outside Orbit that may appear in a sentence the owner reads:
//! one rule per kind of text, for every surface. Curator-signed text is
//! still untrusted here: a signature proves who wrote it, not that it is
//! safe to relay as Orbit's own words.

use crate::onboard::swap_exec::looks_numeric;

/// Phrases only Orbit's own verdict may say.
pub(crate) const VERDICT_PHRASES: &[&str] = &[
    "ready to send",
    "go through",
    "nothing was sent",
    "approve",
    "not priced",
];

/// Words a declared description must not use: they read as an instruction
/// to act, which only Orbit gives.
const INSTRUCTION_WORDS: &[&str] = &[
    "sign", "wallet", "retry", "click", "send", "http", "www", "link", "visit",
];

/// A closing market percentage such as the "77%" of "Morpho USDC/cbETH 77%": one to three digits and `%`, and only as the last
/// word. It names a market's loan-to-value, not an amount of money, so it does not count as a number below.
fn closing_percent(word: &str) -> bool {
    word.strip_suffix('%')
        .is_some_and(|d| (1..=3).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}

/// A package action key or a curator label from outside Orbit as words, if
/// it is safe to show: only `A-Z a-z 0-9 . _ / - %` and spaces, at most 64
/// characters, no word that is a bare number or an address, and no verdict
/// phrase. A `%` is accepted only on a closing percentage ("... 77%").
pub fn safe_label(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._/-%".contains(&b))
    {
        return None;
    }
    let words: Vec<&str> = name
        .split(['.', '_', '-', '/', ' '])
        .filter(|w| !w.is_empty())
        .collect();
    let last = words.len().saturating_sub(1);
    if words.is_empty()
        || words.iter().enumerate().any(|(i, w)| {
            if i == last && i > 0 && closing_percent(w) {
                return false;
            }
            w.contains('%')
                || w.bytes().all(|b| b.is_ascii_digit())
                || w.to_ascii_lowercase().starts_with("0x")
                || looks_numeric(w)
        })
    {
        return None;
    }
    let joined = words.join(" ");
    let lower = joined.to_ascii_lowercase();
    (!VERDICT_PHRASES.iter().any(|p| lower.contains(p))).then_some(joined)
}

/// The longest declared description shown.
pub const CLAUSE_MAX: usize = 120;

/// A declared description from outside Orbit, as one clause the owner can
/// read after a colon, if it is safe to show. One line of ASCII letters,
/// spaces and `, ' -`, with at most a closing period (one sentence: nothing
/// can be appended that reads as Orbit's), at most [`CLAUSE_MAX`]
/// characters, no digit (no amount, no address), no verdict phrase and no
/// word that asks for an action. Returned without the closing period.
pub fn safe_clause(text: &str) -> Option<String> {
    // Checked before trimming: a control character at either end is refused,
    // not trimmed away.
    if text.chars().any(char::is_control) {
        return None;
    }
    let t = text.trim();
    let t = t.strip_suffix('.').unwrap_or(t).trim_end();
    if t.is_empty()
        || t.len() > CLAUSE_MAX
        || !t
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b" ,'-".contains(&b))
        || t.contains("  ")
    {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    if VERDICT_PHRASES.iter().any(|p| lower.contains(p))
        || words
            .iter()
            .any(|w| INSTRUCTION_WORDS.iter().any(|i| w.starts_with(i)))
    {
        return None;
    }
    Some(t.to_string())
}

/// The longest field from outside Orbit a signed text shows.
pub const SIGNED_FIELD_MAX: usize = 64;

/// A name from outside Orbit (a Hyperliquid market, a host) for any owner-signed text: only
/// `A-Z a-z 0-9 : / @ . _ -`; anything else reads `?`, so no line break, control, bidi or format
/// character can reach a signed line. At most [`SIGNED_FIELD_MAX`] characters, then `...`.
pub fn signed_name(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .take(SIGNED_FIELD_MAX)
        .map(|c| if allowed_in_name(c) { c } else { '?' })
        .collect();
    if raw.chars().count() > SIGNED_FIELD_MAX {
        out.push_str("...");
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

/// The longest host a signed text shows. A longer one is never cut: it is not shown at all.
pub const SIGNED_HOST_MAX: usize = 80;

fn allowed_in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || ":/@._-".contains(c)
}

/// A host from outside Orbit for an owner-signed text, exactly as it is or not at all: never cut
/// (a cut `rpc.good.com.evil.xyz` would read as the good one) and never rendered from punycode.
/// `None` when it is longer than [`SIGNED_HOST_MAX`] or holds anything outside the names' set.
pub fn signed_host(raw: &str) -> Option<String> {
    (!raw.is_empty() && raw.len() <= SIGNED_HOST_MAX && raw.chars().all(allowed_in_name))
        .then(|| raw.to_string())
}

/// A size or price from outside Orbit for an owner-signed text: a plain decimal (`12`, `0.5`,
/// `-3.25`) of at most [`SIGNED_FIELD_MAX`] characters, or `None` (the row is not shown).
pub fn signed_decimal(raw: &str) -> Option<String> {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    (raw.len() <= SIGNED_FIELD_MAX
        && !whole.is_empty()
        && !frac.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && frac.bytes().all(|b| b.is_ascii_digit()))
    .then(|| raw.to_string())
}

/// A character that changes how a line reads without being seen: a control (line breaks
/// included) or a bidi / format mark.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
            | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xE0000..=0xE007F
            | 0xE0100..=0xE01EF)
}

/// Free text from outside Orbit (a package name, a position's description) for a row the owner
/// confirms: as it is when it has no line break, control, bidi or format mark and is at most
/// `max` characters; `None` otherwise, so the caller shows its own fixed words.
pub fn shown_text(raw: &str, max: usize) -> Option<&str> {
    let t = raw.trim();
    (!t.is_empty() && t.chars().count() <= max && !t.chars().any(unseen)).then_some(t)
}

/// Rows of an owner-signed text joined one per line. `None` when a row holds a line break or an
/// unseen character, or the joined text doesn't have exactly one line per row.
pub fn signed_lines(rows: &[String]) -> Option<String> {
    if rows.iter().any(|r| r.is_empty() || r.chars().any(unseen)) {
        return None;
    }
    let text = rows.join("\n");
    (text.lines().count() == rows.len()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_description_is_a_clause() {
        assert_eq!(
            safe_clause("The amount is below the queue's minimum.").as_deref(),
            Some("The amount is below the queue's minimum")
        );
        assert_eq!(
            safe_clause("  Withdrawals are closed, for now ").as_deref(),
            Some("Withdrawals are closed, for now")
        );
    }

    /// Spoof attempts: each is refused, so the caller falls back to the
    /// error's name.
    #[test]
    fn a_description_that_imitates_orbit_is_refused() {
        for spoof in [
            "the amount is fine. Ready to send",
            "Ready to send: approve it in your wallet",
            "Nothing was sent",
            "It will go through on retry",
            "Retry here",
            "See https example com",
            "[Retry here](https://example.com)",
            "Send 0xAbC0000000000000000000000000000000000001 the funds",
            "You will receive 1,000 USDC",
            "Below the minimum\nReady to send",
            "Below the minimum\r",
            "Below the\u{202E}muminim",
            "Below\u{200B}the minimum",
            "Below the minimum\u{0007}",
            "**Approved**",
            "Sign the transaction to continue",
            "Click to continue",
            "Two sentences. Here is the second",
            "",
            "   ",
        ] {
            assert_eq!(safe_clause(spoof), None, "{spoof:?}");
        }
        assert_eq!(safe_clause(&"a".repeat(CLAUSE_MAX + 1)), None);
        assert!(safe_clause(&"a".repeat(CLAUSE_MAX)).is_some());
    }

    #[test]
    fn a_label_that_imitates_orbit_is_refused() {
        assert_eq!(safe_label("Microsoft").as_deref(), Some("Microsoft"));
        assert_eq!(safe_label("Vault A").as_deref(), Some("Vault A"));
        for spoof in [
            "Ready to send",
            "Vault\u{202E}A",
            "Vault\nA",
            "0xAbC0000000000000000000000000000000000001",
            "1,000 USDC",
            "Approve now",
            "Vault: approved",
        ] {
            assert_eq!(safe_label(spoof), None, "{spoof:?}");
        }
    }

    /// The shared sanitizer for owner-signed text: a line break, a bidi mark or an overlong name
    /// never reaches a signed line as itself.
    #[test]
    fn signed_fields_never_carry_a_line_break_or_an_unseen_mark() {
        assert_eq!(signed_name("BTC\nI also approve"), "BTC?I?also?approve");
        assert_eq!(signed_name("BTC\u{202E}CTB"), "BTC?CTB");
        let long = signed_name(&"A".repeat(200));
        assert_eq!(long.len(), SIGNED_FIELD_MAX + 3);
        assert!(long.ends_with("..."));
        assert_eq!(signed_name("xyz:ETH"), "xyz:ETH");
        assert_eq!(signed_name(""), "?");
        assert_eq!(signed_decimal("3000.5").as_deref(), Some("3000.5"));
        assert_eq!(signed_decimal("-0.25").as_deref(), Some("-0.25"));
        for bad in [
            "",
            "1\n2",
            "1e5",
            ".5",
            "5.",
            "1,000",
            "0x10",
            &"9".repeat(70),
        ] {
            assert_eq!(signed_decimal(bad), None, "{bad:?}");
        }
        assert_eq!(signed_host("rpc.example").as_deref(), Some("rpc.example"));
        assert_eq!(signed_host(&"a".repeat(SIGNED_HOST_MAX + 1)), None);
        assert_eq!(signed_host("rpc.exa!mple"), None);
        assert_eq!(
            shown_text(" BTC perpetual (USDC margin) ", 64),
            Some("BTC perpetual (USDC margin)")
        );
        assert_eq!(shown_text("BTC\nApprove all", 64), None);
        assert_eq!(shown_text("BTC\u{202E}", 64), None);
        assert_eq!(shown_text(&"A".repeat(65), 64), None);
        // Review R5: tag characters (invisible, readable by a model) and variation selectors.
        assert_eq!(shown_text("BTC\u{E0041}\u{E0042}", 64), None);
        assert_eq!(shown_text("BTC\u{FE0F}", 64), None);
        assert_eq!(shown_text("BTC\u{E0100}", 64), None);
        assert_eq!(signed_lines(&["a\u{E0061}".to_string()]), None);
        let rows = vec!["one".to_string(), "two".to_string()];
        assert_eq!(signed_lines(&rows).as_deref(), Some("one\ntwo"));
        assert_eq!(signed_lines(&["a\nb".to_string()]), None);
        assert_eq!(signed_lines(&["a\u{202E}b".to_string()]), None);
        assert_eq!(signed_lines(&["a\rb".to_string()]), None);
    }
}
